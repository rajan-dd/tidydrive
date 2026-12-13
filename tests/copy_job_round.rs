//! The group 2 fix round for the copy job (planning AX 4 and AX 6): a copy with "Inside" never
//! puts anything into a folder there that is left alone (asked at the Plan for the top folders,
//! at the count step for every folder it goes inside, before anything is written); and at the
//! copy step each folder things go into is asked again, so a folder left alone after the
//! count (a restart) gets nothing more. Made-up names only (file 13).

mod common;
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

fn planted() -> Place {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Photos/p{i}.jpg"), &noise(10 + i, 300));
        place.put(&format!("Photos/Old/o{i}.jpg"), &noise(20 + i, 300));
    }
    place.put("Backup/Photos/b.jpg", &noise(30, 300));
    place.put("Backup/Photos/Old/b.jpg", &noise(31, 300));
    place
}

fn leave_alone(config: &tidydrive::config::Config, path: &str) {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES(?1,?2,'tax papers','owner',1)",
        rusqlite::params![format!("l-{path}"), path.as_bytes().to_vec()],
    )
    .unwrap();
    tidydrive::marks::raise_version(&conn).unwrap();
}

fn plan(server: &Server, owner: &str) -> Value {
    let r = server.post(
        "/api/files/plan",
        owner,
        &json!({"action": "copy", "things": [rel("Photos")], "to": rel("Backup"),
                "taken": {"folder": "inside"}})
        .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

fn names_in(place: &Place, folder: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(place.root().join(folder))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// AX 6, at the Plan: the top folder it goes inside is left alone: the Plan says so and its
/// button is off.
#[test]
fn inside_a_top_folder_left_alone_is_refused_at_the_plan() {
    let place = planted();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    leave_alone(&config, "Backup/Photos");
    let p = plan(&server, &owner);
    assert!(
        p["problem"]
            .as_str()
            .unwrap_or_default()
            .contains("left alone"),
        "{p}"
    );
}

/// AX 6, at the count step: a folder deeper down that it goes inside is left alone: the whole
/// job is refused with its words before anything is written.
#[test]
fn inside_a_deeper_folder_left_alone_refuses_the_job_before_anything_is_written() {
    let place = planted();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    leave_alone(&config, "Backup/Photos/Old");
    let p = plan(&server, &owner);
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": p["id"], "confirm": p["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let id = ran.json()["job"].as_i64().expect("a job");
    let j = server.wait_for(&owner, &format!("/api/files/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    assert_eq!(j["state"], "failed", "{j}");
    assert!(j["message"].as_str().unwrap().contains("left alone"), "{j}");
    assert_eq!(names_in(&place, "Backup/Photos/Old"), vec!["b.jpg"]);
    assert_eq!(names_in(&place, "Backup/Photos"), vec!["Old", "b.jpg"]);
}

/// AX 4, at the copy step: the target is marked left alone after the count (the program stopped
/// and starts again at the copy step): nothing more goes into it, and the rest is left out with
/// the words why.
#[test]
fn a_folder_left_alone_after_the_count_gets_nothing_more() {
    let place = planted();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let up = || {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut server = launch(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "files_making:1".into())],
    );
    up();
    let owner = server.login();
    server.scan(&owner);
    let p = plan(&server, &owner);
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": p["id"], "confirm": p["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let id = ran.json()["job"].as_i64().expect("a job");
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    let before = names_in(&place, "Backup/Photos");
    leave_alone(&config, "Backup/Photos");
    let server = launch(&path, port, &[]);
    up();
    let owner = server.login();
    let j = server.wait_for(&owner, &format!("/api/files/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    assert!(
        j["message"]
            .as_str()
            .unwrap_or_default()
            .contains("left out")
            || j["skipped"].as_i64().unwrap_or(0) > 0,
        "{j}"
    );
    let after = names_in(&place, "Backup/Photos");
    let new: Vec<&String> = after
        .iter()
        .filter(|n| !before.contains(n) && !n.starts_with(".tidydrive-part"))
        .collect();
    assert!(
        new.is_empty(),
        "nothing new in the folder left alone: {new:?}"
    );
    assert_eq!(names_in(&place, "Backup/Photos/Old"), vec!["b.jpg"]);
}

/// Planning AX 5 (safety SHOULD 5): an Undo of a copy that moves only a part (one copy is open
/// in another program) says what went and what stayed, marks only that part undone, and History
/// offers Undo again for the rest.
#[test]
fn a_partial_undo_of_a_copy_says_so_and_the_rest_can_be_undone_again() {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Trip/t{i}.jpg"), &noise(40 + i, 300));
    }
    place.put("Keep/k.txt", &noise(50, 300));
    // The second thing of the Undo stays, as one open in another program in that instant.
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "bin_stays:2".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let p = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "copy", "things": [rel("Trip/t0.jpg"), rel("Trip/t1.jpg"), rel("Trip/t2.jpg")], "to": rel("Keep")})
            .to_string(),
    );
    assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
    let p = p.json();
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": p["id"], "confirm": p["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let ran = ran.json();
    if let Some(id) = ran["job"].as_i64() {
        server.wait_for(&owner, &format!("/api/files/jobs/{id}"), |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        });
    }
    for i in 0..3 {
        assert!(place.root().join(format!("Keep/t{i}.jpg")).exists());
    }
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let seq: i64 = conn
        .query_row(
            "SELECT seq FROM history WHERE kind='copied_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    let body = String::from_utf8_lossy(&undo.body).into_owned();
    assert_eq!(undo.code, 200, "{body}");
    let stayed: Vec<usize> = (0..3)
        .filter(|i| place.root().join(format!("Keep/t{i}.jpg")).exists())
        .collect();
    assert_eq!(stayed.len(), 1, "one stays: {stayed:?}");
    assert!(body.contains("in part"), "the answer: {body}");
    let text: String = conn
        .query_row(
            "SELECT text FROM history WHERE kind='moved' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        text.contains("stayed") && text.contains("in part"),
        "the line: {text}"
    );
    // History offers Undo again, for the rest.
    let h = server.get("/api/history", &owner).json();
    let row = h["lines"]
        .as_array()
        .or(h["rows"].as_array())
        .or(h.as_array())
        .unwrap()
        .iter()
        .find(|l| l["seq"] == seq)
        .cloned()
        .unwrap_or_else(|| panic!("{h}"));
    assert_eq!(row["undo"]["can"], true, "{row}");
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    for i in 0..3 {
        assert!(
            !place.root().join(format!("Keep/t{i}.jpg")).exists(),
            "the rest went"
        );
    }
}
