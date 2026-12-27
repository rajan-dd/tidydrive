//! The 3b panel fix round, engine level (reviews/stage-3b; planning, handover 12 section Z):
//! - S1: under the lock every chosen thing is the very thing of the Plan, and each folder is
//!   counted again; a swap, or a folder that grew past a line the Plan did not cross, refuses
//!   the whole run with "Something changed since this was asked. Nothing was changed.";
//! - F1: the Plan counts each chosen folder on the disk, never from the index alone;
//! - M4: more than 10,000 files makes MOVE typed, through the engine;
//! - security 3: family hears "owner only" before the partly-ticked words;
//! - safety 3: recovery writes no second "moved" line for a run that wrote its own.
//!
//! Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::hex_of;
use tidydrive::safe::plan::{Ask, PlanAnswer};
use tidydrive::safe::{Engine, Refusal, Who};

const CHANGED: &str = "Something changed since this was asked. Nothing was changed.";

struct World {
    place: Place,
    config: tidydrive::config::Config,
    conn: Connection,
    engine: Engine,
}

fn world() -> World {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Old/a.jpg", &noise(1, 3000));
    place.put("Old/only.txt", &noise(3, 3000));
    place.put("Notes/one.txt", &noise(4, 3000));
    place.put("Notes/two.txt", &noise(5, 3000));
    place.put("Single/one.txt", &noise(6, 3000));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    World {
        place,
        config,
        conn,
        engine,
    }
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn things(paths: &[&str]) -> Ask {
    serde_json::from_value(
        json!({"kind": "things", "things": paths.iter().map(|p| rel(p)).collect::<Vec<_>>()}),
    )
    .unwrap()
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

impl World {
    fn plan(&self, paths: &[&str]) -> PlanAnswer {
        self.engine
            .plan(&self.conn, &Who::Owner, &things(paths), 30)
            .unwrap_or_else(|e| panic!("plan refused: {e:#}"))
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    /// Three earlier moves, so the "first three moves" part of typed MOVE plays no part.
    fn three_moves_made(&self) {
        for i in 0..3 {
            let name = format!("Spare/{i}.txt");
            self.place.put(&name, &noise(100 + i, 100));
            let p = self.plan(&[name.as_str()]);
            self.engine
                .run(&self.conn, &Who::Owner, &p.id, &p.body.button)
                .unwrap();
        }
    }
    /// The run is refused with the words of section Z, and nothing went to the Safe Bin.
    fn refused_whole(&self, plan: &PlanAnswer) {
        assert_eq!(self.refused_words(plan), CHANGED);
    }
    /// The words of a run that is refused with nothing moved.
    fn refused_words(&self, plan: &PlanAnswer) -> String {
        let before: i64 = self
            .conn
            .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
            .unwrap();
        let r = refusal(
            self.engine
                .run(&self.conn, &Who::Owner, &plan.id, &plan.body.button)
                .unwrap_err(),
        );
        let after: i64 = self
            .conn
            .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, after, "nothing went to the Safe Bin");
        r.text
    }
}

/// Puts `content` at `path` as a new file (a new inode), as a program saving over it does.
fn swap_file(path: &std::path::Path, content: &[u8]) {
    let tmp = path.with_extension("swap");
    std::fs::write(&tmp, content).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

#[test]
fn s1_a_file_swapped_for_a_bigger_one_refuses_the_run() {
    let w = world();
    let plan = w.plan(&["Old/only.txt"]);
    swap_file(&w.at("Old/only.txt"), &noise(9, 2_000_000));
    w.refused_whole(&plan);
    assert_eq!(
        std::fs::metadata(w.at("Old/only.txt")).unwrap().len(),
        2_000_000
    );
}

#[test]
fn s1_a_folder_swapped_for_another_of_the_same_name_refuses_the_run() {
    let w = world();
    let plan = w.plan(&["Notes"]);
    std::fs::rename(w.at("Notes"), w.at("Notes before")).unwrap();
    for i in 0..2 {
        w.place
            .put(&format!("Notes/other {i}.txt"), &noise(50 + i, 100));
    }
    w.refused_whole(&plan);
    assert!(w.at("Notes/other 0.txt").is_file() && w.at("Notes before/one.txt").is_file());
}

#[test]
fn s1_a_small_folder_swapped_for_a_larger_one_never_runs_without_move() {
    let w = world();
    w.three_moves_made();
    let plan = w.plan(&["Single"]);
    assert!(!plan.body.typed, "{}", plan.body.typed_why);
    std::fs::rename(w.at("Single"), w.at("Single before")).unwrap();
    for i in 0..5 {
        w.place.put(&format!("Single/{i}.txt"), &noise(60 + i, 100));
    }
    w.refused_whole(&plan);
    assert!(w.at("Single/4.txt").is_file());
}

#[test]
fn s1_a_folder_that_grew_past_a_line_refuses_the_run() {
    let w = world();
    w.three_moves_made();
    let plan = w.plan(&["Single"]);
    assert!(!plan.body.typed, "{}", plan.body.typed_why);
    // The same folder (same inode) now holds three files: an only copy of more than one file
    // asks for MOVE, which this Plan did not.
    for i in 0..2 {
        w.place
            .put(&format!("Single/new {i}.txt"), &noise(70 + i, 100));
    }
    // The words name the folder and what is new in it (ruling CQ 6).
    let said = w.refused_words(&plan);
    assert!(
        said.starts_with(&format!("{CHANGED} Single stays, as ")),
        "{said}"
    );
    assert!(
        said.contains("new 0.txt") || said.contains("new 1.txt"),
        "{said}"
    );
    assert!(w.at("Single/one.txt").is_file());
}

#[test]
fn f1_a_folder_made_after_the_scan_is_counted_on_the_disk() {
    let w = world();
    w.three_moves_made();
    for i in 0..5 {
        w.place
            .put(&format!("Fresher/{i}.txt"), &noise(80 + i, 100));
    }
    let plan = w.plan(&["Fresher"]);
    assert_eq!(plan.body.files, 5);
    assert_eq!(plan.body.bytes, 500);
    assert_eq!(plan.body.button, "Move 5 files to the Safe Bin");
    assert!(plan.body.typed);
    assert_eq!(
        plan.body.typed_why,
        "It moves an only copy that holds more than one file."
    );
    let shown = &plan.body.groups.last().unwrap().extras[0];
    assert_eq!((shown.files, shown.bytes), (5, 500));
}

#[test]
fn f1_a_scanned_folder_that_gained_files_is_counted_on_the_disk() {
    let w = world();
    for i in 0..3 {
        w.place
            .put(&format!("Notes/late {i}.txt"), &noise(90 + i, 100));
    }
    let plan = w.plan(&["Notes"]);
    assert_eq!(plan.body.files, 5);
    assert_eq!(plan.body.bytes, 6300);
}

#[test]
fn m4_more_than_ten_thousand_files_makes_move_typed() {
    let w = world();
    w.three_moves_made();
    let many = w.at("Many");
    std::fs::create_dir_all(&many).unwrap();
    for i in 0..10_001 {
        std::fs::write(many.join(format!("{i}.txt")), b"").unwrap();
    }
    let plan = w.plan(&["Many"]);
    assert_eq!(plan.body.files, 10_001);
    assert!(plan.body.typed);
    assert_eq!(
        plan.body.typed_why,
        "It moves more than 10,000 files and moves an only copy that holds more than one file."
    );
}

#[test]
fn a_family_delete_of_ticks_never_takes_an_only_copy() {
    let w = world();
    let ask: Ask = serde_json::from_value(json!({
        "kind": "things",
        "pick": {
            "base": {"place": "archive", "id": "d0"},
            "include": [rel("Notes")],
            "exclude": [rel("Notes/one.txt")],
        },
    }))
    .unwrap();
    let r = refusal(
        w.engine
            .plan(&w.conn, &known_family(&w.conn, &["Notes"]), &ask, 30)
            .unwrap_err(),
    );
    assert!(r.not_allowed, "{}", r.text);
    assert!(
        r.text.contains("only Sam can move an only copy"),
        "{}",
        r.text
    );
}

#[test]
fn safety_3_recovery_writes_no_second_moved_line_for_a_run_that_wrote_its_own() {
    let w = world();
    let plan = w.plan(&["Old/only.txt"]);
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    let batch = out.batch.unwrap();
    // The program stopped after the run's History line, before the manifest's "closed" line.
    let manifest = w.at(&format!(".tidydrive-safebin/{batch}/manifest.jsonl"));
    let lines: Vec<String> = std::fs::read_to_string(&manifest)
        .unwrap()
        .lines()
        .filter(|l| !l.contains("\"t\":\"closed\""))
        .map(String::from)
        .collect();
    std::fs::write(&manifest, lines.join("\n") + "\n").unwrap();
    w.engine.recover().unwrap();
    let moved: i64 = w
        .conn
        .query_row(
            "SELECT count(*) FROM history WHERE kind='moved' AND batch=?1",
            [&batch],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(moved, 1, "one delete, one History line");
    drop(w.config);
}
