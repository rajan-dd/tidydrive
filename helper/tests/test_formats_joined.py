"""The parts of the drive formats update together: what one part keeps about a drive must not
trip another part. Commands are faked as in the parts' own tests."""
import ast
import os
import threading
import time
import unittest

import test_formats_1 as f1
import test_formats_3 as f3
import test_formats_4 as f4
from test_drives import DID, PID, disk, part, tdd


class SetsOfTwoKinds(f4.SetsBase):
    def test_btrfs_and_lvm_sets_that_are_not_whole_in_one_list(self):
        """Both parts keep notes of a set; the list, and the next looks, must take each for its own."""
        a = self.at("sdj1")
        with open(a, "wb") as f:
            f.write(f1.btrfs(2, 1))
        one = disk("sdj", serial="Ssdj", children=[dict(part("sdj1", "btrfs", "SET", "Pool"), path=a)])
        lvs = {"root": f4.linear(0, 10, "pv1", 0)}
        text = f4.group("vg", f4.uid("vg1"), {"pv0": f4.uid("pvA"), "pv1": f4.uid("pvB")}, lvs)
        f4.lvm_drive(self.at("sdi1"), f4.uid("pvA"), text)
        two = self.usb("sdi", fstype="LVM2_member")
        for _ in range(3):
            self.rec([one] + two)
            self.assertEqual(self.states(), {"sdj1": "set-incomplete", "sdi1": "set-incomplete"})
        words = {p["set"] for p in self.parts().values()}
        self.assertEqual(len(words), 2)
        self.assertNotIn(None, words)
        self.rec([one])
        self.assertEqual(self.states(), {"sdj1": "set-incomplete"})


class Silent(f1.Kit):
    """A drive that does not answer: a device that nobody can open (a pipe without a writer), a blkid
    that hangs. Whatever part of the helper asks it, there is one wait, and not with LOCK held."""

    def setUp(self):
        super().setUp()
        tdd.LOOKS.clear()
        self.addCleanup(tdd.LOOKS.clear)
        self.patch("LOOK_WAIT", .2)
        self.patch("LOOK_LIMIT", .6)
        self.go, self.pipe = threading.Event(), os.path.join(self.tmp, "pipe")
        os.mkfifo(self.pipe)
        self.addCleanup(self.wake)
        self.asked = []

    def wake(self):
        self.go.set()
        os.close(os.open(self.pipe, os.O_RDWR | os.O_NONBLOCK))

    def hang(self):
        self.asked.append(1)
        self.go.wait(20)
        return 0, "ID_FS_TYPE=ext4\nID_FS_UUID_ENC=U-9\nID_FS_LABEL_ENC=Late\n"

    def drive(self, n, fstype, **more):
        return [disk(children=[dict(part(f"sdi{i}", fstype, f"U{i}" if fstype else None, None), path=self.pipe, **more)
                               for i in range(1, n + 1)])]

    def rounds(self, devs):
        """Looks until nothing is new; the longest look in seconds."""
        longest = 0
        for _ in range(60):
            t = time.monotonic()
            self.rec(devs)
            longest = max(longest, time.monotonic() - t)
            self.assertLess(longest, 3)
            if not any(r["state"] == "new" for r in tdd.STATE["parts"].values()):
                return longest
            time.sleep(.05)
        self.fail("still not looked at")

    def words(self):
        return {(r["state"], r["message"]) for r in tdd.STATE["parts"].values()}

    def test_parts_without_a_name(self):
        self.told[self.pipe] = self.hang
        self.rounds(self.drive(128, None))
        self.assertEqual(len(self.asked), 1)
        self.assertEqual({w[0] for w in self.words()}, {"error"})

    def test_formats_that_are_looked_into_before_they_open(self):
        for fstype in ("ext4", "f2fs", "btrfs", "crypto_LUKS", "BitLocker", "LVM2_member", "linux_raid_member"):
            with self.subTest(fstype):
                tdd.STATE.update(parts={}, disks={})
                tdd.LOOKS.clear()
                before = threading.active_count()
                self.rounds(self.drive(20, fstype))
                self.assertLessEqual(threading.active_count(), before + 1)
                self.assertEqual(self.mounts(), [])
                # never "damaged", and no other words that blame the drive's content
                self.assertEqual(self.words(), {(tdd.NOT_READ[0], tdd.NOT_READ[2])})

    def test_a_mount_that_hangs_is_tried_once(self):
        fake, tried = tdd.run, []

        def run(cmd, timeout=60):
            if cmd[0] in ("mount", "fsapfsmount"):
                tried.append(cmd)
                return 124, "", "timed out after 60s"
            return fake(cmd, timeout)
        self.patch("run", run)
        self.rec([disk(children=[part(f"sdi{i}", "exfat", f"U{i}", "") for i in range(1, 21)])])
        self.assertEqual(len(tried), 1)
        self.assertEqual(self.words(), {(tdd.NOT_READ[0], tdd.NOT_READ[2])})

    def test_a_late_answer_opens_the_drive_after_all(self):
        self.told[self.pipe] = self.hang
        devs = self.drive(1, None)
        self.rounds(devs)
        self.assertEqual(self.one()["state"], "error")
        self.assertFalse(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.patch("SAYS", {})                              # (the pipe has nothing to read)
        self.go.set()
        p = self.until(devs, state="error")
        p = self.until(devs) if p["state"] == "new" else p
        self.assertEqual((p["state"], p["label"]), ("mounted-ro", "Late"))

    def test_one_reset_of_the_drive_is_waited_out(self):
        """The kernel gives a disk 30 s for one command; no wait here holds LOCK."""
        self.doCleanups()
        self.assertGreaterEqual(tdd.LOOK_LIMIT, 45)

    def test_a_program_cut_off_is_no_answer(self):
        self.told[self.pipe] = (124, "")
        self.rounds(self.drive(1, None))
        self.assertEqual(self.one()["state"], "error")

    def test_eject_while_the_drive_is_read_blames_nobody(self):
        self.patch("LOOK_LIMIT", 60)
        self.told[self.pipe] = self.hang
        self.patch("dev_users", lambda devs: ["blkid"])     # our own
        self.rec(self.drive(1, None))
        got = [tdd.handle({"op": "eject", "disk": DID})]
        tdd.LOOKS.clear()                                   # a disc is read by a thread of its own
        tdd.STATE["parts"][PID]["job"] = tdd.Job(lambda: self.go.wait(20))
        got.append(tdd.handle({"op": "eject", "disk": DID}))
        for g in got:
            self.assertEqual((g["ok"], g["error"]), (False, "busy"))
            self.assertIn("Try again in a moment", g["message"])


class PluggedInAgain(f1.Kit):
    """Between two looks, or while the helper was down, the drive under a name can be another one."""

    def setUp(self):
        super().setUp()
        tdd.LOOKS.clear()
        self.addCleanup(tdd.LOOKS.clear)
        self.seq, self.name, self.dev = "7", "Asha", self.file("sdi1", bytes(4096))
        self.patch("disc_seq", lambda d: self.seq)
        self.patch("disk_seq", lambda name: self.seq or "0")
        self.patch("disks_here", lambda: {self.seq})
        self.addCleanup(setattr, tdd.shutil, "which", tdd.shutil.which)
        tdd.shutil.which = lambda n: "/usr/bin/" + n
        fake = tdd.run

        def run(cmd, timeout=60):
            out = fake(cmd, timeout)
            if cmd[0] == "fsapfsmount":
                self.fake.mounted[cmd[-1]] = {"fstype": "fuse", "rw": False, "source": cmd[cmd.index("-X") + 1].split("fsname=")[1]}
            return out
        self.patch("run", run)

    def mac(self):
        return [disk(children=[dict(part(fstype="apfs", uuid="U-" + self.name, label=self.name), path=self.dev)])]

    def test_a_silent_drive_gets_a_new_chance(self):
        devs = [disk(children=[part()])]
        self.rec([disk(children=[])])
        tdd.drive_is_silent(DID)
        self.rec(devs)
        self.assertEqual(self.one()["state"], "error")
        self.seq = "8"
        self.rec(devs)
        self.assertEqual(self.one()["state"], "mounted-ro")

    def test_another_drive_in_the_dock_between_two_looks(self):
        self.rec([disk(children=[part(label="Old", uuid="A")])])
        old = tdd.STATE["parts"][PID]["path"]
        self.seq = "8"
        self.rec([disk(children=[part(label="New", uuid="B")])])
        p = self.one()
        self.assertEqual((p["state"], p["label"], p["uuid"]), ("mounted-ro", "New", "B"))
        self.assertNotIn(old, self.fake.mounted)

    def test_a_drive_that_stays_is_left_as_it_is(self):
        devs = [disk(children=[part()])]
        self.rec(devs)
        self.rec(devs)
        self.seq = None                                     # not told this once
        self.rec(devs)
        self.assertEqual((self.one()["state"], len(self.mounts()), self.cmds("umount")), ("mounted-ro", 1, []))

    def test_a_reader_that_stopped_before_is_not_held_against_the_next(self):
        self.rec(self.mac())
        tdd.STOPPED.add(tdd.STATE["parts"][PID]["path"])    # the list saw it; then the drive was unplugged
        self.addCleanup(tdd.STOPPED.clear)
        self.rec([])
        for _ in range(3):
            self.rec(self.mac())
            self.assertEqual(self.one()["state"], "mounted-ro")

    def test_after_a_restart_another_drive_never_shows_the_first_ones_files(self):
        for name in ("Sam", "Asha"):                        # another drive; a copy of the first
            with self.subTest(name):
                self.seq, self.name = "7", "Asha"
                self.fake.mounted.clear()
                tdd.STATE.update(parts={}, disks={})
                self.rec(self.mac())
                asha = dict(self.fake.mounted)
                self.seq, self.name = "8", name
                tdd.STATE.update(parts={}, disks={})
                self.rec(self.mac())
                path = tdd.STATE["parts"][PID]["path"]
                self.assertIn(path, self.fake.mounted)
                self.assertNotIn(path, asha)
        # and the same drive keeps its place
        n = len(self.mounts())
        tdd.STATE.update(parts={}, disks={})
        tdd.cleanup_stale()
        self.rec(self.mac())
        self.assertEqual((self.one()["state"], len(self.mounts())), ("mounted-ro", n))

    def test_the_start_closes_what_a_drive_that_went_has_left(self):
        at = os.path.join(tdd.CONF["root"], "Asha")
        for source, stays in (("apfs@/dev/null:7", True), ("apfs@/dev/null:8", False), ("reiserfs-unclean@/dev/null:8", False),
                              ("apfs@/dev/null:0", True), ("/dev/null", True), ("reiserfs@/dev/not-there:7", False)):
            self.fake.mounted.update({at: {"fstype": "fuse", "rw": False, "source": source}})
            tdd.cleanup_stale()
            self.assertEqual(at in self.fake.mounted, stays, source)
        self.patch("disks_here", lambda: None)              # cannot be told: nothing is closed
        self.fake.mounted[at] = {"fstype": "fuse", "rw": False, "source": "apfs@/dev/null:8"}
        tdd.cleanup_stale()
        self.assertIn(at, self.fake.mounted)


class LockOnASet(f3.Locks):
    """A lock that lies on a map of the helper's own: on a volume of a volume group."""

    def test_the_lock_is_found_though_its_device_is_no_link(self):
        """Made without udev's rules /dev/mapper/NAME is a device node; the kernel calls it dm-N."""
        rec = {"id": PID + "/root", "uuid": "", "fstype": "BitLocker", "dev": "/dev/mapper/tidydrive-lvm-x"}
        self.map("tidydrive-lvm-x", "/dev/sdi1", uuid="x")
        name = tdd.lock_names(rec)[0]
        self.map(name, "/dev/dm-0")
        self.addCleanup(setattr, tdd, "kname", tdd.kname)
        tdd.kname = lambda dev: "dm-0" if dev == rec["dev"] else os.path.basename(dev)
        self.assertEqual(tdd.our_lock(rec, tdd.dm_maps()), name)

    @unittest.skipUnless(hasattr(tdd, "alive"), "J3: waits for `alive` of part 1")
    def test_pulled_out_while_the_helper_was_down(self):
        d = self.map("tidydrive-lvm-x", "/dev/sdi1", uuid="x")
        self.map(tdd.MINE + "lock-0123", "/dev/dm-0")
        tdd.sweep_locks()
        self.assertEqual(len(tdd.dm_maps()), 2)             # the drive is here: left alone
        os.rmdir(os.path.join(d, "slaves", "sdi1"))
        tdd.sweep_locks()
        self.assertEqual(set(tdd.dm_maps()), {"tidydrive-lvm-x"})       # `tidy_sets` closes that one, now that it is free


# Only what is new here is run again, not the lock tests of part 3.
for _name in [n for n in dir(f3.Locks) if n.startswith("test_")]:
    setattr(LockOnASet, _name, None)


class GuardAndLockOnASet(f4.SetsBase):
    """review 4-sets-2, 1 to 3 and 7: a volume group with an NTFS volume that was not closed properly
    (behind its write guard) and a locked volume, over restarts of the helper. A made-up kernel: maps
    lie on each other in a made-up /sys, and one that something lies on, or that is mounted, stays."""

    def setUp(self):
        super().setUp()
        self.sys = self.at("sys")
        os.makedirs(self.sys)
        self.count, self.deferred = 0, set()
        with open(self.at("sizes"), "w") as f:
            f.write("2048")
        for n, v in (("SYS_BLOCK", self.sys), ("map_there", lambda name: name in tdd.dm_maps()), ("on_disk_unclean", lambda dev, t: True),
                     ("kname", lambda dev: tdd.dm_maps().get(os.path.basename(dev), {"dm": os.path.basename(dev)})["dm"]),
                     ("lock_ways", lambda rec: {"unlock": ["password"], "memory": 1 << 20}), ("feed", self.feed), ("raw_mounts", lambda top=None: set())):
            self.patch(n, v)
        tdd.OPENERS["crypto_LUKS"] = tdd.open_locked
        which = tdd.shutil.which
        tdd.shutil.which = lambda n: "/usr/sbin/" + n
        self.addCleanup(setattr, tdd.shutil, "which", which)
        base = tdd.run

        def run(cmd, timeout=60):
            if cmd[0] in ("dmsetup", "cryptsetup"):
                self.fake.cmds.append(cmd)
                return self.dm(cmd)
            if cmd[0] == "blkid":
                fstype = {"win": "ntfs", "safe": "crypto_LUKS"}.get(self.vol(cmd[-1]), "ntfs")
                return 0, f"ID_FS_TYPE={fstype}\nID_FS_UUID_ENC=U-{fstype}\nID_FS_LABEL_ENC={self.vol(cmd[-1])}\n", ""
            out = base(cmd, timeout)
            if cmd[0] == "mount" and out[0] == 0:
                self.fake.mounted[cmd[-1]]["source"] = cmd[6]
            if cmd[0] == "umount":
                self.settle_deferred()
            return out
        tdd.run = run
        real = os.path.exists
        os.path.exists = lambda p: os.path.basename(p) in tdd.dm_maps() if str(p).startswith("/dev/mapper/") else real(p)
        self.addCleanup(setattr, os.path, "exists", real)
        tdd.mounted_at = self.keep["mounted_at"]

        def opened(p, *a, **k):
            if p == "/proc/self/mountinfo":
                with open(self.at("mi"), "w") as f:
                    for at, m in self.fake.mounted.items():
                        f.write(f"1 2 0:9 / {at.replace(' ', chr(92) + '040')} ro - {m['fstype']} {m['source']} ro\n")
                p = self.at("mi")
            elif str(p).startswith("/sys/class/block/") and str(p).endswith("/size"):
                p = self.at("sizes")
            return open(p, *a, **k)
        tdd.open = opened
        self.addCleanup(tdd.__dict__.pop, "open", None)
        a = f4.uid("pvA")
        self.lvs = {"win": f4.linear(0, 1, "pv0", 0), "safe": f4.linear(0, 1, "pv0", 1)}
        f4.lvm_drive(self.at("sdi1"), a, f4.group("x", f4.uid("vg1"), {"pv0": a}, self.lvs))
        self.usb1 = self.usb("sdi", fstype="LVM2_member")
        os.makedirs(self.at("sys/sdi1"))

    def vol(self, dev):
        return {tdd.map_name("lvm", [f"0 8192 linear sdi1 {2048 + 8192 * i}"]): n for i, n in enumerate(("win", "safe"))}.get(os.path.basename(dev), "inside")

    def add(self, name, on, uuid=""):
        d = os.path.join(self.sys, f"dm-{self.count}")
        self.count += 1
        os.makedirs(d + "/dm")
        os.makedirs(d + "/slaves")
        os.symlink(os.path.join(self.sys, on), f"{d}/slaves/{on}")
        for p, v in (("dm/name", name), ("dm/uuid", uuid), ("ro", 1), ("size", 2048)):
            with open(os.path.join(d, p), "w") as f:
                f.write(f"{v}\n")

    def feed(self, cmd, secret, timeout):
        self.add(cmd[-1], tdd.kname(cmd[-2]), "CRYPT-LUKS2-Ucrypto_LUKS-x")
        return 0, ""

    def used(self, name):
        maps = tdd.dm_maps()
        return any(maps[name]["dm"] in m["on"] for m in maps.values()) or any(m["source"] == "/dev/mapper/" + name for m in self.fake.mounted.values())

    def drop(self, name):
        import shutil
        shutil.rmtree(os.path.join(self.sys, tdd.dm_maps()[name]["dm"]))
        self.settle_deferred()

    def settle_deferred(self):
        for n in sorted(self.deferred):
            if n in tdd.dm_maps() and not self.used(n):
                self.deferred.discard(n)
                self.drop(n)

    def dm(self, cmd):
        maps = tdd.dm_maps()
        if cmd[1] == "create":
            name, table = (cmd[-1].split(",")[0], cmd[-1]) if "--concise" in cmd else (cmd[2], cmd[-1])
            self.add(name, tdd.kname(table.split(" linear ")[-1].split()[0] if "--concise" in cmd else table.split()[3]))
        elif cmd[1] in ("remove", "close"):
            if cmd[-1] not in maps:
                return 1, "", "no such device"
            if self.used(cmd[-1]):
                if "--deferred" not in cmd:
                    return 1, "", "busy"
                self.deferred.add(cmd[-1])
            else:
                self.drop(cmd[-1])
        return 0, "", ""

    def restart(self, devs):
        tdd.STATE.update(parts={}, disks={}, events=[])
        tdd.LEFT.clear()
        tdd.LOOKS.clear()
        tdd.LOCKS_LEFT.clear()
        tdd.SWEEP["done"] = False
        self.devs = devs
        for start in (tdd.sweep_locks, tdd.cleanup_stale):
            start()
        for _ in range(3):
            self.rec(devs)

    def open_both(self):
        for _ in range(2):
            self.rec(self.usb1)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/win": "mounted-ro", "sdi1/safe": "needs-password"})
        r = tdd.handle({"op": "unlock", "part": "sdi-Ssdi/sdi1/safe", "kind": "password", "secret": "made up"})
        self.assertTrue(r["ok"], r)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/win": "mounted-ro", "sdi1/safe": "volumes", "sdi1/safe/unlocked": "mounted-ro"})
        self.assertEqual(len(tdd.dm_maps()), 5)            # two volumes, a lock, and a guard for each NTFS

    def test_a_restart_takes_over_and_eject_closes_all(self):
        self.open_both()
        was, maps, paths = dict(self.fake.mounted), set(tdd.dm_maps()), {k: p["path"] for k, p in self.parts().items()}
        for _ in range(2):
            self.restart(self.usb1)
            self.assertEqual((self.fake.mounted, set(tdd.dm_maps())), (was, maps))
            self.assertEqual({k: p["path"] for k, p in self.parts().items()}, paths)
        r = tdd.handle({"op": "eject", "disk": "sdi-Ssdi"})
        self.assertTrue(r["ok"], r)
        self.assertEqual((self.fake.mounted, tdd.dm_maps()), ({}, {}))

    def test_pulled_out(self):
        self.open_both()
        self.pull()
        for _ in range(3):
            self.rec([])
        self.assertEqual((self.fake.mounted, tdd.dm_maps(), tdd.LEFT), ({}, {}, []))
        self.assertEqual(os.listdir(tdd.CONF["root"]), [])          # no empty folders stay either

    def test_pulled_out_while_the_helper_was_down(self):
        self.open_both()
        self.pull()
        self.restart([])
        self.assertEqual((self.fake.mounted, tdd.dm_maps(), tdd.LEFT), ({}, {}, []))
        self.assertEqual(os.listdir(tdd.CONF["root"]), [])          # no empty folders stay either

    def pull(self):
        os.rmdir(self.at("sys/sdi1"))

        real, isdir = os.listdir, os.path.isdir
        os.listdir = lambda p=".": sorted(tdd.dm_maps()) if p == "/dev/mapper" else real(p)
        os.path.isdir = lambda p: p == "/dev/mapper" or isdir(p)
        self.addCleanup(setattr, os, "listdir", real)
        self.addCleanup(setattr, os.path, "isdir", isdir)


class Names(unittest.TestCase):
    def test_no_two_parts_use_one_name(self):
        """The helper is one file: a name set twice at its top level would silently be the later one."""
        seen, twice = set(), []
        with open(tdd.__file__) as f:
            for n in ast.parse(f.read()).body:
                names = [n.name] if isinstance(n, (ast.FunctionDef, ast.ClassDef)) else [
                    x.id for t in getattr(n, "targets", []) for x in ast.walk(t)
                    if isinstance(x, ast.Name) and isinstance(x.ctx, ast.Store)]
                twice += [x for x in names if x in seen]
                seen.update(names)
        self.assertEqual(twice, [])


if __name__ == "__main__":
    unittest.main()
