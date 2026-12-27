"""The USB side of the extended helper is the reviewed helper, unchanged.

1. Source check: every function and constant of helper-base is in the new helper with
   the same source, except the few listed below, and those changed only by additions.
2. Side by side: the same drive scenario, run through the old and the new helper with
   the same fake commands, gives the same answers and the same commands.
(The 44 original tests in test_drives.py are the third proof.)"""
import ast
import io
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
               "mount_options": "from the table FORMATS; the same words (test_the_same_options). FAT and exFAT get "
                                "the server's zone too, as they keep local times (DRIVES-8); none on UTC",
               "windows_hibernated": "follows no link, reads no pipe, and gives up after 10 s",
               "view": "fields added (LOST)",
               # The drive formats update (the owner's ask of 25 Dec 2026: every Linux and Windows
               # format). What these do for NTFS, exFAT and FAT is held by TestSideBySide: the
               # same answers and the same commands. The rest is in test_formats*.py.
               "do_mount": "the table of formats, layers, private folders shown as TidyDrive's. An NTFS drive that "
                           "does not say it was closed properly is opened, for reading, through a map that fails "
                           "writes (test_ntfs_not_closed_properly); a clean one as before (test_same_answers_and_commands)",
               "reconcile": "each partition by look_at, volumes inside one too",
               "usb_disks": "each partition judged alone",
               "RO_TYPES": "in the table FORMATS",
               "SERVER_TYPES": "only what is always the server's; the rest in CONTAINERS and NO_FILES",
               "LOCKED_TYPES": "in CONTAINERS",
               "eject": "knows and closes what the helper itself opened behind a mount",
               # Locked drives (LUKS, BitLocker): held line by line in LOST.
               "allow_changes": "a Windows format inside a lock is not opened for changes either",
               "client": "reads the request into a buffer it wipes, as it may hold a password, and "
                         "never says a piece of a line it cannot read",
               "run": "bytes that are not UTF-8 (a name in an old code page) do not raise (LOST)",
               "check": "says it of one partition, not of the whole drive",
               # ReiserFS, APFS with several volumes, and drives without a name (test_formats_5.py)
               "LSBLK": "one column more, the last: the type in the list of partitions (test_lsblk_only_gains_a_column)",
               "dev_users": "one more reader of its own that does not hold back Eject",
               "cleanup_stale": "knows the mounts of those readers too, by the drive in their name",
               "run": "a byte that is no letter in a program's words cannot stop the round (test_a_program_that_prints_other_bytes)",
               "space": "one probe at a time for each path; notes a reader that stopped (class Shared)",
               "<imports>": "imports added only"}

    # Every line of the reviewed helper that the drive safety update takes out, name by name.
    LOST = {
        "run": ["        p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)"],
        "allow_changes": ['    if rec["fstype"] not in RW_TYPES:'],
        "client": ['                buf = b""',
                   '                while not buf.endswith(b"\\n") and len(buf) < 4096:',
                   '                    chunk = conn.recv(4096)',
                   '                    if not chunk:',
                   '                        break',
                   '                    buf += chunk',
                   '                req = json.loads(buf.decode() or "{}")'],
        # free room is asked of the kernel's own mount (`behind`: the same path for NTFS, exFAT and
        # FAT), as a program that shows a Linux drive may wait for the drive
        "view": ['            free, used = space(r["path"]) if r["state"] in MOUNTED and r.get("path") else (None, None)',
                 '                          "can_allow_changes": r["fstype"] in RW_TYPES and r["state"] == "mounted-ro"})',
                 '                    "health": d["health"], "can_eject": not d["server"], "parts": parts})'],
    }

    def setUp(self):
        self.base, self.new = top_level(BASE), top_level(NEW)

    def test_the_drive_safety_update_takes_out_only_these_lines(self):
        import difflib
        for name, lost in self.LOST.items():
            with self.subTest(name=name):
                d = difflib.ndiff(self.base[name].splitlines(), self.new[name].splitlines())
                self.assertEqual([l[2:] for l in d if l.startswith("- ")], lost)

    def test_the_same_options(self):
        """As the reviewed helper; the journal option of Linux formats is tried second, Btrfs opens at its top."""
        old, new = Env(BASE), Env(NEW)
        new.mod.zone_minutes = lambda: 330
        try:
            for t in sorted(old.mod.RW_TYPES | old.mod.RO_TYPES):
                for rw in {False, t in old.mod.RW_TYPES}:
                    was, now = old.mod.mount_options(t, rw), new.mod.mount_options(t, rw)
                    drop = {"noload", "norecovery", "rescue=nologreplay", "subvolid=5"}
                    # XFS: a copy of an open drive opens too. Discs: Rock Ridge owners and modes do not
                    # keep files from TidyDrive's user.
                    drop |= {"xfs": {"nouuid"}, "iso9660": {"mode=0400", "dmode=0500", "overriderockperm", "iocharset=utf8"},
                             "udf": {"mode=0400", "dmode=0500", "iocharset=utf8"}}.get(t, set())
                    # FAT and exFAT: only the zone is added, for changes too.
                    zone = {"time_offset=330"} if t in ("vfat", "exfat") else set()
                    self.assertEqual({w for w in now[1].split(",") if w.startswith("time_offset")}, zone, t)
                    drop |= zone
                    self.assertEqual((now[0], sorted(set(now[1].split(",")) - drop)),
                                     (was[0], sorted(set(was[1].split(",")) - drop)), t)
        finally:
            new.close()
            old.close()

    def test_everything_else_is_byte_identical(self):
        for name, src in self.base.items():
            if name in self.CHANGED:
                continue
            with self.subTest(name=name):
                self.assertEqual(self.new.get(name), src)

    def test_lsblk_only_gains_a_column(self):
        self.assertEqual(self.new["LSBLK"], self.base["LSBLK"].replace('VENDOR"', 'VENDOR,PARTTYPE"'))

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

    def run_one(self, path, unclean=False):
        env = Env(path)
        try:
            m = env.mod
            m.on_disk_unclean = lambda dev, fstype: unclean     # (the drives are made up: nothing to read)
            maps, real = set(), m.run
            if path == NEW:
                def run(cmd, timeout=60, **kw):
                    if cmd[0] == "dmsetup":
                        name = next(a for a in cmd[2:] if a.startswith("tidydrive-"))
                        maps.add(name) if cmd[1] == "create" else maps.discard(name)
                    return real(cmd, timeout, **kw)
                m.run, m.map_there = run, lambda name: name in maps
                opened = m.open
                m.open = lambda p, *a, **k: io.StringIO("2048\n") if p == "/sys/class/block/sdy1/size" else opened(p, *a, **k)
                # The answers are compared, not how fast this machine is: a part without a name is read on a
                # thread, and one not read within a second is "new" until the next look.
                m.LOOK_WAIT = m.LOOK_LIMIT = 600

                class Whole(m.Job):                    # (whether it is a Windows dynamic disk: `ask`)
                    def __init__(self, *a):
                        super().__init__(*a)
                        self.done.wait(600)
                m.Job = Whole
            m.zone_minutes = lambda: 0                 # (what a zone adds: test_the_same_options)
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
                self.assertEqual(ans.pop("ejected", []), [])     # "Connect again": new, and none here
                out.append(ans)
            calls = [[c["cmd"]] + c["argv"] for c in env.calls()]
            text = json.dumps([out, calls, sorted(m.STATE["events"][i][20:] for i in range(len(m.STATE["events"])))])
            return text.replace(env.top, "<TMP>")
        finally:
            env.close()

    def test_same_answers_and_commands(self):
        old, new = self.run_one(BASE), self.run_one(NEW)
        # The drive safety update, and nothing else: a drive is first opened with its journal,
        # and each part says whether it may be incomplete.
        self.assertEqual(old.count(",noload"), 1)
        got = json.loads(new)
        for ans in got[0]:
            for p in [p for d in ans.get("drives", []) for p in d["parts"]]:
                self.assertIn(p.pop("incomplete"), (True, False))
                self.assertEqual((p.pop("inside"), p.pop("unlock"), p.pop("partuuid")), (None, [], ""))
                p.pop("format")
                self.assertIn(p.pop("read_errors"), (0, None))
                self.assertIsNone(p.pop("set"))
                self.assertEqual((p.pop("unused"), p.pop("hides")), ("", ""))       # only for sets and what is in them
        got[2] = [e for e in got[2] if not e.startswith("not closed properly, ")]
        # A BitLocker partition is looked at now (this made-up one has nothing to read): other
        # words, and its device is made read-only first. No other command, and still "locked".
        was = json.loads(old.replace(",noload", "").replace(',VENDOR"', ',VENDOR,PARTTYPE"'))
        spare = "sdy-TESTSERIAL01/sdy3"
        said = "This drive is locked, and the part that says how to open it is damaged or cannot be read."
        for ans in was[0]:
            for p in [p for d in ans.get("drives", []) for p in d["parts"] if p["id"] == spare]:
                if p["state"] == "locked":
                    p["message"] = said
        ro = ["blockdev", "--setro", "/dev/sdy3"]
        self.assertEqual(got[1].count(ro), 1)
        got[1].remove(ro)
        got[2] = [e for e in got[2] if not e.startswith(f"BitLocker {spare}: locked, 0 volumes ")]
        self.assertEqual(was, got)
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

    def test_ntfs_not_closed_properly(self):
        """Clean or not: the same answers, and the same commands but for the guard itself. Opened twice
        for reading (plugged in, then read-only again) and closed twice (allow changes, Eject)."""
        clean, unclean = json.loads(self.run_one(NEW)), json.loads(self.run_one(NEW, unclean=True))
        for ans in clean[0] + unclean[0]:
            for p in [p for d in ans.get("drives", []) for p in d["parts"]]:
                p.pop("incomplete")
        self.assertEqual(clean[0], unclean[0])
        self.assertFalse([c for c in clean[1] if c[0] == "dmsetup"])
        guard = [c for c in unclean[1] if c[0] == "dmsetup"]
        # --verifyudev: without it dmsetup makes no place in /dev/mapper (seen with the server's kernel and
        # dmsetup 1.02), so the mount failed and the drive was opened with no guard
        make = ["dmsetup", "create", "tidydrive-ro-sdy1", "--readonly", "--verifyudev", "--noudevrules", "--noudevsync", "--table",
                "0 2048 flakey /dev/sdy1 0 0 1 1 error_writes"]
        drop = ["dmsetup", "remove", "--verifyudev", "--noudevrules", "--noudevsync", "--retry", "tidydrive-ro-sdy1"]
        self.assertEqual(guard, [make, drop, make, drop])
        rest = [["/dev/sdy1" if a == "/dev/mapper/tidydrive-ro-sdy1" else a for a in c] for c in unclean[1] if c[0] != "dmsetup"]
        self.assertEqual(rest, clean[1])
        self.assertEqual(sum("/dev/mapper/tidydrive-ro-sdy1" in c for c in unclean[1]), 2)

    def test_list_answer_only_gains_shares_and_the_ejected(self):
        env = Env(NEW)
        try:
            env.mod.reconcile([dict(d) for d in DEVS])
            ans = env.mod.handle({"op": "list"})
            self.assertEqual(set(ans), {"ok", "drives", "ejected", "shares"})
            self.assertEqual(ans["shares"], [])
            ans = env.mod.handle({"op": "allow_changes", "part": "nope"})
            self.assertNotIn("shares", ans)
        finally:
            env.close()


if __name__ == "__main__":
    unittest.main()
