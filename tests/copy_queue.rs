//! The queue of copies and merges (16 B.1, B.2, B.4): a second merge or copy into a Main folder
//! waits its turn on the one worker instead of being refused, in the order it was started; it is
//! planned again at its turn and skipped when its folders changed; a waiting one can be stopped;
//! the queue survives a restart; never two at once; a waiting one holds its folders against file
//! actions; a merge's Safe Bin step comes only after a scan that began after its own copies, and
//! merges in a row share one scan only where that holds.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use fix::*;
use running::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::time::Duration;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::gate::Gate;
use tidydrive::places::Ctx;
use tidydrive::safe::ops::plan::Request;
use tidydrive::safe::{Engine, Refusal, Who, copy};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    engine: Engine,
    gate: Gate,
    root_id: i64,
}

/// Pairs of folders to merge, each with its own files: (keep, goes).
fn world(pairs: &[(&str, &str)]) -> World {
    let place = Place::new();
    // Pair k: its own names, k0.jpg and k1.jpg to copy, k2.jpg in both (matched by content).
    for (k, (keep, goes)) in pairs.iter().enumerate() {
        let n = k as u64 * 10;
        place.put(&format!("{keep}/notes.txt"), &noise(n + 1, 1500));
        place.put(&format!("{goes}/{n}.jpg"), &noise(n + 2, 2500));
        place.put(&format!("{goes}/{}.jpg", n + 1), &noise(n + 3, 2600));
        place.put(&format!("{keep}/{}.jpg", n + 2), &noise(n + 4, 1700));
        place.put(&format!("{goes}/{}.jpg", n + 2), &noise(n + 4, 1700));
    }
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let engine = engine_now(&config);
    let gate = place.gate(&config);
    World {
        place,
        config,
        conn,
        engine,
        gate,
        root_id,
    }
}

/// An engine on today's time, as the program has it.
fn engine_now(config: &Config) -> Engine {
    let (engine, clock) = engine(config);
    clock.set(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
    );
    engine
}

impl World {
    fn dir(&self, path: &str) -> i64 {
        tidydrive::db::dir_at(&self.conn, self.root_id, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    /// A merge Plan: (id, button).
    fn merge(&self, who: &Who, keep: &str, goes: &str) -> (i64, String) {
        let (id, plan) = self
            .engine
            .plan_merge(&self.conn, who, self.dir(keep), self.dir(goes), None, 30)
            .unwrap();
        (id, plan.button)
    }
    /// True when it waits its turn.
    fn start(&self, who: &Who, plan: &(i64, String)) -> bool {
        self.engine
            .start_copy(&self.conn, who, plan.0, &plan.1)
            .unwrap_or_else(|e| panic!("{e:#}"))
    }
    fn state(&self, id: i64) -> String {
        self.conn
            .query_row("SELECT state FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn message(&self, id: i64) -> String {
        self.conn
            .query_row("SELECT message FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn result(&self, id: i64) -> Value {
        let r: String = self
            .conn
            .query_row("SELECT result FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str(&r).unwrap()
    }
    /// One turn of the worker, as one Job::Copy does it.
    fn turn(&self) {
        self.engine
            .run_copy_queue(&self.conn, &self.gate)
            .unwrap_or_else(|e| panic!("{e:#}"));
    }
    /// The jobs that went or are going: never two at once.
    fn going(&self) -> i64 {
        self.conn
            .query_row(
                "SELECT count(*) FROM copy_jobs WHERE state IN ('waiting','running')",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
    /// The jobs of the History lines of finished merges, in their order.
    fn merged(&self) -> Vec<i64> {
        self.conn
            .prepare(
                "SELECT json_extract(detail,'$.job') FROM history WHERE kind='merged' ORDER BY seq",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    fn runs_done(&self) -> Vec<i64> {
        self.conn
            .prepare("SELECT id FROM runs WHERE state='done' ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    /// As after a restart: a new engine and a new connection on the same index.
    fn restart(&mut self) {
        self.engine = engine_now(&self.config);
        self.conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        self.gate = self.place.gate(&self.config);
    }
    fn history(&self) -> String {
        let lines: Vec<String> = self
            .conn
            .prepare("SELECT text FROM history ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        lines.join("\n")
    }
    fn exists(&self, path: &str) -> bool {
        self.place.root().join(path).exists()
    }
}

/// 16 B.1 and B.4: the queue goes in the order the buttons were pressed (not the order the Plans
/// were made), and after a restart it is all still there, in the same order.
#[test]
fn queued_merges_go_in_the_order_they_were_started_and_the_queue_survives_a_restart() {
    let mut w = world(&[
        ("Keep", "Other"),
        ("Backup 2019", "Backup 2020"),
        ("Photos", "Old PC dump"),
    ]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    let b = w.merge(&Who::Owner, "Backup 2019", "Backup 2020");
    let c = w.merge(&Who::Owner, "Photos", "Old PC dump");
    assert!(!w.start(&Who::Owner, &c), "the first goes at once");
    assert!(w.start(&Who::Owner, &a), "the second waits its turn");
    assert!(w.start(&Who::Owner, &b));
    assert_eq!(
        (w.state(c.0), w.state(a.0), w.state(b.0)),
        ("waiting".into(), "queued".into(), "queued".into())
    );
    assert_eq!(copy::unfinished(&w.conn).unwrap(), vec![c.0, a.0, b.0]);
    let line = copy::in_line(&w.conn, &Who::Owner).unwrap();
    let places: Vec<(i64, i64)> = line
        .iter()
        .map(|j| (j["id"].as_i64().unwrap(), j["place"].as_i64().unwrap()))
        .collect();
    assert_eq!(places, vec![(c.0, 1), (a.0, 2), (b.0, 3)]);
    let hist = w.history();
    assert!(
        hist.contains("Sam asked to merge Other into Keep. It waits its turn"),
        "{hist}"
    );

    w.restart();
    assert_eq!(copy::unfinished(&w.conn).unwrap(), vec![c.0, a.0, b.0]);
    for _ in 0..3 {
        w.turn();
        assert!(w.going() <= 1);
    }
    w.turn();
    for id in [a.0, b.0, c.0] {
        assert_eq!(w.state(id), "done", "{}", w.message(id));
    }
    assert_eq!(w.merged(), vec![c.0, a.0, b.0]);
    assert!(w.exists("Keep/0.jpg") && w.exists("Backup 2019/10.jpg") && w.exists("Photos/20.jpg"));
    assert!(!w.exists("Other") && !w.exists("Backup 2020") && !w.exists("Old PC dump"));
    // Each merge keeps its own Undo.
    let text = w.engine.undo_merge(&w.conn, &Who::Owner, a.0).unwrap();
    assert!(
        text.contains("undid the merge of Other into Keep"),
        "{text}"
    );
    assert!(w.exists("Other/0.jpg"));
    assert!(!w.exists("Backup 2020/10.jpg"), "the other merges stand");
}

/// 16 B.1: never two at once. Two merges into the same folder cannot share anything: the second
/// waits, copies nothing, until the first is over; then it is planned again and goes.
#[test]
fn never_two_at_once_the_second_waits_until_the_first_is_over() {
    let w = world(&[("Keep", "Other"), ("Spare", "Work")]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    let b = w.merge(&Who::Owner, "Keep", "Work");
    assert!(!w.start(&Who::Owner, &a));
    assert!(w.start(&Who::Owner, &b));
    w.turn();
    assert_eq!(w.state(a.0), "done", "{}", w.message(a.0));
    assert_eq!(w.state(b.0), "queued");
    let (started, done_files): (Option<i64>, i64) = w
        .conn
        .query_row(
            "SELECT started,done_files FROM copy_jobs WHERE id=?1",
            [b.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((started, done_files), (None, 0), "nothing of it began");
    assert!(w.exists("Work/10.jpg"));
    w.turn();
    assert_eq!(w.state(b.0), "done", "{}", w.message(b.0));
    // Keep gained Other's files before Work's turn: that is no change that skips it.
    assert!(w.exists("Keep/0.jpg") && w.exists("Keep/notes.txt"));
    assert!(!w.exists("Work"));
    assert_eq!(w.merged(), vec![a.0, b.0]);
}

/// 16 B.1 and B.4: at its turn a queued merge is planned again; when its folders changed it is
/// skipped with a plain reason and nothing is done, and the queue goes on.
#[test]
fn a_queued_merge_whose_folder_changed_is_skipped_and_nothing_is_done() {
    let w = world(&[
        ("Keep", "Other"),
        ("Backup 2019", "Backup 2020"),
        ("Photos", "Old PC dump"),
    ]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    let b = w.merge(&Who::Owner, "Backup 2019", "Backup 2020");
    let c = w.merge(&Who::Owner, "Photos", "Old PC dump");
    w.start(&Who::Owner, &a);
    w.start(&Who::Owner, &b);
    w.start(&Who::Owner, &c);
    // After the Plans: a file of one is written again, the folder of the other is renamed.
    std::fs::write(w.place.root().join("Backup 2020/10.jpg"), noise(99, 3000)).unwrap();
    std::fs::rename(
        w.place.root().join("Old PC dump"),
        w.place.root().join("Spare"),
    )
    .unwrap();
    let before = tree(&w.place);
    for _ in 0..4 {
        w.turn();
    }
    assert_eq!(w.state(a.0), "done", "{}", w.message(a.0));
    for (id, why) in [
        (b.0, "Backup 2020/10.jpg changed since the Plan."),
        (c.0, "Old PC dump is not there any more."),
    ] {
        assert_eq!(w.state(id), "skipped");
        let m = w.message(id);
        assert!(m.contains(why), "{m}");
        assert!(
            m.contains("was skipped at its turn") && m.contains("Nothing was done"),
            "{m}"
        );
    }
    // Nothing of theirs was copied or moved.
    let after = tree(&w.place);
    for (path, entry) in &before {
        let p = String::from_utf8_lossy(path);
        if p.starts_with("Backup") || p.starts_with("Photos") || p.starts_with("Spare") {
            assert_eq!(after.get(path), Some(entry), "{p}");
        }
    }
    assert_eq!(
        after
            .keys()
            .filter(|p| p.starts_with(b"Backup 2019/"))
            .count(),
        2,
        "no copy into Backup 2019"
    );
    let hist = w.history();
    assert!(
        hist.contains("The merge of Backup 2020 into Backup 2019 was skipped"),
        "{hist}"
    );
}

/// 16 B.1 and B.4: Stop for a waiting one takes it out of the queue and nothing is done; one
/// that began goes on. Roles as today: the person who asked, or the owner; nobody else.
#[test]
fn stop_of_a_waiting_merge_takes_it_out_and_only_its_person_or_the_owner_may() {
    let w = world(&[
        ("Keep", "Other"),
        ("Kids/Asha/Album copy", "Kids/Asha/Trip 2019"),
        ("Backup 2019", "Backup 2020"),
    ]);
    let asha_id = tidydrive::auth::set_person(
        &w.conn,
        "Asha",
        tidydrive::auth::Role::Family,
        &["Kids/Asha".into()],
        Some("asha's password!"),
    )
    .unwrap();
    let ravi_id = tidydrive::auth::set_person(
        &w.conn,
        "Ravi",
        tidydrive::auth::Role::Family,
        &["Kids/Ravi".into()],
        Some("ravi's password!"),
    )
    .unwrap();
    let asha = Who::family(&w.conn, asha_id).unwrap().unwrap();
    let ravi = Who::family(&w.conn, ravi_id).unwrap().unwrap();
    let a = w.merge(&Who::Owner, "Keep", "Other");
    let b = w.merge(&asha, "Kids/Asha/Album copy", "Kids/Asha/Trip 2019");
    let c = w.merge(&Who::Owner, "Backup 2019", "Backup 2020");
    w.start(&Who::Owner, &a);
    assert!(w.start(&asha, &b));
    assert!(w.start(&Who::Owner, &c));
    let refusal = |r: anyhow::Result<String>| r.unwrap_err().downcast::<Refusal>().unwrap();

    // Someone else's: refused, as not allowed.
    assert!(refusal(w.engine.stop_queued(&w.conn, &ravi, b.0)).not_allowed);
    assert!(refusal(w.engine.stop_queued(&w.conn, &asha, c.0)).not_allowed);
    // Asha sees only her own in the queue, as waiting, without a number that counts others'.
    let line = copy::in_line(&w.conn, &asha).unwrap();
    assert_eq!(line.len(), 1);
    assert_eq!(line[0]["id"].as_i64(), Some(b.0));
    assert_eq!(line[0]["state"], "queued");
    assert!(line[0].get("place").is_none(), "{}", line[0]);
    // Her own: stopped. The owner may stop anyone's waiting one.
    let text = w.engine.stop_queued(&w.conn, &asha, b.0).unwrap();
    assert!(
        text.contains("Asha stopped the merge of Kids › Asha › Trip 2019 into Kids › Asha › Album copy before it began. Nothing was done."),
        "{text}"
    );
    w.engine.stop_queued(&w.conn, &Who::Owner, c.0).unwrap();
    assert_eq!(
        (w.state(b.0), w.state(c.0)),
        ("stopped".into(), "stopped".into())
    );
    assert!(
        refusal(w.engine.stop_queued(&w.conn, &asha, b.0))
            .text
            .contains("not waiting any more")
    );

    // One that began goes on to its end.
    w.conn
        .execute(
            "UPDATE copy_jobs SET state='running', started=1 WHERE id=?1",
            [a.0],
        )
        .unwrap();
    assert!(
        refusal(w.engine.stop_queued(&w.conn, &Who::Owner, a.0))
            .text
            .contains("has begun")
    );
    w.turn();
    w.turn();
    assert_eq!(w.state(a.0), "done", "{}", w.message(a.0));
    assert_eq!(
        (w.state(b.0), w.state(c.0)),
        ("stopped".into(), "stopped".into())
    );
    assert!(w.exists("Kids/Asha/Trip 2019/10.jpg") && w.exists("Backup 2020/20.jpg"));
    assert!(!w.exists("Kids/Asha/Album copy/10.jpg") && !w.exists("Backup 2019/20.jpg"));
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

/// 04 E and 16 B.1: the overlap rule holds between a waiting merge and the file actions: what
/// it reads, writes or renames is held while it waits; elsewhere is free.
#[test]
fn a_waiting_merge_holds_its_folders_against_file_actions() {
    let w = world(&[("Keep", "Other"), ("Backup 2019", "Backup 2020")]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    w.start(&Who::Owner, &a);
    let (bid, bplan) = w
        .engine
        .plan_merge(
            &w.conn,
            &Who::Owner,
            w.dir("Backup 2019"),
            w.dir("Backup 2020"),
            Some("Backup 2019-2020"),
            30,
        )
        .unwrap();
    assert!(w.start(&Who::Owner, &(bid, bplan.button)));
    assert_eq!(w.state(bid), "queued");
    let seen: Seen = tidydrive::access::seen(&w.conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let problem = |req: Value| {
        let req: Request = serde_json::from_value(req).unwrap();
        w.engine.plan_files(&w.conn, &cx, &req).unwrap().1.problem
    };
    let wait = "Wait for the copy into the Main folder, or the merge, to finish.";
    assert_eq!(
        problem(
            json!({"action": "rename", "things": [rel("Backup 2020/10.jpg")], "name": hex_of(b"b.jpg")})
        ),
        wait,
        "the folder that goes"
    );
    assert_eq!(
        problem(
            json!({"action": "new_folder", "to": rel("Backup 2019"), "name": hex_of(b"Album")})
        ),
        wait,
        "the folder that stays"
    );
    assert_eq!(
        problem(
            json!({"action": "new_folder", "to": rel(""), "name": hex_of(b"Backup 2019-2020")})
        ),
        wait,
        "the name it gives at the end"
    );
    assert_eq!(
        problem(json!({"action": "delete", "things": [rel("Backup 2020")]})),
        wait
    );
    assert_eq!(
        problem(json!({"action": "new_folder", "to": rel(""), "name": hex_of(b"Album")})),
        "",
        "elsewhere is free"
    );
    // Stopped, it holds nothing.
    w.engine.stop_queued(&w.conn, &Who::Owner, bid).unwrap();
    assert_eq!(
        problem(
            json!({"action": "rename", "things": [rel("Backup 2020/10.jpg")], "name": hex_of(b"b.jpg")})
        ),
        ""
    );
}

/// 16 B.2: a merge's Safe Bin step comes only after a scan that began after its own copies. A
/// scan cut short that began before them is finished, and then one more is made.
#[test]
fn the_safe_bin_step_comes_only_after_a_scan_that_began_after_the_copies() {
    let w = world(&[("Keep", "Other")]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    // A scan that began before the copies and was cut short.
    let early = tidydrive::scan::begin(&w.conn, &w.config).unwrap();
    w.start(&Who::Owner, &a);
    w.turn();
    assert_eq!(w.state(a.0), "done", "{}", w.message(a.0));
    let copied_at = w.result(a.0)["copiedAt"].as_i64().unwrap();
    assert!(copied_at >= early);
    let later: Vec<i64> = w
        .runs_done()
        .into_iter()
        .filter(|r| *r > copied_at)
        .collect();
    assert_eq!(
        later.len(),
        1,
        "one scan after the copies: {:?}",
        w.runs_done()
    );
    assert!(
        w.runs_done().contains(&early),
        "the early one was finished first"
    );
    assert!(w.result(a.0)["batch"].is_string());
    assert!(!w.exists("Other"));
}

/// 16 B.2: merges waiting in a row share one scan where that is safe (no folder in common),
/// and they still finish in their order; where they share a folder, each has its own scan.
#[test]
fn merges_in_a_row_share_one_scan_only_when_their_folders_are_apart() {
    let w = world(&[
        ("Keep", "Other"),
        ("Backup 2019", "Backup 2020"),
        ("Photos", "Old PC dump"),
    ]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    let b = w.merge(&Who::Owner, "Backup 2019", "Backup 2020");
    w.start(&Who::Owner, &a);
    w.start(&Who::Owner, &b);
    let scans = w.runs_done().len();
    w.turn();
    assert_eq!(w.state(a.0), "done", "{}", w.message(a.0));
    assert_eq!(w.state(b.0), "parked", "its copies made, the scan shared");
    w.turn();
    assert_eq!(w.state(b.0), "done", "{}", w.message(b.0));
    assert_eq!(w.runs_done().len(), scans + 1, "one scan for both");
    let shared = *w.runs_done().last().unwrap();
    for id in [a.0, b.0] {
        assert!(w.result(id)["copiedAt"].as_i64().unwrap() < shared);
    }
    assert_eq!(w.merged(), vec![a.0, b.0]);

    // Into the same folder: no sharing, a scan each.
    let c = w.merge(&Who::Owner, "Photos", "Old PC dump");
    let d = w.merge(&Who::Owner, "Photos", "Keep");
    w.start(&Who::Owner, &c);
    w.start(&Who::Owner, &d);
    let scans = w.runs_done().len();
    w.turn();
    assert_eq!(
        (w.state(c.0), w.state(d.0)),
        ("done".into(), "queued".into())
    );
    w.turn();
    assert_eq!(w.state(d.0), "done", "{}", w.message(d.0));
    assert_eq!(w.runs_done().len(), scans + 2);
}

// ---- Through the server: the routes, the roles, and the scan's progress in the job ----

fn id_of(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut tree = server.get("/api/tree/0", cookie).json();
    let mut id = 0;
    for name in path.split('/') {
        id = tree["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {tree}"))["id"]
            .as_i64()
            .unwrap();
        tree = server.get(&format!("/api/tree/{id}"), cookie).json();
    }
    id
}

fn plan_merge(server: &Server, cookie: &str, keep: i64, goes: i64) -> Value {
    let p = server.post(
        "/api/copy/plan",
        cookie,
        &json!({"kind": "merge", "dir": keep, "other": goes, "days": 30}).to_string(),
    );
    assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
    p.json()
}

fn run(server: &Server, cookie: &str, plan: &Value) -> running::Reply {
    server.post(
        "/api/copy/run",
        cookie,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    )
}

/// 16 B.1, B.2, B.4 through the server: while the first merge's scan waits (the scan is paused),
/// a second is queued, not refused; the job shows the scan's phase and counts; the queue lists
/// both in order; family see and stop only their own; a viewer stops nothing.
#[test]
fn the_queue_through_the_server_with_roles_as_today_and_the_scan_shown() {
    let place = Place::new();
    place.put("Keep/notes.txt", &noise(1, 1500));
    place.put("Other/a.jpg", &noise(2, 300_000));
    place.put("Kids/Asha/Album copy/0.jpg", &noise(3, 2000));
    place.put("Kids/Asha/Trip 2019/1.jpg", &noise(4, 2000));
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = server.person(&owner, "Ravi", "family", &["Kids/Ravi"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Kids"]);
    let a = plan_merge(
        &server,
        &owner,
        id_of(&server, &owner, "Keep"),
        id_of(&server, &owner, "Other"),
    );
    let b = plan_merge(
        &server,
        &asha,
        id_of(&server, &owner, "Kids/Asha/Album copy"),
        id_of(&server, &owner, "Kids/Asha/Trip 2019"),
    );
    // The scan holds still while paused, so the first merge waits at its scan step.
    assert_eq!(server.post("/api/pause", &owner, "{}").code, 200);
    let r = run(&server, &owner, &a);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["queued"], false);
    let job = server.wait_for(&owner, &format!("/api/copy/jobs/{}", a["id"]), |j| {
        j["step"] == "scan" && j["scan"]["phase"].is_string()
    });
    assert_eq!(job["place"], 1);
    // Paused at its first look, the scan is listing (walk) and has its counts so far.
    assert_eq!(job["scan"]["phase"], "walk", "{job}");
    for n in ["folders", "files", "filesLeft"] {
        assert!(job["scan"][n].is_i64(), "{n}: {job}");
    }

    let r = run(&server, &asha, &b);
    assert_eq!(
        r.code,
        200,
        "queued, not refused: {}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.json()["queued"], true);
    let line = server.get("/api/copy/queue", &owner).json();
    let order: Vec<(Value, Value, Value)> = line
        .as_array()
        .unwrap()
        .iter()
        .map(|j| (j["id"].clone(), j["place"].clone(), j["state"].clone()))
        .collect();
    assert_eq!(
        order,
        vec![
            (a["id"].clone(), json!(1), json!("running")),
            (b["id"].clone(), json!(2), json!("queued"))
        ]
    );
    let mine = server.get("/api/copy/queue", &asha).json();
    assert_eq!(mine.as_array().unwrap().len(), 1, "{mine}");
    assert_eq!(mine[0]["id"], b["id"]);
    assert!(
        mine[0].get("place").is_none(),
        "no number for family: {mine}"
    );
    // It names no folder she may not see: not the owner's merge.
    for word in ["Keep", "Other", "Sam"] {
        assert!(!mine.to_string().contains(word), "{word} in {mine}");
    }
    // Viewers of both kinds get neither route.
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    for viewer in [&neha, &tara] {
        assert_eq!(server.get("/api/copy/queue", viewer).code, 403);
        assert_eq!(
            server
                .post(
                    "/api/copy/stop",
                    viewer,
                    &json!({"id": b["id"]}).to_string()
                )
                .code,
            403
        );
    }

    let stop = |cookie: &str, id: &Value| {
        server.post("/api/copy/stop", cookie, &json!({"id": id}).to_string())
    };
    assert_eq!(stop(&neha, &b["id"]).code, 403, "a viewer stops nothing");
    assert_eq!(stop(&ravi, &b["id"]).code, 403, "nor someone else");
    assert_eq!(stop(&asha, &a["id"]).code, 403);
    assert_eq!(stop(&owner, &a["id"]).code, 409, "one that began goes on");
    let r = stop(&asha, &b["id"]);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        r.json()["text"]
            .as_str()
            .unwrap()
            .contains("before it began")
    );

    assert_eq!(server.post("/api/resume", &owner, "{}").code, 200);
    let end = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let j = server
            .get(&format!("/api/copy/jobs/{}", a["id"]), &owner)
            .json();
        if j["state"] == "done" {
            break;
        }
        assert!(std::time::Instant::now() < end, "{j}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let b_now = server
        .get(&format!("/api/copy/jobs/{}", b["id"]), &asha)
        .json();
    assert_eq!(b_now["state"], "stopped");
    assert!(place.root().join("Kids/Asha/Trip 2019/1.jpg").exists());
    assert!(!place.root().join("Kids/Asha/Album copy/1.jpg").exists());
    assert!(
        server
            .get("/api/copy/queue", &owner)
            .json()
            .as_array()
            .unwrap()
            .is_empty()
    );
}

/// 04 E, the other way round (G2 rebase onto T1a's file jobs): a file job that waits for the
/// worker, or runs, holds its things and its target against a new merge, as a waiting merge holds
/// its folders against file actions. Merges and file jobs share the one worker, so a merge pressed
/// behind a file job over its folders would run on a Plan that file job changes. It is refused
/// in the file job's words, and a merge of folders elsewhere goes as usual.
#[test]
fn a_file_job_that_waits_holds_its_folders_against_a_new_merge() {
    let w = world(&[("Keep", "Other"), ("Backup 2019", "Backup 2020")]);
    let seen: Seen = tidydrive::access::seen(&w.conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let req: Request = serde_json::from_value(
        json!({"action": "copy", "things": [rel("Other/0.jpg")], "to": rel("Backup 2019")}),
    )
    .unwrap();
    let (fid, fplan) = w.engine.plan_files(&w.conn, &cx, &req).unwrap();
    assert_eq!(fplan.problem, "");
    match w
        .engine
        .run_files(&w.conn, &cx, fid, &fplan.button, None)
        .unwrap()
    {
        tidydrive::safe::ops::plan::Ran::Job(_) => {}
        other => panic!("a copy is a job: {other:?}"),
    }
    // Its things (Other/0.jpg) lie in the folder that goes; its target is the folder that stays.
    for (keep, goes) in [("Keep", "Other"), ("Backup 2019", "Backup 2020")] {
        let plan = w.merge(&Who::Owner, keep, goes);
        let r = w
            .engine
            .start_copy(&w.conn, &Who::Owner, plan.0, &plan.1)
            .unwrap_err()
            .downcast::<Refusal>()
            .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"));
        assert_eq!(
            r.text, "Wait for the copy into Backup 2019 to finish.",
            "{keep}"
        );
        assert_eq!(w.state(plan.0), "planned", "nothing started");
    }
    // Folders apart from the file job: the merge goes.
    let free = world(&[("Keep", "Other")]);
    let plan = free.merge(&Who::Owner, "Keep", "Other");
    assert!(!free.start(&Who::Owner, &plan));
}

/// Safety review of the hotfix, NIT 1 (planning BB): a Plan pressed twice at the same moment
/// (two requests, each with its own connection, both past the checks) starts once. The press
/// that loses is refused in words and writes no second "started" line to History.
#[test]
fn a_plan_pressed_twice_at_once_starts_once_and_says_so_once() {
    let place = Place::new();
    place.put("Keep/notes.txt", &noise(1, 1500));
    place.put("Other/a.jpg", &noise(2, 2500));
    let (server, config) = serve_root(
        &place,
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "copy_press:600".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge", "dir": id("Keep"), "other": id("Other"), "days": 30}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    let body = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let answers: Vec<(u16, String)> = std::thread::scope(|s| {
        let press = || {
            let r = server.post("/api/copy/run", &owner, &body);
            (r.code, String::from_utf8_lossy(&r.body).into_owned())
        };
        let a = s.spawn(press);
        let b = s.spawn(press);
        vec![a.join().unwrap(), b.join().unwrap()]
    });
    let mut sorted = answers.clone();
    sorted.sort();
    assert_eq!(sorted[0].0, 200, "{answers:?}");
    // The other press is refused in words (code review of round 2, NIT 7).
    assert_eq!(sorted[1].0, 409, "the second press is refused: {answers:?}");
    assert!(
        sorted[1].1.contains("That Plan was used already"),
        "{answers:?}"
    );
    let started: i64 = conn
        .query_row(
            "SELECT count(*) FROM history WHERE text LIKE '%started merging%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(started, 1);
}

/// Security review of group 2, NIT 7 (planning AZ): the owner's file job that holds a family
/// member's merge is not named to them. Its target may be a folder they cannot see, a hidden one
/// too; they are told to wait, and nothing starts.
#[test]
fn a_file_job_that_holds_a_family_merge_is_not_named_to_them() {
    let mut w = world(&[("Kids/Keep", "Kids/Other")]);
    w.place.put("Owner only/x.txt", &noise(90, 1100));
    w.conn = w.place.scan(&w.config);
    let seen: Seen = tidydrive::access::seen(&w.conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let req: Request = serde_json::from_value(
        json!({"action": "copy", "things": [rel("Kids/Other/0.jpg")], "to": rel("Owner only")}),
    )
    .unwrap();
    let (fid, fplan) = w.engine.plan_files(&w.conn, &cx, &req).unwrap();
    assert_eq!(fplan.problem, "");
    match w
        .engine
        .run_files(&w.conn, &cx, fid, &fplan.button, None)
        .unwrap()
    {
        tidydrive::safe::ops::plan::Ran::Job(_) => {}
        other => panic!("a copy is a job: {other:?}"),
    }
    w.conn
        .execute(
            "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x','[\"Keep\",\"Other\"]','family',1)",
            [],
        )
        .unwrap();
    let asha = Who::Family {
        id: w.conn.last_insert_rowid(),
        name: "Asha".into(),
        folders: vec![b"Kids".to_vec()],
    };
    let plan = w.merge(&asha, "Kids/Keep", "Kids/Other");
    let r = w
        .engine
        .start_copy(&w.conn, &asha, plan.0, &plan.1)
        .unwrap_err()
        .downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"));
    assert_eq!(r.text, "Wait for another job to finish.");
    assert!(!r.text.contains("Owner only"), "{}", r.text);
    assert_eq!(w.state(plan.0), "planned", "nothing started");
}

/// Planning AL SHOULD 1: the press holds every folder of the merge, the name it gives the folder
/// that stays at the end too (queue::held), as its turn does. A file job that waits over a folder
/// made at that name after the Plan refuses the press in its own words, and nothing starts.
#[test]
fn the_press_holds_the_name_a_merge_gives_at_the_end() {
    let mut w = world(&[("Keep", "Other")]);
    let plan = {
        let (id, plan) = w
            .engine
            .plan_merge(
                &w.conn,
                &Who::Owner,
                w.dir("Keep"),
                w.dir("Other"),
                Some("Keep 2"),
                30,
            )
            .unwrap();
        (id, plan.button)
    };
    // After the Plan, a folder comes at that name, and a copy into it waits for the worker.
    w.place.put("Keep 2/a.txt", &noise(70, 1200));
    w.place.put("Box/b.txt", &noise(71, 1300));
    w.conn = w.place.scan(&w.config);
    let seen: Seen = tidydrive::access::seen(&w.conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let req: Request = serde_json::from_value(
        json!({"action": "copy", "things": [rel("Box/b.txt")], "to": rel("Keep 2")}),
    )
    .unwrap();
    let (fid, fplan) = w.engine.plan_files(&w.conn, &cx, &req).unwrap();
    assert_eq!(fplan.problem, "");
    match w
        .engine
        .run_files(&w.conn, &cx, fid, &fplan.button, None)
        .unwrap()
    {
        tidydrive::safe::ops::plan::Ran::Job(_) => {}
        other => panic!("a copy is a job: {other:?}"),
    }
    let r = w
        .engine
        .start_copy(&w.conn, &Who::Owner, plan.0, &plan.1)
        .unwrap_err()
        .downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"));
    assert_eq!(r.text, "Wait for the copy into Keep 2 to finish.");
    assert_eq!(w.state(plan.0), "planned", "nothing started");
}

/// Planning AL SHOULD 2: the turn check. A merge that waits its turn behind another is skipped
/// at its turn when a file job waits or runs over its folders then, in the file job's words, and
/// nothing of it is done; the queue goes on. The press and the file job's start each refuse the
/// other, so the engine never lets the two come about one after the other; the test puts the
/// file job in its waiting state as its start would (the same statement), behind the press's
/// back, as an older index or a hand-made row could have it.
#[test]
fn a_file_job_busy_over_a_queued_merge_at_its_turn_skips_it() {
    let w = world(&[
        ("Keep", "Other"),
        ("Backup 2019", "Backup 2020"),
        ("Photos", "Old PC dump"),
    ]);
    let a = w.merge(&Who::Owner, "Keep", "Other");
    let b = w.merge(&Who::Owner, "Backup 2019", "Backup 2020");
    assert!(!w.start(&Who::Owner, &a));
    // A copy into b's folder that stays is planned; b is pressed and waits its turn; the copy
    // waits for the worker too.
    let seen: Seen = tidydrive::access::seen(&w.conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let req: Request = serde_json::from_value(
        json!({"action": "copy", "things": [rel("Photos/notes.txt")], "to": rel("Backup 2019")}),
    )
    .unwrap();
    let (fid, fplan) = w.engine.plan_files(&w.conn, &cx, &req).unwrap();
    assert_eq!(fplan.problem, "");
    assert!(w.start(&Who::Owner, &b), "b waits its turn");
    assert_eq!(
        w.conn
            .execute(
                "UPDATE file_jobs SET state='waiting', step='' WHERE id=?1 AND state='planned'",
                [fid],
            )
            .unwrap(),
        1
    );
    let before_b = w.exists("Backup 2019/10.jpg");
    for _ in 0..4 {
        w.turn();
    }
    assert_eq!(w.state(a.0), "done", "{}", w.message(a.0));
    assert_eq!(w.state(b.0), "skipped", "{}", w.message(b.0));
    let m = w.message(b.0);
    assert!(
        m.contains("Wait for the copy into Backup 2019 to finish."),
        "{m}"
    );
    assert!(m.contains("Nothing was done"), "{m}");
    assert_eq!(
        w.exists("Backup 2019/10.jpg"),
        before_b,
        "nothing of b was done"
    );
    assert!(w.exists("Backup 2020/10.jpg"));
}
