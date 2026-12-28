//! The real program: resuming after kill -9, who may connect, login, pages and export.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::Write;
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::{db, scan};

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
    // 40 kB twice, the 65 MiB copy, and the rest. Of a.jpg only the copy in the backup folder
    // can go: "loose" holds another file too, so it is the fuller folder and a person looks.
    let expected: i64 =
        1_500_000 + 2 * 40_000 + 65 * 1024 * 1024 + 300_000 + 5000 + 3000 + 9000 + 12_000;
    assert_eq!(home["space"], expected);
    assert_eq!(home["waiting"], 3 * 1_500_000);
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

/// The owner sets the nightly pause on the page: it holds at once, for a scan that runs too, and
/// after a new start; the config file's times count until then.
#[test]
fn the_owner_switches_the_nightly_pause() {
    let place = Place::new();
    place.put("a", &noise(1, 5000));
    place.put("Kids/b", b"b");
    let now = chrono::Local::now();
    let t = |m: i64| {
        (now + chrono::Duration::minutes(m))
            .format("%H:%M")
            .to_string()
    };
    let port = free_port();
    let (path, _) = config_file(&place, "quiet", port, "", "");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("start='04:00'", &format!("start='{}'", t(-30)))
        .replace("end='04:00'", &format!("end='{}'", t(30)));
    std::fs::write(&path, text).unwrap();
    let start = || {
        let server = launch(&path, port, &[]);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    };
    let server = start();
    let cookie = server.login();
    let of_file = json!({"from": t(-30), "to": t(30)});
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!((&p["quiet"], &p["quietKept"]), (&of_file, &of_file));
    server.post("/api/scan/start", &cookie, "{}");
    std::thread::sleep(Duration::from_millis(500));
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!((&p["state"], &p["files"]), (&"running".into(), &0.into()));

    // What is no window is refused, and changes nothing.
    for bad in [
        json!({"from": "00:15"}),
        json!({"from": "00:15", "to": "00:15"}),
        json!({"from": "25:00", "to": "07:00"}),
    ] {
        let r = server.post("/api/scan/quiet", &cookie, &bad.to_string());
        assert_eq!(r.code, 400, "{bad}");
    }
    // Only the owner: nobody without a login, and no family member.
    assert_eq!(server.post("/api/scan/quiet", "", "{}").code, 401);
    let asha = server.person(&cookie, "Asha", "family", &["Kids"]);
    assert_eq!(server.post("/api/scan/quiet", &asha, "{}").code, 403);
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!((&p["quiet"], &p["files"]), (&of_file, &0.into()));

    // Off: the scan that waited goes on by itself. The times are kept for later.
    assert_eq!(server.post("/api/scan/quiet", &cookie, "{}").code, 200);
    server.wait_for(&cookie, "/api/progress", |p| p["state"] == "done");
    drop(server);
    let doctor = || {
        let out = Command::new(env!("CARGO_BIN_EXE_tidydrive"))
            .args(["doctor", "--config"])
            .arg(&path)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(doctor().contains("there is no nightly pause"));
    let server = start();
    let cookie = server.login();
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!(
        (&p["quiet"], &p["pausedUntil"]),
        (&json!(null), &json!(null))
    );
    assert_eq!(p["quietKept"], of_file);

    // On again with other times: it holds at once.
    let other = json!({"from": t(-20), "to": t(40)});
    let r = server.post("/api/scan/quiet", &cookie, &other.to_string());
    assert_eq!(r.code, 200);
    let p = server.get("/api/progress", &cookie).json();
    assert_eq!((&p["quiet"], &p["pausedUntil"]), (&other, &t(40).into()));
    drop(server);
    assert!(doctor().contains(&format!("the nightly pause is on until {}", t(40))));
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
    // Changes are allowed and the root can be written: nothing is wrong (backlog 7).
    let out = run(&["doctor"], "");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{text}");
    assert!(!text.contains("[PROBLEM]"), "{text}");
    assert!(
        text.contains("can be written, as clean-ups need") && text.contains("a password is set"),
        "{text}"
    );
    // Run as root, or as the files' owner: the ownership line says which was looked at.
    if rustix::process::geteuid().is_root() {
        assert!(text.contains("ownership was not checked"), "{text}");
    } else {
        assert!(text.contains("can write in the root folder"), "{text}");
    }
    // The config says read-only, but the mount can be written: that is wrong.
    let strict = std::fs::read_to_string(&path)
        .unwrap()
        .replace("require_read_only=false", "require_read_only=true");
    std::fs::write(&path, strict).unwrap();
    let out = run(&["doctor"], "");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!out.status.success(), "{text}");
    assert_eq!(text.matches("[PROBLEM]").count(), 1, "{text}");
    assert!(text.contains("but require_read_only = true"), "{text}");
}

/// The self-check line of the restore point helper (drive safety update, ruling 5): a command
/// that ends in a server's address is a right one, a really wrong set-up is still a problem, and
/// no line says that restore points work, as nothing was run.
#[test]
fn doctor_knows_a_snapshot_helper_on_another_computer() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    let dir = place.dir.path();
    let file = |name: &str| {
        let p = dir.join(name);
        std::fs::write(&p, "made up").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        p.display().to_string()
    };
    let (key, hosts, helper) = (file("key"), file("known"), file("snap-helper"));
    let line = |words: &[&str]| {
        let text = format!(
            "bind=['127.0.0.1:{}']\n{}\n[safety]\nsnapshots='required'\nsnapshot_helper={words:?}\n",
            free_port(),
            place.config_text("")
        );
        let path = dir.join("fresh.toml");
        std::fs::write(&path, text).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_tidydrive"))
            .args(["doctor", "--config"])
            .arg(&path)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        text.lines()
            .find(|l| l.contains("snapshot helper"))
            .unwrap_or_else(|| panic!("no line on the helper: {text}"))
            .to_string()
    };
    // No program is run, so any file does for the way to the other computer.
    let ssh = file("ssh");
    let known = format!("UserKnownHostsFile={hosts}");
    let right: [&[&str]; 4] = [
        &[&ssh, "-i", &key, "root@192.0.2.7"],
        &[
            &ssh,
            "-i",
            &key,
            "-o",
            "BatchMode=yes",
            "-o",
            &known,
            "-p",
            "22",
            "root@192.0.2.7",
        ],
        &[&ssh, "-T", "backup-host"],
        &[&helper],
    ];
    for words in right {
        let l = line(words);
        assert!(l.starts_with("[ok]"), "{words:?}: {l}");
        assert!(
            l.contains("was not checked"),
            "it says what it does not prove: {l}"
        );
        assert!(
            !l.contains("192.0.2.7"),
            "no address in the self-check: {l}"
        );
    }
    let gone = dir.join("nothing").display().to_string();
    let gone_known = format!("UserKnownHostsFile={gone}");
    let wrong: [&[&str]; 8] = [
        &[&ssh, "-i", &gone, "root@192.0.2.7"],
        &[&ssh, "-i", &key, "-o", &gone_known, "root@192.0.2.7"],
        &[&ssh, "-i", &key],
        &[&ssh, "-i", &key, &helper],
        &[&gone, "-i", &key, "root@192.0.2.7"],
        &["no-such-program-tidydrive", "root@192.0.2.7"],
        &[&gone],
        // An address with no program that goes to another computer.
        &[&helper, "root@192.0.2.7"],
    ];
    for words in wrong {
        let l = line(words);
        assert!(l.starts_with("[PROBLEM]"), "{words:?}: {l}");
        assert!(!l.contains("192.0.2.7"), "no address is said: {l}");
    }
}

/// Stage 0 NIT: part-files a stopped copy could not prove its own stay hidden. `doctor` counts
/// them and says where, so the owner can look; it removes nothing.
#[test]
fn doctor_counts_leftover_part_files_and_says_where() {
    let place = Place::new();
    place.put("Phones/Mira/a.jpg", b"x");
    place.put("Phones/Mira/.tidydrive-part-copy-3-1", &[7u8; 3000]);
    place.put(
        "Drives/Cam/2026-12-01/.tidydrive-part-drive-4-7",
        &[7u8; 2000],
    );
    place.put("Drives/Cam/2026-12-01/.tidydrive-part-5-2", b"old");
    // Not in the Archive itself: never counted.
    place.put(".zfs/snapshot/s1/Phones/.tidydrive-part-copy-3-1", b"snap");
    place.put(
        ".tidydrive-safebin/x/items/0/.tidydrive-part-copy-1-1",
        b"bin",
    );
    // The folders the scan saw are looked into.
    let config = place.config("");
    let _ = place.scan(&config);
    let port = free_port();
    let text = format!("bind=['127.0.0.1:{port}']\n{}", place.config_text(""));
    let path = place.dir.path().join("fresh.toml");
    std::fs::write(&path, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tidydrive"))
        .args(["doctor", "--config"])
        .arg(&path)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let line = text
        .lines()
        .find(|l| l.contains("part-file"))
        .unwrap_or_else(|| panic!("no line on part-files: {text}"));
    assert!(line.starts_with("[note]"), "{line}");
    assert!(line.contains("3 leftover part-files (5.00 KB)"), "{line}");
    assert!(line.contains("Phones/Mira"), "{line}");
    assert!(line.contains("Drives/Cam/2026-12-01"), "{line}");
    assert!(
        !line.contains(".zfs") && !line.contains("safebin"),
        "{line}"
    );
    let root = place.root();
    assert!(root.join("Phones/Mira/.tidydrive-part-copy-3-1").exists());
    assert!(
        root.join("Drives/Cam/2026-12-01/.tidydrive-part-drive-4-7")
            .exists()
    );
    assert!(
        root.join("Drives/Cam/2026-12-01/.tidydrive-part-5-2")
            .exists()
    );
}
