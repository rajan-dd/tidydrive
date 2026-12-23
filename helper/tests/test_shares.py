"""Windows share tests for the extended helper. Runs as an ordinary user: mount, umount,
fuser and friends are fakes (fakecmd.py), all folders are temporary, nothing is mounted.
Run from helper/: python3 -I -m unittest discover -s tests"""
import hashlib
import json
import os
import socket
import threading
import time
import unittest

from harness import EnvCase, PASSWORD, all_files, mode_of

GOOD = {"op": "add_share", "name": "Photos", "host": "192.0.2.10", "share": "Photos",
        "user": "sam", "password": PASSWORD}


def req(**kw):
    r = dict(GOOD)
    r.update(kw)
    return {k: v for k, v in r.items() if v is not ...}


class ShareCase(EnvCase):
    def setUp(self):
        super().setUp()
        self.env.set_ranges()
        os.makedirs(self.m.CONF["shares_root"], exist_ok=True)
        self.m.port_open = lambda ip, port=445: False
        # The negotiate look (part-3 ruling 1) is faked here; tests/test_share_part4.py tests it.
        self.m.smb_offer = lambda ip: (None, "no answer (fake)")

    def h(self, r):
        return self.m.handle(r)

    def creds_dir(self):
        return os.path.join(self.m.CONF["shares_etc"], "creds")

    def cred_file(self, name="Photos"):
        return self.m.cred_path(name)

    def target(self, name="Photos"):
        return os.path.join(self.m.CONF["shares_root"], name)

    def share(self, name="Photos"):
        for s in self.h({"op": "list"})["shares"]:
            if s["name"] == name:
                return s
        return None

    def assert_nothing_kept(self, ans, error, field=None):
        self.assertFalse(ans["ok"], ans)
        self.assertEqual(ans["error"], error, ans)
        if field:
            self.assertEqual(ans.get("field"), field, ans)
        self.assertEqual(self.env.calls("mount"), [])
        self.assertEqual(self.m.SHARES, {})
        cd = self.creds_dir()
        self.assertEqual(os.listdir(cd) if os.path.isdir(cd) else [], [])
        self.assertEqual(os.listdir(self.m.CONF["shares_root"]), [])

    def assert_no_password_anywhere(self):
        pw = PASSWORD.encode()
        for p in all_files(self.env.top):
            if p.startswith(self.creds_dir() + "/"):
                continue
            with open(p, "rb") as f:
                self.assertNotIn(pw, f.read(), p)


class TestAdd(ShareCase):
    def test_add_mounts_read_only_with_safe_options(self):
        ans = self.h(dict(GOOD))
        self.assertTrue(ans["ok"], ans)
        # Ruling BT.2.5: the path and the read-only flag are in the owner's details, not the list.
        s = self.h({"op": "share_details"})["shares"][0]
        self.assertEqual((s["name"], s["state"], s["read_only"], s["path"]),
                         ("Photos", "connected", True, "/srv/shares/Photos"))
        self.assertTrue(s["dev"].startswith("0:"))
        self.assertNotIn("password", json.dumps(ans))
        [call] = self.env.calls("mount")
        argv = call["argv"]
        self.assertEqual(argv[:5], ["-t", "cifs", "-r", "-o", argv[4]])
        self.assertEqual(argv[5:], ["//192.0.2.10/Photos", self.target()])
        opts = argv[4].split(",")
        for o in ("ro", "nosuid", "nodev", "noexec", "vers=3", "sec=ntlmssp", "ip=192.0.2.10",
                  f"uid={os.getuid()}", f"gid={os.getgid()}", "forceuid", "forcegid",
                  "file_mode=0400", "dir_mode=0500", "nounix", f"credentials={self.cred_file()}"):
            self.assertIn(o, opts)
        self.assertEqual(opts[0], "ro")
        self.assertEqual([o for o in opts if o.startswith("vers=")], ["vers=3"])
        for o in opts:
            self.assertFalse(o.split("=")[0] in ("rw", "user", "username", "pass", "password", "domain"), o)
        self.assertEqual(call["env"], [], "USER/PASSWD must not reach mount.cifs")
        self.assertEqual(call["cred"]["mode"], "0o600")
        self.assertEqual(call["cred"]["keys"], ["username", "password"])
        self.assertIn(" ro,", self.env.mounts()[0])

    def test_credentials_file_mode_owner_content(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        p = self.cred_file()
        st = os.lstat(p)
        self.assertEqual(mode_of(p), 0o600)
        self.assertEqual(st.st_uid, self.m.CONF["shares_owner"])
        self.assertEqual(mode_of(self.creds_dir()), 0o700)
        self.assertEqual(mode_of(self.m.CONF["shares_etc"]), 0o700)
        with open(p) as f:
            self.assertEqual(f.read(), f"username=sam\npassword={PASSWORD}\n")
        self.assertEqual(os.listdir(self.creds_dir()), [os.path.basename(p)])   # no temp files left
        self.assert_no_password_anywhere()

    def test_state_file_has_no_password(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        p = os.path.join(self.m.CONF["shares_etc"], "shares.json")
        self.assertEqual(mode_of(p), 0o600)
        with open(p) as f:
            items = json.load(f)
        self.assertEqual(items, [{"name": "Photos", "host": "192.0.2.10", "share": "Photos",
                                  "want": "connected"}])

    def test_password_never_in_answers_log_or_calls(self):
        self.h(dict(GOOD))
        self.h(req(name="Spare", share="Spare", password="Other,secret=1"))
        self.h({"op": "list"})
        self.h({"op": "disconnect", "name": "Photos"})
        self.h({"op": "remove_share", "name": "Photos"})
        self.assert_no_password_anywhere()
        self.assertNotIn("Other,secret", self.env.log_text())

    def test_names_with_spaces_and_non_ascii(self):
        name = "Backup २०१९"            # "Backup 2019" with Devanagari digits
        ans = self.h(req(name=name, share="Backup 2019"))
        self.assertTrue(ans["ok"], ans)
        self.assertEqual(self.env.calls("mount")[0]["argv"][5:], ["//192.0.2.10/Backup 2019", self.target(name)])
        self.assertEqual(self.h({"op": "share_details"})["shares"][0]["path"], "/srv/shares/" + name)  # BT.2.5
        ans = self.h(req(name="Spare", share=name, host="192.0.2.11"))
        self.assertTrue(ans["ok"], ans)

    def test_hidden_share_dollar_at_end(self):
        self.assertTrue(self.h(req(share="Photos$"))["ok"])

    def test_host_name_resolved_and_pinned(self):
        self.m.resolve = lambda h: ["192.0.2.20"] if h == "localhost" else None
        ans = self.h(req(host="localhost"))
        self.assertTrue(ans["ok"], ans)
        argv = self.env.calls("mount")[0]["argv"]
        self.assertIn("ip=192.0.2.20", argv[4].split(","))
        # Security round 1, MUST 2: the pinned address in the UNC, never the name.
        self.assertEqual(argv[5], "//192.0.2.20/Photos")

    def test_real_localhost_lookup(self):
        addrs = self.m.resolve("localhost")
        ans = self.h(req(host="localhost"))
        if addrs and all(a.startswith("127.") for a in addrs):
            self.assertTrue(ans["ok"], ans)
            self.assertIn("ip=" + addrs[0], self.env.calls("mount")[0]["argv"][4].split(","))
        else:
            self.assertFalse(ans["ok"])

    def test_127_0_0_1_when_allowed(self):
        self.assertTrue(self.h(req(host="127.0.0.1"))["ok"])

    def test_duplicates_and_limit(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        self.assertEqual(self.h(req(name="photos", share="Spare"))["error"], "exists")
        self.assertEqual(self.h(req(name="Spare", share="PHOTOS"))["error"], "exists")
        for i in range(self.m.SHARE_MAX - 1):
            self.assertTrue(self.h(req(name=f"Spare {i}", share=f"Spare{i}"))["ok"])
        self.assertEqual(self.h(req(name="Keep", share="Keep"))["error"], "too-many")

    def test_existing_symlink_at_credentials_name_is_replaced_not_followed(self):
        os.makedirs(self.creds_dir(), mode=0o700)
        os.chmod(self.m.CONF["shares_etc"], 0o700)
        victim = os.path.join(self.env.top, "victim")
        with open(victim, "w") as f:
            f.write("keep me")
        os.symlink(victim, self.cred_file())
        self.assertTrue(self.h(dict(GOOD))["ok"])
        with open(victim) as f:
            self.assertEqual(f.read(), "keep me")
        self.assertFalse(os.path.islink(self.cred_file()))
        self.assertEqual(mode_of(self.cred_file()), 0o600)


class TestRefusals(ShareCase):
    HOSTILE_NAMES = ["", " Photos", "Photos ", ".hidden", "-o", "--help", "../Photos", "a/b", "a\\b",
                     "a,b", "a=b", "a\nb", "a\rb", "a\x00b", "a\tb", "a:b", "a*b", "x" * 41, "a b",
                     "á", 7, None, ["Photos"], {"x": 1}]
    HOSTILE_SHARES = ["", "-Photos", "Photos,vers=1.0", "Photos,uid=0", "Pho=tos", "Photos\n",
                      "Photos\nusername=root", "Photos/../x", "Photos\\x", "a$b", "IPC$", "ipc$", " Photos",
                      "Photos ", "x" * 81, "Photos;x", "Photos%x", "Photos‮", 1, None]
    HOSTILE_USERS = ["", "sam,uid=0", "sam\npassword=x", "sam%pw", "dom\\sam", "dom/sam", "-sam",
                     "sam=x", " sam", "sam ", "sam\x00", "x" * 105, 0, None]
    HOSTILE_PASSWORDS = ["", "pw\nusername=root", "pw\r", "pw\x00", " pw", "pw ", "\tpw", "x" * 257,
                         "pw x", 12345, None, ["pw"]]
    HOSTILE_HOSTS = ["", "-o", "-oip=192.0.2.10", "192.0.2.10,ip=192.0.2.11", "192.0.2.10:445",
                     "192.0.2.10/24", "\\\\192.0.2.10", "//192.0.2.10", "127.1", "0x7f000001",
                     "192.0.2.010", "192.0.2", "1.2.3.4.5", "::1", "fe80::1", "a b", "a_b",
                     "a..b", "-a.b", "a-.b", "x" * 254, "host\n", "a.123", 10, None]

    def check_all(self, field, values):
        for v in values:
            with self.subTest(field=field, value=v):
                ans = self.h(req(**{field: v}))
                self.assert_nothing_kept(ans, "bad-field", field)

    def test_hostile_display_names(self):
        self.check_all("name", self.HOSTILE_NAMES)

    def test_hostile_share_names_and_option_injection(self):
        self.check_all("share", self.HOSTILE_SHARES)

    def test_hostile_user_names(self):
        self.check_all("user", self.HOSTILE_USERS)

    def test_hostile_passwords(self):
        self.check_all("password", self.HOSTILE_PASSWORDS)

    def test_hostile_hosts(self):
        self.check_all("host", self.HOSTILE_HOSTS)

    def test_missing_fields(self):
        for f in ("name", "host", "share", "user", "password"):
            with self.subTest(field=f):
                self.assert_nothing_kept(self.h(req(**{f: ...})), "bad-field", f)

    def test_unknown_fields_refused(self):
        for extra in ({"domain": "x"}, {"uid": 0}, {"path": "/etc"}, {"rw": True}, {"credentials": "/etc/shadow"}):
            with self.subTest(extra=extra):
                self.assert_nothing_kept(self.h(dict(GOOD, **extra)), "bad-field")
        self.assertEqual(self.h({"op": "connect", "name": "Photos", "password": "x"})["error"], "bad-field")

    def test_smb1_and_any_version_choice_refused(self):
        for extra in ({"vers": "1.0"}, {"vers": "NT1"}, {"version": "1"}, {"smb": 1}, {"protocol": "CIFS"},
                      {"options": "vers=1.0"}, {"vers": "3.1.1"}):
            with self.subTest(extra=extra):
                self.assert_nothing_kept(self.h(dict(GOOD, **extra)), "smb-version")

    def test_hosts_outside_the_ranges(self):
        for host in ("203.0.113.5", "198.51.100.7", "192.0.3.1", "192.0.2.0", "192.0.2.255",
                     "224.0.0.1", "255.255.255.255", "0.0.0.0", "169.254.1.1"):
            with self.subTest(host=host):
                self.assert_nothing_kept(self.h(req(host=host)), "host-not-allowed")

    def test_name_resolving_outside_or_partly_outside(self):
        table = {"spare": ["203.0.113.9"], "keep": ["192.0.2.20", "203.0.113.9"],
                 "other": ["127.0.0.1", "192.0.2.255"]}
        self.m.resolve = lambda h: table.get(h)
        for host in table:
            with self.subTest(host=host):
                self.assert_nothing_kept(self.h(req(host=host)), "host-not-allowed")
        self.assert_nothing_kept(self.h(req(host="unknown-pc")), "not-reachable")

    def test_ranges_file_missing_unsafe_or_too_wide(self):
        p = os.path.join(self.m.CONF["shares_etc"], "ranges.json")
        os.unlink(p)
        self.assert_nothing_kept(self.h(dict(GOOD)), "not-configured")
        self.env.set_ranges(mode=0o666)
        self.assert_nothing_kept(self.h(dict(GOOD)), "not-configured")
        os.unlink(p)
        real = self.env.set_ranges()
        os.rename(real, real + ".real")
        os.symlink(real + ".real", real)
        self.assert_nothing_kept(self.h(dict(GOOD)), "not-configured")
        os.unlink(real)
        for allowed in (["0.0.0.0/0"], ["192.0.0.0/16"], ["192.0.2.0/23"], ["127.0.0.0/8"], ["100.64.0.0/10"],
                        ["192.0.2.1/24"], ["fd00::/8"], "192.0.2.0/24", []):
            with self.subTest(allowed=allowed):
                with open(p, "w") as f:
                    json.dump({"allowed": allowed}, f)
                os.chmod(p, 0o644)
                self.assert_nothing_kept(self.h(dict(GOOD)), "not-configured")

    def test_share_ops_without_or_with_bad_name(self):
        for op in ("remove_share", "connect", "disconnect", "allow_changes", "read_only"):
            with self.subTest(op=op):
                self.assertEqual(self.h({"op": op, "name": "Nope"})["error"], "unknown")
                self.assertEqual(self.h({"op": op, "name": ""})["error"], "bad-field")
                self.assertEqual(self.h({"op": op, "name": 5})["error"], "bad-field")
        self.assertEqual(self.h({"op": "remove_share"})["error"], "bad-field")


class TestServerAnswers(ShareCase):
    def fail(self, err, rc=32, host="192.0.2.10", share="Photos"):
        self.env.control(mount_fail={f"//{host}/{share}": [rc, err]})
        return self.h(req(host=host, share=share))

    def test_wrong_password_keeps_nothing(self):
        ans = self.fail("mount error(13): Permission denied\n")
        self.assertEqual(ans["error"], "wrong-password")
        self.assertEqual(len(self.env.calls("mount")), 1)
        self.assertEqual(self.m.SHARES, {})
        self.assertEqual(os.listdir(self.creds_dir()), [])
        self.assertEqual(os.listdir(self.m.CONF["shares_root"]), [])

    def test_no_such_share(self):
        self.assertEqual(self.fail("mount error(2): No such file or directory\n")["error"], "no-such-share")

    def test_server_offering_only_smb1_refused(self):
        # Part-3 ruling 1: "too-old" only when the computer was seen offering only SMB 1 or 2
        # (its answer to the helper's negotiate); not seen -> tests/test_share_part4.py.
        self.m.smb_offer = lambda ip: ("smb1", "fake: answered an SMB 1 negotiate only")
        self.assertEqual(self.fail("mount error(95): Operation not supported\n")["error"], "too-old")
        self.m.port_open = lambda ip, port=445: True
        self.assertEqual(self.fail("mount error(112): Host is down\n")["error"], "too-old")
        self.m.port_open = lambda ip, port=445: False
        self.m.smb_offer = lambda ip: (None, "fake: no answer")
        self.assertEqual(self.fail("mount error(112): Host is down\n")["error"], "not-reachable")

    def test_kernel_missing_a_module(self):
        ans = self.fail("mount error(79): Can not access a needed shared library\n")
        self.assertEqual(ans["error"], "server-setup")
        self.assertIn("nls_utf8", ans["message"])

    def test_not_reachable_and_timeout(self):
        self.assertEqual(self.fail("mount error(113): No route to host\n")["error"], "not-reachable")
        self.assertEqual(self.fail("timed out after 10s", rc=124)["error"], "not-reachable")
        ans = self.fail("mount error(22): Invalid argument\n")
        self.assertEqual(ans["error"], "error")
        self.assertIn("Invalid argument", ans["message"])

    def test_mount_that_comes_up_writable_is_closed_again(self):
        self.env.control(mount_force_rw={"//192.0.2.10/Photos": True})
        ans = self.h(dict(GOOD))
        self.assertEqual(ans["error"], "error")
        self.assertEqual(self.env.mounts(), [])
        self.assertTrue(self.env.calls("umount"))
        self.assertEqual(self.m.SHARES, {})


class TestLifecycle(ShareCase):
    def setUp(self):
        super().setUp()
        self.assertTrue(self.h(dict(GOOD))["ok"])

    def test_allow_changes_always_refused_read_only_is_fine(self):
        ans = self.h({"op": "allow_changes", "name": "Photos"})
        self.assertEqual(ans["error"], "read-only-share")
        self.assertEqual(len(self.env.calls("mount")), 1)
        ans = self.h({"op": "read_only", "name": "photos"})
        self.assertTrue(ans["ok"])
        self.assertTrue(self.h({"op": "share_details"})["shares"][0]["read_only"])  # BT.2.5

    def test_disconnect_keeps_password_and_connect_opens_again(self):
        ans = self.h({"op": "disconnect", "name": "Photos"})
        self.assertTrue(ans["ok"], ans)
        self.assertEqual(ans["shares"][0]["state"], "disconnected")
        self.assertIsNone(self.h({"op": "share_details"})["shares"][0]["path"])  # BT.2.5
        self.assertEqual(self.env.mounts(), [])
        self.assertFalse(os.path.exists(self.target()))
        self.assertTrue(os.path.exists(self.cred_file()))
        self.m.share_tick(now=time.time() + 999)                  # not reopened on its own
        self.assertEqual(len(self.env.calls("mount")), 1)
        ans = self.h({"op": "connect", "name": "Photos"})
        self.assertEqual(ans["shares"][0]["state"], "connected")
        self.assertEqual(len(self.env.calls("mount")), 2)
        self.assertTrue(self.h({"op": "connect", "name": "Photos"})["ok"])   # already open: no second mount
        self.assertEqual(len(self.env.calls("mount")), 2)

    def test_remove_share_deletes_credentials_folder_and_entry(self):
        ans = self.h({"op": "remove_share", "name": "Photos"})
        self.assertTrue(ans["ok"], ans)
        self.assertEqual(ans["shares"], [])
        self.assertEqual(self.env.mounts(), [])
        self.assertFalse(os.path.lexists(self.cred_file()))
        self.assertEqual(os.listdir(self.creds_dir()), [])
        self.assertFalse(os.path.exists(self.target()))
        with open(os.path.join(self.m.CONF["shares_etc"], "shares.json")) as f:
            self.assertEqual(json.load(f), [])
        self.assertEqual(self.h({"op": "remove_share", "name": "Photos"})["error"], "unknown")

    def test_remove_or_disconnect_refused_while_in_use(self):
        self.env.control(fuser={self.target(): ["sam 4242 f.... tidydrive"]})
        for op in ("remove_share", "disconnect"):
            ans = self.h({"op": op, "name": "Photos"})
            self.assertEqual(ans["error"], "busy")
            self.assertEqual(ans["users"], ["tidydrive"])
        self.assertTrue(os.path.exists(self.cred_file()))
        self.assertEqual(len(self.env.mounts()), 1)
        self.assertEqual(self.share()["state"], "connected")

    def test_computer_gone_while_open(self):
        self.m.share_space = lambda p: (None, None)
        self.assertEqual(self.share()["state"], "not-reachable")
        self.env.control(umount_fail={self.target(): [32, "umount: target is busy\n"]})
        ans = self.h({"op": "disconnect", "name": "Photos"})
        self.assertTrue(ans["ok"], ans)
        # Ruling BT.2.3: a share that does not answer is closed forced and lazy.
        self.assertIn(["-f", "-l", self.target()], [c["argv"] for c in self.env.calls("umount")])
        self.assertEqual(self.env.mounts(), [])

    def test_closed_outside_is_opened_again_with_a_wait_between_tries(self):
        t0 = time.time()
        with open(self.env.mountinfo, "w"):
            pass                                                   # someone unmounted it
        self.assertEqual(self.share()["state"], "not-connected")
        self.m.share_tick(now=t0)                                  # first try right away
        self.assertEqual(len(self.env.calls("mount")), 2)
        self.assertEqual(self.share()["state"], "connected")
        with open(self.env.mountinfo, "w"):
            pass
        self.m.share_tick(now=t0 + 5)                              # not again within share_retry
        self.assertEqual(len(self.env.calls("mount")), 2)
        self.m.share_tick(now=t0 + 31)
        self.assertEqual(len(self.env.calls("mount")), 3)
        self.assertEqual(self.share()["state"], "connected")

    def test_wrong_password_later_is_not_retried(self):
        with open(self.env.mountinfo, "w"):
            pass
        self.env.control(mount_fail={"//192.0.2.10/Photos": [32, "mount error(13): Permission denied\n"]})
        self.m.share_tick(now=time.time() + 31)
        self.assertEqual(self.share()["state"], "wrong-password")
        n = len(self.env.calls("mount"))
        self.m.share_tick(now=time.time() + 999)
        self.assertEqual(len(self.env.calls("mount")), n)
        self.assertTrue(os.path.exists(self.cred_file()))

    def test_range_checked_again_at_every_connect(self):
        self.h({"op": "disconnect", "name": "Photos"})
        self.env.set_ranges(["127.0.0.0/24"])
        ans = self.h({"op": "connect", "name": "Photos"})
        self.assertEqual(ans["error"], "host-not-allowed")
        self.assertEqual(len(self.env.calls("mount")), 1)

    def test_dns_change_after_add_is_checked_again(self):
        self.m.resolve = lambda h: ["192.0.2.30"]
        self.assertTrue(self.h(req(name="Spare", host="spare-pc", share="Spare"))["ok"])
        self.h({"op": "disconnect", "name": "Spare"})
        self.m.resolve = lambda h: ["203.0.113.30"]                # the name now points outside
        self.assertEqual(self.h({"op": "connect", "name": "Spare"})["error"], "host-not-allowed")

    def test_missing_credentials_file(self):
        self.h({"op": "disconnect", "name": "Photos"})
        os.unlink(self.cred_file())
        self.assertEqual(self.h({"op": "connect", "name": "Photos"})["error"], "no-password")

    def test_restart_adopts_mount_and_drops_unknown_credentials(self):
        stray = os.path.join(self.creds_dir(), "0" * 24 + ".cred")
        with open(stray, "w") as f:
            f.write("username=x\npassword=y\n")
        other = os.path.join(self.m.CONF["shares_root"], "Keep")
        os.mkdir(other)
        with open(self.env.mountinfo, "a") as f:
            f.write(f"200 25 0:200 / {other} ro - cifs //192.0.2.40/Keep ro\n")
        m2 = self.env.load()                                       # the helper restarted
        m2.start_shares()
        [s] = m2.shares_view()
        self.assertEqual((s["name"], s["state"]), ("Photos", "connected"))
        self.assertFalse(os.path.exists(stray))
        self.assertTrue(os.path.exists(self.cred_file()))
        self.assertEqual(len(self.env.mounts()), 2)                # the unknown mount is left alone
        self.assertIn("left alone", self.env.log_text())

    def test_busy_share_answers_busy_and_list_stays_quick(self):
        self.h({"op": "disconnect", "name": "Photos"})
        self.env.control(mount_delay={"//192.0.2.10/Photos": 1.5})
        t = threading.Thread(target=self.h, args=({"op": "connect", "name": "Photos"},))
        t.start()
        time.sleep(0.4)
        t0 = time.time()
        self.assertEqual(self.share()["state"], "connecting")
        self.assertLess(time.time() - t0, 1.0)
        self.assertEqual(self.h({"op": "remove_share", "name": "Photos"})["error"], "busy")
        t.join()
        self.assertEqual(self.share()["state"], "connected")


USER2, PW2 = "asha", "Second,pw=only;2"


class TestSecrets(ShareCase):
    """Ruling M(a): user name and password live only in one root-only 0600 file per share,
    reach mount only through credentials=, and never show up in an answer, the log or an
    error text. One test for each "never"."""

    def add_two(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        self.assertTrue(self.h(req(name="Spare", share="Spare", user=USER2, password=PW2))["ok"])

    def secrets(self):
        return ["sam", PASSWORD, USER2, PW2]

    def test_one_root_only_0600_file_per_share_and_nothing_else(self):
        self.add_two()
        files = sorted(os.listdir(self.creds_dir()))
        self.assertEqual(files, sorted([os.path.basename(self.cred_file("Photos")),
                                        os.path.basename(self.cred_file("Spare"))]))
        for name, user, pw in (("Photos", "sam", PASSWORD), ("Spare", USER2, PW2)):
            p = self.cred_file(name)
            self.assertEqual(mode_of(p), 0o600)
            self.assertEqual(os.lstat(p).st_uid, self.m.CONF["shares_owner"])
            with open(p) as f:
                self.assertEqual(f.read(), f"username={user}\npassword={pw}\n")
        for p in all_files(self.env.top):              # no other file holds a user name or password
            if os.path.dirname(p) == self.creds_dir():
                continue
            with open(p, "rb") as f:
                data = f.read()
            for sec in (PASSWORD, PW2, "username=", '"user"', USER2):
                self.assertNotIn(sec.encode(), data, p)

    def test_connect_without_password_uses_the_file(self):
        self.add_two()
        self.h({"op": "disconnect", "name": "Photos"})
        self.env.clear_calls()
        ans = self.h({"op": "connect", "name": "Photos"})
        self.assertTrue(ans["ok"], ans)
        [call] = self.env.calls("mount")
        self.assertIn(f"credentials={self.cred_file()}", call["argv"][4].split(","))
        with open(self.cred_file(), "rb") as f:
            self.assertEqual(call["cred"]["sha256"], hashlib.sha256(f.read()).hexdigest())

    def test_never_on_a_command_line(self):
        self.add_two()
        self.h({"op": "disconnect", "name": "Photos"})
        self.h({"op": "connect", "name": "Photos"})
        self.h({"op": "forget", "name": "Spare"})
        calls = self.env.calls()
        self.assertTrue(calls)
        for c in calls:
            line = " ".join(c["argv"])
            for sec in self.secrets():
                self.assertNotIn(sec, line, c)
            for key in ("user=", "username=", "pass=", "password="):
                self.assertNotIn(key, line, c)
            if c["cmd"] == "mount":
                self.assertEqual(c["env"], [], c)        # nor in the environment of mount

    def test_never_in_an_answer(self):
        answers = [self.h(dict(GOOD)), self.h(req(name="Spare", share="Spare", user=USER2, password=PW2)),
                   self.h({"op": "list"}), self.h({"op": "disconnect", "name": "Photos"}),
                   self.h({"op": "connect", "name": "Photos"}), self.h({"op": "read_only", "name": "Photos"}),
                   self.h({"op": "allow_changes", "name": "Photos"}), self.h(req(user="bad%user")),
                   self.h(req(user="x" * 200)), self.h(req(password="bad\npw")),
                   self.h({"op": "forget", "name": "Spare"})]
        text = json.dumps(answers)
        for sec in self.secrets() + ["bad%user", "bad\\npw"]:
            self.assertNotIn(sec, text)
        for a in answers:
            for s_ in a.get("shares", []):
                self.assertNotIn("user", s_)

    def test_never_in_the_log(self):
        self.add_two()
        self.h({"op": "disconnect", "name": "Photos"})
        self.h({"op": "connect", "name": "Photos"})
        self.env.control(mount_fail={"//192.0.2.10/Photos": [32, f"mount error(13): Permission denied for sam {PASSWORD}\n"]})
        self.h({"op": "disconnect", "name": "Photos"})
        self.h({"op": "connect", "name": "Photos"})
        self.h({"op": "forget", "name": "Photos"})
        log = self.env.log_text() + "\n".join(self.m.STATE["events"])
        self.assertIn("share Photos", log)
        for sec in self.secrets():
            self.assertNotIn(sec, log)

    def test_never_in_an_error_text(self):
        # a mount helper that echoes the user name and password back in its error text
        for err in (f"mount error(22): Invalid argument (user sam password {PASSWORD})\n",
                    f"bad thing: sam:{PASSWORD}\n",
                    f"mount error(13): Permission denied {PASSWORD}\n"):
            with self.subTest(err=err):
                self.env.control(mount_fail={"//192.0.2.10/Photos": [32, err]}, mount_fail_if_opt={})
                ans = self.h(dict(GOOD))
                self.assertFalse(ans["ok"])
                text = json.dumps(ans) + self.env.log_text()
                self.assertNotIn(PASSWORD, text)
                self.assertNotIn("sam", text)
        ans = self.h(dict(GOOD))
        self.assertEqual(ans["error"], "wrong-password")

    def test_forget_removes_the_file_and_the_mount(self):
        self.add_two()
        ans = self.h({"op": "forget", "name": "Photos"})
        self.assertTrue(ans["ok"], ans)
        self.assertEqual([s_["name"] for s_ in ans["shares"]], ["Spare"])
        self.assertFalse(os.path.lexists(self.cred_file("Photos")))
        self.assertTrue(os.path.exists(self.cred_file("Spare")))
        self.assertFalse(os.path.exists(self.target("Photos")))
        self.assertEqual(len(self.env.mounts()), 1)
        self.assertEqual(self.h({"op": "connect", "name": "Photos"})["error"], "unknown")

    def test_password_file_with_wrong_mode_not_used(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        self.h({"op": "disconnect", "name": "Photos"})
        os.chmod(self.cred_file(), 0o644)
        self.env.clear_calls()
        self.assertEqual(self.h({"op": "connect", "name": "Photos"})["error"], "error")
        self.assertEqual(self.env.calls("mount"), [])


class TestOptionsAndLimits(ShareCase):
    """Ruling M(b) and M(c): bounded, soft, read-only mounts and a time limit on mount."""

    def opts(self):
        return self.env.calls("mount")[-1]["argv"][4].split(",")

    def test_soft_bounded_read_only_options(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        o = self.opts()
        for x in ("ro", "nosuid", "nodev", "noexec", "soft", "echo_interval=10", "actimeo=1",
                  "retrans=1", "nounix", "vers=3", "closetimeo=0"):
            self.assertIn(x, o)
        for x in ("rw", "hard", "mfsymlinks", "posix", "unix", "sfu"):
            self.assertNotIn(x, o)
        self.assertEqual(o[:4], ["ro", "nosuid", "nodev", "noexec"])

    def test_kernel_without_retrans_mounts_without_it(self):
        self.env.control(mount_fail_if_opt={"retrans=1": [32, "mount error(22): Invalid argument\n"]})
        ans = self.h(dict(GOOD))
        self.assertTrue(ans["ok"], ans)
        calls = self.env.calls("mount")
        self.assertEqual(len(calls), 2)
        self.assertNotIn("retrans=1", calls[1]["argv"][4].split(","))
        self.assertIn("soft", calls[1]["argv"][4].split(","))
        self.assertTrue(self.h(req(name="Spare", share="Spare"))["ok"])   # remembered: one call
        self.assertEqual(len(self.env.calls("mount")), 3)

    def test_other_invalid_argument_is_not_hidden(self):
        self.env.control(mount_fail={"//192.0.2.10/Photos": [32, "mount error(22): Invalid argument\n"]})
        ans = self.h(dict(GOOD))
        self.assertEqual(ans["error"], "error")
        self.assertEqual(len(self.env.calls("mount")), 2)
        self.assertTrue(self.m.CIFS_RETRANS["ok"])                       # retrans kept

    def test_mount_call_has_a_time_limit(self):
        self.m.CONF["share_mount_timeout"] = 1
        self.env.control(mount_delay={"//192.0.2.10/Photos": 30})
        t0 = time.time()
        ans = self.h(dict(GOOD))
        self.assertLess(time.time() - t0, 5)
        self.assertEqual(ans["error"], "not-reachable")
        self.assertEqual(self.m.SHARES, {})
        self.assertEqual(os.listdir(self.creds_dir()), [])

    def test_a_late_mount_after_the_time_limit_is_closed_again(self):
        self.m.CONF.update(share_mount_timeout=1, share_late_watch=10, share_late_poll=0.1)
        self.env.control(mount_late={"//192.0.2.10/Photos": 2})
        ans = self.h(dict(GOOD))
        self.assertEqual(ans["error"], "not-reachable")
        for _ in range(80):
            if self.env.mounts() and self.env.calls("umount"):
                break
            time.sleep(0.1)
        for _ in range(30):
            if not self.env.mounts():
                break
            time.sleep(0.1)
        self.assertEqual(self.env.mounts(), [])
        self.assertIn(["-l", self.target()], [c["argv"] for c in self.env.calls("umount")])
        self.assertIn("after the time limit", self.env.log_text())

    def test_umount_has_a_time_limit_and_a_stuck_look_is_not_repeated(self):
        self.assertTrue(self.h(dict(GOOD))["ok"])
        self.assertEqual(self.m.CONF["share_umount_timeout"], 30)
        self.m.SPACE_BUSY.add(self.target())               # a statvfs still stuck from before
        self.assertEqual(self.share()["state"], "not-reachable")

    def test_too_old_text_is_plain_and_specific(self):
        self.m.smb_offer = lambda ip: ("smb1", "fake: answered an SMB 1 negotiate only")          # part-3 ruling 1: said only when seen
        self.env.control(mount_fail={"//192.0.2.10/Photos": [32, "mount error(95): Operation not supported\n"]})
        msg = self.h(dict(GOOD))["message"]
        for words in ("SMB 1", "SMB 2", "SMB 3", "Windows 8", "NAS"):
            self.assertIn(words, msg)


class TestFolders(ShareCase):
    """The helper never follows a symlink for its own folders."""

    def test_shares_root_symlink_refused(self):
        root = self.m.CONF["shares_root"]
        os.rmdir(root)
        elsewhere = os.path.join(self.env.top, "elsewhere")
        os.mkdir(elsewhere)
        os.symlink(elsewhere, root)
        ans = self.h(dict(GOOD))
        self.assertEqual(ans["error"], "error")
        self.assertEqual(self.env.calls("mount"), [])
        self.assertEqual(os.listdir(elsewhere), [])

    def test_mount_folder_symlink_refused(self):
        elsewhere = os.path.join(self.env.top, "elsewhere")
        os.mkdir(elsewhere)
        os.symlink(elsewhere, self.target())
        ans = self.h(dict(GOOD))
        self.assertEqual(ans["error"], "error")
        self.assertEqual(self.env.calls("mount"), [])

    def test_credentials_folder_symlink_refused(self):
        elsewhere = os.path.join(self.env.top, "elsewhere")
        os.mkdir(elsewhere, 0o700)
        os.symlink(elsewhere, self.creds_dir())
        ans = self.h(dict(GOOD))
        self.assertFalse(ans["ok"])
        self.assertEqual(os.listdir(elsewhere), [])
        self.assertEqual(self.env.calls("mount"), [])

    def test_settings_folder_open_to_others_refused(self):
        os.chmod(self.m.CONF["shares_etc"], 0o755)
        ans = self.h(dict(GOOD))
        self.assertFalse(ans["ok"])
        self.assertEqual(self.env.calls("mount"), [])
        self.assertFalse(os.path.exists(self.creds_dir()))

    def test_overlapping_roots_do_not_start_shares(self):
        self.m.CONF["shares_root"] = os.path.join(self.m.CONF["root"], "x")
        self.m.start_shares()
        self.assertIn("shares not started", self.env.log_text())


class TestSocket(ShareCase):
    """End to end over a real Unix socket: one JSON line in, one out."""

    def setUp(self):
        super().setUp()
        self.real_chown = os.chown
        os.chown = lambda *a, **k: None                # serve() gives the socket to root:gid
        self.addCleanup(setattr, os, "chown", self.real_chown)
        threading.Thread(target=self.m.serve, daemon=True).start()
        # The file is there from bind() on, a moment before listen(): wait for an answer to a
        # connection, not for the file (gate at 9aef830: "Connection refused").
        for _ in range(250):
            try:
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as c:
                    c.connect(self.m.CONF["socket"])
                return
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(0.02)
        self.fail("the helper's socket never took a connection")

    def ask(self, obj):
        c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        c.settimeout(10)
        c.connect(self.m.CONF["socket"])
        c.sendall((json.dumps(obj) + "\n").encode() if not isinstance(obj, bytes) else obj)
        data = c.makefile("rb").read()
        c.close()
        self.assertTrue(data.endswith(b"\n") and data.count(b"\n") == 1, data)
        return json.loads(data)

    def test_add_list_remove_over_the_socket(self):
        ans = self.ask(dict(GOOD))
        self.assertTrue(ans["ok"], ans)
        ans = self.ask({"op": "list"})
        self.assertEqual(ans["drives"], [])
        self.assertEqual(ans["shares"][0]["state"], "connected")
        self.assertEqual(self.ask({"op": "allow_changes", "name": "Photos"})["error"], "read-only-share")
        self.assertTrue(self.ask({"op": "remove_share", "name": "Photos"})["ok"])
        self.assertEqual(mode_of(self.m.CONF["socket"]), 0o660)

    def test_bad_input_never_crashes(self):
        self.assertEqual(self.ask(b"not json\n")["error"], "internal")
        self.assertEqual(self.ask(b"[1,2]\n")["error"], "bad-request")
        try:                                           # over 4 KiB: refused, the helper keeps going
            self.assertEqual(self.ask({"op": "add_share", "name": "Photos", "password": "x" * 5000})["error"],
                             "internal")
        except ConnectionResetError:
            pass
        self.assertEqual(self.ask({"op": "format"})["error"], "bad-op")
        self.assertTrue(self.ask({"op": "list"})["ok"])

    def test_other_users_denied(self):
        self.m.CONF["uid"] = os.getuid() + 1
        if os.getuid() == 0:
            self.skipTest("running as root: root is always let in")
        c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        c.settimeout(10)
        c.connect(self.m.CONF["socket"])
        self.assertEqual(json.loads(c.makefile("rb").read()), {"ok": False, "error": "denied"})
        c.close()


if __name__ == "__main__":
    unittest.main()
