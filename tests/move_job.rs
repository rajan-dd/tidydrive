//! Move as a job (T1b-2; planning AQ 1, 2 and 4): a move inside the Archive of more than 200
//! things runs on the worker with progress and Stop: no-replace renames that follow the
//! person's answer for a name taken at the run, a hold from the press and every check again at
//! its start, one History line that says how many went and stayed, and an Undo that moves back
//! exactly those. Made-up names only (file 13).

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
use tidydrive::safe::{Engine, Who};
use tidydrive::web_safe::{Access, Caller};

const MANY: usize = 201;

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn place() -> Place {
    let place = Place::new();
    for i in 0..MANY {
        place.put(&format!("Old/{i:03}.txt"), &noise(300 + i as u64, 150));
    }
    place.put("New/keep.txt", &noise(9, 100));
    place
}

fn request(taken: Option<Value>) -> Value {
    let mut r = json!({
        "action": "move",
        "things": (0..MANY).map(|i| rel(&format!("Old/{i:03}.txt"))).collect::<Vec<_>>(),
        "to": rel("New"),
    });
    if let Some(t) = taken {
        r["taken"] = t;
    }
    r
}

struct World {
    place: Place,
    config: tidydrive::config::Config,
    conn: rusqlite::Connection,
    engine: Engine,
}

fn world() -> World {
    let place = place();
    let config = place.config(&safety_extra(""));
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

impl World {
    fn seen(&self) -> Seen {
        tidydrive::access::seen(&self.conn, Caller(0), Access::Owner)
            .ok()
            .unwrap()
    }
    /// Plans and presses the move; gives the job.
    fn press(&self, req: Value) -> i64 {
        let seen = self.seen();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: tidydrive::scan::root_id(&self.conn, &self.config).unwrap(),
            seen: &seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        let (id, plan) = self.engine.plan_files(&self.conn, &cx, &req).unwrap();
        assert_eq!(plan.problem, "", "{plan:?}");
        assert!(!plan.instant, "more than 200 things is a job");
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
    fn job(&self, id: i64) -> (String, String, Option<i64>) {
        self.conn
            .query_row(
                "SELECT state,message,seq FROM file_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }
    fn at(&self, path: &str) -> bool {
        self.place.root().join(path).exists()
    }
    fn moved_lines(&self) -> Vec<(i64, String)> {
        self.conn
            .prepare("SELECT seq,text FROM history WHERE kind='moved_to' ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

/// 201 things move as one job; one History line; its Undo is a job too and moves every one
/// back.
#[test]
fn a_move_of_201_things_is_a_job_with_one_line_and_one_undo() {
    let w = world();
    let id = w.press(request(None));
    w.run(id);
    let (state, message, seq) = w.job(id);
    assert_eq!(state, "done", "{message}");
    for i in 0..MANY {
        assert!(w.at(&format!("New/{i:03}.txt")), "{i}");
        assert!(!w.at(&format!("Old/{i:03}.txt")), "{i}");
    }
    let lines = w.moved_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].1.contains("moved 201 files from Old to New"),
        "{}",
        lines[0].1
    );
    assert_eq!(seq, Some(lines[0].0));
    let (text, job) = w
        .engine
        .undo_or_job(&w.conn, &Who::Owner, lines[0].0)
        .unwrap();
    let job = job.unwrap_or_else(|| panic!("the Undo of 201 is a job: {text}"));
    w.run(job);
    assert_eq!(w.job(job).0, "done", "{}", w.job(job).1);
    for i in 0..MANY {
        assert_eq!(
            std::fs::read(w.place.root().join(format!("Old/{i:03}.txt"))).unwrap(),
            noise(300 + i as u64, 150)
        );
    }
    assert!(w.at("New/keep.txt"));
}

/// AQ 1: a name taken at the run (after the Plan) follows the person's answer: the next free
/// name by default, or the file stays and is listed when they chose to leave such files out.
/// What is there is never replaced.
#[test]
fn a_name_taken_at_the_run_follows_the_answer_and_nothing_is_replaced() {
    let w = world();
    let id = w.press(request(None));
    w.place.put("New/005.txt", &noise(5555, 99));
    w.run(id);
    assert_eq!(w.job(id).0, "done", "{}", w.job(id).1);
    assert_eq!(
        std::fs::read(w.place.root().join("New/005.txt")).unwrap(),
        noise(5555, 99),
        "never replaced"
    );
    assert_eq!(
        std::fs::read(w.place.root().join("New/005 (2).txt")).unwrap(),
        noise(305, 150)
    );

    let w = world();
    let id = w.press(request(Some(json!({"file": "leave", "folder": "number"}))));
    w.place.put("New/007.txt", &noise(7777, 99));
    w.run(id);
    let (state, message, _) = w.job(id);
    assert_eq!(state, "done", "{message}");
    assert!(w.at("Old/007.txt"), "it stays");
    assert_eq!(
        std::fs::read(w.place.root().join("New/007.txt")).unwrap(),
        noise(7777, 99)
    );
    assert!(message.contains("1 thing stayed where it was"), "{message}");
    assert!(
        message.contains("007.txt stayed: its name is taken there"),
        "{message}"
    );
}

/// AQ 2: from the press the job holds its things and its target (a merge into its target is
/// refused in its words); at its start every check of the Plan runs again, and a thing changed
/// since the Plan refuses the job with nothing moved.
#[test]
fn the_job_holds_from_the_press_and_is_checked_again_at_its_start() {
    let w = world();
    w.place.put("Other/x.txt", &noise(8, 100));
    let conn = w.place.scan(&w.config);
    let w = World { conn, ..w };
    let id = w.press(request(None));
    let root_id = tidydrive::scan::root_id(&w.conn, &w.config).unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&w.conn, root_id, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let (mid, merge) = w
        .engine
        .plan_merge(&w.conn, &Who::Owner, dir("New"), dir("Other"), None, 30)
        .unwrap();
    let r = w
        .engine
        .start_copy(&w.conn, &Who::Owner, mid, &merge.button)
        .unwrap_err()
        .downcast::<tidydrive::safe::Refusal>()
        .unwrap();
    assert!(r.text.starts_with("Wait for the move"), "{}", r.text);
    // Before the worker comes to it, one of the things is replaced by another file.
    std::fs::remove_file(w.place.root().join("Old/010.txt")).unwrap();
    w.place.put("Old/010.txt", &noise(1010, 150));
    w.run(id);
    let (state, message, _) = w.job(id);
    assert_eq!(state, "failed");
    assert!(message.contains("changed since"), "{message}");
    assert!(w.at("Old/000.txt") && !w.at("New/000.txt"), "nothing moved");
}
