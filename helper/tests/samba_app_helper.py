"""The share helper for the real-Samba app tests (tests/shares_real.rs), run as root by
tests/real_samba.sh. It loads the helper's own code with temporary folders and serves its
socket; only the share side runs: the USB part (reconcile, lsblk, mounting drives) is never
started, so no drive of this machine is ever looked at.

    python3 -I samba_app_helper.py <folder> <uid> <gid>

<folder>/shares   the shares folder (mounts are made here; read by uid through uid=, dir_mode)
<folder>/etc      ranges.json (127.0.0.0/24 only), shares.json, creds/ (root only)
<folder>/ctl/drives.sock   the socket, for uid's group
It runs until its stdin closes. Every mount it made is closed by real_samba.sh's clean-up."""
import json
import os
import socket
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from harness import NEW, load  # noqa: E402


def main():
    top, uid, gid = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    m = load(NEW)
    m.CONF.update({
        "root": os.path.join(top, "no-drives"),
        "ct_root": os.path.join(top, "no-drives"),
        "socket": os.path.join(top, "ctl", "drives.sock"),
        "uid": uid, "gid": gid,
        "log": os.path.join(top, "helper.log"),
        "shares_root": os.path.join(top, "shares"),
        "shares_ct_root": os.path.join(top, "shares"),
        "shares_etc": os.path.join(top, "etc"),
        "shares_owner": 0,
        "share_allow_loopback": True,        # the made-up server is on 127.0.0.1
    })
    os.makedirs(m.CONF["root"], mode=0o755, exist_ok=True)
    os.makedirs(m.CONF["shares_root"], mode=0o755, exist_ok=True)
    os.chmod(m.CONF["shares_root"], 0o755)
    etc = m.CONF["shares_etc"]
    os.makedirs(etc, mode=0o700, exist_ok=True)
    os.chmod(etc, 0o700)
    ranges = os.path.join(etc, "ranges.json")
    with open(ranges, "w") as f:
        json.dump({"allowed": ["127.0.0.0/24"]}, f)
    os.chmod(ranges, 0o644)
    m.start_shares()
    threading.Thread(target=m.serve, daemon=True).start()
    for _ in range(100):
        try:                            # a connection, not the file: it is there before listen()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as c:
                c.connect(m.CONF["socket"])
            break
        except (FileNotFoundError, ConnectionRefusedError):
            time.sleep(0.1)
    print("share helper serving " + m.CONF["socket"], flush=True)
    sys.stdin.read()                    # real_samba.sh closes it at its end
    print("share helper: stdin closed, ending", flush=True)
    os._exit(0)


if __name__ == "__main__":
    main()
