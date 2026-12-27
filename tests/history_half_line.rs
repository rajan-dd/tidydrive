//! BIN-2: a History line that was written only in half, by the real writer on a disk that is full.
//! The lines after it get new numbers and are shown, and an Undo undoes its own action.
//! Alone in its file, as the limit on file sizes is for the whole process.
#![allow(dead_code)]

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::hex_of;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::Ctx;
use tidydrive::safe::history;
use tidydrive::safe::ops::plan::{Plan, Ran, Request};
use tidydrive::safe::{Engine, Refusal};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    root_id: i64,
    engine: Engine,
}

fn world() -> World {
    let place = Place::new();
    // Two of each content, so the scan hashes them in full.
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Old/a.jpg", b"aaaa");
    place.put("Old/0.jpg", b"bbbbb");
    place.put("Old/notes.txt", b"notes");
    place.put("Keep/notes.txt", b"notes");
    place.put("Keep/Spare/.nomedia", b"");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    World {
        place,
        config,
        conn,
        root_id,
        engine,
    }
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

impl World {
    fn owner(&self) -> Seen {
        tidydrive::access::seen(&self.conn, Caller(0), Access::Owner)
            .ok()
            .unwrap()
    }
    fn plan(&self, req: Value) -> Result<(i64, Plan), Refusal> {
        let seen = self.owner();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen: &seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        self.engine
            .plan_files(&self.conn, &cx, &req)
            .map_err(refusal)
    }
    /// Plan and run at once, as the page does for an action with no dialog.
    fn act(&self, req: Value) -> Result<(String, i64), Refusal> {
        let (id, plan) = self.plan(req)?;
        let seen = self.owner();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen: &seen,
        };
        match self
            .engine
            .run_files(&self.conn, &cx, id, &plan.button, None)
            .map_err(refusal)?
        {
            Ran::Done { text, seq } => Ok((text, seq.unwrap())),
            Ran::Job(_) => panic!("an instant action became a job"),
        }
    }
    fn undo(&self, seq: i64) -> Result<String, Refusal> {
        self.engine
            .undo_action(&self.conn, &tidydrive::safe::Who::Owner, seq)
            .map_err(refusal)
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
}

#[test]
fn undo_after_a_torn_history_line_undoes_what_was_just_done() {
    let w = world();
    let folder = |n: &str| {
        w.act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(n.as_bytes())}))
            .unwrap()
    };
    let one = folder("Day 1");
    let two = folder("Day 2");
    // Room for 200 bytes more, as on a disk that is just full: the writer gets a part in.
    let log = history::History::new(&w.config.data_dir);
    let len = std::fs::metadata(log.path()).unwrap().len();
    // SAFETY: plain calls; this is the only test in this program.
    let failed = unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        let mut old: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_FSIZE, &mut old);
        libc::setrlimit(
            libc::RLIMIT_FSIZE,
            &libc::rlimit {
                rlim_cur: len + 200,
                rlim_max: old.rlim_max,
            },
        );
        let r = log.add(
            None,
            T0,
            "TidyDrive",
            "announced",
            "",
            "Items leave the Safe Bin for good soon.",
            json!({"items": vec!["a name"; 50]}),
        );
        libc::setrlimit(libc::RLIMIT_FSIZE, &old);
        r
    };
    assert!(failed.is_err());
    assert_eq!(
        std::fs::metadata(log.path()).unwrap().len(),
        len + 200,
        "a part of the line is in the file"
    );
    // There is room again.
    let three = folder("Day 3");
    let four = folder("Day 4");
    assert_eq!([one.1, two.1, three.1, four.1], [1, 2, 3, 4]);
    w.undo(four.1).unwrap();
    let there: Vec<bool> = (1..5)
        .map(|d| w.at(&format!("Photos/Day {d}")).exists())
        .collect();
    assert_eq!(
        there,
        [true, true, true, false],
        "Undo of 'made Day 4' must take away Day 4 and nothing else (Day 1, 2, 3, 4 there)"
    );
    let shown = history::page(&w.conn, None, 100).unwrap();
    assert!(
        shown.iter().any(|l| l.text.contains("Day 3")),
        "History shows Day 3"
    );
    // Only the half line is told of: no other line is missing, and the index has them all.
    let check = log.check_and_restore(Some(&w.conn)).unwrap();
    assert_eq!(check.problems, ["History line 3 cannot be read."]);
}
