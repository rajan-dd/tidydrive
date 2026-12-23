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

Requests come as one JSON line on a Unix socket that only the TidyDrive
service user (host uid 102001) and root may use. Trust boundary: root inside
CT 100 can become that user, so CT 100 root is trusted to use these 4 verbs.
  {"op":"list"}
  {"op":"allow_changes","part":"<part id>"}
  {"op":"read_only","part":"<part id>"}
  {"op":"eject","disk":"<disk id>"}
Answer: one JSON line {"ok":true,...} or {"ok":false,"error":"...","message":"..."}.
Labels in answers are raw drive text: the web UI must escape them.
"""
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time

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
    if fstype in ("ext4", "ext3", "ext2"):
        return fstype, f"ro,noatime,{safe},noload"
    if fstype == "btrfs":
        return "btrfs", f"ro,noatime,{safe},rescue=nologreplay"
    if fstype in ("xfs", "f2fs"):
        return fstype, f"ro,noatime,{safe},norecovery"
    if fstype == "hfsplus":
        return "hfsplus", f"ro,{own},umask=0077,{safe}"
    if fstype == "apfs":                       # newer Macs: FUSE, read-only (libfsapfs-utils)
        return "apfs", f"allow_other,uid={c['uid']},gid={c['gid']},umask=0077"
    if fstype in ("iso9660", "udf"):
        return fstype, f"ro,{own},{safe}"
    return None, None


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
    if kind == "apfs":
        if not shutil.which("fsapfsmount"):
            os.rmdir(target)
            return False, "unsupported", "Mac (APFS) support isn't installed on the server yet."
        rc, _, err = run(["fsapfsmount", "-X", opts, rec["dev"], target])
    else:
        rc, _, err = run(["mount", "-w" if rw else "-r", "-t", kind, "-o", opts, rec["dev"], target])
    if rc != 0:
        try:
            os.rmdir(target)
        except OSError:
            pass
        state, msg = explain_failure(rec["name"], fstype, err)
        return False, state, msg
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
    None if it could not be checked (treated as 'no')."""
    try:
        for name in os.listdir(target):
            if name.lower() == "hiberfil.sys":
                with open(os.path.join(target, name), "rb") as f:
                    return f.read(4).lower() in (b"hibr", b"wake", b"rstr")
    except OSError:
        return None
    return False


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
                          "can_allow_changes": r["fstype"] in RW_TYPES and r["state"] == "mounted-ro"})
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


def handle(req):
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
        return
    if "--ask" in args:                       # root test client: --ask list | --ask eject <disk>
        i = args.index("--ask")
        op = args[i + 1]
        req = {"op": op}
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
