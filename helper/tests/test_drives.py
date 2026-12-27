"""Unit tests for tidydrive-drives with every system command faked.
Run from the td-drives folder: python3 -I -m unittest discover -s tests"""
import importlib.util, os, shutil, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("tdd", os.path.join(HERE, "..", "tidydrive-drives.py"))
tdd = importlib.util.module_from_spec(spec); spec.loader.exec_module(tdd)

SMART_OK = """SMART overall-health self-assessment test result: PASSED
ID# ATTRIBUTE_NAME          FLAG     VALUE WORST THRESH TYPE      UPDATED  WHEN_FAILED RAW_VALUE
  5 Reallocated_Sector_Ct   0x0033   100   100   036    Pre-fail  Always       -       0
  9 Power_On_Hours          0x0032   100   100   000    Old_age   Always       -       626
197 Current_Pending_Sector  0x0012   100   100   000    Old_age   Always       -       0
"""
SMART_BAD = SMART_OK.replace("Old_age   Always       -       0\n", "Old_age   Always       -       8\n")
DID = "sdi-TESTSERIAL01"
REAL_DEV_NAMES = tdd.dev_names
PID = DID + "/sdi1"

def disk(name="sdi", tran="usb", serial="TESTSERIAL01", children=None, fstype=None, uuid=None, label=None):
    return {"name": name, "path": f"/dev/{name}", "type": "disk", "tran": tran, "size": 500107862016,
            "fstype": fstype, "label": label, "uuid": uuid, "mountpoints": [None],
            "model": "Test Model", "serial": serial, "vendor": "Test", "children": children or []}

def part(name="sdi1", fstype="ntfs", uuid="7E57D71E", label="Test Drive", mps=None, children=None):
    return {"name": name, "path": f"/dev/{name}", "type": "part", "tran": None, "size": 500105217024,
            "fstype": fstype, "label": label, "uuid": uuid, "mountpoints": mps or [None],
            "children": children or []}


class Fake:
    """Records commands; fakes mount/umount/smartctl/dmesg/fuser/blockdev."""
    def __init__(self):
        self.cmds, self.mounted, self.fail_rw, self.fail_mount = [], {}, False, None
        self.dmesg, self.busy, self.smart, self.setro_fails = "", False, SMART_OK, False
        self.ro_devs, self.dev_busy = set(), False
    def __call__(self, cmd, timeout=60):
        self.cmds.append(cmd)
        c = cmd[0]
        if c == "smartctl": return 0, self.smart, ""
        if c == "dmesg": return 0, self.dmesg, ""
        if c == "blockdev":
            if cmd[1] == "--setro":
                if self.setro_fails: return 1, "", "denied"
                self.ro_devs.add(cmd[2])
            if cmd[1] == "--setrw": self.ro_devs.discard(cmd[2])
            return 0, "", ""
        if c == "mount":
            assert cmd[1] in ("-r", "-w") and cmd[2] == "-t" and cmd[4] == "-o"
            opts = cmd[5].split(",")
            assert (cmd[1] == "-w") == (opts[0] == "rw")
            if self.fail_mount: return 32, "", self.fail_mount
            if opts[0] == "rw" and self.fail_rw: return 32, "", "mount failed"
            if opts[0] == "ro": assert cmd[6] in self.ro_devs, "read-only mount without blockdev --setro"
            self.mounted[cmd[-1]] = {"fstype": cmd[3], "rw": opts[0] == "rw"}; return 0, "", ""
        if c == "fsapfsinfo":              # as the program says it: a drive with one volume
            return 0, "Container information:\n\tNumber of volumes\t\t: 1\n\nVolume: 1 information:\n\tName\t\t\t\t: Mac\n", ""
        if c == "fsapfsmount":
            self.mounted[cmd[-1]] = {"fstype": "fuse.fsapfsmount", "rw": True}; return 0, "", ""
        if c == "umount":
            if self.busy and cmd[1] != "-l": return 32, "", "target is busy"
            self.mounted.pop(cmd[-1], None); return 0, "", ""
        if c == "fuser" and cmd[-1].startswith("/dev/"):
            if self.dev_busy == "apfs":
                return 0, "", f"                     USER  PID ACCESS COMMAND\n{cmd[-1]}:   root  99 F.... fsapfsmount\n"
            if self.dev_busy:
                return 0, "", f"                     USER  PID ACCESS COMMAND\n{cmd[-1]}:   root  77 F.... qemu-kvm\n"
            return 1, "", ""
        if c == "fuser":
            if not self.busy: return 1, "", ""
            return 0, "", (f"                     USER        PID ACCESS COMMAND\n{cmd[-1]}: root     kernel mount {cmd[-1]}\n"
                           "                     tidydrive  4242 F.... tidydrive\n")
        return 0, "", ""


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(); self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        fstab = os.path.join(self.tmp, "fstab"); open(fstab, "w").write("UUID=AAAA-SERVER /backup ext4 defaults,nofail 0 0\n")
        tdd.CONF.update(root=os.path.join(self.tmp, "drives"), log=os.path.join(self.tmp, "log"), fstab=fstab)
        os.makedirs(tdd.CONF["root"])
        tdd.STATE.update(parts={}, disks={}, events=[])
        self.fake = Fake(); tdd.run = self.fake
        tdd.our_mounts = lambda: dict(self.fake.mounted)
        tdd.lsblk = lambda dev=None: self.devs
        tdd.pve_text = lambda: "scsi1: /dev/disk/by-id/usb-VM_DISK-0:0,size=1T\n"
        tdd.exclusive_ok = lambda dev: not self.fake.dev_busy
        tdd.pve_ready = lambda: True
        tdd.CONF["mount_unit_dirs"] = [self.tmp]
        self.devs = []
    def rec(self, devs):
        self.devs = devs; tdd.reconcile(devs)
    def mounts(self): return [c for c in self.fake.cmds if c[0] in ("mount", "fsapfsmount")]


class TestDiscovery(Base):
    def test_only_usb_disks(self):
        devs = [disk("sda", tran="sata", children=[part("sda3", "zfs_member")]), disk(children=[part()])]
        self.assertEqual([g["disk"]["name"] for g in tdd.usb_disks(devs)], ["sdi"])

    def test_usb_disk_with_server_storage_left_alone(self):
        self.rec([disk(children=[part(fstype="zfs_member")])])
        self.assertEqual(self.mounts(), [])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "server")
        self.assertFalse(tdd.handle({"op": "eject", "disk": DID})["ok"])

    def test_internal_disks_never_mounted(self):
        self.rec([disk("sdc", tran="sata", children=[part("sdc1", "ntfs", "X1", "Data")]),
                  disk("nvme0n1", tran="nvme", children=[part("nvme0n1p1", "vfat", "X2", "EFI")]),
                  {"name": "zd16", "path": "/dev/zd16", "type": "disk", "tran": None, "children": [part("zd16p1", "ntfs", "X3")]}])
        self.assertEqual(self.mounts(), [])
        self.assertFalse(any(c[0] == "blockdev" for c in self.fake.cmds))

    def test_fstab_partuuid_and_case_left_alone(self):
        open(tdd.CONF["fstab"], "a").write("PARTUUID=7e57d71e-01 /x ntfs3 nofail 0 0\nUUID=abcd-ef01 /y vfat nofail 0 0\n")
        p1 = dict(part(uuid="Q1"), partuuid="7E57D71E-01")
        p2 = part("sdj1", fstype="vfat", uuid="ABCD-EF01")
        self.rec([disk(children=[p1]), disk("sdj", serial="S2", children=[p2])])
        self.assertEqual(self.mounts(), [])

    def test_waits_until_pve_config_is_ready(self):
        tdd.pve_ready = lambda: False
        self.rec([disk(children=[part()])])
        self.assertEqual(self.mounts(), [])
        tdd.pve_ready = lambda: True
        self.rec([disk(children=[part()])])
        self.assertEqual(len(self.mounts()), 1)

    def test_systemd_mount_unit_and_escaped_label_left_alone(self):
        open(os.path.join(self.tmp, "mnt-pve-usb.mount"), "w").write("[Mount]\nWhat=/dev/disk/by-uuid/U-UNIT\nWhere=/mnt/pve/usb\n")
        open(tdd.CONF["fstab"], "a").write("LABEL=My\\040Disk /z ntfs3 nofail 0 0\n")
        tdd.os.path.realpath = lambda p, _r=os.path.realpath: _r(p)
        self.rec([disk(children=[part(uuid="U-UNIT")]),
                  disk("sdj", serial="S2", children=[part("sdj1", uuid="U9", label="My Disk")])])
        self.assertEqual(self.mounts(), [])

    def test_disk_given_to_a_vm_left_alone(self):
        tdd.dev_names = lambda path: {path, "/dev/disk/by-id/usb-VM_DISK-0:0"} if path == "/dev/sdi" else {path}
        self.rec([disk(children=[part()])])
        self.assertEqual(self.mounts(), [])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "server")
        tdd.dev_names = REAL_DEV_NAMES

    def test_fstab_drive_left_alone(self):
        self.rec([disk(children=[part(fstype="ext4", uuid="AAAA-SERVER", label="pbs")])])
        self.assertEqual(self.mounts(), [])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "server")

    def test_bare_disk_filesystem(self):
        self.rec([disk(fstype="exfat", uuid="AB12-CD34", label="Stick")])
        self.assertEqual(len(self.mounts()), 1)

    def test_same_serial_two_disks_kept_apart(self):
        self.rec([disk("sdi", serial="SAME", children=[part("sdi1", uuid="U1", label="A")]),
                  disk("sdj", serial="SAME", children=[part("sdj1", uuid="U2", label="B")])])
        self.assertEqual(len(tdd.STATE["disks"]), 2)

    def test_cloned_drives_same_uuid_both_open(self):
        self.rec([disk("sdi", serial="S1", children=[part("sdi1", uuid="CLONE", label="Photos")]),
                  disk("sdj", serial="S2", children=[part("sdj1", uuid="CLONE", label="Photos")])])
        self.assertEqual(len(self.fake.mounted), 2)
        r = tdd.handle({"op": "allow_changes", "part": "CLONE"})      # ambiguous uuid refused
        self.assertFalse(r["ok"])


class TestMount(Base):
    def test_auto_mount_is_read_only_with_device_read_only(self):
        self.rec([disk(children=[part()])])
        m = self.mounts()[0]
        self.assertEqual(m[1:4], ["-r", "-t", "ntfs3"])
        opts = m[5].split(",")
        self.assertEqual(opts[0], "ro")
        for o in ("uid=102001", "gid=103001", "umask=0077", "nodev", "nosuid", "noexec"):
            self.assertIn(o, opts)
        self.assertNotIn("force", opts)
        self.assertIn("/dev/sdi1", self.fake.ro_devs)
        self.assertTrue(m[-1].endswith("/Test Drive (7E57D71E)"))

    def test_setro_failure_means_no_mount(self):
        self.fake.setro_fails = True
        self.rec([disk(children=[part()])])
        self.assertEqual(self.mounts(), [])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "error")

    def test_no_remount_loop_on_poll(self):
        self.rec([disk(children=[part()])])
        target = self.mounts()[0][-1]
        for _ in range(5): self.rec([disk(children=[part(mps=[target])])])
        self.assertEqual(len(self.mounts()), 1)

    def test_closed_by_someone_else_not_reopened(self):
        self.rec([disk(children=[part()])])
        self.fake.mounted.clear()
        for _ in range(3): self.rec([disk(children=[part()])])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "closed")
        self.assertEqual(len(self.mounts()), 1)

    def test_mount_failure_no_retry_and_folder_removed(self):
        self.fake.fail_mount = "wrong fs type"
        for _ in range(3): self.rec([disk(children=[part(fstype="exfat")])])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "error")
        self.assertEqual(len(self.mounts()), 1)
        self.assertEqual(os.listdir(tdd.CONF["root"]), [])

    def test_bitlocker_locked(self):
        self.rec([disk(children=[part(fstype="BitLocker")])])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "locked")
        self.assertEqual(self.mounts(), [])

    def test_mounted_elsewhere_untouched_and_no_eject(self):
        self.rec([disk(children=[part(mps=["/mnt/usb-backup"])])])
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "busy-elsewhere")
        self.assertEqual(self.mounts(), [])
        self.assertFalse(tdd.handle({"op": "eject", "disk": DID})["ok"])

    def test_names_cannot_escape_root(self):
        self.assertNotIn("/", tdd.safe_name("../../etc/x", "/../../x", "sdi1"))
        self.assertEqual(tdd.safe_name("..", "ABCD1234", "sdi1"), "Drive (ABCD1234)")
        self.assertEqual(tdd.safe_name("", "", "sdi1"), "Drive (sdi1)")

    def test_same_label_twice_does_not_stack(self):
        self.rec([disk(children=[part("sdi1", uuid="AAAA1111BBBB", label="Photos")]),
                  disk("sdj", serial="S2", children=[part("sdj1", uuid="AAAA1111CCCC", label="Photos")])])
        self.assertEqual(len({m[-1] for m in self.mounts()}), 2)


class TestFormats(Base):
    def test_every_major_format_opens_read_only(self):
        for fs in ["ntfs", "exfat", "vfat", "ext4", "btrfs", "xfs", "f2fs", "hfsplus", "iso9660", "udf"]:
            kind, opts = tdd.mount_options(fs, False)
            self.assertTrue(kind, fs); self.assertTrue(opts.startswith("ro"), fs); self.assertNotIn("force", opts)

    def test_rw_only_for_windows_types(self):
        self.assertEqual(tdd.RW_TYPES, {"ntfs", "exfat", "vfat"})

    def test_ext4_read_only_only(self):
        self.rec([disk(children=[part(fstype="ext4", uuid="e-1", label="Linux")])])
        r = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "read-only-type")
        # Read-only on a device set read-only; without its journal only when it was not closed
        # properly (test_incomplete.py).
        self.assertEqual([c[1] for c in self.mounts()], ["-r"])
        self.assertNotIn("noload", self.mounts()[0][5])
        self.assertIn("/dev/sdi1", self.fake.ro_devs)

    def test_apfs_without_tool_says_so(self):
        tdd.shutil.which = lambda n: None
        self.rec([disk(children=[part(fstype="apfs", uuid="ap-1", label="Mac")])])
        r = tdd.STATE["parts"][PID]
        self.assertEqual(r["state"], "unsupported"); self.assertIn("APFS", r["message"])

    def test_apfs_read_only_fuse_shown_read_only(self):
        tdd.shutil.which = lambda n: "/usr/bin/" + n
        self.rec([disk(children=[part(fstype="apfs", uuid="ap-2", label="Mac")])])
        self.rec([disk(children=[part(fstype="apfs", uuid="ap-2", label="Mac")])])
        self.assertTrue(any(c[0] == "fsapfsmount" for c in self.fake.cmds))
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "mounted-ro")
        self.assertFalse(tdd.handle({"op": "allow_changes", "part": PID})["ok"])


class TestRequests(Base):
    def setUp(self):
        super().setUp()
        self.rec([disk(children=[part()])])
        self.target = self.mounts()[0][-1]

    def test_list(self):
        r = tdd.handle({"op": "list"})
        p = r["drives"][0]["parts"][0]
        self.assertEqual(p["state"], "mounted-ro")
        self.assertTrue(p["path"].startswith("/srv/drives/"))
        self.assertTrue(p["can_allow_changes"])
        self.assertEqual(r["drives"][0]["health"]["state"], "good")

    def test_allow_changes_is_fresh_rw_mount_and_back(self):
        r = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertTrue(r["ok"], r)
        self.assertEqual(self.mounts()[-1][5].split(",")[0], "rw")
        self.assertNotIn("/dev/sdi1", self.fake.ro_devs)
        self.assertFalse(any("remount" in ",".join(c) for c in self.fake.cmds))
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "mounted-rw")
        r = tdd.handle({"op": "read_only", "part": "7E57D71E"})
        self.assertTrue(r["ok"])
        self.assertEqual(self.mounts()[-1][5].split(",")[0], "ro")
        self.assertIn("/dev/sdi1", self.fake.ro_devs)

    def test_allow_changes_refused_when_dirty_goes_back_read_only(self):
        self.fake.fail_rw = True
        self.fake.dmesg = "ntfs3(sdi1): Couldn't remount rw because journal is not replayed\n"
        r = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "needs-repair")
        self.assertEqual(tdd.STATE["parts"][PID]["state"], "mounted-ro")
        self.assertIn("/dev/sdi1", self.fake.ro_devs)

    def test_allow_changes_refused_when_windows_hibernated(self):
        os.makedirs(self.target, exist_ok=True)
        open(os.path.join(self.target, "HIBERFIL.SYS"), "wb").write(b"HIBR" + b"\0" * 10)
        r = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "hibernated")
        self.assertEqual(len(self.mounts()), 1)

    def test_allow_changes_refused_when_busy(self):
        self.fake.busy = True
        r = tdd.handle({"op": "allow_changes", "part": PID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "busy")
        self.assertIn(self.target, self.fake.mounted)

    def test_eject_busy_names_the_program(self):
        self.fake.busy = True
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertFalse(r["ok"]); self.assertEqual(r["users"], ["tidydrive"])
        self.assertTrue(self.fake.mounted)

    def test_eject_refused_if_other_use_appeared(self):
        self.devs = [disk(children=[part(mps=[self.target, "/var/lib/vz/backup"])])]
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "in-use-by-server")
        self.assertIn(self.target, self.fake.mounted)

    def test_eject_refused_if_disk_changed(self):
        self.devs = [disk(serial="OTHER", children=[part()])]
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "changed")

    def test_eject_ok_and_never_deletes_non_usb(self):
        self.devs = [disk(children=[part(mps=[self.target])])]
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertTrue(r["ok"]); self.assertTrue(r["safe"])
        self.assertFalse(self.fake.mounted)
        self.assertTrue(any("power-off skipped" in e for e in tdd.STATE["events"]))  # no real /sys here
        self.assertFalse(any(c == ["sync"] for c in self.fake.cmds))                 # no global sync

    def test_unplug_without_eject_cleans_up(self):
        self.rec([])
        self.assertEqual(tdd.STATE["parts"], {})
        self.assertTrue(any(c[:2] == ["umount", "-l"] for c in self.fake.cmds))
        self.assertTrue(any("WITHOUT eject" in e for e in tdd.STATE["events"]))

    def test_eject_refused_if_device_open_by_a_program(self):
        self.fake.dev_busy = True
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertFalse(r["ok"]); self.assertEqual(r["error"], "in-use-by-server")
        self.assertIn(self.target, self.fake.mounted)

    def test_eject_ignores_our_own_apfs_reader(self):
        self.fake.dev_busy = "apfs"
        tdd.exclusive_ok = lambda dev: True
        self.devs = [disk(children=[part(mps=[self.target])])]
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])

    def test_eject_refused_when_fuser_missing(self):
        real = tdd.run
        tdd.run = lambda cmd, timeout=60: (127, "", "no fuser") if cmd[0] == "fuser" else real(cmd, timeout)
        r = tdd.handle({"op": "eject", "disk": DID})
        self.assertFalse(r["ok"])
        tdd.run = real

    def test_adopt_own_mount_after_helper_restart(self):
        tdd.STATE.update(parts={}, disks={}, events=[])        # helper restarted
        self.rec([disk(children=[part(mps=[self.target])])])
        r = tdd.STATE["parts"][PID]
        self.assertEqual((r["state"], r["path"]), ("mounted-ro", self.target))
        self.devs = [disk(children=[part(mps=[self.target])])]
        self.assertTrue(tdd.handle({"op": "eject", "disk": DID})["ok"])

    def test_unknown_op(self):
        self.assertFalse(tdd.handle({"op": "format"})["ok"])

    def test_health(self):
        self.fake.smart = SMART_BAD
        self.assertEqual(tdd.health("/dev/sdz")["state"], "warn")
        self.fake.smart = ""
        self.assertEqual(tdd.health("/dev/sdz")["state"], "unknown")
        self.fake.smart = SMART_OK.replace("test result: PASSED", "test result: FAILED!")
        self.assertEqual(tdd.health("/dev/sdz")["state"], "bad")
        self.fake.smart = SMART_OK                     # header says WHEN_FAILED: must stay good
        self.assertEqual(tdd.health("/dev/sdz")["state"], "good")

    def test_log_lines_cannot_be_faked(self):
        tdd.log("label\nFAKE LINE")
        self.assertNotIn("\n", tdd.STATE["events"][-1])


class TestFuser(unittest.TestCase):
    def test_real_formats(self):
        mount_out = ("                     USER        PID ACCESS COMMAND\n"
                     "/mnt/tidydrive-drives/Test Drive (7E57D71E):\n"
                     "                     root     kernel mount /mnt/tidydrive-drives/Test Drive (7E57D71E)\n"
                     "                     tidydrive   4242 F.... tidydrive\n")
        self.assertEqual(tdd.fuser_names(mount_out) - {"kernel"}, {"tidydrive"})
        dev_out = ("                     USER        PID ACCESS COMMAND\n"
                   "/dev/sdi1:           root       99 F.... fsapfsmount\n"
                   "/dev/sdi:            root       77 F.... qemu-system-x86\n")
        self.assertEqual(tdd.fuser_names(dev_out), {"fsapfsmount", "qemu-system-x86"})


class TestRun(unittest.TestCase):
    def test_missing_program_and_timeout(self):
        real = importlib.util.module_from_spec(spec); spec.loader.exec_module(real)
        self.assertEqual(real.run(["no-such-program-xyz"])[0], 127)
        self.assertEqual(real.run(["sleep", "5"], timeout=0.2)[0], 124)


if __name__ == "__main__":
    unittest.main()
