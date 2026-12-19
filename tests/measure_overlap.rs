//! Code review of group 2, NIT 14, carried (planning AY; group 3 T7): a measurement, not a check.
//! OVERLAP: the Plan of a move of 4,700 files while a move job of 9,999 other files waits. The
//! overlap rule compares the new Plan's paths with every path the waiting job holds; before
//! group 3 that was every pair (about 10^8 `within` calls), at the Plan, the press and under the
//! lock. The same Plan with no job waiting is the floor.
//!
//! Ignored in the gate; run by hand with `cargo test --release --features testing --test
//! measure_overlap -- --ignored --nocapture --test-threads 1`. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::time::Instant;
use tidydrive::access::Seen;
use tidydrive::places::Ctx;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::web_safe::{Access, Caller};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn env_n(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore]
fn plan_of_4700_while_a_job_of_9999_waits() {
    let n = env_n("BUSY_N", 9_999);
    let m = env_n("PLAN_N", 4_700);
    let place = Place::new();
    for i in 0..n {
        place.put(&format!("Old/{i:05}.txt"), &noise(i as u64, 64));
    }
    for i in 0..m {
        place.put(&format!("Other/{i:05}.txt"), &noise(200_000 + i as u64, 64));
    }
    place.put("New/keep.txt", &noise(9, 64));
    place.put("Dest/keep.txt", &noise(10, 64));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let seen: Seen = tidydrive::access::seen(&conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &conn,
        config: &config,
        root_id: tidydrive::scan::root_id(&conn, &config).unwrap(),
        seen: &seen,
    };
    let other: Request = serde_json::from_value(json!({
        "action": "move",
        "things": (0..m).map(|i| rel(&format!("Other/{i:05}.txt"))).collect::<Vec<_>>(),
        "to": rel("Dest"),
    }))
    .unwrap();
    let t = Instant::now();
    let (_, plan) = engine.plan_files(&conn, &cx, &other).unwrap();
    let floor = t.elapsed().as_secs_f64();
    assert_eq!(plan.problem, "", "{plan:?}");
    // A move job of n things, pressed and left waiting (no worker runs it).
    let busy: Request = serde_json::from_value(json!({
        "action": "move",
        "things": (0..n).map(|i| rel(&format!("Old/{i:05}.txt"))).collect::<Vec<_>>(),
        "to": rel("New"),
    }))
    .unwrap();
    let (id, plan) = engine.plan_files(&conn, &cx, &busy).unwrap();
    match engine
        .run_files(&conn, &cx, id, &plan.button, None)
        .unwrap()
    {
        Ran::Job(_) => {}
        Ran::Done { .. } => panic!("a move of {n} is a job"),
    }
    let t = Instant::now();
    let (_, plan) = engine.plan_files(&conn, &cx, &other).unwrap();
    let with_job = t.elapsed().as_secs_f64();
    assert_eq!(plan.problem, "", "nothing overlaps: {plan:?}");
    // And one that does overlap is still refused, in the job's words.
    let over: Request = serde_json::from_value(json!({
        "action": "move",
        "things": [rel("Old/00042.txt")],
        "to": rel("Dest"),
    }))
    .unwrap();
    let (_, plan) = engine.plan_files(&conn, &cx, &over).unwrap();
    assert!(plan.problem.contains("Wait for the move"), "{plan:?}");
    println!(
        "OVERLAP busy_things={n} plan_things={m} plan_alone={floor:.2}s plan_with_job={with_job:.2}s"
    );
}

/// Code review of round 2, NIT 9 (group 3 T7): UNDO_PRESS, the press of the Undo of a move of
/// 4,700 files back into one folder, whose names are all asked free; before group 3 that folder
/// was read and searched once per thing.
#[test]
#[ignore]
fn undo_press_of_a_move_of_4700_back_into_one_folder() {
    let m = env_n("PLAN_N", 4_700);
    let place = Place::new();
    for i in 0..m {
        place.put(&format!("Other/{i:05}.txt"), &noise(300_000 + i as u64, 64));
    }
    place.put("Dest/keep.txt", &noise(10, 64));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let seen: Seen = tidydrive::access::seen(&conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &conn,
        config: &config,
        root_id: tidydrive::scan::root_id(&conn, &config).unwrap(),
        seen: &seen,
    };
    let req: Request = serde_json::from_value(json!({
        "action": "move",
        "things": (0..m).map(|i| rel(&format!("Other/{i:05}.txt"))).collect::<Vec<_>>(),
        "to": rel("Dest"),
    }))
    .unwrap();
    let (id, plan) = engine.plan_files(&conn, &cx, &req).unwrap();
    let job = match engine
        .run_files(&conn, &cx, id, &plan.button, None)
        .unwrap()
    {
        Ran::Job(j) => j,
        Ran::Done { .. } => panic!("a move of {m} is a job"),
    };
    engine
        .run_files_job(&conn, &place.gate(&config), job)
        .unwrap();
    let seq: i64 = conn
        .query_row("SELECT seq FROM file_jobs WHERE id=?1", [job], |r| r.get(0))
        .unwrap();
    let t = Instant::now();
    let words = engine
        .undo_action(&conn, &tidydrive::safe::Who::Owner, seq)
        .unwrap();
    let press = t.elapsed().as_secs_f64();
    println!("UNDO_PRESS things={m} press={press:.2}s ({words})");
}
