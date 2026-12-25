//! The five-fact rule (backlog 18, deploy 2): the fingerprint of a copy is kept for the copy and
//! for its source only while device, inode, size and both times are the same before and after
//! the read, in the journal, on the disk and in the row. Another program edits a file in each
//! gap, with the same size and its modified time put back. Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tidydrive::config::Config;

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";
const SIZE: usize = 5000;

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

/// Other bytes of the same size, and the modified time put back: only the change time tells.
fn change_inside(path: &Path, seed: u64) {
    let was = std::fs::metadata(path).unwrap();
    let mut f = std::fs::File::options().write(true).open(path).unwrap();
    f.write_all(&noise(seed, was.len() as usize)).unwrap();
    f.set_modified(was.modified().unwrap()).unwrap();
}

/// The stored fingerprint and status of the file `name` in the folder `dir`.
fn row(conn: &Connection, config: &Config, path: &str) -> (Option<Vec<u8>>, String) {
    let root_id = tidydrive::scan::root_id(conn, config).unwrap();
    let id = tidydrive::db::file_at(conn, root_id, path.as_bytes())
        .unwrap()
        .unwrap_or_else(|| panic!("{path} has no row"));
    conn.query_row(
        "SELECT full_hash,status FROM files WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn hash(path: &Path) -> Vec<u8> {
    blake3::hash(&std::fs::read(path).unwrap())
        .as_bytes()
        .to_vec()
}

struct Gap {
    /// The step the copy waits in, and the file another program edits there.
    step: &'static str,
    edits: Edits,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Edits {
    Nothing,
    Source,
    Copy,
}

/// One file is copied; the program waits 3 s in the gap, and the edit comes in the middle.
fn copied(gap: &Gap) -> (Place, Config, Connection, Server) {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, SIZE));
    place.put("Keep/notes.txt", b"notes");
    // The source is older than the clock's step, so its change time can be believed.
    std::thread::sleep(Duration::from_millis(2100));
    let slow = ("TIDYDRIVE_SLOW", format!("{}:3000", gap.step));
    let (server, config) = serve_env(&place, "data", "", SAFETY, &[slow]);
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_eq!(
        row(&conn, &config, "Photos/a.jpg").0,
        None,
        "alone: never read"
    );
    let plan = json!({"action": "copy", "things": [rel("Photos/a.jpg")], "to": rel("Keep")});
    let plan = server
        .post("/api/files/plan", &owner, &plan.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    let run = server.post("/api/files/run", &owner, &run.to_string());
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = run.json()["job"].as_i64().unwrap();
    // The part-file in its folder is the copy until it has its name.
    let end = Instant::now() + Duration::from_secs(60);
    let copy: PathBuf = loop {
        assert!(Instant::now() < end, "{}: no copy came", gap.step);
        let found = std::fs::read_dir(place.root().join("Keep"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| !p.ends_with("notes.txt"));
        if let Some(p) = found
            && std::fs::metadata(&p).is_ok_and(|m| m.len() == SIZE as u64)
        {
            break p;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    std::thread::sleep(Duration::from_millis(1000));
    let copy = if copy.exists() {
        copy
    } else {
        place.root().join("Keep/a.jpg")
    };
    match gap.edits {
        Edits::Nothing => {}
        Edits::Source => change_inside(&place.root().join("Photos/a.jpg"), 7),
        Edits::Copy => change_inside(&copy, 8),
    }
    server.wait_for(&owner, &format!("/api/files/jobs/{job}"), |j| {
        ["done", "failed"].contains(&j["state"].as_str().unwrap())
    });
    (place, config, conn, server)
}

#[test]
fn an_edit_in_any_gap_of_a_copy_leaves_no_wrong_fingerprint() {
    let gaps = [
        ("files_source_read", Edits::Source),
        ("files_read_back_look", Edits::Copy),
        ("files_named_look", Edits::Copy),
        ("copy_index", Edits::Copy),
        ("copy_index", Edits::Source),
    ];
    std::thread::scope(|s| {
        for (step, edits) in gaps {
            s.spawn(move || {
                let (place, config, conn, _server) = copied(&Gap { step, edits });
                for path in ["Photos/a.jpg", "Keep/a.jpg"] {
                    let (stored, _) = row(&conn, &config, path);
                    let real = hash(&place.root().join(path));
                    assert!(
                        stored.is_none_or(|h| h == real),
                        "{step}, {edits:?}: {path} has the fingerprint of something else"
                    );
                }
            });
        }
    });
}

/// Without an edit both have it at once, and nothing is read for it again.
#[test]
fn a_copy_and_its_source_get_the_fingerprint_that_was_read() {
    let (place, config, conn, _server) = copied(&Gap {
        step: "copy_index",
        edits: Edits::Nothing,
    });
    let real = hash(&place.root().join("Photos/a.jpg"));
    for path in ["Photos/a.jpg", "Keep/a.jpg"] {
        assert_eq!(row(&conn, &config, path).0, Some(real.clone()), "{path}");
    }
}

/// The source's row says something else than the file that was copied (it was changed after the
/// scan): the copy is right, the row is doubted, and a whole scan is owed at night.
#[test]
fn a_source_that_is_not_what_its_row_says_is_doubted() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, SIZE));
    place.put("Old/a.jpg", &noise(1, SIZE));
    place.put("Keep/notes.txt", b"notes");
    let (server, config) = serve_env(&place, "data", "", SAFETY, &[]);
    let owner = server.login();
    server.scan(&owner);
    change_inside(&place.root().join("Photos/a.jpg"), 9);
    std::thread::sleep(Duration::from_millis(2100));
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let plan = json!({"action": "copy", "things": [rel("Photos/a.jpg")], "to": rel("Keep")});
    let plan = server
        .post("/api/files/plan", &owner, &plan.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    let run = server.post("/api/files/run", &owner, &run.to_string());
    let job = run.json()["job"].as_i64().unwrap();
    let end = server.wait_for(&owner, &format!("/api/files/jobs/{job}"), |j| {
        ["done", "failed"].contains(&j["state"].as_str().unwrap())
    });
    assert_eq!(end["state"], "done", "{end}");
    let owed: i64 = conn
        .query_row(
            "SELECT count(*) FROM whole_owed WHERE why=?1 AND soon=0",
            [tidydrive::scan::owed::NOT_AS_THOUGHT],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owed, 1, "a whole scan at night");
    let pairs: i64 = conn
        .query_row(
            "SELECT count(*) FROM group_members m JOIN groups g ON g.id=m.group_id JOIN files f ON f.id=m.item_id
              WHERE g.kind='file' AND f.name=CAST('a.jpg' AS BLOB)
                AND f.dir_id=(SELECT id FROM dirs WHERE name=CAST('Old' AS BLOB))",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pairs, 0, "Old/a.jpg is no copy of it any more");
    assert_eq!(
        std::fs::metadata(place.root().join("Keep/a.jpg"))
            .unwrap()
            .size(),
        SIZE as u64
    );
}

/// The fresh rule: a file that TidyDrive copied itself is known however new it is, also after
/// the pass that lists its folder; one that another program made waits until it is old enough.
#[test]
fn a_copy_of_a_new_file_stays_known_after_the_pass() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, SIZE));
    place.put("Keep/notes.txt", b"notes");
    let new = std::fs::File::options()
        .write(true)
        .open(place.root().join("Photos/a.jpg"))
        .unwrap();
    let time = std::time::SystemTime::now() - Duration::from_secs(120);
    new.set_modified(time).unwrap();
    drop(new);
    std::thread::sleep(Duration::from_millis(2100));
    let (server, config) = serve_env(&place, "data", "", SAFETY, &[]);
    drop(server);
    let path = place.dir.path().join("data.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("fresh_minutes=0", "fresh_minutes=10");
    std::fs::write(&path, text).unwrap();
    let port = config.bind[0].port();
    let server = launch(&path, port, &[]);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_eq!(row(&conn, &config, "Photos/a.jpg").1, "fresh");
    let plan = json!({"action": "copy", "things": [rel("Photos/a.jpg")], "to": rel("Keep")});
    let plan = server
        .post("/api/files/plan", &owner, &plan.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    server.post("/api/files/run", &owner, &run.to_string());
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let over: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM settings WHERE key='pass_ended')
                    AND NOT EXISTS(SELECT 1 FROM settings WHERE key='findings_owed')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if over {
            break;
        }
        assert!(Instant::now() < end, "the pass");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        row(&conn, &config, "Keep/a.jpg").1,
        "ok",
        "TidyDrive's own copy"
    );
    assert_eq!(
        row(&conn, &config, "Photos/a.jpg").1,
        "fresh",
        "not its own"
    );
}

/// Another name of the file was renamed, so its change time is new: that is no reason to doubt
/// the index, and no whole scan is owed.
#[test]
fn a_source_whose_other_name_was_renamed_owes_no_whole_scan() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, SIZE));
    place.link("Photos/a.jpg", "Links/b.jpg");
    place.put("Keep/notes.txt", b"notes");
    let (server, config) = serve_env(&place, "data", "", SAFETY, &[]);
    let owner = server.login();
    server.scan(&owner);
    let run = |body: Value| {
        let plan = server
            .post("/api/files/plan", &owner, &body.to_string())
            .json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let run = server.post("/api/files/run", &owner, &run.to_string());
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        if let Some(job) = run.json()["job"].as_i64() {
            server.wait_for(&owner, &format!("/api/files/jobs/{job}"), |j| {
                ["done", "failed"].contains(&j["state"].as_str().unwrap())
            });
        }
    };
    run(json!({"action": "rename", "things": [rel("Links/b.jpg")], "name": hex_of(b"c.jpg")}));
    std::thread::sleep(Duration::from_millis(2100));
    run(json!({"action": "copy", "things": [rel("Photos/a.jpg")], "to": rel("Keep")}));
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let owed: i64 = conn
        .query_row("SELECT count(*) FROM whole_owed", [], |r| r.get(0))
        .unwrap();
    assert_eq!(owed, 0);
}
