"""A drive that was not closed properly (drive safety update, ruling 1): the helper opens it
without its journal, or finds the NTFS log open, and says so in the field "incomplete".
Everything is faked or made up; no drive is touched."""
import os
import struct
import unittest
import zlib

import test_drives as td
from test_drives import DID, PID, Base, disk, part, tdd

RAW = {n: getattr(tdd, n, None) for n in ("on_disk_unclean", "opened_without_journal", "windows_hibernated")}
JOURNALED = ["ext3", "ext4", "xfs", "btrfs", "f2fs"]
NO_JOURNAL = ("noload", "norecovery", "nologreplay")


def without_journal(cmd):
    return any(w in cmd[5] for w in NO_JOURNAL)


class Kit(Base):
    def setUp(self):
        super().setUp()
        for n, f in RAW.items():
            setattr(tdd, n, f)
        self.unclean = False                       # what the look at the drive itself finds
        self.flags = {}                            # mount point -> without its journal?
        tdd.on_disk_unclean = lambda dev, fstype: self.unclean
        tdd.opened_without_journal = lambda mp: self.flags.get(mp, False)
        self.refuse_plain = False
        plain = self.fake.__call__

        def cmd(c, timeout=60):
            if c[0] == "mount" and self.refuse_plain and c[1] == "-r" and not without_journal(c):
                self.fake.cmds.append(c)
                return 32, "", "mount: cannot mount read-only"
            return plain(c, timeout)
        tdd.run = cmd

    def tearDown(self):
        for n, f in RAW.items():
            setattr(tdd, n, f)

    def open(self, fstype):
        self.rec([disk(children=[part(fstype=fstype, uuid="U-1", label="Cam")])])
        return tdd.view()["drives"][0]["parts"][0]


class TestHostile(unittest.TestCase):
    """The name of Windows' own file, made by whoever made the drive (security review, M1)."""

    def setUp(self):
        import tempfile
        self.top = tempfile.TemporaryDirectory()
        self.at = os.path.join(self.top.name, "hiberfil.sys")

    def tearDown(self):
        self.top.cleanup()

    def look(self):
        import threading
        box = {}
        t = threading.Thread(target=lambda: box.update(v=tdd.windows_hibernated(self.top.name)), daemon=True)
        t.start()
        t.join(5)
        self.assertFalse(t.is_alive(), "the helper hangs")
        return box["v"]

    def test_a_pipe_of_that_name_does_not_hold_the_helper(self):
        os.mkfifo(self.at)
        self.assertIsNone(self.look())

    def test_a_link_of_that_name_is_not_followed(self):
        other = os.path.join(self.top.name, "other")
        with open(other, "wb") as f:
            f.write(b"HIBR")
        os.symlink(other, self.at)
        self.assertIsNone(self.look())

    def test_a_plain_file_is_read(self):
        for head, held in ((b"hibr", True), (b"\0\0\0\0", False)):
            with open(self.at, "wb") as f:
                f.write(head)
            self.assertIs(self.look(), held)

    def test_a_made_up_boot_sector_is_only_cannot_tell(self):
        boot = bytearray(4096)
        boot[3:11] = b"NTFS    "
        struct.pack_into("<HB", boot, 11, 512, 129)
        struct.pack_into("<Q", boot, 48, 1 << 60)
        struct.pack_into("<b", boot, 64, -10)
        with open(self.at, "wb") as f:
            f.write(boot)
        self.assertIsNone(RAW["on_disk_unclean"](self.at, "ntfs"))

    def test_btrfs_opens_at_its_top_and_not_at_a_part_it_names(self):
        self.assertIn("subvolid=5", tdd.mount_options("btrfs", False)[1].split(","))


class TestField(Kit):
    def test_a_drive_closed_properly_is_opened_with_its_journal_and_is_whole(self):
        for fs in JOURNALED:
            with self.subTest(fs):
                tdd.STATE.update(parts={}, disks={}); self.fake.mounted.clear(); self.fake.cmds.clear()
                p = self.open(fs)
                self.assertEqual((p["state"], p.get("incomplete")), ("mounted-ro", False))
                self.assertEqual(len(self.mounts()), 1)
                self.assertFalse(without_journal(self.mounts()[0]))

    def test_a_drive_whose_journal_was_not_replayed_says_so(self):
        self.refuse_plain = True
        for fs in JOURNALED:
            with self.subTest(fs):
                tdd.STATE.update(parts={}, disks={}); self.fake.mounted.clear(); self.fake.cmds.clear()
                p = self.open(fs)
                self.assertEqual((p["state"], p.get("incomplete")), ("mounted-ro", True))
                last = self.mounts()[-1]
                self.assertTrue(without_journal(last))
                self.assertEqual(last[1], "-r")
                # Read-only for the device itself before the first try.
                self.assertEqual([c[:2] for c in self.fake.cmds if c[0] in ("blockdev", "mount")][0], ["blockdev", "--setro"])
                self.assertFalse(any(c[:2] == ["blockdev", "--setrw"] for c in self.fake.cmds))

    def test_a_first_try_that_never_ended_is_not_tried_again(self):
        real = tdd.run
        tdd.run = lambda c, timeout=60: ((self.fake.cmds.append(c) or (124, "", "timed out")) if c[0] == "mount" else real(c, timeout))
        p = self.open("xfs")
        self.assertEqual(p["state"], "error")
        self.assertEqual(len(self.mounts()), 1)

    def test_ntfs_and_mac_by_the_drive_itself(self):
        for fs in ("ntfs", "hfsplus"):
            for found, said in ((False, False), (True, True), (None, True)):
                with self.subTest(fs=fs, found=found):
                    tdd.STATE.update(parts={}, disks={}); self.fake.mounted.clear()
                    self.unclean = found
                    self.assertIs(self.open(fs).get("incomplete"), said)

    def test_f2fs_opens_with_its_journal_passed_by_in_silence(self):
        """Its driver opens a drive pulled out, read-only, when it sees nothing to bring back."""
        for found, said in ((False, False), (True, True), (None, True)):
            with self.subTest(found=found):
                tdd.STATE.update(parts={}, disks={}); self.fake.mounted.clear()
                self.unclean = found
                self.assertIs(self.open("f2fs").get("incomplete"), said)
                at = [m for m in self.fake.mounted][0]        # and after a restart of the helper
                tdd.STATE.update(parts={}, disks={})
                tdd.reconcile([disk(children=[part(fstype="f2fs", uuid="U-1", label="Cam", mps=[at])])])
                self.assertIs(tdd.view()["drives"][0]["parts"][0].get("incomplete"), said)

    def test_ntfs_opened_for_changes_was_replayed_and_read_only_looks_again(self):
        self.unclean = True
        self.assertIs(self.open("ntfs").get("incomplete"), True)
        tdd.windows_hibernated = lambda t: False
        ans = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertIs(ans["drives"][0]["parts"][0].get("incomplete"), False)
        ans = tdd.handle({"op": "read_only", "part": PID})
        self.assertIs(ans["drives"][0]["parts"][0].get("incomplete"), True)

    def test_a_drive_windows_still_holds_is_not_whole(self):
        real = tdd.windows_hibernated
        try:
            for held, said in ((True, True), (None, True), (False, False)):
                tdd.STATE.update(parts={}, disks={}); self.fake.mounted.clear()
                tdd.windows_hibernated = lambda t, h=held: h
                self.assertIs(self.open("ntfs").get("incomplete"), said)
        finally:
            tdd.windows_hibernated = real

    def test_it_survives_a_restart_of_the_helper(self):
        self.refuse_plain = True
        p = self.open("xfs")
        at = [m for m in self.fake.mounted][0]
        for without, said in ((True, True), (False, False), (None, True)):
            tdd.STATE.update(parts={}, disks={})
            self.flags[at] = without
            self.devs = [disk(children=[part(fstype="xfs", uuid="U-1", label="Cam", mps=[at])])]
            tdd.reconcile(self.devs)
            self.assertIs(tdd.view()["drives"][0]["parts"][0].get("incomplete"), said)
        self.assertEqual(p["state"], "mounted-ro")

    def test_formats_with_no_journal_are_not_marked(self):
        self.unclean = None
        for fs in ("vfat", "exfat", "ext2", "iso9660", "udf"):
            with self.subTest(fs):
                tdd.STATE.update(parts={}, disks={}); self.fake.mounted.clear()
                self.assertIs(self.open(fs).get("incomplete"), False)

    def test_a_drive_that_is_not_open_has_no_claim(self):
        self.fake.fail_mount = "wrong fs type"
        self.assertIs(self.open("ntfs").get("incomplete"), False)

    def test_ext2_opens_without_the_option_it_does_not_know(self):
        self.open("ext2")
        self.assertEqual([c[3] for c in self.mounts()], ["ext2"])
        self.assertFalse(without_journal(self.mounts()[0]))


def ntfs_image(path, vol_flags=0, log=b"\xff" * 8192, spc=8):
    """The few bytes of an NTFS volume the helper reads: boot sector, records 2 and 3, the log."""
    cl, mft, logat = 512 * spc, 4, 40
    img = bytearray(cl * 60)
    img[3:11] = b"NTFS    "
    struct.pack_into("<HB", img, 11, 512, spc)
    struct.pack_into("<Q", img, 48, mft)
    struct.pack_into("<b", img, 64, -10)
    def record(n, attr):
        r = bytearray(1024)
        r[:4] = b"FILE"
        struct.pack_into("<HH", r, 4, 48, 3)
        struct.pack_into("<H", r, 20, 56)
        r[56:56 + len(attr)] = attr
        struct.pack_into("<I", r, 56 + len(attr), 0xFFFFFFFF)
        for i in (1, 2):                           # the fixups: real bytes kept in the array
            r[48 + 2 * i:50 + 2 * i] = r[512 * i - 2:512 * i]
            r[512 * i - 2:512 * i] = b"\x07\x00"
        r[48:50] = b"\x07\x00"
        img[mft * cl + n * 1024:mft * cl + n * 1024 + 1024] = r
    data = bytearray(80)
    struct.pack_into("<IIBB", data, 0, 0x80, 80, 1, 0)
    struct.pack_into("<H", data, 32, 64)
    data[64:68] = bytes([0x11, 8, logat, 0])
    record(2, bytes(data))
    vol = bytearray(40)
    struct.pack_into("<IIBB", vol, 0, 0x70, 40, 0, 0)
    struct.pack_into("<IH", vol, 16, 12, 24)
    struct.pack_into("<BBH", vol, 32, 3, 1, vol_flags)
    record(3, bytes(vol))
    img[logat * cl:logat * cl + len(log)] = log
    with open(path, "wb") as f:
        f.write(img)
    return path


def f2fs_image(path, one, two, magic=0xF2F52010, log_block=12, payload=0, node=None, bad=None, where=5, spoil=None):
    """The few bytes of an F2FS drive the helper reads: the superblock, the two checkpoints, each
    (version, flags, version at its end), and `node`: (log, version) of the block after the last
    one a checkpoint knows of. `bad`: the pack (0, 1) and end ("head", "foot") with a wrong sum."""
    block = 1 << log_block
    img = bytearray(block * 2600)
    struct.pack_into("<I", img, 1024, magic)
    struct.pack_into("<II", img, 1024 + 16, log_block, 9)
    struct.pack_into("<I", img, 1024 + 76, 16)
    struct.pack_into("<I", img, 1024 + 92, 1040)       # where the logs begin
    img[block + 1024:block + 1024 + 96] = img[1024:1024 + 96]
    if spoil == "superblock":
        img[1024 + 92] ^= 2

    def seal(at):
        struct.pack_into("<I", img, at + 164, block - 4)
        said = zlib.crc32(bytes(img[at:at + block - 4]), 0xF2F52010 ^ 0xFFFFFFFF) ^ 0xFFFFFFFF
        struct.pack_into("<I", img, at + block - 4, said)

    size = 8 + payload
    for k, (at, (version, flags, end)) in enumerate(((16, one), (16 + 512, two))):
        for end_of, v, n in (("head", version, at), ("foot", end, at + size - 1)):
            struct.pack_into("<Q", img, n * block, v)
            for log in range(3):
                struct.pack_into("<I", img, n * block + 36 + 4 * log, log)
                struct.pack_into("<H", img, n * block + 68 + 2 * log, where)
            struct.pack_into("<II", img, n * block + 132, flags, size)
            seal(n * block)
            if bad == (k, end_of):
                img[n * block + 20] ^= 1
    if spoil == "newest":
        img[16 * block:17 * block] = bytes(block)
    if node:
        log, version = node
        struct.pack_into("<Q", img, (1040 + log * 512 + 5 + 1) * block - 12, version)
    with open(path, "wb") as f:
        f.write(img)
    return path


class TestF2fsOnDisk(unittest.TestCase):
    def look(self, *a, **kw):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            return RAW["on_disk_unclean"](f2fs_image(os.path.join(d, "img"), *a, **kw), "f2fs")

    def test_closed_properly_or_not_by_the_newest_checkpoint(self):
        self.assertIs(self.look((8, 1, 8), (7, 0, 7)), False)
        self.assertIs(self.look((8, 0, 8), (7, 1, 7)), True)
        self.assertIs(self.look((8, 1, 8), (9, 0, 9)), True)
        self.assertIs(self.look((8, 0, 8), (9, 0x85, 9)), False)
        self.assertIs(self.look((1, 1, 1), (0, 0, 0)), False)          # new, never used
        self.assertIs(self.look((8, 1, 8), (7, 0, 7), log_block=14), False)
        self.assertIs(self.look((8, 1, 8), (7, 0, 7), payload=3), False)

    def test_a_checkpoint_cut_in_the_middle_was_not_closed(self):
        self.assertIs(self.look((8, 1, 8), (9, 1, 7)), True)

    def test_a_checkpoint_the_kernel_does_not_take_is_not_believed(self):
        for end in ("head", "foot"):
            self.assertIs(self.look((9, 1, 9), (8, 0, 8), bad=(0, end)), True)
            self.assertIs(self.look((9, 1, 9), (8, 1, 8), bad=(0, end)), True)
        self.assertIsNot(self.look((1, 0, 1), (2 ** 64 - 1, 1, 2 ** 64 - 1)), False)
        self.assertIsNot(self.look((0, 0, 0), (2 ** 64 - 1, 1, 2 ** 64 - 1)), False)
        self.assertIsNot(self.look((8, 0, 8), (8, 1, 8)), False)
        self.assertIsNot(self.look((9, 0, 9), (8, 1, 8), spoil="newest"), False)

    def test_two_superblocks_that_do_not_agree_are_not_believed(self):
        self.assertIsNone(self.look((8, 1, 8), (7, 1, 7), spoil="superblock"))

    def test_files_saved_after_the_last_proper_close_are_seen(self):
        """Pulled out before the first checkpoint: the note of the last close is still there."""
        for log in range(3):
            self.assertIs(self.look((8, 1, 8), (7, 1, 7), node=(log, 8)), True)
            self.assertIs(self.look((8, 1, 8), (7, 1, 7), node=(log, (77 << 32) | 8)), True)
            self.assertIs(self.look((8, 1, 8), (7, 1, 7), node=(log, 7)), False)
        self.assertIsNone(self.look((8, 1, 8), (7, 1, 7), where=512))

    def test_a_drive_with_a_noted_fault_is_not_whole(self):
        for fault in (0x8, 0x10):
            self.assertIs(self.look((8, 1 | fault, 8), (7, 1, 7)), True)

    def test_what_cannot_be_read_is_not_called_clean(self):
        self.assertIsNone(self.look((8, 1, 7), (9, 1, 6)))
        self.assertIsNone(self.look((8, 1, 8), (7, 1, 7), magic=5))


def restart_page(lsn, in_use, flags, magic=b"RSTR"):
    p = bytearray(4096)
    p[:4] = magic
    struct.pack_into("<H", p, 24, 0x30)
    struct.pack_into("<QHHHH", p, 0x30, lsn, 1, 0xFFFF, in_use, flags)
    return bytes(p)


class TestOnDisk(unittest.TestCase):
    def look(self, fstype="ntfs", **kw):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            return RAW["on_disk_unclean"](ntfs_image(os.path.join(d, "img"), **kw), fstype)

    def test_a_new_or_replayed_log_is_clean(self):
        self.assertIs(self.look(), False)

    def test_windows_marks_the_volume_dirty(self):
        self.assertIs(self.look(vol_flags=1), True)

    def test_a_log_still_open_is_unclean(self):
        self.assertIs(self.look(log=restart_page(50, 0, 0) + restart_page(40, 0xFFFF, 2)), True)

    def test_a_log_closed_by_windows_is_clean(self):
        self.assertIs(self.look(log=restart_page(50, 0, 2) * 2), False)
        self.assertIs(self.look(log=restart_page(50, 0xFFFF, 0) * 2), False)

    def test_the_newer_restart_page_counts(self):
        self.assertIs(self.look(log=restart_page(40, 0xFFFF, 2) + restart_page(50, 0, 0)), True)
        self.assertIs(self.look(log=restart_page(40, 0, 0) + restart_page(50, 0xFFFF, 2)), False)

    def test_what_cannot_be_read_is_not_called_clean(self):
        self.assertIsNone(self.look(log=b"\0" * 8192))
        import tempfile
        with tempfile.NamedTemporaryFile() as f:
            f.write(b"\0" * 9000); f.flush()
            self.assertIsNone(RAW["on_disk_unclean"](f.name, "ntfs"))
            self.assertIsNone(RAW["on_disk_unclean"](f.name, "hfsplus"))
        self.assertIsNone(RAW["on_disk_unclean"]("/nonexistent", "ntfs"))

    def test_mac_drive_closed_or_not(self):
        import tempfile
        for sig in (b"H+", b"HX"):
            for attrs, said in ((0x2100, False), (0x2000, True)):
                with tempfile.NamedTemporaryFile() as f:
                    f.write(b"\0" * 1024 + sig + struct.pack(">HI", 4, attrs) + b"\0" * 600); f.flush()
                    self.assertIs(RAW["on_disk_unclean"](f.name, "hfsplus"), said)


class TestMountFlags(unittest.TestCase):
    def test_the_kernels_own_words_for_a_mount_without_its_journal(self):
        import builtins
        import io
        line = "36 25 7:1 / /mnt/d/Cam ro,nosuid - {t} /dev/sdi1 ro,{o}\n"
        for t, o, said in (("ext4", "norecovery", True), ("xfs", "attr2,norecovery,noquota", True),
                           ("btrfs", "rescue=nologreplay,space_cache=v2", True), ("btrfs", "space_cache=v2", False),
                           ("f2fs", "disable_roll_forward,lazytime", True), ("ext4", "relatime", False)):
            tdd.open = lambda *a, text=line.format(t=t, o=o), **k: io.StringIO(text)
            try:
                self.assertIs(RAW["opened_without_journal"]("/mnt/d/Cam"), said, (t, o))
                self.assertIsNone(RAW["opened_without_journal"]("/mnt/d/Other"))
            finally:
                del tdd.open


if __name__ == "__main__":
    unittest.main()
