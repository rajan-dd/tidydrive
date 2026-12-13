//! T1b, planning AK item 1: a measurement, not a check. "Take the second names out again" for
//! 10,000 names (the real case is 9,524): the delete Plan's time and size, and the run's time.
//! Ignored in the gate; run by hand with `cargo test --release --test measure_take_out -- --ignored
//! --nocapture`. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::json;
use server::hex_of;
use std::time::Instant;
use tidydrive::safe::Who;
use tidydrive::safe::plan::Ask;

#[test]
#[ignore]
fn take_out_of_ten_thousand_second_names() {
    let n: usize = std::env::var("TAKE_OUT_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000);
    let place = Place::new();
    // As a copy leaves them: the Archive's files, and their second names in the copy's folder.
    let copy = "Drives/Test Drive/2026-12-12/DCIM";
    for i in 0..n {
        place.put(&format!("Photos/{:05}.jpg", i), &noise(i as u64, 600));
    }
    for i in 0..n {
        place.link(
            &format!("Photos/{:05}.jpg", i),
            &format!("{copy}/IMG_{:05}.jpg", i),
        );
    }
    let config = place.config(&safety_extra(""));
    let t = Instant::now();
    let conn = place.scan(&config);
    let scan = t.elapsed();
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let things: Vec<_> = (0..n)
        .map(|i| {
            json!({"place": "archive", "rel": hex_of(format!("{copy}/IMG_{:05}.jpg", i).as_bytes())})
        })
        .collect();
    let request =
        json!({"ask": {"kind": "things", "things": things.clone()}, "days": 30}).to_string();
    let ask: Ask = serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
    let t = Instant::now();
    let plan = engine.plan(&conn, &Who::Owner, &ask, 30).unwrap();
    let plan_time = t.elapsed();
    let stored: i64 = conn
        .query_row(
            "SELECT length(body) FROM cleanup_plans WHERE id=?1",
            [&plan.id],
            |r| r.get(0),
        )
        .unwrap();
    let t = Instant::now();
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    let run_time = t.elapsed();
    assert_eq!(out.moved_items as usize, n, "{:?}", out.skipped.first());
    assert_eq!(out.second_names as usize, n);
    println!(
        "TAKE_OUT n={n} scan={:.1}s plan={:.2}s plan_body={} bytes request={} bytes run={:.2}s",
        scan.as_secs_f64(),
        plan_time.as_secs_f64(),
        stored,
        request.len(),
        run_time.as_secs_f64()
    );
}
