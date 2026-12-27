//! T11 of the file operations, N4 of the final review: the findings an action touched could not
//! be written, not even that they are off the pages. No page says meanwhile that a copy is there
//! which went. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::json;
use server::*;

const SLOW: (&str, &str) = ("TIDYDRIVE_SLOW", "pass_folder:10000,pass_findings:10000");

fn said(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// The findings the index has whose page can be opened, each with its count of copies.
fn findings(server: &Server, owner: &str, conn: &rusqlite::Connection) -> Vec<(i64, i64)> {
    let mut stmt = conn.prepare("SELECT id FROM groups ORDER BY id").unwrap();
    let ids: Vec<i64> = (stmt.query_map([], |r| r.get(0)).unwrap())
        .collect::<Result<_, _>>()
        .unwrap();
    ids.into_iter()
        .filter_map(|id| {
            let r = server.get(&format!("/api/finding/{id}"), owner);
            (r.code == 200).then(|| (id, r.json()["members"].as_i64().unwrap()))
        })
        .collect()
}

fn to_bin(server: &Server, owner: &str, path: &str) {
    let things = [json!({"place": "archive", "rel": hex_of(path.as_bytes())})];
    let ask = json!({"ask": {"kind": "things", "things": things}, "days": 30});
    let plan = server.post("/api/cleanup/plan", owner, &ask.to_string());
    assert_eq!(plan.code, 200, "{}", said(&plan));
    let plan = plan.json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let r = server.post("/api/cleanup/run", owner, &run.to_string());
    assert_eq!(r.code, 200, "{}", said(&r));
}

/// Neither before a stop of the program nor after it, until the pass has worked them out.
#[test]
fn findings_that_lost_a_copy_are_off_the_pages_also_when_the_index_cannot_say_so() {
    let place = Place::new();
    for path in ["Keep/two.jpg", "New/two.jpg"] {
        place.put(path, &noise(1, 3000));
    }
    for path in ["Keep/three.jpg", "New/three.jpg", "Old/three.jpg"] {
        place.put(path, &noise(2, 4000));
    }
    for path in ["Keep/other.jpg", "Old/other.jpg"] {
        place.put(path, &noise(3, 5000));
    }
    let fails = "part_findings:1+,lost_off:1+";
    let env = [
        ("TIDYDRIVE_FAILSTEP", fails.to_string()),
        (SLOW.0, SLOW.1.to_string()),
    ];
    let (mut server, config) = serve_env(&place, "data", "", &safety_extra(""), &env);
    let mut owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let before = findings(&server, &owner, &conn);
    let mut members: Vec<i64> = before.iter().map(|f| f.1).collect();
    members.sort();
    assert_eq!(members, [2, 2, 3], "{before:?}");
    to_bin(&server, &owner, "New/two.jpg");
    to_bin(&server, &owner, "New/three.jpg");
    let id_of = |path: &str| -> i64 {
        let file = tidydrive::db::file_at(&conn, 1, path.as_bytes()).unwrap();
        let sql = "SELECT group_id FROM group_members WHERE item_id=?1";
        conn.query_row(sql, [file], |r| r.get(0)).unwrap()
    };
    // The index has them still, and as they were.
    let (_, three) = (id_of("Keep/two.jpg"), id_of("Keep/three.jpg"));
    let other = id_of("Keep/other.jpg");
    for again in [false, true] {
        if again {
            // A stop: the memory of it is gone, and the next program looks for itself.
            let _ = server.child.kill();
            let _ = server.child.wait();
            let port = free_port();
            let (file, _) = config_file(&place, "data", port, "", &safety_extra(""));
            server = launch(&file, port, &env);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                assert!(std::time::Instant::now() < end, "the server did not start");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            owner = server.login();
        }
        assert_eq!(
            findings(&server, &owner, &conn),
            [(other, 2)],
            "again {again}"
        );
        let status = server.get("/api/progress", &owner).json();
        assert_eq!(status["late"], true, "{status}");
    }
    // An action beside it still works on the real list: then the pass puts them right.
    let _ = server.child.kill();
    let _ = server.child.wait();
    let port = free_port();
    let (file, _) = config_file(&place, "data", port, "", &safety_extra(""));
    server = launch(&file, port, &[]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end, "the server did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    owner = server.login();
    server.wait_for(&owner, "/api/progress", |p| p["late"] == false);
    assert_eq!(findings(&server, &owner, &conn), [(other, 2), (three, 2)]);
}

/// When the next action could write it, the memory of the failure is over and nothing stays off.
#[test]
fn an_action_that_goes_well_ends_the_doubt_of_one_that_did_not() {
    let place = Place::new();
    for path in ["Keep/three.jpg", "New/three.jpg", "Old/three.jpg"] {
        place.put(path, &noise(2, 4000));
    }
    for path in ["Keep/three b.jpg", "New/three b.jpg", "Old/three b.jpg"] {
        place.put(path, &noise(3, 5000));
    }
    // No folder is a whole copy of another one.
    for (n, dir) in ["Keep", "New", "Old"].into_iter().enumerate() {
        place.put(&format!("{dir}/own.jpg"), &noise(10 + n as u64, 6000));
    }
    let env = [
        (
            "TIDYDRIVE_FAILSTEP",
            "part_findings:1,lost_off:1".to_string(),
        ),
        (SLOW.0, SLOW.1.to_string()),
    ];
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), &env);
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let before = findings(&server, &owner, &conn);
    assert_eq!(before.len(), 2);
    to_bin(&server, &owner, "New/three.jpg");
    assert_eq!(findings(&server, &owner, &conn).len(), 1);
    to_bin(&server, &owner, "New/three b.jpg");
    let now: Vec<(i64, i64)> = before.iter().map(|f| (f.0, 2)).collect();
    assert_eq!(findings(&server, &owner, &conn), now);
}
