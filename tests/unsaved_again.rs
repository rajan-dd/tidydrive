//! What may not be saved on the disk (`safe::unsaved`), after the first note: it is known from the
//! first moment, it outlives a stop while the index cannot be written, it ends for a name that a
//! new copy has now, and it takes in the files that were in the same failed save. The first
//! notes are in unsaved.rs, a drive's copy in drive_copy.rs. Made-up names only (file 13).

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
use tidydrive::config::Config;
use tidydrive::places::Place::Archive;
use tidydrive::safe::disk::{Folder, Stat};
use tidydrive::safe::unsaved;

struct World {
    place: Place,
    server: Server,
    config: Config,
    owner: String,
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn planted() -> Place {
    let place = Place::new();
    place.put("Photos/p.jpg", &noise(1, 3000));
    place.put("Old/a.jpg", &noise(2, 3000));
    place.put("Old/Sub/b.jpg", &noise(3, 3000));
    place.put("Keep/k.jpg", &noise(4, 3000));
    place
}

fn world(steps: &str) -> World {
    let place = planted();
    let env = [("TIDYDRIVE_FAILSTEP", steps.to_string())];
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), &env);
    let owner = server.login();
    server.scan(&owner);
    World {
        place,
        server,
        config,
        owner,
    }
}

impl World {
    fn at(&self, path: &str) -> PathBuf {
        self.place.root().join(path)
    }

    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }

    /// Copies `from` into the folder `to`, to the job's end.
    fn copy(&self, from: &str, to: &str) -> Value {
        let ask = json!({"action": "copy", "things": [rel(from)], "to": rel(to)});
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &ask.to_string())
            .json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let r = self
            .server
            .post("/api/files/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        self.server.wait_for(
            &self.owner,
            &format!("/api/files/jobs/{}", r.json()["job"]),
            |j| matches!(j["state"].as_str(), Some("done" | "failed" | "stopped")),
        )
    }

    fn status(&self, path: &str) -> String {
        let conn = self.conn();
        let id = tidydrive::db::file_at(&conn, 1, path.as_bytes()).unwrap();
        conn.query_row("SELECT status FROM files WHERE id=?1", [id], |r| r.get(0))
            .unwrap()
    }

    fn noted(&self) -> Vec<String> {
        noted(&self.conn())
    }

    /// The files beside the index with what waits.
    fn beside(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.config.data_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
            .filter(|p| p.to_string_lossy().contains("/unsaved-"))
            .collect()
    }

    fn start_again(&mut self) {
        let port = free_port();
        let (file, _) = config_file(&self.place, "data", port, "", &safety_extra(""));
        self.server = launch(&file, port, &[]);
        let end = Instant::now() + Duration::from_secs(30);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.owner = self.server.login();
    }

    fn kill(&mut self) {
        self.server.child.kill().unwrap();
        self.server.child.wait().unwrap();
    }

    /// What `is` says of the thing at `path` now.
    fn is(&self, path: &str) -> bool {
        let (dir, _, st) = self.look(path);
        unsaved::is(&self.conn(), &Archive, &dir, path.as_bytes(), &st).unwrap()
    }

    fn look(&self, path: &str) -> (Folder, Folder, Stat) {
        look(&self.place, path)
    }
}

/// The folder of the thing at `path`, the top folder, and the thing.
fn look(place: &Place, path: &str) -> (Folder, Folder, Stat) {
    let root = Folder::open_path(&place.root()).unwrap();
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let dir = Folder::open_path(&place.root().join(dir)).unwrap();
    let st = dir.stat(name.as_bytes()).unwrap();
    (dir, root, st)
}

/// The paths written down, in their order.
fn noted(conn: &rusqlite::Connection) -> Vec<String> {
    conn.prepare("SELECT CAST(path AS TEXT) FROM unsaved ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// S1 of the last mends: what could not be written down when it was found was written only when
/// somebody asked, so a normal restart forgot it.
#[test]
fn what_could_not_be_written_down_is_written_by_the_worker_and_at_a_clean_stop() {
    for stop in [false, true] {
        let mut w = world("files_copy_name_sync:1,unsaved_note:1,unsaved_note:2");
        w.copy("Old/a.jpg", "Keep");
        assert!(w.at("Keep/a.jpg").exists());
        let has = |w: &World| w.noted().contains(&"Keep/a.jpg".to_string());
        if stop {
            let pid = rustix::process::Pid::from_raw(w.server.child.id() as i32).unwrap();
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
            assert!(w.server.child.wait().unwrap().success());
        } else {
            let end = Instant::now() + Duration::from_secs(25);
            while !has(&w) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        assert!(has(&w), "stop: {stop}: {:?}", w.noted());
        assert_eq!(w.beside(), Vec::<PathBuf>::new(), "stop: {stop}");
    }
}

/// The index cannot be written all the while, and the program is killed. The file beside the index
/// has it, a line cut short in it takes nothing with it, and a doubt from before the machine
/// itself started is over.
#[test]
fn what_waits_outlives_a_kill_while_the_index_cannot_be_written() {
    for machine_too in [false, true] {
        let mut w = world("files_copy_name_sync:1,unsaved_note:1+");
        w.copy("Old/a.jpg", "Keep");
        w.kill();
        assert_eq!(w.noted(), Vec::<String>::new());
        for f in w.beside() {
            let mut text = std::fs::read_to_string(&f).unwrap();
            if machine_too {
                // As if the machine ran for longer before.
                text = text.replace("\"up\":", "\"up\":9");
            }
            std::fs::write(&f, text + "{\"place\":\"archive\",\"pa").unwrap();
        }
        w.start_again();
        w.server.scan_when_free(&w.owner);
        let (known, status) = match machine_too {
            false => (true, "unsaved"),
            true => (false, "ok"),
        };
        assert_eq!(
            w.noted().contains(&"Keep/a.jpg".into()),
            known,
            "machine_too: {machine_too}: {:?}",
            w.noted()
        );
        assert_eq!(w.status("Keep/a.jpg"), status);
        assert_eq!(w.beside(), Vec::<PathBuf>::new());
    }
}

/// N3 and N4 of the last mends: while the index is held by another (up to 30 seconds), who asks
/// hears at once that nobody can say, never "saved", and does not wait in a queue. Afterwards each
/// doubt is there once.
#[test]
fn who_asks_while_a_doubt_waits_for_the_index_hears_at_once_that_nobody_can_say() {
    let place = planted();
    let config = place.config(&safety_extra(""));
    let holder = place.scan(&config);
    let db = config.db_path();
    std::thread::scope(|s| {
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        let note = |path: &'static str| {
            let (place, db) = (&place, &db);
            s.spawn(move || {
                let conn = tidydrive::db::open(db).unwrap();
                let (dir, _, st) = look(place, path);
                unsaved::note(&conn, &Archive, &dir, path.as_bytes(), &st).unwrap();
            })
        };
        let first = note("Old/a.jpg");
        std::thread::sleep(Duration::from_millis(700));
        let second = note("Photos/p.jpg");
        std::thread::sleep(Duration::from_millis(300));
        let ask = |path: &str| {
            let conn = tidydrive::db::open(&db).unwrap();
            let (dir, _, st) = look(&place, path);
            let since = Instant::now();
            let said = unsaved::is(&conn, &Archive, &dir, path.as_bytes(), &st);
            (said, since.elapsed())
        };
        let answers = [ask("Old/a.jpg"), ask("Photos/p.jpg"), ask("Keep/k.jpg")];
        holder.execute_batch("COMMIT").unwrap();
        for (said, took) in answers {
            assert!(said.is_err(), "said {said:?} while a doubt waits");
            assert!(took < Duration::from_secs(4), "{took:?}");
        }
        first.join().unwrap();
        second.join().unwrap();
        assert!(ask("Old/a.jpg").0.unwrap() && ask("Photos/p.jpg").0.unwrap());
        assert!(!ask("Keep/k.jpg").0.unwrap());
    });
    assert_eq!(noted(&holder), ["Old/a.jpg", "Photos/p.jpg"]);
}

/// N3 of the final risk review: the person does as told and takes the copy away, or puts it
/// elsewhere, and copies again. The new copy counts; the one that was put elsewhere does not.
#[test]
fn a_copy_made_again_where_one_in_doubt_was_counts() {
    for elsewhere in [true, false] {
        let w = world("files_copy_name_sync:1");
        assert_eq!(w.copy("Old/a.jpg", "Keep")["unsaved"], 1);
        assert!(w.is("Keep/a.jpg"));
        if elsewhere {
            std::fs::rename(w.at("Keep/a.jpg"), w.at("Photos/moved.jpg")).unwrap();
        } else {
            std::fs::remove_file(w.at("Keep/a.jpg")).unwrap();
        }
        let job = w.copy("Old/a.jpg", "Keep");
        assert_eq!(job["doneFiles"], 1, "{job}");
        assert!(!w.is("Keep/a.jpg"), "elsewhere: {elsewhere}");
        w.server.scan_when_free(&w.owner);
        assert_eq!(w.status("Keep/a.jpg"), "ok");
        if elsewhere {
            assert!(w.is("Photos/moved.jpg"));
            assert_eq!(w.status("Photos/moved.jpg"), "unsaved");
        }
    }
}

/// The same for a folder: one that could not be saved was taken away again, and made anew it was
/// refused until the machine started again.
#[test]
fn a_folder_made_again_where_one_in_doubt_was_takes_things_in() {
    let w = world("copy_folder_sync:1");
    let job = w.copy("Old/Sub", "Keep");
    assert!(job.to_string().contains("may not be saved"), "{job}");
    assert!(!w.at("Keep/Sub").exists());
    let job = w.copy("Old/Sub", "Keep");
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["doneFiles"], 1, "{job}");
    assert!(w.at("Keep/Sub/b.jpg").exists(), "{job}");
    assert!(!w.is("Keep/Sub"));
}

/// S3 of the final risk review: the save that failed had another program's file in it too, and the
/// kernel tells the error once. Only what came since the last good save of the folder is in doubt.
#[test]
fn a_failed_save_of_a_folder_is_a_doubt_about_all_that_came_since_its_last_good_one() {
    let w = world("files_copy_name_sync:2");
    assert_eq!(w.copy("Photos/p.jpg", "Keep")["doneFiles"], 1);
    std::thread::sleep(Duration::from_millis(50));
    w.place.put("Keep/theirs.jpg", &noise(9, 3000));
    w.server.scan_when_free(&w.owner);
    assert_eq!(w.status("Keep/theirs.jpg"), "ok");
    assert_eq!(w.copy("Old/a.jpg", "Keep")["unsaved"], 1);
    assert_eq!(w.noted(), ["Keep/a.jpg", "Keep/theirs.jpg"]);
    w.server.scan_when_free(&w.owner);
    for (path, status) in [
        ("Keep/a.jpg", "unsaved"),
        ("Keep/theirs.jpg", "unsaved"),
        ("Keep/k.jpg", "ok"),
        ("Keep/p.jpg", "ok"),
    ] {
        assert_eq!(w.status(path), status, "{path}");
    }
}

impl World {
    fn act(&self, body: Value) -> Value {
        let post = |path: &str, ask: Value| self.server.post(path, &self.owner, &ask.to_string());
        let plan = post("/api/files/plan", body).json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let r = post("/api/files/run", run);
        assert_eq!(r.code, 200, "{plan}: {}", String::from_utf8_lossy(&r.body));
        r.json()
    }

    /// One thing to the Safe Bin.
    fn bin(&self, path: &str) {
        let post = |path: &str, ask: Value| self.server.post(path, &self.owner, &ask.to_string());
        let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30});
        let plan = post("/api/cleanup/plan", ask).json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        post("/api/cleanup/run", run);
    }

    /// Merge `Old` into `Photos`, which is `New` then.
    fn merge(&self) {
        let rows = self.server.get("/api/panel/0", &self.owner).json();
        let id = |name: &str| {
            let all = rows["rows"].as_array().unwrap();
            all.iter().find(|r| r["name"] == name).unwrap()["id"].clone()
        };
        let ask = json!({"kind": "merge", "dir": id("Photos"), "other": id("Old"), "days": 30, "name": "New"});
        let post = |path: &str, ask: Value| self.server.post(path, &self.owner, &ask.to_string());
        let plan = post("/api/copy/plan", ask).json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let r = post("/api/copy/run", run);
        assert_eq!(r.code, 200, "{plan}: {}", String::from_utf8_lossy(&r.body));
        self.server.wait_for(
            &self.owner,
            &format!("/api/copy/jobs/{}", plan["id"]),
            |j| matches!(j["state"].as_str(), Some("done" | "failed" | "stopped")),
        );
    }
}

/// A save that fails after a rename, a move or a delete is as good as one after a copy: another
/// program's files in the folder, or in both of them, may have been in it.
#[test]
fn a_failed_save_after_a_rename_is_a_doubt_about_the_other_files_too() {
    let name = |n: &str| hex_of(n.as_bytes());
    let (a, keep) = (rel("Old/a.jpg"), rel("Keep"));
    let one = json!({"action": "rename", "things": [a], "name": name("z.jpg")});
    let many = json!({"action": "rename_many", "things": [a], "names": [name("z.jpg")]});
    let moved = json!({"action": "move", "things": [a], "to": keep});
    for (step, act, both) in [
        ("files_rename", one, false),
        ("files_rename_many", many, false),
        ("files_move", moved, true),
        ("rename", Value::Null, false),
        ("merge_rename", Value::Null, false),
    ] {
        let w = world(&format!("{step}_sync:1"));
        for (n, path) in ["Old/theirs.jpg", "Keep/theirs.jpg", "theirs.jpg"]
            .iter()
            .enumerate()
        {
            w.place.put(path, &noise(20 + n as u64, 3000));
        }
        w.server.scan_when_free(&w.owner);
        match step {
            "rename" => w.bin("Old/a.jpg"),
            "merge_rename" => w.merge(),
            _ => drop(w.act(act)),
        }
        let theirs = match step {
            "merge_rename" => vec!["theirs.jpg"],
            _ if both => vec!["Keep/theirs.jpg", "Old/theirs.jpg"],
            _ => vec!["Old/theirs.jpg"],
        };
        for path in theirs {
            // The Safe Bin has no index at hand: the worker's regular look writes it down.
            let end = Instant::now() + Duration::from_secs(15);
            while step == "rename" && !w.is(path) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(200));
            }
            assert!(w.is(path), "{step}: {path}");
            assert_eq!(w.status(path), "unsaved", "{step}: {path}");
        }
        let still = if both {
            "theirs.jpg"
        } else {
            "Keep/theirs.jpg"
        };
        assert_eq!(w.status(still), "ok", "{step}: {still}");
    }
}

/// A folder renamed or moved to a path that is itself in doubt, its name saved well, is not the
/// one that was noted: it takes things in, and so do the folders in it. What was noted stays noted
/// wherever it is.
#[test]
fn a_folder_brought_to_a_path_in_doubt_takes_things_in() {
    for way in ["move", "rename", "rename_many"] {
        let w = world("x:1");
        w.place.put("Keep/Sub/In/old.jpg", &noise(30, 3000));
        w.place.put("Old/Sub/In/new.jpg", &noise(31, 3000));
        w.place.put("Keep/Other/In/new.jpg", &noise(32, 3000));
        w.server.scan_when_free(&w.owner);
        for path in ["Keep/Sub/In", "Keep/Sub"] {
            let (dir, _, st) = w.look(path);
            unsaved::note_unsure(&w.conn(), &Archive, &dir, path.as_bytes(), &st).unwrap();
        }
        assert!(w.is("Keep/Sub"));
        // Somebody puts the folder in doubt elsewhere.
        std::fs::rename(w.at("Keep/Sub"), w.at("Photos/elsewhere")).unwrap();
        let sub = hex_of(b"Sub");
        let act = match way {
            "move" => json!({"action": "move", "things": [rel("Old/Sub")], "to": rel("Keep")}),
            "rename" => json!({"action": way, "things": [rel("Keep/Other")], "name": sub}),
            _ => json!({"action": way, "things": [rel("Keep/Other")], "names": [sub]}),
        };
        w.act(act);
        assert!(w.at("Keep/Sub/In/new.jpg").exists(), "{way}");
        assert!(!w.is("Keep/Sub"), "{way}");
        assert!(!w.is("Keep/Sub/In"), "{way}");
        let job = w.copy("Photos/p.jpg", "Keep/Sub/In");
        assert_eq!(job["doneFiles"], 1, "{way}: {job}");
        assert!(w.is("Photos/elsewhere"), "{way}");
        assert!(w.is("Photos/elsewhere/In"), "{way}");
    }
}

/// A folder in doubt that goes away and comes back to its path stays in doubt.
#[test]
fn a_folder_in_doubt_renamed_there_and_back_stays_in_doubt() {
    let w = world("x:1");
    let (dir, _, st) = w.look("Old/Sub");
    unsaved::note_unsure(&w.conn(), &Archive, &dir, b"Old/Sub", &st).unwrap();
    let name = |from: &str, to: &str| {
        w.act(json!({"action": "rename", "things": [rel(from)], "name": hex_of(to.as_bytes())}));
    };
    name("Old/Sub", "Away");
    assert!(w.is("Old/Away"));
    name("Old/Away", "Sub");
    assert!(w.is("Old/Sub"));
    assert!(w.is("Old/Sub/b.jpg"));
}
