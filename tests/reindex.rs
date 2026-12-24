//! Index edits after an action (03 section 8, 04 E `reindex.rs`): the screen is right at once,
//! and the settling scan then finds the index exactly as the edits left it (`index_matches_disk`):
//! the same ids for what was moved or renamed, nothing hashed again, the same totals. The disk
//! steps here are done by the test itself, in a temp folder, as the actions will do them.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use index::{index_matches_disk, index_rows};
use rusqlite::Connection;
use tidydrive::config::Config;
use tidydrive::db;
use tidydrive::safe::disk::{Folder, Stat};
use tidydrive::safe::reindex::{self, ADDED};

fn setup() -> (Place, Config, Connection) {
    let place = Place::new();
    // Two of each content, so the scan hashes them in full.
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Old/a.jpg", b"aaaa");
    place.put("Old/0.jpg", b"bbbbb");
    place.put("Old/notes.txt", b"notes");
    place.put("Keep/notes.txt", b"notes");
    place.put("Keep/Spare/.nomedia", b"");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    (place, config, conn)
}

fn stat(place: &Place, path: &str) -> Stat {
    let p = place.root().join(path);
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    Folder::open_path(&place.root().join(dir))
        .unwrap()
        .stat(name.as_bytes())
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn row(conn: &Connection, path: &str) -> Option<index::Row> {
    index_rows(conn).remove(path.as_bytes())
}

fn changes(conn: &Connection) -> i64 {
    db::index_changes(conn).unwrap().0
}

#[test]
fn a_file_renamed_keeps_its_row_and_is_not_hashed_again() {
    let (place, config, conn) = setup();
    let was = row(&conn, "Keep/notes.txt").unwrap();
    assert!(was.full_hash.is_some(), "the scan hashed it");
    let root = place.root();
    let before = stat(&place, "Keep/notes.txt");
    std::fs::rename(root.join("Keep/notes.txt"), root.join("Keep/0.jpg")).unwrap();
    let count = changes(&conn);
    let ctime = stat(&place, "Keep/0.jpg").ctime_ns;
    assert!(
        reindex::renamed(
            &conn,
            &config,
            b"Keep/notes.txt",
            b"Keep/0.jpg",
            Some(&before),
            Some(ctime)
        )
        .unwrap()
    );
    assert!(changes(&conn) > count, "the change count moved");
    assert!(row(&conn, "Keep/notes.txt").is_none());
    let now = row(&conn, "Keep/0.jpg").unwrap();
    assert_eq!((now.id, &now.full_hash), (was.id, &was.full_hash));
    let ext: String = conn
        .query_row("SELECT ext FROM files WHERE id=?1", [was.id], |r| r.get(0))
        .unwrap();
    assert_eq!(ext, "jpg");
    index_matches_disk(&place, &config);
}

#[test]
fn a_folder_moved_to_another_parent_takes_everything_below_with_it() {
    let (place, config, conn) = setup();
    // Marks kept by path follow the move.
    conn.execute(
        "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','tree',?1,'owner',1)",
        [b"Photos/Trip 2019/Album".to_vec()],
    )
    .unwrap();
    let before = index_rows(&conn);
    let root = place.root();
    std::fs::rename(
        root.join("Photos/Trip 2019"),
        root.join("Keep/Spare/Trip 2019"),
    )
    .unwrap();
    assert!(
        reindex::renamed(
            &conn,
            &config,
            b"Photos/Trip 2019",
            b"Keep/Spare/Trip 2019",
            None,
            None
        )
        .unwrap()
    );
    let after = index_rows(&conn);
    for (from, to) in [
        ("Photos/Trip 2019", "Keep/Spare/Trip 2019"),
        ("Photos/Trip 2019/a.jpg", "Keep/Spare/Trip 2019/a.jpg"),
        ("Photos/Trip 2019/Album", "Keep/Spare/Trip 2019/Album"),
        (
            "Photos/Trip 2019/Album/0.jpg",
            "Keep/Spare/Trip 2019/Album/0.jpg",
        ),
    ] {
        assert_eq!(before[from.as_bytes()].id, after[to.as_bytes()].id, "{to}");
        assert!(!after.contains_key(from.as_bytes()), "{from}");
    }
    let depth: i64 = conn
        .query_row(
            "SELECT depth FROM dirs WHERE id=?1",
            [after[&b"Keep/Spare/Trip 2019/Album"[..]].id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(depth, 4);
    // The totals of the old and the new folders above changed at once.
    assert_eq!(after[&b"Photos"[..]].files, 0);
    assert_eq!(after[&b"Keep"[..]].files, 4);
    assert_eq!(after[&b""[..]].files, before[&b""[..]].files);
    let mark: Vec<u8> = conn
        .query_row(
            "SELECT path FROM protect_marks WHERE mark_key='k1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mark, b"Keep/Spare/Trip 2019/Album");
    index_matches_disk(&place, &config);
}

#[test]
fn added_files_and_folders_read_as_not_checked_yet_until_the_scan() {
    let (place, config, conn) = setup();
    let root = place.root();
    std::fs::create_dir(root.join("Keep/Album")).unwrap();
    std::fs::write(root.join("Keep/Album/a.jpg"), b"aaaa").unwrap();
    std::fs::write(root.join("Keep/Album/notes.txt"), b"").unwrap();
    let count = changes(&conn);
    assert!(
        reindex::added_folder(
            &conn,
            &config,
            b"Keep",
            b"Album",
            &stat(&place, "Keep/Album")
        )
        .unwrap()
    );
    let hash = blake3::hash(b"aaaa");
    assert!(
        reindex::added_file(
            &conn,
            &config,
            b"Keep/Album",
            b"a.jpg",
            &stat(&place, "Keep/Album/a.jpg"),
            Some(hash.as_bytes()),
            None,
        )
        .unwrap()
    );
    assert!(
        reindex::added_file(
            &conn,
            &config,
            b"Keep/Album",
            b"notes.txt",
            &stat(&place, "Keep/Album/notes.txt"),
            Some(blake3::hash(b"").as_bytes()),
            None,
        )
        .unwrap()
    );
    assert!(changes(&conn) >= count + 3);
    let a = row(&conn, "Keep/Album/a.jpg").unwrap();
    assert_eq!(a.status, ADDED);
    let keep = row(&conn, "Keep").unwrap();
    assert_eq!((keep.files, keep.size), (4, 5 + 4));
    // In no finding: the pages say "not checked yet" for any status but "ok".
    let in_group: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM group_members WHERE item_id=?1)",
            [a.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!in_group);
    let fingerprint: Option<Vec<u8>> = conn
        .query_row("SELECT fingerprint FROM dirs WHERE id=?1", [keep.id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fingerprint, None, "no longer a known whole copy");
    let after = index_matches_disk(&place, &config);
    assert_eq!(after[&b"Keep/Album/a.jpg"[..]].status, "ok");
}

#[test]
fn a_thing_removed_outright_leaves_the_index_as_a_scan_would() {
    let (place, config, conn) = setup();
    let root = place.root();
    std::fs::remove_file(root.join("Keep/Spare/.nomedia")).unwrap();
    assert!(reindex::removed(&conn, &config, b"Keep/Spare/.nomedia").unwrap());
    // A folder with something of the last scan below it is left to the scan.
    assert!(!reindex::removed(&conn, &config, b"Keep").unwrap());
    std::fs::remove_dir(root.join("Keep/Spare")).unwrap();
    assert!(reindex::removed(&conn, &config, b"Keep/Spare").unwrap());
    assert!(row(&conn, "Keep/Spare").is_none());
    assert_eq!(row(&conn, "Keep").unwrap().files, 1);
    index_matches_disk(&place, &config);
}

/// When the index cannot follow, nothing is half done: the edit says so and the settling scan
/// puts the index right.
#[test]
fn what_the_index_cannot_follow_is_left_to_the_settling_scan() {
    let (place, config, conn) = setup();
    let root = place.root();
    reindex::want_scan(&conn).unwrap();
    // Not in the index: made after the last scan.
    std::fs::write(root.join("Keep/0.jpg"), b"late").unwrap();
    std::fs::rename(root.join("Keep/0.jpg"), root.join("Keep/1.jpg")).unwrap();
    assert!(!reindex::renamed(&conn, &config, b"Keep/0.jpg", b"Keep/1.jpg", None, None).unwrap());
    // Into a folder the index does not know.
    std::fs::create_dir(root.join("Keep/Album")).unwrap();
    std::fs::rename(
        root.join("Keep/notes.txt"),
        root.join("Keep/Album/notes.txt"),
    )
    .unwrap();
    assert!(
        !reindex::renamed(
            &conn,
            &config,
            b"Keep/notes.txt",
            b"Keep/Album/notes.txt",
            None,
            None
        )
        .unwrap()
    );
    assert!(
        !reindex::added_file(
            &conn,
            &config,
            b"Other",
            b"a.jpg",
            &Stat::default(),
            Some(b""),
            None
        )
        .unwrap()
    );
    // A name an old row still holds.
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let old = db::dir_at(&conn, root_id, b"Old").unwrap().unwrap();
    conn.execute(
        "INSERT INTO files(dir_id,name,size,mtime_ns,ctime_ns,dev,ino,nlink,generation,status)
         VALUES(?1,x'312e6a7067',1,0,0,0,0,1,0,'gone')",
        [old],
    )
    .unwrap();
    // It steps aside: a row of a file that is gone keeps no name (backlog 18).
    assert!(reindex::renamed(&conn, &config, b"Old/a.jpg", b"Old/1.jpg", None, None).unwrap());
    assert!(row(&conn, "Old/1.jpg").is_some() && row(&conn, "Old/a.jpg").is_none());
    // A folder into itself.
    assert!(
        !reindex::renamed(
            &conn,
            &config,
            b"Photos",
            b"Photos/Trip 2019/Photos",
            None,
            None
        )
        .unwrap()
    );
    assert!(reindex::scan_wanted(&conn).unwrap());
    let conn = place.scan(&config);
    assert!(!reindex::scan_wanted(&conn).unwrap(), "the scan settled it");
    assert!(row(&conn, "Keep/Album/notes.txt").is_some());
    assert!(row(&conn, "Keep/1.jpg").is_some());
}

/// A scan that began before the wish leaves it for one more scan (03 section 8: an action during
/// a scan is followed by one more); a scan begun after it settles it.
#[test]
fn only_a_scan_that_began_after_the_wish_settles_it() {
    let (place, config, conn) = setup();
    let gate = place.gate(&config);
    let run = tidydrive::scan::begin(&conn, &config).unwrap();
    // The action comes while the scan runs.
    reindex::want_scan(&conn).unwrap();
    tidydrive::scan::run(db::open(&config.db_path()).unwrap(), &config, &gate, run).unwrap();
    assert!(reindex::scan_wanted(&conn).unwrap());
    let _ = place.scan(&config);
    assert!(!reindex::scan_wanted(&conn).unwrap());
    // Asked before any scan: the first one settles it.
    reindex::want_scan(&conn).unwrap();
    let _ = place.scan(&config);
    assert!(!reindex::scan_wanted(&conn).unwrap());
}

fn wait(what: &str, done: impl Fn() -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !done() {
        assert!(std::time::Instant::now() < end, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The worker runs the pass over the changed folders after a file job, and at start when the
/// program stopped between an action and its pass. It is no scan (backlog 18, ruling CO).
#[test]
fn the_worker_runs_the_pass_after_a_file_job_and_at_start() {
    for with_job in [true, false] {
        let place = Place::new();
        place.put("Keep/notes.txt", b"notes");
        let port = server::free_port();
        let (path, config) = server::config_file(&place, "data", port, "", &safety_extra(""));
        let conn = place.scan(&config);
        let scans = |conn: &Connection| -> i64 {
            conn.query_row("SELECT count(*) FROM runs WHERE state='done'", [], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(scans(&conn), 1);
        place.put("Keep/new.txt", b"new");
        reindex::want(&conn, &[(b"Keep", false)]).unwrap();
        if with_job {
            let (engine, _clock) = engine(&config);
            let body = serde_json::json!({"things": []});
            let id = engine
                .store_files_plan(
                    &conn,
                    &tidydrive::safe::Who::Owner,
                    &tidydrive::safe::ops::NewJob {
                        action: tidydrive::safe::ops::Action::Copy,
                        body: &body,
                        place_from: "archive",
                        place_to: "archive",
                        drive_from: "",
                        drive_to: "",
                        files: 0,
                        bytes: 0,
                    },
                )
                .unwrap();
            conn.execute("UPDATE file_jobs SET state='waiting' WHERE id=?1", [id])
                .unwrap();
        }
        let _server = server::launch(&path, port, &[]);
        wait("the pass", || !reindex::scan_wanted(&conn).unwrap());
        assert_eq!(scans(&conn), 1);
        let new: i64 = conn
            .query_row(
                "SELECT count(*) FROM files WHERE name=CAST('new.txt' AS BLOB)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new, 1);
    }
}
