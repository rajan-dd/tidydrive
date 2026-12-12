//! The planning rulings on 3b's delete (`Ask::Things`), handover file 12 section W: the 24-hour
//! rule never holds for it; a folder that is or holds a Main folder goes as an only copy and
//! the Plan says so in one line; anything protected or left alone inside a chosen folder
//! refuses the whole Plan, naming the first few; hard links are refused as in 03 section 4.11,
//! chosen directly or inside a chosen folder; drives and Safe Bins are refused in plain words;
//! a big delete says it can take a while. Made-up names only (file 13).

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
use std::sync::Arc;
use tidydrive::safe::clock::{Clock, FakeClock};
use tidydrive::safe::plan::{Ask, PlanAnswer};
use tidydrive::safe::{Engine, Refusal, Who};

const DAY: i64 = 86_400;

struct World {
    place: Place,
    conn: Connection,
    engine: Engine,
    clock: Arc<FakeClock>,
}

fn world_with(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Old/a.jpg", &noise(1, 3000));
    place.put("Notes/one.txt", &noise(4, 3000));
    place.put("Notes/two.txt", &noise(5, 3000));
    put(&place);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    World {
        place,
        conn,
        engine,
        clock,
    }
}

fn things(list: Vec<Value>) -> Ask {
    serde_json::from_value(json!({"kind": "things", "things": list})).unwrap()
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

impl World {
    fn plan(&self, paths: &[&str]) -> Result<PlanAnswer, Refusal> {
        self.engine
            .plan(
                &self.conn,
                &Who::Owner,
                &things(paths.iter().map(|p| rel(p)).collect()),
                30,
            )
            .map_err(|e| {
                e.downcast::<Refusal>()
                    .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
            })
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    fn link(&self, from: &str, to: &str) {
        std::fs::create_dir_all(self.at(to).parent().unwrap()).unwrap();
        std::fs::hard_link(self.at(from), self.at(to)).unwrap();
    }
    fn protect(&self, path: &str, key: &str) {
        self.conn
            .execute(
                "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES(?1,'copy',?2,'owner',1)",
                rusqlite::params![key, path.as_bytes().to_vec()],
            )
            .unwrap();
    }
}

#[test]
fn the_24_hour_rule_never_holds_for_a_delete() {
    // A file changed an hour ago: a clean-up by rules leaves it, a delete takes it.
    let w = world_with(|_| {});
    let mtime = std::fs::metadata(w.at("Old/a.jpg"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    w.clock.set(mtime + 3600);
    let plan = w.plan(&["Old/a.jpg"]).unwrap();
    assert!(mtime > w.clock.now() - DAY);
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{out:?}");
    assert!(!w.at("Old/a.jpg").exists());
}

#[test]
fn a_folder_that_is_or_holds_a_main_folder_goes_as_an_only_copy_and_the_plan_says_so() {
    let w = world_with(|p| {
        p.put("Family/Main/x.jpg", &noise(7, 3000));
    });
    w.conn
        .execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','owner',1)",
            [b"Family/Main".to_vec()],
        )
        .unwrap();
    for chosen in ["Family/Main", "Family"] {
        let plan = w.plan(&[chosen]).unwrap();
        assert!(plan.body.only_copy, "{chosen}");
        let lines: Vec<&String> = plan
            .body
            .notes
            .iter()
            .filter(|l| l.contains("Main folder"))
            .collect();
        assert_eq!(lines.len(), 1, "{chosen}: {:?}", plan.body.notes);
        assert!(
            lines[0].contains("only copy") && lines[0].contains("until you delete it"),
            "{}",
            lines[0]
        );
    }
}

#[test]
fn anything_protected_inside_a_chosen_folder_refuses_the_whole_plan_naming_the_first_few() {
    let w = world_with(|p| {
        for i in 0..5 {
            p.put(&format!("Box/{i}.txt"), &noise(20 + i, 100));
        }
    });
    for i in 0..5 {
        w.protect(&format!("Box/{i}.txt"), &format!("k{i}"));
    }
    let r = w.plan(&["Box", "Notes"]).unwrap_err();
    for i in 0..3 {
        assert!(r.text.contains(&format!("Box > {i}.txt")), "{}", r.text);
    }
    assert!(r.text.contains("and 2 more"), "{}", r.text);
    assert!(w.at("Box/4.txt").is_file() && w.at("Notes/one.txt").is_file());
}

#[test]
fn a_hard_linked_file_chosen_directly_is_refused_with_todays_sentence() {
    let w = world_with(|p| {
        p.put("Keep/link me.txt", &noise(30, 3000));
    });
    w.link("Keep/link me.txt", "Spare/linked.txt");
    // The scan saw both names before the link was made: scan again.
    let config = w.place.config(&safety_extra(""));
    let conn = w.place.scan(&config);
    drop(conn);
    let r = w.plan(&["Keep/link me.txt"]).unwrap_err();
    assert!(
        r.text
            .contains("are two names of the same file, not two copies, so it stays"),
        "{}",
        r.text
    );
    assert!(r.text.contains("Keep/link me.txt"), "{}", r.text);
    assert!(w.at("Keep/link me.txt").is_file() && w.at("Spare/linked.txt").is_file());
}

#[test]
fn a_hard_linked_file_inside_a_chosen_folder_refuses_the_whole_plan_and_names_it() {
    let w = world_with(|p| {
        p.put("Keep/link me.txt", &noise(31, 3000));
        p.put("Spare/plain.txt", &noise(32, 3000));
    });
    w.link("Keep/link me.txt", "Spare/linked.txt");
    let config = w.place.config(&safety_extra(""));
    drop(w.place.scan(&config));
    let r = w.plan(&["Spare", "Notes"]).unwrap_err();
    assert!(
        r.text
            .contains("are two names of the same file, not two copies, so it stays"),
        "{}",
        r.text
    );
    assert!(r.text.contains("Spare/linked.txt"), "{}", r.text);
    assert!(w.at("Spare/plain.txt").is_file() && w.at("Notes/one.txt").is_file());
}

#[test]
fn drives_and_safe_bins_are_refused_in_plain_words() {
    let w = world_with(|_| {});
    for wire in [
        json!({"place": "drive:7e57d71e", "rel": hex_of(b"Cam/0.jpg")}),
        json!({"place": "bin:7e57d71e", "batch": "x", "n": 0}),
    ] {
        let r = w
            .engine
            .plan(&w.conn, &Who::Owner, &things(vec![wire.clone()]), 30)
            .unwrap_err()
            .downcast::<Refusal>()
            .unwrap();
        assert!(r.text.contains("on a drive"), "{wire}: {}", r.text);
    }
    let r = w
        .engine
        .plan(
            &w.conn,
            &Who::Owner,
            &things(vec![json!({"place": "bin", "batch": "x", "n": 0})]),
            30,
        )
        .unwrap_err()
        .downcast::<Refusal>()
        .unwrap();
    assert!(r.text.contains("Delete now"), "{}", r.text);
}

#[test]
fn a_big_delete_says_it_can_take_a_while() {
    let w = world_with(|p| {
        for i in 0..201 {
            p.put(&format!("Many/{i}.txt"), &noise(1000 + i, 10));
        }
    });
    let plan = w.plan(&["Many"]).unwrap();
    assert!(
        plan.body
            .notes
            .iter()
            .any(|l| l.contains("can take a while")),
        "{:?}",
        plan.body.notes
    );
    let small = w.plan(&["Notes"]).unwrap();
    assert!(
        !small
            .body
            .notes
            .iter()
            .any(|l| l.contains("can take a while")),
        "{:?}",
        small.body.notes
    );
}

/// Planning ruling X(1): a second name made after the Plan is found again under the lock at the
/// run, on the disk, before the first move: the whole run is refused with the hard-link
/// sentence, nothing moves and no Safe Bin batch is made.
fn refused_at_the_run(w: &World, plan: &PlanAnswer, gone_too: &[&str]) {
    let r = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap_err()
        .downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"));
    assert!(
        r.text
            .contains("are two names of the same file, not two copies, so it stays"),
        "{}",
        r.text
    );
    assert!(r.text.starts_with("Nothing was moved"), "{}", r.text);
    for p in gone_too {
        assert!(w.at(p).exists(), "{p} was moved");
    }
    let bin = w.at(".tidydrive-safebin");
    let batches = std::fs::read_dir(&bin)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .count()
        })
        .unwrap_or(0);
    assert_eq!(batches, 0, "no Safe Bin batch is made");
    let items: i64 = w
        .conn
        .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(items, 0);
    let state: String = w
        .conn
        .query_row(
            "SELECT state FROM cleanup_plans WHERE id=?1",
            [&plan.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "open", "a refusal at the run leaves the Plan unused");
}

#[test]
fn a_hard_link_made_after_the_plan_to_a_chosen_file_refuses_the_run() {
    let w = world_with(|p| {
        p.put("Spare/plain.txt", &noise(33, 3000));
    });
    let plan = w.plan(&["Spare/plain.txt", "Notes/one.txt"]).unwrap();
    w.link("Spare/plain.txt", "Elsewhere/second name.txt");
    refused_at_the_run(&w, &plan, &["Spare/plain.txt", "Notes/one.txt"]);
}

#[test]
fn a_hard_link_made_after_the_plan_inside_a_chosen_folder_refuses_the_run() {
    let w = world_with(|p| {
        p.put("Spare/Deep/plain.txt", &noise(34, 3000));
    });
    let plan = w.plan(&["Spare", "Notes/one.txt"]).unwrap();
    w.link("Spare/Deep/plain.txt", "Elsewhere/second name.txt");
    refused_at_the_run(&w, &plan, &["Spare/Deep/plain.txt", "Notes/one.txt"]);
}

/// Planning ruling X(2): ticks on part of a folder stay refused for a delete in 3b.
#[test]
fn a_partly_ticked_folder_is_refused_for_a_delete() {
    let w = world_with(|_| {});
    let root = tidydrive::scan::root_id(&w.conn, &w.place.config(&safety_extra(""))).unwrap();
    let dir = tidydrive::db::dir_at(&w.conn, root, b"Notes")
        .unwrap()
        .unwrap();
    let file: i64 = w
        .conn
        .query_row(
            "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
            rusqlite::params![dir, b"two.txt".to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    let ask: Ask = serde_json::from_value(json!({
        "kind": "things",
        "pick": {
            "base": {"place": "archive", "id": "d0"},
            "include": [{"place": "archive", "id": format!("d{dir}")}],
            "exclude": [{"place": "archive", "id": format!("f{file}")}],
        },
    }))
    .unwrap();
    let r = w
        .engine
        .plan(&w.conn, &Who::Owner, &ask, 30)
        .unwrap_err()
        .downcast::<Refusal>()
        .unwrap();
    assert_eq!(
        r.text,
        "Tick whole folders and try again: a delete takes whole files and folders. Nothing was changed."
    );
    assert!(w.at("Notes/one.txt").is_file() && w.at("Notes/two.txt").is_file());
}
