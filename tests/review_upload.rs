//! Upload and Download as zip, from the deep review of 25 Dec 2026 (UPLOAD-2 to 5): each of
//! these faults was there once. Made-up names only (file 13).
#![allow(dead_code, unused_imports, unused_mut)]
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

fn saved(w: &World, reply: &running::Reply, name: &str) -> PathBuf {
    assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
    let (body, whole) = dechunk(reply);
    assert!(whole, "the zip ended with its last chunk");
    let path = w.place.dir.path().join(name);
    std::fs::write(&path, body).unwrap();
    path
}

/// One request of an upload, the raw body as given; `length` is the Content-Length sent.
#[allow(clippy::too_many_arguments)]
fn send_as(
    w: &World,
    cookie: &str,
    job: i64,
    n: usize,
    size: usize,
    length: usize,
    body: &[u8],
    cut: bool,
) -> Option<Reply> {
    let mut s = TcpStream::connect(("127.0.0.1", w.server.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n={n}&size={size}&mtime=1700000000000 HTTP/1.1\r\n\
         Connection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\n\
         Cookie: {cookie}\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\n\r\n"
    );
    s.write_all(head.as_bytes()).unwrap();
    let _ = s.write_all(body);
    if cut {
        // The browser goes away part-way.
        let _ = s.shutdown(std::net::Shutdown::Both);
        return None;
    }
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    let at = all.windows(4).position(|x| x == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&all[..at]).into_owned();
    let code = head.split(' ').nth(1)?.parse().ok()?;
    Some(Reply {
        code,
        head,
        body: all[at + 4..].to_vec(),
    })
}

fn send(w: &World, job: i64, n: usize, body: &[u8]) -> Reply {
    send_as(w, &w.owner, job, n, body.len(), body.len(), body, false).expect("an answer")
}

fn start(w: &World, files: Value) -> i64 {
    let r = w.server.post(
        "/api/files/plan",
        &w.owner,
        &json!({"action": "upload", "to": rel("Other"), "files": files}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let p = r.json();
    let run = w.server.post(
        "/api/files/run",
        &w.owner,
        &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    p["id"].as_i64().unwrap()
}

/// UPLOAD-2: a folder left out of a zip is told, in the words or in the read-this.
#[test]
fn upload_2_a_folder_that_cannot_be_read_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let w = world("", &[], |p| {
        p.put("Trip/a.txt", b"a");
        p.put("Trip/Day 1/b.jpg", b"bbb");
    });
    let day = w.place.root().join("Trip/Day 1");
    let mode = |m| std::fs::set_permissions(&day, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0);
    assert!(
        std::fs::read_dir(&day).is_err(),
        "the test needs no right to pass permission checks"
    );
    let t = w.token(&w.owner, json!([rel("Trip")]));
    let r = w.fetch(&w.owner, t["token"].as_str().unwrap());
    mode(0o755);
    let z = saved(&w, &r, "one.zip");
    let names = python_names(&z);
    let told = names.iter().any(|n| n.contains("read this"))
        && String::from_utf8_lossy(&python_read(&z, "TidyDrive - read this.txt")).contains("Day 1");
    assert!(
        told,
        "Day 1 is left out and nothing says so: left={} words={} zip={names:?}",
        t["left"], t["words"]
    );
}

/// UPLOAD-3: a file that was cut and is not there is never called "sent already".
#[test]
fn upload_3_a_cut_file_is_not_called_sent() {
    let w = world("", &[], |p| p.put("Other/x.txt", b"x"));
    let data = noise(30, 400_000);
    let job = start(
        &w,
        json!([{"name": hex_of(b"cut.bin"), "size": data.len()}, {"name": hex_of(b"later.bin"), "size": 10}]),
    );
    send_as(
        &w,
        &w.owner,
        job,
        0,
        data.len(),
        data.len(),
        &data[..100_000],
        true,
    );
    std::thread::sleep(Duration::from_secs(1));
    let r = send_as(&w, &w.owner, job, 0, data.len(), data.len(), &data, false).unwrap();
    let there = w.place.root().join("Other/cut.bin").exists();
    let words = String::from_utf8_lossy(&r.body).into_owned();
    assert!(
        there || !words.contains("sent already"),
        "not in the folder, and the answer is {} {words}",
        r.code
    );
}

/// UPLOAD-4: no two entries of one zip are one name on Windows.
#[test]
fn upload_4_names_that_are_one_name_on_windows() {
    let w = world("", &[], |p| {
        p.put("One/IMG_1.JPG", b"one");
        p.put("Two/img_1.jpg", b"other");
    });
    let t = w.token(
        &w.owner,
        json!([rel("One/IMG_1.JPG"), rel("Two/img_1.jpg")]),
    );
    let r = w.fetch(&w.owner, t["token"].as_str().unwrap());
    let names = python_names(&saved(&w, &r, "one.zip"));
    let one: std::collections::HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
    assert_eq!(one.len(), names.len(), "one name on Windows: {names:?}");
}

/// UPLOAD-5: server and reader both in India: a file unpacked keeps its time.
#[test]
fn upload_5_an_unpacked_file_keeps_its_time() {
    let w = world("", &[("TZ", "Asia/Kolkata".into())], |p| {
        p.put("Trip/a.jpg", b"a");
        // 1 March 2024, 3:30 AM in India.
        assert!(
            Command::new("touch")
                .args(["-d", "2024-02-29T22:00:00Z"])
                .arg(p.root().join("Trip/a.jpg"))
                .status()
                .unwrap()
                .success()
        );
    });
    let t = w.token(&w.owner, json!([rel("Trip")]));
    let r = w.fetch(&w.owner, t["token"].as_str().unwrap());
    let z = saved(&w, &r, "one.zip");
    let out = w.place.dir.path().join("out");
    assert!(
        Command::new("unzip")
            .env("TZ", "Asia/Kolkata")
            .arg("-q")
            .arg(&z)
            .arg("-d")
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let time = |p: PathBuf| {
        std::fs::metadata(p)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    };
    let off = time(out.join("Trip/a.jpg")) - time(w.place.root().join("Trip/a.jpg"));
    assert!(off.abs() <= 2, "the unpacked file is {off} seconds off");
}
