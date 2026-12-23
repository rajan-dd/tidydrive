//! The app against a real Samba server (group 4 T9: real-Samba tests 5b, 7b and 8b of the plan,
//! file 12 BT.2, and the stop test of BT.2.9). Run only by helper/tests/real_samba.sh, which
//! starts ONE throwaway Samba container on 127.0.0.1:445 with made-up files, and the share
//! helper's own code as root (no USB part of it runs), then runs these with `--ignored
//! --test-threads=1` and these variables:
//!   TD_SMB_SOCKET  the helper's socket;  TD_SMB_SHARES  its shares folder;
//!   TD_SMB_CTL     the script that stops and starts the server.
//! Without them each test says NOT RUN and fails: never a silent pass.

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const PASSWORD: &str = "Test,pw=only;1";
/// The share on the made-up server (handover 13 folder name).
const SHARE: &str = "Backup 2019";

struct Real {
    socket: PathBuf,
    shares: PathBuf,
    ctl: PathBuf,
}

fn real() -> Real {
    let var = |k: &str| std::env::var(k).ok().map(PathBuf::from);
    match (
        var("TD_SMB_SOCKET"),
        var("TD_SMB_SHARES"),
        var("TD_SMB_CTL"),
    ) {
        (Some(socket), Some(shares), Some(ctl)) => Real {
            socket,
            shares,
            ctl,
        },
        _ => panic!("NOT RUN: the real-Samba app tests run only from helper/tests/real_samba.sh"),
    }
}

/// Stops, starts, pauses or unpauses the made-up server.
fn ctl(r: &Real, what: &str) {
    let ok = std::process::Command::new("bash")
        .arg(&r.ctl)
        .args(["ctl", what])
        .status()
        .unwrap()
        .success();
    assert!(ok, "ctl {what}");
}

fn key_of(name: &str) -> String {
    hex::encode(&blake3::hash(name.as_bytes()).as_bytes()[..8])
}

struct App {
    real: Real,
    place: Place,
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    name: String,
}

impl App {
    /// The program with an Archive of made-up files, the share added through the app.
    fn start(name: &str) -> App {
        let real = real();
        let place = Place::new();
        place.put("Kids/Asha/a.png", &noise(1, 3000));
        let drives = place.dir.path().join("drives");
        std::fs::create_dir_all(&drives).unwrap();
        let (server, config) = serve_env(
            &place,
            "data",
            "",
            &format!(
                "{}[drives]\nsocket='{}'\nroot='{}'\n",
                safety_extra(""),
                real.socket.display(),
                drives.display()
            ),
            &[("TIDYDRIVE_SHARES_ROOT", real.shares.display().to_string())],
        );
        let owner = server.login();
        server.scan(&owner);
        let app = App {
            real,
            place,
            server,
            config,
            owner,
            name: name.into(),
        };
        let added = app.post(
            "/api/shares/add",
            json!({"name": name, "host": "127.0.0.1", "share": SHARE, "user": "sam", "password": PASSWORD}),
        );
        assert_eq!(added.code, 200, "{}", text(&added));
        app
    }

    fn id(&self) -> String {
        format!("share:{}", key_of(&self.name))
    }

    fn post(&self, path: &str, body: Value) -> Reply {
        self.server.post(path, &self.owner, &body.to_string())
    }

    fn list(&self, rel: &str) -> Reply {
        self.server.get(
            &format!(
                "/api/place/list?place={}&rel={}",
                self.id(),
                hex_of(rel.as_bytes())
            ),
            &self.owner,
        )
    }

    fn words(&self) -> String {
        format!(
            "{} stopped answering. Nothing was changed there.",
            self.name
        )
    }

    /// The server back, and the share connected again by the owner (a fresh mount).
    fn back(&self) {
        ctl(&self.real, "unpause");
        ctl(&self.real, "start");
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            let got = self.post("/api/shares/connect", json!({"share": self.id()}));
            if got.code == 200 && self.list("").code == 200 {
                return;
            }
            assert!(
                Instant::now() < end,
                "the share did not come back: {}",
                text(&got)
            );
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    fn plan(&self, pick: Option<Value>) -> i64 {
        let mut ask = json!({"part": self.id()});
        if let Some(p) = pick {
            ask["pick"] = p;
        }
        let plan = self.post("/api/drives/plan", ask);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        plan.json()["id"].as_i64().unwrap()
    }

    fn copy(&self, pick: Option<Value>) -> Value {
        let id = self.plan(pick);
        assert_eq!(self.post("/api/drives/copy", json!({"id": id})).code, 200);
        self.wait_copy(id, 600)
    }

    /// Waits for the copy's end. `secs` is the longest time without one more file done, so a
    /// busy machine is only slow; a copy that stands still fails, and so does one of an hour.
    fn wait_copy(&self, id: i64, secs: u64) -> Value {
        let last = Instant::now() + Duration::from_secs(3600);
        let mut end = Instant::now() + Duration::from_secs(secs);
        let mut done = 0;
        loop {
            let job = self
                .server
                .get(&format!("/api/drives/copy/{id}"), &self.owner)
                .json();
            if matches!(job["state"].as_str(), Some("done" | "failed" | "stopped")) {
                return job;
            }
            let now_done = job["doneFiles"].as_i64().unwrap_or(0);
            if now_done > done {
                done = now_done;
                end = (Instant::now() + Duration::from_secs(secs)).min(last);
            }
            if Instant::now() >= end {
                for line in share_log(&self.server) {
                    println!("log: {line}");
                }
                panic!("the copy did not end: {job}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Forgets the share at the helper itself (the program may have been stopped by the test).
    fn forget(&self) {
        ctl(&self.real, "start");
        if let Ok(mut c) = std::os::unix::net::UnixStream::connect(&self.real.socket) {
            let _ = c.set_read_timeout(Some(Duration::from_secs(120)));
            let _ = writeln!(c, "{}", json!({"op": "forget", "name": self.name}));
            let mut answer = String::new();
            let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(c), &mut answer);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.forget();
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn pick(rels: &[&str]) -> Value {
    json!({"include": rels.iter().map(|r| hex_of(r.as_bytes())).collect::<Vec<_>>(), "exclude": []})
}

/// Reads the head of an answer, then `first` bytes of its body; the stream is left open.
fn open_stream(
    server: &Server,
    cookie: &str,
    path: &str,
    first: usize,
) -> (std::net::TcpStream, usize) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n",
        server.host()
    )
    .unwrap();
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 65536];
    while got.len() < first + 4096 {
        let n = s.read(&mut buf).unwrap();
        assert!(
            n > 0,
            "the stream ended at once: {}",
            String::from_utf8_lossy(&got)
        );
        got.extend_from_slice(&buf[..n]);
    }
    (s, got.len())
}

/// Reads to the end; how many bytes came and how long it took.
fn drain(mut s: std::net::TcpStream) -> (usize, Duration) {
    let t0 = Instant::now();
    let mut n = 0;
    let mut buf = [0u8; 65536];
    loop {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    (n, t0.elapsed())
}

/// The server log's lines on share reads (slow or failed ones), tops asked and closes.
fn share_log(server: &Server) -> Vec<String> {
    std::fs::read_to_string(&server.log)
        .unwrap_or_default()
        .lines()
        .filter(|l| {
            l.contains("\"share read\"")
                || l.contains("its top was asked")
                || l.contains("closed the share")
                || l.contains("stopped answering")
                || l.contains("\"copy step\"")
        })
        .map(str::to_string)
        .collect()
}

/// Test 5b (P 1 to 5, MUST f, g): the made-up server stopped mid-copy, mid-preview, mid-zip and
/// mid-list. Each ends within its limit plus 5 s in the share's words; the copy is stopped,
/// never done, with what it copied and checked kept; the stream slots come back; a scan behind
/// the copy runs; pages answer at once; stuck reads stay at most 8; after a fresh connect the
/// share opens again.
#[test]
#[ignore = "real Samba: run by helper/tests/real_samba.sh"]
fn real_5b_a_stopped_server_holds_nothing() {
    let app = App::start("Old PC dump");
    // Mid-copy: 2,000 small files; stopped once some arrived.
    let id = app.plan(Some(pick(&["Many"])));
    assert_eq!(app.post("/api/drives/copy", json!({"id": id})).code, 200);
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let job = app
            .server
            .get(&format!("/api/drives/copy/{id}"), &app.owner)
            .json();
        if job["copied"].as_i64().unwrap_or(0) >= 20 {
            break;
        }
        assert!(Instant::now() < end, "{job}");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Frozen, not stopped (safety round 1, MUST 1): no reset reaches the client, the copy's
    // read hangs in the kernel until its limit.
    ctl(&app.real, "pause");
    let t_stop = Instant::now();
    println!(
        "5b paused at unix {:.3}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    );
    // A scan of the Archive asked behind the copy: accepted, and it runs once the copy ends.
    let scan = app.server.post("/api/scan/start", &app.owner, "{}");
    assert_eq!(scan.code, 200, "{}", text(&scan));
    // Pages answer at once meanwhile.
    let t0 = Instant::now();
    assert_eq!(app.server.get("/api/places", &app.owner).code, 200);
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    let job = app.wait_copy(id, 120);
    let took = t_stop.elapsed();
    println!(
        "5b mid-copy: ended {} after {:.1} s: {}",
        job["state"],
        took.as_secs_f64(),
        job["message"]
    );
    // Where the time went (part-3 ruling 2): every share read of a second or more or that did
    // not work, the top asked after a failed read, and the helper's close, from the server log.
    for line in share_log(&app.server) {
        println!("5b log: {line}");
    }
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(took < Duration::from_secs(30 + 5), "{took:?}");
    let message = job["message"].as_str().unwrap();
    assert!(message.contains(&app.words()), "{message}");
    assert!(
        message.contains("copied and checked stay in the Archive"),
        "{message}"
    );
    let copied = job["copied"].as_i64().unwrap();
    assert!(copied >= 20, "{job}");
    // What it copied is there, whole.
    let target = app
        .place
        .root()
        .join(job["target"].as_str().unwrap())
        .join("Many");
    let arrived = std::fs::read_dir(&target).unwrap().count() as i64;
    assert_eq!(arrived, copied, "every file copied and checked is there");
    app.server
        .wait_for(&app.owner, "/api/progress", |p| p["state"] == "done");
    let drives = app.server.get("/api/drives", &app.owner).json();
    println!("5b stuck reads after the copy: {}", drives["sharesStuck"]);
    let stuck = drives["sharesStuck"].as_i64().unwrap_or(0);
    assert!((1..=8).contains(&stuck), "{stuck}");
    // No part-file left anywhere in the Archive.
    let parts = part_files(&app.place.root());
    assert!(parts.is_empty(), "{parts:?}");
    // A second copy on the stopped share is refused until it answers again: in the share's
    // words when a read timed out, or as not reachable when the kernel said so first (seen in
    // the run of 20 Dec: a stopped container's reads failed at once).
    let again = app.post("/api/drives/plan", json!({"part": app.id()}));
    assert_eq!(again.code, 409, "{}", text(&again));
    let words = again.json()["error"].as_str().unwrap().to_string();
    println!("5b second copy refused: {words}");
    assert!(
        words == app.words()
            || words == format!("{} cannot be reached. Nothing was changed there.", app.name),
        "{words}"
    );
    app.back();
    // Every file it copied is whole: the same bytes as on the share (safety NIT 9).
    for e in std::fs::read_dir(&target).unwrap() {
        let e = e.unwrap();
        let theirs = app
            .real
            .shares
            .join(&app.name)
            .join("Many")
            .join(e.file_name());
        assert_eq!(
            std::fs::read(e.path()).unwrap(),
            std::fs::read(&theirs).unwrap()
        );
    }
    // A fresh connect lets a new Plan run.
    assert_eq!(
        app.post("/api/drives/plan", json!({"part": app.id()})).code,
        200
    );

    // Mid-preview: 1 MiB of a 100 MB file read, then the server stops; the stream ends within
    // the block limit, and the slot comes back.
    let view = format!(
        "/api/view?place={}&rel={}&download=1",
        app.id(),
        hex_of(b"Video/big.bin")
    );
    let (stream, first) = open_stream(&app.server, &app.owner, &view, 1 << 20);
    ctl(&app.real, "stop");
    let (rest, took) = drain(stream);
    println!(
        "5b mid-preview: {} bytes, then ended {:.1} s after the stop",
        first + rest,
        took.as_secs_f64()
    );
    assert!(first + rest < 100_000_000, "the whole file came");
    assert!(took < Duration::from_secs(30 + 5), "{took:?}");
    app.back();
    // A preview of the Archive still works: the share's stream slot was given back (the
    // stand-in test holds every stream slot of the login after a share preview; code NIT R2-3).
    let a = app.server.get(
        &format!(
            "/api/view?place=archive&rel={}&download=1",
            hex_of(b"Kids/Asha/a.png")
        ),
        &app.owner,
    );
    assert_eq!(a.code, 200);

    // Mid-zip.
    let made = app.post(
        "/api/zip",
        json!({"things": [{"place": app.id(), "rel": hex_of(b"Video")}]}),
    );
    assert_eq!(made.code, 200, "{}", text(&made));
    let token = made.json()["token"].as_str().unwrap().to_string();
    let (stream, first) = open_stream(
        &app.server,
        &app.owner,
        &format!("/api/zip/{token}"),
        1 << 20,
    );
    ctl(&app.real, "stop");
    let (rest, took) = drain(stream);
    println!(
        "5b mid-zip: {} bytes, then ended {:.1} s after the stop",
        first + rest,
        took.as_secs_f64()
    );
    assert!(first + rest < 100_000_000);
    assert!(took < Duration::from_secs(30 + 5), "{took:?}");
    app.back();

    // Mid-list: the server stops, a listing answers within the limit of one look.
    ctl(&app.real, "stop");
    let t0 = Instant::now();
    let got = app.list("Many");
    let took = t0.elapsed();
    println!(
        "5b list after the stop: {} in {:.1} s",
        got.code,
        took.as_secs_f64()
    );
    assert_eq!(got.code, 409, "{}", text(&got));
    let words = got.json()["error"].as_str().unwrap().to_string();
    assert!(
        words == app.words()
            || words == format!("{} cannot be reached. Nothing was changed there.", app.name),
        "{words}"
    );
    assert!(took < Duration::from_secs(60 + 5), "{took:?}");
    // Disconnect works while reads are stuck.
    app.back();
    assert_eq!(app.list("Many").code, 200);
}

/// Ruling BT.2.9, a gate test: TidyDrive stopped while a share copy waits on a stopped server
/// ends within the systemd stop time (90 s), and the copy row is stopped, so no busy check is
/// held.
#[test]
#[ignore = "real Samba: run by helper/tests/real_samba.sh"]
fn real_stop_tidydrive_while_a_share_copy_waits_on_a_stopped_server() {
    let app = App::start("Spare");
    let id = app.plan(Some(pick(&["Many"])));
    assert_eq!(app.post("/api/drives/copy", json!({"id": id})).code, 200);
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let job = app
            .server
            .get(&format!("/api/drives/copy/{id}"), &app.owner)
            .json();
        if job["copied"].as_i64().unwrap_or(0) >= 5 {
            break;
        }
        assert!(Instant::now() < end, "{job}");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Frozen (safety round 1, MUST 1): the copy's read sits in the kernel's CIFS wait.
    ctl(&app.real, "pause");
    std::thread::sleep(Duration::from_secs(5));
    let job = app
        .server
        .get(&format!("/api/drives/copy/{id}"), &app.owner)
        .json();
    let stuck = app.server.get("/api/drives", &app.owner).json()["sharesStuck"]
        .as_i64()
        .unwrap_or(0);
    println!(
        "stop test: at TERM the copy is {} and {stuck} share reads are stuck",
        job["state"]
    );
    assert!(job["state"] == "running" || stuck >= 1, "{job}");
    let pid = app.server.child.id() as i32;
    let t0 = Instant::now();
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid).unwrap(),
        rustix::process::Signal::TERM,
    )
    .unwrap();
    let mut app = app;
    let mut ended = false;
    while t0.elapsed() < Duration::from_secs(90) {
        if app.server.child.try_wait().unwrap().is_some() {
            ended = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!(
        "KERNEL FACT stop test: TidyDrive ended {:.1} s after TERM with a read in a frozen server",
        t0.elapsed().as_secs_f64()
    );
    assert!(ended, "TidyDrive did not end within 90 s");
    let conn = tidydrive::db::open(&app.config.db_path()).unwrap();
    let (state, message): (String, String) = conn
        .query_row(
            "SELECT state,message FROM drive_copies WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "stopped");
    assert!(message.starts_with("TidyDrive stopped."), "{message}");
    let busy: i64 = conn
        .query_row(
            "SELECT count(*) FROM drive_copies WHERE state IN ('waiting','running','stopping')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(busy, 0);
    let parts = part_files(&app.place.root());
    assert!(parts.is_empty(), "{parts:?}");
    let _ = &mut app;
}

/// Code round 2, SHOULD R2-2: the server STOPPED (the container ends, so the client gets a
/// reset and reads fail at once) in the middle of a copy, beside 5b's frozen one: the copy ends
/// stopped as "cannot be reached" (or "stopped answering" when a read was in flight at the
/// stop, ruling CA.1), with what it copied kept, and no file of the share is listed
/// as "cannot be opened" first (the share's top is looked at past the attribute cache).
#[test]
#[ignore = "real Samba: run by helper/tests/real_samba.sh"]
fn real_5c_a_server_that_goes_away_mid_copy_cannot_be_reached() {
    let app = App::start("Kids laptop");
    let id = app.plan(Some(pick(&["Many"])));
    assert_eq!(app.post("/api/drives/copy", json!({"id": id})).code, 200);
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let job = app
            .server
            .get(&format!("/api/drives/copy/{id}"), &app.owner)
            .json();
        if job["copied"].as_i64().unwrap_or(0) >= 20 {
            break;
        }
        assert!(Instant::now() < end, "{job}");
        std::thread::sleep(Duration::from_millis(50));
    }
    ctl(&app.real, "stop");
    let t_stop = Instant::now();
    let job = app.wait_copy(id, 120);
    let took = t_stop.elapsed();
    println!(
        "5c mid-copy, server stopped: ended {} after {:.1} s, {} copied, {} listed as not copied: {}",
        job["state"],
        took.as_secs_f64(),
        job["copied"],
        job["failed"],
        job["message"]
    );
    for line in share_log(&app.server) {
        println!("5c log: {line}");
    }
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(took < Duration::from_secs(30 + 5), "{took:?}");
    // Ruling CA.1: either words. A share read in flight at the moment the container stops can
    // get no answer at all; the 30 s block limit then ends it as "stopped answering".
    let message = job["message"].as_str().unwrap();
    let gone = format!("{} cannot be reached. Nothing was changed there.", app.name);
    let silent = format!("{} stopped answering. Nothing was changed there.", app.name);
    let words = if message.contains(&gone) {
        "cannot be reached"
    } else if message.contains(&silent) {
        "stopped answering"
    } else {
        panic!("neither words: {message}")
    };
    println!("5c words: \"{words}\" after {:.1} s", took.as_secs_f64());
    assert!(job["copied"].as_i64().unwrap() >= 20, "{job}");
    assert_eq!(job["failed"].as_i64().unwrap_or(-1), 0, "{job}");
    let parts = part_files(&app.place.root());
    assert!(parts.is_empty(), "{parts:?}");
    app.back();
}

/// Every part-file of TidyDrive below a folder.
fn part_files(top: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![top.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                todo.push(p);
            } else if p.to_string_lossy().contains(".tidydrive-part-") {
                out.push(p);
            }
        }
    }
    out
}

/// Test 7b (BT.2, MUST e, k): a folder link the server follows is a plain folder with its own
/// inode on the client; Copy to Archive of the folder and the link brings each file's content
/// once (the second sighting is in the Archive already by fingerprint), never enters another
/// device, and a zip of the same counts the same files. Names with spaces and non-ASCII
/// letters arrive exactly, and names that differ only by capital letters both arrive.
#[test]
#[ignore = "real Samba: run by helper/tests/real_samba.sh"]
fn real_7b_a_followed_link_copies_nothing_twice() {
    let app = App::start("Kids laptop");
    let job = app.copy(Some(pick(&["Photos", "Photos-link", "Trip 2019", "Case"])));
    println!("7b copy: {} · {}", job["state"], job["message"]);
    assert_eq!(job["state"], "done", "{job}");
    let photos = app.list("Photos").json()["total"].as_i64().unwrap();
    // Photos' files arrive once; the same files under Photos-link are found in the Archive.
    assert_eq!(job["skipped"].as_i64().unwrap(), photos, "{job}");
    let target = app.place.root().join(job["target"].as_str().unwrap());
    assert!(target.join("Trip 2019/Caf\u{e9} plan.pdf").is_file());
    let case: Vec<String> = std::fs::read_dir(target.join("Case"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    println!("7b names that differ by case arrived as: {case:?}");
    assert_eq!(case.len(), 2, "{case:?}");
    // A zip of the same counts every file it sees.
    let made = app.post(
        "/api/zip",
        json!({"things": [
            {"place": app.id(), "rel": hex_of(b"Photos")},
            {"place": app.id(), "rel": hex_of(b"Photos-link")}]}),
    );
    assert_eq!(made.code, 200, "{}", text(&made));
    assert_eq!(made.json()["files"].as_i64().unwrap(), 2 * photos);
    // A wrong password through the app: refused in words, the password nowhere.
    let wrong = app.post(
        "/api/shares/add",
        json!({"name": "Spare 2", "host": "127.0.0.1", "share": SHARE, "user": "sam", "password": "Wrong,pw=1"}),
    );
    assert_eq!(wrong.code, 409, "{}", text(&wrong));
    assert!(!text(&wrong).contains("Wrong,pw"));
}

/// Test 8b (P 6, 7, MUST h): the app's walk on a server-side loop ends at its depth limit or a
/// cap within 120 s, in words naming the folder; a copy ends stopped at the limit with what it
/// copied kept, never done; a zip token is refused in the cap's words.
#[test]
#[ignore = "real Samba: run by helper/tests/real_samba.sh"]
fn real_8b_a_loop_on_the_server_ends_at_a_cap() {
    let app = App::start("Old PC dump");
    let t0 = Instant::now();
    let made = app.post(
        "/api/zip",
        json!({"things": [{"place": app.id(), "rel": hex_of(b"Keep")}]}),
    );
    let took = t0.elapsed();
    println!(
        "8b zip of Keep: {} in {:.1} s: {}",
        made.code,
        took.as_secs_f64(),
        text(&made)
    );
    assert_eq!(made.code, 409);
    let words = made.json()["error"].as_str().unwrap().to_string();
    assert!(words.starts_with("Stopped at Keep/"), "{words}");
    assert!(words.contains("Tick a smaller folder."), "{words}");
    assert!(took < Duration::from_secs(120), "{took:?}");
    // Copy to Archive of the folder with the loop: its Plan counts what is chosen, and the
    // count meets a cap. Planning, 20 Dec 12:32, ruling 2 (in place of question 5's refusal):
    // the Plan is made and says plainly that it is partial, and why; nothing starts.
    let plan = app.post(
        "/api/drives/plan",
        json!({"part": app.id(), "pick": pick(&["Keep"])}),
    );
    println!("8b Plan of Keep: {} {}", plan.code, text(&plan));
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let partial = plan.json()["partial"].as_str().unwrap_or("").to_string();
    assert!(partial.starts_with("This Plan is partial:"), "{partial}");
    assert!(partial.contains("Tick a smaller folder."), "{partial}");
    // Copy to Archive of the whole share: its walk meets the loop's cap; what was listed before
    // is copied and kept, and the job ends stopped at the limit, never done.
    // With second names asked for (safety round 2, the condition on option (a)): a walk that
    // passed a folder by for depth makes none, and says so.
    let t0 = Instant::now();
    let plan = app.post("/api/drives/plan", json!({"part": app.id(), "names": true}));
    assert_eq!(plan.code, 200, "{}", text(&plan));
    assert_eq!(plan.json()["names"], true, "{}", text(&plan));
    let id = plan.json()["id"].as_i64().unwrap();
    assert_eq!(app.post("/api/drives/copy", json!({"id": id})).code, 200);
    let job = app.wait_copy(id, 900);
    let took = t0.elapsed();
    println!(
        "8b copy of the whole share: {} in {:.1} s: {}",
        job["state"],
        took.as_secs_f64(),
        job["message"]
    );
    assert_eq!(job["state"], "stopped", "{job}");
    // The loop's too-deep folders are passed by and named; the rest of the share after Keep
    // (Many, Old, Photos, Video) is still copied (safety round 1, MUST 2).
    let message = job["message"].as_str().unwrap();
    assert!(message.contains("passed by or not looked at"), "{job}");
    assert!(message.contains("tick a smaller folder"), "{job}");
    assert!(job["copied"].as_i64().unwrap() >= 2000, "{job}");
    let target = app.place.root().join(job["target"].as_str().unwrap());
    // (The first sighting of a file is the one copied: through the loop, Keep/up/Many comes
    // before Many in name order; Many's own files are then "in the Archive already".)
    let lists = std::fs::read_to_string(target.join("not-copied.csv")).unwrap();
    assert!(lists.contains("Keep/up/"), "{lists:.300}");
    let conn = tidydrive::db::open(&app.config.db_path()).unwrap();
    let linked: i64 = conn
        .query_row(
            "SELECT count(*) FROM drive_copy_links WHERE copy=?1 AND state='linked'",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    println!("8b second names made: {linked}");
    assert_eq!(linked, 0, "{job}");
    assert!(
        message.contains("No second names were made: a folder on the share was too deep"),
        "{job}"
    );
    // Passing the loop's deep folders by means every file the loop shows is looked at once,
    // up to the name cap (560 s for 64,000 sightings in run R1c; reported to planning). How long
    // that takes is the machine's: the time is printed above, and `wait_copy` holds the limits
    // (it fails when no more files are done for 900 s, or after one hour).
}
