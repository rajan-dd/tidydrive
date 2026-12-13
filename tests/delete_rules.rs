//! The planning rulings on 3b's delete (`Ask::Things`), handover file 12 section W: the 24-hour
//! rule never holds for it; a folder that is or holds a Main folder goes as an only copy and
//! the Plan says so in one line; anything protected or left alone inside a chosen folder
//! refuses the whole Plan, naming the first few; a file with another name goes by file 15 F6
//! (which replaced the W(a) refusal, planning AJ), chosen directly or inside a chosen folder,
//! and a name the scan never saw or made after the Plan is still refused; drives and Safe Bins are refused in plain words;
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
use std::os::unix::fs::MetadataExt;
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

/// File 15 F6 (replaces ruling W(a), planning AJ): a chosen file whose file keeps another name
/// outside this delete and outside the Safe Bin goes to the Safe Bin as an ordinary item, never
/// an only copy, and frees no space; the dialog and History say so; the other name keeps the
/// file (same device, inode and content); Put back gives the name back.
#[test]
fn f6_a_chosen_name_whose_file_keeps_another_name_goes_as_an_ordinary_second_name() {
    let w = world_with(|p| {
        p.put("Keep/link me.txt", &noise(30, 3000));
    });
    w.link("Keep/link me.txt", "Spare/linked.txt");
    // The scan saw both names before the link was made: scan again.
    let config = w.place.config(&safety_extra(""));
    let conn = w.place.scan(&config);
    drop(conn);
    let other = std::fs::metadata(w.at("Spare/linked.txt")).unwrap();
    let plan = w.plan(&["Keep/link me.txt"]).unwrap();
    let names: Vec<&str> = plan
        .body
        .groups
        .iter()
        .flat_map(|g| g.extras.iter())
        .filter(|t| t.role == tidydrive::safe::plan::SECOND_NAME)
        .map(|t| t.path.as_str())
        .collect();
    assert_eq!(names, [hex_of(b"Keep/link me.txt")]);
    assert!(!plan.body.only_copy);
    let said = plan.body.notes.join(" ");
    assert!(
        said.contains("1 second name") && said.contains("frees no space"),
        "{said}"
    );
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(
        (out.moved_items, out.second_names),
        (1, 1),
        "{:?}",
        out.skipped
    );
    assert!(
        out.text.contains("second name") && out.text.contains("freed no space"),
        "{}",
        out.text
    );
    assert!(!w.at("Keep/link me.txt").exists());
    let only: i64 = w
        .conn
        .query_row("SELECT only_copy FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(only, 0, "an ordinary item, not an only copy");
    let now = std::fs::metadata(w.at("Spare/linked.txt")).unwrap();
    assert_eq!((now.dev(), now.ino()), (other.dev(), other.ino()));
    assert_eq!(
        std::fs::read(w.at("Spare/linked.txt")).unwrap(),
        noise(30, 3000)
    );
    w.engine
        .put_back(
            &Who::Owner,
            tidydrive::safe::back::Target::Batch(out.batch.as_deref().unwrap()),
        )
        .unwrap();
    assert_eq!(
        std::fs::metadata(w.at("Keep/link me.txt")).unwrap().ino(),
        other.ino()
    );
}

/// File 15 F6 (replaces ruling W(a), planning AJ): a chosen folder holding a name whose other
/// name stays outside goes whole; the dialog and History count the second name, which frees no
/// space; the other name keeps the file; Put back gives the folder and the name back.
#[test]
fn f6_a_chosen_folder_holding_a_second_name_goes_whole_and_the_other_name_keeps_the_file() {
    let w = world_with(|p| {
        p.put("Keep/link me.txt", &noise(31, 3000));
        p.put("Spare/plain.txt", &noise(32, 3000));
    });
    w.link("Keep/link me.txt", "Spare/linked.txt");
    let config = w.place.config(&safety_extra(""));
    drop(w.place.scan(&config));
    let other = std::fs::metadata(w.at("Keep/link me.txt")).unwrap();
    let plan = w.plan(&["Spare", "Notes"]).unwrap();
    let said = plan.body.notes.join(" ");
    assert!(
        said.contains("1 second name") && said.contains("frees no space"),
        "{said}"
    );
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 2, "{:?}", out.skipped);
    assert!(
        out.text.contains("1 second name") && out.text.contains("freed no space"),
        "{}",
        out.text
    );
    assert!(!w.at("Spare").exists() && !w.at("Notes").exists());
    let only: Vec<i64> = w
        .conn
        .prepare("SELECT only_copy FROM bin_items ORDER BY n")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(only.len(), 2);
    let now = std::fs::metadata(w.at("Keep/link me.txt")).unwrap();
    assert_eq!((now.dev(), now.ino()), (other.dev(), other.ino()));
    assert_eq!(
        std::fs::read(w.at("Keep/link me.txt")).unwrap(),
        noise(31, 3000)
    );
    w.engine
        .put_back(
            &Who::Owner,
            tidydrive::safe::back::Target::Batch(out.batch.as_deref().unwrap()),
        )
        .unwrap();
    assert_eq!(
        std::fs::metadata(w.at("Spare/linked.txt")).unwrap().ino(),
        other.ino()
    );
}

/// F6, a refusal that stays (planning AJ): another name the scan never saw cannot be checked
/// under the lock, so the Plan is refused with today's sentence.
#[test]
fn f6_another_name_the_scan_never_saw_refuses_the_plan() {
    let w = world_with(|p| {
        p.put("Spare/unseen.txt", &noise(35, 3000));
    });
    // Made after the scan, outside the Archive, where no scan looks.
    std::fs::hard_link(
        w.at("Spare/unseen.txt"),
        w.place.dir.path().join("unseen elsewhere.txt"),
    )
    .unwrap();
    let r = w.plan(&["Spare/unseen.txt"]).unwrap_err();
    assert!(
        r.text
            .contains("are two names of the same file, not two copies, so it stays"),
        "{}",
        r.text
    );
    assert!(w.at("Spare/unseen.txt").is_file());
}

/// F6, a refusal that stays (planning AJ): a name that waits in the Safe Bin does not count as
/// outside. With every other name of the file there, a delete of the last name is one file,
/// asked the only-copy rule: it is an only copy, never a second name.
#[test]
fn f6_another_name_in_the_safe_bin_does_not_count_as_outside() {
    let w = world_with(|p| {
        p.put("Keep/bin me.txt", &noise(36, 3000));
    });
    w.link("Keep/bin me.txt", "Spare/last.txt");
    let config = w.place.config(&safety_extra(""));
    drop(w.place.scan(&config));
    let first = w.plan(&["Keep/bin me.txt"]).unwrap();
    w.engine
        .run(&w.conn, &Who::Owner, &first.id, &first.body.button)
        .unwrap();
    assert!(!w.at("Keep/bin me.txt").exists());
    let plan = w.plan(&["Spare/last.txt"]).unwrap();
    assert!(
        plan.body
            .groups
            .iter()
            .flat_map(|g| g.extras.iter())
            .all(|t| t.role != tidydrive::safe::plan::SECOND_NAME),
        "{:?}",
        plan.body.groups
    );
    assert!(
        plan.body.only_copy,
        "its content has no other copy outside the Safe Bin"
    );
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

/// Planning ruling X(2), lifted with the delete job in T1b-1 (it was refused in 3b): a folder
/// ticked with things inside it unticked goes as the whole things around them; what was
/// unticked stays; the Plan lists what goes, and its run moves only that.
#[test]
fn a_partly_ticked_folder_goes_as_the_things_around_what_was_unticked() {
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
    let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
    assert_eq!(
        plan.body.chosen,
        vec![hex_of(b"Notes/one.txt")],
        "only what was left ticked"
    );
    w.engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert!(!w.at("Notes/one.txt").exists());
    assert!(w.at("Notes/two.txt").is_file(), "what was unticked stays");
}

/// X(2) further: a folder deep inside a ticked one, unticked, with a file ticked again inside
/// it: the things around the unticked folder go whole, the file ticked again goes, the rest of
/// the unticked folder stays; our own names (the Safe Bin) are never listed.
#[test]
fn ticks_inside_an_unticked_folder_inside_a_ticked_one() {
    let w = world_with(|p| {
        p.put("Trip/day1/a.jpg", &noise(20, 2000));
        p.put("Trip/day1/b.jpg", &noise(21, 2000));
        p.put("Trip/day2/keep.jpg", &noise(22, 2000));
        p.put("Trip/day2/go.jpg", &noise(23, 2000));
        p.put("Trip/notes.txt", &noise(24, 2000));
    });
    let ask: Ask = serde_json::from_value(json!({
        "kind": "things",
        "pick": {
            "base": {"place": "archive", "id": "d0"},
            "include": [rel("Trip"), rel("Trip/day2/go.jpg")],
            "exclude": [rel("Trip/day2")],
        },
    }))
    .unwrap();
    let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
    let mut chosen: Vec<String> = plan
        .body
        .chosen
        .iter()
        .map(|h| String::from_utf8(hex::decode(h).unwrap()).unwrap())
        .collect();
    chosen.sort();
    assert_eq!(
        chosen,
        ["Trip/day1", "Trip/day2/go.jpg", "Trip/notes.txt"],
        "the whole folder around, the file ticked again, the file beside"
    );
    w.engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert!(!w.at("Trip/day1").exists());
    assert!(!w.at("Trip/day2/go.jpg").exists());
    assert!(!w.at("Trip/notes.txt").exists());
    assert!(w.at("Trip/day2/keep.jpg").is_file());
    // Everything ticked unticked again: refused in words, nothing changes.
    let none: Ask = serde_json::from_value(json!({
        "kind": "things",
        "pick": {
            "base": {"place": "archive", "id": "d0"},
            "include": [rel("Notes")],
            "exclude": [rel("Notes/one.txt"), rel("Notes/two.txt")],
        },
    }))
    .unwrap();
    let r = w
        .engine
        .plan(&w.conn, &Who::Owner, &none, 30)
        .map(|_| ())
        .expect_err("nothing would go")
        .downcast::<Refusal>()
        .unwrap();
    assert!(r.text.contains("nothing would go"), "{}", r.text);
}
