"""Test harness: loads a copy of the helper with every system path moved into a
temporary folder and every system command replaced by tests/fakecmd.py.

Runs as an ordinary user. Nothing is mounted, nothing outside the temporary folder
is written. The helper reads /proc/self/mountinfo through the module's `open`, which
the harness points at the fake mountinfo file.
"""
import builtins
import importlib.util
import itertools
import json
import os
import shutil
import stat
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
NEW = os.path.join(REPO, "helper", "tidydrive-drives.py")
BASE = os.path.join(REPO, "helper-base", "tidydrive-drives.py")
FAKE = os.path.join(HERE, "fakecmd.py")
COMMANDS = ("mount", "umount", "sync", "fuser", "blockdev", "lsblk", "smartctl", "dmesg", "dmsetup")
_count = itertools.count()

# Made-up test data (handover file 13): people Sam, Asha; folders Photos, Backup 2019,
# Spare; drive labels Cam, Test Drive; id 7E57D71E; hosts 127.0.0.1 / 192.0.2.x only.
PASSWORD = "Test,pw=only;1"          # has a comma and '=' on purpose


def load(path):
    name = f"td_helper_{next(_count)}"
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class Env:
    """One temporary world: folders, fake commands, a loaded helper module."""

    def __init__(self, path=NEW, top=None):
        self.top = top or os.path.realpath(tempfile.mkdtemp(prefix="td-s6e-"))
        self.state = os.path.join(self.top, "fake")
        self.bin = os.path.join(self.top, "bin")
        for d in (self.state, self.bin):
            os.makedirs(d, exist_ok=True)
        for c in COMMANDS:
            p = os.path.join(self.bin, c)
            with open(p, "w") as f:
                f.write(f'#!/bin/sh\nexec "{sys.executable}" "{FAKE}" "{self.state}" {c} "$@"\n')
            os.chmod(p, 0o755)
        self.mountinfo = os.path.join(self.state, "mountinfo")
        open(self.mountinfo, "a").close()
        self.old_path = os.environ["PATH"]
        os.environ["PATH"] = self.bin + os.pathsep + self.old_path
        first = next(d for d in os.environ["PATH"].split(os.pathsep)
                     if os.access(os.path.join(d, "mount"), os.X_OK))
        assert first == self.bin, "fake mount must be first on PATH"
        self.mod = self.load(path)

    def load(self, path=NEW):
        m = load(path)
        t = self.top
        m.CONF.update({
            "root": os.path.join(t, "mnt", "tidydrive-drives"),
            "ct_root": "/srv/drives",
            "socket": os.path.join(t, "ctl", "drives.sock"),
            "uid": os.getuid(), "gid": os.getgid(),
            "poll": 0.1,
            "log": os.path.join(t, "helper.log"),
            "fstab": os.path.join(t, "fstab"),
            "mount_unit_dirs": [],
            "shares_root": os.path.join(t, "mnt", "tidydrive-shares"),
            "shares_ct_root": "/srv/shares",
            "shares_etc": os.path.join(t, "etc", "tidydrive-shares"),
            "shares_owner": os.getuid(),
            "share_retry": 30.0,
            "share_mount_timeout": 10,
            # the tests mount 127.0.0.1 (real Samba) and allow 127.0.0.0/24
            "share_allow_loopback": True,
        })
        os.makedirs(os.path.join(t, "mnt"), exist_ok=True)
        os.makedirs(os.path.join(t, "etc"), exist_ok=True)
        if not os.path.exists(m.CONF["fstab"]):
            with open(m.CONF["fstab"], "w") as f:
                f.write("# test fstab\n")
        mi = self.mountinfo

        def fake_open(p, *a, **k):
            return builtins.open(mi if p == "/proc/self/mountinfo" else p, *a, **k)
        m.open = fake_open
        m.print = lambda *a, **k: None
        m.pve_ready = lambda: True
        return m

    # ---- steering the fakes
    def control(self, **kw):
        p = os.path.join(self.state, "control.json")
        c = {}
        if os.path.exists(p):
            with open(p) as f:
                c = json.load(f)
        c.update(kw)
        with open(p, "w") as f:
            json.dump(c, f)

    def calls(self, cmd=None):
        p = os.path.join(self.state, "calls.jsonl")
        if not os.path.exists(p):
            return []
        with open(p) as f:
            out = [json.loads(l) for l in f]
        return [c for c in out if cmd is None or c["cmd"] == cmd]

    def clear_calls(self):
        p = os.path.join(self.state, "calls.jsonl")
        if os.path.exists(p):
            os.unlink(p)

    def mounts(self):
        with open(self.mountinfo) as f:
            return [l for l in f.read().splitlines() if l]

    def set_ranges(self, allowed=("192.0.2.0/24", "127.0.0.0/24"), mode=0o644):
        etc = self.mod.CONF["shares_etc"]
        if not os.path.isdir(etc):
            os.mkdir(etc, 0o700)
            os.chmod(etc, 0o700)
        p = os.path.join(etc, "ranges.json")
        with open(p, "w") as f:
            json.dump({"allowed": list(allowed)}, f)
        os.chmod(p, mode)
        return p

    def log_text(self):
        try:
            with open(self.mod.CONF["log"]) as f:
                return f.read()
        except FileNotFoundError:
            return ""

    def close(self):
        os.environ["PATH"] = self.old_path
        shutil.rmtree(self.top, ignore_errors=True)


def all_files(top):
    for d, dirs, files in os.walk(top):
        for n in files:
            yield os.path.join(d, n)


def mode_of(p):
    return stat.S_IMODE(os.lstat(p).st_mode)


class EnvCase(unittest.TestCase):
    helper = NEW

    def setUp(self):
        self.env = Env(self.helper)
        self.m = self.env.mod
        self.addCleanup(self.env.close)
