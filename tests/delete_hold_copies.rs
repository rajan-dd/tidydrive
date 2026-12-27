//! The 3b design review round 2, NIT G (safety 6 of section Z): while a delete runs inside its
//! request, a copy into a Main folder (or a merge) and a Copy to Archive may not start over,
//! into or above what it holds. These reach the two copy-side calls of the hold
//! (`copy::run::start_copy`, `drive_copy::start_copy`). Made-up names only (file 13).

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use drive_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::io::Write;
use std::time::Duration;

const WAIT: &str = "Wait for the move to the Safe Bin to finish.";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

/// Plans a delete of `path` and runs it in a thread; the hook makes its one move wait 4 s, so
/// it is running when this returns.
fn hold(server: &Server, owner: &str, path: &str) -> std::thread::JoinHandle<String> {
    let plan = server.post(
        "/api/cleanup/plan",
        owner,
        &json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let body = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let host = server.host();
    let port = server.port;
    let cookie = owner.to_string();
    let run = std::thread::spawn(move || {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let text = format!(
            "POST /api/cleanup/run HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(text.as_bytes()).unwrap();
        let mut all = String::new();
        std::io::Read::read_to_string(&mut s, &mut all).unwrap();
        all
    });
    std::thread::sleep(Duration::from_millis(700));
    run
}

fn words(r: &Reply) -> String {
    serde_json::from_slice::<Value>(&r.body)
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| String::from_utf8_lossy(&r.body).into_owned())
}

#[test]
fn a_copy_into_a_main_folder_does_not_start_into_a_running_delete() {
    let place = Place::new();
    place.put("Main/a.bin", &noise(1, 1200));
    place.put("Old PC/a.bin", &noise(1, 1200));
    place.put("Old PC/letter.txt", &noise(2, 900));
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "bin_move:4000".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = |path: &str| -> i64 {
        let top = server.get("/api/tree/0", &owner).json();
        top["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == path)
            .unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    let (main, old) = (id("Main"), id("Old PC"));
    assert_eq!(
        server
            .post(
                "/api/main/set",
                &owner,
                &json!({"dir": main, "main": true}).to_string()
            )
            .code,
        200
    );
    let plan = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "gather", "dir": old, "other": main}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    // The delete holds Main, which the copy writes into.
    let run = hold(&server, &owner, "Main");
    let go = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(go.code, 409, "{}", words(&go));
    assert_eq!(words(&go), WAIT);
    assert!(run.join().unwrap().starts_with("HTTP/1.1 200"));
    assert!(!place.root().join("Main/From Old PC").exists());
}

#[test]
fn a_copy_to_archive_does_not_start_into_a_running_delete() {
    let place = Place::new();
    place.put("Drives/notes.txt", &noise(3, 500));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    put_on(&drive, "Cam/0.jpg", &noise(4, 800));
    let socket = place.dir.path().join("drives.sock");
    let _helper = helper_saying(&socket, &drive, 1000);
    let port = free_port();
    let (path, _config) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let server = launch(
        &path,
        port,
        &[
            ("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string()),
            ("TIDYDRIVE_SLOW", "bin_move:4000".into()),
        ],
    );
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    server.scan(&owner);
    let plan = server.post(
        "/api/drives/plan",
        &owner,
        &json!({"part": "7e57d71e7e57d71e_fde44e5888ba"}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert!(
        plan["target"].as_str().unwrap().starts_with("Drives/"),
        "{plan}"
    );
    // The delete holds Drives, above the folder the copy makes.
    let run = hold(&server, &owner, "Drives");
    let go = server.post(
        "/api/drives/copy",
        &owner,
        &json!({"id": plan["id"]}).to_string(),
    );
    assert_eq!(go.code, 409, "{}", words(&go));
    assert_eq!(words(&go), WAIT);
    assert!(run.join().unwrap().starts_with("HTTP/1.1 200"));
}
