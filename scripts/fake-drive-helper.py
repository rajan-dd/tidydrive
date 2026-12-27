#!/usr/bin/env python3
"""A stand-in for the host's drive helper, for the loop-image tests only (T8).

It answers the program's questions on a unix socket the way the real helper does, from a
JSON file the test writes (the parts, each with the loop image behind it), and really mounts
and unmounts those images with sudo -n: Allow changes and Read-only make a fresh mount, as
the real helper does; Eject unmounts. It never touches anything but the images and mount
folders the state file names, all under the test's own temporary folder.

usage: fake-drive-helper.py SOCKET STATE_JSON
"""
import json
import os
import socket
import subprocess
import sys

sock_path, state_path = sys.argv[1], sys.argv[2]


def load():
    with open(state_path) as f:
        return json.load(f)


def save(state):
    tmp = state_path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(state, f)
    os.replace(tmp, state_path)


def mount(part, rw):
    subprocess.run(["sudo", "-n", "umount", part["path"]], capture_output=True)
    opts = ("rw" if rw else "ro") + ("," + part["opts"] if part.get("opts") else "")
    if part["fstype"] == "ext4" and not rw:
        opts += ",noload"
    r = subprocess.run(
        ["sudo", "-n", "mount", "-t", part["mount_type"], "-o", opts, part["image"], part["path"]],
        capture_output=True,
        text=True,
    )
    return r.returncode == 0, r.stderr.strip()


def answer(req):
    state = load()
    op = req.get("op")
    if op == "list":
        drives = []
        for d in state["drives"]:
            parts = []
            for p in d["parts"]:
                parts.append({k: p[k] for k in (
                    "id", "uuid", "label", "fstype", "size", "free", "used", "state", "message",
                    "path", "can_allow_changes", "incomplete",
                    "format", "inside", "unlock", "partuuid", "set", "unused", "hides", "time_offset_min") if k in p})
            drives.append({**{k: d[k] for k in ("id", "model", "vendor", "size", "health", "can_eject")},
                           "parts": parts})
        return {"ok": True, "drives": drives}
    if op in ("allow_changes", "read_only"):
        for d in state["drives"]:
            for p in d["parts"]:
                if p["id"] == req.get("part"):
                    ok, err = mount(p, op == "allow_changes")
                    if not ok:
                        return {"ok": False, "error": "mount", "message": "The drive could not be mounted: " + err}
                    p["state"] = "mounted-rw" if op == "allow_changes" else "mounted-ro"
                    p["can_allow_changes"] = p["state"] == "mounted-ro"
                    save(state)
                    return {"ok": True}
        return {"ok": False, "error": "unknown", "message": "No such part."}
    if op == "unlock":
        # A part of the state file with "opens_with" (the password) and "holds" (the parts inside).
        for d in state["drives"]:
            for i, p in enumerate(d["parts"]):
                if p["id"] == req.get("part") and p["state"] == "needs-password":
                    if req.get("secret") != p["opens_with"]:
                        return {"ok": False, "error": "wrong-password",
                                "message": "That is not the right password. Nothing was changed."}
                    p.update(state="volumes", unlock=[])
                    d["parts"][i + 1:i + 1] = p.pop("holds", [])
                    save(state)
                    return {"ok": True}
        return {"ok": False, "error": "not-locked", "message": "This drive isn't waiting for a password."}
    if op == "eject":
        for d in state["drives"]:
            if d["id"] == req.get("disk"):
                for p in (p for p in d["parts"] if p.get("path")):
                    subprocess.run(["sudo", "-n", "umount", p["path"]], capture_output=True)
                state["drives"].remove(d)
                save(state)
                return {"ok": True}
        return {"ok": False, "error": "unknown", "message": "No such drive."}
    return {"ok": False, "error": "unknown", "message": "No such thing."}


def main():
    try:
        os.unlink(sock_path)
    except FileNotFoundError:
        pass
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(sock_path)
    s.listen(8)
    while True:
        conn, _ = s.accept()
        with conn:
            data = b""
            try:
                while not data.endswith(b"\n"):
                    chunk = conn.recv(65536)
                    if not chunk:
                        break
                    data += chunk
            except OSError:
                continue
            try:
                out = answer(json.loads(data.decode() or "{}"))
            except Exception as e:  # a test helper: say it, never die
                out = {"ok": False, "error": "helper", "message": str(e)}
            try:
                conn.sendall((json.dumps(out) + "\n").encode())
            except OSError as e:
                # The program was stopped, or gave up at its time limit (a slow mount): said, and
                # the next one is served, as the host's helper does.
                print(f"a client left before its answer: {e}", file=sys.stderr, flush=True)


if __name__ == "__main__":
    main()
