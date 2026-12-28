//! Delete, the one way chosen things go to the Safe Bin: the Plan request `Ask::Things`
//! (03 section 6, 04 E "delete", 06 test 15). An extra with a checked copy that stays gets the
//! chosen days and its keeper; an only copy is `only_copy`, kept until it is deleted by hand,
//! and the owner's; a file changed today can go, a file open for writing cannot; a mixed choice
//! is one Plan; the typed MOVE rule; Put back returns everything; purge never removes an only
//! copy; rulings S and T; and the route against every role. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::{hex_of, serve_env};
use std::sync::Arc;
use tidydrive::access::Seen;
use tidydrive::safe::back::Target;
use tidydrive::safe::clock::{Clock, FakeClock};
use tidydrive::safe::manifest::NEVER;
use tidydrive::safe::plan::{Ask, PlanAnswer};
use tidydrive::safe::run::RunOutcome;
use tidydrive::safe::{Engine, Refusal, Who};
use tidydrive::web_safe::Access;

const DAY: i64 = 86_400;

struct World {
    place: Place,
    conn: Connection,
    engine: Engine,
    clock: Arc<FakeClock>,
}

fn world_with(hidden: &[&str], put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Old/a.jpg", &noise(1, 3000));
    place.put("Photos/b.jpg", &noise(2, 3000));
    place.put("Old/b.jpg", &noise(2, 3000));
    place.put("Old/only.txt", &noise(3, 3000));
    place.put("Notes/one.txt", &noise(4, 3000));
    place.put("Notes/two.txt", &noise(5, 3000));
    place.put("Single/one.txt", &noise(6, 3000));
    put(&place);
    let mut config = place.config(&safety_extra(""));
    config.root.hidden_prefixes = hidden.iter().map(|h| h.to_string()).collect();
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    // Today: every file here was changed in the last 24 hours.
    clock.set(tidydrive::db::now());
    World {
        place,
        conn,
        engine,
        clock,
    }
}

fn world() -> World {
    world_with(&[], |_| {})
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn things(paths: &[&str]) -> Ask {
    serde_json::from_value(json!({
        "kind": "things",
        "things": paths.iter().map(|p| rel(p)).collect::<Vec<_>>(),
    }))
    .unwrap()
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

/// (path, group, retention_days, only_copy, keeper, state) of every Safe Bin row.
type BinRow = (String, i64, i64, bool, Option<String>, String);

impl World {
    fn plan(&self, paths: &[&str], days: i64) -> Result<PlanAnswer, Refusal> {
        self.engine
            .plan(&self.conn, &Who::Owner, &things(paths), days)
            .map_err(refusal)
    }
    fn run(&self, plan: &PlanAnswer) -> RunOutcome {
        self.engine
            .run(&self.conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap_or_else(|e| panic!("run refused: {e:#}"))
    }
    fn delete(&self, paths: &[&str], days: i64) -> RunOutcome {
        let plan = self
            .plan(paths, days)
            .unwrap_or_else(|r| panic!("plan refused: {}", r.text));
        self.run(&plan)
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    fn bin_rows(&self) -> Vec<BinRow> {
        self.conn
            .prepare(
                "SELECT path,grp,retention_days,only_copy,keeper,state FROM bin_items ORDER BY path",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    String::from_utf8_lossy(&r.get::<_, Vec<u8>>(0)?).into_owned(),
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, Option<Vec<u8>>>(4)?
                        .map(|k| String::from_utf8_lossy(&k).into_owned()),
                    r.get(5)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    fn row(&self, path: &str) -> BinRow {
        self.bin_rows()
            .into_iter()
            .find(|r| r.0 == path)
            .unwrap_or_else(|| panic!("{path} is not in the Safe Bin: {:?}", self.bin_rows()))
    }
    /// Three moves to the Safe Bin by the owner, so the "first three moves" part of the typed
    /// rule is over.
    fn three_moves_made(&self) {
        for i in 0..3 {
            let name = format!("Spare/{i}.txt");
            self.place.put(&name, &noise(100 + i, 100));
            self.delete(&[name.as_str()], 30);
        }
    }
    fn set_main(&self, path: &str) {
        self.conn
            .execute(
                "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','owner',1)",
                [path.as_bytes().to_vec()],
            )
            .unwrap();
    }
}

#[test]
fn an_extra_with_a_checked_keeper_gets_the_chosen_days_and_its_keeper() {
    let w = world();
    let plan = w.plan(&["Old/a.jpg"], 90).unwrap();
    assert_eq!(plan.body.ask, "things");
    assert_eq!(plan.body.groups.len(), 1);
    let g = &plan.body.groups[0];
    assert!(g.group > 0, "an extra of its finding");
    assert_eq!(g.keepers[0].path, hex_of(b"Photos/a.jpg"));
    assert!(!plan.body.only_copy);
    assert_eq!(plan.body.retention_days, 90);
    let out = w.run(&plan);
    assert_eq!(out.moved_items, 1, "{out:?}");
    assert!(!w.at("Old/a.jpg").exists() && w.at("Photos/a.jpg").is_file());
    let (_, group, days, only, keeper, state) = w.row("Old/a.jpg");
    assert_eq!(group, g.group);
    assert_eq!(days, 90);
    assert!(!only);
    assert_eq!(keeper.as_deref(), Some("Photos/a.jpg"));
    assert_eq!(state, "in_bin");
}

#[test]
fn an_only_copy_is_only_copy_kept_until_deleted_by_hand_and_the_owners() {
    let w = world();
    // Not the owner: refused before anything, in words, and nothing moves.
    let r = refusal(
        w.engine
            .plan(
                &w.conn,
                &known_family(&w.conn, &["Old"]),
                &things(&["Old/only.txt"]),
                30,
            )
            .unwrap_err(),
    );
    assert!(r.not_allowed, "{}", r.text);
    assert!(
        r.text.contains("only Sam can move an only copy"),
        "{}",
        r.text
    );
    assert!(w.at("Old/only.txt").is_file());
    // The owner.
    let plan = w.plan(&["Old/only.txt"], 30).unwrap();
    assert!(plan.body.only_copy);
    assert_eq!(plan.body.retention_days, NEVER);
    assert_eq!(plan.body.groups[0].group, 0);
    assert!(plan.body.needs_dialog, "an only copy always asks first");
    let out = w.run(&plan);
    assert_eq!(out.moved_items, 1, "{out:?}");
    let (_, group, days, only, keeper, _) = w.row("Old/only.txt");
    assert_eq!((group, days, only, keeper), (0, NEVER, true, None));
    // And a family member cannot run the owner's Plan either: it answers as one that is not there.
    let plan = w.plan(&["Single/one.txt"], 30).unwrap();
    let r = refusal(
        w.engine
            .run(&w.conn, &family(&["Single"]), &plan.id, &plan.body.button)
            .unwrap_err(),
    );
    assert_eq!(r.text, tidydrive::safe::run::NO_PLAN);
    assert!(w.at("Single/one.txt").is_file());
}

#[test]
fn a_file_changed_today_can_be_binned() {
    let w = world();
    // Changed today, and checked by a scan since: an extra and an only copy.
    let mtime = std::fs::metadata(w.at("Old/b.jpg"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    // Now is an hour after both were last changed (the fixture dates its files).
    let only = std::fs::metadata(w.at("Old/only.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    w.clock.set(mtime.max(only) + 3600);
    assert!(mtime > w.clock.now() - DAY, "the file is from today");
    let out = w.delete(&["Old/b.jpg", "Old/only.txt"], 30);
    assert_eq!(out.moved_items, 2, "{out:?}");
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert!(!w.at("Old/b.jpg").exists() && !w.at("Old/only.txt").exists());
}

#[test]
fn a_file_open_for_writing_cannot_be_binned() {
    let w = world();
    let writer = std::fs::OpenOptions::new()
        .append(true)
        .open(w.at("Old/only.txt"))
        .unwrap();
    let r = w.plan(&["Old/only.txt"], 30).unwrap_err();
    assert!(r.text.contains("open in another program"), "{}", r.text);
    drop(writer);
    // Opened between the Plan and the run: it stays, in words.
    let plan = w.plan(&["Old/only.txt", "Old/a.jpg"], 30).unwrap();
    let writer = std::fs::OpenOptions::new()
        .append(true)
        .open(w.at("Old/only.txt"))
        .unwrap();
    let out = w.run(&plan);
    drop(writer);
    assert_eq!(out.moved_items, 1, "{out:?}");
    assert!(w.at("Old/only.txt").is_file());
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("Old/only.txt") && s.contains("open for writing")),
        "{:?}",
        out.skipped
    );
}

#[test]
fn a_mixed_choice_makes_one_plan_with_both() {
    let w = world();
    let plan = w.plan(&["Old/a.jpg", "Old/only.txt", "Notes"], 90).unwrap();
    let groups: Vec<i64> = plan.body.groups.iter().map(|g| g.group).collect();
    assert!(
        groups.iter().any(|g| *g > 0) && groups.contains(&0),
        "{groups:?}"
    );
    assert!(!plan.body.only_copy, "not all of it is an only copy");
    assert_eq!(plan.body.retention_days, 90);
    assert_eq!(plan.body.files, 4);
    assert_eq!(plan.body.button, "Move 4 files to the Safe Bin");
    let out = w.run(&plan);
    assert_eq!(out.moved_items, 3, "{out:?}");
    let batches: i64 = w
        .conn
        .query_row("SELECT count(DISTINCT batch) FROM bin_items", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(batches, 1, "one Plan, one Safe Bin batch");
    assert_eq!(w.row("Old/a.jpg").2, 90);
    assert_eq!(w.row("Old/only.txt").2, NEVER);
    assert!(
        w.row("Notes").3,
        "the folder without copies is an only copy"
    );
    assert_eq!(w.row("Notes").2, NEVER);
}

#[test]
fn move_is_typed_for_the_first_three_moves_over_ten_thousand_files_shared_and_a_big_only_copy() {
    let w = world();
    // The first three moves.
    let plan = w.plan(&["Old/a.jpg"], 30).unwrap();
    assert!(plan.body.typed);
    assert_eq!(plan.body.typed_why, "It is one of your first three moves.");
    w.three_moves_made();
    let plan = w.plan(&["Old/a.jpg"], 30).unwrap();
    assert!(!plan.body.typed, "{}", plan.body.typed_why);
    assert!(
        !plan.body.needs_dialog,
        "one extra copy, the usual days: no dialog"
    );
    // An only copy of one file: the dialog, without MOVE.
    let plan = w.plan(&["Single"], 30).unwrap();
    assert!(plan.body.needs_dialog && !plan.body.typed);
    // An only copy that holds more than one file.
    let plan = w.plan(&["Notes"], 30).unwrap();
    assert!(plan.body.typed);
    assert_eq!(
        plan.body.typed_why,
        "It moves an only copy that holds more than one file."
    );
    // In a shared folder.
    tidydrive::db::set_setting(&w.conn, "shared_folders", "[\"Photos\"]").unwrap();
    let plan = w.plan(&["Photos/b.jpg"], 30).unwrap();
    assert!(plan.body.typed);
    assert_eq!(plan.body.typed_why, "It changes a shared folder.");
    // Over 10,000 files: the same sentence as every Safe Bin Plan (the count is the Plan's).
    assert_eq!(
        tidydrive::safe::ops::things::things_typed_why(false, true, false, false),
        "It moves more than 10,000 files."
    );
}

#[test]
fn put_back_returns_everything_of_a_delete() {
    let w = world_with(&[], |p| {
        p.put("Backup/a.jpg", &noise(1, 3000));
        p.put("Backup/Day/b.jpg", &noise(2, 3000));
        p.put("Backup/empty.txt", b"");
    });
    w.set_main("Photos");
    let before = tree(&w.place);
    let plan = w
        .plan(&["Backup", "Old/a.jpg", "Old/only.txt", "Notes"], 30)
        .unwrap();
    // The whole copy goes file by file with its copies in the Main folder, then the folder.
    let backup: Vec<_> = plan
        .body
        .groups
        .iter()
        .filter(|g| g.group > 0)
        .flat_map(|g| {
            g.extras
                .iter()
                .map(move |t| (t.path.clone(), g.keepers[0].path.clone()))
        })
        .collect();
    assert!(
        backup.contains(&(hex_of(b"Backup/a.jpg"), hex_of(b"Photos/a.jpg"))),
        "{backup:?}"
    );
    assert!(
        backup.contains(&(hex_of(b"Backup/Day/b.jpg"), hex_of(b"Photos/b.jpg"))),
        "{backup:?}"
    );
    let out = w.run(&plan);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    for gone in ["Backup", "Old/a.jpg", "Old/only.txt", "Notes"] {
        assert!(!w.at(gone).exists(), "{gone}");
    }
    assert_eq!(w.row("Backup/a.jpg").4.as_deref(), Some("Photos/a.jpg"));
    assert_eq!(w.row("Backup/a.jpg").2, 30);
    assert!(w.row("Backup").3, "the folder that held nothing more");
    let batch = out.batch.clone().unwrap();
    w.engine
        .put_back(&Who::Owner, Target::Batch(&batch))
        .unwrap();
    tree_check(&w.place, &before, &[]);
    assert!(
        w.bin_rows().iter().all(|r| r.5 == "put_back"),
        "{:?}",
        w.bin_rows()
    );
}

#[test]
fn a_whole_copy_folder_stays_when_a_file_in_it_could_not_go() {
    let w = world_with(&[], |p| {
        p.put("Backup/a.jpg", &noise(1, 3000));
        p.put("Backup/b.jpg", &noise(2, 3000));
    });
    w.set_main("Photos");
    let plan = w.plan(&["Backup"], 30).unwrap();
    // The copy that stays changes before the run: that file stays, so the folder does too.
    std::fs::write(w.at("Photos/b.jpg"), noise(9, 3000)).unwrap();
    let out = w.run(&plan);
    assert_eq!(out.moved_items, 1, "{out:?}");
    assert!(w.at("Backup/b.jpg").is_file());
    assert!(
        out.skipped
            .iter()
            .any(|s| s.starts_with("Backup stays") && s.contains("something in it stayed")),
        "{:?}",
        out.skipped
    );
}

#[test]
fn purge_never_removes_an_only_copy() {
    let w = world();
    let out = w.delete(&["Old/a.jpg", "Old/only.txt"], 30);
    assert_eq!(out.moved_items, 2);
    // Past the 30 days: announced, then removed half a day later; the only copy stays.
    w.clock.set(w.clock.now() + 31 * DAY);
    w.engine.purge_due().unwrap();
    w.clock.set(w.clock.now() + DAY);
    w.engine.purge_due().unwrap();
    w.clock.set(w.clock.now() + 3650 * DAY);
    w.engine.purge_due().unwrap();
    w.engine.purge_due().unwrap();
    assert_eq!(w.row("Old/a.jpg").5, "purged");
    assert_eq!(w.row("Old/only.txt").5, "in_bin");
}

#[test]
fn hidden_peoples_and_shared_folders_follow_the_rules_of_s_and_t() {
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Owner/Private/p.jpg", &noise(7, 3000));
        p.put("Kids/Asha/k.jpg", &noise(8, 3000));
        p.put("Shared/s.jpg", &noise(10, 3000));
    });
    w.conn
        .execute(
            "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x','[\"Kids/Asha\"]','family',1)",
            [],
        )
        .unwrap();
    tidydrive::db::set_setting(&w.conn, "shared_folders", "[\"Shared\"]").unwrap();
    // S(i): a folder that is or holds a hidden prefix.
    for held in ["Owner", "Owner/Private"] {
        let r = w.plan(&[held], 30).unwrap_err();
        assert!(
            r.text.contains("hidden folders setting first"),
            "{held}: {}",
            r.text
        );
    }
    // T: a person's own folder, a shared folder, and what holds them.
    for held in ["Kids", "Kids/Asha", "Shared"] {
        let r = w.plan(&[held], 30).unwrap_err();
        assert!(r.text.contains("in People first"), "{held}: {}", r.text);
        assert!(
            r.text.ends_with("go to the Safe Bin."),
            "{held}: {}",
            r.text
        );
    }
    assert!(
        w.at("Owner/Private").is_dir() && w.at("Kids/Asha").is_dir() && w.at("Shared").is_dir()
    );
    // What is inside them may go; from a hidden folder it stays hidden in the Safe Bin.
    w.delete(&["Owner/Private/p.jpg", "Kids/Asha/k.jpg"], 30);
    let viewer = Seen::of(&w.conn, Who::Owner, Access::Viewer { everything: true }).unwrap();
    assert!(!viewer.sees_binned(b"Owner/Private/p.jpg"));
    assert!(viewer.sees_binned(b"Kids/Asha/k.jpg"));
}

#[test]
fn a_folder_that_holds_something_protected_does_not_go() {
    let w = world();
    w.conn
        .execute(
            "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','copy',?1,'owner',1)",
            [b"Notes/two.txt".to_vec()],
        )
        .unwrap();
    let r = w.plan(&["Notes"], 30).unwrap_err();
    assert!(r.text.contains("protected"), "{}", r.text);
    assert!(w.at("Notes/two.txt").is_file());
}

#[test]
fn a_delete_waits_for_a_copy_running_into_the_folder() {
    let w = world();
    w.conn
        .execute(
            "INSERT INTO drive_copies(scan,drive,part,label,path,who,state,target,created,files,bytes)
             VALUES(0,'7e57d71e_fde44e5888ba','sdb1','Cam','/nowhere','Sam','running',?1,1,0,0)",
            [b"Notes/From Cam".to_vec()],
        )
        .unwrap();
    let r = w.plan(&["Notes"], 30).unwrap_err();
    assert!(r.text.contains("Wait for Copy to Archive"), "{}", r.text);
}

/// PAGES-3: the page is sent the first 100 things of a Plan. What has no other copy is among
/// them, however many copies go with it.
#[test]
fn an_only_copy_is_listed_first_among_many_copies() {
    let place = Place::new();
    for i in 0..120 {
        for at in ["Extra", "Keep"] {
            place.put(&format!("{at}/{i:03}.jpg"), &noise(100 + i, 100));
        }
    }
    place.put("Letters/will.txt", &noise(1, 100));
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let mut things: Vec<Value> = (0..120)
        .map(|i| rel(&format!("Extra/{i:03}.jpg")))
        .collect();
    things.push(rel("Letters/will.txt"));
    let ask = json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string();
    let plan = server.post("/api/cleanup/plan", &owner, &ask).json();
    assert_eq!(plan["itemsCount"], 121);
    assert_eq!(plan["items"].as_array().unwrap().len(), 100);
    assert_eq!(plan["items"][0]["path"], "Letters/will.txt");
    assert_eq!(plan["items"][1]["path"], "Extra/000.jpg");
}

/// The route against every role, as the 3a file actions' table: the delete is the owner's.
#[test]
fn the_delete_route_is_the_owners_against_every_role() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 100));
    place.put("Kids/Asha/only.txt", &noise(2, 100));
    place.put("Keep/a.jpg", &noise(1, 100));
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    let ask = json!({"ask": {"kind": "things", "things": [rel("Kids/Asha/a.jpg"), rel("Kids/Asha/only.txt")]}, "days": 30}).to_string();
    for (who, cookie) in [
        ("family", &family),
        ("viewer of everything", &viewer_all),
        ("viewer of some", &viewer_some),
    ] {
        let got = server.post("/api/cleanup/plan", cookie, &ask);
        assert_eq!(
            got.code,
            403,
            "{who}: {}",
            String::from_utf8_lossy(&got.body)
        );
    }
    assert!(place.root().join("Kids/Asha/a.jpg").is_file());
    assert!(place.root().join("Kids/Asha/only.txt").is_file());
    // Planning ruling X(2), lifted in T1b-1: ticks on part of a folder make a Plan of the
    // things around what was unticked (here: only.txt), nothing changes at the Plan.
    let partly = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "pick": {
            "base": {"place": "archive", "id": "d0"},
            "include": [rel("Kids/Asha")],
            "exclude": [rel("Kids/Asha/a.jpg")],
        }}, "days": 30})
        .to_string(),
    );
    assert_eq!(
        partly.code,
        200,
        "{}",
        String::from_utf8_lossy(&partly.body)
    );
    let partly = partly.json();
    assert_eq!(partly["itemsCount"], 1, "{partly}");
    assert_eq!(partly["items"][0]["path"], "Kids/Asha/only.txt", "{partly}");
    assert!(place.root().join("Kids/Asha/a.jpg").is_file());
    // The owner: one Plan, MOVE typed (a first move, and an only copy), then the run.
    let plan = server.post("/api/cleanup/plan", &owner, &ask);
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["ask"], "things");
    assert_eq!(plan["typed"], true);
    assert_eq!(plan["onlyCopies"]["files"], 1);
    // Nobody else runs it; to a family member it answers as one that is not there (T10).
    for (cookie, code) in [(&family, 409), (&viewer_all, 403), (&viewer_some, 403)] {
        let got = server.post(
            "/api/cleanup/run",
            cookie,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(got.code, code, "{}", String::from_utf8_lossy(&got.body));
    }
    let untyped = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(untyped.code, 409);
    let ran = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(ran.json()["moved_items"], 2);
    assert!(!place.root().join("Kids/Asha/a.jpg").exists());
}

/// Planning, file 12 AD: the sentence about only copies in a clean-up's History line (one
/// function, `run::only_copies_words`, also for an Undo of a copy). Case 1: only extras, no
/// sentence about only copies or empty folders.
#[test]
fn only_extras_say_kept_and_nothing_about_only_copies() {
    let w = world();
    let out = w.delete(&["Old/a.jpg", "Old/b.jpg"], 30);
    assert!(
        out.text.ends_with("to the Safe Bin, kept for 30 days."),
        "{}",
        out.text
    );
    assert!(!out.text.contains("only cop") && !out.text.contains("empty folder"));
}

/// Case 2: extras plus the folder a whole copy leaves empty. The line says the empty folder
/// stays, never that only copies went; two such folders take the plural.
#[test]
fn extras_and_an_emptied_whole_copy_folder_say_the_empty_folder_stays() {
    let two = |p: &Place| {
        for top in ["Backup 2019", "Backup 2020"] {
            p.put(&format!("{top}/a.jpg"), &noise(1, 3000));
            p.put(&format!("{top}/b.jpg"), &noise(2, 3000));
        }
    };
    // One folder.
    let w = world_with(&[], two);
    w.set_main("Photos");
    let out = w.delete(&["Backup 2019"], 30);
    assert!(
        out.text.ends_with(
            "kept for 30 days. The empty folder stays in the Safe Bin until it is deleted by hand."
        ),
        "{}",
        out.text
    );
    assert!(!w.row("Backup 2019/a.jpg").3 && w.row("Backup 2019").3);
    // Two folders.
    let w = world_with(&[], two);
    w.set_main("Photos");
    let out = w.delete(&["Backup 2019", "Backup 2020"], 30);
    assert!(
        out.text.ends_with(
            "kept for 30 days. The empty folders stay in the Safe Bin until they are deleted by hand."
        ),
        "{}",
        out.text
    );
    assert!(!out.text.contains("only cop"), "{}", out.text);
}

/// Case 3: extras plus a real only copy (a file with no other copy): the sentence about the
/// only copies stays.
#[test]
fn extras_and_a_real_only_copy_say_the_only_copies_stay() {
    let w = world();
    let out = w.delete(&["Old/a.jpg", "Old/only.txt"], 30);
    assert!(
        out.text.ends_with(
            "kept for 30 days. The only copies among them stay until they are deleted by hand."
        ),
        "{}",
        out.text
    );
    assert!(w.row("Old/only.txt").3 && !w.row("Old/a.jpg").3);
}
