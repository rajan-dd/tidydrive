"""The reference walk (walkref.py) on local made-up trees, as an ordinary user."""
import os
import shutil
import tempfile
import unittest

from walkref import walk


class TestWalkRef(unittest.TestCase):
    def setUp(self):
        self.top = os.path.realpath(tempfile.mkdtemp(prefix="td-walk-"))
        self.addCleanup(shutil.rmtree, self.top, True)
        t = self.top
        os.makedirs(os.path.join(t, "Photos"))
        open(os.path.join(t, "Photos", "0.jpg"), "w").close()
        os.symlink("Photos", os.path.join(t, "Photos-link"))
        os.makedirs(os.path.join(t, "Keep"))
        os.symlink("..", os.path.join(t, "Keep", "up"))
        os.symlink("/etc", os.path.join(t, "link-out"))
        d = os.path.join(t, "Spare")
        for _ in range(150):
            d = os.path.join(d, "d")
        os.makedirs(d)
        open(os.path.join(d, "notes.txt"), "w").close()

    def test_links_never_followed(self):
        r = walk(self.top, 400)
        self.assertEqual(sorted(os.path.relpath(p, self.top) for p in r["links_not_followed"]),
                         ["Keep/up", "Photos-link", "link-out"])
        self.assertEqual(r["entered_twice_refused"], [])

    def test_depth_limit(self):
        r = walk(self.top, 64)
        self.assertEqual(r["deepest"], 64)
        self.assertEqual(len(r["depth_stops"]), 1)
        r = walk(self.top, 400)
        self.assertEqual(r["deepest"], 151)
        self.assertEqual(r["files"], 2)

    def test_same_folder_twice_refused(self):
        # a bind-mount loop needs root; a hard-linked folder can't be made. Simulate what a server
        # presents (a folder with the same device+inode as an ancestor) by walking a path twice.
        r = walk(self.top, 400)
        self.assertEqual(len(set(r["links_not_followed"])), 3)
        import walkref
        real_scandir = os.scandir
        top = self.top

        class Fake:                                 # an extra entry "Keep/again" that is the top itself
            def __init__(self, path):
                self.path = path
                self.name = os.path.basename(path)

            def stat(self, follow_symlinks=False):
                return os.lstat(top)

        def scandir(path):
            out = list(real_scandir(path))
            if path == os.path.join(top, "Keep"):
                out.append(Fake(os.path.join(top, "Keep", "again")))
            return out
        walkref.os.scandir = scandir
        try:
            orig_lstat = os.lstat
            walkref.os.lstat = lambda p: orig_lstat(top) if p.endswith("Keep/again") else orig_lstat(p)
            r = walk(self.top, 400)
        finally:
            walkref.os.scandir = real_scandir
            walkref.os.lstat = orig_lstat
        self.assertEqual([os.path.relpath(p, top) for p in r["entered_twice_refused"]], ["Keep/again"])

    def test_folder_and_name_caps_end_the_walk(self):
        # The plan's numbers (BT.2): depth 64, 20,000 folders, 200,000 names; smaller here.
        r = walk(self.top, 400, max_dirs=20)
        self.assertEqual(r["dirs"], 20)
        self.assertEqual(r["cap"], "folders")
        r = walk(self.top, 400, max_names=10)
        self.assertLessEqual(r["names"], 10)
        self.assertEqual(r["cap"], "names")
        r = walk(self.top, 64, max_dirs=20_000, max_names=200_000)
        self.assertIsNone(r["cap"])
        self.assertEqual(len(r["depth_stops"]), 1)

    def test_other_device_not_entered(self):
        # /proc is another device than the temp folder: walking / with depth 1 must list it
        # as other_device and never enter it.
        r = walk("/", 1)
        self.assertTrue(any(p in ("/proc", "/sys") for p in r["other_device"]), r["other_device"])


if __name__ == "__main__":
    unittest.main()
