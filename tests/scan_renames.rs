//! Folders that are renamed, moved or cannot be read while a scan runs: no file that is on the
//! disk may read "gone", and what nobody looked at reads "not read", never as a copy.
mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tidydrive::config::Config;

const EXTRA: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn n(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

struct Bench {
    server: Server,
    owner: String,
    config: Config,
    conn: Connection,
}

/// The server on `place`, with some of the speeds of the settings file set to others.
fn bench(place: &Place, speeds: &[(&str, &str)]) -> Bench {
    let port = free_port();
    let (path, config) = config_file(place, "data", port, "", EXTRA);
    let mut text = std::fs::read_to_string(&path).unwrap();
    for (was, now) in speeds {
        assert!(text.contains(was));
        text = text.replace(was, now);
    }
    std::fs::write(&path, text).unwrap();
    let server = launch(&path, port, &[]);
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    Bench {
        server,
        owner,
        config,
        conn,
    }
}

impl Bench {
    fn until(&self, what: &str, done: impl Fn(&Connection) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(&self.conn) {
            assert!(Instant::now() < end, "never came: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn start_scan(&self) {
        let r = self.server.post("/api/scan/start", &self.owner, "{}");
        assert_eq!(r.code, 200);
    }

    /// X becomes Y through the app.
    fn rename(&self) {
        let ask = json!({"action": "rename", "things": [{"place": "archive", "rel": hex_of(b"X")}], "name": hex_of(b"Y")});
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &ask.to_string())
            .json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let r = self
            .server
            .post("/api/files/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200);
    }

    /// The scan has ended, and so has the pass after it.
    fn settled(&self) {
        self.server
            .wait_for(&self.owner, "/api/progress", |p| p["state"] == "done");
        self.until("the end of the pass", |c| {
            n(c, "SELECT (SELECT count(*) FROM changed_dirs)+(SELECT count(*) FROM settings WHERE key='findings_owed')") == 0
        });
    }

    fn count(&self, sql: &str) -> i64 {
        n(&self.conn, sql)
    }

    /// The mark of a folder, with Z as a Main folder.
    fn mark(&self, path: &str) -> Value {
        let root = tidydrive::scan::root_id(&self.conn, &self.config).unwrap();
        let dir = tidydrive::db::dir_at(&self.conn, root, path.as_bytes())
            .unwrap()
            .unwrap();
        let mains = [b"Z".to_vec()];
        let all = tidydrive::rollup::Scope(None);
        tidydrive::rollup::count(&self.conn, root, &mains, &all)
            .unwrap()
            .json(dir)
    }
}

/// X and Z hold the same files; one file of X is nowhere else.
fn twins() -> Place {
    let place = Place::new();
    for i in 0..300u64 {
        place.put(&format!("X/{i}/a.jpg"), &noise(i, 3000));
        place.put(&format!("Z/{i}/a.jpg"), &noise(i, 3000));
    }
    place.put("X/299/own.jpg", &noise(9299, 3000));
    place
}

const SLOW_LOOKS: (&str, &str) = ("stats_per_s=10000000", "stats_per_s=300");
const IN_X: &str = "SELECT count(*) FROM dirs WHERE walked=1 AND generation=2
    AND parent_id=(SELECT id FROM dirs WHERE name=CAST('X' AS BLOB))";
const GONE_ON_DISK: &str = "SELECT count(*) FROM files WHERE status='gone'";
const OK: &str = "SELECT count(*) FROM files WHERE status='ok'";

#[test]
fn a_rename_by_the_app_during_the_walk_leaves_no_file_out() {
    let place = twins();
    let b = bench(&place, &[SLOW_LOOKS]);
    b.server.scan(&b.owner);
    assert_eq!(b.count(OK), 601);
    b.start_scan();
    b.until("the middle of X", |c| n(c, IN_X) >= 5);
    b.rename();
    b.settled();
    assert!(place.root().join("Y/299/own.jpg").exists());
    assert_eq!(b.count(GONE_ON_DISK), 0, "files on the disk read 'gone'");
    assert_eq!(b.count(OK), 601);
    assert_ne!(b.mark("Y")["mark"], "whole", "own.jpg is nowhere else");
}

/// Renamed over the network: the index has only the old name. While nobody has looked, the
/// files read "not read"; the pass after the scan finds them at the new place.
#[test]
fn a_rename_by_somebody_else_during_the_walk_is_found_by_the_pass() {
    let place = twins();
    let b = bench(&place, &[SLOW_LOOKS]);
    b.server.scan(&b.owner);
    b.start_scan();
    b.until("the middle of X", |c| n(c, IN_X) >= 5);
    std::fs::rename(place.root().join("X"), place.root().join("Y")).unwrap();
    b.settled();
    assert_eq!(b.count(OK), 601, "every file is known at its new place");
    let y = b.mark("Y");
    assert_ne!(y["mark"], "whole", "own.jpg is nowhere else: {y}");
}

/// Moved over the network into a folder that the scan had listed before: the pass after the scan
/// finds the files there too, and that folder does not read as a whole copy.
#[test]
fn a_move_by_somebody_else_into_a_folder_that_is_listed_already_is_found_by_the_pass() {
    let place = Place::new();
    for i in 0..300u64 {
        place.put(&format!("X/{i}/a.jpg"), &noise(i, 3000));
        place.put(&format!("Y/{i}/a.jpg"), &noise(i + 300, 3000));
        place.put(&format!("Z/{i}/a.jpg"), &noise(i, 3000));
        place.put(&format!("Z/{i}/b.jpg"), &noise(i + 300, 3000));
    }
    place.put("X/Trip/own.jpg", &noise(9298, 3000));
    place.put("Y/Trip/own.jpg", &noise(9299, 3000));
    let b = bench(&place, &[SLOW_LOOKS]);
    b.server.scan(&b.owner);
    assert_eq!(b.count(OK), 1202);
    // The scan lists them in the order of their rows.
    let x_first = "SELECT (SELECT id FROM dirs WHERE name=CAST('X' AS BLOB))
        <(SELECT id FROM dirs WHERE name=CAST('Y' AS BLOB))";
    let (first, second) = match b.count(x_first) {
        1 => ("X", "Y"),
        _ => ("Y", "X"),
    };
    let listed = format!(
        "SELECT count(*) FROM dirs WHERE walked=1 AND generation=2 AND name=CAST('{first}' AS BLOB)"
    );
    b.start_scan();
    b.until("the first folder is listed", |c| n(c, &listed) == 1);
    let root = place.root();
    let to = format!("{first}/Trip 2019");
    std::fs::rename(root.join(second).join("Trip"), root.join(&to)).unwrap();
    b.settled();
    assert_eq!(b.count(OK), 1202, "every file is known at its new place");
    let mark = b.mark(first);
    assert_ne!(mark["mark"], "whole", "own.jpg is nowhere else: {mark}");
}

/// The same while the files are read: every folder is listed by then.
#[test]
fn a_move_by_somebody_else_during_the_reading_is_found_by_the_pass() {
    let place = Place::new();
    for i in 0..60u64 {
        place.put(&format!("X/{i}/a.jpg"), &noise(i, 200_000));
        place.put(&format!("Z/{i}/a.jpg"), &noise(i, 200_000));
    }
    place.put("Keep/b.jpg", &noise(99, 3000));
    let b = bench(
        &place,
        &[
            ("office_mb_per_s=1000000", "office_mb_per_s=8"),
            ("other_mb_per_s=1000000", "other_mb_per_s=8"),
        ],
    );
    b.start_scan();
    b.until("the reading", |c| {
        n(
            c,
            "SELECT count(*) FROM runs WHERE phase='full' AND bytes_read>0",
        ) > 0
    });
    std::fs::rename(place.root().join("X"), place.root().join("Keep/X")).unwrap();
    b.settled();
    let read = "SELECT count(*) FROM files WHERE status='ok' AND full_hash IS NOT NULL";
    assert_eq!(
        b.count(read),
        120,
        "files of the moved folder are not known"
    );
}

#[test]
fn a_rename_by_the_app_during_the_reading_leaves_no_file_unread() {
    let place = Place::new();
    for i in 0..60u64 {
        place.put(&format!("X/{i}/a.jpg"), &noise(i, 200_000));
        place.put(&format!("Z/{i}/a.jpg"), &noise(i, 200_000));
    }
    let b = bench(
        &place,
        &[
            ("office_mb_per_s=1000000", "office_mb_per_s=8"),
            ("other_mb_per_s=1000000", "other_mb_per_s=8"),
        ],
    );
    b.start_scan();
    b.until("the reading", |c| {
        n(
            c,
            "SELECT count(*) FROM runs WHERE phase='full' AND bytes_read>0",
        ) > 0
    });
    b.rename();
    // (A file it came to in the very moment of the rename is read by the pass.)
    b.settled();
    let read = "SELECT count(*) FROM files WHERE status='ok' AND full_hash IS NOT NULL";
    assert_eq!(
        b.count(read),
        120,
        "files of the renamed folder were not read"
    );
}

/// A folder that may not be opened in one scan: its files are not gone, they were not read.
#[test]
fn files_below_a_folder_that_cannot_be_read_are_not_gone() {
    let place = Place::new();
    place.put("X/a.jpg", &noise(1, 5000));
    place.put("X/Trip/in/own.jpg", &noise(2, 5000));
    place.put("X/Trip/in/a.jpg", &noise(3, 5000));
    place.put("Z/a.jpg", &noise(1, 5000));
    place.put("Z/b.jpg", &noise(3, 5000));
    let config = place.config(&fix::safety_extra(""));
    place.scan(&config);
    let mode = |m| {
        let at = place.root().join("X/Trip");
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
    };
    mode(0o000);
    let conn = place.scan(&config);
    let below = "SELECT count(*) FROM files WHERE status='no_permission' AND full_hash IS NULL";
    let (gone, not_read) = (n(&conn, GONE_ON_DISK), n(&conn, below));
    let found = n(&conn, "SELECT count(*) FROM groups WHERE kind='file'");
    // Once more: nothing has changed.
    let conn = place.scan(&config);
    let again = (n(&conn, GONE_ON_DISK), n(&conn, below));
    mode(0o755);
    let conn = place.scan(&config);
    assert_eq!((gone, not_read), (0, 2), "nobody looked below X/Trip");
    assert_eq!(found, 1, "a file that was not read is no copy");
    assert_eq!(again, (0, 2));
    assert_eq!(n(&conn, OK), 5, "read again when it can be");
    // Deleted for real, it is gone.
    std::fs::remove_dir_all(place.root().join("X/Trip")).unwrap();
    let conn = place.scan(&config);
    assert_eq!(n(&conn, GONE_ON_DISK), 2);
}
