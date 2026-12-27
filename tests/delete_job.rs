//! Delete as a job (T1b-1; the 3c must-fix of planning W(b); planning AO 1 to 6): a delete
//! bigger than an instant action (more than 200 things or files, or 1 GiB) is pressed in the
//! dialog as today and runs on the worker as a file job with progress and Stop, through the
//! one delete path. In the engine: the hour at the press, the hold from the press, the
//! checks at the start, a Stop while waiting. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::hex_of;
use safe_kit::*;
use serde_json::{Value, json};

/// One more than an instant delete takes.
const MANY: usize = 201;

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn place() -> Place {
    let place = Place::new();
    for i in 0..MANY {
        place.put(
            &format!("Old notes/{i:03}.txt"),
            &noise(100 + i as u64, 300),
        );
    }
    place.put("Keep/notes.txt", &noise(3, 100));
    place
}

fn left(place: &Place) -> usize {
    (0..MANY)
        .filter(|i| place.root().join(format!("Old notes/{i:03}.txt")).exists())
        .count()
}

/// AO 1: the Plan's hour is asked at the press, not at the job's start: a job pressed in time
/// runs after the hour has gone by; a Plan pressed after its hour is refused.
#[test]
fn the_plans_hour_is_asked_at_the_press() {
    let place = place();
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let t0 = tidydrive::db::now();
    clock.set(t0);
    let gate = place.gate(&config);
    let things: Vec<Value> = (0..MANY)
        .map(|i| rel(&format!("Old notes/{i:03}.txt")))
        .collect();
    let ask: tidydrive::safe::plan::Ask =
        serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
    let who = tidydrive::safe::Who::Owner;
    // Pressed in time; the worker comes to it two hours later.
    let a = engine.plan(&conn, &who, &ask, 30).unwrap();
    let id = match engine
        .press_delete(&conn, &who, &a.id, &a.body.button)
        .unwrap()
    {
        tidydrive::safe::ops::delete_job::Pressed::Job { id, .. } => id,
        tidydrive::safe::ops::delete_job::Pressed::Ran(_) => panic!("a job"),
    };
    clock.set(t0 + 7200);
    engine.run_files_job(&conn, &gate, id).unwrap();
    let state: String = conn
        .query_row("SELECT state FROM file_jobs WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "done");
    assert_eq!(left(&place), 0);
    // A Plan pressed after its hour: refused at the press, no job.
    for i in 0..MANY {
        place.put(
            &format!("Old notes/{i:03}.txt"),
            &noise(500 + i as u64, 300),
        );
    }
    let conn = place.scan(&config);
    let b = engine.plan(&conn, &who, &ask, 30).unwrap();
    clock.set(t0 + 7200 + 3601);
    let r = engine
        .press_delete(&conn, &who, &b.id, &b.body.button)
        .map(|_| ())
        .expect_err("refused")
        .downcast::<tidydrive::safe::Refusal>()
        .unwrap();
    assert!(r.text.contains("more than an hour old"), "{}", r.text);
    let jobs: i64 = conn
        .query_row(
            "SELECT count(*) FROM file_jobs WHERE state='waiting'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(jobs, 0);
}

/// AO 2: a delete job that waits for the worker holds its things from the press, both ways
/// with merges: a merge over them is refused in the job's words, and so is a second delete.
/// At its start the checks under the lock run again; a refusal ends the job in words and
/// nothing moves.
#[test]
fn a_waiting_delete_job_holds_from_the_press_and_is_checked_again_at_its_start() {
    let place = place();
    place.put("Other notes/000.txt", &noise(100, 300));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let gate = place.gate(&config);
    let things: Vec<Value> = (0..MANY)
        .map(|i| rel(&format!("Old notes/{i:03}.txt")))
        .collect();
    let ask: tidydrive::safe::plan::Ask =
        serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
    let who = tidydrive::safe::Who::Owner;
    let a = engine.plan(&conn, &who, &ask, 30).unwrap();
    let id = match engine
        .press_delete(&conn, &who, &a.id, &a.body.button)
        .unwrap()
    {
        tidydrive::safe::ops::delete_job::Pressed::Job { id, .. } => id,
        tidydrive::safe::ops::delete_job::Pressed::Ran(_) => panic!("a job"),
    };
    // A merge of Other notes into Old notes waits behind nothing, and is refused.
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root_id, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let (mid, merge) = engine
        .plan_merge(&conn, &who, dir("Old notes"), dir("Other notes"), None, 30)
        .unwrap();
    let r = engine
        .start_copy(&conn, &who, mid, &merge.button)
        .unwrap_err()
        .downcast::<tidydrive::safe::Refusal>()
        .unwrap();
    assert_eq!(r.text, "Wait for the move to the Safe Bin to finish.");
    // A second delete of one of them: refused at its Plan.
    let one: tidydrive::safe::plan::Ask =
        serde_json::from_value(json!({"kind": "things", "things": [rel("Old notes/000.txt")]}))
            .unwrap();
    let r = engine
        .plan(&conn, &who, &one, 30)
        .map(|_| ())
        .expect_err("refused")
        .downcast::<tidydrive::safe::Refusal>()
        .unwrap();
    assert_eq!(r.text, "Wait for the move to the Safe Bin to finish.");
    // Before the worker comes to it, a chosen file is written again: the check under the lock
    // at its start refuses the whole run, and nothing moves.
    place.put("Old notes/007.txt", &noise(999, 450));
    engine.run_files_job(&conn, &gate, id).unwrap();
    let (state, message): (String, String) = conn
        .query_row(
            "SELECT state,message FROM file_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "failed");
    assert!(message.contains("changed since"), "{message}");
    assert_eq!(left(&place), MANY);
    let plan_now: String = conn
        .query_row(
            "SELECT state FROM cleanup_plans WHERE id=?1",
            [&a.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(plan_now, "refused");
}

/// AO 4: a job stopped while it waits spends its Plan; nothing moves and no History line of a
/// move is written.
#[test]
fn a_job_stopped_while_it_waits_moves_nothing() {
    let place = place();
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let gate = place.gate(&config);
    let things: Vec<Value> = (0..MANY)
        .map(|i| rel(&format!("Old notes/{i:03}.txt")))
        .collect();
    let ask: tidydrive::safe::plan::Ask =
        serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
    let who = tidydrive::safe::Who::Owner;
    let a = engine.plan(&conn, &who, &ask, 30).unwrap();
    let id = match engine
        .press_delete(&conn, &who, &a.id, &a.body.button)
        .unwrap()
    {
        tidydrive::safe::ops::delete_job::Pressed::Job { id, .. } => id,
        tidydrive::safe::ops::delete_job::Pressed::Ran(_) => panic!("a job"),
    };
    engine.stop_files_job(&conn, &who, id).unwrap();
    engine.run_files_job(&conn, &gate, id).unwrap();
    let (state, message): (String, String) = conn
        .query_row(
            "SELECT state,message FROM file_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "stopped");
    assert_eq!(message, "Stopped before it began. Nothing was moved.");
    assert_eq!(left(&place), MANY);
    let plan_now: String = conn
        .query_row(
            "SELECT state FROM cleanup_plans WHERE id=?1",
            [&a.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(plan_now, "stopped");
    let moved: i64 = conn
        .query_row("SELECT count(*) FROM history WHERE kind='moved'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(moved, 0);
}

/// AO 5 and 6, the other side: a delete that ran to its end, with its History line, when the
/// program stopped before the job's row said so: at the next start the job ends done, with that
/// one line's words, and nothing more is written.
#[test]
fn a_run_that_ended_just_before_a_restart_ends_its_job_done() {
    let place = place();
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    let gate = place.gate(&config);
    let things: Vec<Value> = (0..MANY)
        .map(|i| rel(&format!("Old notes/{i:03}.txt")))
        .collect();
    let ask: tidydrive::safe::plan::Ask =
        serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
    let who = tidydrive::safe::Who::Owner;
    let a = engine.plan(&conn, &who, &ask, 30).unwrap();
    let id = match engine
        .press_delete(&conn, &who, &a.id, &a.body.button)
        .unwrap()
    {
        tidydrive::safe::ops::delete_job::Pressed::Job { id, .. } => id,
        tidydrive::safe::ops::delete_job::Pressed::Ran(_) => panic!("a job"),
    };
    engine.run_files_job(&conn, &gate, id).unwrap();
    // As if the program stopped after the run's History line and before the job's end.
    conn.execute(
        "UPDATE file_jobs SET state='running', step='bin', finished=NULL, message='', seq=NULL,
           result=json_remove(result,'$.text') WHERE id=?1",
        [id],
    )
    .unwrap();
    engine.run_files_job(&conn, &gate, id).unwrap();
    let (state, message, seq): (String, String, Option<i64>) = conn
        .query_row(
            "SELECT state,message,seq FROM file_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let lines: Vec<(i64, String)> = conn
        .prepare("SELECT seq,text FROM history WHERE kind='moved'")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(state, "done", "{message}");
    assert_eq!(message, lines[0].1);
    assert_eq!(seq, Some(lines[0].0));
}

/// An index made anew can give a number again that an old line of History names: a line from
/// before the job was made never ends it and never refuses it.
#[test]
fn an_older_line_with_its_number_does_not_end_a_delete_job() {
    for old in [
        ("refused", json!({"why": "It changed."})),
        ("moved", json!({"partly": true, "ended": "stopped"})),
    ] {
        let place = place();
        let config = place.config(&safety_extra(""));
        let conn = place.scan(&config);
        let (engine, clock) = engine(&config);
        clock.set(tidydrive::db::now());
        let gate = place.gate(&config);
        let things: Vec<Value> = (0..MANY)
            .map(|i| rel(&format!("Old notes/{i:03}.txt")))
            .collect();
        let ask: tidydrive::safe::plan::Ask =
            serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
        let who = tidydrive::safe::Who::Owner;
        let a = engine.plan(&conn, &who, &ask, 30).unwrap();
        let tidydrive::safe::ops::delete_job::Pressed::Job { id, .. } = engine
            .press_delete(&conn, &who, &a.id, &a.body.button)
            .unwrap()
        else {
            panic!("a job");
        };
        let mut detail = old.1.clone();
        detail["job"] = json!(id);
        (engine.history)
            .add(Some(&conn), 1_600_000_000, "Sam", old.0, "", "Old.", detail)
            .unwrap();
        // Taken up again after a restart.
        conn.execute("UPDATE file_jobs SET state='running' WHERE id=?1", [id])
            .unwrap();
        engine.run_files_job(&conn, &gate, id).unwrap();
        let (state, message): (String, String) = conn
            .query_row(
                "SELECT state,message FROM file_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "done", "{}: {message}", old.0);
        assert_eq!(left(&place), 0);
    }
}
