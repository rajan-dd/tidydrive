//! Ruling CY 2, inside the Archive: a file whose name is seen but whose folder could not be saved
//! on the disk is not finished. A merge takes nothing away for it, it is no proof and no kept
//! copy, and the person hears it. The routes with a drive are in drive_jobs.rs and drive_copy.rs.
//! Made-up names only (file 13).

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

struct World {
    place: Place,
    server: Server,
    config: Config,
    owner: String,
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn said(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn world(steps: &str) -> World {
    world_env(&[("TIDYDRIVE_FAILSTEP", steps.to_string())])
}

fn world_env(env: &[(&str, String)]) -> World {
    let place = Place::new();
    place.put("Photos/p.jpg", &noise(1, 3000));
    place.put("Old/a.jpg", &noise(2, 3000));
    place.put("Old/Sub/b.jpg", &noise(3, 3000));
    place.put("Keep/k.jpg", &noise(4, 3000));
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), env);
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

    fn act(&self, body: Value) -> Value {
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &body.to_string());
        assert_eq!(plan.code, 200, "{}", said(&plan));
        let plan = plan.json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let r = self
            .server
            .post("/api/files/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", said(&r));
        if r.json()["job"].is_null() {
            return json!({"id": plan["id"]});
        }
        json!({"id": r.json()["job"]})
    }

    fn ended(&self, id: &Value) -> Value {
        self.server
            .wait_for(&self.owner, &format!("/api/files/jobs/{id}"), |j| {
                matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
            })
    }

    fn row(&self, path: &str) -> (String, bool) {
        let conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        conn.query_row(
            "SELECT status,full_hash IS NOT NULL FROM files WHERE id=?1",
            [tidydrive::db::file_at(&conn, 1, path.as_bytes()).unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    /// Merge `Old` into `Photos`, to its end: the job.
    fn merge(&self) -> Value {
        self.merge_ended(&self.merge_begun())
    }

    fn merge_begun(&self) -> Value {
        let rows = self.server.get("/api/panel/0", &self.owner).json();
        let id = |name: &str| {
            let all = rows["rows"].as_array().unwrap();
            all.iter().find(|r| r["name"] == name).unwrap()["id"].clone()
        };
        let ask = json!({"kind": "merge", "dir": id("Photos"), "other": id("Old"), "days": 30});
        let plan = self
            .server
            .post("/api/copy/plan", &self.owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", said(&plan));
        let plan = plan.json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let r = self
            .server
            .post("/api/copy/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", said(&r));
        plan["id"].clone()
    }

    fn merge_ended(&self, id: &Value) -> Value {
        self.server
            .wait_for(&self.owner, &format!("/api/copy/jobs/{id}"), |j| {
                matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
            })
    }

    /// The program again, on the same index.
    fn start_again(&mut self, env: &[(&str, String)]) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        let port = free_port();
        let (file, _) = config_file(&self.place, "data", port, "", &safety_extra(""));
        self.server = launch(&file, port, env);
        let end = Instant::now() + Duration::from_secs(30);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.owner = self.server.login();
    }

    fn old_is_whole(&self) {
        assert!(self.at("Old/a.jpg").exists() && self.at("Old/Sub/b.jpg").exists());
    }
}

#[test]
fn a_merge_removes_nothing_when_a_copy_may_not_be_saved() {
    let w = world("copy_rename_sync:1");
    let job = w.merge();
    w.old_is_whole();
    assert_eq!(job["state"], "failed", "{job}");
    let words = job["message"].as_str().unwrap();
    assert!(words.contains("may not be saved on the disk"), "{job}");
    assert!(words.contains("Nothing was removed"), "{job}");
    // Tried again, what stands there is no copy to rely on either: it is copied afresh.
    w.server.scan_when_free(&w.owner);
    let job = w.merge();
    assert_eq!(job["state"], "done", "{job}");
    assert!(!w.at("Old").exists(), "{job}");
    assert_eq!(
        std::fs::read(w.at("Photos/a (from Old).jpg")).ok(),
        Some(noise(2, 3000)),
        "{job}"
    );
}

/// A stop dead right after the naming: nobody knows whether the name was saved. It is given once
/// more, and when that cannot be saved the merge stops there.
#[test]
fn a_merge_cut_at_a_naming_names_the_copy_again_before_anything_goes() {
    for fails in [true, false] {
        let mut w = world_env(&[("TIDYDRIVE_FAILPOINT", "copy_named:1".into())]);
        let id = w.merge_begun();
        let end = Instant::now() + Duration::from_secs(60);
        while w.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        let step = if fails { 1 } else { 1000 };
        w.start_again(&[(
            "TIDYDRIVE_FAILSTEP",
            format!("files_name_again_sync:{step}"),
        )]);
        let job = w.merge_ended(&id);
        if fails {
            w.old_is_whole();
            assert_eq!(job["state"], "failed", "{job}");
            assert!(job.to_string().contains("may not be saved"), "{job}");
        } else {
            assert_eq!(job["state"], "done", "{job}");
            assert!(w.at("Photos/a.jpg").exists() && !w.at("Old").exists());
        }
    }
}

#[test]
fn a_merge_removes_nothing_when_a_folder_it_made_may_not_be_saved() {
    let w = world("merge_folder_sync:1");
    let job = w.merge();
    w.old_is_whole();
    assert_eq!(job["state"], "failed", "{job}");
    let words = job["message"].as_str().unwrap();
    assert!(words.contains("the folder Photos"), "{job}");
    assert!(words.contains("may not be saved on the disk"), "{job}");
    // The empty folder went again, so the next try is not held up by it.
    assert!(!w.at("Photos/Sub").exists());
    w.server.scan_when_free(&w.owner);
    let job = w.merge();
    assert_eq!(job["state"], "done", "{job}");
    assert!(w.at("Photos/Sub/b.jpg").exists() && !w.at("Old/a.jpg").exists());
}

/// Such a copy is no proof and no kept copy: no fingerprint in the index, whatever scans it, and
/// a delete of its original is told there is no other copy. After the machine itself started
/// again the disk was opened anew, and it counts as any file does.
#[test]
fn an_unsaved_copy_is_no_proof_until_the_machine_started_again() {
    let mut w = world("files_copy_name_sync:1");
    let job = w.act(json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep")}));
    let job = w.ended(&job["id"]);
    assert_eq!(job["unsaved"], 1, "{job}");
    assert_eq!(job["doneFiles"], 0, "{job}");
    let words = job["message"].as_str().unwrap();
    assert!(
        words.contains("1 file may not be saved on Archive: Keep") && words.contains("a.jpg"),
        "{job}"
    );
    w.server.scan_when_free(&w.owner);
    assert_eq!(w.row("Keep/a.jpg"), ("unsaved".into(), false));
    assert_eq!(w.row("Old/a.jpg").0, "ok");
    let copies = |w: &World| -> i64 {
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        conn.query_row(
            "SELECT count(*) FROM files f JOIN files g ON g.full_hash=f.full_hash AND g.id<>f.id
              WHERE f.status='ok' AND g.status='ok'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(copies(&w), 0);
    // The machine started again (its clock since then is shorter than what was written down).
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute("UPDATE unsaved SET up=up+1000000000", [])
        .unwrap();
    drop(conn);
    w.start_again(&[]);
    w.server.scan_when_free(&w.owner);
    assert_eq!(w.row("Keep/a.jpg"), ("ok".into(), true));
    assert_eq!(copies(&w), 2);
}

#[test]
fn a_put_back_that_may_not_be_saved_says_so() {
    let w = world("put_back_rename_sync:1");
    let ask = json!({"ask": {"kind": "things", "things": [rel("Old/a.jpg")]}, "days": 30});
    let plan = w
        .server
        .post("/api/cleanup/plan", &w.owner, &ask.to_string());
    assert_eq!(plan.code, 200, "{}", said(&plan));
    let plan = plan.json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let out = w
        .server
        .post("/api/cleanup/run", &w.owner, &run.to_string())
        .json();
    let r = w.server.post(
        "/api/safebin/put-back",
        &w.owner,
        &json!({"batch": out["batch"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", said(&r));
    assert!(w.at("Old/a.jpg").exists(), "{}", said(&r));
    assert!(
        said(&r).contains("1 file may not be saved on Archive: Old/a.jpg"),
        "{}",
        said(&r)
    );
    // It is back, and the books of the Safe Bin say so.
    assert!(said(&r).contains("Put back 1 file"), "{}", said(&r));
}

/// A folder that came back: all in it would be gone with its name, so nothing in it is a checked
/// copy of anything.
#[test]
fn the_files_of_a_folder_put_back_that_may_not_be_saved_are_no_copies() {
    let w = world("put_back_rename_sync:1");
    w.place.put("Keep/b2.jpg", &noise(3, 3000));
    w.server.scan_when_free(&w.owner);
    let copies = || {
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        conn.query_row(
            "SELECT count(*) FROM shown_groups WHERE members>1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(copies(), 1);
    let ask = json!({"ask": {"kind": "things", "things": [rel("Old/Sub")]}, "days": 30});
    let plan = w
        .server
        .post("/api/cleanup/plan", &w.owner, &ask.to_string());
    assert_eq!(plan.code, 200, "{}", said(&plan));
    let plan = plan.json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let out = w
        .server
        .post("/api/cleanup/run", &w.owner, &run.to_string())
        .json();
    let r = w.server.post(
        "/api/safebin/put-back",
        &w.owner,
        &json!({"batch": out["batch"]}).to_string(),
    );
    assert!(said(&r).contains("may not be saved"), "{}", said(&r));
    assert!(w.at("Old/Sub/b.jpg").exists());
    assert_eq!(w.row("Old/Sub/b.jpg"), ("unsaved".into(), false), "at once");
    assert_eq!(copies(), 0);
    w.server.scan_when_free(&w.owner);
    assert_eq!(
        w.row("Old/Sub/b.jpg"),
        ("unsaved".into(), false),
        "after a scan"
    );
    assert_eq!(copies(), 0);
}

/// Stopped dead right after a put back's rename: its name is written once more, and when that
/// cannot be saved it counts as not saved.
#[test]
fn a_put_back_cut_after_its_rename_is_named_again() {
    for fails in [true, false] {
        let mut w = world_env(&[("TIDYDRIVE_FAILPOINT", "after_put_back_rename:1".into())]);
        let ask = json!({"ask": {"kind": "things", "things": [rel("Old/a.jpg")]}, "days": 30});
        let plan = w
            .server
            .post("/api/cleanup/plan", &w.owner, &ask.to_string())
            .json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let out = w
            .server
            .post("/api/cleanup/run", &w.owner, &run.to_string())
            .json();
        let body = json!({"batch": out["batch"]}).to_string();
        // The program stops in the middle, so there is no answer.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.server.post("/api/safebin/put-back", &w.owner, &body)
        }));
        let end = Instant::now() + Duration::from_secs(60);
        while w.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        let step = if fails { 1 } else { 1000 };
        w.start_again(&[("TIDYDRIVE_FAILSTEP", format!("put_back_again_sync:{step}"))]);
        assert_eq!(std::fs::read(w.at("Old/a.jpg")).ok(), Some(noise(2, 3000)));
        w.server.scan_when_free(&w.owner);
        let status = if fails { "unsaved" } else { "ok" };
        assert_eq!(w.row("Old/a.jpg").0, status, "fails: {fails}");
    }
}

/// The books never say "put back" before it is written down that it may not be saved: not when the
/// program stops between the two, and not when that cannot be written.
#[test]
fn a_put_back_is_in_the_books_only_after_its_doubt_is_written_down() {
    for noted in [true, false] {
        let mut w = if noted {
            world_env(&[
                ("TIDYDRIVE_FAILSTEP", "put_back_rename_sync:1".into()),
                ("TIDYDRIVE_FAILPOINT", "put_back_noted:1".into()),
            ])
        } else {
            world("put_back_rename_sync:1,unsaved_note:1")
        };
        let ask = json!({"ask": {"kind": "things", "things": [rel("Old/a.jpg")]}, "days": 30});
        let plan = w
            .server
            .post("/api/cleanup/plan", &w.owner, &ask.to_string())
            .json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let out = w
            .server
            .post("/api/cleanup/run", &w.owner, &run.to_string())
            .json();
        let body = json!({"batch": out["batch"]}).to_string();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.server.post("/api/safebin/put-back", &w.owner, &body)
        }));
        if noted {
            let end = Instant::now() + Duration::from_secs(60);
            while w.server.child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < end, "the failpoint was not reached");
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            let r = r.expect("an answer");
            assert!(said(&r).contains("may not be saved"), "{}", said(&r));
        }
        w.start_again(&[("TIDYDRIVE_FAILSTEP", "put_back_again_sync:1".into())]);
        assert_eq!(std::fs::read(w.at("Old/a.jpg")).ok(), Some(noise(2, 3000)));
        w.server.scan_when_free(&w.owner);
        assert_eq!(w.row("Old/a.jpg").0, "unsaved", "noted: {noted}");
    }
}

/// Safety review 3, M1: a put back whose doubt could not be written down either. Nothing goes for
/// good on its strength while the program runs on, whether it can be written later or not.
#[test]
fn a_put_back_whose_doubt_waits_to_be_written_is_no_kept_copy() {
    for later in ["unsaved_note:1", "unsaved_note:1+"] {
        let w = world(&format!("put_back_rename_sync:1,{later}"));
        w.place.put("Keep/twin.jpg", &noise(2, 3000));
        w.server.scan_when_free(&w.owner);
        let bin = |path: &str| -> Value {
            let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30});
            let plan = w
                .server
                .post("/api/cleanup/plan", &w.owner, &ask.to_string());
            assert_eq!(plan.code, 200, "{}", said(&plan));
            let plan = plan.json();
            let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
            let r = w
                .server
                .post("/api/cleanup/run", &w.owner, &run.to_string());
            assert_eq!(r.code, 200, "{}", said(&r));
            r.json()["batch"].clone()
        };
        let words = |batch: &Value| {
            let url = format!("/api/safebin/delete-words/{}/0", batch.as_str().unwrap());
            w.server.get(&url, &w.owner).json()
        };
        let twin = bin("Keep/twin.jpg");
        assert_eq!(words(&twin)["words"], "delete for good");
        let first = bin("Old/a.jpg");
        assert_eq!(words(&twin)["words"], "delete the last copy");
        let body = json!({"batch": first}).to_string();
        let r = w.server.post("/api/safebin/put-back", &w.owner, &body);
        assert!(said(&r).contains("may not be saved"), "{}", said(&r));
        assert!(w.at("Old/a.jpg").exists());
        let now = words(&twin);
        if later.ends_with('+') {
            // The index cannot be asked: nobody says that it is the last copy, and nothing goes.
            let why = now["error"].as_str().unwrap();
            assert!(why.contains("cannot be checked now"), "{later}: {now}");
        } else {
            assert_eq!(now["words"], "delete the last copy", "{later}");
        }
        let ask = json!({"batch": twin, "n": 0, "typed": "delete for good"}).to_string();
        let r = w.server.post("/api/safebin/delete-now", &w.owner, &ask);
        assert_eq!(r.code, 409, "{later}: {}", said(&r));
    }
}

/// A folder that may not be saved: nothing is moved into it, and a file that came into it later
/// is no proof that the Archive has it.
#[test]
fn a_folder_in_doubt_takes_nothing_in_and_proves_nothing() {
    let w = world("x:1");
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    let root = tidydrive::safe::disk::Folder::open_path(&w.place.root()).unwrap();
    let gate = tidydrive::gate::Gate::new(w.config.schedule().unwrap());
    let proved = || {
        tidydrive::proved::prove(&conn, &root, b"Keep/k.jpg", &gate, None)
            .unwrap()
            .is_some()
    };
    assert!(proved());
    let archive = tidydrive::places::Place::Archive;
    // The folder alone, as when its file came later.
    let mut st = root.stat(b"Keep").unwrap();
    tidydrive::safe::unsaved::note(&conn, &archive, &root, b"Keep", &st).unwrap();
    conn.execute("DELETE FROM unsaved WHERE NOT folder", [])
        .unwrap();
    st = root.stat(b"Keep").unwrap();
    assert_eq!(st.kind, tidydrive::safe::disk::Kind::Folder);
    assert!(!proved());
    let ask = json!({"action": "move", "things": [rel("Photos/p.jpg")], "to": rel("Keep")});
    let plan = w
        .server
        .post("/api/files/plan", &w.owner, &ask.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    let r = w.server.post("/api/files/run", &w.owner, &run.to_string());
    assert!(said(&r).contains("may not be saved"), "{}", said(&r));
    assert!(w.at("Photos/p.jpg").exists());
}

/// The only file of a copy came, but may not be saved: History does not say "no file".
#[test]
fn history_does_not_call_an_unsaved_copy_no_file() {
    let w = world("files_copy_name_sync:1");
    let ask = json!({"action": "copy", "things": [rel("Keep/k.jpg")], "to": rel("Photos")});
    let job = w.ended(&w.act(ask)["id"]);
    assert!(w.at("Photos/k.jpg").exists(), "{job}");
    let hist = w.server.get("/api/history", &w.owner).json();
    let line = hist["lines"][0]["text"].as_str().unwrap();
    assert!(line.starts_with("Sam started a copy from Keep"), "{line}");
    assert!(line.contains("may not be saved"), "{line}");
}

/// Between a copy's naming and the start after a stop somebody wrote in it, in place: it is
/// their work now, and stays as it is.
#[test]
fn a_copy_changed_since_its_naming_is_never_taken_away() {
    let mut w = world_env(&[("TIDYDRIVE_FAILPOINT", "copy_named:1".into())]);
    let id = w.merge_begun();
    let end = Instant::now() + Duration::from_secs(60);
    while w.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    use std::io::Write;
    let copy = w.at("Photos/a.jpg");
    let mut f = std::fs::File::options().append(true).open(&copy).unwrap();
    f.write_all(b"written since").unwrap();
    drop(f);
    let edited = std::fs::read(&copy).unwrap();
    w.start_again(&[("TIDYDRIVE_FAILSTEP", "files_name_again_not:1".into())]);
    let job = w.merge_ended(&id);
    assert_eq!(std::fs::read(&copy).ok(), Some(edited), "{job}");
}

/// The journal's line of a copy that may not be saved, as an older program reads it: the file was
/// left out, so its original stays. This program does not count it twice.
#[test]
fn an_older_program_reads_an_unsaved_copy_as_left_out() {
    use tidydrive::safe::ops::copy_list::Replay;
    let w = world("files_copy_name_sync:1");
    let job = w.act(json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep")}));
    let job = w.ended(&job["id"]);
    assert_eq!(job["unsaved"], 1, "{job}");
    let lists = w
        .server
        .get(&format!("/api/files/jobs/{}?lists=1", job["id"]), &w.owner)
        .json()["lists"]
        .clone();
    assert_eq!(lists["total"]["skipped"], 1, "{lists}");
    assert_eq!(lists["skipped"][0]["result"], "unsaved", "{lists}");
    let mut lines = Vec::new();
    for e in walk_files(&w.config.data_dir) {
        let Ok(text) = std::fs::read_to_string(&e) else {
            continue;
        };
        lines.extend(
            text.lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter(|l| l.get("unsaved").is_some()),
        );
    }
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["left"]["n"], lines[0]["unsaved"]["n"], "{lines:?}");
    let r = Replay::of(&lines);
    assert_eq!((r.unsaved.len(), r.left.len()), (1, 0));
}

fn walk_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => out.extend(walk_files(&e.path())),
            _ => out.push(e.path()),
        }
    }
    out
}

/// The Safe Bin rounds came every hour until `at`, as those of the running program do: these
/// tests jump over days, and a jump alone lets nothing go for a week (BIN-6).
fn rounds_came(config: &tidydrive::config::Config, at: u64) {
    if let Ok(conn) = tidydrive::db::open(&config.db_path()) {
        tidydrive::db::set_setting(&conn, "purge_round_at", &at.to_string()).unwrap();
    }
}

/// Review of the last mends, M1: the program on the command line put a file back, and neither its
/// folder nor its doubt could be saved. Only that program knew, and it has ended. Whoever removes
/// something for good, or takes away an extra copy, puts that right first.
#[test]
fn a_put_back_left_open_by_another_program_is_settled_before_anything_goes() {
    for way in ["delete now", "purge", "clean-up"] {
        for again in ["put_back_again_sync:1+", ""] {
            let w = world_env(&[("TIDYDRIVE_FAILSTEP", again.into())]);
            w.place.put("Keep/twin.jpg", &noise(2, 3000));
            w.server.scan_when_free(&w.owner);
            let (file, _) = config_file(&w.place, "data", free_port(), "", &safety_extra(""));
            let clock = w.place.dir.path().join("clock");
            let console = |args: &[&str], steps: &str, days: u64| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                std::fs::write(&clock, (now + days * 86_400 + 60).to_string()).unwrap();
                rounds_came(&w.config, now + days * 86_400);
                let o = std::process::Command::new(env!("CARGO_BIN_EXE_tidydrive"))
                    .args(args)
                    .arg("--config")
                    .arg(&file)
                    .env("TIDYDRIVE_FAKE_NOW_FILE", &clock)
                    .env("TIDYDRIVE_FAILSTEP", steps)
                    .output()
                    .unwrap();
                let (out, err) = (
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr),
                );
                format!("{out}{err}")
            };
            let bin = |path: &str| -> String {
                let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30});
                let plan = w
                    .server
                    .post("/api/cleanup/plan", &w.owner, &ask.to_string());
                assert_eq!(plan.code, 200, "{}", said(&plan));
                let plan = plan.json();
                let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
                let r = w
                    .server
                    .post("/api/cleanup/run", &w.owner, &run.to_string());
                assert_eq!(r.code, 200, "{}", said(&r));
                r.json()["batch"].as_str().unwrap().to_string()
            };
            let twin = (way != "clean-up").then(|| bin("Keep/twin.jpg"));
            let first = bin("Old/a.jpg");
            if way == "purge" {
                console(&["safebin", "purge-due"], "", 29);
            }
            let t = console(
                &["safebin", "put-back", &first],
                "put_back_rename_sync:1,unsaved_note:1",
                0,
            );
            assert!(t.contains("may not be saved"), "{t}");
            assert!(w.at("Old/a.jpg").exists());
            let fails = !again.is_empty();
            match way {
                "delete now" => {
                    let ask = json!({"batch": twin, "n": 0, "typed": "delete for good"});
                    let r = w
                        .server
                        .post("/api/safebin/delete-now", &w.owner, &ask.to_string());
                    assert_eq!(r.code, if fails { 409 } else { 200 }, "{}", said(&r));
                }
                "purge" => {
                    let t = console(&["safebin", "purge-due"], again, 31);
                    let want = if fails { "removed 0" } else { "removed 1" };
                    assert!(t.contains(want), "{t}");
                }
                _ => {
                    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
                    w.server.scan_when_free(&w.owner);
                    let (group, item): (i64, i64) = conn
                        .query_row(
                            "SELECT m.group_id,m.item_id FROM group_members m JOIN files f ON f.id=m.item_id
                              WHERE f.name=CAST('twin.jpg' AS BLOB)",
                            [],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .unwrap();
                    let member = format!("{group}:{item}");
                    let t = console(&["clean-up", "members", &member], again, 0);
                    let at = t.find("--confirm \"").unwrap_or_else(|| panic!("{t}")) + 11;
                    let button = t[at..].split('"').next().unwrap();
                    let args = ["clean-up", "members", &member, "--confirm", button];
                    let t = console(&args, again, 0);
                    assert_eq!(w.at("Keep/twin.jpg").exists(), fails, "{t}");
                }
            }
        }
    }
}

impl World {
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }

    /// The program on the command line, `days` from now, with these variables.
    fn console(&self, args: &[&str], days: u64, env: &[(&str, &str)]) -> String {
        let (file, _) = config_file(&self.place, "data", free_port(), "", &safety_extra(""));
        self.console_with(&file, args, days, env)
    }

    fn console_with(
        &self,
        file: &std::path::Path,
        args: &[&str],
        days: u64,
        env: &[(&str, &str)],
    ) -> String {
        let clock = self.place.dir.path().join("clock");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::write(&clock, (now + days * 86_400 + 60).to_string()).unwrap();
        rounds_came(&self.config, now + days * 86_400);
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_tidydrive"))
            .args(args)
            .arg("--config")
            .arg(file)
            .env("TIDYDRIVE_FAKE_NOW_FILE", &clock)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned()
    }

    /// `Old` as an extra of the finding of whole folders it is in: the Plan's answer.
    fn plan_old(&self) -> Reply {
        let (group, item): (i64, i64) = self
            .conn()
            .query_row(
                "SELECT m.group_id,m.item_id FROM group_members m
                   JOIN groups g ON g.id=m.group_id AND g.kind='folder' AND g.nested=0
                   JOIN dirs d ON d.id=m.item_id WHERE d.name=CAST('Old' AS BLOB)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let ask = json!({"ask": {"kind": "members", "members": [[group, item]]}, "days": 30});
        self.server
            .post("/api/cleanup/plan", &self.owner, &ask.to_string())
    }

    fn run_plan(&self, plan: &Reply) -> Reply {
        assert_eq!(plan.code, 200, "{}", said(plan));
        let plan = plan.json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        self.server
            .post("/api/cleanup/run", &self.owner, &run.to_string())
    }
}

/// Final review S1, ruling DB: the doubt ends only when the machine itself started again. A clock
/// that was put right, the program or its container started again, or a time that cannot be read:
/// it stays.
#[test]
fn a_doubt_ends_only_when_the_machine_started_again() {
    let mut w = world("files_copy_name_sync:1");
    let job = w.act(json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep")}));
    assert_eq!(w.ended(&job["id"])["unsaved"], 1);
    let set = |w: &World, sql: &str| w.conn().execute(sql, []).unwrap();
    let up = |w: &World| -> Option<i64> {
        let conn = w.conn();
        let mut q = conn
            .prepare("SELECT up FROM unsaved WHERE path=CAST('Keep/a.jpg' AS BLOB)")
            .unwrap();
        let all: Vec<i64> = q
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap_or(-1))
            .collect();
        assert!(all.len() < 2);
        all.first().copied()
    };
    let noted = up(&w).unwrap();
    for (what, sql) in [
        ("program restart", "UPDATE unsaved SET up=up"),
        (
            "clock put forward by 5 hours",
            "UPDATE unsaved SET at=at-18000",
        ),
        (
            "clock put back by 10 hours",
            "UPDATE unsaved SET at=at+36000",
        ),
        (
            "container started again, days later",
            "UPDATE unsaved SET up=1,at=at-864000",
        ),
        ("a time nobody can read", "UPDATE unsaved SET up='none'"),
    ] {
        set(&w, sql);
        w.start_again(&[]);
        assert!(up(&w).is_some(), "{what}: the doubt is gone");
        // Written down again at each start.
        assert!(up(&w) >= Some(noted), "{what}: {:?}", up(&w));
        w.server.scan_when_free(&w.owner);
        assert_eq!(w.row("Keep/a.jpg"), ("unsaved".into(), false), "{what}");
    }
    // The machine started again, but the time since then cannot be read.
    set(&w, "UPDATE unsaved SET up=up+1000000000");
    w.start_again(&[("TIDYDRIVE_FAILSTEP", "since_boot:1+".into())]);
    assert!(up(&w) >= Some(1_000_000_000), "{:?}", up(&w));
    w.start_again(&[]);
    assert_eq!(up(&w), None, "the machine started again");
    w.server.scan_when_free(&w.owner);
    assert_eq!(w.row("Keep/a.jpg"), ("ok".into(), true));
}

/// Each note writes the time down again for all that is noted, and never an earlier one.
#[test]
fn a_note_writes_the_time_since_the_start_again() {
    let w = world("x:1");
    let conn = w.conn();
    let root = tidydrive::safe::disk::Folder::open_path(&w.place.root()).unwrap();
    let archive = tidydrive::places::Place::Archive;
    let note = |dir: &str, name: &str| {
        let d = root.open(dir.as_bytes()).unwrap();
        let st = d.stat(name.as_bytes()).unwrap();
        let path = format!("{dir}/{name}");
        tidydrive::safe::unsaved::note(&conn, &archive, &d, path.as_bytes(), &st).unwrap();
    };
    let ups = || -> Vec<i64> {
        let mut q = conn.prepare("SELECT up FROM unsaved ORDER BY id").unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    note("Old", "a.jpg");
    let first = ups()[0];
    conn.execute("UPDATE unsaved SET up=1", []).unwrap();
    note("Keep", "k.jpg");
    assert!(ups()[0] >= first, "{:?}", ups());
    // Noted before the machine last started, and the program has not looked yet.
    conn.execute("UPDATE unsaved SET up=1000000000 WHERE id=1", [])
        .unwrap();
    note("Photos", "p.jpg");
    assert_eq!(ups()[0], 1_000_000_000);
}

/// Final review S2: a whole folder is no kept copy while a folder in it may not be saved, also
/// when the files in that folder are not noted themselves (they came later, from elsewhere).
#[test]
fn a_kept_folder_with_a_folder_in_doubt_below_it_lets_nothing_go() {
    // What is noted, and whether `Twin` may still be the kept copy.
    for (noted, fine) in [
        ("Twin/Sub", false),
        ("Twin", false),
        ("Twin2", true),
        ("Twin/Sub, now with another name", false),
    ] {
        for way in ["plan", "clean-up", "purge", "delete now"] {
            let moved = noted.contains(',');
            if way == "plan" && moved {
                continue; // Only the disk knows it: the clean-up itself asks.
            }
            let what = format!("{way}, {noted}");
            let w = world("x:1");
            w.place.put("Twin/a.jpg", &noise(2, 3000));
            w.place.put("Twin/Sub/b.jpg", &noise(3, 3000));
            w.place.put("Twin2/c.jpg", &noise(5, 3000));
            w.server.scan_when_free(&w.owner);
            let note = || {
                let conn = w.conn();
                let root = tidydrive::safe::disk::Folder::open_path(&w.place.root()).unwrap();
                let path = noted.split(',').next().unwrap();
                let (dir, name) = match path.split_once('/') {
                    Some((up, name)) => (root.open(up.as_bytes()).unwrap(), name),
                    None => (root.open_self().unwrap(), path),
                };
                let st = dir.stat(name.as_bytes()).unwrap();
                let archive = tidydrive::places::Place::Archive;
                tidydrive::safe::unsaved::note(&conn, &archive, &dir, path.as_bytes(), &st)
                    .unwrap();
                conn.execute("DELETE FROM unsaved WHERE NOT folder", [])
                    .unwrap();
                if moved {
                    conn.execute(
                        "UPDATE unsaved SET path=CAST('Before/Sub' AS BLOB) WHERE folder",
                        [],
                    )
                    .unwrap();
                }
            };
            match way {
                "plan" => {
                    note();
                    let plan = w.plan_old();
                    assert_eq!(plan.code == 200, fine, "{what}: {}", said(&plan));
                    assert!(
                        fine || said(&plan).contains("may not be saved"),
                        "{what}: {}",
                        said(&plan)
                    );
                }
                "clean-up" => {
                    let plan = w.plan_old();
                    note();
                    let r = w.run_plan(&plan);
                    assert_eq!(w.at("Old").exists(), !fine, "{what}: {}", said(&r));
                    assert!(
                        fine || said(&r).contains("may not be saved"),
                        "{what}: {}",
                        said(&r)
                    );
                }
                "purge" => {
                    let r = w.run_plan(&w.plan_old());
                    assert_eq!(r.code, 200, "{}", said(&r));
                    note();
                    w.console(&["safebin", "purge-due"], 29, &[]);
                    let t = w.console(&["safebin", "purge-due"], 31, &[]);
                    let want = if fine { "removed 1" } else { "removed 0" };
                    assert!(t.contains(want), "{what}: {t}");
                }
                _ => {
                    let r = w.run_plan(&w.plan_old());
                    assert_eq!(r.code, 200, "{}", said(&r));
                    note();
                    let ask =
                        json!({"batch": r.json()["batch"], "n": 0, "typed": "delete for good"});
                    let r = w
                        .server
                        .post("/api/safebin/delete-now", &w.owner, &ask.to_string());
                    assert_eq!(r.code, if fine { 200 } else { 409 }, "{what}: {}", said(&r));
                }
            }
        }
    }
}

/// Final review N1: the program was stopped right after it named a folder of its own, and at the
/// next start that name cannot be given once more. The folder keeps its name, so it is noted:
/// nothing goes into it.
#[test]
fn a_folder_whose_cut_naming_cannot_be_done_again_is_noted() {
    let mut w = world_env(&[("TIDYDRIVE_FAILPOINT", "copy_folder_done:1".into())]);
    let job = w.act(json!({"action": "copy", "things": [rel("Old/Sub")], "to": rel("Keep")}));
    let end = Instant::now() + Duration::from_secs(60);
    while w.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(w.at("Keep/Sub").exists());
    w.start_again(&[("TIDYDRIVE_FAILSTEP", "files_unname_not:1".into())]);
    let job = w.ended(&job["id"]);
    assert!(job.to_string().contains("may not be saved"), "{job}");
    assert!(w.at("Keep/Sub").exists());
    let ask = json!({"action": "move", "things": [rel("Photos/p.jpg")], "to": rel("Keep/Sub")});
    let plan = w
        .server
        .post("/api/files/plan", &w.owner, &ask.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    let r = w.server.post("/api/files/run", &w.owner, &run.to_string());
    assert!(said(&r).contains("may not be saved"), "{}", said(&r));
    assert!(w.at("Photos/p.jpg").exists());
}

/// Final review N2: while the index cannot be asked, nothing goes for good, and nothing is held
/// for a person either: the next round takes it. Also for a removal that was cut.
#[test]
fn a_purge_that_cannot_ask_the_index_waits_for_the_next_round() {
    for cut in [false, true] {
        let mut w = world("x:1");
        w.place.put("Keep/twin.jpg", &noise(2, 3000));
        w.server.scan_when_free(&w.owner);
        let ask = json!({"ask": {"kind": "things", "things": [rel("Old/a.jpg")]}, "days": 30});
        let plan = w
            .server
            .post("/api/cleanup/plan", &w.owner, &ask.to_string());
        let r = w.run_plan(&plan);
        assert_eq!(r.code, 200, "{}", said(&r));
        let _ = w.server.child.kill();
        let _ = w.server.child.wait();
        let (file, _) = config_file(&w.place, "data", free_port(), "", &safety_extra(""));
        let due = |days, env: &[(&str, &str)]| {
            w.console_with(&file, &["safebin", "purge-due"], days, env)
        };
        assert!(due(29, &[]).contains("announced 1"));
        if cut {
            let t = due(31, &[("TIDYDRIVE_FAILPOINT", "purge_announced:1")]);
            assert!(t.contains("failpoint purge_announced reached"), "{t}");
        }
        // No index: a folder stands at its name.
        let db = w.config.db_path();
        let away = db.with_extension("away");
        for end in ["-wal", "-shm"] {
            let mut p = db.clone().into_os_string();
            p.push(end);
            let _ = std::fs::remove_file(p);
        }
        std::fs::rename(&db, &away).unwrap();
        std::fs::create_dir(&db).unwrap();
        for _ in 0..2 {
            let t = due(31, &[]);
            assert!(t.contains("removed 0 "), "cut {cut}: {t}");
            assert!(t.contains("held 0"), "cut {cut}: {t}");
        }
        std::fs::remove_dir(&db).unwrap();
        std::fs::rename(&away, &db).unwrap();
        let t = due(31, &[]);
        assert!(t.contains("removed 1 "), "cut {cut}: {t}");
        assert!(w.at("Keep/twin.jpg").exists());
    }
}

impl World {
    /// `path` in the Safe Bin: its batch.
    fn binned(&self, path: &str) -> String {
        let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30});
        let plan = self
            .server
            .post("/api/cleanup/plan", &self.owner, &ask.to_string());
        let r = self.run_plan(&plan);
        assert_eq!(r.code, 200, "{}", said(&r));
        r.json()["batch"].as_str().unwrap().to_string()
    }

    fn stop(&mut self) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
    }

    /// The index cannot be opened (`away`), or can again. The server must be stopped.
    fn index(&self, away: bool) {
        let db = self.config.db_path();
        let kept = db.with_extension("away");
        if !away {
            std::fs::remove_dir(&db).unwrap();
            return std::fs::rename(&kept, &db).unwrap();
        }
        for end in ["-wal", "-shm"] {
            let mut p = db.clone().into_os_string();
            p.push(end);
            let _ = std::fs::remove_file(p);
        }
        std::fs::rename(&db, &kept).unwrap();
        std::fs::create_dir(&db).unwrap();
    }

    fn files_in_bin(&self) -> usize {
        walk_files(&self.at(".tidydrive-safebin"))
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "jpg") || p.ends_with("items/0"))
            .count()
    }

    fn note(&self, path: &str) {
        let conn = self.conn();
        let root = tidydrive::safe::disk::Folder::open_path(&self.place.root()).unwrap();
        let (dir, name) = match path.rsplit_once('/') {
            Some((up, name)) => {
                let up: Vec<Vec<u8>> = up.split('/').map(|n| n.as_bytes().to_vec()).collect();
                (root.open_names(&up).unwrap(), name)
            }
            None => (root.open_self().unwrap(), path),
        };
        let st = dir.stat(name.as_bytes()).unwrap();
        let archive = tidydrive::places::Place::Archive;
        tidydrive::safe::unsaved::note_unsure(&conn, &archive, &dir, path.as_bytes(), &st).unwrap();
    }
}

/// Review of the fixes of ruling DB, M1: the removal of a folder was cut in the middle. What is
/// left of it goes only after its kept copy was read again and the index was asked, as for a
/// removal that was not begun.
#[test]
fn a_part_removed_folder_goes_on_only_after_its_kept_copy_is_checked() {
    for what in ["kept copy changed", "no index", "kept copy in doubt"] {
        let mut w = world("x:1");
        for (path, seed) in [("a.jpg", 2), ("Sub/b.jpg", 3)] {
            w.place.put(&format!("Twin/{path}"), &noise(seed, 3000));
        }
        w.server.scan_when_free(&w.owner);
        let r = w.run_plan(&w.plan_old());
        assert_eq!(r.code, 200, "{}", said(&r));
        w.stop();
        let (file, _) = config_file(&w.place, "data", free_port(), "", &safety_extra(""));
        let due = |days, env: &[(&str, &str)]| {
            w.console_with(&file, &["safebin", "purge-due"], days, env)
        };
        assert!(due(29, &[]).contains("announced 1"));
        let t = due(31, &[("TIDYDRIVE_FAILPOINT", "purge_unlink:2")]);
        assert!(t.contains("failpoint purge_unlink reached"), "{t}");
        let left = w.files_in_bin();
        assert_eq!(left, 1, "one of its two files is gone");
        match what {
            "kept copy changed" => {
                for path in ["Twin/a.jpg", "Twin/Sub/b.jpg"] {
                    w.place.put(path, &noise(9, 3000));
                }
            }
            "no index" => w.index(true),
            _ => w.note("Twin"),
        }
        let t = due(31, &[]);
        assert_eq!(w.files_in_bin(), 1, "{what}: {t}");
        if what == "no index" {
            assert!(t.contains("held 0"), "{t}");
            w.index(false);
            let t = due(31, &[]);
            assert_eq!(w.files_in_bin(), 0, "{what}: {t}");
            assert!(w.at("Twin/a.jpg").exists() && w.at("Twin/Sub/b.jpg").exists());
        } else {
            let conn = w.conn();
            let held: String = conn
                .query_row(
                    "SELECT held FROM bin_items WHERE held IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(held.contains("its removal was stopped"), "{held}");
        }
    }
}

/// S-2 there: after the machine itself started again a doubt is over before the Safe Bin is
/// looked at, so nothing is held for it.
#[test]
fn a_doubt_that_is_over_holds_nothing_at_the_start() {
    let mut w = world("x:1");
    w.place.put("Keep/twin.jpg", &noise(2, 3000));
    w.server.scan_when_free(&w.owner);
    w.binned("Old/a.jpg");
    w.stop();
    w.console(&["safebin", "purge-due"], 29, &[]);
    let cut = [("TIDYDRIVE_FAILPOINT", "purge_announced:1")];
    let t = w.console(&["safebin", "purge-due"], 31, &cut);
    assert!(t.contains("failpoint purge_announced reached"), "{t}");
    w.note("Keep/twin.jpg");
    w.conn()
        .execute("UPDATE unsaved SET up=up+1000000000", [])
        .unwrap();
    w.start_again(&[]);
    let r = w.server.get("/api/safebin", &w.owner).json();
    let item = &r["items"][0];
    assert!(item["held"].is_null(), "{item}");
    assert_eq!(item["state"], "purged", "{item}");
    assert!(w.at("Keep/twin.jpg").exists());
}

/// S-3 there: while the index cannot be asked, "Delete now" does not call a thing the last copy.
#[test]
fn delete_now_that_cannot_ask_the_index_is_refused() {
    let mut w = world("x:1");
    w.place.put("Keep/twin.jpg", &noise(2, 3000));
    w.server.scan_when_free(&w.owner);
    let batch = w.binned("Old/a.jpg");
    w.stop();
    w.index(true);
    let (engine, _) = engine(&w.config);
    let why = engine.delete_words(&batch, 0).unwrap_err().to_string();
    assert!(why.contains("cannot be checked now"), "{why}");
    let owner = tidydrive::safe::Who::Owner;
    for typed in ["delete for good", "delete the last copy"] {
        let why = engine.delete_now(&owner, &batch, 0, typed).unwrap_err();
        assert!(!why.to_string().contains("last copy"), "{why}");
        assert_eq!(w.files_in_bin(), 1);
    }
    w.index(false);
    assert_eq!(engine.delete_words(&batch, 0).unwrap().0, "delete for good");
}

/// S-4 there: what a merge left goes only while the folder with the twins of its empty files is
/// not in doubt, and the empty twins themselves are not.
#[test]
fn what_a_merge_left_stays_while_the_folder_of_its_twins_is_in_doubt() {
    for (noted, goes, held) in [
        ("Photos/Sub", 1, 2),
        ("Photos/Sub/empty.txt", 2, 1),
        ("", 3, 0),
    ] {
        let w = world("x:1");
        w.place.put("Old/Sub/empty.txt", b"");
        w.place.put("Photos/Sub/empty.txt", b"");
        w.server.scan_when_free(&w.owner);
        let job = w.merge();
        assert_eq!(job["state"], "done", "{job}");
        assert!(!w.at("Old").exists());
        if !noted.is_empty() {
            w.note(noted);
        }
        w.console(&["safebin", "purge-due"], 29, &[]);
        let t = w.console(&["safebin", "purge-due"], 31, &[]);
        // `Old/a.jpg` goes in any case, and `Old/Sub/b.jpg` when its folder is not in doubt; the
        // emptied folders wait.
        let counts = t.contains(&format!("removed {goes} ")) && t.contains(&format!("held {held}"));
        assert!(counts, "{noted}: {t}");
    }
}

/// NIT 1 there: a merge left folders with nothing in them, not even an empty file, so nothing
/// hangs on the folder that stayed. It can be a file by now: they go all the same, also while
/// another folder is in doubt, and do not wait for ever.
#[test]
fn empty_folders_a_merge_left_go_when_a_file_stands_where_the_other_folder_was() {
    for noted in ["", "Keep"] {
        let w = world("x:1");
        let job = w.merge();
        assert_eq!(job["state"], "done", "{job}");
        assert!(!w.at("Old").exists());
        if !noted.is_empty() {
            w.note(noted);
        }
        std::fs::rename(w.at("Photos"), w.at("Elsewhere")).unwrap();
        w.place.put("Photos", b"a file now");
        w.console(&["safebin", "purge-due"], 29, &[]);
        let t = w.console(&["safebin", "purge-due"], 31, &[]);
        assert!(t.contains("removed 1 "), "{noted}: {t}");
    }
}

impl World {
    fn manifest(&self, batch: &str) -> PathBuf {
        self.at(".tidydrive-safebin")
            .join(batch)
            .join("manifest.jsonl")
    }
}

/// S-1 c there: another program put a thing back, it may not be saved, and that could not be
/// written down. Then the manifest of its batch cannot be read, so nobody finishes that put
/// back. What is in the index says that the thing was in the Safe Bin: it is no kept copy.
#[test]
fn a_thing_put_back_is_no_kept_copy_while_the_manifest_of_its_batch_cannot_be_read() {
    for damaged in [false, true] {
        let w = world("x:1");
        w.place.put("Keep/twin.jpg", &noise(2, 3000));
        w.server.scan_when_free(&w.owner);
        w.binned("Keep/twin.jpg");
        let first = w.binned("Old/a.jpg");
        w.console(&["safebin", "purge-due"], 29, &[]);
        let steps = [(
            "TIDYDRIVE_FAILSTEP",
            "put_back_rename_sync:1,unsaved_note:1",
        )];
        let t = w.console(&["safebin", "put-back", &first], 0, &steps);
        assert!(t.contains("may not be saved"), "{t}");
        let (manifest, away) = (w.manifest(&first), w.at("manifest away"));
        std::fs::rename(&manifest, &away).unwrap();
        match damaged {
            true => std::fs::write(&manifest, b"no manifest\n").unwrap(),
            false => std::fs::create_dir(&manifest).unwrap(),
        }
        for _ in 0..2 {
            let t = w.console(&["safebin", "purge-due"], 31, &[]);
            assert!(t.contains("removed 0 "), "damaged {damaged}: {t}");
        }
        let noted: i64 = w
            .conn()
            .query_row("SELECT count(*) FROM unsaved", [], |r| r.get(0))
            .unwrap();
        assert_eq!(noted, 1, "damaged {damaged}: it is noted once");
    }
}

/// S-1 d there: in one batch too, what was being put back is settled before a removal that was
/// cut is finished, whatever their numbers.
#[test]
fn a_put_back_is_settled_before_a_cut_removal_of_the_same_batch() {
    let mut w = world("x:1");
    w.place.put("Keep/twin.jpg", &noise(2, 3000));
    w.place.put("Keep/third.jpg", &noise(2, 3000));
    w.server.scan_when_free(&w.owner);
    let things = json!([rel("Old/a.jpg"), rel("Keep/twin.jpg")]);
    let ask = json!({"ask": {"kind": "things", "things": things}, "days": 30});
    let plan = w
        .server
        .post("/api/cleanup/plan", &w.owner, &ask.to_string());
    let r = w.run_plan(&plan);
    assert_eq!(r.code, 200, "{}", said(&r));
    let batch = r.json()["batch"].as_str().unwrap().to_string();
    w.stop();
    // The kept copy of the first of the two is the second one.
    let text = std::fs::read_to_string(w.manifest(&batch)).unwrap();
    let mut items: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let paths: Vec<String> = (items.iter().filter(|l| l["t"] == "item"))
        .map(|l| l["path"].as_str().unwrap().to_string())
        .collect();
    for l in items.iter_mut().filter(|l| l["t"] == "item" && l["n"] == 0) {
        l["keeper"] = json!(paths[1]);
        l["only_copy"] = json!(false);
    }
    let text: String = items.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(w.manifest(&batch), text).unwrap();
    let steps = [(
        "TIDYDRIVE_FAILSTEP",
        "put_back_rename_sync:1,unsaved_note:1",
    )];
    let t = w.console(&["safebin", "put-back", &batch, "1"], 0, &steps);
    assert!(t.contains("may not be saved"), "{t}");
    // The removal of the first one was announced, and cut before the file went.
    let cut = json!({"t": "purging", "n": 0, "at": 1}).to_string() + "\n";
    let mut manifest = std::fs::read_to_string(w.manifest(&batch)).unwrap();
    manifest.push_str(&cut);
    std::fs::write(w.manifest(&batch), manifest).unwrap();
    let again = [("TIDYDRIVE_FAILSTEP", "put_back_again_sync:1+")];
    let t = w.console(&["safebin", "purge-due"], 0, &again);
    assert!(
        w.at(".tidydrive-safebin")
            .join(&batch)
            .join("items/0")
            .exists(),
        "{t}"
    );
}

/// S-1 there: a put back that another program left open is found although a folder above it was
/// renamed since, and it stays open while its place cannot be read.
#[test]
fn an_open_put_back_is_found_after_a_rename_and_waits_for_a_place_that_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    for way in ["renamed", "not readable"] {
        let w = world("x:1");
        w.place.put("Keep/twin.jpg", &noise(2, 3000));
        w.server.scan_when_free(&w.owner);
        w.binned("Keep/twin.jpg");
        let first = w.binned("Old/a.jpg");
        w.console(&["safebin", "purge-due"], 29, &[]);
        let steps = [(
            "TIDYDRIVE_FAILSTEP",
            "put_back_rename_sync:1,unsaved_note:1",
        )];
        let t = w.console(&["safebin", "put-back", &first], 0, &steps);
        assert!(t.contains("may not be saved"), "{t}");
        let again = [("TIDYDRIVE_FAILSTEP", "put_back_again_sync:1+")];
        if way == "renamed" {
            let ask = json!({"action": "rename", "things": [rel("Old")], "name": hex_of(b"New")});
            w.act(ask);
            assert!(w.at("New/a.jpg").exists());
            let t = w.console(&["safebin", "purge-due"], 31, &again);
            assert!(t.contains("removed 0"), "{t}");
        } else {
            let mode = |m| {
                std::fs::set_permissions(w.at("Old"), std::fs::Permissions::from_mode(m)).unwrap()
            };
            mode(0o000);
            w.console(&["safebin", "purge-due"], 0, &again);
            mode(0o755);
            w.console(&["safebin", "purge-due"], 0, &again);
        }
        let noted: i64 = w
            .conn()
            .query_row("SELECT count(*) FROM unsaved", [], |r| r.get(0))
            .unwrap();
        assert_eq!(noted, 1, "{way}");
    }
}

/// The same door as the purge's: a put back finishes a removal that was cut in its batch, and
/// settles first what another program was putting back.
#[test]
fn a_put_back_settles_open_ones_before_it_finishes_a_cut_removal() {
    let w = world_env(&[("TIDYDRIVE_FAILSTEP", "put_back_again_sync:1+".into())]);
    w.place.put("Keep/twin.jpg", &noise(2, 3000));
    w.server.scan_when_free(&w.owner);
    let twin = w.binned("Keep/twin.jpg");
    w.console(&["safebin", "purge-due"], 29, &[]);
    let cut = [("TIDYDRIVE_FAILPOINT", "purge_announced:1")];
    let t = w.console(&["safebin", "purge-due"], 31, &cut);
    assert!(t.contains("failpoint purge_announced reached"), "{t}");
    let first = w.binned("Old/a.jpg");
    let steps = [(
        "TIDYDRIVE_FAILSTEP",
        "put_back_rename_sync:1,unsaved_note:1",
    )];
    let t = w.console(&["safebin", "put-back", &first], 0, &steps);
    assert!(t.contains("may not be saved"), "{t}");
    let ask = json!({"batch": twin}).to_string();
    let r = w.server.post("/api/safebin/put-back", &w.owner, &ask);
    assert!(w.at("Keep/twin.jpg").exists(), "{}", said(&r));
}

/// A put back needs nothing from another batch: one whose own cannot be read holds up no other.
#[test]
fn a_put_back_is_not_held_up_by_another_batch() {
    use std::os::unix::fs::PermissionsExt;
    let w = world("x:1");
    w.place.put("Keep/twin.jpg", &noise(2, 3000));
    w.server.scan_when_free(&w.owner);
    let healthy = w.binned("Keep/twin.jpg");
    let broken = w.binned("Old/a.jpg");
    let steps = [(
        "TIDYDRIVE_FAILSTEP",
        "put_back_rename_sync:1,unsaved_note:1",
    )];
    let t = w.console(&["safebin", "put-back", &broken], 0, &steps);
    assert!(t.contains("may not be saved"), "{t}");
    let items = w.at(".tidydrive-safebin").join(&broken).join("items");
    let mode = |m| std::fs::set_permissions(&items, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    let ask = json!({"batch": healthy}).to_string();
    let r = w.server.post("/api/safebin/put-back", &w.owner, &ask);
    mode(0o700);
    assert!(w.at("Keep/twin.jpg").exists(), "{}", said(&r));
}

impl World {
    fn wait_dead(&mut self) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn noted(&self) -> Vec<String> {
        let conn = self.conn();
        let mut s = conn
            .prepare("SELECT CAST(path AS TEXT) FROM unsaved ORDER BY path")
            .unwrap();
        let all = s.query_map([], |r| r.get(0)).unwrap();
        all.collect::<Result<_, _>>().unwrap()
    }
}

/// The program stopped dead right after a rename, and nobody saw a save fail: only the thing
/// itself is in doubt, not the other files that came into its folder since the machine started.
#[test]
fn a_doubt_without_a_failed_save_is_about_the_thing_only() {
    // A put back whose content is another now, and one whose manifest cannot be read.
    for way in ["other content", "no manifest"] {
        let mut w = world_env(&[("TIDYDRIVE_FAILPOINT", "after_put_back_rename:1".into())]);
        w.place.put("Old/theirs.jpg", &noise(20, 3000));
        w.server.scan_when_free(&w.owner);
        let batch = w.binned("Old/a.jpg");
        let body = json!({"batch": batch}).to_string();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.server.post("/api/safebin/put-back", &w.owner, &body)
        }));
        w.wait_dead();
        assert!(w.at("Old/a.jpg").exists());
        if way == "other content" {
            std::fs::write(w.at("Old/a.jpg"), noise(21, 2000)).unwrap();
            w.start_again(&[]);
        } else {
            std::fs::write(w.manifest(&batch), b"no manifest\n").unwrap();
            w.console(&["safebin", "purge-due"], 31, &[]);
        }
        assert_eq!(w.noted(), ["Old/a.jpg"], "{way}");
    }
    // A copy, and a folder of a copy, whose rename back is refused at the next start.
    for (point, from, to) in [
        ("files_copy_name_done:1", "Old/a.jpg", "Keep/a.jpg"),
        ("copy_folder_done:1", "Old/Sub", "Keep/Sub"),
    ] {
        let mut w = world_env(&[("TIDYDRIVE_FAILPOINT", point.into())]);
        w.place.put("Keep/theirs.jpg", &noise(20, 3000));
        w.server.scan_when_free(&w.owner);
        let job = w.act(json!({"action": "copy", "things": [rel(from)], "to": rel("Keep")}));
        w.wait_dead();
        w.start_again(&[("TIDYDRIVE_FAILSTEP", "files_unname_not:1".into())]);
        w.ended(&job["id"]);
        assert_eq!(w.noted(), [to], "{point}");
    }
}

/// A thing of a batch that cannot be read is in doubt until the machine started again, as any
/// other: it is not noted anew at each start of the program, which would never end.
#[test]
fn the_doubt_of_a_batch_that_cannot_be_read_ends_with_the_machine() {
    let mut w = world("none:1");
    w.place.put("Keep/twin.jpg", &noise(2, 3000));
    w.server.scan_when_free(&w.owner);
    let batch = w.binned("Old/a.jpg");
    let steps = [(
        "TIDYDRIVE_FAILSTEP",
        "put_back_rename_sync:1,unsaved_note:1",
    )];
    w.console(&["safebin", "put-back", &batch], 0, &steps);
    let whole = std::fs::read(w.manifest(&batch)).unwrap();
    std::fs::write(w.manifest(&batch), b"no manifest\n").unwrap();
    w.stop();
    let recover = |w: &World| {
        w.console(&["safebin", "recover"], 0, &[]);
        let conn = w.conn();
        let mut paths = conn
            .prepare("SELECT CAST(path AS TEXT) FROM unsaved ORDER BY 1")
            .unwrap();
        let all = paths.query_map([], |r| r.get(0)).unwrap();
        all.collect::<Result<Vec<String>, _>>().unwrap()
    };
    assert_eq!(recover(&w), ["Old/a.jpg"]);
    assert_eq!(recover(&w), ["Old/a.jpg"], "the same start of the machine");
    // The machine started again: what was noted then ran for longer.
    let older = |w: &World| {
        let sql = "UPDATE unsaved SET up=99999999999";
        w.conn().execute(sql, []).unwrap();
    };
    for _ in 0..2 {
        older(&w);
        assert_eq!(recover(&w), [""; 0], "still in doubt");
    }
    // It can be read again, and then not: that is another doubt.
    let noted = |w: &World| tidydrive::db::setting(&w.conn(), "unread_batches_noted").unwrap();
    assert_eq!(noted(&w), Some(format!("[\"{batch}\"]")));
    std::fs::write(w.manifest(&batch), whole).unwrap();
    recover(&w);
    assert_eq!(noted(&w).as_deref(), Some("[]"));
}
