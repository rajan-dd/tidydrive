//! Second names (hard links): the names of one file are one copy (file 15 part F, track t2).
//! Every second name here is made on made-up files in a temp folder.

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
use std::sync::atomic::Ordering;
use std::time::Duration;
use tidydrive::config::Config;
use tidydrive::safe::back::Target;
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Refusal, Who};

const DAY: i64 = 86_400;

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

fn file_of(conn: &Connection, config: &Config, path: &str) -> i64 {
    let (dir, name) = path.rsplit_once('/').unwrap();
    conn.query_row(
        "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
        rusqlite::params![dir_of(conn, config, dir), name.as_bytes()],
        |r| r.get(0),
    )
    .unwrap_or_else(|_| panic!("{path} is not in the index"))
}

fn group_of(conn: &Connection, config: &Config, path: &str) -> i64 {
    conn.query_row(
        "SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id
          WHERE m.item_id=?1 AND g.kind='file'",
        [file_of(conn, config, path)],
        |r| r.get(0),
    )
    .unwrap_or_else(|_| panic!("{path} is in no finding"))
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

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

fn ino(place: &Place, path: &str) -> u64 {
    std::fs::metadata(place.root().join(path)).unwrap().ino()
}

fn nlink(place: &Place, path: &str) -> u64 {
    std::fs::metadata(place.root().join(path)).unwrap().nlink()
}

// ---------------------------------------------------------------- F1: one read per file

#[test]
fn f1_three_names_of_one_file_are_read_once() {
    let place = Place::new();
    let data = noise(1, 100_000);
    place.put("Photos/a.jpg", &data);
    place.link("Photos/a.jpg", "Backup 2019/a.jpg");
    place.link("Photos/a.jpg", "Old/a.jpg");
    place.put("Spare/a.jpg", &data);
    let config = place.config("");
    let gate = place.gate(&config);
    place.scan_with(&config, &gate);
    assert_eq!(
        gate.bytes_read.load(Ordering::Relaxed),
        200_000,
        "one read for the file with three names, one for its copy"
    );
}

#[test]
fn f1_a_name_in_a_renamed_folder_is_not_read_again() {
    let place = Place::new();
    let data = noise(2, 100_000);
    place.put("Photos/a.jpg", &data);
    place.put("Old/a.jpg", &data);
    place.link("Photos/a.jpg", "Spare/a.jpg");
    let config = place.config("");
    place.scan(&config);
    // A new row for the same file: its other name has the hash already.
    std::fs::rename(place.root().join("Spare"), place.root().join("Keep")).unwrap();
    let gate = place.gate(&config);
    let conn = place.scan_with(&config, &gate);
    assert_eq!(gate.bytes_read.load(Ordering::Relaxed), 0, "read again");
    let hashed: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE full_hash IS NOT NULL AND status='ok'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hashed, 3);
}

// ---------------------------------------------------------------- F2: count files, not names

/// Photos/a.jpg with a second name in Backup 2019, and a real copy in Old; unique files beside
/// them so that no two folders are the same.
fn plant_names(place: &Place) {
    place.put("Photos/a.jpg", &noise(10, 3000));
    place.put("Photos/0.jpg", &noise(11, 3100));
    place.link("Photos/a.jpg", "Backup 2019/a.jpg");
    place.put("Backup 2019/8.jpg", &noise(12, 3200));
    place.put("Old/a.jpg", &noise(10, 3000));
    place.put("Old/9.jpg", &noise(13, 3300));
}

#[test]
fn f2_a_finding_counts_files_not_names() {
    let (place, config) = setup();
    plant_names(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let g = group_of(&conn, &config, "Photos/a.jpg");
    let members: i64 = conn
        .query_row("SELECT members FROM groups WHERE id=?1", [g], |r| r.get(0))
        .unwrap();
    assert_eq!(members, 2, "two files, three names");
    let reclaimable: i64 = conn
        .query_row("SELECT reclaimable FROM groups WHERE id=?1", [g], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(reclaimable, 3000, "one file can go, once");
    let mut view =
        tidydrive::findings::View::new(&conn, &config.root, root_of(&conn, &config)).unwrap();
    let one = view.one(g).unwrap().unwrap();
    assert_eq!(one["members"], 2, "{one}");
    assert_eq!(one["names"], 3, "{one}");
    assert_eq!(one["extra"], 1, "{one}");
}

// ---------------------------------------------------------------- F3: the marks

#[test]
fn f3_the_roll_up_says_second_names_elsewhere_and_keeps_only_here() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(20, 3000));
    place.put("Photos/0.jpg", &noise(21, 3000));
    place.put("Photos/2.jpg", &noise(22, 3000));
    place.link("Photos/a.jpg", "Backup 2019/a.jpg");
    place.put("Backup 2019/0.jpg", &noise(21, 3000));
    let conn = place.scan(&config);
    let roll = tidydrive::rollup::count(
        &conn,
        root_of(&conn, &config),
        &[b"Photos".to_vec()],
        &tidydrive::rollup::Scope(None),
    )
    .unwrap();
    let backup = roll.json(dir_of(&conn, &config, "Backup 2019"));
    // a.jpg has no copy anywhere: the shield still says so; its second name is said apart.
    assert_eq!(backup["only"], 1, "{backup}");
    assert_eq!(backup["inMain"], 1, "{backup}");
    assert_eq!(backup["mark"], "partly", "{backup}");
    assert_eq!(backup["names"], 1, "{backup}");
    assert_eq!(backup["namedMain"], 1, "{backup}");
    assert_eq!(backup["noLoss"], "both", "{backup}");
    // The Main folder itself: a.jpg there has its second name elsewhere too.
    let photos = roll.json(dir_of(&conn, &config, "Photos"));
    assert_eq!(photos["names"], 1, "{photos}");
}

fn child<'v>(tree: &'v Value, name: &str) -> &'v Value {
    tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {tree}"))
}

fn id_of(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut tree = server.get("/api/tree/0", cookie).json();
    let mut id = 0;
    for name in path.split('/') {
        id = child(&tree, name)["id"].as_i64().unwrap();
        tree = server.get(&format!("/api/tree/{id}"), cookie).json();
    }
    id
}

fn row<'v>(rows: &'v Value, name: &str) -> &'v Value {
    rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {rows}"))
}

#[test]
fn f3_the_folders_page_marks_a_second_name_and_says_where_the_other_name_is() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(30, 3000));
    place.link("Photos/a.jpg", "Backup 2019/a.jpg");
    place.put("Backup 2019/0.jpg", &noise(31, 3000));
    let (server, _config) = serve(&place, "data", "", "");
    let owner = server.login();
    server.scan(&owner);
    let backup = id_of(&server, &owner, "Backup 2019");
    let rows = server
        .get(&format!("/api/tree/{backup}/rows"), &owner)
        .json();
    let a = row(&rows, "a.jpg");
    assert_eq!(a["state"], "only", "not a copy: {a}");
    assert_eq!(a["secondName"], "Photos › a.jpg", "{a}");
    assert_eq!(row(&rows, "0.jpg")["secondName"], Value::Null);
}

// ---------------------------------------------------------------- F4: Clean-up Plans

#[test]
fn f4_a_name_of_the_kept_file_is_never_an_extra_and_is_said_once() {
    let (place, config) = setup();
    plant_names(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let g = group_of(&conn, &config, "Photos/a.jpg");
    let plan = engine
        .plan(&conn, &Who::Owner, &Ask::Groups { groups: vec![g] }, 30)
        .unwrap();
    let extras: Vec<String> = plan.body.groups[0]
        .extras
        .iter()
        .map(|t| String::from_utf8_lossy(&t.path_bytes()).into_owned())
        .collect();
    assert_eq!(extras, ["Old/a.jpg"]);
    assert!(
        plan.body
            .left_out
            .contains(&"1 is a second name of a kept file. It uses no space and stays.".into()),
        "{:?}",
        plan.body.left_out
    );
    assert_eq!(plan.body.files, 1);
    tree_check(&place, &before, &[]);
}

/// Photos/a.jpg is kept; the extra copy has two names, Old/a.jpg and Backup 2019/a.jpg.
fn plant_extra_with_two_names(place: &Place) {
    place.put("Photos/a.jpg", &noise(40, 3000));
    place.put("Photos/0.jpg", &noise(41, 3000));
    place.put("Old/a.jpg", &noise(40, 3000));
    place.link("Old/a.jpg", "Backup 2019/a.jpg");
    place.put("Old/9.jpg", &noise(42, 3000));
    place.put("Backup 2019/8.jpg", &noise(43, 3000));
}

#[test]
fn f4_an_extra_with_two_names_goes_whole_and_counts_once() {
    let (place, config) = setup();
    plant_extra_with_two_names(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let g = group_of(&conn, &config, "Photos/a.jpg");
    let plan = engine
        .plan(&conn, &Who::Owner, &Ask::Groups { groups: vec![g] }, 30)
        .unwrap();
    assert_eq!(plan.body.groups[0].extras.len(), 2, "both names go");
    assert_eq!((plan.body.files, plan.body.bytes), (1, 3000), "one file");
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 2);
    assert_eq!((out.moved_files, out.bytes), (1, 3000));
    assert!(!place.root().join("Old/a.jpg").exists());
    assert!(!place.root().join("Backup 2019/a.jpg").exists());
    assert!(place.root().join("Photos/a.jpg").exists());
    tree_check(&place, &before, &[]);
}

#[test]
fn f4_an_extra_with_a_protected_name_stays_whole() {
    let (place, config) = setup();
    plant_extra_with_two_names(&place);
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    tidydrive::marks::add(
        &conn,
        &config,
        root_of(&conn, &config),
        &tidydrive::marks::NewMark {
            kind: tidydrive::shield::MarkKind::Folder,
            path: b"Backup 2019".to_vec(),
            hash: None,
            size: None,
            mtime_ns: None,
        },
        "test",
    )
    .unwrap();
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let g = group_of(&conn, &config, "Photos/a.jpg");
    // The person picks Old/a.jpg: its other name is protected, so the file stays whole.
    let ask = Ask::Members {
        members: vec![(g, file_of(&conn, &config, "Old/a.jpg"))],
    };
    let r = refusal(engine.plan(&conn, &Who::Owner, &ask, 30).unwrap_err());
    assert!(r.text.contains("two names of the same file"), "{}", r.text);
    assert!(r.text.contains("protected or left alone"), "{}", r.text);
    tree_check(&place, &before, &[]);
}

#[test]
fn f4_a_name_the_scan_did_not_see_keeps_the_file_whole_at_the_run() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(50, 3000));
    place.put("Photos/0.jpg", &noise(51, 3000));
    place.put("Old/a.jpg", &noise(50, 3000));
    place.put("Old/9.jpg", &noise(52, 3000));
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let g = group_of(&conn, &config, "Photos/a.jpg");
    let plan = engine
        .plan(&conn, &Who::Owner, &Ask::Groups { groups: vec![g] }, 30)
        .unwrap();
    // A second name made after the Plan: moving Old/a.jpg would free nothing now.
    place.link("Old/a.jpg", "Spare/a.jpg");
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0, "{:?}", out.skipped);
    assert!(
        out.skipped[0].contains("another name outside this clean-up"),
        "{:?}",
        out.skipped
    );
    assert!(place.root().join("Old/a.jpg").exists());
}

#[test]
fn f4_a_whole_folder_plan_moves_both_names_of_a_file_inside_it() {
    let (place, config) = setup();
    place.put("Photos/0.jpg", &noise(60, 3000));
    place.put("Photos/5.jpg", &noise(61, 3000));
    place.put("Backup 2019/0.jpg", &noise(60, 3000));
    place.link("Backup 2019/0.jpg", "Backup 2019/1.jpg");
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let dir = dir_of(&conn, &config, "Backup 2019");
    let plan = engine
        .plan(&conn, &Who::Owner, &Ask::Folder { dir }, 30)
        .unwrap();
    let names: usize = plan.body.groups.iter().map(|g| g.extras.len()).sum();
    assert_eq!(names, 2, "both names go");
    assert_eq!((plan.body.files, plan.body.bytes), (1, 3000));
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(
        (out.moved_items, out.moved_files),
        (2, 1),
        "{:?}",
        out.skipped
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn f4_a_whole_folder_plan_leaves_a_second_name_of_a_main_file() {
    let (place, config) = setup();
    place.put("Photos/0.jpg", &noise(70, 3000));
    place.put("Photos/1.jpg", &noise(71, 3000));
    place.put("Photos/2.jpg", &noise(72, 3000));
    place.put("Backup 2019/0.jpg", &noise(70, 3000));
    place.link("Photos/1.jpg", "Backup 2019/1.jpg");
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let dir = dir_of(&conn, &config, "Backup 2019");
    let plan = engine
        .plan(&conn, &Who::Owner, &Ask::Folder { dir }, 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    let extras: Vec<String> = plan
        .body
        .groups
        .iter()
        .flat_map(|g| g.extras.iter())
        .map(|t| String::from_utf8_lossy(&t.path_bytes()).into_owned())
        .collect();
    assert_eq!(extras, ["Backup 2019/0.jpg"]);
    assert!(
        plan.body
            .left_out
            .contains(&"1 is a second name of a kept file. It uses no space and stays.".into()),
        "{:?}",
        plan.body.left_out
    );
}

// ---------------------------------------------------------------- F5: merge

fn wait_job(server: &Server, cookie: &str, id: i64) -> Value {
    for _ in 0..600 {
        let j = server.get(&format!("/api/copy/jobs/{id}"), cookie).json();
        if matches!(j["state"].as_str(), Some("done" | "failed")) {
            return j;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the merge did not end");
}

#[test]
fn f5_a_merge_counts_a_second_name_as_there_already_and_bins_it_with_the_folder() {
    let place = Place::new();
    place.put("Keep/a.jpg", &noise(80, 3000));
    place.put("Keep/0.jpg", &noise(81, 3000));
    place.link("Keep/a.jpg", "Other/a.jpg");
    place.put("Other/1.jpg", &noise(82, 3000));
    let kept_ino = ino(&place, "Keep/a.jpg");
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Keep");
    let other = id_of(&server, &owner, "Other");
    let plan = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge", "dir": keep, "other": other, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["files"], 1, "only 1.jpg is copied: {plan}");
    assert_eq!(plan["already"], 1, "{plan}");
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    assert!(!place.root().join("Other").exists(), "{job}");
    assert_eq!(
        ino(&place, "Keep/a.jpg"),
        kept_ino,
        "the kept name is the same file"
    );
    assert!(place.root().join("Keep/1.jpg").exists());
}

// ---------------------------------------------------------------- F7: Safe Bin and purge

/// Keep/a.jpg and its second name Other/a.jpg; Other goes to the Safe Bin as a merge's folder
/// would. Gives the engine, its clock, the index and the batch.
fn binned_second_name(
    place: &Place,
    config: &Config,
) -> (
    tidydrive::safe::Engine,
    std::sync::Arc<tidydrive::safe::clock::FakeClock>,
    Connection,
    String,
) {
    place.put("Keep/a.jpg", &noise(90, 3000));
    place.put("Keep/0.jpg", &noise(91, 3000));
    place.link("Keep/a.jpg", "Other/a.jpg");
    let conn = place.scan(config);
    let (engine, clock) = engine(config);
    let dir = dir_of(&conn, config, "Other");
    let plan = engine
        .plan_folder_into(&conn, &Who::Owner, dir, b"Keep", 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{:?}", out.skipped);
    assert_eq!((out.moved_files, out.bytes, out.second_names), (0, 0, 1));
    // A second name is not an only copy: the run's words never say so (rebase on 3b, which
    // reads finding 0 as only copies).
    assert!(!out.text.contains("only cop"), "{}", out.text);
    assert!(!place.root().join("Other/a.jpg").exists());
    assert_eq!(
        nlink(place, "Keep/a.jpg"),
        2,
        "the name waits in the Safe Bin"
    );
    let batch = out.batch.unwrap();
    (engine, clock, conn, batch)
}

#[test]
fn f7_purge_of_a_second_name_frees_no_bytes_and_keeps_the_file() {
    let (place, config) = setup();
    let (engine, clock, _conn, _batch) = binned_second_name(&place, &config);
    clock.set(T0 + 31 * DAY);
    engine.purge_due().unwrap();
    clock.set(T0 + 32 * DAY);
    let out = engine.purge_due().unwrap();
    assert_eq!((out.purged, out.bytes), (1, 0), "{out:?}");
    assert!(place.root().join("Keep/a.jpg").exists());
    assert_eq!(nlink(&place, "Keep/a.jpg"), 1);
}

#[test]
fn f7_put_back_gives_the_second_name_back() {
    let (place, config) = setup();
    let (engine, _clock, _conn, batch) = binned_second_name(&place, &config);
    engine.put_back(&Who::Owner, Target::Batch(&batch)).unwrap();
    assert_eq!(ino(&place, "Other/a.jpg"), ino(&place, "Keep/a.jpg"));
    assert_eq!(nlink(&place, "Keep/a.jpg"), 2);
}

// ---------------------------------------------------------------- Ruling K Q1: a keeper that is the same file

/// Keep/a.jpg has a size no other file has, so the scan never reads it; Other/a.jpg is its
/// second name.
fn unread_second_name(place: &Place) {
    place.put("Keep/a.jpg", &noise(100, 3333));
    place.put("Keep/0.jpg", &noise(101, 3000));
    place.link("Keep/a.jpg", "Other/a.jpg");
}

#[test]
fn q1_an_unread_second_name_goes_with_its_folder_proved_by_device_and_inode() {
    let (place, config) = setup();
    unread_second_name(&place);
    let conn = place.scan(&config);
    let hashed: Option<Vec<u8>> = conn
        .query_row(
            "SELECT full_hash FROM files WHERE id=?1",
            [file_of(&conn, &config, "Other/a.jpg")],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hashed.is_none(), "never read");
    let (engine, _) = engine(&config);
    let dir = dir_of(&conn, &config, "Other");
    let plan = engine
        .plan_folder_into(&conn, &Who::Owner, dir, b"Keep", 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    assert!(plan.text.contains("1 second name"), "{}", plan.text);
    assert!(plan.text.contains("not copies"), "{}", plan.text);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.second_names, 1, "{:?}", out.skipped);
    assert_eq!(nlink(&place, "Keep/a.jpg"), 2);
}

#[test]
fn q1_a_keeper_swapped_for_another_file_between_plan_and_run_keeps_the_name() {
    let (place, config) = setup();
    unread_second_name(&place);
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let dir = dir_of(&conn, &config, "Other");
    let plan = engine
        .plan_folder_into(&conn, &Who::Owner, dir, b"Keep", 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    // The same bytes, but another file now at the keeper's name.
    std::fs::rename(
        place.root().join("Keep/a.jpg"),
        place.root().join("Keep/1.jpg"),
    )
    .unwrap();
    std::fs::write(place.root().join("Keep/a.jpg"), noise(100, 3333)).unwrap();
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0);
    assert!(
        out.skipped[0].contains("not the same file"),
        "{:?}",
        out.skipped
    );
    assert!(place.root().join("Other/a.jpg").exists());
}

/// Ruling CY 2: the other name is what stays, so it must be on the disk for sure.
#[test]
fn q1_a_second_name_stays_when_its_other_name_may_not_be_saved() {
    let (place, config) = setup();
    unread_second_name(&place);
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let dir = dir_of(&conn, &config, "Other");
    let plan = engine
        .plan_folder_into(&conn, &Who::Owner, dir, b"Keep", 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    let top = tidydrive::safe::disk::Folder::open_path(&place.root()).unwrap();
    let st = top.stat(b"Keep").unwrap();
    let archive = tidydrive::places::Place::Archive;
    tidydrive::safe::unsaved::note(&conn, &archive, &top, b"Keep", &st).unwrap();
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert!(
        out.skipped.iter().any(|s| s.contains("may not be saved")),
        "{:?}",
        out.skipped
    );
    assert!(place.root().join("Other/a.jpg").exists());
}

#[test]
fn q1_a_file_never_read_is_not_checked_against_a_different_file() {
    let (place, config) = setup();
    unread_second_name(&place);
    // Never read either (a size of its own), and no other name: no copy is proved.
    place.put("Other/x.jpg", &noise(102, 3444));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let dir = dir_of(&conn, &config, "Other");
    let before = tree(&place);
    let r = refusal(
        engine
            .plan_folder_into(&conn, &Who::Owner, dir, b"Keep", 30)
            .unwrap_err(),
    );
    assert!(r.text.contains("not a whole copy"), "{}", r.text);
    tree_check(&place, &before, &[]);
}

// ---------------------------------------------------------------- Ruling K Q2: folder items at purge

#[test]
fn q2_a_folder_item_frees_only_the_files_whose_last_name_goes() {
    let (place, config) = setup();
    for top in ["Keep", "Old"] {
        place.put(&format!("{top}/a.jpg"), &noise(110, 3000));
        place.put(&format!("{top}/1.jpg"), &noise(111, 3000));
        place.put(&format!("{top}/2.jpg"), &noise(112, 3000));
    }
    place.put("Keep/3.jpg", &noise(112, 3000));
    // Old/3.jpg is a second name of Old/2.jpg; Old/a.jpg has a second name outside Old.
    place.link("Old/2.jpg", "Old/3.jpg");
    place.link("Old/a.jpg", "Spare/a.jpg");
    // A second name changes its folder's time; set it back, as the 24-hour rule reads it.
    for dir in ["Old", "Spare"] {
        std::fs::File::open(place.root().join(dir))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000))
            .unwrap();
    }
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let old = dir_of(&conn, &config, "Old");
    let group: i64 = conn
        .query_row(
            "SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id
              WHERE m.item_id=?1 AND g.kind='folder'",
            [old],
            |r| r.get(0),
        )
        .unwrap();
    let plan = engine
        .plan(
            &conn,
            &Who::Owner,
            &Ask::Members {
                members: vec![(group, old)],
            },
            30,
        )
        .unwrap_or_else(|e| panic!("{e:#}"));
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{:?}", out.skipped);
    clock.set(T0 + 31 * DAY);
    engine.purge_due().unwrap();
    clock.set(T0 + 32 * DAY);
    let purged = engine.purge_due().unwrap();
    // 1.jpg, and 2.jpg once (both its names were inside); a.jpg keeps its other name.
    assert_eq!((purged.purged, purged.bytes), (1, 6000), "{purged:?}");
    assert!(place.root().join("Spare/a.jpg").exists());
}

fn q1_thing(path: &str, dev: i64, ino: i64, role: &str) -> tidydrive::safe::plan::Thing {
    tidydrive::safe::plan::Thing {
        path: hex::encode(path),
        kind: "file".into(),
        size: 3,
        mtime_ns: 0,
        dev,
        ino,
        files: 1,
        bytes: 3,
        role: role.into(),
    }
}

/// Ruling K Q1: the keeper of a second name is proved on the disk, outside everything the
/// run takes and outside the Safe Bin, the very same device and inode.
#[test]
fn a_second_name_s_keeper_is_proved_on_the_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let top = tmp.path();
    std::fs::create_dir_all(top.join("Keep")).unwrap();
    std::fs::create_dir_all(top.join("Other")).unwrap();
    std::fs::create_dir_all(top.join(".tidydrive-safebin/b/items")).unwrap();
    std::fs::write(top.join("Keep/a.jpg"), b"abc").unwrap();
    std::fs::hard_link(top.join("Keep/a.jpg"), top.join("Other/a.jpg")).unwrap();
    std::fs::hard_link(
        top.join("Keep/a.jpg"),
        top.join(".tidydrive-safebin/b/items/1"),
    )
    .unwrap();
    std::fs::write(top.join("Keep/0.jpg"), b"abc").unwrap();
    let root = tidydrive::safe::disk::Folder::open_path(top).unwrap();
    let st = root.open(b"Keep").unwrap().stat(b"a.jpg").unwrap();
    let group = |keeper: &str| tidydrive::safe::plan::PlanGroup {
        group: 0,
        kind: "file".into(),
        hash: String::new(),
        confidence: "sure".into(),
        extras: vec![q1_thing(
            "Other/a.jpg",
            st.dev,
            st.ino,
            tidydrive::safe::plan::SECOND_NAME,
        )],
        keepers: vec![q1_thing(keeper, st.dev, st.ino, "keep")],
    };
    let none = std::collections::HashSet::new();
    let taken = vec![b"Other/a.jpg".to_vec()];
    assert!(
        tidydrive::safe::run::other_name_of(&root, &group("Keep/a.jpg"), &taken, &none).is_ok()
    );
    // Inside what the run takes.
    let both = vec![b"Other/a.jpg".to_vec(), b"Keep".to_vec()];
    assert!(
        tidydrive::safe::run::other_name_of(&root, &group("Keep/a.jpg"), &both, &none).is_err()
    );
    // In the Safe Bin.
    assert!(
        tidydrive::safe::run::other_name_of(
            &root,
            &group(".tidydrive-safebin/b/items/1"),
            &taken,
            &none
        )
        .is_err()
    );
    let binned: std::collections::HashSet<Vec<u8>> = [b"Keep/a.jpg".to_vec()].into();
    assert!(
        tidydrive::safe::run::other_name_of(&root, &group("Keep/a.jpg"), &taken, &binned).is_err()
    );
    // Another file, same bytes: not the same device and inode.
    assert!(
        tidydrive::safe::run::other_name_of(&root, &group("Keep/0.jpg"), &taken, &none).is_err()
    );
}

/// Planning's hand-in point (a), file 15 E3: after a link that named the wrong file, only the
/// name just made is taken away, and only while it still holds that wrong file.
#[test]
fn a_wrong_name_after_a_link_is_taken_back_only_while_it_is_still_the_wrong_file() {
    use tidydrive::safe::disk::{Folder, take_back_wrong_name};
    let tmp = tempfile::tempdir().unwrap();
    let top = tmp.path();
    std::fs::write(top.join("a.jpg"), noise(120, 3000)).unwrap();
    std::fs::write(top.join("9.jpg"), noise(121, 3000)).unwrap();
    // The name made holds the wrong file (9.jpg), not the one checked (a.jpg).
    std::fs::hard_link(top.join("9.jpg"), top.join("0.jpg")).unwrap();
    let dir = Folder::open_path(top).unwrap();
    let want = dir.stat(b"a.jpg").unwrap();
    let made = dir.stat(b"0.jpg").unwrap();
    // Swapped back to the right file meanwhile: nothing is removed.
    std::fs::remove_file(top.join("0.jpg")).unwrap();
    std::fs::hard_link(top.join("a.jpg"), top.join("0.jpg")).unwrap();
    assert!(!take_back_wrong_name(&dir, b"0.jpg", &made, &want).unwrap());
    assert_eq!(std::fs::read(top.join("0.jpg")).unwrap(), noise(120, 3000));
    // A third file at the name: nothing is removed.
    std::fs::remove_file(top.join("0.jpg")).unwrap();
    std::fs::write(top.join("0.jpg"), noise(122, 3000)).unwrap();
    assert!(!take_back_wrong_name(&dir, b"0.jpg", &made, &want).unwrap());
    assert_eq!(std::fs::read(top.join("0.jpg")).unwrap(), noise(122, 3000));
    // Still the wrong file: that name, and only it, is taken away.
    std::fs::remove_file(top.join("0.jpg")).unwrap();
    std::fs::hard_link(top.join("9.jpg"), top.join("0.jpg")).unwrap();
    assert!(take_back_wrong_name(&dir, b"0.jpg", &made, &want).unwrap());
    assert!(!top.join("0.jpg").exists());
    assert_eq!(std::fs::read(top.join("9.jpg")).unwrap(), noise(121, 3000));
    assert_eq!(std::fs::read(top.join("a.jpg")).unwrap(), noise(120, 3000));
    // The right file itself is never taken back.
    assert!(!take_back_wrong_name(&dir, b"a.jpg", &want, &want).unwrap());
    assert!(top.join("a.jpg").exists());
}

/// File 15 E1 and E2 on the disk: the name is checked first, and a taken name is never replaced.
#[test]
fn link_new_checks_the_file_first_and_never_replaces_a_name() {
    use tidydrive::safe::disk::{Folder, link_new};
    let tmp = tempfile::tempdir().unwrap();
    let top = tmp.path();
    std::fs::create_dir(top.join("Keep")).unwrap();
    std::fs::write(top.join("a.jpg"), noise(130, 3000)).unwrap();
    std::fs::write(top.join("9.jpg"), noise(131, 3000)).unwrap();
    let dir = Folder::open_path(top).unwrap();
    let keep = dir.open(b"Keep").unwrap();
    let want = dir.stat(b"a.jpg").unwrap();
    // Not the file that was checked: refused before anything is made.
    let other = dir.stat(b"9.jpg").unwrap();
    assert_eq!(
        link_new(&dir, b"a.jpg", &keep, b"a.jpg", &other).unwrap_err(),
        rustix::io::Errno::STALE
    );
    assert!(!top.join("Keep/a.jpg").exists());
    let made = link_new(&dir, b"a.jpg", &keep, b"a.jpg", &want).unwrap();
    assert_eq!((made.dev, made.ino, made.nlink), (want.dev, want.ino, 2));
    // A taken name, even by the same file, is never replaced.
    std::fs::write(top.join("Keep/0.jpg"), noise(132, 10)).unwrap();
    let want = dir.stat(b"a.jpg").unwrap();
    assert_eq!(
        link_new(&dir, b"a.jpg", &keep, b"0.jpg", &want).unwrap_err(),
        rustix::io::Errno::EXIST
    );
    assert_eq!(
        std::fs::read(top.join("Keep/0.jpg")).unwrap(),
        noise(132, 10)
    );
    // TidyDrive's own names are refused.
    assert_eq!(
        link_new(&dir, b"a.jpg", &keep, b".tidydrive-part-x", &want).unwrap_err(),
        rustix::io::Errno::INVAL
    );
}

/// A Safe Bin row for another file that has the same inode number on another device: it is not
/// a name of this file (AG SHOULD 7). Written straight into the index's copy of the Safe Bin.
fn plant_bin_row_same_ino_other_dev(conn: &Connection, place: &Place, path: &str) {
    let m = std::fs::metadata(place.root().join(path)).unwrap();
    conn.execute(
        "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,dev,ino,hash,files,bytes,grp,only_copy,
           retention_days,state)
         VALUES('elsewhere',1,'file',?1,3000,0,?2,?3,'',1,3000,0,0,30,'in_bin')",
        rusqlite::params![b"Elsewhere/z.jpg".to_vec(), m.dev() as i64 + 1, m.ino() as i64],
    )
    .unwrap();
}

/// AG SHOULD 7, at the Plan (`stays_whole`): an extra whose other name the scan did not see
/// stays whole, even when a Safe Bin item on another device has the same inode number.
#[test]
fn f4_should7_a_bin_item_on_another_device_is_not_a_name_at_the_plan() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(60, 3000));
    place.put("Photos/0.jpg", &noise(61, 3000));
    place.put("Old/a.jpg", &noise(60, 3000));
    place.put("Old/9.jpg", &noise(62, 3000));
    // The other name lies outside the Archive, where the scan never looks.
    std::fs::hard_link(
        place.root().join("Old/a.jpg"),
        place.dir.path().join("outside-a.jpg"),
    )
    .unwrap();
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    plant_bin_row_same_ino_other_dev(&conn, &place, "Old/a.jpg");
    let g = group_of(&conn, &config, "Photos/a.jpg");
    let ask = Ask::Members {
        members: vec![(g, file_of(&conn, &config, "Old/a.jpg"))],
    };
    let r = refusal(engine.plan(&conn, &Who::Owner, &ask, 30).unwrap_err());
    assert!(r.text.contains("the scan did not see"), "{}", r.text);
}

/// AG SHOULD 7, at the run (`names_outside`): the same, for a second name made after the Plan.
#[test]
fn f4_should7_a_bin_item_on_another_device_is_not_a_name_at_the_run() {
    let (place, config) = setup();
    place.put("Photos/a.jpg", &noise(63, 3000));
    place.put("Photos/0.jpg", &noise(64, 3000));
    place.put("Old/a.jpg", &noise(63, 3000));
    place.put("Old/9.jpg", &noise(65, 3000));
    let conn = place.scan(&config);
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let g = group_of(&conn, &config, "Photos/a.jpg");
    let plan = engine
        .plan(&conn, &Who::Owner, &Ask::Groups { groups: vec![g] }, 30)
        .unwrap();
    std::fs::hard_link(
        place.root().join("Old/a.jpg"),
        place.dir.path().join("outside-a.jpg"),
    )
    .unwrap();
    plant_bin_row_same_ino_other_dev(&conn, &place, "Old/a.jpg");
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0, "{:?}", out.skipped);
    assert!(
        out.skipped[0].contains("another name outside this clean-up"),
        "{:?}",
        out.skipped
    );
    assert!(place.root().join("Old/a.jpg").exists());
}
