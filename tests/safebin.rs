//! Keep at least one copy (KC), Move to Safe Bin (SB), retention and purge (RT) and History
//! (HI). Every test that touches the tree ends with the tree check.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use rusqlite::Connection;
use std::os::unix::fs::PermissionsExt;
use tidydrive::config::Config;
use tidydrive::safe::back::Target;
use tidydrive::safe::manifest::NEVER;
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Refusal, Who};

const DAY: i64 = 86_400;

fn setup(extra: &str) -> (Place, Config) {
    let place = Place::new();
    let config = place.config(&safety_extra(extra));
    (place, config)
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

/// The id of a file by its path.
fn file_id(conn: &Connection, config: &Config, path: &str) -> i64 {
    let root = tidydrive::scan::root_id(conn, config).unwrap();
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let dir = tidydrive::db::dir_at(conn, root, dir.as_bytes())
        .unwrap()
        .unwrap();
    conn.query_row(
        "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
        rusqlite::params![dir, name.as_bytes()],
        |r| r.get(0),
    )
    .unwrap_or_else(|_| panic!("{path} is not in the index"))
}

fn dir_id(conn: &Connection, config: &Config, path: &str) -> i64 {
    let root = tidydrive::scan::root_id(conn, config).unwrap();
    tidydrive::db::dir_at(conn, root, path.as_bytes())
        .unwrap()
        .unwrap()
}

/// (group, item) of a file or folder in its finding.
fn member(conn: &Connection, config: &Config, kind: &str, path: &str) -> (i64, i64) {
    let item = if kind == "folder" {
        dir_id(conn, config, path)
    } else {
        file_id(conn, config, path)
    };
    let group = conn
        .query_row(
            "SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id WHERE m.item_id=?1 AND g.kind=?2",
            rusqlite::params![item, kind],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| panic!("{path} is in no finding"));
    (group, item)
}

fn members(list: &[(i64, i64)]) -> Ask {
    Ask::Members {
        members: list.to_vec(),
    }
}

/// Plans and runs in one go, pressing the Plan's own button.
fn clean(
    engine: &Engine,
    conn: &Connection,
    who: &Who,
    ask: Ask,
    days: i64,
) -> tidydrive::safe::run::RunOutcome {
    let plan = engine
        .plan(conn, who, &ask, days)
        .unwrap_or_else(|e| panic!("plan refused: {e:#}"));
    engine
        .run(conn, who, &plan.id, &plan.body.button)
        .unwrap_or_else(|e| panic!("run refused: {e:#}"))
}

fn put_all_back(engine: &Engine, batch: &str) {
    engine.put_back(&Who::Owner, Target::Batch(batch)).unwrap();
}

// ---------------------------------------------------------------- KC

#[test]
fn kc01_a_plan_that_bins_every_copy_is_refused_whole() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(1, 5000));
    place.put("b/x.bin", &noise(1, 5000));
    place.put("c/y.bin", &noise(2, 5000));
    place.put("d/y.bin", &noise(2, 5000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let a = member(&conn, &config, "file", "a/x.bin");
    let b = member(&conn, &config, "file", "b/x.bin");
    let c = member(&conn, &config, "file", "c/y.bin");
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[c, a, b]), 30)
            .unwrap_err(),
    );
    assert!(r.text.starts_with("Nothing was moved"), "{}", r.text);
    assert_eq!(r.groups.len(), 1);
    assert_eq!(r.groups[0].0, a.0, "the reply names the finding");
    assert!(r.text.contains(&format!("finding {}", a.0)), "{}", r.text);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc02_two_folders_each_the_only_copy_of_the_other() {
    let (place, config) = setup("");
    for top in ["A", "B"] {
        place.put(&format!("{top}/one.bin"), &noise(3, 4000));
        place.put(&format!("{top}/sub/two.bin"), &noise(4, 4000));
    }
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let a = member(&conn, &config, "folder", "A");
    let b = member(&conn, &config, "folder", "B");
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[a, b]), 30)
            .unwrap_err(),
    );
    assert!(r.text.contains("would keep no copy"), "{}", r.text);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc03_two_plans_at_once_for_two_copies_of_one_file() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(5, 9000));
    place.put("b/x.bin", &noise(5, 9000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let a = member(&conn, &config, "file", "a/x.bin");
    let b = member(&conn, &config, "file", "b/x.bin");
    let one = engine.plan(&conn, &Who::Owner, &members(&[a]), 30).unwrap();
    let two = engine.plan(&conn, &Who::Owner, &members(&[b]), 30).unwrap();
    drop(conn);
    let runs: Vec<_> = [one, two]
        .into_iter()
        .map(|plan| {
            let config = config.clone();
            std::thread::spawn(move || {
                let (engine, _) = fix::engine(&config);
                let conn = tidydrive::db::open(&config.db_path()).unwrap();
                engine
                    .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
                    .unwrap()
            })
        })
        .collect();
    let outs: Vec<_> = runs.into_iter().map(|t| t.join().unwrap()).collect();
    let moved: i64 = outs.iter().map(|o| o.moved_items).sum();
    assert_eq!(
        moved, 1,
        "the second one is refused for that finding: {outs:?}"
    );
    assert!(
        outs.iter()
            .any(|o| o.skipped.iter().any(|s| s.contains("copy that stays"))),
        "{outs:?}"
    );
    assert!(exists(&place, "a/x.bin") != exists(&place, "b/x.bin"));
    tree_check(&place, &before, &[]);
}

#[test]
fn kc04_a_keeper_in_the_safe_bin_does_not_count() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        kc04(normal);
    }
}

fn kc04(normal: bool) {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(6, 3000));
    place.put("b/x.bin", &noise(6, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let a = member(&conn, &config, "file", "a/x.bin");
    let b = member(&conn, &config, "file", "b/x.bin");
    let go = || clean(&engine, &conn, &Who::Owner, members(&[b]), 30);
    let out = if normal { go() } else { rows_stay(&conn, go) };
    assert_eq!(out.moved_items, 1);
    // Also while the index still lists b: it is in the Safe Bin and must not count as the kept
    // copy.
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[a]), 30)
            .unwrap_err(),
    );
    let words = if normal {
        "is not in the list any more"
    } else {
        "would keep no copy"
    };
    assert!(r.text.contains(words), "{}", r.text);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc05_a_keeper_on_a_docked_drive_does_not_count() {
    let (place, config) = setup("");
    let config = {
        let mut c = config;
        c.root.removable_prefixes = vec!["Dock".into()];
        c
    };
    place.put("Dock/x.bin", &noise(7, 3000));
    place.put("Home/x.bin", &noise(7, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let home = member(&conn, &config, "file", "Home/x.bin");
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[home]), 30)
            .unwrap_err(),
    );
    assert!(r.text.contains("would keep no copy"), "{}", r.text);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc06_keeper_deleted_after_the_scan() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(8, 3000));
    place.put("b/x.bin", &noise(8, 3000));
    place.put("c/y.bin", &noise(9, 3000));
    place.put("d/y.bin", &noise(9, 3000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    let d = member(&conn, &config, "file", "d/y.bin");
    let plan = engine
        .plan(&conn, &Who::Owner, &members(&[b, d]), 30)
        .unwrap();
    std::fs::remove_file(place.root().join("a/x.bin")).unwrap();
    let before = tree(&place);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "the other finding goes on");
    assert!(
        exists(&place, "b/x.bin"),
        "the group whose keeper is gone is skipped"
    );
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("b/x.bin") && s.contains("not there")),
        "{:?}",
        out.skipped
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn kc07_keeper_changed_after_the_scan() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(10, 3000));
    place.put("b/x.bin", &noise(10, 3000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    let plan = engine.plan(&conn, &Who::Owner, &members(&[b]), 30).unwrap();
    // Same size, other bytes, and the old time put back: only reading it again can tell.
    let p = place.root().join("a/x.bin");
    let t = std::fs::metadata(&p).unwrap().modified().unwrap();
    std::fs::write(&p, with_byte_flipped(&noise(10, 3000), 1500)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(t)
        .unwrap();
    let before = tree(&place);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0);
    assert!(out.skipped[0].contains("changed"), "{:?}", out.skipped);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc08_extra_changed_after_the_scan() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(11, 3000));
    place.put("b/x.bin", &noise(11, 3000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    let plan = engine.plan(&conn, &Who::Owner, &members(&[b]), 30).unwrap();
    let p = place.root().join("b/x.bin");
    let t = std::fs::metadata(&p).unwrap().modified().unwrap();
    std::fs::write(&p, with_byte_flipped(&noise(11, 3000), 7)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(t)
        .unwrap();
    let before = tree(&place);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0);
    assert!(out.skipped[0].contains("not the same"), "{:?}", out.skipped);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc09_an_unhashed_file_counts_as_an_only_copy() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(12, 3000));
    place.put("b/x.bin", &noise(12, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    conn.execute("UPDATE files SET full_hash=NULL WHERE id=?1", [b.1])
        .unwrap();
    let r = refusal(engine.plan(&conn, &Who::Owner, &Ask::Sure, 30).unwrap_err());
    assert!(
        r.text.contains("counts as an only copy") || r.text.contains("nothing to clean up"),
        "{}",
        r.text
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn kc10_only_copy_by_the_owner_alone_and_never_by_time() {
    let (place, config) = setup("");
    place.put("only/one.bin", &noise(13, 2000));
    place.put("a/x.bin", &noise(14, 2000));
    place.put("b/x.bin", &noise(14, 2000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, clock) = engine(&config);
    let id = file_id(&conn, &config, "only/one.bin");
    let plan = engine
        .plan(
            &conn,
            &Who::Owner,
            &Ask::OnlyCopy {
                item_kind: "file".into(),
                item: id,
            },
            30,
        )
        .unwrap();
    assert!(plan.body.only_copy && plan.body.needs_dialog);
    assert_eq!(
        plan.body.retention_days, NEVER,
        "retention is forced to Never"
    );
    assert_eq!(
        plan.body.groups.len(),
        1,
        "never batched with anything else"
    );
    let other = refusal(
        engine
            .plan(
                &conn,
                &Who::Owner,
                &Ask::OnlyCopy {
                    item_kind: "file".into(),
                    item: id,
                },
                30,
            )
            .unwrap_err(),
    );
    assert!(
        other.text.contains("waiting"),
        "one Plan at a time: {}",
        other.text
    );
    let r = refusal(engine.run(&conn, &Who::Owner, &plan.id, "").unwrap_err());
    assert!(r.text.contains("confirmed in the Plan"), "{}", r.text);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1);
    clock.advance_days(3650);
    engine.purge_due().unwrap();
    engine.purge_due().unwrap();
    let line = engine.safety_line().unwrap();
    assert_eq!(
        (line.items, line.only_copies),
        (1, 1),
        "an only copy is never removed by time"
    );
    put_all_back(&engine, out.batch.as_ref().unwrap());
    tree_check(&place, &before, &[]);
}

#[test]
fn kc11_only_copy_by_family_is_refused() {
    let (place, config) = setup("");
    place.put("Kids/one.bin", &noise(15, 2000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let id = file_id(&conn, &config, "Kids/one.bin");
    let r = refusal(
        engine
            .plan(
                &conn,
                &family(&["Kids"]),
                &Ask::OnlyCopy {
                    item_kind: "file".into(),
                    item: id,
                },
                30,
            )
            .unwrap_err(),
    );
    assert!(r.not_allowed && r.text.contains("Ask Sam"), "{}", r.text);
}

#[test]
fn kc12_two_names_of_one_file_are_one_copy() {
    let (place, config) = setup("");
    place.put("links/x.bin", &noise(16, 30_000));
    place.link("links/x.bin", "links/x-link.bin");
    place.put("links/x-copy.bin", &noise(16, 30_000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let link = member(&conn, &config, "file", "links/x-link.bin");
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[link]), 30)
            .unwrap_err(),
    );
    assert!(r.text.contains("two names of the same file"), "{}", r.text);
    // The real copy can go: a name of the kept file stays.
    let copy = member(&conn, &config, "file", "links/x-copy.bin");
    let x = member(&conn, &config, "file", "links/x.bin");
    let plan = engine
        .plan(&conn, &Who::Owner, &members(&[x, copy]), 30)
        .unwrap();
    assert!(plan.body.groups[0].extras.iter().all(|t| {
        !String::from_utf8_lossy(&t.path_bytes()).ends_with("x.bin")
            || t.path_bytes().ends_with(b"x-copy.bin")
    }));
    tree_check(&place, &before, &[]);
}

#[test]
fn kc13_protected_and_left_alone_are_refused_by_the_engine() {
    let (place, config) = setup("[[root.leave_alone]]\npath='Program'\nlabel='program data'\n");
    place.put("Program/x.bin", &noise(17, 2000));
    place.put("Home/x.bin", &noise(17, 2000));
    place.put("Marked/y.bin", &noise(18, 2000));
    place.put("Home/y.bin", &noise(18, 2000));
    let conn = place.scan(&config);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    tidydrive::marks::add(
        &conn,
        &config,
        root,
        &tidydrive::marks::NewMark {
            kind: tidydrive::shield::MarkKind::Tree,
            path: b"Marked".to_vec(),
            hash: None,
            size: None,
            mtime_ns: None,
        },
        "test",
    )
    .unwrap();
    let before = tree(&place);
    let (engine, _) = engine(&config);
    // Sent by a page that ignored the roles: the engine still says no.
    let program = member(&conn, &config, "file", "Program/x.bin");
    let marked = member(&conn, &config, "file", "Marked/y.bin");
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[program, marked]), 30)
            .unwrap_err(),
    );
    assert!(r.text.contains("protected or left alone"), "{}", r.text);
    tree_check(&place, &before, &[]);
}

#[test]
fn kc14_a_symlink_is_never_followed_or_moved() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(19, 2000));
    place.put("b/x.bin", &noise(19, 2000));
    place.put("c/z.bin", &noise(20, 2000));
    place.put("d/z.bin", &noise(20, 2000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    let d = member(&conn, &config, "file", "d/z.bin");
    let plan = engine
        .plan(&conn, &Who::Owner, &members(&[b, d]), 30)
        .unwrap();
    // The extra is now a link, and a folder on the way to the other is now a link.
    std::fs::remove_file(place.root().join("b/x.bin")).unwrap();
    std::os::unix::fs::symlink("../a/x.bin", place.root().join("b/x.bin")).unwrap();
    std::fs::rename(place.root().join("d"), place.root().join("d-real")).unwrap();
    std::os::unix::fs::symlink("d-real", place.root().join("d")).unwrap();
    let before = tree(&place);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0, "{:?}", out.skipped);
    assert!(
        out.skipped.iter().any(|s| s.contains("link")),
        "{:?}",
        out.skipped
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn kc15_recent_or_open_for_writing_is_skipped() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(21, 2000));
    place.put("b/x.bin", &noise(21, 2000));
    place.put("c/y.bin", &noise(22, 2000));
    place.put("d/y.bin", &noise(22, 2000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    let d = member(&conn, &config, "file", "d/y.bin");
    let plan = engine
        .plan(&conn, &Who::Owner, &members(&[b, d]), 30)
        .unwrap();
    // b changed an hour ago (by the engine's clock), d is open for writing.
    let recent = std::time::UNIX_EPOCH + std::time::Duration::from_secs((T0 - 3600) as u64);
    std::fs::File::options()
        .write(true)
        .open(place.root().join("b/x.bin"))
        .unwrap()
        .set_modified(recent)
        .unwrap();
    let _writer = std::fs::OpenOptions::new()
        .append(true)
        .open(place.root().join("d/y.bin"))
        .unwrap();
    let before = tree(&place);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0);
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("b/x.bin") && s.contains("24 hours")),
        "{:?}",
        out.skipped
    );
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("d/y.bin") && s.contains("open for writing")),
        "{:?}",
        out.skipped
    );
    // The words do not read as a clean-up that worked.
    assert!(
        out.text.starts_with("Nothing was moved to the Safe Bin.")
            && out.text.contains("The first reason: "),
        "{}",
        out.text
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn kc16_only_a_plan_id_the_engine_made_moves_anything() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(23, 2000));
    place.put("b/x.bin", &noise(23, 2000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    for fake in [
        "b/x.bin",
        "0123456789abcdef0123456789abcdef",
        "",
        "'; DROP TABLE files; --",
    ] {
        let r = refusal(engine.run(&conn, &Who::Owner, fake, "").unwrap_err());
        assert!(r.text.contains("not a Plan TidyDrive made"), "{}", r.text);
    }
    // A Plan is used once, and only by the person it was made for.
    let b = member(&conn, &config, "file", "b/x.bin");
    let plan = engine.plan(&conn, &Who::Owner, &members(&[b]), 30).unwrap();
    let r = refusal(
        engine
            .run(&conn, &family(&["b"]), &plan.id, &plan.body.button)
            .unwrap_err(),
    );
    assert_eq!(r.text, tidydrive::safe::run::NO_PLAN);
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    let r = refusal(
        engine
            .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap_err(),
    );
    assert!(r.text.contains("used already"), "{}", r.text);
    put_all_back(&engine, out.batch.as_ref().unwrap());
    tree_check(&place, &before, &[]);
}

#[test]
fn kc_a_plan_expires_after_an_hour() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(24, 2000));
    place.put("b/x.bin", &noise(24, 2000));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    let plan = engine.plan(&conn, &Who::Owner, &members(&[b]), 30).unwrap();
    clock.set(T0 + 3601);
    let r = refusal(
        engine
            .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap_err(),
    );
    assert!(r.text.contains("more than an hour old"), "{}", r.text);
}

// ---------------------------------------------------------------- SB

#[test]
fn sb01_sb03_sb04_sb05_moved_by_rename_with_manifest_first() {
    let (place, config) = setup("");
    place.put("keep/x.txt", b"same text here");
    place.put("one/x.txt", b"same text here");
    place.put("two/x.txt", b"same text here");
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let one = member(&conn, &config, "file", "one/x.txt");
    let two = member(&conn, &config, "file", "two/x.txt");
    let ino = before[&b"one/x.txt".to_vec()].ino;
    let out = clean(&engine, &conn, &Who::Owner, members(&[one, two]), 90);
    assert_eq!(
        out.moved_items, 2,
        "the same name from two folders: both kept"
    );
    let batch = out.batch.clone().unwrap();
    let items = place
        .root()
        .join(format!(".tidydrive-safebin/{batch}/items"));
    let inodes: Vec<u64> = (0..2)
        .map(|n| {
            std::os::unix::fs::MetadataExt::ino(
                &std::fs::metadata(items.join(n.to_string())).unwrap(),
            )
        })
        .collect();
    assert!(inodes.contains(&ino), "a rename: the same inode");
    // The manifest: the batch and every item before the first "moving".
    let text = std::fs::read_to_string(
        place
            .root()
            .join(format!(".tidydrive-safebin/{batch}/manifest.jsonl")),
    )
    .unwrap();
    let kinds: Vec<String> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["t"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let first_moving = kinds.iter().position(|k| k == "moving").unwrap();
    assert_eq!(kinds[0], "batch");
    assert_eq!(
        kinds[1..3],
        ["item", "item"],
        "all items written before the first rename: {kinds:?}"
    );
    assert!(first_moving > 2);
    // And the index record, with the retention: move time + 90 days.
    let (state, purge): (String, i64) = conn
        .query_row(
            "SELECT state,purge_after FROM bin_items WHERE batch=?1 AND n=0",
            [&batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "in_bin");
    assert_eq!(purge, T0 + 90 * DAY);
    tree_check(&place, &before, &[]);
    put_all_back(&engine, &batch);
    assert!(exists(&place, "one/x.txt") && exists(&place, "two/x.txt"));
    tree_check(&place, &before, &[]);
}

#[test]
fn sb06_sb07_a_notice_only_for_small_sure_clean_ups() {
    let (place, config) = setup("");
    for i in 0..25 {
        place.put(&format!("a/{i}.bin"), &noise(100 + i, 1000));
        place.put(&format!("b/{i}.bin"), &noise(100 + i, 1000));
    }
    place.put("a/only in a.bin", &noise(299, 1000));
    place.put("F1/f.bin", &noise(300, 1000));
    place.put("F2/f.bin", &noise(300, 1000));
    let conn = place.scan(&config);
    // What the rules would say is not what this test is about: make them sure, b/ and F2 extra.
    conn.execute_batch(
        "UPDATE groups SET confidence='sure';
         UPDATE group_members SET role = CASE WHEN (SELECT kind FROM groups g WHERE g.id=group_id)='file' THEN
           CASE WHEN item_id IN (SELECT f.id FROM files f JOIN dirs d ON d.id=f.dir_id WHERE d.name=CAST('b' AS BLOB))
             THEN 'extra' ELSE 'keep' END
           ELSE CASE WHEN item_id IN (SELECT id FROM dirs WHERE name=CAST('F2' AS BLOB)) THEN 'extra' ELSE 'keep' END END;",
    )
    .unwrap();
    let (engine, _) = engine(&config);
    let few: Vec<(i64, i64)> = (0..3)
        .map(|i| member(&conn, &config, "file", &format!("b/{i}.bin")))
        .collect();
    let many: Vec<(i64, i64)> = (0..21)
        .map(|i| member(&conn, &config, "file", &format!("b/{i}.bin")))
        .collect();
    assert!(
        !engine
            .plan(&conn, &Who::Owner, &members(&few), 30)
            .unwrap()
            .body
            .needs_dialog,
        "3 sure files: a notice is enough"
    );
    assert!(
        engine
            .plan(&conn, &Who::Owner, &members(&many), 30)
            .unwrap()
            .body
            .needs_dialog,
        "21 files: the Plan"
    );
    assert!(
        engine
            .plan(
                &conn,
                &Who::Owner,
                &members(&[member(&conn, &config, "folder", "F2")]),
                30
            )
            .unwrap()
            .body
            .needs_dialog,
        "a folder: the Plan"
    );
    assert!(
        engine
            .plan(&conn, &Who::Owner, &Ask::Probably, 30)
            .unwrap()
            .body
            .needs_dialog,
        "probably: always the Plan"
    );
    assert!(
        engine
            .plan(&conn, &Who::Owner, &members(&few), 365)
            .unwrap()
            .body
            .needs_dialog,
        "not the usual time: the Plan"
    );
    // A small one runs without the dialog's button.
    let plan = engine.plan(&conn, &Who::Owner, &members(&few), 30).unwrap();
    let out = engine.run(&conn, &Who::Owner, &plan.id, "").unwrap();
    assert_eq!(out.moved_items, 3);
}

#[test]
fn sb08_the_safe_bin_is_hidden_from_the_scan() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(25, 2000));
    place.put("b/x.bin", &noise(25, 2000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    clean(&engine, &conn, &Who::Owner, members(&[b]), 30);
    drop(conn);
    let conn = place.scan(&config);
    let in_index: i64 = conn
        .query_row(
            "SELECT count(*) FROM dirs WHERE name=?1",
            [b".tidydrive-safebin".to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(in_index, 0);
    let groups: i64 = conn
        .query_row("SELECT count(*) FROM groups", [], |r| r.get(0))
        .unwrap();
    assert_eq!(groups, 0, "what is in the bin is not a copy");
}

#[test]
fn sb09_a_rename_error_half_way_stops_cleanly() {
    let (place, config) = setup("");
    for (i, d) in ["g1", "g2", "g3"].iter().enumerate() {
        place.put(&format!("{d}/keep.bin"), &noise(400 + i as u64, 2000));
        place.put(&format!("{d}/extra/x.bin"), &noise(400 + i as u64, 2000));
    }
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let list: Vec<(i64, i64)> = ["g1", "g2", "g3"]
        .iter()
        .map(|d| member(&conn, &config, "file", &format!("{d}/extra/x.bin")))
        .collect();
    let plan = engine
        .plan(&conn, &Who::Owner, &members(&list), 30)
        .unwrap();
    // The second one in the Plan cannot be renamed: its folder takes no changes.
    let second = String::from_utf8(plan.body.groups[1].extras[0].path_bytes()).unwrap();
    let third = String::from_utf8(plan.body.groups[2].extras[0].path_bytes()).unwrap();
    let locked = place.root().join(second.rsplit_once('/').unwrap().0);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(out.stopped.is_some(), "{out:?}");
    assert_eq!(out.moved_items, 1);
    assert!(out.text.contains("can be put back"), "{}", out.text);
    assert!(exists(&place, &third), "nothing after the stop moved");
    tree_check(&place, &before, &[]);
    put_all_back(&engine, out.batch.as_ref().unwrap());
    tree_check(&place, &before, &[]);
}

#[test]
fn sb10_long_paths_and_odd_names() {
    let (place, config) = setup("");
    let deep = noise(500, 12_000);
    put_deep(&place, &deep);
    set_deep_time(&place, 1_500_000_000);
    place.put("shallow.bin", &deep);
    let odd = noise(501, 5000);
    place.put_raw(b"odd/\xff\xfe name.bin", &odd);
    place.put("odd/ok.bin", &odd);
    place.put("odd/new\nline.bin", &noise(502, 3000));
    place.put("odd/-leading dash.bin", &noise(502, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let deep_path = format!("{}/deep.bin", deep_names().join("/"));
    assert!(deep_path.len() > 4096);
    let a = member(&conn, &config, "file", &deep_path);
    let raw = {
        let root = tidydrive::scan::root_id(&conn, &config).unwrap();
        let dir = tidydrive::db::dir_at(&conn, root, b"odd").unwrap().unwrap();
        let id: i64 = conn
            .query_row(
                "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
                rusqlite::params![dir, b"\xff\xfe name.bin".to_vec()],
                |r| r.get(0),
            )
            .unwrap();
        let g: i64 = conn
            .query_row(
                "SELECT group_id FROM group_members WHERE item_id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        (g, id)
    };
    let nl = member(&conn, &config, "file", "odd/new\nline.bin");
    let out = clean(&engine, &conn, &Who::Owner, members(&[a, raw, nl]), 30);
    assert_eq!(out.moved_items, 3, "{:?}", out.skipped);
    tree_check(&place, &before, &[]);
    put_all_back(&engine, out.batch.as_ref().unwrap());
    tree_check(&place, &before, &[]);
}

#[test]
fn sb11_a_docked_drive_only_with_allow_changes() {
    let (place, config) = setup("");
    let mut config = config;
    config.root.removable_prefixes = vec!["Dock".into()];
    place.put("Home/x.bin", &noise(600, 3000));
    place.put("Dock/x.bin", &noise(600, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let dock = member(&conn, &config, "file", "Dock/x.bin");
    let (engine, _) = engine(&config);
    let r = refusal(
        engine
            .plan(&conn, &Who::Owner, &members(&[dock]), 30)
            .unwrap_err(),
    );
    assert!(
        r.text.contains("removable drive that may not be changed"),
        "{}",
        r.text
    );
    config.safety.removable_allow_changes = true;
    let (engine, _) = fix::engine(&config);
    let out = clean(&engine, &conn, &Who::Owner, members(&[dock]), 30);
    assert_eq!(out.moved_items, 1);
    tree_check(&place, &before, &[]);
}

// ---------------------------------------------------------------- RT

fn binned(
    days: i64,
) -> (
    Place,
    Config,
    Engine,
    std::sync::Arc<tidydrive::safe::clock::FakeClock>,
    String,
    tree::Picture,
) {
    let (place, config) = setup("");
    place.put("keep/x.bin", &noise(700, 4000));
    place.put("extra/x.bin", &noise(700, 4000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, clock) = engine(&config);
    let e = member(&conn, &config, "file", "extra/x.bin");
    let out = clean(&engine, &conn, &Who::Owner, members(&[e]), days);
    (place, config, engine, clock, out.batch.unwrap(), before)
}

mod tree {
    pub type Picture = super::fix::Picture;
}

/// Runs the daily round once a day from `from` to `to` (days after the move).
fn days(engine: &Engine, clock: &tidydrive::safe::clock::FakeClock, from: i64, to: i64) {
    for d in from..=to {
        clock.set(T0 + d * DAY);
        engine.purge_due().unwrap();
    }
}

fn in_bin(engine: &Engine) -> i64 {
    engine.safety_line().unwrap().items
}

#[test]
fn rt01_rt10_thirty_days_announced_first() {
    let (place, config, engine, clock, _, before) = binned(30);
    days(&engine, &clock, 1, 29);
    assert_eq!(in_bin(&engine), 1, "day 29: still there");
    assert!(
        history_texts(&config)
            .iter()
            .any(|t| t.contains("leave the Safe Bin for good")),
        "announced to the owner before"
    );
    days(&engine, &clock, 30, 30);
    assert_eq!(in_bin(&engine), 0, "day 30: gone");
    assert!(
        last_history(&config).contains("Removed 1 item for good"),
        "{}",
        last_history(&config)
    );
    let mut expected = before.clone();
    expected.remove(b"extra/x.bin".as_slice());
    tree_check(&place, &expected, &[]);
}

#[test]
fn rt02_each_retention_on_its_own_day() {
    for d in [90, 180, 365] {
        let (_place, _config, engine, clock, _, _) = binned(d);
        days(&engine, &clock, d - 2, d - 1);
        assert_eq!(in_bin(&engine), 1, "{d}: the day before");
        days(&engine, &clock, d, d);
        assert_eq!(in_bin(&engine), 0, "{d}: on its day");
    }
}

#[test]
fn rt03_rt04_never_stays_ten_years() {
    let (place, _config, engine, clock, batch, before) = binned(NEVER);
    for y in 1..=10 {
        clock.set(T0 + y * 365 * DAY);
        engine.purge_due().unwrap();
        engine.purge_due().unwrap();
    }
    assert_eq!(in_bin(&engine), 1);
    put_all_back(&engine, &batch);
    tree_check(&place, &before, &[]);
}

#[test]
fn rt05_a_broken_keeper_holds_the_item() {
    let (place, config, engine, clock, batch, before) = binned(30);
    std::fs::write(
        place.root().join("keep/x.bin"),
        b"someone changed the kept copy",
    )
    .unwrap();
    days(&engine, &clock, 28, 31);
    assert_eq!(in_bin(&engine), 1, "held, not removed");
    assert!(
        history_texts(&config)
            .iter()
            .any(|t| t.contains("held") && t.contains("kept copy") && t.contains("Sam"))
    );
    let line = engine.safety_line().unwrap();
    assert_eq!(line.held, 1);
    let _ = batch;
    let mut expected = before.clone();
    expected.remove(b"keep/x.bin".as_slice());
    tree_check(&place, &expected, &[b"keep/x.bin"]);
    // And a kept copy that is gone.
    let (place, config, engine, clock, _, _) = binned(30);
    std::fs::remove_file(place.root().join("keep/x.bin")).unwrap();
    days(&engine, &clock, 29, 31);
    assert_eq!(in_bin(&engine), 1);
    assert!(history_texts(&config).iter().any(|t| t.contains("is gone")));
}

#[test]
fn rt06_changed_in_the_bin_is_held() {
    let (place, config, engine, clock, batch, _) = binned(30);
    std::fs::write(
        place
            .root()
            .join(format!(".tidydrive-safebin/{batch}/items/0")),
        b"changed",
    )
    .unwrap();
    days(&engine, &clock, 29, 31);
    assert_eq!(in_bin(&engine), 1);
    assert!(
        history_texts(&config)
            .iter()
            .any(|t| t.contains("changed while in the Safe Bin"))
    );
}

#[test]
fn rt07_clock_backwards_and_a_year_forward() {
    let (place, _config, engine, clock, _, _) = binned(30);
    // A second item, given a year.
    place.put("keep/y.bin", &noise(701, 4000));
    place.put("extra/y.bin", &noise(701, 4000));
    let conn = place.scan(&engine.config);
    let y = member(&conn, &engine.config, "file", "extra/y.bin");
    clean(&engine, &conn, &Who::Owner, members(&[y]), 365);
    clock.set(T0 - 400 * DAY);
    engine.purge_due().unwrap();
    engine.purge_due().unwrap();
    assert_eq!(in_bin(&engine), 2, "clock backwards: nothing early");
    clock.set(T0 + 357 * DAY);
    engine.purge_due().unwrap();
    clock.set(T0 + 357 * DAY + 13 * 3600);
    engine.purge_due().unwrap();
    assert_eq!(in_bin(&engine), 2, "a year forward: a week to see it");
    for day in 358..=364 {
        clock.set(T0 + day * DAY);
        engine.purge_due().unwrap();
    }
    assert_eq!(in_bin(&engine), 1, "then only the due one");
}

#[test]
fn rt08_rt09_delete_now() {
    let (place, config, engine, _, batch, _) = binned(30);
    let r = refusal(
        engine
            .delete_now(&family(&["extra"]), &batch, 0, "delete for good")
            .unwrap_err(),
    );
    assert!(r.not_allowed && r.text.contains("Ask Sam"), "{}", r.text);
    let (words, warning) = engine.delete_words(&batch, 0).unwrap();
    assert_eq!(words, "delete for good");
    assert!(warning.contains("cannot be undone"));
    let r = refusal(
        engine
            .delete_now(&Who::Owner, &batch, 0, "yes")
            .unwrap_err(),
    );
    assert!(
        r.text.contains("cannot be undone") && r.text.contains("delete for good"),
        "{}",
        r.text
    );
    // The kept copy goes: now it is the last copy, and it says so.
    std::fs::remove_file(place.root().join("keep/x.bin")).unwrap();
    let (words, warning) = engine.delete_words(&batch, 0).unwrap();
    assert_eq!(words, "delete the last copy");
    assert!(warning.contains("This is the last copy"), "{warning}");
    refusal(
        engine
            .delete_now(&Who::Owner, &batch, 0, "delete for good")
            .unwrap_err(),
    );
    engine
        .delete_now(&Who::Owner, &batch, 0, "delete the last copy")
        .unwrap();
    assert_eq!(in_bin(&engine), 0);
    assert!(last_history(&config).contains("last copy"));
}

/// Writes down that what is at `path` may not be saved on the disk, as an action whose folder
/// save failed does.
fn unsaved(place: &Place, conn: &Connection, path: &str) {
    use tidydrive::safe::disk::Folder;
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let dir = Folder::open_path(&place.root().join(dir)).unwrap();
    let st = dir.stat(name.as_bytes()).unwrap();
    let archive = tidydrive::places::Place::Archive;
    tidydrive::safe::unsaved::note(conn, &archive, &dir, path.as_bytes(), &st).unwrap();
}

/// Ruling CY 2: a kept copy that may not be on the disk, itself or by a folder on its way, is no
/// kept copy: nothing is removed for good on its strength, by the clock or by "Delete now".
#[test]
fn rt10_a_kept_copy_that_may_not_be_saved_lets_nothing_go_for_good() {
    for what in ["keep/x.bin", "keep"] {
        let (place, config, engine, clock, batch, _) = binned(30);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        assert_eq!(engine.delete_words(&batch, 0).unwrap().0, "delete for good");
        unsaved(&place, &conn, what);
        let (words, warning) = engine.delete_words(&batch, 0).unwrap();
        assert_eq!(words, "delete the last copy", "{what}: {warning}");
        assert!(
            warning.contains("may not be saved on the disk"),
            "{what}: {warning}"
        );
        refusal(
            engine
                .delete_now(&Who::Owner, &batch, 0, "delete for good")
                .unwrap_err(),
        );
        days(&engine, &clock, 28, 33);
        assert_eq!(in_bin(&engine), 1, "{what}: held, not removed");
    }
}

/// The same for a Plan that was open when its kept copy came to be in doubt.
#[test]
fn kc_an_open_plan_moves_nothing_for_a_kept_copy_that_may_not_be_saved() {
    for what in ["keep/x.bin", "keep"] {
        let (place, config) = setup("");
        place.put("keep/x.bin", &noise(700, 4000));
        place.put("extra/x.bin", &noise(700, 4000));
        let conn = place.scan(&config);
        let (engine, _) = engine(&config);
        let extra = member(&conn, &config, "file", "extra/x.bin");
        let plan = engine
            .plan(&conn, &Who::Owner, &members(&[extra]), 30)
            .unwrap();
        unsaved(&place, &conn, what);
        let out = engine
            .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap();
        assert!(place.root().join("extra/x.bin").exists(), "{what}");
        assert!(
            out.skipped
                .iter()
                .any(|s| s.contains("may not be saved on the disk")),
            "{what}: {:?}",
            out.skipped
        );
    }
}

// ---------------------------------------------------------------- HI

#[test]
fn hi01_hi02_every_step_is_a_plain_line() {
    let (place, config) = setup("");
    place.put("keep/x.bin", &noise(800, 4000));
    place.put("extra/x.bin", &noise(800, 4000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let e = member(&conn, &config, "file", "extra/x.bin");
    let out = clean(&engine, &conn, &Who::Owner, members(&[e]), 30);
    let batch = out.batch.unwrap();
    engine.put_back(&Who::Owner, Target::Batch(&batch)).unwrap();
    refusal(engine.run(&conn, &Who::Owner, "nonsense", "").unwrap_err());
    let h = tidydrive::safe::history::History::new(&config.data_dir);
    let (lines, check) = h.read_all().unwrap();
    assert!(check.problems.is_empty());
    let moved = lines.iter().find(|l| l.kind == "moved").unwrap();
    assert!(moved.text.starts_with("Sam moved 1 file"), "{}", moved.text);
    assert_eq!(moved.batch, batch);
    assert_eq!(moved.at, T0);
    assert_eq!(
        moved.detail["items"][0]["path"], "extra/x.bin",
        "the old name"
    );
    assert!(
        moved.detail["items"][0]["original_date"].as_i64().unwrap() > 1_400_000_000,
        "the original date"
    );
    assert_eq!(moved.detail["items"][0]["kept"], "keep/x.bin");
    assert!(
        lines
            .iter()
            .any(|l| l.kind == "put_back" && l.text.contains("Put back 1 file"))
    );
    assert!(lines.iter().any(|l| l.kind == "refused"));
}

#[test]
fn hi04_a_changed_or_removed_line_is_found_at_start() {
    let (place, config, engine, _, batch, _) = binned(30);
    engine.put_back(&Who::Owner, Target::Batch(&batch)).unwrap();
    let path = config.data_dir.join("history.log");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("Sam moved", "Sam did not move", 1)).unwrap();
    let said = engine.recover().unwrap();
    assert!(
        said.iter()
            .any(|s| s.contains("was changed after it was written")),
        "{said:?}"
    );
    let lines: Vec<&str> = text.lines().collect();
    // The first line taken out: the next one does not follow any more.
    let without: String = lines.iter().skip(1).map(|l| format!("{l}\n")).collect();
    std::fs::write(&path, without).unwrap();
    let said = engine.recover().unwrap();
    assert!(said.iter().any(|s| s.contains("taken out")), "{said:?}");
    // The last line taken out: the index copy still has it.
    std::fs::write(&path, format!("{}\n", lines[0])).unwrap();
    let said = engine.recover().unwrap();
    assert!(
        said.iter().any(|s| s.contains("the file lost it")),
        "{said:?}"
    );
    let _ = place;
}

#[test]
fn hi05_history_outlives_the_index() {
    let (_place, config, engine, _, _, _) = binned(30);
    let before = history_texts(&config);
    for f in std::fs::read_dir(&config.data_dir).unwrap() {
        let p = f.unwrap().path();
        if p.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("tidydrive.db")
        {
            std::fs::remove_file(p).unwrap();
        }
    }
    engine.recover().unwrap();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let page = tidydrive::safe::history::page(&conn, None, 100).unwrap();
    assert_eq!(page.len(), before.len());
    assert_eq!(page.last().unwrap().text, before[0]);
    let items: i64 = conn
        .query_row(
            "SELECT count(*) FROM bin_items WHERE state='in_bin'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        items, 1,
        "the Safe Bin's records come back from the manifests"
    );
}

#[test]
fn hi06_show_me_the_kept_one() {
    let (place, config, engine, _, batch, _) = binned(30);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let k = engine.kept_one(&conn, &Who::Owner, &batch, 0).unwrap();
    assert_eq!(
        (k.state.as_str(), k.path.as_deref()),
        ("here", Some("keep/x.bin"))
    );
    std::fs::rename(
        place.root().join("keep/x.bin"),
        place.root().join("keep/renamed.bin"),
    )
    .unwrap();
    drop(conn);
    let conn = place.scan(&config);
    let k = engine.kept_one(&conn, &Who::Owner, &batch, 0).unwrap();
    assert_eq!(
        (k.state.as_str(), k.path.as_deref()),
        ("moved", Some("keep/renamed.bin"))
    );
    std::fs::remove_file(place.root().join("keep/renamed.bin")).unwrap();
    let k = engine.kept_one(&conn, &Who::Owner, &batch, 0).unwrap();
    assert_eq!(k.state, "gone");
}

#[test]
fn hi07_the_safety_line_matches_a_direct_count() {
    let (place, config) = setup("");
    for i in 0..6 {
        place.put(&format!("keep/{i}.bin"), &noise(900 + i, 1000));
        place.put(&format!("extra/{i}.bin"), &noise(900 + i, 1000));
    }
    place.put("K/a.bin", &noise(950, 1000));
    place.put("K/b.bin", &noise(951, 1000));
    place.put("E/a.bin", &noise(950, 1000));
    place.put("E/b.bin", &noise(951, 1000));
    let conn = place.scan(&config);
    let (engine, _) = engine(&config);
    let list: Vec<(i64, i64)> = (0..6)
        .map(|i| member(&conn, &config, "file", &format!("extra/{i}.bin")))
        .collect();
    let out = clean(&engine, &conn, &Who::Owner, members(&list), 30);
    clean(
        &engine,
        &conn,
        &Who::Owner,
        members(&[member(&conn, &config, "folder", "E")]),
        90,
    );
    engine
        .put_back(&Who::Owner, Target::Item(out.batch.as_ref().unwrap(), 2))
        .unwrap();
    let line = engine.safety_line().unwrap();
    let on_disk = bin_picture(&place)
        .values()
        .filter(|e| e.kind == "RegularFile")
        .count() as i64;
    assert_eq!(line.files, on_disk);
    assert_eq!(line.on_disk_files, on_disk);
    assert_eq!((line.items, line.files, line.only_copies), (6, 7, 0));
    assert!(line.text.starts_with("Every file still has a verified copy · 0 only-copies in the Bin · nothing goes for good before"), "{}", line.text);
}

#[test]
fn hi03_no_code_changes_or_removes_a_history_line() {
    let mut bad = Vec::new();
    for entry in walk_src(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .as_path(),
    ) {
        // Any run of spaces and line breaks counts as one space, so "UPDATE\n  history" is found too.
        let text = std::fs::read_to_string(&entry)
            .unwrap()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for word in [
            "update history",
            "delete from history",
            "replace into history",
            "drop table history",
            "history.log\").truncate",
        ] {
            if text.contains(word) {
                bad.push(format!("{}: {word}", entry.display()));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

fn walk_src(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(walk_src(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out
}

#[test]
fn the_tree_check_itself_catches_a_lost_or_doubled_file() {
    let (place, _config) = setup("");
    place.put("a.bin", b"a");
    place.put("b.bin", b"b");
    let before = tree(&place);
    std::fs::remove_file(place.root().join("a.bin")).unwrap();
    let lost = std::panic::catch_unwind(|| tree_check(&place, &before, &[]));
    assert!(lost.is_err(), "a lost file must fail the check");
    std::fs::copy(place.root().join("b.bin"), place.root().join("b2.bin")).unwrap();
    place.put("a.bin", b"a");
    let doubled = std::panic::catch_unwind(|| tree_check(&place, &before, &[]));
    assert!(doubled.is_err(), "a new copy must fail the check");
}

/// The deep file's modified time, set one folder at a time (its path is too long for one call).
fn set_deep_time(place: &Place, secs: i64) {
    use rustix::fs::{AtFlags, Mode, OFlags, Timespec, Timestamps};
    let mut fd = rustix::fs::openat(
        rustix::fs::CWD,
        place.root(),
        OFlags::DIRECTORY,
        Mode::empty(),
    )
    .unwrap();
    for name in deep_names() {
        fd = rustix::fs::openat(&fd, name.as_str(), OFlags::DIRECTORY, Mode::empty()).unwrap();
    }
    let t = Timespec {
        tv_sec: secs,
        tv_nsec: 0,
    };
    rustix::fs::utimensat(
        &fd,
        "deep.bin",
        &Timestamps {
            last_access: t,
            last_modification: t,
        },
        AtFlags::empty(),
    )
    .unwrap();
}

#[test]
fn delete_now_of_an_item_changed_in_the_bin_asks_for_the_last_copy_words() {
    let (place, _config, engine, _, batch, _) = binned(30);
    std::fs::write(
        place
            .root()
            .join(format!(".tidydrive-safebin/{batch}/items/0")),
        b"new and unique",
    )
    .unwrap();
    let (words, warning) = engine.delete_words(&batch, 0).unwrap();
    assert_eq!(words, "delete the last copy");
    assert!(
        warning.contains("changed while in the Safe Bin"),
        "{warning}"
    );
    refusal(
        engine
            .delete_now(&Who::Owner, &batch, 0, "delete for good")
            .unwrap_err(),
    );
    assert_eq!(in_bin(&engine), 1);
}

#[test]
fn a_stopped_removal_of_a_changed_file_is_held_not_finished() {
    let (place, config, engine, _, batch, _) = binned(30);
    let dir = place.root().join(format!(".tidydrive-safebin/{batch}"));
    // As if the program stopped right after "about to remove", and the file then changed.
    use std::io::Write;
    let mut m = std::fs::OpenOptions::new()
        .append(true)
        .open(dir.join("manifest.jsonl"))
        .unwrap();
    writeln!(
        m,
        "{}",
        String::from_utf8(tidydrive::safe::manifest::encode(
            &tidydrive::safe::manifest::Line::Purging { n: 0, at: T0 }
        ))
        .unwrap()
    )
    .unwrap();
    std::fs::write(dir.join("items/0"), b"changed").unwrap();
    let said = engine.recover().unwrap();
    assert!(
        said.iter().any(|s| s.contains("stays in the Safe Bin")),
        "{said:?}"
    );
    assert!(dir.join("items/0").exists());
    assert_eq!(engine.safety_line().unwrap().held, 1);
    let _ = config;
}

#[test]
fn a_clean_up_that_cannot_begin_is_a_plain_refusal() {
    let (place, config) = setup("");
    place.put("a/x.bin", &noise(990, 3000));
    place.put("b/x.bin", &noise(990, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let b = member(&conn, &config, "file", "b/x.bin");
    // A Safe Bin that takes no new batch, as a full disk would.
    let bin = place.root().join(".tidydrive-safebin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o500)).unwrap();
    let plan = engine.plan(&conn, &Who::Owner, &members(&[b]), 30).unwrap();
    let r = refusal(
        engine
            .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap_err(),
    );
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        r.text.contains("could not begin") && r.text.contains("nothing was moved"),
        "{}",
        r.text
    );
    tree_check(&place, &before, &[]);
}

/// Hunt-ui 1: a folder some of whose files wait in the Safe Bin already is left out of a new
/// Plan, by the engine and by the Plan page, not moved again or offered again.
#[test]
fn a_folder_partly_in_the_safe_bin_is_left_out_of_a_new_plan() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        partly_in_the_safe_bin(normal);
    }
}

fn partly_in_the_safe_bin(normal: bool) {
    let (place, config) = setup("");
    for i in 0..3u64 {
        place.put(&format!("Photos/{i}.jpg"), &noise(7000 + i, 3000));
        place.put(&format!("Photos copy/{i}.jpg"), &noise(7000 + i, 3000));
    }
    place.put("a/x.bin", &noise(7100, 3000));
    place.put("a copy/x.bin", &noise(7100, 3000));
    place.put("a/own.bin", &noise(7101, 3000));
    let conn = place.scan(&config);
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let folder_rows = |conn: &Connection| -> Vec<String> {
        let plan = tidydrive::findings::View::new(conn, &config.root, root_id)
            .unwrap()
            .plan(&config.root, true, 0)
            .unwrap();
        plan["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "folder")
            .map(|r| r["path"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(folder_rows(&conn), ["Photos copy"]);

    // One file of the extra folder goes on its own.
    let one = member(&conn, &config, "file", "Photos copy/0.jpg");
    let go = || clean(&engine, &conn, &Who::Owner, members(&[one]), 30);
    let out = if normal { go() } else { rows_stay(&conn, go) };
    assert_eq!(out.moved_items, 1);
    assert!(folder_rows(&conn).is_empty(), "{:?}", folder_rows(&conn));
    let plan = engine.plan(&conn, &Who::Owner, &Ask::Probably, 30).unwrap();
    let left = plan.body.left_out.join("\n");
    // With its row gone the folder is no whole copy any more, so there is nothing to leave out.
    assert_eq!(
        left.contains("Part of Photos copy is in the Safe Bin already."),
        !normal,
        "{left}"
    );
    // Its other files are copies of their own then, one by one.
    assert!(
        plan.body
            .groups
            .iter()
            .all(|g| g.extras.iter().all(
                |t| (normal && t.kind == "file") || !t.path_bytes().starts_with(b"Photos copy")
            )),
        "{:?}",
        plan.body.groups
    );
    tree_check(&place, &before, &[]);
}

/// The index does not follow a delete while this runs, as after a very big one (backlog 18,
/// deploy 2: a small one takes its rows out at once): the rows stay until the pass, and what is
/// asked meanwhile must not count them.
fn rows_stay<T>(conn: &Connection, act: impl FnOnce() -> T) -> T {
    conn.execute_batch(
        "CREATE TRIGGER rows_stay BEFORE UPDATE OF status ON files WHEN new.status='gone'
           BEGIN SELECT RAISE(ABORT,'a test keeps the rows'); END;",
    )
    .unwrap();
    let out = act();
    conn.execute_batch("DROP TRIGGER rows_stay").unwrap();
    out
}

/// Stage 1 ruling: the empty folders a merge leaves go into its Safe Bin batch with no kept
/// copy, as they hold nothing. When their time is over they go like everything else, instead of
/// being held as an "only copy" for the owner to look at.
#[test]
fn an_empty_folder_left_by_a_merge_leaves_the_safe_bin_on_its_day() {
    let (place, config) = setup("");
    place.put("Old/blank.txt", b"");
    // Its empty twin, at the same place in the folder that stays (ruling 2a-1).
    place.put("Keep/blank.txt", b"");
    std::fs::create_dir_all(place.root().join("Old/Empty/Inner")).unwrap();
    let _conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let planted = plant_binned(&place, &[b"Old"], &[None], 30, T0);
    // As a merge writes it: no kept copy, not an only copy, and where the twins are.
    let manifest = place
        .root()
        .join(".tidydrive-safebin")
        .join(&planted.batch)
        .join("manifest.jsonl");
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert_eq!(text.matches("\"only_copy\":true").count(), 1, "{text}");
    std::fs::write(
        &manifest,
        text.replace(
            "\"only_copy\":true",
            &format!(
                "\"only_copy\":false,\"twins_at\":\"{}\"",
                hex::encode(b"Keep")
            ),
        ),
    )
    .unwrap();
    days(&engine, &clock, 1, 29);
    assert_eq!(in_bin(&engine), 1, "day 29: still there");
    days(&engine, &clock, 30, 31);
    let line = engine.safety_line().unwrap();
    assert_eq!((line.items, line.held), (0, 0), "{line:?}");
    assert!(
        !history_texts(&config).iter().any(|t| t.contains("held")),
        "{:?}",
        history_texts(&config)
    );
}

/// Stage 1 panel (safety 1): the rule that chose a merge leftover is checked again under the
/// lock. An empty file with no empty twin that appears in the folder after the walk exists
/// nowhere else, so the folder stays where it is; with its twin there, the folder goes.
#[test]
fn a_merge_leftover_folder_stays_when_an_empty_file_in_it_has_no_twin() {
    let (place, config) = setup("");
    place.put("Keep/a.jpg", b"keep me");
    place.put("Spare/x.txt", b"in the batch");
    place.put("Other/Empty/.nomedia", b"");
    place.put("Other/Twin/.nomedia", b"");
    place.put("Keep/Twin/.nomedia", b"");
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let planted = plant_binned(&place, &[b"Spare/x.txt"], &[Some(b"Keep/a.jpg")], 30, T0);
    clock.set(T0);
    let leftover = |path: &str, keep: &str| tidydrive::safe::run::Leftover {
        path: path.as_bytes().to_vec(),
        folder: true,
        twin: None,
        keep: Some(keep.as_bytes().to_vec()),
    };
    let out = engine
        .bin_leftovers(
            &conn,
            &Who::Owner,
            &planted.batch,
            30,
            &[
                leftover("Other/Empty", "Keep/Empty"),
                leftover("Other/Twin", "Keep/Twin"),
            ],
        )
        .unwrap();
    assert_eq!(out.moved, 1, "{:?}", out.stayed);
    assert_eq!(out.stayed.len(), 1, "{:?}", out.stayed);
    assert!(
        out.stayed[0].starts_with("Other/Empty stays: something in it has no empty twin"),
        "{:?}",
        out.stayed
    );
    assert!(place.root().join("Other/Empty/.nomedia").exists());
    assert!(!place.root().join("Other/Twin").exists());
    // A folder with no folder that stays named is never moved.
    let out = engine
        .bin_leftovers(
            &conn,
            &Who::Owner,
            &planted.batch,
            30,
            &[tidydrive::safe::run::Leftover {
                path: b"Other/Empty".to_vec(),
                folder: true,
                twin: None,
                keep: None,
            }],
        )
        .unwrap();
    assert_eq!(out.moved, 0, "{:?}", out.stayed);
    assert!(place.root().join("Other/Empty/.nomedia").exists());
    // Nothing of Other/Empty is ever purged: it never went in.
    days(&engine, &clock, 1, 40);
    assert!(place.root().join("Other/Empty/.nomedia").exists());
}

/// Stage 1 panel round 2 (safety 1): a merge leftover folder with empty files in it is removed
/// for good only while each still has its empty twin in the folder that stays; once a twin is
/// gone, that empty file is the last of its name and the folder is held.
#[test]
fn a_merge_leftover_folder_is_held_at_purge_when_an_empty_twin_is_gone() {
    let (place, config) = setup("");
    place.put("Keep/a.jpg", b"keep me");
    place.put("Spare/x.txt", b"keep me");
    place.put("Other/Sub/.nomedia", b"");
    place.put("Keep/Sub/.nomedia", b"");
    place.put("Other/Still/.nomedia", b"");
    place.put("Keep/Still/.nomedia", b"");
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let planted = plant_binned(&place, &[b"Spare/x.txt"], &[Some(b"Keep/a.jpg")], 30, T0);
    clock.set(T0);
    let leftover = |path: &str, keep: &str| tidydrive::safe::run::Leftover {
        path: path.as_bytes().to_vec(),
        folder: true,
        twin: None,
        keep: Some(keep.as_bytes().to_vec()),
    };
    let out = engine
        .bin_leftovers(
            &conn,
            &Who::Owner,
            &planted.batch,
            30,
            &[
                leftover("Other/Sub", "Keep/Sub"),
                leftover("Other/Still", "Keep/Still"),
            ],
        )
        .unwrap();
    assert_eq!(out.moved, 2, "{:?}", out.stayed);
    std::fs::remove_file(place.root().join("Keep/Sub/.nomedia")).unwrap();
    days(&engine, &clock, 1, 40);
    let bin = place
        .root()
        .join(".tidydrive-safebin")
        .join(&planted.batch)
        .join("items");
    let mut left: Vec<String> = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    // Items: 0 = Spare/x.txt, 1 = Other/Sub, 2 = Other/Still.
    assert_eq!(left, vec!["1".to_string()], "only Other/Sub is held");
    assert!(bin.join("1/.nomedia").exists());
    assert!(
        history_texts(&config)
            .iter()
            .any(|t| t.contains("no empty twin in Keep/Sub")),
        "{:?}",
        history_texts(&config)
    );
}

/// Stage 2a ruling 1: removing for good with no kept copy is only for a folder a merge left,
/// with the place of its empty files' twins written. An empty folder or an empty file with no
/// kept copy that came into the Safe Bin any other way is held as the only copy, as before
/// Stage 1.
#[test]
fn an_empty_thing_with_no_kept_copy_and_no_twins_place_is_held_as_the_only_copy() {
    let (place, config) = setup("");
    place.put("Lone/blank.txt", b"");
    std::fs::create_dir_all(place.root().join("Bare/Inner")).unwrap();
    let _conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let planted = plant_binned(&place, &[b"Lone/blank.txt", b"Bare"], &[None, None], 30, T0);
    // Not an only copy, and no kept copy: the shape the purge shortcut looked for.
    let manifest = place
        .root()
        .join(".tidydrive-safebin")
        .join(&planted.batch)
        .join("manifest.jsonl");
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert_eq!(text.matches("\"only_copy\":true").count(), 2, "{text}");
    std::fs::write(
        &manifest,
        text.replace("\"only_copy\":true", "\"only_copy\":false"),
    )
    .unwrap();
    days(&engine, &clock, 1, 40);
    let line = engine.safety_line().unwrap();
    assert_eq!((line.items, line.held), (2, 2), "{line:?}");
    let bin = place
        .root()
        .join(".tidydrive-safebin")
        .join(&planted.batch)
        .join("items");
    assert!(bin.join("0").exists() && bin.join("1").exists());
}

/// Stage 1 carry (design r2 #2): the kept answer of which index rows are in the Safe Bin is
/// worked out again after a folder is renamed in the index (as a merge's rename does), so a
/// binned path never stays tied to the folder that had the name before.
#[test]
fn the_binned_ids_follow_a_folder_renamed_in_the_index() {
    let (place, config) = setup("");
    place.put("A/x.jpg", b"one");
    place.put("B/x.jpg", b"two");
    let conn = place.scan(&config);
    // Gone from its place on the disk, as a move to the Safe Bin leaves it: a path counts as
    // binned only while nothing stands there (planning BU; before T8 the file stayed here).
    std::fs::remove_file(place.root().join("A/x.jpg")).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (a, b) = (dir_id(&conn, &config, "A"), dir_id(&conn, &config, "B"));
    let (ax, bx) = (
        file_id(&conn, &config, "A/x.jpg"),
        file_id(&conn, &config, "B/x.jpg"),
    );
    conn.execute(
        "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,ino,hash,files,bytes,grp,only_copy,retention_days,state)
         VALUES('t',0,'file',?1,3,0,0,'',1,3,1,0,30,'in_bin')",
        [b"A/x.jpg".to_vec()],
    )
    .unwrap();
    let (_, files) = tidydrive::safe::mirror::in_bin_ids(&conn, root).unwrap();
    assert!(files.contains(&ax) && !files.contains(&bx), "{files:?}");
    // Asked again with nothing changed: the same answer.
    let (_, again) = tidydrive::safe::mirror::in_bin_ids(&conn, root).unwrap();
    assert_eq!(files, again);
    // A becomes "A old" and B takes the name A, in the index only, as a merge renames.
    conn.execute(
        "UPDATE dirs SET name=?2 WHERE id=?1",
        rusqlite::params![a, b"A old".to_vec()],
    )
    .unwrap();
    conn.execute(
        "UPDATE dirs SET name=?2 WHERE id=?1",
        rusqlite::params![b, b"A".to_vec()],
    )
    .unwrap();
    let (_, files) = tidydrive::safe::mirror::in_bin_ids(&conn, root).unwrap();
    assert!(files.contains(&bx) && !files.contains(&ax), "{files:?}");
}

/// Stage 1 carry (design r2 #2), ruling M1: the `_locked` variants run under a lock the caller
/// already holds and never take it again, while the public calls wait for it.
#[test]
fn the_locked_variants_run_under_a_held_lock_and_the_public_calls_wait_for_it() {
    let (place, config) = setup("");
    place.put("Keep/a.jpg", b"keep me");
    place.put("Spare/x.jpg", b"keep me");
    let _conn = place.scan(&config);
    let (engine, _clock) = engine(&config);
    let planted = plant_binned(&place, &[b"Spare/x.jpg"], &[Some(b"Keep/a.jpg")], 30, T0);
    {
        let lock = engine.lock().unwrap();
        // Each runs to its end under the held lock (a second take would wait for ever).
        let e = &engine;
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                e.recover_locked(&lock).unwrap();
                e.purge_due_locked(&lock).unwrap();
                e.put_back_locked(&lock, &Who::Owner, Target::Batch(&planted.batch))
                    .unwrap();
            });
            let start = std::time::Instant::now();
            while !h.is_finished() && start.elapsed() < std::time::Duration::from_secs(20) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(h.is_finished(), "a _locked variant took the lock again");
        });
        assert!(place.root().join("Spare/x.jpg").exists(), "put back ran");
        // The public call, from another engine, waits while the lock is held.
        let config2 = config.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (other, _) = fix::engine(&config2);
            let _ = other.purge_due();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(500))
                .is_err(),
            "the public call did not wait for the lock"
        );
        drop(lock);
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(20)).is_ok(),
            "the public call never got the lock"
        );
    }
}
