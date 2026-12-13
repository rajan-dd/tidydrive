//! The words after a crash inside an Undo (3c must-fix, safety 3b item 5; T1b-2): the program
//! dies inside the Undo of a made folder, after the folder went into the Safe Bin. At the next
//! start the History line says it is that Undo, in Undo's own words, not "a clean-up ... 0
//! files had been moved"; the made line counts as undone; no line says the records disagreed.
//! Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn a_crash_inside_the_undo_of_a_made_folder_leaves_true_words() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 300));
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let wait_up = |server: &Server| {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                Instant::now() < end,
                "{}",
                std::fs::read_to_string(&server.log).unwrap()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut server = launch(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "after_rename:1".into())],
    );
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let plan = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "new_folder", "to": {"place": "archive", "rel": hex_of(b"Photos")}, "name": hex_of(b"Day 1")})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let made = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(made.code, 200, "{}", String::from_utf8_lossy(&made.body));
    let seq = made.json()["seq"].as_i64().unwrap();
    assert!(place.root().join("Photos/Day 1").is_dir());
    // The Undo: the program dies right after the folder's rename into the Safe Bin.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string())
    }));
    let end = Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !place.root().join("Photos/Day 1").exists(),
        "it went to the Safe Bin"
    );
    drop(server);
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let _ = server.get("/api/history", &owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let texts: Vec<(String, String)> = conn
        .prepare("SELECT kind,text FROM history ORDER BY seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let moved: Vec<&String> = texts
        .iter()
        .filter(|(k, _)| k == "moved")
        .map(|(_, t)| t)
        .collect();
    assert_eq!(moved.len(), 1, "{texts:?}");
    assert!(moved[0].contains("undid making"), "{}", moved[0]);
    assert!(!moved[0].contains("0 files"), "{}", moved[0]);
    assert!(moved[0].contains("Put back"), "{}", moved[0]);
    assert!(
        texts.iter().all(|(_, t)| !t.contains("disagreed")),
        "{texts:?}"
    );
    let done = tidydrive::safe::ops::undo::undone_map(&conn).unwrap();
    assert!(
        matches!(done.get(&seq), Some(None)),
        "the made line counts as undone: {:?}",
        done.get(&seq)
    );
}
