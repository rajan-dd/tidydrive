//! File jobs (04 E, 03 section 7): the `file_jobs` table, where one row is the Plan and the job,
//! its states, Stop, the worker's run of the steps with a journal, going on after a restart,
//! and `busy_on`, which Eject and Read-only rely on.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tidydrive::config::Config;
use tidydrive::safe::ops::job::{GONE, NOT_YET, STOPPED};
use tidydrive::safe::ops::{self, Action, NewJob, State};
use tidydrive::safe::{Engine, Refusal, Who};

const DRIVE: &str = "7E57D71E";

fn setup() -> (Place, Config, Connection, Engine) {
    let place = Place::new();
    place.put("Photos/a.jpg", b"one");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, _clock) = engine(&config);
    (place, config, conn, engine)
}

fn plan(engine: &Engine, conn: &Connection, who: &Who, things: Value) -> i64 {
    let body = json!({"things": things});
    engine
        .store_files_plan(
            conn,
            who,
            &NewJob {
                action: Action::Copy,
                body: &body,
                place_from: "archive",
                place_to: "archive",
                drive_from: "",
                drive_to: "",
                files: 0,
                bytes: 0,
            },
        )
        .unwrap()
}

fn set_state(conn: &Connection, id: i64, state: &str, step: &str) {
    conn.execute(
        "UPDATE file_jobs SET state=?2, step=?3 WHERE id=?1",
        params![id, state, step],
    )
    .unwrap();
}

fn state(conn: &Connection, id: i64) -> (String, String) {
    conn.query_row(
        "SELECT state,message FROM file_jobs WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn journal(engine: &Engine, id: i64) -> Vec<Value> {
    engine
        .files_journal()
        .lines(id)
        .into_iter()
        .map(|mut l| {
            l.as_object_mut().unwrap().remove("at");
            l
        })
        .collect()
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

#[test]
fn the_table_is_made_in_a_new_index_and_in_one_from_an_earlier_version() {
    let (_place, config, conn, _engine) = setup();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('file_jobs')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for c in [
        "id",
        "action",
        "who",
        "state",
        "step",
        "body",
        "result",
        "place_from",
        "place_to",
        "drive_from",
        "drive_to",
        "created",
        "expires",
        "started",
        "finished",
        "files",
        "bytes",
        "done_files",
        "done_bytes",
        "skipped",
        "message",
        "seq",
    ] {
        assert!(columns.contains(&c.to_string()), "{c}");
    }
    conn.execute_batch("DROP TABLE file_jobs").unwrap();
    drop(conn);
    let conn = tidydrive::db::create(&config.db_path()).unwrap();
    let there: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='file_jobs_state')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(there);
}

#[test]
fn a_plan_is_kept_as_a_planned_row_for_an_hour() {
    let (_place, _config, conn, engine) = setup();
    let who = family(&["Photos"]);
    let id = plan(&engine, &conn, &who, json!([]));
    let job = ops::load(&conn, id).unwrap().unwrap();
    assert_eq!(job.state, State::Planned);
    assert_eq!(job.action, Action::Copy);
    assert_eq!(job.who.key, "family:7");
    assert_eq!(job.who.name, "Asha");
    assert_eq!(job.expires, job.created + ops::PLAN_LIFE);
    assert!(
        ops::unfinished(&conn).unwrap().is_empty(),
        "a Plan is not a job"
    );
    // A Plan past its hour goes when the next one is kept; a started job never does.
    let started = plan(&engine, &conn, &who, json!([]));
    set_state(&conn, started, "done", "end");
    conn.execute("UPDATE file_jobs SET expires=0", []).unwrap();
    let _ = plan(&engine, &conn, &who, json!([]));
    assert!(ops::load(&conn, id).unwrap().is_none());
    assert!(ops::load(&conn, started).unwrap().is_some());
}

/// 04 E: `busy_on` learns the new table, so Eject and Read-only wait for every file job that
/// reads or writes the drive, on either side.
#[test]
fn a_busy_file_job_on_a_drive_holds_eject_and_read_only() {
    let (_place, _config, conn, engine) = setup();
    let id = plan(&engine, &conn, &Who::Owner, json!([]));
    let key = DRIVE.to_string();
    for side in ["drive_from", "drive_to"] {
        conn.execute("UPDATE file_jobs SET drive_from='', drive_to=''", [])
            .unwrap();
        conn.execute(&format!("UPDATE file_jobs SET {side}=?1"), [DRIVE])
            .unwrap();
        for s in State::ALL {
            set_state(&conn, id, s.word(), "");
            let busy = tidydrive::drives::busy_on(&conn, std::slice::from_ref(&key)).unwrap();
            if s.busy() {
                // Planning, part 2 ruling 3: the words name the kind and the direction.
                let way = if side == "drive_to" { "to" } else { "from" };
                let now = match s {
                    State::Waiting => "is waiting its turn",
                    State::Receiving => "is receiving files",
                    State::Stopping => "is stopping",
                    _ => "is running",
                };
                assert_eq!(
                    busy.as_deref(),
                    Some(
                        format!(
                            "A copy {way} this drive {now}. Stop it on the Jobs page first; nothing was changed."
                        )
                        .as_str()
                    ),
                    "{side} {s:?}"
                );
            } else {
                assert_eq!(busy, None, "{side} {s:?}");
            }
            assert_eq!(
                tidydrive::drives::busy_on(&conn, &["Cam".to_string()]).unwrap(),
                None,
                "another drive is not held"
            );
        }
    }
    // A job that touches no drive holds none, not even a drive with an empty key.
    conn.execute(
        "UPDATE file_jobs SET drive_from='', drive_to='', state='running'",
        [],
    )
    .unwrap();
    assert!(!ops::busy_on_drive(&conn, "").unwrap());
    assert_eq!(ops::unfinished(&conn).unwrap(), vec![id]);
}

#[test]
fn a_job_with_nothing_to_do_runs_every_step_in_order_and_ends_done() {
    let (place, config, conn, engine) = setup();
    let before = tree(&place);
    let id = plan(&engine, &conn, &Who::Owner, json!([]));
    set_state(&conn, id, "waiting", "");
    engine
        .run_files_job(&conn, &place.gate(&config), id)
        .unwrap();
    assert_eq!(state(&conn, id), ("done".into(), String::new()));
    let job = ops::load(&conn, id).unwrap().unwrap();
    assert!(job.started.is_some() && job.finished.is_some());
    assert_eq!(job.step, "end");
    // A copy inside the Archive: no Safe Bin step.
    let steps: Vec<Value> = ["count", "snapshot", "copy", "check", "index", "end"]
        .iter()
        .map(|s| json!({"step": s}))
        .chain([json!({"done": true})])
        .collect();
    assert_eq!(journal(&engine, id), steps);
    tree_check(&place, &before, &[]);
    // Run again, it does nothing more.
    engine
        .run_files_job(&conn, &place.gate(&config), id)
        .unwrap();
    assert_eq!(journal(&engine, id).len(), steps.len());
}

#[test]
fn a_step_its_stage_has_not_brought_ends_the_job_in_words_and_changes_nothing() {
    let (place, config, conn, engine) = setup();
    let before = tree(&place);
    let id = plan(
        &engine,
        &conn,
        &Who::Owner,
        json!([{"place": "archive", "path": hex::encode("Photos/a.jpg")}]),
    );
    // A move between places: its stage has not come (copy came with track T1a).
    conn.execute(
        "UPDATE file_jobs SET action='move', place_to='drive:7E57D71E' WHERE id=?1",
        [id],
    )
    .unwrap();
    set_state(&conn, id, "waiting", "");
    engine
        .run_files_job(&conn, &place.gate(&config), id)
        .unwrap();
    assert_eq!(state(&conn, id), ("failed".into(), NOT_YET.into()));
    assert_eq!(
        journal(&engine, id),
        vec![
            json!({"step": "count"}),
            json!({"failed": NOT_YET, "step": "count"})
        ]
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn stop_ends_a_waiting_job_at_once_and_a_running_one_before_its_next_step() {
    let (place, config, conn, engine) = setup();
    let gate = place.gate(&config);
    let asha = family(&["Photos"]);
    let waiting = plan(&engine, &conn, &asha, json!([]));
    // Nothing to stop yet: a Plan is not a job.
    assert_eq!(
        refusal(engine.stop_files_job(&conn, &asha, waiting).unwrap_err()).text,
        "That job is not running."
    );
    set_state(&conn, waiting, "waiting", "");
    // Another family member may not stop it; the owner and Asha may.
    let ravi = Who::Family {
        id: 8,
        name: "Ravi".into(),
        folders: vec![b"Photos".to_vec()],
    };
    let no = refusal(engine.stop_files_job(&conn, &ravi, waiting).unwrap_err());
    // To him it is a job that is not there (T10).
    let missing = refusal(engine.stop_files_job(&conn, &ravi, 999).unwrap_err());
    assert_eq!(no, missing);
    engine.stop_files_job(&conn, &asha, waiting).unwrap();
    assert_eq!(state(&conn, waiting).0, "stopped");
    engine.run_files_job(&conn, &gate, waiting).unwrap();
    assert!(journal(&engine, waiting).is_empty(), "it never began");

    let running = plan(&engine, &conn, &Who::Owner, json!([]));
    set_state(&conn, running, "running", "copy");
    engine.stop_files_job(&conn, &Who::Owner, running).unwrap();
    assert_eq!(state(&conn, running).0, "stopping");
    // Asked twice: still stopping, no error.
    engine.stop_files_job(&conn, &Who::Owner, running).unwrap();
    engine.run_files_job(&conn, &gate, running).unwrap();
    assert_eq!(state(&conn, running), ("stopped".into(), STOPPED.into()));
    assert!(journal(&engine, running).is_empty());
    assert_eq!(
        refusal(
            engine
                .stop_files_job(&conn, &Who::Owner, running)
                .unwrap_err()
        )
        .text,
        "That job is not running."
    );
}

#[test]
fn a_job_cut_short_goes_on_at_the_step_it_was_on() {
    let (place, config, conn, engine) = setup();
    let id = plan(&engine, &conn, &Who::Owner, json!([]));
    set_state(&conn, id, "running", "index");
    engine
        .run_files_job(&conn, &place.gate(&config), id)
        .unwrap();
    assert_eq!(state(&conn, id).0, "done");
    assert_eq!(
        journal(&engine, id),
        vec![
            json!({"step": "index"}),
            json!({"step": "end"}),
            json!({"done": true})
        ]
    );
}

#[test]
fn a_program_stop_leaves_the_job_to_go_on_at_the_next_start() {
    let (place, config, conn, engine) = setup();
    let gate = place.gate(&config);
    gate.stop();
    let id = plan(&engine, &conn, &Who::Owner, json!([]));
    set_state(&conn, id, "waiting", "");
    let e = engine.run_files_job(&conn, &gate, id).unwrap_err();
    assert!(e.is::<tidydrive::gate::Stopped>(), "{e:#}");
    assert_eq!(state(&conn, id).0, "running");
    assert_eq!(ops::unfinished(&conn).unwrap(), vec![id]);
}

#[test]
fn a_job_of_a_person_no_longer_known_ends_in_words() {
    let (place, config, conn, engine) = setup();
    // Asha (family:7) has no row in people: she was removed after the Plan.
    let id = plan(&engine, &conn, &family(&["Photos"]), json!([]));
    set_state(&conn, id, "waiting", "");
    engine
        .run_files_job(&conn, &place.gate(&config), id)
        .unwrap();
    assert_eq!(state(&conn, id), ("failed".into(), GONE.into()));
}

/// The worker takes file jobs that were waiting or running when the program stopped.
#[test]
fn the_program_goes_on_with_a_file_job_at_start() {
    let place = Place::new();
    place.put("Photos/a.jpg", b"one");
    let port = server::free_port();
    let (path, config) = server::config_file(&place, "data", port, "", &safety_extra(""));
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (engine, _clock) = engine(&config);
    let id = plan(&engine, &conn, &Who::Owner, json!([]));
    set_state(&conn, id, "running", "count");
    let _server = server::launch(&path, port, &[]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while state(&conn, id).0 != "done" {
        assert!(std::time::Instant::now() < end, "{:?}", state(&conn, id));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
