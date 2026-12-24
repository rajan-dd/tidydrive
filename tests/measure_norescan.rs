//! Backlog 18, step 1 D: a measurement, not a check. On a made-up Archive of FILES_N files (280,000),
//! through the real program with its real 60-second wait: for a copy, a move, a rename, an
//! upload, a new folder and an Undo, the time from the action's end until the index has it, the
//! time until the marks are right (no whole scan wanted or running), and the scans started.
//!
//! Ignored in the gate; run by hand with `cargo test --release --features testing --test
//! measure_norescan -- --ignored --nocapture`. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

/// FILES_N files in folders of 100; every content is there twice (Old/… and Keep/…).
fn made_up(place: &Place, n: usize) {
    let root = place.root();
    let when = std::time::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    std::thread::scope(|s| {
        for t in 0..8 {
            let root = &root;
            s.spawn(move || {
                for d in (t..n / 200).step_by(8) {
                    for top in ["Old", "Keep"] {
                        let dir = root.join(format!("{top}/{:03}/{d:05}", d / 50));
                        std::fs::create_dir_all(&dir).unwrap();
                        for i in 0..100 {
                            let k = d * 100 + i;
                            let path = dir.join(format!("{i}.jpg"));
                            std::fs::write(&path, noise(k as u64, 200 + k % 3000)).unwrap();
                            let f = std::fs::File::options().write(true).open(&path).unwrap();
                            f.set_modified(when).unwrap();
                        }
                    }
                }
            });
        }
    });
    std::fs::create_dir_all(root.join("Work")).unwrap();
    std::fs::write(root.join("Work/notes.txt"), b"notes").unwrap();
}

struct Bench {
    server: Server,
    owner: String,
    conn: Connection,
}

impl Bench {
    fn one(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn whole_scans(&self) -> i64 {
        self.one("SELECT count(*) FROM runs WHERE scope IS NULL")
    }
    fn scoped_scans(&self) -> i64 {
        self.one("SELECT count(*) FROM runs WHERE scope IS NOT NULL")
    }
    fn settled(&self) -> bool {
        self.one(
            "SELECT NOT EXISTS(SELECT 1 FROM settings WHERE key='rescan_wanted')
                AND NOT EXISTS(SELECT 1 FROM runs WHERE state='running')",
        ) != 0
    }
    fn press(&self, req: Value) -> Value {
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &req.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let p = plan.json();
        assert_eq!(p["problem"], "", "{p}");
        let run = self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
        );
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        let mut out = run.json();
        out["plan"] = p["id"].clone();
        out
    }
    /// Waits for a job's end, by its row.
    fn job_over(&self, id: i64) {
        loop {
            let state: String = self
                .conn
                .query_row("SELECT state FROM file_jobs WHERE id=?1", [id], |r| {
                    r.get(0)
                })
                .unwrap();
            if state == "done" {
                return;
            }
            assert!(state != "failed" && state != "stopped", "{state}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn action(&self, what: &str, name: &str, folder: &str, gone: bool, act: impl FnOnce(&Bench)) {
        assert!(self.settled());
        let (whole, scoped) = (self.whole_scans(), self.scoped_scans());
        let start = Instant::now();
        act(self);
        let took = start.elapsed().as_secs_f64();
        let end = Instant::now();
        let mut in_index = None;
        loop {
            if in_index.is_none() {
                let root = self.one("SELECT id FROM roots");
                let dir = tidydrive::db::dir_at(&self.conn, root, folder.as_bytes())
                    .unwrap()
                    .unwrap();
                let there: bool = self
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM files WHERE dir_id=?1 AND name=?2 AND status<>'gone')
                             OR EXISTS(SELECT 1 FROM dirs WHERE parent_id=?1 AND name=?2)",
                        rusqlite::params![dir, name.as_bytes()],
                        |r| r.get(0),
                    )
                    .unwrap();
                if there != gone {
                    in_index = Some(end.elapsed().as_secs_f64());
                }
            }
            if self.settled() && in_index.is_some() {
                break;
            }
            assert!(
                end.elapsed() < Duration::from_secs(300),
                "{what}: never settled"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let right = end.elapsed().as_secs_f64();
        let scan: (f64, i64) = self
            .conn
            .query_row(
                "SELECT finished-started,bytes_read FROM runs ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get::<_, i64>(0)? as f64, r.get(1)?)),
            )
            .unwrap();
        println!(
            "NORESCAN {what}: action={took:.2}s in_index={:.2}s marks_right={right:.1}s whole_scans={} scoped_scans={} last_scan={:.0}s read={}B",
            in_index.unwrap(),
            self.whole_scans() - whole,
            self.scoped_scans() - scoped,
            scan.0,
            scan.1
        );
    }
}

fn send(b: &Bench, job: i64, body: &[u8]) {
    let mut s = TcpStream::connect(("127.0.0.1", b.server.port)).unwrap();
    let (host, owner, len) = (b.server.host(), &b.owner, body.len());
    s.write_all(
        format!(
            "POST /api/files/upload?job={job}&n=0&size={len}&mtime=1700000000000 HTTP/1.1\r\n\
             Connection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\n\
             Cookie: {owner}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\n\r\n"
        )
        .as_bytes(),
    )
    .unwrap();
    s.write_all(body).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    assert!(
        all.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&all)
    );
}

#[test]
#[ignore]
fn own_actions_on_a_big_archive() {
    let n: usize = std::env::var("FILES_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(280_000);
    let place = Place::new();
    let t = Instant::now();
    made_up(&place, n);
    println!(
        "NORESCAN made {n} files in {:.0}s",
        t.elapsed().as_secs_f64()
    );
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    for what in ["first", "second"] {
        let t = Instant::now();
        assert_eq!(server.post("/api/scan/start", &owner, "{}").code, 200);
        let end = Instant::now() + Duration::from_secs(600);
        while server.get("/api/progress", &owner).json()["state"] != "done" {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(100));
        }
        println!(
            "NORESCAN {what} whole scan: {:.1}s",
            t.elapsed().as_secs_f64()
        );
    }
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let b = Bench {
        server,
        owner,
        conn,
    };
    println!(
        "NORESCAN index files={} groups={}",
        b.one("SELECT count(*) FROM files"),
        b.one("SELECT count(*) FROM groups")
    );
    let last = |b: &Bench| b.one("SELECT max(seq) FROM history");
    b.action("copy 1 file", "1.jpg", "Work", false, |b| {
        let r = b.press(
            json!({"action": "copy", "things": [rel("Old/000/00000/1.jpg")], "to": rel("Work")}),
        );
        b.job_over(r["plan"].as_i64().unwrap());
    });
    b.action("copy a folder of 100", "00001", "Work", false, |b| {
        let r =
            b.press(json!({"action": "copy", "things": [rel("Old/000/00001")], "to": rel("Work")}));
        b.job_over(r["plan"].as_i64().unwrap());
    });
    b.action("move 1 file", "2.jpg", "Work", false, |b| {
        b.press(
            json!({"action": "move", "things": [rel("Old/000/00000/2.jpg")], "to": rel("Work")}),
        );
    });
    b.action("rename 1 file", "3 new.jpg", "Old/000/00000", false, |b| {
        b.press(json!({"action": "rename", "things": [rel("Old/000/00000/3.jpg")], "name": hex_of(b"3 new.jpg")}));
    });
    let renamed = last(&b);
    b.action("Undo of the rename", "3.jpg", "Old/000/00000", false, |b| {
        let u = b.server.post(
            "/api/files/undo",
            &b.owner,
            &json!({"seq": renamed}).to_string(),
        );
        assert_eq!(u.code, 200, "{}", String::from_utf8_lossy(&u.body));
    });
    b.action("upload 1 file", "up.jpg", "Work", false, |b| {
        let body = noise(5, 205);
        let r = b.press(json!({"action": "upload", "to": rel("Work"), "files": [{"name": hex_of(b"up.jpg"), "size": body.len()}]}));
        send(b, r["plan"].as_i64().unwrap(), &body);
    });
    b.action("new folder", "Album", "Work", false, |b| {
        b.press(json!({"action": "new_folder", "to": rel("Work"), "name": hex_of(b"Album")}));
    });
}
