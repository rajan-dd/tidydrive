"""Panel round 1 on the share helper (security MUST 1, MUST 2, SHOULD 4, NIT 1, 2, 6), with fake
mount commands. Run from helper/: python3 -I -m unittest discover -s tests"""
import io
import os
import contextlib

from harness import EnvCase

KIDS = {"op": "add_share", "name": "Kids", "host": "192.0.2.10", "share": "Backup 2019",
        "user": "asha", "password": "Made,up=pw 1"}


class Round1Case(EnvCase):
    def setUp(self):
        super().setUp()
        self.env.set_ranges()
        os.makedirs(self.m.CONF["shares_root"], exist_ok=True)
        self.m.port_open = lambda ip, port=445: False
        # The negotiate look (part-3 ruling 1) is faked here; tests/test_share_part4.py tests it.
        self.m.smb_offer = lambda ip: (None, "no answer (fake)")

    def h(self, r):
        return self.m.handle(r)

    def opts(self):
        return self.env.calls("mount")[0]["argv"][4].split(",")


class TestNoDfsAndSigning(Round1Case):
    def test_nodfs_and_sign_on_every_mount(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        self.assertIn("nodfs", self.opts())
        self.assertIn("sign", self.opts())

    def test_options_without_nodfs_are_refused_by_the_internal_check(self):
        good = self.m.cifs_options("192.0.2.10", "/x/creds").split(",")
        self.m.check_options(good)
        for drop in ("nodfs", "sign", "ro", "nounix"):
            with self.assertRaises(self.m.Refuse, msg=drop):
                self.m.check_options([o for o in good if o != drop])


class TestNoDeferredClose(Round1Case):
    """Planning's ruling on the CIFS lockup (20 Dec): every share mount has closetimeo=0 (no
    deferred close: the kernel's smb2_deferred_work_close locked up a CPU on the test machine), and the
    internal check refuses any mount without it, like nounix."""

    def test_closetimeo_0_on_every_mount(self):
        self.assertTrue(self.h(dict(KIDS))["ok"])
        self.assertEqual([o for o in self.opts() if o.startswith("closetimeo")], ["closetimeo=0"])

    def test_options_without_closetimeo_0_are_refused_and_nothing_is_mounted(self):
        good = self.m.cifs_options("192.0.2.10", "/x/creds").split(",")
        self.assertIn("closetimeo=0", good)
        for bad in ([o for o in good if o != "closetimeo=0"],
                    [o for o in good if o != "closetimeo=0"] + ["closetimeo=5"],
                    good + ["closetimeo=1"]):
            with self.assertRaises(self.m.Refuse, msg=bad):
                self.m.check_options(bad)
        # Options that lost it on the way to the check: nothing is mounted.
        keep = self.m.check_options
        def without(opts):
            return keep([o for o in opts if o != "closetimeo=0"])
        self.m.check_options = without
        try:
            ans = self.h(dict(KIDS))
        finally:
            self.m.check_options = keep
        self.assertFalse(ans["ok"], ans)
        self.assertEqual(self.env.calls("mount"), [])


class TestPinnedAddressInTheUnc(Round1Case):
    def test_a_name_is_mounted_by_its_pinned_address(self):
        self.m.resolve = lambda h: ["192.0.2.20"] if h == "nas-box" else None
        ans = self.h(dict(KIDS, host="nas-box"))
        self.assertTrue(ans["ok"], ans)
        argv = self.env.calls("mount")[0]["argv"]
        self.assertEqual(argv[5], "//192.0.2.20/Backup 2019")
        self.assertIn("ip=192.0.2.20", argv[4].split(","))
        self.assertNotIn("nas-box", " ".join(argv))
        # The name typed stays for the owner's details and for the range check.
        [d] = self.h({"op": "share_details"})["shares"]
        self.assertEqual(d["host"], "nas-box")


class TestRangesLoopback(Round1Case):
    def test_loopback_and_link_local_ranges_are_not_allowed(self):
        self.m.CONF["share_allow_loopback"] = False
        for net in ("127.0.0.0/24", "169.254.7.0/24"):
            self.env.set_ranges([net])
            with self.assertRaises(self.m.Refuse):
                self.m.allowed_ranges()
        self.env.set_ranges(["192.0.2.0/24", "127.0.0.0/24"])
        self.assertEqual([str(n) for n in self.m.allowed_ranges()], ["192.0.2.0/24"])


class TestNoOrphanMount(Round1Case):
    def test_a_late_failure_after_the_mount_closes_it_again(self):
        def broken():
            raise OSError("disk full")
        self.m.save_shares = broken
        with self.assertRaises(OSError):
            self.h(dict(KIDS))
        self.assertEqual(self.env.mounts(), [])
        self.assertEqual(self.m.SHARES, {})


class TestCleanUpOnlyItsOwnMount(Round1Case):
    def test_a_failed_add_never_unmounts_a_mount_it_did_not_make(self):
        # Security round 2, NIT 7: something is already mounted at the share's folder (a late
        # mount of an earlier add, or one the helper left alone). The add is refused, and that
        # mount is left as it was: the clean-up unmounts only what this request mounted.
        target = os.path.join(self.m.CONF["shares_root"], "Kids")
        os.makedirs(target)
        with open(self.env.mountinfo, "a") as f:
            f.write(f"150 25 0:150 / {target} ro,nosuid,nodev,noexec - cifs //192.0.2.11/Other ro\n")
        ans = self.h(dict(KIDS))
        self.assertFalse(ans["ok"], ans)
        self.assertEqual(ans["error"], "busy", ans)
        self.assertEqual(len(self.env.mounts()), 1, self.env.mounts())
        self.assertEqual(self.env.calls("umount"), [])
        self.assertTrue(os.path.isdir(target))
        self.assertEqual(self.m.SHARES, {})


class TestCheckSaysNoRange(Round1Case):
    def test_check_prints_how_many_ranges_not_which(self):
        out = io.StringIO()
        self.m.print = lambda *a, **k: print(*a, file=out)
        self.m.check_shares()
        self.assertIn("allowed ranges: 2 set", out.getvalue())
        self.assertNotIn("192.0.2.0/24", out.getvalue())
