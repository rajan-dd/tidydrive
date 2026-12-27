"""Drive formats, part 5: our own ReiserFS reader, Mac (APFS) with one or more volumes, and words
for every kind that nothing can read. Real drives of these kinds: the guest tests."""
import gzip
import hashlib
import os
import random
import stat
import struct
import shutil
import tempfile
import threading
import time
import unittest

import test_drives as td
from test_drives import DID, PID, Base, disk, part, tdd

DATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data")

# Every name util-linux 2.41 (Debian 13) can give a partition: `.name` of each prober in its
# libblkid/src/superblocks/*.c, but for the frame's own ("superblocks").
BLKID = """
    BitLocker DM_integrity DM_snapshot_cow DM_verity_hash LVM1_member LVM2_member ReFS VMFS VMFS_volume_member
    adaptec_raid_member apfs bcache bcachefs befs bfs btrfs ceph_bluestore cramfs crypto_LUKS cs_fvault2
    ddf_raid_member drbd drbdmanage_control_volume drbdproxy_datalog erofs exfat exfs ext2 ext3 ext4 ext4dev f2fs
    gfs gfs2 hfs hfsplus hpfs hpt37x_raid_member hpt45x_raid_member iso9660 isw_raid_member jbd jfs
    jmicron_raid_member linux_raid_member lsi_mega_raid_member minix mpool nilfs2 nss ntfs nvidia_raid_member ocfs
    ocfs2 oracleasm promise_fasttrack_raid_member reiser4 reiserfs romfs silicon_medley_raid_member squashfs
    squashfs3 stratis swap swsuspend sysv ubi ubifs udf ufs vdo vfat via_raid_member vxfs xenix xfs
    xfs_external_log zfs_member zonefs""".split()


class EveryKind(Base):
    def test_every_name_blkid_gives_has_words(self):
        self.assertEqual(len(BLKID), 79)
        for t in BLKID:
            with self.subTest(t):
                places = [p for p in (tdd.FORMATS, tdd.CONTAINERS, tdd.NO_FILES, tdd.UNREADABLE, tdd.SERVER_TYPES) if t in p]
                self.assertEqual(len(places), 1)
                if places[0] in (tdd.FORMATS, tdd.CONTAINERS):
                    continue
                tdd.STATE.update(parts={}, disks={})
                self.rec([disk(children=[part(fstype=t)])])
                p = tdd.view()["drives"][0]["parts"][0]
                self.assertIn(p["state"], ("unsupported", "no-files", "server"))
                self.assertNotIn("this kind of drive", p["message"])
                self.assertNotIn("Empty or unknown", p["message"])
                self.assertTrue(p["message"].endswith("."), p["message"])
                self.assertNotIn("format it", p["message"].lower())
        self.assertEqual(self.mounts(), [])

    def test_the_words_say_what_to_do(self):
        for t, (name, words) in tdd.UNREADABLE_KINDS.items():
            with self.subTest(t):
                self.assertTrue(name)
                self.assertIn("TidyDrive cannot read it. ", words)
                self.assertRegex(words, r"(Plug|Copy the files off)")
                self.assertEqual(tdd.format_name(t), name)

    def test_new_kinds_the_kernel_reads(self):
        for t in ("squashfs", "erofs", "ext4dev"):
            tdd.STATE.update(parts={}, disks={})
            self.rec([disk(children=[part(fstype=t)])])
            self.assertEqual(tdd.STATE["parts"][PID]["state"], "mounted-ro", t)
            self.assertIn("/dev/sdi1", self.fake.ro_devs)

    def test_minix_is_words_only(self):
        """Its driver in the server's kernel is hardly tested, and known by two bytes: not worth it."""
        self.rec([disk(children=[part(fstype="minix")])])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "unsupported")
        self.assertIn("Minix", tdd.STATE["parts"][PID]["message"])


def until_known(case, devs):
    """Rounds until every partition was looked at; the longest round in seconds."""
    longest = 0
    for _ in range(400):
        t = time.monotonic()
        case.rec(devs)
        longest = max(longest, time.monotonic() - t)
        if all(p["state"] != "new" for p in tdd.STATE["parts"].values()):
            return longest
        time.sleep(0.01)
    case.fail("still not looked at")


class NoName(Base):
    """A partition or drive lsblk has no name for."""

    def look(self, content, whole=False, parttype=None, size=8 << 20):
        path = os.path.join(self.tmp, "dev")
        with open(path, "wb") as f:
            f.truncate(size)
            for at, data in content:
                f.seek(at)
                f.write(data)
        tdd.STATE.update(parts={}, disks={})
        p = dict(part(fstype=None, uuid=None, label=None), path=path, parttype=parttype)
        tdd.LOOKS.clear()
        until_known(self, [dict(disk(), path=path) if whole else disk(children=[p])])
        parts = tdd.view()["drives"][0]["parts"]
        self.assertEqual(len(parts), 1)
        self.assertEqual(self.mounts(), [])
        self.assertTrue(tdd.view()["drives"][0]["can_eject"])
        self.assertNotRegex(parts[0]["message"].lower(), r"\bformat it\b")
        return parts[0]["state"], parts[0]["message"]

    def test_empty_blank_and_unknown_are_three_sentences(self):
        text = b"some words of a kind nobody knows " * 9000
        empty, blank, unknown = self.look([]), self.look([], whole=True), self.look([(0, text)])
        self.assertIn("This partition looks empty", empty[1])
        self.assertIn("This drive looks blank", blank[1])
        self.assertIn("does not know what kind", unknown[1])
        self.assertEqual((empty[0], blank[0], unknown[0]), ("no-files", "no-files", "unsupported"))
        for words in (empty[1], blank[1]):             # it did not read all of it, so it does not say so
            self.assertIn("It did not read all of it.", words)
            self.assertIn("change nothing on it", words)
        self.assertIn("looks empty", self.look([(0, b"\xff" * (8 << 20))])[1])      # a wiped memory stick

    def test_files_behind_an_empty_start_are_not_called_blank(self):
        for whole in (False, True):
            for at in (3 << 20, (8 << 20) - 5000):
                self.assertIn("does not know", self.look([(at, b"photo" * 20000)][:1] if at < 4 << 20 else [(at, b"photo" * 100)], whole)[1])

    def test_an_empty_list_of_partitions(self):
        self.assertIn("looks blank", self.look([(510, b"\x55\xaa")], whole=True)[1])
        end = (8 << 20) - 512
        self.assertIn("looks blank", self.look([(510, b"\x55\xaa"), (512, b"EFI PART"), (end, b"EFI PART")], whole=True)[1])
        state, words = self.look([(510, b"\x55\xaa"), (4 << 20, b"photo" * 30000)], whole=True)
        self.assertEqual(state, "unsupported")
        self.assertIn("something is saved on it", words)

    def test_scrambled(self):
        self.assertIn("VeraCrypt", self.look([(0, random.Random(1).randbytes(1 << 20))])[1])

    def test_marks_of_two_kinds(self):
        real = self.fake.__call__
        tdd.run = lambda cmd, timeout=60: (8, "", "ambivalent result") if cmd[0] == "blkid" else real(cmd, timeout)
        self.assertIn("two different kinds", self.look([(0, b"words " * 50000)])[1])

    def test_by_the_type_of_the_partition(self):
        for t, state, words in (("e3c9e316-0b5c-4db8-817d-f92df00215ae", "no-files", "Kept free by Windows"),
                                ("21686148-6449-6E6F-744E-656564454649", "no-files", "starts a computer"),
                                ("E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D", "unsupported", "Storage Spaces"),
                                ("53746f72-6167-11aa-aa11-00306543ecac", "unsupported", "FileVault"),
                                ("0xf", "no-files", "frame"), ("0x5", "no-files", "frame"),
                                ("aa31e02a-400f-11db-9590-000c2911d1b8", "unsupported", "VMware"),
                                # FreeBSD, OpenBSD, NetBSD: such a part has a list of its own at its start, that blkid gives no name
                                ("0xa5", "unsupported", "BSD computer"), ("0xa6", "unsupported", "BSD computer"),
                                ("0xa9", "unsupported", "BSD computer"),
                                ("516e7cb4-6ecf-11d6-8ff8-00022d09712b", "unsupported", "BSD computer"),
                                ("516E7CB6-6ECF-11D6-8FF8-00022D09712B", "unsupported", "BSD computer"),
                                ("824cc7a0-36a8-11e3-890a-952519ad3f61", "unsupported", "BSD computer"),
                                ("49f48d5a-b10e-11dc-b99b-0019d1879648", "unsupported", "BSD computer"),
                                ("516e7cb5-6ecf-11d6-8ff8-00022d09712b", "no-files", "holds no files")):
            with self.subTest(t):
                got = self.look([], parttype=t)
                self.assertEqual(got[0], state)
                self.assertIn(words, got[1])
        for state, name, words in tdd.PARTTYPES.values():
            self.assertIn(state, tdd.STATES)
            self.assertTrue(name and words.endswith("."))

    def test_by_what_is_on_it(self):
        for at, data, words in ((88, b"CS\x01\x00", "FileVault"),):
            self.assertIn(words, self.look([(at, data)], whole=True)[1])

    def test_a_drive_that_does_not_answer(self):
        def hang(*a, **k):
            raise OSError(5, "Input/output error")
        tdd.look_for_kind, real = hang, tdd.look_for_kind
        self.addCleanup(setattr, tdd, "look_for_kind", real)
        state, words = self.look([])
        self.assertEqual(state, "error")
        self.assertIn("does not answer", words)

    def silent(self, n, **more):
        """A drive with n partitions that never answers: what was looked at, and the longest round."""
        path, gate, asked = os.path.join(self.tmp, "dev"), threading.Event(), []
        with open(path, "wb") as f:
            f.truncate(1 << 20)

        def hang(*a):
            asked.append(1)
            gate.wait(15)
            raise OSError(5, "Input/output error")
        for name, value in (("look_for_kind", hang), ("LOOK_WAIT", 0.1), ("LOOK_LIMIT", 0.5)):
            self.addCleanup(setattr, tdd, name, getattr(tdd, name))
            setattr(tdd, name, value)
        self.addCleanup(gate.set)
        self.addCleanup(setattr, tdd.shutil, "which", tdd.shutil.which)
        tdd.shutil.which = lambda n: "/usr/bin/" + n
        tdd.LOOKS.clear()
        parts = [dict(part(f"sdi{i}", None, None, None), path=path) for i in range(1, n + 1)]
        parts += [dict(part("sdi900", "apfs", "A", ""), path=path), part("sdi901", None, None, None)]
        parts[-1]["parttype"] = "0x42"
        self.devs = [disk(children=parts)]
        return asked, until_known(self, self.devs)

    def test_a_silent_drive_is_waited_for_once_not_for_each_partition(self):
        asked, longest = self.silent(128)
        self.assertEqual(len(asked), 1)
        self.assertLess(longest, 2)                       # the list, Eject and other drives go on
        states = {r["name"]: (r["state"], r["message"]) for r in tdd.STATE["parts"].values()}
        self.assertEqual({states[f"sdi{i}"] for i in range(1, 129)}, {(tdd.NOT_READ[0], tdd.NOT_READ[2])})
        self.assertEqual(states["sdi900"][0], "error")    # not even tried: no program is started on it
        self.assertFalse([c for c in self.fake.cmds if c[0].startswith("fsapfs")])
        self.assertIn("dynamic disk", states["sdi901"][1])           # its type says enough
        got = tdd.handle({"op": "eject", "disk": DID})
        self.assertFalse(got["ok"])
        self.assertIn("does not answer", got["message"])

    def test_a_part_whose_device_was_away_for_a_moment_is_looked_at_again(self):
        """The list was made, then udev or the helper had the partitions read anew: the device is gone and
        back. The slower the machine, the longer that is."""
        path = os.path.join(self.tmp, "late")
        devs = [disk(children=[dict(part("sdi1", None, None, None), path=path)])]
        until_known(self, devs)
        self.assertEqual(tdd.STATE["parts"][PID]["message"], tdd.NOTHING_KNOWN)
        with open(path, "wb") as f:
            f.truncate(1 << 20)
        self.rec(devs)
        until_known(self, devs)
        self.assertEqual(tdd.STATE["parts"][PID]["message"], tdd.EMPTY_PARTITION[2])

    def test_plugged_in_again_it_gets_a_new_chance(self):
        self.silent(1)
        self.rec([])
        self.assertEqual(tdd.LOOKS, {})

    def test_another_drive_opens_while_one_is_looked_at(self):
        self.silent(1)
        tdd.STATE.update(parts={}, disks={})
        tdd.LOOKS.clear()
        tdd.LOOK_LIMIT = 60
        self.rec(self.devs + [disk("sdj", serial="S2", children=[part("sdj1")])])
        self.assertEqual(tdd.STATE["parts"]["sdj-S2/sdj1"]["state"], "mounted-ro")
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "new")
        got = tdd.handle({"op": "eject", "disk": DID})
        self.assertIn("still looking at this drive", got["message"])

    def test_a_known_type_is_not_read(self):
        def never(*a):
            self.fail("read")
        self.addCleanup(setattr, tdd, "look_for_kind", tdd.look_for_kind)
        tdd.look_for_kind = never
        self.assertIn("dynamic disk", self.look([], parttype="0x42")[1])

    def test_a_card_reader_with_no_card_shows_nothing(self):
        self.rec([dict(disk(), size=0)])
        self.assertEqual(tdd.view()["drives"][0]["parts"], [])

    def test_a_bare_drive_the_server_uses_is_the_servers(self):
        held = {"name": "md0", "path": "/dev/md0", "type": "raid1", "fstype": "ext4", "mountpoints": [None]}
        self.rec([disk(children=[held])])
        self.assertEqual(tdd.view()["drives"][0]["parts"][0]["state"], "server")
        self.assertFalse(tdd.view()["drives"][0]["can_eject"])


def unpacked(name, to):
    with gzip.open(os.path.join(DATA, f"reiserfs-{name}.img.gz")) as f:
        data = f.read()
    path = os.path.join(to, name)
    with open(path, "wb") as f:
        f.write(data)
    return path


def everything(fs):
    """path -> what is there, by our reader."""
    out = {}

    def go(who, path):
        for name, w in fs.folder(who).items():
            mode, _, size = fs.stat(w)[:3]
            if stat.S_ISDIR(mode):
                out[path + name] = "folder"
                go(w, path + name + b"/")
            else:
                out[path + name] = b"".join(fs.read(w, at, 7000) for at in range(0, size, 7000))
    go(fs.ROOT, b"")
    return out


class Reiser(unittest.TestCase):
    """Two very small drives made by Linux 6.1 (guest test: make_images.py, `unit`), one closed properly,
    one copied while it was open, with the last changes only in its journal."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(); self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)

    def open(self, name):
        fd = os.open(unpacked(name, self.tmp), os.O_RDONLY)
        self.addCleanup(os.close, fd)
        return tdd.ReiserFS(fd)

    def common(self, a):
        return {b"tail": b"tail " * 300, b"two blocks": b"0123456789abcdef" * 512 + a, b"na\xefve": a,
                b"link": b"/etc/passwd", b"hole": a + bytes(49999) + a}

    def test_closed_properly(self):
        fs = self.open("unit-ok")
        want = {**self.common(b"a"), b"in": "folder", **{b"in/file %d" % i: b"%d " % i * 9 for i in range(120)}}
        self.assertEqual(everything(fs), want)
        self.assertFalse(fs.unclean)
        self.assertEqual(fs.stat(fs.folder(fs.ROOT)[b"tail"])[6], 10 ** 9)

    def test_pulled_out_shows_what_the_journal_holds(self):
        fs = self.open("unit-pull")
        self.assertEqual(everything(fs), {**self.common(b"b"), b"late": b"late"})
        self.assertTrue(fs.moved)
        self.assertTrue(fs.unclean)

    def test_the_old_format(self):
        fs = self.open("r35")
        self.assertEqual((everything(fs), stat.S_ISDIR(fs.stat(fs.ROOT)[0])), ({}, True))

    def changed(self, name, change):
        path = unpacked(name, self.tmp)
        with open(path, "r+b") as f:
            data = bytearray(f.read())
            first, _, length = struct.unpack_from("<III", data, 65536 + 12)
            change(data, first * 4096, length * 4096)
            f.seek(0)
            f.write(data)
        fd = os.open(path, os.O_RDONLY)
        self.addCleanup(os.close, fd)
        return tdd.ReiserFS(fd)

    def test_the_journal_of_another_time_the_drive_was_open_is_not_used(self):
        """Linux 6.12, journal_read_transaction: a saved change counts only with the mount number of the head."""
        tid, _, mount = struct.unpack_from("<III", self.journal("unit-pull"))
        for number, used in ((mount, True), (mount + 1, False)):
            fs = self.changed("unit-pull", lambda d, at, n: struct.pack_into("<III", d, at + n, tid - 1, 0, number))
            self.assertEqual(bool(fs.moved), used)

    def journal(self, name):
        with open(unpacked(name, self.tmp), "rb") as f:
            f.seek(65536 + 12)
            f.seek(struct.unpack("<I", f.read(4))[0] * 4096)
            return f.read(4096)

    def test_a_journal_with_no_head_yet_is_searched(self):
        """Linux 6.12, journal_read, step 2: the oldest whole change in the log is the first, wherever it is."""
        def turn(d, at, n):
            d[at:at + n] = d[at + n - 100 * 4096:at + n] + d[at:at + n - 100 * 4096]
        fs = self.changed("unit-pull", turn)
        self.assertEqual(everything(fs), {**self.common(b"b"), b"late": b"late"})
        self.assertTrue(fs.unclean)

    def made_up(self, blocks, height):
        fs = self.open("unit-ok")
        fs.root, fs.height, fs.blocks, fs.moved = 1, height, 10 ** 6, {}
        fs.stats[(1, 2)] = (0o40755, 2, 0, 0, 0, 0, 0, 0, 0)
        fs.read_block = lambda n: blocks[n].ljust(4096, b"\0")
        return fs

    def test_a_tree_whose_places_all_lead_to_one_block(self):
        """684 KB that kept the reader busy as long as its maker liked."""
        def key(n):
            return struct.pack("<IIQ", 1, 2, n | 3 << 60)

        def above(level, first, step, below):
            return (struct.pack("<HHH", level, 168, 0).ljust(24, b"\0") + b"".join(key(first + step * (i + 1)) for i in range(168))
                    + b"".join(struct.pack("<II", b, 0) for b in below))
        head = struct.pack("<IIIHH", 1, 1, 99, 16, 4)
        blocks = {1: above(3, 0, 1000, range(10, 179)), 5: struct.pack("<HHH", 1, 1, 0).ljust(24, b"\0") + key(1)
                  + struct.pack("<HHHH", 1, 17, 48, 1) + head + b"n"}
        blocks.update({10 + i: above(2, 1000 * i, 5, [5] * 169) for i in range(169)})
        fs, t = self.made_up(blocks, 4), time.monotonic()
        with self.assertRaises(tdd.Damaged):
            fs.folder((1, 2))
        self.assertLess(time.monotonic() - t, 1)
        self.assertLess(len(fs.nodes), 20)

    def test_what_is_kept_in_memory_has_a_limit(self):
        fs = self.open("unit-ok")
        fs.KEEP = 1000
        fs.stat = lambda who: (0o40755,)
        fs.items = lambda who, start=0: iter([((*who, 1, 3), (3, 1, 0, b""))])
        big = {b"%d" % i: (1, i) for i in range(700)}
        fs.read_folder = lambda who: dict(big)
        for i in range(50):
            fs.folder((9, i))
        self.assertLessEqual(sum(len(f[0]) for f in fs.folders.values()), 1400)
        # two big folders listed at the same time: neither is read again for each answer
        fs.read_folder = lambda who: self.fail("read again")
        a, b = fs.names((9, 48)), fs.names((9, 49))
        for _ in range(3):
            self.assertIs(fs.names((9, 48)), a)
            self.assertIs(fs.names((9, 49)), b)

    def test_a_spoiled_drive_gives_errors_and_an_end(self):
        r = random.Random(7)
        for name in ("unit-ok", "unit-pull"):
            path = unpacked(name, self.tmp)
            with open(path, "rb") as f:
                good = f.read()
            used = [n for n in range(16, len(good) // 4096) if good[n * 4096:n * 4096 + 4096].strip(b"\0")]
            for _ in range(60):
                t = time.monotonic()
                bad = bytearray(good)
                for _ in range(r.choice((1, 3, 40))):
                    at = r.choice(used) * 4096 + r.choice((r.randrange(64), r.randrange(4096)))
                    bad[at] = r.randrange(256)
                with open(path, "wb") as f:
                    f.write(bad)
                fd = os.open(path, os.O_RDONLY)
                try:
                    self.walk_some(tdd.ReiserFS(fd))
                except (tdd.Damaged, OSError, struct.error, IndexError):
                    pass                                 # what the reader's process gives as an error
                finally:
                    os.close(fd)
                self.assertLess(time.monotonic() - t, 20)        # it ends, and soon

    def walk_some(self, fs):
        todo, seen = [(fs.ROOT, 0)], 0
        while todo and seen < 2000:
            who, deep = todo.pop()
            seen += 1
            for op, body in ((3, b""), (44, struct.pack("<QQI", 0, 0, 65536)), (5, b""), (15, struct.pack("<QQI", 0, 0, 131072))):
                try:
                    answer = tdd.fuse_answer(fs, (1, 1), op, 1 if who == fs.ROOT else who[0] << 32 | who[1], body)
                    self.assertLessEqual(len(answer), 131072)
                except (tdd.Damaged, OSError, struct.error, IndexError, ValueError):
                    pass
            if deep < 8:
                try:
                    todo += [(w, deep + 1) for w in fs.folder(who).values()]
                except (tdd.Damaged, OSError, struct.error, IndexError):
                    pass

    def test_what_the_kernel_is_told(self):
        fs = self.open("unit-ok")
        got = tdd.fuse_answer(fs, (102001, 103001), 1, 1, b"tail\0")
        self.assertEqual(len(got), 128)
        size, mode, uid, gid = struct.unpack_from("<Q", got, 48)[0], *(struct.unpack_from("<I", got, at)[0] for at in (100, 108, 112))
        self.assertEqual((size, mode, uid, gid), (1500, stat.S_IFREG | 0o600, 102001, 103001))
        with self.assertRaises(FileNotFoundError):
            tdd.fuse_answer(fs, (1, 1), 1, 1, b"nothing\0")
        for op in (4, 6, 8, 9, 10, 11, 12, 13, 14, 16, 21, 24, 35, 43, 45):      # all that would write, and OPEN
            with self.assertRaises(OSError):
                tdd.fuse_answer(fs, (1, 1), op, 1, bytes(64))
        self.assertEqual(len(tdd.fuse_answer(fs, (1, 1), 17, 1, b"")), 80)
        # the number of a file is the same as the kernel knows it by: two files never share one
        self.assertEqual(got[:8], got[40:48])
        fs.free = fs.blocks + 5                         # a drive that says more is free than there is
        blocks, free = struct.unpack_from("<QQ", tdd.fuse_answer(fs, (1, 1), 17, 1, b""))
        self.assertLessEqual(free, blocks)

    def serve(self, fs, questions, refuse=()):
        """`fuse_serve` with a made-up kernel -> [(number of the question, error, bytes)]."""
        todo, said = [struct.pack("<IIQQIIII", 40 + len(b), op, n, node, 0, 0, 0, 0) + b
                      for n, (op, node, b) in enumerate(questions, 1)], []

        def read(fd, n):
            if not todo:
                raise OSError(19, "No such device")
            return todo.pop(0)

        def write(fd, data):
            _, error, n = struct.unpack_from("<IiQ", data)
            said.append((n, error, len(data)))
            if n in refuse and not error:
                raise OSError(22, "Invalid argument")
            return len(data)
        real = tdd.os
        self.addCleanup(setattr, tdd, "os", real)
        tdd.os = type("Os", (), {"__getattr__": lambda s, n: {"read": read, "write": write}.get(n) or getattr(real, n)})()
        tdd.fuse_serve(0, fs, (1, 1))
        tdd.os = real
        return said

    def test_one_answer_the_kernel_refuses_does_not_end_the_reader(self):
        got = self.serve(self.open("unit-ok"), [(3, 1, b"")] * 3, refuse={2})
        self.assertEqual([(n, e) for n, e, _ in got], [(1, 0), (2, 0), (2, -5), (3, 0)])

    def test_no_memory_left_is_mended_by_forgetting(self):
        fs, real, times = self.open("unit-ok"), tdd.fuse_answer, []

        def answer(*a):
            times.append(1)
            if len(times) == 1:
                raise MemoryError
            return real(*a)
        tdd.fuse_answer = answer
        self.addCleanup(setattr, tdd, "fuse_answer", real)
        fs.folder(fs.ROOT)
        self.assertEqual([(n, e) for n, e, _ in self.serve(fs, [(3, 1, b"")])], [(1, 0)])
        self.assertEqual(fs.folders, {})

    def reader(self, name, mount=0):
        """`read_reiserfs` as a process, with the calls only root may make written down instead."""
        path, notes = unpacked(name, self.tmp), os.path.join(self.tmp, "notes")
        log = os.open(notes, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_APPEND)
        pid = os.fork()
        if not pid:
            code = 9
            try:
                def note(what):
                    return lambda *a: os.write(log, f"{os.getpid()} {what} {a if what.startswith('set') else ''}\n".encode()) and None
                real_open, real = os.open, tdd.ReiserFS
                os.open = lambda p, *a, **k: real_open("/dev/null" if p == "/dev/fuse" else p, *a, **k)
                for n in ("setgroups", "setresgid", "setresuid"):
                    setattr(tdd.os, n, note(n))
                tdd.ReiserFS = lambda fd: note("parse")() or real(fd)

                class Libc:
                    def mount(self, source, target, *a):
                        note("mount " + source.decode())()
                        return mount
                tdd.ctypes.CDLL = lambda *a, **k: Libc()
                tdd.read_reiserfs(path, self.tmp, "reiserfs@/dev/x", 1, 1)
                code = 0
            except (tdd.Damaged, OSError):
                code = 3
            finally:
                os._exit(code)
        code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
        os.close(log)
        with open(notes) as f:
            return pid, code, [line.split(None, 2) for line in f]

    def test_the_drive_is_read_only_after_root_is_given_up(self):
        for name, source in (("unit-ok", "reiserfs@/dev/x"), ("unit-pull", "reiserfs-unclean@/dev/x")):
            pid, code, notes = self.reader(name)
            self.assertEqual(code, 0)
            self.assertEqual([n[1] for n in notes], ["setgroups", "setresgid", "setresuid", "parse", "mount"])
            self.assertEqual([int(n[0]) == pid for n in notes], [False] * 4 + [True])     # root only mounts
            self.assertEqual(notes[-1][2].strip(), source)
            self.assertIn("(65534, 65534, 65534)", notes[2][2])

    def test_the_process_that_mounts_ends_there(self):
        """It never goes on into the helper's own work."""
        said = []
        for name, value in (("read_reiserfs", lambda *a: said.append(a)), ("cleanup_stale", lambda: self.fail("went on"))):
            self.addCleanup(setattr, tdd, name, getattr(tdd, name))
            setattr(tdd, name, value)
        self.addCleanup(setattr, tdd.sys, "argv", tdd.sys.argv)
        tdd.sys.argv = ["x", "--read-reiserfs", "/dev/x", self.tmp, "reiserfs@/dev/x", "1", "2"]
        tdd.main()
        self.assertEqual(said, [("/dev/x", self.tmp, "reiserfs@/dev/x", 1, 2)])

    def test_a_drive_that_cannot_be_read_is_never_mounted(self):
        with gzip.open(os.path.join(DATA, "reiserfs-unit-ok.img.gz")) as f:
            data = bytearray(f.read())
        data[65536 + 44:65536 + 46] = b"\1\0"
        with gzip.open(os.path.join(self.tmp, "reiserfs-bad.img.gz"), "wb") as f:
            f.write(data)
        here = globals()
        self.addCleanup(here.__setitem__, "DATA", DATA)
        here["DATA"] = self.tmp
        _, code, notes = self.reader("bad")
        self.assertEqual((code, [n[1] for n in notes]), (3, ["setgroups", "setresgid", "setresuid", "parse"]))


class ReiserMount(Base):
    def setUp(self):
        super().setUp()
        self.cmds, self.unclean, self.fails, real = [], "", None, self.fake.__call__

        def run(cmd, timeout=60):
            if "--read-reiserfs" in cmd:
                self.cmds.append(cmd)
                if self.fails:
                    return self.fails
                source = cmd[6].replace("reiserfs@", f"reiserfs{self.unclean}@")
                self.fake.mounted[cmd[5]] = {"fstype": "fuse." + tdd.READER, "rw": False, "source": source}
                return 0, "", ""
            return real(cmd, timeout)
        tdd.run = run
        self.addCleanup(setattr, tdd, "ReiserFS", tdd.ReiserFS)
        tdd.ReiserFS = lambda fd: self.fail("the root helper read the drive's tree itself")
        path = os.path.join(self.tmp, "dev")
        with open(path, "wb") as f:
            f.truncate(1 << 20)
        self.devs = [disk(children=[dict(part(fstype="reiserfs", uuid="R-1", label="Old"), path=path)])]

    def test_not_closed_properly_is_what_the_reader_says(self):
        for self.unclean, want in (("", False), ("-unclean", True)):
            self.fake.mounted.clear()
            for _ in range(2):                       # and the same after a restart of the helper
                tdd.STATE.update(parts={}, disks={}, events=[])
                self.rec(self.devs)
                rec = tdd.STATE["parts"][PID]
                self.assertEqual((rec["state"], rec["incomplete"]), ("mounted-ro", want))
        self.assertEqual(len(self.cmds), 2)
        self.assertTrue(tdd.may_be_incomplete(rec, "/not/there", False))       # cannot tell

    def test_the_words_when_it_cannot_be_opened(self):
        self.fails = (1, "", "Traceback: a block of the wrong level")
        self.rec(self.devs)
        rec = tdd.STATE["parts"][PID]
        self.assertEqual(rec["state"], "error")
        self.assertNotIn("block", rec["message"])
        self.assertIn("may be damaged", rec["message"])
        self.assertIn("wrong level", " ".join(tdd.STATE["events"]))                # the detail is in the log
        tdd.STATE.update(parts={}, disks={})
        self.fails = (124, "", "timed out")
        self.rec(self.devs)
        self.assertEqual(tdd.STATE["parts"][PID]["message"], tdd.NOT_READ[2])

    def gone(self, path):
        real = os.statvfs

        def statvfs(p):
            if p == path and p in self.fake.mounted:
                raise OSError(107, "Transport endpoint is not connected")
            return real(self.tmp)
        self.addCleanup(setattr, os, "statvfs", real)
        os.statvfs = statvfs

    def test_a_reader_that_stopped_is_said_and_closed(self):
        self.rec(self.devs)
        path = tdd.STATE["parts"][PID]["path"]
        self.gone(path)
        tdd.view()
        self.rec(self.devs)
        rec = tdd.STATE["parts"][PID]
        self.assertEqual((rec["state"], rec["path"]), ("error", None))
        self.assertIn("Eject it and plug it in again", rec["message"])
        self.assertIn(["umount", "-l", path], self.fake.cmds)
        self.assertEqual(self.fake.mounted, {})

    def test_after_a_restart_a_dead_reader_is_not_taken_over(self):
        self.rec(self.devs)
        self.gone(tdd.STATE["parts"][PID]["path"])
        tdd.STATE.update(parts={}, disks={}, events=[])
        self.rec(self.devs)
        self.assertEqual((tdd.STATE["parts"][PID]["state"], len(self.cmds)), ("mounted-ro", 2))
        self.assertIn("umount", [c[0] for c in self.fake.cmds])

    def test_opened_by_our_own_reader(self):
        cmds = self.cmds
        path = os.path.join(self.tmp, "dev")
        devs = [disk(children=[dict(part(fstype="reiserfs", uuid="R-1", label="Old"), path=path)])]
        self.rec(devs)
        p = tdd.view()["drives"][0]["parts"][0]
        self.assertEqual((p["state"], p["incomplete"], p["can_allow_changes"], p["format"]), ("mounted-ro", False, False, "Linux (ReiserFS)"))
        self.assertEqual(cmds[0][-2:], [str(tdd.CONF["uid"]), str(tdd.CONF["gid"])])
        self.assertIn(path, self.fake.ro_devs)
        tdd.STATE.update(parts={}, disks={}, events=[])                 # the helper starts again
        self.rec(devs)
        self.assertEqual((tdd.STATE["parts"][PID]["state"], len(cmds)), ("mounted-ro", 1))
        self.assertEqual(tdd.fuser_names(f"{path}:  root  99 F.... {tdd.READER}\n"), {tdd.READER})
        self.assertLessEqual(len(tdd.READER), 15)


class FirmwareRaid(Base):
    def drive(self, gpt=None, mbr=None, fresh=True):
        path = os.path.join(self.tmp, "dev")
        with open(path, "wb") as f:
            f.truncate(8 << 20)
            if gpt:
                f.seek(512)
                f.write(b"EFI PART" + bytes(16) + struct.pack("<QQQQ", 1, gpt, 34, gpt - 33) + bytes(40))
            f.seek(446 + 8)
            f.write(struct.pack("<II", 63, mbr or 100))
        if fresh:
            tdd.LOOKS.clear()
            tdd.STATE.update(parts={}, disks={})
        self.fake.mounted.clear()
        self.rec([dict(disk(children=[part()], fstype="isw_raid_member"), path=path)])
        return [(p["id"], p["state"], p["format"]) for p in tdd.view()["drives"][0]["parts"]]

    def test_one_half_of_a_set_is_not_opened(self):
        half = [(DID + "/sdi", "unsupported", "Intel RAID")]
        self.assertEqual(self.drive(gpt=32767), half)
        self.assertEqual(self.drive(mbr=30000), half)
        self.assertEqual(self.mounts(), [])
        self.assertIn("Plug all drives of the set", tdd.STATE["parts"][DID + "/sdi"]["message"])

    def test_a_mirror_is_whole_on_each_drive(self):
        for more in ({"gpt": 16000}, {"mbr": 16000}):
            self.assertEqual(self.drive(**more), [(PID, "mounted-ro", "Windows (NTFS)")])

    def test_another_drive_in_the_same_dock_is_looked_at_anew(self):
        """A dock often gives its own serial number for every drive."""
        self.assertEqual(self.drive(mbr=100)[0][1], "mounted-ro")
        self.rec([])
        self.assertEqual(self.drive(mbr=30000, fresh=False)[0][1], "unsupported")


class Shared(unittest.TestCase):
    def test_one_probe_at_a_time_for_a_path_that_hangs(self):
        gate, real = threading.Event(), os.statvfs
        self.addCleanup(setattr, os, "statvfs", real)
        self.addCleanup(gate.set)
        os.statvfs = lambda p: gate.wait(20) and real("/")
        before = threading.active_count()
        self.assertEqual(tdd.space("/hangs"), (None, None))
        t = time.monotonic()
        for _ in range(5):
            self.assertEqual(tdd.space("/hangs"), (None, None))
        self.assertLess(time.monotonic() - t, 1)                    # nor does it wait again
        self.assertEqual(threading.active_count(), before + 1)

    def test_no_thread_to_be_had_hides_no_drive(self):
        def none(self):
            raise RuntimeError("can't start new thread")
        self.addCleanup(setattr, threading.Thread, "start", threading.Thread.start)
        threading.Thread.start = none
        self.assertEqual(tdd.space("/"), (None, None))

    def test_a_program_that_prints_other_bytes(self):
        real = td.importlib.util.module_from_spec(td.spec)
        td.spec.loader.exec_module(real)
        rc, out, _ = real.run(["printf", "a\\377b"])
        self.assertEqual((rc, len(out)), (0, 3))


INFO = """fsapfsinfo 20240429

Apple File System (APFS) information:

Container information:
\tIdentifier\t\t\t: 11111111-aaaa-4aaa-8aaa-111111111111
\tNumber of volumes\t\t: 3

Volume: 1 information:
\tIdentifier\t\t\t: 22222222-aaaa-4aaa-8aaa-111111111111
\tName\t\t\t\t: Photos
\tNumber of snapshots\t\t: 0

Volume: 2 information:
\tIdentifier\t\t\t: 33333333-aaaa-4aaa-8aaa-111111111111
\tName\t\t\t\t: Private
\tIs locked

Volume: 3 information:
\tIdentifier\t\t\t: 44444444-aaaa-4aaa-8aaa-111111111111
\tName\t\t\t\t: Music

"""
ONE = INFO[:INFO.index("Volume: 2")].replace("volumes\t\t: 3", "volumes\t\t: 1")


class Apfs(Base):
    def setUp(self):
        super().setUp()
        self.info, self.rc = INFO, 0
        real, which = self.fake.__call__, tdd.shutil.which

        def run(cmd, timeout=60):
            if cmd[0] == "fsapfsinfo":
                return self.rc, self.info, ""
            out = real(cmd, timeout)
            if cmd[0] == "fsapfsmount":
                source = cmd[cmd.index("-X") + 1].split("fsname=")[1]
                self.fake.mounted[cmd[-1]] = {"fstype": "fuse.fsapfsmount", "rw": False, "source": source}
            return out
        tdd.run = run
        tdd.shutil.which = lambda n: "/usr/bin/" + n
        self.addCleanup(setattr, tdd.shutil, "which", which)
        self.devs = [disk(children=[part(fstype="apfs", uuid="BOX", label="")])]

    def state(self):
        return [(p["id"], p["state"], p["inside"], p["label"]) for p in tdd.view()["drives"][0]["parts"]]

    def test_each_volume_is_shown(self):
        self.rec(self.devs)
        self.rec(self.devs)
        want = [(PID, "volumes", None, ""), (PID + "/apfs1", "mounted-ro", PID, "Photos"),
                (PID + "/apfs2", "locked", PID, "Private"), (PID + "/apfs3", "mounted-ro", PID, "Music")]
        self.assertEqual(self.state(), want)
        calls = self.mounts()
        self.assertEqual([c[2] for c in calls], ["1", "3"])
        for c in calls:
            words = c[c.index("-X") + 1].split(",")
            for w in ("allow_other", "default_permissions", "ro", "nodev", "nosuid", "noexec", "umask=0077"):
                self.assertIn(w, words)
        # the helper starts again: the same mounts, none on top
        tdd.STATE.update(parts={}, disks={}, events=[])
        self.rec(self.devs)
        self.assertEqual(self.state(), want)
        self.assertEqual(len(self.mounts()), 2)
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])
        self.assertEqual(self.fake.mounted, {})

    def test_a_list_of_volumes_that_is_not_whole_opens_nothing(self):
        """Opened as one volume, the others would never be named."""
        cut = INFO[:INFO.index("Volume: 2")]
        for self.rc, self.info in ((1, cut), (0, cut), (1, INFO), (124, ""), (0, ""), (1, INFO[:60])):
            with self.subTest(rc=self.rc, n=len(self.info)):
                tdd.STATE.update(parts={}, disks={})
                tdd.LOOKS.clear()
                self.rec(self.devs)
                self.assertEqual([s[1] for s in self.state()], ["error"])
                self.assertEqual(self.mounts(), [])
                words = tdd.STATE["parts"][PID]["message"]
                self.assertIn("does not answer" if self.rc == 124 else "3 volumes" if "3" in self.info else "list of its volumes", words)

    def test_the_date_it_shows_is_said_while_it_is_open(self):
        for _ in range(2):                          # and after a restart of the helper
            tdd.STATE.update(parts={}, disks={}, events=[])
            self.rec(self.devs)
            words = {p["id"][len(PID):]: p["message"] for p in tdd.view()["drives"][0]["parts"]}
            self.assertIn("the day each file was made", words["/apfs1"])
            self.assertIn("the day each file was made", words["/apfs3"])
            self.assertNotIn("the day", words[""] + words["/apfs2"])

    def test_one_volume_is_the_partition_itself(self):
        self.info = ONE
        self.rec(self.devs)
        self.assertEqual([s[:3] for s in self.state()], [(PID, "mounted-ro", None)])

    def test_one_locked_volume(self):
        self.info = ONE + "\tIs locked\n"
        self.rec(self.devs)
        self.assertEqual(self.state()[0][1], "locked")
        self.assertIn("Unlock it on a Mac", tdd.STATE["parts"][PID]["message"])
        self.assertEqual(self.mounts(), [])
        self.assertEqual(os.listdir(tdd.CONF["root"]), [])

    def test_room_that_the_reader_does_not_tell_is_not_shown_as_none_left(self):
        real = tdd.space
        self.addCleanup(setattr, tdd, "space", real)
        tdd.space = lambda path: (0, 0)
        self.rec(self.devs)
        self.assertEqual({(p["free"], p["used"]) for p in tdd.view()["drives"][0]["parts"]}, {(None, None)})

    def test_a_clone_is_not_taken_for_the_first(self):
        self.info = ONE
        two = disk("sdj", serial="TESTSERIAL02", children=[part("sdj1", "apfs", "BOX", "")])
        self.rec(self.devs + [two])
        paths = {r["path"] for r in tdd.STATE["parts"].values()}
        self.assertEqual((len(paths), len(self.mounts())), (2, 2))

    def test_fusion_drive(self):
        path = os.path.join(self.tmp, "dev")
        head = bytearray(4096)
        head[32:36] = b"NXSB"
        head[64:72] = struct.pack("<Q", 0x102)
        with open(path, "wb") as f:
            f.write(head)
        self.rec([disk(children=[dict(part(fstype="apfs", uuid="BOX", label=""), path=path)])])
        self.assertEqual(self.state()[0][1], "unsupported")
        self.assertIn("Fusion Drive", tdd.STATE["parts"][PID]["message"])

    def test_names_made_up_to_mislead(self):
        got = tdd.apfs_volumes("Volume: 1 information:\n\tName\t\t: ../../etc\nVolume: 7 information:\n\tName\t: x\n")
        self.assertEqual([v["name"] for v in got], ["../../etc"])
        self.assertNotIn("/", tdd.safe_name(got[0]["name"], "", "apfs1"))


if __name__ == "__main__":
    unittest.main()
