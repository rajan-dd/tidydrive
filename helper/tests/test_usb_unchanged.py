"""The USB side of the extended helper is the reviewed helper, unchanged.

1. Source check: every function and constant of helper-base is in the new helper with
   the same source, except the few listed below, and those changed only by additions.
2. Side by side: the same drive scenario, run through the old and the new helper with
   the same fake commands, gives the same answers and the same commands.
(The 44 original tests in test_drives.py are the third proof.)"""
import ast
import json
import os
import unittest

from harness import BASE, NEW, Env


def top_level(path):
    with open(path) as f:
        src = f.read()
    tree = ast.parse(src)
    out = {}
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.ClassDef)):
            out[node.name] = ast.get_source_segment(src, node)
        elif isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
            out[node.targets[0].id] = ast.get_source_segment(src, node)
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            out.setdefault("<imports>", []).append(ast.get_source_segment(src, node))
    return out


def is_subsequence(small, big):
    it = iter(big)
    return all(any(x == y for y in it) for x in small)


class TestSource(unittest.TestCase):
    # name in base -> how it may differ in the new helper
    CHANGED = {"handle": "renamed handle_drives; a new handle() sends share requests elsewhere",
               "main": "lines added only (--check shows shares, --ask share verbs, start_shares)",
               "CONF": "keys added only",
               "<imports>": "imports added only"}

    def setUp(self):
        self.base, self.new = top_level(BASE), top_level(NEW)

    def test_everything_else_is_byte_identical(self):
        for name, src in self.base.items():
            if name in self.CHANGED:
                continue
            with self.subTest(name=name):
                self.assertEqual(self.new.get(name), src)

    def test_handle_body_kept_as_handle_drives(self):
        self.assertEqual(self.new["handle_drives"],
                         self.base["handle"].replace("def handle(req):", "def handle_drives(req):", 1))

    def test_main_and_imports_only_gain_lines(self):
        self.assertTrue(is_subsequence(self.base["main"].splitlines(), self.new["main"].splitlines()))
        self.assertTrue(set(self.base["<imports>"]) <= set(self.new["<imports>"]))

    def test_conf_only_gains_keys(self):
        b, n = Env(BASE), Env(NEW)
        try:
            bc, nc = b.load(BASE).CONF, n.load(NEW).CONF
        finally:
            b.close()
            n.close()
        import importlib.util
        def raw(path):
            spec = importlib.util.spec_from_file_location("raw_conf", path)
            m = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(m)
            return m.CONF
        rb, rn = raw(BASE), raw(NEW)
        self.assertEqual({k: rn[k] for k in rb}, rb)
        self.assertTrue(set(rn) - set(rb) <= {"shares_root", "shares_ct_root", "shares_etc", "shares_owner",
                                              "share_retry", "share_mount_timeout", "share_umount_timeout",
                                              "share_late_watch", "share_late_poll", "share_hostdown_retry",
                                              "share_allow_loopback"})
        self.assertTrue(set(bc) <= set(nc))


def disk(name, serial, children, tran="usb"):
    return {"name": name, "path": f"/dev/{name}", "type": "disk", "tran": tran, "size": 64000000000,
            "fstype": None, "label": None, "uuid": None, "mountpoints": [None], "model": "Test Model",
            "serial": serial, "vendor": "Test", "children": children}


def part(name, fstype, uuid, label, mps=None):
    return {"name": name, "path": f"/dev/{name}", "type": "part", "size": 63000000000, "fstype": fstype,
            "label": label, "uuid": uuid, "mountpoints": mps or [None], "children": []}


DEVS = [disk("sdy", "TESTSERIAL01", [part("sdy1", "ntfs", "7E57D71E", "Cam"),
                                     part("sdy2", "ext4", "7E57D71E-0002", "Test Drive"),
                                     part("sdy3", "BitLocker", "7E57D71E-0003", "Spare"),
                                     part("sdy4", "", "", "")]),
        disk("sdx", "TESTSERIAL02", [part("sdx1", "zfs_member", "7E57D71E-0004", "Old")]),
        disk("sdw", "TESTSERIAL03", [part("sdw1", "exfat", "7E57D71E-0005", "Keep", mps=["/elsewhere"])]),
        disk("sda", "TESTSERIAL04", [part("sda1", "ntfs", "7E57D71E-0006", "Work")], tran="sata")]


class TestSideBySide(unittest.TestCase):
    STEPS = [{"op": "list"},
             {"op": "allow_changes", "part": "sdy-TESTSERIAL01/sdy1"},
             {"op": "allow_changes", "part": "sdy-TESTSERIAL01/sdy2"},
             {"op": "read_only", "part": "7E57D71E"},
             {"op": "allow_changes", "part": "nope"},
             {"op": "allow_changes"},
             {"op": "eject", "disk": "sdx-TESTSERIAL02"},
             {"op": "eject", "disk": "sdw-TESTSERIAL03"},
             {"op": "eject", "disk": "nope"},
             {"op": "format"},
             "BUSY",
             {"op": "eject", "disk": "sdy-TESTSERIAL01"},
             "FREE",
             {"op": "eject", "disk": "sdy-TESTSERIAL01"},
             {"op": "list"}]

    def run_one(self, path):
        env = Env(path)
        try:
            m = env.mod
            m.space = lambda path: (1000, 2000)        # the temp folder's real free space varies
            env.control(lsblk=DEVS)
            m.reconcile([dict(d) for d in DEVS])
            out = []
            for step in self.STEPS:
                if step == "BUSY":
                    tgt = [r["path"] for r in m.STATE["parts"].values() if r.get("path")][0]
                    env.control(fuser={tgt: ["sam 4242 f.... tidydrive"]})
                    continue
                if step == "FREE":
                    env.control(fuser={})
                    continue
                ans = m.handle(dict(step))
                ans.pop("shares", None)
                out.append(ans)
            calls = [[c["cmd"]] + c["argv"] for c in env.calls()]
            text = json.dumps([out, calls, sorted(m.STATE["events"][i][20:] for i in range(len(m.STATE["events"])))])
            return text.replace(env.top, "<TMP>")
        finally:
            env.close()

    def test_same_answers_and_commands(self):
        old, new = self.run_one(BASE), self.run_one(NEW)
        self.assertEqual(old, new)
        out = json.loads(new)[0]
        parts = {p["id"]: p for p in out[0]["drives"][0]["parts"]}
        self.assertEqual(parts["sdy-TESTSERIAL01/sdy1"]["state"], "mounted-ro")
        self.assertEqual(parts["sdy-TESTSERIAL01/sdy3"]["state"], "locked")
        self.assertTrue(out[1]["ok"])                                   # allow changes on NTFS
        self.assertEqual(out[2]["error"], "read-only-type")             # ext4
        self.assertEqual(out[4]["error"], "not-open")
        self.assertEqual(out[9]["error"], "bad-op")
        self.assertEqual(out[10]["error"], "busy")                       # eject while in use
        self.assertEqual(out[6]["error"], "server")                     # ZFS disk
        self.assertEqual(out[7]["error"], "in-use-by-server")           # open elsewhere
        # eject when free: both closed, no power-off (no real device node in the test)
        self.assertIn("Closed, but not powered off", out[11]["message"])
        self.assertEqual(json.loads(new)[1][-1][0], "umount")

    def test_list_answer_only_gains_shares(self):
        env = Env(NEW)
        try:
            env.mod.reconcile([dict(d) for d in DEVS])
            ans = env.mod.handle({"op": "list"})
            self.assertEqual(set(ans), {"ok", "drives", "shares"})
            self.assertEqual(ans["shares"], [])
            ans = env.mod.handle({"op": "allow_changes", "part": "nope"})
            self.assertNotIn("shares", ans)
        finally:
            env.close()


if __name__ == "__main__":
    unittest.main()
