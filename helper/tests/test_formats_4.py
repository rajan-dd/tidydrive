"""Sets: volume groups (LVM), Linux RAID and Windows dynamic disks, and what is said
of a ZFS pool (part 4 of the drive formats update). The drives are small made-up files whose notes are written here byte for byte;
every system command is faked. With a real kernel: the guest tests of the build (4-sets)."""
import errno
import os
import re
import struct
import time
import unittest
import zlib

import test_drives as td
from test_drives import Base, disk, part, tdd

H = "tidydrive-"
MB = 1 << 20
DONE = (1 << 64) - 1
OPENERS = dict(tdd.OPENERS)


# ---------------------------------------------------------------- made-up notes
def uid(word):
    return (word + "x" * 32)[:32]


def dashed(u):
    return "-".join((u[:6], u[6:10], u[10:14], u[14:18], u[18:22], u[22:26], u[26:]))


def lvm_crc(b):
    return zlib.crc32(b, 0xF597A6CF ^ 0xFFFFFFFF) ^ 0xFFFFFFFF


def linear(start, count, where, at):
    return f'segment{start}x {{\nstart_extent = {start}\nextent_count = {count}\ntype = "striped"\nstripe_count = 1\nstripes = [ "{where}", {at} ]\n}}\n'


def group(name, vgid, pvs, lvs, seqno=3):
    """The text of a volume group. pvs: {"pv0": uid}; lvs: {name: segments text}."""
    out = f'{name} {{\nid = "{dashed(vgid)}"\nseqno = {seqno}\nformat = "lvm2" # informational\nstatus = ["RESIZEABLE", "READ", "WRITE"]\nextent_size = 8192\n\nphysical_volumes {{\n'
    # LVM marks the hidden volume "snapshotN" as the visible one, not the snapshot it stands for
    cows = {c for seg in lvs.values() for c in re.findall(r'cow_store = "(\w+)"', seg)}
    for n, u in pvs.items():
        out += f'{n} {{\nid = "{dashed(u)}"\ndevice = "/dev/sd?"\nstatus = ["ALLOCATABLE"]\nflags = []\npe_start = 2048\npe_count = 99\n}}\n'
    out += "}\nlogical_volumes {\n"
    for n, seg in lvs.items():
        k = iter(range(1, 9999))
        seg = re.sub(r"segment\d+x", lambda m: f"segment{next(k)}", seg)
        out += f'{n} {{\nid = "{dashed(uid("lv" + n))}"\nstatus = ["READ", "WRITE"{"" if n.startswith("hid") and "cow_store" not in seg or n in cows else ", " + chr(34) + "VISIBLE" + chr(34)}]\nsegment_count = 1\n{seg}}}\n'
    return out + '}\n}\n# Generated\ncontents = "Text Format Volume Group"\nversion = 1\ndescription = "it\'s \\"here\\""\n'


def lvm_drive(path, pv, text, wrap=False):
    b = bytearray(2 * MB)
    if text is not None:
        raw = text.encode() + b"\0"
        size = MB - 4096
        offset = size - 100 if wrap else 512
        head = min(len(raw), size - offset)
        b[4096 + offset:4096 + offset + head] = raw[:head]
        b[4096 + 512:4096 + 512 + len(raw) - head] = raw[head:]
        mda = struct.pack("<16sIQQ", b" LVM2 x[5A%r0N*>", 1, 4096, size) + struct.pack("<QQII", offset, len(raw), lvm_crc(raw), 0)
        mda = mda.ljust(508, b"\0")
        b[4096:4608] = struct.pack("<I", lvm_crc(mda)) + mda
    areas = struct.pack("<QQ", 4096, MB - 4096) if text is not None else b""
    label = struct.pack("<I8s", 32, b"LVM2 001") + pv.encode() + struct.pack("<Q", 400 * MB) + struct.pack("<QQQQ", MB, 0, 0, 0) + areas + bytes(16)
    label = label.ljust(492, b"\0")
    b[512:1024] = b"LABELONE" + struct.pack("<QI", 1, lvm_crc(label)) + label
    with open(path, "wb") as f:
        f.write(b)


def raid_drive(path, number, roles, level=1, events=10, layout=0, chunk=0, disks=None, name="box:data", uuid=b"\7" * 16, features=0,
               size=2048, room=2048, resync=DONE, recovery=0, at=8, made=0):
    b = bytearray(8 * MB)
    sb = bytearray(4096)
    struct.pack_into("<III", sb, 0, 0xA92B4EFC, 1, features)
    sb[16:32] = uuid
    sb[32:32 + len(name)] = name.encode()
    struct.pack_into("<Q", sb, 64, made)
    struct.pack_into("<iIQII", sb, 72, level, layout, size, chunk, disks or len(roles))
    struct.pack_into("<QQQQI", sb, 128, 2048, room, at, recovery, number)
    sb[168:184] = bytes([number]) * 16
    struct.pack_into("<QQQ", sb, 192, 1, events, resync)
    struct.pack_into("<I", sb, 220, len(roles))
    struct.pack_into(f"<{len(roles)}H", sb, 256, *roles)
    n = 256 + 2 * len(roles)
    total = sum(struct.unpack(f"<{n // 4}I", sb[:n // 4 * 4])) + (struct.unpack("<H", sb[n - 2:n])[0] if n % 4 else 0)
    struct.pack_into("<I", sb, 216, (total & 0xFFFFFFFF) + (total >> 32) & 0xFFFFFFFF)
    b[at * 512:at * 512 + 4096] = sb
    with open(path, "wb") as f:
        f.write(b)


def raid_drive_old(path, number, disks, level=1, events=4, layout=0, chunk=64, made=0):
    size = 4 * MB
    w = [0] * 1024
    w[0:3] = 0xA92B4EFC, 0, 90
    w[5], w[7], w[8], w[9], w[10], w[11] = 0x11111111, level, 1024, disks, disks, 3
    w[6] = made
    w[13:16] = 0x22222222, 0x33333333, 0x44444444
    w[33], w[39], w[64], w[65] = 1, events, layout, chunk * 1024
    for i in range(disks):
        w[128 + 32 * i:133 + 32 * i] = [i, 8, i, i, 6]
    w[992:997] = [number, 8, number, number, 6]
    t = sum(w)
    w[38] = (t & 0xFFFFFFFF) + (t >> 32) & 0xFFFFFFFF
    with open(path, "wb") as f:
        f.truncate(size)
        f.seek(size - 65536)
        f.write(struct.pack("<1024I", *w))


def ldm_drive(path, me, disks, volumes, serial=9, gpt=False, group="aaaaaaaa-0000-0000-0000-000000000001"):
    """volumes: [(name, way, chunk, [copies of [(disk number, start, size)]])]"""
    def var(b):
        return bytes([len(b)]) + b

    def num(n):
        return var(n.to_bytes(4, "big"))
    recs, comps, pieces = [], 0, 0
    for i, g in enumerate(disks):
        recs.append((0x34, 0, num(100 + i) + var(f"Disk{i}".encode()) + var(g.encode())))
    for i, (name, way, chunk, copies) in enumerate(volumes):
        size = sum(p[2] for p in copies[0]) * (len(copies[0]) - 1) // len(copies[0]) if way == 3 else sum(p[2] for p in copies[0])
        recs.append((0x51, 0, num(200 + i) + var(name.encode()) + var(b"gen") + var(b"8000000000000000") + bytes(14) + bytes([4 if way == 3 else 3]) + bytes(6)
                     + num(len(copies)) + bytes(16) + num(size) + bytes(4) + b"\7" + bytes(16)))
        for copy in copies:
            comps += 1
            recs.append((0x32, 0x10 if chunk else 0, num(300 + comps) + var(b"C") + var(b"ACTIVE") + bytes([way]) + bytes(4) + num(len(copy)) + bytes(16)
                         + num(200 + i) + b"\0" + (num(chunk) + num(len(copy)) if chunk else b"")))
            for k, (d, start, size) in enumerate(copy):
                pieces += 1
                recs.append((0x33, 8, num(400 + pieces) + var(b"P") + bytes(12) + struct.pack(">QQ", start, 0) + num(size) + num(300 + comps) + num(100 + d) + num(k)))
    config = bytearray(64 * 512)
    config[1024:1024 + 8] = b"TOCBLOCK"
    config[1024 + 36:1024 + 42] = b"config"
    struct.pack_into(">Q", config, 1024 + 46, 17)
    db = 17 * 512
    config[db:db + 4] = b"VMDB"
    struct.pack_into(">III", config, db + 4, 99, 128, 512)
    struct.pack_into(">Q", config, db + 117, serial)
    struct.pack_into(">4I", config, db + 133, len(volumes), comps, pieces, len(disks))
    at = db + 512
    for i, (kind, flags, body) in enumerate(recs):
        body = struct.pack(">HBBI", 0, flags, kind, len(body)) + body
        cuts = [body[k:k + 112] for k in range(0, len(body), 112)]
        for e, cut in enumerate(cuts):
            config[at:at + 128] = (struct.pack(">4sIIHH", b"VBLK", i, 1000 + i, e, len(cuts)) + cut).ljust(128, b"\0")
            at += 128
    head = bytearray(512)
    head[:8] = b"PRIVHEAD"
    head[48:48 + 36] = me.encode()
    head[176:176 + 36] = group.encode()
    struct.pack_into(">4Q", head, 283, 63, 9000, 9100, 64)
    b = bytearray(9200 * 512)
    b[510:512] = b"\x55\xaa"
    b[450] = 0xEE if gpt else 0x42
    if gpt:
        b[512:520] = b"EFI PART"
        struct.pack_into("<QII", b, 512 + 72, 2, 4, 128)
        b[1024 + 128:1024 + 144] = tdd.LDM_META
        struct.pack_into("<Q", b, 1024 + 128 + 40, 2000)
    at = 2000 if gpt else 6
    b[at * 512:at * 512 + 512] = head
    b[9100 * 512:9164 * 512] = config
    with open(path, "wb") as f:
        f.write(b)


# ---------------------------------------------------------------- the world of these tests
class SetsBase(Base):
    """Drives as files: number_of(<tmp>/sdi1) = "sdi1". What lies on a map: self.on[words of its table]."""

    def setUp(self):
        super().setUp()
        self.keep = {n: getattr(tdd, n, None) for n in ("ZPOOL_CACHE", "number_of", "array_state", "open_array", "in_use_elsewhere", "mounted_at", "dev_size", "SETTLE", "pve_text", "RAW", "exclusive_ok", "MDADM_CONFS", "ZFS_OPEN")}
        self.addCleanup(lambda: [setattr(tdd, n, f) for n, f in self.keep.items()])
        self.addCleanup(tdd.OPENERS.update, dict(tdd.OPENERS))
        tdd.OPENERS.update({t: (lambda rec, kind=k: tdd.open_set(kind, rec)) for k, (t, _, _) in tdd.SET_KINDS.items()})
        self.addCleanup(tdd.OPENERS.update, dict(tdd.OPENERS))
        tdd.OPENERS.update(OPENERS)             # (another test file replaces some of them)
        tdd.RAW = self.at("raw")
        tdd.lsblk = lambda dev=None: [d for d in self.devs if dev in (None, d["path"])]
        tdd.ZPOOL_CACHE = self.at("zpool.cache")
        tdd.ZFS_OPEN = self.at("kstat")
        tdd.MDADM_CONFS = ("/etc/mdadm/mdadm.conf",)
        tdd.LEFT.clear()
        tdd.DYNAMIC.clear()
        tdd.SWEEP["done"] = True
        tdd.SETTLE = 0.0
        tdd.pve_text = lambda: ""
        tdd.number_of = lambda dev: os.path.basename(dev)
        tdd.in_use_elsewhere = lambda dev: False
        tdd.mounted_at = lambda s: []
        tdd.dev_size = lambda dev: 5
        self.arrays, self.fs, self.answers = [], {}, {}
        base = self.fake

        def run(cmd, timeout=60):
            for start, answer in self.answers.items():
                if " ".join(cmd).startswith(start):
                    base.cmds.append(cmd)
                    return answer
            if cmd[0] == "blkid":
                base.cmds.append(cmd)
                return 0, "ID_FS_TYPE=" + self.fs.get(cmd[-1], "ext4") + "\nID_FS_UUID_ENC=U" + cmd[-1][-6:] + "\n", ""
            if cmd[:2] == ["fuser", "-v"]:
                return 1, "", ""                 # no program has the drive itself open
            if cmd[0] == "mount":
                base.ro_devs.add(cmd[6])         # a map has no writable side
            return base(cmd, timeout)
        tdd.run = run

        def open_array(rec, *how):
            here = {i for i, p in enumerate(how[4]) if p}
            if not tdd.enough_of(how[0], how[1], len(how[4]), here):
                raise tdd.Missing()
            self.arrays.append(how)
            tdd.add_layer(rec, "array", "md_tidydrive-1")
            return "/dev/md_tidydrive-1"
        tdd.open_array = open_array
        tdd.array_state = lambda name: None

    def patch(self, name, value):
        if name not in self.keep:
            self.addCleanup(setattr, tdd, name, getattr(tdd, name, None))
        setattr(tdd, name, value)

    def at(self, name):
        return os.path.join(self.tmp, name)

    def usb(self, *names, fstype, whole=False):
        """One USB drive for each name, with one partition."""
        out = []
        for n in names:
            d = disk(n, serial="S" + n)
            if whole:
                d["path"] = self.at(n)
            else:
                d["children"] = [dict(part(n + "1", fstype, "U", ""), path=self.at(n + "1"))]
            out.append(d)
        return out

    def settle(self, devs):
        """All plugged in within a moment."""
        tdd.SETTLE = 60
        self.rec(devs)
        tdd.SETTLE = 0.0
        self.rec(devs); self.rec(devs)

    def tables(self):
        return [re.split(",,,r[ow],", c[-1])[1].split(",") for c in self.fake.cmds if c[:2] == ["dmsetup", "create"] and "--concise" in c]

    def parts(self):
        return {p["id"]: p for d in tdd.view()["drives"] for p in d["parts"]}

    def states(self):
        return {k.split("/", 1)[1]: p["state"] for k, p in self.parts().items()}

    def programs(self):
        return {c[0] for c in self.fake.cmds}


class Lvm(SetsBase):
    A, B, VG = uid("pvA"), uid("pvB"), uid("vg1")

    def test_linear_striped_and_several_pieces(self):
        lvs = {"root": linear(0, 10, "pv0", 0) + linear(10, 5, "pv1", 7),
               "fast": 'segment1x {\nstart_extent = 0\nextent_count = 8\ntype = "striped"\nstripe_count = 2\nstripe_size = 128\nstripes = [\n"pv0", 20,\n"pv1", 30\n]\n}\n',
               "swap": linear(0, 1, "pv0", 50)}
        text = group("pve", self.VG, {"pv0": self.A, "pv1": self.B}, lvs)
        lvm_drive(self.at("sdi1"), self.A, text)
        lvm_drive(self.at("sdj1"), self.B, text, wrap=True)
        self.settle(self.usb("sdi", "sdj", fstype="LVM2_member"))
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/root": "mounted-ro", "sdi1/fast": "mounted-ro", "sdi1/swap": "mounted-ro", "sdj1": "volumes"})
        self.assertEqual(self.tables(), [
            ["0 81920 linear sdi1 2048", "81920 40960 linear sdj1 59392"],
            ["0 65536 striped 2 128 sdi1 165888 sdj1 247808"], ["0 8192 linear sdi1 411648"]])
        self.assertFalse(self.programs() & {"vgchange", "lvchange", "vgs", "lvs", "pvs", "vgcfgbackup", "pvscan", "vgimport", "mdadm", "ldmtool"})
        self.assertIn("Part of a set with Test Model (Ssdi)", self.parts()["sdj-Ssdj/sdj1"]["message"])

    def test_names_that_are_made_up_go_nowhere(self):
        for bad in ('root" { }', "x { x { x {", "a = [ [", "}"):
            with self.assertRaises((ValueError, AttributeError, TypeError, KeyError)):
                r = tdd.lvm_text(bad)
                r["x"]["x"]["x"].y
        lvs = {"../../etc": linear(0, 1, "pv0", 0), "ring": linear(0, 1, "ring", 0), "good": linear(0, 1, "pv0", 0)}
        lvm_drive(self.at("sdi1"), self.A, group("pve", self.VG, {"pv0": self.A}, lvs))
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        self.assertEqual(set(self.states()), {"sdi1", "sdi1/good"})

    def test_a_group_with_a_drive_missing_shows_what_is_whole_and_the_rest_later(self):
        lvs = {"one": linear(0, 1, "pv0", 0), "both": linear(0, 1, "pv0", 1) + linear(1, 1, "pv1", 0)}
        text = group("pve", self.VG, {"pv0": self.A, "pv1": self.B}, lvs)
        lvm_drive(self.at("sdi1"), self.A, text)
        lvm_drive(self.at("sdj1"), self.B, None)                 # this one has no notes of the group at all
        a, b = self.usb("sdi", "sdj", fstype="LVM2_member")
        self.rec([a])
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/one": "mounted-ro"})
        self.assertIn("1 of its 2 drives is here", self.parts()["sdi-Ssdi/sdi1"]["message"])
        self.assertIn("both", self.parts()["sdi-Ssdi/sdi1"]["message"])
        self.rec([a, b]); self.rec([a, b])
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/one": "mounted-ro", "sdi1/both": "mounted-ro", "sdj1": "volumes"})

    def test_the_newest_notes_win(self):
        lvm_drive(self.at("sdi1"), self.A, group("pve", self.VG, {"pv0": self.A, "pv1": self.B}, {"old": linear(0, 1, "pv0", 0)}, seqno=3))
        lvm_drive(self.at("sdj1"), self.B, group("pve", self.VG, {"pv0": self.A, "pv1": self.B}, {"new": linear(0, 1, "pv0", 0)}, seqno=4))
        tdd.SETTLE = 60
        a, b = self.usb("sdi", "sdj", fstype="LVM2_member")
        self.rec([a])
        self.assertEqual(self.states(), {"sdi1": "new"})          # waits a moment for the others
        self.rec([a, b]); self.rec([a, b])
        self.assertEqual(set(self.states()), {"sdi1", "sdi1/new", "sdj1"})

    def test_a_volume_that_a_snapshot_stands_on_has_a_map_of_its_own(self):
        snap = 'segment1x {\nstart_extent = 0\nextent_count = 9\ntype = "snapshot"\nchunk_size = 8\norigin = "root"\ncow_store = "snap"\n}\n'
        lvs = {"root": linear(0, 9, "pv0", 0), "snap": linear(0, 2, "pv0", 9), "hid0": snap}
        lvm_drive(self.at("sdi1"), self.A, group("pve", self.VG, {"pv0": self.A}, lvs))
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        root, cow = (tdd.map_name("lvm", [x]) for x in ("0 73728 linear sdi1 2048", "0 16384 linear sdi1 75776"))
        self.assertEqual(self.tables(), [["0 73728 linear sdi1 2048"], [f"0 73728 linear {root} 0"], ["0 16384 linear sdi1 75776"],
                                         [f"0 73728 snapshot {root} {cow} P 8"]])
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/root": "mounted-ro", "sdi1/snap": "mounted-ro"})

    def test_thin_volumes_only_through_a_read_only_pool(self):
        pool = ('segment1x {\nstart_extent = 0\nextent_count = 9\ntype = "thin-pool"\nmetadata = "hidm"\npool = "hidd"\ntransaction_id = 1\nchunk_size = 128\n}\n')
        thin = 'segment1x {\nstart_extent = 0\nextent_count = 40\ntype = "thin"\nthin_pool = "data"\ntransaction_id = 0\ndevice_id = 4\n}\n'
        lvs = {"data": pool, "hidm": linear(0, 1, "pv0", 0), "hidd": linear(0, 9, "pv0", 1), "vm-100": thin}
        lvm_drive(self.at("sdi1"), self.A, group("pve", self.VG, {"pv0": self.A}, lvs))
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        t = [x[0].split() for x in self.tables()]
        self.assertEqual([x[2] for x in t], ["linear", "linear", "thin-pool", "thin"])
        self.assertEqual(t[2][-2:], ["1", "read_only"])
        self.assertEqual((t[3][1], t[3][-1]), ("327680", "4"))
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/vm-100": "mounted-ro"})
        # the kernel takes a thin pool only in a table that may write; all the rest stays read-only
        made = [c for c in self.fake.cmds if c[:2] == ["dmsetup", "create"]]
        self.assertEqual([c[-1].split(",")[3] for c in made], ["ro", "ro", "rw", "ro"])
        self.assertEqual(["--readonly" in c for c in made], [True, True, False, True])
        # the option without which dmsetup, told to leave udev out, makes no place in /dev/mapper
        self.assertTrue(all("--verifyudev" in c for c in made), made)

    def one(self, lvs, name="pve"):
        lvm_drive(self.at("sdi1"), self.A, group(name, self.VG, {"pv0": self.A}, lvs))
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        return self.parts()["sdi-Ssdi/sdi1"]

    def test_a_thin_volume_that_was_never_used(self):
        pool = ('segment1x {\nstart_extent = 0\nextent_count = 9\ntype = "thin-pool"\nmetadata = "hidm"\npool = "hidd"\ntransaction_id = 1\nchunk_size = 128\n}\n')
        thin = 'segment1x {\nstart_extent = 0\nextent_count = 40\ntype = "thin"\nthin_pool = "data"\ntransaction_id = 0\ndevice_id = 4\n}\n'
        keep = tdd.run
        tdd.run = lambda cmd, timeout=60: (1, "", "No data available") if cmd[:2] == ["dmsetup", "create"] and " thin " in cmd[-1] else keep(cmd, timeout)
        p = self.one({"data": pool, "hidm": linear(0, 1, "pv0", 0), "hidd": linear(0, 9, "pv0", 1), "vm-100": thin})
        self.assertIn("vm-100: it is empty (never used), or damaged", p["message"])

    def test_a_snapshot_that_was_being_merged(self):
        """Half old, half new: neither the volume nor what stands on it is shown."""
        merge = 'segment1x {\nstart_extent = 0\nextent_count = 9\ntype = "snapshot"\nchunk_size = 8\norigin = "root"\nmerging_store = "snap"\n}\n'
        lvs = {"root": linear(0, 9, "pv0", 0), "snap": linear(0, 2, "pv0", 9), "hid0": merge, "on": linear(0, 1, "root", 0), "good": linear(0, 1, "pv0", 12)}
        p = self.one(lvs)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/good": "mounted-ro"})
        for n in ("root", "snap", "on"):
            self.assertIn(n + ": it was being changed when the drive was unplugged", p["message"])

    def test_a_raid_volume_has_the_size_its_notes_say(self):
        seg = 'segment1x {\nstart_extent = 0\nextent_count = 3\ntype = "raid5"\ndevice_count = 3\nstripe_size = 128\nregion_size = 1024\nraids = [\n"hidm0", "hidi0", "hidm1", "hidi1", "hidm2", "hidi2"\n]\n}\n'
        lvs = {"five": seg}
        for i in range(3):
            lvs[f"hidm{i}"], lvs[f"hidi{i}"] = linear(0, 1, "pv0", 3 * i), linear(0, 2, "pv0", 3 * i + 1)
        n = iter(range(3))
        self.patch("open_and_read", lambda dev, size: struct.pack("<4I4Q", 0x64526D44, 0, 3, next(n), 7, 0, DONE, DONE).ljust(size, b"\0"))
        self.one(lvs)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/five": "mounted-ro"})
        self.assertEqual(self.arrays[0][3], 16384)
        self.assertEqual(self.tables()[-1], ["0 24576 linear md_tidydrive-1 0"])

    def test_a_group_of_very_many_volumes(self):
        p = self.one({f"v{i}": linear(0, 1, "pv0", i) for i in range(1500)})
        self.assertEqual(len(self.tables()), tdd.MOST)
        self.assertEqual(len(self.parts()), tdd.MOST + 1)
        self.assertIn(f"Only the first {tdd.MOST} volumes are shown", p["message"])

    def test_one_volume_made_of_very_many(self):
        deep = {f"hid{i}": linear(0, 1, "pv0", i) for i in range(1500)}
        deep["top"] = "".join(linear(i, 1, f"hid{i}", 0) for i in range(1500))
        self.one(deep)
        self.assertLessEqual(len(self.tables()), 4 * tdd.MOST + 1)

    def test_a_copy_of_a_btrfs_volume_is_not_opened_beside_it(self):
        """The kernel takes two with one number for one and the same."""
        self.patch("looks_like", lambda dev: ("btrfs", "", "SAME", "", "s1"))
        self.patch("btrfs_look", lambda rec: None)
        p = self.one({"a": linear(0, 1, "pv0", 0), "a-snap": linear(0, 1, "pv0", 1)})
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/a": "mounted-ro"})
        self.assertIn("a-snap is a copy of a and is not shown", p["message"])

    def test_a_windows_volume_goes_through_the_write_guard(self):
        """A map that is only marked read-only does not stop writes, and ntfs3 writes to a volume
        that was not closed properly."""
        self.patch("looks_like", lambda dev: ("ntfs", "Win", "7E57", "", ""))
        self.patch("on_disk_unclean", lambda dev, fstype: True)
        asked = []

        def guard(rec):
            asked.append(rec["dev"])
            self.fake.ro_devs.add("/dev/mapper/guard")
            return "/dev/mapper/guard"
        self.patch("guard", guard)
        self.one({"win": linear(0, 1, "pv0", 0)})
        self.assertEqual(asked, ["/dev/mapper/" + tdd.map_name("lvm", ["0 8192 linear sdi1 2048"])])
        self.assertTrue(self.mounts() and all(c[1] == "-r" and c[6] == "/dev/mapper/guard" for c in self.mounts()))


class NoGuard(SetsBase):
    """review 4-sets-2, 5: a volume of a set is not opened without its write guard."""

    def setUp(self):
        super().setUp()
        self.patch("looks_like", lambda dev: ("ntfs", "Win", "7E57", "", ""))
        self.patch("on_disk_unclean", lambda dev, fstype: True)
        lvm_drive(self.at("sdi1"), uid("pvA"), group("x", uid("vg1"), {"pv0": uid("pvA")}, {"win": linear(0, 1, "pv0", 0)}))

    def see(self):
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        return self.parts()["sdi-Ssdi/sdi1/win"]

    def test_it_cannot_be_made(self):
        self.patch("guard", lambda rec: rec["dev"])
        p = self.see()
        self.assertEqual((p["state"], self.mounts()), ("error", []))
        self.assertIn("could not protect", p["message"].lower())
        self.assertTrue(tdd.handle({"op": "eject", "disk": "sdi-Ssdi"})["ok"])

    def test_the_mount_through_it_fails(self):
        def guard(rec):
            tdd.add_layer(rec, "guard", "tidydrive-ro-x")
            self.fake.ro_devs.add("/dev/mapper/tidydrive-ro-x")
            return "/dev/mapper/tidydrive-ro-x"
        self.patch("guard", guard)
        self.fake.fail_mount = "wrong fs type"
        self.assertEqual((self.see()["state"], [m[6] for m in self.mounts()]), ("error", ["/dev/mapper/tidydrive-ro-x"]))

    def test_a_plain_drive_opens_as_before(self):
        self.patch("guard", lambda rec: rec["dev"])
        self.rec(self.usb("sdj", fstype="ntfs"))
        self.assertEqual((self.states(), len(self.mounts())), ({"sdj1": "mounted-ro"}, 1))


class SlowSet(SetsBase):
    """review 4-sets-2, 6: one time limit for all volumes of a set together."""

    def slow(self, answer):
        now = [0.0]
        self.patch("SET_LIMIT", 30.0)
        self.patch("time", type("T", (), {"monotonic": staticmethod(lambda: time.monotonic() + now[0]), "sleep": time.sleep,
                                          "strftime": time.strftime, "time": time.time}))
        keep, asked = tdd.run, []

        def run(cmd, timeout=60):
            if cmd[0] == "blkid" and "-lvm-" in cmd[-1]:
                asked.append(timeout)
                now[0] += min(timeout, 12)
                if answer is not None:
                    return answer
            return keep(cmd, timeout)
        tdd.run = run
        lvm_drive(self.at("sdi1"), uid("pvA"), group("x", uid("vg1"), {"pv0": uid("pvA")}, {f"v{i}": linear(0, 1, "pv0", i) for i in range(50)}))
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        self.assertEqual((self.states(), self.mounts()), ({"sdi1": "error"}, []))
        self.assertEqual(self.parts()["sdi-Ssdi/sdi1"]["message"], tdd.NOT_READ[2])
        self.assertEqual(tdd.STATE["parts"]["sdi-Ssdi/sdi1"]["layers"], [])
        self.rec(self.devs)                                       # and it is not tried again at each look
        return asked

    def test_every_answer_takes_long(self):
        asked = self.slow(None)
        self.assertEqual(len(asked), 3)
        self.assertLess(asked[-1], 7)

    def test_one_that_never_answers(self):
        self.assertEqual(len(self.slow((124, "", "timed out"))), 1)


class NamesOfMaps(SetsBase):
    """review 4-sets-2, 4: a map of ours is a device node, no link; the kernel calls it dm-N."""

    def test_sector_size_and_holders(self):
        self.patch("kname", lambda dev: {"/dev/mapper/tidydrive-lvm-x": "dm-7"}.get(dev, os.path.basename(dev)))
        with open(self.at("size"), "w") as f:
            f.write("4096\n")
        tdd.open = lambda p, *a, **k: open(self.at("size") if p == "/sys/class/block/dm-7/queue/logical_block_size" else p, *a, **k)
        self.addCleanup(tdd.__dict__.pop, "open", None)
        self.assertEqual(tdd.sector_of("/dev/mapper/tidydrive-lvm-x"), 4096)
        self.patch("listed", lambda d: [d + "/dm-9"] if d == "/sys/class/block/dm-7/holders" else [])
        self.patch("our_holder", lambda name: False)
        self.assertTrue(self.keep["in_use_elsewhere"]("/dev/mapper/tidydrive-lvm-x"))


class WhatDoesNotShow(SetsBase):
    """"unused": a drive that is here, but its files are not the ones shown. "hides": something in
    this set truly does not show; a drive that is missing hides nothing by itself."""

    def told(self, *names):
        return {k.split("/", 1)[1]: (p["unused"], p["hides"]) for k, p in self.parts().items()}

    def test_one_of_a_mirror_hides_nothing(self):
        raid_drive(self.at("sdi1"), 0, [0, 1])
        self.settle(self.usb("sdi", fstype="linux_raid_member"))
        self.assertIn("1 of its 2 drives is here", self.parts()["sdi-Ssdi/sdi1"]["message"])
        self.assertEqual(self.told(), {"sdi1": ("", ""), "sdi1/raid": ("", "")})

    def test_an_older_half(self):
        raid_drive(self.at("sdi1"), 0, [0, 1], events=5)
        raid_drive(self.at("sdj1"), 1, [0xFFFE, 1], events=9)
        self.settle(self.usb("sdi", "sdj", fstype="linux_raid_member"))
        self.assertEqual({k: u for k, (u, _) in self.told().items()}, {"sdi1": "older", "sdj1": "", "sdj1/raid": ""})
        self.assertIn("Do not wipe it", self.parts()["sdi-Ssdi/sdi1"]["message"])
        for i, n in enumerate(("sdk", "sdl")):
            ldm_drive(self.at(n), Ldm.G[i], Ldm.G[:2], [("M", 2, 0, [[(0, 1, 64)], [(1, 1, 64)]])], serial=9 - i)
        self.settle(self.usb("sdl", "sdk", fstype="", whole=True))
        self.assertEqual({k: u for k, (u, _) in self.told().items()}, {"sdl": "older", "sdk": "", "sdk/M-200": ""})
        self.assertIn("Do not wipe it", next(p["message"] for p in self.parts().values() if p["unused"]))

    def test_an_exact_copy(self):
        text = group("pve", uid("vg1"), {"pv0": uid("pvA")}, {"root": linear(0, 1, "pv0", 0)})
        for n in ("sdi1", "sdj1"):
            lvm_drive(self.at(n), uid("pvA"), text)
        a, b = self.usb("sdi", "sdj", fstype="LVM2_member")
        self.rec([a])
        self.rec([a, b])
        self.assertEqual({k: u for k, (u, _) in self.told().items()}, {"sdi1": "", "sdi1/root": "", "sdj1": "copy"})
        self.rec([b])                                             # the other one is unplugged: this one opens
        self.rec([b])
        self.assertEqual({k: u for k, (u, _) in self.told().items()}, {"sdj1": "", "sdj1/root": ""})

    def test_volumes_that_do_not_show(self):
        a, b, vg = uid("pvA"), uid("pvB"), uid("vg1")
        good, both = linear(0, 1, "pv0", 0), linear(0, 1, "pv0", 1) + linear(1, 1, "pv1", 0)
        for lvs, words in (({"good": good, "both": both}, "both"), ({"good": good, "odd": good.replace("striped", "cache")}, "odd: TidyDrive cannot read"),
                           ({f"v{i}": good for i in range(101)}, "Only the first"), ({"good": good, "../x": good}, "unusual name")):
            lvm_drive(self.at("sdi1"), a, group("pve", vg, {"pv0": a, "pv1": b}, lvs))
            self.rec(self.usb("sdi", fstype="LVM2_member"))
            told = self.told()
            self.assertIn(words, told.pop("sdi1")[1])
            self.assertEqual(set(told.values()), {("", "")})
            self.assertIn(words, self.parts()["sdi-Ssdi/sdi1"]["message"])
            self.assertNotIn("drives is here", self.parts()["sdi-Ssdi/sdi1"]["hides"])
            self.rec([])

    def test_a_partition_of_a_volume_that_does_not_open(self):
        raid_drive(self.at("sdi1"), 0, [0])
        self.patch("looks_like", lambda dev: ("", "", "", "gpt", "") if "-raid-" in dev else ("ext4", "", "U", "", ""))
        self.answers["sfdisk -J"] = (0, '{"partitiontable": {"partitions": [{"start": 8, "size": 8, "type": "x"}, {"start": 16, "size": "?", "type": "x"}]}}', "")
        for _ in range(3):
            self.rec(self.usb("sdi", fstype="linux_raid_member"))
        self.assertEqual(self.told(), {"sdi1": ("", "raid:2: it could not be opened."), "sdi1/raid:1": ("", "")})

    def test_a_copy_of_one_drive_of_a_btrfs_set(self):
        self.patch("btrfs_look", lambda rec: rec.update(btrfs={"of": 2, "id": int(rec["label"])}, set="btrfs-x") if "btrfs" not in rec else None)
        self.patch("may_be_incomplete", lambda *a: False)
        devs = self.usb("sdi", "sdj", "sdk", fstype="btrfs")
        for d, n in zip(devs, "122"):
            d["children"][0]["label"] = n
        self.rec(devs)
        self.assertEqual({k: u for k, (u, _) in self.told().items()}, {"sdi1": "", "sdj1": "copy", "sdk1": "copy"})
        self.rec(devs[:2])
        self.assertEqual({u for u, _ in self.told().values()}, {""})


class OneOddDrive(SetsBase):
    """What is wrong with one drive never stops the others."""

    def beside(self, usb):
        good = disk("sdz", serial="Z", children=[part("sdz1", "ext4", "Z1", "Good")])
        self.rec(usb + [good])
        self.assertEqual(self.states()["sdz1"], "mounted-ro")
        self.rec([good])
        self.assertEqual(self.states(), {"sdz1": "mounted-ro"})     # and the odd one is cleaned up

    def test_a_group_that_names_a_drive_without_an_id(self):
        text = group("pve", uid("vg1"), {"pv0": uid("pvA")}, {"root": linear(0, 1, "pv0", 0)})
        for bad in (re.sub(r'pv0 {\nid = "[^"]*"', "pv0 {", text), re.sub(r'pv0 {\nid = "[^"]*"', "pv0 {\nid = 5", text),
                    text.replace("physical_volumes {", "physical_volumes = 5\nx {"), text.replace("pv0 {\nid", "pv1 = 7\npv0 {\nid")):
            self.assertNotEqual(bad, text)
            lvm_drive(self.at("sdi1"), uid("pvA"), bad)
            self.beside(self.usb("sdi", fstype="LVM2_member"))


class ServersOwn(SetsBase):
    """An id or a name that the server knows is never opened; a clash of names alone is no harm,
    as nothing is made active under its name."""

    def plug(self, name="pve", vgid=uid("vg1"), more=()):
        text = group(name, vgid, {"pv0": uid("pvA")}, {"root": linear(0, 1, "pv0", 0)})
        lvm_drive(self.at("sdi1"), uid("pvA"), text)
        self.rec(self.usb("sdi", fstype="LVM2_member") + list(more))
        return self.parts()["sdi-Ssdi/sdi1"]

    def inside(self, vgid):
        lvm_drive(self.at("sda3"), uid("pvS"), group("pve", vgid, {"pv0": uid("pvS")}, {"root": linear(0, 1, "pv0", 0)}))
        return disk("sda", tran="sata", children=[dict(part("sda3", "LVM2_member", "S", ""), path=self.at("sda3"))])

    def test_the_same_id_on_a_drive_inside(self):
        p = self.plug(more=[self.inside(uid("vg1"))])
        self.assertEqual((p["state"], self.tables()), ("server", []))
        self.assertFalse(tdd.view()["drives"][0]["can_eject"])

    def test_the_same_name_with_another_id_opens_under_a_name_of_its_own(self):
        tdd.pve_text = lambda: "lvmthin: local-lvm\n\tthinpool data\n\tvgname pve\n"
        p = self.plug(more=[self.inside(uid("vg2"))])
        self.assertEqual(p["state"], "volumes")
        made = [c[-1].split(",")[0] for c in self.fake.cmds if c[:2] == ["dmsetup", "create"]]
        self.assertTrue(made and all(m.startswith(H) and "pve" not in m for m in made))

    def test_a_name_in_the_settings_whose_own_one_is_not_here(self):
        tdd.pve_text = lambda: "lvm: backup\n\tvgname pve\n"
        p = self.plug()
        self.assertEqual((p["state"], self.tables()), ("server", []))
        self.assertIn('"pve"', p["message"])

    def test_a_name_in_fstab(self):
        with open(tdd.CONF["fstab"], "a") as f:
            f.write("/dev/mapper/my--group-files /x ext4 defaults 0 0\n/dev/other/root / ext4 defaults 0 1\n")
        self.assertEqual(self.plug("my-group")["state"], "server")
        self.rec([])
        self.assertEqual(self.plug("other")["state"], "server")

    def test_active_on_the_server(self):
        self.answers["dmsetup info"] = (0, "LVM-" + uid("vg1") + uid("lv") + "\n", "")
        self.assertEqual(self.plug()["state"], "server")

    def test_the_servers_drive_cannot_be_read(self):
        inner = self.inside(uid("vg2"))
        keep = tdd.within
        self.addCleanup(setattr, tdd, "within", keep)
        tdd.within = lambda s, look: None if s == 20 else keep(s, look)
        self.assertEqual(self.plug(more=[inner])["state"], "server")

    def test_raid_by_id_and_by_name(self):
        conf = self.at("mdadm.conf")
        for line, state in (("ARRAY /dev/md/x UUID=07070707:07070707:07070707:07070707\n", "server"), ("ARRAY /dev/md/data metadata=1.2\n", "server"),
                            ("ARRAY /dev/md/other UUID=1:2:3:4\n", "volumes")):
            with open(conf, "w") as f:
                f.write(line)
            tdd.open = lambda p, *a, **k: open(conf if p == "/etc/mdadm/mdadm.conf" else p, *a, **k)
            self.addCleanup(tdd.__dict__.pop, "open", None)
            raid_drive(self.at("sdi1"), 0, [0])
            self.rec(self.usb("sdi", fstype="linux_raid_member"))
            self.assertEqual(self.states()["sdi1"], state, line)
            self.rec([])

    def test_damaged_notes(self):
        """The server has no volume group: a damaged one is not its own, and Eject works. It has
        one: then this could be the other half of it."""
        lvm_drive(self.at("sdi1"), uid("pvA"), group("x", uid("vg1"), {"pv0": uid("pvA")}, {}))
        with open(self.at("sdi1"), "r+b") as f:
            f.seek(600)
            f.write(b"damaged")
        usb = self.usb("sdi", fstype="LVM2_member")
        self.rec(usb)
        p = self.parts()["sdi-Ssdi/sdi1"]
        self.assertEqual(p["state"], "error")
        self.assertIn("cannot be read", p["message"])
        self.assertTrue(tdd.view()["drives"][0]["can_eject"])
        self.rec([])
        self.rec(usb + [self.inside(uid("vg2"))])
        self.assertEqual(self.states()["sdi1"], "server")

    def test_the_servers_own_member_has_damaged_notes(self):
        inner = self.inside(uid("vg2"))
        with open(self.at("sda3"), "r+b") as f:
            f.seek(600)
            f.write(b"damaged")
        p = self.plug(more=[inner])
        self.assertEqual((p["state"], self.tables()), ("server", []))
        self.assertIn("could not look", p["message"])

    def test_a_drive_without_notes_that_the_server_counts_as_its_own(self):
        lvm_drive(self.at("sda3"), uid("pvS"), group("own", uid("vg2"), {"pv0": uid("pvS"), "pv1": uid("pvA")}, {}))
        lvm_drive(self.at("sdi1"), uid("pvA"), None)
        inner = disk("sda", tran="sata", children=[dict(part("sda3", "LVM2_member", "S", ""), path=self.at("sda3"))])
        self.rec(self.usb("sdi", fstype="LVM2_member") + [inner])
        self.assertEqual(self.states()["sdi1"], "server")
        self.assertFalse(any(c[0] == "blockdev" for c in self.fake.cmds))

    def test_a_folder_of_settings_for_arrays(self):
        os.makedirs(self.at("mdadm.conf.d"))
        with open(self.at("mdadm.conf.d/own.conf"), "w") as f:
            f.write("ARRAY /dev/md/x UUID=07070707:07070707:07070707:07070707\n")
        self.patch("MDADM_CONFS", (self.at("mdadm.conf.d"),))
        raid_drive(self.at("sdi1"), 0, [0])
        self.rec(self.usb("sdi", fstype="linux_raid_member"))
        self.assertEqual(self.states()["sdi1"], "server")


class Raid(SetsBase):
    def plug(self, *names):
        self.settle(self.usb(*names, fstype="linux_raid_member"))
        return self.states()

    def test_one_of_a_mirror(self):
        raid_drive(self.at("sdi1"), 1, [0, 1])
        self.assertEqual(self.plug("sdi"), {"sdi1": "volumes", "sdi1/raid": "mounted-ro"})
        self.assertEqual(self.tables(), [["0 2048 linear sdi1 2048"]])
        self.assertIn("1 of its 2 drives is here", self.parts()["sdi-Ssdi/sdi1"]["message"])

    def test_the_newer_of_a_mirror(self):
        raid_drive(self.at("sdi1"), 0, [0, 1], events=5)
        raid_drive(self.at("sdj1"), 1, [0xFFFE, 1], events=9)
        self.plug("sdi", "sdj")
        self.assertEqual(self.tables(), [["0 2048 linear sdj1 2048"]])
        self.rec([]); self.plug("sdi")                            # the older one came long before
        self.rec(self.usb("sdi", "sdj", fstype="linux_raid_member"))
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/raid": "mounted-ro", "sdj1": "error"})
        self.assertIn("newer", self.parts()["sdj-Ssdj/sdj1"]["message"])

    def test_a_mirror_used_apart_is_not_guessed(self):
        tdd.SETTLE = 60
        raid_drive(self.at("sdi1"), 0, [0, 0xFFFE], events=11)
        raid_drive(self.at("sdj1"), 1, [0xFFFE, 1], events=9)
        a, b = self.usb("sdi", "sdj", fstype="linux_raid_member")
        self.rec([a]); self.rec([a, b])
        self.assertEqual(self.states(), {"sdi1": "unsupported", "sdj1": "unsupported"})
        self.assertIn("different files", self.parts()["sdi-Ssdi/sdi1"]["message"])
        self.assertEqual(self.tables(), [])

    def test_a_mirror_goes_on_with_the_other_when_one_is_pulled_out(self):
        for i, n in enumerate(("sdi1", "sdj1")):
            raid_drive(self.at(n), i, [0, 1])
        self.plug("sdi", "sdj")
        both = self.devs
        for gone in ("sdi", "sdj"):
            self.rec([d for d in both if d["name"] != gone]); self.rec(self.devs); self.rec(self.devs)
            stays = "sdj" if gone == "sdi" else "sdi"
            self.assertEqual(self.states(), {stays + "1": "volumes", stays + "1/raid": "mounted-ro"})
            self.rec(both); self.rec(both)

    def test_the_count_of_the_drives_is_said_again(self):
        for i, n in enumerate(("sdi1", "sdj1", "sdk1", "sdl1")):
            raid_drive(self.at(n), i, [0, 1, 2, 3], level=0, chunk=128, size=0)
        self.plug("sdi", "sdj", "sdk")
        self.assertIn("3 of its 4", self.parts()["sdi-Ssdi/sdi1"]["message"])
        self.plug("sdi")
        self.assertIn("1 of its 4", self.parts()["sdi-Ssdi/sdi1"]["message"])

    def test_an_array_is_made_without_notes_and_read_only(self):
        tdd.open_array = self.keep["open_array"]
        wrote, keep = [], tdd.put
        self.addCleanup(setattr, tdd, "put", keep)
        tdd.put = lambda path, text: wrote.append((path, str(text)))
        tdd.array_state = lambda name: "readonly" if wrote and wrote[-1][0].endswith("array_state") else None
        rec = {"id": "x", "layers": []}
        dev = tdd.open_array(rec, 6, 2, 128, 2048, [("8:1", 2048), None, ("8:3", 2048), ("8:4", 0)], True)
        name = os.path.basename(dev)
        self.assertTrue(name.startswith("md_" + H) and len(name) < 32)
        self.assertEqual(rec["layers"], [("array", name)])
        w = [(p.rsplit("/", 1)[-1], v) for p, v in wrote]
        self.assertEqual(w[:7], [("new_array", name), ("metadata_version", "external:tidydrive"), ("level", "raid6"), ("raid_disks", "4"),
                                 ("layout", "2"), ("chunk_size", "65536"), ("component_size", "1024")])
        self.assertEqual([v for k, v in w if k == "slot"], ["0", "2", "3"])
        self.assertEqual(w[-2:], [("resync_start", "none"), ("array_state", "readonly")])
        with self.assertRaises(tdd.Cannot):                       # its parity may be wrong
            tdd.open_array(rec, 5, 2, 128, 2048, [("8:1", 0), None, ("8:3", 0)], False)

    def test_stripes_need_all(self):
        for i, n in enumerate(("sdi1", "sdj1")):
            raid_drive(self.at(n), i, [0, 1], level=0, chunk=128, size=0, room=2048 if i else 2100)
        self.assertEqual(self.plug("sdi"), {"sdi1": "set-incomplete"})
        self.assertIn("1 of its 2 drives is here", self.parts()["sdi-Ssdi/sdi1"]["message"])
        self.assertEqual(self.plug("sdi", "sdj"), {"sdi1": "volumes", "sdi1/raid": "mounted-ro", "sdj1": "volumes"})
        self.assertEqual(self.tables(), [["0 4096 striped 2 128 sdi1 2048 sdj1 2048", ]])

    def test_stripes_of_unequal_drives(self):
        def lines(layout, features=4096):
            for i, n in enumerate(("sdi1", "sdj1", "sdk1")):
                raid_drive(self.at(n), i, [0, 1, 2], level=0, chunk=128, layout=layout, features=features, size=0, room=(384, 1024, 1024)[i])
            self.fake.cmds.clear()
            self.plug("sdi", "sdj", "sdk")
            t = self.tables()
            m = self.parts()["sdi-Ssdi/sdi1"]["message"]
            self.rec([])
            return t, m
        self.assertEqual(lines(2)[0], [["0 1152 striped 3 128 sdi1 2048 sdj1 2048 sdk1 2048", "1152 1280 striped 2 128 sdj1 2432 sdk1 2432"]])
        self.assertEqual(lines(1)[0], [["0 1152 striped 3 128 sdi1 2048 sdj1 2048 sdk1 2048", "1152 1280 striped 2 128 sdk1 2432 sdj1 2432"]])
        t, m = lines(0, 0)
        self.assertEqual(t, [])
        self.assertIn("unequal", m)

    def test_five_and_six_with_enough(self):
        for level, n, lost in ((5, 3, 1), (6, 4, 2), (10, 4, 1)):
            names = [f"sd{c}1" for c in "ijkl"[:n]]
            for i, x in enumerate(names):
                raid_drive(self.at(x), i, list(range(n)), level=level, layout=0x102 if level == 10 else 2, chunk=128)
            self.arrays.clear()
            self.assertEqual(self.plug(*[x[:3] for x in names[lost + 1:]])[names[-1]], "set-incomplete" if level != 10 else "volumes" if n - lost - 1 > 2 else "set-incomplete")
            self.rec([])
            self.arrays.clear()
            self.assertIn("volumes", self.plug(*[x[:3] for x in names[lost:]]).values())
            self.assertEqual([p is None for p in self.arrays[0][4]], [i < lost for i in range(n)])
            self.rec([])

    def test_the_missing_drive_comes_later(self):
        for i, n in enumerate(("sdi1", "sdj1")):
            raid_drive(self.at(n), i, [0, 1])
        self.plug("sdi")
        self.assertIn("1 of its 2", self.parts()["sdi-Ssdi/sdi1"]["message"])
        both = self.usb("sdi", "sdj", fstype="linux_raid_member")
        self.rec(both)
        self.rec(both)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/raid": "mounted-ro", "sdj1": "volumes"})
        self.assertEqual(self.parts()["sdi-Ssdi/sdi1"]["message"], "")

    def test_old_notes_left_on_a_drive(self):
        """The array made last counts, not the one that was written to more often."""
        raid_drive_old(self.at("sdi1"), 0, 2, events=5000, made=1000)
        with open(self.at("sdi1"), "rb") as f:
            f.seek(4 * MB - 65536)
            old = f.read(4096)
        raid_drive(self.at("sdi1"), 0, [0, 1], events=5, made=2000)
        with open(self.at("sdi1"), "r+b") as f:
            f.seek(8 * MB - 65536)
            f.write(old)
        self.assertEqual(tdd.read_raid(self.at("sdi1"))["events"], 5)

    def test_an_array_in_use_is_not_stopped(self):
        """Only the kernel's own call asks whether somebody still reads: "clear" takes a read-only
        array away under its readers, which crashed the kernel of the test machine."""
        calls, users, state = [], [1], ["readonly"]
        self.patch("put", lambda path, text: self.fail(f"wrote {text} to {path}"))
        tdd.array_state = lambda name: state[0]
        real = os.open, os.close

        def opened(path, flags, *a, **k):
            return -7 if str(path).startswith("/dev/md_") else real[0](path, flags, *a, **k)

        def ioctl(fd, number, arg=0):
            self.assertEqual((fd, number), (-7, 0x932))
            calls.append(number)
            if users[0]:
                raise OSError(errno.EBUSY, "in use")
            state[0] = "clear"                                    # and its empty name stays
        for name, new in (("open", opened), ("close", lambda fd: None if fd == -7 else real[1](fd))):
            self.addCleanup(setattr, os, name, getattr(os, name))
            setattr(os, name, new)
        self.addCleanup(setattr, tdd.fcntl, "ioctl", tdd.fcntl.ioctl)
        tdd.fcntl.ioctl = ioctl
        self.addCleanup(setattr, tdd.time, "sleep", tdd.time.sleep)
        tdd.time.sleep = lambda s: None
        self.assertFalse(tdd.close_array("md_tidydrive-1", False)[0])
        self.assertEqual((tdd.close_array("md_tidydrive-1", True), state), ((True, []), ["readonly"]))
        self.assertIn(("array", "md_tidydrive-1"), tdd.LEFT)
        users[0] = 0
        tdd.tidy_sets()
        self.assertEqual((state, tdd.LEFT), (["clear"], []))
        calls.clear()
        self.assertEqual((tdd.close_array("md_tidydrive-1", False), calls), ((True, []), []))

    def test_an_array_opened_again_takes_its_empty_name(self):
        """The kernel of the server keeps the name of a stopped array and refuses to make it again."""
        tdd.open_array = self.keep["open_array"]
        wrote, state = [], ["clear"]

        def put(path, text):
            if path.endswith("/new_array"):
                raise FileExistsError(errno.EEXIST, "File exists")
            wrote.append(path.rsplit("/", 1)[-1])
            if path.endswith("array_state"):
                state[0] = str(text)
        self.patch("put", put)
        tdd.array_state = lambda name: state[0]
        rec = {"id": "x", "layers": []}
        self.assertTrue(tdd.open_array(rec, 5, 2, 128, 2048, [("8:1", 0), ("8:2", 0), ("8:3", 0)], True).startswith("/dev/md_"))
        self.assertEqual((state, wrote[0], wrote[-1]), (["readonly"], "metadata_version", "array_state"))

    def test_an_array_name_that_is_broken_for_the_kernel_is_passed_over(self):
        """All drives of a RAID 5 were pulled out while it was read: the kernel keeps the name, and never runs it again."""
        tdd.open_array = self.keep["open_array"]
        states, made = {}, []

        def put(path, value):
            if path.endswith("/new_array"):
                states[value] = "clear"
                made.append(value)
            elif path.endswith("array_state"):
                name = path.split("/")[3]
                if name in broken:
                    raise OSError(errno.EIO, "x")
                states[name] = "readonly"
        self.patch("put", put)
        tdd.array_state = lambda name: states.get(name)
        ask = lambda: tdd.open_array(rec, 5, 2, 128, 2048, [("8:1", 0), ("8:2", 0), ("8:3", 0)], True)
        broken, rec = [], {"id": "x", "layers": []}
        base = ask()[len("/dev/"):]
        self.assertEqual((ask(), made), ("/dev/" + base, [base]))                    # it is open: the same one
        states[base] = "clear"
        self.assertEqual((ask(), made), ("/dev/" + base, [base]))                    # closed well: its name is used again
        states[base], broken, rec["layers"] = "clear", [base], []
        self.assertEqual((ask(), made, rec["layers"]), (f"/dev/{base}-1", [base, base + "-1"], [("array", base + "-1")]))
        self.assertLess(len(base + "-1"), 32)                                        # the kernel's longest name of a disk
        self.assertEqual((ask(), len(made)), (f"/dev/{base}-1", 2))
        # A set that cannot be put together at all: one new name, no more.
        states.clear(), made.clear()
        broken, rec["layers"] = [base, base + "-1", base + "-2"], []
        self.assertRaises(tdd.Cannot, ask)
        self.assertEqual((made, rec["layers"]), ([base], []))

    def test_which_places_are_enough(self):
        near, far = 0x102, 0x201
        self.assertTrue(tdd.enough_of(10, near, 4, {0, 2}))
        self.assertFalse(tdd.enough_of(10, near, 4, {0, 1}))
        self.assertTrue(tdd.enough_of(10, far, 4, {0, 2}))
        self.assertFalse(tdd.enough_of(10, far, 4, {0, 1}))
        self.assertTrue(tdd.enough_of(10, near, 3, {0, 1}))
        self.assertFalse(tdd.enough_of(10, near, 3, {0}))

    def test_being_changed_or_strange(self):
        for features, word in ((4, "being changed"), (512, "does not know"), (1 << 20, "does not know")):
            raid_drive(self.at("sdi1"), 0, [0, 1], features=features)
            self.assertEqual(self.plug("sdi"), {"sdi1": "unsupported"})
            self.assertIn(word, self.parts()["sdi-Ssdi/sdi1"]["message"])
            self.rec([])

    def test_a_copy_still_being_made_is_not_used(self):
        raid_drive(self.at("sdi1"), 0, [0, 1], features=2, recovery=5)
        self.assertEqual(self.plug("sdi"), {"sdi1": "set-incomplete"})

    def test_the_old_kind_and_the_kinds_at_the_end(self):
        raid_drive_old(self.at("sdi1"), 1, 2)
        m = tdd.read_raid(self.at("sdi1"))
        self.assertEqual((m["set"], m["start"], m["size"], m["roles"], m["clean"]), ("11111111222222223333333344444444", 0, 2048, {0: 0, 1: 1}, True))
        for at in (0, 8, (8 * MB // 512 - 16) & ~7):
            raid_drive(self.at("sdj1"), 0, [0, 1], at=at)
            self.assertEqual(tdd.read_raid(self.at("sdj1"))["start"], 2048)

    def test_a_raid_chip_is_said_in_words(self):
        self.rec(self.usb("sdi", fstype="isw_raid_member"))
        p = self.parts()["sdi-Ssdi/sdi1"]
        self.assertEqual(p["state"], "unsupported")
        self.assertIn("Rapid Storage", p["message"])


class Zfs(SetsBase):
    """A ZFS pool is never opened: said in words. Only one that is or may be the server's own is
    kept from Eject."""

    def zfs(self, pool="777", name="tank", settings="", more=()):
        self.fake.cmds.clear()
        self.rec([])
        tdd.pve_text = lambda: settings
        usb = self.usb("sdi", fstype="zfs_member")
        usb[0]["children"][0].update(uuid=pool, label=name)
        self.rec(usb + list(more))
        self.assertFalse({c[0] for c in self.fake.cmds} & {"zpool", "zfs", "zdb", "dmsetup", "losetup", "mount", "blockdev"})
        return self.parts()["sdi-Ssdi/sdi1"]

    def inner(self, pool, name):
        return disk("sda", tran="sata", children=[part("sda3", "zfs_member", pool, name)])

    def test_said_in_words_and_eject_works(self):
        p = self.zfs(more=[self.inner("5", "rpool")])
        self.assertEqual((p["state"], p["format"]), ("unsupported", "ZFS pool"))
        for w in ("ZFS pool", "computer it comes from", "exFAT"):
            self.assertIn(w, p["message"])
        self.assertTrue(tdd.handle({"op": "eject", "disk": "sdi-Ssdi"})["ok"])

    def test_no_zfs_command_anywhere_in_the_helper(self):
        with open(os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "tidydrive-drives.py")) as f:
            text = f.read()
        for w in ('["zpool"', '["zfs"', '["zdb"'):
            self.assertNotIn(w, text)
        self.assertNotIn("zfs", tdd.FORMATS)

    def test_a_pool_of_the_server(self):
        self.assertEqual(self.zfs("5", "rpool", more=[self.inner("5", "rpool")])["state"], "server")      # its mirror on USB
        self.assertFalse(tdd.view()["drives"][0]["can_eject"])
        self.assertEqual(self.zfs(name="backup", settings="zfspool: b\n\tpool backup/files\n")["state"], "server")
        self.assertEqual(self.zfs(name="rpool", settings="zfspool: l\n\tpool rpool/data\n", more=[self.inner("5", "rpool")])["state"], "unsupported")
        with open(tdd.CONF["fstab"], "a") as f:
            f.write("tank/x /x zfs defaults 0 0\n")
        self.assertEqual(self.zfs()["state"], "server")

    def test_a_mount_unit_names_it(self):
        with open(self.at("x.mount"), "w") as f:
            f.write("[Mount]\nWhat=tank/x\nType=zfs\n")
        self.assertEqual(self.zfs()["state"], "server")

    def test_the_pools_the_server_opens_at_its_start(self):
        def xdr(*pools):
            return b"\1\1\0\0" + b"".join(b"\0\0\0\x09pool_guid\0\0\0\0\0\0\x08\0\0\0\1" + struct.pack(">Q", n) for n in pools)

        def native(*pools):                                       # as ZFS on Linux writes it: the number at the end, low byte first
            return b"\0\1\0\0" + b"".join(struct.pack("<iHHii16sQ", 40, 10, 0, 1, 8, b"pool_guid", n) for n in pools)
        for form in (xdr, native):
            for pools, state in (((5, 777), "server"), ((5, 6), "unsupported"), ((), "server")):     # (): a file that tells nothing
                with self.subTest(form=form.__name__, pools=pools), open(tdd.ZPOOL_CACHE, "wb") as f:
                    f.write(form(*pools))
                    f.flush()
                    self.assertEqual(self.zfs()["state"], state)

    def test_open_on_the_server_now(self):
        self.fake.dev_busy = True                                 # something holds the drive
        self.assertEqual(self.zfs()["state"], "server")
        self.fake.dev_busy = False
        os.makedirs(self.at("kstat/tank"))
        for text, state in (("777\n", "server"), ("5\n", "unsupported")):
            with open(self.at("kstat/tank/guid"), "w") as f:
                f.write(text)
            self.assertEqual(self.zfs()["state"], state)
        os.unlink(self.at("kstat/tank/guid"))                     # a pool of this name is open; which one is not told
        self.assertEqual(self.zfs()["state"], "server")

    def test_whose_it_is_cannot_be_told(self):
        for pool, words in (("", "cannot tell"), (None, "cannot tell"), ("rpool", "the server's own")):
            p = self.zfs(pool)
            self.assertEqual(p["state"], "server")
            self.assertIn(words, p["message"])


class Ldm(SetsBase):
    G = [f"0000000{i}-1111-2222-3333-444444444444" for i in range(3)]

    def drives(self, volumes, **k):
        for i, n in enumerate(("sdi", "sdj", "sdk")):
            ldm_drive(self.at(n), self.G[i], self.G, volumes, gpt=i == 1, **k)

    def test_the_kinds_of_volumes(self):
        self.drives([("Simple", 2, 0, [[(0, 1, 100)]]), ("Span", 2, 0, [[(0, 200, 100), (1, 5, 50)]]),
                     ("Stripe", 1, 64, [[(1, 100, 128), (2, 0, 128)]]), ("Mirror", 2, 0, [[(0, 400, 64)], [(2, 400, 64)]]),
                     ("Five", 3, 64, [[(0, 600, 128), (1, 600, 128), (2, 600, 128)]])])
        self.settle(self.usb("sdi", "sdj", "sdk", fstype="", whole=True))
        self.assertEqual(sorted(self.states().values()), ["mounted-ro"] * 5 + ["volumes"] * 3)
        self.assertEqual(self.tables(), [["0 100 linear sdi 64"], ["0 100 linear sdi 263", "100 50 linear sdj 68"],
                                         ["0 256 striped 2 64 sdj 163 sdk 63"], ["0 64 linear sdi 463"],
                                         ["0 128 linear sdi 663"], ["0 128 linear sdj 663"], ["0 128 linear sdk 663"]])
        self.assertEqual(self.arrays, [(5, 2, 64, 128, [(tdd.map_name("ldm", [f"0 128 linear {d} 663"]), 0) for d in ("sdi", "sdj", "sdk")], True)])

    def test_alone_it_shows_what_is_whole(self):
        self.drives([("Span", 2, 0, [[(0, 200, 100), (1, 5, 50)]]), ("Mirror", 2, 0, [[(0, 400, 64)], [(2, 400, 64)]])])
        self.rec(self.usb("sdk", fstype="", whole=True))
        self.assertEqual(self.states(), {"sdk": "volumes", "sdk/Mirror-201": "mounted-ro"})
        self.assertIn("Span", self.parts()["sdk-Ssdk/sdk"]["message"])

    def test_five_beside_another_volume(self):
        """md and device maps each want the whole disk for themselves: md gets a map for each piece."""
        self.drives([("Simple", 2, 0, [[(0, 1, 100)]]), ("Five", 3, 64, [[(0, 600, 128), (1, 600, 128), (2, 600, 128)]])])
        self.settle(self.usb("sdi", "sdj", "sdk", fstype="", whole=True))
        self.assertTrue(self.arrays and not {p[0] for p in self.arrays[0][4]} & {"sdi", "sdj", "sdk"})
        first = next(r for r in tdd.STATE["parts"].values() if r["volumes"])
        self.assertEqual([k for k, _ in first["layers"]], ["set", "map", "map", "map", "map", "array"])   # the array closes first

    def test_very_many_volumes(self):
        self.drives([(f"V{i}", 2, 0, [[(0, i, 1)]]) for i in range(8)])
        m = tdd.read_ldm(self.at("sdi"))
        for i in range(20000):
            m["volumes"][1000 + i] = {"name": f"N{i}", "children": 1, "size": 1}
            m["components"][90000 + i] = {"way": 2, "parts": 1, "volume": 1000 + i, "chunk": 0}
            m["pieces"].append({"start": i, "size": 1, "component": 90000 + i, "disk": 100, "place": 0})
        rec = {"id": "x", "dev": self.at("sdi"), "volumes": [], "layers": [], "member": m}
        start = time.process_time()
        self.patch("open_map", lambda rec, *a, **k: (self.assertLess(time.process_time() - start, 5), tdd.time.sleep(0), "/dev/mapper/" + tdd.map_name(*a))[2])
        out, words, missing = tdd.ldm_volumes(rec, m, {m["id"]: rec})
        self.assertEqual(len(out), tdd.MOST)
        self.assertIn("Only the first", " ".join(words))

    def test_a_drive_that_is_slow_to_answer_is_asked_again(self):
        """Its pieces look like plain partitions: none of them opens before it is known."""
        self.drives([("Win", 2, 0, [[(0, 1, 100)]])])
        d = dict(self.usb("sdi", fstype="", whole=True)[0], children=[part("sdi1", "ntfs", "U1", "Half")])
        keep = tdd.ldm_head

        def slow(f, step):
            raise OSError(errno.EIO, "slow")
        self.patch("ldm_head", slow)
        self.rec([d])
        self.assertEqual((self.states(), self.mounts()), ({"sdi1": "new"}, []))
        tdd.ldm_head = keep
        self.rec([d])
        self.assertEqual(self.states(), {"sdi": "volumes", "sdi/Win-200": "mounted-ro"})

    def test_the_answer_goes_with_the_drive(self):
        self.drives([("Win", 2, 0, [[(0, 1, 100)]])])
        d = self.usb("sdi", fstype="", whole=True)[0]
        self.rec([d])
        self.assertIn("sdi", self.states())
        self.rec([])
        with open(self.at("sdi"), "wb") as f:                     # another drive with the same name and number
            f.write(bytes(1 << 20))
        self.rec([dict(d, children=[part("sdi1", "ext4", "U1", "Plain")])])
        self.assertEqual(self.states(), {"sdi1": "mounted-ro"})

    def test_not_asked_before_udev_is_done(self):
        self.drives([("Win", 2, 0, [[(0, 1, 100)]])])
        self.patch("udev_done", lambda name: False)
        asked = []
        self.patch("ldm_head", lambda f, step: asked.append(1))
        self.rec(self.usb("sdi", fstype="", whole=True))
        self.assertEqual((asked, self.mounts()), ([], []))

    def test_nothing_on_it_can_be_changed(self):
        self.drives([("Win", 2, 0, [[(0, 1, 100)]])])
        self.patch("on_disk_unclean", lambda dev, fstype: False)
        tdd.looks_like, keep = (lambda dev: ("ntfs", "Win", "7E57", "", "")), tdd.looks_like
        self.addCleanup(setattr, tdd, "looks_like", keep)
        self.rec(self.usb("sdi", fstype="", whole=True))
        p = self.parts()["sdi-Ssdi/sdi/Win-200"]
        self.assertEqual((p["state"], p["can_allow_changes"]), ("mounted-ro", False))
        self.assertEqual(tdd.handle({"op": "allow_changes", "part": p["id"]})["error"], "read-only-type")
        self.assertEqual(self.states()["sdi/Win-200"], "mounted-ro")


class OverSeveralDrives(SetsBase):
    def setUp(self):
        super().setUp()
        for i, n in enumerate(("sdi1", "sdj1")):
            raid_drive(self.at(n), i, [0, 1], level=0, chunk=128, size=0)
        self.both = self.usb("sdi", "sdj", fstype="linux_raid_member")
        self.rec(self.both); self.rec(self.both)

    def test_eject_of_either_closes_all(self):
        for one, other in (("sdi", "sdj"), ("sdj", "sdi")):
            self.assertTrue(tdd.handle({"op": "eject", "disk": f"{one}-S{one}"})["ok"], one)
            self.assertEqual(self.fake.mounted, {})
            self.assertIn(["dmsetup", "remove"], [c[:2] for c in self.fake.cmds])
            p = self.parts()[f"{other}-S{other}/{other}1"]
            self.assertEqual(p["state"], "closed")
            self.assertIn("another drive of its set", p["message"])
            self.assertIn("plug it in again", p["message"])
            self.rec([d for d in self.both if d["name"] == other])            # ejected and unplugged
            self.assertEqual(self.states(), {other + "1": "closed"})
            self.rec(self.both); self.rec(self.both)                          # and plugged in again
            self.assertIn("mounted-ro", self.states().values())

    def test_eject_waits_for_a_program_that_reads(self):
        self.fake.busy = True
        for n in ("sdi", "sdj"):
            r = tdd.handle({"op": "eject", "disk": f"{n}-S{n}"})
            self.assertEqual((r["ok"], r["error"], r["users"]), (False, "busy", ["tidydrive"]))
        self.assertIn("mounted-ro", self.states().values())

    def test_one_pulled_out_closes_all_and_the_other_says_so(self):
        for gone in ("sdi", "sdj"):
            self.fake.cmds.clear()
            self.rec([d for d in self.both if d["name"] != gone]); self.rec(self.devs)
            self.assertEqual(list(self.states().values()), ["set-incomplete"])
            self.assertEqual(self.fake.mounted, {})
            self.assertIn(["umount", "-l"], [c[:2] for c in self.fake.cmds])
            self.assertIn(["dmsetup", "wipe_table"], [c[:2] for c in self.fake.cmds])
            self.rec(self.both); self.rec(self.both)
            self.assertIn("mounted-ro", self.states().values())

    def test_shown_through_bindfs_the_volume_closes_without_waiting_for_the_drive(self):
        """Part 2's ways to close: no answer in time is not "nobody", nothing is saved first, and
        for a drive that went the program is cut off."""
        inner = next(r for r in tdd.STATE["parts"].values() if r.get("inside"))
        raw = self.at("raw/1-x")
        inner["layers"] = [("raw", raw), ("shown", raw)]
        for kind in ("raw", "shown"):
            self.addCleanup(tdd.CLOSERS.__setitem__, kind, tdd.CLOSERS[kind])
            tdd.CLOSERS[kind] = lambda name, gone: (True, [])
        self.patch("show_programs", lambda at: [1])
        self.answers["fuser -vm"] = (124, "", "")
        self.fake.cmds.clear()
        ok, users = tdd.close_set(next(n for k, n in tdd.STATE["parts"]["sdj-Ssdj/sdj1"]["layers"] if k == "set"), False)
        self.assertEqual((ok, users), (False, [tdd.NO_ANSWER]))
        self.answers["fuser -vm"] = (1, "", "")
        self.assertTrue(tdd.handle({"op": "eject", "disk": "sdj-Ssdj"})["ok"])
        self.assertFalse([c for c in self.fake.cmds if c[0] == "sync"])
        self.rec([])
        self.rec(self.both)
        self.rec(self.both)
        next(r for r in tdd.STATE["parts"].values() if r.get("inside"))["layers"] = [("raw", raw), ("shown", raw)]
        self.fake.cmds.clear()
        self.rec(self.both[:1])
        self.assertIn(["umount", "-f", "-l"], [c[:3] for c in self.fake.cmds])

    def test_every_drive_of_a_set_says_the_same_word(self):
        words = {k.split("/", 1)[1]: p["set"] for k, p in self.parts().items()}
        self.assertEqual(words["sdi1"], words["sdj1"])
        self.assertRegex(words["sdi1"], "^[0-9a-f]{16}$")
        self.assertIsNone(words["sdi1/raid"])
        self.rec(self.both[:1]); self.rec(self.both[:1])          # alone, not open: still the word of its set
        self.assertEqual([p["set"] for p in self.parts().values()], [words["sdi1"]])
        a, b, vg = uid("pvA"), uid("pvB"), uid("vg1")             # a drive without notes of its group
        lvm_drive(self.at("sdk1"), a, group("pve", vg, {"pv0": a, "pv1": b}, {"root": linear(0, 1, "pv0", 0)}))
        lvm_drive(self.at("sdl1"), b, None)
        more = self.usb("sdk", "sdl", fstype="LVM2_member")
        self.rec(more[1:])
        self.assertEqual([p["set"] for p in self.parts().values()], [None])
        self.rec(more); self.rec(more)
        p = self.parts()
        self.assertEqual(p["sdk-Ssdk/sdk1"]["set"], p["sdl-Ssdl/sdl1"]["set"])
        self.assertNotIn(p["sdk-Ssdk/sdk1"]["set"], (None, words["sdi1"]))
        self.assertEqual(p["sdl-Ssdl/sdl1/root"]["label"], "pve root")

    def test_two_sets_at_once(self):
        for i, n in enumerate(("sdk1", "sdl1")):
            raid_drive(self.at(n), i, [0, 1], level=0, chunk=128, size=0, uuid=b"\x08" * 16)
        more = self.usb("sdk", "sdl", fstype="linux_raid_member")
        self.rec(self.both + more); self.rec(self.devs)
        self.assertEqual(sorted(self.states().values()), ["mounted-ro"] * 2 + ["volumes"] * 4)
        self.rec(self.both)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/raid": "mounted-ro", "sdj1": "volumes"})

    def test_the_same_drive_twice(self):
        raid_drive(self.at("sdk1"), 1, [0, 1], level=0, chunk=128, size=0)
        self.rec(self.both + self.usb("sdk", fstype="linux_raid_member"))
        self.assertEqual(self.states()["sdk1"], "error")
        self.assertIn("exact copy", self.parts()["sdk-Ssdk/sdk1"]["message"])
        self.assertEqual(self.states()["sdi1/raid"], "mounted-ro")

    def test_a_group_on_a_raid(self):
        self.rec([])
        name = tdd.map_name("raid", ["0 4096 striped 2 128 sdi1 2048 sdj1 2048"])
        self.fs["/dev/mapper/" + name] = "LVM2_member"
        lvm_drive(self.at("inner"), uid("pvA"), group("pve", uid("vg1"), {"pv0": uid("pvA")}, {"root": linear(0, 1, "pv0", 0)}))
        tdd.open = lambda p, *a, **k: open(self.at("inner") if p == "/dev/mapper/" + name else p, *a, **k)
        self.addCleanup(tdd.__dict__.pop, "open", None)
        self.rec(self.both); self.rec(self.both)
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/raid": "volumes", "sdi1/raid/root": "mounted-ro", "sdj1": "volumes"})
        self.assertTrue(tdd.handle({"op": "eject", "disk": "sdj-Ssdj"})["ok"])
        gone = [c[-1] for c in self.fake.cmds if c[:2] == ["dmsetup", "remove"]]
        self.assertTrue(all("--retry" in c for c in [c for c in self.fake.cmds if c[:2] == ["dmsetup", "remove"]][-2:]))
        self.assertTrue(all("--verifyudev" in c for c in self.fake.cmds if c[:2] == ["dmsetup", "remove"]))
        self.assertEqual(gone[-1], name)                          # the inner one first
        self.assertEqual(len(gone), 3)                            # one of the first time, two of now


class AfterARestart(SetsBase):
    def test_what_nothing_belongs_to_is_closed_and_the_rest_taken_over(self):
        lvm_drive(self.at("sdi1"), uid("pvA"), group("pve", uid("vg1"), {"pv0": uid("pvA")}, {"root": linear(0, 1, "pv0", 0)}))
        mine = tdd.map_name("lvm", ["0 8192 linear sdi1 2048"])
        there = {"/dev/mapper/" + mine, "/dev/mapper/" + H + "raid-0000"}
        keep = (os.path.exists, os.path.isdir, os.listdir)

        def back():
            os.path.exists, os.path.isdir, os.listdir = keep
        self.addCleanup(back)
        os.path.exists = lambda p: p in there if str(p).startswith("/dev/mapper/") else keep[0](p)
        os.path.isdir = lambda p: p == "/dev/mapper" or (p not in ("/sys/block", "/sys/module/zfs") and keep[1](p))
        os.listdir = lambda p=".": [x.rsplit("/", 1)[1] for x in there] + ["control", H + "luks-1", "pve-root"] if p == "/dev/mapper" else keep[2](p)
        shown = os.path.join(tdd.CONF["root"], "root (Ux)")
        self.fake.mounted[shown] = {"fstype": "ext4", "rw": False}
        tdd.mounted_at = lambda s: [shown] if s.endswith(mine) else []
        base = tdd.run

        def run(cmd, timeout=60):
            if cmd[:2] == ["dmsetup", "remove"]:
                there.discard("/dev/mapper/" + cmd[-1])
            return base(cmd, timeout)
        tdd.run = run
        tdd.SWEEP["done"] = False
        self.rec(self.usb("sdi", fstype="LVM2_member"))
        self.assertEqual(self.tables(), [])                       # the map of before
        self.assertEqual(self.mounts(), [])                       # and the mount of before
        self.assertEqual(self.states(), {"sdi1": "volumes", "sdi1/root": "mounted-ro"})
        self.assertEqual([c[-1] for c in self.fake.cmds if c[:2] == ["dmsetup", "remove"]], [H + "raid-0000"])

    def test_what_is_left_and_shown_through_bindfs_is_closed_with_its_program(self):
        """A drive of a set was pulled while the helper was down."""
        raw, name = os.path.join(tdd.RAW, "1-x"), H + "raid-0000"
        keep = (os.path.isdir, os.listdir)

        def back():
            os.path.isdir, os.listdir = keep
        self.addCleanup(back)
        os.path.isdir = lambda p: p == "/dev/mapper" or (p != "/sys/block" and keep[0](p))
        os.listdir = lambda p=".": [name] if p == "/dev/mapper" else keep[1](p)
        tdd.mounted_at = lambda s: [raw]
        dropped = []
        self.patch("drop_shown", lambda at, mounts: dropped.append((at, mounts)) or True)
        self.fake.mounted[os.path.join(tdd.CONF["root"], "L")] = {"fstype": "fuse.bindfs", "rw": False, "source": raw}
        tdd.SWEEP["done"] = False
        self.rec([])
        self.assertEqual([at for at, _ in dropped], [raw])
        self.assertIn(os.path.join(tdd.CONF["root"], "L"), dropped[0][1])
        self.assertIn(["dmsetup", "remove"], [c[:2] for c in self.fake.cmds])

    def test_the_servers_lvm_starting_groups_by_itself_is_logged(self):
        for text, said in (("activation {\n  # event_activation = 0\n}\n", True), ("global {\n\tevent_activation=0\n}\n", False)):
            with open(self.at("lvm.conf"), "w") as f:
                f.write(text)
            self.patch("LVM_CONFS", (self.at("lvm.conf"), self.at("none")))
            tdd.STATE["events"].clear()
            tdd.SWEEP["told"] = False
            self.rec([])
            raid_drive(self.at("sdi1"), 0, [0])
            self.rec(self.usb("sdi", fstype="linux_raid_member"))
            self.assertFalse(any("event_activation" in e for e in tdd.STATE["events"]))      # only when it matters
            self.rec([])
            lvm_drive(self.at("sdi1"), uid("pvA"), group("x", uid("vg1"), {"pv0": uid("pvA")}, {"root": linear(0, 1, "pv0", 0)}))
            self.rec(self.usb("sdi", fstype="LVM2_member"))
            self.assertEqual(any("event_activation" in e for e in tdd.STATE["events"]), said)


if __name__ == "__main__":
    unittest.main()
