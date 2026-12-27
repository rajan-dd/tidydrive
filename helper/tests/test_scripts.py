"""Static checks of install.sh / uninstall.sh (they are never run here: they need the
PVE host as root) and a run of the CT config edits on a made-up config."""
import json
import os
import re
import subprocess
import unittest

HELPER = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def text(name):
    with open(os.path.join(HELPER, name)) as f:
        return f.read()


class TestScripts(unittest.TestCase):
    def test_syntax(self):
        for n in ("install.sh", "uninstall.sh", "conf-edit.sh", "tests/real_samba.sh", "tests/scripts_throwaway.sh",
                  "tests/real_select.sh"):
            with self.subTest(n=n):
                subprocess.run(["bash", "-n", os.path.join(HELPER, n)], check=True)

    def test_conf_edits(self):
        r = subprocess.run(["bash", os.path.join(HELPER, "tests", "conf_edit_check.sh")],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_refuse_while_busy(self):
        for n in ("install.sh", "uninstall.sh"):
            s = text(n)
            with self.subTest(n=n):
                self.assertIn("systemctl is-active -q usb-copy", s)
                self.assertIn('fuser -m "$t"', s)
                self.assertIn("^lock:", s)
        self.assertIn("a drive has changes allowed", text("install.sh"))

    def test_install_backs_up_and_rolls_back(self):
        s = text("install.sh")
        for piece in ('cp "$CONF" "$BK/$CT.conf"', 'cp -p "$BIN" "$BK/tidydrive-drives"',
                      'cp -p "$UNIT" "$BK/tidydrive-drives.service"', "trap on_exit EXIT", "cifs-utils",
                      "srv/shares none rbind,create=dir,rslave", "install -d -m 0700 -o root -g root"):
            self.assertIn(piece, s)
        self.assertLess(s.index("trap on_exit EXIT"), s.index('install -m 0755 -o root -g root "$HERE/tidydrive-drives.py"'))
        self.assertNotIn("creds\" \"$BK", s)                  # passwords never go into a backup

    def test_an_undo_closes_what_the_older_helper_does_not_know(self):
        """review 1-states M2. A made-up new helper; its answer decides."""
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            def put(name, body):
                with open(os.path.join(d, name), "w") as f:
                    f.write(body)
                return os.path.join(d, name)
            log = os.path.join(d, "ran")
            old, knows = put("old", "bindfs = 1\n"), put("knows", 'x = "--close-all"\n')

            def undo(old, code):
                if os.path.exists(log):
                    os.unlink(log)
                new = put("new", f'import sys\nassert sys.argv[1:] == ["--close-all"]\nopen({log!r}, "w").close()\nsys.exit({code})\n')
                r = subprocess.run(["bash", "-euc", '. "$1"; close_shown_drives "$2" "$3"; echo went on', "x",
                                    os.path.join(HELPER, "conf-edit.sh"), old, new], capture_output=True, text=True)
                return r.returncode, os.path.exists(log), "went on" in r.stdout, "note:" in r.stdout
            self.assertEqual(undo(old, 0), (0, True, True, False))
            self.assertEqual(undo(old, 3), (3, True, False, False))       # in use: refused
            self.assertEqual(undo(old, 1), (0, True, True, True))         # broken: the undo goes on
            self.assertEqual(undo(knows, 3), (0, False, True, False))     # an old one that knows it all
        s = text("uninstall.sh")
        self.assertLess(s.index("systemctl stop tidydrive-drives"), s.index("if ! close_shown_drives"))
        self.assertLess(s.index("if ! close_shown_drives"), s.index("creds"))      # before anything is deleted
        self.assertIn('close_shown_drives "$BK/tidydrive-drives" "$HERE/tidydrive-drives.py"', text("install.sh"))

    def test_real_samba_script_is_loopback_only_and_cleans_up(self):
        s = text("tests/real_samba.sh")
        self.assertIn("-p 127.0.0.1:445:445", s)
        # Two throwaway servers since security round 1 (DFS): both on loopback addresses only.
        self.assertEqual(s.count("docker run"), 2)
        self.assertIn("-p 127.0.1.1:445:445", s)
        self.assertEqual(len(re.findall(r"docker run .* -p (?!127\.0\.[01]\.1:445:445)", s)), 0)
        for piece in ("trap cleanup EXIT", "docker rm -f $NAME", "docker rmi -f $IMAGE", "umount -l",
                      "modprobe -r cifs", "undo:"):
            self.assertIn(piece, s)
        self.assertNotIn("apt-get install", s.split("FROM debian")[0])   # no package on the machine
        self.assertNotIn("builder prune", s)                                    # never other users' docker cache
        self.assertIn("nls_utf8", s)

    def test_skip_of_the_frozen_cases_leaves_them_out_by_name(self):
        """Planning CD.2 (code review round 3, R3-N4): TD_SAMBA_FROZEN=skip leaves out the 3
        frozen cases by name, and runs every other real test there is, so a new real test is
        never left out in silence; the gate's NOT RUN line still names exactly those 3."""
        import tempfile
        frozen_helper = ["test_6_server_frozen_during_mount"]
        frozen_app = ["real_5b_a_stopped_server_holds_nothing",
                      "real_stop_tidydrive_while_a_share_copy_waits_on_a_stopped_server"]
        select = os.path.join(HELPER, "tests", "real_select.sh")
        app_file = os.path.join(os.path.dirname(HELPER), "tests", "shares_real.rs")
        with tempfile.TemporaryDirectory() as d:
            # A made-up new real test planted in copies of both files.
            helper_copy = os.path.join(d, "test_real_samba.py")
            with open(helper_copy, "w") as f:
                f.write(text("tests/test_real_samba.py")
                        + "\n    def test_14_a_planted_new_case(self):\n        pass\n")
            app_copy = os.path.join(d, "shares_real.rs")
            with open(app_copy, "w") as f:
                f.write(open(app_file).read()
                        + '\n#[test]\n#[ignore = "real Samba: run by helper/tests/real_samba.sh"]\nfn real_9z_a_planted_new_case() {}\n')
            for kind, path, frozen, planted, others in (
                    ("helper", helper_copy, frozen_helper, "test_14_a_planted_new_case",
                     ["test_1_opens_read_only_smb3", "test_5a_server_stopped_while_held_open",
                      "test_13_a_name_is_mounted_by_its_address_and_signed"]),
                    ("app", app_copy, frozen_app, "real_9z_a_planted_new_case",
                     ["real_5c_a_server_that_goes_away_mid_copy_cannot_be_reached",
                      "real_7b_a_followed_link_copies_nothing_twice", "real_8b_a_loop_on_the_server_ends_at_a_cap"])):
                with self.subTest(kind=kind):
                    r = subprocess.run(["bash", select, kind, path] + frozen, capture_output=True, text=True)
                    self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                    got = r.stdout.split()
                    self.assertIn(planted, got)
                    for o in others:
                        self.assertIn(o, got)
                    for f in frozen:
                        self.assertNotIn(f, got)
                        # Each name is a filter that matches by part: none may pick a frozen case.
                        self.assertFalse([g for g in got if g in f], f)
            # A frozen name that is not in the file (renamed): refused, never a quiet run.
            r = subprocess.run(["bash", select, "helper", helper_copy, "test_6_renamed"], capture_output=True, text=True)
            self.assertNotEqual(r.returncode, 0)
        s = text("tests/real_samba.sh")
        skip = s[s.index("  skip)"):s.index("  only)")]
        self.assertIn("real_select.sh", skip)
        self.assertNotIn("-k test_1_", skip)           # no list of the ones to run
        self.assertNotIn("real_5c real_7b real_8b", skip)
        self.assertIn('NOT RUN here (frozen server; planning: only in the throwaway VM on the PVE host\'s kernel): $FROZEN_HELPER $FROZEN_APP', s)

    def test_default_range_is_one_24(self):
        s = text("install.sh")
        self.assertIn('"/24"', s)
        # The range check moved into ranges-check.py (ruling BT.2.4 narrowed it further).
        self.assertIn("n.prefixlen >= 24", text("ranges-check.py"))

    def test_install_refuses_any_file_that_is_not_the_reviewed_one(self):
        # Brief 18 3 o, M7, planning round 1: every file install.sh sources, runs or installs is
        # in its list of reviewed sha256s, checked before conf-edit.sh is sourced.
        import hashlib
        s = text("install.sh")
        m = re.search(r"^REVIEWED_SHAS='([^']*)'$", s, re.M)
        self.assertIsNotNone(m, "install.sh names no reviewed shas")
        listed = {}
        for line in m.group(1).splitlines():
            sha, name = line.split("  ", 1)
            listed[name] = sha
        self.assertEqual(set(listed), {"tidydrive-drives.py", "tidydrive-drives.service", "conf-edit.sh",
                                       "ranges-check.py", "uninstall.sh", "12-tidydrive.rules"})
        for name, sha in listed.items():
            with open(os.path.join(HELPER, name), "rb") as f:
                self.assertEqual(sha, hashlib.sha256(f.read()).hexdigest(), f"{name} changed since its sha was written")
        self.assertLess(s.index("sha256sum --check"), s.index('. "$HERE/conf-edit.sh"'))
        # The reviewed helper is one that checks closetimeo=0 before every mount (planning's
        # ruling on the CIFS lockup, 20 Dec): its sha is written only after that change.
        helper = text("tidydrive-drives.py")
        check = helper[helper.index("def check_options"):helper.index("def run_mount")]
        self.assertIn('"closetimeo=0"', check)
        self.assertIn('"closetimeo=0"', helper[helper.index("def cifs_options"):helper.index("def check_options")])
        # ...and one that says the old, unsafe kind of sharing only when the computer was seen
        # offering only SMB 1 or 2 (planning's part-3 ruling 1): its sha is written after that.
        fail = helper[helper.index("def mount_failure"):helper.index("def make_mount_dir")]
        self.assertIn("kind, how = smb_offer(ip)", fail)
        self.assertIn('if kind in ("smb1", "smb2"):\n            return "too-old"', fail)
        self.assertEqual(fail.count('return "too-old"'), 1)
        self.assertNotIn("port_open", fail)
        # ...and one where a mount error 95 not seen as SMB 1/2 is "refused", never tried again
        # in the background with the saved password (ruling CA.2): its sha is written after that.
        self.assertIn('return "refused", refused_words(err, ip, name)', fail)
        no_retry = re.search(r"^NO_RETRY = \{([^}]*)\}$", helper, re.M)
        self.assertIsNotNone(no_retry)
        self.assertIn('"refused"', no_retry.group(1))

    def test_the_rule_for_our_own_maps(self):
        """The server's rules for new devices leave the helper's maps and arrays alone: no links
        for them, no volume group on them started. Installed, put back when the switch-over fails,
        and taken away again."""
        rule = text("12-tidydrive.rules")
        for piece in ('ATTR{dm/name}=="tidydrive-*"', 'KERNEL=="md_tidydrive-*"', 'ENV{DM_UDEV_DISABLE_DISK_RULES_FLAG}="1"',
                      'ENV{DM_UDEV_DISABLE_OTHER_RULES_FLAG}="1"', 'ENV{SYSTEMD_READY}="0"'):
            self.assertIn(piece, rule)
        for piece in ("55-dm.rules", "56-lvm.rules", "60-persistent-storage-dm.rules", "69-lvm.rules"):   # those of Debian 13
            self.assertIn(piece, rule)
        labels = set(re.findall(r'LABEL="(\w+)"', rule))
        self.assertEqual(set(re.findall(r'GOTO="(\w+)"', rule)), labels)
        install, uninstall = text("install.sh"), text("uninstall.sh")
        for s in (install, uninstall):
            self.assertIn("RULE=/etc/udev/rules.d/12-tidydrive.rules\n", s)
        put = 'install -m 0644 -o root -g root "$HERE/12-tidydrive.rules" "$RULE"'
        self.assertIn('cp -p "$RULE" "$BK/12-tidydrive.rules"', install)
        self.assertLess(install.index("trap on_exit EXIT"), install.index(put))
        self.assertLess(install.index(put), install.rindex("systemctl restart tidydrive-drives"))
        back = install[install.index("rollback(){"):install.index("on_exit(){")]
        for s in (back, uninstall):
            self.assertIn('rule_back "$BK"', s)
        edit = text("conf-edit.sh")
        self.assertIn("rule_back() {", edit)
        import tempfile
        for had in (True, False):
            with tempfile.TemporaryDirectory() as d:
                with open(os.path.join(d, "rule"), "w") as f:
                    f.write("new")
                if had:
                    with open(os.path.join(d, "12-tidydrive.rules"), "w") as f:
                        f.write("old")
                r = subprocess.run(["bash", "-euc", f'udevadm(){{ echo "udevadm $*"; }}; . "{HELPER}/conf-edit.sh"; RULE="{d}/rule"; rule_back "{d}"'],
                                   capture_output=True, text=True)
                self.assertEqual((r.returncode, r.stdout), (0, "udevadm control --reload\n"), r.stderr)
                self.assertEqual(os.path.exists(os.path.join(d, "rule")), had)
                if had:
                    self.assertEqual(open(os.path.join(d, "rule")).read(), "old")

    def test_existing_ranges_are_checked_every_time(self):
        s = text("install.sh")
        self.assertIn("allows more than the /24 that CT $CT is on", s)
        self.assertNotIn('if [ ! -f "$ETC/ranges.json" ]; then', s)

    def test_ranges_only_the_ct_24_or_inside_it(self):
        # File 12 BT.2.4: made-up documentation ranges stand for the home network here.
        def run(ranges, ct24="192.0.2.0/24"):
            return subprocess.run(["python3", "-I", os.path.join(HELPER, "ranges-check.py")],
                                  env={"TD_SHARE_RANGES": ranges, "CT24": ct24, "PATH": os.environ["PATH"]},
                                  capture_output=True, text=True)
        for ok in ("192.0.2.0/24", "192.0.2.128/25", "192.0.2.0/25,192.0.2.128/26"):
            r = run(ok)
            self.assertEqual(r.returncode, 0, (ok, r.stderr))
            self.assertEqual(json.loads(r.stdout)["allowed"], [x.strip() for x in ok.split(",")])
        for bad in ("198.51.100.0/24", "192.0.0.0/16", "192.0.2.0/23", "192.0.2.0/24,198.51.100.0/24",
                    "0.0.0.0/0", "192.0.2.1/24", "", "8.8.8.0/24"):
            self.assertNotEqual(run(bad).returncode, 0, bad)
        self.assertNotEqual(run("192.0.2.0/24", ct24="192.0.2.0/25").returncode, 0)
        s = text("install.sh")
        self.assertIn('python3 -I "$HERE/ranges-check.py"', s)
        self.assertNotIn("TD_SHARE_RANGES may give", s)

    def test_no_lan_addresses_or_real_ids(self):
        pat = re.compile(r"\b(?:10|192\.168|172\.(?:1[6-9]|2\d|3[01]))\.\d{1,3}\.\d{1,3}\b")
        for n in ("install.sh", "uninstall.sh", "tidydrive-drives.py", "tidydrive-drives.service", "conf-edit.sh",
                  "ranges-check.py", "tests/real_samba.sh", "tests/test_real_samba.py", "tests/samba_app_helper.py",
                  "tests/scripts_throwaway.sh"):
            with self.subTest(n=n):
                self.assertIsNone(pat.search(text(n)))


if __name__ == "__main__":
    unittest.main()
