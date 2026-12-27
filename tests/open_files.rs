//! A service starts with room for 1,024 open files. More chosen files than that must still give
//! a Plan, a run and a zip; more chosen folders than can be held open must be refused in plain
//! words, with nothing changed. Here the room is 400, so that few things are enough.
//! Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use rustix::process::{Resource, Rlimit, setrlimit};
use safe_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROOM: u64 = 400;
const MANY: usize = 600;

/// The server takes over this program's limits.
fn little_room() {
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(ROOM),
            maximum: Some(ROOM),
        },
    )
    .unwrap();
}

fn world() -> (Place, Server, String) {
    little_room();
    let place = Place::new();
    for i in 0..MANY {
        place.put(&format!("Photos/{i:04}.jpg"), &noise(i as u64, 40));
        place.put(&format!("Trips/{i:04}/a.jpg"), &noise(i as u64, 50));
    }
    std::fs::create_dir_all(place.root().join("Later")).unwrap();
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    (place, server, owner)
}

fn thing(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn files(folder: &str) -> Vec<Value> {
    (0..MANY)
        .map(|i| thing(&format!("{folder}/{i:04}.jpg")))
        .collect()
}

fn text(r: &running::Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn plan(server: &Server, owner: &str, ask: Value) -> running::Reply {
    server.post("/api/files/plan", owner, &ask.to_string())
}

fn run(server: &Server, owner: &str, route: &str, id: &str, plan: &Value) {
    let ran = server.post(
        route,
        owner,
        &json!({id: plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", text(&ran));
    let Some(id) = ran.json()["job"].as_i64() else {
        return;
    };
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let j = server.get(&format!("/api/files/jobs/{id}"), owner).json();
        match j["state"].as_str() {
            Some("done") => return,
            Some("stopped" | "failed") => panic!("{j}"),
            _ => assert!(Instant::now() < end, "{j}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn count(place: &Place, folder: &str) -> usize {
    std::fs::read_dir(place.root().join(folder))
        .unwrap()
        .count()
}

#[test]
fn more_files_than_can_be_open_are_copied_moved_deleted_and_zipped() {
    let (place, server, owner) = world();
    let zip = server.post(
        "/api/zip",
        &owner,
        &json!({"things": files("Photos")}).to_string(),
    );
    assert_eq!(zip.code, 200, "{}", text(&zip));
    let token = zip.json()["token"].as_str().unwrap().to_string();
    let sent = server.get(&format!("/api/zip/{token}"), &owner);
    assert_eq!(sent.code, 200);
    let last = format!("{:04}.jpg", MANY - 1);
    assert!(
        sent.body.windows(last.len()).any(|w| w == last.as_bytes()),
        "the last file is in the zip"
    );

    for (action, from, left) in [("copy", "Photos", MANY), ("move", "Photos", 0)] {
        let to = format!("Later/{action}");
        std::fs::create_dir_all(place.root().join(&to)).unwrap();
        let p = plan(
            &server,
            &owner,
            json!({"action": action, "things": files(from), "to": thing(&to)}),
        );
        assert_eq!(p.code, 200, "{action}: {}", text(&p));
        run(&server, &owner, "/api/files/run", "id", &p.json());
        assert_eq!(count(&place, &to), MANY, "{action}");
        assert_eq!(count(&place, from), left, "{action}");
    }
    server.scan(&owner);
    let p = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": files("Later/copy")}, "days": 30}).to_string(),
    );
    assert_eq!(p.code, 200, "delete: {}", text(&p));
    run(&server, &owner, "/api/cleanup/run", "plan", &p.json());
    assert_eq!(count(&place, "Later/copy"), 0);
    assert_eq!(count(&place, "Later/move"), MANY);
}

#[test]
fn more_folders_than_can_be_open_are_refused_in_plain_words() {
    let (place, server, owner) = world();
    let folders: Vec<Value> = (0..MANY).map(|i| thing(&format!("Trips/{i:04}"))).collect();
    let words = tidydrive::places::TOO_MANY_OPEN;
    let p = plan(
        &server,
        &owner,
        json!({"action": "move", "things": folders, "to": thing("Later")}),
    );
    assert_eq!(p.code, 409, "{}", text(&p));
    assert!(text(&p).contains(words), "{}", text(&p));
    let zip = server.post("/api/zip", &owner, &json!({"things": folders}).to_string());
    assert_eq!(zip.code, 409, "{}", text(&zip));
    assert!(text(&zip).contains(words), "{}", text(&zip));
    assert_eq!(count(&place, "Trips"), MANY);
    // The room is free again: a smaller choice goes through.
    let p = plan(
        &server,
        &owner,
        json!({"action": "move", "things": folders[..50], "to": thing("Later")}),
    );
    assert_eq!(p.code, 200, "{}", text(&p));
}
