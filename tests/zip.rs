//! Zip download (group 3 T5, file 12 BL.2 h to j; route plan tests 6 to 9), through the real
//! program, on made-up files only (file 13): what is chosen arrives under plain names relative
//! to it; the GET needs the login of the POST and the token is used once, lasts 5 minutes and is
//! never logged; the limits are answered at the POST in words; `Seen` is asked live for every
//! folder and file; hidden, missing and other people's things get one same answer; a file that
//! changes or goes while it is read does not break the zip; Zip64 past 4 GiB and 65,535
//! entries; stream slots and Eject.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use drive_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tidydrive::config::Config;

const NOT_SHOWN: &str = "Something chosen is not there, or is not yours to see. Choose again.";
const NO_TOKEN: &str = "That download is not ready any more. Press Download again.";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

struct World {
    place: Place,
    server: Server,
    config: Config,
    owner: String,
    now_file: PathBuf,
}

fn world(root_lines: &str, env: &[(&'static str, String)], put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    put(&place);
    let now_file = place.dir.path().join("now");
    std::fs::write(&now_file, tidydrive::db::now().to_string()).unwrap();
    let mut env: Vec<(&str, String)> = env.to_vec();
    env.push(("TIDYDRIVE_FAKE_NOW_FILE", now_file.display().to_string()));
    let (server, config) = serve_root(&place, root_lines, &safety_extra(""), &env);
    let owner = server.login();
    server.scan(&owner);
    World {
        place,
        server,
        config,
        owner,
        now_file,
    }
}

impl World {
    fn ask(&self, cookie: &str, things: Value) -> running::Reply {
        self.server
            .post("/api/zip", cookie, &json!({"things": things}).to_string())
    }

    /// A token for these things, asked as this person.
    fn token(&self, cookie: &str, things: Value) -> Value {
        let r = self.ask(cookie, things);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()
    }

    fn fetch(&self, cookie: &str, token: &str) -> running::Reply {
        self.server.get(&format!("/api/zip/{token}"), cookie)
    }

    fn later(&self, secs: i64) {
        let now: i64 = std::fs::read_to_string(&self.now_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        std::fs::write(&self.now_file, (now + secs).to_string()).unwrap();
    }

    fn id_of(&self, dir: &str, name: &str) -> String {
        let conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        let d = tidydrive::db::dir_at(&conn, root, dir.as_bytes())
            .unwrap()
            .unwrap();
        let id: i64 = conn
            .query_row(
                "SELECT id FROM files WHERE dir_id=?1 AND CAST(name AS TEXT)=?2",
                rusqlite::params![d, name],
                |r| r.get(0),
            )
            .unwrap();
        format!("f{id}")
    }

    fn hide(&self, prefixes: &[&str]) {
        let conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        conn.execute(
            "UPDATE roots SET hidden_prefixes=?1",
            [serde_json::to_string(prefixes).unwrap()],
        )
        .unwrap();
    }
}

/// The body of a chunked answer, and whether it ended with its last chunk.
fn dechunk(reply: &running::Reply) -> (Vec<u8>, bool) {
    if !reply
        .header("transfer-encoding")
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
    {
        return (reply.body.clone(), true);
    }
    let mut out = Vec::new();
    let mut at = 0;
    let b = &reply.body;
    loop {
        let Some(end) = b[at..].windows(2).position(|w| w == b"\r\n") else {
            return (out, false);
        };
        let line = std::str::from_utf8(&b[at..at + end]).unwrap();
        let n = usize::from_str_radix(line.split(';').next().unwrap().trim(), 16).unwrap();
        at += end + 2;
        if n == 0 {
            return (out, true);
        }
        if b.len() < at + n {
            out.extend_from_slice(&b[at..]);
            return (out, false);
        }
        out.extend_from_slice(&b[at..at + n]);
        at += n + 2;
    }
}

/// Writes a zip to a file, skipping blocks of zeros so a big made-up file stays sparse on disk.
fn save_sparse(reader: &mut impl BufRead, to: &Path) -> (u64, bool) {
    let mut file = std::fs::File::create(to).unwrap();
    let mut total = 0u64;
    let mut block = vec![0u8; 1 << 20];
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return (total, false);
        }
        let n = u64::from_str_radix(line.trim().split(';').next().unwrap(), 16).unwrap();
        if n == 0 {
            file.set_len(total).unwrap();
            return (total, true);
        }
        let mut left = n;
        while left > 0 {
            let want = left.min(block.len() as u64) as usize;
            if reader.read_exact(&mut block[..want]).is_err() {
                file.set_len(total).unwrap();
                return (total, false);
            }
            if block[..want].iter().all(|b| *b == 0) {
                file.seek(SeekFrom::Current(want as i64)).unwrap();
            } else {
                file.write_all(&block[..want]).unwrap();
            }
            total += want as u64;
            left -= want as u64;
        }
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).unwrap();
    }
}

/// Opens a GET and reads its head only; the body stays unread.
fn open_stream(server: &Server, path: &str, cookie: &str) -> (BufReader<TcpStream>, u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n",
        server.host()
    )
    .unwrap();
    let mut reader = BufReader::with_capacity(1 << 16, s);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        head.push_str(&line);
    }
    let code = head.split(' ').nth(1).unwrap().parse().unwrap();
    (reader, code, head)
}

/// Python's zipfile on a saved zip: every name, and the size and CRC check of every entry.
fn python_names(zip: &Path) -> Vec<String> {
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, zipfile, json\n\
             z = zipfile.ZipFile(sys.argv[1])\n\
             bad = z.testzip()\n\
             assert bad is None, bad\n\
             print(json.dumps([i.filename for i in z.infolist()]))",
        ])
        .arg(zip)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn python_read(zip: &Path, name: &str) -> Vec<u8> {
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, zipfile\n\
             sys.stdout.buffer.write(zipfile.ZipFile(sys.argv[1]).read(sys.argv[2]))",
        ])
        .arg(zip)
        .arg(name)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Every reader at hand opens the zip and checks every entry: `unzip -t`, libarchive (the
/// library behind `bsdtar`, through Python's ctypes, reading each entry's data so its CRC is
/// checked), and `7z t` / `7zz t` where installed (round 1, MUST 6).
fn unzip_ok(zip: &Path) {
    let out = Command::new("unzip").arg("-tqq").arg(zip).output().unwrap();
    assert!(
        out.status.success(),
        "unzip -t: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    libarchive_ok(zip);
    for seven in ["7z", "7zz", "7za"] {
        if let Ok(out) = Command::new(seven).arg("t").arg(zip).output() {
            assert!(
                out.status.success(),
                "{seven} t: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
    }
    eprintln!("7z: not installed here; unzip, Python and libarchive read the zip");
}

/// libarchive reads every entry of the zip, data and all: the number of entries.
fn libarchive_ok(zip: &Path) -> usize {
    let script = r#"
import ctypes, ctypes.util, sys
la = ctypes.CDLL(ctypes.util.find_library("archive") or "libarchive.so.13")
la.archive_read_new.restype = ctypes.c_void_p
la.archive_error_string.restype = ctypes.c_char_p
la.archive_entry_pathname.restype = ctypes.c_char_p
la.archive_read_data.restype = ctypes.c_ssize_t
a = ctypes.c_void_p(la.archive_read_new())
la.archive_read_support_format_zip(a)
assert la.archive_read_open_filename(a, sys.argv[1].encode(), 1 << 20) == 0, la.archive_error_string(a)
entry = ctypes.c_void_p()
n = 0
buf = ctypes.create_string_buffer(1 << 20)
while True:
    r = la.archive_read_next_header(a, ctypes.byref(entry))
    if r == 1:
        break
    assert r == 0, (r, la.archive_error_string(a))
    while True:
        got = la.archive_read_data(a, buf, len(buf))
        assert got >= 0, la.archive_error_string(a)
        if got == 0:
            break
    n += 1
print(n)
"#;
    let out = Command::new("python3")
        .args(["-I", "-c", script])
        .arg(zip)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "libarchive: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// The form of a zip, as Python reads it: (entries with Zip64 fields, whether the end has the
/// Zip64 records).
fn zip64_used(zip: &Path) -> (usize, bool) {
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, zipfile\n\
             z = zipfile.ZipFile(sys.argv[1])\n\
             n = sum(1 for i in z.infolist() if i.extract_version >= 45 or b'\\x01\\x00' == i.extra[:2])\n\
             data = open(sys.argv[1], 'rb').read()\n\
             print(n, int(b'PK\\x06\\x06' in data[-200:]))",
        ])
        .arg(zip)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut parts = text.split_whitespace();
    (
        parts.next().unwrap().parse().unwrap(),
        parts.next().unwrap() == "1",
    )
}

fn saved(w: &World, reply: &running::Reply, name: &str) -> PathBuf {
    assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
    let (body, whole) = dechunk(reply);
    assert!(whole, "the zip ended with its last chunk");
    let path = w.place.dir.path().join(name);
    std::fs::write(&path, body).unwrap();
    path
}

fn mkfifo(path: &Path) {
    let ok = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(ok.success());
}

/// BL.2 i, route plan 6 and 8: names relative to the things chosen, no leading slash, lossy
/// non-UTF-8, " (2)" when two would be the same, empty folders as entries; links and special
/// files left out and listed; our own names never; the strict headers.
#[test]
fn a_zip_holds_what_was_chosen_under_plain_names() {
    let w = world("", &[], |p| {
        p.put("Photos/a.jpg", &noise(1, 3000));
        p.put("Photos/Trip/b.jpg", &noise(2, 2000));
        p.put_raw(b"Photos/caf\xe9.jpg", &noise(3, 1000));
        p.put("Photos/Trip/Ünïcode 写真.jpg", &noise(4, 500));
        p.put("Other/a.jpg", &noise(5, 700));
        p.put(".tidydrive-safebin/x/items/0", b"binned");
    });
    let root = w.place.root();
    std::fs::create_dir_all(root.join("Photos/Empty")).unwrap();
    std::fs::write(root.join("Photos/.tidydrive-part-copy-9-0"), b"part").unwrap();
    std::os::unix::fs::symlink("a.jpg", root.join("Photos/link.jpg")).unwrap();
    mkfifo(&root.join("Photos/pipe"));

    let t = w.token(
        &w.owner,
        json!([rel("Photos"), rel("Other/a.jpg"), rel("Photos/a.jpg")]),
    );
    assert_eq!(t["name"], "TidyDrive selection.zip", "{t}");
    // Photos, Photos/Trip, Photos/Empty; a.jpg, Trip/b.jpg, café, Ünïcode, a.jpg twice.
    assert_eq!(
        (t["files"].as_u64(), t["folders"].as_u64()),
        (Some(6), Some(3)),
        "{t}"
    );
    assert_eq!(t["left"], 2, "{t}");
    assert!(
        t["words"]
            .as_str()
            .unwrap()
            .contains("2 things are left out"),
        "{t}"
    );
    let token = t["token"].as_str().unwrap();
    assert!(token.len() >= 32, "a long random token");

    let reply = w.fetch(&w.owner, token);
    assert_eq!(reply.header("content-type"), Some("application/zip"));
    assert_eq!(
        reply.header("content-disposition"),
        Some("attachment; filename*=UTF-8''TidyDrive%20selection.zip")
    );
    for (h, v) in [
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "default-src 'none'"),
        ("x-frame-options", "SAMEORIGIN"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cache-control", "private, no-store"),
    ] {
        assert_eq!(reply.header(h), Some(v), "{h}: {}", reply.head);
    }
    let zip = saved(&w, &reply, "a.zip");
    unzip_ok(&zip);
    // The plain form for the readers built into systems: no Zip64 field anywhere (MUST 6).
    assert_eq!(zip64_used(&zip), (0, false));
    let mut names = python_names(&zip);
    names.sort();
    let want = [
        "Photos/",
        "Photos/Empty/",
        "Photos/Trip/",
        "Photos/Trip/b.jpg",
        "Photos/Trip/Ünïcode 写真.jpg",
        "Photos/a.jpg",
        "Photos/caf\u{fffd}.jpg",
        "TidyDrive - read this.txt",
        "a (2).jpg",
        "a.jpg",
    ];
    let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(names, want);
    assert!(names.iter().all(|n| !n.starts_with('/')));
    assert_eq!(python_read(&zip, "Photos/Trip/b.jpg"), noise(2, 2000));
    assert_eq!(python_read(&zip, "Photos/caf\u{fffd}.jpg"), noise(3, 1000));
    // The things chosen are each at the top under their own name, in the order chosen.
    assert_eq!(python_read(&zip, "a.jpg"), noise(5, 700));
    assert_eq!(python_read(&zip, "a (2).jpg"), noise(1, 3000));
    let read_this = String::from_utf8(python_read(&zip, "TidyDrive - read this.txt")).unwrap();
    assert!(
        read_this.contains("Links and special files, left out:"),
        "{read_this}"
    );
    assert!(read_this.contains("Photos/link.jpg"), "{read_this}");
    assert!(read_this.contains("Photos/pipe"), "{read_this}");
    assert!(!read_this.contains("changed while"), "{read_this}");

    // One folder: its own name for the zip, and no read-this when nothing was left out.
    let t = w.token(&w.owner, json!([rel("Photos/Trip")]));
    assert_eq!(t["name"], "Trip.zip");
    let zip = saved(
        &w,
        &w.fetch(&w.owner, t["token"].as_str().unwrap()),
        "b.zip",
    );
    let mut names = python_names(&zip);
    names.sort();
    assert_eq!(names, ["Trip/", "Trip/b.jpg", "Trip/Ünïcode 写真.jpg"]);

    // The whole Archive: no Safe Bin entry, no part-file.
    let t = w.token(&w.owner, json!([rel("")]));
    let zip = saved(
        &w,
        &w.fetch(&w.owner, t["token"].as_str().unwrap()),
        "c.zip",
    );
    let names = python_names(&zip);
    assert!(names.iter().all(|n| !n.contains(".tidydrive")), "{names:?}");
    assert!(
        names.contains(&"Archive/Other/a.jpg".to_string()),
        "{names:?}"
    );
}

/// BL.2 h: the GET needs the login of the POST; the token alone opens nothing; it is used
/// once, lasts 5 minutes, and is never logged.
#[test]
fn the_token_needs_the_same_login_is_used_once_lasts_five_minutes_and_is_never_logged() {
    let w = world("", &[], |p| p.put("Photos/a.jpg", &noise(1, 100)));
    let t = w.token(&w.owner, json!([rel("Photos/a.jpg")]));
    let token = t["token"].as_str().unwrap().to_string();

    // No login: the wall refuses it, the token is not used up.
    let none = w.server.get(&format!("/api/zip/{token}"), "");
    assert_eq!(none.code, 401, "{}", String::from_utf8_lossy(&none.body));
    // The same owner on another login: not theirs, and the token is still not used up.
    let other = w.server.login();
    let got = w.fetch(&other, &token);
    assert_eq!(got.code, 404);
    assert_eq!(got.json()["error"], NO_TOKEN);
    let family = w.server.person(&w.owner, "Asha", "family", &["Photos"]);
    assert_eq!(w.fetch(&family, &token).json()["error"], NO_TOKEN);
    // A token that never was gets the same answer.
    let made_up = "0".repeat(48);
    assert_eq!(w.fetch(&w.owner, &made_up).json()["error"], NO_TOKEN);

    // The login that asked: the zip, once.
    let zip = saved(&w, &w.fetch(&w.owner, &token), "a.zip");
    assert_eq!(python_read(&zip, "a.jpg"), noise(1, 100));
    let again = w.fetch(&w.owner, &token);
    assert_eq!(again.code, 404, "used once");
    assert_eq!(again.json()["error"], NO_TOKEN);

    // Five minutes: good at 299 seconds, gone at 300.
    let t = w.token(&w.owner, json!([rel("Photos/a.jpg")]));
    w.later(299);
    assert_eq!(w.fetch(&w.owner, t["token"].as_str().unwrap()).code, 200);
    let t = w.token(&w.owner, json!([rel("Photos/a.jpg")]));
    w.later(300);
    let late = w.fetch(&w.owner, t["token"].as_str().unwrap());
    assert_eq!(late.code, 404);
    assert_eq!(late.json()["error"], NO_TOKEN);

    // Never written down: not in the log, not in the database.
    let log = std::fs::read(&w.server.log).unwrap();
    let db = std::fs::read(w.config.db_path()).unwrap();
    for t in [&token, t["token"].as_str().unwrap()] {
        assert!(
            !log.windows(t.len()).any(|x| x == t.as_bytes()),
            "in the log"
        );
        assert!(
            !db.windows(t.len()).any(|x| x == t.as_bytes()),
            "in the database"
        );
    }
}

/// BL.2 h: a hidden id, a missing id and another person's id get one same answer, at the POST;
/// the Safe Bin is never zipped; family and viewers get only what they are shown.
#[test]
fn hidden_missing_and_other_peoples_things_get_one_same_answer() {
    let w = world("hidden_prefixes=['Owner/Private']", &[], |p| {
        p.put("Owner/Private/b.jpg", &noise(1, 100));
        p.put("Owner/open.jpg", &noise(2, 100));
        p.put("Kids/Asha/x.jpg", &noise(3, 100));
        p.put("Kids/Ravi/y.jpg", &noise(4, 100));
        p.put("Kids/top.jpg", &noise(5, 100));
    });
    let viewer_all = w.server.person(&w.owner, "Tara", "viewer", &[]);
    let family = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let hidden = json!({"place": "archive", "id": w.id_of("Owner/Private", "b.jpg")});
    let missing = json!({"place": "archive", "id": "f999999"});
    let other = json!({"place": "archive", "id": w.id_of("Kids/Ravi", "y.jpg")});
    let answer = |cookie: &str, thing: &Value| {
        let r = w.ask(cookie, json!([thing]));
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    };
    let one = (404, json!({"error": NOT_SHOWN}).to_string());
    for (who, cookie) in [("viewer", &viewer_all), ("family", &family)] {
        for (what, thing) in [("hidden", &hidden), ("missing", &missing)] {
            assert_eq!(answer(cookie, thing), one, "{who} {what}");
        }
        let by_path = rel("Owner/Private/b.jpg");
        assert_eq!(answer(cookie, &by_path), one, "{who} hidden by path");
        let folder = rel("Owner/Private");
        assert_eq!(answer(cookie, &folder), one, "{who} hidden folder");
        let not_there = rel("Owner/none.jpg");
        assert_eq!(answer(cookie, &not_there), one, "{who} missing by path");
    }
    assert_eq!(answer(&family, &other), one, "another person's");
    assert_eq!(
        answer(&family, &rel("Kids/Ravi")),
        one,
        "another person's folder"
    );
    // The Safe Bin, for anyone, the owner too.
    let bin = json!({"place": "bin", "batch": "20260101-000000-aaaaaa", "n": 1});
    assert_eq!(answer(&w.owner, &bin), one, "the Safe Bin");
    // One answer for a list too: one bad thing among good ones.
    let r = w.ask(&family, json!([rel("Kids/Asha/x.jpg"), other]));
    assert_eq!((r.code, String::from_utf8_lossy(&r.body).into_owned()), one);

    // Family zip "Kids": the folder chosen, and only their own folder inside it; nothing of
    // Kids itself (top.jpg) or of Ravi's.
    let t = w.token(&family, json!([rel("Kids")]));
    let zip = saved(&w, &w.fetch(&family, t["token"].as_str().unwrap()), "f.zip");
    let mut names = python_names(&zip);
    names.sort();
    assert_eq!(names, ["Kids/", "Kids/Asha/", "Kids/Asha/x.jpg"]);
    // A viewer of everything: all but the hidden prefix.
    let t = w.token(&viewer_all, json!([rel("Owner")]));
    let zip = saved(
        &w,
        &w.fetch(&viewer_all, t["token"].as_str().unwrap()),
        "v.zip",
    );
    let mut names = python_names(&zip);
    names.sort();
    assert_eq!(names, ["Owner/", "Owner/open.jpg"]);
    // The owner sees the hidden folder too.
    let t = w.token(&w.owner, json!([rel("Owner")]));
    let zip = saved(
        &w,
        &w.fetch(&w.owner, t["token"].as_str().unwrap()),
        "o.zip",
    );
    assert!(python_names(&zip).contains(&"Owner/Private/b.jpg".to_string()));
}

/// BL.2 h: the GET walk asks `Seen` live: a folder hidden after the token is left out, and a
/// thing chosen that is hidden after the token gets the one same answer, not a broken zip.
#[test]
fn what_is_hidden_after_the_token_is_not_sent() {
    let w = world("", &[], |p| {
        p.put("Owner/Private/b.jpg", &noise(1, 100));
        p.put("Owner/Private/Deep/c.jpg", &noise(2, 100));
        p.put("Owner/open.jpg", &noise(3, 100));
    });
    let viewer = w.server.person(&w.owner, "Tara", "viewer", &[]);
    let t = w.token(&viewer, json!([rel("Owner")]));
    assert_eq!(t["files"], 3, "{t}");
    let chosen = w.token(&viewer, json!([rel("Owner/Private/b.jpg")]));
    w.hide(&["Owner/Private"]);
    let zip = saved(&w, &w.fetch(&viewer, t["token"].as_str().unwrap()), "v.zip");
    let mut names = python_names(&zip);
    names.sort();
    assert_eq!(names, ["Owner/", "Owner/open.jpg"]);
    let got = w.fetch(&viewer, chosen["token"].as_str().unwrap());
    assert_eq!(got.code, 404);
    assert_eq!(got.json()["error"], NOT_SHOWN);
    // A family member whose folder was taken away after the token: the same.
    w.hide(&[]);
    let family = w
        .server
        .person(&w.owner, "Asha", "family", &["Owner/Private"]);
    let t = w.token(&family, json!([rel("Owner/Private")]));
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute(
        "UPDATE people SET folders='[\"Owner/Other\"]' WHERE name='Asha'",
        [],
    )
    .unwrap();
    let got = w.fetch(&family, t["token"].as_str().unwrap());
    assert_eq!(
        (got.code, got.json()["error"].clone()),
        (404, json!(NOT_SHOWN))
    );
}

/// BL.2 h: the count and the limits are answered at the POST, in words, before a byte.
#[test]
fn the_limits_are_answered_at_the_post_in_words() {
    let w = world(
        "",
        &[
            ("TIDYDRIVE_ZIP_MOST_ENTRIES", "5".into()),
            ("TIDYDRIVE_ZIP_MOST_BYTES", "1000".into()),
        ],
        |p| {
            for i in 0..3 {
                p.put(&format!("Few/{i}.jpg"), &noise(i, 100));
            }
            for i in 0..6 {
                p.put(&format!("Many/{i}.jpg"), &noise(i, 10));
            }
            p.put("Big/a.bin", &noise(9, 1001));
        },
    );
    let t = w.token(&w.owner, json!([rel("Few")]));
    assert_eq!(
        t["words"], "3 files and 1 folder (300 bytes) in one zip.",
        "{t}"
    );
    let r = w.ask(&w.owner, json!([rel("Many")]));
    assert_eq!(r.code, 409);
    assert_eq!(
        r.json()["error"],
        "That is more than 5 files and folders for one download. Choose less."
    );
    let r = w.ask(&w.owner, json!([rel("Big")]));
    assert_eq!(r.code, 409);
    assert_eq!(
        r.json()["error"],
        "That is more than 1.00 KB for one download. Choose less."
    );
    let r = w.ask(&w.owner, json!([]));
    assert_eq!(r.json()["error"], "Choose what to download.");
}

/// BL.2 j: a file that changes or goes while the zip is made does not break it. What was read
/// is written, and "TidyDrive - read this.txt" lists the file changed and the file gone.
#[test]
fn a_file_that_changes_or_goes_while_read_does_not_break_the_zip() {
    let w = world("", &[], |p| {
        p.put("Set/b-small.txt", b"small");
        p.put("Set/c-gone.txt", b"going");
        p.put("Set/d-after.txt", b"after");
    });
    let big = w.place.root().join("Set/a-big.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(96 << 20)
        .unwrap();
    let t = w.token(&w.owner, json!([rel("Set")]));
    let (mut reader, code, _) = open_stream(
        &w.server,
        &format!("/api/zip/{}", t["token"].as_str().unwrap()),
        &w.owner,
    );
    assert_eq!(code, 200);
    // The first bytes: the big file is being read now, the rest not yet.
    let mut first = vec![0u8; 4096];
    reader.read_exact(&mut first).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mut f = std::fs::File::options().append(true).open(&big).unwrap();
    f.write_all(b"more at the end").unwrap();
    drop(f);
    std::fs::remove_file(w.place.root().join("Set/c-gone.txt")).unwrap();
    // The rest, put back behind the first bytes read.
    let path = w.place.dir.path().join("changed.zip");
    let rest_path = w.place.dir.path().join("rest.bin");
    let mut whole = std::io::Cursor::new(first).chain(reader);
    let mut chunked = BufReader::new(&mut whole);
    let (_, ended) = save_sparse(&mut chunked, &rest_path);
    assert!(ended, "the zip ended with its last chunk");
    std::fs::rename(&rest_path, &path).unwrap();
    unzip_ok(&path);
    let mut names = python_names(&path);
    names.sort();
    assert_eq!(
        names,
        [
            "Set/",
            "Set/a-big.bin",
            "Set/b-small.txt",
            "Set/d-after.txt",
            "TidyDrive - read this.txt"
        ]
    );
    let text = String::from_utf8(python_read(&path, "TidyDrive - read this.txt")).unwrap();
    assert!(
        text.contains("Files that changed while they were read (what was read is in the zip):\r\n  Set/a-big.bin"),
        "{text}"
    );
    assert!(
        text.contains(
            "Files that were gone when their turn came (not in the zip):\r\n  Set/c-gone.txt"
        ),
        "{text}"
    );
    assert_eq!(python_read(&path, "Set/d-after.txt"), b"after");
    // Read up to the size it had when opened, no more (round 1, MUST 6).
    assert_eq!(python_size(&path, "Set/a-big.bin"), 96 << 20);
}

fn python_size(zip: &Path, name: &str) -> u64 {
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, zipfile\nprint(zipfile.ZipFile(sys.argv[1]).getinfo(sys.argv[2]).file_size)",
        ])
        .arg(zip)
        .arg(name)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// Route plan 6: Zip64 past 4 GiB (a sparse made-up file), read by Python and `unzip -t`.
#[test]
fn a_zip_past_four_gib_opens() {
    let w = world("", &[], |p| p.put("Huge/small.txt", b"small"));
    let huge = w.place.root().join("Huge/huge.bin");
    let f = std::fs::File::create(&huge).unwrap();
    f.set_len((4 << 30) + (300 << 20)).unwrap();
    // One byte that is not zero, past 4 GiB, so the CRC proves the far end was read.
    use std::os::unix::fs::FileExt;
    f.write_at(b"!", (4 << 30) + 12345).unwrap();
    drop(f);
    let t = w.token(&w.owner, json!([rel("Huge")]));
    let (mut reader, code, _) = open_stream(
        &w.server,
        &format!("/api/zip/{}", t["token"].as_str().unwrap()),
        &w.owner,
    );
    assert_eq!(code, 200);
    let path = w.place.dir.path().join("huge.zip");
    let (size, ended) = save_sparse(&mut reader, &path);
    assert!(ended);
    assert!(size > (4 << 30) + (300 << 20));
    unzip_ok(&path);
    let mut names = python_names(&path);
    names.sort();
    assert_eq!(names, ["Huge/", "Huge/huge.bin", "Huge/small.txt"]);
    assert_eq!(python_read(&path, "Huge/small.txt"), b"small");
    // Zip64 fields only where needed: the big file, and the one that starts past 4 GiB; the end
    // records, as the central directory starts past 4 GiB (MUST 6).
    assert_eq!(zip64_used(&path), (2, true));
}

/// Route plan 6: more than 65,535 entries.
#[test]
fn a_zip_of_more_than_65535_entries_opens() {
    let w = world("", &[], |p| p.put("Lots/0/keep.txt", b"keep"));
    // Made after the scan: the zip walks the disk, not the index.
    let lots = w.place.root().join("Lots");
    for d in 0..70 {
        let dir = lots.join(format!("{d:02}"));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..1000 {
            std::fs::File::create(dir.join(format!("{i:04}.txt"))).unwrap();
        }
    }
    let t = w.token(&w.owner, json!([rel("Lots")]));
    assert_eq!(t["files"], 70_001, "{t}");
    let reply = w.fetch(&w.owner, t["token"].as_str().unwrap());
    let zip = saved(&w, &reply, "lots.zip");
    unzip_ok(&zip);
    let names = python_names(&zip);
    assert_eq!(names.len(), 70_001 + 72);
    assert_eq!(python_read(&zip, "Lots/0/keep.txt"), b"keep");
    // No entry needs Zip64 fields; only the end does, for the count (MUST 6).
    assert_eq!(zip64_used(&zip), (0, true));
    assert_eq!(libarchive_ok(&zip), 70_001 + 72);
}

/// Route plan 9: a zip takes a stream slot (two per login); Eject cuts a drive's zip.
#[test]
fn a_zip_takes_a_stream_slot_and_eject_cuts_a_drive_zip() {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(drive.join("Big")).unwrap();
    std::fs::File::create(drive.join("Big/big.bin"))
        .unwrap()
        .set_len(256 << 20)
        .unwrap();
    put_on(&drive, "Big/small.txt", b"small");
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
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
    server.scan(&owner);
    let thing = json!({"place": "drive:7e57d71e_fde44e5888ba", "rel": hex_of(b"Big")});
    // Round 1, MUST 7: drives are not a viewer's to look into at all (`roles::role_allows`), so
    // a viewer's zip of a drive thing gets the one same answer as a thing that is not there;
    // family may look at drives, so theirs is counted.
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    let family = server.person(&owner, "Asha", "family", &["Kids"]);
    let ask = |cookie: &str, t: &Value| {
        let r = server.post("/api/zip", cookie, &json!({"things": [t]}).to_string());
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    };
    let missing = json!({"place": "drive:7e57d71e_fde44e5888ba", "rel": hex_of(b"None")});
    let one = (404, json!({"error": NOT_SHOWN}).to_string());
    assert_eq!(ask(&viewer, &thing), one, "a viewer and a drive");
    assert_eq!(ask(&viewer, &missing), one, "a viewer and nothing");
    assert_eq!(ask(&owner, &missing), one, "the owner and nothing");
    assert_eq!(ask(&family, &thing).0, 200, "family may look at drives");
    let token = |cookie: &str| -> String {
        let r = server.post("/api/zip", cookie, &json!({"things": [thing]}).to_string());
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()["token"].as_str().unwrap().to_string()
    };
    let (t1, t2, t3) = (token(&owner), token(&owner), token(&owner));
    let (a1, c, _) = open_stream(&server, &format!("/api/zip/{t1}"), &owner);
    assert_eq!(c, 200);
    let (a2, c, _) = open_stream(&server, &format!("/api/zip/{t2}"), &owner);
    assert_eq!(c, 200);
    let third = server.get(&format!("/api/zip/{t3}"), &owner);
    assert_eq!(third.code, 429, "two per login");
    assert!(
        third.json()["error"]
            .as_str()
            .unwrap()
            .starts_with("Too many files are being shown or downloaded at once."),
        "{}",
        third.json()
    );

    let eject = server.post(
        "/api/drives/eject",
        &owner,
        r#"{"disk":"usb-Test_Model_TESTSERIAL01"}"#,
    );
    assert_eq!(eject.code, 200, "{}", String::from_utf8_lossy(&eject.body));
    assert!(
        helper
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|a| a["op"] == "eject")
    );
    for mut stream in [a1, a2] {
        stream
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let start = Instant::now();
        let mut sink = vec![0u8; 1 << 20];
        let mut got = 0usize;
        let mut tail = Vec::new();
        loop {
            match stream.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    got += n;
                    tail = sink[..n].to_vec();
                }
            }
        }
        assert!(got < 256 << 20, "the zip was cut before its end");
        assert!(
            !tail.ends_with(b"0\r\n\r\n"),
            "a cut zip does not end as a whole one"
        );
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}

/// Reads the rest of a chunked answer, waiting `wait` after each block as a slow line does: how
/// many bytes came, and whether the answer ended as a whole one (with its last chunk).
fn rest_of(mut stream: BufReader<TcpStream>, wait: Duration) -> (u64, bool) {
    let limit = Some(Duration::from_secs(20));
    stream.get_ref().set_read_timeout(limit).unwrap();
    let (mut got, mut block) = (0u64, vec![0u8; 256 << 10]);
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).unwrap_or(0) == 0 {
            return (got, false);
        }
        let mut left = usize::from_str_radix(line.trim(), 16).unwrap();
        if left == 0 {
            return (got, true);
        }
        left += 2;
        while left > 0 {
            let want = left.min(block.len());
            if stream.read_exact(&mut block[..want]).is_err() {
                return (got, false);
            }
            got += want as u64;
            left -= want;
            std::thread::sleep(wait);
        }
    }
}

/// A folder of 64 MB asked for as one zip, by a program with these test hooks: the open answer.
fn big_zip(env: &[(&'static str, String)]) -> (World, BufReader<TcpStream>) {
    let w = world("", env, |p| {
        p.put("Photos/a.txt", b"a");
        let big = std::fs::File::create(p.root().join("Photos/big.bin")).unwrap();
        big.set_len(64 << 20).unwrap();
    });
    let t = w.token(&w.owner, json!([rel("Photos")]));
    let path = format!("/api/zip/{}", t["token"].as_str().unwrap());
    let (stream, code, _) = open_stream(&w.server, &path, &w.owner);
    assert_eq!(code, 200);
    (w, stream)
}

/// UPLOAD-1: a zip has no length, so only a broken end tells the browser that it was cut. The
/// person's side is slower than the disk here, as it nearly always is.
#[test]
fn a_zip_ends_whole_only_when_it_is_whole() {
    let slow = Duration::from_millis(4);
    let (_w, stream) = big_zip(&[]);
    let (got, whole) = rest_of(stream, slow);
    assert!(whole && got > 64 << 20, "a whole zip: {got} bytes, {whole}");
    let wrong: Vec<&str> = [
        ("a disk error", "zip_read:41"),
        ("a fault of the program", "zip_panic:41"),
    ]
    .into_iter()
    .filter_map(|(what, step)| {
        let (_w, stream) = big_zip(&[("TIDYDRIVE_FAILSTEP", step.into())]);
        let (got, whole) = rest_of(stream, slow);
        assert!(got < 64 << 20, "{what}: the zip was cut");
        whole.then_some(what)
    })
    .collect();
    assert!(wrong.is_empty(), "ended as a whole zip after {wrong:?}");
}

#[test]
fn a_zip_whose_reader_stopped_for_too_long_does_not_end_as_a_whole_one() {
    let (_w, stream) = big_zip(&[("TIDYDRIVE_ZIP_MOST_STALL_MS", "700".into())]);
    std::thread::sleep(Duration::from_secs(3));
    let (got, whole) = rest_of(stream, Duration::ZERO);
    assert!(got < 64 << 20, "the zip was cut");
    assert!(!whole, "{got} bytes of 64 MB ended as a whole zip");
}

/// As the test above of the slots, but the Eject comes when the person's side is full already.
#[test]
fn an_eject_after_a_while_does_not_end_a_drive_zip_as_a_whole_one() {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(drive.join("Photos")).unwrap();
    let big = std::fs::File::create(drive.join("Photos/big.bin")).unwrap();
    big.set_len(64 << 20).unwrap();
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let extra = format!(
        "{}[drives]\nsocket='{}'\nroot='{}'\n",
        safety_extra(""),
        socket.display(),
        drives.display()
    );
    let env = [("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    let (server, _config) = serve_env(&place, "data", "", &extra, &env);
    let owner = server.login();
    server.scan(&owner);
    let thing = json!({"place": "drive:7e57d71e_fde44e5888ba", "rel": hex_of(b"Photos")});
    let ask = json!({"things": [thing]}).to_string();
    let t = server.post("/api/zip", &owner, &ask).json();
    let path = format!("/api/zip/{}", t["token"].as_str().unwrap());
    let (stream, code, _) = open_stream(&server, &path, &owner);
    assert_eq!(code, 200);
    std::thread::sleep(Duration::from_secs(2));
    let disk = r#"{"disk":"usb-Test_Model_TESTSERIAL01"}"#;
    let eject = server.post("/api/drives/eject", &owner, disk);
    assert_eq!(eject.code, 200, "{}", String::from_utf8_lossy(&eject.body));
    let (got, whole) = rest_of(stream, Duration::ZERO);
    assert!(got < 64 << 20, "the zip was cut");
    assert!(!whole, "{got} bytes of 64 MB ended as a whole zip");
}

/// The wall lets everyone who may browse ask for a zip; an upload is never a viewer's (T10).
#[test]
fn the_wall_lets_family_and_viewers_ask_for_a_zip() {
    use tidydrive::web_safe::{family_may_use, viewer_may_use};
    assert!(family_may_use("/api/zip"));
    assert!(family_may_use("/api/zip/abc"));
    for everything in [true, false] {
        assert!(viewer_may_use("/api/zip", false, everything));
        assert!(viewer_may_use("/api/zip/abc", true, everything));
        assert!(!viewer_may_use("/api/files/upload", false, everything));
    }
    assert!(family_may_use("/api/files/upload"));
}

/// Round 1, SHOULD 10: at most 20 tokens wait to be used, per login.
#[test]
fn at_most_twenty_tokens_wait_per_login() {
    let w = world("", &[], |p| p.put("Photos/a.jpg", &noise(1, 100)));
    for _ in 0..20 {
        w.token(&w.owner, json!([rel("Photos/a.jpg")]));
    }
    let r = w.ask(&w.owner, json!([rel("Photos/a.jpg")]));
    assert_eq!(r.code, 429, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains("Too many downloads are waiting"));
    // Another login has its own twenty.
    let other = w.server.login();
    w.token(&other, json!([rel("Photos/a.jpg")]));
    // One used frees one.
    let t = w.token(&other, json!([rel("Photos/a.jpg")]));
    assert_eq!(w.fetch(&other, t["token"].as_str().unwrap()).code, 200);
    // Five minutes on, the old ones are gone.
    w.later(300);
    w.token(&w.owner, json!([rel("Photos/a.jpg")]));
}

/// Round 1, SHOULD 9: a name longer than a zip entry can hold (65,535 bytes) is left out and
/// listed in the read-this entry, never cut.
#[test]
fn a_name_too_long_for_a_zip_is_left_out_and_listed() {
    let w = world("", &[], |p| p.put("Deep/top.txt", b"top"));
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    let mut fd = openat(
        rustix::fs::CWD,
        w.place.root().join("Deep"),
        OFlags::DIRECTORY,
        Mode::empty(),
    )
    .unwrap();
    // 270 folders of 250 bytes: past 65,535 bytes from the top of the zip.
    for i in 0..270 {
        let name = format!("{i:03}{}", "n".repeat(247));
        mkdirat(&fd, &name, Mode::from(0o755)).unwrap();
        fd = openat(&fd, &name, OFlags::DIRECTORY, Mode::empty()).unwrap();
    }
    let f = openat(
        &fd,
        "end.txt",
        OFlags::WRONLY | OFlags::CREATE,
        Mode::from(0o644),
    )
    .unwrap();
    rustix::io::write(&f, b"end").unwrap();
    let t = w.token(&w.owner, json!([rel("Deep")]));
    let zip = saved(
        &w,
        &w.fetch(&w.owner, t["token"].as_str().unwrap()),
        "deep.zip",
    );
    // `unzip` cuts names longer than its own limit (and says so), so it is not asked here.
    libarchive_ok(&zip);
    let names = python_names(&zip);
    assert!(names.iter().all(|n| n.len() <= 65_535));
    assert!(names.contains(&"Deep/top.txt".to_string()));
    let text = String::from_utf8(python_read(&zip, "TidyDrive - read this.txt")).unwrap();
    assert!(
        text.contains("Names too long for a zip"),
        "{}",
        &text[..200.min(text.len())]
    );
    assert!(text.contains("end.txt"));
}

/// Group 3 panel, security SHOULD 2: a name made outside the app (an SMB client on Linux or a
/// Mac, a USB drive) never becomes, inside the zip, a drive letter, a name Windows trims to
/// "..", a character Windows refuses, or a device name. The name on the disk is not changed.
#[test]
fn names_in_a_zip_are_plain_names_for_windows() {
    use tidydrive::zipout::zip_name;
    let one = |s: &str| zip_name(&[s.as_bytes().to_vec()]);
    assert_eq!(one("C:"), "C_");
    assert_eq!(zip_name(&[b"C:".to_vec(), b"y.txt".to_vec()]), "C_/y.txt");
    assert_eq!(one(".. "), ".. _");
    assert_eq!(one("..."), "..._");
    assert_eq!(one("name."), "name._");
    assert_eq!(one("a*b?c\"d<e>f|g"), "a_b_c_d_e_f_g");
    assert_eq!(one("tab\there"), "tab_here");
    // "AUX " would be AUX to Windows (it trims the space); with the "_" after the space it
    // is a plain name.
    assert_eq!(one("AUX "), "AUX _");
    for dev in ["CON", "con", "Nul.txt", "COM1", "lpt9.log", "aux.tar.gz"] {
        assert!(one(dev).starts_with('_'), "{dev} -> {}", one(dev));
    }
    for plain in [
        "COM0",
        "CONSOLE.txt",
        "Photos",
        "Trip 2020",
        "a.b.c",
        ".hidden",
    ] {
        assert_eq!(one(plain), plain);
    }
    assert_eq!(zip_name(&[b"..".to_vec(), b"x".to_vec()]), "x");
}

/// Reads the head of a zip whose first file is big, lets `meanwhile` change something, waits
/// until the walk must have seen it, and reads the rest into `name`: the path, and whether the
/// answer ended as a whole one.
fn with_a_change_meanwhile(
    w: &World,
    cookie: &str,
    things: Value,
    name: &str,
    meanwhile: impl FnOnce(),
) -> (PathBuf, bool) {
    let t = w.token(cookie, things);
    let (mut reader, code, _) = open_stream(
        &w.server,
        &format!("/api/zip/{}", t["token"].as_str().unwrap()),
        cookie,
    );
    assert_eq!(code, 200);
    let mut first = vec![0u8; 4096];
    reader.read_exact(&mut first).unwrap();
    // Longer than the walk goes without asking again, so what comes next is asked anew.
    std::thread::sleep(Duration::from_millis(300));
    meanwhile();
    std::thread::sleep(Duration::from_millis(1500));
    let path = w.place.dir.path().join(name);
    let mut whole = std::io::Cursor::new(first).chain(reader);
    let (_, ended) = save_sparse(&mut BufReader::new(&mut whole), &path);
    (path, ended)
}

fn big_file(w: &World, path: &str, mib: u64) {
    let at = w.place.root().join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::File::create(at)
        .unwrap()
        .set_len(mib << 20)
        .unwrap();
}

/// BL.2 h, security SHOULD 3 of the group 3 panel: what is hidden while the zip is being sent is
/// not given any more, in a folder walked into later and in a thing chosen later.
#[test]
fn what_is_hidden_while_the_zip_is_sent_is_left_out() {
    let w = world("", &[], |p| {
        p.put("Photos/z.jpg", &noise(1, 100));
        p.put("Owner/open.jpg", &noise(2, 100));
        p.put("Owner/Private/b.jpg", &noise(3, 100));
    });
    big_file(&w, "Photos/a-big.bin", 96);
    let viewer = w.server.person(&w.owner, "Mira", "viewer", &[]);
    let things = json!([rel("Photos"), rel("Owner"), rel("Owner/Private/b.jpg")]);
    let (zip, ended) = with_a_change_meanwhile(&w, &viewer, things.clone(), "hid.zip", || {
        w.hide(&["Owner/Private"]);
    });
    assert!(ended);
    unzip_ok(&zip);
    assert_eq!(
        python_names(&zip),
        [
            "Photos/",
            "Photos/a-big.bin",
            "Photos/z.jpg",
            "Owner/",
            "Owner/open.jpg"
        ]
    );
    // The owner is shown hidden folders: the same change takes nothing from them.
    w.hide(&[]);
    let (zip, ended) = with_a_change_meanwhile(&w, &w.owner, things, "own.zip", || {
        w.hide(&["Owner/Private"]);
    });
    assert!(ended);
    assert_eq!(python_names(&zip).len(), 8);
}

/// The file being sent when it is hidden ends there, and the zip says so and stays whole.
#[test]
fn a_file_hidden_while_it_is_sent_ends_there_and_is_listed() {
    let w = world("", &[], |p| p.put("Owner/Private/z.jpg", &noise(1, 100)));
    big_file(&w, "Owner/Private/a-big.bin", 96);
    let viewer = w.server.person(&w.owner, "Mira", "viewer", &[]);
    let (zip, ended) =
        with_a_change_meanwhile(&w, &viewer, json!([rel("Owner")]), "mid.zip", || {
            w.hide(&["Owner/Private"]);
        });
    assert!(ended);
    unzip_ok(&zip);
    assert_eq!(
        python_names(&zip),
        [
            "Owner/",
            "Owner/Private/",
            "Owner/Private/a-big.bin",
            "TidyDrive - read this.txt"
        ]
    );
    assert!(python_size(&zip, "Owner/Private/a-big.bin") < 96 << 20);
    let text = String::from_utf8(python_read(&zip, "TidyDrive - read this.txt")).unwrap();
    assert!(
        text.contains(
            "Not yours to see any more while they were read (only the first part is in the zip):\r\n  Owner/Private/a-big.bin"
        ),
        "{text}"
    );
}

/// A person who logs out, is taken off the People list, or gets other folders while their zip
/// is sent: the stream of the first two is cut, the third gets only what is theirs now.
#[test]
fn a_person_gone_or_with_other_folders_gets_no_more_of_a_zip() {
    let w = world("", &[], |p| {
        p.put("Kids/Asha/z.jpg", &noise(1, 100));
        p.put("Work/a.jpg", &noise(2, 100));
    });
    big_file(&w, "Kids/Asha/a-big.bin", 96);
    let both = || json!([rel("Kids/Asha"), rel("Work")]);
    let neha = w
        .server
        .person(&w.owner, "Neha", "family", &["Kids/Asha", "Work"]);
    let (_, ended) = with_a_change_meanwhile(&w, &neha, both(), "out.zip", || {
        assert_eq!(w.server.post("/api/logout", &neha, "{}").code, 200);
    });
    assert!(!ended, "a zip goes on after its login ended");
    let ravi = w
        .server
        .person(&w.owner, "Ravi", "family", &["Kids/Asha", "Work"]);
    let sql = |sql: &str| {
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        conn.execute(sql, []).unwrap();
    };
    let (_, ended) = with_a_change_meanwhile(&w, &ravi, both(), "gone.zip", || {
        sql("DELETE FROM people WHERE name='Ravi'");
    });
    assert!(!ended, "a zip goes on for a person who is gone");
    let asha = w
        .server
        .person(&w.owner, "Asha", "family", &["Kids/Asha", "Work"]);
    let (zip, ended) = with_a_change_meanwhile(&w, &asha, both(), "less.zip", || {
        sql("UPDATE people SET folders='[\"Kids/Asha\"]' WHERE name='Asha'");
    });
    assert!(ended);
    assert_eq!(
        python_names(&zip),
        ["Asha/", "Asha/a-big.bin", "Asha/z.jpg"]
    );
}

/// Security NIT 4 of the group 3 panel: a login with 20 downloads waiting is refused before
/// anything is counted.
#[test]
fn the_waiting_downloads_are_asked_before_the_count() {
    let w = world("", &[("TIDYDRIVE_ZIP_MOST_ENTRIES", "2".into())], |p| {
        for i in 0..4 {
            p.put(&format!("Photos/{i}.jpg"), &noise(i, 100));
        }
    });
    for _ in 0..20 {
        w.token(&w.owner, json!([rel("Photos/0.jpg")]));
    }
    // Counted, this would say that it is too much for one download.
    let r = w.ask(&w.owner, json!([rel("Photos")]));
    assert_eq!(r.code, 429, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains("Too many downloads are waiting"));
}

/// The same NIT: one count at a time per login; another login has its own.
#[test]
fn one_login_counts_one_download_at_a_time() {
    let w = world("", &[("TIDYDRIVE_SLOW", "zip_count:1500".into())], |p| {
        p.put("Photos/a.jpg", &noise(1, 100))
    });
    let other = w.server.login();
    std::thread::scope(|s| {
        let first = s.spawn(|| w.ask(&w.owner, json!([rel("Photos")])));
        std::thread::sleep(Duration::from_millis(400));
        let elsewhere = s.spawn(|| w.ask(&other, json!([rel("Photos")])));
        let r = w.ask(&w.owner, json!([rel("Photos")]));
        assert_eq!(r.code, 429, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(
            r.json()["error"],
            "TidyDrive is still counting your last download. Wait until it is ready, then press Download again."
        );
        assert_eq!(first.join().unwrap().code, 200);
        assert_eq!(elsewhere.join().unwrap().code, 200);
    });
    // Over, so the next one is counted; a refused choice frees the login too.
    assert_eq!(w.ask(&w.owner, json!([rel("Photos/none.jpg")])).code, 404);
    assert_eq!(w.ask(&w.owner, json!([rel("Photos")])).code, 200);
}

/// Security R2-1 of the group 3 panel: names that differ only in capitals get two names in the
/// zip, whole folders too, as Windows would put them on one.
#[test]
fn names_that_differ_only_in_capitals_do_not_meet_in_a_zip() {
    let w = world("", &[], |p| {
        p.put("Set/A.txt", b"one");
        p.put("Set/a.txt", b"two");
        p.put("Set/Trip/x.txt", b"three");
        p.put("Set/trip/x.txt", b"four");
    });
    let t = w.token(&w.owner, json!([rel("Set")]));
    let zip = saved(
        &w,
        &w.fetch(&w.owner, t["token"].as_str().unwrap()),
        "c.zip",
    );
    assert_eq!(
        python_names(&zip),
        [
            "Set/",
            "Set/A.txt",
            "Set/Trip/",
            "Set/Trip/x.txt",
            "Set/a (2).txt",
            "Set/trip (2)/",
            "Set/trip (2)/x.txt"
        ]
    );
    assert_eq!(python_read(&zip, "Set/a (2).txt"), b"two");
    assert_eq!(python_read(&zip, "Set/trip (2)/x.txt"), b"four");
}

/// A move by Sam, planned and pressed.
fn move_to(w: &World, from: &str, to: &str) {
    let ask = json!({"action": "move", "things": [rel(from)], "to": rel(to)}).to_string();
    let r = w.server.post("/api/files/plan", &w.owner, &ask);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let p = r.json();
    assert_eq!(p["problem"], "", "{p}");
    let press = json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string();
    let r = w.server.post("/api/files/run", &w.owner, &press);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
}

/// Kids/Asha with Album and more, and a hidden folder of Sam's to move things to.
fn world_to_move_in(env: &[(&'static str, String)], big: &str) -> (World, String) {
    let w = world("", env, |p| {
        for name in ["Album/Sub/z.jpg", "Album/b.jpg", "Album/z.jpg", "end.jpg"] {
            p.put(&format!("Kids/Asha/{name}"), &noise(1, 100));
        }
        p.put("Owner/Private/b.jpg", &noise(3, 100));
    });
    if !big.is_empty() {
        big_file(&w, big, 96);
    }
    w.hide(&["Owner/Private"]);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    (w, asha)
}

/// A file whose folder is moved out of sight while it is sent: the download fails, and nothing
/// of the folder's new place is in what came.
#[test]
fn a_file_moved_out_of_sight_while_it_is_sent_cuts_the_zip() {
    let (w, asha) = world_to_move_in(&[], "Kids/Asha/Album/A-big.bin");
    let things = json!([rel("Kids/Asha")]);
    let (zip, ended) = with_a_change_meanwhile(&w, &asha, things, "cut.zip", || {
        move_to(&w, "Kids/Asha/Album", "Owner/Private");
        w.place
            .put("Owner/Private/Album/Sub/secret.txt", b"only for Sam");
    });
    assert!(!ended, "the download looks whole");
    let came = std::fs::read(&zip).unwrap();
    assert!(came.len() < 96 << 20);
    for name in [&b"secret.txt"[..], b"z.jpg"] {
        assert!(!came.windows(name.len()).any(|x| x == name));
    }
}

/// A chosen folder that is moved out of sight before its turn is left out and named by its old
/// path. The owner, who is shown everything, gets it as before.
#[test]
fn a_folder_moved_out_of_sight_before_its_turn_is_left_out_of_the_zip() {
    for owner in [false, true] {
        let (w, asha) = world_to_move_in(&[], "Kids/Asha/A-big.bin");
        let who = if owner { &w.owner } else { &asha };
        let things = json!([rel("Kids/Asha/A-big.bin"), rel("Kids/Asha/Album")]);
        let (zip, ended) = with_a_change_meanwhile(&w, who, things, "left.zip", || {
            move_to(&w, "Kids/Asha/Album", "Owner/Private");
            w.place
                .put("Owner/Private/Album/secret.txt", b"only for Sam");
        });
        assert!(ended);
        unzip_ok(&zip);
        let names = python_names(&zip);
        if owner {
            assert!(names.contains(&"Album/secret.txt".to_string()), "{names:?}");
            continue;
        }
        assert_eq!(names, ["A-big.bin", "TidyDrive - read this.txt"]);
        let text = String::from_utf8(python_read(&zip, "TidyDrive - read this.txt")).unwrap();
        assert!(
            text.contains("Folders that were not at their place any more (nothing after that is in the zip):\r\n  Album\r\n"),
            "{text}"
        );
        assert!(!text.contains("Private"), "{text}");
    }
}

/// A folder moved out of sight between two of its files: the rest of it is left out, and what
/// follows it is in the zip.
#[test]
fn a_folder_moved_out_of_sight_between_two_files_gives_no_more() {
    let (w, asha) = world_to_move_in(&[("TIDYDRIVE_SLOW", "zip_next:1500".into())], "");
    let t = w.token(&asha, json!([rel("Kids/Asha")]));
    let path = format!("/api/zip/{}", t["token"].as_str().unwrap());
    let (mut reader, code, _) = open_stream(&w.server, &path, &asha);
    assert_eq!(code, 200);
    // The entries come one after another: the head of Album/ is there, so its first name waits.
    let mut came = Vec::new();
    let mut one = [0u8; 1];
    while !came.windows(11).any(|x| x == b"Asha/Album/") {
        reader.read_exact(&mut one).unwrap();
        came.push(one[0]);
    }
    let root = w.place.root();
    std::fs::rename(
        root.join("Kids/Asha/Album"),
        root.join("Owner/Private/Album"),
    )
    .unwrap();
    let zip = w.place.dir.path().join("between.zip");
    let mut whole = std::io::Cursor::new(came).chain(reader);
    let (_, ended) = save_sparse(&mut BufReader::new(&mut whole), &zip);
    assert!(ended);
    unzip_ok(&zip);
    assert_eq!(
        python_names(&zip),
        [
            "Asha/",
            "Asha/Album/",
            "Asha/end.jpg",
            "TidyDrive - read this.txt"
        ]
    );
    let text = String::from_utf8(python_read(&zip, "TidyDrive - read this.txt")).unwrap();
    assert!(text.contains("\r\n  Asha/Album\r\n"), "{text}");
}

/// A file that is replaced by a new one while it is sent was not moved: the zip stays whole and
/// lists it as changed, for a family member as for the owner.
#[test]
fn a_file_replaced_while_it_is_sent_does_not_cut_the_zip() {
    let (w, asha) = world_to_move_in(&[], "Kids/Asha/A-big.bin");
    let things = json!([rel("Kids/Asha")]);
    let (zip, ended) = with_a_change_meanwhile(&w, &asha, things, "new.zip", || {
        w.place.put("Kids/Asha/new.bin", b"new");
        let at = w.place.root().join("Kids/Asha");
        std::fs::rename(at.join("new.bin"), at.join("A-big.bin")).unwrap();
    });
    assert!(ended);
    unzip_ok(&zip);
    assert_eq!(python_size(&zip, "Asha/A-big.bin"), 96 << 20);
    let text = String::from_utf8(python_read(&zip, "TidyDrive - read this.txt")).unwrap();
    assert!(text.contains("changed while they were read"), "{text}");
}

/// Review 2: one of two names of a file is removed while the file is sent. It is no move: the zip
/// stays whole.
#[test]
fn a_second_name_removed_while_its_file_is_sent_does_not_cut_the_zip() {
    let (w, asha) = world_to_move_in(&[], "Kids/Asha/Album/A-big.bin");
    w.place.link("Kids/Asha/Album/A-big.bin", "Owner/other.bin");
    let things = json!([rel("Kids/Asha/Album")]);
    let (zip, ended) = with_a_change_meanwhile(&w, &asha, things, "names.zip", || {
        std::fs::remove_file(w.place.root().join("Kids/Asha/Album/A-big.bin")).unwrap();
    });
    assert!(ended, "the zip was cut");
    unzip_ok(&zip);
    assert!(python_names(&zip).contains(&"Album/z.jpg".to_string()));
}
