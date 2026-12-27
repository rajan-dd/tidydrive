//! Copy inside the Archive as a job (track T1a; 03 sections 4, 7, 8, 9; 04 E; 06 tests 14, 16,
//! 18; 11 A and tests 33, 34): every file through a part-file, fingerprinted as it is written,
//! read back and named without replacing anything, with `making` and `made` in the journal;
//! the file-exists answers that never overwrite; the index edited at once; Stop; one History
//! line per job; Undo of a copy; and a large count. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use index::{index_matches_disk, index_rows};
use rusqlite::Connection;
use serde_json::{Value, json};
use server::hex_of;
use std::collections::BTreeMap;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::Ctx;
use tidydrive::safe::ops::plan::{Plan, Ran, Request};
use tidydrive::safe::{Engine, Refusal, Who};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    root_id: i64,
    engine: Engine,
}

fn world_with(put: impl Fn(&Place)) -> World {
    let place = Place::new();
    put(&place);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    World {
        place,
        config,
        conn,
        root_id,
        engine,
    }
}

fn world() -> World {
    world_with(|p| {
        p.put("Photos/Trip 2019/a.jpg", b"aaaa");
        p.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
        p.put("Photos/Trip 2019/Album/1.jpg", &noise(7, 3000));
        p.put("Old/a.jpg", b"aaaa");
        p.put("Old/notes.txt", b"notes");
        p.put("Keep/notes.txt", b"other notes");
    })
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

/// The files below the top (no Safe Bin, no folders): path -> content.
fn files(place: &Place) -> BTreeMap<String, Vec<u8>> {
    tree(place)
        .into_iter()
        .filter(|(_, e)| e.kind != "Directory")
        .map(|(p, _)| {
            let path = String::from_utf8_lossy(&p).into_owned();
            let content = std::fs::read(place.root().join(&path)).unwrap();
            (path, content)
        })
        .collect()
}

fn part_files(place: &Place) -> Vec<String> {
    tree(place)
        .into_keys()
        .map(|p| String::from_utf8_lossy(&p).into_owned())
        .filter(|p| {
            p.rsplit('/')
                .next()
                .unwrap()
                .starts_with(".tidydrive-part-")
        })
        .collect()
}

impl World {
    fn seen(&self, who: &Who) -> Seen {
        let access = if who.is_owner() {
            Access::Owner
        } else {
            Access::Family
        };
        tidydrive::access::seen(&self.conn, Caller(0), access)
            .ok()
            .unwrap()
    }
    fn plan(&self, req: Value) -> Result<(i64, Plan), Refusal> {
        let seen = self.seen(&Who::Owner);
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen: &seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        self.engine
            .plan_files(&self.conn, &cx, &req)
            .map_err(refusal)
    }
    fn answer(&self, req: Value) -> Value {
        let (id, plan) = self.plan(req).unwrap();
        self.engine
            .files_plan_answer(&self.conn, id, &plan)
            .unwrap()
    }
    /// Plan and run: the job is waiting for the worker.
    fn start(&self, req: Value) -> i64 {
        let (id, plan) = self.plan(req).unwrap();
        let seen = self.seen(&Who::Owner);
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen: &seen,
        };
        match self
            .engine
            .run_files(&self.conn, &cx, id, &plan.button, None)
            .unwrap()
        {
            Ran::Job(job) => job,
            Ran::Done { .. } => panic!("a copy is a job"),
        }
    }
    /// The worker's part, to its end.
    fn work(&self, id: i64) {
        self.engine
            .run_files_job(&self.conn, &self.place.gate(&self.config), id)
            .unwrap();
    }
    fn copy(&self, req: Value) -> i64 {
        let id = self.start(req);
        self.work(id);
        id
    }
    fn job(&self, id: i64) -> Value {
        self.engine
            .files_job(
                &self.conn,
                &Who::Owner,
                id,
                Some(tidydrive::safe::ops::view::ListPage {
                    offset: 0,
                    limit: tidydrive::safe::ops::view::MOST_LINES,
                }),
            )
            .unwrap()
            .unwrap()
    }
    fn journal(&self, id: i64) -> Vec<Value> {
        self.engine.files_journal().lines(id)
    }
    fn history_of(&self, id: i64) -> Vec<(i64, String, Value)> {
        self.conn
            .prepare(
                "SELECT seq,text,detail FROM history WHERE kind='copied_to'
                  AND json_extract(detail,'$.job')=?1",
            )
            .unwrap()
            .query_map([id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap(),
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    fn undo(&self, seq: i64) -> Result<String, Refusal> {
        self.engine
            .undo_action(&self.conn, &Who::Owner, seq)
            .map_err(refusal)
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
}

/// 06 test 14, 03 section 4 rules 2 and 3, 03 section 8: a folder is copied file by file
/// through part-files; each copy is read back and has the source's bytes and modified time;
/// the journal has `making` before `made` for each file; no part-file stays; nothing that was
/// there changed; the index has the new rows at once ("not checked yet"), and a full scan then
/// finds the index as the copy left it; one History line.
#[test]
fn a_folder_is_copied_through_part_files_and_the_index_has_it_at_once() {
    let w = world();
    // A file that changed in the last 2 seconds gets no fingerprint from its copy
    // (`proved::settled`), and its copy then reads "not checked yet": on a quick machine the files
    // made just now are that young.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let before = tree(&w.place);
    let id =
        w.copy(json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}));
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["files"], 3, "{job}");
    assert_eq!(job["bytes"], 4 + 5 + 3000, "{job}");
    assert_eq!(job["doneFiles"], 3, "{job}");
    assert_eq!(job["skipped"], 0, "{job}");
    for (from, to) in [
        ("Photos/Trip 2019/a.jpg", "Keep/Trip 2019/a.jpg"),
        ("Photos/Trip 2019/Album/0.jpg", "Keep/Trip 2019/Album/0.jpg"),
        ("Photos/Trip 2019/Album/1.jpg", "Keep/Trip 2019/Album/1.jpg"),
    ] {
        assert_eq!(
            std::fs::read(w.at(from)).unwrap(),
            std::fs::read(w.at(to)).unwrap()
        );
        let (a, b) = (
            std::fs::metadata(w.at(from)).unwrap(),
            std::fs::metadata(w.at(to)).unwrap(),
        );
        assert_eq!(a.modified().unwrap(), b.modified().unwrap(), "{to}");
    }
    assert!(part_files(&w.place).is_empty());
    tree_check(
        &w.place,
        &before,
        &[
            b"Keep/Trip 2019/a.jpg",
            b"Keep/Trip 2019/Album/0.jpg",
            b"Keep/Trip 2019/Album/1.jpg",
        ],
    );
    // The journal: the work list, then for each file its part-file written down before
    // anything went into it, and its name after.
    let lines = w.journal(id);
    let pos = |key: &str, n: u64| {
        lines
            .iter()
            .position(|l| l.get(key).is_some_and(|m| m["n"] == n))
            .unwrap_or_else(|| panic!("no {key} line for {n}: {lines:?}"))
    };
    let counted = lines
        .iter()
        .position(|l| l.get("counted").is_some())
        .unwrap();
    let work = lines[counted]["counted"]["work"]
        .as_array()
        .unwrap()
        .clone();
    for item in work.iter().filter(|i| i["folder"] == false) {
        let n = item["n"].as_u64().unwrap();
        let (making, made) = (pos("making", n), pos("made", n));
        assert!(counted < making && making < made, "{lines:?}");
        let part = lines[making]["making"]["part"].as_str().unwrap();
        assert!(
            String::from_utf8(hex::decode(part).unwrap())
                .unwrap()
                .starts_with(&format!(".tidydrive-part-files-{id}-")),
            "{part}"
        );
        assert_eq!(lines[made]["made"]["part"], part);
        let got = blake3::hash(
            &std::fs::read(
                w.at(&String::from_utf8(
                    hex::decode(lines[made]["made"]["to"].as_str().unwrap()).unwrap(),
                )
                .unwrap()),
            )
            .unwrap(),
        );
        assert_eq!(lines[made]["made"]["hash"], got.to_hex().as_str());
    }
    // The index at once, and the new rows are checked: the copy was read back (deploy 2).
    let rows = index_rows(&w.conn);
    let row = &rows[&b"Keep/Trip 2019/Album/1.jpg".to_vec()];
    assert_eq!(row.status, "ok");
    assert!(rows.contains_key(b"Keep/Trip 2019/Album".as_slice()));
    assert_eq!(rows[&b"Keep".to_vec()].files, 4);
    // One History line, which says what was done and can be undone.
    let lines = w.history_of(id);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let (seq, text, detail) = &lines[0];
    assert_eq!(job["seq"], *seq);
    assert_eq!(
        text,
        "Sam copied 3 files (3.01 KB) from Photos > Trip 2019 to Keep."
    );
    assert_eq!(detail["items"].as_array().unwrap().len(), 1, "{detail}");
    assert_eq!(detail["items"][0]["kind"], "folder");
    assert_eq!(job["canUndo"], true, "{job}");
    let after = index_matches_disk(&w.place, &w.config);
    assert!(after[&b"Keep/Trip 2019/a.jpg".to_vec()].status != "added");
}

/// 03 section 4 rule 1 and 11 A: a taken file name arrives as "name (2)", a taken folder name
/// as "name (2)" (never poured into, by default); the Plan says so before anything happens,
/// with the real names; nothing there is replaced.
#[test]
fn taken_names_arrive_numbered_by_default_and_nothing_is_replaced() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", b"new content");
        p.put("Old/Trip/x.jpg", b"xx");
        p.put("Keep/a.jpg", b"old content");
        p.put("Keep/Trip/y.jpg", b"yy");
    });
    let before = tree(&w.place);
    let req =
        json!({"action": "copy", "things": [rel("Old/a.jpg"), rel("Old/Trip")], "to": rel("Keep")});
    let plan = w.answer(req.clone());
    assert_eq!(plan["instant"], false);
    assert_eq!(plan["needsDialog"], true);
    assert_eq!(plan["button"], "Copy 2 things to Keep");
    assert_eq!(plan["taken"], json!({"file": "number", "folder": "number"}));
    assert_eq!(
        plan["clashes"],
        json!([
            {"name": "a.jpg", "folder": false, "as": "a (2).jpg", "inside": false},
            {"name": "Trip", "folder": true, "as": "Trip (2)", "inside": false}
        ])
    );
    let lines: Vec<&str> = plan["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(
        lines.contains(&"'a.jpg' is taken there: it arrives as 'a (2).jpg'."),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"'Trip' is taken there: it arrives as 'Trip (2)'."),
        "{lines:?}"
    );
    assert!(lines.contains(&"Nothing is replaced."), "{lines:?}");
    assert_eq!(plan["enough"], true);
    assert!(plan["free"].as_i64().unwrap() > 0);
    let id = w.copy(req);
    assert_eq!(w.job(id)["state"], "done");
    assert_eq!(std::fs::read(w.at("Keep/a.jpg")).unwrap(), b"old content");
    assert_eq!(
        std::fs::read(w.at("Keep/a (2).jpg")).unwrap(),
        b"new content"
    );
    assert_eq!(std::fs::read(w.at("Keep/Trip (2)/x.jpg")).unwrap(), b"xx");
    assert!(!w.at("Keep/Trip/x.jpg").exists(), "never poured into");
    tree_check(
        &w.place,
        &before,
        &[b"Keep/a (2).jpg", b"Keep/Trip (2)/x.jpg"],
    );
    index_matches_disk(&w.place, &w.config);
}

/// 11 A: a file with the same content at the name is already there, whatever the answer; it
/// is listed, nothing is made, nothing replaced.
#[test]
fn the_same_content_at_the_name_is_already_there() {
    let w = world();
    let before = tree(&w.place);
    let id = w.copy(
        json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Photos/Trip 2019")}),
    );
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["skipped"], 1, "{job}");
    assert_eq!(job["lists"]["copied"], json!([]));
    assert_eq!(job["lists"]["skipped"][0]["result"], "there", "{job}");
    assert_eq!(
        job["lists"]["skipped"][0]["to"],
        "Photos > Trip 2019 > a.jpg"
    );
    tree_check(&w.place, &before, &[]);
    let (_, text, _) = &w.history_of(id)[0];
    assert!(text.contains("1 file was there already."), "{text}");
    // Nothing was made, so there is nothing to undo.
    assert_eq!(job["canUndo"], false);
    assert_eq!(
        job["undoWhy"],
        "Nothing was made, so there is nothing to undo."
    );
}

/// 11 A test 34: "Leave out files whose name is taken" leaves them and lists them.
#[test]
fn leave_out_files_whose_name_is_taken() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", b"new content");
        p.put("Old/b.jpg", b"bbb");
        p.put("Keep/a.jpg", b"old content");
    });
    let before = tree(&w.place);
    let req = json!({"action": "copy", "things": [rel("Old/a.jpg"), rel("Old/b.jpg")], "to": rel("Keep"),
                     "taken": {"file": "leave"}});
    let plan = w.answer(req.clone());
    assert_eq!(plan["clashes"][0]["as"], Value::Null, "{plan}");
    let id = w.copy(req);
    let job = w.job(id);
    assert_eq!(std::fs::read(w.at("Keep/a.jpg")).unwrap(), b"old content");
    assert!(!w.at("Keep/a (2).jpg").exists());
    assert_eq!(std::fs::read(w.at("Keep/b.jpg")).unwrap(), b"bbb");
    assert_eq!(job["lists"]["skipped"][0]["result"], "left", "{job}");
    assert_eq!(
        job["lists"]["skipped"][0]["why"],
        "'a.jpg' is taken there by another file"
    );
    tree_check(&w.place, &before, &[b"Keep/b.jpg"]);
}

/// 11 A test 33: "Put inside the existing folder" replaces nothing; clashes inside follow the
/// file answer (here the default, numbered), folders inside go inside too; the default stays
/// "(2)" (the test above).
#[test]
fn put_inside_the_existing_folder_replaces_nothing() {
    let w = world_with(|p| {
        p.put("Old/Trip/a.jpg", b"new a");
        p.put("Old/Trip/same.jpg", b"same");
        p.put("Old/Trip/Day 1/c.jpg", b"ccc");
        p.put("Keep/trip/a.jpg", b"old a");
        p.put("Keep/trip/same.jpg", b"same");
        p.put("Keep/trip/Day 1/d.jpg", b"ddd");
    });
    let before = tree(&w.place);
    let req = json!({"action": "copy", "things": [rel("Old/Trip")], "to": rel("Keep"),
                     "taken": {"folder": "inside"}});
    let plan = w.answer(req.clone());
    assert_eq!(
        plan["clashes"],
        json!([{"name": "Trip", "folder": true, "as": null, "inside": true}])
    );
    let id = w.copy(req);
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(std::fs::read(w.at("Keep/trip/a.jpg")).unwrap(), b"old a");
    assert_eq!(
        std::fs::read(w.at("Keep/trip/a (2).jpg")).unwrap(),
        b"new a"
    );
    assert_eq!(
        std::fs::read(w.at("Keep/trip/Day 1/c.jpg")).unwrap(),
        b"ccc"
    );
    assert!(!w.at("Keep/Trip").exists() && !w.at("Keep/trip (2)").exists());
    assert_eq!(job["skipped"], 1, "same.jpg is there already: {job}");
    tree_check(
        &w.place,
        &before,
        &[b"Keep/trip/a (2).jpg", b"Keep/trip/Day 1/c.jpg"],
    );
    // Undo takes only what the copy made: the two files, not the folders that were there.
    let (seq, _, detail) = w.history_of(id).remove(0);
    assert_eq!(detail["items"].as_array().unwrap().len(), 2, "{detail}");
    w.undo(seq).unwrap();
    assert_eq!(files(&w.place), {
        let mut b = BTreeMap::new();
        for (p, c) in [
            ("Old/Trip/a.jpg", &b"new a"[..]),
            ("Old/Trip/same.jpg", b"same"),
            ("Old/Trip/Day 1/c.jpg", b"ccc"),
            ("Keep/trip/a.jpg", b"old a"),
            ("Keep/trip/same.jpg", b"same"),
            ("Keep/trip/Day 1/d.jpg", b"ddd"),
        ] {
            b.insert(p.to_string(), c.to_vec());
        }
        b
    });
}

/// 03 section 4 rule 4: links and special files are never copied; they are left out and
/// counted, and the rest is copied.
#[test]
fn links_and_special_files_are_left_out_and_counted() {
    let w = world_with(|p| {
        p.put("Old/Trip/a.jpg", b"aaa");
        std::os::unix::fs::symlink("/etc/passwd", p.root().join("Old/Trip/link")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            p.root().join("Old/Trip/fifo"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        p.put("Keep/x", b"x");
    });
    let id = w.copy(json!({"action": "copy", "things": [rel("Old/Trip")], "to": rel("Keep")}));
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["files"], 1);
    assert_eq!(job["skipped"], 2, "{job}");
    assert!(w.at("Keep/Trip/a.jpg").exists());
    assert!(std::fs::symlink_metadata(w.at("Keep/Trip/link")).is_err());
    assert!(std::fs::symlink_metadata(w.at("Keep/Trip/fifo")).is_err());
    let (_, text, _) = &w.history_of(id)[0];
    assert!(text.contains("2 things were left out."), "{text}");
}

/// 03 section 4 rule 10: a folder is never copied into itself or below itself; only the
/// Archive in this version; a copy needs a target folder.
#[test]
fn a_copy_into_itself_or_out_of_the_archive_is_refused_before_anything() {
    let w = world();
    let before = tree(&w.place);
    for (req, words) in [
        (
            json!({"action": "copy", "things": [rel("Photos")], "to": rel("Photos/Trip 2019")}),
            "A folder cannot be copied into itself or into a folder inside it.",
        ),
        (
            json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Photos/Trip 2019")}),
            "A folder cannot be copied into itself or into a folder inside it.",
        ),
        (
            json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": {"place": "bin", "rel": ""}}),
            "",
        ),
        (
            json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep"), "days": 3}),
            "Only a move to the Safe Bin takes days.",
        ),
        // T1b-2 (planning AQ): a move takes the answer too, but not "inside" for a folder.
        (
            json!({"action": "rename", "things": [rel("Old/a.jpg")], "name": hex_of(b"b.jpg"), "taken": {"file": "leave"}}),
            "Only a copy or a move takes an answer for names that are taken.",
        ),
        (
            json!({"action": "move", "things": [rel("Old/a.jpg")], "to": rel("Keep"), "taken": {"file": "number", "folder": "inside"}}),
            "A moved folder whose name is taken there arrives as name (2) in this version. Nothing was changed.",
        ),
    ] {
        let e = w.plan(req.clone()).unwrap_err();
        if !words.is_empty() {
            assert_eq!(e.text, words, "{req}");
        }
    }
    tree_check(&w.place, &before, &[]);
}

/// A file put at the copy's name after the Plan (between the Plan and the job) is never
/// replaced: the copy arrives numbered, the file stays as it was.
#[test]
fn a_name_taken_after_the_plan_is_never_replaced() {
    let w = world();
    let id =
        w.start(json!({"action": "copy", "things": [rel("Old/notes.txt")], "to": rel("Photos")}));
    std::fs::write(w.at("Photos/notes.txt"), b"someone else's notes").unwrap();
    w.work(id);
    assert_eq!(w.job(id)["state"], "done");
    assert_eq!(
        std::fs::read(w.at("Photos/notes.txt")).unwrap(),
        b"someone else's notes"
    );
    assert_eq!(
        std::fs::read(w.at("Photos/notes (2).txt")).unwrap(),
        b"notes"
    );
}

/// The overlap rule: while a copy waits or runs, its target and its sources cannot be renamed
/// or moved away; things elsewhere can.
#[test]
fn the_target_and_the_sources_of_a_waiting_copy_are_held() {
    let w = world();
    let _id = w.start(json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep")}));
    for req in [
        json!({"action": "rename", "things": [rel("Keep")], "name": hex_of(b"Kept")}),
        json!({"action": "rename", "things": [rel("Old/a.jpg")], "name": hex_of(b"b.jpg")}),
        json!({"action": "move", "things": [rel("Old")], "to": rel("Photos")}),
    ] {
        let (_, plan) = w.plan(req.clone()).unwrap();
        assert_eq!(
            plan.problem, "Wait for the copy into Keep to finish.",
            "{req}"
        );
    }
    let (_, free) = w
        .plan(json!({"action": "rename", "things": [rel("Photos")], "name": hex_of(b"Pictures")}))
        .unwrap();
    assert_eq!(free.problem, "");
}

/// 03 section 7: Stop of a waiting copy ends it at once, with nothing done; Stop of a running
/// copy ends it after the file it is on: what was copied stays, no part-file is left, the one
/// History line says so, and Undo takes what it made to the Safe Bin.
#[test]
fn stop_ends_a_copy_after_the_file_it_is_on_and_what_was_copied_can_be_undone() {
    let w = world_with(|p| {
        for i in 0..1500 {
            p.put(&format!("Old/Many/{i:04}.txt"), &noise(i, 64));
        }
        p.put("Keep/x", b"x");
    });
    let before = files(&w.place);
    let waiting =
        w.start(json!({"action": "copy", "things": [rel("Old/Many")], "to": rel("Keep")}));
    w.engine
        .stop_files_job(&w.conn, &Who::Owner, waiting)
        .unwrap();
    w.work(waiting);
    assert_eq!(w.job(waiting)["state"], "stopped");
    assert!(!w.at("Keep/Many").exists());

    let id = w.start(json!({"action": "copy", "things": [rel("Old/Many")], "to": rel("Keep")}));
    let log = w.config.data_dir.join("jobs").join(format!("{id}.log"));
    std::thread::scope(|s| {
        s.spawn(|| {
            let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
            w.engine
                .run_files_job(&conn, &w.place.gate(&w.config), id)
                .unwrap();
        });
        // Asked once a few copies are made.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if text.matches("\"made\":{").count() >= 5 {
                break;
            }
            assert!(std::time::Instant::now() < end, "no copy was made");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        w.engine.stop_files_job(&conn, &Who::Owner, id).unwrap();
    });
    let job = w.job(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let made = std::fs::read_dir(w.at("Keep/Many")).unwrap().count();
    assert!((5..1500).contains(&made), "{made}");
    assert_eq!(job["lists"]["copied"].as_array().unwrap().len(), made);
    assert!(part_files(&w.place).is_empty());
    let lines = w.history_of(id);
    assert_eq!(lines.len(), 1);
    let (seq, text, _) = &lines[0];
    assert!(
        text.contains(&format!(
            "It was stopped after {made} of 1500 files; what was copied stays and can be undone."
        )),
        "{text}"
    );
    // Nothing of the sources changed.
    let now = files(&w.place);
    for (p, c) in &before {
        assert_eq!(now.get(p), Some(c), "{p}");
    }
    w.undo(*seq).unwrap();
    assert!(!w.at("Keep/Many").exists());
    assert_eq!(files(&w.place), before);
}

/// 06 test 16: Undo of a copy goes to the Safe Bin and Put back brings it back; Undo is refused
/// when a copy changed since, or when a folder it made holds something it did not make.
#[test]
fn undo_of_a_copy_takes_what_it_made_and_only_while_it_is_as_made() {
    let w = world();
    let id = w.copy(json!({"action": "copy", "things": [rel("Photos/Trip 2019"), rel("Old/notes.txt")], "to": rel("Keep")}));
    let (seq, _, detail) = w.history_of(id).remove(0);
    assert_eq!(detail["items"].as_array().unwrap().len(), 2, "{detail}");

    std::fs::write(w.at("Keep/Trip 2019/Album/new.jpg"), b"new").unwrap();
    let e = w.undo(seq).unwrap_err();
    assert_eq!(
        e.text,
        "Keep > Trip 2019 holds Keep > Trip 2019 > Album > new.jpg, which the copy did not make (or which changed since). Nothing was changed."
    );
    std::fs::remove_file(w.at("Keep/Trip 2019/Album/new.jpg")).unwrap();
    std::fs::write(w.at("Keep/notes (2).txt"), b"x").unwrap();
    std::fs::write(w.at("Keep/Trip 2019/a.jpg"), b"changed").unwrap();
    let e = w.undo(seq).unwrap_err();
    assert!(e.text.contains("Nothing was changed."), "{}", e.text);
    assert!(w.at("Keep/Trip 2019/a.jpg").exists());
    std::fs::remove_file(w.at("Keep/notes (2).txt")).unwrap();
    // Back as it was made (the same file, its size and time): the Undo goes.
    std::fs::remove_file(w.at("Keep/Trip 2019/a.jpg")).unwrap();
    w.copy(json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep/Trip 2019")}));
    let e = w.undo(seq).unwrap_err();
    assert!(e.text.contains("which the copy did not make"), "{}", e.text);
}

/// 06 test 16, the plain case: Undo takes every copy to the Safe Bin and the tree is as it was.
#[test]
fn undo_of_a_copy_leaves_the_tree_as_it_was() {
    let w = world();
    let before = files(&w.place);
    let id = w.copy(json!({"action": "copy", "things": [rel("Photos/Trip 2019"), rel("Old/notes.txt")], "to": rel("Keep")}));
    let (seq, _, _) = w.history_of(id).remove(0);
    let said = w.undo(seq).unwrap();
    assert!(said.starts_with("Undone: "), "{said}");
    assert_eq!(files(&w.place), before);
    assert!(!w.at("Keep/Trip 2019").exists());
    assert_eq!(w.job(id)["canUndo"], false);
    assert_eq!(w.undo(seq).unwrap_err().text, "This was undone already.");
}

/// 06 "10,000 things" (file 17 T1): a copy of 10,000 made-up small files in nested folders
/// runs to its end, every copy read back, the index has every row at once and a full scan
/// finds it as the copy left it.
#[test]
fn a_copy_of_ten_thousand_files() {
    let w = world_with(|p| {
        for i in 0..10_000u64 {
            p.put(&format!("Old/Big/{:02}/{i:05}.txt", i / 500), &noise(i, 16));
        }
        p.put("Keep/x", b"x");
    });
    let id = w.copy(json!({"action": "copy", "things": [rel("Old/Big")], "to": rel("Keep")}));
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{}", job["message"]);
    assert_eq!(job["files"], 10_000);
    assert_eq!(job["doneFiles"], 10_000);
    // The lists come a page at a time, with their totals.
    assert_eq!(job["lists"]["total"]["copied"], 10_000);
    assert_eq!(job["lists"]["copied"].as_array().unwrap().len(), 5_000);
    let last = w
        .engine
        .files_job(
            &w.conn,
            &Who::Owner,
            id,
            Some(tidydrive::safe::ops::view::ListPage {
                offset: 9_990,
                limit: 100,
            }),
        )
        .unwrap()
        .unwrap();
    assert_eq!(last["lists"]["copied"].as_array().unwrap().len(), 10);
    assert_eq!(last["lists"]["offset"], 9_990);
    assert!(part_files(&w.place).is_empty());
    for i in [0u64, 4_999, 9_999] {
        let p = format!("Keep/Big/{:02}/{i:05}.txt", i / 500);
        assert_eq!(std::fs::read(w.at(&p)).unwrap(), noise(i, 16), "{p}");
    }
    let rows = index_rows(&w.conn);
    assert_eq!(rows[&b"Keep/Big".to_vec()].files, 10_000);
    index_matches_disk(&w.place, &w.config);
}

/// Runs job `id` on another thread and calls `meanwhile` once `made` copies are made (or, with
/// `made` 0, once a part-file in `Keep/Big` has bytes in it); gives back when the job ended.
fn run_with(w: &World, id: i64, made: usize, meanwhile: impl FnOnce()) {
    let log = w.config.data_dir.join("jobs").join(format!("{id}.log"));
    let (config, engine, place) = (&w.config, &w.engine, &w.place);
    std::thread::scope(|s| {
        s.spawn(move || {
            let conn = tidydrive::db::open(&config.db_path()).unwrap();
            engine
                .run_files_job(&conn, &place.gate(config), id)
                .unwrap();
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let n = if made == 0 {
                std::fs::read_dir(w.at("Keep/Big"))
                    .map(|d| {
                        d.flatten()
                            .filter(|e| {
                                e.file_name()
                                    .to_string_lossy()
                                    .starts_with(".tidydrive-part-")
                                    && e.metadata().is_ok_and(|m| m.len() > 0)
                            })
                            .count()
                    })
                    .unwrap_or(0)
            } else {
                text.matches("\"made\":{").count()
            };
            if n >= made.max(1) {
                break;
            }
            assert!(std::time::Instant::now() < end, "the job did not get there");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        meanwhile();
    });
}

/// Planning ruling on T1a (1): "Copy the rest" of a stopped copy is a new job, planned afresh
/// from that job's things and target, with its own History line; the folders the stopped copy
/// made are gone inside (not "(2)"), and what it copied counts as there.
#[test]
fn copy_the_rest_of_a_stopped_copy_plans_afresh_and_finishes_it() {
    let w = world_with(|p| {
        for i in 0..600 {
            p.put(
                &format!("Old/Many/{:02}/{i:03}.txt", i / 100),
                &noise(i, 64),
            );
        }
        p.put("Keep/x", b"x");
    });
    let id = w.start(json!({"action": "copy", "things": [rel("Old/Many")], "to": rel("Keep")}));
    run_with(&w, id, 5, || {
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        w.engine.stop_files_job(&conn, &Who::Owner, id).unwrap();
    });
    let stopped = w.job(id);
    assert_eq!(stopped["state"], "stopped", "{stopped}");
    let made = stopped["lists"]["total"]["copied"].as_u64().unwrap();
    assert!((5..600).contains(&made), "{made}");
    // Only a stopped or failed copy has a rest; the page sends the job, nothing else.
    let e = w
        .plan(json!({"action": "copy", "rest_of": id, "to": rel("Keep")}))
        .unwrap_err();
    assert!(
        e.text.starts_with("\"Copy the rest\" is a copy"),
        "{}",
        e.text
    );
    let plan = w.answer(json!({"action": "copy", "rest_of": id}));
    assert_eq!(plan["button"], "Copy 1 folder to Keep", "{plan}");
    assert_eq!(
        plan["clashes"],
        json!([{"name": "Many", "folder": true, "as": null, "inside": true}])
    );
    let rest = w.copy(json!({"action": "copy", "rest_of": id}));
    assert_ne!(rest, id);
    let job = w.job(rest);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        job["lists"]["total"]["copied"].as_u64().unwrap(),
        600 - made
    );
    assert_eq!(job["lists"]["total"]["skipped"].as_u64().unwrap(), made);
    assert!(!w.at("Keep/Many (2)").exists());
    for i in [0u64, 299, 599] {
        let p = format!("Keep/Many/{:02}/{i:03}.txt", i / 100);
        assert_eq!(std::fs::read(w.at(&p)).unwrap(), noise(i, 64), "{p}");
    }
    assert_eq!(w.history_of(id).len(), 1);
    assert_eq!(w.history_of(rest).len(), 1);
    // A done copy has no rest.
    let e = w
        .plan(json!({"action": "copy", "rest_of": rest}))
        .unwrap_err();
    assert_eq!(
        e.text,
        "Only a copy that was stopped, or stopped on a problem, has a rest to copy."
    );
    assert!(part_files(&w.place).is_empty());
    index_matches_disk(&w.place, &w.config);
}

/// Planning ruling on T1a (b), 03 section 4 rule 3: a source that changes while it is copied is
/// not copied: its part-file is taken away again, and the job lists it with the words why.
#[test]
fn a_source_that_changes_while_it_is_copied_is_not_copied_and_its_part_file_goes() {
    let w = world_with(|p| {
        p.put("Old/Big/big.bin", &noise(9, 192 << 20));
        p.put("Keep/x", b"x");
    });
    let id = w.start(json!({"action": "copy", "things": [rel("Old/Big")], "to": rel("Keep")}));
    run_with(&w, id, 0, || {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(w.at("Old/Big/big.bin"))
            .unwrap();
        f.write_all(b"more").unwrap();
    });
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["lists"]["total"]["copied"], 0, "{job}");
    let skipped = &job["lists"]["skipped"][0];
    assert_eq!(skipped["result"], "left", "{job}");
    assert_eq!(skipped["why"], "it changed while it was copied", "{job}");
    assert!(!w.at("Keep/Big/big.bin").exists());
    assert!(
        part_files(&w.place).is_empty(),
        "{:?}",
        part_files(&w.place)
    );
    let lines = w.journal(id);
    assert!(
        lines
            .iter()
            .any(|l| l.get("dropped").is_some_and(|d| d["removed"] == true)),
        "{lines:?}"
    );
}

/// Ruling S addition 1 for a copy: when the owner copies into a folder below a hidden prefix,
/// the Plan says family will no longer see it there, and asks first; a copy out of a hidden
/// folder to where family sees it says that.
#[test]
fn a_copy_into_or_out_of_a_hidden_folder_says_so_in_the_plan() {
    let place = Place::new();
    place.put("Owner/Private/a.jpg", b"pppp");
    place.put("Keep/notes.txt", b"notes");
    let mut config = place.config(&safety_extra(""));
    config.root.hidden_prefixes = vec!["Owner/Private".to_string()];
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    let w = World {
        place,
        config,
        conn,
        root_id,
        engine,
    };
    let (_, into) = w
        .plan(json!({"action": "copy", "things": [rel("Keep/notes.txt")], "to": rel("Owner/Private")}))
        .unwrap();
    assert!(into.needs_dialog && into.enters_hidden, "{into:?}");
    assert!(
        into.lines.iter().any(|l| l
            == "Family and viewers will no longer see it there: that folder is hidden by a setting."),
        "{:?}",
        into.lines
    );
    let (_, out) = w
        .plan(json!({"action": "copy", "things": [rel("Owner/Private/a.jpg")], "to": rel("Keep")}))
        .unwrap();
    assert!(out.leaves_hidden, "{out:?}");
    assert!(
        out.lines
            .iter()
            .any(|l| l.starts_with("Family and viewers will see it there")),
        "{:?}",
        out.lines
    );
}

/// Rebase on 3b (planning: T1a's Undo goes by `things_body` and `undo_by_delete`): Undo of a
/// copy moves what it made to the Safe Bin by the delete's own Plan and run, so 3b's keeper
/// rule decides, and the Safe Bin move's History line names the copy's line. Right after the
/// copy its files read "not checked yet", so it goes as an only copy (kept until deleted by
/// hand). After a scan, with the source in a Main folder, the copy is a whole copy and goes as
/// extras, with the source as the ones that stay. The source never moves.
#[test]
fn undo_of_a_copy_goes_by_the_delete_and_the_keeper_rule_decides() {
    fn bin_rows(w: &World) -> Vec<(String, Vec<u8>, i64)> {
        w.conn
            .prepare(
                "SELECT kind, path, only_copy FROM bin_items WHERE state='in_bin' ORDER BY path",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    fn undo_lines(w: &World, seq: i64) -> Vec<String> {
        w.conn
            .prepare(
                "SELECT text FROM history WHERE kind='moved' AND json_extract(detail,'$.of')=?1",
            )
            .unwrap()
            .query_map([seq], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    let sources = [
        "Photos/Trip 2019/a.jpg",
        "Photos/Trip 2019/Album/0.jpg",
        "Photos/Trip 2019/Album/1.jpg",
    ];
    let copy = json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")});

    // Right after the copy: not checked yet, so an only copy.
    let mut w = world();
    let id = w.copy(copy.clone());
    assert_eq!(w.job(id)["state"], "done");
    let (seq, _, _) = w.history_of(id).remove(0);
    assert_eq!(
        w.undo(seq).unwrap(),
        "Undone: the folder 'Trip 2019' is in the Safe Bin. Put back brings it back."
    );
    assert!(!w.at("Keep/Trip 2019").exists());
    for p in sources {
        assert!(w.at(p).exists(), "{p}");
    }
    let rows = bin_rows(&w);
    assert_eq!(
        rows,
        vec![("folder".to_string(), b"Keep/Trip 2019".to_vec(), 1)]
    );
    assert_eq!(undo_lines(&w, seq), vec![
            "Sam undid the copy of the folder 'Trip 2019': it is in the Safe Bin, until it is deleted by hand. Put back makes it again."
                .to_string()
        ]);

    // After a scan, with the source in a Main folder: a whole copy, so extras.
    w = world();
    w.conn
        .execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','owner',1)",
            [b"Photos".to_vec()],
        )
        .unwrap();
    let id = w.copy(copy);
    assert_eq!(w.job(id)["state"], "done");
    let (seq, _, _) = w.history_of(id).remove(0);
    w.conn = w.place.scan(&w.config);
    w.undo(seq).unwrap();
    assert!(!w.at("Keep/Trip 2019").exists());
    for p in sources {
        assert!(w.at(p).exists(), "{p}");
    }
    let rows = bin_rows(&w);
    let files: Vec<_> = rows.iter().filter(|r| r.0 == "file").collect();
    assert_eq!(files.len(), 3, "{rows:?}");
    // The files go as extras of their findings; the folder that held them (empty by then) is
    // 3b's whole-copy folder row.
    for (kind, path, only) in rows.iter().filter(|r| r.0 == "file") {
        assert_eq!(
            *only,
            0,
            "{kind} {} went as an only copy: {rows:?}",
            show(path)
        );
    }
    assert_eq!(undo_lines(&w, seq), vec![
            "Sam undid the copy of the folder 'Trip 2019': it is in the Safe Bin, kept for 30 days. Put back makes it again. The empty folder stays in the Safe Bin until it is deleted by hand."
                .to_string()
        ]);
}

// ---- T1a fix round 1 (planning section AE) ----

/// AE MUST 1: a copy waits for the worker, and its Plan lives an hour. The count step asks
/// again whether the target is left alone, before anything is written; nothing is copied.
#[test]
fn a_target_left_alone_after_the_press_stops_the_copy_at_the_count() {
    let w = world();
    let before = tree(&w.place);
    let id =
        w.start(json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}));
    w.conn
        .execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES('l1',?1,'tax papers','owner',1)",
            [b"Keep".to_vec()],
        )
        .unwrap();
    w.work(id);
    let job = w.job(id);
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(
        job["message"],
        "Sam copied no file from Photos > Trip 2019 to Keep. Then it stopped: Keep is left alone (tax papers), so TidyDrive puts nothing into it.",
        "{job}"
    );
    assert_eq!(tree(&w.place), before);
    assert!(part_files(&w.place).is_empty());
}

/// AE MUST 1: the hidden-folder answer of the Plan is asked again at the count step; when it
/// changed (here the target became hidden after the press), the copy is refused in the words
/// of ruling Z and nothing is copied.
#[test]
fn a_hidden_setting_changed_after_the_press_stops_the_copy_at_the_count() {
    let w = world();
    let before = tree(&w.place);
    let id =
        w.start(json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}));
    w.conn
        .execute("UPDATE roots SET hidden_prefixes='[\"Keep\"]'", [])
        .unwrap();
    w.work(id);
    let job = w.job(id);
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(
        job["message"],
        "Sam copied no file from Photos > Trip 2019 to Keep. Then it stopped: Something changed since this was asked. Nothing was changed.",
        "{job}"
    );
    assert_eq!(tree(&w.place), before);
    assert!(part_files(&w.place).is_empty());
}

/// AE MUST 2: a folder that holds a hidden prefix, copied to where it is not hidden, puts the
/// hidden things in sight. The Plan says "Family and viewers will see it there" and asks first,
/// as for a hidden source; copied into a hidden place it says nothing of it.
#[test]
fn a_copy_of_a_folder_holding_a_hidden_folder_says_family_will_see_it() {
    let place = Place::new();
    place.put("Owner/Private/a.jpg", b"pppp");
    place.put("Owner/b.jpg", b"bbbb");
    place.put("Keep/notes.txt", b"notes");
    place.put("Spare/notes.txt", b"spare");
    let mut config = place.config(&safety_extra(""));
    config.root.hidden_prefixes = vec!["Owner/Private".to_string(), "Spare".to_string()];
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    let w = World {
        place,
        config,
        conn,
        root_id,
        engine,
    };
    let (_, out) = w
        .plan(json!({"action": "copy", "things": [rel("Owner")], "to": rel("Keep")}))
        .unwrap();
    assert!(out.leaves_hidden && out.needs_dialog, "{out:?}");
    assert!(
        out.lines.iter().any(|l| l
            == "Family and viewers will see it there: it leaves a folder hidden by a setting."),
        "{:?}",
        out.lines
    );
    // Into a hidden place: nothing comes in sight.
    let (_, into) = w
        .plan(json!({"action": "copy", "things": [rel("Owner")], "to": rel("Spare")}))
        .unwrap();
    assert!(!into.leaves_hidden, "{into:?}");
    assert!(
        !into
            .lines
            .iter()
            .any(|l| l.starts_with("Family and viewers will see it there")),
        "{:?}",
        into.lines
    );
}

/// AE MUST 3: a file name taken in any capitals is taken, as for folders and moves. With the
/// default answer the copy is numbered; the same content there is "already there"; with
/// "leave" it is left out, naming the file that is there. Nothing gets a name beside another
/// that differs only in capitals.
#[test]
fn a_file_name_taken_in_other_capitals_counts_as_taken() {
    let w = world_with(|p| {
        p.put("Old/photo.jpg", b"new photo");
        p.put("Old/same.jpg", b"same");
        p.put("Keep/Photo.JPG", b"old photo");
        p.put("Keep/SAME.JPG", b"same");
    });
    let before = tree(&w.place);
    let id = w.copy(
        json!({"action": "copy", "things": [rel("Old/photo.jpg"), rel("Old/same.jpg")], "to": rel("Keep")}),
    );
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!w.at("Keep/photo.jpg").exists() && !w.at("Keep/same.jpg").exists());
    assert_eq!(
        std::fs::read(w.at("Keep/photo (2).jpg")).unwrap(),
        b"new photo"
    );
    assert_eq!(std::fs::read(w.at("Keep/Photo.JPG")).unwrap(), b"old photo");
    assert_eq!(
        job["skipped"], 1,
        "same.jpg is there already as SAME.JPG: {job}"
    );
    tree_check(&w.place, &before, &[b"Keep/photo (2).jpg"]);

    let w = world_with(|p| {
        p.put("Old/photo.jpg", b"new photo");
        p.put("Keep/Photo.JPG", b"old photo");
    });
    let before = tree(&w.place);
    let id = w.copy(
        json!({"action": "copy", "things": [rel("Old/photo.jpg")], "to": rel("Keep"),
                           "taken": {"file": "leave"}}),
    );
    let job = w.job(id);
    assert_eq!(job["lists"]["skipped"][0]["result"], "left", "{job}");
    assert_eq!(
        job["lists"]["skipped"][0]["why"],
        "'Photo.JPG' is taken there by another file"
    );
    assert_eq!(tree(&w.place), before);
}

/// AE MUST 3 with "Put inside the existing folder": a file inside whose name is taken there in
/// other capitals follows the file answer (numbered); nothing is replaced.
#[test]
fn inside_an_existing_folder_a_file_name_in_other_capitals_is_taken() {
    let w = world_with(|p| {
        p.put("Old/Trip/a.jpg", b"new a");
        p.put("Keep/trip/A.JPG", b"old a");
    });
    let before = tree(&w.place);
    let id = w.copy(
        json!({"action": "copy", "things": [rel("Old/Trip")], "to": rel("Keep"),
                           "taken": {"folder": "inside"}}),
    );
    assert_eq!(w.job(id)["state"], "done");
    assert!(!w.at("Keep/trip/a.jpg").exists());
    assert_eq!(
        std::fs::read(w.at("Keep/trip/a (2).jpg")).unwrap(),
        b"new a"
    );
    assert_eq!(std::fs::read(w.at("Keep/trip/A.JPG")).unwrap(), b"old a");
    tree_check(&w.place, &before, &[b"Keep/trip/a (2).jpg"]);
}

/// AE MUST 4: the jobs list (polled by the page) and History give a cheap Undo answer for a
/// copy: the line is not undone, the reader is the owner, and each top thing is still there as
/// the very same thing. They never read the job's journal nor walk what the copy made: here,
/// after a copy of 10,000 files, the journal is moved away and a file the copy did not make is
/// put inside, and the list still offers Undo. The full check stays at the press, which refuses
/// and moves nothing.
#[test]
fn the_list_answer_for_undo_of_a_big_copy_reads_no_journal_and_walks_nothing() {
    let w = world_with(|p| {
        for i in 0..10_000u64 {
            p.put(&format!("Old/Big/{:02}/{i:05}.txt", i / 500), &noise(i, 16));
        }
        p.put("Keep/x", b"x");
    });
    let id = w.copy(json!({"action": "copy", "things": [rel("Old/Big")], "to": rel("Keep")}));
    let job = w.job(id);
    assert_eq!(job["state"], "done", "{}", job["message"]);
    assert_eq!(job["canUndo"], true, "{}", job["undoWhy"]);
    let log = w.config.data_dir.join("jobs").join(format!("{id}.log"));
    std::fs::rename(&log, log.with_extension("away")).unwrap();
    w.place.put("Keep/Big/00/not made by the copy.txt", b"new");
    let job = w.job(id);
    assert_eq!(job["canUndo"], true, "{}", job["undoWhy"]);
    assert_eq!(job["undoWhy"], "");
    // The press asks everything, and refuses: nothing moves.
    let seq = job["seq"].as_i64().unwrap();
    assert!(w.undo(seq).is_err());
    assert!(w.at("Keep/Big/00/00000.txt").exists());
    assert!(w.at("Keep/Big/00/not made by the copy.txt").exists());
}

/// 11 A test 37 (T1b-2): the folders a copy makes get their source folders' modified times once
/// everything inside them arrived; a folder it went inside keeps its own.
#[test]
fn copied_folders_keep_their_modified_times() {
    let w = world();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_400_000_000);
    let older = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_300_000_000);
    for (p, t) in [("Photos/Trip 2019/Album", older), ("Photos/Trip 2019", old)] {
        std::fs::File::open(w.place.root().join(p))
            .unwrap()
            .set_modified(t)
            .unwrap();
    }
    let conn = w.place.scan(&w.config);
    let w = World { conn, ..w };
    let id =
        w.copy(json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}));
    assert_eq!(w.job(id)["state"], "done", "{}", w.job(id));
    let mtime = |p: &str| {
        std::fs::metadata(w.place.root().join(p))
            .unwrap()
            .modified()
            .unwrap()
    };
    assert_eq!(mtime("Keep/Trip 2019"), old);
    assert_eq!(mtime("Keep/Trip 2019/Album"), older);
}
