//! A big delete (planning, handover file 12 section W(b)): in 3b it ran inside the request; since
//! T1b-1 it runs as a delete job on the worker (planning AO), so these now go through the job.
//! The Plan and the manifest are on the disk before the first move, and a closed tab or a
//! dropped connection neither stops nor loses the run, which ends with its History line.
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

/// More than an instant delete takes, so it runs as a job (T1b-1; 6 in 3b).
const FILES: usize = 201;

fn place() -> Place {
    let place = Place::new();
    for i in 0..FILES {
        place.put(&format!("Old notes/{i}.txt"), &noise(40 + i as u64, 200));
    }
    place.put("Keep/notes.txt", &noise(3, 100));
    place
}

/// The files, each its own item of the batch.
fn ask() -> String {
    let things: Vec<Value> = (0..FILES)
        .map(
            |i| json!({"place": "archive", "rel": hex_of(format!("Old notes/{i}.txt").as_bytes())}),
        )
        .collect();
    json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string()
}

/// Every line of the one batch's manifest in the Safe Bin.
fn manifest(place: &Place) -> Vec<Value> {
    let bin = place.root().join(".tidydrive-safebin");
    let batch = std::fs::read_dir(&bin)
        .unwrap()
        .filter_map(|e| e.ok())
        .find(|e| e.path().join("manifest.jsonl").is_file())
        .expect("a batch with a manifest");
    std::fs::read_to_string(batch.path().join("manifest.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn planned_items(lines: &[Value]) -> std::collections::BTreeSet<i64> {
    lines
        .iter()
        .filter(|l| l["t"] == "item")
        .map(|l| l["n"].as_i64().unwrap())
        .collect()
}

#[test]
fn the_plan_and_the_manifest_are_on_the_disk_before_the_first_move() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        // Stopped dead just before the first rename into the Safe Bin.
        &[("TIDYDRIVE_FAILPOINT", "journal_write:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = server.post("/api/cleanup/plan", &owner, &ask());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let mut server = server;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.post(
            "/api/cleanup/run",
            &owner,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        )
    }));
    let end = Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Nothing moved yet, and everything that would is written down.
    for i in 0..FILES {
        assert!(place.root().join(format!("Old notes/{i}.txt")).is_file());
    }
    let lines = manifest(&place);
    assert_eq!(lines[0]["t"], "batch");
    assert_eq!(lines[0]["plan"], plan["id"]);
    assert_eq!(
        planned_items(&lines).len(),
        FILES,
        "every file of the Plan: {lines:?}"
    );
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (state, body): (String, String) = conn
        .query_row(
            "SELECT state,body FROM cleanup_plans WHERE id=?1",
            [plan["id"].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "running");
    assert!(body.contains("\"ask\":\"things\""), "{body}");
}

#[test]
fn a_dropped_connection_neither_stops_nor_loses_the_run() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        // Each move into the Safe Bin waits a little, so the client is gone long before the end.
        &[("TIDYDRIVE_SLOW", "bin_move:20".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = server.post("/api/cleanup/plan", &owner, &ask()).json();
    let body = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let host = server.host();
    {
        // The browser tab closes 400 ms into the run: the request is sent, the answer never read.
        let mut s = std::net::TcpStream::connect(("127.0.0.1", server.port)).unwrap();
        let text = format!(
            "POST /api/cleanup/run HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {owner}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(text.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        s.shutdown(std::net::Shutdown::Both).unwrap();
    }
    // Not finished when the client left.
    assert!(
        (0..FILES).any(|i| place.root().join(format!("Old notes/{i}.txt")).exists()),
        "the run was meant to be still going"
    );
    let conn = || tidydrive::db::open(&config.db_path()).unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    let line: (String, String) = loop {
        let got = conn()
            .query_row(
                "SELECT text,detail FROM history WHERE kind='moved' ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some(l) = got {
            break l;
        }
        assert!(Instant::now() < end, "no History line after the run");
        std::thread::sleep(Duration::from_millis(100));
    };
    let detail: Value = serde_json::from_str(&line.1).unwrap();
    assert_eq!(detail["files"], FILES as i64, "{}", line.0);
    for i in 0..FILES {
        assert!(!place.root().join(format!("Old notes/{i}.txt")).exists());
    }
    let lines = manifest(&place);
    assert_eq!(
        lines.iter().filter(|l| l["t"] == "moved").count(),
        FILES,
        "{lines:?}"
    );
    assert_eq!(lines.last().unwrap()["t"], "closed");
    let state: String = conn()
        .query_row(
            "SELECT state FROM cleanup_plans WHERE id=?1",
            [plan["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "ran");
    // It ran as a delete job (T1b-1), which ended done.
    // Its row ends just after its History line is written.
    let job = || -> String {
        conn()
            .query_row(
                "SELECT state FROM file_jobs WHERE action='delete' AND json_extract(result,'$.plan')=?1",
                [plan["id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
    };
    while job() == "running" && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(job(), "done");
}
