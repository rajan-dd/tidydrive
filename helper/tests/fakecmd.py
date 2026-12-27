#!/usr/bin/env python3
"""Fake stand-ins for mount, umount, sync, fuser, blockdev, lsblk, smartctl and dmesg.

Called as: fakecmd.py <state dir> <command> <args...>. Nothing here touches the system:
"mounting" only writes a line into <state dir>/mountinfo, which the helper under test
reads instead of /proc/self/mountinfo. Every call is recorded in <state dir>/calls.jsonl.
Behaviour is steered by <state dir>/control.json.
"""
import hashlib
import json
import os
import sys
import time

state, cmd, args = sys.argv[1], sys.argv[2], sys.argv[3:]
MI = os.path.join(state, "mountinfo")


def control():
    try:
        with open(os.path.join(state, "control.json")) as f:
            return json.load(f)
    except FileNotFoundError:
        return {}


def esc(p):
    return p.replace("\\", "\\134").replace(" ", "\\040").replace("\t", "\\011").replace("\n", "\\012")


def unesc(p):
    import re
    return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m.group(1), 8)), p)


def lines():
    try:
        with open(MI) as f:
            return [l for l in f.read().splitlines() if l]
    except FileNotFoundError:
        return []


def mounted(target):
    return [l for l in lines() if unesc(l.split()[4]) == target]


C = control()
rec = {"cmd": cmd, "argv": args, "env": sorted(k for k in os.environ if k in
       ("USER", "PASSWD", "PASSWD_FD", "PASSWD_FILE", "LOGNAME", "TD_FAKE"))}


def finish(rc, out="", err=""):
    rec["rc"] = rc
    with open(os.path.join(state, "calls.jsonl"), "a") as f:
        f.write(json.dumps(rec) + "\n")
    sys.stdout.write(out)
    sys.stderr.write(err)
    sys.exit(rc)


if cmd == "mount":
    kind, mode, opts, pos = None, "rw", "", []
    i = 0
    while i < len(args):
        a = args[i]
        if a == "-t":
            kind = args[i + 1]; i += 2; continue
        if a == "-o":
            opts = args[i + 1]; i += 2; continue
        if a == "-r":
            mode = "ro"
        elif a == "-w":
            mode = "rw"
        else:
            pos.append(a)
        i += 1
    src, target = pos
    if "ro" in opts.split(","):
        mode = "ro"
    for o in opts.split(","):
        if o.startswith("credentials="):
            p = o.split("=", 1)[1]
            st = os.lstat(p)
            data = open(p, "rb").read()
            rec["cred"] = {"mode": oct(st.st_mode & 0o7777), "uid": st.st_uid,
                           "keys": [l.split("=", 1)[0] for l in data.decode().splitlines()],
                           "sha256": hashlib.sha256(data).hexdigest()}
    for opt, fail in C.get("mount_fail_if_opt", {}).items():
        if opt in opts.split(","):
            finish(fail[0], "", fail[1])
    late = C.get("mount_late", {}).get(src)
    if late:
        # a mount that hangs, is killed, and still finishes in the "kernel" later
        if os.fork() == 0:
            os.setsid()
            time.sleep(late)
            n = 100 + len(lines())
            with open(MI, "a") as f:
                f.write(f"{n} 25 0:{n} / {esc(target)} ro,nosuid,nodev,noexec - cifs {esc(src)} ro\n")
            os._exit(0)
        time.sleep(3600)
    delay = C.get("mount_delay", {}).get(src)
    if delay:
        time.sleep(delay)
    fail = C.get("mount_fail", {}).get(src)
    if fail:
        finish(fail[0], "", fail[1])
    first = C.get("mount_fail_first", {}).get(src)
    if first:
        # fails the first n tries only: [rc, text, n]
        count_file = os.path.join(state, "mount_fail_count")
        n = int(open(count_file).read()) if os.path.exists(count_file) else 0
        with open(count_file, "w") as f:
            f.write(str(n + 1))
        if n < first[2]:
            finish(first[0], "", first[1])
    if not os.path.isdir(target) or os.path.islink(target):
        finish(32, "", f"mount: {target}: mount point does not exist.\n")
    if mounted(target):
        finish(32, "", f"mount: {target}: already mounted\n")
    fstype = "cifs" if kind == "cifs" else (kind or "auto")
    if C.get("mount_force_rw", {}).get(src):
        mode = "rw"
    n = 100 + len(lines())
    line = f"{n} 25 0:{n} / {esc(target)} {mode},nosuid,nodev,noexec - {fstype} {esc(src)} {mode}"
    with open(MI, "a") as f:
        f.write(line + "\n")
    content = C.get("content", {}).get(src)
    if content:
        for name, text in content.items():
            with open(os.path.join(target, name), "w") as f:
                f.write(text)
    finish(0)

if cmd == "umount":
    lazy = "-l" in args
    target = [a for a in args if not a.startswith("-")][0]
    fail = C.get("umount_fail", {}).get(target)
    if fail and not lazy:
        finish(fail[0], "", fail[1])
    if not mounted(target):
        finish(32, "", f"umount: {target}: not mounted.\n")
    keep = [l for l in lines() if unesc(l.split()[4]) != target]
    with open(MI, "w") as f:
        f.write("".join(l + "\n" for l in keep))
    # a real umount leaves the mount folder empty again
    if os.path.isdir(target):
        for name in os.listdir(target):
            os.unlink(os.path.join(target, name))
    finish(0)

if cmd == "fuser":
    paths = [a for a in args if not a.startswith("-")]
    out = []
    for p in paths:
        out += C.get("fuser", {}).get(p, [])
    err = "".join(f"{p}:\n" for p in paths) + "".join(f"                     {u}\n" for u in out)
    finish(0 if out else 1, "", err)

if cmd == "lsblk":
    devs = C.get("lsblk", [])
    paths = [a for a in args if a.startswith("/")]
    if paths:
        devs = [d for d in devs if d.get("path") in paths]
    finish(0, json.dumps({"blockdevices": devs}))

if cmd == "blockdev":
    fail = C.get("blockdev_fail")
    finish(1 if fail else 0, "", fail or "")

if cmd == "smartctl":
    finish(0, "SMART overall-health self-assessment test result: PASSED\n")

if cmd == "dmesg":
    finish(0, C.get("dmesg", ""))

if cmd in ("sync", "dmsetup"):
    finish(0)

finish(127, "", f"fakecmd: unknown command {cmd}\n")
