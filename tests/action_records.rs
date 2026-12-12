//! Stage 3b must-fix 2: a rename or move done on the disk is followed by every record kept by
//! path (the index row keeps its id, marks follow, `renames.jsonl` beside the Safe Bin), also
//! when its journal `did` line cannot be written; and an action whose History line was written
//! gets no second line at the next start, also when the program stopped before the job's row
//! and its journal said it ended. Made-up names only (file 13).

mod common;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn place() -> Place {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Old/a.jpg", b"aaaa");
    place.put("Old/0.jpg", b"bbbbb");
    place.put("Keep/notes.txt", &noise(3, 100));
    place
}

/// Plan, then run, as the page does; the run's answer.
fn act(server: &Server, cookie: &str, req: Value) -> Reply {
    let plan = server
        .post("/api/files/plan", cookie, &req.to_string())
        .json();
    server.post(
        "/api/files/run",
        cookie,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    )
}

fn lines_of(server: &Server, cookie: &str, kind: &str) -> Vec<Value> {
    server.get("/api/history", cookie).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == kind)
        .cloned()
        .collect()
}

fn renames_written(place: &Place) -> String {
    std::fs::read_to_string(place.root().join(".tidydrive-safebin/renames.jsonl"))
        .unwrap_or_default()
}

#[test]
fn a_rename_whose_did_line_cannot_be_written_is_still_followed_by_every_record() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_did_write:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let db = || tidydrive::db::open(&config.db_path()).unwrap();
    db().execute(
        "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','copy',?1,'owner',1)",
        [b"Photos/Trip 2019/a.jpg".to_vec()],
    )
    .unwrap();
    // A Safe Bin is there, so renames are written beside it.
    std::fs::create_dir_all(place.root().join(".tidydrive-safebin")).unwrap();
    let before = index::index_rows(&db());
    let folder_id = before[&b"Photos/Trip 2019".to_vec()].id;
    let file_id = before[&b"Photos/Trip 2019/a.jpg".to_vec()].id;
    let ran = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")}),
    );
    // The rename was done on the disk; the run says it stopped after it.
    assert!(place.root().join("Photos/Trip 2020").is_dir());
    assert_eq!(ran.code, 409, "{}", String::from_utf8_lossy(&ran.body));
    // Every record kept by path follows the rename.
    let after = index::index_rows(&db());
    assert_eq!(
        after.get(b"Photos/Trip 2020".as_slice()).map(|r| r.id),
        Some(folder_id),
        "the index row keeps its id at the new name"
    );
    assert_eq!(
        after
            .get(b"Photos/Trip 2020/a.jpg".as_slice())
            .map(|r| r.id),
        Some(file_id)
    );
    assert!(!after.contains_key(b"Photos/Trip 2019".as_slice()));
    let marked: Vec<u8> = db()
        .query_row("SELECT path FROM protect_marks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(marked, b"Photos/Trip 2020/a.jpg");
    let written = renames_written(&place);
    assert!(written.contains(&hex_of(b"Photos/Trip 2020")), "{written}");
    // One History line, and it can be undone.
    let lines = lines_of(&server, &owner, "renamed_to");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["undo"]["can"], true, "{}", lines[0]);
}

#[test]
fn a_move_whose_did_line_cannot_be_written_is_still_followed_by_every_record() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_did_write:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let db = || tidydrive::db::open(&config.db_path()).unwrap();
    let id = index::index_rows(&db())[&b"Old/a.jpg".to_vec()].id;
    let ran = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}),
    );
    assert_eq!(ran.code, 409, "{}", String::from_utf8_lossy(&ran.body));
    assert!(place.root().join("Keep/a.jpg").is_file());
    assert!(
        place.root().join("Old/0.jpg").is_file(),
        "it stopped after the first"
    );
    let rows = index::index_rows(&db());
    assert_eq!(rows.get(b"Keep/a.jpg".as_slice()).map(|r| r.id), Some(id));
    assert!(!rows.contains_key(b"Old/a.jpg".as_slice()));
    let lines = lines_of(&server, &owner, "moved_to");
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[test]
fn an_action_whose_history_line_was_written_gets_no_second_line_at_the_next_start() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        // The program stops dead right after the History line, before the job's row and its
        // journal say the action ended.
        &[("TIDYDRIVE_FAILPOINT", "files_ended:1".into())],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let mut server = server;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        act(
            &server,
            &owner,
            json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")}),
        )
    }));
    let end = Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(place.root().join("Photos/Trip 2020").is_dir());
    let server = launch(&path, port, &[]);
    let up = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < up);
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    let lines = lines_of(&server, &owner, "renamed_to");
    assert_eq!(lines.len(), 1, "one action, one line: {lines:?}");
    assert_eq!(lines[0]["undo"]["can"], true, "{}", lines[0]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (state, seq): (String, Option<i64>) = conn
        .query_row(
            "SELECT state,seq FROM file_jobs WHERE action='rename'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "done");
    assert_eq!(seq, lines[0]["seq"].as_i64());
}

#[test]
fn an_action_whose_ended_line_cannot_be_written_is_done_once() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_ended_write:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ran = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")}),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(ran.json()["text"], "Renamed to 'Trip 2020'.");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let state: String = conn
        .query_row(
            "SELECT state FROM file_jobs WHERE action='rename'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "done");
    assert_eq!(lines_of(&server, &owner, "renamed_to").len(), 1);
}

/// Panel 3b, safety 4: a part-way action whose History line was written, then a stop before its
/// row ended: the next start marks the row failed, with the line's words, not done.
#[test]
fn a_part_way_action_cut_after_its_history_line_ends_failed_with_its_words() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[
            ("TIDYDRIVE_FAILSTEP", "files_did_write:1".into()),
            ("TIDYDRIVE_FAILPOINT", "files_ended:1".into()),
        ],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let mut server = server;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        act(
            &server,
            &owner,
            json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}),
        )
    }));
    let end = Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let server = launch(&path, port, &[]);
    let up = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < up);
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    let lines = lines_of(&server, &owner, "moved_to");
    assert_eq!(lines.len(), 1, "{lines:?}");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (state, message): (String, String) = conn
        .query_row(
            "SELECT state,message FROM file_jobs WHERE action='move'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "failed");
    assert!(message.contains("then it stopped"), "{message}");
}
