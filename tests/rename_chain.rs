//! Rename many in a chain (1 to 2, 2 to 3, 3 to 4), and its Undo, stopped dead at every place in
//! it: what is kept by path (a Protect mark, a person's folder, a hidden folder) goes with its
//! own folder, each step once. The same after a power cut, which keeps the journal and of the
//! index only what was synced. Made-up files only (file 13).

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

/// A server on made-up folders, started and stopped by the test.
struct World {
    place: Place,
    path: PathBuf,
    config: tidydrive::config::Config,
    port: u16,
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn wait_dead(s: &mut Server, what: &str) {
    let end = Instant::now() + Duration::from_secs(30);
    while s.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < end,
            "{what}: the failpoint was not reached"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl World {
    fn new() -> World {
        let place = Place::new();
        for (d, f, n) in [("0", "p.txt", 2), ("1", "a.txt", 1), ("3", "c.txt", 3)] {
            place.put(&format!("Work/{d}/{f}"), &noise(n, 300));
        }
        let port = free_port();
        let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace("[root]\n", "[root]\nhidden_prefixes=['Work/0']\n");
        std::fs::write(&path, text).unwrap();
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

    fn db(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }

    fn run(&self, s: &Server, owner: &str, req: Value) -> u16 {
        let p = s.post("/api/files/plan", owner, &req.to_string()).json();
        assert_eq!(p["problem"], "", "{p}");
        let run = json!({"id": p["id"], "confirm": p["button"], "shown": true});
        s.post("/api/files/run", owner, &run.to_string()).code
    }

    /// Where the Protect mark, Asha's folder and the hidden folder are now.
    fn kept(&self) -> (String, String, bool, bool) {
        let db = self.db();
        let q = |sql: &str| -> String { db.query_row(sql, [], |r| r.get(0)).unwrap() };
        let hidden = tidydrive::db::hidden_now(&db, &["Work/0".to_string()]).unwrap();
        let hides = |p: &str| hidden.iter().any(|h| h == p);
        (
            q("SELECT CAST(path AS TEXT) FROM protect_marks"),
            q("SELECT CAST(folders AS TEXT) FROM people WHERE folders IS NOT NULL"),
            hides("Work/2"),
            hides("Work/3"),
        )
    }
}

/// Folders 1, 2, 3 become 2, 3, 4 in one Rename many, then one Undo brings them back. The old 2
/// is Asha's folder, hidden from others, with a protected file in it. The program dies at `stop`
/// in the renames, or with `undo` in the Undo. `power`: then the index is what was synced.
fn chain(stop: Option<&str>, undo: bool, power: bool) {
    let what = format!("stop {stop:?}, in the Undo {undo}, power cut {power}");
    let w = World::new();
    let kept = w.place.dir.path().join("on-the-disk");
    std::fs::create_dir(&kept).unwrap();
    {
        let (s, owner) = w.up(&[]);
        s.scan(&owner);
        let one = json!({"action": "rename", "things": [rel("Work/0")], "name": hex_of(b"2")});
        assert_eq!(w.run(&s, &owner, one), 200);
        s.person(&owner, "Asha", "family", &["Work/2"]);
        w.db()
            .execute(
                "INSERT INTO protect_marks(mark_key,kind,path,set_by,created)
                 VALUES('k1','copy',?1,'owner',1)",
                [b"Work/2/p.txt".to_vec()],
            )
            .unwrap();
    }
    let many = json!({"action": "rename_many",
        "things": [rel("Work/1"), rel("Work/2"), rel("Work/3")],
        "names": [hex_of(b"2"), hex_of(b"3"), hex_of(b"4")]});
    let undo_last = |s: &Server, owner: &str| {
        let seq = s.get("/api/history", owner).json()["lines"][0]["seq"].clone();
        s.post("/api/files/undo", owner, &json!({"seq": seq}).to_string())
            .code
    };
    if undo {
        let (s, owner) = w.up(&[]);
        assert_eq!(w.run(&s, &owner, many.clone()), 200);
    }
    let mut env = vec![("TIDYDRIVE_POWER_COPY", kept.to_str().unwrap().to_string())];
    if let Some(stop) = stop {
        env.push(("TIDYDRIVE_FAILPOINT", stop.into()));
    }
    let (mut s, owner) = w.up(&env);
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if undo {
            undo_last(&s, &owner)
        } else {
            w.run(&s, &owner, many.clone())
        }
    }));
    match stop {
        Some(_) => wait_dead(&mut s, &what),
        None => assert_eq!(got.ok(), Some(200), "{what}"),
    }
    drop(s);
    if power {
        let db = w.config.db_path();
        let _ = std::fs::remove_file(format!("{}-shm", db.display()));
        for end in ["", "-wal"] {
            let from = kept.join(format!("index{end}"));
            std::fs::copy(from, format!("{}{end}", db.display())).unwrap();
        }
    }
    let (s, owner) = w.up(&[]);
    s.scan_when_free(&owner);
    // Where the private folder is on the disk, there are its records, all of them.
    let root = w.place.root();
    let at = (2..=4)
        .find(|n| root.join(format!("Work/{n}/p.txt")).exists())
        .unwrap();
    let (mark, folders, two, three) = w.kept();
    assert_eq!(mark, format!("Work/{at}/p.txt"), "{what}");
    assert_eq!(folders, format!("[\"Work/{at}\"]"), "{what}");
    assert!(if at == 2 { two } else { three }, "{what}: not hidden");
    // What was done of it has one line, and what stopped in the renames can be undone.
    let lines = s.get("/api/history", &owner).json()["lines"].clone();
    let last = &lines[0];
    let kind = if undo { "undone" } else { "renamed_to" };
    assert_eq!(last["kind"], kind, "{what}: {last}");
    if !undo {
        assert_eq!(undo_last(&s, &owner), 200, "{what}");
        assert!(root.join("Work/2/p.txt").exists(), "{what}");
        let (mark, folders, two, _) = w.kept();
        assert_eq!(mark, "Work/2/p.txt", "{what}, then undone");
        assert_eq!(folders, "[\"Work/2\"]", "{what}, then undone");
        assert!(two, "{what}, then undone: not hidden");
    }
}

/// Just after each disk step, before each later one, and before the History line.
const STOPS: [&str; 7] = [
    "files_did:1",
    "files_did:2",
    "files_did:3",
    "files_rename_many:2",
    "files_rename_many:3",
    "files_rename_many_done:3",
    "files_line:1",
];

/// All stops side by side; what failed is said together.
fn all(undo: bool, power: bool) {
    let bad: Vec<String> = std::thread::scope(|s| {
        let runs = STOPS.map(|stop| s.spawn(move || chain(Some(stop), undo, power)));
        (runs.into_iter())
            .filter_map(|t| t.join().err())
            .map(|e| e.downcast_ref::<String>().cloned().unwrap_or_default())
            .collect()
    });
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

#[test]
fn a_chain_of_renames_and_its_undo_take_every_record_along() {
    chain(None, false, false);
    chain(None, true, false);
}

#[test]
fn a_chain_of_renames_stopped_dead_keeps_every_record_with_its_folder() {
    all(false, false);
}

#[test]
fn the_undo_of_a_chain_stopped_dead_keeps_every_record_with_its_folder() {
    all(true, false);
}

#[test]
fn a_power_cut_in_a_chain_of_renames_keeps_every_record_with_its_folder() {
    all(false, true);
}

#[test]
fn a_power_cut_in_the_undo_of_a_chain_keeps_every_record_with_its_folder() {
    all(true, true);
}

/// Every row of the file actions: state, words and whether it has a line.
fn rows(w: &World) -> Vec<(String, String, bool)> {
    let db = w.db();
    let mut q = db
        .prepare("SELECT state,message,seq IS NOT NULL FROM file_jobs WHERE state<>'planned' ORDER BY id")
        .unwrap();
    let got = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
    got.unwrap().map(Result::unwrap).collect()
}

/// The start cannot follow a step of a chain (the index refuses it): the chain is never called
/// failed with nothing changed. It waits, another rename does not make its steps repeat, and once
/// the index takes it, its end comes by itself, with its line and its Undo.
#[test]
fn a_chain_whose_records_cannot_follow_waits_for_its_end() {
    let w = World::new();
    {
        let (s, owner) = w.up(&[]);
        w.place.put("Work/2/p.txt", &noise(2, 300));
        w.place.put("Else/old/x.txt", &noise(9, 300));
        s.scan(&owner);
        for (k, p) in [("k1", "Work/2/p.txt"), ("k2", "Work/1/a.txt")] {
            let sql = "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES(?1,'copy',?2,'owner',1)";
            let values = rusqlite::params![k, p.as_bytes()];
            w.db().execute(sql, values).unwrap();
        }
    }
    let marks = || -> String {
        let sql = "SELECT group_concat(CAST(path AS TEXT),' ')
                     FROM (SELECT path FROM protect_marks ORDER BY mark_key)";
        w.db().query_row(sql, [], |r| r.get(0)).unwrap()
    };
    let many = json!({"action": "rename_many",
        "things": [rel("Work/1"), rel("Work/2"), rel("Work/3")],
        "names": [hex_of(b"2"), hex_of(b"3"), hex_of(b"4")]});
    let (mut s, owner) = w.up(&[("TIDYDRIVE_FAILPOINT", "files_did:3".into())]);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.run(&s, &owner, many)));
    wait_dead(&mut s, "the chain");
    drop(s);
    let refuse = "CREATE TRIGGER no BEFORE UPDATE ON protect_marks
        WHEN CAST(new.path AS TEXT) LIKE 'Work/2/%' BEGIN SELECT RAISE(ABORT,'full'); END;";
    w.db().execute_batch(refuse).unwrap();
    let (s, owner) = w.up(&[]);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(rows(&w), [("running".to_string(), String::new(), false)]);
    let id: i64 = (w.db())
        .query_row("SELECT id FROM file_jobs WHERE state='running'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let stop = json!({"id": id}).to_string();
    let stopped = s.post("/api/files/jobs/stop", &owner, &stop);
    assert_eq!(stopped.code, 409, "there is nothing left to stop");
    let one = json!({"action": "rename", "things": [rel("Else/old")], "name": hex_of(b"new")});
    assert_eq!(w.run(&s, &owner, one), 200);
    w.db().execute_batch("DROP TRIGGER no").unwrap();
    let end = Instant::now() + Duration::from_secs(40);
    while rows(&w)[0].0 == "running" {
        assert!(Instant::now() < end, "its end did not come: {:?}", rows(&w));
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(marks(), "Work/3/p.txt Work/2/a.txt");
    let row = &rows(&w)[0];
    assert!(row.2 && row.1.contains("3 of 3 things renamed"), "{row:?}");
    let left: Option<String> = tidydrive::db::setting(&w.db(), "files_followed").unwrap();
    assert_eq!(left.as_deref(), Some("{}"), "nothing is left of it");
    let lines = s.get("/api/history", &owner).json()["lines"].clone();
    assert_eq!(lines.as_array().unwrap().len(), 2, "{lines}");
    let ask = json!({"seq": lines[0]["seq"]}).to_string();
    assert_eq!(s.post("/api/files/undo", &owner, &ask).code, 200);
    assert_eq!(marks(), "Work/2/p.txt Work/1/a.txt");
}

/// A rename whose end still waits holds the new path of its thing too: a mark in it still has the
/// old path, so a delete there would take what is protected, and another rename would leave the
/// first without its line.
#[test]
fn a_rename_that_waits_for_its_end_holds_its_new_path() {
    let w = World::new();
    {
        let (s, owner) = w.up(&[]);
        s.scan(&owner);
        let mark = "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','copy',?1,'owner',1)";
        w.db().execute(mark, [b"Work/1/a.txt".to_vec()]).unwrap();
    }
    let one = |from: &str, to: &str| json!({"action": "rename", "things": [rel(from)], "name": hex_of(to.as_bytes())});
    let (mut s, owner) = w.up(&[("TIDYDRIVE_FAILPOINT", "files_did:1".into())]);
    let ask = one("Work/1", "8");
    let pressed = std::panic::AssertUnwindSafe(|| w.run(&s, &owner, ask));
    let _ = std::panic::catch_unwind(pressed);
    wait_dead(&mut s, "cut");
    drop(s);
    // The index refuses the records of the first at their new path.
    w.db()
        .execute_batch(
            "CREATE TRIGGER no BEFORE UPDATE ON protect_marks
               WHEN CAST(new.path AS TEXT) LIKE 'Work/8/%' BEGIN SELECT RAISE(ABORT,'full'); END;",
        )
        .unwrap();
    let (s, owner) = w.up(&[]);
    let ask = json!({"ask": {"kind": "things", "things": [rel("Work/8/a.txt")]}, "days": 30});
    let r = s.post("/api/cleanup/plan", &owner, &ask.to_string());
    assert_eq!(
        r.code,
        409,
        "a protected file: {}",
        String::from_utf8_lossy(&r.body)
    );
    let r = s.post("/api/files/plan", &owner, &one("Work/8", "9").to_string());
    let words = String::from_utf8_lossy(&r.body).into_owned();
    assert!(words.contains("Wait for the change to finish."), "{words}");
    drop(s);
    // Once the index takes them, the rename ends as it was made.
    w.db().execute_batch("DROP TRIGGER no").unwrap();
    let (_s, _) = w.up(&[]);
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let mark: Vec<u8> = w
            .db()
            .query_row("SELECT path FROM protect_marks", [], |r| r.get(0))
            .unwrap();
        let sql = "SELECT count(*) FROM history WHERE kind='renamed_to'";
        let lines: i64 = w.db().query_row(sql, [], |r| r.get(0)).unwrap();
        if mark == b"Work/8/a.txt" && lines == 1 {
            break;
        }
        assert!(Instant::now() < end, "{mark:?} {lines}");
        std::thread::sleep(Duration::from_millis(100));
    }
}
