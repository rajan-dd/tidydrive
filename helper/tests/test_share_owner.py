"""Group 4 rulings on the share helper (file 12 BT.2.3 and BT.2.5), with fake mount commands:
  * `list` gives each share's display name, state word and device number only; the computer,
    the share name, the user and the server's message come only from `share_details`, which
    the app asks for an owner only (BT.2.5);
  * a share that does not answer is closed with a forced and lazy unmount even while something
    still holds it open, but only the mount point the helper made for a share in its own table,
    and only while it is a read-only CIFS mount (BT.2.3);
  * the shares are looked at together, at most one probe thread per share (BT.2.3).
Run from helper/: python3 -I -m unittest discover -s tests"""
import json
import os
import threading
import time

from harness import EnvCase

KIDS = {"op": "add_share", "name": "Kids", "host": "192.0.2.10", "share": "Backup 2019",
        "user": "asha", "password": "Made,up=pw 1"}


class OwnerCase(EnvCase):
    def setUp(self):
        super().setUp()
        self.env.set_ranges()
        os.makedirs(self.m.CONF["shares_root"], exist_ok=True)
        self.m.port_open = lambda ip, port=445: False
        # The negotiate look (part-3 ruling 1) is faked here; tests/test_share_part4.py tests it.
        self.m.smb_offer = lambda ip: (None, "no answer (fake)")

    def h(self, r):
        return self.m.handle(r)

    def target(self, name="Kids"):
        return os.path.join(self.m.CONF["shares_root"], name)


class TestListIsSlim(OwnerCase):
    PRIVATE = ("192.0.2.10", "Backup 2019", "asha", "Made,up=pw 1")

    def assert_slim(self, ans):
        self.assertTrue(ans["ok"], ans)
        for s in ans["shares"]:
            self.assertEqual(set(s), {"name", "state", "dev"}, s)
        text = json.dumps(ans)
        for word in self.PRIVATE:
            self.assertNotIn(word, text)

    def test_list_carries_only_name_state_and_device(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        ans = self.h({"op": "list"})
        self.assert_slim(ans)
        [s] = ans["shares"]
        self.assertEqual((s["name"], s["state"]), ("Kids", "connected"))
        self.assertTrue(s["dev"].startswith("0:"), s)

    def test_answers_of_share_requests_are_slim_too(self):
        self.assert_slim(self.h(dict(KIDS)))
        self.assert_slim(self.h({"op": "connect", "name": "Kids"}))
        self.assert_slim(self.h({"op": "read_only", "name": "Kids"}))
        self.assert_slim(self.h({"op": "disconnect", "name": "Kids"}))
        self.assert_slim(self.h({"op": "list"}))

    def test_no_server_message_in_the_list_after_a_failure(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        self.m.share_space = lambda p: (None, None)
        ans = self.h({"op": "list"})
        self.assert_slim(ans)
        self.assertEqual(ans["shares"][0]["state"], "not-reachable")
        self.assertNotIn("answering", json.dumps(ans))

    def test_details_give_the_owner_the_rest_but_never_the_password(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        ans = self.h({"op": "share_details"})
        self.assertTrue(ans["ok"], ans)
        [d] = ans["shares"]
        self.assertEqual((d["name"], d["host"], d["share"], d["user"], d["state"]),
                         ("Kids", "192.0.2.10", "Backup 2019", "asha", "connected"))
        self.assertEqual(d["path"], "/srv/shares/Kids")
        self.assertTrue(d["dev"].startswith("0:"))
        self.assertIn("message", d)
        self.assertNotIn("Made,up=pw 1", json.dumps(ans))
        self.assertNotIn("password", json.dumps(ans))

    def test_details_say_the_server_message_and_refuse_other_fields(self):
        self.env.control(mount_fail={"//192.0.2.10/Backup 2019": [32, "mount error(13): Permission denied\n"]})
        self.assertEqual(self.h(dict(KIDS))["error"], "wrong-password")
        self.assertEqual(self.h({"op": "share_details"})["shares"], [])
        self.env.control(mount_fail={})
        self.assertTrue(self.h(dict(KIDS))["ok"])
        self.m.share_space = lambda p: (None, None)
        [d] = self.h({"op": "share_details"})["shares"]
        self.assertEqual(d["state"], "not-reachable")
        self.assertIn("answering", d["message"])
        ans = self.h({"op": "share_details", "name": "../x"})
        self.assertEqual(ans["error"], "bad-field", ans)

    def test_details_over_the_socket_shape(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        self.assertEqual(set(self.h({"op": "share_details"})["shares"][0]),
                         {"name", "host", "share", "user", "state", "message", "path", "dev", "free", "used",
                          "read_only"})


class TestForcedUnmount(OwnerCase):
    def setUp(self):
        super().setUp()
        self.assertTrue(self.h(dict(KIDS))["ok"])

    def umount_argvs(self):
        return [c["argv"] for c in self.env.calls("umount")]

    def test_a_share_not_answering_closes_while_still_held_open(self):
        # The app's own reader is stuck on the share: fuser lists it, statvfs does not answer.
        self.env.control(fuser={self.target(): ["tidydrive 4242 f.... tidydrive"]})
        self.m.share_space = lambda p: (None, None)
        ans = self.h({"op": "disconnect", "name": "Kids"})
        self.assertTrue(ans["ok"], ans)
        self.assertIn(["-f", "-l", self.target()], self.umount_argvs())
        self.assertEqual(self.env.mounts(), [])
        self.assertIn("forced", self.env.log_text())

    def test_a_share_that_answers_and_is_in_use_is_still_refused(self):
        self.env.control(fuser={self.target(): ["tidydrive 4242 f.... tidydrive"]})
        ans = self.h({"op": "disconnect", "name": "Kids"})
        self.assertEqual(ans["error"], "busy", ans)
        self.assertFalse(any("-f" in a for a in self.umount_argvs()))
        self.assertEqual(len(self.env.mounts()), 1)

    def test_forget_of_a_share_not_answering_closes_it_too(self):
        self.env.control(fuser={self.target(): ["tidydrive 4242 f.... tidydrive"]})
        self.m.share_space = lambda p: (None, None)
        ans = self.h({"op": "forget", "name": "Kids"})
        self.assertTrue(ans["ok"], ans)
        self.assertEqual(self.env.mounts(), [])
        self.assertEqual(ans["shares"], [])

    def plant(self, target, fstype="cifs", mode="ro"):
        with open(self.env.mountinfo, "w") as f:
            f.write(f"300 25 0:300 / {target} {mode},nosuid,nodev,noexec - {fstype} //x/y {mode}\n")

    def test_never_a_drive_another_kind_or_a_writable_mount(self):
        rec = self.m.SHARES["kids"]
        for fstype, mode in (("ext4", "ro"), ("vfat", "ro"), ("ntfs3", "ro"), ("cifs", "rw"), ("smb3", "rw")):
            self.plant(self.target(), fstype, mode)
            self.env.clear_calls()
            self.assertFalse(self.m.force_unmount(rec), (fstype, mode))
            self.assertEqual(self.env.calls("umount"), [], (fstype, mode))

    def test_never_a_path_outside_the_own_table(self):
        # A drive mount, the shares folder itself, and a record that is not the table's.
        drive = os.path.join(self.m.CONF["root"], "Test Drive (7E57D71E)")
        os.makedirs(drive)
        self.plant(drive, "cifs")
        self.env.clear_calls()
        self.assertFalse(self.m.force_unmount({"name": "../tidydrive-drives/Test Drive (7E57D71E)"}))
        self.assertFalse(self.m.force_unmount(dict(self.m.SHARES["kids"])))   # a copy, not the table's
        self.plant(self.target(), "cifs")
        self.assertFalse(self.m.force_unmount({"name": "Kids"}))
        self.assertEqual(self.env.calls("umount"), [])
        # A request never names a path: an unknown or odd name is refused before anything runs.
        self.m.share_space = lambda p: (None, None)
        for name in ("../tidydrive-drives/Test Drive (7E57D71E)", "/", self.target(), "kids/.."):
            ans = self.h({"op": "disconnect", "name": name})
            self.assertFalse(ans["ok"], (name, ans))
        self.assertEqual(self.env.calls("umount"), [])
        # Only the table's own record, at its own mount point, is closed.
        self.assertTrue(self.m.force_unmount(self.m.SHARES["kids"]))
        self.assertEqual(self.umount_argvs(), [["-f", "-l", self.target()]])
        for argv in self.umount_argvs():
            self.assertTrue(argv[-1].startswith(self.m.CONF["shares_root"] + "/"))


class TestProbesTogether(OwnerCase):
    def test_sixteen_shares_not_answering_cost_one_wait_not_sixteen(self):
        for i in range(16):
            r = dict(KIDS, name=f"Kids {i}", share=f"Backup {i}")
            self.assertTrue(self.h(r)["ok"], i)
        started = []
        gate = threading.Event()

        def stuck(path):
            started.append(path)
            gate.wait(5)
            return None, None
        self.m.share_space = stuck
        try:
            t0 = time.time()
            ans = self.h({"op": "list"})
            took = time.time() - t0
        finally:
            gate.set()
        self.assertEqual({s["state"] for s in ans["shares"]}, {"not-reachable"})
        self.assertLess(took, 6, took)
        self.assertEqual(len(started), 16)

    def test_a_stuck_probe_is_never_started_twice(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        release = threading.Event()
        calls = []
        real = os.statvfs

        def slow(path):
            if path == self.target():
                calls.append(path)
                release.wait(20)
            return real(path)
        self.m.os.statvfs = slow
        try:
            for _ in range(3):
                [s] = self.h({"op": "list"})["shares"]
                self.assertEqual(s["state"], "not-reachable")
        finally:
            release.set()
            self.m.os.statvfs = real
        self.assertEqual(len(calls), 1)


class TestHostDownAfterAStoppedShare(OwnerCase):
    """Seen in the real-Samba run of 20 Dec: right after a share stopped answering, the
    kernel's old session to that computer is still reconnecting, and a new mount to it fails at
    once with 'host is down' while port 445 answers, which reads as an old kind of sharing.
    The helper tries once more after a short wait before it says so."""

    def setUp(self):
        super().setUp()
        self.m.CONF["share_hostdown_retry"] = 0.2
        self.m.port_open = lambda ip, port=445: True

    def test_a_second_try_connects_when_the_old_session_has_settled(self):
        self.env.control(mount_fail_first={"//192.0.2.10/Backup 2019": [32, "mount error(112): Host is down\n", 1]})
        ans = self.h(dict(KIDS))
        self.assertTrue(ans["ok"], ans)
        self.assertEqual(len(self.env.calls("mount")), 2)
        self.assertIn("tried again", self.env.log_text())

    def test_a_computer_that_only_offers_smb1_is_still_too_old(self):
        self.m.smb_offer = lambda ip: ("smb1", "fake: answered an SMB 1 negotiate only")          # part-3 ruling 1: said only when seen
        self.env.control(mount_fail={"//192.0.2.10/Backup 2019": [32, "mount error(112): Host is down\n"]})
        ans = self.h(dict(KIDS))
        self.assertEqual(ans["error"], "too-old", ans)
        self.assertEqual(len(self.env.calls("mount")), 2)

    def test_a_computer_that_is_off_is_tried_once(self):
        self.m.port_open = lambda ip, port=445: False
        self.env.control(mount_fail={"//192.0.2.10/Backup 2019": [32, "mount error(112): Host is down\n"]})
        ans = self.h(dict(KIDS))
        self.assertEqual(ans["error"], "not-reachable", ans)
        self.assertEqual(len(self.env.calls("mount")), 1)

    def test_the_list_answers_within_one_and_a_half_seconds_with_a_share_not_answering(self):
        self.m.port_open = lambda ip, port=445: False
        self.assertTrue(self.h(dict(KIDS))["ok"])
        gate = threading.Event()

        def stuck(path):
            gate.wait(5)
            return None, None
        self.m.share_space = stuck
        try:
            t0 = time.time()
            [s] = self.h({"op": "list"})["shares"]
            took = time.time() - t0
        finally:
            gate.set()
        self.assertEqual(s["state"], "not-reachable")
        self.assertLess(took, 1.8, took)
