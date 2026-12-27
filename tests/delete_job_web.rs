//! Delete as a job (T1b-1; the 3c must-fix of planning W(b); planning AO 1 to 6): a delete
//! bigger than an instant action (more than 200 things or files, or 1 GiB) is pressed in the
//! dialog as today and runs on the worker as a file job with progress and Stop, through the
//! one delete path. Through the server: the press, the job's counts, Stop and a restart.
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
use std::time::{Duration, Instant};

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

/// The delete of every file of Old notes, each chosen on its own.
fn ask() -> String {
    let things: Vec<Value> = (0..MANY)
        .map(|i| rel(&format!("Old notes/{i:03}.txt")))
        .collect();
    json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string()
}

fn plan(server: &Server, owner: &str) -> Value {
    let got = server.post("/api/cleanup/plan", owner, &ask());
    assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    got.json()
}

fn press(server: &Server, owner: &str, plan: &Value) -> Reply {
    server.post(
        "/api/cleanup/run",
        owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    )
}

fn job(server: &Server, owner: &str, id: i64) -> Value {
    server.get(&format!("/api/files/jobs/{id}"), owner).json()
}

fn wait_job(server: &Server, owner: &str, id: i64, done: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let j = job(server, owner, id);
        if done(&j) {
            return j;
        }
        assert!(Instant::now() < end, "{j}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn ended(j: &Value) -> bool {
    matches!(
        j["state"].as_str(),
        Some("done") | Some("stopped") | Some("failed")
    )
}

fn left(place: &Place) -> usize {
    (0..MANY)
        .filter(|i| place.root().join(format!("Old notes/{i:03}.txt")).exists())
        .count()
}

fn moved_lines(config: &tidydrive::config::Config) -> Vec<(i64, String)> {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.prepare("SELECT seq,text FROM history WHERE kind='moved' ORDER BY seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn plan_state(config: &tidydrive::config::Config, id: &Value) -> String {
    tidydrive::db::open(&config.db_path())
        .unwrap()
        .query_row(
            "SELECT state FROM cleanup_plans WHERE id=?1",
            [id.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
}

/// AO 1 and 6: the press answers with a job at once; the job moves everything through the
/// delete run, shows its counts, and the delete has one History line, the job pointing at it.
#[test]
fn a_big_delete_runs_as_a_job_with_one_history_line() {
    let place = place();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let plan = plan(&server, &owner);
    let pressed = press(&server, &owner, &plan);
    assert_eq!(
        pressed.code,
        200,
        "{}",
        String::from_utf8_lossy(&pressed.body)
    );
    let pressed = pressed.json();
    let id = pressed["job"]
        .as_i64()
        .unwrap_or_else(|| panic!("a job: {pressed}"));
    assert!(
        pressed["text"].as_str().unwrap().contains("runs as a job"),
        "{pressed}"
    );
    let j = wait_job(&server, &owner, id, ended);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["action"], "delete", "{j}");
    assert_eq!(j["doneFiles"], MANY as i64, "{j}");
    assert_eq!(left(&place), 0);
    let lines = moved_lines(&config);
    assert_eq!(lines.len(), 1, "one History line: {lines:?}");
    assert!(lines[0].1.contains("moved 201 files"), "{}", lines[0].1);
    assert_eq!(j["message"], lines[0].1.as_str(), "{j}");
    assert_eq!(j["seq"], lines[0].0, "{j}");
    assert_eq!(plan_state(&config, &plan["id"]), "ran");
    // The Plan was spent at the press: a second press is refused in words.
    let again = press(&server, &owner, &plan);
    assert_eq!(again.code, 409, "{}", String::from_utf8_lossy(&again.body));
}

/// AO 1: the confirmation of today at the press: the button's words and typed MOVE; nothing is
/// started without them.
#[test]
fn the_press_asks_for_the_button_words_and_typed_move() {
    let place = place();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let plan = plan(&server, &owner);
    assert_eq!(plan["typed"], true, "{plan}");
    let no_move = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "move"}).to_string(),
    );
    assert_eq!(no_move.code, 409);
    let wrong = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": "Move", "typed": "MOVE"}).to_string(),
    );
    assert_eq!(wrong.code, 409, "{}", String::from_utf8_lossy(&wrong.body));
    assert!(
        String::from_utf8_lossy(&wrong.body).contains("must be confirmed in the Plan"),
        "{}",
        String::from_utf8_lossy(&wrong.body)
    );
    let jobs = server.get("/api/files/jobs", &owner).json();
    assert!(
        jobs["jobs"].as_array().is_none_or(|a| a.is_empty())
            && jobs.as_array().is_none_or(|a| a.is_empty()),
        "{jobs}"
    );
    assert_eq!(plan_state(&config, &plan["id"]), "open");
    assert_eq!(left(&place), MANY);
}

/// AO 3 and 4: while it runs the Plan row is `running` (the running-delete hold); a Stop leaves
/// the rest where it is, what went stays in the Safe Bin and can be put back, and the one
/// History line says how many went and how many stayed.
#[test]
fn stop_leaves_the_rest_and_the_one_line_says_how_many_went_and_stayed() {
    let place = place();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "bin_move:40".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = plan(&server, &owner);
    let id = press(&server, &owner, &plan).json()["job"]
        .as_i64()
        .unwrap();
    let j = wait_job(&server, &owner, id, |j| {
        j["doneFiles"].as_i64().unwrap_or(0) >= 3
    });
    assert_eq!(j["state"], "running", "{j}");
    assert_eq!(
        plan_state(&config, &plan["id"]),
        "running",
        "the hold while it runs"
    );
    let stop = server.post(
        "/api/files/jobs/stop",
        &owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(stop.code, 200, "{}", String::from_utf8_lossy(&stop.body));
    let j = wait_job(&server, &owner, id, ended);
    assert_eq!(j["state"], "stopped", "{j}");
    let stayed = left(&place);
    let went = MANY - stayed;
    assert!(went >= 3 && stayed > 0, "went {went}, stayed {stayed}");
    let lines = moved_lines(&config);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let text = &lines[0].1;
    assert!(text.contains(&format!("moved {went} files")), "{text}");
    assert!(
        text.contains(&format!("{stayed} things stayed where they were")),
        "{text}"
    );
    assert!(text.contains("can be put back"), "{text}");
    assert_eq!(j["message"], text.as_str());
    assert_ne!(
        plan_state(&config, &plan["id"]),
        "running",
        "the hold is let go"
    );
    // What went can be put back.
    let bin = server.get("/api/safebin", &owner).json();
    assert!(bin.to_string().contains("Old notes"), "{bin}");
}

/// AO 5: a restart in the middle: the batch is finished off as today and the job ends as
/// stopped with true words; it does not go on by itself, and the delete keeps one History line.
#[test]
fn a_restart_in_the_middle_ends_the_job_as_stopped_and_it_does_not_go_on() {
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
    // The program dies at the 40th manifest line: some things have moved by then.
    let mut server = launch(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "journal_write:40".into())],
    );
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let plan = plan(&server, &owner);
    let id = press(&server, &owner, &plan).json()["job"]
        .as_i64()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let stayed_then = left(&place);
    assert!(stayed_then > 0 && stayed_then < MANY, "{stayed_then}");
    drop(server);
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let j = wait_job(&server, &owner, id, ended);
    assert_eq!(j["state"], "stopped", "{j}");
    let msg = j["message"].as_str().unwrap();
    assert!(
        msg.starts_with("TidyDrive was stopped while this ran."),
        "{msg}"
    );
    assert!(msg.contains("had been moved to the Safe Bin"), "{msg}");
    // It did not go on: what stayed then is still there a moment later.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(left(&place), stayed_then);
    let lines = moved_lines(&config);
    assert_eq!(lines.len(), 1, "one History line: {lines:?}");
    assert_eq!(j["seq"], lines[0].0);
}

/// Planning AP MUST 1: only a delete (ask "things", by the owner) runs as a job. A Plan with
/// more than 200 files in `old`, each with its copy in the Main folder `keep`, as a whole-copy
/// folder clean-up asks it.
fn whole_copy(place: &Place, keep: &str, old: &str) {
    for i in 0..MANY {
        place.put(&format!("{keep}/{i:03}.jpg"), &noise(700 + i as u64, 200));
        place.put(&format!("{old}/{i:03}.jpg"), &noise(700 + i as u64, 200));
    }
}

fn dir_id(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut id = 0i64;
    for part in path.split('/') {
        let tree = server.get(&format!("/api/tree/{id}"), cookie).json();
        id = tree["children"]
            .as_array()
            .unwrap_or_else(|| panic!("{tree}"))
            .iter()
            .find(|c| c["name"] == part)
            .unwrap_or_else(|| panic!("{part} in {tree}"))["id"]
            .as_i64()
            .unwrap();
    }
    id
}

fn big_folder_run(server: &Server, cookie: &str, owner: &str, keep: &str, old: &str) -> Value {
    let main = server.post(
        "/api/main/set",
        owner,
        &json!({"dir": dir_id(server, owner, keep), "main": true}).to_string(),
    );
    assert_eq!(main.code, 200, "{}", String::from_utf8_lossy(&main.body));
    let plan = server.post(
        "/api/cleanup/plan",
        cookie,
        &json!({"ask": {"kind": "folder", "dir": dir_id(server, owner, old)}, "days": 30})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["files"], MANY as i64, "{plan}");
    let ran = server.post(
        "/api/cleanup/run",
        cookie,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    ran.json()
}

/// AP MUST 1: an owner's clean-up of a whole-copy folder of more than 200 files runs in the
/// request and answers as today (its outcome, no job).
#[test]
fn an_owners_big_clean_up_by_findings_answers_as_today() {
    let place = Place::new();
    whole_copy(&place, "Photos/2019", "Backup/Photos 2019");
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let out = big_folder_run(&server, &owner, &owner, "Photos/2019", "Backup/Photos 2019");
    assert!(out.get("job").is_none(), "no job: {out}");
    assert!(out["batch"].is_string(), "{out}");
    assert!(
        out["text"].as_str().unwrap().contains("to the Safe Bin"),
        "{out}"
    );
    assert!(!place.root().join("Backup/Photos 2019/000.jpg").exists());
}

/// AP MUST 1: a family member's big clean-up in their own folders runs in the request and
/// answers as today: no job they could neither see nor stop.
#[test]
fn a_family_members_big_clean_up_answers_as_today() {
    let place = Place::new();
    whole_copy(&place, "Kids/Asha/Keep", "Kids/Asha/Old");
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let out = big_folder_run(&server, &asha, &owner, "Kids/Asha/Keep", "Kids/Asha/Old");
    assert!(out.get("job").is_none(), "no job: {out}");
    assert!(out["batch"].is_string(), "{out}");
    assert!(!place.root().join("Kids/Asha/Old/000.jpg").exists());
}

/// Planning AV 1 (AO 5, AQ 4): counts after a restart are true. A delete job cut after some
/// moves ends as stopped, and its row, its History line and its words all say how many moved.
#[test]
fn a_cut_delete_jobs_row_history_and_words_all_say_how_many_moved() {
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
        &[("TIDYDRIVE_FAILPOINT", "journal_write:40".into())],
    );
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let plan = plan(&server, &owner);
    let id = press(&server, &owner, &plan).json()["job"]
        .as_i64()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let j = wait_job(&server, &owner, id, ended);
    assert_eq!(j["state"], "stopped", "{j}");
    let moved = MANY - left(&place);
    assert!(moved > 0 && moved < MANY, "{moved}");
    assert_eq!(j["doneFiles"], moved, "the row: {j}");
    let n = format!("{moved} files");
    assert!(
        j["message"].as_str().unwrap().contains(&n),
        "the words: {j}"
    );
    let lines = moved_lines(&config);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].1.contains(&n), "the History line: {lines:?}");
}

/// A delete job whose run was refused, and the program stopped dead between the line that says
/// so and the job's row: it ends refused at the next start. It is not tried again: History said
/// that it was refused.
#[test]
fn a_refused_delete_job_cut_after_its_line_is_not_tried_again() {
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
    let point = [("TIDYDRIVE_FAILPOINT", "refused_line:1".into())];
    let mut server = launch(&path, port, &point);
    up();
    let owner = server.login();
    server.scan(&owner);
    let plan = plan(&server, &owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    // A folder gets its label just as the job begins: the Plan no longer holds.
    conn.execute_batch(
        "CREATE TRIGGER label_now AFTER UPDATE OF state ON file_jobs WHEN new.state='running'
         BEGIN INSERT OR IGNORE INTO folder_labels(path,label,set_by,created) VALUES(CAST('Keep' AS BLOB),'main','owner',1); END;",
    )
    .unwrap();
    let r = press(&server, &owner, &plan);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let id = r.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    // As the label was before: a second try would go through.
    conn.execute_batch("DROP TRIGGER label_now; DELETE FROM folder_labels;")
        .unwrap();
    let server = launch(&path, port, &[]);
    up();
    let owner = server.login();
    let j = wait_job(&server, &owner, id, ended);
    assert_eq!(j["state"], "failed", "{j}");
    assert_eq!(left(&place), MANY, "nothing was moved");
    let (lines, seq): (i64, i64) = conn
        .query_row(
            "SELECT count(*),max(seq) FROM history WHERE kind IN ('refused','moved')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(lines, 1);
    assert_eq!(j["seq"], seq, "{j}");
}

/// "Delete for good" in the Archive's Safe Bin removes first and writes its line after. Stopped
/// dead between the two: the start writes the line, once, in the same words.
#[test]
fn a_delete_for_good_cut_before_its_line_gets_it_at_the_start() {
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
    let point = [("TIDYDRIVE_FAILPOINT", "delete_now_line:1".into())];
    let mut server = launch(&path, port, &point);
    up();
    let owner = server.login();
    server.scan(&owner);
    let ask = json!({"ask": {"kind": "things", "things": [rel("Keep/notes.txt")]}, "days": 30});
    let plan = server.post("/api/cleanup/plan", &owner, &ask.to_string());
    let r = press(&server, &owner, &plan.json());
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let ran = r.json();
    let batch = ran["batch"].as_str().unwrap_or_else(|| panic!("{ran}"));
    let words = server.get(&format!("/api/safebin/delete-words/{batch}/0"), &owner);
    let words = words.json()["words"].clone();
    let body = json!({"batch": batch, "n": 0, "typed": words}).to_string();
    let host = server.host();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    use std::io::Write;
    write!(
        s,
        "POST /api/safebin/delete-now HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {owner}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    for _ in 0..2 {
        let server = launch(&path, port, &[]);
        up();
        server.login();
        let lines: Vec<String> = conn
            .prepare("SELECT text FROM history WHERE kind='purged'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            lines,
            ["Sam deleted Keep/notes.txt for good (it was the last copy)."]
        );
    }
}
