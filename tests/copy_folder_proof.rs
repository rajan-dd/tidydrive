//! CARRIED item 1 of T1b (planning AE SHOULD 6): a folder a copy job made is its own only by the
//! device and inode written down before it got its name. The program dies after the folder's
//! making is written down and before it is named; someone makes an empty folder at that name
//! in the meantime. At the next start the job never takes that folder as its own: its own
//! arrives under the next free name, and the other folder stays as it was. Made-up names only
//! (file 13).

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

/// The failpoint where the program dies: after the making is written down, before the name.
/// (The fail-first run on the code before T1b-2 used `make_new_folder:1`, its own step there.)
const POINT: &str = "copy_folder:1";

#[test]
fn an_empty_folder_someone_made_at_the_name_is_never_taken_as_the_jobs_own() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 300));
    place.put("Keep/notes.txt", &noise(2, 100));
    let port = free_port();
    let (path, _config) = config_file(&place, "data", port, "", &safety_extra(""));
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
    let point = std::env::var("PROOF_POINT").unwrap_or_else(|_| POINT.to_string());
    let mut server = launch(&path, port, &[("TIDYDRIVE_FAILPOINT", point)]);
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let plan = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let id = run.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    // Someone makes an empty folder at the name in the meantime.
    std::fs::create_dir(place.root().join("Keep/Trip 2019")).unwrap();
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let end = Instant::now() + Duration::from_secs(60);
    let job: Value = loop {
        let j = server.get(&format!("/api/files/jobs/{id}"), &owner).json();
        if matches!(j["state"].as_str(), Some("done" | "stopped" | "failed")) {
            break j;
        }
        assert!(Instant::now() < end, "{j}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(job["state"], "done", "{job}");
    let other: Vec<_> = std::fs::read_dir(place.root().join("Keep/Trip 2019"))
        .unwrap()
        .collect();
    assert!(
        other.is_empty(),
        "the other folder stays as it was: {other:?}"
    );
    assert_eq!(
        std::fs::read(place.root().join("Keep/Trip 2019 (2)/a.jpg")).unwrap(),
        noise(1, 300)
    );
}
