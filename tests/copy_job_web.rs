//! Copy inside the Archive as a job, through the real program (track T1a; 06 tests 7, 8, 14,
//! 17): the routes are the owner's against every role; the page's calls (Plan, run, the job,
//! Stop, Undo); a stop of the program at every step of the job and inside the copy of a file,
//! after which the job goes on at its step and ends with every copy, no part-file and exactly
//! one History line; a bad read-back; a disk nearly full; a source changed after the count.
//! Made-up names only (file 13).

mod common;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tidydrive::web_safe::{family_may_use, viewer_may_use};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn planted() -> Place {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 100));
    place.put("Photos/Trip 2019/Album/0.jpg", &noise(2, 200));
    place.put("Photos/Trip 2019/Album/1.jpg", &noise(3, 300));
    place.put("Kids/Asha/b.jpg", &noise(4, 100));
    place.put("Keep/notes.txt", &noise(5, 100));
    place
}

const COPIES: [&str; 3] = [
    "Keep/Trip 2019/a.jpg",
    "Keep/Trip 2019/Album/0.jpg",
    "Keep/Trip 2019/Album/1.jpg",
];

/// Plan and run the copy of Photos > Trip 2019 into Keep; gives the job's id.
fn start(server: &Server, cookie: &str) -> i64 {
    let plan = server.post(
        "/api/files/plan",
        cookie,
        &json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let ran = server.post(
        "/api/files/run",
        cookie,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let ran = ran.json();
    assert_eq!(ran["ok"], true);
    assert_eq!(ran["job"], plan["id"]);
    ran["job"].as_i64().unwrap()
}

fn wait_ended(server: &Server, cookie: &str, id: i64) -> Value {
    server.wait_for(cookie, &format!("/api/files/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    })
}

fn part_files(place: &Place) -> Vec<String> {
    tree(place)
        .into_keys()
        .map(|p| String::from_utf8_lossy(&p).into_owned())
        .filter(|p| {
            p.rsplit('/')
                .next()
                .unwrap()
                .starts_with(".tidydrive-part-")
        })
        .collect()
}

fn copy_lines(config: &tidydrive::config::Config, id: i64) -> usize {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.query_row(
        "SELECT count(*) FROM history WHERE kind='copied_to' AND json_extract(detail,'$.job')=?1",
        [id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap() as usize
}

#[test]
fn a_copy_of_the_owners_is_nobody_elses_to_see_stop_or_undo() {
    let place = planted();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    for route in tidydrive::web_ops::ROUTES {
        assert!(family_may_use(&route.replace("{id}", "1")), "{route}");
        for everything in [true, false] {
            assert!(!viewer_may_use(route, false, everything), "{route}");
            assert!(!viewer_may_use(route, true, everything), "{route}");
        }
    }
    // The owner's job, which the others try to see, stop and undo.
    let id = start(&server, &owner);
    let job = wait_ended(&server, &owner, id);
    assert_eq!(job["state"], "done", "{job}");
    let seq = job["seq"].as_i64().unwrap();
    let copy =
        json!({"action": "copy", "things": [rel("Kids/Asha/b.jpg")], "to": rel("Kids/Asha")})
            .to_string();
    let before = tree(&place);
    // To a family member the owner's job and its line answer as ones that are not there (T10).
    let text = |r: &Reply| (r.code, String::from_utf8_lossy(&r.body).into_owned());
    for (route, its, none) in [
        ("run", json!({"id": id}), json!({"id": 9999})),
        ("jobs/stop", json!({"id": id}), json!({"id": 9999})),
        ("undo", json!({"seq": seq}), json!({"seq": 9999})),
    ] {
        let ask = |body: &Value| {
            text(&server.post(&format!("/api/files/{route}"), &family, &body.to_string()))
        };
        assert_eq!(ask(&its), ask(&none), "{route}");
        assert_eq!(ask(&its).0, 409, "{route}");
    }
    let one = |id: i64| text(&server.get(&format!("/api/files/jobs/{id}"), &family));
    assert_eq!(one(id), one(9999));
    let list = server.get("/api/files/jobs", &family).json();
    assert_eq!(list["jobs"], json!([]), "{list}");
    for (who, cookie) in [
        ("viewer of everything", &viewer_all),
        ("viewer of some", &viewer_some),
    ] {
        for (route, body) in [
            ("/api/files/plan", copy.as_str()),
            ("/api/files/run", &json!({"id": id}).to_string()),
            ("/api/files/jobs/stop", &json!({"id": id}).to_string()),
            ("/api/files/undo", &json!({"seq": seq}).to_string()),
        ] {
            let got = server.post(route, cookie, body);
            assert_eq!(
                got.code,
                403,
                "{who} {route}: {}",
                String::from_utf8_lossy(&got.body)
            );
        }
        for route in [
            "/api/files/jobs".to_string(),
            format!("/api/files/jobs/{id}"),
        ] {
            let got = server.get(&route, cookie);
            assert_eq!(
                got.code,
                403,
                "{who} {route}: {}",
                String::from_utf8_lossy(&got.body)
            );
        }
    }
    tree_check(&place, &before, &[]);
    // The owner sees the job, in the list and alone, with its lists when asked.
    let list = server.get("/api/files/jobs", &owner).json();
    assert_eq!(list["jobs"][0]["id"], id, "{list}");
    assert!(list["jobs"][0].get("lists").is_none());
    let one = server
        .get(&format!("/api/files/jobs/{id}?lists=1"), &owner)
        .json();
    assert_eq!(one["lists"]["copied"].as_array().unwrap().len(), 3, "{one}");
    assert_eq!(one["by"], "Sam");
    assert_eq!(one["to"], "Keep");
    assert_eq!(one["from"], json!(["Photos > Trip 2019"]));
    assert_eq!(server.get("/api/files/jobs/999", &owner).code, 404);
    // Pages: of jobs older than a job, and of the lists.
    let older = server
        .get(&format!("/api/files/jobs?before={id}"), &owner)
        .json();
    assert_eq!(older["jobs"], json!([]), "{older}");
    let page = server
        .get(
            &format!("/api/files/jobs/{id}?lists=1&offset=1&limit=1"),
            &owner,
        )
        .json();
    assert_eq!(
        page["lists"]["copied"].as_array().unwrap().len(),
        1,
        "{page}"
    );
    assert_eq!(page["lists"]["total"], json!({"copied": 3, "skipped": 0}));
    assert_eq!(server.get("/api/files/jobs?before=x", &owner).code, 400);
    // Stop of a job that ended: refused in words.
    let stop = server.post(
        "/api/files/jobs/stop",
        &owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(stop.code, 409, "{}", String::from_utf8_lossy(&stop.body));
    // History offers Undo; Undo works.
    let lines = server.get("/api/history", &owner).json();
    let line = lines["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["seq"] == seq)
        .unwrap()
        .clone();
    assert_eq!(line["kind"], "copied_to");
    assert_eq!(line["undo"], json!({"seq": seq, "can": true, "why": ""}));
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(!place.root().join("Keep/Trip 2019").exists());
    drop(config);
}

/// 06 test 17 for the copy job: the program stops dead (failpoint) at each step and inside the
/// copy of a file; at the next start the job goes on at its step and ends done, with every
/// copy whole, no part-file, exactly one History line, and the index as a scan finds it.
#[test]
fn a_copy_cut_by_a_stop_of_the_program_goes_on_at_its_step() {
    for point in [
        "files_count:1",
        "files_snapshot:1",
        "files_copy:1",
        "new_file:2",
        "files_making:2",
        "new_file_written:2",
        "files_copy_name:2",
        "files_named:2",
        "files_check:1",
        "files_index:1",
        "files_end:1",
        "files_logged:1",
    ] {
        let place = planted();
        let before = tree(&place);
        let (server, config) = serve_env(
            &place,
            "data",
            "",
            &safety_extra(""),
            &[("TIDYDRIVE_FAILPOINT", point.into())],
        );
        let path = place.dir.path().join("data.toml");
        let port = server.port;
        let owner = server.login();
        server.scan(&owner);
        let id = start(&server, &owner);
        let mut server = server;
        let end = Instant::now() + Duration::from_secs(30);
        while server.child.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < end,
                "{point}: the failpoint was not reached"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(server);
        // The next start, with no failpoint.
        let server = launch(&path, port, &[]);
        let up = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < up);
            std::thread::sleep(Duration::from_millis(50));
        }
        let owner = server.login();
        let job = wait_ended(&server, &owner, id);
        assert_eq!(job["state"], "done", "{point}: {job}");
        assert_eq!(job["files"], 3, "{point}: {job}");
        let one = server
            .get(&format!("/api/files/jobs/{id}?lists=1"), &owner)
            .json();
        assert_eq!(
            one["lists"]["copied"].as_array().unwrap().len(),
            3,
            "{point}: {one}"
        );
        for (from, to) in [
            ("Photos/Trip 2019/a.jpg", COPIES[0]),
            ("Photos/Trip 2019/Album/0.jpg", COPIES[1]),
            ("Photos/Trip 2019/Album/1.jpg", COPIES[2]),
        ] {
            assert_eq!(
                std::fs::read(place.root().join(from)).unwrap(),
                std::fs::read(place.root().join(to)).unwrap(),
                "{point}: {to}"
            );
        }
        assert!(
            part_files(&place).is_empty(),
            "{point}: {:?}",
            part_files(&place)
        );
        assert_eq!(copy_lines(&config, id), 1, "{point}: one History line");
        let new: Vec<&[u8]> = COPIES.iter().map(|c| c.as_bytes()).collect();
        tree_check(&place, &before, &new);
        // The settling scan follows the job; the index is compared once it is over.
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let conn = tidydrive::db::open(&config.db_path()).unwrap();
            if !tidydrive::safe::reindex::scan_wanted(&conn).unwrap()
                && tidydrive::scan::unfinished(&conn).unwrap().is_none()
            {
                break;
            }
            assert!(Instant::now() < end, "{point}: no settling scan");
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(server);
        index::index_matches_disk(&place, &config);
    }
}

/// 06 test 14: a copy whose read-back does not match is taken away again and listed; the job
/// goes on with the rest.
#[test]
fn a_bad_read_back_is_taken_away_and_listed() {
    let place = planted();
    let before = tree(&place);
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_read_back:2".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = start(&server, &owner);
    wait_ended(&server, &owner, id);
    let job = server
        .get(&format!("/api/files/jobs/{id}?lists=1"), &owner)
        .json();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["lists"]["copied"].as_array().unwrap().len(), 2, "{job}");
    let skipped = &job["lists"]["skipped"][0];
    assert_eq!(skipped["result"], "left", "{job}");
    assert_eq!(
        skipped["why"],
        "the copy did not read back the same as the original, so it was taken away again"
    );
    assert!(part_files(&place).is_empty());
    let made: Vec<&[u8]> = COPIES
        .iter()
        .filter(|c| place.root().join(c).exists())
        .map(|c| c.as_bytes())
        .collect();
    assert_eq!(made.len(), 2);
    tree_check(&place, &before, &made);
    drop(config);
}

/// 03 section 4 rule 5: a disk nearly full is refused before the first byte, at the Plan
/// (the button is off) and at the count.
#[test]
fn a_disk_nearly_full_is_refused_before_the_first_byte() {
    let place = planted();
    let before = tree(&place);
    let gb: i64 = 1 << 30;
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAKE_FREE", (gb + 400).to_string())],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")})
            .to_string(),
    );
    let plan = plan.json();
    assert_eq!(plan["enough"], false, "{plan}");
    assert_eq!(plan["free"], gb + 400);
    assert!(
        plan["problem"]
            .as_str()
            .unwrap()
            .starts_with("There is not enough free space there"),
        "{plan}"
    );
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 409);
    tree_check(&place, &before, &[]);
    drop(config);
}

/// 06 test 14: a source changed after it was counted (here: between a stop of the program
/// after the count and the next start) is not copied, and says why; the rest is.
#[test]
fn a_source_changed_after_the_count_is_not_copied() {
    let place = planted();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILPOINT", "files_snapshot:1".into())],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let id = start(&server, &owner);
    let mut server = server;
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    std::fs::write(place.root().join("Photos/Trip 2019/a.jpg"), b"changed").unwrap();
    let server = launch(&path, port, &[]);
    let up = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < up);
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    wait_ended(&server, &owner, id);
    let job = server
        .get(&format!("/api/files/jobs/{id}?lists=1"), &owner)
        .json();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["lists"]["copied"].as_array().unwrap().len(), 2, "{job}");
    assert_eq!(
        job["lists"]["skipped"][0]["why"],
        "it changed after it was counted"
    );
    assert!(!place.root().join(COPIES[0]).exists());
    drop(config);
}

/// Planning AV 1 (AQ 4): a copy job cut by a stop of the program while Stop was asked ends as
/// stopped at the next start; its row, its History line and its words all say how many were
/// copied.
#[test]
fn a_cut_copy_jobs_row_history_and_words_all_say_how_many_were_copied() {
    let place = planted();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILPOINT", "files_named:2".into())],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let id = start(&server, &owner);
    let mut server = server;
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute("UPDATE file_jobs SET state='stopping' WHERE id=?1", [id])
        .unwrap();
    drop(conn);
    let server = launch(&path, port, &[]);
    let up = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < up);
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    let job = wait_ended(&server, &owner, id);
    assert_eq!(job["state"], "stopped", "{job}");
    let copied = COPIES
        .iter()
        .filter(|c| place.root().join(c).exists())
        .count();
    assert!(copied > 0 && copied < COPIES.len(), "{copied}");
    assert_eq!(job["doneFiles"], copied, "the row: {job}");
    let n = if copied == 1 {
        "1 file".to_string()
    } else {
        format!("{copied} files")
    };
    assert!(
        job["message"].as_str().unwrap().contains(&n),
        "the words: {job}"
    );
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let text: String = conn
        .query_row(
            "SELECT text FROM history WHERE kind='copied_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(text.contains(&n), "the History line: {text}");
}

/// Planning AX 3(b) (safety SHOULD 3(b)): the `made` line of a copy cannot be written after the
/// copy got its name. The job fails, and its end still settles that copy by device and inode
/// (`settle_named_copies`) before the History line: it is counted, and its Undo takes it.
#[test]
fn a_made_line_that_cannot_be_written_still_counts_the_named_copy() {
    let place = planted();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_made_write:2".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let id = start(&server, &owner);
    let j = wait_ended(&server, &owner, id);
    assert_eq!(j["state"], "failed", "{j}");
    let there = COPIES
        .iter()
        .filter(|p| place.root().join(p).exists())
        .count();
    assert_eq!(there, 2, "two copies got their names");
    assert_eq!(j["doneFiles"], 2, "the row: {j}");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let text: String = conn
        .query_row(
            "SELECT text FROM history WHERE kind='copied_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(text.contains("2 files"), "{text}");
    // Its Undo takes both copies to the Safe Bin, the settled one too.
    let line: i64 = conn
        .query_row(
            "SELECT seq FROM history WHERE kind='copied_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": line}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    let end = Instant::now() + Duration::from_secs(30);
    while COPIES.iter().any(|p| place.root().join(p).exists()) {
        assert!(Instant::now() < end, "Undo left a copy");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A copy that failed, and the program stopped dead between its History line and its row: it
/// ends failed at the next start and copies nothing more, which no line would name.
#[test]
fn a_failed_copy_cut_after_its_line_does_not_go_on() {
    let place = planted();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let up = || {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let env = [
        ("TIDYDRIVE_FAILSTEP", "files_made_write:2".into()),
        ("TIDYDRIVE_FAILPOINT", "files_logged:1".into()),
    ];
    let mut server = launch(&path, port, &env);
    up();
    let owner = server.login();
    server.scan(&owner);
    let id = start(&server, &owner);
    let end = Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    let server = launch(&path, port, &[]);
    up();
    let owner = server.login();
    let j = wait_ended(&server, &owner, id);
    assert_eq!(j["state"], "failed", "{j}");
    let there = COPIES
        .iter()
        .filter(|p| place.root().join(p).exists())
        .count();
    assert_eq!(there, 2, "nothing more was copied");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let lines: Vec<(i64, String)> = conn
        .prepare("SELECT seq,text FROM history WHERE kind='copied_to'")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].1.contains("2 files"), "{lines:?}");
    assert_eq!(j["seq"], lines[0].0, "{j}");
}
