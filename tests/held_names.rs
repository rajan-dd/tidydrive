//! What family read of a thing that is held, and at the end of a copy: never the name of a place
//! out of their sight.
mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tidydrive::safe::Who;
use tidydrive::safe::back::Target;

const DAY: i64 = 86_400;

fn up(server: &Server) {
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", server.port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// An older thing of Photos whose kept copy is in the owner's folder Other. Other is merged into
/// Keep under the name Other, and that is undone. The kept copy is changed: the thing is held.
/// Asha has Photos and Keep, never Other. Neither the Safe Bin page nor Put back may name it.
#[test]
fn a_held_thing_does_not_name_the_kept_copys_place_to_family() {
    let mira = noise(50, 3000);
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    place.put("Keep/Old/IMG_1.jpg", &mira);
    place.put("Other/Trip/Mira.jpg", &mira);
    place.put("Other/f0.bin", &noise(2, 1000));
    place.put("Photos/Mira.jpg", &mira);
    place.put("Photos/y.txt", &noise(3, 1000));
    let now = chrono::Utc::now().timestamp();
    let old = fix::plant_binned(
        &place,
        &[b"Photos/Mira.jpg"],
        &[Some(b"Other/Trip/Mira.jpg")],
        30,
        now - 10,
    );
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &fix::safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = fix::engine(&config);
    clock.set(now);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
    let (keep, other) = (dir("Keep"), dir("Other"));
    let (id, plan) = engine
        .plan_merge(&conn, &Who::Owner, keep, other, Some("Other"), 30)
        .unwrap();
    engine
        .start_copy(&conn, &Who::Owner, id, &plan.button)
        .unwrap();
    engine.run_copy_queue(&conn, &place.gate(&config)).unwrap();
    engine.undo_merge(&conn, &Who::Owner, id).unwrap();
    place.put("Other/Trip/Mira.jpg", b"changed");
    for d in 0..33 {
        clock.set(now + d * DAY);
        engine.purge_due().unwrap();
    }
    let (held, keeper): (String, Vec<u8>) = conn
        .query_row(
            "SELECT held,keeper FROM bin_items WHERE batch=?1",
            [&old.batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    eprintln!("held: {held}; keeper: {}", String::from_utf8_lossy(&keeper));
    let asha = fix::known_family(&conn, &["Photos", "Keep"]);
    let back = match engine.put_back(&asha, Target::Item(&old.batch, 0)) {
        Ok(o) => format!("{} {:?}", o.text, o.not_back),
        Err(e) => e.to_string(),
    };
    conn.execute("DELETE FROM people", []).unwrap();
    let server = launch(&path, port, &[]);
    up(&server);
    let sam = server.login();
    let asha = server.person(&sam, "Asha", "family", &["Photos", "Keep"]);
    let page = server.get("/api/safebin", &asha).json();
    assert_eq!(page["items"][0]["path"], "Photos/Mira.jpg", "{page}");
    assert!(
        !page.to_string().contains("Other/Trip"),
        "page: {}",
        page["items"][0]["held"]
    );
    assert!(!back.contains("Other/Trip"), "put back: {back}");
}

/// The end words of a job name a file of the folder that went. A folder hidden since is not named
/// to the person whose job it was: not on the job's card, and not in History.
#[test]
fn the_file_without_attributes_is_not_named_when_its_folder_is_hidden_since() {
    let place = Place::new();
    place.put("Kids/Asha/K/k.jpg", &noise(1, 1000));
    place.put("Kids/Asha/A/Diary/a.jpg", &noise(2, 3000));
    fix::set_xattr(
        &place.root().join("Kids/Asha/A/Diary/a.jpg"),
        "user.DOSATTRIB",
        b"0x2",
    );
    let env = [("TIDYDRIVE_FAILSTEP", "copy_detail:1".to_string())];
    let (server, config) = serve_root(&place, "", &fix::safety_extra(""), &env);
    let sam = server.login();
    server.scan(&sam);
    let asha = server.person(&sam, "Asha", "family", &["Kids/Asha"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
    let ask = json!({"kind": "merge", "dir": dir("Kids/Asha/K"), "other": dir("Kids/Asha/A"), "days": 30});
    let plan = server.post("/api/copy/plan", &asha, &ask.to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan: Value = plan.json();
    let press = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let run = server.post("/api/copy/run", &asha, &press.to_string());
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let at = format!("/api/copy/jobs/{}", plan["id"]);
    let job = server.wait_for(&asha, &at, |j| j["state"] == "done");
    assert!(
        job["message"].as_str().unwrap().contains("Diary/a.jpg"),
        "{job}"
    );
    conn.execute(
        "UPDATE roots SET hidden_prefixes=?1",
        [r#"["Kids/Asha/A/Diary","Kids/Asha/K/Diary"]"#],
    )
    .unwrap();
    let history = server.get("/api/history", &asha).json().to_string();
    let card = server.get(&at, &asha).json();
    assert!(!history.contains("Diary"), "History: {history}");
    assert!(
        !card.to_string().contains("Diary"),
        "card: {}",
        card["message"]
    );
}

/// The same for what a merge left that holds nothing: its words name the folder that stayed.
#[test]
fn a_held_empty_folder_does_not_name_the_place_of_its_twins_to_family() {
    let place = Place::new();
    place.put("Private/x.txt", &noise(1, 1000));
    place.put("Private/empty.txt", b"");
    place.put("Photos/Old/f1.bin", &noise(3, 1000));
    place.put("Photos/Old/empty.txt", b"");
    let now = chrono::Utc::now().timestamp();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &fix::safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = fix::engine(&config);
    clock.set(now);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
    let (id, plan) = engine
        .plan_merge(
            &conn,
            &Who::Owner,
            dir("Private"),
            dir("Photos/Old"),
            None,
            30,
        )
        .unwrap();
    engine
        .start_copy(&conn, &Who::Owner, id, &plan.button)
        .unwrap();
    engine.run_copy_queue(&conn, &place.gate(&config)).unwrap();
    std::fs::remove_file(place.root().join("Private/empty.txt")).unwrap();
    for d in 0..33 {
        clock.set(now + d * DAY);
        engine.purge_due().unwrap();
    }
    let server = launch(&path, port, &[]);
    up(&server);
    let sam = server.login();
    let asha = server.person(&sam, "Asha", "family", &["Photos"]);
    let page = server.get("/api/safebin", &asha).json();
    assert!(!page.to_string().contains("Private"), "{}", page["items"]);
}
