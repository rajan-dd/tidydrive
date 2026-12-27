"""Part 1 of the drive formats update: a drive looked at too early, partitions that are no files,
disc images on a stick, disc drives, sets of Btrfs drives, drives that name other devices, the
write guard of NTFS, and drives that were not closed properly. Commands are faked (test_drives.py);
real drives, discs and the server's kernel are tried in a guest."""
import os
import struct
import threading
import time
import unittest

from test_drives import DID, PID, Base, disk, part, tdd
from test_formats_2 import WithBindfs


REAL_ZONE = getattr(tdd, "zone_minutes", None)


class Kit(Base):
    """`self.told[path]` is what blkid says of a device; `self.early` = names udev has not done yet."""

    def setUp(self):
        super().setUp()
        self.told, self.early, self.dm_fails = {}, set(), False
        fake = self.fake

        def run(cmd, timeout=60):
            if cmd[0] == "blkid":
                fake.cmds.append(cmd)
                v = self.told.get(cmd[-1], (2, ""))
                return (v() if callable(v) else v) + ("",)
            if cmd[0] == "dmsetup":
                fake.cmds.append(cmd)
                return (1, "", "no such target") if self.dm_fails else (0, "", "")
            return fake(cmd, timeout)
        self.patch("run", run)
        self.patch("lsblk", lambda dev=None: [d for d in self.devs if dev in (None, d["path"])])
        self.patch("udev_done", lambda name: name not in self.early)

    def patch(self, name, value):
        old = getattr(tdd, name, None)
        setattr(tdd, name, value)
        self.addCleanup(setattr, tdd, name, old)

    def file(self, name, data=b""):
        path = os.path.join(self.tmp, name)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def one(self, n=0):
        return tdd.view()["drives"][0]["parts"][n]

    def cmds(self, name):
        return [c for c in self.fake.cmds if c[0] == name]

    def until(self, devs, n=0, state="new"):
        for _ in range(100):
            self.rec(devs)
            if self.one(n)["state"] != state:
                break
            time.sleep(.05)
        return self.one(n)


class TooEarly(Kit):
    def test_waits_for_udev_and_then_knows_name_and_number(self):
        self.early = {"sdi1"}
        self.rec([disk(children=[part(fstype=None, uuid=None, label=None)])])
        self.assertEqual((self.one()["state"], self.mounts()), ("new", []))
        self.early = set()
        self.rec([disk(children=[part(fstype="ext4", uuid="U-1", label="Cam")])])
        p = self.one()
        self.assertEqual((p["state"], p["uuid"], p["label"], p["message"]), ("mounted-ro", "U-1", "Cam", ""))
        self.assertTrue(p["path"].endswith("/Cam (U-1)"))

    def test_a_format_without_its_number_is_not_opened_half_read(self):
        self.early = {"sdi1"}
        self.rec([disk(children=[part(fstype="ext4", uuid=None, label=None)])])
        self.assertEqual(self.mounts(), [])
        self.early = set()
        self.rec([disk(children=[part(fstype="ext4", uuid="AAAA-SERVER", label="x")])])      # in fstab
        self.assertEqual((self.one()["state"], self.mounts()), ("server", []))

    def test_nothing_opens_before_the_disk_itself_is_known(self):
        self.early = {"sdi"}                         # its links in /dev/disk/by-id are not there yet
        self.rec([disk(children=[part()])])
        self.assertEqual((self.one()["state"], self.mounts()), ("new", []))

    def test_one_that_is_never_done_does_not_hold_the_others(self):
        self.early = {"sdi1"}
        self.rec([disk(children=[part(), part("sdi2", "ntfs", "U2", "B")]),
                  disk("sdj", serial="S2", children=[part("sdj1", "ntfs", "U3", "C")])])
        self.assertEqual([p["state"] for d in tdd.view()["drives"] for p in d["parts"]], ["new", "mounted-ro", "mounted-ro"])
        tdd.STATE["parts"][PID]["since"] -= 61
        self.rec(self.devs)
        self.assertIn("does not answer", self.one()["message"])

    def test_made_new_on_the_server_much_later_is_left_alone(self):
        """fresh-9 M1: the owner makes a partition on a drive plugged in long ago, then a filesystem."""
        path = self.file("sdi1")
        self.rec([disk(children=[])])
        self.rec([disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path)])])
        self.assertEqual((self.one()["state"], self.one()["message"]), (tdd.EMPTY_PARTITION[0], tdd.EMPTY_PARTITION[2]))
        for _ in range(3):
            self.rec([disk(children=[dict(part(fstype="ext4", uuid="U-1"), path=path)])])
        self.assertEqual((self.one()["state"], self.mounts()), ("no-files", []))

    def test_an_empty_partition_made_new_later_is_not_asked(self):
        """review 1-states S5: `mkfs` on the server is at work on it, or a cluster makes it its own."""
        self.rec([disk(children=[part()])])
        for _ in range(6):
            self.rec(self.devs)
        path = self.file("sdi2")
        self.told[path] = (0, "ID_FS_TYPE=ext4\nID_FS_UUID_ENC=U-2\n")
        for _ in range(2):
            self.rec([disk(children=[part(), dict(part("sdi2", None, None, None), path=path)])])
        self.assertEqual((self.cmds("blkid"), len(self.mounts())), ([], 1))

    def test_slow_to_be_known_is_still_asked(self):
        path = self.file("sdi1", bytes(4096))
        self.told[path] = (0, "ID_FS_TYPE=ext4\nID_FS_UUID_ENC=U-9\n")
        devs, self.early = [disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path)])], {"sdi1"}
        for _ in range(9):
            self.rec(devs)
        self.early = set()
        self.rec(devs)
        self.assertEqual(self.one()["state"], "mounted-ro")

    def test_what_udev_missed_is_asked_of_the_drive(self):
        path = self.file("sdi1", bytes(4096))
        self.told[path] = (0, "ID_FS_TYPE=ext4\nID_FS_UUID_ENC=U-9\nID_FS_LABEL_ENC=My\\x20cam\\xc3\\xa9\n")
        self.rec([disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path)])])
        p = self.one()
        self.assertEqual((p["state"], p["fstype"], p["uuid"], p["label"]), ("mounted-ro", "ext4", "U-9", "My camé"))

    def test_asked_and_it_is_the_servers(self):
        path = self.file("sdi1")
        for say in ("ID_FS_TYPE=ext4\nID_FS_UUID_ENC=AAAA-SERVER\n", "ID_FS_TYPE=drbd\n"):
            tdd.STATE.update(parts={}, disks={})
            self.told[path] = (0, say)
            self.rec([disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path)])])
            self.assertEqual((self.one()["state"], self.mounts()), ("server", []))

    def test_a_drive_that_hangs_does_not_hold_the_look(self):
        path, go = self.file("sdi1"), threading.Event()
        self.addCleanup(go.set)
        self.told[path] = lambda: (go.wait(20), (124, ""))[1]
        devs = [disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path), part("sdi2", "ntfs", "U2", "B")])]
        t = time.monotonic()
        for _ in range(5):
            self.rec(devs)
        self.assertLess(time.monotonic() - t, 3)
        self.assertEqual((self.one(0)["state"], self.one(1)["state"], len(self.cmds("blkid"))), ("new", "mounted-ro", 1))
        go.set()
        p = self.until(devs)
        self.assertEqual(p["state"], "error")
        self.assertIn("does not answer", p["message"])

    def test_the_servers_own_is_not_asked(self):
        path = self.file("sdi1")
        self.patch("dev_names", lambda p: {"/dev/disk/by-id/usb-VM_DISK-0:0"} if p == path else {p})
        self.rec([disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path)])])
        self.assertEqual((self.one()["state"], self.cmds("blkid")), ("server", []))

    def test_partitions_without_a_format_are_named_by_their_type(self):
        for kind, state, word in (("0x5", "no-files", "Only a frame"), ("0xf", "no-files", "Only a frame"),
                                  ("E3C9E316-0B5C-4DB8-817D-F92DF00215AE", "no-files", "Windows"), ("0x83", "no-files", "partition looks empty")):
            path = self.file("sdi1")
            tdd.STATE.update(parts={}, disks={})
            self.told[path] = (0, f"ID_PART_ENTRY_TYPE={kind}\n")
            self.rec([disk(children=[dict(part(fstype=None, uuid=None, label=None), path=path)])])
            self.assertEqual(self.one()["state"], state, kind)
            self.assertIn(word, self.one()["message"])


class OnTheDisk(Kit):
    def test_an_array_of_whole_disks_is_the_servers(self):
        md = {"name": "md0", "path": "/dev/md0", "type": "raid1", "fstype": "ext4", "mountpoints": [None]}
        self.rec([disk(fstype="linux_raid_member", children=[part("sdi1", "ext4", "U1", "A"), md])])
        self.assertEqual((self.one()["state"], self.mounts()), ("server", []))

    def test_an_old_mark_on_the_disk_does_not_hide_the_partitions(self):
        self.rec([disk(fstype="iso9660", uuid="OLD", children=[part("sdi1", "vfat", "U1", "A")])])
        self.assertEqual([(p["id"], p["state"]) for p in tdd.view()["drives"][0]["parts"]], [(PID, "mounted-ro")])

    def test_a_disc_image_whose_files_are_in_no_partition(self):
        self.patch("disc_image", lambda d: True)
        self.rec([disk(fstype="iso9660", uuid="I", label="LIVE", children=[part("sdi1", "vfat", "U1", "EFI"), part("sdi2", "ext4", "U2", "x")])])
        parts = tdd.view()["drives"][0]["parts"]
        self.assertEqual([(p["id"], p["state"]) for p in parts],
                         [(DID + "/sdi", "mounted-ro"), (PID, "no-files"), (DID + "/sdi2", "unsupported")])
        self.assertEqual(len(self.mounts()), 1)


    def image(self, tries):
        """A disk whose partitions udev knows only later; `tries`: what each look at the image gives."""
        got = iter(tries)
        self.asked = 0

        def look(d):
            self.asked += 1
            return next(got)
        self.patch("disc_image", look)
        return [disk(fstype="iso9660", uuid="I", label="LIVE", children=[part("sdi1", "vfat", "U1", "EFI")])]

    def test_an_image_is_judged_only_when_all_of_it_is_known(self):
        """review 1-states S1: judged too early, the answer stayed wrong for as long as it was plugged in."""
        devs, self.early = self.image([True]), {"sdi1"}
        self.rec(devs)
        self.assertEqual((self.asked, self.mounts(), {p["state"] for p in tdd.view()["drives"][0]["parts"]}), (0, [], {"new"}))
        self.early = set()
        for _ in range(2):
            self.rec(devs)
        self.assertEqual([(p["id"], p["state"]) for p in tdd.view()["drives"][0]["parts"]],
                         [(DID + "/sdi", "mounted-ro"), (PID, "no-files")])
        self.assertEqual((self.asked, len(self.mounts())), (1, 1))

    def test_an_image_that_could_not_be_read_is_read_again(self):
        devs = self.image([None, True])
        self.rec(devs)
        self.assertEqual(self.mounts(), [])
        self.rec(devs)
        self.assertEqual([p["state"] for p in tdd.view()["drives"][0]["parts"]], ["mounted-ro", "no-files"])

    def test_an_image_that_is_never_read_opens_by_its_parts(self):
        devs = self.image([None] * 9)
        for _ in range(6):
            self.rec(devs)
        self.assertEqual([(p["id"], p["state"]) for p in tdd.view()["drives"][0]["parts"]], [(PID, "mounted-ro")])
        self.assertLess(self.asked, 6)

    def test_a_vm_that_names_the_number_keeps_it(self):
        """review 1-states S3: the link by number of an open NTFS drive can point to its write guard."""
        for line, mine in (("scsi1: /dev/disk/by-uuid/7e57d71e,size=1G\n", False), ("x: /dev/disk/by-partuuid/AB-01\n", False),
                           ("scsi1: /dev/disk/by-uuid/7E57D71E-0001\n", True)):
            tdd.STATE.update(parts={}, disks={})
            self.fake.mounted.clear()
            self.patch("pve_text", lambda: line)
            self.rec([disk(children=[dict(part(), partuuid="ab-01")])])
            self.assertEqual(self.one()["state"], "mounted-ro" if mine else "server", line)


class Discs(Kit):
    def setUp(self):
        super().setUp()
        self.seq, self.disc, self.trays = "5", {"none": True}, []
        self.patch("disc_seq", lambda d: self.seq)
        self.patch("read_disc", lambda dev: self.disc() if callable(self.disc) else dict(self.disc))
        self.rom = [dict(disk("sr0", serial="CD1"), type="rom")]

    def put(self, seq, **disc):
        self.seq, self.disc = seq, disc
        return self.until(self.rom)

    def test_empty_then_a_disc_then_another(self):
        p = self.until(self.rom)
        self.assertEqual((p["state"], p["message"]), ("no-disc", "No disc in the drive."))
        p = self.put("6", fstype="iso9660", uuid="2020-01-01", label="TRIP")
        self.assertEqual((p["state"], p["label"], p["can_allow_changes"]), ("mounted-ro", "TRIP", False))
        words = self.mounts()[-1][5].split(",")
        self.assertIn("overriderockperm", words)
        self.assertEqual(words[0], "ro")
        old = p["path"]
        p = self.put("7", fstype="udf", uuid="ab", label="FILM")
        self.assertEqual((p["state"], p["fstype"]), ("mounted-ro", "udf"))
        self.assertEqual(len(self.fake.mounted), 1)
        self.assertNotEqual(p["path"], old)
        self.assertEqual(self.put("8", none=True)["state"], "no-disc")
        self.assertEqual(self.fake.mounted, {})
        self.assertEqual(self.cmds("smartctl"), [])

    def test_words_for_discs_without_files(self):
        for n, (told, state, word) in enumerate((({"audio": True}, "no-files", "music CD"), ({"blank": True}, "no-files", "empty disc"),
                                                 ({}, "unsupported", "can't read this disc"), ({"slow": True}, "error", "does not answer"))):
            p = self.put(str(20 + n), **dict({"x": 1}, **told))
            self.assertEqual(p["state"], state)
            self.assertIn(word, p["message"])

    def test_spinning_up_holds_nobody(self):
        go = threading.Event()
        self.addCleanup(go.set)
        self.disc = lambda: (go.wait(20), {"fstype": "udf", "uuid": "u", "label": "L"})[1]
        devs = self.rom + [disk(children=[part()])]
        t = time.monotonic()
        for _ in range(4):
            self.rec(devs)
        self.assertLess(time.monotonic() - t, 3)
        states = [d["parts"][0]["state"] for d in tdd.view()["drives"]]
        self.assertEqual(states, ["new", "mounted-ro"])
        self.assertEqual(tdd.handle({"op": "eject", "disk": "sr0-CD1"})["error"], "busy")
        go.set()
        self.assertEqual(self.until(devs)["state"], "mounted-ro")

    def test_changed_while_it_is_being_opened_leaves_nothing_open(self):
        go, real = threading.Event(), tdd.run
        self.addCleanup(go.set)

        def slow(cmd, timeout=60):
            if cmd[0] == "mount":
                go.wait(20)
            return real(cmd, timeout)
        self.patch("run", slow)
        self.disc = {"fstype": "udf", "uuid": "u", "label": "L"}
        for _ in range(2):
            self.rec(self.rom)
        self.assertEqual(self.one()["state"], "new")
        self.seq, self.disc = "6", {"none": True}
        self.rec(self.rom)
        go.set()
        for _ in range(100):
            if self.cmds("umount"):
                break
            time.sleep(.05)
        self.assertEqual((self.fake.mounted, self.until(self.rom)["state"]), ({}, "no-disc"))

    def test_a_slow_mount_is_not_taken_for_somebody_elses(self):
        """review 1-states M1: lsblk shows the mount of the helper's own thread before it is done."""
        go, real, mine = threading.Event(), tdd.run, []
        self.addCleanup(go.set)

        def slow(cmd, timeout=60):
            got = real(cmd, timeout)
            if cmd[0] == "mount":
                mine.append(cmd[-1])
                go.wait(20)
            return got
        self.patch("run", slow)
        self.disc = {"fstype": "udf", "uuid": "u", "label": "L"}
        for _ in range(100):
            self.rec(self.rom)
            if mine:
                break
            time.sleep(.05)
        self.rom[0]["mountpoints"] = list(mine)
        for _ in range(3):
            self.rec(self.rom)
        self.assertEqual(self.one()["state"], "new")
        go.set()
        self.assertEqual((self.until(self.rom)["state"], self.one()["path"] is None), ("mounted-ro", False))
        self.assertIsNone(next(iter(tdd.STATE["parts"].values())).get("job"))
        self.assertTrue(tdd.handle({"op": "eject", "disk": "sr0-CD1"})["ok"])
        self.assertEqual(self.fake.mounted, {})

    def test_eject_of_an_empty_drive_says_so(self):
        self.until(self.rom)
        self.assertIn("no disc in", tdd.handle({"op": "eject", "disk": "sr0-CD1"})["message"])

    def test_both_kinds_on_one_disc(self):
        real = tdd.run
        self.patch("run", lambda cmd, timeout=60: (32, "", "bad") if cmd[0] == "mount" and cmd[4 - 1] == "udf" else real(cmd, timeout))
        p = self.put("6", fstype="udf", uuid="u", label="BOTH")
        self.assertEqual((p["state"], p["fstype"]), ("mounted-ro", "iso9660"))

    def test_eject_closes_and_keeps_the_drive(self):
        self.put("6", fstype="iso9660", uuid="u", label="TRIP")
        r = tdd.handle({"op": "eject", "disk": "sr0-CD1"})
        self.assertEqual((r["ok"], r["safe"]), (True, True))
        self.assertIn("Press the button", r["message"])                # no such device here: no tray opened
        self.assertEqual(self.fake.mounted, {})
        self.rec(self.rom)
        self.assertEqual(self.one()["state"], "ejected")
        self.assertEqual(self.put("7", none=True)["state"], "no-disc")

    def test_a_vm_that_has_the_disc_drive_keeps_it(self):
        self.disc = lambda: self.fail("the drive was asked")
        for line, state in (("ide2: cdrom,media=cdrom\n", "server"), ("ide2: /dev/sr0,media=cdrom\n", "server"),
                            ("ide2: none,media=cdrom\n", "no-disc")):
            tdd.STATE.update(parts={}, disks={})
            self.patch("pve_text", lambda: line)
            if state == "no-disc":
                self.disc = {"none": True}
            self.rec(self.rom)
            self.assertEqual(self.until(self.rom)["state"], state, line)

    def test_another_disc_than_before_a_restart(self):
        old = os.path.join(tdd.CONF["root"], "OLD (aa)")
        os.makedirs(old)
        self.fake.mounted[old] = {"fstype": "udf", "rw": False}
        self.rom[0]["mountpoints"] = [old]
        p = self.put("6", fstype="udf", uuid="bb", label="NEW")
        self.assertEqual((p["state"], len(self.fake.mounted), old in self.fake.mounted), ("mounted-ro", 1, False))

    def test_a_disc_in_a_drive_that_is_not_usb(self):
        self.rec([dict(disk("sr1", tran="sata", serial="X"), type="rom")])
        self.assertEqual(tdd.view()["drives"], [])


def btrfs(of, devid, magic=b"_BHRfS_M"):
    sb = bytearray(4096)
    sb[64:72] = magic
    struct.pack_into("<Q", sb, 136, of)
    struct.pack_into("<Q", sb, 201, devid)
    return bytes(65536) + bytes(sb)


class BtrfsSets(Kit):
    def drive(self, name, of, devid, uuid="SET"):
        path = self.file(name, btrfs(of, devid))
        return disk(name, serial=name.upper(), children=[dict(part(name + "1", "btrfs", uuid, "Pool"), path=path)])

    def states(self):
        return {d["id"][:3]: d["parts"][0]["state"] for d in tdd.view()["drives"]}

    def test_opens_when_all_are_there_and_closes_when_one_goes(self):
        a, b = self.drive("sdj", 2, 1), self.drive("sdk", 2, 2)
        self.rec([a])
        self.assertEqual(self.states(), {"sdj": "set-incomplete"})
        self.assertIn("set of 2 drives (Btrfs). Plug in the missing one too", self.one()["message"])
        self.assertEqual(self.mounts(), [])
        self.rec([a, b])
        self.assertEqual(self.states(), {"sdj": "mounted-ro", "sdk": "no-files"})
        self.assertIn(",device=" + b["children"][0]["path"], self.mounts()[0][5])
        self.assertEqual({a["children"][0]["path"], b["children"][0]["path"]}, self.fake.ro_devs)
        words = {d["parts"][0]["set"] for d in tdd.view()["drives"]}
        self.assertEqual(len(words), 1)
        self.assertRegex(words.pop(), r"^btrfs-[0-9a-f]{16}$")
        self.rec([a, b])
        self.assertEqual(len(self.mounts()), 1)
        self.rec([a])                                  # the other one pulled out
        self.assertEqual((self.states(), self.fake.mounted), ({"sdj": "set-incomplete"}, {}))
        self.rec([a, b])
        self.assertEqual(self.states()["sdj"], "mounted-ro")
        self.rec([b])                                  # the first one pulled out
        self.assertEqual((self.states(), self.fake.mounted), ({"sdk": "set-incomplete"}, {}))

    def test_eject_of_either_closes_the_set(self):
        a, b = self.drive("sdj", 2, 1), self.drive("sdk", 2, 2)
        self.rec([a, b])
        self.assertTrue(tdd.handle({"op": "eject", "disk": "sdk-SDK"})["ok"])
        self.assertEqual((self.fake.mounted, self.states()), ({}, {"sdj": "set-incomplete", "sdk": "ejected"}))
        self.rec([a, b])
        self.assertEqual(self.states(), {"sdj": "set-incomplete", "sdk": "ejected"})

    def test_a_set_with_a_drive_of_the_server_is_left_alone(self):
        a = self.drive("sdj", 2, 1)
        inner = dict(disk("sda", tran="sata", serial="IN"), children=[part("sda1", "btrfs", "set", "Pool")])
        self.rec([inner, a])
        self.assertEqual((self.states(), self.mounts()), ({"sdj": "server"}, []))

    def test_a_copy_of_one_of_the_set(self):
        self.rec([self.drive("sdj", 2, 1), self.drive("sdk", 2, 2), self.drive("sdl", 2, 2)])
        self.assertEqual((set(self.states().values()), self.mounts()), ({"set-incomplete"}, []))

    def test_one_drive_alone_opens_as_before(self):
        self.rec([self.drive("sdj", 1, 1)])
        self.assertEqual(self.states(), {"sdj": "mounted-ro"})
        self.assertIsNone(self.one()["set"])


    def test_a_set_that_failed_is_not_tried_again_until_plugged_in_anew(self):
        a, b = self.drive("sdj", 2, 1), self.drive("sdk", 2, 2)
        self.fake.fail_mount = "bad superblock"
        self.rec([a, b])
        tried = len(self.mounts())
        for _ in range(2):
            self.rec([a, b])
        self.assertEqual((self.states(), len(self.mounts())), ({"sdj": "error", "sdk": "error"}, tried))
        self.fake.fail_mount = None
        self.rec([a])
        self.rec([a, b])
        self.assertEqual(self.states(), {"sdj": "mounted-ro", "sdk": "no-files"})

    def test_closed_outside_then_one_unplugged(self):
        a, b = self.drive("sdj", 2, 1), self.drive("sdk", 2, 2)
        self.rec([a, b])
        self.fake.mounted.clear()
        self.rec([a, b])
        self.rec([a, b])
        self.assertEqual(self.states(), {"sdj": "closed", "sdk": "closed"})
        self.assertIn("Unplug them all", tdd.view()["drives"][1]["parts"][0]["message"])
        self.assertEqual(len(self.mounts()), 1)


class SetShown(WithBindfs):
    """A set of two Btrfs drives shown through bindfs."""

    def two(self, at=None):
        out = []
        for n, name in enumerate(("sdi", "sdj"), 1):
            path = os.path.join(self.tmp, name)
            with open(path, "wb") as f:
                f.write(btrfs(2, n))
            out.append(disk(name, serial=name.upper(), children=[dict(
                part(name + "1", "btrfs", "SET", "Pool", mps=list(self.fake.raws) if at == n else None), path=path)]))
        return out

    def setUp(self):
        super().setUp()
        tdd.lsblk = lambda dev=None: [d for d in self.devs if dev in (None, d["path"])]      # (Base sets it anew each time)

    def opened(self):
        """How often the kernel was asked to open the set."""
        return len([c for c in self.mounts() if "btrfs" in c])

    def states(self):
        return [d["parts"][0]["state"] for d in tdd.view()["drives"]]

    def test_taken_over_after_a_restart_whichever_the_kernel_names(self):
        """review 2-owners-1 M2"""
        for at in (1, 2):
            with self.subTest(at):
                self.tearDown()
                self.setUp()
                self.rec(self.two())
                self.assertEqual(self.states(), ["mounted-ro", "no-files"])
                raws, shown, programs = dict(self.fake.raws), dict(self.fake.mounted), dict(self.fake.programs)
                self.assertEqual(len(raws), 1)
                self.restart()
                for _ in range(2):
                    self.rec(self.two(at))
                self.assertEqual(sorted(self.states()), ["mounted-ro", "no-files"])
                self.assertEqual((self.fake.raws, self.fake.mounted, self.fake.programs, self.opened()), (raws, shown, programs, 1))
                got = tdd.handle({"op": "eject", "disk": "sdj-SDJ"})
                self.assertTrue(got["ok"], got)
                self.assertEqual((self.fake.raws, self.fake.mounted), ({}, {}))

    def test_opened_again_when_its_program_stops(self):
        self.rec(self.two())
        for n in range(2, 4):
            self.fake.programs.clear()
            for _ in range(2):
                self.rec(self.two(1 if self.fake.raws else None))
            self.assertEqual((sorted(self.states()), self.opened()), (["mounted-ro", "no-files"], n))


class NamesOthers(Kit):
    def see(self, fstype, data):
        path = self.file("sdi1", data)
        self.rec([disk(children=[dict(part(fstype=fstype, uuid="U", label="L"), path=path)])])
        return self.one()

    def test_f2fs_that_names_a_device_is_never_mounted(self):
        for copy in (1024, 5120):
            tdd.STATE.update(parts={}, disks={})
            img = bytearray(16384)
            for at in (1024, 5120):
                struct.pack_into("<I", img, at, 0xF2F52010)
            img[copy + 2201 + 68:copy + 2201 + 68 + 8] = b"/dev/sda"
            p = self.see("f2fs", bytes(img))
            self.assertEqual((p["state"], self.mounts()), ("unsupported", []))
            self.assertIn("One of a set of drives (F2FS)", p["message"])

    def ext(self, **at):
        sb = bytearray(4096)
        for n, v in at.items():
            struct.pack_into("<I", sb, 1024 + int(n[1:]), v)
        return bytes(sb)

    def test_ext4_with_its_journal_on_another_device_opens_only_without_it(self):
        p = self.see("ext4", self.ext(o92=4, o228=0x801))
        self.assertEqual(p["state"], "mounted-ro")
        self.assertTrue(p["incomplete"])
        self.assertEqual([m[5].split(",")[-1] for m in self.mounts()], ["noload"])

    def test_ext4_as_usual_is_tried_with_its_journal(self):
        self.see("ext4", self.ext(o92=4, o224=8))
        self.assertNotIn("noload", self.mounts()[0][5])

    def test_ext4_that_carries_options_opens_without_its_journal(self):
        self.see("ext4", self.ext(o92=4, o224=8, o512=0x6E72756A))
        self.assertIn("noload", self.mounts()[0][5])


class Guard(Kit):
    """The write guard in front of NTFS (dm-flakey that fails writes)."""

    def setUp(self):
        super().setUp()
        self.guards = []

        def guard(rec):
            self.guards.append(rec["id"])
            tdd.add_layer(rec, "guard", "tidydrive-ro-" + rec["name"])
            self.fake.ro_devs.add("/dev/mapper/g")
            return "/dev/mapper/g"
        self.closed = []
        self.real = tdd.guard
        self.patch("guard", guard)
        old = tdd.CLOSERS["guard"]
        self.addCleanup(tdd.CLOSERS.__setitem__, "guard", old)
        tdd.CLOSERS["guard"] = lambda name, gone: (self.closed.append((name, gone)), (True, []))[1]

    def test_only_read_only_goes_through_it(self):
        self.rec([disk(children=[part()])])
        self.assertEqual(self.mounts()[-1][6], "/dev/mapper/g")
        tdd.handle({"op": "allow_changes", "part": PID})
        self.assertEqual((self.mounts()[-1][1], self.mounts()[-1][6], self.closed), ("-w", "/dev/sdi1", [("tidydrive-ro-sdi1", False)]))
        tdd.handle({"op": "read_only", "part": PID})
        self.assertEqual((self.mounts()[-1][1], self.mounts()[-1][6]), ("-r", "/dev/mapper/g"))
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(len(self.closed), 2)

    def test_a_drive_that_was_closed_properly_opens_as_before(self):
        """The ruling on review 1-states S4."""
        for says, dev in ((False, "/dev/sdi1"), (True, "/dev/mapper/g"), (None, "/dev/mapper/g")):
            tdd.STATE.update(parts={}, disks={})
            self.fake.mounted.clear()
            self.patch("on_disk_unclean", lambda d, t: says)
            self.rec([disk(children=[part()])])
            self.assertEqual(self.mounts()[-1][6], dev, says)
        self.assertEqual(len(self.guards), 2)

    def test_when_the_mount_through_it_fails_the_drive_opens_as_before(self):
        real = tdd.run
        self.patch("run", lambda cmd, timeout=60: (32, "", "wrong fs type") if cmd[0] == "mount" and cmd[6] == "/dev/mapper/g"
                   and not self.fake.cmds.append(cmd) else real(cmd, timeout))
        self.rec([disk(children=[part()])])
        self.assertEqual(([m[6] for m in self.mounts()], self.one()["state"]), (["/dev/mapper/g", "/dev/sdi1"], "mounted-ro"))
        self.assertEqual((self.closed, tdd.STATE["parts"][PID]["layers"]), ([("tidydrive-ro-sdi1", False)], []))
        self.assertTrue(any("write guard" in e for e in tdd.STATE["events"]))

    def test_its_place_is_there_when_the_drive_is_mounted(self):
        """First run in the test guest: dmsetup made the map, but no place for it in /dev/mapper (it leaves
        that to udev, which was told to stay out), so each mount failed and the drive opened with no guard."""
        real, places, maps = tdd.run, set(), set()

        def run(cmd, timeout=60):                  # as dmsetup 1.02 does it on the server's kernel
            if cmd[0] == "dmsetup":
                self.fake.cmds.append(cmd)
                name = next(a for a in cmd[2:] if a.startswith("tidydrive-"))
                own = "--verifyudev" in cmd or not {"--noudevrules", "--noudevsync"} <= set(cmd)
                if cmd[1] == "create":
                    maps.add(name)
                    self.fake.ro_devs.add("/dev/mapper/" + name)
                    if own:
                        places.add("/dev/mapper/" + name)
                else:
                    maps.discard(name)
                    places.discard("/dev/mapper/" + name)
                return 0, "", ""
            if cmd[0] == "mount" and "/dev/mapper/tidydrive-ro-sdi1" in cmd and not places:
                self.fake.cmds.append(cmd)
                return 32, "", "fsconfig() failed: /dev/mapper/tidydrive-ro-sdi1: Can't lookup blockdev."
            return real(cmd, timeout)
        self.patch("run", run)
        self.patch("guard", self.real)
        self.patch("map_there", lambda name: name in maps)
        tdd.CLOSERS["guard"] = tdd.close_guard
        size = self.file("size", b"2048\n")
        self.addCleanup(tdd.__dict__.pop, "open", None)
        tdd.open = lambda p, *a, **k: open(size if p == "/sys/class/block/sdi1/size" else p, *a, **k)
        self.rec([disk(children=[part()])])
        self.assertEqual(([m[6] for m in self.mounts()], self.one()["state"]), (["/dev/mapper/tidydrive-ro-sdi1"], "mounted-ro"))
        self.assertFalse([e for e in tdd.STATE["events"] if "write guard" in e])
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual((places, maps), (set(), set()))

    def test_a_drive_that_cannot_be_read_is_tried_once_through_it_and_once_without(self):
        self.fake.fail_mount = "can't read superblock"
        self.rec([disk(children=[part()])])
        self.assertEqual((len(self.mounts()), self.one()["state"], self.closed), (2, "error", [("tidydrive-ro-sdi1", False)]))

    def test_a_guard_left_on_a_map_goes_before_the_map(self):
        """review joined-1 T1"""
        self.patch("dm_maps", lambda: {"tidydrive-ro-dm-4": {"dm": "dm-5", "uuid": "", "ro": True, "size": 1, "on": ["dm-4"]},
                                       "tidydrive-ro-sdi1": {"dm": "dm-6", "uuid": "", "ro": True, "size": 1, "on": ["sdi1"]}})
        ours = os.path.join(tdd.CONF["root"], "Data (V1)")
        mi = self.file("mi", f"1 2 253:5 / {ours.replace(' ', chr(92) + '040')} ro - ntfs3 /dev/mapper/tidydrive-ro-dm-4 ro\n"
                             "1 2 253:5 / /elsewhere ro - ntfs3 /dev/mapper/tidydrive-ro-dm-4 ro\n".encode())
        self.addCleanup(tdd.__dict__.pop, "open", None)
        tdd.open = lambda p, *a, **k: open(mi if p == "/proc/self/mountinfo" else p, *a, **k)
        removed = []
        self.patch("close_guard", lambda name, gone: removed.append((name, gone)))
        tdd.close_guards_on("dm-4")
        self.assertEqual((self.cmds("umount"), removed), ([["umount", "-l", ours]], [("tidydrive-ro-dm-4", True)]))

    def test_an_ntfs_volume_inside_a_set(self):
        """review 4-sets-1 M3: a volume's own map is read-only, and that does not stop a write."""
        vol = {"name": "data", "path": "/dev/mapper/tidydrive-lvm-1", "fstype": "ntfs", "label": "Data", "uuid": "V1", "size": 1, "mountpoints": []}

        def opener(rec):
            tdd.add_layer(rec, "map", "tidydrive-lvm-1")
            return "opened", "", [dict(vol)]
        old = dict(tdd.OPENERS), dict(tdd.CLOSERS)
        self.addCleanup(lambda: (tdd.OPENERS.update(old[0]), tdd.CLOSERS.update(old[1])))
        tdd.OPENERS["LVM2_member"] = opener
        tdd.CLOSERS["map"] = lambda name, gone: (self.closed.append((name, gone)), (True, []))[1]
        devs = [disk(children=[part(fstype="LVM2_member")])]
        self.rec(devs)
        at = self.mounts()[-1]
        self.assertEqual(at[6], "/dev/mapper/g")
        # after a restart lsblk and /proc say nothing of the volume itself: its guard is what is mounted
        tdd.STATE.update(parts={}, disks={})
        self.fake.mounted[at[-1]]["source"] = "/dev/mapper/tidydrive-ro-data"
        self.patch("dm_maps", lambda: {"tidydrive-ro-data": {"dm": "dm-9", "uuid": "", "ro": True, "size": 1, "on": ["tidydrive-lvm-1"]}})
        self.rec(devs)
        self.assertEqual(len(self.mounts()), 1)
        inner = tdd.STATE["parts"][PID + "/data"]
        self.assertEqual((inner["state"], inner["path"], inner["layers"]), ("mounted-ro", at[-1], [("guard", "tidydrive-ro-data")]))
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual((self.closed, self.fake.mounted), ([("tidydrive-ro-data", False), ("tidydrive-lvm-1", False)], {}))
        self.closed.clear()
        tdd.STATE.update(parts={}, disks={})
        self.rec(devs)
        self.rec([])                                   # pulled out
        self.assertEqual((self.closed, self.fake.mounted), ([("tidydrive-ro-data", True), ("tidydrive-lvm-1", True)], {}))

    def test_pulled_out(self):
        self.rec([disk(children=[part()])])
        self.rec([])
        self.assertEqual((self.closed, self.fake.mounted), ([("tidydrive-ro-sdi1", True)], {}))

    def test_taken_over_after_a_restart(self):
        at = os.path.join(tdd.CONF["root"], "x")
        self.fake.mounted[at] = {"fstype": "ntfs3", "rw": False, "source": "/dev/mapper/tidydrive-ro-sdi1"}
        self.rec([disk(children=[part(mps=[at])])])
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(self.closed, [("tidydrive-ro-sdi1", False)])

    def test_other_formats_do_without(self):
        self.rec([disk(children=[part(fstype="ext4"), part("sdi2", "exfat", "U2", "B")])])
        self.assertEqual(self.guards, [])

    def test_when_it_cannot_be_made_the_drive_opens_as_before(self):
        self.dm_fails = True
        rec = {"id": PID, "dev": "/dev/no-such", "name": "sdi1"}
        self.assertEqual((self.real(rec), rec.get("layers")), ("/dev/no-such", None))


class CloseAll(Kit):
    """--close-all, before an older helper is put back. A made-up /sys/block: what lies on what."""

    def setUp(self):
        super().setUp()
        self.sys = os.path.join(self.tmp, "block")
        self.maps, self.closed = {}, []
        self.patch("SYS_BLOCK", self.sys)
        self.patch("raw_mounts", lambda top=None: set())
        self.patch("clear_show_place", lambda: None)
        old = dict(tdd.CLOSERS)
        self.addCleanup(tdd.CLOSERS.update, old)
        for kind in ("map", "guard", "lock", "array"):
            tdd.CLOSERS[kind] = lambda name, gone, kind=kind: self.close(kind, name, gone)
        self.patch("time", type("T", (), {"sleep": staticmethod(lambda s: None), "monotonic": time.monotonic,
                                          "strftime": time.strftime, "time": time.time}))

    def lay(self, n, name, on=(), uuid=""):
        for d in ("dm", "slaves", "holders"):
            os.makedirs(os.path.join(self.sys, n, d))
        if n.startswith("dm-"):
            for f, text in (("name", name), ("uuid", uuid)):
                with open(os.path.join(self.sys, n, "dm", f), "w") as w:
                    w.write(text + "\n")
        for o in on:
            os.symlink(os.path.join(self.sys, o), os.path.join(self.sys, n, "slaves", o))
            os.symlink(os.path.join(self.sys, n), os.path.join(self.sys, o, "holders", n))
        self.maps[name] = n

    def close(self, kind, name, gone):
        import shutil
        n = self.maps[name]
        self.assertFalse(gone)
        if os.listdir(os.path.join(self.sys, n, "holders")) or name in self.stay:
            return False, ["busy"]
        self.closed.append((kind, name))
        for o in os.listdir(os.path.join(self.sys, n, "slaves")):
            os.unlink(os.path.join(self.sys, o, "holders", n))
        shutil.rmtree(os.path.join(self.sys, n))
        return True, []

    stay = ()

    def world(self):
        self.lay("dm-0", "pve-root")
        self.lay("dm-1", "tidydrive-lock-a", uuid="CRYPT-LUKS2-x")
        self.lay("dm-2", "tidydrive-lvm-b", ["dm-1"])
        self.lay("dm-3", "tidydrive-ro-dm-2", ["dm-2"])
        self.lay("md127", "md127")
        self.lay("md_tidydrive-c", "md_tidydrive-c", ["dm-2"])
        for name in ("Cam (1)", "Old (2)"):
            at = os.path.join(tdd.CONF["root"], name)
            os.makedirs(at)
            self.fake.mounted[at] = {"fstype": "ntfs3", "rw": False}

    def test_all_of_it_goes_from_the_top_down_and_only_ours(self):
        self.world()
        self.assertEqual(tdd.close_all()[0], 0)
        self.assertEqual(self.fake.mounted, {})
        self.assertEqual(sorted(os.listdir(self.sys)), ["dm-0", "md127"])
        self.assertEqual([k for k, _ in self.closed][-2:], ["map", "lock"])
        self.assertFalse([c for c in self.cmds("umount") if "-l" in c or "-f" in c])
        self.assertEqual(tdd.close_all()[0], 0)        # and again: nothing left to do

    def test_in_use_changes_nothing(self):
        self.world()
        self.fake.busy = True
        code, words = tdd.close_all()
        self.assertEqual((code, len(self.fake.mounted), self.closed, self.cmds("umount")), (3, 2, [], []))
        self.assertIn("Cam (1) (tidydrive)", words)

    def test_one_that_does_not_close_is_named(self):
        self.world()
        self.stay = ("tidydrive-lvm-b",)
        code, words = tdd.close_all()
        self.assertEqual(code, 3)
        self.assertIn("tidydrive-lvm-b", words)

    def test_a_guard_on_a_map_whose_drive_went_is_not_alive(self):
        self.world()
        self.assertFalse(tdd.alive("dm-3"))            # nothing below the lock any more
        os.makedirs(os.path.join(self.sys, "sdi1"))
        os.symlink(os.path.join(self.sys, "sdi1"), os.path.join(self.sys, "dm-1", "slaves", "sdi1"))
        self.assertTrue(tdd.alive("dm-3"))


class NotClosed(Kit):
    def says(self, fstype, data):
        return tdd.on_disk_unclean(self.file("img", data), fstype)

    def test_jfs(self):
        for state, want in ((0, False), (1, True), (2, True)):
            self.assertIs(self.says("jfs", bytes(32768) + b"JFS1" + bytes(36) + struct.pack("<I", state) + bytes(64)), want)

    def test_hfs_and_hfsplus_wrapped(self):
        def mac(sig, attr, extra=b""):
            return (sig + bytes(8) + struct.pack(">H", attr) + extra).ljust(512, b"\0")
        self.assertIs(self.says("hfs", bytes(1024) + mac(b"BD", 0x100)), False)
        self.assertIs(self.says("hfs", bytes(1024) + mac(b"BD", 0)), True)
        for attr, want in ((0x100, False), (0, True)):
            mdb = bytearray(512)
            mdb[:2], mdb[124:126] = b"BD", b"H+"
            struct.pack_into(">I", mdb, 20, 4096)      # block size
            struct.pack_into(">H", mdb, 28, 8)         # first block, in 512s
            struct.pack_into(">H", mdb, 126, 2)        # the wrapped volume starts at block 2
            inner = b"H+\0\4" + struct.pack(">I", attr) + bytes(504)
            self.assertIs(self.says("hfsplus", bytes(1024) + bytes(mdb) + bytes(8 * 512 + 8192 + 1024 - 1536) + inner), want)

    def test_hfs_loads_the_letters_first(self):
        self.rec([disk(children=[part(fstype="hfs", uuid=None, label="Old")])])
        names = [c[0] for c in self.fake.cmds if c[0] in ("modprobe", "mount")]
        self.assertEqual((names, self.one()["state"]), (["modprobe", "mount"], "mounted-ro"))

    def test_nonsense_is_not_known(self):
        for t in ("jfs", "hfs", "hfsplus", "udf"):
            self.assertIsNone(self.says(t, os.urandom(1 << 20)), t)


class Swapped(Kit):
    """DRIVES-2: another card in the same reader. The kernel's count of the disk (`diskseq`) tells."""

    def setUp(self):
        super().setUp()
        self.seq = {"sdi": "7"}
        self.patch("disk_seq", lambda name: self.seq.get(name, "0"))
        self.patch("disc_seq", lambda d: self.seq.get(d["name"]))
        self.patch("PLUGS", os.path.join(self.tmp, "run", "plugs.json"))
        self.patch("SAVED", {"text": ""})
        self.patch("dm_maps", lambda: {})
        self.patch("mounted_from", lambda sources: [mp for mp, m in self.fake.mounted.items() if m.get("source") in sources])
        self.dropped = []
        self.patch("drop_map", lambda name: self.dropped.append(name))

    def card(self, label="Old", uuid="A", fstype="vfat"):
        return [disk(children=[part(fstype=fstype, label=label, uuid=uuid)])]

    def restart(self):
        for m in self.fake.mounted.values():
            m.setdefault("source", "/dev/sdi1")
        tdd.STATE.update(parts={}, disks={})
        self.patch("SAVED", {"text": ""})
        tdd.close_swapped()

    def test_changed_while_the_helper_was_down(self):
        self.rec(self.card())
        old = self.one()["path"]
        self.seq["sdi"] = "9"
        self.restart()
        self.assertEqual(self.fake.mounted, {})
        self.rec(self.card("New", "B"))
        self.assertEqual((self.one()["label"], self.one()["state"], self.one()["path"] == old), ("New", "mounted-ro", False))

    def test_a_copy_of_the_card_with_the_same_name_and_number(self):
        self.rec(self.card())
        self.seq["sdi"] = "9"
        n = len(self.mounts())
        self.restart()
        self.rec(self.card())
        self.assertEqual(len(self.mounts()), n + 1)      # opened anew, not taken over

    def test_the_same_card_is_taken_over(self):
        self.rec(self.card())
        self.restart()
        self.rec([disk(children=[part(fstype="vfat", label="Old", uuid="A", mps=list(self.fake.mounted))])])
        self.assertEqual((self.one()["state"], len(self.mounts()), self.cmds("umount")), ("mounted-ro", 1, []))

    def test_a_count_that_cannot_be_read_or_was_never_kept_closes_nothing(self):
        self.rec(self.card())
        for text in (None, "{", "[]", '{"sdi": 5}', '{"sdj": {"seq": "1"}}', '{"sdi": {"seq": "0"}}'):
            if text is None:
                os.unlink(tdd.PLUGS)
            else:
                with open(tdd.PLUGS, "w") as f:
                    f.write(text)
            self.restart()
            self.assertEqual(len(self.fake.mounted), 1, text)
        self.rec([disk(children=[part(fstype="vfat", label="Old", uuid="A", mps=list(self.fake.mounted))])])
        self.seq.clear()                                 # the kernel does not say it now
        self.restart()
        self.assertEqual(len(self.fake.mounted), 1)

    def test_volumes_of_the_old_card_go_with_their_maps(self):
        self.rec(self.card(fstype="ext4"))
        at = os.path.join(tdd.CONF["root"], "In a set")
        self.fake.mounted[at] = {"fstype": "ext4", "rw": False, "source": "/dev/mapper/tidydrive-lvm-1"}
        self.patch("dm_maps", lambda: {"tidydrive-lvm-1": {"dm": "dm-3", "uuid": "", "ro": True, "size": 1, "on": ["sdi1"]},
                                       "other": {"dm": "dm-4", "uuid": "", "ro": True, "size": 1, "on": ["sdj1"]}})
        self.seq["sdi"] = "9"
        self.patch("disk_names", lambda name: ["sdi", "sdi1"])
        self.restart()
        self.assertEqual((self.fake.mounted, self.dropped), ({}, ["tidydrive-lvm-1"]))
        # Only then can the kernel read the partitions of the new card, and udev its names: the first look waits for them.
        after = [c for c in self.fake.cmds if c[0] in ("blockdev", "udevadm", "lsblk") and "--setro" not in c]
        at = after.index(["blockdev", "--rereadpt", "/dev/sdi"])
        self.assertEqual(after[at + 1][:2], ["udevadm", "settle"])

    def test_nothing_is_opened_on_a_card_that_was_just_changed(self):
        """Between two looks: Allow changes was pressed for the old card."""
        self.rec(self.card())
        self.seq["sdi"] = "9"
        n = len(self.mounts())
        got = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertFalse(got["ok"])
        self.assertIn("another", got["message"])
        self.assertEqual(len(self.mounts()), n)
        self.rec(self.card("New", "B"))
        self.assertEqual((self.one()["label"], self.one()["state"]), ("New", "mounted-ro"))

    def test_its_partitions_are_read_again_and_judged_at_the_next_look(self):
        """The kernel keeps the old card's partitions while one of them is open."""
        path = self.file("sdi")
        self.rec([dict(d, path=path) for d in self.card()])
        self.seq["sdi"] = "9"
        self.rec([dict(d, path=path) for d in self.card()])          # still the old partitions
        self.assertEqual((tdd.view()["drives"], self.fake.mounted), ([], {}))
        at = self.fake.cmds.index(["blockdev", "--rereadpt", path])
        self.assertEqual(self.fake.cmds[at + 1][:2], ["udevadm", "settle"])
        self.rec([dict(d, path=path) for d in self.card("New", "B")])
        self.assertEqual((self.one()["label"], self.one()["state"]), ("New", "mounted-ro"))


class ReadErrors(Kit):
    """DRIVES-4: a damaged FAT folder reads as a shorter one; only the kernel's log tells (fs/fat/dir.c)."""

    def setUp(self):
        super().setUp()
        self.patch("PLUGS", os.path.join(self.tmp, "run", "plugs.json"))
        self.patch("KLOG", {"fd": None, "last": -1, "errors": {}, "lost": -1})
        self.lines, self.n = [], 100
        self.patch("disc_seq", lambda d: "7")
        self.patch("disk_seq", lambda name: "7")

        class Os:
            O_RDONLY, O_NONBLOCK, O_CLOEXEC = os.O_RDONLY, os.O_NONBLOCK, os.O_CLOEXEC

            @staticmethod
            def open(path, flags):
                assert path == "/dev/kmsg" and flags & os.O_NONBLOCK
                Os.at = 0
                return 99

            @staticmethod
            def read(fd, size):
                if Os.at >= len(self.lines):
                    raise BlockingIOError
                Os.at += 1
                line = self.lines[Os.at - 1]
                if isinstance(line, OSError):
                    raise line
                return line
        self.patch("klog_os", Os)

    def say(self, text, prio=3):
        self.n += 1
        self.lines.append(f"{prio},{self.n},{self.n * 1000},-;{text}\n SUBSYSTEM=block\n".encode())

    def errors(self):
        return [p["read_errors"] for p in tdd.view()["drives"][0]["parts"]]

    def drive(self):
        at = {r["name"]: [r["path"]] for r in tdd.STATE["parts"].values() if r["path"]}
        return [disk(children=[part(fstype="vfat", mps=at.get("sdi1")), part("sdi2", "exfat", "U2", "B", mps=at.get("sdi2")),
                               part("sdi3", "ext4", "U3", "C", mps=at.get("sdi3"))])]

    def test_only_errors_of_this_very_drive_count(self):
        self.say("FAT-fs (sdi1): Directory bread(block 9) failed")        # of the drive that was here before
        self.rec(self.drive())
        self.assertEqual(self.errors(), [0, 0, 0])
        self.say("FAT-fs (sdi1): Volume was not properly unmounted. Some data may be corrupt. Please run fsck.", 4)
        self.say("FAT-fs (sdj1): Directory bread(block 9) failed")
        self.say("FAT-fs (sdi11): Directory bread(block 9) failed")
        self.say("EXT4-fs (sdi3): error")
        self.assertEqual(self.errors(), [0, 0, 0])
        self.say("FAT-fs (sdi1): Directory bread(block 9) failed")
        self.say("FAT-fs (sdi1): error, fat_get_cluster: invalid cluster chain (i_pos 5)", 3 + 8 * 2)
        self.say("exFAT-fs (sdi2): error, invalid access to FAT (entry 0x00000001)")
        self.assertEqual(self.errors(), [2, 1, 0])

    def test_plugged_in_again_it_starts_at_none(self):
        self.rec(self.drive())
        self.say("FAT-fs (sdi1): FAT read failed (blocknr 3)")
        self.assertEqual(self.errors()[0], 1)
        self.rec([])
        self.rec(self.drive())
        self.assertEqual(self.errors()[0], 0)

    def test_a_restart_of_the_helper_forgets_none(self):
        self.say("FAT-fs (sdi1): FAT read failed (blocknr 3)")
        self.rec(self.drive())
        self.say("FAT-fs (sdi1): FAT read failed (blocknr 4)")
        again = self.drive()
        tdd.STATE.update(parts={}, disks={})
        self.patch("KLOG", {"fd": None, "last": -1, "errors": {}, "lost": -1})
        self.rec(again)
        self.assertEqual(self.errors()[0], 1)

    def test_a_drive_that_was_open_before_this_version_counts_all(self):
        self.say("FAT-fs (sdi1): FAT read failed (blocknr 3)")
        at = os.path.join(tdd.CONF["root"], "Old")
        self.fake.mounted[at] = {"fstype": "vfat", "rw": False, "source": "/dev/sdi1"}
        self.rec([disk(children=[part(fstype="vfat", mps=[at])])])
        self.assertEqual(self.errors(), [1])

    def test_lines_that_were_lost_are_not_taken_for_none(self):
        self.rec(self.drive())
        self.lines.append(BrokenPipeError())
        self.say("usb 1-1: something")
        self.assertEqual(self.errors(), [1, 1, 0])

    def test_a_log_that_cannot_be_read_is_not_known(self):
        self.patch("klog_os", type("No", (), {"O_RDONLY": 0, "O_NONBLOCK": 0, "O_CLOEXEC": 0, "open": staticmethod(
            lambda p, f: (_ for _ in ()).throw(PermissionError()))}))
        self.rec(self.drive())
        self.assertEqual(self.errors(), [None, None, 0])


class LocalTime(Kit):
    """FAT, and exFAT written by an old camera, keep the time of the clock on the wall, without its zone."""

    def setUp(self):
        super().setUp()
        self.patch("zone_minutes", lambda: 330)
        self.mi = self.file("mi")

        def opened(p, *a, **k):
            return open(self.mi if p == "/proc/self/mountinfo" else p, *a, **k)
        self.addCleanup(tdd.__dict__.pop, "open", None)
        tdd.open = opened

    def test_they_are_read_in_the_zone_of_the_server(self):
        for t, rw in (("vfat", False), ("vfat", True), ("exfat", False), ("exfat", True)):
            self.assertIn("time_offset=330", tdd.mount_options(t, rw)[1].split(","))
        for t in ("ntfs", "ext4", "hfsplus", "udf"):
            self.assertNotIn("time_offset", tdd.mount_options(t, False)[1])

    def test_a_server_on_utc_opens_them_as_before(self):
        self.patch("zone_minutes", lambda: 0)
        self.assertNotIn("time_offset", tdd.mount_options("vfat", False)[1])

    def test_the_list_says_what_the_open_drive_really_has(self):
        """Not the zone of now: a drive open since before this version, or over a change of the zone."""
        self.rec([disk(children=[part(fstype="vfat"), part("sdi2", "exfat", "U2", "B"), part("sdi3", "vfat", "U3", "C")])])
        paths = [tdd.STATE["parts"][DID + f"/sdi{n}"]["path"] for n in (1, 2, 3)]
        self.patch("zone_minutes", lambda: 60)
        with open(self.mi, "w") as f:
            for mp, word in zip(paths, (",time_offset=330", "", ",time_offset=-210,umask=0077")):
                f.write(f"1 2 8:1 / {mp.replace(' ', chr(92) + '040')} ro,nosuid shared:3 - vfat /dev/x ro,uid=1{word}\n")
        got = [p.get("time_offset_min") for p in tdd.view()["drives"][0]["parts"]]
        self.assertEqual(got, [330, None, -210])
        self.assertNotIn("time_offset_min", self.one(1))

    def test_the_zone_is_asked_afresh(self):
        old = os.environ.get("TZ")
        self.addCleanup(lambda: (os.environ.__setitem__("TZ", old) if old else os.environ.pop("TZ", None), time.tzset()))
        for zone, want in (("XXX-5:30", 330), ("YYY3:30", -210), ("UTC0", 0)):
            os.environ["TZ"] = zone                    # (as a new /etc/localtime)
            self.assertEqual(REAL_ZONE(), want)


if __name__ == "__main__":
    unittest.main()
