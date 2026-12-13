//! T2b, F6 (handover file 15): delete by the person (`Ask::Things`) of files with more than
//! one name. A name whose file keeps another name outside the Safe Bin and outside this delete
//! goes to the Safe Bin as an ordinary item, never an only copy, and frees no space; when the
//! delete takes every name of a file it is one file, asked the only-copy rule as any file;
//! the dialog says how many are second names; under the lock the other name must still be
//! there and still the same file. Made-up names only (file 13).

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
use std::os::unix::fs::MetadataExt;
use tidydrive::safe::plan::{Ask, PlanAnswer, SECOND_NAME};
use tidydrive::safe::{Engine, Refusal, Who};

const CHANGED: &str = "Something changed since this was asked. Nothing was changed.";

struct World {
    place: Place,
    conn: Connection,
    engine: Engine,
}

/// Keep/k.txt and its second name Spare/k.txt (one file, made-up content no other file has),
/// both seen by the scan, plus what `put` adds.
fn world_with(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    place.put("Keep/k.txt", &noise(70, 3000));
    place.link("Keep/k.txt", "Spare/k.txt");
    place.put("Notes/one.txt", &noise(71, 3000));
    put(&place);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    World {
        place,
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

impl World {
    fn plan(&self, paths: &[&str]) -> PlanAnswer {
        self.engine
            .plan(&self.conn, &Who::Owner, &things(paths), 30)
            .unwrap_or_else(|e| panic!("plan refused: {e:#}"))
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    fn refused_whole(&self, plan: &PlanAnswer) {
        let r = self
            .engine
            .run(&self.conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap_err()
            .downcast::<Refusal>()
            .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"));
        assert_eq!(r.text, CHANGED);
        let items: i64 = self
            .conn
            .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(items, 0, "nothing went to the Safe Bin");
    }
}

fn second_names(plan: &PlanAnswer) -> Vec<String> {
    plan.body
        .groups
        .iter()
        .flat_map(|g| g.extras.iter())
        .filter(|t| t.role == SECOND_NAME)
        .map(|t| String::from_utf8_lossy(&t.path_bytes()).into_owned())
        .collect()
}

/// F6: one name of two goes as an ordinary item, never an only copy; the file keeps its other
/// name with all its content, and nothing is freed.
#[test]
fn f6_one_name_of_two_goes_as_an_ordinary_item() {
    let w = world_with(|_| {});
    let plan = w.plan(&["Spare/k.txt"]);
    assert_eq!(second_names(&plan), ["Spare/k.txt"]);
    assert!(!plan.body.only_copy, "not an only copy");
    assert_eq!(plan.body.retention_days, 30);
    assert_eq!((plan.body.files, plan.body.bytes), (0, 0), "frees no space");
    assert_eq!(plan.body.button, "Move 1 second name to the Safe Bin");
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{:?}", out.skipped);
    assert!(!w.at("Spare/k.txt").exists());
    let kept = std::fs::metadata(w.at("Keep/k.txt")).unwrap();
    assert_eq!(kept.nlink(), 2, "the Safe Bin's name and Keep/k.txt");
    assert_eq!(std::fs::read(w.at("Keep/k.txt")).unwrap(), noise(70, 3000));
    let only: i64 = w
        .conn
        .query_row("SELECT only_copy FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(only, 0, "an ordinary item, kept for its days");
}

/// F6: the dialog says how many are second names and that they free no space.
#[test]
fn f6_the_dialog_says_how_many_are_second_names_and_that_they_free_no_space() {
    let w = world_with(|p| {
        p.put("Keep/m.txt", &noise(72, 3000));
        p.link("Keep/m.txt", "Box/m.txt");
        p.put("Box/plain.txt", &noise(73, 3000));
    });
    let plan = w.plan(&["Spare/k.txt", "Box"]);
    let said = plan.body.notes.join(" ");
    assert!(said.contains("2 second names"), "{said}");
    assert!(said.contains("free no space"), "{said}");
    assert!(plan.body.needs_dialog);
    // The folder counts what it frees: plain.txt only.
    let one = w.plan(&["Spare/k.txt"]);
    let said = one.body.notes.join(" ");
    assert!(said.contains("1 second name"), "{said}");
    assert!(said.contains("frees no space"), "{said}");
}

/// F6: a folder holding a second name whose other name stays outside goes whole; the other name
/// keeps the file.
#[test]
fn f6_a_folder_with_a_second_name_goes_and_the_other_name_keeps_the_file() {
    let w = world_with(|p| {
        p.put("Spare/plain.txt", &noise(74, 3000));
    });
    let plan = w.plan(&["Spare"]);
    assert_eq!(
        plan.body.files, 1,
        "plain.txt; the second name frees nothing"
    );
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{:?}", out.skipped);
    assert!(!w.at("Spare").exists());
    assert_eq!(std::fs::read(w.at("Keep/k.txt")).unwrap(), noise(70, 3000));
}

/// F6: when the delete takes every name of a file, it is one file, asked the only-copy rule as
/// any file: no other copy of its content, so it is an only copy, counted once.
#[test]
fn f6_every_name_taken_is_one_file_under_the_only_copy_rule() {
    let w = world_with(|_| {});
    let plan = w.plan(&["Keep/k.txt", "Spare/k.txt"]);
    assert!(second_names(&plan).is_empty(), "no name keeps the file");
    assert!(plan.body.only_copy, "its content has no other copy");
    assert_eq!(plan.body.files, 1, "two names, one file");
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 2, "{:?}", out.skipped);
    assert!(!w.at("Keep/k.txt").exists() && !w.at("Spare/k.txt").exists());
}

/// F6: every name taken, inside one chosen folder: one file, counted once.
#[test]
fn f6_both_names_inside_a_chosen_folder_are_one_file() {
    let w = world_with(|p| {
        p.put("Box/a.txt", &noise(75, 3000));
        p.link("Box/a.txt", "Box/Sub/b.txt");
    });
    let plan = w.plan(&["Box"]);
    assert_eq!(plan.body.files, 1, "two names, one file");
    assert!(
        plan.body.notes.iter().all(|n| !n.contains("second name")),
        "{:?}",
        plan.body.notes
    );
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{:?}", out.skipped);
}

/// F6: every name taken, and a copy of its content stays elsewhere: one file, an extra whose
/// copy stays, not an only copy.
#[test]
fn f6_every_name_taken_with_a_copy_elsewhere_goes_as_an_extra() {
    let w = world_with(|p| {
        p.put("Photos/c.txt", &noise(76, 3000));
        p.put("Old/c.txt", &noise(76, 3000));
        p.link("Old/c.txt", "Old/c again.txt");
    });
    let plan = w.plan(&["Old/c.txt", "Old/c again.txt"]);
    assert!(!plan.body.only_copy);
    assert_eq!(plan.body.files, 1);
    assert!(
        plan.body
            .groups
            .iter()
            .any(|g| g.group > 0 && g.keepers.iter().any(|k| k.path_bytes() == b"Photos/c.txt")),
        "{:?}",
        plan.body.groups
    );
}

/// F6, under the lock: the other name gone between the Plan and the run refuses the whole run.
#[test]
fn f6_the_other_name_gone_before_the_run_is_refused_under_the_lock() {
    let w = world_with(|_| {});
    let plan = w.plan(&["Spare/k.txt"]);
    std::fs::remove_file(w.at("Keep/k.txt")).unwrap();
    w.refused_whole(&plan);
    assert!(w.at("Spare/k.txt").is_file(), "the last name stays");
}

/// F6, under the lock: the other name now another file (the link count unchanged) refuses the
/// whole run.
#[test]
fn f6_the_other_name_changed_before_the_run_is_refused_under_the_lock() {
    let w = world_with(|_| {});
    let plan = w.plan(&["Spare/k.txt"]);
    // A third name keeps the link count at two; Keep/k.txt becomes another file.
    std::fs::create_dir_all(w.place.dir.path().join("elsewhere")).unwrap();
    std::fs::hard_link(
        w.at("Keep/k.txt"),
        w.place.dir.path().join("elsewhere/k.txt"),
    )
    .unwrap();
    std::fs::remove_file(w.at("Keep/k.txt")).unwrap();
    std::fs::write(w.at("Keep/k.txt"), noise(70, 3000)).unwrap();
    assert_eq!(std::fs::metadata(w.at("Spare/k.txt")).unwrap().nlink(), 2);
    w.refused_whole(&plan);
    assert!(w.at("Spare/k.txt").is_file());
}

/// F6, under the lock: a folder whose second name's other name went away between the Plan and
/// the run is refused whole.
#[test]
fn f6_a_folder_whose_second_name_lost_its_other_name_is_refused_under_the_lock() {
    let w = world_with(|p| {
        p.put("Spare/plain.txt", &noise(77, 3000));
    });
    let plan = w.plan(&["Spare"]);
    std::fs::remove_file(w.at("Keep/k.txt")).unwrap();
    w.refused_whole(&plan);
    assert!(w.at("Spare/k.txt").is_file());
}
