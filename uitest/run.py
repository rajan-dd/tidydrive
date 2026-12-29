#!/usr/bin/env python3
"""The random page test: presses TidyDrive's pages at random and checks rules after each press.

    python3 uitest/run.py [--seconds 300] [--binary target/release/tidydrive] [--only laptop]

It starts its OWN servers on 127.0.0.1 with made-up files in a temporary folder, and takes no
address: random presses move and delete files, so it must never meet a real server.
Exit 0: no rule broken. 1: a rule broken, a file lost or a server fault. 2: it could not run.
"""
import argparse, collections, hashlib, json, os, random, shutil, signal, socket, subprocess, sys, tempfile, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
PASSWORD = "correct horse battery"
WINDOWS = {"laptop": (1280, 800, True), "phone": (390, 844, True), "wide": (1600, 900, False), "tablet": (820, 1180, False)}


def cannot(why):
    print(f"random page test: NOT RUN ({why})")
    sys.exit(2)


def plant(root):
    """A small family archive: copies, only copies, awkward names, an empty folder."""
    r, files = random.Random(7), {}
    for year in (2018, 2019, 2020):
        for i in range(6):
            files[f"Photos/{year}/IMG_{i:04}.jpg"] = r.randbytes(3000 + i)
    for name in ("Tax 2019.pdf", "House plan.pdf", "Letter & notes.txt", "résumé é.txt", "a%20b #1?.txt"):
        files["Documents/" + name] = r.randbytes(900)
    for i in range(4):
        files[f"Kids/Asha/drawing {i}.png"] = r.randbytes(700 + i)
    files["Documents/only copy.txt"] = b"the only one\n"
    files["To the bin/old list.txt"] = b"an old list\n"
    out = dict(files)
    for path, body in files.items():
        if "only copy" not in path and "bin" not in path and r.random() < 0.8:
            out["Backup 2019/" + path] = body
        if path.startswith("Photos/2020"):
            out["Old PC/" + path.replace("IMG_", "copy of IMG_")] = body
    out["Backup 2019/Documents/changed.txt"], out["Documents/changed.txt"] = b"x" * 50, b"y" * 50
    for path, body in out.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_bytes(body)
    (root / "Empty folder").mkdir()


def contents(root):
    """Every file content below root, the Safe Bin's too."""
    found = collections.defaultdict(list)
    for folder, _, names in os.walk(root):
        for name in names:
            p = Path(folder, name)
            # The Safe Bin's own lists change with each action; the files in it must not.
            if p.is_file() and not p.is_symlink() and not name.endswith(".jsonl"):
                found[hashlib.sha256(p.read_bytes()).hexdigest()].append(str(p.relative_to(root)))
    return found


class Server:
    def __init__(self, binary, folder):
        self.folder = folder
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.root = folder / "archive"
        self.root.mkdir(parents=True)
        plant(self.root)
        config = folder / "config.toml"
        config.write_text(
            f"bind=['127.0.0.1:{self.port}']\ndata_dir='{folder}/data'\n[root]\nname='Archive'\npath='{self.root}'\n"
            "require_read_only=false\n[rates]\noffice_mb_per_s=1000000\nother_mb_per_s=1000000\nstats_per_s=10000000\n"
            "[pause]\nstart='04:00'\nend='04:00'\n[scan]\nfresh_minutes=0\n[safety]\nsnapshots='off'\n[login]\nidle_minutes=600\n"
        )
        config.chmod(0o600)
        subprocess.run([binary, "set-password", "--config", config], input=f"{PASSWORD}\n{PASSWORD}\n", text=True, check=True, stdout=subprocess.DEVNULL)
        self.log = open(folder / "server.log", "w")
        self.child = subprocess.Popen([binary, "serve", "--config", config], stdout=self.log, stderr=self.log)
        self.cookie = ""
        for _ in range(100):
            try:
                self.ask("/api/login", {"name": "", "password": PASSWORD})
                break
            except OSError:
                time.sleep(0.1)
        if not self.cookie:
            raise RuntimeError(f"the server did not start: {folder}/server.log")

    def ask(self, path, body=None):
        host = f"127.0.0.1:{self.port}"
        head = {"Origin": f"http://{host}", "X-TidyDrive": "1", "Content-Type": "application/json", "Cookie": self.cookie}
        req = urllib.request.Request(f"http://{host}{path}", None if body is None else json.dumps(body).encode(), head)
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=20) as r:
            for part in r.headers.get_all("set-cookie") or []:
                self.cookie = part.split(";")[0]
            return json.loads(r.read() or b"{}")

    def scan(self):
        self.ask("/api/scan/start", {})
        for _ in range(150):
            time.sleep(0.2)
            if self.ask("/api/progress")["state"] == "done":
                return
        raise RuntimeError("the first scan did not end")

    def prepare(self):
        """Not an empty start: one folder in the Safe Bin, and an undone line in History."""
        self.scan()
        rel = lambda p: {"place": "archive", "rel": p.encode().hex()}
        plan = self.ask("/api/cleanup/plan", {"ask": {"kind": "things", "things": [rel("To the bin")]}, "days": 30})
        self.ask("/api/cleanup/run", {"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"})
        plan = self.ask("/api/files/plan", {"action": "rename", "things": [rel("Old PC")], "name": "Older PC".encode().hex()})
        ran = self.ask("/api/files/run", {"id": plan["id"], "confirm": plan["button"]})
        self.ask("/api/files/undo", {"seq": ran["seq"]})
        if self.ask("/api/safety-line")["items"] < 1:
            raise RuntimeError("nothing is in the Safe Bin after the preparation")

    def stop(self):
        self.child.terminate()
        try:
            self.child.wait(10)
        except subprocess.TimeoutExpired:
            self.child.kill()
        self.log.close()


def broken(bombadil, trace):
    """The rules a run broke: name -> (first step, page, press), and the number of steps."""
    out, steps = {}, 0
    text = subprocess.run([bombadil, "trace", trace, "--json"], capture_output=True, text=True).stdout
    for line in text.splitlines():
        state = json.loads(line)
        if "metadata" not in state:
            continue
        steps += 1
        meta = state["metadata"]
        for v in meta.get("violations") or []:
            out.setdefault(v["name"], (state["index"], meta["state"]["url"].split("/", 3)[-1], json.dumps(meta["action"], ensure_ascii=False)[:200]))
    return out, steps


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--seconds", type=int, default=300, help="how long each window is pressed (all run side by side)")
    ap.add_argument("--binary", default=str(HERE.parent / "target/release/tidydrive"))
    ap.add_argument("--only", choices=WINDOWS, action="append", help="only this window (can be repeated)")
    args = ap.parse_args()
    bombadil = HERE / "node_modules/.bin/bombadil"
    if not bombadil.exists():
        cannot("run once: npm ci --ignore-scripts, in uitest/")
    if not Path(args.binary).exists():
        cannot(f"no program at {args.binary}")
    chrome = os.environ.get("CHROME") or next(filter(None, map(shutil.which, ("google-chrome-stable", "google-chrome", "chromium", "chromium-browser"))), None)
    if not chrome:
        cannot("no Chrome or Chromium; name one in CHROME")
    # Below target/, not in /tmp: a Chromium from snap cannot see /tmp, only the home folder.
    keep = HERE.parent / "target/uitest"
    shutil.rmtree(keep, ignore_errors=True)
    keep.mkdir(parents=True)
    work = Path(tempfile.mkdtemp(prefix="work-", dir=keep))
    names = args.only or list(WINDOWS)
    servers, runs, bad, total = {}, {}, 0, 0
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(2))
    try:
        for name in names:
            s = servers[name] = Server(args.binary, work / name)
            s.prepare()
            s.before = contents(s.root)
        for name in names:
            w, h, swarm = WINDOWS[name]
            s = servers[name]
            (keep / name).mkdir()
            cmd = [bombadil, "browser", "fuzz", "--headless", "--width", str(w), "--height", str(h), "--time-limit-fuzz", f"{args.seconds}s", "--time-limit-run", "20s", "--cookie", s.cookie, "--output-path", keep / name / "run.bin"]
            cmd += ["--swarm"] if swarm else []
            cmd += ["--no-sandbox"] if os.geteuid() == 0 else []
            out = open(keep / name / "out.txt", "w")
            runs[name] = subprocess.Popen([*map(str, cmd), f"http://127.0.0.1:{s.port}/", "spec.ts"], cwd=HERE, stdout=out, stderr=out, env={**os.environ, "CHROME": chrome}, start_new_session=True)
        print(f"pressing at random for {args.seconds} s in {len(names)} windows: {', '.join(names)}", flush=True)
        end = time.time() + args.seconds + 60
        for name in names:
            try:
                runs[name].wait(max(1, end - time.time()))
            except subprocess.TimeoutExpired:
                print(f"PROBLEM: {name}: the test did not end by itself")
                bad += 1
        for name in names:
            s, seen, steps = servers[name], {}, 0
            for trace in sorted((keep / name).glob("run-*.bin")):
                found, n = broken(str(bombadil), str(trace))
                steps += n
                for rule, where in found.items():
                    seen.setdefault(rule, (trace, *where))
            total += steps
            alive = s.child.poll() is None
            s.stop()
            after = contents(s.root)
            lost = [v[0] for k, v in s.before.items() if k not in after]
            faults = [l for l in open(s.folder / "server.log") if '"level":"ERROR"' in l or "panicked" in l]
            # Presses that never reached the pages prove nothing.
            thin = steps < args.seconds
            print(f"{name}: {steps} steps, {len(seen)} rules broken, {len(lost)} files lost")
            for rule, (trace, at, page, press) in seen.items():
                print(f"  PROBLEM: {rule} at step {at} of {trace.relative_to(HERE.parent)}, page /{page}\n    after {press}")
            for p in lost:
                print(f"  PROBLEM: the content of {p} is nowhere any more")
            for l in faults[:5]:
                print(f"  PROBLEM: server: {l.strip()[:300]}")
            if not alive:
                print("  PROBLEM: the server stopped by itself")
            if thin:
                print(f"  PROBLEM: too few steps to mean anything; see {keep / name / 'out.txt'}")
            if faults or lost or not alive:
                shutil.copy(s.folder / "server.log", keep / name)
            bad += len(seen) + len(lost) + len(faults) + (not alive) + thin
    except (RuntimeError, OSError, subprocess.CalledProcessError) as e:
        cannot(e)
    finally:
        for r in runs.values():
            if r.poll() is None:
                os.killpg(r.pid, signal.SIGKILL)
        for s in servers.values():
            if s.child.poll() is None:
                s.stop()
        shutil.rmtree(work, ignore_errors=True)
    if bad:
        print(f"random page test: {bad} PROBLEMS. Look at one: uitest/node_modules/.bin/bombadil browser inspect FILE")
        sys.exit(1)
    shutil.rmtree(keep, ignore_errors=True)
    print(f"random page test: ok ({total} steps)")


if __name__ == "__main__":
    main()
