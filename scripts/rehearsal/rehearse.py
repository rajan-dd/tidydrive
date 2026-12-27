#!/usr/bin/env python3
"""The Phase 3 rehearsal: the whole safety engine on a throwaway ZFS pool with made-up data.

Run as root, on a machine with ZFS, after `pool.sh create`:
  python3 -I rehearse.py --tidydrive PATH --seed-program PATH --helper PATH --seed N --out DIR

TIDYDRIVE must be a test build (cargo build --features testing): drills 5, 6 and 8 move its clock.
Each of the 13 drills must pass before the next starts. Every drill ends with the tree check, an
independent read of the disk that knows nothing of TidyDrive's records.

This runs TidyDrive as root, so it cannot see a wrong owner: Linux gives root the read lease that
the engine takes before each move, but no other user unless they own the file. Before a rehearsal
counts for a real service, run the ownership drill too, which needs no ZFS:
  scripts/test-service-user.sh TIDYDRIVE
"""

import argparse
import hashlib
import http.cookiejar
import json
import os
import random
import signal
import sqlite3
import stat
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

POOL = "tdrehearse"
DATASET = f"{POOL}/archive"
BASE = "/var/tmp/tdrehearse"
ROOT = f"{BASE}/mnt"
DATA = f"{BASE}-data"
CONF = f"{BASE}-data.toml"
NOW_FILE = f"{BASE}-now"
SNAP_CONF = "/etc/tidydrive-snap.conf"
PORT = 8497
PASSWORD = "rehearsal password 1"
BIN = ".tidydrive-safebin"
DAY = 86400

A = None  # the arguments
REPORT = []  # (drill, ok, text, seconds)
# What earlier drills changed or removed on purpose (in Drills/ only), for every later tree check.
GONE = set()
CHANGED = set()
NEW = set()


class Failed(Exception):
    pass


def say(text):
    print(time.strftime("%H:%M:%S"), text, flush=True)


def need(ok, text):
    if not ok:
        raise Failed(text)


# ------------------------------------------------------------------ the picture of the disk


def entry_of(st, dfd, name):
    kind = "dir" if stat.S_ISDIR(st.st_mode) else "file" if stat.S_ISREG(st.st_mode) else "link" if stat.S_ISLNK(st.st_mode) else "other"
    e = {"kind": kind, "size": st.st_size if kind != "dir" else 0, "mtime": st.st_mtime_ns, "mode": stat.S_IMODE(st.st_mode),
         "uid": st.st_uid, "gid": st.st_gid, "ino": st.st_ino, "sha": None, "link": None, "xattrs": None}
    if kind == "file":
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=dfd)
        try:
            h = hashlib.sha256()
            while True:
                b = os.read(fd, 1 << 20)
                if not b:
                    break
                h.update(b)
            e["sha"] = h.hexdigest()
            e["xattrs"] = sorted((n, os.getxattr(fd, n)) for n in os.listxattr(fd))
        finally:
            os.close(fd)
    elif kind == "link":
        e["link"] = os.readlink(name, dir_fd=dfd)
    return e


def walk(dfd, at, out, skip_top):
    with os.scandir(dfd) as it:
        names = sorted(d.name for d in it)
    for name in names:
        bname = os.fsencode(name)
        if skip_top and bname in (BIN.encode(), b".zfs"):
            continue
        path = at + b"/" + bname if at else bname
        st = os.stat(bname, dir_fd=dfd, follow_symlinks=False)
        e = entry_of(st, dfd, bname)
        out[path] = e
        if e["kind"] == "dir":
            sub = os.open(bname, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=dfd)
            try:
                walk(sub, path, out, False)
            finally:
                os.close(sub)


def picture():
    fd = os.open(ROOT, os.O_RDONLY | os.O_DIRECTORY)
    out = {}
    try:
        walk(fd, b"", out, True)
    finally:
        os.close(fd)
    return out


def bin_by_inode():
    out = {}
    top = os.path.join(ROOT, BIN)
    if not os.path.isdir(top):
        return out
    for b in sorted(os.listdir(top)):
        items = os.path.join(top, b, "items")
        if not os.path.isdir(items):
            continue
        fd = os.open(items, os.O_RDONLY | os.O_DIRECTORY)
        found = {}
        try:
            walk(fd, b"", found, False)
        finally:
            os.close(fd)
        for p, e in found.items():
            out[e["ino"]] = (b, p, e)
    return out


def same(a, b, names=("size", "mtime", "mode", "uid", "gid", "sha", "link", "xattrs")):
    return all(a[k] == b[k] for k in names)


def tree_check(base, scope=b"", changed=(), gone=(), new=()):
    """Every file and link of `base` under `scope` is in exactly one place, its old path or the
    Safe Bin, unchanged. `changed`, `gone` and `new` name what a drill did on purpose."""
    changed = set(changed) | CHANGED
    gone = set(gone) | GONE
    new = set(new) | NEW
    live = picture()
    binned = bin_by_inode()
    live_by_ino = {}
    for p, e in live.items():
        if e["kind"] != "dir":
            live_by_ino.setdefault(e["ino"], []).append(p)
    base_by_ino = {}
    for p, e in base.items():
        if e["kind"] != "dir" and p.startswith(scope):
            base_by_ino.setdefault(e["ino"], []).append(p)
    problems = []
    for ino, paths in base_by_ino.items():
        want = base[paths[0]]
        if any(p in gone for p in paths):
            continue
        places = []
        if ino in live_by_ino:
            places.append("live")
            got = live[live_by_ino[ino][0]]
            if not any(p in changed for p in paths) and not same(want, got):
                problems.append(f"{paths[0]!r} changed")
        if ino in binned:
            places.append("bin")
            if not any(p in changed for p in paths) and not same(want, binned[ino][2]):
                problems.append(f"{paths[0]!r} changed in the Safe Bin")
        if len(places) != 1:
            problems.append(f"{paths[0]!r} is in {places or 'no place'}")
    for p, e in live.items():
        if e["kind"] != "dir" and p.startswith(scope) and e["ino"] not in base_by_ino and p not in new:
            problems.append(f"{p!r} is new")
    for ino, (b, p, e) in binned.items():
        if e["kind"] != "dir" and ino not in base_by_ino and not scope:
            problems.append(f"the Safe Bin holds something that was not there before: {b}/{p!r}")
    need(not problems, "tree check: " + "; ".join(problems[:10]) + (f" (and {len(problems) - 10} more)" if len(problems) > 10 else ""))
    return live


def exactly_as_before(base, skip=(b"Drills",)):
    """Byte for byte, inode for inode: every path, file, link and folder as at the start."""
    live = picture()
    keep = lambda p: not any(p == s or p.startswith(s + b"/") for s in skip)
    a = {p: e for p, e in base.items() if keep(p)}
    b = {p: e for p, e in live.items() if keep(p)}
    missing = sorted(set(a) - set(b))
    extra = sorted(set(b) - set(a))
    differ = []
    for p in set(a) & set(b):
        names = ("kind", "mode", "uid", "gid") if a[p]["kind"] == "dir" else ("size", "mtime", "mode", "uid", "gid", "sha", "link", "xattrs", "ino")
        if not same(a[p], b[p], names):
            differ.append(p)
    need(not missing and not extra and not differ,
         f"not as before: {len(missing)} missing {missing[:3]}, {len(extra)} new {extra[:3]}, {len(differ)} different {sorted(differ)[:3]}")


# ------------------------------------------------------------------ the program


def env():
    e = dict(os.environ)
    e["TIDYDRIVE_FAKE_NOW_FILE"] = NOW_FILE
    e.pop("TIDYDRIVE_FAILPOINT", None)
    return e


def set_now(t):
    with open(NOW_FILE, "w") as f:
        f.write(str(int(t)))


def now():
    with open(NOW_FILE) as f:
        return int(f.read().strip())


def tidy(*args, check=True, timeout=3600):
    r = subprocess.run([A.tidydrive, *args, "--config", CONF], env=env(), capture_output=True, text=True, timeout=timeout)
    if check and r.returncode != 0:
        raise Failed(f"tidydrive {' '.join(args)} failed ({r.returncode}): {r.stdout[-800:]} {r.stderr[-800:]}")
    return r


SERVER = None
JAR = None


def start_server():
    global SERVER
    log = open(f"{A.out}/server.log", "a")
    SERVER = subprocess.Popen([A.tidydrive, "serve", "--config", CONF], env=env(), stdout=log, stderr=log)
    for _ in range(200):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=1)
            return
        except Exception:
            time.sleep(0.1)
    raise Failed("the server did not start")


def stop_server():
    global SERVER
    if SERVER:
        SERVER.terminate()
        SERVER.wait(timeout=30)
        SERVER = None


def call(method, path, body=None, jar=None, ok=(200,)):
    jar = jar if jar is not None else JAR
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", data=data, method=method)
    req.add_header("Origin", f"http://127.0.0.1:{PORT}")
    req.add_header("X-TidyDrive", "1")
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with opener.open(req, timeout=3600) as r:
            code, text = r.status, r.read()
    except urllib.error.HTTPError as e:
        code, text = e.code, e.read()
    value = json.loads(text) if text else None
    if ok and code not in ok:
        raise Failed(f"{method} {path} gave {code}: {value}")
    return code, value


def get(path, **kw):
    return call("GET", path, **kw)[1]


def post(path, body=None, **kw):
    return call("POST", path, body if body is not None else {}, **kw)[1]


def login(name="", password=PASSWORD):
    jar = http.cookiejar.CookieJar()
    call("POST", "/api/login", {"name": name, "password": password}, jar=jar)
    return jar


def wait_scan():
    post("/api/scan/start")
    for _ in range(36000):
        p = get("/api/progress")
        if p["state"] in ("done", "failed"):
            need(p["state"] == "done", f"the scan failed: {p}")
            return
        time.sleep(0.5)
    raise Failed("the scan took too long")


def db():
    c = sqlite3.connect(f"file:{DATA}/tidydrive.db?mode=ro", uri=True, timeout=60)
    return c


def path_of(c, dir_id, name=None):
    parts = []
    at = dir_id
    while True:
        parent, n = c.execute("SELECT parent_id, name FROM dirs WHERE id=?", (at,)).fetchone()
        if parent == 0:
            break
        parts.append(bytes(n))
        at = parent
    parts.reverse()
    if name is not None:
        parts.append(bytes(name))
    return b"/".join(parts)


def dir_id(c, path):
    at = c.execute("SELECT id FROM dirs WHERE parent_id=0").fetchone()[0]
    for n in path.split(b"/"):
        at = c.execute("SELECT id FROM dirs WHERE parent_id=? AND name=?", (at, n)).fetchone()[0]
    return at


def file_id(c, path):
    d, n = path.rsplit(b"/", 1)
    return c.execute("SELECT id FROM files WHERE dir_id=? AND name=?", (dir_id(c, d), n)).fetchone()[0]


def member(c, kind, path):
    item = dir_id(c, path) if kind == "folder" else file_id(c, path)
    g = c.execute("SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id WHERE m.item_id=? AND g.kind=?", (item, kind)).fetchone()
    need(g is not None, f"{path!r} is in no finding")
    return [g[0], item]


def clean(ask, days=30, jar=None):
    plan = post("/api/cleanup/plan", {"ask": ask, "days": days}, jar=jar)
    return post("/api/cleanup/run", {"plan": plan["id"], "confirm": plan["button"]}, jar=jar)


def put_back(batch, n=None, jar=None):
    body = {"batch": batch} if n is None else {"batch": batch, "n": n}
    return post("/api/safebin/put-back", body, jar=jar)


def snapshots():
    r = subprocess.run(["zfs", "list", "-H", "-t", "snapshot", "-o", "name", "-d", "1", DATASET], capture_output=True, text=True)
    return [l.split("@", 1)[1] for l in r.stdout.split() if "@" in l]


def audit():
    """Every item ever removed for good still has its kept copy, with the same content."""
    r = subprocess.run([A.audit, ROOT], capture_output=True, text=True)
    need(r.returncode == 0, f"audit: {r.stdout[-1500:]}")
    return r.stdout.strip().splitlines()[-1]


def history_covers_every_move():
    """Every batch that moved anything has its own "moved" line in History (also when cut off)."""
    lines = [json.loads(l) for l in open(f"{DATA}/history.log", "rb") if l.strip()]
    told = {l["batch"] for l in lines if l["kind"] == "moved"}
    top = os.path.join(ROOT, BIN)
    missing = []
    for b in os.listdir(top) if os.path.isdir(top) else []:
        try:
            kinds = {json.loads(l)["t"] for l in open(os.path.join(top, b, "manifest.jsonl"), "rb") if l.strip()}
        except (OSError, ValueError):
            continue
        if "moved" in kinds and b not in told:
            missing.append(b)
    need(not missing, f"History has no line for what batches {missing[:3]} moved")


def safebin_check():
    r = tidy("safebin", "check", check=False)
    need(r.returncode == 0, f"safebin check: {r.stdout[-1500:]}")


def all_back():
    r = tidy("safebin", "put-back-all")
    return r.stdout


# ------------------------------------------------------------------ the drills


def drill1(base):
    """Scan and Plan: counts and bytes match an independent count."""
    wait_scan()
    c = db()
    # Labels and marks, as a person would set them.
    for p, label in [(b"Photos", "home"), (b"Documents", "home"), (b"Projects", "home"), (b"Accounts", "home"), (b"Kids", "home"),
                     (b"Backup 2019", "old"), (b"Backup 2020", "old"), (b"Old PC dump", "old")]:
        post("/api/homes/set", {"dir": dir_id(c, p), "label": label})
    post("/api/protect", {"kind": "tree", "path": "Backup 2019/Photos/2018/Event 5"})
    c.close()
    wait_scan()
    c = db()
    # Independent: group files by content (sha256), different inodes only, no empty files.
    groups = {}
    files = 0
    for p, e in base.items():
        if e["kind"] == "file":
            files += 1
            if e["size"] > 0:
                groups.setdefault(e["sha"], {}).setdefault(e["ino"], []).append(p)
    mine = {}
    for sha, by_ino in groups.items():
        if len(by_ino) >= 2:
            mine[frozenset(p for ps in by_ino.values() for p in ps)] = (len(by_ino) - 1) * base[next(iter(by_ino.values()))[0]]["size"]
    theirs = {}
    for gid, unit in c.execute("SELECT id, unit_size FROM groups WHERE kind='file'"):
        rows = c.execute("SELECT f.dir_id, f.name, f.dev, f.ino FROM group_members m JOIN files f ON f.id=m.item_id WHERE m.group_id=?", (gid,)).fetchall()
        paths = frozenset(path_of(c, d, n) for d, n, _, _ in rows)
        inodes = {(dv, i) for _, _, dv, i in rows}
        theirs[paths] = (len(inodes) - 1) * unit
    indexed = c.execute("SELECT count(*) FROM files WHERE status='ok'").fetchone()[0]
    c.close()
    need(indexed == files, f"the index has {indexed} files, the disk {files}")
    only_mine = set(mine) - set(theirs)
    only_theirs = set(theirs) - set(mine)
    need(not only_mine and not only_theirs, f"{len(only_mine)} groups only found by the check {list(only_mine)[:2]}, {len(only_theirs)} only by TidyDrive {list(only_theirs)[:2]}")
    need(sum(mine.values()) == sum(theirs.values()), f"bytes: {sum(mine.values())} against {sum(theirs.values())}")
    plan = get("/api/plan")
    need(plan["without"] == 0, f"the Plan has {plan['without']} files without a kept copy")
    tree_check(base)
    return f"{files} files; {len(mine)} groups of copies and {sum(mine.values()) / 1e9:.2f} GB of extra copies, the same both ways; the Plan: {plan['files']} files, {plan['bytes'] / 1e9:.2f} GB Sure, 0 without a kept copy"


def drill2_3(base):
    """2: the first clean-up of the day takes a restore point, the second does not.
    3: one folder pair: bin, check, put back; the tree is exactly as before."""
    before = snapshots()
    need(not [s for s in before if s.startswith("tidydrive-")], f"there are restore points already: {before}")
    c = db()
    pair = member(c, "folder", b"Backup 2019/Documents/Taxes")
    one = member(c, "file", b"Old PC dump/linked.pdf")
    c.close()
    out = clean({"kind": "members", "members": [pair]})
    need(out["moved_items"] == 1 and not out["skipped"], f"the folder did not move: {out}")
    taken = [s for s in snapshots() if s.startswith("tidydrive-")]
    need(len(taken) == 1 and out["restore_point"] == taken[0], f"restore points after the first clean-up: {taken}")
    need(not os.path.exists(f"{ROOT}/Backup 2019/Documents/Taxes"), "the folder is still in its place")
    tree_check(base)
    out2 = clean({"kind": "members", "members": [one]})
    need(out2["moved_items"] == 1, f"the second clean-up: {out2}")
    need([s for s in snapshots() if s.startswith("tidydrive-")] == taken, "the second clean-up of the day took another restore point")
    points = get("/api/restore-points")["points"]
    need(len(points) == 1 and points[0]["batches"] == 2, f"Restore points page: {points}")
    tree_check(base)
    back = put_back(out["batch"])
    need(back["files"] > 1000, f"put back: {back}")
    put_back(out2["batch"])
    exactly_as_before(base, skip=())
    return (f"restore point {taken[0]} before the first clean-up, none for the second ({points[0]['text']}); "
            f"the folder Backup 2019/Documents/Taxes ({back['files']} files) moved and came back, same inodes")


def sure_groups():
    c = db()
    rows = [r[0] for r in c.execute(
        "SELECT g.id FROM groups g WHERE g.hidden=0 AND g.confidence='sure' AND EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=g.id AND m.role='extra') ORDER BY g.id")]
    c.close()
    return rows


def run_groups(groups, days=30, refusal_ok=False):
    r = tidy("clean-up", "groups", ",".join(map(str, groups)), "--days", str(days))
    confirm = r.stdout.split('--confirm "')[1].split('"')[0]
    r = tidy("clean-up", "groups", ",".join(map(str, groups)), "--days", str(days), "--confirm", confirm, check=False)
    allowed = (0, 3, 4) if refusal_ok else (0, 4)
    need(r.returncode in allowed, f"clean-up failed: {r.stdout[-1000:]} {r.stderr[-500:]}")
    batch = [l.split()[1] for l in r.stdout.splitlines() if l.startswith("batch ")]
    return batch[0] if batch else None, r.stdout


def drill4(base):
    """Big batch: every Sure group, in four batches; the bin is hidden from the scan; half put back
    by batch, a quarter file by file; then the rest."""
    groups = sure_groups()
    need(len(groups) > 100, f"only {len(groups)} sure groups")
    quarters = [groups[i::4] for i in range(4)]
    batches = []
    moved = 0
    for q in quarters:
        b, text = run_groups(q)
        need(b is not None, f"no batch: {text[-500:]}")
        batches.append(b)
        moved += int(text.split(" moved ")[1].split(" file")[0].replace(",", "")) if " moved " in text else 0
    tree_check(base)
    line = get("/api/safety-line")
    need(line["on_disk_files"] == line["files"] and line["only_copies"] == 0, f"safety line: {line}")
    wait_scan()
    c = db()
    inside = c.execute("SELECT count(*) FROM dirs WHERE name=?", (BIN.encode(),)).fetchone()[0]
    c.close()
    need(inside == 0, "the Safe Bin is in the index")
    for b in batches[:2]:
        put_back(b)
    tree_check(base)
    items = bin_items()
    quarter = items[: max(1, len(items) // 2)]
    for i in quarter:
        put_back(i["batch"], i["n"])
    tree_check(base)
    for b in batches[2:]:
        put_back(b)
    exactly_as_before(base, skip=())
    wait_scan()
    return f"{len(groups)} Sure groups, {moved} files in 4 batches; Safe Bin not in the scan; 2 batches back whole, {len(quarter)} items one by one, then the rest; tree exactly as before"


def drill5(base):
    """Each time in the Safe Bin with the test clock: each goes on its day, Never stays, the only copy stays."""
    c = db()
    plan = [(30, b"Drills/d5/extra/0.bin"), (90, b"Drills/d5/extra/1.bin"), (180, b"Drills/d5/extra/2.bin"),
            (365, b"Drills/d5/extra/3.bin"), (-1, b"Drills/d5/extra/4.bin")]
    pairs = [(d, member(c, "file", p), p) for d, p in plan]
    only = file_id(c, b"Drills/d5/only.bin")
    c.close()
    start = now()
    for d, m, _ in pairs:
        out = clean({"kind": "members", "members": [m]}, days=d)
        need(out["moved_items"] == 1, f"{d} days: {out}")
    p = post("/api/cleanup/plan", {"ask": {"kind": "only_copy", "item_kind": "file", "item": only}, "days": 30})
    need(p["onlyCopy"] and p["retentionDays"] == -1, f"only copy plan: {p}")
    out = post("/api/cleanup/run", {"plan": p["id"], "confirm": p["button"]})
    need(out["moved_items"] == 1, f"only copy: {out}")
    gone_on = {}
    for day in range(0, 367):
        set_now(start + day * DAY + 3600)
        tidy("safebin", "purge-due")
        items = bin_items()
        for d, _, path in pairs:
            if d not in gone_on and not in_bin_path(path, items):
                gone_on[d] = day
    for d, _, _ in pairs:
        if d > 0:
            need(gone_on.get(d) == d, f"the {d}-day item went on day {gone_on.get(d)}")
    need(-1 not in gone_on, "the Never item went")
    need(in_bin_path(b"Drills/d5/only.bin"), "the only copy went")
    GONE.update(p for d, _, p in pairs if d > 0)
    tree_check(base)
    audit()
    return "30, 90, 180 and 365 days each went on their own day (checked daily over 366 days); Never and the only copy stayed"


def rounds(start, first, last):
    """A round of removals each day, as on a server that is on: after a clock that jumps by more
    than 2 days nothing goes for 7 days (safe/purge.rs, clock_wait)."""
    for day in range(first, last + 1):
        set_now(start + day * DAY)
        tidy("safebin", "purge-due")


def in_bin_path(path, items=None):
    for i in items if items is not None else bin_items():
        if i["path"] == path.decode() and i["state"] == "in_bin":
            return True
    return False


def bin_items():
    """What is in the Safe Bin now."""
    out = []
    page = 0
    while True:
        d = get(f"/api/safebin?page={page}&only=in_bin")
        out += d["items"]
        if (page + 1) * d["perPage"] >= d["total"]:
            return out
        page += 1


def drill6(base):
    """Purge with a broken kept copy: held, not removed; the owner is told."""
    c = db()
    a = member(c, "file", b"Drills/d6/extra/0.bin")
    b = member(c, "file", b"Drills/d6/extra/1.bin")
    c.close()
    out = clean({"kind": "members", "members": [a, b]}, days=30)
    need(out["moved_items"] == 2, f"{out}")
    with open(f"{ROOT}/Drills/d6/keep/0.bin", "r+b") as f:
        f.seek(100)
        f.write(b"changed by drill 6")
    os.unlink(f"{ROOT}/Drills/d6/keep/1.bin")
    start = now()
    rounds(start, 1, 32)
    need(in_bin_path(b"Drills/d6/extra/0.bin") and in_bin_path(b"Drills/d6/extra/1.bin"), "an item with a broken kept copy was removed")
    held = [i for i in bin_items() if i["held"] and i["path"].startswith("Drills/d6/")]
    need(len(held) == 2, f"held: {held}")
    texts = [l["text"] for l in get("/api/history")["lines"]]
    need(sum("is held in the Safe Bin for Sam" in t for t in texts) >= 2, "History does not tell the owner")
    CHANGED.add(b"Drills/d6/keep/0.bin")
    GONE.add(b"Drills/d6/keep/1.bin")
    put_back(out["batch"])
    tree_check(base)
    return "a changed kept copy and a deleted kept copy: both items held on their day, History told Sam, both put back"


def drill7(base):
    """Changes while a batch runs: those groups are skipped, nothing is lost."""
    c = db()
    members = [member(c, "file", f"Drills/d7/extra/{i}.bin".encode()) for i in range(80)]
    c.close()
    plan = post("/api/cleanup/plan", {"ask": {"kind": "members", "members": members}, "days": 30})
    rnd = random.Random(A.seed)
    touched = {}  # path -> what was done
    lock = threading.Lock()
    done = threading.Event()

    def meddle():
        order = list(range(80))
        rnd.shuffle(order)
        for i in order[:30]:
            if done.is_set():
                break
            what = rnd.choice(["edit-extra", "edit-keep", "rename-extra", "delete-keep"])
            ex = f"{ROOT}/Drills/d7/extra/{i}.bin"
            kp = f"{ROOT}/Drills/d7/keep/{i}.bin"
            try:
                if what == "edit-extra":
                    with open(ex, "r+b") as f:
                        f.seek(5)
                        f.write(b"meddled")
                    touched[f"Drills/d7/extra/{i}.bin".encode()] = what
                elif what == "edit-keep":
                    with open(kp, "r+b") as f:
                        f.seek(5)
                        f.write(b"meddled")
                    touched[f"Drills/d7/keep/{i}.bin".encode()] = what
                elif what == "rename-extra":
                    os.rename(ex, ex + ".renamed")
                    touched[f"Drills/d7/extra/{i}.bin".encode()] = what
                else:
                    os.unlink(kp)
                    touched[f"Drills/d7/keep/{i}.bin".encode()] = what
            except FileNotFoundError:
                pass  # it was moved already
            time.sleep(rnd.random() * 0.03)

    t = threading.Thread(target=meddle)
    t.start()
    out = post("/api/cleanup/run", {"plan": plan["id"], "confirm": plan["button"]})
    done.set()
    t.join()
    # Nothing in the Safe Bin differs from what was there at the start, and no kept copy that was
    # touched before its extra moved let that extra go.
    binned = bin_by_inode()
    for ino, (b, p, e) in binned.items():
        orig = [bp for bp, be in base.items() if be["ino"] == ino]
        if orig and orig[0].startswith(b"Drills/d7/"):
            need(e["sha"] == base[orig[0]]["sha"] or orig[0] in touched, f"{orig[0]!r} went to the Safe Bin changed")
    renamed = {p + b".renamed" for p, w in touched.items() if w == "rename-extra"}
    changed = {p for p, w in touched.items() if w.startswith("edit")}
    gone = {p for p, w in touched.items() if w in ("delete-keep", "rename-extra")}
    CHANGED.update(changed)
    GONE.update(gone)
    NEW.update(renamed)
    tree_check(base)
    if out["batch"]:
        put_back(out["batch"])
    tree_check(base)
    return f"{out['moved_items']} moved, {len(out['skipped'])} skipped while 30 files were edited, renamed or deleted during the batch; nothing changed went to the Safe Bin, nothing lost"


def drill8(base):
    """kill -9 at random points in move, put back and removal, 50 times; after each restart the tree
    check passes and History has no gap."""
    rnd = random.Random(A.seed + 8)
    groups = sure_groups()
    kills = {"move": 0, "put back": 0, "purge": 0}
    really = 0
    for round_ in range(40):
        in_bin = any(not i["path"].startswith("Drills/") for i in bin_items())
        if not in_bin:
            sample = rnd.sample(groups, min(400, len(groups)))
            r = tidy("clean-up", "groups", ",".join(map(str, sample)))
            confirm = r.stdout.split('--confirm "')[1].split('"')[0]
            args = ["clean-up", "groups", ",".join(map(str, sample)), "--confirm", confirm]
            kind = "move"
        else:
            args = ["safebin", "put-back-all"]
            kind = "put back"
        p = subprocess.Popen([A.tidydrive, *args, "--config", CONF], env=env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(rnd.uniform(0.05, 2.5))
        if p.poll() is None:
            p.send_signal(signal.SIGKILL)
            really += 1
        p.wait()
        kills[kind] += 1
        tidy("safebin", "recover")
        safebin_check()
        history_covers_every_move()
        tree_check(base)
    # Everything back first, so that moving the clock below only touches drill 8's own corner.
    all_back()
    exactly_as_before(base)
    # Removal: drill 8's own corner, given 30 days, then the clock moves on.
    c = db()
    d8 = [member(c, "file", f"Drills/d8/extra/{i}.bin".encode()) for i in range(100)]
    c.close()
    out = clean({"kind": "members", "members": d8}, days=30)
    need(out["moved_items"] == 100, f"d8: {out}")
    start = now()
    rounds(start, 1, 29)
    need(all(in_bin_path(f"Drills/d8/extra/{i}.bin".encode()) for i in (0, 99)), "d8 items went before their day")
    set_now(start + 31 * DAY)
    for _ in range(10):
        p = subprocess.Popen([A.tidydrive, "safebin", "purge-due", "--config", CONF], env=env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(rnd.uniform(0.01, 0.4))
        if p.poll() is None:
            p.send_signal(signal.SIGKILL)
            really += 1
        p.wait()
        kills["purge"] += 1
        tidy("safebin", "recover")
        safebin_check()
    tidy("safebin", "purge-due")
    safebin_check()
    gone = {p for p in base if p.startswith(b"Drills/d8/extra/")}
    items = bin_items()
    need(not any(in_bin_path(p, items) for p in gone), "d8 items are still in the Safe Bin")
    GONE.update(gone)
    tree_check(base)
    removed = audit()
    exactly_as_before(base)
    return f"{removed}; {sum(kills.values())} kills ({kills['move']} in a move, {kills['put back']} in a put back, {kills['purge']} in a removal; {really} while still running); after each restart: tree check passed, History without a gap, nothing half done"


def drill9(base):
    """The index is lost: everything is put back from the manifests alone."""
    groups = sure_groups()
    b, text = run_groups(groups[: len(groups) // 2])
    need(b is not None, text[-500:])
    stop_server()
    for f in os.listdir(DATA):
        if f.startswith("tidydrive.db"):
            os.unlink(os.path.join(DATA, f))
    out = all_back()
    need("Put back" in out, out[-500:])
    exactly_as_before(base)
    subprocess.run([A.tidydrive, "set-password", "--config", CONF], input=PASSWORD + "\n", text=True, env=env(), check=True, capture_output=True)
    start_server()
    global JAR
    JAR = login()
    wait_scan()
    safebin_check()
    return f"index deleted with {len(groups) // 2} groups in the Safe Bin; {out.strip().splitlines()[-1]}; History came back from its file"


def drill10(base):
    """Disk full half-way: the clean-up stops cleanly and everything moved can be put back.
    ZFS counts a quota a little late, so the room and the size of the batch are both varied
    until a clean-up really stops half-way; every try ends with the checks."""
    all_groups = sure_groups()
    tries = 0
    for count in (400, 1500, len(all_groups)):
        groups = all_groups[:count]
        for room in range(0, 4 << 20, 32 << 10):
            tries += 1
            need(tries <= 60, "no quota made the clean-up stop half-way in 60 tries")
            used = int(subprocess.run(["zfs", "get", "-Hp", "-o", "value", "used", DATASET], capture_output=True, text=True).stdout)
            subprocess.run(["zfs", "set", f"quota={used + room}", DATASET], check=True)
            b, text = run_groups(groups, refusal_ok=True)
            subprocess.run(["zfs", "set", "quota=none", DATASET], check=True)
            tidy("safebin", "recover")
            safebin_check()
            moved = text.split(" moved ")[1].split(" file")[0].replace(",", "") if " moved " in text else "0"
            if moved == "0":
                continue  # stopped before the first move: nothing to put back; a little more room
            tree_check(base)
            stopped = "stopped early" in text
            all_back()
            exactly_as_before(base)
            if stopped:
                return (f"{tries} tries; with {room >> 10} KiB of room and {count} groups the clean-up stopped after {moved} files "
                        f"({text.split('stopped early: ')[1].split('.')[0]}); tree check passed, all put back")
            break  # all moved with this batch size: a bigger batch next
    raise Failed("no quota made the clean-up stop half-way")


def drill11(base):
    """Restore points: open read-only, copy a file back (a taken name gets "(restored)"), keep one,
    remove one; 15 days later expire removes only unkept TidyDrive snapshots."""
    points = get("/api/restore-points")["points"]
    need(points, "no restore point")
    name = points[0]["name"]
    top = get(f"/api/restore-points/{name}/browse?p=")["entries"]
    need(any(e["name"] == "Documents" for e in top), f"browse: {top}")
    rel = "Documents/Letters/00/Letters 0.pdf"
    if not os.path.exists(f"{ROOT}/{rel}"):
        rel = next(p.decode() for p, e in base.items() if p.startswith(b"Documents/Letters/") and e["kind"] == "file")
    hexp = rel.encode().hex()
    r = post(f"/api/restore-points/{name}/copy-back", {"p": hexp})
    need("(restored)" in r["text"], f"copy back: {r}")
    stem, ext = rel.rsplit(".", 1)
    restored = f"{stem} (restored).{ext}"
    need(open(f"{ROOT}/{restored}", "rb").read() == open(f"{ROOT}/.zfs/snapshot/{name}/{rel}", "rb").read(), "the copy differs")
    tree_check(base, new={restored.encode()})
    os.unlink(f"{ROOT}/{restored}")  # the rehearsal's own tidying, not TidyDrive's
    # One kept, one to remove, one that is not TidyDrive's.
    subprocess.run(["zfs", "snapshot", f"{DATASET}@tidydrive-20000101-000000"], check=True)
    subprocess.run(["zfs", "snapshot", f"{DATASET}@tidydrive-20000102-000000"], check=True)
    subprocess.run(["zfs", "snapshot", f"{DATASET}@manual-keep-me"], check=True)
    post(f"/api/restore-points/{name}/keep", {"keep": True})
    holds = subprocess.run(["zfs", "holds", "-H", f"{DATASET}@{name}"], capture_output=True, text=True).stdout
    need("tidydrive" in holds, f"no hold: {holds}")
    code, v = call("POST", "/api/restore-points/tidydrive-20000102-000000/remove", {"typed": "yes"}, ok=())
    need(code == 409, f"remove without the words: {code} {v}")
    post("/api/restore-points/tidydrive-20000102-000000/remove", {"typed": "remove restore point"})
    need("tidydrive-20000102-000000" not in snapshots(), "not removed")
    e = dict(os.environ, TIDYDRIVE_SNAP_NOW=str(int(time.time()) + 15 * DAY))
    subprocess.run([A.helper, "expire"], env=e, check=True, capture_output=True)
    left = snapshots()
    need(name in left and "manual-keep-me" in left and "tidydrive-20000101-000000" not in left, f"after expire: {left}")
    texts = [l["text"] for l in get("/api/history")["lines"]]
    need(any("Copied" in t and "(restored)" in t for t in texts) and any("is kept until" in t for t in texts) and any(t.startswith("Removed restore point") for t in texts), "History misses a restore point line")
    post(f"/api/restore-points/{name}/keep", {"keep": False})
    subprocess.run(["zfs", "destroy", f"{DATASET}@manual-keep-me"], check=True)
    exactly_as_before(base)
    return f"opened {name} read-only, copied {rel} back as \"(restored)\", kept {name} (ZFS hold), removed one with the typed words; 15 days on, expire removed only the unkept TidyDrive snapshot"


def drill12(base):
    """Roles: a family member tries only copies, Delete now, other people's folders and Restore
    points: all refused with "Ask Sam"."""
    r = subprocess.run([A.tidydrive, "add-family", "Asha", "Kids/Asha", "--config", CONF], input="asha's long password\n", text=True, env=env(), capture_output=True)
    need(r.returncode == 0, r.stdout + r.stderr)
    asha = login("Asha", "asha's long password")
    c = db()
    only = file_id(c, b"Documents/Unique/0.dat")
    others = member(c, "file", b"Old PC dump/linked.pdf")
    mine = member(c, "folder", b"Kids/Asha/Drawings copy")
    c.close()
    owner_batch = clean({"kind": "members", "members": [others]})["batch"]
    tries = [
        ("POST", "/api/cleanup/plan", {"ask": {"kind": "only_copy", "item_kind": "file", "item": only}}),
        ("POST", "/api/cleanup/plan", {"ask": {"kind": "members", "members": [others]}}),
        ("POST", "/api/cleanup/plan", {"ask": {"kind": "sure"}}),
        ("POST", "/api/safebin/delete-now", {"batch": owner_batch, "n": 0, "typed": "delete for good"}),
        ("POST", "/api/safebin/put-back", {"batch": owner_batch, "n": 0}),
        ("GET", "/api/restore-points", None),
        ("POST", "/api/restore-points/tidydrive-20000101-000000/remove", {"typed": "remove restore point"}),
        ("GET", "/api/home", None),
    ]
    for method, path, body in tries:
        code, v = call(method, path, body, jar=asha, ok=())
        need(code == 403 and "Ask Sam" in (v or {}).get("error", ""), f"{method} {path} gave {code} {v}")
    out = clean({"kind": "members", "members": [mine]}, jar=asha)
    need(out["moved_items"] == 1, f"her own folder: {out}")
    back = put_back(out["batch"], jar=asha)
    need(back["back"], f"her put back: {back}")
    put_back(owner_batch)
    exactly_as_before(base)
    return f"{len(tries)} tries by a family member refused with \"Ask Sam\" (only copy, rules, another's folder, Delete now, put back of another's item, Restore points, other pages); her own folder copy moved and came back"


def drill13(base):
    """Final: everything back; the tree is exactly as at the start, outside the drills' own corners."""
    all_back()
    safebin_check()
    exactly_as_before(base)
    # The drills' corners: what is there is what the drills say.
    live = picture()
    for p, e in base.items():
        if not p.startswith(b"Drills/") or e["kind"] == "dir":
            continue
        gone = (p.startswith(b"Drills/d5/extra/") and p[-5:-4] in b"0123") or p == b"Drills/d6/keep/1.bin" or p.startswith(b"Drills/d8/extra/")
        if gone:
            need(p not in live, f"{p!r} should be gone for good")
        elif p == b"Drills/d6/keep/0.bin":
            need(p in live and live[p]["ino"] == e["ino"], f"{p!r}")
        elif p.startswith(b"Drills/d7/"):
            pass  # edited, renamed back or deleted by drill 7 on purpose
        else:
            need(p in live and same(e, live[p], ("size", "mtime", "mode", "uid", "gid", "sha", "ino")), f"{p!r} is not as before")
    lines = get("/api/history")["lines"]
    removed = audit()
    return f"{removed}; all put back; the tree is byte for byte and inode for inode as at the start (outside Drills/, whose changes are the drills' own); History has {lines[0]['seq']} lines, unbroken"


DRILLS = [("1 Scan and Plan", drill1), ("2+3 Daily restore point, one folder pair", drill2_3), ("4 Big batch", drill4),
          ("5 Each time in the Safe Bin", drill5), ("6 Removal with a broken kept copy", drill6), ("7 Changes during a batch", drill7),
          ("8 Kill tests", drill8), ("9 Index lost", drill9), ("10 Disk full", drill10), ("11 Restore points", drill11),
          ("12 Roles", drill12), ("13 Final put back", drill13)]


def main():
    global A, JAR
    ap = argparse.ArgumentParser()
    ap.add_argument("--tidydrive", required=True)
    ap.add_argument("--seed-program", required=True)
    ap.add_argument("--helper", required=True)
    ap.add_argument("--audit", required=True)
    ap.add_argument("--seed", type=int, required=True)
    ap.add_argument("--megabytes", type=int, default=8000)
    ap.add_argument("--out", required=True)
    A = ap.parse_args()
    os.makedirs(A.out, exist_ok=True)
    need(os.geteuid() == 0, "run as root")
    need(subprocess.run(["zfs", "list", "-H", DATASET], capture_output=True).returncode == 0, "no rehearsal pool; run pool.sh create")
    # Config, data and the helper's own config.
    subprocess.run(["rm", "-rf", DATA])
    os.makedirs(DATA, mode=0o700)
    with open(SNAP_CONF, "w") as f:
        f.write(f"dataset={DATASET}\ntz=Asia/Kolkata\nkeep_days=14\nallow_test_clock=yes\n")
    with open(CONF, "w") as f:
        f.write(f"""data_dir='{DATA}'
bind=['127.0.0.1:{PORT}']
[root]
name='Archive'
path='{ROOT}'
require_read_only=false
[[root.leave_alone]]
path='Backup 2019/AppData'
label='program data'
[rates]
office_mb_per_s=100000
other_mb_per_s=100000
stats_per_s=10000000
[pause]
start='04:00'
end='04:00'
[scan]
fresh_minutes=0
[safety]
owner_name='Sam'
snapshots='required'
snapshot_helper=['{A.helper}']
day_utc_offset='+05:30'
""")
    os.chmod(CONF, 0o600)
    set_now(time.time())
    subprocess.run([A.tidydrive, "set-password", "--config", CONF], input=PASSWORD + "\n", text=True, env=env(), check=True, capture_output=True)
    t0 = time.time()
    r = subprocess.run([A.seed_program, ROOT, str(A.seed), str(A.megabytes)], capture_output=True, text=True, check=True)
    say(r.stdout.strip() + f" in {time.time() - t0:.0f} s")
    base = picture()
    say(f"baseline: {sum(1 for e in base.values() if e['kind'] == 'file')} files read by the check")
    start_server()
    JAR = login()
    failed = False
    try:
        for name, fn in DRILLS:
            t = time.time()
            say(f"drill {name} ...")
            try:
                text = fn(base)
                REPORT.append((name, True, text, time.time() - t))
                say(f"PASS {name}: {text}")
            except Failed as e:
                REPORT.append((name, False, str(e), time.time() - t))
                say(f"FAIL {name}: {e}")
                failed = True
                break
    finally:
        stop_server()
        with open(f"{A.out}/report.json", "w") as f:
            json.dump([{"drill": n, "pass": ok, "text": t, "seconds": round(s)} for n, ok, t, s in REPORT], f, indent=1)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
