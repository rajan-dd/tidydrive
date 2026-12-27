//! Planning AM: "Take the second names out again" builds its delete Plan on the server from the
//! copy's id (never a list sent up by the page, so no 256 KB cap is in the way): the one delete
//! path (an ordinary `Ask::Things`), owner only, every F6 check at the Plan, under the lock and
//! at each move; the answer carries counts, notes and at most the first 100 things, never the
//! whole list; a big one runs as the delete job. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

const COPY: i64 = 901;
const INTO: &str = "Drives/Cam/2026-12-12/DCIM";

/// `n` Archive files and, as a copy with second names leaves them, a second name of each in the
/// copy's folder; the copy's record of them, as `drive_copy::link` writes it.
fn world(n: usize) -> (Place, Server, tidydrive::config::Config, String) {
    let place = Place::new();
    for i in 0..n {
        place.put(&format!("Photos/{i:05}.jpg"), &noise(i as u64, 300));
    }
    place.put("Kids/Asha/note.txt", &noise(7, 100));
    std::fs::create_dir_all(place.root().join(INTO)).unwrap();
    for i in 0..n {
        std::fs::hard_link(
            place.root().join(format!("Photos/{i:05}.jpg")),
            place.root().join(format!("{INTO}/IMG_{i:05}.jpg")),
        )
        .unwrap();
    }
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let now = tidydrive::db::now();
    conn.execute(
        "INSERT INTO drive_copies(id,scan,drive,part,label,path,who,state,target,created,finished,files,bytes)
         VALUES(?1,0,'7e57d71e','sdc1','Cam','/x','Sam','done',?2,?3,?3,0,0)",
        rusqlite::params![COPY, INTO.as_bytes().to_vec(), now],
    )
    .unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    for i in 0..n {
        let path = format!("{INTO}/IMG_{i:05}.jpg");
        let m = std::fs::metadata(place.root().join(&path)).unwrap();
        conn.execute(
            "INSERT INTO drive_copy_links(copy,n,path,named,dev,ino,state,at)
             VALUES(?1,?2,?3,?4,?5,?6,'linked',?7)",
            rusqlite::params![
                COPY,
                i as i64,
                path.as_bytes().to_vec(),
                format!("Photos/{i:05}.jpg").into_bytes(),
                m.dev() as i64,
                m.ino() as i64,
                now
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    (place, server, config, owner)
}

fn take_out(server: &Server, cookie: &str) -> running::Reply {
    server.post(
        &format!("/api/drives/copy/{COPY}/names/out"),
        cookie,
        &json!({"days": 30}).to_string(),
    )
}

fn run(server: &Server, cookie: &str, plan: &Value) -> running::Reply {
    server.post(
        "/api/cleanup/run",
        cookie,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    )
}

fn names_left(place: &Place, n: usize) -> usize {
    (0..n)
        .filter(|i| place.root().join(format!("{INTO}/IMG_{i:05}.jpg")).exists())
        .count()
}

/// AM 1, 2 and 4: the route is the owner's; family and both kinds of viewer are refused and
/// nothing changes. The owner's answer is the delete Plan with its counts and at most the first
/// 100 things, never the whole list; its run is the delete's.
#[test]
fn the_take_out_is_the_owners_and_its_answer_is_the_plan_not_the_list() {
    let n = 150;
    let (place, server, _config, owner) = world(n);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Ravi", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    for (who, cookie) in [
        ("family", &family),
        ("viewer of everything", &viewer_all),
        ("viewer of some", &viewer_some),
    ] {
        let r = take_out(&server, cookie);
        assert_eq!(r.code, 403, "{who}: {}", String::from_utf8_lossy(&r.body));
    }
    assert_eq!(names_left(&place, n), n);
    let r = take_out(&server, &owner);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    assert_eq!(plan["count"], n as i64, "{plan}");
    assert_eq!(plan["gone"], 0, "{plan}");
    assert_eq!(plan["ask"], "things");
    assert_eq!(plan["itemsCount"], n as i64);
    assert!(plan["items"].as_array().unwrap().len() <= 100);
    assert!(plan.get("things").is_none(), "never the whole list: {plan}");
    assert!(
        plan["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["role"] == "second_name"),
        "{plan}"
    );
    // Family may not run the owner's Plan either: it is not there for them.
    assert_eq!(run(&server, &family, &plan).code, 409);
    let ran = run(&server, &owner, &plan);
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(names_left(&place, n), 0);
    for i in 0..n {
        // The file stays under its other name (its second name waits in the Safe Bin).
        assert_eq!(
            std::fs::read(place.root().join(format!("Photos/{i:05}.jpg"))).unwrap(),
            noise(i as u64, 300)
        );
    }
}

/// AM 4: a name made since the Plan (planning X1, F6 under the lock): the run is refused
/// whole and nothing moves.
#[test]
fn names_changed_between_the_plan_and_the_run_are_refused_under_the_lock() {
    let n = 5;
    let (place, server, _config, owner) = world(n);
    let plan = take_out(&server, &owner).json();
    assert_eq!(plan["count"], n as i64, "{plan}");
    std::fs::create_dir_all(place.root().join("Elsewhere")).unwrap();
    std::fs::hard_link(
        place.root().join("Photos/00002.jpg"),
        place.root().join("Elsewhere/third name.jpg"),
    )
    .unwrap();
    let ran = run(&server, &owner, &plan);
    assert_eq!(ran.code, 409, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(names_left(&place, n), n, "nothing moved");
}

/// AM 4 and 3: 10,000 second names through the route end to end: one Plan made by the server,
/// pressed, run as the delete job, every name gone and every file still under its other name.
/// The times are printed for the cover (TAKE_OUT_ROUTE n= plan= run=).
#[test]
fn ten_thousand_second_names_through_the_route() {
    let n: usize = std::env::var("TAKE_OUT_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000);
    let (place, server, config, owner) = world(n);
    let t = Instant::now();
    let r = take_out(&server, &owner);
    let plan_time = t.elapsed();
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    assert_eq!(plan["count"], n as i64);
    assert!(
        r.body.len() < 256 * 1024,
        "the answer is small: {}",
        r.body.len()
    );
    let t = Instant::now();
    let pressed = run(&server, &owner, &plan);
    assert_eq!(
        pressed.code,
        200,
        "{}",
        String::from_utf8_lossy(&pressed.body)
    );
    let id = pressed.json()["job"]
        .as_i64()
        .unwrap_or_else(|| panic!("a job: {}", String::from_utf8_lossy(&pressed.body)));
    let end = Instant::now() + Duration::from_secs(900);
    let job = loop {
        let j = server.get(&format!("/api/files/jobs/{id}"), &owner).json();
        if matches!(j["state"].as_str(), Some("done" | "stopped" | "failed")) {
            break j;
        }
        assert!(Instant::now() < end, "{j}");
        std::thread::sleep(Duration::from_millis(200));
    };
    let run_time = t.elapsed();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(names_left(&place, n), 0);
    assert_eq!(
        std::fs::read(place.root().join("Photos/00000.jpg")).unwrap(),
        noise(0, 300),
        "the file stays under its other name"
    );
    let stored: i64 = tidydrive::db::open(&config.db_path())
        .unwrap()
        .query_row(
            "SELECT length(body) FROM cleanup_plans WHERE id=?1",
            [plan["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    println!(
        "TAKE_OUT_ROUTE n={n} plan={:.2}s answer={} bytes plan_body={} bytes run={:.2}s",
        plan_time.as_secs_f64(),
        r.body.len(),
        stored,
        run_time.as_secs_f64()
    );
}

/// Safety NIT 8 of 3a (T1b-2): the records Copy to Archive keeps by path follow a rename of
/// the copy's folder, so "Take the second names out again" still finds every name there.
#[test]
fn a_copys_records_follow_a_rename_of_its_folder() {
    let n = 4;
    let (place, server, config, owner) = world(n);
    let plan = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "rename", "things": [{"place": "archive", "rel": hex_of(b"Drives/Cam")}], "name": hex_of(b"Camera")})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert!(
        place
            .root()
            .join("Drives/Camera/2026-12-12/DCIM/IMG_00000.jpg")
            .is_file()
    );
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let link: Vec<u8> = conn
        .query_row(
            "SELECT path FROM drive_copy_links WHERE copy=?1 AND n=0",
            [COPY],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        link,
        b"Drives/Camera/2026-12-12/DCIM/IMG_00000.jpg".to_vec()
    );
    let r = take_out(&server, &owner);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let out = r.json();
    assert_eq!(out["count"], n as i64, "{out}");
    assert_eq!(out["gone"], 0, "{out}");
}
