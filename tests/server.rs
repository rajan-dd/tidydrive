//! The real program: resuming after kill -9, who may connect, login, pages and export.

mod common;

use common::*;
use rusqlite::Connection;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::{auth, db, scan};

const PASSWORD: &str = "correct horse battery";

struct Server {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A config file on disk, with its own data folder.
fn config_file(place: &Place, data: &str, port: u16, top: &str, extra: &str) -> (PathBuf, Config) {
    let text = place
        .config_text(extra)
        .replace("/data'", &format!("/{data}'"));
    let text = format!("bind=['127.0.0.1:{port}']\n{top}\n{text}");
    let path = place.dir.path().join(format!("{data}.toml"));
    std::fs::write(&path, &text).unwrap();
    let config = Config::load(&path).unwrap();
    config.prepare_data_dir().unwrap();
    let conn = db::create(&config.db_path()).unwrap();
    if !auth::has_password(&conn).unwrap() {
        auth::set_password(&conn, PASSWORD).unwrap();
    }
    (path, config)
}

fn launch(config: &PathBuf, port: u16, env: &[(&str, String)]) -> Server {
    let log = config.with_extension("log");
    let file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tidydrive"));
    command
        .args(["serve", "--config"])
        .arg(config)
        .stdout(Stdio::null())
        .stderr(file);
    for (k, v) in env {
        command.env(k, v);
    }
    Server {
        child: command.spawn().unwrap(),
        port,
        log,
    }
}

fn serve(place: &Place, data: &str, top: &str, extra: &str) -> (Server, Config) {
    let port = free_port();
    let (path, config) = config_file(place, data, port, top, extra);
    let server = launch(&path, port, &[]);
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            Instant::now() < end,
            "{}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    (server, config)
}

struct Reply {
    code: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (n, v) = l.split_once(": ")?;
            n.eq_ignore_ascii_case(name).then_some(v)
        })
    }
}

impl Server {
    fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut text = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        for (k, v) in headers {
            text.push_str(&format!("{k}: {v}\r\n"));
        }
        if method == "POST" {
            text.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        text.push_str("\r\n");
        text.push_str(body);
        s.write_all(text.as_bytes()).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let cut = all
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("an HTTP answer");
        let head = String::from_utf8_lossy(&all[..cut]).into_owned();
        let code = head.split(' ').nth(1).unwrap().parse().unwrap();
        Reply {
            code,
            head,
            body: all[cut + 4..].to_vec(),
        }
    }
    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
    fn get(&self, path: &str, cookie: &str) -> Reply {
        self.raw(
            "GET",
            path,
            &[("Host", &self.host()), ("Cookie", cookie)],
            "",
        )
    }
    fn post(&self, path: &str, cookie: &str, body: &str) -> Reply {
        let host = self.host();
        let origin = format!("http://{host}");
        self.raw(
            "POST",
            path,
            &[
                ("Host", &host),
                ("Origin", &origin),
                ("X-TidyDrive", "1"),
                ("Cookie", cookie),
            ],
            body,
        )
    }
    fn login(&self) -> String {
        let reply = self.post(
            "/api/login",
            "",
            &format!("{{\"password\":\"{PASSWORD}\"}}"),
        );
        assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
        let set = reply.header("set-cookie").unwrap();
        assert!(
            set.contains("HttpOnly") && set.contains("SameSite=Strict"),
            "{set}"
        );
        set.split(';').next().unwrap().to_string()
    }
    fn wait_for(&self, cookie: &str, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let value = self.get(path, cookie).json();
            if done(&value) {
                return value;
            }
            assert!(Instant::now() < end, "waited too long: {value}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    fn scan(&self, cookie: &str) {
        assert_eq!(self.post("/api/scan/start", cookie, "{}").code, 200);
        self.wait_for(cookie, "/api/progress", |p| p["state"] == "done");
    }
}

fn state(config: &Config, run: i64) -> (String, String) {
    let conn = db::open(&config.db_path()).unwrap();
    conn.query_row("SELECT state,phase FROM runs WHERE id=?1", [run], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .unwrap()
}

#[test]
fn kill_9_anywhere_gives_the_same_result() {
    let place = Place::new();
    plant(&place);
    // Enough small copies to make every step long.
    for i in 0..300u64 {
        place.put(&format!("many/{}/f{i}", i % 20), &noise(100 + i % 90, 3000));
    }
    let whole = picture(&place.scan(&place.config("")));
    let small = "batch_rows=7\nbatch_seconds=0.02\n";
    let mut dice = blake3::Hasher::new().update(b"kill").finalize_xof();
    let mut roll = |n: u64| {
        let mut b = [0u8; 8];
        dice.fill(&mut b);
        u64::from_le_bytes(b) % n
    };
    let mut cut_in = std::collections::BTreeMap::<String, u32>::new();

    for round in 0..6 {
        let port = free_port();
        let (path, config) = config_file(&place, &format!("kill{round}"), port, "", small);
        // Slow enough for a kill to land anywhere, fast enough to finish a file between two.
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("=1000000\n", "=200\n")
            .replace("=10000000\n", "=1500\n");
        std::fs::write(&path, text).unwrap();
        let conn = db::open(&config.db_path()).unwrap();
        let run = scan::begin(&conn, &config).unwrap();
        drop(conn);
        let mut cuts = 0;
        while state(&config, run).0 == "running" {
            cuts += 1;
            assert!(cuts < 400, "the scan does not get on");
            // Even rounds end inside the program at a chosen commit; odd rounds by kill -9.
            let env = if round % 2 == 0 {
                vec![(
                    "TIDYDRIVE_TEST_ABORT_AFTER_BATCHES",
                    (2 + roll(12)).to_string(),
                )]
            } else {
                vec![]
            };
            let mut server = launch(&path, port, &env);
            let until = Instant::now()
                + Duration::from_millis(if round % 2 == 0 {
                    60_000
                } else {
                    30 + roll(700)
                });
            while Instant::now() < until
                && server.child.try_wait().unwrap().is_none()
                && state(&config, run).0 == "running"
            {
                std::thread::sleep(Duration::from_millis(3));
            }
            server.child.kill().ok(); // SIGKILL
            server.child.wait().unwrap();
            let (now, phase) = state(&config, run);
            if now == "running" {
                *cut_in.entry(phase).or_default() += 1;
            }
            assert_ne!(
                now,
                "failed",
                "{}",
                std::fs::read_to_string(&server.log).unwrap()
            );
        }
        assert!(cuts > 2, "round {round} was never cut");
        let conn = Connection::open(config.db_path()).unwrap();
        assert_eq!(picture(&conn), whole, "round {round} after {cuts} cuts");
    }
    println!("cuts per step: {cut_in:?}");
    for phase in ["walk", "partial", "full", "folders"] {
        assert!(
            cut_in.contains_key(phase),
            "never cut in {phase}: {cut_in:?}"
        );
    }
}

#[test]
fn a_stop_by_the_system_goes_on_later_too() {
    let place = Place::new();
    for n in ["a", "b", "c"] {
        place.put(n, &noise(1, 6_000_000));
    }
    let slow = "";
    let port = free_port();
    let (path, config) = config_file(&place, "stop", port, "", slow);
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("=1000000\n", "=4\n");
    std::fs::write(&path, text).unwrap();
    let run = scan::begin(&db::open(&config.db_path()).unwrap(), &config).unwrap();
    let mut server = launch(&path, port, &[]);
    while state(&config, run).1 != "full" {
        std::thread::sleep(Duration::from_millis(20));
    }
    let start = Instant::now();
    Command::new("kill")
        .arg(server.child.id().to_string())
        .status()
        .unwrap();
    assert!(server.child.wait().unwrap().success());
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(state(&config, run), ("running".into(), "full".into()));
    let (path, _) = config_file(&place, "stop", port, "", slow);
    let _server = launch(&path, port, &[]);
    let end = Instant::now() + Duration::from_secs(20);
    while state(&config, run).0 != "done" {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn only_health_and_login_are_open() {
    let place = Place::new();
    place.put("a", b"x");
    let (server, _) = serve(&place, "open", "", "");
    assert_eq!(server.get("/health", "").body, b"ok");
    for open in ["/login", "/login.js", "/login.css"] {
        assert_eq!(server.get(open, "").code, 200, "{open}");
    }
    for closed in [
        "/api/progress",
        "/api/home",
        "/api/findings",
        "/api/finding/1",
        "/api/spotcheck",
        "/api/advanced/runs",
        "/api/advanced/skipped",
        "/api/advanced/hashes/1",
        "/api/exports",
        "/api/exports/1/csv",
        "/api/exports/1/json",
        "/api/nothing",
    ] {
        assert_eq!(server.get(closed, "").code, 401, "{closed}");
        assert_eq!(server.get(closed, "tidydrive=00").code, 401, "{closed}");
    }
    for closed in [
        "/api/scan/start",
        "/api/pause",
        "/api/resume",
        "/api/exports/new",
        "/api/spotcheck/new",
        "/api/spotcheck/1/mark",
        "/api/logout",
    ] {
        assert_eq!(server.post(closed, "", "{}").code, 401, "{closed}");
    }
    for page in ["/", "/index.html", "/findings", "/assets/x.js"] {
        let reply = server.get(page, "");
        assert_eq!(
            (reply.code, reply.header("location")),
            (303, Some("/login")),
            "{page}"
        );
    }
}

#[test]
fn safety_headers_and_forged_requests() {
    let place = Place::new();
    place.put("a", b"x");
    let (server, _) = serve(&place, "forge", "", "");
    let cookie = server.login();
    for path in ["/", "/login", "/api/home", "/api/progress", "/health"] {
        let reply = server.get(path, &cookie);
        assert_eq!(reply.code, 200, "{path}");
        let csp = reply.header("content-security-policy").unwrap();
        assert!(csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"));
        assert!(!csp.contains("unsafe"));
        assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
        assert!(reply.header("access-control-allow-origin").is_none());
        if path.starts_with("/api") {
            assert_eq!(reply.header("cache-control"), Some("no-store"));
        }
    }
    // The built pages have no inline script, which the rules would refuse.
    let page = String::from_utf8(server.get("/", &cookie).body).unwrap();
    assert!(
        !page.contains("<script>") && !page.contains("javascript:") && !page.contains("<style")
    );

    let host = server.host();
    let own = format!("http://{host}");
    let post = |headers: &[(&str, &str)]| server.raw("POST", "/api/pause", headers, "{}").code;
    let (h, c, x) = (
        ("Host", host.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-TidyDrive", "1"),
    );
    assert_eq!(post(&[h, c, x, ("Origin", &own)]), 200);
    assert_eq!(post(&[h, c, x]), 403, "no origin");
    assert_eq!(post(&[h, c, ("Origin", &own)]), 403, "no header");
    assert_eq!(post(&[h, c, x, ("Origin", "http://evil.example")]), 403);
    assert_eq!(post(&[h, c, x, ("Origin", "null")]), 403);
    let evil = ("Host", "evil.example");
    assert_eq!(
        post(&[evil, c, x, ("Origin", "http://evil.example")]),
        421,
        "rebinding"
    );
    assert_eq!(server.raw("GET", "/api/home", &[evil, c], "").code, 421);
    for method in ["PUT", "DELETE", "PATCH", "OPTIONS"] {
        assert_eq!(server.raw(method, "/api/home", &[h, c], "").code, 405);
    }
    let long = format!("{{\"password\":\"{}\"}}", "x".repeat(5000));
    assert_eq!(server.post("/api/login", "", &long).code, 413);

    // No way to anything outside the built pages.
    for path in [
        "/../../etc/passwd",
        "/..%2f..%2fetc%2fpasswd",
        "//etc/passwd",
        "/%2e%2e/config.toml",
        "/api/exports/1/..%2f..%2ftidydrive.db",
        "/api/exports/..%2ftidydrive/csv",
    ] {
        let reply = server.get(path, &cookie);
        assert!(!reply.body.windows(5).any(|w| w == b"root:"), "{path}");
        assert!(!reply.body.starts_with(b"SQLite"), "{path}");
        assert!(
            reply.code != 200 || reply.body.starts_with(b"<!doctype html>"),
            "{path} {}",
            reply.code
        );
    }
    assert_eq!(server.post("/api/logout", &cookie, "{}").code, 200);
    assert_eq!(server.get("/api/home", &cookie).code, 401);
}

#[test]
fn addresses_outside_the_allowed_networks_are_refused() {
    let place = Place::new();
    place.put("a", b"x");
    let (server, _) = serve(&place, "cidr", "allowed_cidrs=['192.0.2.0/24']", "");
    for path in ["/health", "/login", "/api/home"] {
        assert_eq!(server.get(path, "").code, 403, "{path}");
    }
}

#[test]
fn wrong_passwords_wait_and_lock() {
    let place = Place::new();
    place.put("a", b"x");
    let (server, _) = serve(&place, "lock", "", "[login]\nmax_failures=3\n");
    let wrong = "{\"password\":\"not it at all\"}";
    for n in 0..3 {
        let start = Instant::now();
        assert_eq!(server.post("/api/login", "", wrong).code, 401);
        assert!(
            start.elapsed() >= Duration::from_millis(500 << n),
            "try {n}"
        );
    }
    let right = format!("{{\"password\":\"{PASSWORD}\"}}");
    assert_eq!(
        server.post("/api/login", "", &right).code,
        429,
        "locked even for the right one"
    );
}

#[test]
fn pages_show_findings_and_hide_private_ones() {
    let place = Place::new();
    plant(&place);
    let (server, config) = serve(&place, "pages", "", "");
    let cookie = server.login();
    server.scan(&cookie);

    let home = server.get("/api/home", &cookie).json();
    assert_eq!(home["hidden"], 1);
    // 1.5 MB twice (a.jpg has 4 copies: three extra), 40 kB twice, the 65 MiB copy, and the rest.
    let expected: i64 =
        3 * 1_500_000 + 2 * 40_000 + 65 * 1024 * 1024 + 300_000 + 5000 + 3000 + 9000 + 12_000;
    assert_eq!(
        home["space"],
        expected + 1_500_000,
        "a.jpg is in five places"
    );
    let all = server.get("/api/findings?min=0", &cookie).json();
    assert_eq!(all["rows"][0]["kind"], "folder");
    assert_eq!(all["rows"][0]["keep"], "Photos");
    assert_eq!(all["rows"][0]["other"], "Backup 2019/Photos");
    assert_eq!(all["rows"][0]["files"], 3);
    let big = server.get("/api/findings", &cookie).json();
    assert!(
        big["total"].as_i64() < all["total"].as_i64(),
        "1 MB is the usual smallest size"
    );
    let jpg = server.get("/api/findings?min=0&ext=.JPG", &cookie).json();
    assert!(jpg["total"].as_i64().unwrap() >= 1);
    assert!(
        jpg["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["kind"] == "file")
    );
    let odd = server.get("/api/findings?min=0&prefix=odd", &cookie).json();
    assert_eq!(odd["total"], 1);
    assert_eq!(
        server
            .get("/api/findings?min=0&prefix=nope", &cookie)
            .json()["noSuchFolder"],
        true
    );

    // Nothing about the private folder, on any page.
    let secret = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes).to_lowercase();
        text.contains("private-configs") || text.contains("vpn")
    };
    assert_eq!(server.post("/api/spotcheck/new", &cookie, "{}").code, 200);
    let mut paths: Vec<String> = [
        "/api/home",
        "/api/findings?min=0",
        "/api/spotcheck",
        "/api/progress",
        "/api/advanced/runs",
        "/api/advanced/skipped",
        "/api/findings?min=0&prefix=loose",
    ]
    .map(String::from)
    .to_vec();
    for id in 1..40 {
        paths.push(format!("/api/finding/{id}"));
        paths.push(format!("/api/advanced/hashes/{id}"));
    }
    for path in paths {
        assert!(!secret(&server.get(&path, &cookie).body), "{path}");
    }
    // Progress names no path at all.
    let progress = server.get("/api/progress", &cookie);
    assert!(
        !String::from_utf8_lossy(&progress.body).contains(&*config.root.path.to_string_lossy())
    );

    let spot = server.get("/api/spotcheck", &cookie).json();
    let rows = spot["rows"].as_array().unwrap();
    let kinds = |k: &str| rows.iter().filter(|r| r["kind"] == k).count();
    assert_eq!((kinds("file"), kinds("folder")), (8, 2));
    assert_eq!(rows[0]["hash"].as_str().unwrap().len(), 64);
    let id = rows[0]["id"].as_i64().unwrap();
    assert_eq!(
        server
            .post(
                &format!("/api/spotcheck/{id}/mark"),
                &cookie,
                "{\"mark\":\"wrong\"}"
            )
            .code,
        200
    );
    assert_eq!(
        server
            .post(
                &format!("/api/spotcheck/{id}/mark"),
                &cookie,
                "{\"mark\":\"bad\"}"
            )
            .code,
        400
    );
    let spot = server.get("/api/spotcheck", &cookie).json();
    assert_eq!(spot["rows"][0]["mark"], "wrong");

    // The log names no path of the tree.
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(
        !log.contains("Photos") && !log.contains(&*config.root.path.to_string_lossy()),
        "{log}"
    );
}

#[test]
fn export_rechecks_everything() {
    let place = Place::new();
    plant(&place);
    for top in ["f1", "f2", "f3"] {
        place.put(&format!("{top}/x"), &noise(50, 11_111));
        place.put(&format!("{top}/y"), &noise(51, 22_222));
    }
    place.put("=cmd.txt", &noise(60, 4444));
    place.put("cmd2.txt", &noise(60, 4444));
    let (server, _) = serve(&place, "export", "", "");
    let cookie = server.login();
    assert_eq!(server.post("/api/exports/new", &cookie, "{}").code, 200);
    server.wait_for(&cookie, "/api/exports", |j| j[0]["state"] == "failed");
    server.scan(&cookie);

    // After the scan: one folder gets a new file, one copy is edited keeping size and date,
    // one copy is deleted.
    place.put("f3/new", b"new");
    let path = place.root().join("case/file.TXT");
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    place.put("case/file.TXT", &with_byte_flipped(&noise(7, 3000), 5));
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    std::fs::remove_file(place.root().join("loose/copy of a.jpg")).unwrap();
    let (_, before) = read_all(&place.root());

    assert_eq!(server.post("/api/exports/new", &cookie, "{}").code, 200);
    let jobs = server.wait_for(&cookie, "/api/exports", |j| {
        j[0]["state"] == "done" || j[0]["state"] == "failed"
    });
    assert_eq!(jobs[0]["state"], "done", "{jobs}");
    let (_, after) = read_all(&place.root());
    assert_eq!(before, after);
    let id = jobs[0]["id"].as_i64().unwrap();
    let json = server
        .get(&format!("/api/exports/{id}/json"), &cookie)
        .json();
    assert_eq!(json["note"], "Re-verify before you delete");
    let text = json.to_string();
    assert!(!text.contains("vpn") && !text.contains("Private-configs"));
    assert!(!text.contains("copy of a.jpg") && !text.contains("file.TXT"));

    let (files, _) = read_all(&place.root());
    let root = place.root();
    let below = |m: &Value| -> Vec<u8> {
        let full = hex::decode(m["pathHex"].as_str().unwrap()).unwrap();
        full[root.as_os_str().len() + 1..].to_vec()
    };
    let mut doomed: Vec<Vec<u8>> = Vec::new();
    for group in json["groups"].as_array().unwrap() {
        let members = group["members"].as_array().unwrap();
        let keeps: Vec<_> = members.iter().filter(|m| m["role"] == "keep").collect();
        assert_eq!(keeps.len(), 1, "{group}");
        if group["kind"] == "file" {
            let contents: std::collections::HashSet<_> =
                members.iter().map(|m| files[&below(m)].content).collect();
            assert_eq!(contents.len(), 1);
            assert_eq!(
                contents.iter().next().unwrap().to_hex().as_str(),
                group["hash"]
            );
            let inodes: std::collections::HashSet<_> =
                members.iter().map(|m| files[&below(m)].inode).collect();
            assert!(inodes.len() >= 2);
            let kept = files[&below(keeps[0])].inode;
            for m in members.iter().filter(|m| m["role"] == "extra") {
                assert_ne!(
                    files[&below(m)].inode,
                    kept,
                    "an extra copy is the kept file itself"
                );
            }
        }
        doomed.extend(members.iter().filter(|m| m["role"] == "extra").map(below));
    }
    let folder_sets: Vec<Vec<String>> = json["groups"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["kind"] == "folder")
        .map(|g| {
            g["members"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| String::from_utf8(below(m)).unwrap())
                .collect()
        })
        .collect();
    assert!(
        folder_sets.contains(&vec!["f1".into(), "f2".into()]),
        "{folder_sets:?}"
    );

    // Deleting every listed extra copy still leaves every content once.
    let left: std::collections::HashSet<_> = files
        .iter()
        .filter(|(p, _)| {
            !doomed
                .iter()
                .any(|d| *p == d || (p.starts_with(d) && p.get(d.len()) == Some(&b'/')))
        })
        .map(|(_, s)| s.content)
        .collect();
    for seen in files.values() {
        assert!(left.contains(&seen.content));
    }

    let csv =
        String::from_utf8(server.get(&format!("/api/exports/{id}/csv"), &cookie).body).unwrap();
    assert!(csv.starts_with("Re-verify before you delete,Scan finished "));
    for line in csv.lines() {
        for cell in line.split(',') {
            let cell = cell.trim_start_matches('"');
            assert!(!cell.starts_with(['=', '+', '-', '@', '\t']), "{line}");
        }
    }
    for word in ["rm ", "rm -", "del ", "mv "] {
        assert!(!csv.lines().skip(2).any(|l| l.starts_with(word)));
    }
    assert!(
        text.contains(&hex::encode(b"odd/\xff\xfe.bin")),
        "exact name bytes"
    );
}

#[test]
fn pause_now_holds_a_scan_and_survives_a_restart() {
    let place = Place::new();
    place.put("a", &noise(1, 5000));
    place.put("b", &noise(1, 5000));
    let (server, _) = serve(&place, "pause", "", "");
    let cookie = server.login();
    server.post("/api/pause", &cookie, "{}");
    server.post("/api/scan/start", &cookie, "{}");
    assert_eq!(
        server.post("/api/scan/start", &cookie, "{}").code,
        409,
        "one at a time"
    );
    std::thread::sleep(Duration::from_millis(700));
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!(
        (&p["state"], &p["userPaused"], &p["incomplete"]),
        (&"running".into(), &true.into(), &true.into())
    );
    drop(server);
    let (server, _) = serve(&place, "pause", "", "");
    let cookie = server.login();
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!(
        (&p["state"], &p["userPaused"]),
        (&"running".into(), &true.into())
    );
    server.post("/api/resume", &cookie, "{}");
    server.wait_for(&cookie, "/api/progress", |p| p["state"] == "done");
}

#[test]
fn night_pause_is_kept_by_the_program() {
    let place = Place::new();
    place.put("a", &noise(1, 5000));
    // A window that covers the whole day but one minute far from now.
    let now = chrono::Local::now();
    let t = |m: i64| {
        (now + chrono::Duration::minutes(m))
            .format("%H:%M")
            .to_string()
    };
    let port = free_port();
    let (path, _) = config_file(&place, "night", port, "", "");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("start='04:00'", &format!("start='{}'", t(-30)))
        .replace("end='04:00'", &format!("end='{}'", t(30)));
    std::fs::write(&path, text).unwrap();
    let server = launch(&path, port, &[]);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let cookie = server.login();
    server.post("/api/scan/start", &cookie, "{}");
    std::thread::sleep(Duration::from_millis(800));
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!(p["state"], "running");
    assert_eq!(p["pausedUntil"], t(30));
    assert_eq!(p["bytesRead"], 0);
    assert_eq!(p["files"], 0, "nothing is even listed in the pause");
}

#[test]
fn private_files_have_private_modes_and_doctor_reports() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    place.put("a", b"x");
    let port = free_port();
    let text = format!("bind=['127.0.0.1:{port}']\n{}", place.config_text(""));
    let path = place.dir.path().join("fresh.toml");
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let run = |args: &[&str], input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tidydrive"))
            .args(args)
            .arg("--config")
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    assert!(!run(&["serve"], "").status.success(), "no password yet");
    assert!(!run(&["set-password"], "short\n").status.success());
    assert!(
        run(&["set-password"], "a good long password\n")
            .status
            .success()
    );
    let data = place.dir.path().join("data");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&data.join("tidydrive.db")), 0o600);
    let out = run(&["doctor"], "");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!out.status.success());
    assert_eq!(
        text.matches("[PROBLEM]").count(),
        1,
        "only the writable root: {text}"
    );
    assert!(text.contains("can be written") && text.contains("a password is set"));
}
