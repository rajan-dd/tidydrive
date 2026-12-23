"""Reference walk with the app-side rules for drives and shares (section M, items 10-12):
  * links are never followed (lstat / scandir without following);
  * the walk never crosses to another device (st_dev of the start folder);
  * no folder is entered twice (device + inode);
  * there is a depth limit, and caps on folders and on names per walk (the plan's numbers for
    shares, file 12 BT.2: depth 64, 20,000 folders, 200,000 names); a cap ends the walk and
    says which (rep["cap"]).
The real-Samba tests run it on what the helper's mount presents; test_walkref.py runs it on
local made-up trees. It is a yardstick for the app's walker, not code the helper uses."""
import os
import stat


def walk(root, max_depth, max_dirs=None, max_names=None):
    """Returns a report dict. Never raises for a single bad entry."""
    rep = {"dirs": 0, "files": 0, "names": 0, "links_not_followed": [], "other_device": [],
           "entered_twice_refused": [], "depth_stops": [], "errors": [], "deepest": 0, "cap": None}
    st = os.lstat(root)
    root_dev = st.st_dev
    seen = set()
    stack = [(root, 0)]
    while stack:
        path, depth = stack.pop()
        try:
            st = os.lstat(path)
        except OSError as e:
            rep["errors"].append((path, e.errno))
            continue
        key = (st.st_dev, st.st_ino)
        if key in seen:
            rep["entered_twice_refused"].append(path)
            continue
        seen.add(key)
        if max_dirs is not None and rep["dirs"] >= max_dirs:
            rep["cap"] = "folders"
            break
        rep["dirs"] += 1
        rep["deepest"] = max(rep["deepest"], depth)
        if depth >= max_depth:
            rep["depth_stops"].append(path)
            continue
        try:
            entries = list(os.scandir(path))
        except OSError as e:
            rep["errors"].append((path, e.errno))
            continue
        if max_names is not None and rep["names"] + len(entries) > max_names:
            rep["cap"] = "names"
            break
        rep["names"] += len(entries)
        for e in entries:
            try:
                est = e.stat(follow_symlinks=False)
            except OSError as err:
                rep["errors"].append((e.path, err.errno))
                continue
            if stat.S_ISLNK(est.st_mode):
                rep["links_not_followed"].append(e.path)
            elif stat.S_ISDIR(est.st_mode):
                if est.st_dev != root_dev:
                    rep["other_device"].append(e.path)
                else:
                    stack.append((e.path, depth + 1))
            else:
                rep["files"] += 1
    return rep
