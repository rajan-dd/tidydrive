//! A rename that was done while History could not be written: the answer says that it was done,
//! its line comes as soon as History works again, or at the next start, and Undo with it.
//! Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct World {
    place: Place,
    path: PathBuf,
    config: tidydrive::config::Config,
    port: u16,
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

impl World {
    fn new() -> World {
        let place = Place::new();
        for (d, n) in [("Old", 1), ("Keep", 2)] {
            place.put(&format!("Work/{d}/a.txt"), &noise(n, 300));
        }
        let port = free_port();
        let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
        World {
            place,
            path,
            config,
            port,
        }
    }

    fn up(&self, env: &[(&str, String)]) -> (Server, String) {
        let s = launch(&self.path, self.port, env);
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        let owner = s.login();
        (s, owner)
    }

    fn rename(&self, s: &Server, owner: &str, from: &str, to: &str) -> Reply {
        let req = json!({"action": "rename", "things": [rel(from)], "name": hex_of(to.as_bytes())});
        let p = s.post("/api/files/plan", owner, &req.to_string()).json();
        assert_eq!(p["problem"], "", "{p}");
        let run = json!({"id": p["id"], "confirm": p["button"], "shown": true});
        s.post("/api/files/run", owner, &run.to_string())
    }

    /// The rows still said to run: they would block other actions on these paths.
    fn running(&self) -> i64 {
        tidydrive::db::open(&self.config.db_path())
            .unwrap()
            .query_row(
                "SELECT count(*) FROM file_jobs WHERE state='running'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn there(&self, path: &str) -> bool {
        self.place.root().join(path).exists()
    }
}

fn lines(s: &Server, owner: &str) -> Vec<Value> {
    s.get("/api/history", owner).json()["lines"]
        .as_array()
        .unwrap()
        .clone()
}

fn undo(s: &Server, owner: &str, line: &Value) -> u16 {
    let ask = json!({"seq": line["seq"]}).to_string();
    s.post("/api/files/undo", owner, &ask).code
}

fn no_history() -> Vec<(&'static str, String)> {
    vec![("TIDYDRIVE_FAILSTEP", "files_history:1".into())]
}

fn done_and_said(w: &World, r: &Reply) {
    let said = String::from_utf8_lossy(&r.body).into_owned();
    assert!(w.there("Work/Spare/a.txt"), "the rename was done");
    assert_eq!(r.code, 200, "it was done, and the answer was: {said}");
    assert!(said.contains("Renamed to 'Spare'"), "{said}");
    assert!(said.contains("History could not be written"), "{said}");
    assert_eq!(w.running(), 0);
}

/// The next start writes the line, once, and its Undo works.
#[test]
fn the_line_of_a_rename_is_written_at_the_next_start() {
    let w = World::new();
    let (s, owner) = w.up(&no_history());
    s.scan(&owner);
    let r = w.rename(&s, &owner, "Work/Old", "Spare");
    done_and_said(&w, &r);
    assert!(lines(&s, &owner).is_empty());
    drop(s);
    for _ in 0..2 {
        let (s, owner) = w.up(&[]);
        let all = lines(&s, &owner);
        assert_eq!(all.len(), 1, "History has no line, so no Undo: {all:?}");
        assert_eq!(all[0]["kind"], "renamed_to");
    }
    let (s, owner) = w.up(&[]);
    assert_eq!(undo(&s, &owner, &lines(&s, &owner)[0]), 200);
    assert!(w.there("Work/Old/a.txt"));
}

/// The next action writes the older line first, then its own.
#[test]
fn the_line_of_a_rename_is_written_before_the_next_action() {
    let w = World::new();
    let (s, owner) = w.up(&no_history());
    s.scan(&owner);
    let r = w.rename(&s, &owner, "Work/Old", "Spare");
    done_and_said(&w, &r);
    let r = w.rename(&s, &owner, "Work/Keep", "Other");
    assert_eq!(r.code, 200);
    assert!(!String::from_utf8_lossy(&r.body).contains("could not be written"));
    let all = lines(&s, &owner);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[1]["text"].as_str().unwrap().contains("'Spare'"));
    assert_eq!(undo(&s, &owner, &all[1]), 200);
    assert!(w.there("Work/Old/a.txt"));
}

/// The program stops between the late line and the word that it is written: no second line.
#[test]
fn an_owed_line_is_never_written_twice() {
    let w = World::new();
    let (s, owner) = w.up(&no_history());
    s.scan(&owner);
    let r = w.rename(&s, &owner, "Work/Old", "Spare");
    done_and_said(&w, &r);
    drop(s);
    let env = [("TIDYDRIVE_FAILPOINT", "files_owed_paid:1".to_string())];
    let mut s = launch(&w.path, w.port, &env);
    let end = Instant::now() + Duration::from_secs(20);
    while s.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(s);
    let (s, owner) = w.up(&[]);
    assert_eq!(lines(&s, &owner).len(), 1);
}

/// Nothing else is done: the worker writes it by itself. (The History file is a folder for a
/// moment here, so every write to it fails as on a sick disk.)
#[test]
fn the_line_of_a_rename_comes_by_itself_once_history_works_again() {
    let w = World::new();
    let (s, owner) = w.up(&[]);
    s.scan(&owner);
    let file = w.config.data_dir.join("history.log");
    assert!(!file.exists());
    std::fs::create_dir(&file).unwrap();
    let r = w.rename(&s, &owner, "Work/Old", "Spare");
    done_and_said(&w, &r);
    std::fs::remove_dir(&file).unwrap();
    let end = Instant::now() + Duration::from_secs(40);
    while lines(&s, &owner).is_empty() {
        assert!(Instant::now() < end, "the line did not come");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(undo(&s, &owner, &lines(&s, &owner)[0]), 200);
}

/// Deletes `Work/Old/a.txt` and removes it for good, and the program stops dead (`point`).
fn removed_and_cut(w: &World, point: &str) -> String {
    let (mut s, owner) = w.up(&[("TIDYDRIVE_FAILPOINT", point.to_string())]);
    s.scan(&owner);
    let ask = json!({"ask": {"kind": "things", "things": [rel("Work/Old/a.txt")]}, "days": 30});
    let plan = s.post("/api/cleanup/plan", &owner, &ask.to_string()).json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let r = quiet_post(&s, "/api/cleanup/run", &owner, &run);
    if let Some(r) = r {
        let batch = r["batch"].as_str().unwrap();
        let words = format!("/api/safebin/delete-words/{batch}/0");
        let words = s.get(&words, &owner).json()["words"].clone();
        let gone = json!({"batch": batch, "n": 0, "typed": words}).to_string();
        quiet_post(&s, "/api/safebin/delete-now", &owner, &gone);
    }
    let end = Instant::now() + Duration::from_secs(20);
    while s.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    owner
}

/// A press whose answer may never come: the program stops during it.
fn quiet_post(s: &Server, path: &str, owner: &str, body: &str) -> Option<Value> {
    use std::io::{Read, Write};
    let host = s.host();
    let mut c = std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    write!(
        c,
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {owner}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut all = String::new();
    c.read_to_string(&mut all).ok()?;
    serde_json::from_str(all.split_once("\r\n\r\n")?.1).ok()
}

/// A History that can be read and takes no line does not keep the server from starting; the
/// line it owes comes at the next start, once.
#[test]
fn a_history_that_takes_no_line_does_not_stop_the_start() {
    for (point, kind, words) in [
        (
            "delete_now_line:1",
            "purged",
            "deleted Work/Old/a.txt for good",
        ),
        ("manifest:1", "moved", "was cut off before its end"),
        ("after_rename:1", "moved", "was cut off before its end"),
    ] {
        let w = World::new();
        removed_and_cut(&w, point);
        let none = [("TIDYDRIVE_FAILSTEP", "history_add:1+".to_string())];
        let (s, owner) = w.up(&none);
        assert_eq!(s.get("/api/safebin", &owner).code, 200);
        assert!(lines(&s, &owner).iter().all(|l| l["kind"] != "purged"));
        drop(s);
        for _ in 0..2 {
            let (s, owner) = w.up(&[]);
            let all = lines(&s, &owner);
            let of = |l: &&Value| l["kind"] == kind && l["text"].as_str().unwrap().contains(words);
            assert_eq!(all.iter().filter(of).count(), 1, "{point}: {all:?}");
        }
    }
}

/// The same for the Safe Bin: the line comes by itself, with the time
/// when it was done, and once.
#[test]
fn the_lines_of_the_safe_bin_come_by_themselves() {
    let w = World::new();
    w.place.put("Work/Third/b.txt", &noise(7, 300));
    let (s, owner) = w.up(&[]);
    s.scan(&owner);
    // Two things in the Safe Bin: one is removed, one is put back.
    let mut binned = Vec::new();
    for path in ["Work/Old/a.txt", "Work/Third/b.txt"] {
        let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30});
        let plan = s.post("/api/cleanup/plan", &owner, &ask.to_string()).json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let r = s.post("/api/cleanup/run", &owner, &run.to_string()).json();
        binned.push(r["batch"].as_str().unwrap().to_string());
    }
    let words = format!("/api/safebin/delete-words/{}/0", binned[0]);
    let words = s.get(&words, &owner).json()["words"].clone();
    // A History that takes no line for a while.
    let (file, aside) = (
        w.config.data_dir.join("history.log"),
        w.config.data_dir.join("aside.log"),
    );
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    let gone = json!({"batch": binned[0], "n": 0, "typed": words}).to_string();
    s.post("/api/safebin/delete-now", &owner, &gone);
    let back = json!({"batch": binned[1], "n": 0}).to_string();
    s.post("/api/safebin/put-back", &owner, &back);
    assert!(w.there("Work/Third/b.txt"));
    let done = tidydrive::db::now();
    std::thread::sleep(Duration::from_millis(2100));
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    let of = |kind: &str| -> Vec<Value> {
        let all = lines(&s, &owner);
        all.into_iter().filter(|l| l["kind"] == kind).collect()
    };
    let end = Instant::now() + Duration::from_secs(40);
    while of("purged").is_empty() || of("put_back").is_empty() {
        assert!(Instant::now() < end, "the lines did not come");
        std::thread::sleep(Duration::from_millis(200));
    }
    for kind in ["purged", "put_back"] {
        let found = of(kind);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0]["at"].as_i64().unwrap() <= done, "{found:?}");
    }
}

/// Neither History nor the index takes the end of a rename: the row is never called failed, and
/// its line comes from the journal by itself.
#[test]
fn a_rename_whose_end_nothing_takes_keeps_its_line() {
    let w = World::new();
    let (s, owner) = w.up(&no_history());
    s.scan(&owner);
    let db = || tidydrive::db::open(&w.config.db_path()).unwrap();
    let refuse = "CREATE TRIGGER no BEFORE INSERT ON settings WHEN new.key='files_history_owed'
        BEGIN SELECT RAISE(ABORT,'full'); END;";
    db().execute_batch(refuse).unwrap();
    let r = w.rename(&s, &owner, "Work/Old", "Spare");
    let said = String::from_utf8_lossy(&r.body).into_owned();
    assert!(w.there("Work/Spare/a.txt"));
    assert!(said.contains("Renamed to 'Spare'"), "{said}");
    assert!(said.contains("History could not be written"), "{said}");
    assert_eq!(w.running(), 1, "its end waits");
    db().execute_batch("DROP TRIGGER no").unwrap();
    let end = Instant::now() + Duration::from_secs(40);
    while lines(&s, &owner).is_empty() {
        assert!(Instant::now() < end, "the line did not come");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(w.running(), 0);
    assert_eq!(undo(&s, &owner, &lines(&s, &owner)[0]), 200);
    assert!(w.there("Work/Old/a.txt"));
}

/// A line that comes late says when the thing was done, not when History worked again.
#[test]
fn an_owed_line_has_the_time_of_the_rename() {
    let w = World::new();
    let (s, owner) = w.up(&no_history());
    s.scan(&owner);
    let r = w.rename(&s, &owner, "Work/Old", "Spare");
    done_and_said(&w, &r);
    let done = tidydrive::db::now();
    drop(s);
    std::thread::sleep(Duration::from_millis(2100));
    let (_s, _owner) = w.up(&[]);
    let log = std::fs::read_to_string(w.config.data_dir.join("history.log")).unwrap();
    let line: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert!(line["at"].as_i64().unwrap() <= done, "{line} after {done}");
}
