//! Planning AY 1 and AY 3: measurements, not checks.
//! - MOVE_JOB: a move job of 9,999 files (the most one Plan takes, short of 10,000), its run's
//!   time: before AY 1 the job read its whole row and Plan before every thing.
//! - PLAN_NAMES: the Plan of a move of 4,700 files into a folder of 5,000 names, all taken:
//!   before AY 3 every free name was looked for in a set of the folder's names made again.
//!
//! Ignored in the gate; run by hand with `cargo test --release --features testing --test
//! measure_moves -- --ignored --nocapture --test-threads 1`. Made-up names only (file 13).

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
fn move_job_of_9999_files_and_plan_of_4700_into_5000_names() {
    let n = env_n("MOVE_N", 9_999);
    let m = env_n("PLAN_N", 4_700);
    let there = env_n("THERE_N", 5_000);
    let place = Place::new();
    for i in 0..n {
        place.put(&format!("Old/{i:05}.txt"), &noise(i as u64, 64));
    }
    for i in 0..there {
        place.put(&format!("Full/{i:05}.txt"), &noise(100_000 + i as u64, 64));
    }
    place.put("New/keep.txt", &noise(9, 64));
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
    // PLAN_NAMES: m things whose names are all taken in Full.
    let req: Request = serde_json::from_value(json!({
        "action": "move",
        "things": (0..m).map(|i| rel(&format!("Old/{i:05}.txt"))).collect::<Vec<_>>(),
        "to": rel("Full"),
    }))
    .unwrap();
    let t = Instant::now();
    let (_, plan) = engine.plan_files(&conn, &cx, &req).unwrap();
    let plan_time = t.elapsed().as_secs_f64();
    assert_eq!(plan.problem, "", "{plan:?}");
    println!("PLAN_NAMES things={m} names_there={there} plan={plan_time:.2}s");
    // MOVE_JOB: n things into New.
    let req: Request = serde_json::from_value(json!({
        "action": "move",
        "things": (0..n).map(|i| rel(&format!("Old/{i:05}.txt"))).collect::<Vec<_>>(),
        "to": rel("New"),
    }))
    .unwrap();
    let (id, plan) = engine.plan_files(&conn, &cx, &req).unwrap();
    let job = match engine
        .run_files(&conn, &cx, id, &plan.button, None)
        .unwrap()
    {
        Ran::Job(j) => j,
        other => panic!("a job: {other:?}"),
    };
    let t = Instant::now();
    engine
        .run_files_job(&conn, &place.gate(&config), job)
        .unwrap();
    let run_time = t.elapsed().as_secs_f64();
    let state: String = conn
        .query_row("SELECT state FROM file_jobs WHERE id=?1", [job], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "done");
    println!("MOVE_JOB things={n} run={run_time:.2}s");
}
