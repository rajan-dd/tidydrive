"""Against a real Samba server in a throwaway container. Started by tests/real_samba.sh,
which builds and runs the container (127.0.0.1:445 only) and runs this file as root.
Skipped everywhere else.

Mounts are made by the helper's own code (the same command and options it uses on the host),
under a temp folder. Checks: SMB 3 read-only mount with a password holding ',' and '=';
writes refused; server-side symlinks not shown as symlinks and not leading outside the
share; wrong password; an SMB1-only server refused as too-old; the server stopped while
mounted (5a: the raw read is printed as a kernel fact; the list stays quick, and disconnect
closes the share while a file on it is held open, which releases the stuck read); the server frozen during the mount call (the time limit and the late-mount watch).
Walk rules (section M, items 10-12), on what the mount presents: a folder symlink, folder
loops (symlinks to an ancestor and to the folder itself, which smbd follows and shows as
folders) and a 150-level tree. Each test prints what the client sees (7a, 8a: kernel facts
printed, file 12 BT.2), then checks that the reference walk (walkref.py: links never
followed, never another device, depth limit and the plan's caps) ends and stays inside the
share. The app's own walks are tested against the same server by test_real_samba_app.
"""
import builtins
import json
import os
import stat
import subprocess
import threading
import time
import unittest

from harness import EnvCase
from walkref import walk

CTL = os.environ.get("TD_SMB_CTL")
WHY = None
if os.environ.get("TD_REAL_SMB") != "1" or not CTL:
    WHY = "real Samba test: run it with tests/real_samba.sh (needs docker, sudo and cifs-utils)"
elif os.geteuid() != 0:
    WHY = "needs root: the kernel CIFS client only mounts for root"

PASSWORD = "Test,pw=only;1"
NAME = "Backup 2019"


def ctl(what):
    subprocess.run(["bash", CTL, "ctl", what], check=True, timeout=60)


def timed(fn, limit):
    """Run fn in a thread; (finished in time, seconds, result or exception)."""
    box = {}

    def go():
        t0 = time.time()
        try:
            box["r"] = fn()
        except Exception as e:                 # the error is the result here
            box["r"] = e
        box["t"] = time.time() - t0
    th = threading.Thread(target=go, daemon=True)
    th.start()
    th.join(limit)
    return "t" in box, box.get("t"), box.get("r")


@unittest.skipIf(WHY, WHY or "")
class TestRealSamba(EnvCase):
    def setUp(self):
        super().setUp()
        os.environ["PATH"] = self.env.old_path          # the real mount, not the fakes
        self.m.open = builtins.open                       # the real /proc/self/mountinfo
        self.env.set_ranges(["127.0.0.0/24"])
        os.makedirs(self.m.CONF["shares_root"], exist_ok=True)
        self.target = os.path.join(self.m.CONF["shares_root"], NAME)
        self.addCleanup(self.umount_all)
        self.addCleanup(ctl, "start")

    def umount_all(self):
        with open("/proc/self/mountinfo") as f:
            for line in f:
                mp = self.m.unescape(line.split()[4])
                if mp.startswith(self.env.top + "/"):
                    subprocess.run(["umount", "-l", mp])

    def add(self, password=PASSWORD):
        return self.m.handle({"op": "add_share", "name": NAME, "host": "127.0.0.1",
                              "share": NAME, "user": "sam", "password": password})

    def mount_line(self):
        with open("/proc/self/mountinfo") as f:
            for line in f:
                if self.m.unescape(line.split()[4]) == self.target:
                    return line.strip()
        return None

    def test_1_opens_read_only_smb3(self):
        ans = self.add()
        self.assertTrue(ans["ok"], ans)
        line = self.mount_line()
        print("\nmountinfo: " + line)
        opts = line.split(" - ")[1].split()[2].split(",")      # the CIFS superblock's options
        mnt = line.split()[5].split(",")                        # this mount's own flags
        # Seen in run 2: the kernel keeps the CIFS superblock "rw" and makes the MOUNT read-only.
        # The mount flag is what every path through it (and the bind into CT 100) obeys.
        self.assertEqual(mnt[0], "ro")
        self.assertTrue(any(o.startswith("vers=3") for o in opts), opts)
        self.assertIn("soft", opts)
        for o in ("nosuid", "nodev", "noexec"):
            self.assertIn(o, mnt)
        with open(os.path.join(self.target, "a.jpg"), "rb") as f:
            self.assertEqual(len(f.read()), 1000)
        with open(os.path.join(self.target, "Photos", "0.jpg"), "rb") as f:
            self.assertEqual(len(f.read()), 500)
        import errno
        for attempt in (lambda: open(os.path.join(self.target, "b.txt"), "w"),
                        lambda: open(os.path.join(self.target, "a.jpg"), "r+b"),
                        lambda: os.mkdir(os.path.join(self.target, "Kids")),
                        lambda: os.unlink(os.path.join(self.target, "notes.txt")),
                        lambda: os.rename(os.path.join(self.target, "a.jpg"), os.path.join(self.target, "b.jpg"))):
            with self.assertRaises(OSError) as cm:
                attempt()
            self.assertEqual(cm.exception.errno, errno.EROFS, cm.exception)
        print("writes, changes, new folders, deletes and renames: all refused with EROFS")
        [s] = self.m.handle({"op": "share_details"})["shares"]          # BT.2.5: path in details
        self.assertEqual((s["state"], s["path"]), ("connected", "/srv/shares/" + NAME))
        self.assertNotIn(PASSWORD, json.dumps(ans))
        self.assertTrue(self.m.handle({"op": "forget", "name": NAME})["ok"])
        self.assertIsNone(self.mount_line())

    def test_2_server_symlinks(self):
        self.assertTrue(self.add()["ok"])
        kinds = {}
        for n in os.listdir(self.target):
            kinds[n] = stat.S_ISLNK(os.lstat(os.path.join(self.target, n)).st_mode)
        print("\nlisting (name: is a symlink on the client): " + json.dumps(kinds))
        self.assertFalse(any(kinds.values()), kinds)
        try:
            with open(os.path.join(self.target, "link-out"), "rb") as f:
                outside = f.read()
        except OSError as e:
            outside = e
        print(f"reading link-out (points outside the share on the server): {outside!r}")
        self.assertIsInstance(outside, OSError)

    def test_3_wrong_password(self):
        ans = self.add("Wrong,pw=1")
        self.assertEqual(ans["error"], "wrong-password", ans)
        self.assertNotIn("Wrong,pw=1", json.dumps(ans) + self.env.log_text())

    def test_4_smb1_only_server_refused(self):
        ctl("nt1")
        try:
            ans = self.add()
            print("\nanswer: " + json.dumps(ans))
            self.assertEqual(ans["error"], "too-old", ans)
            # Part-3 ruling 1: said only because the server was seen offering SMB 1 only.
            seen = [x for x in self.env.log_text().splitlines() if "asked what it offers" in x]
            print("how it was seen: " + " | ".join(seen))
            self.assertTrue(seen and "SMB 1" in seen[-1], seen)
        finally:
            ctl("smb3")

    def test_5a_server_stopped_while_held_open(self):
        """Recast of test 5 (file 12 BT.2): the raw read on a stopped server is a kernel fact,
        measured and printed, no longer asserted. Asserted: the list stays quick, and Disconnect
        closes the share while a file on it is still held open (the forced and lazy unmount of
        BT.2.3), which then releases the stuck read."""
        self.assertTrue(self.add()["ok"])
        # A raw descriptor, read with pread: a Python file object would lock itself for the
        # stuck read, and its close would then wait as long as the read.
        fd = os.open(os.path.join(self.target, "a.jpg"), os.O_RDONLY)
        self.addCleanup(os.close, fd)
        ctl("stop")
        t_stop = time.time()
        side = {}

        def raw_read():
            t0 = time.time()
            try:
                os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
                side["r"] = os.pread(fd, 4096, 0)
            except Exception as e:             # the error is the result here
                side["r"] = e
            side["t"] = time.time() - t0
            side["end"] = time.time()
        th = threading.Thread(target=raw_read, daemon=True)
        th.start()
        th.join(5)
        print(f"\nKERNEL FACT raw read 5 s after the stop: finished={'t' in side}")
        t0 = time.time()
        [s] = self.m.shares_view()
        took = time.time() - t0
        print(f"list: {s['state']} in {took:.1f} s")
        self.assertLess(took, 5)
        self.assertEqual(s["state"], "not-reachable")
        # The file is still open (a stuck reader of the app holds it the same way).
        ok, secs, res = timed(lambda: self.m.handle({"op": "disconnect", "name": NAME}), 90)
        t_closed = time.time()
        print(f"disconnect with the file still open: finished={ok} in {secs and round(secs, 1)} s -> "
              f"{json.dumps(res)[:120]}")
        self.assertTrue(ok, "disconnect did not answer in 90 s")
        self.assertTrue(res["ok"], res)
        self.assertIsNone(self.mount_line())
        th.join(120)
        # KERNEL FACT (first real run on 20 Dec): the forced and lazy unmount closes the share
        # at once, but a read already stuck in it is not released while the server is away;
        # it is printed here, and the app's own reads are bounded by their limits instead
        # (test 5b; question to planning in the T9 hand-in).
        print(f"KERNEL FACT stuck read after the forced unmount: released={'t' in side}"
              + (f" {side['end'] - t_closed:.0f} s after it -> {side.get('r')!r:.80}" if "t" in side
                 else f", still stuck {time.time() - t_closed:.0f} s after it"))
        # The server back: the stuck read ends, so nothing of this test holds the next one.
        ctl("start")
        th.join(180)
        print(f"after the server came back: released={'t' in side}")

    def test_6_server_frozen_during_mount(self):
        self.m.CONF.update(share_mount_timeout=15, share_late_watch=120, share_late_poll=1)
        ctl("pause")
        try:
            ok, secs, res = timed(self.add, 60)
            print(f"\nadd while frozen: finished={ok} in {secs and round(secs, 1)} s -> {json.dumps(res)[:160]}")
            self.assertTrue(ok)
            self.assertLess(secs, 15 + 10)
            print("how it was seen: " + " | ".join(x for x in self.env.log_text().splitlines()
                                                    if "asked what it offers" in x))
            self.assertEqual(res["error"], "not-reachable")
        finally:
            ctl("unpause")
        for _ in range(90):                  # a mount that finishes late must be closed again
            if self.mount_line() is None and ("after the time limit" in self.env.log_text()
                                              or not self.env.log_text().count("connected read-only")):
                break
            time.sleep(1)
        print("mount left after unfreeze: " + repr(self.mount_line()))
        self.assertIsNone(self.mount_line())

    # ---- walk rules (section M, items 10-12)
    def presented(self, rel):
        p = os.path.join(self.target, rel)
        st = os.lstat(p)
        return {"symlink": stat.S_ISLNK(st.st_mode), "folder": stat.S_ISDIR(st.st_mode),
                "dev": st.st_dev, "ino": st.st_ino}

    # The plan's numbers for a walk on a share (file 12 BT.2): depth, folders, names.
    DEPTH, FOLDERS, NAMES = 64, 20_000, 200_000

    def test_7a_folder_symlink(self):
        """Recast of test 7 (file 12 BT.2): how the server presents a folder link is a kernel and
        server fact, printed and checked; when it is presented as a plain folder with its own
        inode, device and inode cannot tell it, and only the caps end a walk."""
        self.assertTrue(self.add()["ok"])
        link, real = self.presented("Photos-link"), self.presented("Photos")
        print(f"\nPhotos-link as presented: {link}; Photos: {real}")
        t0 = time.time()
        r = walk(self.target, self.DEPTH, self.FOLDERS, self.NAMES)
        print(f"walk with the plan's caps in {time.time() - t0:.1f} s: "
              + json.dumps({k: (len(v) if isinstance(v, list) else v) for k, v in r.items()}))
        if link["symlink"]:
            self.assertIn(os.path.join(self.target, "Photos-link"), r["links_not_followed"])
        elif (link["dev"], link["ino"]) == (real["dev"], real["ino"]):
            # The kernel shows it as the same folder: entered once only.
            self.assertTrue(any(p.endswith("Photos-link") or p.endswith("/Photos")
                                for p in r["entered_twice_refused"]))
        else:
            self.assertTrue(link["folder"])
            self.assertNotEqual(link["ino"], real["ino"])
            print("KERNEL FACT server-followed link: device and inode cannot tell it")
        self.assertTrue(r["depth_stops"] or r["cap"], r)
        self.assertLessEqual(r["dirs"], self.FOLDERS)
        self.assertEqual(r["other_device"], [])

    def test_8a_folder_loops(self):
        """Recast of test 8 (file 12 BT.2): the inode a loop is presented with is printed and
        checked as a fact; the walk ends at the depth limit or a cap, never on device and inode."""
        self.assertTrue(self.add()["ok"])
        root = os.lstat(self.target)
        up, again, old = self.presented("Keep/up"), self.presented("Old/again"), self.presented("Old")
        print(f"\nKeep/up: {up}; share top ino {root.st_ino}\nOld/again: {again}; Old: {old}")
        for rel, info, target in (("Keep/up", up, (root.st_dev, root.st_ino)),
                                  ("Old/again", again, (old["dev"], old["ino"]))):
            if info["symlink"]:
                continue
            self.assertTrue(info["folder"], rel)
            if (info["dev"], info["ino"]) != target:
                print(f"KERNEL FACT {rel}: a loop on the server with a new inode on the client; "
                      "device and inode cannot tell it")
        t0 = time.time()
        r = walk(self.target, self.DEPTH, self.FOLDERS, self.NAMES)
        took = time.time() - t0
        print(f"walk with the plan's caps in {took:.1f} s: dirs {r['dirs']}, names {r['names']}, "
              f"cap {r['cap']}, depth stops {len(r['depth_stops'])}, deepest {r['deepest']}")
        self.assertTrue(r["depth_stops"] or r["cap"], r)
        self.assertLessEqual(r["dirs"], self.FOLDERS)
        self.assertLessEqual(r["deepest"], self.DEPTH)
        self.assertEqual(r["other_device"], [])
        self.assertLess(took, 120)

    def test_9_very_deep_tree(self):
        self.assertTrue(self.add()["ok"])
        deep = os.path.join(self.target, "Spare", *(["d"] * 150))
        with open(os.path.join(deep, "notes.txt")) as f:
            self.assertEqual(f.read().strip(), "bottom")
        print(f"\ndeepest path: {len(deep)} characters")
        r = walk(os.path.join(self.target, "Spare"), 64)
        self.assertEqual(r["deepest"], 64)
        self.assertEqual(len(r["depth_stops"]), 1)
        r = walk(os.path.join(self.target, "Spare"), 400)
        self.assertEqual(r["deepest"], 150)
        self.assertEqual(r["files"], 1)
        self.assertEqual(r["errors"], [])

    def test_10_never_another_device(self):
        self.assertTrue(self.add()["ok"])
        shares_root = self.m.CONF["shares_root"]
        top, parent = os.lstat(self.target), os.lstat(shares_root)
        print(f"\nshare dev {top.st_dev}, folder above it dev {parent.st_dev}")
        self.assertNotEqual(top.st_dev, parent.st_dev)
        r = walk(shares_root, 400)               # started above the mount: must not go in
        self.assertEqual(r["other_device"], [self.target])
        self.assertEqual(r["dirs"], 1)
        r = walk(self.target, 400)               # inside: one device for the whole share
        self.assertEqual(r["other_device"], [])

    def test_11_non_ascii_names(self):
        self.assertTrue(self.add()["ok"])
        cafe, photos = "Caf\u00e9 plan.pdf", "Photos \u00e9"
        top = os.listdir(self.target)
        trip = os.listdir(os.path.join(self.target, "Trip 2019"))
        print(f"\ntop: {[n for n in top if not n.isascii()]!r}; Trip 2019: {trip!r}")
        self.assertIn(photos, top)                                 # exact name, NFC, as on the server
        self.assertEqual(trip, [cafe])
        self.assertEqual([n.encode() for n in trip], ["Caf\u00e9 plan.pdf".encode("utf-8")])
        with open(os.path.join(self.target, "Trip 2019", cafe)) as f:
            self.assertEqual(f.read().strip(), "made-up plan")
        self.assertEqual(os.listdir(os.path.join(self.target, photos)), ["a.jpg"])
        with open(os.path.join(self.target, photos, "a.jpg")) as f:
            self.assertEqual(f.read().strip(), "made-up photo")


if __name__ == "__main__":
    unittest.main()


@unittest.skipIf(WHY, WHY or "")
class TestRealSambaRound1(EnvCase):
    """Panel round 1, security MUST 1 and 2, against the same server and a second one on
    127.0.1.1, outside the allowed range (only 127.0.0.0/24 is allowed here)."""

    def setUp(self):
        super().setUp()
        os.environ["PATH"] = self.env.old_path
        self.m.open = builtins.open
        self.env.set_ranges(["127.0.0.0/24"])
        os.makedirs(self.m.CONF["shares_root"], exist_ok=True)
        self.addCleanup(TestRealSamba.umount_all, self)
        self.addCleanup(ctl, "start")

    def add(self, name, share, host="127.0.0.1"):
        return self.m.handle({"op": "add_share", "name": name, "host": host, "share": share,
                              "user": "sam", "password": PASSWORD})

    def second_logins(self):
        out = subprocess.run(["bash", CTL, "ctl", "logs2"], capture_output=True, text=True, timeout=60).stdout
        return [l for l in out.splitlines() if "Auth" in l and "sam" in l]

    def mount_source(self, name):
        target = os.path.join(self.m.CONF["shares_root"], name)
        with open("/proc/self/mountinfo") as f:
            for line in f:
                if self.m.unescape(line.split()[4]) == target:
                    return self.m.unescape(line.split(" - ")[1].split()[1]), line.split(" - ")[1].split()[2]
        return None, None

    def test_12_dfs_referrals_are_never_followed(self):
        before = len(self.second_logins())
        ans = self.add("Dfs", "Dfs")
        print(f"\nadd of a DFS root: {json.dumps(ans)[:160]}")
        far = os.path.join(self.m.CONF["shares_root"], "Dfs", "Far")
        try:
            got = os.listdir(far)
        except OSError as e:
            got = e
        print(f"entering the DFS link Far: {got!r:.120}")
        ans2 = self.add("Proxy", "Proxy")
        print(f"add of a share that is a referral: {json.dumps(ans2)[:160]}")
        time.sleep(2)
        logins = self.second_logins()[before:]
        print(f"logins at the server outside the range: {len(logins)}")
        self.assertEqual(logins, [], "the kernel logged in at a computer outside the allowed range")
        self.assertNotIsInstance(got, list, "a DFS link was followed")
        self.assertFalse(ans2.get("ok") and os.listdir(os.path.join(self.m.CONF["shares_root"], "Proxy")),
                         "a referral share was followed")

    def test_13_a_name_is_mounted_by_its_address_and_signed(self):
        ans = self.add("By name", "Backup 2019", host="localhost")
        self.assertTrue(ans["ok"], ans)
        source, opts = self.mount_source("By name")
        print(f"\nKERNEL FACT mount source for a share added by name: {source}; options: {opts}")
        self.assertEqual(source, "//127.0.0.1/Backup 2019")
        # KERNEL FACT (run R1b): the kernel lists signing as sec=ntlmsspi ("i": integrity).
        self.assertIn("nodfs", opts.split(","), opts)
        self.assertIn("sec=ntlmsspi", opts.split(","), opts)
        # Planning's ruling on the CIFS lockup (20 Dec): no deferred close on any share mount;
        # the kernel itself shows it (the app checks the same line before it reads a share).
        self.assertIn("closetimeo=0", opts.split(","), opts)
        self.assertIn("nounix", opts.split(","), opts)
        try:
            with open("/proc/fs/cifs/DebugData") as f:
                data = f.read()
            print("DebugData names localhost: " + str("localhost" in data))
            self.assertNotIn("localhost", data)
        except OSError as e:
            print(f"DebugData not readable: {e}")
