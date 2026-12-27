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
  {"op":"list"}                                   (answer also carries "shares")
  {"op":"allow_changes","part":"<part id>"}
  {"op":"read_only","part":"<part id>"}
  {"op":"eject","disk":"<disk id>"}
  {"op":"add_share","name":..,"host":..,"share":..,"user":..,"password":..}
  {"op":"forget","name":..} (= "remove_share")  {"op":"connect","name":..}  {"op":"disconnect","name":..}
  {"op":"allow_changes","name":..}  (always refused: shares are read-only in this build)
  {"op":"read_only","name":..}
Answer: one JSON line {"ok":true,...} or {"ok":false,"error":"...","message":"..."}.
Labels in answers are raw drive text: the web UI must escape them.
"""
import hashlib
import ipaddress
import json
import os
import re
import shutil
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
import zlib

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
RO_TYPES = {"ext4", "ext3", "ext2", "btrfs", "xfs", "f2fs", "hfsplus", "apfs", "iso9660", "udf"}
SERVER_TYPES = {"zfs_member", "LVM2_member", "linux_raid_member", "crypto_LUKS", "swap", "bcache",
                "ceph_bluestore", "drbd"}
LOCKED_TYPES = {"BitLocker"}
MOUNTED = ("mounted-ro", "mounted-rw")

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
        p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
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
         "NAME,PATH,TYPE,TRAN,SIZE,FSTYPE,LABEL,UUID,PARTUUID,PARTLABEL,MOUNTPOINTS,MODEL,SERIAL,VENDOR"]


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
        if d.get("type") != "disk" or d.get("tran") != "usb":
            continue
        parts = [c for c in (d.get("children") or []) if c.get("type") == "part"]
        if not parts and d.get("fstype"):          # filesystem on the bare disk
            parts = [dict(d, type="part", children=[])]
        server = any((n.get("fstype") or "") in SERVER_TYPES for n in walk(d)) or used_by_pve(d)
        disks.append({"disk": d, "parts": parts, "server": server})
    return disks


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
def mount_options(fstype, rw):
    c = CONF
    mode = "rw" if rw else "ro"
    own = f"uid={c['uid']},gid={c['gid']}"
    safe = "nodev,nosuid,noexec"
    if fstype == "ntfs":
        return "ntfs3", f"{mode},{own},umask=0077,windows_names,noatime,{safe}"
    if fstype == "exfat":
        return "exfat", f"{mode},{own},umask=0077,noatime,{safe}"
    if fstype == "vfat":
        return "vfat", f"{mode},{own},umask=0077,utf8,shortname=mixed,noatime,{safe}"
    if fstype == "btrfs":                      # its top: a drive can name a part of itself as the default
        return "btrfs", f"ro,subvolid=5,noatime,{safe}"
    if fstype in ("ext4", "ext3", "ext2", "xfs", "f2fs"):
        return fstype, f"ro,noatime,{safe}"
    if fstype == "hfsplus":
        return "hfsplus", f"ro,{own},umask=0077,{safe}"
    if fstype == "apfs":                       # newer Macs: FUSE, read-only (libfsapfs-utils)
        return "apfs", f"allow_other,uid={c['uid']},gid={c['gid']},umask=0077"
    if fstype in ("iso9660", "udf"):
        return fstype, f"ro,{own},{safe}"
    return None, None


# Formats with a journal, and how each is opened without it. A drive that was not closed
# properly is refused by a plain read-only mount, as its device is read-only (the kernel may not
# write the journal back). Without the journal it opens, but files on it may not show. (F2FS mostly
# opens without a word: `f2fs_unclean` looks at the drive itself.)
NO_JOURNAL = {"ext3": "noload", "ext4": "noload", "xfs": "norecovery", "f2fs": "norecovery",
              "btrfs": "rescue=nologreplay"}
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
            f.seek(1024)
            head = f.read(512)                     # Linux never replays a Mac drive's journal
            if head[:2] in (b"H+", b"HX"):
                return not struct.unpack_from(">I", head, 4)[0] & 0x100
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
    if rec["fstype"] == "hfsplus":
        return on_disk_unclean(rec["dev"], "hfsplus") is not False
    return False


def kernel_tail(devname, n=40):
    _, out, _ = run(["dmesg", "--notime"], timeout=10)
    return [l for l in out.splitlines() if devname in l][-n:]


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


def do_mount(rec, rw):
    """Open a partition. Read-only also sets the block device read-only first."""
    fstype = rec["fstype"]
    kind, opts = mount_options(fstype, rw)
    if not kind:
        return False, "unsupported", "TidyDrive can't read this kind of drive."
    target = target_for(rec)
    mounts = our_mounts()
    if kind == "apfs" and target in mounts and mounts[target]["fstype"].startswith("fuse"):
        return True, "mounted-ro", target       # adopt after a helper restart
    n = 2
    while target in mounts:                     # never stack on another drive
        target = target_for(rec) + f" {n}"
        n += 1
    ok, err = set_ro(rec["dev"], not rw)
    if not ok:
        return False, "error", "Could not protect the drive before opening it: " + clean(err)[:120]
    os.makedirs(target, mode=0o755, exist_ok=True)
    unreplayed = rec["incomplete"] = False
    if kind == "apfs":
        if not shutil.which("fsapfsmount"):
            os.rmdir(target)
            return False, "unsupported", "Mac (APFS) support isn't installed on the server yet."
        rc, _, err = run(["fsapfsmount", "-X", opts, rec["dev"], target])
    else:
        rc, _, err = run(["mount", "-w" if rw else "-r", "-t", kind, "-o", opts, rec["dev"], target])
        if rc not in (0, 124, 127) and fstype in NO_JOURNAL:   # not closed properly: without its journal
            rc, _, err = run(["mount", "-r", "-t", kind, "-o", f"{opts},{NO_JOURNAL[fstype]}", rec["dev"], target])
            unreplayed = rc == 0
    if rc != 0:
        try:
            os.rmdir(target)
        except OSError:
            pass
        state, msg = explain_failure(rec["name"], fstype, err)
        return False, state, msg
    look = fstype not in NO_JOURNAL or fstype == "f2fs"
    rec["incomplete"] = unreplayed or (look and may_be_incomplete(rec, target, rw))
    if rec["incomplete"]:
        log(f"not closed properly, some files may not show: {rec['name']} '{rec['label']}'")
    return True, ("mounted-rw" if rw else "mounted-ro"), target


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
def reconcile(devs=None):
    """Bring STATE in line with what is plugged in. Called every poll."""
    devs = lsblk() if devs is None else devs
    deny = fstab_denied()
    mounts = our_mounts()
    seen, disks = set(), {}
    for item in usb_disks(devs):
        d = item["disk"]
        did = disk_id(d)
        old = STATE["disks"].get(did, {})
        disks[did] = {
            "id": did, "dev": d["path"], "name": d["name"], "serial": (d.get("serial") or "").strip(),
            "model": (d.get("model") or "").strip(), "vendor": (d.get("vendor") or "").strip(),
            "size": d.get("size"), "server": item["server"],
            "health": old.get("health") or health(d["path"]), "parts": [],
        }
        if did not in STATE["disks"]:
            log(f"connected {did} {disks[did]['model']} {d['path']}")
        for p in item["parts"]:
            pid = f"{did}/{p['name']}"
            seen.add(pid)
            disks[did]["parts"].append(pid)
            rec = STATE["parts"].get(pid)
            if rec is None:
                rec = {"id": pid, "uuid": p.get("uuid") or "", "disk": did, "dev": p["path"],
                       "name": p["name"], "label": p.get("label") or "", "fstype": p.get("fstype") or "",
                       "size": p.get("size"), "state": "new", "message": "", "path": None}
                STATE["parts"][pid] = rec
            mps = [m for n in walk(p) for m in (n.get("mountpoints") or []) if m]
            if rec.get("path") and rec["path"] in mounts:
                rec["state"] = "mounted-rw" if (mounts[rec["path"]]["rw"] and rec["fstype"] in RW_TYPES) else "mounted-ro"
                continue
            if rec["state"] in MOUNTED:            # closed by someone else: don't reopen on our own
                rec.update(state="closed", path=None, message="Closed outside TidyDrive. Unplug and plug in again to reopen.")
                log(f"closed outside TidyDrive: {pid}")
                continue
            if rec["state"] != "new":
                continue
            if mps and all(m in mounts for m in mps):     # ours, from before a helper restart
                rec.update(path=mps[0], message="",
                           state="mounted-rw" if (mounts[mps[0]]["rw"] and rec["fstype"] in RW_TYPES) else "mounted-ro")
                rec["incomplete"] = may_be_incomplete(rec, mps[0], rec["state"] == "mounted-rw")
                log(f"adopted {pid} at {mps[0]}")
                continue
            if not pve_ready():                  # can't yet tell if a VM owns it: wait
                continue
            if item["server"]:
                rec.update(state="server", message="Part of the server's own storage. TidyDrive leaves it alone.")
            elif ids_of(p) & deny:
                rec.update(state="server", message="The server mounts this drive itself (/etc/fstab). TidyDrive leaves it alone.")
            elif rec["fstype"] in LOCKED_TYPES:
                rec.update(state="locked", message="Locked with BitLocker. Unlock it on Windows and copy the files off there.")
            elif not rec["fstype"]:
                rec.update(state="unsupported", message="Empty or unknown format.")
            elif mps:
                rec.update(state="busy-elsewhere", message="Already opened by the server elsewhere ("
                           + clean(mps[0]) + "). TidyDrive won't touch it.")
            else:
                ok, state, info = do_mount(rec, rw=False)
                if ok:
                    rec.update(state=state, path=info, message="")
                    log(f"opened read-only {pid} '{rec['label']}' at {info}")
                else:
                    rec.update(state=state, path=None, message=info)
                    log(f"could not open {pid}: {state} {info}")
    # drives that vanished
    for pid, rec in list(STATE["parts"].items()):
        if pid in seen:
            continue
        if rec.get("path") and rec["path"] in mounts:
            run(["umount", "-l", rec["path"]], timeout=30)
            try:
                os.rmdir(rec["path"])
            except OSError:
                pass
            log(f"unplugged WITHOUT eject: {pid} ('{rec['label']}')")
        del STATE["parts"][pid]
    for did in set(STATE["disks"]) - set(disks):
        log(f"disconnected {did}")
    STATE["disks"] = disks


def space(path):
    """Free/used bytes; gives up after 2 s so one dead drive can't freeze the list."""
    box = {}

    def probe():
        try:
            st = os.statvfs(path)
            box["v"] = (st.f_bavail * st.f_frsize, (st.f_blocks - st.f_bfree) * st.f_frsize)
        except OSError:
            pass
    t = threading.Thread(target=probe, daemon=True)
    t.start()
    t.join(2)
    return box.get("v", (None, None))


def view():
    out = []
    for did, d in STATE["disks"].items():
        parts = []
        for pid in d["parts"]:
            r = STATE["parts"][pid]
            free, used = space(r["path"]) if r["state"] in MOUNTED and r.get("path") else (None, None)
            ct_path = (CONF["ct_root"] + r["path"][len(CONF["root"]):]) if r.get("path") else None
            parts.append({"id": pid, "uuid": r["uuid"], "label": r["label"], "fstype": r["fstype"],
                          "size": r["size"], "free": free, "used": used,
                          "state": r["state"], "message": r["message"], "path": ct_path,
                          "can_allow_changes": r["fstype"] in RW_TYPES and r["state"] == "mounted-ro",
                          "incomplete": r["state"] in MOUNTED and bool(r.get("incomplete"))})
        out.append({"id": did, "model": d["model"], "vendor": d["vendor"], "size": d["size"],
                    "health": d["health"], "can_eject": not d["server"], "parts": parts})
    return {"ok": True, "drives": out}


# ----------------------------------------------------------------- requests
def find_part(ref):
    """Accept a part id, or a filesystem UUID if exactly one partition has it."""
    if ref in STATE["parts"]:
        return STATE["parts"][ref]
    hits = [r for r in STATE["parts"].values() if ref and r["uuid"] == ref]
    return hits[0] if len(hits) == 1 else None


BUSY = "Still in use. Stop the running job, then try again."


def allow_changes(rec):
    if rec["fstype"] not in RW_TYPES:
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
    if d["server"]:
        return {"ok": False, "error": "server", "message": "Not a TidyDrive drive."}
    recs = [STATE["parts"][pid] for pid in d["parts"]]
    if any(r["state"] in ("server", "busy-elsewhere") for r in recs):
        return {"ok": False, "error": "in-use-by-server",
                "message": "The server is using part of this drive. TidyDrive won't eject it."}
    # fresh look at this one disk: nothing outside our folder may use it
    try:
        now = lsblk(d["dev"])
    except Exception as e:
        return {"ok": False, "error": "gone", "message": "Drive not found: " + clean(e)[:100]}
    if len(now) != 1 or disk_id(now[0]) != d["id"] or now[0].get("tran") != "usb":
        return {"ok": False, "error": "changed", "message": "The drive changed. Try again in a moment."}
    for n in walk(now[0]):
        for m in n.get("mountpoints") or []:
            if m and not m.startswith(CONF["root"] + "/"):
                return {"ok": False, "error": "in-use-by-server",
                        "message": f"Also open at {clean(m)}. TidyDrive won't eject it."}
        if n is not now[0] and n.get("type") != "part":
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
            holders += dirs + files
    if holders:
        return {"ok": False, "error": "in-use-by-server", "message": "Something on the server is using this drive."}
    if dev_users([n["path"] for n in walk(now[0])]):
        return {"ok": False, "error": "in-use-by-server", "message": "A program on the server has this drive open. TidyDrive won't eject it."}
    mounted = [r for r in recs if r.get("path") and is_mount(r["path"])]
    users = sorted({u for r in mounted for u in busy_users(r["path"])})
    if users:
        log(f"eject refused {d['id']}: busy {users}")
        return {"ok": False, "error": "busy", "users": users,
                "message": "Still in use. Stop the running job, then eject again."}
    for r in mounted:
        ok, u = do_umount(r["path"])
        if not ok:
            return {"ok": False, "error": "busy", "users": u,
                    "message": "Still in use. Stop the running job, then eject again."}
        r.update(path=None, state="closed", message="Closed.")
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
    return {"ok": True, "safe": True, "message": "Safe to unplug."}


def exclusive_ok(dev):
    """True if nobody else holds the disk (exclusive open succeeds)."""
    try:
        fd = os.open(dev, os.O_RDONLY | os.O_EXCL)
        os.close(fd)
        return True
    except OSError:
        return False


def dev_users(devs):
    """Programs with the device nodes open, except our own Mac (APFS) reader."""
    rc, out, err = run(["fuser", "-v"] + devs, timeout=15)
    if rc not in (0, 1):
        return ["unknown (fuser failed)"]
    return sorted(n for n in fuser_names(out + err) if n not in ("kernel", "fsapfsmount"))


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
    A list answer also carries the shares."""
    if is_share_request(req):
        return handle_share(req)
    ans = handle_drives(req)
    if req.get("op") == "list" and ans.get("ok"):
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


def client(conn):
    try:
        with conn:
            try:
                conn.settimeout(30)
                if not peer_ok(conn):
                    conn.sendall(b'{"ok":false,"error":"denied"}\n')
                    return
                buf = b""
                while not buf.endswith(b"\n") and len(buf) < 4096:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    buf += chunk
                req = json.loads(buf.decode() or "{}")
                resp = handle(req) if isinstance(req, dict) else {"ok": False, "error": "bad-request"}
            except Exception as e:  # never crash the daemon on one bad request
                resp = {"ok": False, "error": "internal", "message": clean(e)[:200]}
            try:
                conn.sendall((json.dumps(resp) + "\n").encode())
            except OSError:
                pass
    finally:
        CLIENTS.release()


def cleanup_stale():
    """Drives unplugged while the helper was down: close their dead mounts."""
    for mp, m in our_mounts().items():
        src = m.get("source", "")
        if src.startswith("/dev/") and not os.path.exists(src):
            run(["umount", "-l", mp], timeout=30)
            try:
                os.rmdir(mp)
            except OSError:
                pass
            log(f"cleaned up stale mount {mp} (drive gone)")


def check():
    """Read-only: show what would happen, change nothing."""
    deny = fstab_denied()
    for item in usb_disks(lsblk()):
        d = item["disk"]
        print(f"USB disk {d['path']} {disk_id(d)} {(d.get('model') or '').strip()} size={d.get('size')}"
              + ("  SERVER STORAGE: left alone" if item["server"] else ""))
        for p in item["parts"]:
            rec = {"label": p.get("label") or "", "uuid": p.get("uuid") or "", "name": p["name"]}
            kind, opts = mount_options(p.get("fstype") or "", False)
            mps = [m for m in (p.get("mountpoints") or []) if m]
            if ids_of(p) & deny:
                what = "listed in /etc/fstab: left alone"
            elif mps:
                what = "already mounted at " + mps[0]
            elif kind:
                what = f"would open read-only ({kind}: {opts}) at '{target_for(rec)}'"
            else:
                what = "would not open (type " + (p.get("fstype") or "none") + ")"
            print(f"  {p['path']} {p.get('fstype')} '{clean(rec['label'])}' {rec['uuid']}: {what}")
    print("Non-USB disks are never touched.")


def main():
    args = sys.argv[1:]
    if "--config" in args:
        with open(args[args.index("--config") + 1]) as f:
            CONF.update(json.load(f))
    if "--check" in args:
        check()
        check_shares()
        return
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
        c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        c.connect(CONF["socket"])
        c.sendall((json.dumps(req) + "\n").encode())
        print(json.dumps(json.loads(c.makefile().readline()), indent=2))
        return
    os.makedirs(CONF["root"], mode=0o755, exist_ok=True)
    log("tidydrive-drives started")
    cleanup_stale()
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
