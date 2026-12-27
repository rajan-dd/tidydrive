//! Move as a job (T1b-2; planning AQ 1, 2 and 4): a move inside the Archive of more than 200
//! things runs on the worker with progress and Stop: no-replace renames that follow the
//! person's answer for a name taken at the run, a hold from the press and every check again at
//! its start, one History line that says how many went and stayed, and an Undo that moves back
//! exactly those. Through the server: Stop and a restart in the middle. Made-up names only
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
use std::time::{Duration, Instant};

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

fn job_web(server: &Server, owner: &str, id: i64) -> Value {
    server.get(&format!("/api/files/jobs/{id}"), owner).json()
}

fn wait_web(server: &Server, owner: &str, id: i64, done: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let j = job_web(server, owner, id);
        if done(&j) {
            return j;
        }
        assert!(Instant::now() < end, "{j}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn ended(j: &Value) -> bool {
    matches!(j["state"].as_str(), Some("done" | "stopped" | "failed"))
}

fn press_web(server: &Server, owner: &str) -> i64 {
    let plan = server.post("/api/files/plan", owner, &request(None).to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["instant"], false, "{plan}");
    let run = server.post(
        "/api/files/run",
        owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    run.json()["job"].as_i64().unwrap()
}

fn count_in(place: &Place, folder: &str) -> usize {
    (0..MANY)
        .filter(|i| place.root().join(format!("{folder}/{i:03}.txt")).exists())
        .count()
}

/// AQ 4: Stop in the middle: what moved stays moved, the one line says how many went and
/// stayed, and its Undo moves back exactly those.
#[test]
fn stop_in_the_middle_keeps_what_moved_and_undo_moves_back_exactly_those() {
    let place = place();
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "move_job:30".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    wait_web(&server, &owner, id, |j| {
        j["doneFiles"].as_i64().unwrap_or(0) >= 3
    });
    let stop = server.post(
        "/api/files/jobs/stop",
        &owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(stop.code, 200, "{}", String::from_utf8_lossy(&stop.body));
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "stopped", "{j}");
    let went = count_in(&place, "New");
    let stayed = count_in(&place, "Old");
    assert_eq!(went + stayed, MANY);
    assert!(went >= 3 && stayed > 0, "{went} {stayed}");
    let msg = j["message"].as_str().unwrap();
    assert!(msg.contains(&format!("moved {went} files")), "{msg}");
    assert!(
        msg.contains(&format!("{stayed} things stayed where they were")),
        "{msg}"
    );
    assert!(msg.contains("Then it stopped: Stop was pressed."), "{msg}");
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": j["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    let undo = undo.json();
    if let Some(u) = undo["job"].as_i64() {
        wait_web(&server, &owner, u, ended);
    }
    assert_eq!(count_in(&place, "Old"), MANY, "every one back");
    assert_eq!(count_in(&place, "New"), 0);
}

/// AQ 4 and the must-hold of T1 ("a job cut by a restart goes on at its step"): the program
/// dies in the middle; at the next start the job goes on where it was, the things moved before
/// are not moved twice, and the job has one History line.
#[test]
fn a_restart_in_the_middle_goes_on_and_moves_each_thing_once() {
    let place = place();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let wait_up = |server: &Server| {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                Instant::now() < end,
                "{}",
                std::fs::read_to_string(&server.log).unwrap()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut server = launch(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "files_move:50".into())],
    );
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(count_in(&place, "New") > 0 && count_in(&place, "Old") > 0);
    drop(server);
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(count_in(&place, "New"), MANY);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let lines: i64 = conn
        .query_row(
            "SELECT count(*) FROM history WHERE kind='moved_to'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(lines, 1);
    assert!(
        !place.root().join("New/000 (2).txt").exists(),
        "nothing moved twice"
    );
}

/// Planning AV 1 (AQ 4): a move job cut by a stop of the program while Stop was asked ends as
/// stopped at the next start; its row, its History line and its words all say how many moved.
#[test]
fn a_cut_move_jobs_row_history_and_words_all_say_how_many_moved() {
    let place = place();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let wait_up = |_server: &Server| {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut server = launch(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "files_move:50".into())],
    );
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    // Stop had been asked when the program stopped.
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute("UPDATE file_jobs SET state='stopping' WHERE id=?1", [id])
        .unwrap();
    drop(conn);
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "stopped", "{j}");
    let moved = count_in(&place, "New");
    assert!(moved > 0 && moved < MANY, "{moved}");
    assert_eq!(j["doneFiles"], moved, "the row: {j}");
    let n = format!("{moved} files");
    assert!(
        j["message"].as_str().unwrap().contains(&n),
        "the words: {j}"
    );
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let text: String = conn
        .query_row(
            "SELECT text FROM history WHERE kind='moved_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(text.contains(&n), "the History line: {text}");
}

fn launch_up(path: &std::path::PathBuf, port: u16, env: &[(&str, String)]) -> Server {
    let server = launch(path, port, env);
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
    server
}

fn moved_line(config: &tidydrive::config::Config) -> (i64, String, usize) {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (seq, text, detail): (i64, String, String) = conn
        .query_row(
            "SELECT seq,text,detail FROM history WHERE kind='moved_to' ORDER BY seq LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let d: Value = serde_json::from_str(&detail).unwrap();
    (seq, text, d["items"].as_array().map_or(0, Vec::len))
}

/// Planning AW (safety MUST 1): the program killed between a rename and its `moved` line while
/// Stop was asked. At the next start the thing is found at its new name by device and inode and
/// counted as moved: the row, the History line and its items (so its Undo) all say so, and the
/// index knows it at its new name.
#[test]
fn a_kill_after_a_rename_while_stopping_counts_that_thing_as_moved() {
    let place = place();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let mut server = launch_up(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "move_job_renamed:50".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    assert!(
        place.root().join("New/049.txt").exists(),
        "the 50th was renamed"
    );
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute("UPDATE file_jobs SET state='stopping' WHERE id=?1", [id])
        .unwrap();
    drop(conn);
    let server = launch_up(&path, port, &[]);
    let owner = server.login();
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "stopped", "{j}");
    let moved = count_in(&place, "New");
    assert_eq!(moved, 50, "{j}");
    assert_eq!(j["doneFiles"], 50, "the row: {j}");
    let (seq, text, items) = moved_line(&config);
    assert!(text.contains("moved 50 files"), "{text}");
    assert_eq!(items, 50, "its Undo takes back all 50");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let new = tidydrive::db::dir_at(&conn, root, b"New").unwrap().unwrap();
    let indexed: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE dir_id=?1 AND name=?2",
            rusqlite::params![new, b"049.txt".to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexed, 1, "the index follows it");
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    let end = Instant::now() + Duration::from_secs(60);
    while count_in(&place, "Old") != MANY {
        assert!(
            Instant::now() < end,
            "Undo put back {}",
            count_in(&place, "Old")
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Planning AW (safety MUST 1): the `moved` line cannot be written after a rename. The job
/// fails, and its end still counts that thing as moved, with its records.
#[test]
fn a_record_that_cannot_be_written_after_a_rename_still_counts_the_thing() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "move_job_moved_write:10".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "failed", "{j}");
    let moved = count_in(&place, "New");
    assert_eq!(moved, 10, "{j}");
    assert_eq!(j["doneFiles"], 10, "the row: {j}");
    let (_, text, items) = moved_line(&config);
    assert!(text.contains("moved 10 files"), "{text}");
    assert_eq!(items, 10);
}

/// Planning AX 3(a): a folder sync that fails after the rename was done: the thing is at its
/// new name and not at its old one, so it is moved, never written as "stayed".
#[test]
fn a_sync_that_fails_after_a_rename_is_still_a_move() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_move_sync:5".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(count_in(&place, "New"), MANY);
    let (_, text, items) = moved_line(&config);
    assert!(text.contains("moved 201 files"), "{text}");
    assert!(!text.contains("stayed"), "{text}");
    assert_eq!(items, MANY);
}

/// Code review of group 2, SHOULD 4 (planning AY 4): the Jobs list, asked every 4 s, answers a
/// big move's Undo state the cheap way (each thing still as the move left it), never the whole
/// reverse Plan, which is for the press. Here the full Plan of a list's Undo state is held for
/// 3 s (a test-only hook): the poll answers well before that, and still offers Undo.
#[test]
fn the_jobs_poll_answers_a_big_moves_undo_state_without_the_whole_plan() {
    let place = place();
    let (server, _config) = serve_root(
        &place,
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "undo_list_plan:3000".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "done", "{j}");
    let t = Instant::now();
    let list = server.get("/api/files/jobs", &owner);
    let took = t.elapsed();
    assert_eq!(list.code, 200, "{}", String::from_utf8_lossy(&list.body));
    let list = list.json();
    let row = list["jobs"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == id))
        .cloned()
        .unwrap_or_else(|| panic!("{list}"));
    assert!(took < Duration::from_millis(1500), "the poll took {took:?}");
    assert_eq!(row["canUndo"], true, "{row}");
    // A thing changed since the move: the cheap answer says so too.
    std::fs::write(place.root().join("New/000.txt"), b"changed").unwrap();
    let list = server.get("/api/files/jobs", &owner).json();
    let row = list["jobs"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == id).cloned())
        .unwrap_or_else(|| panic!("{list}"));
    assert_eq!(row["canUndo"], false, "{row}");
    assert!(
        row["undoWhy"]
            .as_str()
            .unwrap_or_default()
            .contains("000.txt is not as the action left it"),
        "{row}"
    );
    // Under a button nobody pressed, no "Nothing was changed." (UI review of round 2, NIT 9;
    // group 3 T7).
    assert!(
        !row["undoWhy"]
            .as_str()
            .unwrap_or_default()
            .contains("Nothing was changed"),
        "{row}"
    );
}

/// Coordinator's ruling CQ 5: the index does not follow one rename of a move job. That is a
/// doubt, never a lost record: the job goes on to its end, every thing has its record, the
/// History line is written and says what is in doubt, and its Undo brings everything back.
#[test]
fn a_move_the_index_could_not_follow_still_ends_with_its_line_and_its_undo() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "index_follow:10".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(count_in(&place, "New"), MANY);
    let (seq, text, items) = moved_line(&config);
    assert_eq!(items, MANY, "{text}");
    assert!(text.contains("moved 201 files"), "{text}");
    assert!(
        text.contains("The list of files could not follow 1 of them yet"),
        "{text}"
    );
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let missed: i64 = conn
        .query_row("SELECT count(*) FROM index_missed", [], |r| r.get(0))
        .unwrap();
    assert_eq!(missed, 1);
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    let back = undo.json()["job"].as_i64().expect("the Undo is a job");
    let j = wait_web(&server, &owner, back, ended);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(count_in(&place, "Old"), MANY);
}

/// A mark that still names the place a folder comes to (of a folder that was there before) does
/// not stop the moved folder's own marks: what is kept by path is the moved folder's.
#[test]
fn an_old_mark_at_the_new_place_does_not_stop_the_marks_of_what_comes_there() {
    let place = Place::new();
    place.put("Old/Trip/a.jpg", &noise(1, 900));
    place.put("New/keep.txt", &noise(2, 900));
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    for (path, label) in [("Old/Trip", "Trips"), ("New/Trip", "Long gone")] {
        conn.execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,?2,'Sam',1)",
            rusqlite::params![path.as_bytes(), label],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES(?1,?2,?3,'Sam',1)",
            rusqlite::params![label, path.as_bytes(), label],
        )
        .unwrap();
    }
    conn.execute("DELETE FROM leave_marks WHERE label='Trips'", [])
        .unwrap();
    let ask = json!({"action": "move", "things": [rel("Old/Trip")], "to": rel("New")});
    let plan = server
        .post("/api/files/plan", &owner, &ask.to_string())
        .json();
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    if let Some(job) = ran.json()["job"].as_i64() {
        wait_web(&server, &owner, job, ended);
    }
    let labels: Vec<(Vec<u8>, String)> = conn
        .prepare("SELECT path,label FROM folder_labels")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(labels, [(b"New/Trip".to_vec(), "Trips".to_string())]);
    // A folder left alone stays so: that mark is never dropped by a folder without one.
    let left: i64 = conn
        .query_row(
            "SELECT count(*) FROM leave_marks WHERE path=CAST('New/Trip' AS BLOB)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 1);
    let missed: i64 = conn
        .query_row("SELECT count(*) FROM index_missed", [], |r| r.get(0))
        .unwrap();
    assert_eq!(missed, 0);
}

/// The program stopped dead right after the History line of a move, before its journal had it:
/// the job ends done with that one line, and its row points at it.
#[test]
fn a_move_cut_right_after_its_line_has_one_line() {
    let place = place();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let up = || {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let point = [("TIDYDRIVE_FAILPOINT", "move_line_between:1".into())];
    let mut server = launch(&path, port, &point);
    up();
    let owner = server.login();
    server.scan(&owner);
    let id = press_web(&server, &owner);
    let end = Instant::now() + Duration::from_secs(60);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    let server = launch(&path, port, &[]);
    up();
    let owner = server.login();
    let j = wait_web(&server, &owner, id, ended);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["doneFiles"], MANY, "{j}");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let lines: Vec<i64> = conn
        .prepare("SELECT seq FROM history WHERE kind='moved_to'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(lines.len(), 1, "one line for the move: {lines:?}");
    assert_eq!(j["seq"], lines[0], "{j}");
}
