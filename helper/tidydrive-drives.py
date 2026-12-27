#!/usr/bin/env python3
"""tidydrive-drives: host helper that lets TidyDrive (CT 100) use USB drives.

Runs as root on the PVE host. It only ever touches disks attached over USB.
It never formats, repairs, force-mounts, writes files to, or deletes anything on a drive.
What it does:
  * notices USB drives within a few seconds and opens every partition READ-ONLY
    (block device set read-only too) under /mnt/tidydrive-drives/<name>,
    which CT 100 sees as /srv/drives/<name>
  * on request: allow changes (fresh read-write mount, Windows formats only),
    back to read-only, eject (only when nothing else uses the disk)
  * reports drive name, size, type, free space and SMART health

  * Windows shares (Stage 6): mounts a share from another computer on the LAN with the
    host kernel's CIFS client, ALWAYS read-only, SMB 3 or newer only, under
    /mnt/tidydrive-shares/<name>, which CT 100 sees as /srv/shares/<name>.
    The password is sent once and kept only in a root-only (0600) credentials file.
    Only hosts in the allowed LAN ranges of /etc/tidydrive-shares/ranges.json.

Requests come as one JSON line on a Unix socket that only the TidyDrive
service user (host uid 102001) and root may use. Trust boundary: root inside
CT 100 can become that user, so CT 100 root is trusted to use these verbs.
  {"op":"list"}                                   (answer also carries "ejected" and "shares")
  {"op":"allow_changes","part":"<part id>"}
  {"op":"read_only","part":"<part id>"}
  {"op":"eject","disk":"<disk id>"}
  {"op":"reconnect","disk":"<id>"}                (one of "ejected" of the list: still in its USB port)
  {"op":"unlock","part":"<part id>","kind":"password"|"recovery-key","secret":".."}   (answer: the list)
  {"op":"add_share","name":..,"host":..,"share":..,"user":..,"password":..}
  {"op":"forget","name":..} (= "remove_share")  {"op":"connect","name":..}  {"op":"disconnect","name":..}
  {"op":"allow_changes","name":..}  (always refused: shares are read-only in this build)
  {"op":"read_only","name":..}
Answer: one JSON line {"ok":true,...} or {"ok":false,"error":"...","message":"..."}.
Labels in answers are raw drive text: the web UI must escape them.
"""
import bisect
import ctypes
import errno
import fcntl
import hashlib
import io
import ipaddress
import itertools
import json
import os
import re
import resource
import select
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
import zlib

RAW = "/run/tidydrive-drives/raw"                # drives opened where only root can look

READER = "tidydrive-read"                         # our own reader of a format, a process of its own (15 letters at most)

CONF = {
    "root": "/mnt/tidydrive-drives",          # host mount root (shared into CT)
    "ct_root": "/srv/drives",                 # same folder inside CT 100
    "socket": "/var/lib/tidydrive-drives/ctl/drives.sock",   # dir shared into CT as /srv/drives-ctl
    "uid": 102001,                            # TidyDrive service user on the host
    "gid": 103001,
    "poll": 2.0,
    "log": "/var/log/tidydrive-drives.log",
    "deny_uuids": [],                         # extra filesystem UUIDs never to open
    "fstab": "/etc/fstab",
    # Windows shares (Stage 6)
    "shares_root": "/mnt/tidydrive-shares",   # host mount root for shares (shared into CT)
    "shares_ct_root": "/srv/shares",          # same folder inside CT 100
    "shares_etc": "/etc/tidydrive-shares",    # ranges.json, shares.json, creds/ (root only)
    "shares_owner": 0,                        # owner of the files above (root)
    "share_retry": 30.0,                      # seconds between tries for a share that went away
    "share_mount_timeout": 40,                # time limit of the helper's own mount call (s)
    "share_umount_timeout": 30,
    "share_late_watch": 300,                  # after a timed-out mount: watch this long for a late mount
    "share_late_poll": 2.0,
    "share_hostdown_retry": 10.0,             # wait before the one more try after "host is down"
    "share_allow_loopback": False,            # tests only (--config): 127/8 and 169.254/16 ranges
}

RW_TYPES = {"ntfs", "exfat", "vfat"}          # types where "Allow changes" is offered
# Linux and Mac drives keep their own owners and permissions, so TidyDrive opens
# them read-only (it could otherwise leave files only it can read).

# THE table of formats: a type as lsblk names it -> how TidyDrive opens it.
#   name     what a person calls it
#   driver   the kernel's driver for `mount -t`, or a program of DRIVER_PROGRAMS
#   options  its own mount options; ro/rw first and nodev,nosuid,noexec last are always added.
#            {own} = every file belongs to TidyDrive's user
#   owners   "forced": the driver gives every file to TidyDrive's user ({own});
#            "own": files keep the owner they have on the drive, so private folders need `show_as_ours`
#   journal  the option that opens it without its journal, tried second (see NO_JOURNAL)
def _f(name, driver, options="", owners="own", journal=None):
    return {"name": name, "driver": driver, "options": options, "owners": owners, "journal": journal}


FORMATS = {
    "ntfs": _f("Windows (NTFS)", "ntfs3", "{own},umask=0077,windows_names,noatime", "forced"),
    "exfat": _f("exFAT", "exfat", "{own},umask=0077,noatime", "forced"),
    "vfat": _f("FAT", "vfat", "{own},umask=0077,utf8,shortname=mixed,noatime", "forced"),
    "ext2": _f("Linux (ext2)", "ext2", "noatime"),
    "ext3": _f("Linux (ext3)", "ext3", "noatime", journal="noload"),
    "ext4": _f("Linux (ext4)", "ext4", "noatime", journal="noload"),
    # nouuid: a copy of a drive that is open has the same number, and may be open beside it
    "xfs": _f("Linux (XFS)", "xfs", "nouuid,noatime", journal="norecovery"),
    "f2fs": _f("Linux (F2FS)", "f2fs", "noatime", journal="norecovery"),
    # Its top: a drive can name a part of itself as the default. Shown through bindfs, all its
    # subvolumes have one device number, so (device, inode) can be the same for two different files:
    # never tell or group the files of a drive by that pair alone.
    "btrfs": _f("Linux (Btrfs)", "btrfs", "subvolid=5,noatime", journal="rescue=nologreplay"),
    "ext4dev": _f("Linux (ext4)", "ext4", "noatime", journal="noload"),
    "reiserfs": _f("Linux (ReiserFS)", "reiserfs", "", "forced"),       # our own reader: `open_reiserfs`
    "squashfs": _f("Linux image (SquashFS)", "squashfs", "noatime"),
    "erofs": _f("Linux or Android image (EROFS)", "erofs", "noatime"),
    # none, what Linux does when nothing is said: a name's bytes are kept as they are. With utf8 the names
    # of an ordinary drive come doubly encoded. (On one written with iocharset=utf8, or by OS/2, letters
    # beyond Latin-1 show as "?", and such a name can open another file whose name really has the "?".)
    "jfs": _f("Linux (JFS)", "jfs", "iocharset=none,noatime"),
    "nilfs2": _f("Linux (NILFS2)", "nilfs2", "noatime", journal="norecovery"),
    "hfsplus": _f("Mac (HFS+)", "hfsplus", "{own},umask=0077", "forced"),
    "hfs": _f("Old Mac (HFS)", "hfs", "{own},umask=0077,codepage=macroman,iocharset=utf8", "forced"),
    "apfs": _f("Mac (APFS)", "apfs", "", "forced"),            # FUSE, read-only (libfsapfs-utils)
    "iso9660": _f("CD or DVD", "iso9660", "{own},mode=0400,dmode=0500,overriderockperm,iocharset=utf8",
                  "forced"),
    "udf": _f("DVD or Blu-ray", "udf", "{own},mode=0400,dmode=0500,iocharset=utf8", "forced"),
}

# Partitions that hold no files themselves but further volumes, or a lock. `OPENERS` opens them;
# one without an opener is left alone, in the state and words given here.
#   unlock   what opens it, for the page: "password", "recovery-key"
def _c(name, state="server", message="Part of the server's own storage. TidyDrive leaves it alone.", unlock=()):
    return {"name": name, "state": state, "message": message, "unlock": list(unlock)}


CONTAINERS = {
    "crypto_LUKS": _c("Locked Linux drive (LUKS)", "locked", "This drive is locked (LUKS).", ("password", "recovery-key")),
    "BitLocker": _c("BitLocker", "locked", "Locked with BitLocker. Unlock it on Windows and copy the files off there.",
                    ("password", "recovery-key")),
    "LVM2_member": _c("Linux volume group (LVM)"),
    "linux_raid_member": _c("Linux RAID"),
    "zfs_member": _c("ZFS pool", "unsupported", "A ZFS pool. TidyDrive can't show it, because opening it could stop the server's own storage. "
                     "Plug it into the computer it comes from and copy the files to an exFAT drive."),
    "ldm": _c("Windows dynamic disk"),                         # found by `dynamic_disk`, not by lsblk
}
OPENERS = {}         # type -> open_xxx(rec) -> (state, message, volumes); see "volumes inside"
CLOSERS = {}         # kind of layer -> close_xxx(name, gone) -> (ok, users); see `close_layers`

# Types that hold no files and are nobody's storage: said in words, and Eject is not held back.
NO_FILES = {"swap": "Swap space of a Linux computer. It holds no files.",
            "swsuspend": "The memory of a Linux computer that sleeps. It holds no files.",
            "jbd": "The journal of a Linux drive: its notes, no files. The files are on another partition or drive.",
            "xfs_external_log": "The journal of a Linux (XFS) drive: its notes, no files. The files are on another partition or drive.",
            "DM_verity_hash": "Check numbers of a Linux system. It holds no files."}


# Known, but nothing on the server can read them: type -> (name, what it is, what to do)
def _u(name, what, do="Plug it into the computer it comes from and copy the files to an exFAT drive."):
    return name, f"{what} TidyDrive cannot read it. {do}"


_SET = "Plug all drives of the set into the computer or box they come from and copy the files to an exFAT drive."
_CLUSTER = "Storage that a group of servers shares."
UNREADABLE_KINDS = {
    "ReFS": _u("Windows (ReFS)", "Drive in Windows' ReFS format.", "Plug it into a Windows computer and copy the files to an exFAT or NTFS drive."),
    "cs_fvault2": _u("Mac (CoreStorage)", "Mac drive that is locked with FileVault or is part of a Fusion Drive.",
                     "Plug it into its Mac and copy the files to an exFAT drive."),
    "bcachefs": _u("Linux (bcachefs)", "Linux drive in the bcachefs format."),
    "minix": _u("Minix", "Drive of a Minix computer or a very old Linux one."),       # its driver is hardly tested
    "reiser4": _u("Linux (Reiser4)", "Linux drive in the old Reiser4 format."),
    "LVM1_member": _u("Linux volume group (LVM 1)", "Part of a very old Linux volume group (before 2004)."),
    "DM_snapshot_cow": _u("Linux snapshot", "The changes since a snapshot of another Linux drive, not a whole drive."),
    "DM_integrity": _u("Linux (integrity)", "Linux drive with check numbers around it (dm-integrity)."),
    "vdo": _u("Linux (VDO)", "Linux drive that is stored compressed (VDO)."),
    "stratis": _u("Linux (Stratis)", "Part of a Linux Stratis pool."),
    "VMFS": _u("VMware (VMFS)", "Storage of a VMware server.", "Copy the files off with the VMware server it comes from."),
    "VMFS_volume_member": _u("VMware (VMFS)", "Storage of a VMware server.", "Copy the files off with the VMware server it comes from."),
    "ufs": _u("BSD (UFS)", "Drive of a BSD or Solaris computer."),
    "hpfs": _u("OS/2 (HPFS)", "Drive of an OS/2 computer."),
    "befs": _u("BeOS (BeFS)", "Drive of a BeOS or Haiku computer."),
    "sysv": _u("Unix (System V)", "Drive of an old Unix computer."),
    "xenix": _u("Unix (Xenix)", "Drive of an old Unix computer (Xenix)."),
    "bfs": _u("Unix (BFS)", "Startup partition of an old Unix computer (UnixWare)."),
    "vxfs": _u("Unix (VxFS)", "Drive of a Unix server (Veritas)."),
    "exfs": _u("Linux (exFS)", "Drive of a rare kind related to XFS."),
    "nss": _u("Novell (NSS)", "Drive of a Novell server."),
    "gfs": _u("Linux (GFS)", _CLUSTER), "gfs2": _u("Linux (GFS2)", _CLUSTER),
    "ocfs": _u("Linux (OCFS)", _CLUSTER), "ocfs2": _u("Linux (OCFS2)", _CLUSTER),
    "oracleasm": _u("Oracle (ASM)", "Storage of an Oracle database."),
    "mpool": _u("Linux (mpool)", "Storage of a database server (mpool)."),
    "drbdmanage_control_volume": _u("Linux (DRBD)", "Notes of a server that keeps a copy on a second server (DRBD)."),
    "drbdproxy_datalog": _u("Linux (DRBD)", "Notes of a server that keeps a copy on a second server (DRBD)."),
    "zonefs": _u("Linux (zonefs)", "Drive of a server with zoned disks."),
    "cramfs": _u("Device image (cramfs)", "The built-in software of a small device."),
    "romfs": _u("Device image (romfs)", "The built-in software of a small device."),
    "squashfs3": _u("Device image (SquashFS 3)", "A Linux image or the built-in software of a device, in an old format."),
    "ubi": _u("Device image (UBI)", "The built-in software of a small device."),
    "ubifs": _u("Device image (UBIFS)", "The built-in software of a small device."),
}
UNREADABLE_KINDS.update({t: _u(f"{n} RAID", f"Part of a RAID set of several drives, made by {by}.", _SET) for t, n, by in (
    ("isw_raid_member", "Intel", "an Intel computer (Rapid Storage)"), ("ddf_raid_member", "Server", "the RAID card of a server"),
    ("lsi_mega_raid_member", "LSI", "an LSI RAID card"), ("adaptec_raid_member", "Adaptec", "an Adaptec RAID card"),
    ("via_raid_member", "VIA", "a computer with a VIA chip"), ("silicon_medley_raid_member", "Silicon Image", "a Silicon Image RAID chip"),
    ("nvidia_raid_member", "NVIDIA", "a computer with an NVIDIA chip"), ("jmicron_raid_member", "JMicron", "a drive box or computer with a JMicron chip"),
    ("promise_fasttrack_raid_member", "AMD or Promise", "an AMD computer or a Promise RAID card"),
    ("hpt37x_raid_member", "HighPoint", "a HighPoint RAID card"), ("hpt45x_raid_member", "HighPoint", "a HighPoint RAID card"))})
FIRMWARE_RAID = {t for t in UNREADABLE_KINDS if t.endswith("_raid_member")}
UNREADABLE = {t: words for t, (_, words) in UNREADABLE_KINDS.items()}
SERVER_TYPES = {"bcache", "ceph_bluestore", "drbd"}       # always left alone, that partition only

MOUNTED = ("mounted-ro", "mounted-rw")
# Every state a part can be in. The app's words for them are in web/src/drivestate.ts.
STATES = MOUNTED + (
    "new",              # just seen
    "server",           # the server's own: left alone, no Eject
    "busy-elsewhere",   # opened by something else on the server: left alone, no Eject
    "locked",           # locked, and TidyDrive cannot unlock it (message says why)
    "needs-password",   # locked, and the owner can unlock it here ("unlock" says with what)
    "volumes",          # holds the volumes that follow it (their "inside" is this part's id)
    "set-incomplete",   # a set over several drives, and not all are plugged in (message says which)
    "no-files",         # swap and the like
    "no-disc",          # an empty disc drive
    "unsupported",      # TidyDrive cannot read this kind (message says what it is)
    "needs-repair", "error", "closed", "ejected")
MINE = "tidydrive-"      # every device map, array and lock the helper opens has a name that starts so

LOCK = threading.Lock()
CLIENTS = threading.BoundedSemaphore(8)
STATE = {"parts": {}, "disks": {}, "events": []}   # parts keyed by "<disk id>/<partition name>"


def clean(text):
    return re.sub(r"[\x00-\x1f\x7f]", "?", str(text))


def log(msg):
    line = time.strftime("%Y-%m-%d %H:%M:%S ") + clean(msg)
    STATE["events"] = (STATE["events"] + [line])[-50:]
    try:
        with open(CONF["log"], "a") as f:
            f.write(line + "\n")
    except OSError:
        pass
    print(line, flush=True)


def run(cmd, timeout=60):
    """Run a command. Never raises, never waits forever (a dying disk can hang mount)."""
    try:
        p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace")
    except (FileNotFoundError, PermissionError) as e:
        return 127, "", str(e)
    try:
        out, err = p.communicate(timeout=timeout)
        return p.returncode, out, err
    except subprocess.TimeoutExpired:
        p.kill()                       # do not wait: a process stuck in disk I/O may never exit
        return 124, "", f"timed out after {timeout}s"


# ---------------------------------------------------------------- discovery
LSBLK = ["lsblk", "-J", "-b", "-o",
         "NAME,PATH,TYPE,TRAN,SIZE,FSTYPE,LABEL,UUID,PARTUUID,PARTLABEL,MOUNTPOINTS,MODEL,SERIAL,VENDOR,PARTTYPE"]


def lsblk(dev=None):
    rc, out, err = run(LSBLK + ([dev] if dev else []), timeout=20)
    if rc != 0:
        raise RuntimeError("lsblk failed: " + err.strip())
    return json.loads(out)["blockdevices"]


def walk(dev):
    yield dev
    for c in dev.get("children") or []:
        yield from walk(c)


def usb_disks(devs):
    """Return USB disks only. A USB disk carrying server storage is refused."""
    disks = []
    for d in devs:
        if d.get("type") not in ("disk", "rom") or d.get("tran") != "usb":
            continue
        parts = [c for c in (d.get("children") or []) if c.get("type") == "part"]
        whole = d["type"] != "rom" and dynamic_disk(d)              # Windows: a set over all of the disk
        if d["type"] == "rom":               # a disc
            parts = [dict(d, type="part")]
        elif whole:
            parts = [whole]
        elif not parts and (d.get("fstype") or d.get("size")):     # the bare disk (size 0: a card reader with no card)
            parts = [dict(d, type="part", bare=True)]
        elif parts and d.get("fstype") in FIRMWARE_RAID and spread_out(d):
            # its partitions are halves
            parts = [dict(d, type="part", bare=True, children=[c for c in d["children"] if c.get("type") != "part"])]
        elif d.get("image"):                 # the image's files are on the disk, not in a partition
            parts = [dict(d, type="part", children=[])] + [dict(p, beside=True) for p in parts]
        # Each partition is judged alone; only a config that names the disk itself takes all of it.
        # Something other than this helper opened the disk itself (an array of whole disks): the same.
        server = used_by_pve(d if whole else dict(d, children=[])) or any(
            c.get("type") != "part" and not ours(c) for c in d.get("children") or [])
        if d["type"] == "rom" and re.search(r":\s*(/dev/)?cdrom\b", pve_text()):     # a VM has "the disc drive"
            server = True
        theirs = {p["name"] for p in parts if server or server_part(p)}
        disks.append({"disk": d, "parts": parts, "server": server, "theirs": theirs})
    return disks


def ours(node):
    """Whether a device map or an array in lsblk's tree is one the helper opened."""
    return (node.get("name") or "").startswith((MINE, "md_" + MINE))


def server_part(p):
    """Whether this partition is the server's own: by its type, by a PVE config, or because
    something other than this helper has opened a volume inside it (an active volume group, array
    or lock)."""
    return ((p.get("fstype") or "") in SERVER_TYPES or used_by_pve(p) or named_by_number(p)
            or any(n is not p and not ours(n) for n in walk(p)))


def named_by_number(p):
    """Whether a PVE config names this partition by its number. `used_by_pve` goes by the
    links in /dev/disk; the link of an open NTFS drive can point to the map in front of it."""
    return any(p.get(k) and re.search(rf"/by-{k}/{re.escape(p[k])}(?![\w-])", pve_text(), re.I) for k in ("uuid", "partuuid"))


def disk_id(d):
    serial = re.sub(r"[^A-Za-z0-9_.-]", "_", (d.get("serial") or "").strip())
    return f"{d['name']}-{serial}" if serial else d["name"]


def safe_name(label, uuid, partname):
    base = re.sub(r"[^A-Za-z0-9 _.-]", "", (label or "").strip()).strip(" .")
    base = re.sub(r"\s+", " ", base) or "Drive"
    tag = re.sub(r"[^A-Za-z0-9-]", "", uuid or "")[:8] or re.sub(r"[^A-Za-z0-9]", "", partname)
    return f"{base[:40]} ({tag})"


def unescape(spec):
    return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m.group(1), 8)), spec)


def add_spec(deny, spec):
    spec = unescape(spec.strip().strip('"'))
    if "=" in spec and not spec.startswith("/"):
        deny.add(spec.split("=", 1)[1].strip('"').lower())
    elif spec.startswith("/dev/"):
        deny.add(spec.lower())
        deny.add(os.path.realpath(spec).lower())
        m = re.match(r"/dev/disk/by-(?:uuid|partuuid|label|partlabel)/(.+)$", spec)
        if m:
            deny.add(unescape(m.group(1).replace("\\x20", " ")).lower())


def fstab_denied():
    """Devices the server mounts or unlocks itself (fstab, systemd .mount units,
    crypttab), as lower-case UUIDs / PARTUUIDs / labels / device paths."""
    deny = {u.lower() for u in CONF["deny_uuids"]}
    sources = [(CONF["fstab"], 0), ("/etc/crypttab", 1)]
    for path, col in sources:
        try:
            with open(path) as f:
                for line in f:
                    line = line.split("#", 1)[0].split()
                    if len(line) > col:
                        add_spec(deny, line[col])
        except OSError:
            pass
    for d in CONF.get("mount_unit_dirs", ["/etc/systemd/system", "/run/systemd/system"]):
        try:
            names = [n for n in os.listdir(d) if n.endswith(".mount")]
        except OSError:
            continue
        for n in names:
            try:
                with open(os.path.join(d, n)) as f:
                    for line in f:
                        if line.strip().startswith("What="):
                            add_spec(deny, line.split("=", 1)[1])
            except OSError:
                pass
    return deny


def ids_of(p):
    return {x.lower() for x in (p.get("uuid"), p.get("partuuid"), p.get("label"), p.get("partlabel"),
                                p.get("path")) if x}


PVE_CONFIGS = ["/etc/pve/storage.cfg", "/etc/pve/qemu-server", "/etc/pve/lxc"]


def pve_text():
    """All PVE VM/CT/storage config text (to spot disks given to VMs or storage)."""
    chunks = []
    for p in PVE_CONFIGS:
        files = [os.path.join(p, f) for f in os.listdir(p)] if os.path.isdir(p) else [p]
        for f in files:
            try:
                with open(f) as fh:
                    chunks.append(fh.read())
            except OSError:
                pass
    return "\n".join(chunks)


def dev_names(devpath):
    """The device plus every /dev/disk/by-* link that points at it."""
    names = {devpath}
    real = os.path.realpath(devpath)
    for sub in ("by-id", "by-uuid", "by-partuuid", "by-label", "by-path"):
        d = "/dev/disk/" + sub
        try:
            for n in os.listdir(d):
                if os.path.realpath(os.path.join(d, n)) == real:
                    names.add(os.path.join(d, n))
                    if sub in ("by-id", "by-uuid", "by-partuuid") and len(n) >= 8:
                        names.add(n)               # configs may name these without the folder
        except OSError:
            pass
    return names


def pve_ready():
    return os.path.ismount("/etc/pve")


def used_by_pve(disk, text=None):
    """True if a VM, CT or storage config names this disk or one of its partitions."""
    text = pve_text() if text is None else text
    for n in walk(disk):
        for name in dev_names(n["path"]):
            if re.search(r"(?<![\w-])" + re.escape(name) + r"(?![\w-])", text):
                return True
    return False


def our_mounts():
    """Mount points under our root, from mountinfo (catches FUSE mounts lsblk misses)."""
    res = {}
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                a, b = line.split(" - ", 1)
                mp = a.split()[4].replace("\\040", " ")
                opts = a.split()[5]
                fstype, source = b.split()[0], b.split()[1]
                if mp.startswith(CONF["root"] + "/"):
                    res[mp] = {"fstype": fstype, "rw": opts.split(",")[0] == "rw", "source": source}
    except OSError:
        pass
    return res


def is_mount(path):
    return path in our_mounts()


# ------------------------------------------------------------------- mounts
# FAT keeps the time of the clock on the wall and not its zone (exFAT only where the camera did not
# write the zone). The kernel would take it for UTC. It takes this many minutes away from it, for both
# formats the same (fat_tz_offset in fs/fat/misc.c, exfat_get_entry_time in fs/exfat/misc.c): the
# minutes east of UTC. One number for all of the drive, that of its opening: where the clocks change in
# summer, times of the other half of the year are an hour off, as they are in Windows.
LOCAL_TIMES = {"vfat", "exfat"}


def zone_minutes():
    """Minutes east of UTC on this server now, also after its zone was changed."""
    time.tzset()
    return (time.localtime().tm_gmtoff or 0) // 60


def time_offsets():
    """{mount point: minutes} of the open drives that have a `time_offset`, as the kernel says it: a
    drive keeps the one it was opened with, and one open since before this version has none."""
    out = {}
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                a, b = line.split(" - ", 1)
                m = re.search(r"(?:^|,)time_offset=(-?\d+)", b.split()[2])
                if m:
                    out[a.split()[4].replace("\\040", " ")] = int(m.group(1))
    except (OSError, IndexError, ValueError):
        pass
    return out


def mount_options(fstype, rw):
    f = FORMATS.get(fstype)
    if not f:
        return None, None
    own = f"uid={CONF['uid']},gid={CONF['gid']}"
    if f["driver"] == "apfs":
        return "apfs", f"allow_other,{own},umask=0077"
    words = ["rw" if rw and fstype in RW_TYPES else "ro", f["options"].format(own=own), "nodev,nosuid,noexec"]
    if fstype in LOCAL_TIMES and zone_minutes():
        words.append(f"time_offset={zone_minutes()}")
    return f["driver"], ",".join(w for w in words if w)


# Formats with a journal, and how each is opened without it. A drive that was not closed
# properly is refused by a plain read-only mount, as its device is read-only (the kernel may not
# write the journal back). Without the journal it opens, but files on it may not show. (F2FS mostly
# opens without a word: `f2fs_unclean` looks at the drive itself.)
NO_JOURNAL = {t: f["journal"] for t, f in FORMATS.items() if f["journal"]}
WITHOUT_JOURNAL = ("noload", "norecovery", "nologreplay", "disable_roll_forward")


def opened_without_journal(mountpoint):
    """Whether the kernel says this mount passed its journal by; None when it is not listed."""
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                a, b = line.split(" - ", 1)
                if a.split()[4].replace("\\040", " ") == mountpoint:
                    return any(w in b.split()[2] for w in WITHOUT_JOURNAL)
    except (OSError, IndexError, ValueError):
        pass
    return None


def ntfs_unclean(f):
    """True when Windows marked the volume dirty, or its log was left open (pulled out, or held
    by Fast Startup). The kernel's driver opens such a drive read-only and says nothing. The same
    test as ntfs-3g's: closed means no client in the log, or the "volume is clean" flag."""
    boot = f.read(512)
    if boot[3:11] != b"NTFS    ":
        return None
    sector, per = struct.unpack_from("<HB", boot, 11)
    cluster = sector * (per if per <= 128 else 1 << (256 - per))
    mft = struct.unpack_from("<Q", boot, 48)[0] * cluster
    size = struct.unpack_from("<b", boot, 64)[0]
    size = 1 << -size if size < 0 else size * cluster
    if not 512 <= size <= 65536:
        return None

    def attribute(number, kind):
        f.seek(mft + number * size)
        rec = bytearray(f.read(size))
        if rec[:4] != b"FILE":
            raise ValueError("not a file record")
        at, count = struct.unpack_from("<HH", rec, 4)
        for i in range(1, count):                  # the last two bytes of each 512 are kept apart
            rec[i * 512 - 2:i * 512] = rec[at + 2 * i:at + 2 * i + 2]
        at = struct.unpack_from("<H", rec, 20)[0]
        while True:
            code, length = struct.unpack_from("<II", rec, at)
            if code == 0xFFFFFFFF or length < 24:
                raise ValueError("no such attribute")
            if code == kind and rec[at + 9] == 0:  # the one without a name
                return bytes(rec[at:at + length])
            at += length

    info = attribute(3, 0x70)                      # $Volume: its information
    if struct.unpack_from("<H", info, struct.unpack_from("<H", info, 20)[0] + 10)[0] & 1:
        return True
    data = attribute(2, 0x80)                      # $LogFile: its first run on the disk
    run = struct.unpack_from("<H", data, 32)[0]
    n, m = data[run] & 15, data[run] >> 4
    length = int.from_bytes(data[run + 1:run + 1 + n], "little") * cluster
    f.seek(int.from_bytes(data[run + 1 + n:run + 1 + n + m], "little", signed=True) * cluster)
    log = f.read(min(length, 8192))
    if len(log) >= 4096 and not log.strip(b"\xff"):
        return False                               # emptied: new, or replayed by Linux
    newest = None
    for page in (log[:4096], log[4096:8192]):
        if page[:4] in (b"RSTR", b"CHKD"):
            area = struct.unpack_from("<H", page, 24)[0]
            lsn, _, _, in_use, flags = struct.unpack_from("<QHHHH", page, area)
            if newest is None or lsn > newest[0]:
                newest = (lsn, in_use == 0xFFFF or bool(flags & 2))
    return None if newest is None else not newest[1]


def f2fs_unclean(f):
    """True when an F2FS drive was not closed properly, or notes a fault. The kernel opens such a
    drive on a read-only device as it was at its last checkpoint, mostly without a word. So: the
    newest checkpoint, by its sum, must be one of a proper close, and nothing may have been
    written after it (a drive just plugged in and pulled out still has the note of its last
    close). What a computer never wrote before the pull leaves no sign, as on every format."""
    f.seek(1024)
    sb = f.read(96)
    if struct.unpack_from("<I", sb, 0)[0] != 0xF2F52010:
        return None
    log_block, log_segment = struct.unpack_from("<II", sb, 16)
    if log_block not in (12, 14, 16) or log_segment != 9:
        return None
    f.seek((1 << log_block) + 1024)                # the second one; the kernel may use either
    if f.read(96) != sb:
        return None
    block, first, logs = 1 << log_block, struct.unpack_from("<I", sb, 76)[0], struct.unpack_from("<I", sb, 92)[0]

    def checkpoint(at):                            # one block of it, or None when its sum is wrong
        f.seek(at * block)
        cp = f.read(block)
        end = struct.unpack_from("<I", cp, 164)[0]
        if len(cp) != block or not 192 <= end <= block - 4:
            return None
        said = zlib.crc32(cp[:end], 0xF2F52010 ^ 0xFFFFFFFF)
        if end < block - 4:
            said = zlib.crc32(cp[end + 4:], said)
        return cp if said ^ 0xFFFFFFFF == struct.unpack_from("<I", cp, end)[0] else None

    good, seen, packs = {}, [], 0
    for at in (first, first + (1 << log_segment)):
        f.seek(at * block)
        seen.append(struct.unpack("<Q", f.read(8))[0])
        head = checkpoint(at)
        blocks = struct.unpack_from("<I", head, 136)[0] if head else 0
        foot = checkpoint(at + blocks - 1) if 2 <= blocks <= 1 << log_segment else None
        if foot and foot[:8] == head[:8]:
            good.setdefault(seen[-1], head)        # of two alike the kernel takes the first
            packs += 1
    if not good:
        return None
    version = max(good)
    if version != max(seen) or (len(good) == 2 and version - min(good) > 1 and min(good)):
        return True                                # a newer one is spoiled, or the two do not fit
    if packs != 2 or version >> 63:
        return None
    head = good[version]
    flags = struct.unpack_from("<I", head, 132)[0]
    if not flags & 1 or flags & 0x18:
        return True
    for i in range(3):                             # the next free block of each log of file records
        segment = struct.unpack_from("<I", head, 36 + 4 * i)[0]
        place = struct.unpack_from("<H", head, 68 + 2 * i)[0]
        if place >= 1 << log_segment:
            return None
        f.seek((logs + (segment << log_segment) + place + 1) * block - 12)
        if struct.unpack("<Q", f.read(8))[0] & 0xFFFFFFFF == version & 0xFFFFFFFF:
            return True
    return False


def within(seconds, look):
    """What `look` gives, or None: when it fails, or is not done in time (it is left behind on a
    thread of its own, so a drive that hangs, or was made to, cannot hold the helper)."""
    box = {}

    def work():
        try:
            box["v"] = look()
        except (OSError, ValueError, IndexError, OverflowError, struct.error):
            pass
    t = threading.Thread(target=work, daemon=True)
    t.start()
    t.join(seconds)
    return box.get("v")


def on_disk_unclean(dev, fstype):
    """Whether the drive itself says it was not closed properly, for formats whose driver does
    not refuse such a drive. None when that cannot be read. Gives up after 10 s."""
    def look():
        with open(dev, "rb") as f:
            if fstype == "ntfs":
                return ntfs_unclean(f)
            if fstype == "f2fs":
                return f2fs_unclean(f)
            if fstype == "jfs":
                f.seek(32768)
                head = f.read(64)
                return struct.unpack_from("<I", head, 40)[0] != 0 if head[:4] == b"JFS1" else None
            if fstype == "udf":
                return udf_unclean(f)
            f.seek(1024)
            head = f.read(512)                     # Linux never replays a Mac drive's journal
            if head[:2] == b"BD" and head[124:126] in (b"H+", b"HX") and fstype == "hfsplus":
                first, size, at = (struct.unpack_from(">H", head, 28)[0], struct.unpack_from(">I", head, 20)[0],
                                   struct.unpack_from(">H", head, 126)[0])      # wrapped in an old Mac volume
                f.seek(first * 512 + at * size + 1024)
                head = f.read(512)
            if head[:2] in (b"H+", b"HX"):
                return not struct.unpack_from(">I", head, 4)[0] & 0x100
            if head[:2] == b"BD":
                return not struct.unpack_from(">H", head, 10)[0] & 0x100
            return None
    return within(10, look)


def may_be_incomplete(rec, target, rw):
    """Whether files on this open drive may not show, as it was not closed properly. "Cannot
    tell" counts as yes. Opened for changes, the driver has replayed the journal (or refused)."""
    if rw:
        return False
    if rec["fstype"] == "f2fs" and on_disk_unclean(rec["dev"], "f2fs") is not False:
        return True
    if rec["fstype"] in NO_JOURNAL:
        return opened_without_journal(target) is not False
    if rec["fstype"] == "ntfs":
        return on_disk_unclean(rec["dev"], "ntfs") is not False or windows_hibernated(target) is not False
    if rec["fstype"] in ("hfsplus", "hfs", "jfs"):
        return on_disk_unclean(rec["dev"], rec["fstype"]) is not False
    if rec["fstype"] == "reiserfs":                # its reader looked, and wrote it in the mount's name
        return our_mounts().get(target, {}).get("source") != program_source(rec)
    if rec["fstype"] == "udf" and not rec.get("disc"):
        return bool(on_disk_unclean(rec["dev"], "udf"))
    return False


def kernel_tail(devname, n=40):
    _, out, _ = run(["dmesg", "--notime"], timeout=10)
    return [l for l in out.splitlines() if devname in l][-n:]


# A damaged folder of a FAT drive reads as a shorter one, without an error (fat__get_entry in
# fs/fat/dir.c skips what it cannot read). Only the kernel's log tells: "FAT-fs (sdb1): Directory
# bread(block 9) failed". So the errors of each drive are counted there, from its plug-in on. What the
# driver only warns of (not unmounted properly, a code page) has a lower level and does not count.
KLOG = {"fd": None, "last": -1, "errors": {}, "lost": -1}    # errors: device -> numbers of the log's lines
klog_os = os
FAT_ERROR = re.compile(rb"(\d+),(\d+),[^;]*;(?:ex)?FAT-fs \(([\w!-]+)\): ")


def read_klog():
    """Read what is new in the kernel's log. False when it cannot be read."""
    if KLOG["fd"] is None:
        try:
            KLOG["fd"] = klog_os.open("/dev/kmsg", os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
        except OSError:
            return False
    while True:
        try:
            line = klog_os.read(KLOG["fd"], 16384)
        except BlockingIOError:
            return True
        except BrokenPipeError:                    # lines were written over before we read them
            KLOG["lost"] = KLOG["last"] + 1
            continue
        except OSError:
            return False
        head = re.match(rb"\d+,(\d+),", line)
        if head:
            KLOG["last"] = max(KLOG["last"], int(head[1]))
        m = FAT_ERROR.match(line)
        if m and int(m[1]) & 7 <= 3:               # an error, or worse
            of = KLOG["errors"].setdefault(m[3].decode(), [])
            of.append(int(m[2]))
            del of[:-1000]


def read_errors(rec):
    """How often the kernel could not read the tables or folders of this open FAT or exFAT drive since it
    was plugged in; lost lines of the log count as one. 0 for other formats, None: cannot be told."""
    if rec["fstype"] not in ("vfat", "exfat") or rec["state"] not in MOUNTED:
        return 0
    if KLOG["fd"] is None:
        return None
    start = STATE["disks"].get(rec["disk"], {}).get("log", -1)
    return sum(n > start for n in KLOG["errors"].get(kname(rec["dev"]), [])) + (KLOG["lost"] > start)


def explain_failure(devname, fstype, err):
    k = " ".join(kernel_tail(devname)).lower() + " " + err.lower()
    if fstype == "ntfs" and ("dirty" in k or "hibernat" in k or "ntfs errors" in k
                             or "journal is not replayed" in k):
        return "needs-repair", ("Windows left this drive unfinished. Repair it on a Windows PC "
                                "(chkdsk /f), then plug it in again.")
    return "error", "Could not open this drive: " + clean(err.strip() or "unknown error")[:200]


def set_ro(dev, ro):
    rc, _, err = run(["blockdev", "--setro" if ro else "--setrw", dev], timeout=10)
    return rc == 0, err


def target_for(rec):
    return os.path.join(CONF["root"], safe_name(rec["label"], rec["uuid"], rec["name"]))


SWAPPED = ("This drive was changed for another one, or it was plugged in anew or reset itself. Nothing was opened. "
           "Look at the list again in a moment.")


def open_at(rec, rw):
    """Open a partition. Read-only also sets the block device read-only first."""
    fstype = rec["fstype"]
    kind, opts = mount_options(fstype, rw)
    if not kind:
        return False, "unsupported", UNREADABLE.get(fstype, "TidyDrive can't read this kind of drive.")
    if swapped(rec):
        return False, "error", SWAPPED
    target = target_for(rec)
    at = shown_by_program(rec, target, our_mounts()) if kind in DRIVER_PROGRAMS else None
    if at:                                      # adopt after a helper restart
        rec["incomplete"] = may_be_incomplete(rec, at, False)
        return True, "mounted-ro", at
    n = 2
    while taken(target, rec) or target in our_mounts():     # never stack on another drive (kept first, then looked)
        target = target_for(rec) + f" {n}"
        n += 1
    if rw and not close_layers(rec)[0]:
        return False, "error", "The drive is still closing. Try again in a moment."
    no, skip = refused(rec)
    if no:
        return (False,) + no
    for d in [rec["dev"]] + rec.get("with", []):
        ok, err = set_ro(d, not rw)
        if not ok:
            return False, "error", "Could not protect the drive before opening it: " + clean(err)[:120]
    opts += "".join(f",device={d}" for d in rec.get("with", []))
    dev = rec["dev"]
    if not rw and fstype in GUARDED and on_disk_unclean(dev, fstype) is not False:
        dev = guard(rec)
        if dev == rec["dev"] and in_a_set(rec):    # the maps under it do not stop a write
            return False, "error", "Could not protect the drive before opening it. Unplug it and plug it in again."
    os.makedirs(target, mode=0o755, exist_ok=True)
    unreplayed = rec["incomplete"] = False
    STOPPED.discard(target)                     # said of the drive that was shown here before
    raw = target if FORMATS[fstype]["owners"] == "forced" else raw_place(rec, target)
    if raw != target:
        opts += ",nosymfollow"                  # bindfs reads there as root: never through a link
    if kind in DRIVER_PROGRAMS:
        rc, err = DRIVER_PROGRAMS[kind](rec, opts, raw)
    else:
        rc, err = 1, ""
        if fstype in NEEDS:
            run(["modprobe", "-q", NEEDS[fstype]], timeout=20)
        if not skip:
            rc, _, err = run(["mount", "-w" if rw else "-r", "-t", kind, "-o", opts, dev, raw])
        if rc not in (0, 124, 127) and dev != rec["dev"] and not in_a_set(rec) and close_layers(rec)[0]:
            log(f"not opened through its write guard, tried without: {rec['id']} {err.strip()[:200]}")
            dev = rec["dev"]
            rc, _, err = run(["mount", "-r", "-t", kind, "-o", opts, dev, raw])
        if rc not in (0, 124, 127) and fstype in NO_JOURNAL:   # not closed properly: without its journal
            rc, _, err = run(["mount", "-r", "-t", kind, "-o", f"{opts},{NO_JOURNAL[fstype]}", dev, raw])
            unreplayed = rc == 0
    if rc == 124 and not rec.get("disc"):       # the other parts of this drive are not waited for
        drive_is_silent(rec["disk"])
        rc, err = NOT_READ[0], NOT_READ[2]
    if rc == 0 and raw != target:
        rc, err = show_as_ours(rec, raw, target)
    if rc != 0:
        if rc == NOT_HERE:
            state, msg = "unsupported", err
        elif rc in STATES:                      # the program's opener has its own words
            state, msg = rc, err
        else:
            state, msg = explain(rec, dev, err)
        close_layers(rec)
        try:
            os.rmdir(target)
        except OSError:
            pass
        return False, state, msg
    look = fstype not in NO_JOURNAL or fstype == "f2fs"
    rec["incomplete"] = unreplayed or (look and may_be_incomplete(rec, raw, rw))
    if rec["incomplete"]:
        log(f"not closed properly, some files may not show: {rec['name']} '{rec['label']}'")
    return True, ("mounted-rw" if rw else "mounted-ro"), target


# ---- programs that open a format in place of a kernel driver: name -> f(rec, options, target)
# gives (rc, error text); NOT_HERE = the program is not installed (the text is for a person);
# rc may also be a state of STATES (with volumes inside: rec["volumes"]). See `DRIVER_PROGRAMS`.
NOT_HERE = -1




# ---- layers: what the helper opened below or behind a mount (a raw mount, a device map, a lock,
# an array), in the order opened: rec["layers"] = [(kind of CLOSERS, name), ...]
def add_layer(rec, kind, name):
    if (kind, name) not in rec.setdefault("layers", []):
        rec["layers"].append((kind, name))


def close_layers(rec, gone=False):
    """Close them, the last first. `gone`: the drive was pulled out, so never wait for it. What
    cannot be closed stays in the list and is tried again. (ok, who uses it)"""
    while rec.get("layers"):
        kind, name = rec["layers"][-1]
        ok, users = CLOSERS[kind](name, gone)
        if not ok:
            log(f"could not close {kind} {name} of {rec['id']}")
            return False, users
        rec["layers"] = [x for x in rec["layers"] if x != (kind, name)]
    return True, []


# ==== private folders (owners) ====
# On a Linux drive every file keeps its owner, so a folder only its owner may open is closed to
# TidyDrive too. Such a drive (`owners` "own" in FORMATS) is opened by the kernel at a place only
# root can reach (`raw_place`), and the program bindfs shows it at its target, read-only, with
# every file as TidyDrive's (`show_as_ours`). Two layers: "raw", the kernel's mount, and "shown",
# the program; both are named by the raw place. The place's name starts with the kernel's count of
# the disks it has met (diskseq), so what is left of a drive that went is never taken for the
# drive that came after it under the same device name. Without bindfs a drive opens as before, at
# its target, and the app says which folders it cannot read.
SHOW_AGAIN = 3        # how often the program is started again on one drive when it stops by itself
SHOWS_WELL = 600      # seconds it must run for that count to begin again


def bindfs_program():
    return shutil.which("bindfs")


def disk_seq(name):
    """The kernel's count for a disk ("sdb"): another one after each plug-in. "0": not known."""
    try:
        with open(f"/sys/block/{name}/diskseq") as f:
            return str(int(f.read()))
    except (OSError, ValueError):
        return "0"


def raw_name(rec):
    """The raw place of this partition or volume, on this plug-in of its disk."""
    what = hashlib.sha256(f"{rec['id']}\0{rec['uuid']}".encode(errors="replace")).hexdigest()[:32]
    return os.path.join(RAW, disk_seq(rec["disk"].split("-", 1)[0]) + "-" + what)


def show_place():
    """Where bindfs starts, before what it shows is put at its target (see `show_as_ours`). One
    place for all: every opener of a format with owners "own" must hold LOCK."""
    return os.path.join(os.path.dirname(RAW), "show")


def raw_mounts(top=None):
    """Raw places something is mounted at."""
    res, top = set(), (top or RAW) + "/"
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                mp = line.split(" - ", 1)[0].split()[4]
                if mp.startswith(top):
                    res.add(mp)
    except (OSError, IndexError):
        pass
    return res


def shown_from(mounts, raw):
    """Where bindfs shows this raw place."""
    return [at for at, m in mounts.items() if m["fstype"].startswith("fuse") and m.get("source") == raw]


SHOWN_BY = {}         # raw place -> the bindfs programs found for it, so /proc is not read at each look


def shows(pid, raw):
    """Whether this process is a bindfs of our own user (root) for this raw place."""
    try:
        with open(f"{PROC}/{pid}/comm") as f:
            if f.read().strip() != "bindfs" or os.stat(f"{PROC}/{pid}").st_uid != os.geteuid():
                return False
        with open(f"{PROC}/{pid}/cmdline", "rb") as f:         # empty when it has ended
            return raw.encode() in f.read().split(b"\0")
    except OSError:
        return False


PROC = "/proc"


def show_programs(raw):
    """The bindfs programs of a raw place. Asks /proc, never the drive."""
    pids = [pid for pid in SHOWN_BY.pop(raw, []) if shows(pid, raw)]
    pids = pids or [int(n) for n in os.listdir(PROC) if n.isdigit() and shows(int(n), raw)]
    if pids:
        SHOWN_BY[raw] = pids
    return pids


def raw_place(rec, target):
    """Where the kernel opens the drive itself. The target: not shown through anything. So for a
    disc: it opens on a thread without LOCK, where this place would look half open to the next
    look, and `show_place` could be another drive's at that moment."""
    if rec.get("disc") or not bindfs_program():
        return target
    raw = raw_name(rec)
    for d in (os.path.dirname(RAW), RAW, raw):
        os.makedirs(d, mode=0o700, exist_ok=True)
        os.chmod(d, 0o700)
    add_layer(rec, "raw", raw)
    return raw


def show_as_ours(rec, raw, target):
    """bindfs at the target. (rc, error text). Its words: read-only; every file TidyDrive's, to be
    read and not written or run; no attributes beside (the app asks for none on these formats);
    more than one thread, so one bad sector does not hold up every other look at the drive (the
    race its manual names is about files being made: none are here).
    It has no word for "follow no link", and a link on a drive can name any place on the server.
    So it starts at a place of its own, is put at the target with that word, and leaves the first
    place: the container never sees it without. It ends when its target is closed.
    Not cured: files whose owner or group number is 2147483648 or more (4294967294 is "nobody" on
    some older systems) cannot be read, bindfs gives an error for them, and the app lists them as
    not read. By its source `--map=4294967294/0:@4294967294/@0` helps for that one number. It is
    not here as it was never tried: a word bindfs refuses would keep every Linux drive closed.
    The guest test (2-owners, step "odd") tries it; put it in when that says ok."""
    place = show_place()
    clear_show_place()
    os.makedirs(place, mode=0o700, exist_ok=True)
    add_layer(rec, "shown", raw)
    rc, _, err = run([bindfs_program(), "-r", f"--force-user={CONF['uid']}", f"--force-group={CONF['gid']}",
                      "--perms=a=,u=rD", "--xattr-none", "--multithreaded", "-o", SHOW_OPTIONS, raw, place], timeout=30)
    if rc == 0:
        rc, _, err = run(["mount", "--bind", "-o", SHOW_OPTIONS + ",nosymfollow", place, target], timeout=30)
    clear_show_place()
    if rc != 0 and is_mount(target):               # it came up late, or only in part
        run(["umount", "-l", target], timeout=30)
    return rc, err


def clear_show_place():
    while show_place() in raw_mounts(os.path.dirname(RAW)):
        if run(["umount", "-l", show_place()], timeout=30)[0] != 0:
            break


SHOW_OPTIONS = "ro,nodev,nosuid,noexec"


def close_shown(raw, gone):
    """The program ends by itself when its target is closed. One that does not is ended: it only
    reads, so nothing is lost, and whoever still reads through it gets an error at once."""
    end = time.monotonic() + (0 if gone else 3)
    while show_programs(raw) and time.monotonic() < end:
        time.sleep(0.05)
    end = time.monotonic() + (1 if gone else 5)
    while True:
        pids = show_programs(raw)
        if not pids:
            return True, []
        for pid in pids:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
        if time.monotonic() > end:                 # stuck in a read of a dying drive
            return gone, ["bindfs"]
        time.sleep(0.05)


def close_raw(raw, gone):
    if raw in raw_mounts():
        rc, _, err = run(["umount"] + (["-l"] if gone else []) + [raw], timeout=30 if gone else 120)
        if rc != 0 and not gone:
            return False, [n for n in busy_users(raw)] or [clean(err.strip())]
    try:
        os.rmdir(raw)
    except OSError:
        pass
    return True, []


# ==== 1-states ====
# ---- work that may take long, on a thread of its own: a slow or broken drive never holds the others
class Job:
    """`work()` on a thread. When nobody wants its result any more, `undo(result)` cleans up."""
    def __init__(self, work, undo=None):
        self.lock, self.done, self.dropped = threading.Lock(), threading.Event(), False
        self.work, self.undo, self.value = work, undo, False       # False: it failed
        threading.Thread(target=self.go, daemon=True).start()

    def go(self):
        try:
            self.value = self.work()
        except Exception as e:
            log(f"a look at a drive failed: {clean(e)[:200]}")
        with self.lock:
            self.done.set()
            dropped = self.dropped
        if dropped:
            self.clean_up()

    def drop(self):
        with self.lock:
            self.dropped = True
            done = self.done.is_set()
        if done:
            self.clean_up()

    def clean_up(self):
        if self.undo and self.value:
            self.undo(self.value)


def ask(rec, work, undo=None):
    """For a disc, which takes seconds to spin up (a drive is asked by `ask_drive`). The result of `work()` for this part, or None while it still runs. Waits 1 s at the start."""
    if not rec.get("job"):
        rec["job"] = Job(work, undo)
        rec["job"].done.wait(1)
    if not rec["job"].done.is_set():
        return None
    return rec.pop("job").value


TAKEN, TAKEN_LOCK = {}, threading.Lock()         # places being opened just now: path -> part id


def taken(target, rec):
    """Whether another part is being opened there; if not, the place is kept for this one."""
    with TAKEN_LOCK:
        return TAKEN.setdefault(target, rec["id"]) != rec["id"]


def do_mount(rec, rw):
    try:
        return open_at(rec, rw)
    finally:
        with TAKEN_LOCK:
            for t in [t for t, who in TAKEN.items() if who == rec["id"]]:
                del TAKEN[t]


def let_go(rec, mounts):
    """Close what is open of a part whose drive or disc is gone, without waiting for it."""
    job = rec.pop("job", None)
    if job:
        job.drop()
    was = bool(rec.get("path") and rec["path"] in mounts)
    if was:
        run(["umount", *gone_words(rec), rec["path"]], timeout=30)
    if rec.get("path"):                        # also when the system closed it before us (it does so for a disc)
        try:
            os.rmdir(rec["path"])
        except OSError:                        # another drive is open there, or it is gone
            pass
    close_layers(rec, gone=True)
    return was


# ---- what is on a part: udev reads a new drive a moment after it shows up. Before that lsblk knows no
# format, name or number, and the links in /dev/disk (a PVE config may name one) are not there.
# So no part is judged before udev has done with the disk and the part.
SLOW = ("This drive does not answer, or very slowly. Unplug it and plug it in again. If this stays, it may be broken: "
        "copy what you can off it soon.")
NO_HEALTH = {"state": "unknown", "text": "Health unknown"}


def udev_done(name):
    try:
        with open(f"/sys/class/block/{name}/dev") as f:
            number = f.read().strip()
    except OSError:
        return True                                # no such device: nothing to wait for
    if not os.path.exists("/run/udev/control"):    # no udev here: lsblk reads the drive itself
        return True
    try:
        with open(f"/run/udev/data/b{number}") as f:
            return any(line.startswith("I:") for line in f)
    except OSError:
        return False


def udev_read(devs):
    """(devs, {disk id: names of the disk and its partitions that udev has done with}). A disk with a
    name just done is listed afresh: the list may have been made before udev was done."""
    out, read = [], {}
    for d in devs:
        if d.get("type") in ("disk", "rom") and d.get("tran") == "usb":
            did = disk_id(d)
            old = STATE["disks"].get(did, {})
            names = {d["name"]} | {c["name"] for c in d.get("children") or [] if c.get("type") == "part"}
            had = old.get("read", set()) & names
            now = {n for n in names - had if udev_done(n)}
            if any(os.path.exists(f"/sys/class/block/{n}") for n in now):
                try:
                    fresh = lsblk(d["path"])
                except (RuntimeError, ValueError, KeyError):
                    fresh = []
                if len(fresh) == 1 and disk_id(fresh[0]) == did and fresh[0].get("tran") == "usb":
                    d = fresh[0]
                else:
                    now = set()
            read[did] = had | now if d["name"] in had | now else set()
            names = {d["name"]} | {c["name"] for c in d.get("children") or [] if c.get("type") == "part"}
            image = old.get("image")
            if image is None and names <= read[did]:           # every format is known: now it can be told
                image = disc_image(d)
                if image is None and old.get("looks", 0) >= 3:     # it cannot be read: by its parts then
                    image = False
            # None: not known yet. A disk that may be an image waits whole: it opens as one, or by its parts.
            d = dict(d, image=image, hold=image is None and d.get("fstype") == "iso9660" and len(names) > 1)
            # How often it was looked at since all of it was known and could be judged.
            d["looks"] = old.get("looks", 0) + 1 if old.get("looks") or (names <= read[did] and pve_ready()) else 0
        out.append(d)
    return out, read


def disc_image(d):
    """Whether this disk holds a disc image whose files are not in a partition: ISO 9660 on the
    disk itself, no partition with it, and every partition inside the image. (An image that was
    there before the disk was made new leaves its mark, but the new partitions go past it.)
    None: it could not be read."""
    parts = [c for c in d.get("children") or [] if c.get("type") == "part"]
    if d.get("type") != "disk" or d.get("fstype") != "iso9660" or not parts \
            or any(p.get("fstype") in ("iso9660", "udf") for p in parts) or not os.path.exists(d["path"]):
        return False

    def look():
        with open(d["path"], "rb") as f:
            f.seek(32768)
            head = f.read(2048)
        if head[1:6] != b"CD001":
            return False
        end = struct.unpack_from("<I", head, 80)[0] * 4      # in sectors of 512
        for p in parts:
            with open(f"/sys/class/block/{p['name']}/start") as a, open(f"/sys/class/block/{p['name']}/size") as b:
                if int(a.read()) + int(b.read()) > end + 2048:
                    return False
        return True
    return within(5, look)


BESIDE = "This drive holds a disc image. TidyDrive opens the image, not this part."


def blkid(dev):
    """What is on the device, asked of the device itself: {"fstype", "uuid", "label", ...}."""
    rc, out, _ = run(["blkid", "-p", "-o", "udev", dev], timeout=60)
    got = dict(line.split("=", 1) for line in out.splitlines() if "=" in line)

    def text(key):
        raw = re.sub(rb"\\x([0-9a-fA-F]{2})", lambda m: bytes([int(m.group(1), 16)]), got.get(key, "").encode())
        return raw.decode("utf-8", "replace")
    return {"fstype": got.get("ID_FS_TYPE", ""), "uuid": text("ID_FS_UUID_ENC"), "label": text("ID_FS_LABEL_ENC"),
            "partuuid": got.get("ID_PART_ENTRY_UUID", ""), "partlabel": text("ID_PART_ENTRY_NAME"),
            "kind": got.get("ID_PART_ENTRY_TYPE", "").lower(), "slow": rc == 124, "mixed": rc == 8}


def blkid_answer(dev):
    """The same as an answer of the drive (`ask_drive`): a program cut off is none."""
    told = blkid(dev)
    if told["slow"]:
        raise TimeoutError(errno.ETIMEDOUT, "blkid")
    return told


def waiting(rec, message="Still reading this drive."):
    if time.monotonic() - rec.setdefault("since", time.monotonic()) > 60:
        message = SLOW
    rec["message"] = message


def known(p, rec, disk, theirs):
    """The part as it is to be judged, or None while that is not known yet (it is looked at again)."""
    if rec["state"] != "new" or rec.get("inside") is not None or p.get("beside"):
        return p
    if p["name"] not in disk["read"] or disk["hold"]:
        return waiting(rec)
    quiet = theirs or not pve_ready()              # the server's own, or not known yet: ask it nothing
    if disk["rom"] and not quiet:
        return known_disc(p, rec)
    # Truly empty? Ask the drive itself, once, and only when it was just plugged in: later someone at the
    # server may be making a file system there, and it is theirs.
    if not quiet and not p.get("fstype") and os.path.exists(p["path"]) and (
            disk["looks"] <= 5 or rec.get("told") or asked_before(disk["id"], (p["path"], "blkid"))):
        told = rec.get("told")
        if told is None:
            told = ask_drive(disk["id"], (p["path"], "blkid"), lambda: blkid_answer(p["path"]))
            if told is NOT_YET:
                return waiting(rec)
            rec["told"] = told = told or {"slow": True}
        p = dict(p, **{k: told[k] for k in ("fstype", "uuid", "label", "partuuid", "partlabel") if told.get(k)})
    rec.update(uuid=p.get("uuid") or "", label=p.get("label") or "", fstype=p.get("fstype") or "",
               partuuid=p.get("partuuid") or "", size=p.get("size"), message="")
    return p


NOTHING_KNOWN = "Empty or unknown format."


def no_format(rec):
    """(state, message) of a part whose format is not known."""
    told = rec.get("told") or {}
    if told.get("slow"):
        return "error", SLOW
    if told.get("audio"):
        return "no-files", "A music CD. It holds no files."
    if told.get("blank"):
        return "no-files", "An empty disc. It holds no files."
    if told.get("mixed"):
        return TWO_KINDS[0], TWO_KINDS[2]
    if rec.get("disc"):
        return "unsupported", "TidyDrive can't read this disc. It may be damaged, or of an unknown kind."
    return "unsupported", NOTHING_KNOWN


# ---- disc drives (CD, DVD, Blu-ray). The kernel counts the changes of disc (`diskseq`); each new
# disc is a new part. Reading and opening one runs on a thread: a disc takes seconds to spin up.
def disc_seq(d):
    try:
        with open(f"/sys/block/{d['name']}/diskseq") as f:
            return f.read().strip()
    except OSError:
        return None


def disc_changed(did, mounts):
    LOOKS.pop(did, None)
    for pid in [k for k in STATE["parts"] if k.startswith(did + "/")]:
        let_go(STATE["parts"].pop(pid), mounts)
    log(f"what was open of {did} before is closed")


# The count of each disk, and how far the kernel's log was when it was plugged in, kept over a restart
# of the helper: {"sdb": {"seq": "7", "log": 1234}}. In /run, as an open mount
# and the kernel's counts end with a restart of the server too.
PLUGS = os.path.join(os.path.dirname(RAW), "plugs.json")
SAVED = {"text": ""}


def save_plugs():
    kept = {d["name"]: {"seq": str(d["seq"]), "log": d["log"]} for d in STATE["disks"].values() if d.get("seq")}
    text = json.dumps(kept, sort_keys=True)
    if text == SAVED["text"]:
        return
    SAVED["text"] = text
    try:
        os.makedirs(os.path.dirname(PLUGS), mode=0o700, exist_ok=True)
        with open(PLUGS + ".new", "w") as f:
            f.write(text)
        os.replace(PLUGS + ".new", PLUGS)
    except OSError as e:
        print(f"the counts of the disks could not be kept: {e}", flush=True)


def saved_plugs():
    try:
        with open(PLUGS) as f:
            kept = json.load(f)
        return {str(n): k for n, k in kept.items() if isinstance(k, dict)}
    except (OSError, ValueError, AttributeError):
        return {}


def log_start(d):
    """The last line of the kernel's log before this disk was plugged in. One that was open already when
    a helper that keeps this met it: every line of its name counts, rather one time too many."""
    kept = saved_plugs().get(d["name"], {})
    if kept.get("seq") == disk_seq(d["name"]) and isinstance(kept.get("log"), int):
        return kept["log"]
    return -1 if any(m for n in walk(d) for m in n.get("mountpoints") or []) else KLOG["last"]


def disk_names(name):
    """A disk and its partitions, by the kernel's names."""
    return [name] + sorted(os.path.basename(p) for p in listed(f"/sys/block/{name}") if os.path.basename(p).startswith(name))


def read_anew(path):
    """The partitions of a disk that was changed for another: the kernel keeps the old ones while one of
    them is open. Waits until udev has read the names of the new ones: before that, lsblk gives the old ones."""
    run(["blockdev", "--rereadpt", path], timeout=20)
    run(["udevadm", "settle", "--timeout=10"], timeout=15)


def close_swapped():
    """At the start: a card that was changed while the helper was down. The mount of the old one is
    still there and looks like the new one's: closed, with the maps on it. (What was opened by a helper
    that kept no count, and what is shown by bindfs, is not for here: see `cleanup_shown`.)"""
    for name, kept in saved_plugs().items():
        now, was = disk_seq(name), str(kept.get("seq") or "0")
        if "0" in (now, was) or now == was:
            continue
        log(f"another drive, or plugged in anew, while the helper was down: {name}")
        maps, sources, ours = dm_maps(), set(), []
        for n in disk_names(name):
            above = maps_above("/dev/" + n, maps)
            ours += [m for m in above if m not in ours]
            sources |= {"/dev/" + n} | {"/dev/mapper/" + m for m in above}
        sources |= {m["source"] for m in our_mounts().values()        # also of a partition that is gone
                    if re.fullmatch(rf"/dev/{re.escape(name)}p?\d*", m.get("source") or "")}
        for mp in mounted_from(sources):
            if mp.startswith(CONF["root"] + "/"):
                let_go({"path": mp}, {mp})
        for m in reversed(ours):
            drop_map(m)
        read_anew("/dev/" + name)


def swapped(rec):
    """Whether the disk of this part was changed since the last look."""
    was, now = STATE["disks"].get(rec.get("disk"), {}), disk_seq((rec.get("disk") or "").split("-", 1)[0])
    return bool(not was.get("rom") and was.get("seq") and now != "0" and str(was["seq"]) != now)


def plugged_anew(devs):
    """Drives that were unplugged and plugged in again, that reset themselves, or that were changed for
    another in the same dock or card reader between two looks: the kernel counts them (`diskseq`). All
    that was known of the old one goes. The kernel keeps the partitions of the old card while one of them
    is open: they are read again now, and the disk is judged at the next look, when udev knows it."""
    for d in list(devs):
        did = disk_id(d)
        old = STATE["disks"].get(did)
        now = disc_seq(d) if old and d.get("tran") == "usb" and not old.get("rom") else None
        if now and old.get("seq") and now != old["seq"]:
            log(f"plugged in anew, or another drive: {did}")
            disc_changed(did, our_mounts())
            del STATE["disks"][did]
            if os.path.exists(d["path"]):
                read_anew(d["path"])
                devs.remove(d)


def read_disc(dev):
    """What is in the drive: {"none": True}, or as `blkid`, with "audio" and "blank"."""
    fd = os.open(dev, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
    try:
        for _ in range(60):
            status = fcntl.ioctl(fd, 0x5326, 0x7FFFFFFF)       # CDROM_DRIVE_STATUS
            if status in (1, 2):                               # no disc, tray open
                return {"none": True}
            if status != 3:                                    # 3: not ready yet
                break
            time.sleep(1)
        else:
            return {"slow": True}
        try:
            kind = fcntl.ioctl(fd, 0x5327, 0)                  # CDROM_DISC_STATUS
        except OSError:
            kind = 0
        number = os.fstat(fd).st_rdev
    finally:
        os.close(fd)
    told = blkid(dev)
    if not told["fstype"]:
        told["audio"] = kind == 100
        try:
            with open(f"/run/udev/data/b{os.major(number)}:{os.minor(number)}") as f:
                told["blank"] = "E:ID_CDROM_MEDIA_STATE=blank" in f.read().splitlines()
        except OSError:
            pass
    return told


def known_disc(p, rec):
    rec["disc"] = True
    told = rec.get("told")
    if told is None:
        told = ask(rec, lambda: read_disc(p["path"]))
        if told is None:
            return waiting(rec, "Reading the disc.")
        rec["told"] = told = told or {"slow": True}
    if told.get("none"):
        rec.update(state="no-disc", message="No disc in the drive.")
        return None
    p = dict(p, **{k: told.get(k) for k in ("fstype", "uuid", "label")})
    rec.update(uuid=p["uuid"] or "", label=p["label"] or "", fstype=p["fstype"] or "", size=p.get("size"), message="")
    return p


def open_disc(rec):
    def work():
        mine = dict(rec, layers=[], job=None)
        done = do_mount(mine, rw=False)
        if not done[0] and mine["fstype"] == "udf":            # many discs have both
            mine["fstype"] = "iso9660"
            done = do_mount(mine, rw=False)
        return mine, done

    def undo(value):
        if value[1][0]:
            let_go(dict(value[0], path=value[1][2]), our_mounts())
    got = ask(rec, work, undo)
    if got is None:
        return waiting(rec, "Reading the disc.")
    mine, (ok, state, info) = got or (rec, (False, "error", SLOW))
    rec.update(layers=mine["layers"], incomplete=ok and mine["incomplete"], state=state,
               path=info if ok else None, message="" if ok else info)
    if ok:
        rec["fstype"] = mine["fstype"]
    log(f"disc {rec['id']} '{rec['label']}': {state} {info}")


def close_all():
    """--close-all, for the undo scripts, while the helper is stopped: close all that a helper opened,
    the mounts, then what lies below them, so that a helper from before, which knows none of it, finds the
    drives as if just plugged in. Changes nothing while a drive is in use. (exit code, words for a person):
    0 all closed, 3 something is in use."""
    shown = sorted(our_mounts(), key=lambda mp: -mp.count("/"))
    users = {}
    for mp in shown:
        rc, out, err = run(["fuser", "-vm", mp], timeout=15)
        users[mp] = [NO_ANSWER] if rc == 124 else sorted(n for n in fuser_names(out + err) if n != "kernel")
    if any(users.values()):
        return 3, "In use: " + "; ".join(f"{os.path.basename(mp)} ({', '.join(u)})" for mp, u in users.items() if u)
    for mp in shown:
        rc, _, err = run(["umount", mp], timeout=240)    # (files being saved to it are saved first)
        if rc != 0:
            return 3, f"In use: {os.path.basename(mp)} ({clean(err.strip())[:150]})"
        try:
            os.rmdir(mp)
        except OSError:
            pass
    clear_show_place()
    for raw in sorted(raw_mounts()):
        for close in (close_shown, close_raw):
            ok, who = close(raw, False)
            if not ok:
                return 3, f"In use: {raw} ({', '.join(who)})"
    # What lies below can lie on each other in any order: always one that nothing lies on.
    stuck = 0
    while stuck < 25:
        every, free = opened_below()
        if not every:
            return 0, "Every drive is closed."
        for kind, name in free:
            CLOSERS[kind](name, False)
        if opened_below()[0] != every:
            stuck = 0
        else:
            stuck += 1
            time.sleep(0.2)                        # the system's rules may still look at one
    return 3, "Still in use: " + ", ".join(name for _, name in every)


def opened_below():
    """Every map, lock and array of ours as [(kind, name), ...], and those that nothing lies on."""
    every, free = [], []
    for n in sorted(os.path.basename(p) for p in listed(SYS_BLOCK)):
        try:
            with open(f"{SYS_BLOCK}/{n}/dm/name") as f:
                name = f.read().strip()
            with open(f"{SYS_BLOCK}/{n}/dm/uuid") as f:
                kind = "lock" if is_lock({"uuid": f.read().strip()}) else "guard" if name.startswith(GUARD) else "map"
        except OSError:
            name, kind = n, "array"
        if name.startswith(ARRAYS if kind == "array" else MINE):
            every.append((kind, name))
            if not listed(f"{SYS_BLOCK}/{n}/holders"):
                free.append((kind, name))
    return every, free


def eject_disc(d, recs):
    """All is closed: open the tray. The drive itself stays, for the next disc."""
    def tray():
        try:
            fd = os.open(d["dev"], os.O_RDONLY | os.O_NONBLOCK | os.O_EXCL | os.O_CLOEXEC)
        except OSError as e:
            return "busy" if e.errno == errno.EBUSY else "shut"
        try:
            for number in (0x5329, 0x5309):                    # CDROM_LOCKDOOR (off), CDROMEJECT
                try:
                    fcntl.ioctl(fd, number, 0)
                except OSError:
                    if number == 0x5309:
                        return "shut"
            return "open"
        finally:
            os.close(fd)
    got = within(20, tray)
    if got == "busy":
        return {"ok": False, "error": "in-use-by-server", "message": "Something on the server still holds this drive."}
    empty = any(r["state"] == "no-disc" for r in recs)
    message = (("There was no disc in it. The tray is open." if empty else "Take the disc out.") if got == "open" else
               "There is no disc in the drive." if empty else
               "Closed. Press the button on the drive to take the disc out.")
    for r in recs:
        r.update(state="ejected", message=message)
    log(f"ejected the disc in {d['id']}: tray {got}")
    return {"ok": True, "safe": True, "message": message}


# ---- read-only for true: ntfs3 writes to a drive that was not closed properly though it is mounted
# read-only and its device is set read-only (the kernel only warns). So the helper puts a device map
# in front that fails every write (dm-flakey, always "down", with error_writes) and passes reads on.
# Only for a drive that does not say it was closed properly; a clean one opens as it always did. The
# same for a volume in a lock or a set: its own map being read-only does not stop a write either.
GUARDED = {"ntfs"}
GUARD = MINE + "ro-"

# How dmsetup makes and removes the helper's own maps: udev stays out of them, and dmsetup itself puts
# the place in /dev/mapper there and takes it away, before it ends. Without --verifyudev it leaves the
# place to udev, which was told not to make it: the map is there but cannot be opened.
OWN_MAP = ["--verifyudev", "--noudevrules", "--noudevsync"]


def kname(dev):
    """The kernel's name of a device: "dm-3" for /dev/mapper/x."""
    try:
        number = os.stat(dev).st_rdev
        return os.path.basename(os.path.realpath(f"/sys/dev/block/{os.major(number)}:{os.minor(number)}"))
    except OSError:
        return os.path.basename(dev)


def map_there(name):
    for n in os.listdir("/sys/block"):
        try:
            with open(f"/sys/block/{n}/dm/name") as f:
                if f.read().strip() == name:
                    return True
        except OSError:
            pass
    return False


def guard(rec):
    """The device to open in place of the drive's own; the drive's own when it cannot be made
    (a plain drive is then opened without it, a volume of a set is not: `open_at`)."""
    dev = rec["dev"]
    try:
        with open(f"/sys/class/block/{kname(dev)}/size") as f:
            size = int(f.read())
    except (OSError, ValueError):
        return dev                                 # no such device: mount says so
    base, err = GUARD + re.sub(r"[^A-Za-z0-9]", "-", os.path.basename(dev))[:80], ""
    for n in range(1, 20):                         # a pulled drive's map may still be in use
        name = base if n == 1 else f"{base}-{n}"
        if map_there(name):
            continue
        rc, _, err = run(["dmsetup", "create", name, "--readonly", *OWN_MAP, "--table",
                          f"0 {size} flakey {dev} 0 0 1 1 error_writes"], timeout=20)
        if rc == 0:
            add_layer(rec, "guard", name)
            return "/dev/mapper/" + name
        break
    log(f"its write guard could not be made: {rec['id']} {err.strip()[:200]}")
    return dev


def guarded_at(rec, mounts):
    """Where a part is open through its guard. lsblk tells it of a partition, but not of a volume in
    a lock or a set: the mount is the guard's, not the volume's own."""
    if rec["fstype"] in GUARDED:
        for at, m in mounts.items():
            name = os.path.basename(m.get("source") or "")
            if name.startswith(GUARD) and dm_maps().get(name, {}).get("on") == [kname(rec["dev"])]:
                return at
    return None


def close_guard(name, gone):
    """`gone`: a map still in use goes by itself when the last user is done."""
    if not map_there(name):
        return True, []
    rc, _, err = run(["dmsetup", "remove", *OWN_MAP, "--deferred" if gone else "--retry", name], timeout=20)
    if rc != 0:
        return False, [clean(err.strip())[:100]]
    try:
        os.unlink("/dev/mapper/" + name)           # nobody else takes it away: it was made without udev
    except OSError:
        pass
    return True, []


CLOSERS["shown"] = close_shown
CLOSERS["raw"] = close_raw


def gone_words(rec):
    """How to close the target of a drive that went. Shown through bindfs, -f first cuts the
    program off: whoever waits for it gets an error at once, also when it cannot be ended."""
    return ["-f", "-l"] if "shown" in dict(rec.get("layers") or []) else ["-l"]


NO_ANSWER = "unknown (the drive does not answer)"


def users_of(rec):
    """`busy_users` of an open drive. Shown through bindfs, no answer in time is not "nobody"; and
    `fuser` finds nobody on what a program shows, so /proc is read here for that."""
    if "shown" not in dict(rec.get("layers") or []):
        return busy_users(rec["path"])
    rc, out, err = run(["fuser", "-vm", rec["path"]], timeout=15)
    if rc == 124:
        return [NO_ANSWER]
    return sorted({n for n in fuser_names(out + err) if n != "kernel"} | users_in_proc(rec["path"]))


def mounts_of(pid):
    """[(id, "major:minor", place)] of the mounts a program sees."""
    try:
        with open(f"/proc/{pid}/mountinfo", errors="surrogateescape") as f:
            rows = [line.split() for line in f]
    except OSError:
        return []
    return [(r[0], r[2], unescape(r[4])) for r in rows if len(r) > 5]


def users_in_proc(target):
    """The programs with something of this mount open, mapped or as their folder, also in the container.
    Only /proc is read: no question goes to the drive, which may not answer."""
    devs = {dev for _, dev, place in mounts_of("self") if place == target}
    names = set()
    for pid in [n for n in os.listdir("/proc") if n.isdigit()] if devs else []:
        there = [(i, place) for i, dev, place in mounts_of(pid) if dev in devs]
        if there and uses(pid, {i for i, _ in there}, [place for _, place in there], devs):
            names.add(clean(read_word("/proc", pid, "comm")) or "a program")
    return names


def uses(pid, ids, places, devs):
    for word in ("cwd", "root"):
        try:
            at = os.readlink(f"/proc/{pid}/{word}")
        except OSError:
            continue
        if any(at == p or at.startswith(p + "/") for p in places):
            return True
    for info in listed(f"/proc/{pid}/fdinfo"):
        if any(line.split()[1:] and line.split()[1] in ids for line in read_word(info).splitlines() if line.startswith("mnt_id:")):
            return True
    try:
        with open(f"/proc/{pid}/maps", errors="surrogateescape") as f:
            maps = {line.split()[3] for line in f if len(line.split()) > 5}
    except OSError:
        return False
    return any("%02x:%02x" % tuple(map(int, d.split(":"))) in maps for d in devs)


def close_target(rec):
    """`do_umount` of an open drive. Shown through bindfs nothing was ever written, so there is
    nothing to save first (that would ask the drive), and it does not wait long."""
    if "shown" not in dict(rec.get("layers") or []):
        return do_umount(rec["path"])
    rc, _, err = run(["umount", rec["path"]], timeout=30)
    if rc != 0:
        return False, [NO_ANSWER] if rc == 124 else users_of(rec) or [clean(err.strip())]
    try:
        os.rmdir(rec["path"])
    except OSError:
        pass
    return True, []


def drop_shown(raw, mounts):
    """Close all there is of a raw place without waiting for the drive, and forget it in `mounts`.
    Gives whether the raw place is closed."""
    for at in shown_from(mounts, raw):
        run(["umount", "-f", "-l", at], timeout=30)
        try:
            os.rmdir(at)
        except OSError:
            pass
        mounts.pop(at)
    close_shown(raw, True)
    close_raw(raw, True)
    return raw not in raw_mounts()


SHOW_STOPPED = "The server stopped showing this drive. Unplug it and plug it in again."


def of_another(rec, raw):
    """Whether a raw place that is not this part's own belongs to another part: a drive of the
    same set. One of a disk that is here counts too: its part may not have been looked at yet."""
    for r in STATE["parts"].values():
        if r is not rec and (("raw", raw) in (r.get("layers") or []) or raw_name(r) == raw):
            return True
    seq = os.path.basename(raw).split("-", 1)[0]
    return seq != "0" and seq in (disks_here() or ())


def put_right(rec, p, mounts):
    """At each look, before anything else: what is left half open is closed, so that the drive is
    opened again as if new. (The helper stopped between two steps; the program that shows the
    drive stopped; what is mounted is of a drive that went.) Gives the places the device `p` of
    lsblk, and what is inside it, is mounted at after that, without raw places of other parts."""
    mps = [m for n in walk(p) for m in (n.get("mountpoints") or []) if m]
    if rec["fstype"] in CONTAINERS:                # what is open inside it is another part's
        return mps
    raws = [m for m in (p.get("mountpoints") or []) if m and m.startswith(RAW + "/")]
    mine, own = dict(rec.get("layers") or []).get("raw"), raw_name(rec)

    def anothers(raw):
        """Only the drives of one Btrfs share a mount. Any other raw place this device is mounted
        at is its own, under an older name (a volume is named by the first drive of its set)."""
        return raw != own and bool(rec.get("btrfs")) and of_another(rec, raw)
    if mine and rec["state"] in MOUNTED:
        if rec["path"] not in mounts:              # closed by someone else: the rest goes too
            close_layers(rec)
        elif show_programs(mine):
            if rec.get("stopped") and time.monotonic() - rec["stopped_at"] > SHOWS_WELL:
                rec["stopped"] = 0
            return mps
        else:
            rec.update(stopped=rec.get("stopped", 0) + 1, stopped_at=time.monotonic())
            log(f"the program that shows {rec['id']} stopped ({rec['stopped']})")
            closed = drop_shown(mine, mounts)
            rec.update(path=None, state="new", message="")
            if closed:
                rec["layers"] = [x for x in rec["layers"] if x[1] != mine]
            if not closed or rec["stopped"] > SHOW_AGAIN:
                rec.update(state="error", message=SHOW_STOPPED)     # (layers kept: closed when it is unplugged)
    elif rec["state"] == "new":
        if raws and rec["fstype"] == "btrfs":
            btrfs_look(rec)
        for raw in sorted({*raws, own} & raw_mounts()):
            if anothers(raw):
                continue
            if raw != own or len(shown_from(mounts, raw)) != 1 or not show_programs(raw):
                log(f"half open, closed: {rec['id']}")
                if not drop_shown(raw, mounts):
                    add_layer(rec, "raw", raw)
                    rec.update(state="error", message=SHOW_STOPPED)
    left = raw_mounts()
    return [m for m in mps if m not in raws or (m in left and not anothers(m))]


def take_over_set(recs, mounts):
    """After a restart of the helper, for a set of several drives that is opened by one of them:
    (that one's part, where it is shown), with what is behind it noted; None when it is not open.
    The kernel may name any drive of the set as the one mounted, so each is asked for its own
    raw place first; then, for a set opened without bindfs, by the device."""
    for rec in recs:
        at = shown_at(rec, [], mounts)
        if at:
            return rec, at
    for rec in recs:
        for at, m in mounts.items():
            if m.get("source") == rec["dev"]:
                return rec, at
    return None


def shown_at(rec, mps, mounts):
    """After a restart of the helper: where in the shared folder this partition is shown, given
    where its device is mounted; None when it is not (or not only) ours."""
    raw = raw_name(rec)
    if set(mps) <= {raw} and raw in raw_mounts():
        at = shown_from(mounts, raw)
        if len(at) == 1 and show_programs(raw):
            add_layer(rec, "raw", raw)
            add_layer(rec, "shown", raw)
            return at[0]
        return None
    return mps[0] if mps and all(m in mounts for m in mps) else None


def behind(rec, at):
    """Where the drive's own file system is mounted: the raw place, or `at` itself."""
    return dict(rec.get("layers") or []).get("raw", at)


def disks_here():
    try:
        return {disk_seq(n) for n in os.listdir("/sys/block")}
    except OSError:
        return None


def cleanup_shown():
    """At the helper's start: what is left of drives that went while it was down. (What is half
    open of a drive that is here, `put_right` closes.)"""
    clear_show_place()
    mounts, raws, here = our_mounts(), raw_mounts(), disks_here()
    named = {m["source"] for m in mounts.values() if (m.get("source") or "").startswith(RAW + "/")}
    for raw in sorted(raws | named):
        seq = os.path.basename(raw).split("-", 1)[0]
        if raw not in raws or (here is not None and seq != "0" and seq not in here):
            drop_shown(raw, mounts)
            log(f"cleaned up {raw} (drive gone, or half open)")
    try:
        for n in os.listdir(RAW):                  # an empty folder of a step not finished
            if os.path.join(RAW, n) not in raw_mounts():
                os.rmdir(os.path.join(RAW, n))
    except OSError:
        pass


# ==== 5: readers ====
# ReiserFS: Linux took its driver out (6.13), so the server's kernel cannot open it. GRUB's reader
# can, but not well enough: after 32,767 opened files its program writes past the end of its own
# list, it follows links by itself (a link to a folder above has no end), and it passes the
# journal by. So this is a small reader of its own: read-only, in a process of its own, shown
# through the kernel's FUSE. That process gives up root and most memory before it reads the first
# byte; the helper itself never reads the drive's tree. A drive made to do harm can at most give wrong files.

class Damaged(Exception):
    """The drive's own notes do not fit; the file or folder cannot be read (EIO), never guessed."""


class ReiserFS:
    """Reads one ReiserFS (3.5 and 3.6). A file or folder is known by its two numbers (dir, id)."""
    MAGIC = (b"ReIsErFs", b"ReIsEr2Fs", b"ReIsEr3Fs")
    ROOT = (1, 2)
    HIDDEN = b".reiserfs_priv"               # Linux keeps extra notes there and never shows it
    STAT, INDIRECT, DIRECT, ENTRIES, OTHER = 0, 1, 2, 3, 15
    OLD_TYPES = {0: STAT, 0xFFFFFFFE: INDIRECT, 0xFFFFFFFF: DIRECT, 500: ENTRIES}
    KEEP = 300000                            # names kept in memory (about 80 MB), but the last two folders always

    def __init__(self, fd):
        self.fd, self.moved = fd, {}
        self.forget()
        sb = None
        for at in (65536, 8192):             # 8192: the oldest ones
            head = os.pread(fd, 204, at)
            if len(head) == 204 and head[52:62].rstrip(b"\0") in self.MAGIC:
                sb = head
                break
        if not sb:
            raise Damaged("not a ReiserFS drive")
        self.size = struct.unpack_from("<H", sb, 44)[0]
        self.blocks = struct.unpack_from("<I", sb, 0)[0]
        if self.size not in (512, 1024, 2048, 4096, 8192) or self.blocks < 2:
            raise Damaged("bad block size")
        self.sb_at = at
        self.unclean = struct.unpack_from("<H", sb, 50)[0] != 1
        first, dev, length = struct.unpack_from("<III", sb, 12)
        if dev == 0 and 0 < first and 0 < length <= 1 << 20 and first + length < self.blocks:
            self.replay(first, length)
        elif dev:
            self.unclean = True              # its journal is on another drive
        sb = self.read_block(at // self.size)[at % self.size:][:204]
        self.free, self.root = struct.unpack_from("<II", sb, 4)
        self.height = struct.unpack_from("<H", sb, 68)[0]
        if not 2 <= self.height <= 7 or not 0 < self.root < self.blocks:
            raise Damaged("bad top of the tree")

    def forget(self):
        """Nothing kept in memory but the journal's table; all is read again when it is asked for."""
        self.nodes, self.folders, self.stats, self.kept = {}, {}, {}, 0

    def change(self, first, length, at):
        """The saved change at this place of the journal: (number, blocks, mount number, the blocks it
        belongs to). The last is None when it was not saved whole; None when no change starts here."""
        size = self.size
        desc = os.pread(self.fd, size, (first + at) * size)
        if len(desc) != size or desc[size - 12:size - 4] != b"ReIsErLB":
            return None
        tid, n, mount = struct.unpack_from("<III", desc)
        half = (size - 24) // 4
        if not 0 < n <= min(2 * half, length - 2):
            return None
        commit = os.pread(self.fd, size, (first + (at + n + 1) % length) * size)
        if len(commit) != size or struct.unpack_from("<II", commit) != (tid, n):
            return tid, n, mount, None
        to = struct.unpack_from(f"<{min(n, half)}I", desc, 12)
        if n > half:
            to += struct.unpack_from(f"<{n - half}I", commit, 8)
        return tid, n, mount, to

    def oldest(self, first, length):
        """(number, place, mount number) to start from when the journal's head names no place: the
        oldest change saved whole, and the newest time the drive was opened."""
        found, newest, spoiled, at = None, 0, None, 0
        while at < length:
            got = self.change(first, length, at)
            at += 1
            if not got or (spoiled and got[0] > spoiled) or got[2] < newest:
                continue
            tid, n, mount, to = got
            if to is None:
                spoiled = tid
                continue
            if not found or tid < found[0]:
                found = tid, at - 1
            newest, at = mount, at + n + 1
        return (*found, newest) if found else None

    def replay(self, first, length):
        """What was saved in the journal but not yet put in its place, kept in memory: block ->
        the block of the journal that holds its newer content. Nothing is written. The rules are
        those of Linux 6.12 (journal_read): a change counts when it was saved whole and has the
        mount number of the journal's head."""
        head = os.pread(self.fd, 12, (first + length) * self.size)
        if len(head) != 12:
            return
        last, at, mount = struct.unpack("<III", head)
        start = (last + 1, at, mount) if last and at < length else self.oldest(first, length)
        if not start:
            return
        least, at, mount = start
        seen = 0
        while seen < length:
            got = self.change(first, length, at)
            if not got or got[0] < least or got[2] != mount or got[3] is None:
                break
            tid, n, _, to = got
            for i, block in enumerate(to):
                if block >= self.blocks or first <= block <= first + length:
                    raise Damaged("bad journal")
                self.moved[block] = first + (at + 1 + i) % length
            least, at, seen = tid + 1, (at + n + 2) % length, seen + n + 2
            self.unclean = True

    def read_block(self, n):
        if not 0 < n < self.blocks and n != self.sb_at // self.size:
            raise Damaged("a block outside the drive")
        data = os.pread(self.fd, self.size, self.moved.get(n, n) * self.size)
        if len(data) != self.size:
            raise OSError(errno.EIO, "short read")
        return data

    @classmethod
    def key(cls, data, at, old=None):
        """(dir, id, offset, type): the order of the tree."""
        a, b, low, high = struct.unpack_from("<IIII", data, at)
        kind = high >> 28
        if old is None:
            old = kind not in (cls.INDIRECT, cls.DIRECT, cls.ENTRIES)
        if old:
            return a, b, low, cls.OLD_TYPES.get(high, cls.OTHER)
        return a, b, low | (high & 0x0FFFFFFF) << 32, kind

    def node(self, n, level):
        """A block of the tree: [keys, children] or [keys, items]; an item is (kind, version, count, bytes)."""
        got = self.nodes.get(n)
        if got and got[0] == level:
            return got[1:]
        data = self.read_block(n)
        is_level, count, _ = struct.unpack_from("<HHH", data)
        if is_level != level:
            raise Damaged("a block of the wrong level")
        if level > 1:
            if not 0 < count <= (self.size - 32) // 24:
                raise Damaged("bad count of keys")
            keys = [self.key(data, 24 + 16 * i) for i in range(count)]
            below = [struct.unpack_from("<I", data, 24 + 16 * count + 8 * i)[0] for i in range(count + 1)]
        else:
            if not 0 < count <= (self.size - 24) // 24:
                raise Damaged("bad count of items")
            keys, below = [], []
            for i in range(count):
                at = 24 + 24 * i
                entries, length, place, version = struct.unpack_from("<HHHH", data, at + 16)
                version &= 0x7FFF
                key = self.key(data, at, version == 0)
                if version > 1 or place < 24 + 24 * count or place + length > self.size:
                    raise Damaged("bad item")
                keys.append(key)
                below.append((key[3], version, entries, data[place:place + length]))
        if any(x >= y for x, y in zip(keys, keys[1:])):
            raise Damaged("keys out of order")
        if len(self.nodes) >= 2048:
            self.nodes.clear()
        self.nodes[n] = (level, keys, below)
        return keys, below

    def find(self, key):
        """The leaf where this key belongs: (keys, items, number of the last item not after it or
        -1, the first key of the next leaf or None). Each block must hold only keys between those
        its place in the tree gives it: so no block can stand in two places, and every walk ends."""
        n, low, after = self.root, None, None
        for level in range(self.height - 1, 0, -1):
            keys, below = self.node(n, level)
            if (low and keys[0][:3] < low[:3]) or (after and keys[-1][:3] >= after[:3]):
                raise Damaged("a block in the wrong place of the tree")
            if level > 1:
                i = bisect.bisect_right(keys, key)
                low, after = keys[i - 1] if i else low, keys[i] if i < len(keys) else after
                n = below[i]
        items = below
        return keys, items, bisect.bisect_right(keys, key) - 1, after

    def items(self, who, start=0):
        """The items of one file or folder in order, from the one that holds offset `start`."""
        key = (*who, start, 16)
        keys, items, i, after = self.find(key)
        i = max(i, 0)
        while True:
            for j in range(i, len(keys)):
                if keys[j][:2] > who:
                    return
                if keys[j][:2] == who:
                    yield keys[j], items[j]
            if after is None or after[:2] > who:
                return
            if after <= key:
                raise Damaged("the tree goes in a circle")
            key, i = after, 0
            keys, items, _, after = self.find(key)

    def stat(self, who):
        """mode, links, size, uid, gid, atime, mtime, ctime, device"""
        got = self.stats.get(who)
        if got:
            return got
        keys, items, i, _ = self.find((*who, 0, self.STAT))
        if i < 0 or keys[i] != (*who, 0, self.STAT):
            raise Damaged("no such file")
        _, version, _, d = items[i]
        if version == 1 and len(d) == 44:
            mode, _, links, size, uid, gid, a, m, c, _, dev = struct.unpack("<HHIQIIIIIII", d)
        elif version == 0 and len(d) == 32:
            mode, links, uid, gid, size, a, m, c, dev, _ = struct.unpack("<HHHHIIIIII", d)
        else:
            raise Damaged("bad file note")
        if size >= 1 << 60:
            raise Damaged("bad size")
        got = (mode, links, size, uid, gid, a, m, c, dev)
        if len(self.stats) >= 50000:
            self.stats.clear()
        self.stats[who] = got
        return got

    def folder(self, who):
        """name -> (dir, id) of all that is in a folder."""
        return self.listed(who)[0]

    def listed(self, who):
        """[name -> (dir, id), the same as a list or None], kept: the folders used last stay longest."""
        got = self.folders.pop(who, None)
        if got is None:
            if not stat.S_ISDIR(self.stat(who)[0]):
                raise NotADirectoryError(errno.ENOTDIR, "not a folder")
            got = [self.read_folder(who), None]
            self.kept += len(got[0]) + 8
        self.folders[who] = got
        while self.kept > self.KEEP and len(self.folders) > 2:
            self.kept -= len(self.folders.pop(next(iter(self.folders)))[0]) + 8
        return got

    def read_folder(self, who):
        out = {}
        for (_, _, _, kind), (_, _, count, d) in self.items(who):
            if kind == self.STAT:
                continue
            if kind != self.ENTRIES or 16 * count > len(d):
                raise Damaged("bad folder")
            end = len(d)
            for i in range(count):
                _, a, b, place, state = struct.unpack_from("<IIIHH", d, 16 * i)
                if not 16 * count <= place < end:
                    raise Damaged("bad name in a folder")
                name, end = d[place:end].split(b"\0", 1)[0], place
                if not state & 4 or name in (b".", b".."):
                    continue
                if not name or b"/" in name or len(name) > 255:
                    raise Damaged("bad name in a folder")
                if who != self.ROOT or name != self.HIDDEN:
                    out[name] = (a, b)
        return out

    def names(self, who):
        """The same as `folder`, with a fixed order, for one part of a long list at a time."""
        got = self.listed(who)
        if got[1] is None:
            got[1] = list(got[0].items())
        return got[1]

    def read(self, who, offset, length):
        size = self.stat(who)[2]
        length = max(0, min(length, size - offset))
        if not length:
            return b""
        out, end = bytearray(length), offset + length      # what no item covers is a hole: zeros
        runs = []                                          # [block on the drive, blocks, place in the file]
        for (_, _, at, kind), (_, _, _, d) in self.items(who, offset + 1):
            at -= 1
            if at >= end and kind != self.STAT:
                break
            if kind == self.DIRECT:
                a, b = max(at, offset), min(at + len(d), end)
                if a < b:
                    out[a - offset:b - offset] = d[a - at:b - at]
            elif kind == self.INDIRECT:
                n = len(d) // 4
                for i in range(max(0, (offset - at) // self.size), min(n, -(-(end - at) // self.size))):
                    block = struct.unpack_from("<I", d, 4 * i)[0]
                    if not block:
                        continue
                    if block >= self.blocks:
                        raise Damaged("a block outside the drive")
                    block, place = self.moved.get(block, block), at + i * self.size
                    if runs and runs[-1][0] + runs[-1][1] == block and runs[-1][2] + runs[-1][1] * self.size == place:
                        runs[-1][1] += 1
                    else:
                        runs.append([block, 1, place])
            elif kind != self.STAT:
                raise Damaged("bad file")
        for block, n, place in runs:
            a, b = max(place, offset), min(place + n * self.size, end)
            data = os.pread(self.fd, b - a, block * self.size + a - place)
            if len(data) != b - a:
                raise OSError(errno.EIO, "short read")
            out[a - offset:b - offset] = data
        return bytes(out)


def fuse_answer(fs, own, op, node, body):
    """One question of the kernel (linux/fuse.h, protocol 7.31) -> the answer's bytes. Raises OSError.
    A file's number for the kernel is its two numbers in one; the top folder is 1."""
    who = fs.ROOT if node == 1 else (node >> 32, node & 0xFFFFFFFF)

    def number(w):
        return 1 if w == fs.ROOT else w[0] << 32 | w[1]

    def attributes(w):
        mode, links, size, _, _, a, m, c, dev = fs.stat(w)
        kind = stat.S_IFMT(mode)
        # every file is TidyDrive's, as with NTFS and FAT
        mode = kind | (0o700 if kind == stat.S_IFDIR else 0o600)
        if kind not in (stat.S_IFBLK, stat.S_IFCHR):
            dev = 0
        return struct.pack("<QQQQQQIIIIIIIIII", number(w), size, -(-size // 512), a, m, c, 0, 0, 0,
                           mode, links, *own, dev & 0xFFFFFFFF, fs.size, 0)

    def entry(w):
        return struct.pack("<QQQQII", number(w), 0, 3600, 3600, 0, 0) + attributes(w)

    if op == 1:                                                      # LOOKUP
        w = fs.folder(who).get(body.split(b"\0", 1)[0])
        if w is None:
            raise FileNotFoundError(errno.ENOENT, "no such file")
        return entry(w)
    if op == 3:                                                      # GETATTR
        return struct.pack("<QII", 3600, 0, 0) + attributes(who)
    if op == 5:                                                      # READLINK
        if not stat.S_ISLNK(fs.stat(who)[0]):
            raise OSError(errno.EINVAL, "not a link")
        return fs.read(who, 0, 4095).split(b"\0", 1)[0]
    if op == 15:                                                     # READ
        if not stat.S_ISREG(fs.stat(who)[0]):
            raise OSError(errno.EINVAL, "not a file")
        _, offset, size = struct.unpack_from("<QQI", body)
        return fs.read(who, offset, min(size, 1 << 20))
    if op in (28, 44):                                               # READDIR, READDIRPLUS
        _, offset, size = struct.unpack_from("<QQI", body)
        out, names = bytearray(), fs.names(who)
        for i in range(offset, len(names)):
            name, w = names[i]
            try:
                mode, head = fs.stat(w)[0], entry(w) if op == 44 else b""
            except (Damaged, OSError):       # shown, and an error when it is looked at
                mode, head = 0, bytes(128) if op == 44 else b""
            one = head + struct.pack("<QQII", number(w), i + 1, len(name), mode >> 12) + name
            one += bytes(-len(one) % 8)
            if len(out) + len(one) > size:
                break
            out += one
        return bytes(out)
    if op == 17:                                                     # STATFS
        free = min(fs.free, fs.blocks)
        return struct.pack("<QQQQQIIII24x", fs.blocks, free, free, 0, 0, fs.size, 255, fs.size, 0)
    if op == 25:                                                     # FLUSH
        return b""
    raise OSError(errno.ENOSYS, "not here")   # OPEN and OPENDIR too: the kernel then needs none


def fuse_serve(fuse, fs, own):
    """Answers the kernel until the drive is closed (unmounted)."""
    while True:
        try:
            q = os.read(fuse, 1 << 17)
        except OSError as e:
            if e.errno in (errno.ENOENT, errno.EINTR, errno.EAGAIN):
                continue
            return                                                   # ENODEV: closed
        if len(q) < 40:
            return
        _, op, unique, node = struct.unpack_from("<IIQQ", q)
        if op in (2, 36, 42):                                        # FORGET, INTERRUPT: no answer
            continue
        error, out = 0, b""
        if op == 26:                                                 # INIT
            major, minor, ahead, flags = struct.unpack_from("<IIII", q, 40)
            want = 1 | 1 << 13 | 1 << 14 | 1 << 17 | 1 << 18 | 1 << 22 | 1 << 23 | 1 << 24
            out = struct.pack("<IIIIHHIIHHI28x", 7, min(minor, 31), ahead, flags & want, 12, 9, 4096, 10 ** 9, 256, 0, 0)
        else:
            try:
                try:
                    out = fuse_answer(fs, own, op, node, q[40:])
                except MemoryError:
                    fs.forget()
                    out = fuse_answer(fs, own, op, node, q[40:])
            except (Damaged, struct.error, IndexError, ValueError, MemoryError, RecursionError):
                error = errno.EIO
            except OSError as e:
                error = e.errno or errno.EIO
        for answer in (struct.pack("<IiQ", 16 + len(out), -error, unique) + out, struct.pack("<IiQ", 16, -errno.EIO, unique)):
            try:
                os.write(fuse, answer)
                break
            except OSError as e:
                if e.errno == errno.ENODEV:                          # closed
                    return
                if e.errno != errno.EINVAL:                          # ENOENT: the asker gave up
                    break                                            # EINVAL: refused, so an error in its place


def reiserfs_child(fd, fuse, said, go, own):
    """The reader: gives up root, then reads the drive, says whether it can, and shows it once it is
    mounted. It holds the drive (read-only), /dev/fuse and two pipes, nothing else."""
    null = os.open("/dev/null", os.O_RDWR)
    for n in range(3):
        os.dup2(null, n)
    os.setsid()
    os.chdir("/")
    with open("/proc/self/comm", "w") as f:
        f.write(READER)
    signal.alarm(60)                                                 # the start only
    resource.setrlimit(resource.RLIMIT_AS, (1 << 30, 1 << 30))
    os.setgroups([])
    os.setresgid(65534, 65534, 65534)
    os.setresuid(65534, 65534, 65534)
    try:
        fs = ReiserFS(fd)
        fs.folder(fs.ROOT)
    except (Damaged, OSError, struct.error, IndexError, ValueError, MemoryError) as e:
        os.write(said, b"no: " + (str(e) or type(e).__name__).encode()[:200])
        return
    os.write(said, b"unclean" if fs.unclean else b"clean")
    os.close(said)
    if os.read(go, 1):                                               # nothing: it was not mounted
        os.close(go)
        signal.alarm(0)
        fuse_serve(fuse, fs, own)


def read_reiserfs(dev, target, source, uid, gid):
    """`--read-reiserfs`, started by `open_reiserfs`: shows a ReiserFS drive at `target`. This process
    keeps root, never looks at the drive's content, and ends once it has mounted; its child reads."""
    fd = os.open(dev, os.O_RDONLY | os.O_CLOEXEC)
    fuse = os.open("/dev/fuse", os.O_RDWR | os.O_CLOEXEC)
    heard, said = os.pipe()
    go, start = os.pipe()
    if not os.fork():
        try:
            os.close(heard)
            os.close(start)
            reiserfs_child(fd, fuse, said, go, (uid, gid))
        finally:
            os._exit(0)
    os.close(said)
    os.close(go)
    if not select.select([heard], [], [], 40)[0]:
        sys.exit(124)                                                # as a command that timed out
    answer = os.read(heard, 300)
    if answer not in (b"clean", b"unclean"):
        raise Damaged(answer.decode(errors="replace") or "the reader stopped")
    if answer == b"unclean":                                         # for `may_be_incomplete`, after a restart too
        source = source.replace("@", UNCLEAN, 1)
    libc = ctypes.CDLL(None, use_errno=True)
    # MS_RDONLY|NOSUID|NODEV|NOEXEC|NOSYMFOLLOW|NOATIME; the kernel checks the permissions itself
    if libc.mount(source.encode(), os.fsencode(target), b"fuse." + READER.encode(), ctypes.c_ulong(1 | 2 | 4 | 8 | 256 | 1024),
                  f"fd={fuse},rootmode=40000,user_id=0,group_id=0,allow_other,default_permissions".encode()):
        e = ctypes.get_errno()
        raise OSError(e, os.strerror(e))
    os.write(start, b"1")


def open_reiserfs(rec, opts, target):
    rc, _, err = run([sys.executable, "-I", os.path.abspath(__file__), "--read-reiserfs", rec["dev"], target,
                      program_source(rec), str(CONF["uid"]), str(CONF["gid"])], timeout=60)
    if rc == 124:
        drive_is_silent(rec["disk"])
        return NOT_READ[0], NOT_READ[2]
    if rc:
        log(f"the ReiserFS reader could not open {rec['id']}: {err.strip()[-300:]}")
        return "error", ("TidyDrive could not read the start of this drive. It may be damaged. Plug it into the "
                         "computer it comes from and copy the files off there.")
    return 0, ""


UNCLEAN = "-unclean@"        # in the name of a reader's mount: the drive was not closed properly


# ==== 5: Mac drives, and programs that show a drive ====
# ---- Mac (APFS): one partition is a container of one or more volumes, and the program shows one
# volume at a time. One volume: opened as the partition itself. More: each is a volume inside.
def apfs_source(rec):
    """The name its mount has in the kernel's list; not a plain device path, as lsblk would then
    show the mount of each volume at the partition."""
    return f"{rec['name'] if rec.get('inside') else 'apfs'}@{source_device(rec)}"


def apfs_fusion(rec):
    """Whether it is part of a Fusion drive (one volume over a fast and a slow drive). As `ask_drive`."""
    def look():
        try:
            with open(rec["dev"], "rb") as f:
                head = f.read(4096)
        except (FileNotFoundError, PermissionError):
            return "no"
        return "fusion" if struct.unpack_from("<Q", head, 64)[0] & 0x100 else "no"
    return ask_drive(rec["disk"], (rec["dev"], "fusion"), look)


def apfs_volumes(text):
    """From what `fsapfsinfo` says: [{"name", "uuid", "locked"}]. Names are the drive's own words."""
    out = []
    for line in text.splitlines():
        m = re.match(r"Volume: (\d+) information:$", line)
        if m and int(m.group(1)) == len(out) + 1:
            out.append({"name": "", "uuid": "", "locked": False})
        elif out:
            m = re.match(r"\t(Identifier|Name)\t+: (.*)$", line)
            if m:
                key = "uuid" if m.group(1) == "Identifier" else "name"
                out[-1][key] = out[-1][key] or m.group(2)
            elif line.startswith("\tIs locked"):
                out[-1]["locked"] = True
    return out


APFS_LOCKED = ("This Mac volume is locked with a password. TidyDrive cannot unlock it. Unlock it on a Mac "
               "and copy the files to an exFAT drive.")
# fsapfsmount gives the day a file was made as the day it was changed (libfsapfs has the two the wrong
# way round). The guest test says so when a newer package mends it; then this sentence goes.
OPEN_WORDS = {"apfs": "Mac (APFS) drive: TidyDrive sees the day each file was made, not the day it was last changed. "
                      "Copies in the Archive get that date. The content is copied exactly."}


def open_apfs(rec, opts, target):
    if not shutil.which("fsapfsmount") or not shutil.which("fsapfsinfo"):
        return NOT_HERE, "Mac (APFS) support isn't installed on the server yet."
    number = 1
    if rec.get("inside"):                  # one volume of several; its container was looked at before
        if rec.get("locked"):
            return "locked", APFS_LOCKED
        number = int(rec["name"][4:])
    else:
        fusion = apfs_fusion(rec)
        if fusion is NOT_YET:
            return "new", ""
        if not fusion:
            return NOT_READ[0], NOT_READ[2]
        if fusion == "fusion":
            return "unsupported", ("Part of a Mac Fusion Drive: one volume over two drives. TidyDrive cannot read it. "
                                   "Plug it into its Mac and copy the files to an exFAT drive.")
        rc, out, err = run(["fsapfsinfo", rec["dev"]], timeout=30)
        if rc == 124:
            drive_is_silent(rec["disk"])
            return NOT_READ[0], NOT_READ[2]
        volumes = apfs_volumes(out)
        count = re.search(r"^\tNumber of volumes\t+: (\d{1,9})$", out, re.M)       # comes before any name
        if "\tIs locked (uses hardware encryption)\n" in out:
            return "locked", APFS_LOCKED
        if rc or not count or int(count[1]) != len(volumes):    # never opened as if it held fewer volumes
            log(f"the list of volumes of {rec['id']} is not whole ({len(volumes)} read): {err.strip()[-300:]}")
            holds = f"This Mac drive holds {count[1]} volumes and " if count and int(count[1]) > 1 else ""
            return "error", (holds + "TidyDrive could not read " + ("the list of them." if holds else "this Mac drive's list of its volumes.")
                             + " The drive may be damaged. Plug it into a Mac and copy the files to an exFAT drive.")
        if not volumes:
            return "no-files", "A Mac (APFS) drive with no volumes in it. It holds no files."
        if len(volumes) > 1:
            rec["volumes"] = [{"name": f"apfs{i + 1}", "path": rec["dev"], "fstype": "apfs", "label": v["name"],
                               "uuid": v["uuid"], "size": rec["size"], "locked": v["locked"]}
                              for i, v in enumerate(volumes)]
            return "volumes", ""         # words here would mean that something does not show
        if volumes[0]["locked"]:
            return "locked", APFS_LOCKED
    more = f",default_permissions,ro,nodev,nosuid,noexec,fsname={apfs_source(rec)}"
    rc, _, err = run(["fsapfsmount", "-f", str(number), "-X", opts + more, rec["dev"], target], timeout=60)
    return rc, err


def program_source(rec):
    return apfs_source(rec) if rec["fstype"] == "apfs" else f"{rec['fstype']}@{source_device(rec)}"


def source_device(rec):
    """The device and, after ":", the kernel's count of its plug-in: another drive may get the
    same device name while the helper is down."""
    return f"{rec['dev']}:{disk_seq(rec['disk'].split('-', 1)[0])}"


def shown_by_program(rec, target, mounts):
    """Where this drive is still shown by a program that was started before a restart of the
    helper. (A Mac drive opened by an older helper is known by its place alone.) One that has
    stopped is closed, and the drive then opened anew."""
    names = (program_source(rec), program_source(rec).replace("@", UNCLEAN, 1))
    for at, m in list(mounts.items()):
        if m.get("fstype", "").startswith("fuse") and (m.get("source") in names or (
                m.get("source") in ("fsapfsmount", None) and at == target and rec["fstype"] == "apfs" and not rec.get("inside"))):
            space(at)
            if at not in STOPPED:
                return at
            close_stopped(at)
            del mounts[at]
    return None


def close_stopped(path):
    """Take away the mount of a program that has stopped: it only gives errors."""
    log(f"the program that shows {path} has stopped; closed")
    run(["umount", "-l", path], timeout=30)
    STOPPED.discard(path)
    try:
        os.rmdir(path)
    except OSError:
        pass


DRIVER_PROGRAMS = {"apfs": open_apfs, "reiserfs": open_reiserfs}


# ---- what is on a partition, or a bare drive, that lsblk has no name for
COPY = " Plug it into the computer it comes from and copy the files to an exFAT drive."
# The type written in the drive's list of partitions -> (state, name, words)
PARTTYPES = {
    "e3c9e316-0b5c-4db8-817d-f92df00215ae": ("no-files", "Windows reserved", "Kept free by Windows for itself. It holds no files."),
    "21686148-6449-6e6f-744e-656564454649": ("no-files", "Startup", "Only a program that starts a computer. It holds no files."),
    "83bd6b9d-7f41-11dc-be0b-001560b84f0f": ("no-files", "Startup", "Only a program that starts a computer. It holds no files."),
    "9e1a2d38-c612-4316-aa26-8b49521e5a8b": ("no-files", "Startup", "Only a program that starts a computer. It holds no files."),
    "fe3a2a5d-4f32-41a7-b725-accc3285a309": ("no-files", "Startup", "Only a program that starts a Chromebook. It holds no files."),
    "9d275380-40ad-11db-bf97-000c2911d1b8": ("no-files", "VMware", "Used by a VMware server for its fault reports. It holds no files."),
    "e75caf8f-f680-4cee-afa3-b001e56efc2d": ("unsupported", "Windows Storage Spaces", "Part of Windows Storage Spaces: Windows spreads one drive over several. "
                                             "TidyDrive cannot read it. Plug all drives of the set into a Windows computer and copy the files to an exFAT drive."),
    "5808c8aa-7e8f-42e0-85d2-e1e90434cfb3": ("no-files", "Windows dynamic disk", "Windows' own notes about a dynamic disk. It holds no files."),
    "af9b60a0-1431-4f62-bc68-3311714a69ad": ("unsupported", "Windows dynamic disk", "Part of a Windows dynamic disk. TidyDrive cannot read it. "
                                             "Plug it into a Windows computer and copy the files to an exFAT drive."),
    "53746f72-6167-11aa-aa11-00306543ecac": ("unsupported", "Mac (CoreStorage)", "Mac drive that is locked with FileVault or is part of a Fusion Drive. TidyDrive "
                                             "cannot read it. Plug it into its Mac and copy the files to an exFAT drive."),
    "52414944-0000-11aa-aa11-00306543ecac": ("unsupported", "Mac RAID", "Part of a Mac RAID set of several drives. TidyDrive cannot read it. "
                                             "Plug all drives of the set into a Mac and copy the files to an exFAT drive."),
    "aa31e02a-400f-11db-9590-000c2911d1b8": ("unsupported", "VMware (VMFS)", "Storage of a VMware server. TidyDrive cannot read it. "
                                             "Copy the files off with the VMware server it comes from."),
}
PARTTYPES.update({
    "52414944-5f4f-11aa-aa11-00306543ecac": PARTTYPES["52414944-0000-11aa-aa11-00306543ecac"],
    "0x42": PARTTYPES["af9b60a0-1431-4f62-bc68-3311714a69ad"], "0xfb": PARTTYPES["aa31e02a-400f-11db-9590-000c2911d1b8"],
    "0xfc": PARTTYPES["9d275380-40ad-11db-bf97-000c2911d1b8"],
    "0x84": ("no-files", "Sleep", "Where a computer keeps its memory while it sleeps. It holds no files."),
})
for _t in ("0x5", "0xf", "0x85"):
    PARTTYPES[_t] = ("no-files", "Partition frame", "Only a frame around the partitions listed after it. It holds no files of its own.")
# FreeBSD, OpenBSD, NetBSD. Such a part of an MBR drive starts with a list of its own (a BSD label), which blkid has no name for.
for _t in ("0xa5", "0xa6", "0xa9", "516e7cb4-6ecf-11d6-8ff8-00022d09712b", "516e7cb6-6ecf-11d6-8ff8-00022d09712b",
           "824cc7a0-36a8-11e3-890a-952519ad3f61", "49f48d5a-b10e-11dc-b99b-0019d1879648"):
    PARTTYPES[_t] = ("unsupported", *_u("BSD", "Drive of a BSD computer."))
for _t in ("516e7cb5-6ecf-11d6-8ff8-00022d09712b", "49f48d32-b10e-11dc-b99b-0019d1879648"):
    PARTTYPES[_t] = ("no-files", "BSD swap", "Working space of a BSD computer. It holds no files.")
# (place on the drive, the bytes there, what it is). Only marks seen on a real drive of the kind.
SIGNATURES = ((88, b"CS\x01\x00", PARTTYPES["53746f72-6167-11aa-aa11-00306543ecac"]),)
NOT_READ = ("error", "", SLOW)
RECOVER = " If it should hold files, change nothing on it and ask someone who recovers files from drives."
EMPTY_PARTITION = ("no-files", "Empty", "This partition looks empty: nothing in the places TidyDrive looked at. It did not read all of it." + RECOVER)
BLANK_DRIVE = ("no-files", "Blank drive", "This drive looks blank: no partitions, and nothing in the places TidyDrive looked at. It did not read all of it." + RECOVER)
LOST_LIST = ("unsupported", "", "This drive has no partitions, but something is saved on it that TidyDrive does not know." + RECOVER)
SCRAMBLED = ("unsupported", "", "Everything here looks scrambled. It may be locked with a program such as VeraCrypt. TidyDrive cannot unlock it."
             " Unlock it on the computer it comes from and copy the files to an exFAT drive.")
TWO_KINDS = ("unsupported", "", "This holds the marks of two different kinds of drive, so TidyDrive cannot tell which one is right and does not open it." + COPY)
UNKNOWN = ("unsupported", "", "TidyDrive does not know what kind this is. It may come from a camera, a TV or another device, or be damaged." + COPY)


# ---- questions to a drive that may not answer. Each is asked on a thread of the drive's own, one at
# a time. A round of `reconcile` waits LOOK_WAIT seconds in all for such answers; what is not
# there by then stays "new" and is picked up in a later round, so the list, Eject and the other
# drives go on. A question still open after LOOK_LIMIT seconds means the drive is silent: then
# nothing more is asked of it until that one is answered after all (`late_answer`) or it is plugged
# in again. (The kernel waits 30 s for one command of a disk, then resets it and asks once more.)
LOOK_WAIT, LOOK_LIMIT = 1.0, 45.0
LOOKS = {}                    # disk id -> {"answers": {question: answer}, "asked": the open one, "silent": bool}
LOOK_ROUND = {"until": 0.0}   # when this round's wait is over
NOT_YET = object()


def drive_looks(did):
    return LOOKS.setdefault(did, {"answers": {}, "asked": None, "silent": False})


def asked_before(did, question):
    """Whether this was asked of the drive, answered or not."""
    d = drive_looks(did)
    return question in d["answers"] or (d["asked"] or {}).get("question") == question


def drive_is_silent(did):
    log(f"{did} does not answer")
    drive_looks(did)["silent"] = True


def late_answer(did):
    """A silent drive has answered after all: its parts that were given up are looked at anew."""
    d = LOOKS.get(did) or {}
    asked = d.get("asked")
    if not (d.get("silent") and asked and asked["done"].is_set()):
        return
    d["asked"] = None
    if asked["answer"] is None:                    # an error, or a program cut off: no answer
        return
    log(f"{did} answers again")
    d["silent"] = False
    d["answers"] = {q: a for q, a in d["answers"].items() if a is not None}
    d["answers"][asked["question"]] = asked["answer"]
    for rec in STATE["parts"].values():
        if rec["disk"] == did and (rec["state"], rec["message"]) == (NOT_READ[0], NOT_READ[2]):
            rec["dead"] = True


def ask_drive(did, question, look):
    """What `look` gives (never None), NOT_YET, or None when the drive could not be read or is silent."""
    d = drive_looks(did)
    while question not in d["answers"] and not d["silent"]:
        asked = d["asked"]
        if not asked:
            asked = d["asked"] = {"question": question, "since": time.monotonic(), "done": threading.Event(), "answer": None}

            def work(asked=asked):
                try:
                    asked["answer"] = look()
                except (OSError, ValueError, IndexError, OverflowError, struct.error):
                    pass
                finally:
                    asked["done"].set()
            try:
                threading.Thread(target=work, daemon=True).start()
            except RuntimeError:                       # no thread to be had now
                d["asked"] = None
                return NOT_YET
        over = asked["since"] + LOOK_LIMIT          # (waited for in one round only)
        if asked["done"].wait(max(0, min(LOOK_ROUND["until"], asked["since"] + LOOK_WAIT, over) - time.monotonic())):
            d["answers"][asked["question"]], d["asked"] = asked["answer"], None
        elif time.monotonic() >= over:
            drive_is_silent(did)
        else:
            return NOT_YET
    return d["answers"].get(question)


BITLOCKER_STICK = bytes.fromhex("3bd66749292ed84a8399f6a339e3d001")


def look_for_kind(f, whole):
    """(state, name, words) for a partition, or a whole drive, that has no name; by reading it."""
    size = f.seek(0, 2)

    def at(place, n):
        f.seek(place)
        return f.read(n)
    head = at(0, 1 << 20)
    if len(head) != min(size, 1 << 20):
        raise OSError(errno.EIO, "short read")
    for place, words, kind in SIGNATURES:
        if head[place:place + len(words)] == words:
            return kind
    # BitLocker, on a drive or a stick, whose first copy of the notes is damaged: blkid has no name for it.
    if head[3:11] == b"-FVE-FS-" or (head[3:11] == b"MSWIN4.1" and head[424:440] == BITLOCKER_STICK):
        return "locked", "BitLocker", LOCK_WORDS["bitlocker-damaged"]
    table = whole and (head[510:512] == b"\x55\xaa" or head[512:520] == b"EFI PART" or head[4096:4104] == b"EFI PART")
    # Blank: the first MB, the last MB and 200 places between hold one and the same byte. A list
    # of partitions with nothing in it, at both ends, does not count.
    last = at(max(0, size - (1 << 20)), 1 << 20)
    ends = (head[1 << 15:], last[:-(1 << 15)]) if table else (head, last)
    fill = ends[0][:1]
    blank = fill in (b"\0", b"\xff", b"") and all(e == fill * len(e) for e in ends)
    for i in range(1, 200):
        if not blank:
            break
        some = at(size * i // 200 // 4096 * 4096, 4096)
        blank = some == fill * len(some) or (table and size * i // 200 < 1 << 16)
    if blank:
        return BLANK_DRIVE if whole else EMPTY_PARTITION
    if table:
        return LOST_LIST
    some = head[:1 << 16]
    counts = [some.count(bytes([b])) for b in range(256)]
    if len(some) == 1 << 16 and min(counts) > 150 and max(counts) < 380:       # each byte near 256 times
        return SCRAMBLED
    return UNKNOWN


def spread_out(d):
    """Whether the list of partitions on one drive of a RAID set speaks of a bigger drive than this
    one: the content is then spread over the set, and a partition opened from this drive alone
    would show files with pieces missing. (A mirror, RAID 1, is whole on each drive.) "Cannot
    tell" counts as yes, "not yet" too."""
    def look():
        with open(d["path"], "rb") as f:
            size = f.seek(0, 2)
            for sector in (512, 4096):
                f.seek(sector)
                head = f.read(92)
                if head[:8] == b"EFI PART":
                    return "yes" if max(struct.unpack_from("<QQQ", head, 32)[::2]) * sector >= size else "no"
            f.seek(446)
            ends = [sum(struct.unpack_from("<II", f.read(16), 8)) for _ in range(4)]
            return "yes" if max(ends) * 512 > size else "no"
    return ask_drive(disk_id(d), (d["path"], "spread"), look) != "no"


NO_DEVICE = ("unsupported", "", NOTHING_KNOWN)       # listed, but gone when it was to be read


def is_back(rec):
    """Whether a part that had no device when it was to be read has one now: the device goes and comes
    back when the list of partitions is read anew, and nothing was known of the part then."""
    if not rec.get("no_device") or not os.path.exists(rec["dev"]):
        return False
    drive_looks(rec["disk"])["answers"].pop((rec["dev"], "kind"), None)
    return True


def what_is_it(rec):
    """(state, name, words) for a partition or a bare drive that lsblk has no name for; NOT_YET
    while the drive has not answered."""
    def look():
        try:
            with open(rec["dev"], "rb", buffering=0) as f:
                kind = look_for_kind(io.BufferedReader(f), rec.get("bare"))
        except FileNotFoundError:
            return NO_DEVICE
        except PermissionError:
            return "unsupported", "", NOTHING_KNOWN
        return kind
    known = PARTTYPES.get((rec.get("parttype") or (rec.get("told") or {}).get("kind") or "").lower())
    return known or ask_drive(rec["disk"], (rec["dev"], "kind"), look) or NOT_READ


CLOSERS["guard"] = close_guard


def adopt_guard(rec, mount):
    name = os.path.basename(mount.get("source") or "")
    if name.startswith(GUARD):
        add_layer(rec, "guard", name)


def alive(kernel_name):
    """Whether the drive below a map or an array, however deep, is still here."""
    d = f"{SYS_BLOCK}/{kernel_name}/slaves"
    under = listed(d) if kernel_name.startswith(("dm-", "md")) else None
    if under is None:
        return True
    return any(os.path.exists(p) and alive(os.path.basename(p)) for p in under)


def close_guards_on(on):
    """The guards in front of a map or an array that is about to go (an NTFS volume is mounted by its guard)."""
    for name, m in dm_maps().items():
        if name.startswith(GUARD) and m["on"] == [on]:
            for mp in mounted_above("/dev/mapper/" + name):
                if mp.startswith((CONF["root"] + "/", RAW + "/")):
                    let_go({"path": mp}, {mp})
            close_guard(name, True)


def cleanup_guards():
    """At the start: maps whose drive went while the helper was down, or that nothing uses."""
    for path in [f"/sys/block/{n}" for n in os.listdir("/sys/block") if n.startswith("dm-")]:
        try:
            with open(path + "/dm/name") as f:
                name = f.read().strip()
            there = alive(os.path.basename(path))      # (a guard can lie on a volume's own map)
        except OSError:
            continue
        if not name.startswith(GUARD):
            continue
        at = [mp for mp, m in our_mounts().items() if m["source"] == "/dev/mapper/" + name]
        if at and there:
            continue
        for mp in at:
            let_go({"path": mp}, {mp})
        close_guard(name, True)
        log(f"cleaned up {name}")


# ---- what a drive says of itself that decides how, or whether, it may be opened
def names_others(f):
    """F2FS: a drive can name further devices, and the kernel opens whatever it names."""
    for at in (1024, 4096 + 1024, 16384 + 1024):
        f.seek(at)
        sb = f.read(2816)
        if len(sb) == 2816 and struct.unpack_from("<I", sb, 0)[0] == 0xF2F52010 and any(
                sb[2201 + 68 * i:2201 + 68 * i + 64].strip(b"\0") for i in range(8)):
            return "others"
    return "plain"


def journal_elsewhere(f):
    """ext3, ext4: the journal can be on another device, named by a number that may be the server's
    own here; the drive can also carry mount options. Without the journal neither is used."""
    f.seek(1024)
    sb = f.read(1024)
    has, inside, other = (struct.unpack_from("<I", sb, n)[0] for n in (92, 224, 228))
    return "without" if (has & 4 and (other or not inside)) or sb[512:576].strip(b"\0") else "plain"


# The letters of old Mac names: the kernel does not find this module by itself (it has no alias).
NEEDS = {"hfs": "mac-roman"}

SAYS = {"f2fs": names_others, "ext3": journal_elsewhere, "ext4": journal_elsewhere}


def refused(rec):
    """((state, message) or None, whether to open it without its journal at once). State "new": not known yet."""
    if rec["fstype"] not in SAYS or not os.path.exists(rec["dev"]):
        return None, False

    def look():
        with open(rec["dev"], "rb") as f:
            return SAYS[rec["fstype"]](f)
    said = ask_drive(rec["disk"], (rec["dev"], "says"), look)
    if said is NOT_YET:
        return ("new", ""), False
    if said is None:
        return ("error", NOT_READ[2]), False
    if said == "others":
        return ("unsupported", "One of a set of drives (F2FS). TidyDrive can't read sets of this kind."), False
    return None, said == "without"


def explain(rec, dev, err):
    name = kname(dev) if os.path.exists(dev) else rec["name"]
    state, message = explain_failure(name, rec["fstype"], err)
    if state == "error" and re.search(r"unsupported optional features|unknown (incompat|ro-compat)",
                                      " ".join(kernel_tail(name)[-4:])):
        return "unsupported", "Made by a newer Linux than the server has. TidyDrive can't read it yet."
    return state, message


def udf_unclean(f):
    """Whether a UDF drive (not a disc) was still open for writing when it went: its newest
    integrity note says "open". None when it cannot be told."""
    for block in (512, 2048, 4096, 1024):
        f.seek(256 * block)
        anchor = f.read(512)
        if anchor[:2] == b"\2\0" and struct.unpack_from("<I", anchor, 12)[0] == 256:
            break
    else:
        return None
    length, at = struct.unpack_from("<II", anchor, 16)
    note = None
    for i in range(min(length // block, 64)):
        f.seek((at + i) * block)
        d = f.read(512)
        if d[:2] == b"\6\0":
            note = struct.unpack_from("<II", d, 432)
        if d[:2] == b"\x08\0":
            break
    last, looked = None, 0
    while note and note[0] and looked < 64:
        length, at = note
        note = None
        for i in range(max(1, length // block)):
            looked += 1
            f.seek((at + i) * block)
            d = f.read(512)
            if d[:2] != b"\x09\0" or looked >= 64:
                break
            last = struct.unpack_from("<I", d, 28)[0]
            note = struct.unpack_from("<II", d, 32)
            if note[0]:
                break
    return None if last is None else last != 1


# ---- Btrfs over several drives: opened when all are here, through the first; closed as one
NUMBERS = itertools.count(1)                       # each part of a set that is plugged in gets its own
FOREIGN = set()                                    # numbers of Btrfs drives that are not USB drives


def foreign_btrfs(devs):
    FOREIGN.clear()
    for d in devs:
        if d.get("tran") != "usb":
            FOREIGN.update((n.get("uuid") or "").lower() for n in walk(d) if n.get("fstype") == "btrfs")
    FOREIGN.discard("")


def btrfs_look(rec):
    """Notes in rec["btrfs"] of how many drives this one is, and which; rec["set"] is one word for
    all drives of the set, for the app. "server": the server has one
    with the same number, and the kernel could take that one for this. NOT_YET: as `ask_drive`."""
    if rec["uuid"].lower() in FOREIGN:
        return "server"
    if "btrfs" not in rec:
        def look():
            with open(rec["dev"], "rb") as f:
                f.seek(65536)
                sb = f.read(4096)
            if sb[64:72] != b"_BHRfS_M":
                return {"of": 0}
            return {"of": struct.unpack_from("<Q", sb, 136)[0], "id": struct.unpack_from("<Q", sb, 201)[0]}
        said = ask_drive(rec["disk"], (rec["dev"], "btrfs"), look)
        if said is NOT_YET:
            return NOT_YET
        rec["btrfs"] = said if said and said["of"] > 1 else None
        rec["set"] = "btrfs-" + hashlib.sha256(rec["uuid"].encode()).hexdigest()[:16] if rec["btrfs"] else None
    return None


def set_mates(recs):
    """The parts on other drives that are in one set with one of these."""
    sets = {r["uuid"] for r in recs if r.get("btrfs")}
    return [r for r in STATE["parts"].values() if r.get("btrfs") and r["uuid"] in sets and r not in recs
            and r["state"] in MOUNTED + ("set-incomplete", "no-files")]


def open_sets(seen, mounts):
    sets = {}
    for pid in sorted(seen):
        rec = STATE["parts"][pid]
        if rec.get("btrfs") and rec["state"] in MOUNTED + ("set-incomplete", "no-files", "error"):
            sets.setdefault(rec["uuid"], []).append(rec)
    for recs in sets.values():
        of = recs[0]["btrfs"]["of"]
        ids = {r["btrfs"]["id"]: r for r in recs}
        whole = len(ids) == len(recs) == of and all(r["btrfs"]["of"] == of for r in recs)
        first = ids[min(ids)]
        top = next((r for r in recs if r["state"] in MOUNTED), None)
        if not top:                                # open from before a restart of the helper?
            top, at = take_over_set(recs, mounts) or (None, None)
            if top:
                top.update(state="mounted-ro", path=at, message="")
                top["incomplete"] = may_be_incomplete(top, behind(top, at), False)
                log(f"took over the set of '{top['label']}' at {at}")
        if top and not whole:
            log(f"a drive of the set of '{top['label']}' is gone")
            let_go(top, mounts)
            top.update(path=None, state="set-incomplete")
            top = None
        for r in recs:
            r["copy"] = sum(o["btrfs"]["id"] == r["btrfs"]["id"] for o in recs) > 1
        if not whole:
            left = of - len(ids)
            text = (f"One of a set of {of} drives (Btrfs). Plug in {'the missing one' if left == 1 else f'the {left} missing ones'}"
                    " too, then the files show."
                    if left > 0 and len(ids) == len(recs) else
                    "One of a set of drives (Btrfs), and a copy of one of them is plugged in too. Unplug the copy.")
            shut = any(r.get("btrfs") and r["uuid"] == recs[0]["uuid"] and r["state"] == "closed" for r in STATE["parts"].values())
            for r in recs:
                r["btrfs"].pop("tried", None)
                r.update(state="set-incomplete", message=text)
                if shut:
                    r.update(state="closed", message="Closed outside TidyDrive, with the other drives of its set. "
                                                     "Unplug them all and plug them in again to reopen.")
            continue
        if not top:
            group = sorted(r["btrfs"].setdefault("nr", next(NUMBERS)) for r in recs)
            failed = next((r for r in recs if r["state"] == "error"), None)
            if failed and first["btrfs"].get("tried") in (None, group):     # not again before one is plugged in anew
                first["btrfs"]["tried"] = group
                for r in recs:
                    r.update(state="error", message=failed["message"])
                continue
            first["btrfs"]["tried"] = group
            first["with"] = [r["dev"] for r in recs if r is not first]
            ok, state, info = do_mount(first, rw=False)
            log(f"set of {of} drives '{first['label']}': {state} {info}")
            if not ok:
                for r in recs:
                    r.update(state=state, message=info)
                continue
            first["btrfs"].pop("tried")                # when its program stops it is opened again
            first.update(state=state, path=info, message="")
            top = first
        for r in recs:
            if r is not top:
                r.update(state="no-files", message=f"One of a set of {of} drives, shown as \"{clean(top['label'])}\".")
# ==== end of 1-states ====


# ---- volumes inside: an opener of OPENERS gives (state, message, volumes) for a partition that
# holds volumes. A volume looks like a partition of lsblk: {"name", "path", "fstype", "label",
# "uuid", "size"}; its name is unique inside the partition and stays the same, its path is a
# device the helper opened (READ-ONLY, name starting with MINE, noted with `add_layer`). Volumes
# are looked at just as partitions are, so a lock in a volume group in a lock opens too.
# An opener is called again after a restart of the helper and must then take over what it finds
# open under its own name. It never opens what the server uses, or what has its name or id.


# ==== 4-sets ==== volume groups (LVM), Linux RAID and Windows dynamic disks. (A ZFS pool is
# never opened, only told apart from the server's own: `look_at_zfs`.)
# Such a drive holds volumes that may lie over several drives. The helper reads the drive's own
# notes by itself and lays its own read-only map over the volumes. No LVM, mdadm or ldmtool command
# is run and nothing is made active: a volume group "pve" of another computer never meets the
# server's own "pve". The maps are read-only, but the kernel takes that as a word only: a write is
# let through with a line in its log. Nothing is written because nothing above them writes: every
# volume is mounted read-only, and a format whose driver writes all the same (NTFS) goes through
# the write guard, as on a plain drive (`GUARDED`, `open_at`). An array refuses writes itself.
#   rec["member"]  what the drive's notes say: "set" (the id of the set), "name", "id" (this drive's)
#   the first drive that came shows the volumes; the others say with what they belong. Every drive
#   of an open set carries the layer ("set", key), so closing any of them closes the whole set.
SETTLE = 8.0             # the drives of a set come one after the other: wait this long for the rest
MOST = 100               # volumes shown of one set
LEFT = []                # layers of pulled drives that something still held: tried again
ARRAYS = "md_" + MINE    # the kernel wants names of arrays to start so
SWEEP = {"done": False, "told": False}
MADE = 4 * MOST          # maps made to show one set (a volume may lie on many others)
ZPOOL_CACHE = "/etc/zfs/zpool.cache"      # the pools the server opens at its start
ZFS_OPEN = "/proc/spl/kstat/zfs"          # the pools that are open now: a folder for each
MDADM_CONFS = ("/etc/mdadm/mdadm.conf", "/etc/mdadm.conf", "/etc/mdadm/mdadm.conf.d", "/etc/mdadm.conf.d")
LVM_CONFS = ("/etc/lvm/lvm.conf", "/etc/lvm/lvmlocal.conf")
SERVERS = "Part of the server's own storage. TidyDrive leaves it alone."


class Cannot(Exception):
    """A volume or a set that is not opened; the text is for a person."""


class Missing(Exception):
    """A drive of the set that is needed is not plugged in."""


class TooSlow(Exception):
    """The time for the whole set is over. (Not caught by the builders: they stop at once.)"""


SET_LIMIT = 30.0         # seconds to put a set together and look at all its volumes
SET_TIME = threading.local()       # .until: set by `open_set` while it builds


def set_time(own):
    """How long the next step may take: its own limit, or what is left of the set's."""
    until = getattr(SET_TIME, "until", None)
    if until is None:
        return own
    if until <= time.monotonic():
        raise TooSlow()
    return min(own, until - time.monotonic())


def set_run(cmd, timeout):
    """`run` for a step of a set. Cut off: the drive does not answer, so nothing more is asked of it."""
    done = run(cmd, timeout=set_time(timeout))
    if done[0] == 124 and getattr(SET_TIME, "until", None) is not None:
        raise TooSlow()
    return done


def read_at(f, at, size):
    f.seek(at)
    data = f.read(size)
    if at < 0 or len(data) != size:
        raise ValueError("the drive ends before its notes")
    return data


def open_and_read(dev, size):
    with open(dev, "rb") as f:
        return read_at(f, 0, size)


def size_of(f):
    f.seek(0, 2)
    return f.tell()


def number_of(dev):
    n = os.stat(dev).st_rdev
    return f"{os.major(n)}:{os.minor(n)}"


def put(path, text):
    fd = os.open(path, os.O_WRONLY)
    try:
        os.write(fd, str(text).encode())
    finally:
        os.close(fd)


def crc(data, start):
    return zlib.crc32(data, start ^ 0xFFFFFFFF) ^ 0xFFFFFFFF


# -- LVM: the notes of a volume group are text, on every drive of it
LVM_WORD = re.compile(r'\s+|#[^\n]*|"((?:[^"\\]|\\.)*)"|([A-Za-z0-9_.+/@-]+)|([{}\[\]=,])')


def lvm_text(text):
    top = {}
    stack, key, items, at = [top], None, None, 0
    while at < len(text):
        m = LVM_WORD.match(text, at)
        if not m:
            raise ValueError("not the notes of a volume group")
        at = m.end()
        string, word, sign = m.groups()
        if string is None and word is None and sign is None:
            continue
        if sign == "{":
            if key is None or len(stack) > 8:
                raise ValueError("wrong section")
            stack[-1][key] = inner = {}
            stack.append(inner)
            key = None
        elif sign == "}":
            if len(stack) == 1:
                raise ValueError("wrong end")
            stack.pop()
            key = None
        elif sign == "[":
            items = []
        elif sign == "]":
            stack[-1][key], items, key = items, None, None
        elif sign is None:
            value = re.sub(r"\\(.)", r"\1", string) if string is not None else int(word) if re.fullmatch(r"-?\d+", word) else word
            if items is not None:
                items.append(value)
            elif text[at:at + 20].lstrip()[:1] in ("=", "{") and string is None:
                key = word
            else:
                stack[-1][key] = value
                key = None
    return top


def pv_ids(vg):
    return {pv["id"].replace("-", "") for pv in vg["physical_volumes"].values()} if vg else set()


def is_group(vg):
    """Whether the notes have the shape that is taken for granted later."""
    pvs = vg.get("physical_volumes") if isinstance(vg, dict) else None
    return (isinstance(pvs, dict) and isinstance(vg.get("logical_volumes", {}), dict) and isinstance(vg.get("id"), str)
            and isinstance(vg.get("seqno"), int) and all(isinstance(x, dict) for x in vg.get("logical_volumes", {}).values())
            and all(isinstance(pv, dict) and isinstance(pv.get("id"), str) for pv in pvs.values()))


def read_lvm(dev):
    with open(dev, "rb") as f:
        head = read_at(f, 0, 2048)
        at = next((i for i in range(0, 2048, 512) if head[i:i + 8] == b"LABELONE" and head[i + 24:i + 32] == b"LVM2 001"), None)
        if at is None:
            raise ValueError("no LVM label")
        label = head[at:at + 512]
        if crc(label[20:], 0xF597A6CF) != struct.unpack_from("<I", label, 16)[0]:
            raise ValueError("the LVM label is damaged")
        pv = struct.unpack_from("<I", label, 20)[0]
        me, good = {"set": None, "name": "", "id": label[pv:pv + 32].decode("ascii"), "vg": None}, 0
        pairs, pv = [], pv + 40
        while pv + 16 <= 512:
            pairs.append(struct.unpack_from("<QQ", label, pv))
            pv += 16
        areas = pairs[pairs.index((0, 0)) + 1:]                 # data areas, then the notes' areas
        for start, size in areas[:areas.index((0, 0))]:
            mda = read_at(f, start, 512)
            if mda[4:20] != b" LVM2 x[5A%r0N*>" or crc(mda[4:], 0xF597A6CF) != struct.unpack_from("<I", mda)[0]:
                continue
            offset, length, said, flags = struct.unpack_from("<QQII", mda, 40)
            if not offset or flags & 1 or not 0 < length <= min(size, 4 << 20) or not 512 <= offset < size:
                continue
            first = min(length, size - offset)                  # the area is a ring
            raw = read_at(f, start + offset, first) + read_at(f, start + 512, length - first)
            if crc(raw, 0xF597A6CF) != said:
                continue
            for name, vg in lvm_text(raw.decode("utf-8", "replace").rstrip("\0")).items():
                if not isinstance(vg, dict):
                    continue
                if not is_group(vg):
                    raise ValueError("the notes of the volume group are damaged")
                if me["vg"] is None or vg["seqno"] > me["vg"]["seqno"]:
                    me.update(vg=vg, name=name, set=vg["id"].replace("-", ""))
            good += 1
            if good == 2:                                       # a drive holds two copies at most of use
                break
        return me


def lvm_plan(first, mine):
    """The newest notes name every drive of the group and where each volume lies."""
    vg = max((r["member"]["vg"] for r in mine if r["member"]["vg"]), key=lambda v: v["seqno"], default=None)
    if vg is None:
        return 1, 2, None
    here = {r["member"]["id"]: r for r in mine}
    spots = {}
    for n, pv in vg.get("physical_volumes", {}).items():
        r = here.get(pv["id"].replace("-", ""))
        if r and "MISSING" not in list(pv.get("status", [])) + list(pv.get("flags", [])):
            spots[n] = (number_of(r["dev"]), pv["pe_start"])
    lvs = vg.get("logical_volumes", {})
    name = next(r["member"]["name"] for r in mine if r["member"]["vg"] is vg)
    return len(spots), len(vg.get("physical_volumes", {})), lambda: lvm_volumes(first, vg, lvs, spots, name)


# md's own numbers for the layouts that LVM and Windows name
RAID_LAYOUTS = {"raid4": (5, 4), "raid5": (5, 2), "raid5_ls": (5, 2), "raid5_la": (5, 0), "raid5_ra": (5, 1), "raid5_rs": (5, 3),
                "raid5_n": (5, 5), "raid6": (6, 8), "raid6_zr": (6, 8), "raid6_nr": (6, 9), "raid6_nc": (6, 10),
                "raid6_ls_6": (6, 18), "raid6_rs_6": (6, 19), "raid6_la_6": (6, 16), "raid6_ra_6": (6, 17), "raid6_n_6": (6, 5)}
DONE = (1 << 64) - 1     # "all of it" in the notes of an array


def lvm_volumes(first, vg, lvs, spots, group):
    unit = vg["extent_size"]
    made = {}
    # A snapshot that was being put back into its volume when the drive was unplugged: that volume
    # is half old, half new.
    changing = {x for lv in lvs.values() for k, seg in lv.items() if isinstance(seg, dict)
                for x in ([seg.get("origin"), seg["merging_store"]] if "merging_store" in seg else [seg.get("merge")])
                if isinstance(x, str)}

    def segments(lv):
        found = sorted((s for k, s in lv.items() if re.fullmatch(r"segment\d+", k)), key=lambda s: s["start_extent"])
        at = 0
        for s in found:
            if s["start_extent"] != at or s["extent_count"] < 1:
                raise ValueError("a volume with holes")
            at += s["extent_count"]
        return found, at * unit

    def length(name):
        return segments(lvs[name])[1]

    def area(name, extent):
        if name in spots:
            return spots[name][0], spots[name][1] + extent * unit
        if name in lvs:
            return number_of(device(name)), extent * unit
        raise Missing()

    def images(seg):
        """The healthy images of a RAID volume by place, None for each other; and whether it was
        closed properly. Each image has notes of its own beside it."""
        names, notes, out = seg["raids"], [], []
        for i in range(0, len(names), 2):
            try:
                place = device(names[i])
                raw = within(15, lambda: open_and_read(place, 64))
                if raw is None:
                    raise Missing()
                magic, _, _, number = struct.unpack_from("<4I", raw)
                events, failed, recovery, resync = struct.unpack_from("<4Q", raw, 16)
                notes.append((events, failed, recovery, resync) if magic == 0x64526D44 and number == i // 2 else None)
                out.append(device(names[i + 1]))
            except Missing:
                notes = notes[:i // 2] + [None]
                out.append(None)
        newest = max((n for n in notes if n), default=None)
        if newest is None:
            raise Missing()
        for i, n in enumerate(notes):
            if not n or n[0] + 1 < newest[0] or newest[1] >> i & 1 or n[2] != DONE:
                out[i] = None
        return out, newest[3] == DONE

    def device(name, depth=[0]):
        if name in made:
            return made[name]
        if name in changing:
            raise Cannot("it was being changed when the drive was unplugged")
        if len(made) >= MADE:
            raise Cannot("this set has too many volumes to show")
        depth[0] += 1
        try:
            if depth[0] > 8:
                raise ValueError("volumes in a ring")
            made[name] = build(name)
        finally:
            depth[0] -= 1
        return made[name]

    def build(name):
        found, total = segments(lvs[name])
        lines = []
        for s in found:
            kind, at, size = s["type"], s["start_extent"] * unit, s["extent_count"] * unit
            if kind in ("striped", "linear"):
                n, spread = s["stripe_count"], [area(*s["stripes"][i:i + 2]) for i in range(0, len(s["stripes"]), 2)]
                if n != len(spread):
                    raise ValueError("stripes do not fit")
                places = " ".join(f"{d} {o}" for d, o in spread)
                lines.append(f"{at} {size} linear {places}" if n == 1 else f"{at} {size} striped {n} {s['stripe_size']} {places}")
                continue
            if len(found) != 1 or any(k in s for k in ("reshape_count", "delta_disks", "data_offset")):
                raise Cannot("it was being changed when the drive was unplugged")
            if kind == "mirror":
                lines.append(f"0 {total} linear {' '.join(map(str, area(*s['mirrors'][:2])))}")
            elif kind in ("raid0", "raid0_meta"):
                parts = s.get("raid0_lvs") or s["raids"][1::2]
                lines.append(f"0 {total} striped {len(parts)} {s['stripe_size']} " + " ".join(f"{number_of(device(p))} 0" for p in parts))
            elif kind == "raid1":
                good = [d for d in images(s)[0] if d]
                if not good:
                    raise Missing()
                return good[0]
            elif kind in RAID_LAYOUTS or kind in ("raid10", "raid10_near"):
                parts, clean_ = images(s)
                size = length(s["raids"][1])
                level, layout = RAID_LAYOUTS.get(kind) or (10, 0x100 + s.get("data_copies", 2))
                array = open_array(first, level, layout, s["stripe_size"], size, [d and (number_of(d), 0) for d in parts], clean_)
                lines.append(f"0 {total} linear {number_of(array)} 0")        # the array may be a little bigger
            elif kind == "snapshot":
                lines.append(f"0 {total} snapshot {number_of(device(s['origin']))} {number_of(device(s['cow_store']))} P {s['chunk_size']}")
            elif kind == "thin-pool":
                lines.append(f"0 {total} thin-pool {number_of(device(s['metadata']))} {number_of(device(s['pool']))} {s['chunk_size']} 0 1 read_only")
                return open_map(first, "lvm", lines, "rw")
            elif kind == "thin":
                origin = " " + number_of(device(s["external_origin"])) if "external_origin" in s else ""
                lines.append(f"0 {total} thin {number_of(device(s['thin_pool']))} {s['device_id']}{origin}")
                try:
                    return open_map(first, "lvm", lines)
                except Cannot:
                    raise Cannot("it is empty (never used), or damaged") from None
            else:
                raise Cannot("TidyDrive cannot read this kind of volume")
        return open_map(first, "lvm", lines)

    # An old-style snapshot is a hidden volume "snapshotN" that names the two it is made of.
    # LVM writes VISIBLE on that one, not on the snapshot itself.
    # The kernel lets nobody else open what a snapshot stands on: that is shown through one more map.
    old, origins = {}, set()
    for n, lv in lvs.items():
        s = lv.get("segment1", {})
        if s.get("type") == "snapshot" and "cow_store" in s:
            old[s["cow_store"]] = n
            origins.add(s.get("origin"))
        origins.add(s.get("external_origin"))
    out, words, missing = list(first["volumes"]), [], []
    have, hidden, tries = {v["name"].split(":")[0] for v in out}, set(old.values()), 0
    odd = False
    for n, lv in lvs.items():
        if n in have:
            continue
        if "VISIBLE" not in lv.get("status", []) and n not in old or lv.get("segment1", {}).get("type") == "thin-pool" or n in hidden:
            continue
        if not re.fullmatch(r"[A-Za-z0-9_.+-]{1,128}", n):
            odd = True
            continue
        tries += 1
        if len(out) >= MOST or tries > MOST:
            words.insert(0, ONLY)
            break
        try:
            if n in changing:
                raise Cannot("it was being changed when the drive was unplugged")
            if n in old:                       # its size is the origin's
                s = lvs[old[n]]["segment1"]
                dev = open_map(first, "lvm", [f"0 {length(s['origin'])} snapshot {number_of(device(s['origin']))} {number_of(device(n))} P {s['chunk_size']}"])
            else:
                dev = device(n)
                if n in origins:
                    dev = open_map(first, "lvm", [f"0 {length(n)} linear {number_of(dev)} 0"])
            out += volumes_on(first, dev, n, f"{group} {n}", words, MOST - len(out))
        except Missing:
            missing.append(n)
        except Cannot as e:
            words.append(f"{n}: {e}.")
        except (KeyError, TypeError, ValueError, IndexError, AttributeError, OSError, struct.error) as e:
            log(f"volume {n} of {first['id']}: {type(e).__name__} {e}")
            words.append(f"{n}: its notes on the drive cannot be read.")
    if odd:
        words.append("A volume with an unusual name is not shown.")
    return out, words, missing


# -- Linux RAID: one block of notes on each drive
def read_raid(dev):
    with open(dev, "rb") as f:
        sectors = size_of(f) // 512
        found = []
        for at in (0, 8, (sectors - 16) & ~7):                  # kinds 1.1, 1.2 and 1.0
            if not 0 <= at <= sectors - 8:
                continue
            b = read_at(f, at * 512, 4096)
            if struct.unpack_from("<II", b) != (0xA92B4EFC, 1) or struct.unpack_from("<Q", b, 144)[0] != at:
                continue
            most = struct.unpack_from("<I", b, 220)[0]
            if most > 1920 or 256 + 2 * most > 4096:
                continue
            words = b[:216] + b"\0\0\0\0" + b[220:256 + 2 * most]
            total = sum(struct.unpack(f"<{len(words) // 4}I", words[:len(words) // 4 * 4])) + (struct.unpack("<H", words[-2:])[0] if len(words) % 4 else 0)
            if (total & 0xFFFFFFFF) + (total >> 32) & 0xFFFFFFFF != struct.unpack_from("<I", b, 216)[0]:
                continue
            level, layout, size, chunk, disks = struct.unpack_from("<iIQII", b, 72)
            features = struct.unpack_from("<I", b, 8)[0]
            start, room = struct.unpack_from("<QQ", b, 128)
            recovery, number = struct.unpack_from("<QI", b, 152)
            _, events, resync = struct.unpack_from("<QQQ", b, 192)
            if start + room > sectors:
                raise ValueError("the drive is smaller than its notes say")
            found.append({
                "set": b[16:32].hex(), "name": b[32:64].split(b"\0")[0].decode("utf-8", "replace"), "id": b[168:184].hex(),
                "made": struct.unpack_from("<Q", b, 64)[0] & (1 << 40) - 1,
                "level": level, "layout": layout, "size": size, "chunk": chunk, "disks": disks, "start": start, "room": room,
                "number": number, "events": events, "clean": resync == DONE,
                "roles": dict(enumerate(struct.unpack_from(f"<{most}H", b, 256))),
                "whole": not features & 2 or recovery == DONE, "bad": bool(features & 8), "zones": bool(features & 4096),
                "change": bool(features & (4 | 16 | 32 | 64)), "strange": bool(features & ~0x1FFF or features & 512)})
        at = (sectors & ~127) - 128
        if at >= 0:
            w = struct.unpack("<1024I", read_at(f, at * 512, 4096))
            total = sum(w) - w[38]
            if w[0] == 0xA92B4EFC and w[1] == 0 and (total & 0xFFFFFFFF) + (total >> 32) & 0xFFFFFFFF == w[38]:
                roles = {}
                for i in range(27):
                    number, _, _, place, state = w[128 + 32 * i:133 + 32 * i]
                    if i < w[9] or state:
                        roles[number] = place if state & 6 == 6 and not state & 9 else 0xFFFE if state & 1 else 0xFFFF
                number = w[992]
                found.append({
                    "set": "".join(f"{x:08x}" for x in (w[5], w[13], w[14], w[15])), "name": str(w[11]), "id": f"{w[5]:08x}{w[13]:08x}{w[14]:08x}{w[15]:08x}-{number}",
                    "made": w[6], "level": w[7] - (w[7] >> 31 << 32), "layout": w[64], "size": w[8] * 2, "chunk": w[65] // 512, "disks": w[10],
                    "start": 0, "room": at, "number": number, "events": w[39] | w[40] << 32,
                    "clean": bool(w[33] & 1), "roles": roles, "whole": True, "bad": False,
                    "zones": False, "change": w[2] >= 91 and (w[44] | w[45] << 32) not in (0, DONE), "strange": False})
        if not found:
            raise ValueError("no RAID notes")
        return max(found, key=lambda m: (m["made"], m["events"]))       # what an older array left behind does not count


def raid_role(newest, m):
    """The place of a drive in the array, as its newest drive says; None: not a working part."""
    role = newest["roles"].get(m["number"], 0xFFFF)
    return role if role < newest["disks"] and m["whole"] else None


def raid_plan(first, mine):
    infos = [r["member"] for r in mine]
    newest = max(infos, key=lambda m: (m["events"], raid_role(m, m) is not None))
    if newest["change"]:
        raise Cannot("This RAID was being changed (a drive added or replaced) when it was unplugged. Finish that on its own computer first.")
    if newest["strange"]:
        raise Cannot("This Linux RAID uses something TidyDrive does not know. Open it on its own computer.")
    level, disks = newest["level"], newest["disks"]
    spots = {}
    for r in mine:
        m = r["member"]
        role = raid_role(newest, m)
        back = raid_role(m, newest) if m["roles"] else None
        if m is not newest and raid_role(m, m) is not None and back is None and newest["whole"]:
            raise Cannot("The drives of this RAID were used apart from each other, and now hold different files. "
                         "Eject both, then plug in only the one you want.")
        if role is None or m["events"] + 1 < newest["events"]:
            r["old"] = "Part of the same RAID, but it holds an older state, or is a spare. TidyDrive does not use it. Do not wipe it before you know that you do not need its files."
        else:
            r.pop("old", None)
            spots[role] = (r["dev"], m)
    if not 1 <= disks <= 1920:
        raise Cannot("The notes of this RAID cannot be read.")
    return len(spots), disks, lambda: raid_volumes(first, newest, spots)


def enough_of(level, layout, disks, places):
    """Whether these places of an array hold every file."""
    lost = disks - len(places)
    if level == 1:
        return bool(places)
    if level in (4, 5, 6):
        return lost <= (2 if level == 6 else 1)
    if level == 10:
        near, far = layout & 255, layout >> 8 & 255
        copies = near if near > 1 else far
        return all(any((at + i) % disks in places for i in range(copies)) for at in range(0, disks if copies == far else disks * copies, copies if near > 1 else 1))
    return lost == 0


def raid_volumes(first, m, spots):
    level, disks, chunk = m["level"], m["disks"], m["chunk"]
    if level not in (-1, 0, 1, 4, 5, 6, 10):
        raise Cannot("TidyDrive cannot read this kind of Linux RAID.")
    if level == 1:
        good = [r for r in sorted(spots) if not spots[r][1]["bad"]]
        if spots and not good:
            raise Cannot("The drives of this RAID note damaged places. Open it on its own computer.")
        if not good:
            raise Missing()
        maps = [[f"0 {m['size']} linear {number_of(spots[r][0])} {spots[r][1]['start']}"] for r in good]
        dev = open_map(first, "raid", next((x for x in maps if os.path.exists("/dev/mapper/" + map_name("raid", x))), maps[0]))
    elif not enough_of(level, m["layout"], disks, set(spots)):
        raise Missing()
    elif level in (-1, 0):
        rooms = [spots[i][1]["room"] // chunk * chunk if chunk else spots[i][1]["room"] for i in range(disks)]
        places = [(number_of(spots[i][0]), spots[i][1]["start"]) for i in range(disks)]
        lines, at = [], 0
        if level == -1:
            for (d, o), room in zip(places, rooms):
                lines.append(f"{at} {room} linear {d} {o}")
                at += room
        else:
            done = 0
            for edge in sorted(set(rooms)):               # drives of unequal size: a zone for each size
                zone = [p for p, room in zip(places, rooms) if room > done]
                if done:
                    if not m["zones"] or m["layout"] not in (1, 2):
                        raise Cannot("The drives of this RAID are of unequal size, and it does not note in which way it was written. Open it on its own computer.")
                    if m["layout"] == 1:                  # the old way counts on from the array's start
                        turn = at // chunk % len(zone)
                        zone = zone[turn:] + zone[:turn]
                size = (edge - done) * len(zone)
                spread = " ".join(f"{d} {o + done}" for d, o in zone)
                lines.append(f"{at} {size} linear {spread}" if len(zone) == 1 else f"{at} {size} striped {len(zone)} {chunk} {spread}")
                at, done = at + size, edge
        dev = open_map(first, "raid", lines)
    else:
        if any(x[1]["bad"] for x in spots.values()):
            raise Cannot("The drives of this RAID note damaged places. Open it on its own computer.")
        parts = [(number_of(spots[i][0]), spots[i][1]["start"]) if i in spots else None for i in range(disks)]
        dev = open_array(first, level, m["layout"], chunk, m["size"], parts, m["clean"])
    words = []
    return volumes_on(first, dev, "raid", m["name"].split(":")[-1] if m["name"].strip("0123456789") else "RAID", words), words, []


# -- Windows dynamic disks (LDM): the whole disk is one member, with a small database at its end
LDM_META = bytes.fromhex("aac808588f7ee04285d2e1e90434cfb3")


def ldm_head(f, step):
    """The disk's own note, or None when it is not a dynamic disk."""
    zero = read_at(f, 0, 512)
    if zero[510:] != b"\x55\xaa":
        return None
    kinds = [zero[446 + 16 * i + 4] for i in range(4)]
    at = 6
    if 0xEE in kinds:
        gpt = read_at(f, step, 92)
        table, count, size = struct.unpack_from("<QII", gpt, 72)
        if gpt[:8] != b"EFI PART" or not 128 <= size <= 1024 or count > 1024:
            return None
        rows = read_at(f, table * step, count * size)
        at = next((struct.unpack_from("<Q", rows, i + 40)[0] for i in range(0, len(rows), size) if rows[i:i + 16] == LDM_META), None)
    elif 0x42 not in kinds:
        return None
    if at is None:
        return None
    head = read_at(f, at * step, 512)
    return head if head[:8] == b"PRIVHEAD" else None


def sector_of(dev):
    try:
        with open(f"/sys/class/block/{kname(dev)}/queue/logical_block_size") as f:
            return int(f.read())
    except (OSError, ValueError):
        return 512


def ldm_record(raw, me):
    """One record of the database: a volume, a component of it, a piece on a disk, or a disk."""
    flags, kind = raw[2], raw[3]
    at = 8

    def some():
        nonlocal at
        n = raw[at]
        at += 1 + n
        if at > len(raw):
            raise ValueError("a record ends early")
        return raw[at - n:at]

    def num():
        return int.from_bytes(some(), "big")

    if kind & 15 == 0:
        return
    if kind not in (0x51, 0x32, 0x33, 0x34, 0x44, 0x35, 0x45):
        raise ValueError("an unknown record")
    key = num()
    if kind == 0x51:
        name = some().decode("utf-8", "replace")
        some(), some()
        at += 21
        children = num()
        at += 16
        me["volumes"][key] = {"name": name, "children": children, "size": num()}
    elif kind == 0x32:
        some(), some()
        way = raw[at]
        at += 5
        parts = num()
        at += 16
        parent = num()
        at += 1
        me["components"][key] = {"way": way, "parts": parts, "volume": parent, "chunk": num() if flags & 0x10 else 0}
    elif kind == 0x33:
        some()
        start = struct.unpack_from(">Q", raw, at + 12)[0]
        at += 28
        size, parent, on = num(), num(), num()
        me["pieces"].append({"start": start, "size": size, "component": parent, "disk": on, "place": num() if flags & 8 else 0})
    elif kind == 0x34:
        some()
        me["disks"][key] = some().decode("ascii", "replace").strip("\0").lower()
    elif kind == 0x44:
        some()
        guid = raw[at:at + 16].hex()
        me["disks"][key] = f"{guid[:8]}-{guid[8:12]}-{guid[12:16]}-{guid[16:20]}-{guid[20:]}"


def read_ldm(dev):
    step = sector_of(dev)
    with open(dev, "rb") as f:
        head = ldm_head(f, step)
        if head is None:
            raise ValueError("not a dynamic disk")
        guid = [head[i:i + 64].split(b"\0")[0].decode("ascii").lower() for i in (48, 176)]
        start, _, notes, size = struct.unpack_from(">4Q", head, 283)
        if not 0 < size * step <= 8 << 20:
            raise ValueError("wrong size of its notes")
        config = read_at(f, notes * step, size * step)
    toc = config[2 * step:3 * step]
    if toc[:8] != b"TOCBLOCK":
        raise ValueError("no table of contents")
    db = next(struct.unpack_from(">Q", toc, 36 + 34 * i + 10)[0] * step for i in range(2) if toc[36 + 34 * i:44 + 34 * i].rstrip(b"\0") == b"config")
    if config[db:db + 4] != b"VMDB":
        raise ValueError("no database")
    _, each, offset = struct.unpack_from(">III", config, db + 4)
    if not 64 <= each <= 4096:
        raise ValueError("wrong size of a record")
    me = {"set": guid[1], "name": head[240:272].split(b"\0")[0].decode("utf-8", "replace"), "id": guid[0],
          "serial": struct.unpack_from(">Q", config, db + 117)[0], "start": start * step // 512, "step": step // 512,
          "volumes": {}, "components": {}, "pieces": [], "disks": {}}
    counts = struct.unpack_from(">4I", config, db + 133)
    split, at = {}, db + offset
    while config[at:at + 4] == b"VBLK":
        record, entry, entries = struct.unpack_from(">IHH", config, at + 8)
        body = config[at + 16:at + each]
        if entries > 1:
            split.setdefault((record, entries), {})[entry] = body
        else:
            ldm_record(body, me)
        at += each
    for (_, entries), found in split.items():
        ldm_record(b"".join(found[i] for i in range(entries)), me)
    if counts != (len(me["volumes"]), len(me["components"]), len(me["pieces"]), len(me["disks"])):
        raise ValueError("records are missing")
    return me


def ldm_plan(first, mine):
    newest = max((r["member"] for r in mine), key=lambda m: m["serial"])
    spots = {}
    for r in mine:
        r.pop("old", None)
        if r["member"]["serial"] == newest["serial"]:
            spots[r["member"]["id"]] = r
        else:
            r["old"] = "Part of the same set, but it holds an older state. TidyDrive does not use it. Do not wipe it before you know that you do not need its files."
    return len(spots), len(newest["disks"]), lambda: ldm_volumes(first, newest, spots)


def ldm_volumes(first, m, spots):
    step = m["step"]

    def place(piece):
        r = spots.get(m["disks"][piece["disk"]])
        return (number_of(r["dev"]), r["member"]["start"] + piece["start"] * step) if r else None

    def join(pieces):
        lines, at = [], 0
        for p in pieces:
            where = place(p)
            if where is None:
                raise Missing()
            lines.append(f"{at} {p['size'] * step} linear {where[0]} {where[1]}")
            at += p["size"] * step
        return lines
    out, words, missing = list(first["volumes"]), [], []
    have, tries, pieces_of, parts_of = {v["name"].split(":")[0] for v in out}, 0, {}, {}
    for p in m["pieces"]:
        pieces_of.setdefault(p["component"], []).append(p)
    for k, c in sorted(m["components"].items()):
        parts_of.setdefault(c["volume"], []).append((c, sorted(pieces_of.get(k, []), key=lambda p: p["place"])))
    for key, v in sorted(m["volumes"].items()):
        name = f"{re.sub(r'[^A-Za-z0-9_.-]', '_', v['name']) or 'volume'}-{key}"
        if name in have:
            continue
        tries += 1
        if len(out) >= MOST or tries > MOST:
            words.insert(0, ONLY)
            break
        try:
            made = parts_of.get(key, [])
            if len(made) != v["children"] or not made or any(len(p) != c["parts"] or not p for c, p in made):
                raise ValueError("pieces are missing")
            c, pieces = made[0]
            if c["way"] == 2:                              # one piece, some behind each other, or copies of that
                dev = None
                for _, copy in made:
                    try:
                        dev = open_map(first, "ldm", join(copy))
                        break
                    except Missing:
                        pass
                if dev is None:
                    raise Missing()
            elif c["way"] == 1 and len(made) == 1:
                where = [place(p) for p in pieces]
                if None in where:
                    raise Missing()
                dev = open_map(first, "ldm", [f"0 {v['size'] * step} striped {len(where)} {c['chunk'] * step} " + " ".join(f"{d} {o}" for d, o in where)])
            elif c["way"] == 3 and len(made) == 1:
                if len(pieces) > MOST:
                    raise Cannot("TidyDrive cannot read this kind of volume")
                where = [place(p) for p in pieces]
                if where.count(None) > 1:
                    raise Missing()
                # md and the maps of other volumes would each want the whole disk for themselves:
                # md gets a map for each piece
                where = [w and (number_of(open_map(first, "ldm", [f"0 {p['size'] * step} linear {w[0]} {w[1]}"])), 0) for p, w in zip(pieces, where)]
                dev = open_array(first, 5, 2, c["chunk"] * step, v["size"] * step // (len(where) - 1), where, True)
            else:
                raise Cannot("TidyDrive cannot read this kind of volume")
            out += volumes_on(first, dev, name, v["name"], words, MOST - len(out))
        except Missing:
            missing.append(v["name"])
        except Cannot as e:
            words.append(f"{v['name']}: {e}.")
        except (KeyError, TypeError, ValueError, IndexError, ZeroDivisionError, OSError, struct.error) as e:
            log(f"volume {name} of {first['id']}: {type(e).__name__} {e}")
            words.append(f"{name}: its notes on the drive cannot be read.")
    return out, words, missing


def is_dynamic(dev):
    """Whether a disk is a Windows dynamic one; None: it did not answer (in time)."""
    def look():
        try:
            with open(dev, "rb") as f:
                return ldm_head(f, sector_of(dev)) is not None
        except (ValueError, struct.error, FileNotFoundError, PermissionError):
            return False                           # too small, a wrong table, or no such disk
    return within(10, look)


DYNAMIC = {}             # (disk, its plug-in, its size) -> {"is": what `is_dynamic` said}


def ask_dynamic(devs, read):
    """Notes in d["dynamic"] of each USB disk whether it is a Windows dynamic disk. The kernel may
    show its pieces as plain partitions, so none of a disk is judged before that is known: a disk
    that does not answer waits as one that udev has not done with, and is asked again."""
    seen = set()
    for d in devs:
        did = disk_id(d)
        if d.get("type") != "disk" or not read.get(did) or not d.get("size"):
            continue
        key = (did, disk_seq(d["name"]), d["size"])
        seen.add(key)
        box = DYNAMIC.setdefault(key, {})
        if box.get("is") is None:
            box["is"] = ask(box, lambda path=d["path"]: is_dynamic(path))
        if box["is"] is None:
            read[did] = set()
        d["dynamic"] = bool(box["is"])
    for key in set(DYNAMIC) - seen:                # gone: another one may come under the same name
        if any(disk_id(d) == key[0] and not read.get(key[0]) for d in devs):
            continue                               # still here, only not done with
        del DYNAMIC[key]


def dynamic_disk(d):
    """A Windows dynamic disk as one partition over all of it. The kernel shows its pieces as
    partitions, or one that covers all; neither is a volume."""
    if not d.get("dynamic"):
        return None
    inside = [n for n in walk(d) if n is not d and (n.get("type") != "part" or any(n.get("mountpoints") or []))]
    return dict(d, type="part", fstype="ldm", uuid="", label="", children=[dict(n, children=[]) for n in inside])


# -- ZFS: never opened. One lock in the kernel serves all pools, so a slow or damaged USB pool could
# stop every ZFS command of the server until a restart. (A reader that opens them: git tag
# zfs-reader-kept.) What is left to tell is whether the drive belongs to a pool of the server.
NOT_TOLD = "TidyDrive cannot tell whose ZFS drive this is, so it leaves it alone."


def zfs_mounted_by_name():
    """The pools whose folders the server mounts by its fstab or a mount unit of systemd."""
    found = set()
    units = [p for d in CONF.get("mount_unit_dirs", ["/etc/systemd/system", "/run/systemd/system"]) for p in listed(d) if p.endswith(".mount")]
    for path in [CONF["fstab"]] + units:
        try:
            with open(path) as f:
                lines = f.read().splitlines()
        except (OSError, ValueError):
            continue
        if path == CONF["fstab"]:
            found |= {w[0] for w in (l.split("#", 1)[0].split() for l in lines) if len(w) > 2 and w[2] == "zfs"}
        elif any(re.match(r"\s*Type\s*=\s*zfs\s*$", l) for l in lines):
            found |= {l.split("=", 1)[1].strip().strip('"') for l in lines if re.match(r"\s*What\s*=", l)}
    return {unescape(x).split("/")[0] for x in found}


def look_at_zfs(rec):
    """`uuid` is the number of the pool and `label` its name, as the system's own list says them.
    What is not known for sure is taken for the server's."""
    box = CONTAINERS["zfs_member"]
    if not rec["uuid"]:                              # a spare or cache drive, or damaged notes
        return "server", NOT_TOLD, []
    if not re.fullmatch(r"[0-9]{1,20}", rec["uuid"]):
        return "server", SERVERS, []
    if not exclusive_ok(rec["dev"]):                 # ZFS holds the drives of an open pool
        return "server", SERVERS, []
    ids, here = set(), set()
    for root in lsblk():
        if root.get("tran") != "usb":
            for n in walk(root):
                if n.get("fstype") == "zfs_member":
                    ids.add(n.get("uuid"))
                    here.add(n.get("label"))
    for folder in listed(ZFS_OPEN):
        if not os.path.isdir(folder):
            continue
        name = os.path.basename(folder)
        try:
            with open(os.path.join(folder, "guid")) as f:
                ids.add(f.read().strip())
            here.add(name)
        except OSError:                              # an older ZFS does not tell the number
            if name not in here and name == rec["label"]:
                return "server", SERVERS, []
    try:
        with open(ZPOOL_CACHE, "rb") as f:
            notes = f.read(16 << 20)
        # ZFS writes them in the computer's own form; the other one is the form for exchange (XDR).
        kept = {str(int.from_bytes(n, "little")) for n in re.findall(rb"\x01\0{3}\x08\0{3}pool_guid\0{7}(.{8})", notes, re.S)}
        kept |= {str(int.from_bytes(n, "big")) for n in re.findall(rb"pool_guid\0{6}\x08\0\0\0\x01(.{8})", notes, re.S)}
        if not kept:
            return "server", NOT_TOLD, []
        ids |= kept
    except FileNotFoundError:
        pass
    except OSError:
        return "server", NOT_TOLD, []
    if rec["uuid"] in ids:
        return "server", SERVERS, []
    names = {x.split("/")[0] for x in re.findall(r"^\s*pool\s+(\S+)", pve_text(), re.M)}
    names |= zfs_mounted_by_name()
    why = named_in_settings(rec["label"], names, here)
    return ("server", why, []) if why else (box["state"], box["message"], [])


def named_in_settings(name, names, here):
    """A name in the server's settings is its own, unless the server's own one of that name, with
    another id, is here now."""
    if name and name.lower() in {n.lower() for n in names} and name not in here:
        return f"The server's settings name a storage \"{clean(name)}\", and this drive has that name. TidyDrive leaves it alone."
    return None


# -- what the server knows: its own sets are never opened from a USB drive, by id or by name
def server_knows(kind, me):
    """Whether this set is one of the server, or could be: words, or None. Its own one: the same
    id is on a drive inside the server, active, or in its settings. A name in its settings counts
    too: `named_in_settings`."""
    ids, here, names, drives = set(), set(), set(), set()
    for root in lsblk():
        usb = root.get("tran") == "usb"
        for n in walk(root):
            if usb or ours(n):
                continue
            if (n.get("type") == "disk" if kind == "ldm" else n.get("fstype") == SET_KINDS[kind][0]):
                if kind == "ldm" and is_dynamic(n["path"]) is False:
                    continue
                own = within(20, lambda: quiet(SET_KINDS[kind][1], n["path"]))
                if not own:
                    return "TidyDrive could not look at the server's own drives, so it leaves this one alone."
                if own.get("set"):
                    ids.add(own["set"])
                    here.add(own.get("name"))
                    drives |= pv_ids(own.get("vg"))
    settings = pve_text()
    lines = []
    for path in MDADM_CONFS:
        for part_ in sorted(listed(path)) if os.path.isdir(path) else [path]:
            try:
                with open(part_) as f:
                    lines += [l.split("#", 1)[0].split() for l in f]
            except (OSError, ValueError):
                pass
    deny = fstab_denied()
    if kind == "lvm":
        rc, out, _ = run(["dmsetup", "info", "-c", "--noheadings", "-o", "uuid"], timeout=10)
        ids |= {l.strip()[4:36] for l in out.splitlines() if l.strip().startswith("LVM-")}
        for f in listed("/etc/lvm/backup"):
            try:
                with open(f) as fh:
                    for v in lvm_text(fh.read(4 << 20)).values():
                        if isinstance(v, dict) and "id" in v:
                            ids.add(v["id"].replace("-", ""))
                            drives |= pv_ids(v)
            except (OSError, ValueError, TypeError, KeyError, AttributeError):
                pass
        names |= set(re.findall(r"^\s*vgname\s+(\S+)", settings, re.M))
        for d in deny | set(re.findall(r"/dev/[\w./+-]+", settings)):
            m = re.match(r"/dev/mapper/((?:[^-]|--)+)-[^-]", d) or re.match(r"/dev/([^/]+)/[^/]+$", d)
            if m:
                names.add(m.group(1).replace("--", "-"))
    elif kind == "raid":
        for l in lines:
            if l and l[0].upper() == "ARRAY":
                names |= {w.rsplit("/", 1)[-1] for w in l[1:2]}
                ids |= {w[5:].replace(":", "").lower() for w in l if w.lower().startswith("uuid=")}
        for d in deny:
            m = re.match(r"/dev/md(?:/|)([^/]+)$", d)
            if m:
                names.add(m.group(1))
    if me["set"] in ids or (kind == "lvm" and me["id"] in drives):
        return SERVERS
    if kind == "raid":
        return named_in_settings(me["name"].split(":")[-1], names, {(h or "").split(":")[-1] for h in here})
    return named_in_settings(me["name"], names, here)


def server_has(kind):
    """Whether the server has a set of this kind itself: then one that cannot be read may be its own."""
    if kind == "lvm" and any("LVM-" in l for l in run(["dmsetup", "info", "-c", "--noheadings", "-o", "uuid"], timeout=10)[1].splitlines()):
        return True
    for root in lsblk():
        for n in walk(root) if root.get("tran") != "usb" else ():
            if not ours(n) and (is_dynamic(n["path"]) is not False if kind == "ldm" and n.get("type") == "disk" else n.get("fstype") == SET_KINDS[kind][0]):
                return True
    return False


def quiet(read, dev):
    try:
        return read(dev)
    except (OSError, ValueError, IndexError, KeyError, TypeError, StopIteration, AttributeError, OverflowError, struct.error):
        return {}


def listed(folder):
    try:
        return [os.path.join(folder, n) for n in os.listdir(folder)]
    except OSError:
        return []


# -- the helper's own maps and arrays. The name is made of what lies under it, so one that is found
# open under its name (after a restart of the helper) is the right one.
def map_name(kind, lines):
    return f"{MINE}{kind}-" + hashlib.sha256("\n".join(lines).encode()).hexdigest()[:16]


def open_map(rec, kind, lines, flag="ro"):
    """A read-only device map; its place. (`flag` "rw" only for a thin pool, which the kernel
    refuses in a read-only table: its own word `read_only` keeps it from writing its notes. What
    lies under it and on it is marked read-only; the kernel does not enforce that mark.) The place is made here, without waiting for the system's
    rules for new devices (they may still look at the map: see `in_use_elsewhere`)."""
    if not lines or len(lines) > 2000:
        raise ValueError("no map")
    name = map_name(kind, lines)
    place = "/dev/mapper/" + name
    add_layer(rec, "map", name)
    if not os.path.exists(place):
        rc, _, err = set_run(["dmsetup", "create"] + (["--readonly"] if flag == "ro" else []) + [*OWN_MAP, "--concise",
                          f"{name},,,{flag}," + ",".join(lines)], timeout=30)
        if rc:
            rec["layers"].remove(("map", name))
            log(f"map of {rec['id']} not made: {err.strip()[:300]}")
            raise Cannot("it cannot be opened without a repair. Plug the drive into its own computer first")
    return place


def open_array(rec, level, layout, chunk, size, parts, was_closed):
    """An array of the kernel without any notes ("external"), read-only: it can neither repair nor
    write. `parts`: (device number, start) by place, None for one that is not here."""
    here = {i for i, p in enumerate(parts) if p}
    if not enough_of(level, layout, len(parts), here):
        raise Missing()
    if len(here) < len(parts) and not was_closed and level != 10:
        raise Cannot("it was not closed properly and a drive of it is not here. Plug in all its drives")
    base = ARRAYS + hashlib.sha256(json.dumps([level, layout, chunk, size, parts]).encode()).hexdigest()[:16]
    # One whose drives were all pulled out while it was read is broken for the kernel until the server
    # starts again, and so is its empty name, though the drives are back: then the next name.
    names = [base] + [f"{base}-{i}" for i in range(1, 9)]
    for name in [n for n in names if array_state(n) in ("readonly", "read-auto")][:1] or names:
        old = array_state(name) == "clear"
        if make_array(rec, name, level, layout, chunk, size, parts):
            return "/dev/" + name
        if not old:
            break
    raise Cannot("the server could not put it together")


def make_array(rec, name, level, layout, chunk, size, parts):
    top = f"/sys/block/{name}/md/"
    here = [p for p in parts if p]
    add_layer(rec, "array", name)
    if array_state(name) not in ("readonly", "read-auto"):
        for module in ("md_mod", "raid10" if level == 10 else "raid456"):
            set_run(["modprobe", module], 30)

        def make():
            if array_state(name) is None:       # newer kernels keep the empty name of a stopped one
                put("/sys/module/md_mod/parameters/new_array", name)
            for key, value in (("metadata_version", "external:tidydrive"), ("level", f"raid{level}"), ("raid_disks", len(parts)), ("layout", layout),
                               ("chunk_size", chunk * 512), ("component_size", size // 2)):
                put(top + key, value)
            for i, p in enumerate(parts):
                if p:
                    put(top + "new_dev", p[0])
                    one = f"{top}dev-{os.path.basename(os.path.realpath('/sys/dev/block/' + p[0]))}/"
                    for key, value in (("offset", p[1]), ("size", size // 2), ("slot", i)):
                        put(one + key, value)
            put(top + "resync_start", "none")
            put(top + "array_state", "readonly")
            return True
        if not within(set_time(30), make) or array_state(name) != "readonly":
            set_time(0)                        # over: it is closed with the rest
            log(f"array of {rec['id']} not made (level {level}, layout {layout}, {len(here)} of {len(parts)} drives)")
            close_array(name, False)
            rec["layers"].remove(("array", name))
            return False
    return True


def array_state(name):
    try:
        with open(f"/sys/block/{name}/md/array_state") as f:
            return f.read().strip()
    except OSError:
        return None


def close_map(name, gone):
    if gone:                               # nobody may wait for a drive that is not there
        run(["dmsetup", "wipe_table", "--noflush", "--nolockfs", "--noudevrules", "--noudevsync", name], timeout=10)
    # --retry: the system's rules for new devices may still have a look at it
    rc, _, err = run(["dmsetup", "remove"] + ([] if gone else ["--retry"]) + [*OWN_MAP, name], timeout=30)
    if rc == 0 or not (os.path.exists("/dev/mapper/" + name) or map_there(name)):
        return True, []
    return left("map", name, gone) or (False, dev_users(["/dev/mapper/" + name]) or [clean(err.strip())[:100]])


STOP_ARRAY = 0x932       # _IO(9, 0x32) of linux/raid/md_u.h


def stop_array(name):
    """Stop an array, with the one call that asks first whether somebody still uses it. (Never by
    "clear" in its array_state: the kernel then takes a read-only array away under its readers.)
    True when it is stopped, False while it is in use."""
    fd = os.open("/dev/" + name, os.O_RDONLY)
    try:
        for _ in range(30):                # the system's rules for new devices may still look at it
            try:
                fcntl.ioctl(fd, STOP_ARRAY, 0)
                return True
            except OSError as e:
                if e.errno != errno.EBUSY:
                    raise
                time.sleep(0.1)
        return False
    finally:
        os.close(fd)


def lost(block):
    """Whether the disk behind this place in /sys (a disk, a partition, or a map over them) is gone or going.
    One that is asked again and again keeps its place in /sys/block, but it has no state any more."""
    under = listed(block + "/slaves")
    if under:
        return any(lost(u) for u in under)
    if not os.path.exists(block + "/dev"):
        return True
    disk = block if os.path.exists(block + "/queue") or not os.path.exists(block + "/partition") else os.path.dirname(os.path.realpath(block))
    if not re.match(r"sd[a-z]+$", os.path.basename(os.path.realpath(disk))):
        return False
    try:
        with open(disk + "/device/state") as f:
            return f.read().strip() in ("cancel", "deleted", "offline")
    except OSError:
        return True


def fail_lost_members():
    """Say to our arrays which of their drives are gone. A RAID 5 that loses more drives than it can do
    without while it is read may ask a drive that is gone again and again, for ever: whoever waits for
    it then hangs, the server's own sync and LVM too. Told "faulty", the kernel gives an error at once.
    (It answers EBUSY when the array is broken by that: it is marked all the same.)"""
    for top in listed("/sys/block"):
        if os.path.basename(top).startswith(ARRAYS):
            for d in listed(top + "/md"):
                if os.path.basename(d).startswith("dev-") and lost(d + "/block"):
                    try:
                        with open(d + "/state") as f:
                            if "faulty" in f.read():
                                continue
                        log(f"a drive of an open array is gone: {os.path.basename(top)} {os.path.basename(d)}")
                        with open(d + "/state", "w") as f:
                            f.write("faulty")
                    except OSError:
                        pass


def close_array(name, gone):
    if array_state(name) not in (None, "clear") and not within(15, lambda: stop_array(name)):
        return left("array", name, gone) or (False, dev_users(["/dev/" + name]))
    return True, []                        # its empty name may stay in /sys/block: `open_array` takes it again


def left(kind, name, gone):
    if not gone:
        return None
    if (kind, name) not in LEFT:
        LEFT.append((kind, name))
        log(f"still in use after the drive was pulled out, tried again later: {kind} {name}")
    return True, []


def starts_groups():
    """Whether the server's own LVM makes a volume group active as soon as it sees its drives."""
    value = None
    for path in LVM_CONFS:
        try:
            with open(path) as f:
                value = ([value] + re.findall(r"^[^#\n]*\bevent_activation\s*=\s*(\d+)", f.read(), re.M))[-1]
        except (OSError, ValueError):
            pass
    return os.path.exists(LVM_CONFS[0]) and value != "0"


def tidy_sets():
    """Close what is left of pulled drives, and once after the start what a helper before this
    one opened and nothing belongs to now."""
    if not SWEEP["done"] and pve_ready() and not any(r["state"] == "new" for r in STATE["parts"].values()):
        SWEEP["done"] = True
        known = {l for r in STATE["parts"].values() for l in r.get("layers", [])}
        found = [("map", n) for n in sorted(os.listdir("/dev/mapper")) if re.match(MINE + "(lvm|raid|ldm|part)-", n)] if os.path.isdir("/dev/mapper") else []
        found += [("array", n) for n in sorted(os.listdir("/sys/block")) if n.startswith(ARRAYS) and array_state(n) != "clear"] if os.path.isdir("/sys/block") else []
        for kind, name in found:
            if (kind, name) not in known:
                log(f"closing {kind} {name}, left by the helper before")
                for mp in mounted_at({"map": "/dev/mapper/", "array": "/dev/"}[kind] + name):
                    if mp.startswith(RAW + "/"):       # with the program that shows it
                        drop_shown(mp, our_mounts())
                    elif mp.startswith(CONF["root"] + "/"):
                        let_go({"path": mp}, {mp})
                close_guards_on(kname({"map": "/dev/mapper/", "array": "/dev/"}[kind] + name))
                LEFT.append((kind, name))
    for r in list(STATE["parts"].values()):            # the count of the drives here changed: say it again
        if r["state"] == "set-incomplete" and "member" in r:
            n = len(members_with(next(k for k, v in SET_KINDS.items() if v[0] == r["fstype"]), r["member"]))
            if r.setdefault("here", n) != n:
                r.update(state="new", here=n)
        elif r["state"] == "error" and r.get("copy") and "member" in r and not any(
                o is not r and "member" in o and (o["fstype"], o["member"]["id"]) == (r["fstype"], r["member"]["id"]) for o in STATE["parts"].values()):
            r.update(state="new", copy=False)          # its twin was unplugged
    for item in sorted(LEFT, key=lambda x: x[0] == "map"):       # what lies on a map before the map
        LEFT.remove(item)
        CLOSERS[item[0]](item[1], True)


def mounted_at(source):
    """Where this device is mounted."""
    found, number = [], None
    if source.startswith("/dev/"):
        try:
            number = number_of(source)
        except OSError:
            pass
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                a, b = line.split(" - ", 1)
                src = unescape(b.split()[1])
                if a.split()[2] == number or src in (source, os.path.realpath(source)):
                    found.append(unescape(a.split()[4]))
    except (OSError, IndexError, ValueError):
        pass
    return found


def looks_like(dev):
    """What is on a device the helper opened (the system's own list does not know it)."""
    _, out, _ = set_run(["blkid", "-p", "-o", "udev", dev], timeout=20)
    d = dict(l.split("=", 1) for l in out.splitlines() if "=" in l)

    def plain(key):
        raw = re.sub(rb"\\x([0-9a-fA-F]{2})", lambda m: bytes([int(m.group(1), 16)]), d.get(key, "").encode("utf-8", "surrogateescape"))
        return raw.decode("utf-8", "replace")
    return d.get("ID_FS_TYPE", ""), plain("ID_FS_LABEL_ENC"), plain("ID_FS_UUID_ENC"), d.get("ID_PART_TABLE_TYPE", ""), d.get("ID_FS_UUID_SUB", "")


def volumes_on(rec, dev, name, label, words, room=MOST):
    """The volumes on a device the helper opened: one, or one for each partition (a disk of a
    virtual machine). `words` gets what does not show."""
    fstype, fslabel, uuid, table, sub = looks_like(dev)
    if fstype or not table:
        return [{"name": name, "path": dev, "fstype": fstype, "label": fslabel or label, "uuid": uuid, "size": dev_size(dev), "sub": sub, "mountpoints": mounted_at(dev)}]
    rc, out, _ = set_run(["sfdisk", "-J", dev], timeout=20)
    out_, step = [], sector_of(dev) // 512
    try:
        rows = json.loads(out)["partitiontable"].get("partitions", [])
    except (ValueError, KeyError):
        rows = []
        words.append(f"{name}: its list of partitions cannot be read.")
    if len(rows) > room:
        words.insert(0, ONLY)
    for i, row in enumerate(rows[:room], 1):
        if str(row.get("type", "")).lower() in ("5", "f", "85"):
            continue
        try:
            part = open_map(rec, "part", [f"0 {int(row['size']) * step} linear {number_of(dev)} {int(row['start']) * step}"])
        except (Cannot, KeyError, ValueError):
            words.append(f"{name}:{i}: it could not be opened.")
            continue
        fstype, fslabel, uuid, _, sub = looks_like(part)
        out_.append({"name": f"{name}:{i}", "path": part, "fstype": fstype, "label": fslabel or f"{label} {i}", "uuid": uuid,
                     "size": dev_size(part), "sub": sub, "mountpoints": mounted_at(part)})
    return out_


def dev_size(dev):
    try:
        with open(f"/sys/dev/block/{number_of(dev)}/size") as f:
            return int(f.read()) * 512
    except (OSError, ValueError):
        return None


# -- the set as a whole
SET_KINDS = {"lvm": ("LVM2_member", read_lvm, lvm_plan), "raid": ("linux_raid_member", read_raid, raid_plan),
             "ldm": ("ldm", read_ldm, ldm_plan)}


def in_a_set(rec):
    """Whether this is a volume of a set, also one in a lock or in a disk of a virtual machine there."""
    kinds = {k[0] for k in SET_KINDS.values()}
    while rec and rec.get("inside"):
        rec = STATE["parts"].get(rec["inside"])
        if rec and rec["fstype"] in kinds:
            return True
    return False


def in_use_elsewhere(dev):
    """Whether something other than the helper holds this device."""
    d = f"/sys/class/block/{kname(dev)}/holders"
    return any(not our_holder(os.path.basename(n)) for n in listed(d))


def open_set(kind, rec):
    what = CONTAINERS[rec["fstype"]]["name"]
    if "member" not in rec:
        if in_use_elsewhere(rec["dev"]):
            return "server", SERVERS, []
        me = ask_drive(rec["disk"], (rec["dev"], "set"), lambda: quiet(SET_KINDS[kind][1], rec["dev"]))
        if me is NOT_YET:
            return "new", "Still reading this drive.", []
        if not me:
            if server_has(kind):           # it could be one of its own
                log(f"{what} {rec['id']}: its notes cannot be read, left alone")
                return "server", SERVERS, []
            if me is None:
                return NOT_READ[0], NOT_READ[2], []
            return "error", f"{what}: its notes on the drive cannot be read.", []
        why = server_knows(kind, me)
        if why:
            return "server", why, []
        rec.update(member=me, since=time.monotonic())
        if kind == "lvm" and not SWEEP["told"] and starts_groups():
            log("LVM on the server starts volume groups by itself (event_activation is not 0): it could start one of a USB drive")
            SWEEP["told"] = True
    me = rec["member"]
    mine = members_with(kind, me)
    rec["copy"] = [r["member"]["id"] for r in mine].count(me["id"]) > 1
    if rec["copy"]:
        return "error", "This drive is an exact copy of another one that is plugged in. Unplug one of the two.", []
    first, hides, slow = next((r for r in mine if r["volumes"]), mine[0]), "", False
    try:
        here, needed, build = SET_KINDS[kind][2](first, mine)
        if first.get("old") and not first["volumes"]:       # the volumes belong to a drive they lie on
            first = next((r for r in mine if not r.get("old")), first)
            here, needed, build = SET_KINDS[kind][2](first, mine)
        if first["volumes"] and first.get("old"):
            return "error", f"This drive is newer than {first['drive']} of the same set, which is open now. Eject both, then plug in only this one.", []
        if here < needed and not first["volumes"] and time.monotonic() - max(r["since"] for r in mine) < SETTLE:
            return "new", "Waiting for the other drives of this set.", []
        if build is None:
            return "set-incomplete", "Part of a set over several drives. Plug in the others too.", []
        SET_TIME.until = time.monotonic() + SET_LIMIT
        for r in mine:
            set_time(0)
            ok, err = (True, "") if r.get("kept") else set_ro(r["dev"], True)
            if not ok:
                return "error", "Could not protect the drive before opening it: " + clean(err)[:120], []
            r["kept"] = True
        if first["volumes"] and kind == "raid":                     # open already: nothing to add
            hides, volumes, state = first["hides"], first["volumes"], "volumes"
            message = " ".join(x for x in (of_its(here, needed), hides) if x)
        else:
            state, message, volumes, hides = said(what, here, needed, *build())
    except Missing:
        state, volumes = "set-incomplete", []
        message = f"{what}: {here} of its {needed} drives {'is' if here == 1 else 'are'} here, and that is not enough. Plug in the others too."
    except TooSlow:
        log(f"{what} {rec['id']}: not put together in {SET_LIMIT:.0f} s")
        slow, state, message, volumes = True, NOT_READ[0], NOT_READ[2], []
        if len(mine) == 1:                             # of several it is not known which one hangs
            drive_is_silent(rec["disk"])
    except Cannot as e:
        state, message, volumes = "unsupported", str(e), []
    except (KeyError, TypeError, ValueError, IndexError, AttributeError, ZeroDivisionError, OSError, struct.error) as e:
        log(f"{what} {rec['id']}: {type(e).__name__} {e}")
        state, message, volumes = "error", f"{what}: its notes on the drive cannot be read.", []
    finally:
        SET_TIME.until = None
    if state != "volumes" and first["volumes"]:          # this one does not fit the open ones: they stay
        return state, message, []
    if state != "volumes":
        close_layers(first, gone=slow)                 # (never wait for a drive that does not answer)
    key = f"{kind}:{me['set'] or first['member']['set']}"
    for r in mine:
        if state == "volumes" and ("set", key) not in r["layers"]:
            r["layers"].insert(0, ("set", key))
        if r is not first:
            r.update(state=state, volumes=[], message=message if state != "volumes" else r.get("old") or f"Part of a set with {first['drive']}. The files are shown there.")
    first.update(state=state, message=message, volumes=volumes, hides=hides)
    return rec["state"], rec["message"], rec["volumes"]


def members_with(kind, me):
    """The drives here of the same set, in the order they came. A drive of a volume group may have
    no notes of the group: the others name it."""
    every = [r for r in STATE["parts"].values() if r.get("member") and r["fstype"] == SET_KINDS[kind][0] and r["state"] != "ejected"]
    if kind != "lvm":
        return [r for r in every if r["member"]["set"] == me["set"]]

    want = me["set"] or next((r["member"]["set"] for r in every if me["id"] in pv_ids(r["member"]["vg"])), None)
    if want is None:
        return [r for r in every if r["member"] is me]
    listed_ = set().union(*(pv_ids(r["member"]["vg"]) for r in every if r["member"]["set"] == want))
    return [r for r in every if r["member"]["set"] == want or (r["member"]["set"] is None and r["member"]["id"] in listed_)]


ONLY = f"Only the first {MOST} volumes are shown."


def set_word(rec):
    """One word for the set a drive belongs to, made of the set's id; None: of no set (known yet)."""
    if "member" not in rec:
        return rec.get("set")                      # Btrfs has its own word (`btrfs_look`)
    kind = next(k for k, v in SET_KINDS.items() if v[0] == rec["fstype"])
    known = rec["member"]["set"] or next((r["member"]["set"] for r in members_with(kind, rec["member"]) if r["member"]["set"]), None)
    return known and hashlib.sha256(f"{kind}:{known}".encode()).hexdigest()[:16]


def of_its(here, needed):
    return f"{here} of its {needed} drives {'is' if here == 1 else 'are'} here." if here < needed else ""


def said(what, here, needed, volumes, words, missing):
    """(state, message, volumes, what does not show)"""
    if not volumes and missing:
        raise Missing()
    text = []
    first, shown = {}, []
    for v in volumes:              # Btrfs: the kernel takes two with one number (a snapshot, a copy) for one
        one = first.setdefault((v["uuid"], v["sub"]), v) if v["fstype"] == "btrfs" else v
        if one is v:
            shown.append(v)
        else:
            words = words + [f"{v['name']} is a copy of {one['name']} and is not shown."]
    volumes = shown
    if missing:
        text.append(f"Not shown until the others are plugged in: {', '.join(missing[:5])}{' and more' if len(missing) > 5 else ''}.")
    if len(volumes) > MOST and ONLY not in words:
        words = [ONLY] + words
    if not volumes and words:
        raise Cannot(f"{what}. " + " ".join(words[:5]))
    if not volumes:
        raise Cannot(f"{what} with no volumes in it.")
    hides = " ".join(text + words[:5])
    return "volumes", " ".join(x for x in (of_its(here, needed), hides) if x), volumes[:MOST], hides


def close_set(name, gone):
    """Close every volume of a set, wherever they are shown, as one of its drives goes."""
    mine = [r for r in STATE["parts"].values() if ("set", name) in r.get("layers", [])]
    first = next((r for r in mine if r["volumes"]), None)
    if first:
        inner = sorted((r for r in STATE["parts"].values() if r["id"].startswith(first["id"] + "/")), key=lambda r: -r["id"].count("/"))
        shown = [r for r in inner if r.get("path") and is_mount(r["path"])]
        users = [] if gone else sorted({u for r in shown for u in users_of(r)})
        if users:
            return False, users
        for r in inner:
            if r in shown:
                if gone:
                    run(["umount", *gone_words(r), r["path"]], timeout=30)
                    try:
                        os.rmdir(r["path"])
                    except OSError:
                        pass
                else:
                    ok, users = close_target(r)
                    if not ok:
                        return False, users
                r.update(path=None, state="closed", message="Closed.")
            ok, users = close_layers(r, gone)
            if not ok:
                return False, users
            r["dead"] = True
        while first["layers"] and first["layers"][-1] != ("set", name):
            kind, layer = first["layers"][-1]
            ok, users = CLOSERS[kind](layer, gone)
            if not ok:
                return False, users
            first["layers"].pop()
    for r in mine:
        r["volumes"] = []
        r["layers"] = [l for l in r["layers"] if l != ("set", name)]
        # the drives that stay: after Eject closed too; after one was pulled out, looked at again
        r.update(state="new", message="") if gone else r.update(state="closed", message="Closed together with another drive of its set. Safe to unplug after Eject. To open it again, unplug it and plug it in again.")
    return True, []


OPENERS.update({t: (lambda rec, kind=k: open_set(kind, rec)) for k, (t, _, _) in SET_KINDS.items()})
CLOSERS.update({"map": close_map, "array": close_array, "set": close_set})
OPENERS["zfs_member"] = look_at_zfs
# ==== end of 4-sets ====


# ==== locks ====
# A partition locked with a password (LUKS, BitLocker). It is opened READ-ONLY with cryptsetup and
# the password or recovery key the owner types, as a device map with a name of our own; what is
# inside is then looked at like a partition. The secret comes in one request, goes to cryptsetup
# through a pipe and is dropped: never in a command line, the log, an answer or a file.
LOCK_WAIT = 120                  # seconds a password check may take
EOW = bytes.fromhex("3b4da89280dd0e4d9e4eb1e3284eaed8")     # BitLocker's mark of a drive locked bit by bit
LOCK_MEMORY = 2 << 20            # KiB: a lock that asks for more to check its password is refused
MISS_MAX, MISS_SPAN = 6, 60      # wrong tries of one drive in so many seconds, then a short wait
UNLOCKING = threading.Lock()     # one password check at a time (taken before LOCK, never inside it)
LOCKS_LEFT = {}                  # locks of drives that are gone and could not be closed: name -> when to try again
SYS_BLOCK = "/sys/block"
LOCK_WORDS = {
    "luks": "This drive is locked (LUKS). Unlock it with its password to look at it here. It opens read-only.",
    "bitlocker": "This drive is locked with BitLocker. Unlock it to look at it here. It opens read-only.",
    "damaged": "This drive is locked, and the part that says how to open it is damaged or cannot be read.",
    "luks-kind": "This drive is locked in a way TidyDrive can't open. Open it on the computer it came from.",
    "luks-key": "This drive opens only with a security key or on its own computer. "
                "Add a password to it there, then plug it in again.",
    "luks-empty": "This drive is locked, and it holds no password that could open it. Its key may be kept somewhere else.",
    "luks-half": "The lock of this drive was being changed, and that was not finished. "
                 "Finish it on the computer it came from, then plug it in again.",
    "memory": "Checking the password of this drive needs more memory than TidyDrive may use on the server.",
    "bitlocker-damaged": "The part of this drive that says how to open its lock is damaged. Unlock it on Windows, "
                         "which can use a second copy of it.",
    "bitlocker-half": "Windows has not finished locking or unlocking this drive. Plug it into Windows, "
                      "wait until BitLocker is done, then plug it in again.",
    "bitlocker-open": "BitLocker is paused on this drive, and TidyDrive can't open it like that. On Windows, "
                      "resume BitLocker or turn it off, then plug it in again.",
    "bitlocker-kind": "This drive is locked with a kind of BitLocker that TidyDrive can't open. Unlock it on Windows.",
    "bitlocker-tpm": "This drive is locked with BitLocker and opens only on its own computer. "
                     "Add a password or a recovery key there, then plug it in again.",
    "bitlocker-card": "This drive is locked with BitLocker and opens only with a smart card or a key file. "
                      "Add a password or a recovery key on Windows, then plug it in again.",
    "no-program": "This drive is locked. The program that opens locked drives isn't installed on the server yet. "
                  "Then plug the drive in again.",
}


def wipe(buf):
    buf[:] = bytes(len(buf))


def feed(cmd, secret, timeout):
    """Run a command with `secret` (bytes) on its standard input. (exit code, error text)"""
    try:
        p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    except (FileNotFoundError, PermissionError):
        return 127, ""
    try:
        err = p.communicate(input=secret, timeout=timeout)[1]
        return p.returncode, err.decode(errors="replace")
    except subprocess.TimeoutExpired:
        p.kill()                                # its map may only be closed once it has ended
        try:
            p.wait(5)
        except subprocess.TimeoutExpired:
            pass
        return 124, ""


def luks_ways(f):
    """What a LUKS header says: {"unlock": what opens it, "words": why nothing here does,
    "memory": KiB the password check needs, "slots": the ones to try, when not all may be}."""
    f.seek(0)
    head = f.read(4096)
    if head[:8] == b"LUKS\xba\xbe\x00\x01":
        used = any(struct.unpack_from(">I", head, 208 + 48 * i)[0] == 0x00AC71F3 for i in range(8))
        return {"unlock": ["password"]} if used else {"words": "luks-empty"}
    text, newest = None, -1
    for at in [0] + [0x4000 << i for i in range(9)]:       # two copies; cryptsetup takes the newer good one
        f.seek(at)
        head = bytearray(f.read(4096))
        if len(head) < 4096 or head[:6] != (b"SKUL\xba\xbe" if at else b"LUKS\xba\xbe") or head[6:8] != b"\0\2":
            continue
        size, count = struct.unpack_from(">2Q", head, 8)
        if not 16384 <= size <= 4 << 20 or (at and size != at) or count <= newest:
            continue
        said, head[448:512] = bytes(head[448:512]), bytes(64)
        body = f.read(size - 4096)
        sum_ = hashlib.new(bytes(head[72:104]).split(b"\0")[0].decode("ascii"), bytes(head) + body).digest()
        if said[:len(sum_)] == sum_:
            text, newest = body.split(b"\0")[0], count
    if text is None:
        return {"words": "damaged"}
    d = json.loads(text)
    needs = d["config"].get("requirements", {}).get("mandatory", [])
    segments = d["segments"].values()
    if any("reencrypt" in n for n in needs) or any("backup" in str(s.get("flags")) for s in segments):
        return {"words": "luks-half"}
    if needs or not segments or any(s["type"] != "crypt" or s.get("integrity") for s in segments):
        return {"words": "luks-kind"}
    slots = {k for g in d["digests"].values() if g["segments"] for k in g["keyslots"]}
    slots = {k: d["keyslots"][k] for k in slots if d["keyslots"][k]["type"] == "luks2"
             and d["keyslots"][k].get("priority") != 0}
    by = {}                                                 # slot -> what a program noted of it
    for t in d["tokens"].values():
        for k in t["keyslots"]:
            by.setdefault(k, set()).add(t["type"])
    hard = {"systemd-tpm2", "systemd-fido2", "systemd-pkcs11", "clevis"}
    open_ = {k: s for k, s in slots.items() if not by.get(k, set()) & hard}
    if not open_:
        return {"words": "luks-key" if slots else "luks-empty"}
    fit = {k: s for k, s in open_.items() if int(s["kdf"].get("memory", 0)) <= LOCK_MEMORY}
    if not fit:
        return {"words": "memory"}
    key = {k for k in fit if "systemd-recovery" in by.get(k, set())}
    ways = {"unlock": (["password"] if set(fit) - key else []) + (["recovery-key"] if key else []),
            "memory": max(int(s["kdf"].get("memory", 0)) for s in fit.values())}
    if any(int(s["kdf"].get("memory", 0)) > LOCK_MEMORY for s in slots.values()):
        ways["slots"] = [str(n) for n in sorted(int(k) for k in fit)]       # cryptsetup would stop at the big one
    return ways


def bitlocker_ways(f):
    """The same of a BitLocker drive. Of its three copies cryptsetup 2.7 reads the first only."""
    f.seek(0)
    boot = f.read(512)
    if boot[:3] == b"\xeb\x52\x90":             # the first BitLocker, of Windows Vista
        return {"words": "bitlocker-kind"}
    if boot[160:176] == EOW:
        return {"words": "bitlocker-half"}
    f.seek(struct.unpack_from("<Q", boot, 440 if boot[3:11] == b"MSWIN4.1" else 176)[0])
    meta = f.read(65536)
    if len(meta) < 112 or meta[:8] != b"-FVE-FS-":
        return {"words": "bitlocker-damaged"}
    version, *state = struct.unpack_from("<3H", meta, 10)
    size, _, start = struct.unpack_from("<3I", meta, 64)
    if version != 2:
        return {"words": "bitlocker-kind"}
    if not 48 <= start <= size <= len(meta) - 64:
        return {"words": "bitlocker-damaged"}
    if state != [4, 4]:
        return {"words": "bitlocker-half"}
    if not 0x8000 <= struct.unpack_from("<H", meta, 100)[0] <= 0x8005:
        return {"words": "bitlocker-kind"}
    kinds, pos = set(), 64 + start
    while pos + 8 <= 64 + size:
        length, what, value = struct.unpack_from("<3H", meta, pos)
        if length < 8:
            break
        if what == 2 and value == 8 and length >= 36:
            kinds.add(struct.unpack_from("<H", meta, pos + 34)[0])
        pos += length
    if 0 in kinds:                              # protection paused: cryptsetup 2.7 refuses it whatever the key
        return {"words": "bitlocker-open"}
    ways = [w for k, w in ((0x2000, "password"), (0x0800, "recovery-key")) if k in kinds]
    if ways:
        return {"unlock": ways}
    return {"words": "bitlocker-tpm" if kinds & {0x0100, 0x0500} else
            "bitlocker-card" if kinds & {0x0200, 0x1000} else "bitlocker-kind"}


def lock_ways(rec):
    """What would open the lock, read from the drive. Only by `ask_drive`: it can hang."""
    ways = luks_ways if rec["fstype"] == "crypto_LUKS" else bitlocker_ways
    if not os.path.exists(rec["dev"]):
        return {"words": "damaged"}
    with open(rec["dev"], "rb") as f:
        try:
            return ways(f) or {"words": "damaged"}
        except (TypeError, KeyError, AttributeError, RecursionError, ValueError, IndexError, OverflowError, struct.error):
            return {"words": "damaged"}         # a made-up header


def dm_maps():
    """Every device map: name -> its kernel name, its uuid, read-only or not, and what it lies on."""
    out = {}
    try:
        names = [n for n in os.listdir(SYS_BLOCK) if n.startswith("dm-")]
    except OSError:
        return out
    for n in names:
        d = os.path.join(SYS_BLOCK, n)

        def word(p):
            with open(os.path.join(d, p)) as f:
                return f.read().strip()
        try:
            under = [s for s in os.listdir(os.path.join(d, "slaves")) if os.path.exists(os.path.join(d, "slaves", s))]
            out[word("dm/name")] = {"dm": n, "uuid": word("dm/uuid"), "ro": word("ro") == "1", "on": under,
                                    "size": int(word("size")) * 512}
        except (OSError, ValueError):
            pass
    return out


def is_lock(m):
    return m["uuid"].startswith(("CRYPT-LUKS", "CRYPT-BITLK"))


def lock_names(rec):
    """The names our map of this partition may have: by its place, as a cloned drive has the same
    number. The later ones are for when somebody else has a map of the first name."""
    base = MINE + "lock-" + hashlib.sha256(rec["id"].encode()).hexdigest()[:20]
    return [base, base + "-2", base + "-3"]


def our_lock(rec, maps):
    """Our open map of this partition: by its name, and only if it is a lock, read-only, and lies
    on this very partition."""
    dev = kname(rec["dev"])
    number = rec["uuid"].replace("-", "") if rec["fstype"] == "crypto_LUKS" else ""
    for name in lock_names(rec):
        m = maps.get(name)
        if m and is_lock(m) and m["ro"] and m["on"] == [dev] and number in m["uuid"]:
            return name
    return None


def maps_above(dev, maps):
    """The maps of ours that lie on a device, through others of ours, the lowest first; with the
    device itself when it is a map. Maps that are not ours are left out, with all on them."""
    name = os.path.basename(dev)
    out = [name] if name in maps else []
    under = {maps[name]["dm"] if out else os.path.basename(os.path.realpath(dev))}
    while under:
        more = [n for n, m in maps.items() if n.startswith(MINE) and n not in out and under & set(m["on"])]
        out += more
        under = {maps[n]["dm"] for n in more}
    return out


def mounted_from(sources):
    """Every place these are mounted at, in the order they were."""
    out = []
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                a, b = line.split(" - ", 1)
                if unescape(b.split()[1]) in sources:
                    out.append(unescape(a.split()[4]))
    except (OSError, IndexError, ValueError):
        pass
    return out


def mounted_above(dev):
    """Every place a device is mounted at, itself or through maps of ours that lie on it (a write
    guard, say). `dev`: its path, as /dev/sdb1 or /dev/mapper/NAME."""
    return mounted_from({dev} | {"/dev/mapper/" + n for n in maps_above(dev, dm_maps())})


def inside_lock(name):
    """What an open lock holds, as a volume. Its name may be in any old code page: blkid writes
    odd bytes as \\xNN in the _ENC lines."""
    path = "/dev/mapper/" + name
    rc, out, _ = run(["blkid", "-p", "-o", "udev", path], timeout=20)
    said = dict(line.split("=", 1) for line in out.splitlines() if "=" in line) if rc == 0 else {}

    def text(k):
        raw = said.get(k, "").encode("utf-8", "replace")
        return re.sub(rb"\\x([0-9a-fA-F]{2})", lambda m: bytes([int(m[1], 16)]), raw).decode("utf-8", "replace")
    return {"name": "unlocked", "path": path, "fstype": said.get("ID_FS_TYPE", ""), "label": text("ID_FS_LABEL_ENC"),
            "uuid": text("ID_FS_UUID_ENC"), "size": dm_maps().get(name, {}).get("size"),
            "mountpoints": mounted_above(path)}


def open_lock(rec, key):
    """Open the lock with these bytes. (name of the map, None) or (None, refusal). Never under
    LOCK: the check of a password takes seconds."""
    def no(error, message):
        return None, {"ok": False, "error": error, "message": message}
    ok, _ = set_ro(rec["dev"], True)            # cryptsetup mends a spoiled header where it may write
    if not ok:
        return no("error", "Could not protect the drive before opening it.")
    maps = dm_maps()
    old = our_lock(rec, maps)                   # of a try that was cut off
    if old:
        if not close_lock(old, False)[0]:
            return no("busy", BUSY)
        maps = dm_maps()
    name = next((n for n in lock_names(rec) if n not in maps), None)
    if not name:
        return no("error", "Something on the server is in the way of opening this drive.")
    limits = ["setpriv", "--pdeathsig", "KILL", "choom", "-n", "800", "--", "prlimit", "--core=0",
              f"--as={(rec.get('lock_memory', 0) << 10) + (1 << 30)}", "--"]
    kind = ["--type", "luks", "--disable-external-tokens"] if rec["fstype"] == "crypto_LUKS" else ["--type", "bitlk"]
    end = time.monotonic() + LOCK_WAIT
    little = False
    for slot in rec.get("lock_slots") or [None]:            # one by one when one of them is too big
        rc, err = feed(limits + ["cryptsetup", "open"] + kind + ([f"--key-slot={slot}"] if slot else [])
                       + ["--readonly", "--batch-mode", "--key-file=-", rec["dev"], name],
                       key, max(1, end - time.monotonic()))
        # Where OpenSSL does the sums, too little memory is an exit of 1 with these words.
        short = rc == 1 and rec.get("lock_memory", 0) > 0 and "Keyslot open failed" in err
        little = little or short
        if rc != 2 and not short:
            break
    maps = dm_maps()
    if rc == 0 and our_lock(rec, maps) == name:
        return name, None
    if name in maps:                            # cut off, or the drive was pulled out: never left open
        close_lock(name, True)
    if rc == 0:
        log(f"lock of {rec['id']} opened, but not as it should be; closed again")
        return no("error", "The drive could not be opened. Unplug it and plug it in again.")
    # cryptsetup 2.7 ends with 1, without a word, for a wrong BitLocker key in the last slot it tried.
    if not little and (rc == 2 or (rc == 1 and rec["fstype"] == "BitLocker" and not err.strip())):
        return no("wrong-password", "That is not the right password. Nothing was changed.")
    # Its words name only the device; still never written when the secret is in them.
    log(f"lock of {rec['id']} not opened: exit {rc} " + ("" if bytes(key) in err.encode() else err.strip()[:200]))
    if rc == 127:
        return no("unsupported", LOCK_WORDS["no-program"])
    if little or rc in (3, 137) or rc < 0:
        return no("error", "The server did not have enough free memory to check the password. Try again later.")
    if rc == 124:
        return no("error", "Checking the password took too long. Try again, or replug the drive.")
    if rc == 5:
        return no("busy", "Something on the server is using this drive. Try again in a moment.")
    return no("unsupported", LOCK_WORDS["luks-kind" if rec["fstype"] == "crypto_LUKS" else "bitlocker-kind"])


def drop_map(name):
    rc, _, _ = run(["dmsetup", "remove", "--force", "--deferred", name], timeout=15)
    if rc != 0:
        log(f"the map {name} of a drive that is gone could not be closed: exit {rc}")
    return rc == 0


def close_lock(name, gone):
    m = dm_maps().get(name)
    if not m or not is_lock(m):
        return True, []
    if gone:                                    # every read of it fails at once; it goes with its last user
        drop_map(name)                          # when that fails: sweep_locks tries again
        return True, []
    rc, _, _ = run(["cryptsetup", "close", name], timeout=60)
    if rc == 0 or name not in dm_maps():
        return True, []
    return False, dev_users(["/dev/mapper/" + name])


def open_locked(rec):
    """The opener of a locked partition: takes over the map of before a restart, or says what
    would open it. It opens none itself."""
    kind = "luks" if rec["fstype"] == "crypto_LUKS" else "bitlocker"
    if not set_ro(rec["dev"], True)[0]:
        return "error", "Could not protect the drive before looking at it.", []
    name = our_lock(rec, dm_maps())
    if not name:
        ways = ask_drive(rec["disk"], (rec["dev"], "lock"), lambda: lock_ways(rec))
        if ways is NOT_YET:
            return "new", "Still reading this drive.", []
        if not ways:
            return NOT_READ[0], NOT_READ[2], []
        if ways.get("unlock") and not shutil.which("cryptsetup"):
            return "locked", LOCK_WORDS["no-program"], []
        rec.update(unlock=ways.get("unlock", []), lock_memory=ways.get("memory", 0), lock_slots=ways.get("slots"))
        return ("needs-password", LOCK_WORDS[kind], []) if rec["unlock"] else ("locked", LOCK_WORDS[ways["words"]], [])
    add_layer(rec, "lock", name)
    return "volumes", "", [inside_lock(name)]


def lock_key(fstype, kind, secret):
    """The bytes cryptsetup takes, or None and why not, in words."""
    if kind == "password":
        if any(c in secret for c in "\0\r\n"):
            return None, "The password has a line break in it."
        try:
            key = bytearray(secret, "utf-8")
        except UnicodeEncodeError:              # its text would name the sign
            return None, "The password has a sign that can't be used."
        return (key, "") if len(key) <= 1024 else (None, "The password is too long.")
    plain = re.sub(r"[\s\u2010-\u2015\u2212-]", "", secret)
    if fstype == "BitLocker":
        if not re.fullmatch(r"[0-9]{48}", plain):
            return None, "A BitLocker recovery key has 48 digits. Type all of them."
        groups = [plain[i:i + 6] for i in range(0, 48, 6)]
        for i, g in enumerate(groups, 1):       # each is a multiple of 11, so a slip shows at once
            if int(g) % 11 or int(g) >= 11 << 16:
                return None, f"There is a typing mistake in group {i} of the recovery key."
    else:
        plain = plain.lower()
        if not re.fullmatch(r"[cbdefghijklnrtuv]{64}", plain):
            return None, "The recovery key of this drive has 64 letters. Type all of them."
        groups = [plain[i:i + 8] for i in range(0, 64, 8)]
    return bytearray("-".join(groups), "ascii"), ""


def unlock(req):
    """{"op":"unlock","part":ID,"kind":"password"|"recovery-key","secret":"..."}: the list on success."""
    secret, kind, ref = req.pop("secret", None), req.get("kind"), req.get("part")
    if not isinstance(secret, str) or not secret or kind not in ("password", "recovery-key") or not isinstance(ref, str):
        return {"ok": False, "error": "bad-field", "message": "Type the password or the recovery key."}
    if not UNLOCKING.acquire(blocking=False):
        return {"ok": False, "error": "busy", "message": "Another drive is being unlocked. Try again in a moment."}
    rec = key = name = None
    try:
        with LOCK:
            found = find_part(ref)
            if not found:
                return {"ok": False, "error": "unknown", "message": "That drive isn't connected."}
            if found["state"] != "needs-password":
                return {"ok": False, "error": "not-locked", "message": "This drive isn't waiting for a password."}
            if kind not in found["unlock"]:
                return {"ok": False, "error": "bad-field", "message": "This drive doesn't open with a "
                        + ("password. Use its recovery key." if kind == "password" else "recovery key. Use its password.")}
            now = time.monotonic()
            misses = found["misses"] = [t for t in found.get("misses", []) if now - t < MISS_SPAN]
            if len(misses) >= MISS_MAX:
                return {"ok": False, "error": "too-many-tries", "message": "Too many wrong tries. Wait "
                        f"{int(MISS_SPAN - (now - misses[0])) + 1} seconds, then try again."}
            key, wrong = lock_key(found["fstype"], kind, secret)
            odd = not secret.isascii()
            del secret
            if key is None:
                return {"ok": False, "error": "wrong-password", "message": wrong}
            rec = found
            rec["unlocking"] = True             # Eject waits for it
        name, refused = open_lock(rec, key)
        wipe(key)
        with LOCK:
            if STATE["parts"].get(rec["id"]) is not rec:
                if name:
                    close_lock(name, True)
                    name = None
                return {"ok": False, "error": "gone", "message": "The drive was unplugged."}
            if refused:
                if refused["error"] == "wrong-password":
                    rec["misses"].append(time.monotonic())
                    if kind == "recovery-key":
                        refused["message"] = "That is not the recovery key of this drive. Nothing was changed."
                    elif odd and rec["fstype"] == "BitLocker":      # cryptsetup 2.7 hashes these wrongly
                        refused["message"] += (" The server can't check a BitLocker password with signs like \u00a3 "
                                               "or \u00e9 yet: use the recovery key.")
                return refused
            volumes = [inside_lock(name)]
            add_layer(rec, "lock", name)
            name = None                         # from here on Eject closes it
            rec.update(state="volumes", message="", misses=[], volumes=volumes)
            log(f"unlocked read-only {rec['id']}")
            try:
                reconcile()                     # opens what is inside
            except Exception as e:              # the next look does it
                log(f"reconcile error: {e}")
            return view()
    except Exception as e:                      # its text could hold a piece of the secret
        log(f"unlock failed: {type(e).__name__}")
        if name:
            close_lock(name, True)
        return {"ok": False, "error": "error", "message": "The drive could not be unlocked."}
    finally:
        if rec:
            rec["unlocking"] = False
        if key:
            wipe(key)
        UNLOCKING.release()


def sweep_locks():
    """Closes locks of ours whose drive is gone and that nothing else closed: at the start (it was
    unplugged while the helper was down) and at every look, as closing one can fail."""
    if UNLOCKING.locked():                      # one that is just being made looks the same
        return
    maps = dm_maps()
    known = {name for r in STATE["parts"].values() for kind, name in r.get("layers", []) if kind == "lock"}
    left = {n for n, m in maps.items() if n.startswith(MINE + "lock-") and is_lock(m) and not alive(m["dm"])} - known
    for name in set(LOCKS_LEFT) - left:
        del LOCKS_LEFT[name]
    for name in left:
        if time.monotonic() < LOCKS_LEFT.get(name, 0):
            continue
        above = mounted_above("/dev/mapper/" + name)
        for mp in reversed(above + mounted_from(set(above))):       # what shows such a place goes first
            run(["umount", "-l", mp], timeout=30)
            if mp.startswith(CONF["root"] + "/"):
                try:
                    os.rmdir(mp)
                except OSError:
                    pass
        done = [drop_map(n) for n in reversed(maps_above("/dev/mapper/" + name, maps))]
        for n in set(maps_above("/dev/mapper/" + name, maps)) - set(dm_maps()):
            try:                                # a map made without udev leaves its name behind
                os.unlink("/dev/mapper/" + n)
            except OSError:
                pass
        LOCKS_LEFT[name] = time.monotonic() + 60                    # each try may take seconds
        if all(done):
            log(f"closed the lock {name} (drive gone)")


def check_programs():
    for program, package in (("cryptsetup", "cryptsetup-bin"), ("dmsetup", "dmsetup")):
        if not shutil.which(program):
            print(f"{program} is not installed (package {package}): drives with a password stay locked.")


OPENERS.update({"crypto_LUKS": open_locked, "BitLocker": open_locked})
CLOSERS["lock"] = close_lock


def fuser_names(text):
    """Program names from `fuser -v` output (lines ending: USER PID ACCESS COMMAND)."""
    names = set()
    for line in text.splitlines():
        t = line.split()
        if len(t) >= 4 and t[-3].isdigit():
            names.add(t[-1])
    return names


def busy_users(target):
    _, out, err = run(["fuser", "-vm", target], timeout=15)
    return sorted(n for n in fuser_names(out + err) if n != "kernel")


def do_umount(target):
    run(["sync", "-f", target], timeout=120)
    rc, _, err = run(["umount", target], timeout=120)
    if rc != 0:
        return False, busy_users(target) or [clean(err.strip())]
    try:
        os.rmdir(target)
    except OSError:
        pass
    return True, []


def windows_hibernated(target):
    """True if Windows hibernated / Fast Startup left this NTFS volume (ntfs3 doesn't check).
    None if it could not be checked. The name is the drive's: a link is not followed, and
    a pipe or a device of that name is not read."""
    def look():
        top = os.open(target, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
        try:
            for name in os.listdir(top):
                if name.lower() == "hiberfil.sys":
                    if not stat.S_ISREG(os.stat(name, dir_fd=top, follow_symlinks=False).st_mode):
                        return None
                    f = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY | os.O_CLOEXEC,
                                dir_fd=top)
                    try:
                        if not stat.S_ISREG(os.fstat(f).st_mode):
                            return None
                        return os.read(f, 4).lower() in (b"hibr", b"wake", b"rstr")
                    finally:
                        os.close(f)
            return False
        finally:
            os.close(top)
    return within(10, look)


# ------------------------------------------------------------------- health
def health(dev):
    out = ""
    for extra in ([], ["-d", "sat"]):
        _, out, _ = run(["smartctl", "-H", "-A"] + extra + [dev], timeout=10)
        if "ID#" in out or "test result:" in out or "SMART Health Status" in out:
            break
    attrs = {}
    for line in out.splitlines():
        m = re.match(r"\s*(\d+)\s+\S+\s+0x\w+\s+\d+\s+\d+\s+\d+\s+\S+\s+\S+\s+\S+\s+(\d+)", line)
        if m:
            attrs[int(m.group(1))] = int(m.group(2))
    bad = attrs.get(5, 0) + attrs.get(197, 0) + attrs.get(198, 0)
    if re.search(r"test result: FAILED|SMART Health Status: (?!OK)", out):
        return {"state": "bad", "text": "Disk reports it is failing. Copy data off now."}
    if bad:
        return {"state": "warn", "text": f"{bad} damaged sectors. Copy data off soon."}
    if "PASSED" in out or attrs:
        return {"state": "good", "text": "Healthy", "hours": attrs.get(9)}
    return {"state": "unknown", "text": "Health unknown"}


# ---------------------------------------------------------------- reconcile
def look_at(p, pid, inside, disk, theirs, deny, mounts, seen):
    """One partition, or a volume inside one: open it if it is new, note what became of it."""
    seen.add(pid)
    disk["parts"].append(pid)
    rec = STATE["parts"].get(pid)
    if rec is None or rec.get("dead") or is_back(rec):     # "dead": closed with its set, which opens again, or `late_answer`
        rec = {"id": pid, "uuid": p.get("uuid") or "", "disk": disk["id"], "dev": p["path"],
               "name": p["name"], "label": p.get("label") or "", "fstype": p.get("fstype") or "",
               "size": p.get("size"), "state": "new", "message": "", "path": None,
               "drive": f"{disk.get('model') or 'the drive'} ({disk.get('serial') or disk['name']})",
               "inside": inside, "partuuid": p.get("partuuid") or "", "layers": [], "volumes": [],
               "parttype": p.get("parttype") or "", "bare": bool(p.get("bare")), "locked": bool(p.get("locked"))}
        STATE["parts"][pid] = rec
    p = known(p, rec, disk, theirs)
    if p:
        look_at_one(p, rec, disk, theirs or (rec["state"] == "new" and server_part(p)), deny, mounts)
    for v in rec["volumes"]:
        look_at(dict(v, children=[]), f"{pid}/{v['name']}", pid, disk, used_by_pve(dict(v, children=[])),
                deny, mounts, seen)


def look_at_one(p, rec, disk, theirs, deny, mounts):
    pid = rec["id"]
    if rec.get("path") in STOPPED and rec["path"] in mounts:       # its reader is gone: only errors come from it
        close_stopped(rec["path"])
        close_layers(rec, gone=True)
        rec.update(state="error", path=None, message="The program that reads this drive stopped. Eject it and plug it in again.")
        return
    mps = put_right(rec, p, mounts)
    if rec.get("path") and rec["path"] in mounts:
        rec["state"] = "mounted-rw" if (mounts[rec["path"]]["rw"] and rec["fstype"] in RW_TYPES) else "mounted-ro"
        return
    if rec["state"] in MOUNTED:            # closed by someone else: don't reopen on our own
        rec.update(state="closed", path=None, message="Closed outside TidyDrive. Unplug and plug in again to reopen.")
        log(f"closed outside TidyDrive: {pid}")
        return
    if rec["state"] != "new":
        return
    btrfs = rec["fstype"] == "btrfs" and btrfs_look(rec)
    if btrfs is NOT_YET:
        return waiting(rec)
    opening = bool(rec.get("disc") and rec.get("job"))     # a disc our own thread opens, or has just opened
    at = None if rec["fstype"] in CONTAINERS or rec.get("btrfs") or opening else (
        shown_at(rec, mps, mounts) or guarded_at(rec, mounts))
    if at and rec.get("disc") and not os.path.basename(at).startswith(safe_name(rec["label"], rec["uuid"], rec["name"])):
        log(f"another disc than before the restart: {pid}")
        let_go({"path": at}, mounts)
        at, mps = None, []
    if at:                                 # ours, from before a helper restart
        rec.update(path=at, message="",
                   state="mounted-rw" if (mounts[at]["rw"] and rec["fstype"] in RW_TYPES) else "mounted-ro")
        adopt_guard(rec, mounts[at])
        rec["incomplete"] = may_be_incomplete(rec, behind(rec, at), rec["state"] == "mounted-rw")
        log(f"adopted {pid} at {at}")
        return
    if not pve_ready():                    # can't yet tell if a VM owns it: wait
        return
    box = CONTAINERS.get(rec["fstype"])
    if theirs:
        rec.update(state="server", message="Part of the server's own storage. TidyDrive leaves it alone.")
    elif ids_of(p) & deny:
        rec.update(state="server", message="The server mounts this drive itself (/etc/fstab). TidyDrive leaves it alone.")
    elif p.get("beside"):
        rec.update(state="no-files" if rec["fstype"] in ("", "vfat") else "unsupported", message=BESIDE)
    elif not rec["fstype"]:
        state, message = no_format(rec)
        kind = state, "", message
        if message == NOTHING_KNOWN and not rec.get("disc"):
            kind = what_is_it(rec)
        if kind is not NOT_YET:
            rec["state"], rec["known_as"], rec["message"] = kind
            rec["no_device"] = kind is NO_DEVICE
    elif rec["fstype"] in NO_FILES:
        rec.update(state="no-files", message=NO_FILES[rec["fstype"]])
    elif box and rec["fstype"] not in OPENERS:
        rec.update(state=box["state"], message=box["message"])
    elif drive_looks(rec["disk"])["silent"]:       # do not wait for it once more
        rec.update(state=NOT_READ[0], message=NOT_READ[2])
    elif box:
        try:
            state, message, volumes = OPENERS[rec["fstype"]](rec)
        except Exception as e:                 # one odd drive must not stop the others
            log(f"the opener of {pid} failed: {type(e).__name__}")
            state, message, volumes = "error", "This drive could not be opened. Unplug it and plug it in again.", []
        rec.update(state=state, message=message, volumes=volumes)
        if state not in ("new", "server"):         # "new": asked again at the next look
            log(f"{box['name']} {pid}: {state}, {len(volumes)} volumes {message}")
    elif btrfs == "server":
        rec.update(state="server", message="The server has a drive with the same number (a copy, or one set with "
                                           "this one). TidyDrive leaves it alone.")
    elif opening:
        open_disc(rec)
    elif rec.get("btrfs") and all(m in mounts or m.startswith(RAW + "/") for m in mps):
        rec.update(state="set-incomplete", message="")         # `open_sets` goes on with it
    elif mps:
        rec.update(state="busy-elsewhere", message="Already opened by the server elsewhere ("
                   + clean(mps[0]) + "). TidyDrive won't touch it.")
    elif rec.get("disc"):
        open_disc(rec)
    else:
        ok, state, info = do_mount(rec, rw=False)
        if ok:
            rec.update(state=state, path=info, message=OPEN_WORDS.get(rec["fstype"], ""))
            log(f"opened read-only {pid} '{rec['label']}' at {info}")
        elif state != "new":                       # "new": the drive has not answered yet
            rec.update(state=state, path=None, message=info)
            log(f"could not open {pid}: {state} {info}")


def reconcile(devs=None):
    """Bring STATE in line with what is plugged in. Called every poll."""
    within(5, fail_lost_members)               # first: until then a look at a drive may hang
    devs = lsblk() if devs is None else devs
    LOOK_ROUND["until"] = time.monotonic() + LOOK_WAIT
    read_klog()
    plugged_anew(devs)
    for did in list(LOOKS):
        if did not in STATE["disks"]:            # just plugged in: nothing is known of it
            del LOOKS[did]
        late_answer(did)
    deny = fstab_denied()
    mounts = our_mounts()
    seen, disks = set(), {}
    devs, read = udev_read(devs)
    ask_dynamic(devs, read)
    foreign_btrfs(devs)
    for item in usb_disks(devs):
        d = item["disk"]
        did = disk_id(d)
        old = STATE["disks"].get(did, {})
        disks[did] = {
            "id": did, "dev": d["path"], "name": d["name"], "serial": (d.get("serial") or "").strip(),
            "model": (d.get("model") or "").strip(), "vendor": (d.get("vendor") or "").strip(),
            "size": d.get("size"), "server": item["server"],
            "health": old.get("health") or (health(d["path"]) if d["type"] != "rom" else dict(NO_HEALTH)), "parts": [],
            "read": read[did], "image": d["image"], "hold": d["hold"], "looks": d["looks"],
            "log": old["log"] if "log" in old else log_start(d),
            "rom": d["type"] == "rom", "seq": disc_seq(d) or old.get("seq"),
        }
        if d["type"] == "rom" and old and old.get("seq") != disks[did]["seq"]:
            disc_changed(did, mounts)
        if did not in STATE["disks"]:
            log(f"connected {did} {disks[did]['model']} {d['path']}")
        for p in item["parts"]:
            look_at(p, f"{did}/{p['name']}", None, disks[did], p["name"] in item["theirs"], deny, mounts, seen)
    open_sets(seen, mounts)
    # drives that vanished
    for pid, rec in sorted(STATE["parts"].items(), key=lambda x: -x[0].count("/")):    # inner ones first
        if pid in seen:
            continue
        if let_go(rec, mounts):
            log(f"unplugged WITHOUT eject: {pid} ('{rec['label']}')")
        answers = (LOOKS.get(rec["disk"]) or {}).get("answers", {})
        for q in [q for q in answers if q[0] == rec["dev"]]:
            del answers[q]                       # another partition may get this name
        del STATE["parts"][pid]
    for did in set(STATE["disks"]) - set(disks):
        log(f"disconnected {did}")
    for did in set(LOOKS) - set(disks):          # another drive in the same dock may have the same name
        del LOOKS[did]
    STATE["disks"] = disks
    save_plugs()
    tidy_sets()
    sweep_locks()


PROBES = {}          # path -> the thread that asks for its room
STOPPED = set()      # places where the program that shows a drive has stopped


def space(path):
    """Free/used bytes; gives up after 2 s so one dead drive can't freeze the list. A path that
    hangs is not asked again, nor waited for, until it has answered."""
    box = {}

    def probe():
        try:
            st = os.statvfs(path)
            box["v"] = (st.f_bavail * st.f_frsize, (st.f_blocks - st.f_bfree) * st.f_frsize)
        except OSError as e:
            if e.errno == errno.ENOTCONN:
                STOPPED.add(path)
    if path in PROBES and PROBES[path].is_alive():
        return None, None
    t = PROBES[path] = threading.Thread(target=probe, daemon=True)
    try:
        t.start()
    except RuntimeError:                         # no thread to be had now
        return None, None
    t.join(2)
    if not t.is_alive():
        PROBES.pop(path, None)
    return box.get("v", (None, None))


def format_name(fstype):
    known = FORMATS.get(fstype) or CONTAINERS.get(fstype)
    return known["name"] if known else UNREADABLE_KINDS.get(fstype, ("",))[0]


def view():
    out = []
    read_klog()
    offsets = time_offsets()
    for did, d in STATE["disks"].items():
        parts = []
        for pid in d["parts"]:
            r = STATE["parts"][pid]
            free, used = space(behind(r, r["path"])) if r["state"] in MOUNTED and r.get("path") else (None, None)
            if (free, used) == (0, 0):                 # the Mac (APFS) reader does not tell
                free = used = None
            ct_path = (CONF["ct_root"] + r["path"][len(CONF["root"]):]) if r.get("path") else None
            parts.append({"id": pid, "uuid": r["uuid"], "label": r["label"], "fstype": r["fstype"],
                          "size": r["size"], "free": free, "used": used,
                          "state": r["state"], "message": r["message"], "path": ct_path,
                          "can_allow_changes": may_change(r) and r["state"] == "mounted-ro",
                          "incomplete": r["state"] in MOUNTED and bool(r.get("incomplete")),
                          "read_errors": read_errors(r),             # FAT, exFAT: files may not show
                          "format": format_name(r["fstype"]) or r.get("known_as", ""),       # "" when not known
                          "inside": r.get("inside"),                 # the part this volume is in
                          "unlock": r.get("unlock", []) if r["state"] == "needs-password" else [],
                          "partuuid": r.get("partuuid", ""),
                          "set": set_word(r),                        # the same word on every drive of one set
                          # a drive of a set whose files are not the ones shown: "older" or "copy"
                          "unused": "copy" if r.get("copy") else "older" if r.get("old") and not r["volumes"] else "",
                          # words, when files of what is inside do not show ("" when only a drive is missing)
                          "hides": r.get("hides", "") if r["state"] == "volumes" and r["volumes"] else ""})
            if r.get("path") in offsets:                   # minutes east of UTC its local times are read with
                parts[-1]["time_offset_min"] = offsets[r["path"]]
        out.append({"id": did, "model": d["model"], "vendor": d["vendor"], "size": d["size"],
                    "health": d["health"], "can_eject": not d["server"] and not any(p["state"] == "server" for p in parts),
                    "parts": parts})
    return {"ok": True, "drives": out}


# ----------------------------------------------------------------- requests
def find_part(ref):
    """Accept a part id, or a filesystem UUID if exactly one partition has it."""
    if ref in STATE["parts"]:
        return STATE["parts"][ref]
    hits = [r for r in STATE["parts"].values() if ref and r["uuid"] == ref]
    return hits[0] if len(hits) == 1 else None


BUSY = "Still in use. Stop the running job, then try again."


def may_change(rec):
    """Changes only on a Windows format, and never on a volume inside a lock or a group."""
    return rec["fstype"] in RW_TYPES and not rec.get("inside")


def allow_changes(rec):
    if not may_change(rec):
        return {"ok": False, "error": "read-only-type", "message": "This kind of drive is opened read-only only."}
    if rec["state"] == "mounted-rw":
        return view()
    hib = windows_hibernated(rec["path"]) if rec["fstype"] == "ntfs" else False
    if hib is None:
        return {"ok": False, "error": "error", "message": "Couldn't check the drive safely. Try again, or replug it."}
    if hib:
        return {"ok": False, "error": "hibernated",
                "message": "Windows is still holding this drive (hibernate or Fast Startup). "
                           "Plug it into Windows, shut down fully (Shift + Shut down), then try again."}
    # A remount would not reach CT 100 (the read-only flag is locked there), so close and reopen.
    users = busy_users(rec["path"])
    if users:
        return {"ok": False, "error": "busy", "users": users, "message": BUSY}
    ok, users = do_umount(rec["path"])
    if not ok:
        return {"ok": False, "error": "busy", "users": users, "message": BUSY}
    rec.update(path=None)
    ok, state, info = do_mount(rec, rw=True)
    if ok:
        rec.update(state=state, path=info, message="")
        log(f"allow_changes {rec['id']}")
        return view()
    log(f"allow_changes refused {rec['id']}: {info}")
    ok2, state2, info2 = do_mount(rec, rw=False)        # put it back read-only
    rec.update(state=state2 if ok2 else state, path=info2 if ok2 else None,
               message="" if ok2 else info)
    return {"ok": False, "error": state, "message": info}


def read_only(rec):
    if rec["state"] == "mounted-ro" or rec["fstype"] not in RW_TYPES:
        return view()
    users = busy_users(rec["path"])
    if users:
        return {"ok": False, "error": "busy", "users": users, "message": BUSY}
    ok, users = do_umount(rec["path"])
    if not ok:
        return {"ok": False, "error": "busy", "users": users, "message": BUSY}
    ok, state, info = do_mount(rec, rw=False)
    rec.update(state=state, path=info if ok else None, message="" if ok else info)
    log(f"read_only {rec['id']}")
    return view() if ok else {"ok": False, "error": state, "message": info}


def eject(d):
    recs = [STATE["parts"][pid] for pid in d["parts"]]
    if d["server"] or (recs and all(r["state"] == "server" for r in recs)):
        return {"ok": False, "error": "server", "message": "Not a TidyDrive drive."}
    if any(r["state"] in ("server", "busy-elsewhere") for r in recs):
        return {"ok": False, "error": "in-use-by-server",
                "message": "The server is using part of this drive. TidyDrive won't eject it."}
    if any(r.get("unlocking") for r in recs):
        return {"ok": False, "error": "busy", "message": "This drive is being unlocked. Try again in a moment."}
    if any(r.get("job") for r in recs):
        return {"ok": False, "error": "busy", "users": [], "message": "Still reading this drive. Try again in a moment."}
    asked = (LOOKS.get(d["id"]) or {}).get("asked")
    if asked and not asked["done"].is_set():
        if not LOOKS[d["id"]]["silent"]:
            return {"ok": False, "error": "busy", "users": [], "message": "TidyDrive is still looking at this drive. Try again in a moment."}
        wrote = any(r["state"] == "mounted-rw" for r in recs)
        return {"ok": False, "error": "busy", "users": [], "message": "This drive does not answer, so TidyDrive cannot close it. Unplug it."
                + ("" if wrote else " Nothing was written to it.")}
    # fresh look at this one disk: nothing outside our folder may use it
    try:
        now = lsblk(d["dev"])
    except Exception as e:
        return {"ok": False, "error": "gone", "message": "Drive not found: " + clean(e)[:100]}
    if len(now) != 1 or disk_id(now[0]) != d["id"] or now[0].get("tran") != "usb":
        return {"ok": False, "error": "changed", "message": "The drive changed. Try again in a moment."}
    for n in walk(now[0]):
        for m in n.get("mountpoints") or []:
            if m and not m.startswith((CONF["root"] + "/", RAW + "/")):
                return {"ok": False, "error": "in-use-by-server",
                        "message": f"Also open at {clean(m)}. TidyDrive won't eject it."}
        if n is not now[0] and n.get("type") != "part" and not ours(n):
            return {"ok": False, "error": "in-use-by-server", "message": "Something on the server is using this drive."}
    try:
        with open("/proc/swaps") as f:
            swaps = f.read().split()
        if any(n["path"] in swaps for n in walk(now[0])):
            return {"ok": False, "error": "in-use-by-server", "message": "The server uses this drive for swap."}
    except OSError:
        pass
    sysdir = f"/sys/block/{d['name']}"
    holders = []
    for root, dirs, files in os.walk(sysdir, followlinks=False):
        if os.path.basename(root) == "holders":
            holders += [h for h in dirs + files if not our_holder(h)]
    if holders:
        return {"ok": False, "error": "in-use-by-server", "message": "Something on the server is using this drive."}
    if dev_users([n["path"] for n in walk(now[0])]):
        return {"ok": False, "error": "in-use-by-server", "message": "A program on the server has this drive open. TidyDrive won't eject it."}
    recs = recs + set_mates(recs)          # a set over several drives closes as one
    mounted = [r for r in recs if r.get("path") and is_mount(r["path"])]
    users = sorted({u for r in mounted for u in users_of(r)})
    if users:
        log(f"eject refused {d['id']}: busy {users}")
        return {"ok": False, "error": "busy", "users": users,
                "message": "Still in use. Stop the running job, then eject again."}
    for r in mounted:
        ok, u = close_target(r)
        if not ok:
            return {"ok": False, "error": "busy", "users": u,
                    "message": "Still in use. Stop the running job, then eject again."}
        r.update(path=None, state="closed", message="Closed.")
    for r in sorted(recs, key=lambda r: -r["id"].count("/")):        # inner ones first
        ok, u = close_layers(r)
        if not ok:
            return {"ok": False, "error": "busy", "users": u,
                    "message": "Still in use. Stop the running job, then eject again."}
    for r in recs:
        if r["id"] not in d["parts"]:
            r.update(state="set-incomplete", path=None)
    recs = [r for r in recs if r["id"] in d["parts"]]
    if d.get("rom"):
        return eject_disc(d, recs)
    if not exclusive_ok(d["dev"]):
        return {"ok": False, "error": "in-use-by-server", "message": "Something on the server still holds this drive. Closed, but not powered off."}
    for r in recs:
        r.update(state="ejected", message="Safe to unplug.")
    run(["blockdev", "--flushbufs", d["dev"]], timeout=30)
    try:
        again = lsblk(d["dev"])
    except Exception:
        again = []
    if len(again) != 1 or disk_id(again[0]) != d["id"] or again[0].get("tran") != "usb":
        log(f"eject {d['id']}: drive changed before power-off; skipped")
        return {"ok": True, "safe": True, "message": "Closed. Safe to unplug."}
    real = os.path.realpath(sysdir)
    spot = usb_spot(real)
    if "/usb" not in real:
        log(f"eject {d['id']}: not on USB any more ({real}); power-off skipped")
        return {"ok": True, "safe": True, "message": "Closed. Safe to unplug."}
    try:
        with open(os.path.join(sysdir, "device", "delete"), "w") as f:
            f.write("1")
    except OSError as e:
        log(f"eject {d['id']}: power-off step failed: {e}")
        return {"ok": True, "safe": True, "message": "Closed. Safe to unplug (the light may stay on)."}
    log(f"ejected {d['id']}")
    if spot:
        labels = [r["label"] for r in recs if r["label"]]
        key = f"{spot['usb']}/{spot['place']}"         # not the disk's id: one without a serial has another's later
        EJECTED[key] = dict(spot, id=key, disk=d["id"], seq=d["seq"], label=labels[0] if len(labels) == 1 else "",
                            model=d["model"], vendor=d["vendor"], size=d["size"])
        save_ejected()
    return {"ok": True, "safe": True, "message": "Safe to unplug."}


# ---- ejected drives that are still in their USB port. Eject takes only the disk away from the kernel;
# the USB device stays until it is unplugged. So the disk can be asked for again. What is kept of one:
# its USB device (the port, and the number the kernel gives anew at each plug-in) and its place in that
# device, as a dock can hold several disks. In /run too, for a restart of the helper.
USB_DEVICES = "/sys/bus/usb/devices"
EJECTED = {}                                      # "<usb device>/<place>" -> that
EJECTED_FILE = os.path.join(os.path.dirname(RAW), "ejected.json")
SWITCHED_OFF = "The drive does not answer: it switched itself off. Unplug it and plug it in again."


def read_word(*path):
    try:
        with open(os.path.join(*path)) as f:
            return f.read().strip()
    except OSError:
        return ""


def write_word(path, word):
    with open(path, "w") as f:
        f.write(word)


def plug_number(usb):
    """The count of this plug-in of a USB device ("" when it is not there)."""
    bus, dev = read_word(USB_DEVICES, usb, "busnum"), read_word(USB_DEVICES, usb, "devnum")
    return f"{bus}:{dev}" if bus and dev else ""


def usb_spot(real):
    """Where a disk is, from its folder in /sys/devices: the USB device and the place in it. None when
    it cannot be told."""
    m = re.search(r"/(\d+-[\d.]+):\d+\.\d+/host\d+/(?:[^/]+/)*?target[\d:]+/\d+:(\d+:\d+:\d+)/block/[^/]+$", real)
    number = plug_number(m[1]) if m else ""
    return {"usb": m[1], "plug": number, "place": m[2]} if number else None


def usb_scsi(usb):
    """(the SCSI hosts of a USB device, {place in it: folder of what is there})."""
    hosts, there = [], {}
    for interface in listed(os.path.join(USB_DEVICES, usb)):
        if not re.fullmatch(re.escape(usb) + r":\d+\.\d+", os.path.basename(interface)):
            continue
        for host in listed(interface):
            if not re.fullmatch(r"host\d+", os.path.basename(host)):
                continue
            hosts.append(host)
            for root, dirs, _ in os.walk(host):       # never through a link
                for n in list(dirs):
                    m = re.fullmatch(r"\d+:(\d+:\d+:\d+)", n)
                    if m and os.path.basename(root).startswith("target"):
                        there[m[1]] = os.path.join(root, n)
                        dirs.remove(n)
    return hosts, there


def save_ejected():
    try:
        os.makedirs(os.path.dirname(EJECTED_FILE), mode=0o700, exist_ok=True)
        with open(EJECTED_FILE + ".new", "w") as f:
            json.dump(EJECTED, f)
        os.replace(EJECTED_FILE + ".new", EJECTED_FILE)
    except OSError as e:
        log(f"the ejected drives could not be kept: {e}")


def load_ejected():
    try:
        with open(EJECTED_FILE) as f:
            kept = json.load(f)
        EJECTED.update({str(k): e for k, e in kept.items()
                        if isinstance(e, dict) and set(e) == {"id", "disk", "seq", "usb", "plug", "place", "label", "model", "vendor", "size"}})
    except (OSError, ValueError, AttributeError):
        pass


def ejected_now():
    """The ejected drives that are still in their port and not back. The others are forgotten."""
    back = {key for key, e in EJECTED.items() if e["place"] in usb_scsi(e["usb"])[1]}
    gone = [key for key, e in EJECTED.items() if key not in CONNECTING
            and (key in back or plug_number(e["usb"]) != e["plug"])]
    for key in gone:
        del EJECTED[key]
    if gone:
        save_ejected()
    # One ejected just now is still in the list of drives until the next look.
    return [e for key, e in EJECTED.items() if key not in back
            and (STATE["disks"].get(e["disk"]) or {"seq": None})["seq"] != e["seq"]]


CONNECTING = set()                                # those that are being asked for now


def disk_back(e, seconds):
    """Waits until the kernel shows the disk in its place, with a size. Gives its name, or None."""
    end = time.monotonic() + seconds
    while True:
        for block in listed(os.path.join(usb_scsi(e["usb"])[1].get(e["place"], "/nowhere"), "block")):
            if read_word(block, "size") not in ("", "0"):
                return os.path.basename(block)
        if time.monotonic() >= end or plug_number(e["usb"]) != e["plug"]:
            return None
        time.sleep(0.25)


def only_storage(usb):
    """Whether a USB device is nothing but a disk: no keyboard, network or other thing in it."""
    kinds = [read_word(i, "bInterfaceClass") for i in listed(os.path.join(USB_DEVICES, usb))
             if os.path.basename(i).startswith(usb + ":")]
    return bool(kinds) and set(kinds) == {"08"}


def ask_back(e):
    """Asks for an ejected disk again: first its place alone, then, when nothing else is on the USB
    device, the whole device is let go and taken again, as if it was unplugged. Gives its name or None."""
    for host in usb_scsi(e["usb"])[0]:
        n = os.path.basename(host)
        try:
            write_word(os.path.join(host, "scsi_host", n, "scan"), e["place"].replace(":", " "))
        except OSError as err:
            log(f"reconnect {e['disk']}: {n} did not look: {err}")
    name = disk_back(e, 15)
    if name or plug_number(e["usb"]) != e["plug"]:
        return name
    others = set(usb_scsi(e["usb"])[1]) - {e["place"]}
    switch = os.path.join(USB_DEVICES, e["usb"], "authorized")
    if others or not only_storage(e["usb"]) or read_word(switch) != "1":
        return None
    log(f"reconnect {e['disk']}: the USB device is let go and taken again")
    try:
        write_word(switch, "0")
        time.sleep(1)
    except OSError as err:
        log(f"reconnect {e['disk']}: {err}")
        return None
    finally:
        try:
            write_word(switch, "1")
        except OSError as err:
            log(f"reconnect {e['disk']}: {err}")
    return disk_back(e, 20)


def reconnect(key):
    """Takes LOCK itself, and not while it waits for the drive."""
    with LOCK:
        if key in CONNECTING:
            return {"ok": False, "error": "busy", "message": "This drive is being connected. Wait a moment."}
        ejected_now()
        e = EJECTED.get(key)
        if not e:
            return {"ok": False, "error": "gone", "message": "That drive is not in its USB port any more, or it is connected already."}
        CONNECTING.add(key)
    try:
        name = ask_back(e)
        here = plug_number(e["usb"]) == e["plug"]
        end = time.monotonic() + 15                # until the list shows it
        while name and time.monotonic() < end:
            with LOCK:
                if any(d["name"] == name for d in STATE["disks"].values()):
                    break
            time.sleep(0.25)
    finally:
        with LOCK:
            CONNECTING.discard(key)
            ejected_now()
    if not name:
        log(f"reconnect {e['disk']}: no answer" if here else f"reconnect {e['disk']}: unplugged")
        return {"ok": False, "error": "no-answer" if here else "gone",
                "message": SWITCHED_OFF if here else "The drive was unplugged. Plug it in again to use it."}
    log(f"reconnected {e['disk']} as {name}")
    return {"ok": True, "message": "Connected again."}


def our_holder(name):
    """Whether a holder in /sys/block is a device map or an array the helper opened."""
    if name.startswith("md_" + MINE):
        return True
    try:
        with open(f"/sys/block/{name}/dm/name") as f:
            return f.read().startswith(MINE)
    except OSError:
        return False


def exclusive_ok(dev):
    """True if nobody else holds the disk (exclusive open succeeds)."""
    try:
        fd = os.open(dev, os.O_RDONLY | os.O_EXCL)
        os.close(fd)
        return True
    except OSError:
        return False


def dev_users(devs):
    """Programs with the device nodes open, except our own readers (Mac APFS, ReiserFS)."""
    rc, out, err = run(["fuser", "-v"] + devs, timeout=15)
    if rc not in (0, 1):
        return ["unknown (fuser failed)"]
    return sorted(n for n in fuser_names(out + err) if n not in ("kernel", "fsapfsmount", READER))


def handle_drives(req):
    op = req.get("op")
    with LOCK:
        if op == "list":
            return view()
        if op in ("allow_changes", "read_only"):
            rec = find_part(str(req.get("part") or ""))
            if not rec or rec["state"] not in MOUNTED:
                return {"ok": False, "error": "not-open", "message": "That drive isn't open."}
            return allow_changes(rec) if op == "allow_changes" else read_only(rec)
        if op == "eject":
            d = STATE["disks"].get(str(req.get("disk") or ""))
            if not d:
                return {"ok": False, "error": "unknown", "message": "That drive isn't connected."}
            return eject(d)
    return {"ok": False, "error": "bad-op", "message": "Unknown request."}


def handle(req):
    """Share requests go to the share code; everything else is the drive code, unchanged.
    A list answer also carries the ejected drives that can be connected again, and the shares."""
    if is_share_request(req):
        return handle_share(req)
    if req.get("op") == "unlock":              # takes LOCK itself, not while the password is checked
        return unlock(req)
    if req.get("op") == "reconnect":
        return reconnect(str(req.get("disk") or ""))
    ans = handle_drives(req)
    if req.get("op") == "list" and ans.get("ok"):
        with LOCK:
            ans["ejected"] = [{k: e[k] for k in ("id", "disk", "label", "model", "vendor", "size")} for e in ejected_now()]
        try:
            ans["shares"] = shares_view()
        except Exception as e:                   # a share problem must never hide the drives
            log(f"shares view error: {e}")
            ans["shares"] = []
    return ans


# ----------------------------------------------------------- Windows shares
# A share from another computer is mounted by the HOST kernel's CIFS client, always
# read-only (rulings M5 and M12: shares are read-only places in this build), SMB 3 or
# newer only, at <shares_root>/<name> (CT 100: /srv/shares/<name>).
# Files on the host, all owned by root and never shared into CT 100:
#   <shares_etc>/ranges.json   {"allowed": ["<IPv4 network>", ...]}  written by the owner
#                              on the host; never editable from the app. Missing = no shares.
#   <shares_etc>/shares.json   name, host, share, wanted state, 0600 (no user name, no password)
#   <shares_etc>/creds/<key>.cred   username= / password= for mount.cifs, 0600, one per share.
# The user name and password live ONLY in that file. They reach mount.cifs only through
# credentials=<file>, never on a command line, and never appear in an answer, the log or an
# error text (mount errors are scrubbed of both before anything else sees them).
# The helper never follows a symlink for these folders or for the mount folders.

SHARE_LOCK = threading.Lock()
SHARES = {}                     # name.casefold() -> record
SHARE_MAX = 16
SHARE_OPS = {"add_share", "remove_share", "forget", "connect", "disconnect", "share_details"}
SHARE_KEYS = {"add_share": {"op", "name", "host", "share", "user", "password"},
              "remove_share": {"op", "name"}, "forget": {"op", "name"}, "connect": {"op", "name"}, "disconnect": {"op", "name"},
              "allow_changes": {"op", "name"}, "read_only": {"op", "name"},
              "share_details": {"op"}}
VERSION_KEYS = {"vers", "version", "smb", "smb_version", "protocol", "options", "opts"}
# Never tried again in the background with the saved password: only the person's Connect does.
# "refused" (ruling CA.2): mount error 95 from a computer NOT seen offering only SMB 1 or 2.
NO_RETRY = {"wrong-password", "no-such-share", "too-old", "host-not-allowed", "no-password", "refused"}
SMB_VERSION = "3"               # mount.cifs "vers=3": SMB 3.0 or newer (3.0, 3.0.2, 3.1.1)
MSG = {
    "wrong-password": "Wrong user name or password for this share.",
    "no-such-share": "That computer has no share with this name (or this user may not open it).",
    "too-old": "This computer only offers an old, unsafe kind of Windows file sharing (SMB 1 or "
               "SMB 2). TidyDrive connects only with SMB 3 or newer, which Windows 8 and later, "
               "current Macs and current NAS boxes have. Turn on SMB 3 on that computer or update "
               "it (on a NAS: set the lowest SMB version to SMB 3), then try again.",
    "not-reachable": "The computer isn't answering. Check that it is on and on the home network.",
    "no-password": "The saved password is missing. Remove this share and add it again.",
    "read-only-share": "Windows shares are read-only in TidyDrive for now.",
    "busy-share": "This share is busy with another request. Try again in a moment.",
    "unknown-share": "There is no share with that name.",
}


class Refuse(Exception):
    """A request refused with a ready answer."""

    def __init__(self, error, message, **extra):
        super().__init__(error)
        self.answer = dict({"ok": False, "error": error, "message": message}, **extra)


def is_share_request(req):
    op = req.get("op")
    if op in SHARE_OPS:
        return True
    return op in ("allow_changes", "read_only") and "name" in req and "part" not in req


# ---- validation (every field, strictly; refuse, never "fix")
def _text(value, field, what, max_len):
    if not isinstance(value, str) or value == "":
        raise Refuse("bad-field", f"{what} is missing.", field=field)
    if len(value) > max_len:
        raise Refuse("bad-field", f"{what} is too long (at most {max_len} characters).", field=field)
    if any(ord(ch) < 32 or ord(ch) == 127 or ch in "  \x85" for ch in value):
        raise Refuse("bad-field", f"{what} has a line break or control character.", field=field)
    if value != value.strip():
        raise Refuse("bad-field", f"{what} starts or ends with a space.", field=field)
    return value


def _chars(value, field, what, extra, show=True):
    for ch in value:
        if not (ch.isalnum() or ch in extra):
            shown = ("space" if ch == " " else repr(ch)) if show else "that character"
            raise Refuse("bad-field", f"{what} may not contain {shown}. Use letters, digits, spaces and "
                         + " ".join(repr(c) for c in extra if c != " ") + " only.", field=field)


def check_name(value):
    """Display name = the folder below /srv/shares. One plain path part."""
    _text(value, "name", "The display name", 40)
    _chars(value, "name", "The display name", " _.-")
    if not value[0].isalnum():
        raise Refuse("bad-field", "The display name must start with a letter or digit.", field="name")
    return value


def check_share_name(value):
    """Windows share name. It ends up in the kernel's mount options (unc=), so no commas,
    '=', separators or control characters. '$' only at the end (hidden shares)."""
    _text(value, "share", "The share name", 80)
    _chars(value, "share", "The share name", " _.-$")
    if not value[0].isalnum():
        raise Refuse("bad-field", "The share name must start with a letter or digit.", field="share")
    if "$" in value[:-1]:
        raise Refuse("bad-field", "'$' may only be the last character of a share name.", field="share")
    if value.casefold() == "ipc$":
        raise Refuse("bad-field", "That is not a folder share.", field="share")
    return value


def check_user(value):
    """Written into the credentials file as username=. mount.cifs reads '%', '/' and '\\'
    there as password and domain separators, so they are refused."""
    _text(value, "user", "The user name", 104)
    _chars(value, "user", "The user name", " _.-@", show=False)
    if not value[0].isalnum():
        raise Refuse("bad-field", "The user name must start with a letter or digit.", field="user")
    return value


def check_password(value):
    """Kept only in the credentials file (password=<rest of the line>), so no line breaks;
    commas and '=' are fine there."""
    if not isinstance(value, str) or value == "":
        raise Refuse("bad-field", "The password is missing.", field="password")
    if len(value) > 256:
        raise Refuse("bad-field", "The password is too long (at most 256 characters).", field="password")
    if any(ord(ch) < 32 or ord(ch) == 127 or ch in "  \x85" for ch in value):
        raise Refuse("bad-field", "The password has a line break or control character.", field="password")
    if value != value.strip():
        raise Refuse("bad-field", "The password starts or ends with a space; "
                     "TidyDrive can't pass that on safely.", field="password")
    return value


LABEL = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?")


def check_host_text(value):
    """An IPv4 address in strict dotted form, or a plain DNS / computer name."""
    _text(value, "host", "The computer", 253)
    try:
        ip = ipaddress.ip_address(value)
    except ValueError:
        ip = None
    if ip is not None:
        if ip.version != 4:
            raise Refuse("bad-field", "IPv6 addresses aren't supported. Use the computer's IPv4 "
                         "address or its name.", field="host")
        return value, ip
    if re.fullmatch(r"[0-9.]+", value) or value.lower().startswith("0x"):
        raise Refuse("bad-field", "That is not a valid address.", field="host")
    name = value[:-1] if value.endswith(".") else value
    if not name or not all(LABEL.fullmatch(p) for p in name.split(".")):
        raise Refuse("bad-field", "The computer name may use letters, digits, '-' and '.' only.", field="host")
    if name.split(".")[-1].isdigit():
        raise Refuse("bad-field", "That is not a valid computer name.", field="host")
    return value, None


def resolve(host):
    """IPv4 addresses of a name, in the resolver's order; None if the lookup failed.
    Gives up after 5 s so a slow DNS can't hold a request forever."""
    box = {}

    def look():
        try:
            seen = []
            for ai in socket.getaddrinfo(host, 445, socket.AF_INET, socket.SOCK_STREAM):
                if ai[4][0] not in seen:
                    seen.append(ai[4][0])
            box["v"] = seen
        except (OSError, UnicodeError):
            box["v"] = None
    t = threading.Thread(target=look, daemon=True)
    t.start()
    t.join(5)
    return box.get("v")


def read_root_file(path):
    """Contents of a root-owned file that no one else may write, without following a
    symlink; None if it is missing."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except FileNotFoundError:
        return None
    except OSError as e:
        raise Refuse("not-configured", f"Can't read {path} safely ({e.strerror}).")
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or st.st_uid != CONF["shares_owner"] or st.st_mode & 0o022:
            raise Refuse("not-configured", f"{path} must be a plain file owned by root that only root may change.")
        with os.fdopen(os.dup(fd), "rb") as f:
            return f.read(65536)
    finally:
        os.close(fd)


def allowed_ranges():
    """The LAN ranges shares may come from. Kept with the helper on the host only."""
    raw = read_root_file(os.path.join(CONF["shares_etc"], "ranges.json"))
    if raw is None:
        raise Refuse("not-configured", "Windows shares aren't set up on the server yet "
                     "(no allowed home network ranges).")
    try:
        items = json.loads(raw.decode())["allowed"]
        nets = [ipaddress.IPv4Network(x, strict=True) for x in items]
    except (ValueError, KeyError, TypeError, UnicodeError) as e:
        raise Refuse("not-configured", "The allowed network ranges on the server are not readable: "
                     + clean(e)[:120])
    loop = ipaddress.IPv4Network("127.0.0.0/8"), ipaddress.IPv4Network("169.254.0.0/16")
    nets = [n for n in nets if n.prefixlen >= 24 and n.is_private      # one /24 or narrower
            and (CONF["share_allow_loopback"] or not any(n.subnet_of(x) for x in loop))]
    if not nets:
        raise Refuse("not-configured", "No home network range is allowed for shares on the server (private IPv4, /24 or narrower).")
    return nets


def ip_allowed(ip, nets):
    if ip.version != 4 or ip.is_multicast or ip.is_unspecified or ip == ipaddress.IPv4Address("255.255.255.255"):
        return False
    for n in nets:
        if ip in n and (n.prefixlen >= 31 or ip not in (n.network_address, n.broadcast_address)):
            return True
    return False


def resolve_allowed(host):
    """The IPv4 address to connect to. An address must be inside an allowed range. A name
    must resolve, and EVERY IPv4 address it resolves to must be inside an allowed range;
    the first one is then pinned: the mount is made to //<that address>/<share> with ip=, so the
    kernel holds no name it could look up again on a reconnect (security round 1, MUST 2)."""
    nets = allowed_ranges()
    host, ip = check_host_text(host)
    if ip is not None:
        addrs = [str(ip)]
    else:
        addrs = resolve(host)
        if not addrs:
            raise Refuse("not-reachable", "No computer with that name was found on the network. "
                         "Try its address instead.")
    outside = [a for a in addrs if not ip_allowed(ipaddress.IPv4Address(a), nets)]
    if outside:
        raise Refuse("host-not-allowed", "That computer is not on the home network ranges allowed "
                     "for shares" + (f" ({', '.join(outside[:3])})." if ip is None else "."))
    return addrs[0]


def check_request_keys(req, op):
    for k in req:
        if k in VERSION_KEYS:
            raise Refuse("smb-version", "The Windows sharing version can't be chosen: TidyDrive "
                         "always uses SMB 3 or newer and never SMB 1 or SMB 2.", field=clean(k)[:40])
        if k not in SHARE_KEYS[op]:
            raise Refuse("bad-field", "Unknown field in the request.", field=clean(k)[:40])


# ---- root-only files, written atomically, never through a symlink
def safe_dir(path, mode, private):
    """Open (making it if missing) a folder of ours without following symlinks.
    It must be owned by root and not writable by others (private: no access for others)."""
    if not os.path.isabs(path) or os.path.realpath(path) != path:
        raise Refuse("error", f"{path} is not a plain folder (symlink?). Nothing was changed.")
    try:
        os.mkdir(path, mode)
        made = True
    except FileExistsError:
        made = False
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
    st = os.fstat(fd)
    if made:
        os.fchmod(fd, mode)
        st = os.fstat(fd)
    if st.st_uid != CONF["shares_owner"] or st.st_mode & (0o077 if private else 0o022):
        os.close(fd)
        raise Refuse("error", f"{path} has the wrong owner or permissions. Nothing was changed.")
    return fd


def creds_dir_fd():
    efd = safe_dir(CONF["shares_etc"], 0o700, True)
    os.close(efd)
    return safe_dir(os.path.join(CONF["shares_etc"], "creds"), 0o700, True)


def write_private(dir_fd, fname, data):
    """Create or replace dir/fname with mode 0600, owned by root, atomically (temp + rename)."""
    tmp = f".{fname}.tmp-{os.getpid()}-{threading.get_ident()}"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600,
                 dir_fd=dir_fd)
    try:
        try:
            owner = CONF["shares_owner"]
            os.fchown(fd, owner, 0 if owner == 0 else -1)
            os.fchmod(fd, 0o600)
            view_ = memoryview(data)
            while view_:
                view_ = view_[os.write(fd, view_):]
            os.fsync(fd)
        finally:
            os.close(fd)
        os.rename(tmp, fname, src_dir_fd=dir_fd, dst_dir_fd=dir_fd)
        os.fsync(dir_fd)
    except BaseException:
        try:
            os.unlink(tmp, dir_fd=dir_fd)
        except OSError:
            pass
        raise


def cred_name(name):
    return hashlib.sha256(name.casefold().encode()).hexdigest()[:24] + ".cred"


def cred_path(name):
    return os.path.join(CONF["shares_etc"], "creds", cred_name(name))


def save_creds(name, user, password):
    fd = creds_dir_fd()
    try:
        write_private(fd, cred_name(name), f"username={user}\npassword={password}\n".encode())
    finally:
        os.close(fd)


def remove_creds(name):
    fd = creds_dir_fd()
    try:
        os.unlink(cred_name(name), dir_fd=fd)       # unlink never follows a symlink
        os.fsync(fd)
    except FileNotFoundError:
        pass
    finally:
        os.close(fd)


def save_shares():
    """Caller holds SHARE_LOCK. No password in here."""
    items = [{k: r[k] for k in ("name", "host", "share", "want")} for r in SHARES.values()]
    fd = safe_dir(CONF["shares_etc"], 0o700, True)
    try:
        write_private(fd, "shares.json", (json.dumps(items, indent=1) + "\n").encode())
    finally:
        os.close(fd)


def load_shares():
    """At start: read the saved shares, adopt their mounts, drop credentials of unknown shares."""
    raw = read_root_file(os.path.join(CONF["shares_etc"], "shares.json"))
    items = json.loads(raw.decode()) if raw else []
    mounts = share_mounts()
    with SHARE_LOCK:
        SHARES.clear()
        for it in items:
            try:
                name = check_name(it["name"])
                check_host_text(it["host"])
                check_share_name(it["share"])
            except (Refuse, KeyError, TypeError) as e:
                log(f"shares.json: skipped a bad entry ({clean(e)[:80]})")
                continue
            rec = new_share_rec(name, it["host"], it["share"])
            rec["want"] = "disconnected" if it.get("want") == "disconnected" else "connected"
            target = os.path.join(CONF["shares_root"], name)
            if target in mounts:
                rec.update(state="connected", path=target)
                log(f"adopted share {name} at {target}")
            elif rec["want"] == "disconnected":
                rec["state"] = "disconnected"
            SHARES[name.casefold()] = rec
        known = {cred_name(r["name"]) for r in SHARES.values()}
    for mp in mounts:
        if mp not in {os.path.join(CONF["shares_root"], r["name"]) for r in SHARES.values()}:
            log(f"left alone: a mount TidyDrive doesn't know at {mp}")
    fd = creds_dir_fd()
    try:
        for n in os.listdir(fd):
            if n not in known:
                os.unlink(n, dir_fd=fd)
                log("removed credentials of a share that is no longer listed")
    finally:
        os.close(fd)


def new_share_rec(name, host, share):
    return {"name": name, "host": host, "share": share, "want": "connected",
            "state": "not-connected", "message": "", "path": None, "busy": None, "tried": 0.0}


# ---- mounting
def share_mounts():
    """Mounts under the shares root, from mountinfo: {mount point: {fstype, rw, source, dev}}."""
    res = {}
    root = CONF["shares_root"] + "/"
    try:
        with open("/proc/self/mountinfo") as f:
            for line in f:
                a, b = line.split(" - ", 1)
                a, b = a.split(), b.split()
                mp = unescape(a[4])
                if mp.startswith(root):
                    res[mp] = {"fstype": b[0], "rw": a[5].split(",")[0] == "rw",
                               "source": unescape(b[1]), "dev": a[2]}
    except OSError:
        pass
    return res


CIFS_RETRANS = {"ok": True}     # cleared once if this kernel's CIFS client does not know retrans=


def cifs_options(ip, cred):
    """Mount options. Every value here is ours or validated; checked again below.
    ro,nosuid,nodev,noexec       read-only, no set-uid, no device files, nothing runs from it
    soft,echo_interval=10        a computer that goes away makes calls fail (EIO / host down)
                                 after about 2-3 echo intervals, instead of hanging forever
    actimeo=1                    attributes cached at most 1 s
    retrans=1                    one retry of a timed-out request (newer kernels only; left out
                                 when this kernel does not know it)
    nounix (and no mfsymlinks, no posix)  the server's Unix / Minshall-French / POSIX symlinks
                                 are not turned into Linux symlinks
    vers=3                       SMB 3.0 or newer only
    nodfs                        no DFS referral is ever followed: a share can never send the
                                 kernel (with the user name and password) to another computer
    sign                         every SMB message signed, so file bytes can't be changed in
                                 flight on the home network (every SMB 3 server supports it)
    closetimeo=0                 no deferred close: each file is closed on the server when it is
                                 closed here. The kernel's deferred-close work
                                 (smb2_deferred_work_close) locked up CPUs on a test machine after
                                 a copy of ~64,000 files and a forced unmount (planning, 20 Dec)"""
    c = CONF
    opts = ["ro", "nosuid", "nodev", "noexec", f"credentials={cred}", f"ip={ip}",
            f"vers={SMB_VERSION}", "sec=ntlmssp", f"uid={c['uid']}", "forceuid", f"gid={c['gid']}",
            "forcegid", "file_mode=0400", "dir_mode=0500", "nounix", "iocharset=utf8",
            "soft", "echo_interval=10", "actimeo=1", "nodfs", "sign", "closetimeo=0"]
    if CIFS_RETRANS["ok"]:
        opts.append("retrans=1")
    check_options(opts)
    return ",".join(opts)


def check_options(opts):
    """The internal check of the mount options, before every mount (security round 1, MUST 1)."""
    for must in ("ro", "nosuid", "nodev", "noexec", "nounix", "soft", "nodfs", "sign", "sec=ntlmssp",
                 "closetimeo=0"):
        if must not in opts:
            raise Refuse("error", "Internal check failed on the mount options. Nothing was mounted.")
    if [o for o in opts if o.startswith("closetimeo")] != ["closetimeo=0"]:
        raise Refuse("error", "Internal check failed on the mount options. Nothing was mounted.")
    for o in opts:
        if "," in o or "\n" in o or o.count("=") > 1 or o.startswith("-"):
            raise Refuse("error", "Internal check failed on the mount options. Nothing was mounted.")
    if [o for o in opts if o.startswith("vers=")] != ["vers=3"]:
        raise Refuse("error", "Internal check failed on the SMB version. Nothing was mounted.")
    if any(o.split("=")[0] in ("rw", "mfsymlinks", "posix", "unix", "hard", "user", "username",
                               "pass", "password", "domain") for o in opts):
        raise Refuse("error", "Internal check failed on the mount options. Nothing was mounted.")


def run_mount(cmd, timeout):
    """Like run(), but with a minimal environment: mount.cifs reads USER, PASSWD,
    PASSWD_FD and PASSWD_FILE from the environment, and none of them may leak in.
    The call has a time limit; a mount that hangs is killed and 124 returned."""
    env = {"PATH": os.environ.get("PATH", "/usr/sbin:/usr/bin:/sbin:/bin"), "LANG": "C.UTF-8"}
    try:
        p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env,
                             stdin=subprocess.DEVNULL)
    except (FileNotFoundError, PermissionError) as e:
        return 127, "", str(e)
    try:
        out, err = p.communicate(timeout=timeout)
        return p.returncode, out, err
    except subprocess.TimeoutExpired:
        p.kill()                       # do not wait: a mount stuck in the kernel may never exit
        threading.Thread(target=p.wait, daemon=True).start()
        return 124, "", f"timed out after {timeout}s"


def watch_late_mount(name, target):
    """A mount killed at the time limit may still finish in the kernel later. Watch for it
    for a while and close it again unless the share was opened properly in the meantime."""
    def watch():
        end = time.time() + CONF["share_late_watch"]
        while time.time() < end:
            time.sleep(CONF["share_late_poll"])
            if target in share_mounts():
                with SHARE_LOCK:
                    rec = SHARES.get(name.casefold())
                    keep = bool(rec) and rec["state"] == "connected" and rec.get("path") == target
                if not keep:
                    run(["umount", "-l", target], timeout=CONF["share_umount_timeout"])
                    remove_mount_dir(name)
                    log(f"share {name}: a mount that finished after the time limit was closed again")
                return
    threading.Thread(target=watch, daemon=True).start()


def read_creds(name):
    """(user, password) from the share's credentials file, read without following a symlink;
    only used to scrub them out of error texts. None if the file is missing."""
    fd = creds_dir_fd()
    try:
        try:
            f = os.open(cred_name(name), os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=fd)
        except FileNotFoundError:
            return None
        try:
            st = os.fstat(f)
            if not stat.S_ISREG(st.st_mode) or st.st_uid != CONF["shares_owner"] or st.st_mode & 0o077:
                raise Refuse("error", "The share's password file has the wrong owner or permissions. "
                             "Nothing was mounted.")
            data = os.read(f, 4096).decode("utf-8", "replace")
        finally:
            os.close(f)
    finally:
        os.close(fd)
    vals = dict(line.split("=", 1) for line in data.splitlines() if "=" in line)
    return vals.get("username", ""), vals.get("password", "")


def scrub(text, secrets):
    for sec in sorted((x for x in secrets if x), key=len, reverse=True):
        text = text.replace(sec, "***")
    return text


def port_open(ip, port=445):
    try:
        socket.create_connection((ip, port), timeout=3).close()
        return True
    except OSError:
        return False


SMB2_DIALECTS = (0x0202, 0x0210, 0x0300, 0x0302, 0x0311)
DIALECT_WORDS = {0x0202: "2.0.2", 0x0210: "2.1", 0x0300: "3.0", 0x0302: "3.0.2", 0x0311: "3.1.1"}


def _smb_ask(ip, port, timeout, msg):
    """Send one negotiate (NetBIOS session framing) and read one answer. Returns the answer's
    bytes, b"" when the computer closed the connection, or None when it did not answer in time."""
    deadline = time.monotonic() + timeout
    try:
        c = socket.create_connection((ip, port), timeout=timeout)
    except OSError:
        return None
    try:
        c.sendall(struct.pack(">I", len(msg)) + msg)
        buf = b""
        need = 4
        while len(buf) < need:
            left = deadline - time.monotonic()
            if left <= 0:
                return None
            c.settimeout(left)
            part = c.recv(min(65536, need - len(buf)))
            if not part:
                return b""
            buf += part
            if len(buf) == 4 and need == 4:
                need = 4 + min(struct.unpack(">I", buf)[0] & 0xFFFFFF, 65536)
        return buf[4:]
    except socket.timeout:
        return None
    except OSError:
        return b""
    finally:
        c.close()


def smb_offer(ip, port=445, timeout=4.0):
    """What the computer offers when asked, and how that was seen: ("smb3"|"smb2"|"smb1"|None,
    words). The helper's own SMB 2 negotiate offers 2.0.2, 2.1, 3.0, 3.0.2 and 3.1.1 (with the
    pre-auth context 3.1.1 needs); the dialect the computer chooses is the best it has. Only when
    it will not speak SMB 2 at all (closes, or no common dialect) is an SMB 1 negotiate sent.
    No answer in time (a frozen or absent computer) is None: nothing was seen. No password,
    no user and no share name are sent."""
    ctx_off = 64 + 36 + 2 * len(SMB2_DIALECTS)
    pad = (-ctx_off) % 8
    ctx_off += pad
    preauth = struct.pack("<HHH", 1, 32, 0x0001) + os.urandom(32)
    ctx = struct.pack("<HHI", 0x0001, len(preauth), 0) + preauth
    hdr = b"\xfeSMB" + struct.pack("<HHIHHIIQIIQ", 64, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0) + b"\0" * 16
    body = (struct.pack("<HHHHI", 36, len(SMB2_DIALECTS), 1, 0, 0) + os.urandom(16)
            + struct.pack("<IHH", ctx_off, 1, 0) + struct.pack(f"<{len(SMB2_DIALECTS)}H", *SMB2_DIALECTS)
            + b"\0" * pad + ctx)
    ans = _smb_ask(ip, port, timeout, hdr + body)
    if ans is None:
        return None, f"port {port}: no answer to an SMB negotiate within {timeout:g} s"
    if len(ans) >= 70 and ans[:4] == b"\xfeSMB":
        status = struct.unpack_from("<I", ans, 8)[0]
        dialect = struct.unpack_from("<H", ans, 68)[0]
        if status == 0 and dialect in DIALECT_WORDS:
            kind = "smb3" if dialect >= 0x0300 else "smb2"
            return kind, (f"port {port} answered an SMB negotiate offering SMB 2.0.2 to 3.1.1 and chose "
                          f"SMB {'3' if kind == 'smb3' else '2'} dialect {DIALECT_WORDS[dialect]}")
        if status == 0:
            return None, f"port {port}: SMB negotiate answered with an unknown dialect 0x{dialect:04x}"
    elif ans and ans[:4] == b"\xffSMB" and len(ans) >= 9:
        if struct.unpack_from("<I", ans, 5)[0] == 0:
            return "smb1", (f"port {port} answered an SMB 2 and 3 negotiate in SMB 1 only")
    # No SMB 2 dialect in common, or the connection was closed: does it speak SMB 1?
    hdr1 = (b"\xffSMB" + struct.pack("<BIBH", 0x72, 0, 0x18, 0x4001) + b"\0" * 12
            + struct.pack("<HHHH", 0xFFFF, os.getpid() & 0xFFFF, 0, 0))
    dialects = b"\x02NT LM 0.12\0"
    ans1 = _smb_ask(ip, port, timeout, hdr1 + b"\0" + struct.pack("<H", len(dialects)) + dialects)
    if ans1 and ans1[:4] == b"\xffSMB" and len(ans1) >= 9 and ans1[4] == 0x72 \
            and struct.unpack_from("<I", ans1, 5)[0] == 0:
        return "smb1", (f"port {port} refused an SMB negotiate offering SMB 2.0.2 to 3.1.1 and answered "
                        f"an SMB 1 negotiate (NT LM 0.12)")
    return None, f"port {port}: no SMB dialect seen (SMB 2/3 answer {ans[:4]!r}, SMB 1 answer {(ans1 or b'')[:4]!r})"


def refused_words(err, ip, name=None):
    """Mount error 95 from a computer not seen offering only SMB 1 or 2 (ruling CA.2): plain
    words first, the kernel's own text after. err is already scrubbed of the user name and
    password; only the kernel's line is kept, without the address."""
    m = re.search(r"mount error\(95\):([^\n]*)", err)
    kernel = (m.group(1) if m else "").replace(ip or "\0", "").strip(" .:")
    kernel = re.sub(r"\s+", " ", clean(kernel))[:80].strip()
    who = name if name else "this computer"
    return (f"Could not connect to {who}: it refused the kind of connection TidyDrive uses. "
            f"Check that file sharing is on and SMB 3 is allowed, then try again. "
            f"(mount error 95{': ' + kernel if kernel else ''})")


def mount_failure(err, rc, ip, name=None):
    """Plain-word state for a failed CIFS mount (mount.cifs prints 'mount error(N): ...').
    err must already be scrubbed of the user name and password."""
    low = err.lower()
    m = re.search(r"mount error\((\d+)\)", err)
    code = int(m.group(1)) if m else None
    if code == 79:
        # ELIBACC: the host kernel lacks a module the CIFS client needs (seen: nls_utf8 for
        # iocharset=utf8, in Ubuntu's linux-modules-extra). Not the other computer's fault.
        return "server-setup", ("This server can't open Windows shares yet: its kernel is missing a "
                                "part the Windows share client needs (UTF-8 names, nls_utf8).")
    if code == 13 or "permission denied" in low:
        return "wrong-password", MSG["wrong-password"]
    if code in (2, 6) or "no such file" in low:
        return "no-such-share", MSG["no-such-share"]
    if code in (95, 112) or "operation not supported" in low or "host is down" in low:
        # The kernel says "host is down" when the computer is off, when it refuses every SMB 3
        # dialect, and when it is frozen (seen on 7.0.14-28-pve, 20 Dec). The old, unsafe kind
        # of sharing is said only when the computer was SEEN offering only SMB 1 or SMB 2
        # (planning's part-3 ruling 1): its answer to the helper's own negotiate.
        kind, how = smb_offer(ip)
        if name is not None:
            log(f"share {name}: mount error {code}; asked what it offers: {how}")
        if kind in ("smb1", "smb2"):
            return "too-old", MSG["too-old"]
        if code == 112 or "host is down" in low:
            return "not-reachable", MSG["not-reachable"]
        return "refused", refused_words(err, ip, name)
    if rc == 124 or code in (101, 110, 111, 113) or "timed out" in low or "refused" in low:
        return "not-reachable", MSG["not-reachable"]
    return "error", "Could not connect: " + clean(err.strip() or "unknown error")[:200]


def make_mount_dir(name):
    """<shares_root>/<name> as a plain empty folder; never through a symlink."""
    fd = safe_dir(CONF["shares_root"], 0o755, False)
    try:
        try:
            os.mkdir(name, 0o755, dir_fd=fd)
        except FileExistsError:
            pass
        st = os.lstat(name, dir_fd=fd)
        if not stat.S_ISDIR(st.st_mode) or st.st_uid != CONF["shares_owner"]:
            raise Refuse("error", "The share's folder on the server is not a plain folder. Nothing was mounted.")
        if os.listdir(os.path.join(CONF["shares_root"], name)):
            raise Refuse("error", "The share's folder on the server is not empty. Nothing was mounted.")
    finally:
        os.close(fd)
    return os.path.join(CONF["shares_root"], name)


def remove_mount_dir(name):
    fd = safe_dir(CONF["shares_root"], 0o755, False)
    try:
        os.rmdir(name, dir_fd=fd)
    except OSError:
        pass
    finally:
        os.close(fd)


def connect_share(rec):
    """Mount one share read-only. Caller has set rec["busy"]. Returns None or a Refuse answer."""
    name = rec["name"]
    try:
        ip = resolve_allowed(rec["host"])
        cred = cred_path(name)
        secrets = read_creds(name)
        if secrets is None:
            raise Refuse("no-password", MSG["no-password"])
        target = os.path.join(CONF["shares_root"], name)
        if target in share_mounts():
            raise Refuse("busy", "Something is already open at this share's folder.")
        target = make_mount_dir(name)
        # The pinned address, never the typed name: the kernel resolves a name again on every
        # reconnect, outside the range rule (security round 1, MUST 2).
        unc = f"//{ip}/{rec['share']}"
        opts = cifs_options(ip, cred)
        rc, _, err = run_mount(["mount", "-t", "cifs", "-r", "-o", opts, unc, target],
                               timeout=CONF["share_mount_timeout"])
        err = scrub(err, secrets)
        if rc != 0 and CIFS_RETRANS["ok"] and "mount error(22)" in err:
            # "Invalid argument": an older kernel does not know retrans= (the kernel names the
            # option only in dmesg). Try once more without it; keep it off if that works.
            CIFS_RETRANS["ok"] = False
            rc2, _, err2 = run_mount(["mount", "-t", "cifs", "-r", "-o", cifs_options(ip, cred), unc, target],
                                     timeout=CONF["share_mount_timeout"])
            if rc2 == 0:
                log("this kernel's CIFS client does not know retrans=; mounting without it")
                rc, err = 0, ""
            else:
                CIFS_RETRANS["ok"] = True
                rc, err = rc2, scrub(err2, secrets)
        if rc != 0 and "mount error(112)" in err and port_open(ip):
            # Right after a share of this computer stopped answering, the kernel's old session
            # to it may still be reconnecting, and a new mount fails at once with "host is
            # down" although the computer answers again (real-Samba run, 20 Dec). One more try
            # after a short wait; a computer that only offers SMB 1 or 2 fails the same way twice.
            time.sleep(CONF["share_hostdown_retry"])
            if target not in share_mounts():
                rc, _, err = run_mount(["mount", "-t", "cifs", "-r", "-o", cifs_options(ip, cred), unc, target],
                                       timeout=CONF["share_mount_timeout"])
                err = scrub(err, secrets)
                log(f"share {name}: tried again after 'host is down': {'connected' if rc == 0 else 'the same'}")
        del secrets
        if rc != 0:
            remove_mount_dir(name)
            if rc == 124:
                watch_late_mount(name, target)
            state, msg = mount_failure(err, rc, ip, name)
            raise Refuse(state, msg)
        m = share_mounts().get(target)
        if not m or m["rw"] or m["fstype"] not in ("cifs", "smb3"):
            share_umount(target)
            remove_mount_dir(name)
            raise Refuse("error", "The share did not open read-only as asked. It was closed again.")
    except Refuse as r:
        rec.update(state=r.answer["error"], message=r.answer["message"], path=None)
        log(f"share {name}: could not connect: {r.answer['error']}")
        return r.answer
    rec.update(state="connected", message="", path=target)
    log(f"share {name}: connected read-only //{rec['host']}/{rec['share']} ({ip})")
    return None


SPACE_BUSY = set()


def share_space(target):
    """Free/used bytes of a share; gives up after 2 s, and never starts a second look at a
    share whose last look is still stuck (a switched-off computer)."""
    with SHARE_LOCK:
        if target in SPACE_BUSY:
            return None, None
        SPACE_BUSY.add(target)
    box = {}

    def probe():
        try:
            st = os.statvfs(target)
            box["v"] = (st.f_bavail * st.f_frsize, (st.f_blocks - st.f_bfree) * st.f_frsize)
        except OSError:
            pass
        finally:
            with SHARE_LOCK:
                SPACE_BUSY.discard(target)
    t = threading.Thread(target=probe, daemon=True)
    t.start()
    t.join(2)
    return box.get("v", (None, None))


def shares_space(targets):
    """share_space of several shares at once (ruling BT.2.3): one look per share, all started
    together, so shares that stopped answering cost one wait of 2 s, not one each. At most one
    thread per share (SHARE_MAX), plus the one stuck probe per share share_space allows."""
    boxes = {}
    for target in list(dict.fromkeys(targets))[:SHARE_MAX]:
        box = {}

        def look(target=target, box=box):
            box["v"] = share_space(target)
        th = threading.Thread(target=look, daemon=True)
        th.start()
        boxes[target] = (box, th)
    # 1.5 s in all: a page that asks for the list waits for a share that stopped answering
    # less than 2 s (the plan's section 6 A 10: places answer in under 2 s).
    end = time.monotonic() + 1.5
    out = {}
    for target, (box, th) in boxes.items():
        th.join(max(0.0, end - time.monotonic()))
        out[target] = box.get("v", (None, None))
    return out


def share_reachable(path):
    return share_space(path)[0] is not None


def share_umount(target):
    """Unmount with a time limit (no sync: the mount is read-only)."""
    rc, _, err = run(["umount", target], timeout=CONF["share_umount_timeout"])
    if rc != 0:
        return False, busy_users(target) or [clean(err.strip())[:200]]
    return True, []


def force_unmount(rec):
    """Forced and lazy unmount of a share that does not answer (ruling BT.2.3): a read on it
    can hang for minutes, and whatever is stuck in it (the app's own reader) keeps it busy, so
    a plain unmount would be refused for ever. Read-only, so nothing can be lost. Reached only
    for the record in the helper's own table, at the mount point the helper made for it under
    the shares folder (never a path from a request), and only while that is a read-only CIFS
    mount. Returns whether it was closed."""
    name = rec.get("name") if isinstance(rec, dict) else None
    with SHARE_LOCK:
        if not isinstance(name, str) or SHARES.get(name.casefold()) is not rec:
            return False
    try:
        check_name(name)                       # one plain name, as when it was added
    except Refuse:
        return False
    root = CONF["shares_root"]
    target = os.path.join(root, name)
    if os.path.dirname(target) != root or os.path.basename(target) != name:
        return False
    m = share_mounts().get(target)
    if not m or m["rw"] or m["fstype"] not in ("cifs", "smb3"):
        return False
    rc, _, err = run(["umount", "-f", "-l", target], timeout=CONF["share_umount_timeout"])
    if rc != 0:
        log(f"share {name}: forced unmount failed: {clean(err.strip())[:120]}")
        return False
    return True


def disconnect_share(rec):
    """Unmount one share. Caller has set rec["busy"]. Returns None or a Refuse answer."""
    target = os.path.join(CONF["shares_root"], rec["name"])
    if target in share_mounts():
        if not share_reachable(target):
            # Not answering: whatever holds it is stuck in it. Closed by force, read-only.
            if not force_unmount(rec):
                return {"ok": False, "error": "error",
                        "message": "The share could not be closed. Nothing was changed."}
            log(f"share {rec['name']}: computer not answering, closed (forced and lazy)")
        else:
            users = busy_users(target)
            if users:
                return {"ok": False, "error": "busy", "users": users, "message": BUSY}
            ok, users = share_umount(target)
            if not ok:
                if share_reachable(target):
                    return {"ok": False, "error": "busy", "users": users, "message": BUSY}
                # the computer went away meanwhile and nothing of ours uses it: lazily
                run(["umount", "-l", target], timeout=CONF["share_umount_timeout"])
                log(f"share {rec['name']}: computer not answering, closed lazily")
    remove_mount_dir(rec["name"])
    rec.update(state="disconnected", message="", path=None)
    log(f"share {rec['name']}: disconnected")
    return None


def shares_full():
    """Every share as the helper knows it now (for share_details, the owner's ask)."""
    with SHARE_LOCK:
        recs = [dict(r) for r in SHARES.values()]
    mounts = share_mounts()
    recs.sort(key=lambda x: x["name"].casefold())
    spaces = shares_space([os.path.join(CONF["shares_root"], r["name"]) for r in recs
                           if not r["busy"] and os.path.join(CONF["shares_root"], r["name"]) in mounts])
    out = []
    for r in recs:
        target = os.path.join(CONF["shares_root"], r["name"])
        m = mounts.get(target)
        state, msg, free, used = r["state"], r["message"], None, None
        if r["busy"]:
            state, msg = r["busy"], ""
        elif m:
            free, used = spaces.get(target, (None, None))
            if free is None:
                state, msg = "not-reachable", ("Open, but the computer isn't answering. "
                                               "Files can't be read until it is back.")
            else:
                state, msg = "connected", ""
        elif state == "connected":
            state, msg = "not-connected", "Closed outside TidyDrive. TidyDrive will try again."
        out.append({"name": r["name"], "host": r["host"], "share": r["share"],
                    "state": state, "message": msg,
                    "path": CONF["shares_ct_root"] + "/" + r["name"] if m else None,
                    "dev": m["dev"] if m else None, "free": free, "used": used})
    return out


def shares_view():
    """What `list` says of each share (ruling BT.2.5): the display name, the state word and the
    device number, nothing else. Every program that asks `list` passes this on to every person,
    older ones too, so the computer, the share name, the user and the server's words are only
    in `share_details`."""
    return [{"name": s["name"], "state": s["state"], "dev": s["dev"]} for s in shares_full()]


def share_details():
    """For the owner only (the app asks for this only for an owner's page): shares_full with
    each share's user name from its credentials file. Never the password."""
    out = []
    for s in shares_full():
        try:
            creds = read_creds(s["name"])
        except Refuse:
            creds = None
        out.append(dict(s, user=creds[0] if creds else "", read_only=True))
        del creds
    return {"ok": True, "shares": out}


def shares_answer():
    return {"ok": True, "shares": shares_view()}


def claim(name, busy):
    """Mark a share busy for one request. Caller holds SHARE_LOCK."""
    rec = SHARES.get(name.casefold()) if isinstance(name, str) else None
    if rec is None:
        raise Refuse("unknown", MSG["unknown-share"])
    if rec["busy"]:
        raise Refuse("busy", MSG["busy-share"])
    rec["busy"] = busy
    return rec


def release(rec):
    with SHARE_LOCK:
        rec["busy"] = None


def add_share(req):
    name = check_name(req.get("name"))
    host, _ = check_host_text(req.get("host"))
    share = check_share_name(req.get("share"))
    user = check_user(req.get("user"))
    password = check_password(req.get("password"))
    resolve_allowed(host)                       # refuse early; checked again at every connect
    key = name.casefold()
    with SHARE_LOCK:
        if key in SHARES:
            raise Refuse("exists", "There is already a share with this display name.")
        if any(r["host"].casefold() == host.casefold() and r["share"].casefold() == share.casefold()
               for r in SHARES.values()):
            raise Refuse("exists", "This share is already added.")
        if len(SHARES) >= SHARE_MAX:
            raise Refuse("too-many", f"At most {SHARE_MAX} shares can be added.")
        rec = new_share_rec(name, host, share)
        rec["busy"] = "connecting"
        SHARES[key] = rec
    ok = False
    try:
        save_creds(name, user, password)
        del password, user
        fail = connect_share(rec)
        if fail:
            return fail
        with SHARE_LOCK:
            save_shares()
        ok = True
        log(f"share {name}: added")
        return None
    finally:
        if not ok:                              # nothing is kept from a share that did not open
            target = os.path.join(CONF["shares_root"], name)
            # A failure after the mount (security NIT 2), and only this request's own mount:
            # rec["path"] is set only when its mount succeeded, so a mount it did not make
            # (a late one of an earlier add, one left alone at start) stays (round 2, NIT 7).
            if rec.get("path") == target and target in share_mounts():
                share_umount(target)
                if target in share_mounts():
                    run(["umount", "-l", target], timeout=CONF["share_umount_timeout"])
                remove_mount_dir(name)
            try:
                remove_creds(name)
            except Exception as e:
                log(f"share {name}: could not remove credentials after a failed add: {clean(e)[:120]}")
            with SHARE_LOCK:
                SHARES.pop(key, None)
        release(rec)


def handle_share(req):
    op = req.get("op")
    try:
        check_request_keys(req, op)
        if op == "add_share":
            fail = add_share(req)
            return fail or shares_answer()
        if op == "share_details":
            return share_details()
        name = req.get("name")
        if not isinstance(name, str) or not name:
            raise Refuse("bad-field", "The share's display name is missing.", field="name")
        with SHARE_LOCK:
            if op in ("allow_changes", "read_only"):
                if name.casefold() not in SHARES:
                    raise Refuse("unknown", MSG["unknown-share"])
                if op == "allow_changes":
                    raise Refuse("read-only-share", MSG["read-only-share"])
            else:
                busy = {"connect": "connecting", "disconnect": "disconnecting",
                        "remove_share": "removing", "forget": "removing"}[op]
                rec = claim(name, busy)
        if op == "read_only":
            return shares_answer()
        try:
            if op == "connect":
                rec["want"] = "connected"
                with SHARE_LOCK:
                    save_shares()
                if rec.get("path") and rec["path"] in share_mounts():
                    return shares_answer()
                fail = connect_share(rec)
            elif op == "disconnect":
                rec["want"] = "disconnected"
                with SHARE_LOCK:
                    save_shares()
                fail = disconnect_share(rec)
            else:                               # forget (= remove_share): mount, password file, entry
                fail = disconnect_share(rec)
                if not fail:
                    remove_creds(rec["name"])
                    with SHARE_LOCK:
                        SHARES.pop(rec["name"].casefold(), None)
                        save_shares()
                    log(f"share {rec['name']}: removed, credentials deleted")
        finally:
            release(rec)
        return fail or shares_answer()
    except Refuse as r:
        return r.answer


def share_tick(now=None):
    """Background: open again a wanted share that went away (computer off, closed outside).
    A wrong password is never retried on its own (it could lock the account)."""
    now = time.time() if now is None else now
    mounts = share_mounts()
    picked = []
    with SHARE_LOCK:
        for r in SHARES.values():
            target = os.path.join(CONF["shares_root"], r["name"])
            if r["busy"] or r["want"] != "connected" or target in mounts or r["state"] in NO_RETRY:
                continue
            if r["state"] == "connected":
                log(f"share {r['name']}: closed outside TidyDrive")
                r.update(state="not-connected", path=None)
            if now - r["tried"] < CONF["share_retry"]:
                continue
            r.update(busy="connecting", tried=now)
            picked.append(r)
    for r in picked:
        try:
            connect_share(r)
        finally:
            release(r)


def shares_loop():
    while True:
        try:
            share_tick()
        except Exception as e:
            log(f"shares error: {clean(e)[:200]}")
        time.sleep(5)


def start_shares():
    """Start the share side. Any problem here is logged and leaves the drives alone."""
    try:
        for a, b in ((CONF["root"], CONF["shares_root"]), (CONF["shares_root"], CONF["root"])):
            if (b + "/").startswith(a + "/"):
                raise Refuse("error", "the shares folder and the drives folder overlap")
        os.close(safe_dir(CONF["shares_root"], 0o755, False))
        load_shares()
    except Exception as e:
        msg = e.answer["message"] if isinstance(e, Refuse) else str(e)
        log(f"shares not started: {clean(msg)[:200]}")
        return
    threading.Thread(target=shares_loop, daemon=True).start()


def check_shares():
    """Read-only: what the share side would use."""
    print("Windows shares:")
    print("  mount.cifs: " + (shutil.which("mount.cifs") or "NOT INSTALLED (package cifs-utils)"))
    rc, _, _ = run(["modinfo", "-n", "nls_utf8"], timeout=10)
    print("  nls_utf8 (iocharset=utf8): " + ("present" if rc == 0 or os.path.isdir("/sys/module/nls_utf8")
                                              else "MISSING: shares can't be mounted"))
    try:
        nets = allowed_ranges()
        print(f"  allowed ranges: {len(nets)} set (in ranges.json; not printed)")
    except Refuse as r:
        print("  allowed ranges: " + r.answer["message"])
    try:
        raw = read_root_file(os.path.join(CONF["shares_etc"], "shares.json"))
        items = json.loads(raw.decode()) if raw else []
        for it in items:
            print(f"  share '{clean(it.get('name'))}' //{clean(it.get('host'))}/{clean(it.get('share'))} "
                  f"({clean(it.get('want'))})")
        if not items:
            print("  no shares added")
    except (Refuse, ValueError, UnicodeError) as e:
        print("  shares.json: " + clean(e)[:120])
    print("  options: " + "ro,nosuid,nodev,noexec,vers=3 (SMB 3.0 or newer),sec=ntlmssp,"
          f"uid={CONF['uid']},gid={CONF['gid']}")


def peer_ok(conn):
    creds = conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
    _, uid, _ = struct.unpack("3i", creds)
    return uid in (0, CONF["uid"])


def serve():
    try:
        path = CONF["socket"]
        d = os.path.dirname(path)
        os.makedirs(d, mode=0o750, exist_ok=True)
        os.chown(d, 0, CONF["gid"])
        os.chmod(d, 0o750)
        if os.path.exists(path):
            os.unlink(path)
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.bind(path)
        os.chown(path, 0, CONF["gid"])
        os.chmod(path, 0o660)
        s.listen(8)
    except Exception as e:
        log(f"socket failed: {e}; exiting so systemd restarts the helper")
        os._exit(1)
    while True:
        conn, _ = s.accept()
        if not CLIENTS.acquire(blocking=False):
            conn.close()
            continue
        threading.Thread(target=client, args=(conn,), daemon=True).start()


def read_request(conn):
    """One line of JSON. It may hold a password: its buffer is wiped, and a line that cannot be
    read is refused in fixed words, never with a piece of it."""
    buf, n = bytearray(8192), 0
    try:
        with memoryview(buf) as look:
            while n < 4096 and not (n and buf[n - 1] == 10):
                got = conn.recv_into(look[n:n + 4096])
                if not got:
                    break
                n += got
            return json.loads(str(look[:n], "utf-8") or "{}")
    except (ValueError, RecursionError):
        raise ValueError("The request could not be read.") from None
    finally:
        wipe(buf)


def client(conn):
    try:
        with conn:
            try:
                conn.settimeout(30)
                if not peer_ok(conn):
                    conn.sendall(b'{"ok":false,"error":"denied"}\n')
                    return
                req = read_request(conn)
                resp = handle(req) if isinstance(req, dict) else {"ok": False, "error": "bad-request"}
            except Exception as e:  # never crash the daemon on one bad request
                resp = {"ok": False, "error": "internal", "message": clean(e)[:200]}
            try:
                conn.sendall((json.dumps(resp) + "\n").encode())
            except OSError:
                pass
    finally:
        CLIENTS.release()


def no_core_dumps():
    """A crash must not write a password that was just typed into a file."""
    import ctypes
    import resource
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    try:
        ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)         # PR_SET_DUMPABLE: for a core handler that ignores the limit
    except (OSError, AttributeError):
        pass


def cleanup_stale():
    """Drives unplugged while the helper was down: close their dead mounts."""
    for mp, m in our_mounts().items():
        src = m.get("source", "")
        src, _, seq = (src.partition("@")[2] or src).partition(":")        # a program's: see `program_source`
        if src.startswith("/dev/") and (not os.path.exists(src) or (seq.strip("0") and seq not in (disks_here() or {seq}))):
            run(["umount", "-l", mp], timeout=30)
            try:
                os.rmdir(mp)
            except OSError:
                pass
            log(f"cleaned up stale mount {mp} (drive gone)")


def cleanup_folders():
    """At the start: the empty folder of a drive that was open when the power went. Nothing else: a
    folder with anything in it, or with a drive on it, cannot be taken away so."""
    mounts = our_mounts()
    for path in listed(CONF["root"]):
        if path not in mounts:
            try:
                os.rmdir(path)
            except OSError:
                pass


def check():
    """Read-only: show what would happen, change nothing."""
    deny = fstab_denied()
    devs = lsblk()
    for d in devs:
        if d.get("type") == "disk" and d.get("tran") == "usb":
            d["dynamic"] = is_dynamic(d["path"])
    for item in usb_disks(devs):
        d = item["disk"]
        print(f"USB disk {d['path']} {disk_id(d)} {(d.get('model') or '').strip()} size={d.get('size')}"
              + ("  SERVER STORAGE: left alone" if item["server"] else ""))
        for p in item["parts"]:
            rec = {"label": p.get("label") or "", "uuid": p.get("uuid") or "", "name": p["name"]}
            kind, opts = mount_options(p.get("fstype") or "", False)
            mps = [m for m in (p.get("mountpoints") or []) if m]
            if p["name"] in item["theirs"]:
                what = "server storage: left alone"
            elif ids_of(p) & deny:
                what = "listed in /etc/fstab: left alone"
            elif mps:
                what = "already mounted at " + mps[0]
            elif p.get("fstype") in OPENERS:
                what = "would look for volumes inside, read-only"
            elif kind:
                what = f"would open read-only ({kind}: {opts}) at '{target_for(rec)}'"
            else:
                what = "would not open (type " + (p.get("fstype") or "none") + ")"
            print(f"  {p['path']} {p.get('fstype')} '{clean(rec['label'])}' {rec['uuid']}: {what}")
    print("Private folders on Linux drives: " + ("shown (bindfs)" if bindfs_program() else
          "NOT readable (package bindfs is not installed)"))
    print("Non-USB disks are never touched.")


def main():
    args = sys.argv[1:]
    if args[:1] == ["--read-reiserfs"]:       # the reader's own process, started by `open_reiserfs`
        try:
            read_reiserfs(*args[1:4], int(args[4]), int(args[5]))
            return
        except (Damaged, OSError, struct.error, IndexError) as e:
            sys.exit(str(e))
    if "--config" in args:
        with open(args[args.index("--config") + 1]) as f:
            CONF.update(json.load(f))
    if "--check" in args:
        check()
        check_shares()
        check_programs()
        return
    if "--close-all" in args:                 # for the undo scripts; the helper is stopped
        code, words = close_all()
        print(words)
        sys.exit(code)
    if "--ask" in args:                       # root test client: --ask list | --ask eject <disk>
        i = args.index("--ask")
        op = args[i + 1]
        req = {"op": op}
        # shares: --ask connect|disconnect|forget <name>
        #         --ask add_share <name> <host> <share> <user>   (asks for the password)
        if op in ("connect", "disconnect", "remove_share", "forget"):
            req["name"] = args[i + 2]
        if op == "add_share":
            import getpass
            req.update(name=args[i + 2], host=args[i + 3], share=args[i + 4], user=args[i + 5],
                       password=getpass.getpass("Password for the share: "))
        if op in ("allow_changes", "read_only"):
            req["part"] = args[i + 2]
        if op == "eject":
            req["disk"] = args[i + 2]
        if op == "reconnect":                  # --ask reconnect <an id of "ejected">
            req["disk"] = args[i + 2]
        if op == "unlock":                     # --ask unlock <part> password|recovery-key (asks for it)
            import getpass
            req.update(part=args[i + 2], kind=args[i + 3], secret=getpass.getpass("Password or recovery key: "))
        c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        c.connect(CONF["socket"])
        c.sendall((json.dumps(req) + "\n").encode())
        print(json.dumps(json.loads(c.makefile().readline()), indent=2))
        return
    no_core_dumps()
    os.makedirs(CONF["root"], mode=0o755, exist_ok=True)
    log("tidydrive-drives started")
    close_swapped()
    sweep_locks()
    cleanup_stale()
    cleanup_shown()
    cleanup_guards()
    cleanup_folders()
    load_ejected()
    start_shares()
    threading.Thread(target=serve, daemon=True).start()
    while True:
        try:
            with LOCK:
                reconcile()
        except Exception as e:
            log(f"reconcile error: {e}")
        time.sleep(CONF["poll"])


if __name__ == "__main__":
    main()
