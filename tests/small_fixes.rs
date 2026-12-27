//! Small points carried from the group 3 panel (file 12 BL, BR), each with its test: the whole
//! scan that is owed still comes after a hard error of the copy queue, and the words of a
//! whole-copy Plan for one and for many files. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use rusqlite::Connection;
use safe_kit::*;
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::safe::Who;
use tidydrive::safe::plan::Ask;

fn dir_of(conn: &Connection, config: &Config, path: &str) -> i64 {
    let root = tidydrive::scan::root_id(conn, config).unwrap();
    tidydrive::db::dir_at(conn, root, path.as_bytes())
        .unwrap()
        .unwrap()
}

fn make_main(conn: &Connection, config: &Config, path: &str) {
    tidydrive::homes::set(
        conn,
        config,
        tidydrive::scan::root_id(conn, config).unwrap(),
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

/// Panel of group 3, code NIT 6: a hard error out of the queue (here a row that cannot be read)
/// must not keep the whole scan that is owed from coming.
#[test]
fn a_whole_scan_that_is_owed_comes_after_a_hard_error_of_the_copy_queue() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let extra = safety_extra("");
    let (server, config) = serve_env(&place, "data", "", &extra, &[]);
    let owner = server.login();
    server.scan(&owner);
    drop(server);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let last: i64 = conn
        .query_row("SELECT max(id) FROM runs", [], |r| r.get(0))
        .unwrap();
    conn.execute(
        "INSERT INTO copy_jobs(kind,who,state,plan,created,expires) VALUES('gather','{}','queued','not a plan',0,0)",
        [],
    )
    .unwrap();
    let (server, _) = serve_env(&place, "data", "", &extra, &[]);
    // Owed while the program runs: nothing but the queue's error stands before it.
    std::thread::sleep(Duration::from_millis(500));
    tidydrive::scan::owed::owe(&conn, tidydrive::scan::owed::DURING_SCAN, true).unwrap();
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let done: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE id>?1 AND state='done' AND scope IS NULL)",
                [last],
                |r| r.get(0),
            )
            .unwrap();
        let log = std::fs::read_to_string(&server.log).unwrap();
        if done {
            assert!(
                log.contains("work failed"),
                "the queue gave its error: {log}"
            );
            break;
        }
        assert!(Instant::now() < end, "no whole scan came: {log}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Panel of group 3, code NIT 9: "1 file have no copy".
#[test]
fn the_words_of_a_whole_copy_plan_fit_one_file_and_many() {
    let place = Place::new();
    for i in 0..3u64 {
        place.put(&format!("Photos/{i}.jpg"), &noise(i + 1, 3000));
        for d in ["One", "Two", "Unread", "Unreads", "Empty", "Empties"] {
            place.put(&format!("{d}/{i}.jpg"), &noise(i + 1, 3000));
        }
    }
    place.put("One/new.jpg", &noise(10, 3000));
    place.put("Two/new.jpg", &noise(11, 3000));
    place.put("Two/more.jpg", &noise(12, 3000));
    place.put("Empty/none.txt", b"");
    place.put("Empties/none.txt", b"");
    place.put("Empties/nil.txt", b"");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    // As a scan leaves files it could not read yet.
    for (dir, n) in [("Unread", 1), ("Unreads", 2)] {
        conn.execute(
            "UPDATE files SET status='added' WHERE id IN (SELECT id FROM files WHERE dir_id=?1 ORDER BY id LIMIT ?2)",
            [dir_of(&conn, &config, dir), n],
        )
        .unwrap();
    }
    make_main(&conn, &config, "Photos");
    let (engine, _) = engine(&config);
    let said = |dir: &str| {
        let dir = dir_of(&conn, &config, dir);
        engine
            .plan(&conn, &Who::Owner, &Ask::Folder { dir }, 30)
            .map(|p| p.body.left_out.join("|"))
            .unwrap_or_else(|e| e.to_string())
    };
    assert_eq!(
        said("One"),
        "One is not a whole copy: 1 file has no copy in a Main folder. Nothing was moved."
    );
    assert_eq!(
        said("Two"),
        "Two is not a whole copy: 2 files have no copy in a Main folder. Nothing was moved."
    );
    assert_eq!(
        said("Empty"),
        "1 empty file stays where it is: it holds nothing."
    );
    assert_eq!(
        said("Empties"),
        "2 empty files stay where they are: they hold nothing."
    );
    assert_eq!(
        said("Unread"),
        "Unread is not a whole copy: 1 file was not checked yet."
    );
    assert_eq!(
        said("Unreads"),
        "Unreads is not a whole copy: 2 files were not checked yet."
    );
}
