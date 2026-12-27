//! What a family member is offered is what the Plan and the run take; a line of a job goes to the
//! person whose job it was (review of the join, 25 Dec).
#![allow(dead_code, unused_imports)]
mod common;
#[path = "common/family.rs"]
mod home_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;
use common::*;
use home_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::time::Duration;

fn conn(h: &Home) -> rusqlite::Connection {
    tidydrive::db::open(&h.config.db_path()).unwrap()
}
fn dir(h: &Home, path: &str) -> i64 {
    let c = conn(h);
    let root = tidydrive::scan::root_id(&c, &h.config).unwrap();
    tidydrive::db::dir_at(&c, root, path.as_bytes())
        .unwrap()
        .unwrap()
}
fn old(h: &Home, path: &str) {
    let then = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(h.place.root().join(path))
        .unwrap()
        .set_modified(then)
        .unwrap();
}
fn plan(h: &Home, who: &str, path: &str) -> Reply {
    h.post(
        "/api/cleanup/plan",
        who,
        &json!({"ask": {"kind":"folder","dir": dir(h, path)}, "days": 30}).to_string(),
    )
}
fn press(h: &Home, who: &str, p: &Value) -> Reply {
    h.post(
        "/api/cleanup/run",
        who,
        &json!({"plan": p["id"], "confirm": p["button"], "typed": "MOVE"}).to_string(),
    )
}
#[test]
fn a_plan_does_not_promise_files_of_a_shared_folder_inside() {
    let h = home(
        &[
            ("Kids/Asha/Spare/a.jpg", 1),
            ("Kids/Asha/Spare/Common/b.jpg", 2),
            ("Shared/Best/a.jpg", 1),
            ("Shared/Best/b.jpg", 2),
        ],
        &[],
    );
    for f in [
        "Kids/Asha/Spare/a.jpg",
        "Kids/Asha/Spare/Common/b.jpg",
        "Shared/Best/a.jpg",
        "Shared/Best/b.jpg",
    ] {
        old(&h, f);
    }
    assert_eq!(
        h.post(
            "/api/people/shared",
            &h.sam,
            r#"{"folders":["Shared","Kids/Asha/Spare/Common"]}"#
        )
        .code,
        200
    );
    h.scan(&h.sam);
    assert_eq!(
        h.post(
            "/api/main/set",
            &h.sam,
            &json!({"dir": dir(&h,"Shared/Best"),"main":true}).to_string()
        )
        .code,
        200
    );
    let pl = plan(&h, &h.asha, "Kids/Asha/Spare");
    let _run = press(&h, &h.asha, &pl.json());
    assert!(h.has("Kids/Asha/Spare/Common/b.jpg"));
    assert_eq!(pl.json()["files"], 1);
}
/// Asha is removed while her move runs; a new Asha gets the name.
#[test]
fn a_job_of_one_removed_is_not_told_under_the_next_of_that_name() {
    let mut files: Vec<(String, u64)> = (0..201)
        .map(|i| (format!("Kids/Asha/New/{i:03}.jpg"), i + 1))
        .collect();
    files.push(("Kids/Asha/Keep/k.jpg".into(), 999));
    files.push(("Kids/Mira/k.jpg".into(), 998));
    let h = home(&listed(&files), &slow("move_job:30"));
    let paths: Vec<String> = files[..201].iter().map(|f| f.0.clone()).collect();
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let ran = h.act(&h.asha, put("move", &refs, "Kids/Asha/Keep"));
    assert_eq!(ran.code, 200, "{}", text(&ran));
    let id = ran.json()["job"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let people = h.get("/api/people", &h.sam).json();
    let pid = people["people"][0]["id"].clone();
    assert_eq!(
        h.post(
            "/api/people/remove",
            &h.sam,
            &json!({"id": pid}).to_string()
        )
        .code,
        200
    );
    let new = h.server.person(&h.sam, "Asha", "family", &["Kids/Mira"]);
    let _j = h.ended(&h.sam, id);
    let lines = json!(h.history(&new)).to_string();
    assert!(!lines.contains("Keep"), "{lines}");
}
#[test]
fn what_can_move_is_what_the_plan_takes() {
    let h = home(
        &[
            ("Kids/Asha/a.jpg", 1),
            ("Shared/Best/a.jpg", 1),
            ("Shared/Old/a.jpg", 1),
            ("Kids/Ravi/r.jpg", 5),
        ],
        &[],
    );
    for f in ["Kids/Asha/a.jpg", "Shared/Best/a.jpg", "Shared/Old/a.jpg"] {
        old(&h, f);
    }
    h.scan(&h.sam);
    assert_eq!(
        h.post(
            "/api/main/set",
            &h.sam,
            &json!({"dir": dir(&h,"Shared/Best"),"main":true}).to_string()
        )
        .code,
        200
    );
    let mut bad = vec![];
    for f in ["Kids/Asha", "Shared/Old"] {
        let p = h
            .get(&format!("/api/tree/{}/proof", dir(&h, f)), &h.asha)
            .json();
        let top = p["topOfCopy"]["id"].as_i64();
        if p["canMove"] == true
            && let Some(t) = top
        {
            let r = h.post(
                "/api/cleanup/plan",
                &h.asha,
                &json!({"ask":{"kind":"folder","dir":t},"days":30}).to_string(),
            );
            if r.code != 200 {
                bad.push(f);
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
fn login(s: &Server, name: &str, pass: &str) -> String {
    let r = s.post(
        "/api/login",
        "",
        &json!({"name": name, "password": pass}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    r.header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}
/// The merge of the person called Ravi is refused at a restart, after that name went to Mira.
#[test]
fn a_job_refused_at_a_restart_is_not_told_under_another_persons_name() {
    let place = Place::new();
    place.put("Kids/Ravi/a/x.txt", &noise(7, 3000));
    place.put("Kids/Ravi/b/y.txt", &noise(8, 3000));
    place.put("Kids/Other/o.txt", &noise(9, 3000));
    let (mut server, config) = serve_root(
        &place,
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[("TIDYDRIVE_FAILPOINT", "copy_new_file:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Kids/Ravi"]);
    let _mira = server.person(&owner, "Mira", "family", &["Kids"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let plan = server.post("/api/copy/plan", &ravi,
        &json!({"kind": "merge", "dir": id("Kids/Ravi/a"), "other": id("Kids/Ravi/b"), "days": 30}).to_string()).json();
    let r = server.post(
        "/api/copy/run",
        &ravi,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    while server.child.try_wait().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let port = server.port;
    drop(server);
    // As /api/people/save does it, before the program takes the job up again.
    for (old, new, folders) in [
        ("Ravi", "Ravi K", "[\"Kids/Other\"]"),
        ("Mira", "Ravi", "[\"Kids\"]"),
    ] {
        let pid: i64 = conn
            .query_row("SELECT id FROM people WHERE name=?1", [old], |r| r.get(0))
            .unwrap();
        tidydrive::safe::history::named_now(&conn, pid, new).unwrap();
        conn.execute(
            "UPDATE people SET name=?2, folders=?3 WHERE id=?1",
            rusqlite::params![pid, new, folders],
        )
        .unwrap();
    }
    drop(conn);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let server = launch(&place.dir.path().join("data.toml"), port, &[]);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let owner = server.login();
    let pid = plan["id"].as_i64().unwrap();
    let j = server.wait_for(&owner, &format!("/api/copy/jobs/{pid}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    assert_eq!(j["state"], "stopped", "{j}");
    let mira = login(&server, "Ravi", "Mira's long password");
    let h = server.get("/api/history", &mira).json().to_string();
    assert!(!h.contains("took it up again"), "{h}");
}
