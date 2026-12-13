//! Planning ruling on T1a (a): the free space is looked at again before EACH file of a copy,
//! not only at the Plan and the count. Space that runs low part-way (TIDYDRIVE_FAKE_FREE, a
//! test build's way to pretend) stops the job cleanly: in words, with no part-file left, what
//! was copied staying, and its one History line saying so. Its own test program, as it sets
//! the environment of the process. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::json;
use server::hex_of;
use tidydrive::places::Ctx;
use tidydrive::safe::Who;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::web_safe::{Access, Caller};

#[test]
fn space_that_runs_low_part_way_stops_the_copy_cleanly() {
    let place = Place::new();
    for i in 0..800 {
        place.put(&format!("Old/Many/{i:03}.txt"), &noise(i, 64));
    }
    place.put("Keep/x", b"x");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    let seen = tidydrive::access::seen(&conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &conn,
        config: &config,
        root_id,
        seen: &seen,
    };
    let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let req: Request = serde_json::from_value(
        json!({"action": "copy", "things": [rel("Old/Many")], "to": rel("Keep")}),
    )
    .unwrap();
    let (id, plan) = engine.plan_files(&conn, &cx, &req).unwrap();
    assert_eq!(plan.problem, "");
    let Ran::Job(id) = engine
        .run_files(&conn, &cx, id, &plan.button, None)
        .unwrap()
    else {
        panic!("a copy is a job")
    };
    let log = config.data_dir.join("jobs").join(format!("{id}.log"));
    std::thread::scope(|s| {
        s.spawn(|| {
            let conn = tidydrive::db::open(&config.db_path()).unwrap();
            engine
                .run_files_job(&conn, &place.gate(&config), id)
                .unwrap();
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::fs::read_to_string(&log)
            .unwrap_or_default()
            .matches("\"made\":{")
            .count()
            < 5
        {
            assert!(std::time::Instant::now() < end, "no copy was made");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // 1 GiB and 10 bytes free: less than a 64-byte file and the 1 GiB kept free.
        // SAFETY: this test program has this one test; nothing else reads the environment.
        unsafe { std::env::set_var("TIDYDRIVE_FAKE_FREE", ((1i64 << 30) + 10).to_string()) };
    });
    let job = engine
        .files_job(
            &conn,
            &Who::Owner,
            id,
            Some(tidydrive::safe::ops::view::ListPage {
                offset: 0,
                limit: 5000,
            }),
        )
        .unwrap()
        .unwrap();
    assert_eq!(job["state"], "failed", "{job}");
    let made = job["lists"]["total"]["copied"].as_u64().unwrap() as usize;
    assert!((5..800).contains(&made), "{made}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains("Then it stopped: the disk is nearly full (1.07 GB free). What was copied stays and can be undone."),
        "{message}"
    );
    assert_eq!(
        std::fs::read_dir(place.root().join("Keep/Many"))
            .unwrap()
            .count(),
        made
    );
    let parts: Vec<_> = tree(&place)
        .into_keys()
        .filter(|p| String::from_utf8_lossy(p).contains(".tidydrive-part-"))
        .collect();
    assert!(parts.is_empty(), "{parts:?}");
    let lines: i64 = conn
        .query_row(
            "SELECT count(*) FROM history WHERE kind='copied_to' AND json_extract(detail,'$.job')=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(lines, 1);
    assert!(job["seq"].is_i64());
    assert_eq!(job["canUndo"], true, "{job}");
}
