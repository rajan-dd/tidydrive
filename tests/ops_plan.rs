//! The Plan and the run of a file action (04 E "Requests"): the request's shape, the Plan the
//! engine makes and keeps, the run that checks everything again, the overlap rule, and the
//! clean-up of part-files at start (ruling M2). Since Stage 3a an instant run does its action
//! after every check (tests/files.rs has the actions themselves).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use server::hex_of;
use std::os::unix::fs::MetadataExt;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::Ctx;
use tidydrive::safe::ops::plan::{Plan, Ran, Request};
use tidydrive::safe::ops::recover::{made, making};
use tidydrive::safe::ops::{self, Action, State};
use tidydrive::safe::transfer::Part;
use tidydrive::safe::{Engine, Refusal};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    root_id: i64,
    asha: i64,
    engine: Engine,
    clock: std::sync::Arc<tidydrive::safe::clock::FakeClock>,
}

fn world() -> World {
    let place = Place::new();
    place.put("Owner/a.jpg", b"aaaa");
    place.put("Kids/Asha/0.jpg", b"0");
    place.put("Keep/notes.txt", b"notes");
    place.put("Old/1.jpg", b"1");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    conn.execute(
        "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x','[\"Kids/Asha\"]','family',1)",
        [],
    )
    .unwrap();
    let asha = conn.last_insert_rowid();
    let (engine, clock) = engine(&config);
    World {
        place,
        config,
        conn,
        root_id,
        asha,
        engine,
        clock,
    }
}

impl World {
    fn seen(&self, caller: i64, access: Access) -> Seen {
        tidydrive::access::seen(&self.conn, Caller(caller), access)
            .ok()
            .expect("a person")
    }
    fn ctx<'a>(&'a self, seen: &'a Seen) -> Ctx<'a> {
        Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen,
        }
    }
    fn plan(&self, seen: &Seen, req: Value) -> Result<(i64, Plan), Refusal> {
        let req: Request = serde_json::from_value(req).unwrap();
        self.engine
            .plan_files(&self.conn, &self.ctx(seen), &req)
            .map_err(refusal)
    }
    fn run(&self, seen: &Seen, id: i64, confirm: &str) -> Result<Ran, Refusal> {
        self.engine
            .run_files(&self.conn, &self.ctx(seen), id, confirm, None)
            .map_err(refusal)
    }
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

#[test]
fn a_request_has_one_shape() {
    let ok: Request = serde_json::from_value(json!({
        "action": "new_folder", "to": {"place": "archive", "id": "d0"}, "name": hex_of(b"Album")
    }))
    .unwrap();
    assert_eq!(ok.action, Action::NewFolder);
    for bad in [
        json!({"action": "copied", "things": []}),
        json!({"action": "copy", "things": [], "path": "/"}),
        json!({"action": "copy", "things": [{"place": "archive", "path": "/etc"}]}),
    ] {
        assert!(
            serde_json::from_value::<Request>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_plan_is_made_by_the_engine_and_kept_for_its_person() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let (id, plan) = w
        .plan(
            &owner,
            json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep")}),
        )
        .unwrap();
    assert!(!plan.instant && plan.needs_dialog && !plan.typed);
    assert_eq!(plan.button, "Copy 1 file to Keep");
    assert_eq!((plan.files, plan.bytes, plan.counting), (1, 4, false));
    assert_eq!(plan.things[0].shown, "Owner/a.jpg");
    let job = ops::load(&w.conn, id).unwrap().unwrap();
    assert_eq!(job.state, State::Planned);
    assert_eq!(
        (job.place_from.as_str(), job.place_to.as_str()),
        ("archive", "archive")
    );
    let answer = plan.answer(id, job.expires);
    for key in [
        "id",
        "instant",
        "needsDialog",
        "button",
        "lines",
        "counting",
        "problem",
        "leftOut",
        "expires",
    ] {
        assert!(answer.get(key).is_some(), "{key}");
    }
    // Instant or not is the engine's choice.
    let (_, rename) = w
        .plan(
            &owner,
            json!({"action": "rename", "things": [rel("Owner/a.jpg")], "name": hex_of(b"0.jpg")}),
        )
        .unwrap();
    assert!(rename.instant && !rename.needs_dialog);
    let (_, small) = w
        .plan(
            &owner,
            json!({"action": "delete", "things": [rel("Owner/a.jpg")], "days": 30}),
        )
        .unwrap();
    assert!(small.instant);
    assert_eq!(small.button, "Move 1 file to the Safe Bin");
    let (_, folder) = w
        .plan(&owner, json!({"action": "delete", "things": [rel("Keep")]}))
        .unwrap();
    assert!(
        !folder.instant && folder.counting,
        "a folder is counted first, as a job"
    );
    let (_, moved) = w
        .plan(
            &owner,
            json!({"action": "move", "things": [rel("Old/1.jpg")], "to": rel("")}),
        )
        .unwrap();
    assert!(moved.instant);
    assert_eq!(moved.button, "Move 1 file to the Archive");
}

#[test]
fn names_and_days_are_checked_when_the_plan_is_made() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let text = |req: Value| w.plan(&owner, req).err().unwrap().text;
    let rename = |name: &[u8]| {
        text(json!({"action": "rename", "things": [rel("Owner/a.jpg")], "name": hex_of(name)}))
    };
    assert_eq!(
        text(json!({"action": "rename", "things": [rel("Owner/a.jpg")]})),
        "Give it a name."
    );
    assert_eq!(rename(b"Old/Keep"), "A name cannot hold a slash.");
    for name in [
        &b" a.jpg"[..],
        b"a.jpg ",
        b"a\x01.jpg",
        b".tidydrive-safebin",
        b".tidydrive-part-1",
        b"",
    ] {
        assert!(!rename(name).is_empty(), "{name:?}");
    }
    assert_eq!(
        text(
            json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep"), "name": hex_of(b"a.jpg")})
        ),
        "This action takes no name."
    );
    assert_eq!(
        text(json!({"action": "delete", "things": [rel("Owner/a.jpg")], "days": 0})),
        "Pick between 1 and 3650 days."
    );
    assert_eq!(
        text(
            json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep"), "days": 3})
        ),
        "Only a move to the Safe Bin takes days."
    );
    // Ruling Q(e) (2b): a typed name that is not plain text is refused; was: allowed
    assert!(
        text(json!({"action": "new_folder", "to": rel("Keep"), "name": hex_of(b"Album \xff")}))
            .contains("plain text")
    );
}

/// 04 E: the run checks everything again; since Stage 3a an instant action then does its work.
#[test]
fn the_run_checks_everything_again() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let asha = w.seen(w.asha, Access::Family);
    let copy = json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep")});

    // Someone else's Plan answers as one that is not there (T10).
    let (id, plan) = w.plan(&owner, copy.clone()).unwrap();
    let no = w.run(&asha, id, &plan.button).err().unwrap();
    assert_eq!(no, w.run(&asha, 999, &plan.button).err().unwrap());
    // The button's words.
    assert!(
        w.run(&owner, id, "Copy")
            .err()
            .unwrap()
            .text
            .contains(&plan.button)
    );
    // Expired.
    w.clock.set(T0 + ops::PLAN_LIFE + 1);
    assert!(
        w.run(&owner, id, &plan.button)
            .err()
            .unwrap()
            .text
            .contains("more than an hour")
    );
    w.clock.set(T0);
    // A thing changed since the Plan.
    std::fs::write(w.place.root().join("Owner/a.jpg"), b"other").unwrap();
    assert!(
        w.run(&owner, id, &plan.button)
            .err()
            .unwrap()
            .text
            .contains("changed since")
    );
    std::fs::write(w.place.root().join("Owner/a.jpg"), b"aaaa").unwrap();
    let before = tree(&w.place);
    // A job: waiting for the worker, then used.
    let (id, plan) = w.plan(&owner, copy).unwrap();
    assert_eq!(w.run(&owner, id, &plan.button).unwrap(), Ran::Job(id));
    assert_eq!(
        ops::load(&w.conn, id).unwrap().unwrap().state,
        State::Waiting
    );
    assert!(
        w.run(&owner, id, &plan.button)
            .err()
            .unwrap()
            .text
            .contains("used already")
    );

    // An instant action: every check, then it is done (Stage 3a; was: NOT_YET and nothing
    // on the disk changed).
    let (id, plan) = w
        .plan(
            &asha,
            json!({"action": "new_folder", "to": rel("Kids/Asha"), "name": hex_of(b"Album")}),
        )
        .unwrap();
    assert!(matches!(w.run(&asha, id, "").unwrap(), Ran::Done { .. }));
    assert!(plan.instant);
    // Her folders changed meanwhile: the run finds that.
    w.conn
        .execute(
            "UPDATE people SET folders='[\"Kids/Ravi\"]' WHERE id=?1",
            [w.asha],
        )
        .unwrap();
    let (id, _) = w
        .plan(
            &asha,
            json!({"action": "new_file", "to": rel("Kids/Asha"), "name": hex_of(b"notes.txt")}),
        )
        .unwrap();
    let asha_now = w.seen(w.asha, Access::Family);
    assert!(w.run(&asha_now, id, "").err().unwrap().not_allowed);
    tree_check(&w.place, &before, &[b"Kids/Asha/Album"]);
}

/// 04 E overlap rule: nothing inside the things or the target of a busy job; a thing moved,
/// renamed or deleted that holds them neither; elsewhere in the place is free.
#[test]
fn nothing_is_done_inside_what_a_busy_job_uses() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let (id, plan) = w
        .plan(
            &owner,
            json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep")}),
        )
        .unwrap();
    assert_eq!(w.run(&owner, id, &plan.button).unwrap(), Ran::Job(id));
    let wait = "Wait for the copy into Keep to finish.";
    let problem = |req: Value| w.plan(&owner, req).unwrap().1.problem;
    assert_eq!(
        problem(json!({"action": "new_folder", "to": rel("Keep"), "name": hex_of(b"Album")})),
        wait
    );
    assert_eq!(
        problem(
            json!({"action": "rename", "things": [rel("Keep/notes.txt")], "name": hex_of(b"0.jpg")})
        ),
        wait
    );
    assert_eq!(
        problem(json!({"action": "delete", "things": [rel("Owner/a.jpg")]})),
        wait,
        "its source"
    );
    // Outside: free. A new folder at the top is beside the job, not inside it.
    assert_eq!(
        problem(json!({"action": "delete", "things": [rel("Old/1.jpg")]})),
        ""
    );
    assert_eq!(
        problem(json!({"action": "new_folder", "to": rel(""), "name": hex_of(b"Album")})),
        ""
    );
    // A copy from the job's source reads only: free.
    assert_eq!(
        problem(json!({"action": "copy", "things": [rel("Owner")], "to": rel("Old")})),
        ""
    );
    // But moving the folder that holds the job's source is not.
    assert_eq!(
        problem(json!({"action": "move", "things": [rel("Owner")], "to": rel("Old")})),
        wait
    );
    // The run refuses with the same words, and once the job ended, the same Plan goes.
    let (later, p) = w
        .plan(
            &owner,
            json!({"action": "rename", "things": [rel("Old/1.jpg")], "name": hex_of(b"2.jpg")}),
        )
        .unwrap();
    assert_eq!(p.problem, "");
    let (blocked, b) = w
        .plan(&owner, json!({"action": "rename", "things": [rel("Keep/notes.txt")], "name": hex_of(b"0.jpg")}))
        .unwrap();
    assert_eq!(w.run(&owner, blocked, &b.button).err().unwrap().text, wait);
    w.conn
        .execute("UPDATE file_jobs SET state='done' WHERE id=?1", [id])
        .unwrap();
    // Stage 3a: the rename is done (was: NOT_YET).
    assert!(matches!(
        w.run(&owner, later, &p.button).unwrap(),
        Ran::Done { .. }
    ));
    assert!(w.place.root().join("Old/2.jpg").exists());
}

/// Ruling M2: at start, a part-file a job was making is taken away only while its name, device
/// and inode all match the journal; nothing at a final name is ever removed.
#[test]
fn at_start_only_our_own_part_files_are_taken_away() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let root = w.place.root();
    let make_part = |dir: &str, name: &str| -> Part {
        let path = root.join(dir).join(name);
        std::fs::write(&path, b"half").unwrap();
        let m = std::fs::metadata(&path).unwrap();
        Part {
            name: name.as_bytes().to_vec(),
            dev: m.dev() as i64,
            ino: m.ino() as i64,
        }
    };
    let (id, plan) = w
        .plan(
            &owner,
            json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep")}),
        )
        .unwrap();
    w.engine
        .run_files(&w.conn, &w.ctx(&owner), id, &plan.button, None)
        .unwrap();
    w.conn
        .execute(
            "UPDATE file_jobs SET state='running', step='copy' WHERE id=?1",
            [id],
        )
        .unwrap();
    let journal = w.engine.files_journal();
    let archive = tidydrive::places::Place::Archive;
    // Ours, still there: goes.
    let ours = make_part("Keep", ".tidydrive-part-files-1-0");
    journal
        .add(id, making(&archive, b"Keep", &ours), T0)
        .unwrap();
    // Made and named: its line is closed, nothing is looked at.
    let named = make_part("Keep", ".tidydrive-part-files-1-1");
    journal
        .add(id, making(&archive, b"Keep", &named), T0)
        .unwrap();
    journal.add(id, made(&named), T0).unwrap();
    // Another file at our part-file's name (another inode): stays.
    let swapped = make_part("Old", ".tidydrive-part-files-1-2");
    std::fs::rename(
        root.join("Old/.tidydrive-part-files-1-2"),
        root.join("Old/2.jpg"),
    )
    .unwrap();
    std::fs::write(
        root.join("Old/.tidydrive-part-files-1-2"),
        b"someone else's",
    )
    .unwrap();
    journal
        .add(id, making(&archive, b"Old", &swapped), T0)
        .unwrap();
    // A line naming a real file (never a part-file name): stays.
    let real = std::fs::metadata(root.join("Keep/notes.txt")).unwrap();
    let real = Part {
        name: b"notes.txt".to_vec(),
        dev: real.dev() as i64,
        ino: real.ino() as i64,
    };
    journal
        .add(id, making(&archive, b"Keep", &real), T0)
        .unwrap();
    // A job asked to stop: stopped.
    let (stopping, p) = w
        .plan(
            &owner,
            json!({"action": "copy", "things": [rel("Old/1.jpg")], "to": rel("Owner")}),
        )
        .unwrap();
    w.engine
        .run_files(&w.conn, &w.ctx(&owner), stopping, &p.button, None)
        .unwrap();
    w.conn
        .execute(
            "UPDATE file_jobs SET state='stopping' WHERE id=?1",
            params![stopping],
        )
        .unwrap();

    let notes = w.engine.recover_files(&w.conn).unwrap();
    assert!(
        !root.join("Keep/.tidydrive-part-files-1-0").exists(),
        "{notes:?}"
    );
    assert!(root.join("Keep/.tidydrive-part-files-1-1").exists());
    assert_eq!(
        std::fs::read(root.join("Old/.tidydrive-part-files-1-2")).unwrap(),
        b"someone else's"
    );
    assert_eq!(
        std::fs::read(root.join("Keep/notes.txt")).unwrap(),
        b"notes"
    );
    assert_eq!(
        ops::load(&w.conn, stopping).unwrap().unwrap().state,
        State::Stopped
    );
    assert_eq!(ops::unfinished(&w.conn).unwrap(), vec![id]);
    // Run again: nothing more to do, the lines are closed.
    let again = w.engine.recover_files(&w.conn).unwrap();
    assert!(again.iter().all(|n| !n.contains("took away")), "{again:?}");
}

/// Ruling M2: nothing at a final name is ever removed at start, even when it carries the
/// device and inode a `making` line wrote down: (a) the part-file was named and the program
/// stopped before the `made` line; (b) a line that names a final name itself.
#[test]
fn at_start_nothing_at_a_final_name_is_removed_even_with_the_journals_device_and_inode() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let root = w.place.root();
    let (id, plan) = w
        .plan(
            &owner,
            json!({"action": "copy", "things": [rel("Owner/a.jpg")], "to": rel("Keep")}),
        )
        .unwrap();
    w.engine
        .run_files(&w.conn, &w.ctx(&owner), id, &plan.button, None)
        .unwrap();
    w.conn
        .execute(
            "UPDATE file_jobs SET state='running', step='copy' WHERE id=?1",
            [id],
        )
        .unwrap();
    let journal = w.engine.files_journal();
    let archive = tidydrive::places::Place::Archive;
    let part_of = |path: &std::path::Path, name: &[u8]| {
        let m = std::fs::metadata(path).unwrap();
        Part {
            name: name.to_vec(),
            dev: m.dev() as i64,
            ino: m.ino() as i64,
        }
    };
    // (a) Made as a part-file, written down, then named a.jpg; no `made` line.
    let part_path = root.join("Keep/.tidydrive-part-files-1-0");
    std::fs::write(&part_path, b"aaaa").unwrap();
    let named = part_of(&part_path, b".tidydrive-part-files-1-0");
    journal
        .add(id, making(&archive, b"Keep", &named), T0)
        .unwrap();
    std::fs::rename(&part_path, root.join("Keep/a.jpg")).unwrap();
    // (b) A line naming the final name notes.txt, with that very file's device and inode.
    let real = part_of(&root.join("Keep/notes.txt"), b"notes.txt");
    journal
        .add(id, making(&archive, b"Keep", &real), T0)
        .unwrap();

    let before = tree(&w.place);
    let notes = w.engine.recover_files(&w.conn).unwrap();
    assert_eq!(
        std::fs::read(root.join("Keep/a.jpg")).unwrap(),
        b"aaaa",
        "{notes:?}"
    );
    assert_eq!(
        std::fs::read(root.join("Keep/notes.txt")).unwrap(),
        b"notes",
        "{notes:?}"
    );
    tree_check(&w.place, &before, &[]);
}
