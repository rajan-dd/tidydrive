//! The group 2 fix round for the move job (planning AW and AX 4): a rename done and not written
//! as done is counted as moved at the job's end (safety MUST 1); an Undo that runs as a job
//! gives each thing back its OLD name, and refuses as a whole, naming it, when one is taken
//! (safety MUST 2); at each move the folder it goes into is asked again whether it is left
//! alone, and a name other than the Plan's is asked of the hidden-folder rules again (AX 4).
//! Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use tidydrive::access::Seen;
use tidydrive::places::Ctx;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::safe::{Engine, Refusal, Who};
use tidydrive::web_safe::{Access, Caller};

const MANY: usize = 201;

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

struct World {
    place: Place,
    config: tidydrive::config::Config,
    conn: rusqlite::Connection,
    engine: Engine,
}

fn world_with(root_lines: &str) -> World {
    let place = Place::new();
    for i in 0..MANY {
        place.put(&format!("Old/{i:03}.txt"), &noise(300 + i as u64, 150));
    }
    place.put("New/keep.txt", &noise(9, 100));
    let text = place
        .config_text(&safety_extra(""))
        .replace("[root]\n", &format!("[root]\n{root_lines}\n"));
    let config: tidydrive::config::Config = toml::from_str(&text).unwrap();
    config.prepare_data_dir().unwrap();
    tidydrive::db::create(&config.db_path()).unwrap();
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    World {
        place,
        config,
        conn,
        engine,
    }
}

fn world() -> World {
    world_with("")
}

impl World {
    fn press(&self) -> i64 {
        let seen: Seen = tidydrive::access::seen(&self.conn, Caller(0), Access::Owner)
            .ok()
            .unwrap();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: tidydrive::scan::root_id(&self.conn, &self.config).unwrap(),
            seen: &seen,
        };
        let req: Request = serde_json::from_value(json!({
            "action": "move",
            "things": (0..MANY).map(|i| rel(&format!("Old/{i:03}.txt"))).collect::<Vec<_>>(),
            "to": rel("New"),
        }))
        .unwrap();
        let (id, plan) = self.engine.plan_files(&self.conn, &cx, &req).unwrap();
        assert_eq!(plan.problem, "", "{plan:?}");
        match self
            .engine
            .run_files(&self.conn, &cx, id, &plan.button, None)
            .unwrap()
        {
            Ran::Job(j) => j,
            other => panic!("a job: {other:?}"),
        }
    }
    fn run(&self, id: i64) {
        self.engine
            .run_files_job(&self.conn, &self.place.gate(&self.config), id)
            .unwrap();
    }
    fn job(&self, id: i64) -> (String, String) {
        self.conn
            .query_row(
                "SELECT state,message FROM file_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }
    fn at(&self, p: &str) -> bool {
        self.place.root().join(p).exists()
    }
    fn count_in(&self, folder: &str) -> usize {
        (0..MANY)
            .filter(|i| self.at(&format!("{folder}/{i:03}.txt")))
            .count()
    }
    fn move_line(&self) -> i64 {
        self.conn
            .query_row(
                "SELECT seq FROM history WHERE kind='moved_to' ORDER BY seq LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
}

/// AW, safety MUST 1: a move job cut between a rename and its `moved` line, with Stop asked,
/// ends at the next start with the thing counted as moved: in History, its items (so its Undo),
/// and the row.
#[test]
fn a_cut_stopping_move_job_counts_the_thing_it_moved_before_the_cut() {
    let w = world();
    let id = w.press();
    // What the job had done when it was killed: the step, the `moving` line, the rename.
    let j = w.engine.files_journal();
    j.add(id, json!({"step": "copy"}), 1).unwrap();
    j.add(id, json!({"moving": 0, "to": hex_of(b"New/000.txt")}), 2)
        .unwrap();
    std::fs::rename(
        w.place.root().join("Old/000.txt"),
        w.place.root().join("New/000.txt"),
    )
    .unwrap();
    w.conn
        .execute(
            "UPDATE file_jobs SET state='stopping', step='copy' WHERE id=?1",
            [id],
        )
        .unwrap();
    w.engine.recover_files(&w.conn).unwrap();
    let (text, detail): (String, String) = w
        .conn
        .query_row(
            "SELECT text,detail FROM history WHERE kind='moved_to'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(text.contains("moved 1 file"), "{text}");
    let d: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(d["items"].as_array().map(Vec::len), Some(1), "{d}");
    let done: i64 = w
        .conn
        .query_row("SELECT done_files FROM file_jobs WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(done, 1);
    // Its Undo takes it back.
    let (text, job) = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, w.move_line())
        .unwrap();
    assert!(job.is_none(), "one thing is an instant Undo: {text}");
    assert!(w.at("Old/000.txt") && !w.at("New/000.txt"), "{text}");
}

/// AW, safety MUST 2: the Undo of a move job gives each thing back its OLD name, never the
/// number it got where it went.
#[test]
fn the_undo_of_a_move_job_gives_each_thing_its_old_name_back() {
    let w = world();
    let id = w.press();
    w.place.put("New/005.txt", &noise(5555, 99));
    w.run(id);
    assert!(w.at("New/005 (2).txt"));
    let (_, job) = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, w.move_line())
        .unwrap();
    let job = job.expect("a job");
    w.run(job);
    assert_eq!(w.job(job).0, "done", "{}", w.job(job).1);
    assert_eq!(
        std::fs::read(w.place.root().join("Old/005.txt")).unwrap(),
        noise(305, 150),
        "the old name is free, so it is used again"
    );
    assert!(
        !w.at("Old/005 (2).txt"),
        "Undo left the arrival number on it"
    );
    assert_eq!(w.count_in("Old"), MANY);
}

/// AW, safety MUST 2: an old name taken before the Undo's press refuses the whole Undo, in words
/// that name it, and nothing moves; one taken after the press, before the job's first move,
/// refuses the job the same way. Never a number.
#[test]
fn the_undo_of_a_move_job_refuses_as_a_whole_when_an_old_name_is_taken() {
    let w = world();
    let id = w.press();
    w.run(id);
    assert_eq!(w.count_in("New"), MANY);
    // Taken before the press.
    w.place.put("Old/005.txt", &noise(5005, 99));
    let r = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, w.move_line())
        .unwrap_err()
        .downcast::<Refusal>()
        .unwrap();
    assert!(r.text.contains("005.txt"), "{}", r.text);
    assert_eq!(w.count_in("New"), MANY, "nothing moved");
    std::fs::remove_file(w.place.root().join("Old/005.txt")).unwrap();
    // Taken after the press, before the job runs.
    let (_, job) = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, w.move_line())
        .unwrap();
    let job = job.expect("a job");
    w.place.put("Old/007.txt", &noise(7007, 99));
    w.run(job);
    let (state, message) = w.job(job);
    assert_eq!(state, "failed", "{message}");
    assert!(message.contains("007.txt"), "{message}");
    assert_eq!(w.count_in("New"), MANY, "nothing moved: {message}");
    assert!(!w.at("Old/007 (2).txt"));
    assert_eq!(
        std::fs::read(w.place.root().join("Old/007.txt")).unwrap(),
        noise(7007, 99)
    );
}

/// AX 4: the folder things go into is asked again at each move: left alone after the job's
/// checks (here: a restart at the step of the moves, which does not check again), nothing more
/// goes into it, and the things stay with the words why.
#[test]
fn a_folder_left_alone_after_the_checks_gets_nothing_more() {
    let w = world();
    let id = w.press();
    // The checks ran and the program stopped; it goes on at the moves.
    let j = w.engine.files_journal();
    j.add(id, json!({"checked": MANY}), 1).unwrap();
    j.add(id, json!({"step": "copy"}), 2).unwrap();
    w.conn
        .execute("UPDATE file_jobs SET step='copy' WHERE id=?1", [id])
        .unwrap();
    w.conn
        .execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES('l1',?1,'tax papers','owner',1)",
            [b"New".to_vec()],
        )
        .unwrap();
    tidydrive::marks::raise_version(&w.conn).unwrap();
    w.run(id);
    let (_, message) = w.job(id);
    assert_eq!(w.count_in("New"), 0, "{message}");
    assert_eq!(w.count_in("Old"), MANY);
    assert!(message.contains("left alone"), "{message}");
}

/// AX 4: a name other than the Plan's is asked of the hidden-folder rules again; when the
/// answer differs (the new name is hidden by a setting), the thing stays with CHANGED_SINCE.
#[test]
fn a_new_name_that_the_hidden_rules_answer_differently_for_stays() {
    let w = world_with("hidden_prefixes=['New/005 (2).txt']");
    let id = w.press();
    w.place.put("New/005.txt", &noise(5555, 99));
    w.run(id);
    let (state, message) = w.job(id);
    assert_eq!(state, "done", "{message}");
    assert!(w.at("Old/005.txt"), "it stays: {message}");
    assert!(!w.at("New/005 (2).txt"));
    assert!(
        message.contains("005.txt stayed: Something changed since this was asked"),
        "{message}"
    );
    assert_eq!(w.count_in("Old"), 1, "only that one stayed");
}

/// UI review of group 2, SHOULD 5 (the server's part): an Undo that runs as a job says which
/// History line it undoes ('undoOf'), so the page can call it an Undo.
#[test]
fn an_undo_job_says_which_line_it_undoes() {
    let w = world();
    let id = w.press();
    w.run(id);
    let seq = w.move_line();
    let (_, job) = w.engine.undo_or_job(&w.conn, &Who::Owner, seq).unwrap();
    let job = job.expect("a job");
    let json = w
        .engine
        .files_job(&w.conn, &Who::Owner, job, None)
        .unwrap()
        .unwrap();
    assert_eq!(json["undoOf"], seq, "{json}");
    let first = w
        .engine
        .files_job(&w.conn, &Who::Owner, id, None)
        .unwrap()
        .unwrap();
    assert_eq!(first["undoOf"], Value::Null, "{first}");
}

/// Planning AY 5 (code review SHOULD 5): the Undo that runs as a job says it in Undo's words,
/// whole or stopped part-way.
#[test]
fn an_undo_job_says_it_undid_a_move() {
    let w = world();
    let id = w.press();
    w.run(id);
    let (_, job) = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, w.move_line())
        .unwrap();
    let job = job.expect("a job");
    w.run(job);
    let text: String = w
        .conn
        .query_row(
            "SELECT text FROM history ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(text, "Sam undid a move: 201 files went back to Old.");

    // Stopped part-way: what went back, what stayed, and that the rest can still be undone.
    let w = world();
    let id = w.press();
    w.run(id);
    let (_, job) = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, w.move_line())
        .unwrap();
    let job = job.expect("a job");
    // Stop asked after the checks, before the moves.
    let j = w.engine.files_journal();
    j.add(job, json!({"checked": MANY}), 1).unwrap();
    j.add(job, json!({"step": "copy"}), 2).unwrap();
    w.conn
        .execute(
            "UPDATE file_jobs SET step='copy', state='stopping' WHERE id=?1",
            [job],
        )
        .unwrap();
    w.engine.recover_files(&w.conn).unwrap();
    let text: String = w
        .conn
        .query_row(
            "SELECT text FROM history ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        text.starts_with("Sam undid part of a move: 0 of 201 things went back to Old."),
        "{text}"
    );
    assert!(
        text.contains("The rest can still be undone from the line of the move."),
        "{text}"
    );
}

/// Planning AY (code review NIT 12): a move job refused at its start writes no History line of
/// "moved 0 files"; its row says why.
#[test]
fn a_move_job_refused_at_its_start_writes_no_moved_line() {
    let w = world();
    let id = w.press();
    std::fs::remove_file(w.place.root().join("Old/010.txt")).unwrap();
    w.place.put("Old/010.txt", &noise(1010, 150));
    w.run(id);
    let (state, message) = w.job(id);
    assert_eq!(state, "failed");
    assert!(message.contains("changed since"), "{message}");
    let lines: i64 = w
        .conn
        .query_row(
            "SELECT count(*) FROM history WHERE kind='moved_to'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(lines, 0, "no line for a move that did not begin");
}
