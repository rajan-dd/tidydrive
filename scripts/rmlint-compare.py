#!/usr/bin/env python3
"""Compares TidyDrive's file findings with rmlint's, and explains every difference.

  rmlint-compare.py --root /srv/archive --db /var/lib/tidydrive/tidydrive.db [--rmlint PATH]
  rmlint-compare.py --root ... --db ... --json saved-rmlint.json   (rmlint was run before)

It only reads. rmlint writes one JSON file to a temp folder, and is told to write no script.
Note: rmlint reads as fast as it can. On the server run it by hand, outside the pause window
and outside office hours:  ionice -c3 nice rmlint ...
"""
import argparse, collections, json, os, sqlite3, subprocess, sys, tempfile

RMLINT_ARGS = ["-T", "df", "--hidden", "--no-followlinks", "--no-crossdev", "--hardlinked",
               "-a", "sha256", "--no-with-color"]


def run_rmlint(program, root, too_long):
    """rmlint 2.9 hangs on a path over 4,096 bytes, so a top folder that has one is left out."""
    out = os.path.join(tempfile.mkdtemp(prefix="rmlint-"), "out.json")
    places = [os.fsencode(root)]
    if too_long:
        places = [os.path.join(places[0], n) for n in sorted(os.listdir(places[0])) if n not in too_long]
    subprocess.run([program, *RMLINT_ARGS, "-o", "json:" + out, *places], check=True,
                   stdout=subprocess.DEVNULL, cwd=os.path.dirname(out))
    return out


def rmlint_groups(path):
    with open(path, errors="surrogateescape") as f:
        items = json.load(f)
    groups = collections.defaultdict(set)
    for item in items:
        if item.get("type") == "duplicate_file":
            groups[item["checksum"]].add(os.fsencode(item["path"]))
    return list(groups.values())


def tidy_data(db, root):
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    dirs = {i: (p, bytes(n)) for i, p, n in conn.execute("SELECT id,parent_id,name FROM dirs")}
    known = {}

    def path(i):
        if i not in known:
            parent, name = dirs[i]
            known[i] = os.fsencode(root) if parent == 0 else path(parent) + b"/" + name
        return known[i]

    sys.setrecursionlimit(100000)
    groups, files = collections.defaultdict(set), {}
    for d, name, status, ino in conn.execute("SELECT dir_id,name,status,ino FROM files WHERE status<>'gone'"):
        files[path(d) + b"/" + bytes(name)] = (status, ino)
    for g, d, name in conn.execute(
            "SELECT m.group_id,f.dir_id,f.name FROM group_members m JOIN groups g ON g.id=m.group_id"
            " JOIN files f ON f.id=m.item_id WHERE g.kind='file'"):
        groups[g].add(path(d) + b"/" + bytes(name))
    skipped = {path(d) + b"/" + bytes(n): r for d, n, r in conn.execute("SELECT dir_id,name,reason FROM skipped")}
    started = conn.execute("SELECT started FROM runs WHERE state='done' ORDER BY id DESC LIMIT 1").fetchone()
    return list(groups.values()), files, skipped, started[0] if started else 0


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--root", required=True)
    p.add_argument("--db", required=True)
    p.add_argument("--rmlint", default="rmlint")
    p.add_argument("--json")
    a = p.parse_args()
    root = os.path.abspath(a.root)
    ours, files, skipped, started = tidy_data(a.db, root)
    below = len(os.fsencode(root)) + 1
    too_long = {p[below:].split(b"/")[0] for p in files if len(p) >= 4096}
    theirs_raw = rmlint_groups(a.json or run_rmlint(a.rmlint, root, too_long))

    explained, unexplained = collections.Counter(), []

    def why_not_ours(path):
        """Why TidyDrive does not use this path, or None."""
        at = path
        while at:
            if at in skipped:
                return "TidyDrive skips it: " + skipped[at]
            parent = os.path.dirname(at)
            if parent == at:
                break
            at = parent
        if path not in files:
            return "not there when TidyDrive scanned" if late(path) else None
        status = files[path][0]
        return None if status == "ok" else "TidyDrive marked it: " + status

    def late(path):
        try:
            st = os.lstat(path)
        except OSError:
            return True
        return max(st.st_mtime, st.st_ctime) >= started

    def why_not_theirs(path):
        if path[below:].split(b"/")[0] in too_long:
            return "in a top folder with a path longer than rmlint can open"
        try:
            path.decode()
        except UnicodeDecodeError:
            return "name is not valid text, rmlint's list cannot name it"
        return "changed after the scan" if late(path) else None

    def pairs_of(groups):
        return {path: i for i, g in enumerate(groups) for path in g}

    # rmlint: drop what TidyDrive leaves out on purpose, then keep groups of two physical files.
    theirs = []
    for group in theirs_raw:
        keep = set()
        for path in group:
            why = why_not_ours(path)
            if why:
                explained[why] += 1
            else:
                keep.add(path)
        inodes = {files[p][1] for p in keep if p in files} | {p for p in keep if p not in files}
        if len(inodes) >= 2:
            theirs.append(keep)
        elif len(keep) >= 2:
            explained["hard links of one physical file only"] += 1
    in_theirs, in_ours = pairs_of(theirs), pairs_of(ours)
    for path in sorted(set(in_theirs) | set(in_ours)):
        if path not in in_theirs:
            reason = why_not_theirs(path)
            group = ours[in_ours[path]]
            # A partner rmlint cannot see leaves this one alone in rmlint's eyes.
            if not reason and any(why_not_theirs(q) for q in group):
                reason = "its partner is one rmlint cannot list"
            if reason:
                explained[reason] += 1
            else:
                unexplained.append(("only TidyDrive", path))
        elif path not in in_ours:
            if late(path):
                explained["changed after the scan"] += 1
            else:
                unexplained.append(("only rmlint", path))
    # The same paths must also be grouped the same way.
    for i, group in enumerate(ours):
        partners = {in_theirs[p] for p in group if p in in_theirs}
        if len(partners) > 1:
            unexplained.append(("TidyDrive joins what rmlint keeps apart", min(group)))
    for group in theirs:
        partners = {in_ours[p] for p in group if p in in_ours}
        if len(partners) > 1:
            unexplained.append(("rmlint joins what TidyDrive keeps apart", min(group)))

    print(f"TidyDrive: {len(ours)} groups, {len(in_ours)} files. rmlint: {len(theirs)} groups, "
          f"{len(in_theirs)} files ({len(theirs_raw)} groups before leaving out what TidyDrive skips).")
    for reason, n in explained.most_common():
        print(f"  explained: {n} x {reason}")
    for kind, path in unexplained[:50]:
        print(f"  UNEXPLAINED {kind}: {path!r}")
    print(f"{len(unexplained)} unexplained differences")
    return 1 if unexplained else 0


if __name__ == "__main__":
    sys.exit(main())
