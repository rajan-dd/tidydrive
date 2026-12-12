//! The 3b panel fix round, routes (reviews/stage-3b; planning, handover 12 section Z):
//! - security 2: /api/cleanup/plan takes a body as big as /api/files/plan, and a body too big
//!   is said in words;
//! - safety 6: while a delete runs inside the request, no file action may start over, into or
//!   above what it holds.
//!
//! Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::io::Write;
use std::time::{Duration, Instant};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

#[test]
fn security_2_a_delete_plan_takes_a_big_body_and_says_a_too_big_one_in_words() {
    let place = Place::new();
    for i in 0..200 {
        place.put(&format!("Spare/{i:03}.txt"), &noise(200 + i, 50));
    }
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    // 200 things, about 12 KB: a Plan, not a refusal of the body.
    let things: Vec<Value> = (0..200)
        .map(|i| rel(&format!("Spare/{i:03}.txt")))
        .collect();
    let body = json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string();
    assert!(body.len() > 4096);
    let r = server.post("/api/cleanup/plan", &owner, &body);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["files"], 200);
    // Over 256 KiB: plain words, not the framework's own.
    let huge =
        json!({"ask": {"kind": "things", "things": vec![rel(&"x".repeat(200)); 1400]}, "days": 30})
            .to_string();
    assert!(huge.len() > 256 * 1024);
    let r = server.post("/api/cleanup/plan", &owner, &huge);
    assert_eq!(r.code, 400, "{}", String::from_utf8_lossy(&r.body));
    let words = r.json()["error"].as_str().unwrap().to_string();
    assert!(words.starts_with("Too many"), "{words}");
}

#[test]
fn safety_6_nothing_starts_over_into_or_above_a_running_delete() {
    let place = Place::new();
    for i in 0..6 {
        place.put(&format!("Old notes/{i}.txt"), &noise(40 + i as u64, 2000));
    }
    place.put("Keep/notes.txt", &noise(3, 100));
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        // Each move into the Safe Bin waits, so the delete is still running below.
        &[("TIDYDRIVE_SLOW", "bin_move:3000".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    // The whole folder: one item, which waits 3 s before its move.
    let things = vec![rel("Old notes")];
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        )
        .json();
    let body = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let host = server.host();
    let port = server.port;
    let cookie = owner.clone();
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
    std::thread::sleep(Duration::from_millis(600));
    // Into, at and above what the delete holds: each Plan says to wait, nothing is made.
    let wait = "Wait for the move to the Safe Bin to finish.";
    for req in [
        json!({"action": "new_folder", "to": rel("Old notes"), "name": hex_of(b"Day 1")}),
        json!({"action": "rename", "things": [rel("Old notes")], "name": hex_of(b"Older notes")}),
        json!({"action": "move", "things": [rel("Keep/notes.txt")], "to": rel("Old notes")}),
    ] {
        let p = server.post("/api/files/plan", &owner, &req.to_string());
        assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
        assert_eq!(p.json()["problem"], wait, "{req}");
    }
    // Elsewhere is free.
    let free = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "new_folder", "to": rel("Keep"), "name": hex_of(b"Day 1")}).to_string(),
    );
    assert_eq!(
        free.json()["problem"],
        "",
        "{}",
        String::from_utf8_lossy(&free.body)
    );
    let answer = run.join().unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(!place.root().join("Old notes/Day 1").exists());
    // After the delete, nothing says to wait for it any more (the folder itself is in the
    // Safe Bin now, so the Plan says that instead).
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let p = server.post(
            "/api/files/plan",
            &owner,
            &json!({"action": "new_folder", "to": rel("Old notes"), "name": hex_of(b"Day 1")})
                .to_string(),
        );
        let words = String::from_utf8_lossy(&p.body).into_owned();
        if !words.contains(wait) {
            break;
        }
        assert!(
            Instant::now() < end,
            "still held after the delete ended: {words}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
