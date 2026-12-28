//! A copy that keeps the layout (T1b-2; file 17 T1 "layout-keeping ... copies"): a ticked
//! folder with unticked things inside is copied as the whole things around them, ticks in
//! several folders arrive in the folders of the same places below the target, made as needed;
//! nothing at the source changes, and the Undo takes what the copy made. Made-up names only
//! (file 13).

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

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

struct World {
    place: Place,
    config: tidydrive::config::Config,
    conn: rusqlite::Connection,
    engine: Engine,
}

fn world(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    place.put("Trip/day1/a.jpg", &noise(1, 900));
    place.put("Trip/day1/b.jpg", &noise(2, 900));
    place.put("Trip/day2/keep.jpg", &noise(3, 900));
    place.put("Trip/day2/go.jpg", &noise(4, 900));
    place.put("Trip/notes.txt", &noise(5, 300));
    place.put("Photos/a.jpg", &noise(6, 800));
    place.put("Photos/2019/b.jpg", &noise(7, 800));
    place.put("Dest/here.txt", &noise(8, 100));
    put(&place);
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
    fn plan(&self, include: &[&str], exclude: &[&str]) -> (i64, tidydrive::safe::ops::plan::Plan) {
        let seen = self.seen();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: tidydrive::scan::root_id(&self.conn, &self.config).unwrap(),
            seen: &seen,
        };
        let req: Request = serde_json::from_value(json!({
            "action": "copy",
            "pick": {
                "base": {"place": "archive", "id": "d0"},
                "include": include.iter().map(|p| rel(p)).collect::<Vec<_>>(),
                "exclude": exclude.iter().map(|p| rel(p)).collect::<Vec<_>>(),
            },
            "to": rel("Dest"),
        }))
        .unwrap();
        self.engine.plan_files(&self.conn, &cx, &req).unwrap()
    }
    fn press(&self, id: i64, button: &str) -> i64 {
        let seen = self.seen();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: tidydrive::scan::root_id(&self.conn, &self.config).unwrap(),
            seen: &seen,
        };
        match self
            .engine
            .run_files(&self.conn, &cx, id, button, None)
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
        let (state, message): (String, String) = self
            .conn
            .query_row(
                "SELECT state,message FROM file_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "done", "{message}");
    }
    /// Planning AS MUST 1: a folder chosen to be left alone (a mark, as the page sets it).
    fn leave(&self, path: &str) {
        self.conn
            .execute(
                "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES(?1,?2,'tax papers','owner',1)",
                rusqlite::params![format!("l-{path}"), path.as_bytes().to_vec()],
            )
            .unwrap();
    }
    /// Planning AS MUST 1: a folder hidden from family by the setting.
    fn hide(&self, path: &str) {
        self.conn
            .execute(
                "UPDATE roots SET hidden_prefixes=?1",
                [serde_json::to_string(&[path]).unwrap()],
            )
            .unwrap();
    }
    /// The job run to its end: its state and words.
    fn ends(&self, id: i64) -> (String, String) {
        let _ = self
            .engine
            .run_files_job(&self.conn, &self.place.gate(&self.config), id);
        self.conn
            .query_row(
                "SELECT state,message FROM file_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }
    fn at(&self, path: &str) -> bool {
        self.place.root().join(path).exists()
    }
    #[allow(dead_code)]
    fn line(&self) -> (i64, Value) {
        let (seq, detail): (i64, String) = self
            .conn
            .query_row(
                "SELECT seq,detail FROM history WHERE kind='moved_to' ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        (seq, serde_json::from_str(&detail).unwrap())
    }
    #[allow(dead_code)]
    fn undo(&self, seq: i64) {
        let (text, job) = self
            .engine
            .undo_or_job(&self.conn, &Who::Owner, seq)
            .unwrap();
        let job = job.unwrap_or_else(|| panic!("the Undo of a layout move is a job: {text}"));
        self.run(job);
    }
}

/// A ticked folder with an unticked file inside is copied keeping its layout; the unticked
/// file is not copied; the source does not change.
#[test]
fn a_partly_ticked_folder_is_copied_with_its_layout() {
    let w = world(|_| {});
    let (id, plan) = w.plan(&["Trip"], &["Trip/day2/keep.jpg"]);
    assert_eq!(plan.problem, "", "{plan:?}");
    assert!(
        plan.lines.iter().any(|l| l.contains("keeps the layout")),
        "{:?}",
        plan.lines
    );
    let job = w.press(id, &plan.button);
    w.run(job);
    for (p, n, len) in [
        ("Dest/Trip/day1/a.jpg", 1, 900),
        ("Dest/Trip/day1/b.jpg", 2, 900),
        ("Dest/Trip/day2/go.jpg", 4, 900),
        ("Dest/Trip/notes.txt", 5, 300),
    ] {
        assert_eq!(
            std::fs::read(w.place.root().join(p)).unwrap(),
            noise(n, len),
            "{p}"
        );
    }
    assert!(
        !w.at("Dest/Trip/day2/keep.jpg"),
        "what was unticked is not copied"
    );
    assert!(
        w.at("Trip/day2/keep.jpg") && w.at("Trip/day1/a.jpg"),
        "the source stays"
    );
}

/// Ticks in several folders arrive in the folders of the same places below the target.
#[test]
fn ticks_in_several_folders_are_copied_to_their_places_below_the_target() {
    let w = world(|_| {});
    let (id, plan) = w.plan(&["Photos/a.jpg", "Photos/2019/b.jpg"], &[]);
    assert_eq!(plan.problem, "");
    let job = w.press(id, &plan.button);
    w.run(job);
    assert_eq!(
        std::fs::read(w.place.root().join("Dest/a.jpg")).unwrap(),
        noise(6, 800)
    );
    assert_eq!(
        std::fs::read(w.place.root().join("Dest/2019/b.jpg")).unwrap(),
        noise(7, 800)
    );
    assert!(w.at("Photos/a.jpg") && w.at("Photos/2019/b.jpg"));
}

/// History names the folder that holds all of what was copied, not the folder of the first thing.
#[test]
fn history_names_the_folder_that_holds_all_the_things() {
    let w = world(|_| {});
    let (id, plan) = w.plan(&["Photos/2019/b.jpg", "Trip/notes.txt"], &[]);
    let job = w.press(id, &plan.button);
    w.run(job);
    let text: String = w
        .conn
        .query_row(
            "SELECT text FROM history WHERE kind='copied_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        text.contains("from 2 things in the top folder to Dest"),
        "{text}"
    );
}

// ---- Planning AS (T1b-2 round 1) ----

/// AS MUST 1: the landing rules are asked of each thing's real arrival folder, the layout
/// folder below the target too, at the Plan and again at the run. A folder left alone below the
/// target, named by the layout, gets nothing.
#[test]
fn a_layout_folder_left_alone_below_the_target_gets_nothing_at_the_plan_or_the_run() {
    let w = world(|p| p.put("Dest/2019/old.txt", &noise(9, 100)));
    w.leave("Dest/2019");
    let (_, plan) = w.plan(&["Photos/a.jpg", "Photos/2019/b.jpg"], &[]);
    assert!(
        plan.problem
            .contains("Dest > 2019 is left alone (tax papers)"),
        "said at the Plan: {plan:?}"
    );
    // Left alone after the press: asked again at the run, and nothing copys.
    let w = world(|p| p.put("Dest/2019/old.txt", &noise(9, 100)));
    let (id, plan) = w.plan(&["Photos/a.jpg", "Photos/2019/b.jpg"], &[]);
    assert_eq!(plan.problem, "", "{plan:?}");
    let job = w.press(id, &plan.button);
    w.leave("Dest/2019");
    let (state, message) = w.ends(job);
    assert_eq!(state, "failed", "{message}");
    assert!(message.contains("left alone (tax papers)"), "{message}");
    assert!(!w.at("Dest/a.jpg"), "nothing went: {message}");
    assert!(
        !w.at("Dest/2019/b.jpg") && w.at("Photos/2019/b.jpg") && w.at("Photos/a.jpg"),
        "{message}"
    );
}

/// AS MUST 1: a hidden folder below the target, named by the layout: the Plan says what it
/// means, and a hidden setting changed after the press is asked again at the run.
#[test]
fn a_hidden_layout_folder_below_the_target_is_said_at_the_plan_and_asked_at_the_run() {
    let w = world(|p| p.put("Dest/2019/old.txt", &noise(9, 100)));
    w.hide("Dest/2019");
    let (_, plan) = w.plan(&["Photos/a.jpg", "Photos/2019/b.jpg"], &[]);
    assert!(plan.enters_hidden, "{plan:?}");
    assert!(
        plan.lines
            .iter()
            .any(|l| l == tidydrive::safe::ops::guard::ENTERS_HIDDEN),
        "{:?}",
        plan.lines
    );
    let w = world(|p| p.put("Dest/2019/old.txt", &noise(9, 100)));
    let (id, plan) = w.plan(&["Photos/a.jpg", "Photos/2019/b.jpg"], &[]);
    assert!(!plan.enters_hidden, "{plan:?}");
    let job = w.press(id, &plan.button);
    w.hide("Dest/2019");
    let (state, message) = w.ends(job);
    assert_eq!(state, "failed", "{message}");
    assert!(
        message.contains(tidydrive::safe::ops::guard::CHANGED_SINCE),
        "{message}"
    );
    assert!(!w.at("Dest/a.jpg"), "nothing went: {message}");
    assert!(
        !w.at("Dest/2019/b.jpg") && w.at("Photos/2019/b.jpg") && w.at("Photos/a.jpg"),
        "{message}"
    );
}
