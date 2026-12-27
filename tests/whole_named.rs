//! "Whole copy, by second names" (backlog 17, item 1b): a folder whose every file is in a Main
//! folder too, some only as another name of the same file. All on made-up files.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use fix::*;
use running::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt;
use tidydrive::config::Config;
use tidydrive::rollup::{Mark, Rollup, Scope};
use tidydrive::safe::plan::{Ask, PlanAnswer, SECOND_NAME};
use tidydrive::safe::{Refusal, Who};

fn setup() -> (Place, Config) {
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    (place, config)
}

fn root_of(conn: &Connection, config: &Config) -> i64 {
    tidydrive::scan::root_id(conn, config).unwrap()
}

fn dir_of(conn: &Connection, config: &Config, path: &str) -> i64 {
    tidydrive::db::dir_at(conn, root_of(conn, config), path.as_bytes())
        .unwrap()
        .unwrap_or_else(|| panic!("{path} is not in the index"))
}

fn count(conn: &Connection, config: &Config, mains: &[&str]) -> Rollup {
    let mains: Vec<Vec<u8>> = mains.iter().map(|m| m.as_bytes().to_vec()).collect();
    tidydrive::rollup::count(conn, root_of(conn, config), &mains, &Scope(None)).unwrap()
}

fn make_main(conn: &Connection, config: &Config, path: &str) {
    tidydrive::homes::set(
        conn,
        config,
        root_of(conn, config),
        path.as_bytes(),
        tidydrive::homes::Wish {
            label: tidydrive::keeper::Label::Home,
            instead: true,
            preview: false,
        },
        "test",
    )
    .unwrap();
}

fn ino(place: &Place, path: &str) -> u64 {
    std::fs::metadata(place.root().join(path)).unwrap().ino()
}

/// Photos with three files. "Backup 2020" holds two of them as second names (`b.jpg` one folder
/// down) and a real copy of the third.
fn plant(place: &Place) {
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/b.jpg", &noise(2, 4000));
    place.put("Photos/c.jpg", &noise(3, 5000));
    place.put("Photos/0.jpg", &noise(4, 6000));
    place.link("Photos/a.jpg", "Backup 2020/a.jpg");
    place.link("Photos/b.jpg", "Backup 2020/Trip 2019/b.jpg");
    place.put("Backup 2020/c.jpg", &noise(3, 5000));
}

fn folder_plan(
    engine: &tidydrive::safe::Engine,
    conn: &Connection,
    config: &Config,
    path: &str,
) -> anyhow::Result<PlanAnswer> {
    let dir = dir_of(conn, config, path);
    engine.plan(conn, &Who::Owner, &Ask::Folder { dir }, 30)
}

// ---------------------------------------------------------------- the mark

#[test]
fn a_folder_of_second_names_of_main_files_is_a_whole_copy_by_second_names() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/0.jpg", &noise(2, 3100));
    place.link("Photos/a.jpg", "Backup 2020/Trip 2019/a.jpg");
    let conn = place.scan(&config);
    let roll = count(&conn, &config, &["Photos"]);
    let (top, trip) = (
        dir_of(&conn, &config, "Backup 2020"),
        dir_of(&conn, &config, "Backup 2020/Trip 2019"),
    );
    let j = roll.json(top);
    assert_eq!(j["mark"], "whole_named", "{j}");
    assert_eq!(j["wholeOf"], "Photos", "{j}");
    assert_eq!(j["mainsCount"], 1, "{j}");
    assert_eq!((&j["namedMain"], &j["inMain"]), (&json!(1), &json!(0)));
    // No real copy: the files are still said to be only here, and "whole copy" stays strict.
    assert_eq!(j["only"], 1, "{j}");
    assert_eq!(roll.mark(trip), Mark::WholeNamed);
    assert_eq!(roll.top_of_copy(trip, true), Some(top));
    assert_eq!(roll.json(trip)["partOfCopy"], true);
    // The Main folder never gets it, whatever its names.
    assert_eq!(roll.mark(dir_of(&conn, &config, "Photos")), Mark::Main);
}

#[test]
fn names_and_copies_together_are_a_whole_copy_by_second_names() {
    let (place, config) = setup();
    plant(&place);
    let conn = place.scan(&config);
    let roll = count(&conn, &config, &["Photos"]);
    let j = roll.json(dir_of(&conn, &config, "Backup 2020"));
    assert_eq!(j["mark"], "whole_named", "{j}");
    assert_eq!((&j["namedMain"], &j["inMain"]), (&json!(2), &json!(1)));
    assert_eq!(j["namedMainBytes"], 7000, "{j}");
    assert_eq!(j["inMainBytes"], 5000, "{j}");
}

#[test]
fn one_file_only_here_or_not_checked_takes_the_mark_away() {
    let (place, config) = setup();
    plant(&place);
    let conn = place.scan(&config);
    let dir = dir_of(&conn, &config, "Backup 2020");
    conn.execute(
        "UPDATE files SET status='changed' WHERE dir_id=?1 AND name=CAST('c.jpg' AS BLOB)",
        [dir],
    )
    .unwrap();
    assert!(!count(&conn, &config, &["Photos"]).mark(dir).is_copy());
    drop(conn);

    let (place, config) = setup();
    plant(&place);
    place.put("Backup 2020/x.jpg", &noise(9, 700));
    let conn = place.scan(&config);
    let dir = dir_of(&conn, &config, "Backup 2020");
    assert_eq!(count(&conn, &config, &["Photos"]).mark(dir), Mark::Partly);
}

#[test]
fn a_folder_of_real_copies_stays_a_whole_copy_and_a_folder_with_a_main_folder_gets_no_mark() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/0.jpg", &noise(2, 3100));
    place.put("Old/a.jpg", &noise(1, 3000));
    place.link("Photos/a.jpg", "Work/Photos/a.jpg");
    place.link("Photos/a.jpg", "Work/a.jpg");
    let conn = place.scan(&config);
    let roll = count(&conn, &config, &["Photos", "Work/Photos"]);
    assert_eq!(roll.mark(dir_of(&conn, &config, "Old")), Mark::Whole);
    assert_eq!(roll.mark(dir_of(&conn, &config, "Work")), Mark::HoldsMain);
    assert_eq!(roll.mark(dir_of(&conn, &config, "Work/Photos")), Mark::Main);
}

#[test]
fn a_name_whose_other_name_waits_in_the_safe_bin_does_not_count() {
    let (place, config) = setup();
    plant(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let plan = engine
        .plan(
            &conn,
            &Who::Owner,
            &Ask::Things {
                things: vec![tidydrive::safe::ops::plan::RefWire {
                    place: "archive".into(),
                    id: None,
                    rel: Some(hex::encode("Photos/a.jpg")),
                    batch: None,
                    n: None,
                }],
                pick: None,
                listed: Default::default(),
            },
            30,
        )
        .unwrap();
    engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    let roll = count(&conn, &config, &["Photos"]);
    let backup = dir_of(&conn, &config, "Backup 2020");
    assert!(!roll.mark(backup).is_copy(), "{}", roll.json(backup));
}

// ---------------------------------------------------------------- the whole-folder Plan

#[test]
fn the_folder_plan_takes_names_and_copies_and_frees_only_the_copies() {
    let (place, config) = setup();
    plant(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (a, b) = (ino(&place, "Photos/a.jpg"), ino(&place, "Photos/b.jpg"));
    let (engine, _) = engine(&config);
    let plan = folder_plan(&engine, &conn, &config, "Backup 2020").unwrap();
    let names = plan
        .body
        .groups
        .iter()
        .flat_map(|g| &g.extras)
        .filter(|t| t.role == SECOND_NAME)
        .count();
    assert_eq!(names, 2);
    assert_eq!((plan.body.files, plan.body.bytes), (1, 5000));
    assert_eq!(plan.body.kept_in, ["Photos"]);
    assert!(plan.text.contains("free no space"), "{}", plan.text);
    assert_eq!(
        plan.body.button,
        "Move Backup 2020 to the Safe Bin · 1 file and 2 second names"
    );
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.skipped, Vec::<String>::new());
    assert_eq!((out.moved_items, out.second_names), (3, 2));
    assert_eq!((out.moved_files, out.bytes), (1, 5000));
    // The other names are the same files as before, whole and in their place.
    assert_eq!(ino(&place, "Photos/a.jpg"), a);
    assert_eq!(ino(&place, "Photos/b.jpg"), b);
    assert_eq!(
        std::fs::read(place.root().join("Photos/a.jpg")).unwrap(),
        noise(1, 3000)
    );
    let away = [
        "Backup 2020/a.jpg",
        "Backup 2020/Trip 2019/b.jpg",
        "Backup 2020/c.jpg",
    ];
    for p in away {
        assert!(!place.root().join(p).exists(), "{p}");
    }
    // Put back gives every name and the copy again, each name still the very file.
    let batch = out.batch.unwrap();
    engine
        .put_back(&Who::Owner, tidydrive::safe::back::Target::Batch(&batch))
        .unwrap();
    for p in away {
        assert!(place.root().join(p).exists(), "{p}");
    }
    assert_eq!(ino(&place, "Backup 2020/a.jpg"), a);
}

#[test]
fn a_folder_of_only_second_names_can_go_and_frees_nothing() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/0.jpg", &noise(2, 3100));
    place.link("Photos/a.jpg", "Backup 2020/a.jpg");
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let plan = folder_plan(&engine, &conn, &config, "Backup 2020").unwrap();
    assert_eq!((plan.body.files, plan.body.bytes), (0, 0));
    assert_eq!(
        plan.body.button,
        "Move Backup 2020 to the Safe Bin · 1 second name"
    );
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!((out.moved_items, out.bytes), (1, 0), "{:?}", out.skipped);
    assert!(place.root().join("Photos/a.jpg").exists());
}

#[test]
fn a_name_stays_when_its_other_name_went_between_the_plan_and_the_run() {
    let (place, config) = setup();
    plant(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let plan = folder_plan(&engine, &conn, &config, "Backup 2020").unwrap();
    // Gone, and replaced by another file of the same name: neither keeps the content.
    std::fs::remove_file(place.root().join("Photos/a.jpg")).unwrap();
    std::fs::remove_file(place.root().join("Photos/b.jpg")).unwrap();
    place.put("Photos/b.jpg", &noise(2, 4000));
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.second_names, 0, "{:?}", out.skipped);
    assert_eq!(out.skipped.len(), 2, "{:?}", out.skipped);
    assert!(
        out.skipped.iter().all(|s| s.contains("its other name")),
        "{:?}",
        out.skipped
    );
    for p in ["Backup 2020/a.jpg", "Backup 2020/Trip 2019/b.jpg"] {
        assert!(place.root().join(p).exists(), "{p}");
    }
}

#[test]
fn a_folder_that_is_not_whole_is_refused_with_the_right_number() {
    let (place, config) = setup();
    plant(&place);
    place.put("Backup 2020/x.jpg", &noise(9, 700));
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let e = folder_plan(&engine, &conn, &config, "Backup 2020").unwrap_err();
    let text = e.downcast::<Refusal>().unwrap().text;
    assert!(
        text.contains("1 file have no copy") || text.contains("1 file has no copy"),
        "{text}"
    );
}

// ---------------------------------------------------------------- the pages' facts

fn child<'v>(tree: &'v Value, name: &str) -> &'v Value {
    tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {tree}"))
}

#[test]
fn the_side_panel_says_how_many_of_each_and_what_it_frees() {
    let place = Place::new();
    plant(&place);
    // A copy that has another name outside: the space stays in use.
    place.put("Photos/d.jpg", &noise(5, 9000));
    place.put("Backup 2020/d.jpg", &noise(5, 9000));
    place.link("Backup 2020/d.jpg", "Spare/d.jpg");
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let tree = server.get("/api/tree/0", &owner).json();
    let photos = child(&tree, "Photos")["id"].as_i64().unwrap();
    let backup = child(&tree, "Backup 2020")["id"].as_i64().unwrap();
    let ask = json!({"dir": photos, "main": true}).to_string();
    let preview = server.post("/api/main/preview", &owner, &ask).json();
    let row = preview["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == backup)
        .unwrap_or_else(|| panic!("{preview}"));
    assert_eq!(row["after"], "whole_named", "{preview}");
    assert_eq!(server.post("/api/main/set", &owner, &ask).code, 200);
    let proof = server
        .get(&format!("/api/tree/{backup}/proof"), &owner)
        .json();
    assert_eq!(proof["canMove"], true, "{proof}");
    assert_eq!(proof["frees"], 5000, "{proof}");
    assert_eq!(
        proof["words"],
        "Every file is also in Photos: 2 second names and 2 copies. Removing this folder frees 5.00 KB (second names free no space).",
        "{proof}"
    );
    assert_eq!(proof["counterpart"]["identical"], 4, "{proof}");
    assert_eq!(proof["counterpart"]["said"], "Photos", "{proof}");
}

// ---------------------------------------------------------------- hints and Decide

fn proposal(conn: &Connection, path: &str) -> (String, Option<String>) {
    conn.query_row(
        "SELECT label,CAST(twin AS TEXT) FROM label_proposals WHERE path=CAST(?1 AS BLOB)",
        [path],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or_else(|_| panic!("nothing is said of {path}"))
}

#[test]
fn a_pair_joined_by_second_names_gets_the_hints_of_a_pair_joined_by_copies() {
    // Photos and its backup, joined by names alone: Photos could be the Main folder.
    let (place, config) = setup();
    for i in 0..4 {
        place.put(&format!("Photos/{i}.jpg"), &noise(i, 3000 + i as usize));
        place.link(&format!("Photos/{i}.jpg"), &format!("Backup 2020/{i}.jpg"));
    }
    let conn = place.scan(&config);
    assert_eq!(proposal(&conn, "Photos").0, "home");
    assert_eq!(proposal(&conn, "Backup 2020").0, "old");
    // Both wait for a decision until one is the Main folder.
    let roll = count(&conn, &config, &[]);
    let backup = dir_of(&conn, &config, "Backup 2020");
    assert_eq!(roll.json(backup)["undecided"], true);
    assert_eq!(
        count(&conn, &config, &["Photos"]).json(backup)["undecided"],
        false
    );
    drop(conn);

    // Two ordinary names with the same files: nearly the same, and only one can be it.
    let (place, config) = setup();
    for i in 0..4 {
        place.put(&format!("Photos/{i}.jpg"), &noise(i, 3000 + i as usize));
        place.link(&format!("Photos/{i}.jpg"), &format!("Spare/{i}.jpg"));
    }
    let conn = place.scan(&config);
    let (label, twin) = proposal(&conn, "Photos");
    assert_eq!(
        (label.as_str(), twin.as_deref()),
        ("undecided", Some("Spare"))
    );
}

#[test]
fn a_hidden_folder_joined_by_second_names_gives_no_hint() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.link("Photos/a.jpg", "Owner/Private/a.jpg");
    let config = place.config(&safety_extra(""));
    let mut config = config;
    config.root.hidden_prefixes = vec!["Owner/Private".into()];
    let conn = place.scan(&config);
    let n: i64 = conn
        .query_row("SELECT count(*) FROM label_proposals", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

// ---------------------------------------------------------------- kept only inside the folder

/// Copies of one folder day by day that share their files (as rsync makes them): nothing keeps
/// these files when the folder goes, so no words may say so.
#[test]
fn names_only_inside_the_folder_do_not_keep_its_files() {
    let place = Place::new();
    for day in ["Work copy/day2", "Work copy/day3"] {
        place.put("Work copy/day1/a.jpg", &noise(1, 3000));
        place.link("Work copy/day1/a.jpg", &format!("{day}/a.jpg"));
    }
    place.put("Photos/b.jpg", &noise(2, 4000));
    place.link("Photos/b.jpg", "Spare/b.jpg");
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let tree = server.get("/api/tree/0", &owner).json();
    let snap = child(&tree, "Work copy");
    assert_eq!(snap["roll"]["mark"], "only", "{snap}");
    assert_eq!(snap["roll"]["undecided"], false, "{snap}");
    assert_eq!(snap["roll"]["noLoss"], Value::Null, "{snap}");
    assert_eq!(snap["roll"]["inside"], 3, "{snap}");
    let id = snap["id"].as_i64().unwrap();
    let proof = server.get(&format!("/api/tree/{id}/proof"), &owner).json();
    assert!(
        proof["words"]
            .as_str()
            .unwrap()
            .starts_with("Nothing in this folder exists anywhere else"),
        "{proof}"
    );
    // One day of it can go: the others keep its files.
    let day = &server.get(&format!("/api/tree/{id}"), &owner).json();
    let day = child(day, "day1");
    assert_eq!(day["roll"]["noLoss"], "names", "{day}");
    assert_eq!(day["roll"]["undecided"], true, "{day}");
    assert_eq!(child(&tree, "Spare")["roll"]["noLoss"], "names");
}

/// Copies of each other in one folder are not "elsewhere" for that folder; for a folder that holds
/// one of them they are (review of 25 Dec, INDEX-2).
#[test]
fn copies_only_inside_the_folder_are_never_called_elsewhere() {
    let place = Place::new();
    // Both only here; one kept elsewhere too; one with no copy at all.
    place.put("Old/one/a.jpg", &noise(1, 3000));
    place.put("Old/two/a.jpg", &noise(1, 3000));
    place.put("Old/b.jpg", &noise(2, 4000));
    place.put("Spare/b.jpg", &noise(2, 4000));
    place.put("Old/c.jpg", &noise(3, 5000));
    // Nothing but copies of each other.
    place.put("Phones/a.jpg", &noise(4, 5000));
    place.put("Phones/a (2).jpg", &noise(4, 5000));
    // Copies of each other, and one more outside: every file is kept elsewhere.
    place.put("Work/a.jpg", &noise(5, 6000));
    place.put("Work/a (2).jpg", &noise(5, 6000));
    place.put("Work copy/a.jpg", &noise(5, 6000));
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let tree = server.get("/api/tree/0", &owner).json();
    let words = |name: &str| {
        let id = child(&tree, name)["id"].as_i64().unwrap();
        let proof = server.get(&format!("/api/tree/{id}/proof"), &owner).json();
        proof["words"].as_str().unwrap().to_string()
    };
    let roll = |name: &str| child(&tree, name)["roll"].clone();
    let old = roll("Old");
    assert_eq!((&old["mark"], &old["twins"]), (&json!("partly"), &json!(2)));
    assert_eq!(old["twinBytes"], 6000, "{old}");
    assert_eq!(old["noLoss"], Value::Null, "{old}");
    assert_eq!(
        words("Old"),
        "3 files are only here, but 2 of them have a copy inside this folder. The other 1 is also kept elsewhere."
    );
    let twins = roll("Phones");
    assert_eq!(
        (&twins["mark"], &twins["undecided"]),
        (&json!("only"), &json!(false))
    );
    assert_eq!(
        words("Phones"),
        "Nothing in this folder exists anywhere else. Its files are copies of each other."
    );
    let work = roll("Work");
    assert_eq!(
        (&work["mark"], &work["twins"]),
        (&json!("copies"), &json!(0))
    );
    assert_eq!(work["noLoss"], "copies", "{work}");
    // The folder that holds one of the two: its copy is elsewhere.
    let id = child(&tree, "Old")["id"].as_i64().unwrap();
    let below = server.get(&format!("/api/tree/{id}"), &owner).json();
    assert_eq!(child(&below, "one")["roll"]["mark"], "copies", "{below}");
}

/// A folder moved in the tree changes how far up its files' copies are inside, for files whose
/// own rows did not change: the part count is the whole count.
#[test]
fn a_moved_folder_is_counted_again_with_all_below_it() {
    let (place, config) = setup();
    place.put("Old/one/x/a.jpg", &noise(1, 3000));
    place.put("Old/two/a.jpg", &noise(1, 3000));
    place.put("Spare/c.jpg", &noise(3, 3000));
    let conn = place.scan(&config);
    let root = root_of(&conn, &config);
    let get = || tidydrive::rollup::get(&conn, root, &[], &Scope(None)).unwrap();
    let old = dir_of(&conn, &config, "Old");
    assert_eq!(get().count(old).inside, 2);
    std::fs::rename(place.root().join("Old/one"), place.root().join("Spare/one")).unwrap();
    tidydrive::safe::reindex::renamed(&conn, &config, b"Old/one", b"Spare/one", None, None)
        .unwrap();
    let now = get();
    let whole = count(&conn, &config, &[]);
    for d in whole.counts.keys() {
        assert_eq!(now.count(*d), whole.count(*d), "folder {d}");
    }
    assert_eq!(now.count(old).inside, 0);
}

// ---------------------------------------------------------------- family and hidden folders

fn plan_of(server: &Server, who: &str, dir: i64) -> Reply {
    server.post(
        "/api/cleanup/plan",
        who,
        &json!({"ask": {"kind": "folder", "dir": dir}, "days": 30}).to_string(),
    )
}

/// The Main folder is a shared one: a second name of a file there keeps a family member's own
/// name of it, as a copy there does.
#[test]
fn a_family_member_can_move_what_a_shared_main_folder_keeps() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/c.jpg", &noise(3, 5000));
    place.link("Photos/a.jpg", "Kids/Backup 2020/a.jpg");
    place.put("Kids/Backup 2020/c.jpg", &noise(3, 5000));
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    tidydrive::db::set_setting(&conn, "shared_folders", r#"["Photos"]"#).unwrap();
    make_main(&conn, &config, "Photos");
    let asha = server.person(&owner, "Asha", "family", &["Kids"]);
    let dir = dir_of(&conn, &config, "Kids/Backup 2020");
    let proof = server.get(&format!("/api/tree/{dir}/proof"), &asha).json();
    assert_eq!(proof["roll"]["mark"], "whole_named", "{proof}");
    assert_eq!(proof["canMove"], true, "{proof}");
    let plan = plan_of(&server, &asha, dir);
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let ran = server.post(
        "/api/cleanup/run",
        &asha,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert!(!place.root().join("Kids/Backup 2020/a.jpg").exists());
    assert!(place.root().join("Photos/a.jpg").exists());
}

/// What is in a hidden folder below is not counted, not promised, and not told to anyone but the
/// owner; when a family member moves the folder, it stays.
#[test]
fn a_hidden_folder_inside_is_neither_promised_nor_told() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/c.jpg", &noise(3, 5000));
    place.link("Photos/a.jpg", "Kids/Backup 2020/a.jpg");
    place.put("Kids/Backup 2020/c.jpg", &noise(3, 5000));
    place.put("Kids/Backup 2020/Keep/secret.bin", &noise(7, 777_000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Backup 2020/Keep']\n",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    tidydrive::db::set_setting(&conn, "shared_folders", r#"["Photos"]"#).unwrap();
    make_main(&conn, &config, "Photos");
    let asha = server.person(&owner, "Asha", "family", &["Kids"]);
    let dir = dir_of(&conn, &config, "Kids/Backup 2020");
    let url = format!("/api/tree/{dir}/proof");
    let (hers, his) = (
        server.get(&url, &asha).json(),
        server.get(&url, &owner).json(),
    );
    assert_eq!(
        (&hers["frees"], &his["frees"]),
        (&json!(5000), &json!(5000))
    );
    assert_eq!(hers["canMove"], true, "{hers}");
    assert!(
        !hers["words"].as_str().unwrap().contains("hidden"),
        "{hers}"
    );
    assert!(
        his["words"]
            .as_str()
            .unwrap()
            .ends_with("Not counted here: 1 file in hidden folders inside it."),
        "{his}"
    );
    // Hers goes file by file; what is hidden stays, and no word tells of it.
    let plan = plan_of(&server, &asha, dir);
    let said = String::from_utf8_lossy(&plan.body).to_string();
    assert_eq!(plan.code, 200, "{said}");
    assert!(!said.contains("secret") && !said.contains("Keep"), "{said}");
    let plan = plan.json();
    let ran = server.post(
        "/api/cleanup/run",
        &asha,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    let said = String::from_utf8_lossy(&ran.body).to_string();
    assert_eq!(ran.code, 200, "{said}");
    assert!(!said.contains("secret") && !said.contains("Keep"), "{said}");
    let at = |p: &str| place.root().join("Kids/Backup 2020").join(p).exists();
    assert!(!at("a.jpg") && !at("c.jpg"));
    assert!(at("Keep/secret.bin"));
}
