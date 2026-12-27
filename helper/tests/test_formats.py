"""The shared piece of the drive formats update: one table of formats, each partition judged
alone, volumes inside a partition, and what the helper opened behind a mount closed in order.
Every system command is faked (test_drives.py). Each format's own tests are in test_formats_*.py."""
import unittest

import test_drives as td
from test_drives import DID, PID, Base, disk, part, tdd


class Table(unittest.TestCase):
    def test_every_line_is_whole(self):
        for t, f in tdd.FORMATS.items():
            with self.subTest(t):
                self.assertEqual(set(f), {"name", "driver", "options", "owners", "journal"})
                self.assertIn(f["owners"], ("forced", "own"))
                self.assertEqual("{own}" in f["options"] or f["driver"] in tdd.DRIVER_PROGRAMS, f["owners"] == "forced")
                self.assertTrue(f["name"])
                self.assertNotIn(t, tdd.CONTAINERS)
                self.assertNotIn(t, tdd.SERVER_TYPES)
        for t, c in tdd.CONTAINERS.items():
            self.assertIn(c["state"], tdd.STATES, t)

    def test_changes_only_on_windows_formats_whatever_is_asked(self):
        self.assertEqual(tdd.RW_TYPES, {"ntfs", "exfat", "vfat"})
        for t, f in tdd.FORMATS.items():
            if f["driver"] in tdd.DRIVER_PROGRAMS:
                continue
            for rw in (False, True):
                words = tdd.mount_options(t, rw)[1].split(",")
                self.assertEqual(words[0], "rw" if rw and t in tdd.RW_TYPES else "ro", t)
                self.assertEqual(words[-3:], ["nodev", "nosuid", "noexec"], t)
                self.assertNotIn("force", words)


class EachPartitionAlone(Base):
    def state(self, n):
        return tdd.STATE["parts"][f"{DID}/sdi{n}"]["state"]

    def test_files_beside_the_servers_kinds_open(self):
        self.rec([disk(children=[part("sdi1", "ext4", "U1", "Files"), part("sdi2", "swap", "U2", ""),
                                 part("sdi3", "drbd", "U3", ""), part("sdi4", "ntfs", "U4", "Win")])])
        self.assertEqual([self.state(n) for n in (1, 2, 3, 4)], ["mounted-ro", "no-files", "server", "mounted-ro"])
        self.assertEqual(len(self.mounts()), 2)
        self.assertFalse(tdd.view()["drives"][0]["can_eject"])           # a part of it is the server's

    def test_swap_does_not_hold_back_eject(self):
        self.rec([disk(children=[part("sdi1", "ext4", "U1", "Files"), part("sdi2", "swap", "U2", "")])])
        self.assertTrue(tdd.view()["drives"][0]["can_eject"])
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])

    def test_a_volume_someone_else_opened_makes_only_its_partition_the_servers(self):
        lv = {"name": "vg-data", "path": "/dev/mapper/vg-data", "type": "lvm", "fstype": "ext4", "mountpoints": [None]}
        self.rec([disk(children=[part("sdi1", "LVM2_member", "U1", "", children=[lv]), part("sdi2", "ntfs", "U2", "Win")])])
        self.assertEqual([self.state(1), self.state(2)], ["server", "mounted-ro"])

    def test_a_config_that_names_the_disk_takes_all_of_it(self):
        tdd.dev_names = lambda path: {path, "/dev/disk/by-id/usb-VM_DISK-0:0"} if path == "/dev/sdi" else {path}
        self.addCleanup(setattr, tdd, "dev_names", td.REAL_DEV_NAMES)
        self.rec([disk(children=[part("sdi1", "ntfs", "U1", "A"), part("sdi2", "swap", "U2", "")])])
        self.assertEqual([self.state(1), self.state(2)], ["server", "server"])
        self.assertEqual(self.mounts(), [])


class VolumesInside(Base):
    """With a made-up opener: a lock (needs a password), then a box with two volumes, one of
    them a box itself."""

    def setUp(self):
        super().setUp()
        self.closed, self.held = [], set()

        def box(rec):
            tdd.add_layer(rec, "test", "tidydrive-" + rec["name"])
            if rec["name"] == "deep":
                return "volumes", "", [self.vol("last", "exfat")]
            return "volumes", "Holds 2 volumes.", [self.vol("files", "ext4"), self.vol("deep", "LVM2_member")]

        def close(name, gone):
            if name in self.held and not gone:
                return False, ["someone"]
            self.closed.append((name, gone))
            return True, []
        old = dict(tdd.OPENERS)
        self.addCleanup(lambda: (tdd.OPENERS.clear(), tdd.OPENERS.update(old)))
        self.addCleanup(tdd.CLOSERS.pop, "test")
        tdd.OPENERS["LVM2_member"] = box
        tdd.CLOSERS["test"] = close
        self.devs = [disk(children=[part("sdi1", "LVM2_member", "BOX", "")])]

    @staticmethod
    def vol(name, fstype):
        return {"name": name, "path": "/dev/mapper/tidydrive-" + name, "fstype": fstype, "label": name, "uuid": "U-" + name, "size": 5}

    def test_volumes_open_and_stay(self):
        for _ in range(3):
            self.rec(self.devs)
        parts = tdd.view()["drives"][0]["parts"]
        self.assertEqual([(p["id"], p["state"], p["inside"]) for p in parts],
                         [(PID, "volumes", None), (PID + "/files", "mounted-ro", PID), (PID + "/deep", "volumes", PID),
                          (PID + "/deep/last", "mounted-ro", PID + "/deep")])
        self.assertEqual(len(self.mounts()), 2)
        self.assertEqual(self.closed, [])

    def test_eject_closes_all_the_inner_ones_first(self):
        self.rec(self.devs)
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(self.fake.mounted, {})
        self.assertEqual(self.closed, [("tidydrive-deep", False), ("tidydrive-sdi1", False)])

    def test_what_cannot_be_closed_holds_back_eject_and_is_tried_again(self):
        self.rec(self.devs)
        self.held = {"tidydrive-sdi1"}
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertEqual((r["ok"], r["error"], r["users"]), (False, "busy", ["someone"]))
        self.held = set()
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(self.closed[-1], ("tidydrive-sdi1", False))

    def test_pulled_out_closes_all_without_waiting(self):
        self.rec(self.devs)
        self.held = {"tidydrive-deep", "tidydrive-sdi1"}
        self.rec([])
        self.assertEqual((tdd.STATE["parts"], self.fake.mounted), ({}, {}))
        self.assertEqual(self.closed, [("tidydrive-deep", True), ("tidydrive-sdi1", True)])

    def test_without_an_opener_it_is_left_alone_as_before(self):
        tdd.OPENERS.clear()
        self.rec(self.devs)
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "server")


if __name__ == "__main__":
    unittest.main()
