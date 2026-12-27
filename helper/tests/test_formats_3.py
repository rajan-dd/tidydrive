"""Drives behind a lock (LUKS, BitLocker), opened read-only with a password the owner types.
Every system command is faked and every header made up; the real programs, with cryptsetup's own
BitLocker images, run in a guest."""
import hashlib
import io
import json
import os
import socket
import struct
import threading
import unittest

import test_drives as td
from test_drives import DID, PID, Base, disk, part, tdd

# The real `run`: test_drives.py puts a fake in its place.
RUN = tdd.run if getattr(tdd.run, "__name__", "") == "run" else None
SECRET = 'mArker "pw" = é\\ 7'
RECOVERY = "235818-357951-253979-013365-241120-245575-342914-591910"      # of a public test image


def luks2(slots=None, tokens=None, needs=None, segment=None, spoil=(), text=None):
    """A LUKS2 header, both copies, with right sums; `spoil`: the copies to break."""
    slots = {"0": 1 << 20} if slots is None else slots
    d = {"keyslots": {k: {"type": "luks2", "kdf": {"type": "argon2id", "memory": m}} for k, m in slots.items()},
         "tokens": tokens or {}, "segments": {"0": segment or {"type": "crypt", "encryption": "aes-xts-plain64"}},
         "digests": {"0": {"keyslots": list(slots), "segments": ["0"]}},
         "config": {"requirements": {"mandatory": needs}} if needs else {}}
    out = b""
    for n, magic in enumerate((b"LUKS\xba\xbe", b"SKUL\xba\xbe")):
        head = bytearray(4096)
        struct.pack_into(">6sHQQ", head, 0, magic, 2, 16384, 3)
        head[72:78] = b"sha256"
        body = (text or json.dumps(d).encode()).ljust(12288, b"\0")
        head[448:480] = hashlib.sha256(bytes(head) + body).digest()
        if n in spoil:
            head[300] ^= 1
        out += bytes(head) + body
    return out


def luks1(used=1):
    head = bytearray(4096)
    head[:8] = b"LUKS\xba\xbe\0\1"
    for i in range(8):
        struct.pack_into(">I", head, 208 + 48 * i, 0x00AC71F3 if i < used else 0xDEAD)
    return bytes(head)


def bitlocker(*kinds, state=(4, 4), togo=False, spoil=(), eow=False, version=2, method=0x8004, vista=False):
    b = bytearray(400000)
    if eow:
        b[160:176] = bytes.fromhex("3b4da89280dd0e4d9e4eb1e3284eaed8")
    b[:3] = b"\xeb\x52\x90" if vista else b"\xeb\x58\x90"
    b[3:11] = b"MSWIN4.1" if togo else b"-FVE-FS-"
    places = (70000, 180000, 290000)
    struct.pack_into("<3Q", b, 440 if togo else 176, *places)
    keys = b"".join(struct.pack("<4H", 44, 2, 8, 1) + bytes(26) + struct.pack("<H", k) + bytes(8) for k in kinds)
    for i, at in enumerate(places):
        if i in spoil:
            continue
        b[at:at + 8] = b"-FVE-FS-"
        struct.pack_into("<4H", b, at + 8, 64, version, *state)
        struct.pack_into("<3I", b, at + 64, 48 + len(keys), 1, 48)
        struct.pack_into("<H", b, at + 100, method)
        b[at + 112:at + 112 + len(keys)] = keys
    return bytes(b)


class Headers(unittest.TestCase):
    def luks(self, *a, **k):
        return tdd.luks_ways(io.BytesIO(luks2(*a, **k)))

    def bl(self, *a, **k):
        return tdd.bitlocker_ways(io.BytesIO(bitlocker(*a, **k)))

    def test_luks(self):
        tok = lambda kind, slot: {"0": {"type": kind, "keyslots": [slot]}}
        self.assertEqual(self.luks()["unlock"], ["password"])
        self.assertEqual(self.luks()["memory"], 1 << 20)
        self.assertEqual(self.luks(spoil=(0,))["unlock"], ["password"])          # the second copy
        self.assertEqual(self.luks(spoil=(0, 1)), {"words": "damaged"})
        self.assertEqual(self.luks({}), {"words": "luks-empty"})
        for kind in ("systemd-tpm2", "systemd-fido2", "systemd-pkcs11", "clevis"):
            self.assertEqual(self.luks(tokens=tok(kind, "0")), {"words": "luks-key"})
            self.assertEqual(self.luks({"0": 9, "1": 9}, tok(kind, "0"))["unlock"], ["password"])
        self.assertEqual(self.luks({"0": 9, "1": 9}, tok("systemd-recovery", "1"))["unlock"], ["password", "recovery-key"])
        self.assertEqual(self.luks(tokens=tok("systemd-recovery", "0"))["unlock"], ["recovery-key"])
        self.assertEqual(self.luks(needs=["online-reencrypt-v2"]), {"words": "luks-half"})
        self.assertEqual(self.luks(needs=["opal"]), {"words": "luks-kind"})
        self.assertEqual(self.luks(segment={"type": "hw-opal"}), {"words": "luks-kind"})
        self.assertEqual(self.luks(segment={"type": "crypt", "integrity": {"type": "hmac(sha256)"}}), {"words": "luks-kind"})
        self.assertEqual(self.luks({"0": 4 << 20}), {"words": "memory"})
        # One slot too big: cryptsetup would stop at it, so only the others are tried, by number.
        got = self.luks({"0": 4 << 20, "1": 1 << 20, "2": 9})
        self.assertEqual((got["unlock"], got["memory"], got["slots"]), (["password"], 1 << 20, ["1", "2"]))
        self.assertNotIn("slots", self.luks({"0": 9, "1": 9}))
        self.assertEqual(tdd.luks_ways(io.BytesIO(luks1()))["unlock"], ["password"])
        self.assertEqual(tdd.luks_ways(io.BytesIO(luks1(0))), {"words": "luks-empty"})

    def test_bitlocker(self):
        self.assertEqual(self.bl(0x2000, 0x800), {"unlock": ["password", "recovery-key"]})
        self.assertEqual(self.bl(0x100, 0x800, togo=True), {"unlock": ["recovery-key"]})
        # cryptsetup reads the first copy only: with that spoiled no key would ever work here.
        self.assertEqual(self.bl(0x2000, spoil=(1, 2)), {"unlock": ["password"]})
        self.assertEqual(self.bl(0x2000, spoil=(0,)), {"words": "bitlocker-damaged"})
        self.assertEqual(self.bl(0x2000, version=1), {"words": "bitlocker-kind"})
        self.assertEqual(self.bl(0x2000, method=0x8006), {"words": "bitlocker-kind"})
        self.assertEqual(self.bl(0x2000, vista=True), {"words": "bitlocker-kind"})
        self.assertEqual(self.bl(0x100), {"words": "bitlocker-tpm"})
        self.assertEqual(self.bl(0x500), {"words": "bitlocker-tpm"})
        self.assertEqual(self.bl(0x1000), {"words": "bitlocker-card"})
        self.assertEqual(self.bl(0x200), {"words": "bitlocker-card"})
        self.assertEqual(self.bl(0x2000, state=(2, 4)), {"words": "bitlocker-half"})
        self.assertEqual(self.bl(0x2000, eow=True), {"words": "bitlocker-half"})     # encrypted as it is written
        # cryptsetup 2.7.5 refuses a drive whose key lies open, also with its right password: so
        # no password is asked for that could never work.
        self.assertEqual(self.bl(0x2000, 0x800, 0), {"words": "bitlocker-open"})

    def test_a_made_up_header_never_raises(self):
        made = [b"", b"LUKS\xba\xbe\0\1", b"LUKS\xba\xbe\0\2" + b"\xff" * 5000, bitlocker()[:71000]]
        made += [luks2(text=t) for t in (b"[]", b"{}", b"[" * 12000, b'{"config":7}', b'"x"', b"\xff\xfe",
                                         b'{"config":{},"segments":{"0":1},"digests":{},"keyslots":{},"tokens":{}}')]
        with td.tempfile.NamedTemporaryFile() as f:
            for data in made:
                for kind in ("crypto_LUKS", "BitLocker"):
                    f.seek(0), f.truncate(), f.write(data), f.flush()
                    self.assertEqual(tdd.lock_ways({"dev": f.name, "fstype": kind}).get("unlock", []), [])

    def test_every_refusal_has_words(self):
        for w in tdd.LOCK_WORDS.values():
            self.assertTrue(w.endswith("."))


class Keys(unittest.TestCase):
    def test_a_password_goes_as_its_exact_bytes(self):
        for pw in (SECRET, " a b ", "x" * 1024):
            self.assertEqual(bytes(tdd.lock_key("BitLocker", "password", pw)[0]), pw.encode())
        for pw in ("a\nb", "a\0b", "\ud800", "x" * 1025):
            self.assertIsNone(tdd.lock_key("crypto_LUKS", "password", pw)[0])

    def test_a_bitlocker_recovery_key_as_people_type_it(self):
        for typed in (RECOVERY, RECOVERY.replace("-", ""), " " + RECOVERY.replace("-", " ") + "\n", RECOVERY.replace("-", "\u2013")):
            self.assertEqual(bytes(tdd.lock_key("BitLocker", "recovery-key", typed)[0]), RECOVERY.encode())
        key, why = tdd.lock_key("BitLocker", "recovery-key", RECOVERY.replace("253979", "253978"))
        self.assertIsNone(key)
        self.assertIn("group 3", why)
        self.assertNotIn("253978", why)
        self.assertIn("48 digits", tdd.lock_key("BitLocker", "recovery-key", RECOVERY[:-1])[1])

    def test_a_linux_recovery_key(self):
        key = "-".join(["cbdefghi", "jklnrtuv"] * 4)
        self.assertEqual(bytes(tdd.lock_key("crypto_LUKS", "recovery-key", key.upper().replace("-", " "))[0]), key.encode())
        self.assertIsNone(tdd.lock_key("crypto_LUKS", "recovery-key", RECOVERY)[0])


class NoName(unittest.TestCase):
    def test_a_bitlocker_drive_that_lsblk_has_no_name_for(self):
        """blkid reads the first copy of the notes: with that spoiled the drive has no type, and must
        not be called blank or unknown."""
        for togo in (False, True):
            img = bytearray(bitlocker(0x2000, spoil=(0,), togo=togo))
            img[510:512] = b"\x55\xaa"
            if togo:
                img[424:440] = bytes.fromhex("3bd66749292ed84a8399f6a339e3d001")
            state, name, words = tdd.look_for_kind(io.BytesIO(bytes(img) + bytes(2 << 20)), True)
            self.assertEqual((state, name), ("locked", "BitLocker"))
            self.assertIn("Windows", words)
        self.assertEqual(tdd.look_for_kind(io.BytesIO(bytes(4 << 20)), True), tdd.BLANK_DRIVE)


class Locks(Base):
    """The whole helper, with a made-up cryptsetup that makes and removes maps in a made-up /sys."""

    def setUp(self):
        super().setUp()
        self.sys = os.path.join(self.tmp, "sys")
        os.makedirs(self.sys)
        self.fed, self.inside, self.right, self.held = [], "ntfs", [SECRET.encode(), RECOVERY.encode()], False
        self.rc, self.err = None, ""
        self.label, self.blkid, self.stuck, self.pulled = "Files", None, False, False
        getattr(tdd, "LOCKS_LEFT", {}).clear()
        real_fake = self.fake

        def run(cmd, timeout=60):
            c = cmd[0]
            if c == "blkid":
                real_fake.cmds.append(cmd)
                if self.blkid:
                    raise self.blkid
                return 0, (f"ID_FS_LABEL=Files\nID_FS_LABEL_ENC={self.label}\nID_FS_UUID=x\nID_FS_UUID_ENC=IN-{cmd[-1][-4:]}\n"
                           f"ID_FS_TYPE={self.inside}\nID_FS_USAGE=filesystem\n"), ""
            if cmd[:2] == ["cryptsetup", "close"]:
                real_fake.cmds.append(cmd)
                if self.held:
                    return 5, "", "busy"
                self.unmap(cmd[2])
                return 0, "", ""
            if c == "dmsetup":
                real_fake.cmds.append(cmd)
                if self.stuck:
                    return 124, "", ""
                self.unmap(cmd[-1])
                return 0, "", ""
            return real_fake(cmd, timeout)

        def feed(cmd, secret, timeout):
            self.fed.append((cmd, bytes(secret)))
            dev, name = cmd[-2:]
            assert dev in real_fake.ro_devs, "opened without blockdev --setro"
            if self.rc is not None:
                return self.rc, self.err
            if bytes(secret) not in self.right:
                return 2, "No key available with this passphrase."
            d = self.map(name, dev)
            if self.pulled:
                os.rmdir(os.path.join(d, "slaves", os.path.basename(dev)))
            return 0, ""
        for name, new in (("run", run), ("feed", feed), ("SYS_BLOCK", self.sys),
                          ("OPENERS", {t: tdd.open_locked for t in ("crypto_LUKS", "BitLocker")}),
                          ("CLOSERS", {"lock": tdd.close_lock})):
            self.addCleanup(setattr, tdd, name, getattr(tdd, name))
            setattr(tdd, name, new)
        which = tdd.shutil.which
        tdd.shutil.which = lambda n: "/usr/sbin/" + n
        self.addCleanup(setattr, tdd.shutil, "which", which)
        ways = tdd.lock_ways
        self.addCleanup(setattr, tdd, "lock_ways", ways)
        self.ways = {"unlock": ["password", "recovery-key"], "memory": 1 << 20}
        tdd.lock_ways = lambda rec: dict(self.ways)
        self.devs = [disk(children=[part("sdi1", "BitLocker", "", "")])]

    def map(self, name, dev, ro=1, uuid="CRYPT-BITLK-1-x"):
        d = os.path.join(self.sys, f"dm-{len(os.listdir(self.sys))}")
        os.makedirs(os.path.join(d, "dm")), os.makedirs(os.path.join(d, "slaves", os.path.basename(dev)))
        for p, v in (("dm/name", name), ("dm/uuid", uuid), ("ro", ro), ("size", 2048)):
            with open(os.path.join(d, p), "w") as f:
                f.write(f"{v}\n")
        return d

    def unmap(self, name):
        for d in os.listdir(self.sys):
            with open(os.path.join(self.sys, d, "dm/name")) as f:
                if f.read().strip() == name:
                    os.rename(os.path.join(self.sys, d), os.path.join(self.tmp, f"gone-{name}-{len(os.listdir(self.tmp))}"))
                    return

    def ask(self, secret=SECRET, kind="password", part=PID, **more):
        return tdd.handle(dict({"op": "unlock", "part": part, "kind": kind, "secret": secret}, **more))

    def parts(self):
        return {p["id"]: p for p in tdd.view()["drives"][0]["parts"]}

    def restart(self):
        tdd.STATE.update(parts={}, disks={}, events=[])

    def test_a_locked_drive_says_what_opens_it_and_runs_nothing(self):
        self.rec(self.devs)
        p = self.parts()[PID]
        self.assertEqual((p["state"], p["unlock"], p["path"]), ("needs-password", ["password", "recovery-key"], None))
        self.assertEqual((self.fed, self.mounts()), ([], []))
        self.assertIn("/dev/sdi1", self.fake.ro_devs)

    def test_unlock_opens_what_is_inside_read_only_for_good(self):
        self.rec(self.devs)
        r = self.ask()
        self.assertTrue(r["ok"], r)
        outer, inner = r["drives"][0]["parts"]
        self.assertEqual((outer["state"], outer["unlock"]), ("volumes", []))
        self.assertEqual((inner["inside"], inner["state"], inner["fstype"], inner["label"], inner["size"]),
                         (PID, "mounted-ro", "ntfs", "Files", 1 << 20))
        self.assertFalse(inner["can_allow_changes"])
        n = len(self.fake.cmds)
        r = tdd.handle({"op": "allow_changes", "part": inner["id"]})
        self.assertEqual((r["ok"], r["error"]), (False, "read-only-type"))
        self.assertEqual(self.fake.cmds[n:], [])
        self.assertNotIn("--setrw", [w for c in self.fake.cmds for w in c])
        cmd, fed = self.fed[0]
        self.assertEqual(fed, SECRET.encode())
        for w in ("--readonly", "--key-file=-", "--core=0", f"--as={2 << 30}"):
            self.assertIn(w, cmd)

    def test_the_secret_is_nowhere(self):
        self.rec(self.devs)
        self.right = []
        out = [self.ask()]
        self.rc = 1
        out.append(self.ask())
        self.rc = None
        out += [self.ask(kind="recovery-key"), self.ask(kind=SECRET), self.ask(part=PID + "x"), self.ask("\ud800" + SECRET)]
        self.right = [SECRET.encode()]
        out += [self.ask(), self.ask(), tdd.view()]
        with open(tdd.CONF["log"]) as f:
            text = f.read()
        for where in (json.dumps(out, ensure_ascii=False), text, repr(self.fake.cmds), repr([c for c, _ in self.fed]),
                      repr(tdd.STATE), repr(dict(os.environ))):
            self.assertNotIn("mArker", where)

    def test_wrong_password_and_the_limit_on_tries(self):
        self.rec(self.devs)
        clock = [1000.0]
        self.addCleanup(setattr, tdd.time, "monotonic", tdd.time.monotonic)
        tdd.time.monotonic = lambda: clock[0]
        for _ in range(tdd.MISS_MAX):
            r = self.ask("nope")
            self.assertEqual((r["ok"], r["error"]), (False, "wrong-password"))
        n = len(self.fed)
        self.assertEqual(self.ask()["error"], "too-many-tries")
        self.assertEqual(len(self.fed), n)
        clock[0] += tdd.MISS_SPAN + 1
        self.assertTrue(self.ask()["ok"])

    def test_what_cannot_be_asked(self):
        self.rec(self.devs)
        self.ways = {"unlock": ["password"]}
        for bad in ({"part": PID, "kind": "password"}, {"part": PID, "kind": "password", "secret": ""},
                    {"part": PID, "kind": "password", "secret": 7}, {"part": 7, "kind": "password", "secret": "x"},
                    {"part": PID, "kind": ["password"], "secret": "x"}):
            self.assertEqual(tdd.handle(dict(bad, op="unlock"))["error"], "bad-field", bad)
        self.assertEqual(self.ask(part="x")["error"], "unknown")
        tdd.STATE["parts"][PID]["unlock"] = ["recovery-key"]
        self.assertEqual(self.ask()["error"], "bad-field")
        self.assertTrue(self.ask(RECOVERY, "recovery-key")["ok"])
        self.assertEqual(self.ask()["error"], "not-locked")
        self.assertEqual(self.ask(part=PID + "/unlocked")["error"], "not-locked")

    def test_other_answers_of_cryptsetup(self):
        self.rec(self.devs)
        self.err = "This device can't be activated."
        for rc, error in ((1, "unsupported"), (127, "unsupported"), (3, "error"), (-9, "error"), (124, "error"), (5, "busy")):
            self.rc = rc
            r = self.ask()
            self.assertEqual((r["ok"], r["error"]), (False, error), rc)
            self.assertEqual(self.parts()[PID]["state"], "needs-password")

    def test_a_wrong_bitlocker_key_that_ends_with_1(self):
        """cryptsetup 2.7.5 ends with 1 and no word, not with 2, when the last key slot it tried
        was one of this kind (its OpenSSL part gives EINVAL)."""
        self.rec(self.devs)
        self.rc = 1
        self.assertEqual(self.ask()["error"], "wrong-password")
        self.assertEqual(self.ask(RECOVERY, "recovery-key")["error"], "wrong-password")
        self.assertEqual(len(tdd.STATE["parts"][PID]["misses"]), 2)

    def test_a_bitlocker_password_with_other_signs_points_to_the_recovery_key(self):
        """cryptsetup 2.7.5 never takes a right one (it hashes too many bytes of it)."""
        self.rec(self.devs)
        self.right = []
        r = self.ask("anaconda\u00a3")
        self.assertEqual(r["error"], "wrong-password")
        self.assertIn("recovery key", r["message"])
        self.assertNotIn("recovery key", self.ask("anaconda")["message"])

    def test_the_list_answers_while_a_password_is_checked(self):
        self.rec(self.devs)
        inside, go, box = threading.Event(), threading.Event(), {}
        feed = tdd.feed

        def slow(*a):
            inside.set()
            go.wait(10)
            return feed(*a)
        tdd.feed = slow
        t = threading.Thread(target=lambda: box.update(r=self.ask()))
        t.start()
        try:
            self.assertTrue(inside.wait(5))
            self.assertTrue(tdd.handle({"op": "list"})["ok"])
            self.rec(self.devs)
            self.assertEqual(self.ask()["error"], "busy")
            self.assertEqual(tdd.handle({"op": "eject", "disk": DID})["error"], "busy")
        finally:
            go.set()
            t.join(10)
        self.assertTrue(box["r"]["ok"], box)

    def test_pulled_out_while_the_password_is_checked(self):
        self.rec(self.devs)
        feed = tdd.feed

        def pulled(*a):
            self.rec([])
            return feed(*a)
        tdd.feed = pulled
        self.assertEqual(self.ask()["error"], "gone")
        self.assertEqual(tdd.dm_maps(), {})
        self.assertFalse(tdd.UNLOCKING.locked())

    def test_eject_closes_the_volume_then_the_lock(self):
        self.rec(self.devs)
        self.ask()
        self.held = True
        self.assertEqual(tdd.handle({"op": "eject", "disk": DID})["error"], "busy")
        self.held = False
        n = len(self.fake.cmds)
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual((self.fake.mounted, tdd.dm_maps()), ({}, {}))
        self.assertIn("cryptsetup", [c[0] for c in self.fake.cmds[n:]])

    def test_pulled_out_while_open(self):
        self.rec(self.devs)
        self.ask()
        self.rec([])
        self.assertEqual((self.fake.mounted, tdd.dm_maps(), tdd.STATE["parts"]), ({}, {}, {}))
        self.assertIn(["dmsetup", "remove", "--force", "--deferred"], [c[:4] for c in self.fake.cmds])

    def test_restart_while_unlocked_takes_the_map_over(self):
        self.rec(self.devs)
        self.ask()
        (target,), fed = self.fake.mounted, len(self.fed)
        above = tdd.mounted_above
        self.addCleanup(setattr, tdd, "mounted_above", above)
        tdd.mounted_above = lambda dev: [target]
        self.restart()
        self.rec(self.devs)
        p = self.parts()
        self.assertEqual((p[PID]["state"], p[PID + "/unlocked"]["state"]), ("volumes", "mounted-ro"))
        self.assertEqual((len(self.fake.mounted), len(self.fed)), (1, fed))
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(tdd.dm_maps(), {})

    def test_a_map_of_our_name_that_is_not_ours(self):
        name = tdd.lock_names({"id": PID})[0]
        for what in ({"dev": "/dev/sdx9"}, {"ro": 0}, {"uuid": "LVM-abc"}):
            self.restart()
            d = self.map(name, **dict({"dev": "/dev/sdi1"}, **what))
            self.rec(self.devs)
            self.assertEqual(self.parts()[PID]["state"], "needs-password", what)
            self.assertTrue(self.ask()["ok"], what)
            self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
            self.assertEqual(list(tdd.dm_maps()), [name], what)                 # still there, untouched
            os.rename(d, os.path.join(self.tmp, "x" + str(len(os.listdir(self.tmp)))))

    def test_two_drives_with_one_number(self):
        two = [disk("sdi", serial="S1", children=[part("sdi1", "crypto_LUKS", "aa-bb", "")]),
               disk("sdj", serial="S2", children=[part("sdj1", "crypto_LUKS", "aa-bb", "")])]
        mapped = self.map
        self.map = lambda name, dev: mapped(name, dev, uuid="CRYPT-LUKS2-aabb-" + name)
        self.rec(two)
        self.assertEqual(self.ask(part="aa-bb")["error"], "unknown")             # which one?
        self.assertTrue(self.ask(part="sdi-S1/sdi1")["ok"])
        self.assertEqual(tdd.STATE["parts"]["sdj-S2/sdj1"]["state"], "needs-password")
        self.assertTrue(self.ask(part="sdj-S2/sdj1")["ok"])
        self.assertEqual((len(tdd.dm_maps()), len(self.fake.mounted)), (2, 2))

    def test_a_name_that_is_not_utf8(self):
        self.label = "Donn\\xe9es\\x20\\x2f\\x0a"
        self.rec(self.devs)
        r = self.ask()
        self.assertEqual(r["drives"][0]["parts"][1]["label"], "Donn\ufffdes /\n")
        self.assertEqual(r["drives"][0]["parts"][1]["state"], "mounted-ro")

    def test_an_opener_that_fails_stops_no_other_drive(self):
        self.map(tdd.lock_names({"id": PID})[0], "/dev/sdi1")          # from before a restart
        self.blkid = UnicodeDecodeError("utf-8", b"\xe9", 0, 1, "made up")
        self.rec(self.devs + [disk("sdj", serial="S2", children=[part("sdj1", "exfat", "U2", "Plain")])])
        self.assertEqual({k: r["state"] for k, r in tdd.STATE["parts"].items()}, {PID: "error", "sdj-S2/sdj1": "mounted-ro"})
        self.assertIn("plug it in again", tdd.STATE["parts"][PID]["message"])
        self.rec(self.devs[:1])
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertTrue(r["ok"], r)
        self.assertEqual(tdd.dm_maps(), {})

    def test_a_failure_after_the_lock_opened_leaves_it_closed(self):
        self.rec(self.devs)
        self.blkid = ValueError("made up")
        self.assertEqual(self.ask()["error"], "error")
        self.assertEqual((tdd.dm_maps(), tdd.STATE["parts"][PID]["layers"]), ({}, []))
        self.blkid = None
        self.assertTrue(self.ask()["ok"])

    def test_a_map_that_is_not_as_it_should_be_is_closed(self):
        self.rec(self.devs)
        self.pulled = True                      # pulled out as cryptsetup ended
        for _ in range(4):
            self.assertEqual(self.ask()["error"], "error")
            self.assertEqual(tdd.dm_maps(), {})
        self.pulled = False
        self.rec([disk(children=[part("sdi1", "crypto_LUKS", "made-up", "")])])
        self.restart()
        self.rec([disk(children=[part("sdi1", "crypto_LUKS", "made-up", "")])])
        self.assertEqual(self.ask()["error"], "error")                 # its number is another
        self.assertEqual(tdd.dm_maps(), {})

    def test_a_lock_that_could_not_be_closed_is_tried_again(self):
        self.rec(self.devs)
        self.ask()
        self.stuck = True
        self.rec([])
        for d in os.listdir(self.sys):
            for n in os.listdir(os.path.join(self.sys, d, "slaves")):
                os.rmdir(os.path.join(self.sys, d, "slaves", n))
        self.rec([])
        self.assertEqual(len(tdd.dm_maps()), 1)
        n = len(self.fake.cmds)
        self.rec([])                            # not at every look: each try may take seconds
        self.assertEqual([c for c in self.fake.cmds[n:] if c[0] == "dmsetup"], [])
        self.stuck = False
        for k in tdd.LOCKS_LEFT:
            tdd.LOCKS_LEFT[k] = 0
        self.rec([])
        self.assertEqual(tdd.dm_maps(), {})

    def test_a_lock_that_is_being_made_is_not_swept_away(self):
        self.rec(self.devs)
        feed = tdd.feed

        def half(cmd, *a):
            d = self.map(cmd[-1], "/dev/sdi1")
            os.rmdir(os.path.join(d, "slaves", "sdi1"))                 # it has no table yet
            tdd.sweep_locks()
            self.assertEqual(list(tdd.dm_maps()), [cmd[-1]])
            self.unmap(cmd[-1])
            return feed(cmd, *a)
        tdd.feed = half
        self.assertTrue(self.ask()["ok"])

    def test_the_slots_that_fit_are_tried_one_by_one(self):
        self.ways = {"unlock": ["password"], "memory": 1 << 20, "slots": ["1", "4"]}
        mapped = self.map
        self.map = lambda name, dev: mapped(name, dev, uuid="CRYPT-LUKS2-aabb-" + name)
        self.rec([disk(children=[part("sdi1", "crypto_LUKS", "aa-bb", "")])])
        self.assertEqual(self.ask("nope")["error"], "wrong-password")
        self.assertEqual([[w for w in c if w.startswith("--key-slot")] for c, _ in self.fed], [["--key-slot=1"], ["--key-slot=4"]])
        self.assertTrue(self.ask()["ok"])
        self.assertEqual(len(self.fed), 3)

    def test_too_little_memory_is_said_so(self):
        self.rec([disk(children=[part("sdi1", "crypto_LUKS", "aa-bb", "")])])
        self.rc, self.err = 1, "Keyslot open failed."
        self.assertIn("memory", self.ask()["message"])

    def test_what_is_mounted_above_a_lock(self):
        """Through maps of ours above it (part 1's write guard), at a restart and when it is gone."""
        lock = tdd.lock_names({"id": PID})[0]
        low = self.map(lock, "/dev/sdi1")
        self.map("tidydrive-ro-x", "/dev/" + os.path.basename(low), uuid="tidydrive-ro-x")
        self.map("theirs", "/dev/" + os.path.basename(low), uuid="LVM-x")
        info = os.path.join(self.tmp, "mountinfo")
        inside = os.path.join(tdd.CONF["root"], "Files (1)")
        with open(info, "w") as f:
            f.write(f"40 1 252:1 / {inside.replace(' ', chr(92) + '040')} ro - ntfs3 /dev/mapper/tidydrive-ro-x ro\n"
                    "41 1 252:2 / /srv/x rw - ext4 /dev/mapper/theirs rw\n42 1 8:1 / /srv/y rw - ext4 /dev/sdi1 rw\n"
                    "43 1 0:5 / /proc rw - proc proc rw\n")
        real = open
        tdd.open = lambda p, *a, **k: real(info if p == "/proc/self/mountinfo" else p, *a, **k)
        self.addCleanup(delattr, tdd, "open")
        self.assertEqual(tdd.mounted_above("/dev/mapper/" + lock), [inside])
        self.assertEqual(tdd.mounted_above("/dev/sdi1"), [inside, "/srv/y"])
        self.assertEqual(tdd.mounted_above("/dev/mapper/none"), [])
        self.fake.mounted[inside] = {"fstype": "ntfs3", "rw": False}
        self.rec(self.devs)                     # restarted: taken over where it is, not opened again
        self.assertEqual((self.parts()[PID + "/unlocked"]["state"], self.mounts()), ("mounted-ro", []))
        self.restart()
        os.rmdir(os.path.join(low, "slaves", "sdi1"))
        n = len(self.fake.cmds)
        tdd.sweep_locks()
        self.assertEqual([c[-1] for c in self.fake.cmds[n:] if c[0] in ("umount", "dmsetup")], [inside, "tidydrive-ro-x", lock])
        self.assertEqual(list(tdd.dm_maps()), ["theirs"])

    def test_nothing_here_opens_it(self):
        self.ways = {"words": "bitlocker-tpm"}
        self.rec(self.devs)
        p = self.parts()[PID]
        self.assertEqual((p["state"], p["unlock"], p["message"]), ("locked", [], tdd.LOCK_WORDS["bitlocker-tpm"]))
        self.assertTrue(tdd.view()["drives"][0]["can_eject"])
        self.assertEqual(self.ask()["error"], "not-locked")

    def test_the_servers_own_lock_is_left_alone(self):
        with open(tdd.CONF["fstab"], "a") as f:
            f.write("UUID=LUKS-1 /x ext4 nofail 0 0\n")
        self.rec([disk(children=[part("sdi1", "crypto_LUKS", "LUKS-1", ""),
                                 part("sdi2", "crypto_LUKS", "LUKS-2", "", children=[
                                     {"name": "secret", "path": "/dev/mapper/secret", "type": "crypt", "mountpoints": [None]}])])])
        self.assertEqual([p["state"] for p in self.parts().values()], ["server", "server"])
        self.assertEqual(self.ask()["error"], "not-locked")

    def test_a_lock_left_by_a_drive_pulled_while_the_helper_was_down(self):
        d = self.map(tdd.lock_names({"id": PID})[0], "/dev/sdi1")
        self.map("theirs", "/dev/sdx1")
        tdd.sweep_locks()
        self.assertEqual(len(tdd.dm_maps()), 2)
        os.rmdir(os.path.join(d, "slaves", "sdi1"))
        tdd.sweep_locks()
        self.assertEqual(list(tdd.dm_maps()), ["theirs"])


class Programs(unittest.TestCase):
    def test_run_never_raises_on_what_a_program_prints(self):
        rc, out, _ = RUN(["printf", r"Donn\351es"])
        self.assertEqual((rc, out), (0, "Donn\ufffdes"))

    def test_the_programs_are_checked_for(self):
        with open(os.path.join(td.HERE, "..", "install.sh")) as f:
            text = f.read()
        self.assertIn("command -v cryptsetup", text)
        self.assertIn("command -v dmsetup", text)


class Wire(unittest.TestCase):
    def ask(self, data):
        a, b = socket.socketpair()
        self.addCleanup(setattr, tdd, "peer_ok", tdd.peer_ok)
        tdd.peer_ok = lambda c: True
        tdd.CLIENTS.acquire()
        t = threading.Thread(target=tdd.client, args=(b,))
        t.start()
        with a:
            a.sendall(data)
            a.shutdown(socket.SHUT_WR)
            out = a.makefile().readline()
        t.join(10)
        return out

    def test_a_line_that_cannot_be_read_is_not_repeated(self):
        line = json.dumps({"op": "unlock", "part": PID, "kind": "password", "secret": SECRET}).encode()
        for data in (line[:-3] + b"\n", line[:-2] + b"\xff\"}\n", line[:-2] + b"x" * 9000 + b"\"}\n", b"[" * 4000 + b"\n"):
            out = self.ask(data)
            self.assertEqual(json.loads(out), {"ok": False, "error": "internal", "message": "The request could not be read."})

    def test_a_long_request_in_pieces(self):
        self.assertEqual(json.loads(self.ask(b'{"op":"x"' + b" " * 3000 + b"}\n"))["error"], "bad-op")

    def test_feed_gives_the_exact_bytes_through_a_pipe(self):
        rc, err = tdd.feed(["sh", "-c", "sha256sum >&2; exit 2"], bytearray(SECRET, "utf-8"), 10)
        self.assertEqual((rc, err.split()[0]), (2, hashlib.sha256(SECRET.encode()).hexdigest()))
        self.assertEqual(tdd.feed(["sleep", "9"], bytearray(b"x"), 0.2)[0], 124)
        t = tdd.time.monotonic()                # a killed one is waited for, but not for ever
        self.assertEqual(tdd.feed(["sh", "-c", "sleep 9"], bytearray(b"x"), 0.2)[0], 124)
        self.assertLess(tdd.time.monotonic() - t, 6)
        self.assertEqual(tdd.feed(["/no/such"], bytearray(b"x"), 1)[0], 127)


if __name__ == "__main__":
    unittest.main()
