//! T1b carried item 4: a delete whose run ends with an error part-way lets go of its hold on the
//! folders at once (as it does at its end and after a stop), so a merge or a file action there
//! is not told to wait for a move that is no longer going on; what it moved is in the Safe Bin's
//! books. Its own file: it sets the test build's failstep for the whole test process.
//! Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::json;
use server::hex_of;
use tidydrive::safe::Who;
use tidydrive::safe::plan::Ask;

#[test]
fn a_delete_that_ends_with_an_error_lets_go_of_its_hold() {
    let place = Place::new();
    place.put("Box/one.txt", &noise(1, 3000));
    place.put("Box/two.txt", &noise(2, 3100));
    place.put("Notes/n.txt", &noise(3, 3200));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let ask: Ask = serde_json::from_value(json!({"kind": "things", "things": [
        {"place": "archive", "rel": hex_of(b"Box/one.txt")},
        {"place": "archive", "rel": hex_of(b"Box/two.txt")},
    ]}))
    .unwrap();
    let plan = engine.plan(&conn, &Who::Owner, &ask, 30).unwrap();
    // The test build plays an error after the first move.
    unsafe { std::env::set_var("TIDYDRIVE_FAILSTEP", "delete_run_error:1") };
    let out = engine.run(&conn, &Who::Owner, &plan.id, &plan.body.button);
    unsafe { std::env::remove_var("TIDYDRIVE_FAILSTEP") };
    assert!(out.is_err(), "the run ended with an error: {out:?}");
    let state: String = conn
        .query_row(
            "SELECT state FROM cleanup_plans WHERE id=?1",
            [&plan.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(state, "running", "the hold is let go");
    assert_eq!(
        tidydrive::safe::ops::overlap::delete_holds(&conn, &[b"Box".to_vec()]).unwrap(),
        None,
        "nothing waits for it"
    );
    // What moved before the error is in the Safe Bin's books.
    let binned: i64 = conn
        .query_row(
            "SELECT count(*) FROM bin_items WHERE state='in_bin'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(binned, 1);
    assert!(!place.root().join("Box/one.txt").exists());
    assert!(place.root().join("Box/two.txt").exists());
}
