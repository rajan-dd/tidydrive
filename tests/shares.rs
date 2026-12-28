//! Windows shares as look-only places (group 4 T9, file 18 section 3, file 12 BT.2), with a
//! stand-in for the host's helper and plain folders for the shares. The real-Samba run
//! (helper/tests/real_samba.sh) tests the same app against a real server.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;
#[path = "common/shares.rs"]
mod share_kit;

use common::*;
use drive_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use share_kit::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The share every test uses: a made-up display name (file 13 folder names).
const NAME: &str = "Old PC dump";
/// Words only the owner may read: the computer, the share name, the user, the server's words.
const PRIVATE: [&str; 4] = ["localhost", "Backup 2019", "asha", "server words"];

struct Set {
    place: Place,
    server: Server,
    config: tidydrive::config::Config,
    helper: FakeShares,
    share: PathBuf,
    key: String,
    owner: String,
}

impl Set {
    fn new(env: &[(&str, String)]) -> Set {
        Set::with(env, |_| {})
    }

    /// The Archive, one share with made-up files, the helper and the program.
    fn with(env: &[(&str, String)], fill: impl FnOnce(&std::path::Path)) -> Set {
        let place = Place::new();
        place.put("Kids/Asha/a.png", &noise(1, 3000));
        place.put("Photos/old.jpg", &noise(9, 2000));
        let root = place.dir.path().join("shares");
        let share = root.join(NAME);
        put_on(&share, "Photos/a.jpg", &noise(2, 5000));
        put_on(&share, "Photos/0.jpg", &noise(3, 6000));
        put_on(&share, "notes.txt", b"made-up notes\n");
        put_on(&share, "Trip 2019/Caf\u{e9} plan.pdf", &noise(4, 7000));
        fill(&share);
        let socket = place.dir.path().join("drives.sock");
        let drives_root = place.dir.path().join("drives");
        std::fs::create_dir_all(&drives_root).unwrap();
        let helper = fake_shares(&socket, &root, vec![connected(&root, NAME)], json!([]));
        let mut all_env: Vec<(&str, String)> = vec![
            ("TIDYDRIVE_SHARES_ROOT", root.display().to_string()),
            ("TIDYDRIVE_FAKE_MOUNT", share.display().to_string()),
        ];
        all_env.extend(env.iter().cloned());
        let (server, config) = serve_env(
            &place,
            "data",
            "",
            &format!(
                "{}[drives]\nsocket='{}'\nroot='{}'\n",
                safety_extra(""),
                socket.display(),
                drives_root.display()
            ),
            &all_env,
        );
        let owner = server.login();
        server.scan(&owner);
        Set {
            place,
            server,
            config,
            helper,
            share,
            key: key_of(NAME),
            owner,
        }
    }

    fn id(&self) -> String {
        format!("share:{}", self.key)
    }

    fn list(&self, cookie: &str, rel: &str) -> Reply {
        self.server.get(
            &format!(
                "/api/place/list?place={}&rel={}",
                self.id(),
                hex_of(rel.as_bytes())
            ),
            cookie,
        )
    }

    fn view(&self, cookie: &str, rel: &str) -> Reply {
        self.server.get(
            &format!(
                "/api/view?place={}&rel={}&download=1",
                self.id(),
                hex_of(rel.as_bytes())
            ),
            cookie,
        )
    }

    fn zip(&self, cookie: &str, rels: &[&str]) -> Reply {
        let things: Vec<Value> = rels
            .iter()
            .map(|r| json!({"place": self.id(), "rel": hex_of(r.as_bytes())}))
            .collect();
        self.server
            .post("/api/zip", cookie, &json!({"things": things}).to_string())
    }

    /// Plans and starts Copy to Archive of the whole share (or `pick`), and waits for its end.
    fn copy(&self, cookie: &str, pick: Option<Value>) -> Value {
        let mut ask = json!({"part": self.id()});
        if let Some(p) = pick {
            ask["pick"] = p;
        }
        let plan = self
            .server
            .post("/api/drives/plan", cookie, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let id = plan.json()["id"].as_i64().unwrap();
        let started = self
            .server
            .post("/api/drives/copy", cookie, &json!({"id": id}).to_string());
        assert_eq!(
            started.code,
            200,
            "{}",
            String::from_utf8_lossy(&started.body)
        );
        wait_copy(&self.server, cookie, id)
    }

    fn error(reply: &Reply) -> String {
        reply.json()["error"].as_str().unwrap_or("").to_string()
    }
}

fn text(reply: &Reply) -> String {
    String::from_utf8_lossy(&reply.body).into_owned()
}

/// MUST a, BT.2.2 and the role table: a share is a place to look at, preview, download, zip and
/// copy from for the owner and family; viewers get its name only; the share's own routes are
/// the owner's.
#[test]
fn every_route_of_shares_against_every_role() {
    let s = Set::new(&[]);
    let family = s.server.person(&s.owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = s.server.person(&s.owner, "Tara", "viewer", &[]);
    let viewer_some = s.server.person(&s.owner, "Neha", "viewer", &["Kids"]);
    let id = s.id();
    let a = hex_of(b"Photos/a.jpg");
    let table: Vec<(&str, String, String, [u16; 4])> = vec![
        ("GET", "/api/places".into(), String::new(), [200, 200, 200, 200]),
        ("GET", "/api/drives".into(), String::new(), [200, 200, 200, 200]),
        (
            "GET",
            format!("/api/place/list?place={id}&rel="),
            String::new(),
            [200, 200, 403, 403],
        ),
        (
            "GET",
            format!("/api/place/tree?place={id}&rel="),
            String::new(),
            [200, 200, 403, 403],
        ),
        (
            "GET",
            format!("/api/view?place={id}&rel={a}&download=1"),
            String::new(),
            [200, 200, 403, 403],
        ),
        (
            "POST",
            "/api/zip".into(),
            json!({"things": [{"place": id, "rel": a}]}).to_string(),
            // As for a drive: a viewer is told the one answer of a zip (BL.2 h).
            [200, 200, 404, 404],
        ),
        (
            "POST",
            "/api/drives/plan".into(),
            json!({"part": id}).to_string(),
            [200, 200, 403, 403],
        ),
        (
            "POST",
            "/api/shares/connect".into(),
            json!({"share": id}).to_string(),
            [200, 403, 403, 403],
        ),
        (
            "POST",
            "/api/shares/disconnect".into(),
            json!({"share": id}).to_string(),
            [200, 403, 403, 403],
        ),
        (
            "POST",
            "/api/shares/add".into(),
            json!({"name": "Spare", "host": "localhost", "share": "Spare", "user": "sam", "password": "made-up pw"})
                .to_string(),
            [200, 403, 403, 403],
        ),
        (
            "POST",
            "/api/shares/forget".into(),
            json!({"share": format!("share:{}", key_of("Spare"))}).to_string(),
            [200, 403, 403, 403],
        ),
    ];
    for (method, path, body, want) in table {
        for (who, cookie) in [&s.owner, &family, &viewer_all, &viewer_some]
            .into_iter()
            .enumerate()
        {
            let got = if method == "GET" {
                s.server.get(&path, cookie)
            } else {
                s.server.post(&path, cookie, &body)
            };
            assert_eq!(
                got.code,
                want[who],
                "{method} {path} as {who}: {}",
                text(&got)
            );
            // Connect again after Disconnect, so the next rows find it connected.
            if path == "/api/shares/disconnect" && got.code == 200 {
                s.server.post("/api/shares/connect", cookie, &body);
            }
        }
    }
    // Viewers see the share's name only, greyed.
    for cookie in [&viewer_all, &viewer_some] {
        let places = s.server.get("/api/places", cookie).json();
        let row = places["places"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id.as_str())
            .unwrap()
            .clone();
        assert_eq!(row["name"], NAME);
        assert_eq!(row["open"], false);
        assert_eq!(row["writable"], false);
    }
    let places = s.server.get("/api/places", &s.owner).json();
    let row = places["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (row["open"].clone(), row["writable"].clone()),
        (json!(true), json!(false))
    );
}

/// MUST a: the app refuses every change on a share by rule, not by the mount: with a helper that
/// says the share is writable, every change is refused in words, nothing is asked of the helper
/// but its list, and nothing on the share changes.
#[test]
fn nothing_on_a_share_is_changed_even_when_the_helper_says_it_is_writable() {
    let s = Set::new(&[]);
    s.helper.set(NAME, "read_only", json!(false));
    s.helper.set(NAME, "rw", json!(true));
    let before = files_below(&s.share);
    let id = s.id();
    let r = |p: &str| json!({"place": id, "rel": hex_of(p.as_bytes())});
    let archive = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let asks = [
        json!({"action": "rename", "things": [r("notes.txt")], "name": hex_of(b"b.txt")}),
        json!({"action": "move", "things": [r("notes.txt")], "to": archive("Photos")}),
        json!({"action": "move", "things": [archive("Photos/old.jpg")], "to": r("")}),
        json!({"action": "copy", "things": [archive("Photos/old.jpg")], "to": r("Photos")}),
        json!({"action": "copy", "things": [r("notes.txt")], "to": archive("Photos")}),
        json!({"action": "new_folder", "to": r(""), "name": hex_of(b"Spare")}),
        json!({"action": "new_file", "to": r(""), "name": hex_of(b"b.txt")}),
        json!({"action": "upload", "to": r("")}),
        json!({"action": "rename_many", "things": [r("notes.txt")], "names": [hex_of(b"b.txt")]}),
        // Ticks on a share, in every shape (safety round 1, SHOULD 3).
        json!({"action": "move", "pick": {"base": r(""), "include": [r("notes.txt")]}, "to": archive("Photos")}),
        json!({"action": "copy", "pick": {"base": r(""), "include": [r("Photos")], "exclude": [r("Photos/a.jpg")]}, "to": archive("Photos")}),
        json!({"action": "rename", "pick": {"base": archive(""), "include": [r("notes.txt")]}, "name": hex_of(b"b.txt")}),
    ];
    for ask in asks {
        let got = s.server.post("/api/files/plan", &s.owner, &ask.to_string());
        assert!(matches!(got.code, 403 | 409), "{ask}: {}", text(&got));
        let words = Set::error(&got);
        assert!(words.contains("Nothing was changed."), "{ask}: {words}");
        assert!(!words.contains("Plans are refused"), "{words}");
    }
    let del = s.server.post(
        "/api/cleanup/plan",
        &s.owner,
        &json!({"ask": {"kind": "things", "things": [r("notes.txt")]}, "days": 30}).to_string(),
    );
    assert_eq!(del.code, 409, "{}", text(&del));
    assert!(
        Set::error(&del).ends_with("Nothing was changed."),
        "{}",
        text(&del)
    );
    for (route, body) in [
        ("/api/drives/allow-changes", json!({"part": id})),
        ("/api/drives/read-only", json!({"part": id})),
        ("/api/drives/eject", json!({"disk": id})),
        ("/api/drives/scan", json!({"part": id})),
    ] {
        let got = s.server.post(route, &s.owner, &body.to_string());
        assert_eq!(got.code, 409, "{route}: {}", text(&got));
        assert!(Set::error(&got).ends_with('.'), "{route}");
    }
    let inside = s
        .server
        .get(&format!("/api/drives/inside?part={id}&folder="), &s.owner);
    assert_eq!(inside.code, 409, "{}", text(&inside));
    assert_eq!(
        files_below(&s.share),
        before,
        "nothing on the share changed"
    );
    let ops = s.helper.ops();
    assert!(
        ops.iter().all(|o| o == "list" || o == "share_details"),
        "the helper was asked {ops:?}"
    );
}

/// MUST d: the password is typed once, sent over the socket, and kept nowhere in the program:
/// not in the database, History, the log, a job row, an error text or the process list. One
/// with spaces, quotes, a comma and an equals sign reaches the helper exactly; a wrong one
/// says so without repeating it.
#[test]
fn a_share_password_is_never_kept_or_said() {
    let s = Set::new(&[]);
    let pw = "Made up, \"pw\" = 'x' 1";
    let add = json!({"name": "Spare", "host": "localhost", "share": "Spare", "user": "sam", "password": pw});
    let got = s.server.post("/api/shares/add", &s.owner, &add.to_string());
    assert_eq!(got.code, 200, "{}", text(&got));
    assert!(!text(&got).contains("Made up"));
    let sent = s
        .helper
        .asked
        .lock()
        .unwrap()
        .iter()
        .find(|r| r["op"] == "add_share")
        .cloned()
        .unwrap();
    assert_eq!(
        sent["password"], pw,
        "the password reached the helper exactly"
    );
    // A wrong one: refused in words, the password not in them.
    let wrong = json!({"name": "Spare 2", "host": "localhost", "share": "Spare", "user": "sam", "password": "wrong"});
    let got = s
        .server
        .post("/api/shares/add", &s.owner, &wrong.to_string());
    assert_eq!(got.code, 409, "{}", text(&got));
    assert!(Set::error(&got).contains("Wrong user name or password"));
    assert!(Set::error(&got).ends_with("Nothing was changed."));
    // A body that cannot be read: fixed words, never a piece of the body.
    let broken = format!("{{\"name\":\"x\",\"password\":\"{pw}\"");
    let got = s.server.post("/api/shares/add", &s.owner, &broken);
    assert_eq!(got.code, 400);
    assert!(!text(&got).contains("Made up"));
    // Nowhere on disk: the data folder (database, History, logs, lists), the config, the log.
    for f in all_files(s.place.dir.path()) {
        if f.starts_with(&s.share) {
            continue;
        }
        let bytes = std::fs::read(&f).unwrap_or_default();
        assert!(
            !bytes.windows(7).any(|w| w == b"Made up"),
            "the password is in {}",
            f.display()
        );
    }
    // Not in the process list: the program's command line and environment.
    let pid = s.server.child.id();
    for what in ["cmdline", "environ"] {
        let bytes = std::fs::read(format!("/proc/{pid}/{what}")).unwrap_or_default();
        assert!(!bytes.windows(7).any(|w| w == b"Made up"), "{what}");
    }
    // History says the share was added, by its display name only.
    let history = s.server.get("/api/history", &s.owner).json();
    let lines: Vec<&Value> = history["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "share")
        .collect();
    assert_eq!(lines.len(), 1, "{history}");
    for word in ["localhost", "sam"] {
        assert!(!lines[0].to_string().contains(word), "{}", lines[0]);
    }
}

fn all_files(top: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![top.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let t = e.file_type().unwrap();
            if t.is_dir() {
                todo.push(e.path());
            } else if t.is_file() {
                out.push(e.path());
            }
        }
    }
    out
}

/// MUST e: a link on a share is shown as a link and never opened, listed through, previewed,
/// zipped or copied.
/// Nothing but a link: no file was found, and that is no word that the share may be wiped.
#[test]
fn a_share_of_links_only_is_not_said_to_hold_nothing_new() {
    let s = Set::with(&[], |share| {
        for e in std::fs::read_dir(share).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                std::fs::remove_dir_all(path).unwrap();
            } else {
                std::fs::remove_file(path).unwrap();
            }
        }
        std::os::unix::fs::symlink("/etc/hostname", share.join("link-out")).unwrap();
    });
    let job = s.copy(&s.owner, None);
    let said = job["message"].as_str().unwrap();
    assert!(said.contains("No files were found on"), "{said}");
    assert!(said.contains("do not wipe it"), "{said}");
    assert!(said.contains("link was not followed"), "{said}");
}

#[test]
fn a_link_on_a_share_is_never_followed() {
    let s = Set::with(&[], |share| {
        std::os::unix::fs::symlink("Photos", share.join("Photos-link")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", share.join("link-out")).unwrap();
    });
    let top = s.list(&s.owner, "").json();
    let kinds: std::collections::HashMap<String, String> = top["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap().into(),
                r["kind"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(kinds["Photos-link"], "link");
    assert_eq!(kinds["link-out"], "link");
    for rel in ["Photos-link", "Photos-link/a.jpg", "link-out"] {
        let got = s.list(&s.owner, rel);
        assert_eq!(got.code, 409, "{rel}: {}", text(&got));
        let got = s.view(&s.owner, rel);
        assert_eq!(got.code, 409, "{rel}: {}", text(&got));
    }
    // The zip leaves the links out, and says so.
    let made = s.zip(&s.owner, &[""]);
    assert_eq!(made.code, 200, "{}", text(&made));
    assert_eq!(made.json()["left"], 2, "{}", text(&made));
    // Copy to Archive copies no link and nothing through one.
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 4, "{job}");
    // It says so, and names each: what a link leads to may be nowhere else.
    let said = job["message"].as_str().unwrap();
    assert!(said.contains("2 links were not followed"), "{said}");
    assert!(!said.contains("passed by"), "{said}");
    let list = not_copied(&s, &job);
    for link in ["Photos-link,", "link-out,"] {
        assert!(list.contains(&format!("{link}\"a link")), "{list}");
    }
}

/// MUST f (P 1 to 5), MUST g: a share that stops answering mid-list, mid-preview, mid-zip and
/// mid-copy: each answers within its limit with the plain words, the slot is free again, the
/// helper is asked to close the share, no new work starts on it until it is connected again,
/// and pages keep working.
#[test]
fn a_share_that_stops_answering_never_holds_anything() {
    let stall = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    let stall_path = stall.to_path_buf();
    std::fs::remove_file(&stall_path).unwrap();
    let s = Set::new(&[
        ("TIDYDRIVE_SHARE_LIMIT_MS", "1500".into()),
        ("TIDYDRIVE_SHARE_STALL", stall_path.display().to_string()),
    ]);
    let words = format!("{NAME} stopped answering. Nothing was changed there.");
    let stalled = |what: &str| std::fs::write(&stall_path, what).unwrap();
    let freed = || {
        let _ = std::fs::remove_file(&stall_path);
    };
    let reconnect = || {
        freed();
        let got = s.server.post(
            "/api/shares/connect",
            &s.owner,
            &json!({"share": s.id()}).to_string(),
        );
        assert_eq!(got.code, 200, "{}", text(&got));
    };
    let timed = |f: &dyn Fn() -> Reply| {
        let t0 = Instant::now();
        let r = f();
        (r, t0.elapsed())
    };
    // Mid-list.
    stalled("list");
    let (got, took) = timed(&|| s.list(&s.owner, "Photos"));
    assert_eq!(got.code, 409, "{}", text(&got));
    assert_eq!(Set::error(&got), words);
    assert!(took < Duration::from_secs(6), "{took:?}");
    // No new work on it now, not even a quick look, until it is connected again.
    freed();
    let got = s.list(&s.owner, "");
    assert_eq!(Set::error(&got), words);
    let drives = s.server.get("/api/drives", &s.owner).json();
    assert_eq!(drives["shares"][0]["state"], "stopped", "{drives}");
    assert_eq!(drives["shares"][0]["words"], "Stopped answering");
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        s.helper.ops().contains(&"disconnect".to_string()),
        "{:?}",
        s.helper.ops()
    );
    reconnect();
    assert_eq!(s.list(&s.owner, "Photos").code, 200);
    // Mid-preview: the first block of the file does not come.
    stalled("block");
    let (got, took) = timed(&|| s.view(&s.owner, "Photos/a.jpg"));
    assert_eq!(got.code, 409, "{}", text(&got));
    assert_eq!(Set::error(&got), words);
    assert!(took < Duration::from_secs(6), "{took:?}");
    // The stream slot came back: this login's two streams are both free again (code round 1,
    // SHOULD 4 b).
    reconnect();
    let big = s.place.root().join("Photos/big.bin");
    std::fs::write(&big, noise(12, 8 << 20)).unwrap();
    let hold = |n: usize| -> Vec<(u16, std::net::TcpStream)> {
        (0..n)
            .map(|_| {
                use std::io::{Read, Write};
                let mut c = std::net::TcpStream::connect(("127.0.0.1", s.server.port)).unwrap();
                write!(
                    c,
                    "GET /api/view?place=archive&rel={}&download=1 HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\n\r\n",
                    hex_of(b"Photos/big.bin"),
                    s.server.host(),
                    s.owner
                )
                .unwrap();
                let mut head = [0u8; 12];
                c.read_exact(&mut head).unwrap();
                let code = String::from_utf8_lossy(&head[9..12]).parse().unwrap();
                (code, c)
            })
            .collect()
    };
    let held = hold(2);
    assert_eq!(held.iter().map(|h| h.0).collect::<Vec<_>>(), vec![200, 200]);
    drop(held);
    std::fs::remove_file(&big).unwrap();
    // Mid-zip: the count works, the stream's first block does not come; the zip ends broken
    // within the limit.
    let made = s.zip(&s.owner, &["Photos"]);
    assert_eq!(made.code, 200, "{}", text(&made));
    let token = made.json()["token"].as_str().unwrap().to_string();
    stalled("block");
    let (got, took) = timed(&|| s.server.get(&format!("/api/zip/{token}"), &s.owner));
    assert!(took < Duration::from_secs(6), "{took:?}");
    assert!(
        got.body.len() < 11_000,
        "the zip did not hold the files: {}",
        got.body.len()
    );
    reconnect();
    // Mid-copy: the listing works, the first block does not come. The copy ends stopped (never
    // done), in the share's words, and nothing of it is left in the Archive.
    stalled("block");
    let t0 = Instant::now();
    let job = s.copy(&s.owner, None);
    assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(job["message"].as_str().unwrap().contains(&words), "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("Nothing was copied."),
        "{job}"
    );
    // The stuck reads are counted for doctor: `shares_stuck` is how many are stuck now, so it
    // is read while the share still does not answer (planning CD.3: read after freed(), the
    // left-behind read may already have ended, and the page load writes 0).
    assert_eq!(s.server.get("/api/drives", &s.owner).code, 200);
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let stuck: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key='shares_stuck'",
            [],
            |r| r.get(0),
        )
        .ok();
    let stuck: i64 = stuck.unwrap().parse().unwrap();
    assert!(stuck >= 1, "{stuck}");
    drop(conn);
    freed();
    // Pages keep working meanwhile and after.
    let t0 = Instant::now();
    assert_eq!(s.server.get("/api/places", &s.owner).code, 200);
    assert!(t0.elapsed() < Duration::from_secs(2));
    // No part-file of the copy is left anywhere in the Archive.
    let left: Vec<PathBuf> = all_files(&s.place.root())
        .into_iter()
        .filter(|p| p.to_string_lossy().contains(".tidydrive-part-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    // History says it, by the share's display name only.
    // Not a job's line: a page or the worker writes it, whichever took the news first, and the
    // worker can be about to.
    let says = format!("{NAME} stopped answering.");
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let history = s.server.get("/api/history", &s.owner).json().to_string();
        if history.contains(&says) {
            break;
        }
        assert!(Instant::now() < end, "{history}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// T11: the line of a share that stopped answering is kept while the index cannot be opened, and
/// written at a later look.
#[test]
fn the_line_of_a_share_that_stopped_waits_for_the_index() {
    let stall = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    std::fs::remove_file(&stall).unwrap();
    let s = Set::new(&[
        ("TIDYDRIVE_SHARE_LIMIT_MS", "1500".into()),
        ("TIDYDRIVE_SHARE_STALL", stall.display().to_string()),
        ("TIDYDRIVE_FAILSTEP", "share_lines_open:1".into()),
    ]);
    std::fs::write(&stall, "list").unwrap();
    assert_eq!(s.list(&s.owner, "Photos").code, 409);
    std::fs::remove_file(&stall).unwrap();
    let says = format!("{NAME} stopped answering.");
    // It is tried again after 10 seconds.
    let end = Instant::now() + Duration::from_secs(25);
    loop {
        let history = s.server.get("/api/history", &s.owner).json().to_string();
        if history.contains(&says) {
            assert_eq!(history.matches(&says).count(), 1, "{history}");
            break;
        }
        assert!(Instant::now() < end, "no line: {history}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// MUST g: a share copy stuck on a computer that stopped answering holds the one worker no
/// longer than one limit: an Archive job behind it runs, and the copy row is stopped, so a
/// deploy's busy check is not held.
#[test]
fn a_stuck_share_copy_holds_up_no_other_job_and_no_busy_check() {
    let stall = std::env::temp_dir().join(format!("td-stall-{}", std::process::id()));
    let _ = std::fs::remove_file(&stall);
    let s = Set::new(&[
        ("TIDYDRIVE_SHARE_LIMIT_MS", "2000".into()),
        ("TIDYDRIVE_SHARE_STALL", stall.display().to_string()),
    ]);
    std::fs::write(&stall, "block").unwrap();
    let plan = s
        .server
        .post(
            "/api/drives/plan",
            &s.owner,
            &json!({"part": s.id()}).to_string(),
        )
        .json();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        s.server
            .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    // An Archive scan asked while the copy waits on the share: it runs once the copy ends.
    let t0 = Instant::now();
    let r = s.server.post("/api/scan/start", &s.owner, "{}");
    assert_eq!(
        r.code,
        200,
        "a scan asked behind the stuck copy: {}",
        text(&r)
    );
    let job = wait_copy(&s.server, &s.owner, id);
    assert_eq!(job["state"], "stopped", "{job}");
    s.server
        .wait_for(&s.owner, "/api/progress", |p| p["state"] == "done");
    assert!(t0.elapsed() < Duration::from_secs(30), "{:?}", t0.elapsed());
    let _ = std::fs::remove_file(&stall);
    // The busy check of the deploy and undo scripts counts nothing.
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let busy: i64 = conn
        .query_row(
            "SELECT count(*) FROM drive_copies WHERE state IN ('waiting','running','stopping')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(busy, 0);
}

/// MUST h (P 6, 7): the caps of a walk on a share end it, told by place: a zip is refused in
/// the words, a copy ends stopped at the limit with what it copied kept, never done.
#[test]
fn a_walk_on_a_share_ends_at_its_caps_in_words() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "3,50,1000".into())], |share| {
        put_on(share, "Spare/d/d/d/d/deep.txt", b"made-up bottom");
    });
    let made = s.zip(&s.owner, &[""]);
    assert_eq!(made.code, 409, "{}", text(&made));
    let words = Set::error(&made);
    assert!(
        words.starts_with("Stopped at Spare/d/d/d: too deep"),
        "{words}"
    );
    assert!(words.contains("Tick a smaller folder."), "{words}");
    // Copy to Archive passes the too-deep folder by, names it, and goes on with the rest of the
    // share; it ends stopped at a limit, never done (safety round 1, MUST 2).
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "stopped", "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains("1 folder was passed by: too deep"),
        "{message}"
    );
    assert!(message.contains("tick a smaller folder"), "{message}");
    assert_eq!(job["copied"], 4, "{job}");
    let lists = not_copied(&s, &job);
    assert!(lists.contains("Spare/d/d/d/,too deep"), "{lists}");
    // The Plan of a choice that holds the loop is refused before anything starts (question 5).
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Spare")], "exclude": []}})
            .to_string(),
    );
    assert_eq!(plan.code, 409, "{}", text(&plan));
    let words = Set::error(&plan);
    assert!(words.contains("is too deep"), "{words}");
    assert!(
        words.ends_with("Nothing was copied. Tick a smaller folder."),
        "{words}"
    );
    // A copy of what is chosen walks only that part: the deep folder is never entered.
    let job = s.copy(
        &s.owner,
        Some(json!({"include": [hex_of(b"Photos")], "exclude": []})),
    );
    assert_eq!(job["state"], "done", "{job}");
    // The folder count cap too.
    drop(s);
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "64,3,1000".into())], |share| {
        for i in 0..5 {
            put_on(share, &format!("Keep/{i}/a.txt"), b"x");
        }
    });
    let made = s.zip(&s.owner, &[""]);
    assert_eq!(made.code, 409, "{}", text(&made));
    assert!(
        Set::error(&made).contains("more than 3 folders"),
        "{}",
        text(&made)
    );
    // The folder cap ends the walk: every folder never looked at is named (safety MUST 2).
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("more than 3 folders"),
        "{job}"
    );
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("were not looked at"),
        "{job}"
    );
    let lists = not_copied(&s, &job);
    assert!(lists.contains(",not looked at"), "{lists}");
}

/// The list of files not copied of a copy into its own new folder.
fn not_copied(s: &Set, job: &Value) -> String {
    let at = s
        .place
        .root()
        .join(job["target"].as_str().unwrap())
        .join("not-copied.csv");
    std::fs::read_to_string(&at).unwrap_or_else(|_| {
        text(&s.server.get(
            &format!("/api/drives/copy/{}/list/not-copied", job["id"]),
            &s.owner,
        ))
    })
}

/// Code round 1, MUST 1: one file of a share that fails (EIO here) while the share answers is
/// that file's problem: listed with its reason, and the copy goes on and ends done.
#[test]
fn one_bad_file_on_a_share_is_listed_and_the_copy_goes_on() {
    let s = Set::new(&[("TIDYDRIVE_SHARE_FAIL", "0.jpg:5".into())]);
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 3, "{job}");
    assert_eq!(job["failed"], 1, "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(!message.contains("stopped answering"), "{message}");
    assert!(not_copied(&s, &job).contains("Photos/0.jpg"));
}

/// Code round 1, MUST 1, and planning question 2: while another share's stuck reads hold every
/// share read slot (at most 8, never more), a copy from a healthy share is never said to have
/// stopped answering: it waits for a slot, bounded, and ends in the words of a full table.
#[test]
fn a_full_table_of_share_reads_is_never_said_to_be_a_share_that_stopped() {
    let stall = std::env::temp_dir().join(format!("td-stall-busy-{}", std::process::id()));
    let _ = std::fs::remove_file(&stall);
    let s = Set::with(
        &[
            ("TIDYDRIVE_SHARE_LIMIT_MS", "4000".into()),
            ("TIDYDRIVE_SHARE_DELAY_MS", "300".into()),
            ("TIDYDRIVE_SHARE_STALL", stall.display().to_string()),
        ],
        |share| put_on(share, "Video/big.bin", &noise(11, 12 << 20)),
    );
    // A second share whose every read hangs.
    let other = connected(&s.helper.root, "Spare");
    s.helper.shares.lock().unwrap().push(other);
    s.helper.set("Spare", "state", json!("connected"));
    std::fs::write(&stall, format!("key={}", key_of("Spare"))).unwrap();
    // A copy of the healthy share's slow file runs.
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Video")], "exclude": []}})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let id = plan.json()["id"].as_i64().unwrap();
    s.server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    std::thread::sleep(Duration::from_millis(1000));
    // Ten looks at the other share: at most 8 share reads run at once; they hang.
    let spare = format!("share:{}", key_of("Spare"));
    let held: Vec<_> = (0..10)
        .map(|_| {
            let port = s.server.port;
            let cookie = s.owner.clone();
            let path = format!("/api/place/list?place={spare}&rel=");
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(c, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n").unwrap();
                let mut out = String::new();
                let _ = c.read_to_string(&mut out);
                out
            })
        })
        .collect();
    let job = wait_copy(&s.server, &s.owner, id);
    let message = job["message"].as_str().unwrap_or("").to_string();
    assert!(
        !message.contains(&format!("{NAME} stopped answering")),
        "{job}"
    );
    assert!(
        job["state"] == "done" || message.contains("Too many looks at shares at once"),
        "{job}"
    );
    let answers: Vec<String> = held.into_iter().map(|h| h.join().unwrap()).collect();
    let refused = answers
        .iter()
        .filter(|a| a.contains("Too many looks at shares at once"))
        .count();
    assert!(refused >= 1, "never more than 8 at once: {answers:?}");
    let stuck = s.server.get("/api/drives", &s.owner).json()["sharesStuck"]
        .as_i64()
        .unwrap_or(0);
    assert!((1..=8).contains(&stuck), "{stuck}");
    let _ = std::fs::remove_file(&stall);
}

/// Safety round 1, SHOULD 5: Stop pressed in the middle of a long file of a slow share ends
/// the copy within a few blocks, with no part-file left.
#[test]
fn stop_in_the_middle_of_a_slow_shares_file_ends_the_copy() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_DELAY_MS", "300".into())], |share| {
        put_on(share, "Video/big.bin", &noise(11, 12 << 20));
    });
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Video")], "exclude": []}})
            .to_string(),
    );
    let id = plan.json()["id"].as_i64().unwrap();
    s.server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    std::thread::sleep(Duration::from_millis(1500));
    let t0 = Instant::now();
    s.server.post(
        "/api/drives/stop",
        &s.owner,
        &json!({"part": s.id()}).to_string(),
    );
    let job = wait_copy(&s.server, &s.owner, id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert_eq!(job["copied"], 0, "{job}");
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    let left: Vec<PathBuf> = all_files(&s.place.root())
        .into_iter()
        .filter(|p| p.to_string_lossy().contains(".tidydrive-part-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// MUST i: a share's folder that is not on the device the helper says (swapped under the
/// program) is refused, and a copy Planned on one mount never reads another.
#[test]
fn a_share_swapped_under_the_program_is_refused() {
    let s = Set::new(&[]);
    assert_eq!(s.list(&s.owner, "").code, 200);
    let dev = dev_of(&s.share);
    s.helper.set(NAME, "dev", json!("0:4242"));
    let got = s.list(&s.owner, "");
    assert_eq!(got.code, 409, "{}", text(&got));
    assert!(Set::error(&got).contains("swapped"), "{}", text(&got));
    s.helper.set(NAME, "dev", json!(dev));
    assert_eq!(s.list(&s.owner, "").code, 200);
    // A Plan made on one mount of the share, started after it was mounted again (another
    // device): stopped before anything is read, never done.
    let plan = s
        .server
        .post(
            "/api/drives/plan",
            &s.owner,
            &json!({"part": s.id()}).to_string(),
        )
        .json();
    let id = plan["id"].as_i64().unwrap();
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let planned: Option<i64> = conn
        .query_row(
            "SELECT source_dev FROM drive_copies WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(planned.is_some(), "the Plan keeps the share's device");
    conn.execute(
        // Another mount of the share, told by the kernel's mount id even when the anonymous
        // device number is handed out again (code round 1, SHOULD 3).
        "UPDATE drive_copies SET source_mnt=source_mnt+1 WHERE id=?1",
        [id],
    )
    .unwrap();
    assert_eq!(
        s.server
            .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    let job = wait_copy(&s.server, &s.owner, id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert_eq!(job["copied"], 0);
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("connected again since the Plan"),
        "{job}"
    );
}

/// MUST j and ruling BT.2.5: the share row says its state in plain words; family and viewers
/// read its display name and state only, even from an older helper that sends more; the owner
/// reads the details from the owner-only ask.
#[test]
fn only_the_owner_reads_a_shares_computer_share_and_user() {
    let s = Set::new(&[]);
    *s.helper.old_shape.lock().unwrap() = true;
    std::thread::sleep(Duration::from_millis(1100));
    let family = s.server.person(&s.owner, "Asha", "family", &["Kids/Asha"]);
    let viewer = s.server.person(&s.owner, "Tara", "viewer", &[]);
    for cookie in [&family, &viewer] {
        for route in ["/api/drives", "/api/places"] {
            let got = text(&s.server.get(route, cookie));
            for word in PRIVATE {
                assert!(!got.contains(word), "{route} shows {word}: {got}");
            }
            assert!(got.contains(NAME), "{got}");
        }
    }
    let drives = s.server.get("/api/drives", &s.owner).json();
    let row = &drives["shares"][0];
    assert_eq!(row["name"], NAME);
    assert_eq!(row["words"], "Connected");
    assert_eq!(row["details"]["host"], "localhost");
    assert_eq!(row["details"]["user"], "asha");
    for (state, words) in [
        ("not-reachable", "Not reachable"),
        ("wrong-password", "Wrong name or password"),
        ("too-old", "Old kind of sharing"),
        ("refused", "Refused the connection"),
    ] {
        s.helper.set(NAME, "state", json!(state));
        let got = s.server.get("/api/drives", &family).json();
        assert_eq!(got["shares"][0]["words"], words, "{got}");
    }
}

/// MUST k: Copy to Archive from a share keeps every rule of a copy from a drive: the fingerprint
/// decides, nothing is overwritten (" (2)"), and nothing is ever reused from a copy before.
#[test]
fn copy_from_a_share_follows_the_drive_rules() {
    let s = Set::new(&[]);
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 4, "{job}");
    let target = job["target"].as_str().unwrap().to_string();
    assert!(target.starts_with(&format!("Drives/{NAME}/")), "{target}");
    let copied = s.place.root().join(&target).join("Photos/a.jpg");
    assert_eq!(std::fs::read(&copied).unwrap(), noise(2, 5000));
    // Again: everything is in the Archive by fingerprint, nothing is copied twice.
    s.server.scan_when_free(&s.owner);
    let again = s.copy(&s.owner, None);
    assert_eq!(again["state"], "done", "{again}");
    assert_eq!(again["copied"], 0, "{again}");
    assert_eq!(again["skipped"], 4, "{again}");
    // A changed file whose size and time stay is read again (fingerprints of a share are never
    // reused): it arrives, and the copy that was there stays.
    s.server.scan_when_free(&s.owner);
    let a = s.share.join("Photos/a.jpg");
    let mtime = std::fs::metadata(&a).unwrap().modified().unwrap();
    std::fs::write(&a, noise(7, 5000)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let third = s.copy(&s.owner, None);
    assert_eq!(third["state"], "done", "{third}");
    assert_eq!(third["copied"], 1, "{third}");
    assert_eq!(
        std::fs::read(&copied).unwrap(),
        noise(2, 5000),
        "never overwritten"
    );
}

/// After the merge on T8 (planning BT.2 ruling 11; the T9 plan, section 2, places/list.rs):
/// T8's words of a drive's last scan ("in the Archive", "new", and where) come from
/// `drive_notes`, taken by drive key only. A share's rows never get them, not even after a done
/// Copy to Archive of the share has listed every file of it.
#[test]
fn a_share_listing_never_gets_a_drives_scan_words() {
    let s = Set::new(&[]);
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
    for rel in ["", "Photos"] {
        let got = s.list(&s.owner, rel);
        assert_eq!(got.code, 200, "{}", text(&got));
        let rows = got.json()["rows"].clone();
        assert!(!rows.as_array().unwrap().is_empty(), "{rows}");
        for row in rows.as_array().unwrap() {
            assert!(
                row.get("note").is_none() && row.get("where").is_none(),
                "{row}"
            );
        }
    }
}

/// MUST n: without share support on the host the page can say so: no `shares` in the helper's
/// list.
#[test]
fn shares_not_set_up_is_said_and_nothing_else_changes() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 100));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "b.jpg", &noise(2, 1000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &[("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    );
    let owner = server.login();
    let list = server.get("/api/drives", &owner).json();
    assert_eq!(list["sharesReady"], false, "{list}");
    assert_eq!(list["drives"][0]["parts"][0]["label"], "Test Drive");
    let got = server.post(
        "/api/shares/add",
        &owner,
        &json!({"name": "Spare", "host": "localhost", "share": "Spare", "user": "sam", "password": "made-up"})
            .to_string(),
    );
    assert_eq!(got.code, 409);
    assert_eq!(
        got.json()["error"],
        "Windows shares are not set up on the server yet. Nothing was changed."
    );
}

/// The plan's section 6 A 4 and P 9: a share copy cut by a restart is never resumed: at start
/// it ends stopped, and nothing on the share is read.
#[test]
fn a_share_copy_cut_by_a_restart_ends_stopped_and_reads_nothing() {
    let s = Set::new(&[]);
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO drive_copies(id,scan,drive,part,label,path,who,who_key,state,target,created,files,bytes)
         VALUES(77,0,?1,?1,?2,'/srv/shares/x','Sam','','running',X'44726976657320',?3,1,1)",
        rusqlite::params![s.id(), NAME, tidydrive::db::now()],
    )
    .unwrap();
    // Its part-file in the Archive, written down with the job, and a whole copied file beside
    // it (safety round 1, SHOULD 7): the part-file goes, by name, device and inode; the file stays.
    s.place.put("Drives/x/.tidydrive-part-drive-77-1", b"half");
    s.place.put("Drives/x/a.jpg", b"whole");
    let part = s.place.root().join("Drives/x/.tidydrive-part-drive-77-1");
    let meta = std::fs::metadata(&part).unwrap();
    use std::os::unix::fs::MetadataExt;
    conn.execute(
        "UPDATE drive_copies SET target=?1, part_name=?2, part_dev=?3, part_ino=?4, part_dir=?1,
                gaps='{\"count\":4,\"names\":[\"a.doc\",\"b.doc\",\"c.doc\"]}' WHERE id=77",
        rusqlite::params![
            b"Drives/x".to_vec(),
            b".tidydrive-part-drive-77-1".to_vec(),
            meta.dev() as i64,
            meta.ino() as i64
        ],
    )
    .unwrap();
    // The shares folder cannot be read at all: a read would fail the test's own way.
    let root = s.share.parent().unwrap().to_path_buf();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
    let key = s.key.clone();
    let Set {
        server, place: _p, ..
    } = s;
    drop(server);
    let (server2, _) = serve_env(
        &_p,
        "data",
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            _p.dir.path().join("drives.sock.2").display(),
            _p.dir.path().join("drives").display()
        ),
        &[("TIDYDRIVE_SHARES_ROOT", root.display().to_string())],
    );
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let (state, message): (String, String) = conn
            .query_row(
                "SELECT state,message FROM drive_copies WHERE id=77",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        if state == "stopped" {
            assert!(message.starts_with("TidyDrive restarted."), "{message}");
            // What it had found to be perhaps not whole is still said (part 6, review 2, S2).
            assert!(
                message.contains(
                    "4 files have long parts that are nothing but zeros: a.doc, b.doc, c.doc and 1 more."
                ),
                "{message}"
            );
            break;
        }
        assert!(Instant::now() < end, "{state}");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !_p.root()
            .join("Drives/x/.tidydrive-part-drive-77-1")
            .exists()
    );
    assert_eq!(
        std::fs::read(_p.root().join("Drives/x/a.jpg")).unwrap(),
        b"whole"
    );
    // And History ends the copy's line (code round 1, SHOULD 5).
    // The start writes the line first, and the state read above only then: it is there at once.
    let lines: String = conn
        .prepare("SELECT text FROM history")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|t| t.unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        lines.contains("Copy to Archive stopped: TidyDrive restarted."),
        "{lines}"
    );
    // The line names its share, as the program-stop line does (code round 2, NIT R2-1).
    let detail: String = conn
        .query_row(
            "SELECT detail FROM history WHERE text LIKE 'Copy to Archive stopped: TidyDrive restarted.%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(detail.contains(&format!("\"share\":\"{key}\"")), "{detail}");
    drop(server2);
}

/// Ruling BT.2.9, a gate test: TidyDrive stopped while a share copy waits on a computer that
/// stopped answering ends at once, never held by the share, and the copy row is stopped, so
/// the busy check of a deploy or an undo is not held.
#[test]
fn tidydrive_stops_at_once_while_a_share_copy_waits_on_a_stopped_computer() {
    let stall = std::env::temp_dir().join(format!("td-stall-stop-{}", std::process::id()));
    std::fs::write(&stall, "block").unwrap();
    let s = Set::new(&[
        ("TIDYDRIVE_SHARE_LIMIT_MS", "60000".into()),
        ("TIDYDRIVE_SHARE_STALL", stall.display().to_string()),
    ]);
    let plan = s
        .server
        .post(
            "/api/drives/plan",
            &s.owner,
            &json!({"part": s.id()}).to_string(),
        )
        .json();
    let id = plan["id"].as_i64().unwrap();
    s.server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let state = || -> String {
        conn.query_row("SELECT state FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let end = Instant::now() + Duration::from_secs(10);
    while state() != "running" {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    let Set { mut server, .. } = s;
    let pid = server.child.id() as i32;
    let t0 = Instant::now();
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid).unwrap(),
        rustix::process::Signal::TERM,
    )
    .unwrap();
    let mut ended = None;
    while t0.elapsed() < Duration::from_secs(90) {
        if let Some(st) = server.child.try_wait().unwrap() {
            ended = Some(st);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let took = t0.elapsed();
    let _ = std::fs::remove_file(&stall);
    assert!(ended.is_some(), "TidyDrive did not stop within 90 s");
    println!(
        "TidyDrive stopped {:.1} s after TERM, a share read still stuck",
        took.as_secs_f64()
    );
    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_eq!(state(), "stopped");
    // It never goes on, so its lists are written at the stop (part 6, review 3, N3): in its
    // folder, or in the data folder if none was made.
    let target: Vec<u8> = conn
        .query_row("SELECT target FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    let kept = tidydrive::drive_copy::list_path(&s.config, id).join("copied.csv");
    let there = s
        .place
        .root()
        .join(String::from_utf8(target).unwrap())
        .join("copied.csv");
    assert!(
        kept.exists() || there.exists(),
        "no lists: {kept:?} {there:?}"
    );
}

/// Code round 1, SHOULD 4 a: no fingerprint of a share is ever reused: a second copy of the
/// unchanged share reads every file again (here every block read hangs, so it must end
/// stopped; with fingerprints reused it would read nothing and end done).
#[test]
fn a_second_copy_of_an_unchanged_share_reads_every_file_again() {
    let stall = std::env::temp_dir().join(format!("td-stall-reuse-{}", std::process::id()));
    let _ = std::fs::remove_file(&stall);
    let s = Set::new(&[
        ("TIDYDRIVE_SHARE_LIMIT_MS", "1500".into()),
        ("TIDYDRIVE_SHARE_STALL", stall.display().to_string()),
    ]);
    let first = s.copy(&s.owner, None);
    assert_eq!(first["state"], "done", "{first}");
    s.server.scan_when_free(&s.owner);
    std::fs::write(&stall, "block").unwrap();
    let again = s.copy(&s.owner, None);
    let _ = std::fs::remove_file(&stall);
    assert_eq!(again["state"], "stopped", "{again}");
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .contains("stopped answering"),
        "{again}"
    );
}

/// Safety round 2, MUST 3: a folder on a share that cannot be read (no permission to open it)
/// and a name in a folder that cannot be looked at, beside readable ones, are never passed by
/// in silence: each is named in the list of files not copied ("could not be read; not
/// copied"), counted in the job's words, and the rest of the share is copied.
#[test]
fn a_folder_on_a_share_that_cannot_be_read_is_named_never_passed_by_in_silence() {
    use std::os::unix::fs::PermissionsExt;
    let s = Set::with(
        &[("TIDYDRIVE_SHARE_STAT_FAIL", "odd.txt:5".into())],
        |share| {
            put_on(share, "Locked/inside.txt", b"made-up locked");
            put_on(share, "Peek/hidden.txt", b"made-up hidden");
            // One name whose look fails (EIO) while its folder reads.
            put_on(share, "Odd/odd.txt", b"made-up odd");
            put_on(share, "Odd/fine.txt", b"made-up fine");
        },
    );
    let set_mode = |rel: &str, mode: u32| {
        std::fs::set_permissions(s.share.join(rel), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    // No permission at all: the folder cannot be opened. Read but not search: it cannot be
    // listed either.
    set_mode("Locked", 0o000);
    set_mode("Peek", 0o444);
    let job = s.copy(&s.owner, None);
    set_mode("Locked", 0o755);
    set_mode("Peek", 0o755);
    // The readable files arrive.
    assert_eq!(job["copied"], 5, "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains("3 folders or files could not be read on the share"),
        "{message}"
    );
    // Planning, 20 Dec 12:32, ruling 1 changed these words (they now come first).
    assert!(message.contains("see the not-copied list"), "{message}");
    let lists = not_copied(&s, &job);
    assert!(lists.contains("Locked/,could not be read"), "{lists}");
    assert!(lists.contains("Peek/,could not be read"), "{lists}");
    assert!(lists.contains("Odd/odd.txt,could not be read"), "{lists}");
}

/// Planning's ruling on round 1 question 1 (b): a copy whose walk meets the folder cap ends
/// there, and its words count the folders never looked at and name the first of them; every
/// one is in the list of files not copied.
#[test]
fn a_copy_at_a_walk_cap_names_the_first_folders_not_looked_at_in_its_words() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "64,3,1000".into())], |share| {
        for i in 0..5 {
            put_on(share, &format!("Keep/{i}/a.txt"), b"x");
        }
    });
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "stopped", "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains("6 folders were not looked at: Keep/1, Keep/2, Keep/3 and 3 more."),
        "{message}"
    );
    // Counted once (T9 code R3-N1): none of them was passed by.
    assert!(!message.contains("passed by"), "{message}");
    assert!(message.contains("tick a smaller folder"), "{message}");
    let lists = not_copied(&s, &job);
    for folder in ["Keep/4/", "Photos/", "Trip 2019/"] {
        assert!(
            lists.contains(&format!("{folder},not looked at")),
            "{lists}"
        );
    }
}

/// T11: advice to copy again names what was copied from, here a share.
#[test]
fn a_share_copy_that_is_not_whole_says_to_copy_the_share_again() {
    let s = Set::with(&[], |share| {
        put_on(share, "Code/.git/config", b"made-up config");
        put_on(share, "Code/.git/HEAD", b"made-up head");
    });
    // As a first copy left it before it was cut.
    s.place.put("Photos/Code/.git/config", b"made-up config");
    s.server.scan_when_free(&s.owner);
    let top = s.server.get("/api/panel/0", &s.owner).json();
    let mut rows = top["rows"].as_array().unwrap().iter();
    let photos = rows.find(|r| r["name"] == "Photos").unwrap()["id"].clone();
    let ask = json!({"part": s.id(), "into": {"dir": photos}}).to_string();
    let plan = s.server.post("/api/drives/plan", &s.owner, &ask);
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let id = plan.json()["id"].as_i64().unwrap();
    let ask = json!({"id": id}).to_string();
    let r = s.server.post("/api/drives/copy", &s.owner, &ask);
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = wait_copy(&s.server, &s.owner, id);
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains("copy this share to the Archive again into a new folder"),
        "{job}"
    );
}

/// Planning's ruling on round 1 question 1 (b): the Plan of a ticked folder whose count meets
/// a whole-walk cap is made, and says plainly that it is partial, why, which folders were not
/// looked at, and "tick a smaller folder".
#[test]
fn a_plan_at_a_walk_cap_says_it_is_partial_and_why() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "64,3,1000".into())], |share| {
        for i in 0..5 {
            put_on(share, &format!("Keep/{i}/a.txt"), b"x");
        }
    });
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Keep")], "exclude": []}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    let partial = plan["partial"].as_str().unwrap_or("");
    assert!(partial.starts_with("This Plan is partial:"), "{plan}");
    assert!(partial.contains("more than 3 folders"), "{partial}");
    assert!(
        partial.contains("4 folders were not looked at: Keep/1, Keep/2, Keep/3 and 1 more."),
        "{partial}"
    );
    assert!(partial.contains("Tick a smaller folder."), "{partial}");
    assert_eq!(plan["chosen"]["files"], 1, "{plan}");
}

/// Planning's ruling on round 1 question 1: the count of a Plan on a share shows how far it
/// got while it runs, and Stop ends it within a few seconds, with nothing planned.
#[test]
fn the_plan_count_on_a_share_shows_progress_and_stop_ends_it_in_seconds() {
    let s = Set::with(
        &[("TIDYDRIVE_SHARE_LIST_DELAY_MS", "300".into())],
        |share| {
            for i in 0..40 {
                put_on(share, &format!("Many/{i:02}/a.txt"), b"x");
            }
        },
    );
    let body =
        json!({"part": s.id(), "pick": {"include": [hex_of(b"Many")], "exclude": []}}).to_string();
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| s.server.post("/api/drives/plan", &s.owner, &body));
        std::thread::sleep(Duration::from_millis(2500));
        let list = s.server.get("/api/drives", &s.owner).json();
        let counting = list["counting"]
            .as_array()
            .and_then(|c| c.iter().find(|c| c["part"] == s.id().as_str()).cloned())
            .unwrap_or(Value::Null);
        assert!(counting["folders"].as_i64().unwrap_or(0) >= 1, "{list}");
        assert!(counting["folders"].as_i64().unwrap_or(0) < 41, "{list}");
        let t0 = Instant::now();
        let stop = s.server.post(
            "/api/drives/stop",
            &s.owner,
            &json!({"part": s.id()}).to_string(),
        );
        assert_eq!(stop.code, 200, "{}", text(&stop));
        let answer = asked.join().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        assert_eq!(answer.code, 409, "{}", text(&answer));
        assert_eq!(
            Set::error(&answer),
            "The count was stopped. Nothing was planned or copied."
        );
    });
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let planned: i64 = conn
        .query_row(
            "SELECT count(*) FROM drive_copies WHERE state='planned'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(planned, 0);
    // Nothing is counting any more.
    let list = s.server.get("/api/drives", &s.owner).json();
    assert!(
        list["counting"].as_array().is_some_and(|c| c.is_empty()),
        "{list}"
    );
}

/// Safety round 2, the condition on option (a): a copy whose walk passed a folder by for depth
/// (a loop on that computer) makes no second names, and says so in one plain line. The same
/// copy of a part without the loop does make them.
#[test]
fn a_copy_that_passed_a_folder_by_for_depth_makes_no_second_names() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "3,50,1000".into())], |share| {
        put_on(share, "Spare/d/d/d/d/deep.txt", b"made-up bottom");
        // The Archive has this one already (Photos/old.jpg); the new one makes the folder.
        put_on(share, "Again/old.jpg", &noise(9, 2000));
        put_on(share, "Again/new.txt", b"made-up new");
    });
    // A second copy in the Archive, so the scan fingerprints both in full: the Archive's index
    // then knows the content a second name is made of.
    s.place.put("Kids/old copy.jpg", &noise(9, 2000));
    s.server.scan(&s.owner);
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let linked = |id: i64| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM drive_copy_links WHERE copy=?1 AND state='linked'",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    };
    let copy_with_names = |pick: Option<Value>| -> Value {
        // Not asked for: a copy from a share comes with them too (backlog 17 item 2).
        let mut ask = json!({"part": s.id()});
        if let Some(p) = pick {
            ask["pick"] = p;
        }
        let plan = s
            .server
            .post("/api/drives/plan", &s.owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", text(&plan));
        assert_eq!(plan.json()["names"], true, "{}", text(&plan));
        let id = plan.json()["id"].as_i64().unwrap();
        s.server
            .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
        wait_copy(&s.server, &s.owner, id)
    };
    // Without the loop: a second name is made.
    let job = copy_with_names(Some(json!({"include": [hex_of(b"Again")], "exclude": []})));
    assert_eq!(job["state"], "done", "{job}");
    let skipped = std::fs::read_to_string(
        s.place
            .root()
            .join(job["target"].as_str().unwrap())
            .join("skipped.csv"),
    )
    .unwrap_or_default();
    assert_eq!(linked(job["id"].as_i64().unwrap()), 1, "{job} {skipped}");
    // The whole share, with the too-deep folder passed by: none.
    let job = copy_with_names(None);
    assert_eq!(job["state"], "stopped", "{job}");
    assert_eq!(linked(job["id"].as_i64().unwrap()), 0, "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains(
            "No second names were made: a folder on the share was too deep (it may be a loop on that computer)."
        ),
        "{message}"
    );
}

/// UI round 2 NIT: a share whose folder cannot be opened at all is refused in one sentence that
/// ends "Nothing was changed.".
#[test]
fn a_share_that_is_not_open_says_nothing_was_changed() {
    use std::os::unix::fs::PermissionsExt;
    let s = Set::new(&[]);
    let root = s.share.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
    let got = s.list(&s.owner, "");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_ne!(got.code, 200, "{}", text(&got));
    let words = Set::error(&got);
    assert_eq!(words, format!("{NAME} is not open. Nothing was changed."));
}

/// Planning's ruling on the CIFS lockup (20 Dec): the program reads a share only when the
/// kernel's mount table shows its mount with closetimeo=0 (no deferred close) and nounix, as
/// the helper checks before it mounts. Without them nothing on the share is listed, shown,
/// zipped or copied, and nothing is changed.
#[test]
fn a_share_mounted_without_closetimeo_0_is_never_read() {
    let tables = tempfile::tempdir().unwrap();
    let table = tables.path().join("mountinfo");
    std::fs::write(&table, "").unwrap();
    let s = Set::new(&[("TIDYDRIVE_SHARE_MOUNTINFO", table.display().to_string())]);
    let dev = dev_of(&s.share);
    let at = s.share.display().to_string().replace(' ', "\\040");
    let write = |opts: &str| {
        std::fs::write(
            &table,
            format!(
                "40 30 {dev} / {at} ro,nosuid,nodev,noexec - cifs //192.0.2.10/Photos {opts}\n"
            ),
        )
        .unwrap()
    };
    let refused = format!(
        "{NAME} is not open: it was connected without the settings TidyDrive needs to read it safely. Nothing was changed."
    );
    for opts in [
        "ro,vers=3.1.1,nounix,sign,actimeo=1",
        "ro,vers=3.1.1,nounix,sign,closetimeo=1",
    ] {
        write(opts);
        let got = s.list(&s.owner, "");
        assert_ne!(got.code, 200, "{opts}: {}", text(&got));
        assert_eq!(Set::error(&got), refused, "{opts}");
        let got = s.view(&s.owner, "notes.txt");
        assert_ne!(got.code, 200, "{opts}: {}", text(&got));
        assert_eq!(Set::error(&got), refused, "{opts}");
        let got = s.zip(&s.owner, &["notes.txt"]);
        assert_ne!(got.code, 200, "{opts}: {}", text(&got));
        let plan = s.server.post(
            "/api/drives/plan",
            &s.owner,
            &json!({"part": s.id()}).to_string(),
        );
        assert_ne!(plan.code, 200, "{opts}: {}", text(&plan));
    }
    // With the settings the same share reads.
    write("ro,vers=3.1.1,nounix,sign,closetimeo=0,actimeo=1");
    let got = s.list(&s.owner, "");
    assert_eq!(got.code, 200, "{}", text(&got));
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
}

/// Planning's ruling 1 after round 2 (20 Dec 12:32): a share copy with folders or files that
/// could not be read ends done, but its first line says it is not whole, in these words; the
/// job says how many could not be read (the page then never shows the plain "whole" look), and
/// nothing calls the copied folder a whole copy.
#[test]
fn a_share_copy_with_unreadable_folders_says_first_that_it_is_not_whole() {
    use std::os::unix::fs::PermissionsExt;
    let s = Set::with(&[], |share| {
        put_on(share, "Locked/inside.txt", b"made-up locked");
        put_on(share, "Peek/hidden.txt", b"made-up hidden");
    });
    let set_mode = |rel: &str, mode: u32| {
        std::fs::set_permissions(s.share.join(rel), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    set_mode("Locked", 0o000);
    set_mode("Peek", 0o444);
    let job = s.copy(&s.owner, None);
    set_mode("Locked", 0o755);
    set_mode("Peek", 0o755);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["unread"], 2, "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.starts_with(
            "Copied, but 2 folders or files could not be read on the share; see the not-copied list. "
        ),
        "{message}"
    );
    assert!(!message.to_lowercase().contains("whole copy"), "{message}");
    // Said once, first; not again further on.
    assert_eq!(message.matches("could not be read").count(), 1, "{message}");
    // The History line says the same.
    let history = s.server.get("/api/history", &s.owner);
    let history = String::from_utf8_lossy(&history.body).to_string();
    assert!(
        history.contains("Copied, but 2 folders or files could not be read on the share"),
        "{history}"
    );
    // UI review round 3, R3-1: the job says a list of files not copied is there; the page's
    // card offers it from this flag.
    assert_eq!(job["notCopied"], true, "{job}");
    // The same copy into a picked folder keeps its lists in TidyDrive: that list answers and
    // names both folders, and the job says it is there.
    let photos = {
        let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, b"Photos")
            .unwrap()
            .unwrap()
    };
    set_mode("Locked", 0o000);
    set_mode("Peek", 0o444);
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "into": {"dir": photos}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let id = plan.json()["id"].as_i64().unwrap();
    let started = s
        .server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    assert_eq!(started.code, 200, "{}", text(&started));
    let picked = wait_copy(&s.server, &s.owner, id);
    set_mode("Locked", 0o755);
    set_mode("Peek", 0o755);
    assert_eq!(picked["state"], "done", "{picked}");
    assert_eq!(picked["picked"], true, "{picked}");
    assert_eq!(picked["unread"], 2, "{picked}");
    assert_eq!(picked["failed"], 0, "{picked}");
    let list = s
        .server
        .get(&format!("/api/drives/copy/{id}/list/not-copied"), &s.owner);
    assert_eq!(list.code, 200, "{}", text(&list));
    let list = text(&list);
    assert!(list.contains("Locked"), "{list}");
    assert!(list.contains("Peek"), "{list}");
    assert_eq!(picked["notCopied"], true, "{picked}");
    // A share copy where everything was read is not said to be partial.
    drop(s);
    let s = Set::new(&[]);
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["unread"], 0, "{job}");
    assert_eq!(job["notCopied"], false, "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .starts_with("Copied 4 files"),
        "{job}"
    );
}

/// Planning's ruling 2 after round 2 (20 Dec 12:32), in place of question 5's: a ticked folder
/// whose count meets the depth cap gets a partial Plan: the too-deep folder is passed by and
/// named, as a copy does; only a choice where nothing at all could be planned is refused.
#[test]
fn a_ticked_folder_that_meets_the_depth_cap_gets_a_partial_plan() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "3,50,1000".into())], |share| {
        put_on(share, "Spare/top.txt", b"made-up top");
        put_on(share, "Spare/d/mid.txt", b"made-up mid");
        put_on(share, "Spare/d/d/d/d/deep.txt", b"made-up bottom");
        put_on(share, "Only deep/d/d/d/deep.txt", b"made-up bottom 2");
    });
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Spare")], "exclude": []}})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    assert_eq!(plan["chosen"]["files"], 2, "{plan}");
    let partial = plan["partial"].as_str().unwrap_or("");
    assert!(partial.starts_with("This Plan is partial:"), "{plan}");
    assert!(partial.contains("Spare/d/d/d"), "{partial}");
    assert!(partial.contains("too deep"), "{partial}");
    assert!(partial.contains("passed by"), "{partial}");
    assert!(partial.contains("Tick a smaller folder."), "{partial}");
    // The copy of that Plan passes the same folder by and names it.
    let id = plan["id"].as_i64().unwrap();
    let started = s
        .server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    assert_eq!(started.code, 200, "{}", text(&started));
    let job = wait_copy(&s.server, &s.owner, id);
    assert_eq!(job["copied"], 2, "{job}");
    let lists = not_copied(&s, &job);
    assert!(lists.contains("Spare/d/d/d/,too deep"), "{lists}");
    // Nothing at all could be planned: refused, nothing starts.
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Only deep")], "exclude": []}})
            .to_string(),
    );
    assert_eq!(plan.code, 409, "{}", text(&plan));
    let words = Set::error(&plan);
    assert!(words.contains("is too deep"), "{words}");
    assert!(
        words.ends_with("Nothing was copied. Tick a smaller folder."),
        "{words}"
    );
}

/// Planning CD.1 (code review round 3, R3-2; ruling BT.2.9): a share's file is never closed on
/// one of the server's two async workers. Here the share stops answering just after the start
/// of two files was read for "what is this file" (what=1): their closes wait on the share. A
/// page that has nothing to do with the share must still be answered at once meanwhile.
#[test]
fn a_shares_close_after_a_look_at_a_file_never_holds_the_async_workers() {
    let stall = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    let stall_path = stall.to_path_buf();
    std::fs::remove_file(&stall_path).unwrap();
    let s = Set::new(&[
        // The start of each file takes 1.5 s to come, so the share can stop answering after
        // the file was opened and before it is let go.
        ("TIDYDRIVE_SHARE_DELAY_MS", "1500".into()),
        ("TIDYDRIVE_SHARE_STALL", stall_path.display().to_string()),
    ]);
    let what = |rel: &str| {
        format!(
            "/api/view?place={}&rel={}&what=1",
            s.id(),
            hex_of(rel.as_bytes())
        )
    };
    let set = &s;
    std::thread::scope(|scope| {
        let looks: Vec<_> = ["Photos/a.jpg", "Photos/0.jpg"]
            .into_iter()
            .map(|rel| {
                let url = what(rel);
                scope.spawn(move || set.server.get(&url, &set.owner))
            })
            .collect();
        // Both files are open and their first block is on its way: from now on the share's
        // opens and closes wait (the blocks are already asked for).
        std::thread::sleep(Duration::from_millis(700));
        std::fs::write(&stall_path, "op").unwrap();
        // Both answers are made; their files are being let go.
        std::thread::sleep(Duration::from_millis(1800));
        let t0 = Instant::now();
        let other = s.server.get("/api/progress", &s.owner);
        let took = t0.elapsed();
        // The share answers again: the closes end, well within their limit.
        let _ = std::fs::remove_file(&stall_path);
        assert_eq!(other.code, 200, "{}", text(&other));
        assert!(
            took < Duration::from_millis(1500),
            "a page waited {took:?} for a share's close on an async worker"
        );
        for look in looks {
            let got = look.join().unwrap();
            assert_eq!(got.code, 200, "{}", text(&got));
            assert!(got.json()["size"].as_i64().unwrap() > 0, "{}", text(&got));
        }
    });
    let _ = std::fs::remove_file(&stall_path);
    // Nothing was marked stopped: the closes answered once the share did.
    let drives = s.server.get("/api/drives", &s.owner).json();
    assert_eq!(drives["shares"][0]["state"], "connected", "{drives}");
}

/// Planning CD.4 (code review round 3, SHOULD R3-1): the Plan's count and the copy's walk meet
/// the folder cap at the same folder, so the Plan's "the copy stops at the same limit" is
/// true: a folder passed by as too deep is not counted toward the folder cap by either.
#[test]
fn a_plan_and_its_copy_meet_the_folder_cap_at_the_same_folder() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "2,4,1000".into())], |share| {
        put_on(share, "Keep/k.txt", b"made-up k");
        put_on(share, "Keep/A/d/deep.txt", b"made-up deep");
        for f in ["B", "C", "D", "E", "F"] {
            put_on(share, &format!("Keep/{f}/{f}.txt"), f.as_bytes());
        }
    });
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Keep")], "exclude": []}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    let partial = plan["partial"].as_str().unwrap_or("").to_string();
    assert!(
        partial.contains("the copy stops at the same limit"),
        "{partial}"
    );
    let id = plan["id"].as_i64().unwrap();
    let started = s
        .server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    assert_eq!(started.code, 200, "{}", text(&started));
    let job = wait_copy(&s.server, &s.owner, id);
    let lists = not_copied(&s, &job);
    // The copy passes Keep/A/d by (too deep), looks at Keep/B and stops at Keep/C.
    assert!(lists.contains("Keep/A/d/,"), "{lists}");
    assert!(lists.contains("Keep/C/,"), "{lists}");
    assert!(!lists.contains("Keep/B/,"), "{lists}");
    assert_eq!(job["copied"], 2, "{job}");
    // The Plan counted the same files and met its limit at the same folder.
    assert_eq!(plan["chosen"]["files"], job["copied"], "{plan} {job}");
    assert!(partial.contains("met its limit at Keep/C ("), "{partial}");
}

/// Planning CD.4, the name cap: names the walk passes by at the top (such as "System Volume
/// Information") count toward it in the Plan as in the copy.
#[test]
fn a_plan_and_its_copy_meet_the_name_cap_at_the_same_folder() {
    let s = Set::with(&[("TIDYDRIVE_SHARE_CAPS", "64,100,7".into())], |share| {
        put_on(share, "System Volume Information/x.dat", b"made-up system");
        put_on(share, "Keep/k.txt", b"made-up k");
        put_on(share, "Keep/B/b.txt", b"made-up b");
    });
    let plan = s.server.post(
        "/api/drives/plan",
        &s.owner,
        &json!({"part": s.id(), "pick": {"include": [hex_of(b"Keep")], "exclude": []}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    let id = plan["id"].as_i64().unwrap();
    let started = s
        .server
        .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
    assert_eq!(started.code, 200, "{}", text(&started));
    let job = wait_copy(&s.server, &s.owner, id);
    let lists = not_copied(&s, &job);
    // The top holds 5 names, Keep 2 (7 in all): Keep/B's name is the 8th, past the cap.
    assert!(lists.contains("Keep/B/,"), "{lists}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(plan["chosen"]["files"], job["copied"], "{plan} {job}");
    let partial = plan["partial"].as_str().unwrap_or("");
    assert!(partial.contains("met its limit at Keep/B ("), "{plan}");
    assert!(partial.contains("more than 7 names"), "{partial}");
}

/// Group 4 panel, safety S1: a Safe Bin folder at a share's top (a drive TidyDrive changed, shared
/// from a computer) is not copied, and its files are named: nothing of a share is left out in
/// silence.
#[test]
fn a_safe_bin_on_a_share_is_named_never_passed_by_in_silence() {
    let s = Set::with(&[], |share| {
        put_on(share, ".tidydrive-safebin/b1/x.jpg", b"made-up only copy");
    });
    let job = s.copy(&s.owner, None);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 4, "{job}");
    let lists = not_copied(&s, &job);
    assert!(lists.contains(".tidydrive-safebin/b1/x.jpg"), "{lists}");
    let target = s.place.root().join(job["target"].as_str().unwrap());
    assert!(!target.join(".tidydrive-safebin").exists());
}

/// The end lines of copy `id` in the History file: every line of it but the one that says it
/// began.
fn end_lines(config: &tidydrive::config::Config, id: i64) -> Vec<String> {
    let (lines, check) = tidydrive::safe::history::History::new(&config.data_dir)
        .read_all()
        .unwrap();
    assert!(check.problems.is_empty(), "{:?}", check.problems);
    lines
        .into_iter()
        .filter(|l| l.kind == "drive" && l.detail["copy"] == id)
        .map(|l| l.text)
        .filter(|t| !t.starts_with("Copy to Archive began"))
        .collect()
}

/// Starts the program over the data of `s` with `env`. With `dies`, waits for its failpoint;
/// else until copy `id` is over, and returns its state and message.
fn start_over(
    place: &Place,
    config: &tidydrive::config::Config,
    shares: &std::path::Path,
    id: i64,
    env: &[(&str, String)],
    dies: bool,
) -> Option<(String, String)> {
    let path = place.dir.path().join("data.toml");
    let mut all = vec![("TIDYDRIVE_SHARES_ROOT", shares.display().to_string())];
    all.extend(env.iter().cloned());
    let port = config.bind[0].port();
    let mut server = launch(&path, port, &all);
    let end = Instant::now() + Duration::from_secs(30);
    if dies {
        while server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "it did not reach its failpoint");
            std::thread::sleep(Duration::from_millis(20));
        }
        return None;
    }
    // It listens before its start is over, and answers after it.
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(server.child.try_wait().unwrap().is_none(), "it stopped");
        assert!(Instant::now() < end, "it does not listen");
        std::thread::sleep(Duration::from_millis(20));
    }
    server.get("/login", "");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    loop {
        let now: (String, String) = conn
            .query_row(
                "SELECT state,message FROM drive_copies WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        if matches!(now.0.as_str(), "done" | "failed" | "stopped") {
            return Some(now);
        }
        assert!(Instant::now() < end, "{now:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A copy of the share that a power cut found in `state`, as the index holds it.
fn cut_copy(s: &Set, id: i64, state: &str) {
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO drive_copies(id,scan,drive,part,label,path,who,who_key,state,target,created,started,files,bytes)
         VALUES(?4,0,?1,?1,?2,'/srv/shares/x','Sam','',?5,X'44726976657320',?3,?3,1,1)",
        rusqlite::params![s.id(), NAME, tidydrive::db::now(), id, state],
    )
    .unwrap();
}

/// The last History line of a cut share copy (rulings CV 3, CX 9): a cut between the line and
/// the state never leaves the copy ended without its line, and never gives it two.
#[test]
fn a_cut_at_the_end_of_a_share_copy_leaves_one_end_line_and_the_same_state() {
    for step in ["copy_end_between", "copy_end_done"] {
        // At the start that ends a copy cut in the middle.
        let s = Set::new(&[]);
        cut_copy(&s, 77, "running");
        let shares = s.share.parent().unwrap().to_path_buf();
        let Set {
            server,
            place,
            config,
            ..
        } = s;
        drop(server);
        let cut = [("TIDYDRIVE_FAILPOINT", format!("{step}:1"))];
        start_over(&place, &config, &shares, 77, &cut, true);
        for again in 0..2 {
            let (state, message) = start_over(&place, &config, &shares, 77, &[], false).unwrap();
            let lines = end_lines(&config, 77);
            assert_eq!(state, "stopped", "{step} {again}");
            assert!(message.starts_with("TidyDrive restarted."), "{message}");
            assert_eq!(lines.len(), 1, "start, {step} {again}: {lines:?}");
            assert!(lines[0].contains("TidyDrive restarted."), "{lines:?}");
        }
    }
    for step in ["copy_end_between", "copy_end_done"] {
        // At the copy's own end: it was done, and stays done.
        let mut s = Set::new(&[("TIDYDRIVE_FAILPOINT", format!("{step}:1"))]);
        let plan = s.server.post(
            "/api/drives/plan",
            &s.owner,
            &json!({"part": s.id()}).to_string(),
        );
        let id = plan.json()["id"].as_i64().unwrap();
        s.server
            .post("/api/drives/copy", &s.owner, &json!({"id": id}).to_string());
        let end = Instant::now() + Duration::from_secs(30);
        while s.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "it did not reach its failpoint");
            std::thread::sleep(Duration::from_millis(20));
        }
        let shares = s.share.parent().unwrap().to_path_buf();
        for again in 0..2 {
            let (state, message) =
                start_over(&s.place, &s.config, &shares, id, &[], false).unwrap();
            let lines = end_lines(&s.config, id);
            assert_eq!(state, "done", "{step} {again}: {message} {lines:?}");
            assert_eq!(lines, [message], "end, {step} {again}");
        }
    }
}

/// Stop was pressed and the power went before the copy saw it: its History line ends too.
#[test]
fn a_copy_cut_while_it_was_stopping_gets_its_end_line() {
    let s = Set::new(&[]);
    cut_copy(&s, 78, "stopping");
    let shares = s.share.parent().unwrap().to_path_buf();
    let Set {
        server,
        place,
        config,
        ..
    } = s;
    drop(server);
    for _ in 0..2 {
        let (state, _) = start_over(&place, &config, &shares, 78, &[], false).unwrap();
        assert_eq!(state, "stopped");
        let lines = end_lines(&config, 78);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("Copy to Archive stopped."),
            "{lines:?}"
        );
    }
}

/// An end line that cannot be written (a full disk) is not lost in silence: the copy still
/// ends, and the next start writes the line, once.
#[test]
fn an_end_line_that_could_not_be_written_is_written_at_the_next_start() {
    let s = Set::new(&[]);
    cut_copy(&s, 79, "running");
    let shares = s.share.parent().unwrap().to_path_buf();
    let Set {
        server,
        place,
        config,
        ..
    } = s;
    drop(server);
    let fails = [("TIDYDRIVE_FAILSTEP", "copy_end_line:1".to_string())];
    let (state, _) = start_over(&place, &config, &shares, 79, &fails, false).unwrap();
    assert_eq!(state, "stopped");
    assert!(end_lines(&config, 79).is_empty());
    for _ in 0..2 {
        start_over(&place, &config, &shares, 79, &[], false).unwrap();
        let lines = end_lines(&config, 79);
        assert_eq!(lines.len(), 1, "{lines:?}");
    }
}

/// The worker writes it too, without a restart, with the time the copy ended. One that was
/// written, and only not saved on the disk, is found there and not written again.
#[test]
fn an_end_line_that_could_not_be_written_comes_with_the_workers_look() {
    for (id, step) in [(79, "copy_end_line:1"), (80, "copy_end_line_sync:1")] {
        let s = Set::new(&[]);
        cut_copy(&s, id, "running");
        let shares = s.share.parent().unwrap().to_path_buf();
        let Set {
            server,
            place,
            config,
            ..
        } = s;
        drop(server);
        let path = place.dir.path().join("data.toml");
        let env = [
            ("TIDYDRIVE_SHARES_ROOT", shares.display().to_string()),
            ("TIDYDRIVE_FAILSTEP", step.to_string()),
        ];
        let _server = launch(&path, config.bind[0].port(), &env);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        let owed = || tidydrive::db::setting(&conn, "history_owed").unwrap();
        while owed().as_deref() != Some("[]") {
            assert!(Instant::now() < end, "{step}: {:?}", owed());
            std::thread::sleep(Duration::from_millis(100));
        }
        let lines = end_lines(&config, id);
        assert_eq!(lines.len(), 1, "{step}: {lines:?}");
        let sql = "SELECT (SELECT max(at) FROM history WHERE kind='drive')-finished FROM drive_copies WHERE id=?1";
        let late: i64 = conn.query_row(sql, [id], |r| r.get(0)).unwrap();
        assert!(late.abs() <= 1, "{step}: {late} seconds after the end");
    }
}

/// The lines of History that say the share stopped, once `s` has it; at most 25 s from now.
fn stopped_lines(s: &Set) -> Vec<Value> {
    let says = format!("{NAME} stopped answering.");
    let end = Instant::now() + Duration::from_secs(25);
    loop {
        let log =
            std::fs::read_to_string(s.config.data_dir.join("history.log")).unwrap_or_default();
        let all: Vec<Value> = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .filter(|l: &Value| l["text"].as_str().unwrap().starts_with(&says))
            .collect();
        if !all.is_empty() {
            return all;
        }
        assert!(Instant::now() < end, "no line: {log}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A share whose folder list never comes: it stopped answering. `then` right after.
fn stopped_share(fail: &str, then: impl FnOnce(&Set)) -> Set {
    let stall = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    std::fs::remove_file(&stall).unwrap();
    let s = Set::new(&[
        ("TIDYDRIVE_SHARE_LIMIT_MS", "1500".into()),
        ("TIDYDRIVE_SHARE_STALL", stall.display().to_string()),
        ("TIDYDRIVE_FAILSTEP", fail.into()),
    ]);
    then(&s);
    std::fs::write(&stall, "list").unwrap();
    assert_eq!(s.list(&s.owner, "Photos").code, 409);
    std::fs::remove_file(&stall).unwrap();
    s
}

/// The page or the worker takes the news of a share that stopped, and History takes no line: it
/// is kept whoever took it, comes later, and says when the share stopped.
#[test]
fn the_line_of_a_share_that_stopped_is_kept_while_history_takes_none() {
    let log = |s: &Set| s.config.data_dir.join("history.log");
    let s = stopped_share("none:1", |s| {
        // Nothing can be written: a folder stands at its name. No line was written so far.
        std::fs::create_dir(log(s)).unwrap();
    });
    let now = || {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        t.unwrap().as_secs() as i64
    };
    let at = now();
    // Pages take the news too.
    for _ in 0..10 {
        s.server.get("/api/places", &s.owner);
        std::thread::sleep(Duration::from_millis(300));
    }
    std::fs::remove_dir(log(&s)).unwrap();
    let lines = stopped_lines(&s);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let said = lines[0]["at"].as_i64().unwrap();
    assert!((at - 3..=at + 1).contains(&said), "{at}: {lines:?}");
}

/// A line that was written and could not be saved on the disk is found there at the next try, and
/// not written once more.
#[test]
fn the_line_of_a_share_that_stopped_is_written_once() {
    let s = stopped_share("share_lines_sync:1", |_| {});
    stopped_lines(&s);
    // Past the next try.
    std::thread::sleep(Duration::from_secs(12));
    let lines = stopped_lines(&s);
    assert_eq!(lines.len(), 1, "{lines:?}");
}
