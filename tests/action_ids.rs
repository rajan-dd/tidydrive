//! An action's number after the index is made again (3c must-fix, design 3b item 8; T1b-2):
//! the History file and the jobs' journals outlive the index, so a number is never given twice,
//! and a cut action never takes an older line or journal of its number as its own. Made-up
//! names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use tidydrive::places::Ctx;
use tidydrive::safe::Engine;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::web_safe::{Access, Caller};

fn rename(
    engine: &Engine,
    conn: &rusqlite::Connection,
    config: &tidydrive::config::Config,
    from: &str,
    to: &str,
) -> (i64, Value) {
    let seen = tidydrive::access::seen(conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn,
        config,
        root_id: tidydrive::scan::root_id(conn, config).unwrap(),
        seen: &seen,
    };
    let req: Request = serde_json::from_value(json!({
        "action": "rename",
        "things": [{"place": "archive", "rel": hex_of(from.as_bytes())}],
        "name": hex_of(to.as_bytes()),
    }))
    .unwrap();
    let (id, plan) = engine.plan_files(conn, &cx, &req).unwrap();
    let body: Value = conn
        .query_row("SELECT body FROM file_jobs WHERE id=?1", [id], |r| {
            r.get::<_, String>(0)
        })
        .map(|b| serde_json::from_str(&b).unwrap())
        .unwrap();
    match engine.run_files(conn, &cx, id, &plan.button, None).unwrap() {
        Ran::Done { .. } => {}
        other => panic!("instant: {other:?}"),
    }
    (id, body)
}

/// The index is made again from nothing; the History file and the journals stay. The next
/// action gets a number above every one used before.
fn made_again(place: &Place, config: &tidydrive::config::Config) -> rusqlite::Connection {
    for end in ["", "-wal", "-shm"] {
        let p = format!("{}{end}", config.db_path().display());
        let _ = std::fs::remove_file(p);
    }
    tidydrive::db::create(&config.db_path()).unwrap();
    place.scan(config)
}

#[test]
fn an_action_number_is_never_given_twice_after_the_index_is_made_again() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 300));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let (first, _) = rename(&engine, &conn, &config, "Photos/Trip 2019", "Trip 2020");
    drop(conn);
    let conn = made_again(&place, &config);
    let (engine, clock) = safe_kit::engine(&config);
    clock.set(tidydrive::db::now());
    engine.recover().unwrap();
    engine.recover_files(&conn).unwrap();
    let (second, _) = rename(&engine, &conn, &config, "Photos/Trip 2020", "Trip 2021");
    assert!(second > first, "{second} after {first}");
}

#[test]
fn a_cut_action_never_takes_an_older_line_of_its_number() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 300));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let t0 = tidydrive::db::now() - 600;
    clock.set(t0);
    let (first, body) = rename(&engine, &conn, &config, "Photos/Trip 2019", "Trip 2020");
    drop(conn);
    let conn = made_again(&place, &config);
    let (engine, clock) = safe_kit::engine(&config);
    clock.set(tidydrive::db::now());
    engine.recover().unwrap();
    // A new action of the same number, cut while running (as an older index could give it).
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,body,place_from,place_to,created,expires,started)
         VALUES(?1,'rename','{\"key\":\"owner\",\"name\":\"Sam\"}','running',?2,'archive','archive',?3,?4,?3)",
        rusqlite::params![first, body.to_string(), tidydrive::db::now(), tidydrive::db::now() + 3600],
    )
    .unwrap();
    engine.recover_instant(&conn).unwrap();
    let (state, seq): (String, Option<i64>) = conn
        .query_row(
            "SELECT state,seq FROM file_jobs WHERE id=?1",
            [first],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let old: i64 = conn
        .query_row(
            "SELECT seq FROM history WHERE json_extract(detail,'$.action_id')=?1",
            [first],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(seq, Some(old), "it never takes the older line ({state})");
    assert_ne!(state, "done", "nothing of it was done");
}
