//! What a person can start while the pass after an own action is going on (backlog 18; rulings
//! CO b, c and f, opened by CV): exports, the trust test and the spot check rest on the last
//! finished marks and say which; "Scan now" is taken; and many changed folders owe one whole
//! scan for the night. Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::time::{Duration, Instant};

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

struct World {
    place: Place,
    server: Server,
    owner: String,
    conn: Connection,
}

/// The program after its first scan. Its passes wait 9 s before they work out the findings, so
/// each test meets one in the middle.
fn world(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    put(&place);
    let slow = ("TIDYDRIVE_SLOW", "pass_findings:9000".to_string());
    let (server, config) = serve_env(&place, "data", "", SAFETY, &[slow]);
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    World {
        place,
        server,
        owner,
        conn,
    }
}

impl World {
    fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn until(&self, what: &str, sql: &str) {
        let end = Instant::now() + Duration::from_secs(90);
        while self.n(sql) == 0 {
            assert!(Instant::now() < end, "{what} did not come");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn press(&self, body: Value) -> Value {
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &body.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let run = self
            .server
            .post("/api/files/run", &self.owner, &run.to_string());
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        run.json()
    }
    /// An own action, and its pass has listed the folders and not worked the findings out yet.
    /// The marks come with the action, so the pass is given a file only it finds: it then
    /// works the findings out.
    fn meets_a_pass(&self, file: &str, name: &str) {
        self.place.put("C/found.jpg", &noise(1, 3000));
        self.press(
            json!({"action": "rename", "things": [rel(file)], "name": hex_of(name.as_bytes())}),
        );
        self.until("the pass", IN_PASS);
    }
    fn get(&self, path: &str) -> Value {
        let r = self.server.get(path, &self.owner);
        assert_eq!(r.code, 200, "{path}: {}", String::from_utf8_lossy(&r.body));
        r.json()
    }
    fn post(&self, path: &str, body: Value) {
        let r = self.server.post(path, &self.owner, &body.to_string());
        assert_eq!(r.code, 200, "{path}: {}", String::from_utf8_lossy(&r.body));
    }
    /// The pass that was met is still the one going on.
    fn still_in_it(&self, what: &str) {
        assert_eq!(self.n(IN_PASS), 1, "{what}: the pass had ended already");
        assert_eq!(self.n(PASSES), 0, "{what}: the pass had ended already");
    }
}

const IN_PASS: &str = "SELECT EXISTS(SELECT 1 FROM settings WHERE key='findings_owed')
    AND NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0)
    AND NOT EXISTS(SELECT 1 FROM dirs WHERE walked=0 AND generation=(SELECT max(id) FROM runs))";
const PASSES: &str = "SELECT count(*) FROM settings WHERE key='pass_ended'";
const NOTHING_OWED: &str =
    "SELECT NOT EXISTS(SELECT 1 FROM settings WHERE key IN ('findings_owed','rescan_wanted'))";

/// Forty photos with a copy each, for the trust test, and a file of its own.
fn photos(place: &Place) {
    for i in 0..40u64 {
        place.put(&format!("Photos/{i}/a.jpg"), &noise(i, 3000));
        place.put(&format!("Backup/{i}/a.jpg"), &noise(i, 3000));
        place.put(&format!("Photos/{i}/own.jpg"), &noise(1000 + i, 3000));
    }
    place.put("C/x.txt", b"own");
}

/// Ruling CO b: they start during a pass, rest on the last finished marks, and say so.
#[test]
fn an_export_the_trust_test_and_the_spot_check_during_a_pass_say_what_they_rest_on() {
    let w = world(photos);
    let scan = w.n("SELECT finished FROM runs");
    let from_scan = json!({"at": scan, "by": "scan"});
    w.meets_a_pass("C/x.txt", "y.txt");
    w.post("/api/exports/new", json!({}));
    w.post("/api/spotcheck/new", json!({}));
    assert_eq!(w.get("/api/spotcheck")["from"], from_scan, "the spot check");
    let trust = w.get("/api/trust");
    assert_eq!(trust["from"], from_scan, "the trust test");
    let rule = trust["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["findings"].as_i64() >= Some(20))
        .unwrap_or_else(|| panic!("a rule to test: {trust}"));
    w.post(
        "/api/trust/start",
        json!({"rule": rule["rule"], "confidence": rule["confidence"]}),
    );
    w.still_in_it("all three were started");
    w.until(
        "the export",
        "SELECT EXISTS(SELECT 1 FROM export_jobs WHERE state='done')",
    );
    let rests: String = w
        .conn
        .query_row("SELECT rests_on FROM export_jobs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&rests).unwrap(),
        from_scan,
        "the export"
    );
    w.until("the end of the pass", NOTHING_OWED);
    let now = w.get("/api/spotcheck")["from"].clone();
    assert_eq!(now["by"], "pass", "{now}");
    assert!(now["at"].as_i64() >= Some(scan), "{now}");
}

/// Ruling CO f: "Scan now" during a pass is taken, one whole scan runs, and nothing is owed
/// after it.
#[test]
fn scan_now_during_a_pass_is_taken_and_leaves_nothing_owed() {
    let w = world(photos);
    w.meets_a_pass("C/x.txt", "y.txt");
    w.post("/api/scan/start", json!({}));
    w.until(
        "the whole scan",
        "SELECT count(*)=2 FROM runs WHERE state='done' AND scope IS NULL",
    );
    w.until("the end", NOTHING_OWED);
    assert_eq!(w.n("SELECT count(*) FROM runs"), 2, "one scan, no more");
    assert_eq!(w.n("SELECT count(*) FROM whole_owed"), 0);
    assert_eq!(
        w.n(
            "SELECT count(*) FROM files WHERE status='ok' AND name=CAST('y.txt' AS BLOB)
              AND generation=(SELECT max(id) FROM runs)"
        ),
        1,
        "the renamed file is in the index"
    );
    assert_eq!(
        groups(&w.conn, "file", "1"),
        expected_files(&w.place.root())
    );
}

/// Ruling CO c: more than a fifth of all folders changed, and more than 1,000: one whole scan is
/// owed, for the night and not at once. Fewer than 1,000 never are "many".
#[test]
fn many_changed_folders_owe_one_whole_scan_for_the_night() {
    for (folders, many) in [(1100, true), (900, false)] {
        let w = world(|p| {
            for i in 0..folders {
                p.put(
                    &format!("M/{}/{i}/f.txt", i / 50),
                    format!("m{i}").as_bytes(),
                );
            }
            p.put("C/x.txt", b"own");
        });
        // The reason goes with the scan that meets it: kept here to be read.
        w.conn
            .execute_batch(
                "CREATE TABLE seen_owed(why TEXT, soon INTEGER);
                 CREATE TRIGGER keep_owed AFTER INSERT ON whole_owed
                 BEGIN INSERT INTO seen_owed VALUES(new.why,new.soon); END;",
            )
            .unwrap();
        // The marks come with the copy; this the pass finds by itself, so it works them out.
        w.place.put("C/found.jpg", &noise(1, 3000));
        let ran = w.press(json!({"action": "copy", "things": [rel("M")], "to": rel("C")}));
        // So many files take a while on a busy disk; the pass is waited for after them.
        let (job, end) = (&ran["job"], Instant::now() + Duration::from_secs(400));
        while w.get(&format!("/api/files/jobs/{job}"))["state"] != "done" {
            assert!(Instant::now() < end, "the copy");
            std::thread::sleep(Duration::from_millis(20));
        }
        w.until("the pass", IN_PASS);
        w.until("its end", NOTHING_OWED_BUT_A_SCAN);
        let seen: Vec<(String, i64)> = w
            .conn
            .prepare("SELECT why,soon FROM seen_owed")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let want: Vec<(String, i64)> = if many {
            vec![("many folders changed".into(), 0)]
        } else {
            Vec::new()
        };
        assert_eq!(seen, want, "{folders} folders");
        assert_eq!(w.n("SELECT count(*) FROM runs"), 1, "no scan by day");
    }
}

const NOTHING_OWED_BUT_A_SCAN: &str =
    "SELECT NOT EXISTS(SELECT 1 FROM settings WHERE key='findings_owed')
        AND NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0)";
