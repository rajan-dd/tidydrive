//! How the findings of an own action are written (backlog 18, deploy 2; ruling CX 2, 3 and 4):
//! an action's row edit stands when the findings step fails; what was worked out without a lock
//! is written only while nothing it rests on changed, asked at every block; and no block leaves
//! a mark that says a copy is there that is not. Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::time::{Duration, Instant};
use tidydrive::config::Config;

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";
const MANY: u64 = 30;

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

struct World {
    place: Place,
    path: std::path::PathBuf,
    port: u16,
    config: Config,
    conn: Connection,
}

/// Files and the folders of files, each with one copy: A as a whole in B. C is alone.
fn world() -> World {
    let place = Place::new();
    for i in 0..MANY {
        place.put(&format!("A/{}/{i}.jpg", i % 5), &noise(i, 3000));
        place.put(&format!("B/{}/{i}.jpg", i % 5), &noise(i, 3000));
    }
    place.put("C/one.jpg", &noise(500, 3000));
    place.put("C/two.jpg", &noise(501, 3000));
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", SAFETY);
    let conn = tidydrive::db::create(&config.db_path()).unwrap();
    World {
        place,
        path,
        port,
        config,
        conn,
    }
}

impl World {
    fn up(&self, env: &[(&str, &str)]) -> Server {
        let env: Vec<(&str, String)> = env.iter().map(|(k, v)| (*k, v.to_string())).collect();
        let s = launch(&self.path, self.port, &env);
        let end = Instant::now() + Duration::from_secs(60);
        while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < end, "the start");
            std::thread::sleep(Duration::from_millis(50));
        }
        s
    }
    fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn until(&self, what: &str, sql: &str) {
        let end = Instant::now() + Duration::from_secs(90);
        while self.n(sql) == 0 {
            assert!(Instant::now() < end, "{what} did not come");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn dir(&self, path: &str) -> i64 {
        let root_id = tidydrive::scan::root_id(&self.conn, &self.config).unwrap();
        tidydrive::db::dir_at(&self.conn, root_id, path.as_bytes())
            .unwrap()
            .unwrap()
    }
    fn right(&self, what: &str) {
        assert_eq!(
            groups(&self.conn, "file", "1"),
            expected_files(&self.place.root()),
            "{what}"
        );
    }
}

fn press(server: &Server, owner: &str, body: Value) {
    let plan = server.post("/api/files/plan", owner, &body.to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    let run = server.post("/api/files/run", owner, &run.to_string());
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
}

fn delete(server: &Server, owner: &str, path: &str) {
    let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30}).to_string();
    let plan = server.post("/api/cleanup/plan", owner, &ask);
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let run = server.post("/api/cleanup/run", owner, &run);
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
}

const DONE: &str = "SELECT NOT EXISTS(SELECT 1 FROM settings WHERE key='findings_owed')
    AND NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0)";

/// Ruling 4: a stop between two blocks after a large delete. No page says of a file or a folder
/// that there is another copy: all of them are gone. The first write takes the findings off the
/// pages (ruling CY 3), the later ones take them out: a stop after each kind of write.
#[test]
fn a_stop_between_blocks_after_a_large_delete_leaves_no_mark_of_a_copy_that_is_gone() {
    for at in ["pass_block:1", "pass_block:2", "pass_block:4"] {
        stopped_after(at);
    }
}

fn stopped_after(at: &str) {
    let w = world();
    let mut first = w.up(&[("TIDYDRIVE_BLOCK", "2"), ("TIDYDRIVE_FAILPOINT", at)]);
    let owner = first.login();
    first.scan(&owner);
    let before = first
        .get(&format!("/api/panel/{}", w.dir("A/0")), &owner)
        .json();
    assert_eq!(
        before["rows"][0]["copies"], 2,
        "the copies are known: {before}"
    );
    delete(&first, &owner, "B");
    let end = Instant::now() + Duration::from_secs(90);
    while first.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < end,
            "the program did not stop at the block"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(first);
    assert_eq!(w.n(DONE), 0, "{at}: the findings are still owed");
    if at == "pass_block:1" {
        assert_eq!(
            w.n("SELECT count(*) FROM groups WHERE kind='file'"),
            MANY as i64,
            "no finding is taken out by the first write"
        );
    }
    // The next pass waits long before it writes anything: these are the marks of the stop.
    let second = w.up(&[("TIDYDRIVE_SLOW", "pass_findings:10000")]);
    let owner = second.login();
    let mut wrong: Vec<String> = Vec::new();
    for i in 0..5 {
        let dir = w.dir(&format!("A/{i}"));
        let panel = second.get(&format!("/api/panel/{dir}"), &owner).json();
        for row in panel["rows"].as_array().unwrap() {
            if row["copies"] != 0 || row["where"] == "elsewhere in Archive" {
                wrong.push(format!("panel: {row}"));
            }
        }
        let rows = second.get(&format!("/api/tree/{dir}/rows"), &owner).json();
        for row in rows["rows"].as_array().unwrap() {
            if !["only", "unchecked"].contains(&row["state"].as_str().unwrap()) {
                wrong.push(format!("folder: {row}"));
            }
        }
        for (kind, id) in w.items(dir) {
            let copies = second.get(&format!("/api/copies/{kind}/{id}"), &owner);
            if copies.code == 200 {
                wrong.push(format!("copies of {kind} {id}"));
            }
        }
    }
    let tree = second
        .get(&format!("/api/tree/{}", w.dir("A")), &owner)
        .json();
    if tree["folder"]["roll"]["copies"] != 0 {
        wrong.push(format!("tree: {}", tree["folder"]["roll"]));
    }
    let found = second.get("/api/findings", &owner).json();
    for one in found["rows"].as_array().unwrap() {
        wrong.push(format!("finding: {one}"));
    }
    assert_eq!(w.n(DONE), 0, "read before the next pass was over");
    assert!(
        wrong.is_empty(),
        "{at}: {} marks: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(6)]
    );
    w.until("the end", DONE);
    w.right("after the next pass");
}

/// Ruling CY 3: the files below a big folder that is gone are taken out of the index in small
/// writes, so that no other change waits long.
#[test]
fn the_files_of_a_big_folder_that_is_gone_go_in_small_writes() {
    let w = world();
    let server = w.up(&[
        ("TIDYDRIVE_BLOCK", "5"),
        ("TIDYDRIVE_SLOW", "pass_emptied:300"),
    ]);
    let owner = server.login();
    server.scan(&owner);
    delete(&server, &owner, "B");
    let (mut had, mut steps) = (0, 0);
    let end = Instant::now() + Duration::from_secs(90);
    while had < MANY as i64 {
        assert!(Instant::now() < end, "the files of the folder did not go");
        let now = w.n("SELECT count(*) FROM files WHERE status='gone'");
        assert!(now - had <= 5, "{} files went in one write", now - had);
        steps += i64::from(now > had);
        had = now;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(steps >= 6, "seen in {steps} writes");
    w.until("the end", DONE);
    w.right("at the end");
}

/// Ruling CY 3: a stop while they go, and then the folder is put back before a pass goes on. All
/// of its files are there again at the end, with their findings.
#[test]
fn a_folder_put_back_while_its_files_were_taken_out_is_whole_again() {
    let w = world();
    let mut first = w.up(&[
        ("TIDYDRIVE_BLOCK", "5"),
        ("TIDYDRIVE_FAILPOINT", "pass_emptied:3"),
    ]);
    let owner = first.login();
    first.scan(&owner);
    delete(&first, &owner, "B");
    let end = Instant::now() + Duration::from_secs(90);
    while first.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the program did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(first);
    let gone = "SELECT count(*) FROM files WHERE status='gone'";
    assert_eq!(w.n(gone), 15, "half of the files are out");
    // The next pass waits before its first folder.
    let second = w.up(&[("TIDYDRIVE_SLOW", "pass_folder:4000")]);
    let owner = second.login();
    let batch = second.get("/api/safebin", &owner).json()["items"][0]["batch"].clone();
    let back = second.post(
        "/api/safebin/put-back",
        &owner,
        &json!({ "batch": batch }).to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    w.until("the end", DONE);
    assert_eq!(w.n(gone), 0, "files that are back still read as gone");
    w.right("after the put back");
}

impl World {
    fn items(&self, dir: i64) -> Vec<(&'static str, i64)> {
        let mut out = vec![("folder", dir)];
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM files WHERE dir_id=?1 AND status<>'gone'")
            .unwrap();
        for id in stmt.query_map([dir], |r| r.get(0)).unwrap() {
            out.push(("file", id.unwrap()));
        }
        out
    }
}

/// Ruling 3: an own action between two blocks. What was worked out before it is not written any
/// more, and it is worked out again: at the end every finding is right, with the new file in it.
#[test]
fn an_own_action_between_two_blocks_has_the_rest_worked_out_again() {
    let w = world();
    let server = w.up(&[
        ("TIDYDRIVE_BLOCK", "3"),
        ("TIDYDRIVE_SLOW", "pass_block:1500"),
        // A copy's findings come with its rows; here they are left to the pass and its blocks.
        ("TIDYDRIVE_FAILSTEP", "part_findings:1+"),
    ]);
    let owner = server.login();
    server.scan(&owner);
    // New findings only (no copy goes), so they come in many blocks.
    for i in 0..MANY {
        w.place.put(&format!("D/{i}.jpg"), &noise(1000 + i, 3000));
    }
    server.scan(&owner);
    press(
        &server,
        &owner,
        json!({"action": "copy", "things": [rel("D")], "to": rel("C")}),
    );
    let some = format!(
        "SELECT count(*) BETWEEN 1 AND {} FROM groups g JOIN group_members m ON m.group_id=g.id
           JOIN files f ON f.id=m.item_id JOIN dirs d ON d.id=f.dir_id
          WHERE g.kind='file' AND d.name=CAST('D' AS BLOB)",
        2 * MANY - 6
    );
    w.until("the first block", &some);
    // This one takes a copy away that a later block would say is there.
    press(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("C/one.jpg")], "name": hex_of(b"three.jpg")}),
    );
    delete(&server, &owner, "C/D/29.jpg");
    assert_eq!(w.n(&some), 1, "the action came between two blocks");
    let gone = "SELECT count(*) FROM group_members m JOIN files f ON f.id=m.item_id
        JOIN groups g ON g.id=m.group_id WHERE g.kind='file' AND f.name=CAST('29.jpg' AS BLOB)
         AND f.full_hash=g.key_hash AND f.size=3000 AND f.dir_id IN (SELECT id FROM dirs WHERE name=CAST('D' AS BLOB))";
    let end = Instant::now() + Duration::from_secs(120);
    while w.n(DONE) == 0 {
        assert!(Instant::now() < end, "the end");
        assert_eq!(
            w.n(gone),
            0,
            "a finding from before the action was written after it"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    w.right("at the end");
}

/// A stop right after the one short write leaves findings off the pages. A program before this
/// deploy then writes them, keeps their numbers and owes nothing more (seen in the way back
/// run): the next start of this one brings them back on the pages.
#[test]
fn what_an_older_program_left_off_the_pages_comes_back() {
    let w = world();
    let s = w.up(&[]);
    let owner = s.login();
    s.scan(&owner);
    drop(s);
    let n = |sql: &str| -> i64 { w.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let all = n("SELECT count(*) FROM shown_groups");
    assert!(all > 0);
    w.conn
        .execute_batch("INSERT INTO groups_off(id) SELECT id FROM groups LIMIT 3")
        .unwrap();
    assert_eq!(n("SELECT count(*) FROM shown_groups"), all - 3);
    let _s = w.up(&[]);
    let end = Instant::now() + Duration::from_secs(30);
    while n("SELECT count(*) FROM groups_off") > 0 {
        assert!(Instant::now() < end, "they stay off the pages");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(n("SELECT count(*) FROM shown_groups"), all);
}
