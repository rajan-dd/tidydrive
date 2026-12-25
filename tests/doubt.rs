//! The doubt list (backlog 18, deploy 2; rulings CO e and CX 1): whatever makes it doubtful that
//! TidyDrive's own notes are enough owes a whole scan, soon or at night, and nothing smaller
//! ever takes that away. The other lines have their tests in tests/pass.rs, tests/copy.rs and
//! tests/proved.rs. Made-up files only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use rusqlite::Connection;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tidydrive::config::Config;
use tidydrive::db;
use tidydrive::safe::reindex;
use tidydrive::scan::part::{self, Now};
use tidydrive::scan::pass::{self, Ended};
use tidydrive::scan::{self, owed};

fn world(put: impl FnOnce(&Place)) -> (Place, Config, Connection) {
    let place = Place::new();
    put(&place);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    (place, config, conn)
}

fn some(p: &Place) {
    p.put("T/A/x.jpg", &noise(1, 3000));
    p.put("T/B/x.jpg", &noise(1, 3000));
    p.put("T/C/y.jpg", &noise(2, 3000));
}

fn owes(conn: &Connection) -> Vec<(String, bool)> {
    conn.prepare("SELECT why,soon FROM whole_owed ORDER BY why")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn night(why: &str) -> Vec<(String, bool)> {
    vec![(why.to_string(), false)]
}

fn soon(why: &str) -> Vec<(String, bool)> {
    vec![(why.to_string(), true)]
}

fn go(place: &Place, config: &Config, conn: &Connection) -> Ended {
    let upto = owed::newest(conn).unwrap();
    pass::run(conn, config, &place.gate(config), upto, Arc::new(|| false)).unwrap()
}

/// What an own action notes when it changes the folder at `path`.
fn touch(conn: &Connection, path: &str) {
    owed::changed(conn, &[(path.as_bytes(), false)]).unwrap();
}

/// No finished scan, or the last one failed: nothing is worked out in part.
#[test]
fn without_a_finished_scan_nothing_is_worked_out_in_part() {
    let (_place, config, conn) = world(some);
    conn.execute(
        "UPDATE files SET full_hash=NULL WHERE name=CAST('y.jpg' AS BLOB)",
        [],
    )
    .unwrap();
    conn.execute("UPDATE runs SET state='failed'", []).unwrap();
    assert_eq!(part::now(&conn, &config).unwrap(), Now::Later);
    assert!(owed::pass_due(&conn).unwrap(), "the findings stay owed");
    let later = chrono::Local::now() + chrono::Duration::hours(2);
    assert_eq!(owed::whole_now(&conn, later).unwrap(), Some("owed"));
}

/// The index could not follow an action: at night, and until then the files there read "not
/// checked yet".
#[test]
fn an_action_the_index_did_not_follow_owes_a_whole_scan() {
    let (_place, _config, conn) = world(some);
    reindex::heard(&conn, "a test", b"T/A", Ok(false)).unwrap();
    assert_eq!(owes(&conn), night(owed::NOT_FOLLOWED));
    let not_checked: i64 = conn
        .query_row("SELECT count(*) FROM files WHERE status='added'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(not_checked, 1);
}

/// The index does not pass the database's check at a start after a stop that was not a clean one.
#[test]
fn an_index_that_fails_its_check_owes_a_whole_scan_soon() {
    let (_place, config, conn) = world(|p| {
        for i in 0..300 {
            p.put(&format!("T/{i}.jpg"), &noise(i, 300 + i as usize));
        }
    });
    owed::at_start(&conn, &config, false).unwrap();
    owed::at_start(&conn, &config, false).unwrap();
    assert_eq!(owes(&conn), vec![], "a sound index");
    let (page, size): (i64, i64) = conn
        .query_row(
            "SELECT (SELECT rootpage FROM sqlite_master WHERE name='files_size'),page_size FROM pragma_page_size",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(conn);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(config.db_path())
        .unwrap();
    use std::os::unix::fs::FileExt;
    file.write_all_at(&vec![0u8; size as usize], ((page - 1) * size) as u64)
        .unwrap();
    drop(file);
    let conn = db::open(&config.db_path()).unwrap();
    owed::at_start(&conn, &config, false).unwrap();
    assert_eq!(owes(&conn), soon(owed::NOT_SOUND));
}

/// A folder an action changed is not there any more when the pass comes, deep down or at the
/// top.
#[test]
fn a_changed_folder_that_is_missing_owes_a_whole_scan() {
    for path in ["T/B", "Top"] {
        let (place, config, conn) = world(|p| {
            some(p);
            p.put("Top/z.jpg", &noise(3, 3000));
        });
        touch(&conn, path);
        std::fs::remove_dir_all(place.root().join(path)).unwrap();
        assert_eq!(go(&place, &config, &conn), Ended::Done);
        assert_eq!(owes(&conn), night(owed::NOT_LISTED), "{path}");
        assert_eq!(groups(&conn, "file", "1"), expected_files(&place.root()));
    }
}

/// A changed folder that is another thing now, or that cannot be read.
#[test]
fn a_changed_folder_that_is_replaced_or_unreadable_owes_a_whole_scan() {
    let (place, config, conn) = world(some);
    touch(&conn, "T/B");
    std::fs::remove_dir_all(place.root().join("T/B")).unwrap();
    std::fs::write(place.root().join("T/B"), b"a file now").unwrap();
    assert_eq!(go(&place, &config, &conn), Ended::Done);
    assert_eq!(owes(&conn), night(owed::NOT_LISTED), "replaced");

    let (place, config, conn) = world(some);
    touch(&conn, "T/B");
    let shut = place.root().join("T/B");
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
    let how = go(&place, &config, &conn);
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(how, Ended::Done);
    assert_eq!(owes(&conn), night(owed::NOT_LISTED), "unreadable");
}

/// The settings for hidden, removable or left-alone things changed: the findings follow at the
/// start, and a whole scan at night makes sure of it.
#[test]
fn changed_rules_owe_a_whole_scan_at_night() {
    let (_place, config, conn) = world(some);
    owed::at_start(&conn, &config, false).unwrap();
    owed::at_stop(&conn, &config).unwrap();
    let mut hidden = config.clone();
    hidden.root.hidden_prefixes.push("T/A".into());
    let mut removable = config.clone();
    removable.root.removable_prefixes.push("T/A".into());
    let mut left = config.clone();
    left.root.leave_version_history = !left.root.leave_version_history;
    for (what, other) in [("hidden", hidden), ("removable", removable), ("left", left)] {
        owed::at_start(&conn, &config, false).unwrap();
        owed::at_stop(&conn, &config).unwrap();
        conn.execute_batch(
            "DELETE FROM whole_owed; DELETE FROM settings WHERE key='rescan_wanted';",
        )
        .unwrap();
        owed::at_start(&conn, &other, false).unwrap();
        owed::at_stop(&conn, &other).unwrap();
        assert_eq!(owes(&conn), night(owed::RULES), "{what}");
    }
}

/// The notes of what changed are not there (an index of an older program): everything is worked
/// out once, not only what was noted since.
#[test]
fn an_index_without_the_notes_has_everything_worked_out_once() {
    let (_place, config, conn) = world(some);
    assert!(!owed::all_owed(&conn).unwrap());
    conn.execute_batch("DROP TABLE changed_keys; DROP TABLE changed_rows;")
        .unwrap();
    drop(conn);
    let conn = db::create(&config.db_path()).unwrap();
    assert!(owed::all_owed(&conn).unwrap());
    assert_eq!(part::now(&conn, &config).unwrap(), Now::Later);
    assert!(owed::all_owed(&conn).unwrap(), "still everything");
}

/// Neither the findings of an action nor a pass takes a wish for a whole scan away; only a
/// whole scan that began after it does.
#[test]
fn what_is_worked_out_in_part_never_clears_a_wish_for_a_whole_scan() {
    let (place, config, conn) = world(some);
    owed::owe(&conn, owed::NOT_AS_THOUGHT, false).unwrap();
    owed::owe(&conn, owed::NEW_DISK, true).unwrap();
    let both = owes(&conn);
    conn.execute("UPDATE files SET nlink=1 WHERE nlink=1", [])
        .unwrap();
    assert_eq!(part::now(&conn, &config).unwrap(), Now::Right);
    assert_eq!(owes(&conn), both, "in the transaction of an action");
    assert!(reindex::scan_wanted(&conn).unwrap());
    touch(&conn, "T/A");
    assert_eq!(go(&place, &config, &conn), Ended::Done);
    assert_eq!(owes(&conn), both, "a pass");
    assert!(reindex::scan_wanted(&conn).unwrap());
    let conn = place.scan(&config);
    assert_eq!(owes(&conn), vec![]);
    assert!(scan::unfinished(&conn).unwrap().is_none());
}
