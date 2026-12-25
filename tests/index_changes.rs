//! The kept answer of which index rows are in the Safe Bin (`mirror::in_bin_ids`) can never be
//! out of date: it is keyed on a change count SQLite keeps itself, by triggers on every insert,
//! update and delete of `dirs` and `files` (planning gate before any index edit, Stage 3 base).
//! Each test shows one way an answer could go stale: a rename, a delete, a change through a
//! second connection, an old read snapshot, and a change that was rolled back.

mod common;

use common::*;
use rusqlite::{Connection, params};
use std::collections::HashSet;
use tidydrive::config::Config;
use tidydrive::db;
use tidydrive::safe::mirror::in_bin_ids;

/// The kept answer is one for the whole program: the tests here take turns, so that one test
/// never takes away the answer another one is checking.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn turn() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// An Archive with Old/a.jpg and Keep/a.jpg, scanned, with Old/a.jpg written down as in the Safe Bin
/// (the row only, as the index sees it until the next scan). Old/a.jpg is gone from its place
/// on the disk, as a move to the Safe Bin leaves it: a path counts as binned only while nothing
/// stands there (planning BU; before T8 the file stayed on the disk here).
fn setup() -> (Place, Config, Connection, i64) {
    let place = Place::new();
    let config = place.config("");
    place.put("Old/a.jpg", b"one");
    place.put("Keep/a.jpg", b"two");
    place.put("Other/notes.txt", b"three");
    let conn = place.scan(&config);
    std::fs::remove_file(place.root().join("Old/a.jpg")).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    conn.execute(
        "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,ino,hash,files,bytes,grp,only_copy,retention_days,state)
         VALUES('t',0,'file',?1,3,0,0,'',1,3,1,0,30,'in_bin')",
        [b"Old/a.jpg".to_vec()],
    )
    .unwrap();
    (place, config, conn, root)
}

fn dir_id(conn: &Connection, root: i64, path: &str) -> i64 {
    db::dir_at(conn, root, path.as_bytes()).unwrap().unwrap()
}

fn file_id(conn: &Connection, root: i64, path: &str) -> i64 {
    let (dir, name) = path.rsplit_once('/').unwrap();
    conn.query_row(
        "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
        params![dir_id(conn, root, dir), name.as_bytes()],
        |r| r.get(0),
    )
    .unwrap()
}

fn binned_files(conn: &Connection, root: i64) -> HashSet<i64> {
    in_bin_ids(conn, root).unwrap().1
}

/// "Old" becomes "Spare" and "Keep" takes the name "Old", in the index only, as a merge renames.
fn swap_names(conn: &Connection, a: i64, b: i64) {
    conn.execute(
        "UPDATE dirs SET name=?2 WHERE id=?1",
        params![a, b"Spare".to_vec()],
    )
    .unwrap();
    conn.execute(
        "UPDATE dirs SET name=?2 WHERE id=?1",
        params![b, b"Old".to_vec()],
    )
    .unwrap();
}

#[test]
fn every_insert_update_and_delete_of_dirs_and_files_raises_the_count() {
    let _turn = turn();
    let (_place, config, conn, root) = setup();
    let other = db::open(&config.db_path()).unwrap();
    let mut last = db::index_changes(&conn).unwrap();
    assert!(last.0 > 0, "the scan's rows were counted");
    assert_eq!(last.1.len(), 8, "the index has its stamp");
    let c = dir_id(&conn, root, "Other");
    let y = file_id(&conn, root, "Other/notes.txt");
    let changes = [
        format!(
            "INSERT INTO dirs(root_id,parent_id,depth,name,generation) VALUES({root},{c},2,x'416c62756d',1)"
        ),
        format!("UPDATE dirs SET mtime_ns=mtime_ns+1 WHERE id={c}"),
        "DELETE FROM dirs WHERE name=x'416c62756d'".to_string(),
        format!(
            "INSERT INTO files(dir_id,name,size,mtime_ns,ctime_ns,dev,ino,nlink,generation,status)
             VALUES({c},x'302e6a7067',1,0,0,0,0,1,1,'new')"
        ),
        format!("UPDATE files SET status=status WHERE id={y}"),
        "DELETE FROM files WHERE name=x'302e6a7067'".to_string(),
    ];
    for (i, sql) in changes.iter().enumerate() {
        // Every other change through a second connection: the count is the index's, not ours.
        let by = if i % 2 == 0 { &conn } else { &other };
        by.execute(sql, []).unwrap();
        let now = db::index_changes(&conn).unwrap();
        assert_eq!(now.0, last.0 + 1, "{sql}");
        assert_eq!(now.1, last.1, "the stamp stays");
        last = now;
    }
}

#[test]
fn a_rename_in_the_index_is_seen_with_nothing_else_called() {
    let _turn = turn();
    let (_place, _config, conn, root) = setup();
    let (a, b) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Keep"));
    let (ax, bx) = (
        file_id(&conn, root, "Old/a.jpg"),
        file_id(&conn, root, "Keep/a.jpg"),
    );
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    swap_names(&conn, a, b);
    assert_eq!(binned_files(&conn, root), HashSet::from([bx]));
    // The first folder takes its name back and its file gets another name: nothing at the
    // binned path now.
    conn.execute("UPDATE dirs SET name=x'576f726b' WHERE id=?1", [b])
        .unwrap();
    conn.execute(
        "UPDATE dirs SET name=?2 WHERE id=?1",
        params![a, b"Old".to_vec()],
    )
    .unwrap();
    conn.execute("UPDATE files SET name=x'312e6a7067' WHERE id=?1", [ax])
        .unwrap();
    assert!(binned_files(&conn, root).is_empty());
}

#[test]
fn a_deleted_row_is_not_answered_again() {
    let _turn = turn();
    let (_place, _config, conn, root) = setup();
    let ax = file_id(&conn, root, "Old/a.jpg");
    let y = file_id(&conn, root, "Other/notes.txt");
    assert!(ax < y, "the binned row is not the highest id");
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    conn.execute("DELETE FROM files WHERE id=?1", [ax]).unwrap();
    assert!(binned_files(&conn, root).is_empty());
    // The row comes back under its old id (the highest ids do not change): it is found again.
    let a = dir_id(&conn, root, "Old");
    conn.execute(
        "INSERT INTO files(id,dir_id,name,size,mtime_ns,ctime_ns,dev,ino,nlink,generation,status)
         VALUES(?1,?2,x'612e6a7067',3,0,0,0,0,1,1,'new')",
        params![ax, a],
    )
    .unwrap();
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    // A folder row taken away: nothing below it is found.
    conn.execute("DELETE FROM dirs WHERE id=?1", [a]).unwrap();
    assert!(binned_files(&conn, root).is_empty());
}

#[test]
fn a_change_through_a_second_connection_is_seen() {
    let _turn = turn();
    let (_place, config, conn, root) = setup();
    let other = db::open(&config.db_path()).unwrap();
    let (a, b) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Keep"));
    let (ax, bx) = (
        file_id(&conn, root, "Old/a.jpg"),
        file_id(&conn, root, "Keep/a.jpg"),
    );
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    swap_names(&other, a, b);
    assert_eq!(binned_files(&conn, root), HashSet::from([bx]));
    assert_eq!(binned_files(&other, root), HashSet::from([bx]));
    other
        .execute("DELETE FROM files WHERE id=?1", [bx])
        .unwrap();
    assert!(binned_files(&conn, root).is_empty());
}

/// The design reviewer's case: a reader whose snapshot is older than a rename must answer by
/// its own rows, and must never leave that answer for a reader that sees the rename; and the
/// other way round.
#[test]
fn an_old_read_snapshot_never_gives_or_takes_a_stale_answer() {
    let _turn = turn();
    let (_place, config, conn, root) = setup();
    let (a, b) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Keep"));
    let (ax, bx) = (
        file_id(&conn, root, "Old/a.jpg"),
        file_id(&conn, root, "Keep/a.jpg"),
    );
    let fresh = db::open(&config.db_path()).unwrap();
    let writer = db::open(&config.db_path()).unwrap();

    // The old reader asks after the rename, then a fresh reader.
    let old = db::open(&config.db_path()).unwrap();
    old.execute_batch("BEGIN").unwrap();
    let _: i64 = old
        .query_row("SELECT count(*) FROM dirs", [], |r| r.get(0))
        .unwrap();
    swap_names(&writer, a, b);
    assert_eq!(
        binned_files(&old, root),
        HashSet::from([ax]),
        "its own rows"
    );
    assert_eq!(binned_files(&fresh, root), HashSet::from([bx]));
    assert_eq!(binned_files(&old, root), HashSet::from([ax]));
    old.execute_batch("COMMIT").unwrap();
    assert_eq!(binned_files(&old, root), HashSet::from([bx]));

    // The fresh reader asks first, then the old one.
    let old = db::open(&config.db_path()).unwrap();
    old.execute_batch("BEGIN").unwrap();
    let _: i64 = old
        .query_row("SELECT count(*) FROM dirs", [], |r| r.get(0))
        .unwrap();
    // The names as they were: "Old" is the first folder again.
    writer
        .execute("UPDATE dirs SET name=x'4b656570' WHERE id=?1", [b])
        .unwrap();
    writer
        .execute("UPDATE dirs SET name=x'4f6c64' WHERE id=?1", [a])
        .unwrap();
    assert_eq!(binned_files(&fresh, root), HashSet::from([ax]));
    assert_eq!(
        binned_files(&old, root),
        HashSet::from([bx]),
        "its own rows"
    );
    assert_eq!(binned_files(&fresh, root), HashSet::from([ax]));
    old.execute_batch("ROLLBACK").unwrap();
}

/// A transaction that changes rows, asks, and is rolled back: its answer is not kept, so the
/// next changes, which reach the same count with other rows, are answered from their own rows.
#[test]
fn an_answer_inside_a_change_that_is_rolled_back_is_not_kept() {
    let _turn = turn();
    let (_place, config, conn, root) = setup();
    let (a, b) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Keep"));
    let (ax, bx) = (
        file_id(&conn, root, "Old/a.jpg"),
        file_id(&conn, root, "Keep/a.jpg"),
    );
    let y = file_id(&conn, root, "Other/notes.txt");
    conn.execute_batch("BEGIN").unwrap();
    swap_names(&conn, a, b);
    assert_eq!(binned_files(&conn, root), HashSet::from([bx]));
    conn.execute_batch("ROLLBACK").unwrap();
    // Two changes that leave the names as they were: the same count as inside the rollback.
    let other = db::open(&config.db_path()).unwrap();
    other
        .execute("UPDATE files SET status=status WHERE id=?1", [y])
        .unwrap();
    other
        .execute("UPDATE files SET status=status WHERE id=?1", [y])
        .unwrap();
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    assert_eq!(binned_files(&other, root), HashSet::from([ax]));
}

/// An index made by an earlier version, without the count: it gets the table and all six
/// triggers when the program opens it, and the count works from there.
#[test]
fn an_index_from_an_earlier_version_gets_the_count() {
    let _turn = turn();
    let (_place, config, conn, root) = setup();
    conn.execute_batch(
        "DROP TRIGGER dirs_added; DROP TRIGGER dirs_changed; DROP TRIGGER dirs_removed;
         DROP TRIGGER files_added; DROP TRIGGER files_changed; DROP TRIGGER files_removed;
         DROP TABLE index_changes;",
    )
    .unwrap();
    assert_eq!(
        db::index_changes(&conn).ok(),
        None,
        "no count in the old index"
    );
    drop(conn);
    let conn = db::create(&config.db_path()).unwrap();
    let triggers: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND tbl_name IN ('dirs','files')
                AND sql LIKE '%index_changes%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(triggers, 6);
    assert_eq!(db::index_changes(&conn).unwrap().0, 0);
    let (a, b) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Keep"));
    let bx = file_id(&conn, root, "Keep/a.jpg");
    let _ = binned_files(&conn, root);
    swap_names(&conn, a, b);
    assert_eq!(db::index_changes(&conn).unwrap().0, 2);
    assert_eq!(binned_files(&conn, root), HashSet::from([bx]));
}

/// A file row moved to another folder (an update of `dir_id`), as reindex moves a file: the
/// binned path names another row now (`files_changed`).
#[test]
fn a_file_row_moved_to_another_folder_is_seen() {
    let _turn = turn();
    let (_place, _config, conn, root) = setup();
    let (ax, bx) = (
        file_id(&conn, root, "Old/a.jpg"),
        file_id(&conn, root, "Keep/a.jpg"),
    );
    let (old, other) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Other"));
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    conn.execute("UPDATE files SET dir_id=?2 WHERE id=?1", params![ax, other])
        .unwrap();
    conn.execute("UPDATE files SET dir_id=?2 WHERE id=?1", params![bx, old])
        .unwrap();
    assert_eq!(binned_files(&conn, root), HashSet::from([bx]));
}

/// A folder row moved to another parent (an update of `parent_id`), as reindex moves a
/// folder: nothing is at the binned path any more (`dirs_changed`).
#[test]
fn a_folder_row_moved_to_another_parent_is_seen() {
    let _turn = turn();
    let (_place, _config, conn, root) = setup();
    let ax = file_id(&conn, root, "Old/a.jpg");
    let (old, other) = (dir_id(&conn, root, "Old"), dir_id(&conn, root, "Other"));
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    conn.execute(
        "UPDATE dirs SET parent_id=?2, depth=depth+1 WHERE id=?1",
        params![old, other],
    )
    .unwrap();
    assert!(binned_files(&conn, root).is_empty());
}

/// A row replaced by INSERT OR REPLACE: SQLite deletes the old row without its delete trigger
/// (recursive_triggers is off), but the insert trigger counts the change, and the folder's
/// files are no longer found under the binned path (`dirs_added`).
#[test]
fn a_row_replaced_is_counted_by_its_insert() {
    let _turn = turn();
    let (_place, _config, conn, root) = setup();
    let ax = file_id(&conn, root, "Old/a.jpg");
    let top = dir_id(&conn, root, "");
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    let before = db::index_changes(&conn).unwrap().0;
    conn.execute(
        "INSERT OR REPLACE INTO dirs(root_id,parent_id,depth,name,generation) VALUES(?1,?2,1,x'4f6c64',1)",
        params![root, top],
    )
    .unwrap();
    assert!(binned_files(&conn, root).is_empty());
    let recursive: i64 = conn
        .query_row("PRAGMA recursive_triggers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(recursive, 0);
    assert_eq!(
        db::index_changes(&conn).unwrap().0,
        before + 1,
        "only the insert trigger fired"
    );
}

/// There is no cascade: dirs and files have no foreign keys, so a folder row deleted leaves its
/// file rows, and the delete is counted by its own trigger (`dirs_removed`). Should a foreign
/// key ever be added, this test says to look at cascades again.
#[test]
fn no_row_is_removed_by_a_cascade() {
    let _turn = turn();
    let (_place, _config, conn, root) = setup();
    for table in ["dirs", "files"] {
        let keys: i64 = conn
            .query_row(
                "SELECT count(*) FROM pragma_foreign_key_list(?1)",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            keys, 0,
            "{table} has a foreign key: check cascades and triggers"
        );
    }
    let ax = file_id(&conn, root, "Old/a.jpg");
    assert_eq!(binned_files(&conn, root), HashSet::from([ax]));
    conn.execute("DELETE FROM dirs WHERE id=?1", [dir_id(&conn, root, "Old")])
        .unwrap();
    let left: i64 = conn
        .query_row("SELECT count(*) FROM files WHERE id=?1", [ax], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 1, "no cascade");
    assert!(binned_files(&conn, root).is_empty());
}
