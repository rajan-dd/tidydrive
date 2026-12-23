"""Planning's part-3 ruling 1 (20 Dec) on the share helper, with fake mount commands and a fake
SMB server on 127.0.0.1 (a plain socket that answers the helper's negotiate with canned bytes):
  * after the one retry, mount error -112 ("host is down") is said as "not reachable";
  * "This computer only offers an old, unsafe kind of Windows file sharing" only when the
    server was SEEN offering only SMB 1 or SMB 2: port 445 answered, and its answer to the
    helper's own negotiate (SMB 2 negotiate offering 2.0.2, 2.1, 3.0, 3.0.2, 3.1.1; then, if the
    server would not speak SMB 2 at all, an SMB 1 negotiate) chose SMB 1 or an SMB 2 dialect.
    A server that does not answer the negotiate (frozen) was not seen: not reachable.
Run from helper/: python3 -I -m unittest discover -s tests"""
import socket
import struct
import threading
import time

from harness import EnvCase

KIDS = {"op": "add_share", "name": "Kids", "host": "192.0.2.10", "share": "Backup 2019",
        "user": "asha", "password": "Made,up=pw 1"}
HOST_DOWN = [32, "mount error(112): Host is down\n"]


def smb2_answer(dialect, status=0):
    hdr = b"\xfeSMB" + struct.pack("<HHIHHIIQIIQ", 64, 0, status, 0, 1, 1, 0, 0, 0, 0, 0) + b"\0" * 16
    body = struct.pack("<HHHH", 65, 1, dialect, 0) + b"\0" * 56
    msg = hdr + body
    return struct.pack(">I", len(msg)) + msg


def smb1_answer():
    hdr = b"\xffSMB" + struct.pack("<BIBH", 0x72, 0, 0x98, 0xC001) + b"\0" * 12 + struct.pack("<HHHH", 0xFFFF, 1, 0, 0)
    msg = hdr + b"\x11" + struct.pack("<H", 0) + b"\0" * 32 + struct.pack("<H", 0)
    return struct.pack(">I", len(msg)) + msg


class FakeSmb:
    """One listening socket on 127.0.0.1. `kind` says how it answers each connection:
    smb2:<dialect>, smb3, smb2-none (SMB 2 status 'not supported'), smb1-only (closes an SMB 2
    negotiate, answers an SMB 1 one), silent (accepts, never answers: a frozen server)."""

    def __init__(self, kind):
        self.kind = kind
        self.got = []
        self.s = socket.socket()
        self.s.bind(("127.0.0.1", 0))
        self.s.listen(8)
        self.port = self.s.getsockname()[1]
        self.stop = threading.Event()
        self.held = []
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        self.s.settimeout(0.2)
        while not self.stop.is_set():
            try:
                c, _ = self.s.accept()
            except OSError:
                continue
            c.settimeout(5)
            try:
                data = c.recv(4096)
            except OSError:
                c.close()
                continue
            self.got.append(data[4:8])
            k = self.kind
            if k == "silent":
                self.held.append(c)
                continue
            if data[4:8] == b"\xfeSMB":
                if k.startswith("smb2:"):
                    c.sendall(smb2_answer(int(k[5:], 16)))
                elif k == "smb3":
                    c.sendall(smb2_answer(0x0311))
                elif k == "smb2-none":
                    c.sendall(smb2_answer(0, status=0xC00000BB))
            elif data[4:8] == b"\xffSMB" and k in ("smb1-only", "smb2-none"):
                c.sendall(smb1_answer())
            c.close()

    def close(self):
        self.stop.set()
        for c in self.held:
            c.close()
        self.s.close()


class Part4Case(EnvCase):
    def setUp(self):
        super().setUp()
        self.env.set_ranges()
        self.m.port_open = lambda ip, port=445: True
        self.m.CONF["share_hostdown_retry"] = 0.2
        self.real_offer = self.m.smb_offer if hasattr(self.m, "smb_offer") else None
        import os
        os.makedirs(self.m.CONF["shares_root"], exist_ok=True)

    def server(self, kind):
        fake = FakeSmb(kind)
        self.addCleanup(fake.close)
        real = self.real_offer
        self.m.smb_offer = lambda ip: real("127.0.0.1", port=fake.port, timeout=1.5)
        return fake


class TestTheNegotiateLook(Part4Case):
    """smb_offer: what the computer offered when asked, and how that was seen."""

    def offer(self, kind):
        fake = FakeSmb(kind)
        self.addCleanup(fake.close)
        return self.m.smb_offer("127.0.0.1", port=fake.port, timeout=1.5), fake

    def test_an_smb2_dialect_is_seen_as_smb2(self):
        for d, words in ((0x0202, "2.0.2"), (0x0210, "2.1")):
            (kind, how), fake = self.offer(f"smb2:{d:04x}")
            self.assertEqual(kind, "smb2")
            self.assertIn(words, how)
            self.assertIn(f"port {fake.port} answered", how)

    def test_an_smb3_dialect_is_seen_as_smb3(self):
        for d in ("0300", "0302", "0311"):
            (kind, how), _ = self.offer(f"smb2:{d}")
            self.assertEqual(kind, "smb3", how)

    def test_a_server_that_speaks_only_smb1_is_seen_as_smb1(self):
        (kind, how), fake = self.offer("smb1-only")
        self.assertEqual(kind, "smb1", how)
        self.assertEqual(fake.got, [b"\xfeSMB", b"\xffSMB"])
        (kind, how), _ = self.offer("smb2-none")
        self.assertEqual(kind, "smb1", how)

    def test_a_frozen_server_is_not_seen(self):
        t0 = time.time()
        (kind, how), fake = self.offer("silent")
        took = time.time() - t0
        self.assertIsNone(kind, how)
        self.assertLess(took, 2.5)
        self.assertEqual(fake.got, [b"\xfeSMB"])       # no second ask after a silent first one

    def test_a_closed_port_is_not_seen(self):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        kind, how = self.m.smb_offer("127.0.0.1", port=port, timeout=1.5)
        self.assertIsNone(kind, how)

    def test_the_negotiate_offers_every_smb2_and_smb3_dialect(self):
        fake = FakeSmb("smb3")
        self.addCleanup(fake.close)
        got = []
        real_conn = socket.create_connection

        class Spy:
            def __init__(self, c):
                self.c = c

            def sendall(self, b):
                got.append(b)
                return self.c.sendall(b)

            def __getattr__(self, n):
                return getattr(self.c, n)
        self.m.socket.create_connection = lambda *a, **k: Spy(real_conn(*a, **k))
        try:
            self.m.smb_offer("127.0.0.1", port=fake.port, timeout=1.5)
        finally:
            self.m.socket.create_connection = real_conn
        msg = got[0][4:]
        self.assertEqual(msg[:4], b"\xfeSMB")
        n = struct.unpack_from("<H", msg, 66)[0]
        dialects = struct.unpack_from(f"<{n}H", msg, 100)
        self.assertEqual(set(dialects), {0x0202, 0x0210, 0x0300, 0x0302, 0x0311})


class TestHostDownAfterTheRetry(Part4Case):
    """-112 twice (the mount and its one retry): the words follow what the negotiate saw."""

    def add(self):
        self.env.control(mount_fail={"//192.0.2.10/Backup 2019": HOST_DOWN})
        ans = self.m.handle(dict(KIDS))
        self.assertEqual(len(self.env.calls("mount")), 2)          # one retry, never a loop
        return ans

    def test_a_frozen_server_is_not_reachable(self):
        self.server("silent")
        ans = self.add()
        self.assertEqual(ans["error"], "not-reachable", ans)
        self.assertNotIn("old, unsafe", ans["message"])
        self.assertIn("isn't answering", ans["message"])

    def test_a_server_that_offers_smb3_is_not_reachable_and_never_called_old(self):
        self.server("smb3")
        ans = self.add()
        self.assertEqual(ans["error"], "not-reachable", ans)

    def test_a_server_seen_offering_only_smb2_is_too_old(self):
        self.server("smb2:0210")
        ans = self.add()
        self.assertEqual(ans["error"], "too-old", ans)
        self.assertIn("old, unsafe", ans["message"])
        self.assertIn("SMB 2 dialect 2.1", self.env.log_text())

    def test_a_server_seen_offering_only_smb1_is_too_old(self):
        self.server("smb1-only")
        ans = self.add()
        self.assertEqual(ans["error"], "too-old", ans)
        self.assertIn("SMB 1", self.env.log_text())

    def test_operation_not_supported_is_too_old_only_when_seen(self):
        self.server("silent")
        self.env.control(mount_fail={"//192.0.2.10/Backup 2019": [32, "mount error(95): Operation not supported\n"]})
        ans = self.m.handle(dict(KIDS))
        self.assertNotEqual(ans["error"], "too-old", ans)
        self.assertNotIn("old, unsafe", ans["message"])
        self.server("smb1-only")
        ans = self.m.handle(dict(KIDS))
        self.assertEqual(ans["error"], "too-old", ans)



NOT_SUPPORTED = "mount error(95): Operation not supported\n"


class TestNotSupportedNotSeen(Part4Case):
    """Ruling CA.2: mount error 95 from a computer that was NOT seen offering only SMB 1 or 2.
    (a) Its state is one the background never retries with the saved password; (b) its words
    say it plainly first, the kernel's text after, and never the user, password or address."""

    def share_state(self, name="Kids"):
        for s in self.m.handle({"op": "list"})["shares"]:
            if s["name"] == name:
                return s["state"]
        return None

    def test_a_not_seen_95_is_never_retried_in_the_background(self):
        for kind in ("smb3", "silent"):
            with self.subTest(kind=kind):
                self.server(kind)
                self.env.control(mount_fail={})
                self.addCleanup(self.m.handle, {"op": "remove_share", "name": "Kids"})
                self.m.handle({"op": "remove_share", "name": "Kids"})   # a subtest before may have failed
                self.env.clear_calls()
                ans = self.m.handle(dict(KIDS))
                self.assertTrue(ans["ok"], ans)
                self.assertEqual(self.share_state(), "connected")
                with open(self.env.mountinfo, "w"):
                    pass                                       # it went away
                self.env.control(mount_fail={"//192.0.2.10/Backup 2019": [32, NOT_SUPPORTED]})
                self.m.share_tick(now=time.time() + 31)         # the one background try
                state = self.share_state()
                self.assertNotEqual(state, "too-old")
                self.assertIn(state, self.m.NO_RETRY)
                n = len(self.env.calls("mount"))
                for later in (62, 999, 9999):
                    self.m.share_tick(now=time.time() + later)
                self.assertEqual(len(self.env.calls("mount")), n, "retried with the saved password")

    def test_a_not_seen_95_says_so_plainly_first_and_the_kernel_text_after(self):
        for kind in ("smb3", "silent"):
            with self.subTest(kind=kind):
                self.server(kind)
                self.env.control(mount_fail={"//192.0.2.10/Backup 2019": [
                    32, "mount error(95): Operation not supported asha Made,up=pw 1 192.0.2.10\n"
                        "Refer to the mount.cifs(8) manual page (e.g. man mount.cifs)\n"]})
                ans = self.m.handle(dict(KIDS))
                self.assertFalse(ans["ok"], ans)
                self.assertNotEqual(ans["error"], "too-old")
                msg = ans["message"]
                self.assertTrue(msg.startswith(
                    "Could not connect to Kids: it refused the kind of connection TidyDrive uses. "
                    "Check that file sharing is on and SMB 3 is allowed, then try again. (mount error 95"),
                    msg)
                self.assertTrue(msg.endswith(")"), msg)
                self.assertIn("Operation not supported", msg)
                self.assertNotIn("old, unsafe", msg)
                for private in ("asha", "Made,up=pw 1", "192.0.2.10", "Backup 2019"):
                    self.assertNotIn(private, msg)


if __name__ == "__main__":
    import unittest
    unittest.main()
