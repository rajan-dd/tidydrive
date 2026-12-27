"""Private folders on Linux drives: such a drive is opened at a place only root can reach and shown
at its target by bindfs, read-only, with every file as TidyDrive's. Every system command is faked
(test_drives.py). What the kernel and bindfs really do is tested in a guest."""
import io
import os
import shutil
import tempfile
import unittest
from unittest import mock

from test_drives import DID, PID, Base, Fake, disk, part, tdd

REAL = {n: getattr(tdd, n, None) for n in ("raw_mounts", "our_mounts", "disk_seq", "disks_here", "show_programs")}

OWN = sorted(t for t, f in tdd.FORMATS.items() if f["owners"] == "own")


class Shown(Fake):
    """The fake commands, with bindfs: `raws` = the kernel's mounts at raw places, `programs` =
    the bindfs programs that run (raw place -> target)."""

    def __init__(self):
        super().__init__()
        self.raws, self.programs, self.bindfs_fails, self.raw_busy, self.stuck = {}, {}, None, 0, False
        self.place, self.bind_fails = None, False
        self.raw_stays, self.silent = False, False

    def __call__(self, cmd, timeout=60):
        if cmd[0] == "mount" and cmd[-1].startswith(tdd.RAW + "/"):
            r = super().__call__(cmd, timeout)
            m = self.mounted.pop(cmd[-1], None)
            if m:
                assert os.path.isdir(cmd[-1])
                self.raws[cmd[-1]] = cmd[-2]
            return r
        if cmd[0] == "/usr/bin/bindfs":
            self.cmds.append(cmd)
            if self.bindfs_fails:
                return self.bindfs_fails
            raw, target = cmd[-2:]
            assert raw in self.raws and os.path.isdir(target) and target == tdd.show_place()
            self.place, self.programs[raw] = raw, target
            return 0, "", ""
        if cmd[:2] == ["mount", "--bind"]:
            self.cmds.append(cmd)
            if self.bind_fails:
                return 32, "", "no"
            assert cmd[-2] == tdd.show_place() and self.place and os.path.isdir(cmd[-1])
            assert {"ro", "nodev", "nosuid", "noexec", "nosymfollow"} == set(cmd[3].split(","))
            self.mounted[cmd[-1]] = {"fstype": "fuse", "rw": False, "source": self.place}
            return 0, "", ""
        if cmd[0] == "umount" and cmd[-1] == tdd.show_place():
            self.cmds.append(cmd)
            if self.place not in [m.get("source") for m in self.mounted.values()] and not self.stuck:
                self.programs.pop(self.place, None)
            self.place = None
            return 0, "", ""
        if cmd[0] == "umount" and cmd[-1] in self.raws:
            self.cmds.append(cmd)
            if self.raw_stays or cmd[1] != "-l" and (self.raw_busy or cmd[-1] in self.programs):
                return 32, "", "target is busy"
            del self.raws[cmd[-1]]
            return 0, "", ""
        if cmd[0] == "umount":
            source = self.mounted.get(cmd[-1], {}).get("source")
            r = super().__call__([cmd[0], "-l", cmd[-1]] if cmd[1] == "-f" else cmd, timeout)
            self.cmds[-1] = cmd
            if r[0] == 0 and not self.stuck:
                self.programs.pop(source, None)            # it ends by itself
            return r
        if cmd[0] == "fuser" and self.silent:
            self.cmds.append(cmd)
            return 124, "", "timed out"
        return super().__call__(cmd, timeout)


class WithBindfs(Base):
    def setUp(self):
        super().setUp()
        self.fake = Shown()
        tdd.run = self.fake
        self.seqs = {"sdi": "7", "sdj": "8"}
        self.killed = []

        def kill(pid, sig):
            self.killed.append(pid)
            self.fake.programs.pop(pid, None)
        new = {"RAW": os.path.join(self.tmp, "run", "raw"), "bindfs_program": lambda: "/usr/bin/bindfs",
               "raw_mounts": lambda top=None: {tdd.show_place()} if top and self.fake.place else set(self.fake.raws), "disk_seq": lambda name: self.seqs.get(name, "0"),
               "disks_here": lambda: set(self.seqs.values()),
               "show_programs": lambda raw: [raw] if raw in self.fake.programs else []}
        for name, value in new.items():
            self.addCleanup(setattr, tdd, name, getattr(tdd, name, None))
            setattr(tdd, name, value)
        self.addCleanup(setattr, tdd.os, "kill", os.kill)
        tdd.os.kill = kill

    def devs_now(self, fstype="ext4"):
        """What lsblk says: the device is mounted at its raw place."""
        return [disk(children=[part(fstype=fstype, mps=list(self.fake.raws) or None)])]

    def look(self, fstype="ext4"):
        self.rec(self.devs_now(fstype))
        return tdd.STATE["parts"][PID]

    def restart(self):
        tdd.STATE.update(parts={}, disks={}, events=[])
        tdd.cleanup_stale()
        tdd.cleanup_shown()

    def bindfs(self):
        return [c for c in self.fake.cmds if c[0] == "/usr/bin/bindfs"]


class Folders(WithBindfs):
    def test_empty_folders_of_drives_that_were_open_when_the_power_went(self):
        root = tdd.CONF["root"]
        os.makedirs(os.path.join(root, "Old (1234-ABC)"))
        os.makedirs(os.path.join(root, "Full (1)", "kept"))
        os.makedirs(os.path.join(root, "Open (2)"))
        with mock.patch.object(tdd, "our_mounts", lambda: {os.path.join(root, "Open (2)"): {}}):
            tdd.cleanup_folders()
        self.assertEqual(sorted(os.listdir(root)), ["Full (1)", "Open (2)"])
        self.assertTrue(os.path.isdir(os.path.join(root, "Full (1)", "kept")))


class Opens(WithBindfs):
    def test_every_format_with_owners_is_shown_as_tidydrives(self):
        for t in OWN:
            with self.subTest(t):
                self.tearDown()
                self.setUp()
                r = self.look(t)
                self.assertEqual(r["state"], "mounted-ro")
                (raw, dev), = self.fake.raws.items()
                self.assertEqual((dev, list(self.fake.mounted)), ("/dev/sdi1", [r["path"]]))
                self.assertIn("nosymfollow", self.mounts()[0][5].split(","))
                cmd, = self.bindfs()
                self.assertEqual(cmd[-2:], [raw, tdd.show_place()])
                self.assertIsNone(self.fake.place)
                self.assertIn("-r", cmd)
                for w in ("--force-user=102001", "--force-group=103001", "--perms=a=,u=rD"):
                    self.assertIn(w, cmd)
                for w in ("ro", "nodev", "nosuid", "noexec"):
                    self.assertIn(w, cmd[cmd.index("-o") + 1].split(","))

    def test_only_root_reaches_the_raw_place(self):
        self.look()
        for d in (os.path.dirname(tdd.RAW), tdd.RAW, *self.fake.raws):
            self.assertEqual(os.stat(d).st_mode & 0o7777, 0o700, d)

    def test_windows_formats_are_not_shown_through_anything(self):
        for t in ("ntfs", "exfat", "vfat"):
            self.tearDown()
            self.setUp()
            r = self.look(t)
            self.assertEqual((self.fake.raws, self.bindfs(), self.mounts()[0][-1]), ({}, [], r["path"]), t)

    def test_without_bindfs_it_opens_as_before(self):
        tdd.bindfs_program = lambda: None
        r = self.look()
        self.assertEqual((r["state"], self.fake.raws, self.mounts()[0][-1]), ("mounted-ro", {}, r["path"]))
        self.assertNotIn("nosymfollow", self.mounts()[0][5])
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])

    def test_a_refused_mount_or_program_leaves_nothing(self):
        for what in ("mount", "bindfs", "bindfs late", "bind"):
            with self.subTest(what):
                self.tearDown()
                self.setUp()
                if what == "mount":
                    self.fake.fail_mount = "bad superblock"
                elif what == "bind":
                    self.fake.bind_fails = True
                else:
                    self.fake.bindfs_fails = (124 if "late" in what else 1, "", "fuse: no")
                r = self.look()
                self.assertEqual((r["state"], r["path"]), ("error", None))
                self.assertEqual((self.fake.raws, self.fake.mounted, r["layers"]), ({}, {}, []))
                self.assertEqual((os.listdir(tdd.RAW), os.listdir(tdd.CONF["root"])), ([], []))

    def test_what_the_kernel_says_of_the_journal_is_read_at_the_raw_place(self):
        asked = []
        self.addCleanup(setattr, tdd, "opened_without_journal", tdd.opened_without_journal)
        tdd.opened_without_journal = lambda at: asked.append(at) or True
        self.assertFalse(self.look()["incomplete"])
        self.restart()
        self.assertTrue(self.look()["incomplete"])
        self.assertEqual(asked, list(self.fake.raws))


class JustPluggedIn(WithBindfs):
    def test_a_kind_the_system_reads_a_moment_later_opens(self):
        self.addCleanup(setattr, tdd, "udev_done", tdd.udev_done)
        tdd.udev_done = lambda name: False
        self.rec([disk(children=[part(fstype=None, uuid=None, label=None)])])
        self.assertEqual((tdd.STATE["parts"][PID]["state"], self.mounts()), ("new", []))
        tdd.udev_done = lambda name: True
        r = self.look()
        self.assertEqual((r["state"], r["message"], r["uuid"], r["label"]), ("mounted-ro", "", "7E57D71E", "Test Drive"))
        self.assertEqual(len(self.fake.raws), 1)


class Discs(WithBindfs):
    def test_a_disc_is_opened_at_its_target(self):
        """It opens on a thread without LOCK: the next look, and the one place bindfs starts at, are not for it."""
        rec = {"id": "sr0/sr0", "uuid": "U", "disk": "sr0", "layers": [], "disc": True}
        self.assertEqual((tdd.raw_place(rec, "/x"), rec["layers"], os.path.exists(tdd.RAW)), ("/x", [], False))


class Again(WithBindfs):
    """Connect again: an ejected drive that is still in its USB port. A made-up /sys, in which `scan`
    brings back the disks of `answers`, and the switch of the device brings back those of `after`."""

    def setUp(self):
        super().setUp()
        self.top = os.path.realpath(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.top)
        self.answers, self.after, self.wrote = {"0:0:0": "sdz"}, {}, []
        self.now = 0.0
        for name, new in (("USB_DEVICES", self.top), ("EJECTED", {}), ("CONNECTING", set()), ("write_word", self.write),
                          ("EJECTED_FILE", os.path.join(self.top, "run", "ejected.json"))):
            p = mock.patch.object(tdd, name, new)
            p.start()
            self.addCleanup(p.stop)
        for name, new in (("monotonic", lambda: self.now), ("sleep", self.sleep)):
            p = mock.patch.object(tdd.time, name, new)
            p.start()
            self.addCleanup(p.stop)
        self.device("2-1.4", "7")

    def sleep(self, s):
        self.now += s
        with tdd.LOCK:                             # nobody waits with LOCK held; the helper's own look goes on
            tdd.STATE["disks"] = {n: self.record(n, "9") for n in self.shown()}

    @staticmethod
    def record(name, seq):
        return {"name": name, "seq": seq, "parts": [], "model": "", "vendor": "", "size": 1, "health": {}, "server": False}

    def put(self, path, text):
        path = os.path.join(self.top, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)

    def device(self, usb, number, kind="08"):
        for name, text in (("busnum", "2"), ("devnum", number), ("authorized", "1"), (f"{usb}:1.0/bInterfaceClass", kind),
                           (f"{usb}:1.0/host6/scsi_host/host6/scan", "")):
            self.put(f"{usb}/{name}", text)

    def disk(self, place, name, usb="2-1.4", size="4096"):
        self.put(f"{usb}/{usb}:1.0/host6/target6:0:0/6:{place}/block/{name}/size", size)

    def shown(self):
        return [n for _, dirs, _ in os.walk(self.top) for n in dirs if n.startswith("sd")]

    def write(self, path, word):
        self.wrote.append((os.path.basename(path), word))
        with open(path, "w") as f:
            f.write(word)
        if path.endswith("scan"):
            place = word.replace(" ", ":")
            if place in self.answers:
                self.disk(place, self.answers[place])
        elif word == "1":
            for place, name in self.after.items():
                self.disk(place, name)

    def out(self, place="0:0:0", label="Backup"):
        spot = tdd.usb_spot(f"/sys/devices/pci0/usb2/2-1/2-1.4/2-1.4:1.0/host6/target6:0:0/6:{place}/block/sdx")
        key = "2-1.4/" + place
        tdd.EJECTED[key] = dict(spot, id=key, disk="sdx-S", seq="5", label=label, model="M", vendor="V", size=1)
        tdd.save_ejected()
        return key

    def told(self):
        return [e["id"] for e in tdd.handle({"op": "list"})["ejected"]]

    def test_the_place_is_read_from_the_folder(self):
        for real, want in (
                ("/sys/devices/pci0/usb2/2-1/2-1.4/2-1.4:1.0/host6/target6:0:0/6:0:0:1/block/sdb", ("2-1.4", "0:0:1")),
                ("/sys/devices/pci0/usb2/2-9/2-9:1.0/host6/target6:0:0/6:0:0:1/block/sdb", None),     # not there now
                ("/sys/devices/pci0/ata1/host0/target0:0:0/0:0:0:0/block/sda", None)):
            spot = tdd.usb_spot(real)
            self.assertEqual(spot and (spot["usb"], spot["place"]), want)

    def test_it_comes_back(self):
        key = self.out()
        self.assertEqual(self.told(), [key])
        self.assertEqual(tdd.handle({"op": "reconnect", "disk": key}), {"ok": True, "message": "Connected again."})
        self.assertEqual((self.wrote, self.told()), ([("scan", "0 0 0")], []))
        self.assertEqual(tdd.handle({"op": "reconnect", "disk": key})["error"], "gone")

    def test_one_that_is_silent_is_taken_anew_whole(self):
        self.answers, self.after = {}, {"0:0:0": "sdz"}
        self.assertTrue(tdd.handle({"op": "reconnect", "disk": self.out()})["ok"])
        self.assertEqual(self.wrote, [("scan", "0 0 0"), ("authorized", "0"), ("authorized", "1")])

    def test_never_whole_when_something_else_is_on_it(self):
        self.answers = {}
        key = self.out()
        self.disk("0:0:1", "sdy")
        r = tdd.handle({"op": "reconnect", "disk": key})
        self.assertEqual((r["error"], r["message"], self.wrote), ("no-answer", tdd.SWITCHED_OFF, [("scan", "0 0 0")]))
        self.assertEqual(self.told(), [key])                          # it can be pressed again

    def test_never_whole_when_it_is_more_than_a_disk(self):
        self.answers = {}
        self.put("2-1.4/2-1.4:1.1/bInterfaceClass", "03")
        self.assertEqual(tdd.handle({"op": "reconnect", "disk": self.out()})["error"], "no-answer")
        self.assertEqual(self.wrote, [("scan", "0 0 0")])

    def test_two_of_one_device_are_told_apart(self):
        self.answers = {"0:0:0": "sdy", "0:0:1": "sdz"}
        a, b = self.out("0:0:0", "A"), self.out("0:0:1", "B")
        self.assertEqual(self.told(), [a, b])
        self.assertTrue(tdd.handle({"op": "reconnect", "disk": b})["ok"])
        self.assertEqual((self.wrote, self.told()), ([("scan", "0 0 1")], [a]))

    def test_unplugged_or_another_in_the_port(self):
        key = self.out()
        self.put("2-1.4/devnum", "8")
        self.assertEqual(self.told(), [])
        self.assertEqual((tdd.handle({"op": "reconnect", "disk": key})["error"], self.wrote), ("gone", []))
        key = self.out()
        shutil.rmtree(os.path.join(self.top, "2-1.4"))
        self.assertEqual((self.told(), tdd.handle({"op": "reconnect", "disk": key})["error"], self.wrote), ([], "gone", []))

    def test_unplugged_while_it_is_asked(self):
        self.answers = {}
        key = self.out()
        real, at = self.sleep, []

        def pulled(s):
            at.append(s)
            if len(at) == 4:
                self.put("2-1.4/devnum", "8")
            real(s)
        with mock.patch.object(tdd.time, "sleep", pulled):
            self.assertEqual(tdd.handle({"op": "reconnect", "disk": key})["error"], "gone")
        self.assertEqual((self.wrote, self.told(), tdd.CONNECTING), ([("scan", "0 0 0")], [], set()))

    def test_only_what_was_ejected(self):
        for asked in ("sdx-S", "../../x", "", None, 5, "2-1.4/0:0:0"):
            self.assertEqual(tdd.handle({"op": "reconnect", "disk": asked})["error"], "gone")
        self.assertEqual(self.wrote, [])

    def test_two_presses(self):
        key = self.out()
        tdd.CONNECTING.add(key)
        self.assertEqual((tdd.handle({"op": "reconnect", "disk": key})["error"], self.wrote), ("busy", []))

    def test_kept_over_a_restart_of_the_helper(self):
        key = self.out()
        tdd.EJECTED.clear()
        tdd.load_ejected()
        self.assertEqual(self.told(), [key])
        tdd.EJECTED.clear()
        for text in ("", "[]", '{"a": 1}', '{"a": {"id": "a"}}'):
            self.put("run/ejected.json", text)
            tdd.load_ejected()
            self.assertEqual(tdd.EJECTED, {}, text)

    def test_not_told_twice_just_after_eject(self):
        self.out()
        tdd.STATE["disks"] = {"sdx-S": self.record("sdx", "5")}
        self.assertEqual(self.told(), [])
        tdd.STATE["disks"]["sdx-S"]["seq"] = "6"                      # another drive with the same name
        self.assertEqual(self.told(), ["2-1.4/0:0:0"])

    def test_eject_keeps_the_place(self):
        self.look()
        self.devs = self.devs_now()
        real = os.path.realpath
        folder = os.path.join(self.top, "usb2/2-1.4/2-1.4:1.0/host6/target6:0:0/6:0:0:0/block/sdi")
        self.put(os.path.join(folder, "device/delete"), "")
        opened = open

        def at(path, *a, **k):
            return opened(path.replace("/sys/block/sdi/device", folder + "/device") if isinstance(path, str) else path, *a, **k)
        with mock.patch.object(tdd.os.path, "realpath", lambda p: folder if p == "/sys/block/sdi" else real(p)), \
                mock.patch("builtins.open", at):
            self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        (key, e), = tdd.EJECTED.items()
        self.assertEqual((key, e["disk"], e["label"], e["plug"]), ("2-1.4/0:0:0", DID, "Test Drive", "2:7"))


class InProc(unittest.TestCase):
    """Who uses a drive that bindfs shows: `fuser` finds nobody there. On this test's own mounts."""

    def test_a_file_that_is_open_a_folder_and_a_map(self):
        import mmap
        import subprocess
        import sys
        target = next(p for _, _, p in tdd.mounts_of("self") if p == "/dev/shm")
        with tempfile.TemporaryDirectory(dir=target) as d:
            name = os.path.join(d, "f")
            with open(name, "wb") as f:
                f.write(b"x" * mmap.PAGESIZE)
            before = tdd.users_in_proc("/no/such/mount")
            self.assertEqual(before, set())
            for code in (f"f = open({name!r})", f"import os; os.chdir({d!r})",
                         f"import mmap, os; h = os.open({name!r}, 0); m = mmap.mmap(h, 0, prot=1); os.close(h)"):
                p = subprocess.Popen([sys.executable, "-c", code + "; print(1, flush=True); input()"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                try:
                    p.stdout.readline()
                    at = [(i, dev, place) for i, dev, place in tdd.mounts_of(p.pid) if place == target]
                    self.assertTrue(tdd.uses(p.pid, {i for i, _, _ in at}, [target], {dev for _, dev, _ in at}), code)
                    self.assertFalse(tdd.uses(p.pid, {"0"}, ["/no"], {"0:9999"}), code)
                    self.assertIn(tdd.read_word("/proc", str(p.pid), "comm"), tdd.users_in_proc(target))
                finally:
                    p.communicate(b"\n")


class Closes(WithBindfs):
    def test_eject(self):
        self.look()
        self.devs = self.devs_now()
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual((self.fake.raws, self.fake.mounted, self.killed), ({}, {}, []))
        self.assertEqual(os.listdir(tdd.RAW), [])

    def test_eject_while_someone_reads(self):
        self.look()
        self.devs = self.devs_now()
        self.fake.busy = True
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertEqual((r["error"], r["users"]), ("busy", ["tidydrive"]))
        self.assertEqual((len(self.fake.raws), len(self.fake.mounted)), (1, 1))

    def test_a_program_that_does_not_end_is_ended(self):
        self.look()
        self.devs = self.devs_now()
        self.fake.stuck = True
        self.addCleanup(setattr, tdd.time, "monotonic", tdd.time.monotonic)
        clock = iter(range(0, 10000, 2))
        tdd.time.monotonic = lambda: next(clock)
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual((len(self.killed), self.fake.raws), (1, {}))

    def test_a_raw_place_in_use_holds_back_eject_and_is_tried_again(self):
        self.look()
        self.devs = self.devs_now()
        self.fake.raw_busy = 1
        self.assertEqual(tdd.handle({"op": "eject", "disk": DID})["error"], "busy")
        self.fake.raw_busy = 0
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(self.fake.raws, {})

    def test_pulled_out(self):
        self.look()
        self.fake.stuck = True                             # someone still reads: the program stays
        self.rec([])
        self.assertEqual((tdd.STATE["parts"], self.fake.raws, self.fake.mounted, self.fake.programs), ({}, {}, {}, {}))
        self.assertEqual([c for c in self.fake.cmds if c[0] == "umount" and "-l" not in c], [])
        # -f: whoever waits for the program is let go at once; never on the kernel's own mount
        self.assertEqual([c[1:3] for c in self.fake.cmds if c[0] == "umount" and "-f" in c], [["-f", "-l"]])

    def test_closed_by_hand_closes_the_raw_place_too(self):
        r = self.look()
        self.fake(["umount", r["path"]])
        self.assertEqual(self.look()["state"], "closed")
        self.assertEqual(self.fake.raws, {})


class Restarts(WithBindfs):
    def test_an_open_drive_is_taken_over(self):
        at = self.look()["path"]
        n = len(self.mounts() + self.bindfs())
        self.restart()
        r = self.look()
        self.assertEqual((r["state"], r["path"], len(self.mounts() + self.bindfs())), ("mounted-ro", at, n))
        self.devs = self.devs_now()
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual((self.fake.raws, self.fake.mounted), ({}, {}))

    def test_an_open_drive_of_the_helper_before_this_one_is_taken_over(self):
        tdd.bindfs_program = lambda: None
        at = self.look()["path"]
        tdd.bindfs_program = lambda: "/usr/bin/bindfs"
        self.restart()
        self.rec([disk(children=[part(fstype="ext4", mps=[at])])])
        r = tdd.STATE["parts"][PID]
        self.assertEqual((r["state"], r["path"], self.bindfs()), ("mounted-ro", at, []))

    def test_half_done_at_each_step(self):
        for step in ("folder made", "raw mounted", "program started", "program ended", "shown, raw gone"):
            with self.subTest(step):
                self.tearDown()
                self.setUp()
                r = self.look()
                (raw, dev), = self.fake.raws.items()
                if step == "folder made":
                    self.fake.raws.clear()
                if step in ("folder made", "raw mounted"):
                    self.fake.mounted.clear()
                    self.fake.programs.clear()
                if step == "program started":
                    self.fake.mounted.clear()
                    self.fake.place = raw
                if step == "program ended":
                    self.fake.programs.clear()
                if step == "shown, raw gone":
                    self.fake.raws.clear()
                self.restart()
                r = self.look()
                self.assertEqual((r["state"], r["message"]), ("mounted-ro", ""))
                self.assertEqual((self.fake.raws, list(self.fake.mounted), list(self.fake.programs)),
                                 ({raw: dev}, [r["path"]], [raw]))
                self.assertEqual(os.listdir(tdd.RAW), [os.path.basename(raw)])

    def test_half_open_where_lsblk_names_no_mount(self):
        """As with a volume of a pool: the raw place is known by its name."""
        self.look()
        (raw, _), = self.fake.raws.items()
        self.fake.mounted.clear()
        self.fake.programs.clear()
        tdd.STATE.update(parts={}, disks={})
        self.rec([disk(children=[part(fstype="ext4")])])
        self.assertIn(["umount", "-l", raw], self.fake.cmds)
        self.assertEqual((list(self.fake.raws), len(self.fake.mounted)), ([raw], 1))

    def test_the_drive_went_while_the_helper_was_down(self):
        self.look()
        self.seqs = {"sda": "1"}
        self.restart()
        self.assertEqual((self.fake.raws, self.fake.mounted, self.fake.programs), ({}, {}, {}))
        self.assertEqual((os.listdir(tdd.RAW), os.listdir(tdd.CONF["root"])), ([], []))

    def test_plugged_in_again_under_the_same_name_is_not_taken_for_the_one_before(self):
        self.look()
        old, = self.fake.raws
        self.seqs = {"sdi": "9"}                           # the same id, another plug-in
        tdd.STATE.update(parts={}, disks={})
        r = self.look()                                    # (even when nothing was cleaned up)
        new, = self.fake.raws
        self.assertNotEqual(old, new)
        self.assertEqual((r["state"], self.fake.mounted[r["path"]]["source"]), ("mounted-ro", new))

    def test_a_drive_of_the_server_is_not_closed_for_it(self):
        """Only what is at a raw place is ever closed."""
        self.rec([disk(children=[part(fstype="ext4", mps=["/backup"])])])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "busy-elsewhere")
        self.assertEqual([c for c in self.fake.cmds if c[0] in ("umount", "mount")], [])


    def test_a_drive_open_inside_a_lock_stays_open(self):
        """lsblk names the inner drive's raw place below the outer partition too."""
        def lock(rec):
            tdd.add_layer(rec, "lock", "tidydrive-v")
            return "volumes", "", [{"name": "v", "path": "/dev/mapper/tidydrive-v", "fstype": "ext4", "label": "In",
                                    "uuid": "U-in", "size": 5, "mountpoints": list(self.fake.raws) or [None]}]
        for table, key, value in ((tdd.OPENERS, "crypto_LUKS", lock), (tdd.CLOSERS, "lock", lambda name, gone: (True, []))):
            old = table.get(key)
            self.addCleanup(lambda t=table, k=key, o=old: t.__setitem__(k, o) if o else t.pop(k))
            table[key] = value

        def devs():
            v = {"name": "tidydrive-v", "path": "/dev/mapper/tidydrive-v", "type": "crypt", "fstype": "ext4",
                 "mountpoints": list(self.fake.raws) or [None]}
            return [disk(children=[part(fstype="crypto_LUKS", children=[v])])]
        self.rec(devs())
        at = tdd.STATE["parts"][PID + "/v"]["path"]
        self.assertEqual(len(self.fake.raws), 1)
        self.fake.cmds.clear()
        self.restart()
        self.rec(devs())
        r = tdd.STATE["parts"][PID + "/v"]
        self.assertEqual((r["state"], r["path"]), ("mounted-ro", at))
        self.assertEqual([c for c in self.fake.cmds if c[0] in ("mount", "umount")], [])

    def test_a_volume_of_a_set_is_closed_and_opened_once_when_another_drive_of_it_comes_first(self):
        """Its raw place is named by the set's first drive: by plug-in before the restart, by lsblk after it."""
        for kind in ("ext4", "btrfs"):
            with self.subTest(kind):
                self.tearDown()
                self.setUp()
                self.first = "sdj1"

                def group(rec):
                    v = {"name": "vg-L", "path": "/dev/mapper/tidydrive-L", "fstype": kind, "label": "L", "uuid": "U",
                         "size": 5, "mountpoints": list(self.fake.raws) or [None]}
                    return ("volumes", "", [v]) if rec["name"] == self.first else ("no-files", "", [])
                old = tdd.OPENERS.get("LVM2_member")
                self.addCleanup(lambda old=old: tdd.OPENERS.__setitem__("LVM2_member", old) if old else tdd.OPENERS.pop("LVM2_member", None))
                tdd.OPENERS["LVM2_member"] = group
                devs = [disk(children=[part("sdi1", "LVM2_member", "A", "")]),
                        disk("sdj", serial="S2", children=[part("sdj1", "LVM2_member", "B", "")])]
                self.rec(devs)
                self.assertEqual(len(self.fake.raws), 1)
                self.first = "sdi1"
                self.restart()
                self.rec(devs)
                open_ = [p for d in tdd.view()["drives"] for p in d["parts"] if p["state"] == "mounted-ro"]
                self.assertEqual((len(open_), len(self.fake.raws), len(self.fake.mounted), len(self.fake.programs)), (1, 1, 1, 1))
                self.assertFalse(open_[0]["path"].endswith(" 2"), open_[0]["path"])

    def two(self, named):
        """Two drives of a set; lsblk names the mount at the one given, or at none."""
        mps = lambda name: list(self.fake.raws) if name == named else None
        return [disk(children=[part("sdi1", "btrfs", "SET", mps=mps("sdi1"))]),
                disk("sdj", serial="S2", children=[part("sdj1", "btrfs", "SET", mps=mps("sdj1"))])]

    def test_an_open_set_is_left_open_and_taken_over_whichever_drive_the_kernel_names(self):
        for named in ("sdi1", "sdj1", None):
            with self.subTest(named):
                self.tearDown()
                self.setUp()
                devs = [disk(children=[part("sdi1", "btrfs", "SET")])]
                self.rec(devs)
                at = tdd.STATE["parts"][PID]["path"]
                self.restart()
                self.fake.cmds.clear()
                mounts = dict(self.fake.mounted)
                recs = [{"id": f"{d}/{n}", "uuid": "SET", "disk": d, "dev": f"/dev/{n}", "name": n, "label": "", "state": "new",
                         "fstype": "btrfs", "path": None, "layers": [], "btrfs": {"of": 2, "id": n}} for d, n in (("sdj-S2", "sdj1"), (DID, "sdi1"))]
                for rec, p in zip(recs, [d["children"][0] for d in reversed(self.two(named))]):
                    self.assertEqual(tdd.put_right(rec, p, mounts), list(self.fake.raws) if rec["name"] == named == "sdi1" else [])
                    tdd.STATE["parts"][rec["id"]] = rec
                self.assertEqual([c for c in self.fake.cmds if c[0] == "umount"], [])
                got = tdd.take_over_set(recs, mounts)
                self.assertEqual((got[0]["name"], got[1]), ("sdi1", at))
                self.assertEqual([k for k, _ in got[0]["layers"]], ["raw", "shown"])
        self.assertIsNone(tdd.take_over_set(recs, {}))

    def test_a_set_opened_without_bindfs_is_found_by_its_device(self):
        rec = {"id": "a/b", "uuid": "", "disk": "sdi", "dev": "/dev/sdi1"}
        self.assertEqual(tdd.take_over_set([rec], {"/x": {"fstype": "btrfs", "source": "/dev/sdi1", "rw": False}}), (rec, "/x"))


class DoesNotAnswer(WithBindfs):
    def test_free_room_is_asked_of_the_kernels_own_mount(self):
        self.look()
        asked = []
        self.addCleanup(setattr, tdd, "space", tdd.space)
        tdd.space = lambda at: asked.append(at) or (1, 2)
        self.assertEqual(tdd.view()["drives"][0]["parts"][0]["free"], 1)
        self.assertEqual(asked, list(self.fake.raws))

    def test_eject_says_busy_and_does_not_wait_long(self):
        r = self.look()
        self.devs = self.devs_now()
        self.fake.silent = "fuser"
        real, limits = self.fake, []

        def timed(cmd, timeout=60):
            limits.append((cmd[0], timeout))
            return real(cmd, timeout)
        tdd.run = timed
        self.addCleanup(setattr, tdd, "dev_users", tdd.dev_users)
        tdd.dev_users = lambda devs: []
        a = tdd.handle({"op": "eject", "disk": DID})
        self.assertEqual((a["error"], a["users"]), ("busy", ["unknown (the drive does not answer)"]))
        self.assertEqual(self.look()["state"], "mounted-ro")
        self.fake.silent = False
        self.devs = self.devs_now()
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertNotIn("sync", [c for c, _ in limits])
        self.assertIn(("umount", 30), limits)

    def test_more_than_one_thread(self):
        self.look()
        self.assertIn("--multithreaded", self.bindfs()[0])

    def test_a_raw_place_that_cannot_be_closed_is_kept_in_mind(self):
        for when in ("program ended", "after a restart"):
            with self.subTest(when):
                self.tearDown()
                self.setUp()
                self.look()
                self.fake.programs.clear()
                self.fake.raw_stays = True
                if when == "after a restart":
                    self.restart()
                for _ in range(2):
                    r = self.look()
                    self.assertEqual((r["state"], r["path"]), ("error", None))
                    self.assertIn("plug it in again", r["message"])
                self.assertIn(("raw", *self.fake.raws), r["layers"])
                self.fake.raw_stays = False
                self.rec([])
                self.assertEqual(self.fake.raws, {})


class ReadsTheSystem(WithBindfs):
    """The real looks at /proc and /sys, on made-up text."""

    def real(self, **files):
        for name, f in REAL.items():
            setattr(tdd, name, f)
        self.addCleanup(tdd.__dict__.pop, "open", None)
        tdd.open = lambda p, *a: io.StringIO(files["mounts"]) if p == "/proc/self/mountinfo" else open(p, *a)

    def test_mounts(self):
        root, raw = tdd.CONF["root"], tdd.RAW + "/7-abc"
        self.real(mounts=f"""22 1 0:5 / / rw,relatime shared:1 - zfs rpool/ROOT rw
90 22 8:17 / {raw} ro,nosuid,nodev,noexec,noatime,nosymfollow shared:50 - ext4 /dev/sdb1 ro,noload
91 22 0:60 / {root}/Test\\040Drive\\040(7E57D71E) ro,nosuid,nodev,noexec,relatime,nosymfollow shared:51 - fuse {raw} rw,user_id=0
92 22 0:61 / {tdd.show_place()} ro shared:52 - fuse {raw} rw,user_id=0
93 22 8:33 / {root}/Win ro shared:53 - ntfs3 /dev/sdc1 ro
""".replace("\\\\", "\\"))
        self.assertEqual(tdd.raw_mounts(), {raw})
        self.assertEqual(tdd.raw_mounts(os.path.dirname(tdd.RAW)), {raw, tdd.show_place()})
        self.assertEqual(tdd.shown_from(tdd.our_mounts(), raw), [f"{root}/Test Drive (7E57D71E)"])
        self.assertTrue(tdd.opened_without_journal(raw))

    def test_programs_and_that_proc_is_read_through_only_once(self):
        self.real(mounts="")
        proc, raw = os.path.join(self.tmp, "proc"), tdd.RAW + "/7-abc"
        for pid, comm, args in ((11, "bindfs", ["bindfs", "-r", raw, "/x"]), (12, "bindfs", ["bindfs", raw + "0", "/x"]),
                                (13, "bash", ["bash", raw]), (14, "bindfs", [])):
            os.makedirs(f"{proc}/{pid}")
            open(f"{proc}/{pid}/comm", "w").write(comm + "\n")
            open(f"{proc}/{pid}/cmdline", "wb").write(b"".join(a.encode() + b"\0" for a in args))
        os.makedirs(proc + "/self")
        self.addCleanup(setattr, tdd, "PROC", tdd.PROC)
        self.addCleanup(tdd.SHOWN_BY.clear)
        tdd.PROC = proc
        self.assertEqual(tdd.show_programs(raw), [11])
        listed, real = [], os.listdir
        self.addCleanup(setattr, tdd.os, "listdir", real)
        tdd.os.listdir = lambda p: listed.append(p) or real(p)
        self.assertEqual((tdd.show_programs(raw), listed), ([11], []))
        open(proc + "/11/cmdline", "w").close()                # it ended
        self.assertEqual((tdd.show_programs(raw), listed), ([], [proc]))

    def test_the_count_of_disks(self):
        self.real(mounts="")
        self.assertEqual(tdd.disk_seq("no-such-disk"), "0")
        name = next(iter(os.listdir("/sys/block")), None)
        if name and os.path.exists(f"/sys/block/{name}/diskseq"):
            self.assertRegex(tdd.disk_seq(name), "^[0-9]+$")
            self.assertIn(tdd.disk_seq(name), tdd.disks_here())


class ProgramStops(WithBindfs):
    def test_a_long_good_run_begins_the_count_again(self):
        self.addCleanup(setattr, tdd.time, "monotonic", tdd.time.monotonic)
        now = [0]
        tdd.time.monotonic = lambda: now[0]
        self.look()
        for _ in range(tdd.SHOW_AGAIN * 2):
            self.fake.programs.clear()
            self.assertEqual(self.look()["state"], "mounted-ro")
            now[0] += 700
            self.look()

    def test_it_is_started_again_a_few_times_then_said(self):
        at = self.look()["path"]
        for _ in range(tdd.SHOW_AGAIN):
            self.fake.programs.clear()
            r = self.look()
            self.assertEqual((r["state"], r["path"], len(self.fake.programs)), ("mounted-ro", at, 1))
        self.fake.programs.clear()
        for _ in range(3):
            r = self.look()
        self.assertEqual((r["state"], r["path"]), ("error", None))
        self.assertIn("plug it in again", r["message"])
        self.assertEqual((self.fake.raws, self.fake.mounted), ({}, {}))


class SeveralDrives(WithBindfs):
    def test_each_has_a_place_of_its_own(self):
        self.rec([disk(children=[part(fstype="ext4"), part("sdi2", "xfs")]),
                  disk("sdj", serial="", children=[part("sdj1", "ext4", label="a, b=c, d")])])
        self.assertEqual((len(self.fake.raws), len(self.fake.mounted)), (3, 3))
        self.fake.raws = {r: d for r, d in self.fake.raws.items()}
        self.rec([disk(children=[part(fstype="ext4"), part("sdi2", "xfs")])])      # one pulled out
        self.assertEqual(sorted(self.fake.raws.values()), ["/dev/sdi1", "/dev/sdi2"])


if __name__ == "__main__":
    unittest.main()
