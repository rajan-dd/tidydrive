//! The marks of a copy are right as soon as the copy is over (backlog 18, deploy 2, Part D):
//! its findings are worked out with its last rows. Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::{Duration, Instant};

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

struct World {
    /// Its folder goes when this is dropped.
    place: Place,
    server: Server,
    owner: String,
    conn: Connection,
}

fn world(env: &[(&str, String)], put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    put(&place);
    // Older than the clock's step, so that what is read of them can be believed.
    std::thread::sleep(Duration::from_millis(2100));
    let (server, config) = serve_env(&place, "data", "", SAFETY, env);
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
    /// Copies and waits until the job is over; gives its row.
    fn copy(&self, from: &str, to: &str) -> Value {
        let run = self.run(&json!({"action": "copy", "things": [rel(from)], "to": rel(to)}));
        self.ended(&run)
    }
    /// Plans an action and presses its button; gives the answer.
    fn run(&self, what: &Value) -> Value {
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &what.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let run = self
            .server
            .post("/api/files/run", &self.owner, &run.to_string());
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        run.json()
    }
    /// To the Safe Bin, as the page does it.
    fn delete(&self, path: &str) {
        let ask = json!({"ask": {"kind": "things", "things": [rel(path)]}, "days": 30});
        let plan = self
            .server
            .post("/api/cleanup/plan", &self.owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let run = self
            .server
            .post("/api/cleanup/run", &self.owner, &run.to_string());
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        assert_eq!(self.ended(&run.json())["state"], "done");
    }
    /// The newest thing in the Safe Bin goes back (Undo of a delete is this too).
    fn put_back(&self) {
        let bin = self.server.get("/api/safebin", &self.owner).json();
        let batch = (bin["items"].as_array().unwrap().iter())
            .filter(|i| i["state"] == "in_bin")
            .map(|i| i["batch"].as_str().unwrap())
            .max()
            .unwrap_or_else(|| panic!("nothing is in the Safe Bin: {bin}"));
        let r = self.server.post(
            "/api/safebin/put-back",
            &self.owner,
            &json!({ "batch": batch }).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    /// The action is over: at once, or when its job says so.
    fn ended(&self, run: &Value) -> Value {
        let Some(job) = run["job"].as_i64() else {
            return json!({"state": "done"});
        };
        self.server
            .wait_for(&self.owner, &format!("/api/files/jobs/{job}"), |j| {
                ["done", "failed"].contains(&j["state"].as_str().unwrap())
            })
    }
    fn copies_of(&self, name: &str) -> i64 {
        self.conn
            .query_row(
                "SELECT count(*) FROM group_members m JOIN groups g ON g.id=m.group_id
                   JOIN files f ON f.id=m.item_id WHERE g.kind='file' AND f.name=CAST(?1 AS BLOB)",
                [name],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn undo(&self, seq: i64) {
        let r = self.server.post(
            "/api/files/undo",
            &self.owner,
            &json!({"seq": seq}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(self.ended(&r.json())["state"], "done");
    }
    /// Nothing is owed, nothing reads as not checked, and no pass was needed for it.
    fn right(&self, what: &str) {
        assert!(!self.late(), "{what}: the marks are owed");
        assert_eq!(
            self.n("SELECT count(*) FROM files WHERE status='added'"),
            0,
            "{what}"
        );
        assert_eq!(
            self.n("SELECT count(*) FROM settings WHERE key='pass_ended'"),
            0,
            "{what}: a pass ran"
        );
    }
    /// The place of a thing in the Safe Bin, by its number on the disk.
    fn in_bin(&self, ino: u64) -> std::path::PathBuf {
        fn find(dir: &std::path::Path, ino: u64) -> Option<std::path::PathBuf> {
            for e in std::fs::read_dir(dir).ok()?.flatten() {
                let st = e.path().symlink_metadata().unwrap();
                if st.ino() == ino {
                    return Some(e.path());
                }
                if st.is_dir()
                    && let Some(p) = find(&e.path(), ino)
                {
                    return Some(p);
                }
            }
            None
        }
        find(&self.place.root(), ino).expect("it is in the Safe Bin")
    }
    fn late(&self) -> bool {
        self.server.get("/api/progress", &self.owner).json()["late"] == true
    }
    fn until_right(&self) -> Duration {
        let at = Instant::now();
        while self.late() {
            assert!(at.elapsed() < Duration::from_secs(90), "the pass");
            std::thread::sleep(Duration::from_millis(20));
        }
        at.elapsed()
    }
}

/// When the job says it is over, the copy and its source are a finding, nothing is owed and
/// nothing reads as not checked: no pass is waited for.
#[test]
fn the_marks_of_a_copy_are_right_when_it_is_over() {
    let w = world(&[], |p| {
        p.put("Photos/a.jpg", &noise(1, 5000));
        p.put("Photos/big.jpg", &noise(2, 400_000));
        p.put("Keep/notes.txt", b"notes");
    });
    assert_eq!(w.copies_of("a.jpg"), 0, "alone");
    let end = w.copy("Photos", "Keep");
    assert_eq!(end["state"], "done", "{end}");
    assert_eq!(
        w.n("SELECT count(*) FROM settings WHERE key='pass_ended'"),
        0
    );
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("big.jpg")), (2, 2));
    assert_eq!(w.n("SELECT count(*) FROM files WHERE status='added'"), 0);
    assert!(!w.late());
    // The pass that lists the folders again finds it all as it is.
    let end = Instant::now() + Duration::from_secs(60);
    while w.n("SELECT count(*) FROM changed_dirs") > 0 {
        assert!(Instant::now() < end, "the listing");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("big.jpg")), (2, 2));
    assert_eq!(w.n("SELECT count(*) FROM runs"), 1);
    assert_eq!(w.n("SELECT count(*) FROM whole_owed"), 0);
}

/// Ruling CX 2: the findings step fails. The rows of the copy are there all the same, the
/// findings stay owed, and the next pass makes them right.
#[test]
fn a_findings_step_that_fails_keeps_the_rows_and_leaves_the_findings_owed() {
    // With the last rows, and when it is tried once more at the end of the job.
    let fail = (
        "TIDYDRIVE_FAILSTEP",
        "part_findings:1,part_findings:2".to_string(),
    );
    let slow = ("TIDYDRIVE_SLOW", "pass_findings:4000".to_string());
    let w = world(&[fail, slow], |p| {
        p.put("Photos/a.jpg", &noise(1, 5000));
        p.put("Keep/notes.txt", b"notes");
    });
    let end = w.copy("Photos/a.jpg", "Keep");
    assert_eq!(end["state"], "done", "{end}");
    assert_eq!(
        w.n(
            "SELECT count(*) FROM files WHERE name=CAST('a.jpg' AS BLOB) AND full_hash IS NOT NULL"
        ),
        2,
        "both rows, with their fingerprint"
    );
    assert_eq!(w.copies_of("a.jpg"), 0);
    assert!(w.late(), "still owed");
    w.until_right();
    assert_eq!(w.copies_of("a.jpg"), 2);
}

/// The folder holds more files than are looked at while a person waits: the pass comes at once,
/// not after the ten seconds it waits for more actions.
#[test]
fn a_copy_that_is_too_much_to_work_out_at_once_has_its_pass_at_once() {
    let w = world(&[], |p| {
        p.put("Photos/a.jpg", &noise(1, 5000));
        for i in 0..5100 {
            p.put(&format!("Keep/{i}.txt"), b"");
        }
    });
    let end = w.copy("Photos/a.jpg", "Keep");
    assert_eq!(end["state"], "done", "{end}");
    let waited = w.until_right();
    assert!(waited < Duration::from_secs(8), "it waited {waited:?}");
    assert_eq!(w.copies_of("a.jpg"), 2);
    assert_eq!(
        w.n("SELECT count(*) FROM settings WHERE key='pass_ended'"),
        1
    );
}

/// Part D: after each quick own action, and after its Undo, the marks are right with the answer.
#[test]
fn the_marks_are_right_with_the_answer_of_each_quick_action() {
    let w = world(&[], |p| {
        p.put("One/a.jpg", &noise(1, 5000));
        p.put("Two/a.jpg", &noise(1, 5000));
        p.put("Two/other.txt", b"other");
        p.put("Three/b.jpg", &noise(2, 6000));
    });
    assert_eq!(w.copies_of("a.jpg"), 2);
    let act = |what: &str, req: Value| {
        let run = w.run(&req);
        assert_eq!(w.ended(&run)["state"], "done", "{what}");
        w.right(what);
        run["seq"].as_i64()
    };
    let name = |n: &str| hex_of(n.as_bytes());

    let seq = act(
        "rename a folder",
        json!({"action": "rename", "things": [rel("One")], "name": name("Uno")}),
    );
    assert_eq!(w.copies_of("a.jpg"), 2);
    w.undo(seq.unwrap());
    w.right("undo of a rename");
    act(
        "rename a file",
        json!({"action": "rename", "things": [rel("One/a.jpg")], "name": name("c.jpg")}),
    );
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("c.jpg")), (1, 1));
    act(
        "move a file",
        json!({"action": "move", "things": [rel("One/c.jpg")], "to": rel("Three")}),
    );
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("c.jpg")), (1, 1));
    act(
        "move a folder",
        json!({"action": "move", "things": [rel("Three")], "to": rel("Two")}),
    );
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("c.jpg")), (1, 1));
    act(
        "a new folder",
        json!({"action": "new_folder", "to": rel("Two"), "name": name("Album")}),
    );
    act(
        "a new file",
        json!({"action": "new_file", "to": rel("Two"), "name": name("list.txt")}),
    );
}

/// Part D and ruling CX 7: what went to the Safe Bin is out of the findings with the answer; the
/// Undo brings it back with the fingerprint it had, a file by itself and one in a folder alike.
#[test]
fn a_delete_and_its_undo_leave_the_marks_right() {
    let w = world(&[], |p| {
        p.put("One/a.jpg", &noise(1, 5000));
        p.put("One/Sub/b.jpg", &noise(2, 70_000));
        p.put("Two/a.jpg", &noise(1, 5000));
        p.put("Two/b.jpg", &noise(2, 70_000));
    });
    let hashes = "SELECT count(*) FROM files WHERE status<>'gone' AND full_hash IS NOT NULL";
    for thing in ["One/a.jpg", "One"] {
        assert_eq!((w.copies_of("a.jpg"), w.copies_of("b.jpg")), (2, 2));
        w.delete(thing);
        w.right(&format!("delete of {thing}"));
        assert_eq!(w.copies_of("a.jpg"), 0, "{thing}: the other one is alone");
        assert_eq!(w.copies_of("b.jpg"), if thing == "One" { 0 } else { 2 });
        w.put_back();
        w.right(&format!("undo of the delete of {thing}"));
        assert_eq!(w.n(hashes), 4, "{thing}: each with its fingerprint");
    }
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("b.jpg")), (2, 2));
}

/// Ruling CX 7: a file that was touched while it lay in the Safe Bin comes back without a
/// fingerprint, also with its size and time put back as they were; the pass reads it.
#[test]
fn a_file_touched_in_the_safe_bin_comes_back_not_checked() {
    for change in ["content", "mode"] {
        let w = world(&[], |p| {
            p.put("One/a.jpg", &noise(1, 5000));
            p.put("Two/a.jpg", &noise(1, 5000));
        });
        let st = std::fs::metadata(w.place.root().join("One/a.jpg")).unwrap();
        w.delete("One/a.jpg");
        assert_eq!(w.copies_of("a.jpg"), 0);
        std::thread::sleep(Duration::from_millis(20));
        let at = w.in_bin(st.ino());
        if change == "content" {
            std::fs::write(&at, noise(9, 5000)).unwrap();
            let f = std::fs::File::options().write(true).open(&at).unwrap();
            f.set_modified(st.modified().unwrap()).unwrap();
        } else {
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        w.put_back();
        assert_eq!(
            w.n("SELECT count(*) FROM files f JOIN dirs d ON d.id=f.dir_id
                  WHERE d.name=CAST('One' AS BLOB) AND f.status<>'gone' AND f.full_hash IS NULL"),
            1,
            "{change}: no fingerprint of before"
        );
        assert_eq!(w.copies_of("a.jpg"), 0, "{change}");
        w.until_right();
        let want = if change == "content" { 0 } else { 2 };
        assert_eq!(w.copies_of("a.jpg"), want, "{change}");
    }
}

/// The first rename in a whole copy of a big folder sets a finding free for each folder in it. But
/// only the files of the changed folder and its twin say something else: only they are worked out,
/// and the marks are right with the answer (it took the pass 5 to 16 s for 140,000 files). When
/// the space of many folders has to be read, as they hold second names, it is left to the pass.
/// Both leave what a whole scan leaves.
#[test]
fn the_first_rename_in_a_big_copy_works_out_only_the_folder_it_is_in() {
    for second_names in [false, true] {
        let w = world(&[("TIDYDRIVE_BLOCK", "50".into())], |p| {
            for i in 0..400 {
                for top in ["Old", "Keep"] {
                    p.put(&format!("{top}/{}/{i}.jpg", i % 40), &noise(i, 300));
                }
            }
            for i in 0..if second_names { 40 } else { 0 } {
                for top in ["Old", "Keep"] {
                    p.link(
                        &format!("{top}/{i}/{i}.jpg"),
                        &format!("{top}/{i}/again {i}.jpg"),
                    );
                }
            }
        });
        let free = "SELECT count(*) FROM groups WHERE kind='folder' AND nested=0";
        assert_eq!(w.n(free), 1);
        let what = json!({"action": "rename", "things": [rel("Old/0/0.jpg")], "name": hex_of(b"new name.jpg")});
        w.run(&what);
        if second_names {
            assert!(
                w.late(),
                "very many files were read while the person waited"
            );
            w.until_right();
        } else {
            w.right("the first rename");
        }
        assert_eq!(w.n(free), 39, "the other folders are findings of their own");
        let look = || -> Vec<String> {
            let mut stmt = w
                .conn
                .prepare(
                    "SELECT g.kind||hex(g.key_hash)||' '||g.members||' '||g.reclaimable||' '||g.waiting||' '||g.nested
                       ||g.guard||' '||g.rule||' '||g.confidence||' '||m.item_id||' '||m.keeper||m.role
                       FROM groups g JOIN group_members m ON m.group_id=g.id
                     UNION ALL SELECT 'plan '||dir_id||' '||state FROM plan_dirs ORDER BY 1",
                )
                .unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        let was = look();
        w.server.scan(&w.owner);
        assert!(was == look(), "a whole scan finds something else");
    }
}

/// One small rename can change what more files say than a person waits for. Then it is left to the
/// pass, which works it out without a lock, at once.
#[test]
fn a_small_rename_that_sets_very_many_findings_free_is_left_to_the_pass() {
    let w = world(&[("TIDYDRIVE_BLOCK", "15".into())], |p| {
        for i in 0..60 {
            for top in ["Old", "New"] {
                p.put(&format!("{top}/{}/{i}.jpg", i % 6), &noise(i, 3000));
            }
        }
    });
    let nested = "SELECT count(*) FROM groups WHERE kind='folder' AND nested=1";
    let was = w.n(nested);
    let what = json!({"action": "rename", "things": [rel("Old/0/0.jpg")], "name": hex_of(b"new name.jpg")});
    let at = Instant::now();
    w.run(&what);
    assert!(w.late(), "it was worked out while the person waited");
    w.until_right();
    assert!(
        at.elapsed() < Duration::from_secs(8),
        "not at once: {:?}",
        at.elapsed()
    );
    assert_ne!(
        w.n(nested),
        was,
        "the folders are findings of their own now"
    );
    // The next one changes a few findings only, and has its marks with it.
    let what =
        json!({"action": "rename", "things": [rel("Old/0/6.jpg")], "name": hex_of(b"new 6.jpg")});
    w.run(&what);
    assert!(!w.late());
}

/// A small delete whose findings are too many to work out at once: until the pass has written
/// them, no page shows the file that stays as one of two copies (ruling CX 4).
#[test]
fn a_small_delete_left_to_the_pass_shows_no_copy_that_is_gone() {
    // Too many findings of the folders above; or too many files in the very folder; or the step
    // fails.
    for why in ["findings", "files", "fails"] {
        left_to_the_pass(why);
    }
}

fn left_to_the_pass(why: &str) {
    let w = world(
        &[
            (
                "TIDYDRIVE_BLOCK",
                if why == "findings" { "15" } else { "5000" }.into(),
            ),
            (
                "TIDYDRIVE_FAILSTEP",
                if why == "fails" {
                    "part_findings:1"
                } else {
                    "none:1"
                }
                .into(),
            ),
            ("TIDYDRIVE_SLOW", "pass_block:1500".into()),
        ],
        |p| {
            for i in 0..if why == "files" { 5100 } else { 0 } {
                p.put(&format!("Old/0/none {i}.txt"), b"");
            }
            for i in 0..60 {
                for top in ["Old", "New"] {
                    p.put(&format!("{top}/{}/{i}.jpg", i % 6), &noise(i, 3000));
                }
            }
        },
    );
    let root = w.n("SELECT id FROM roots");
    let dir = |p: &str| {
        tidydrive::db::dir_at(&w.conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let old = dir("Old");
    let twin = w.n(&format!(
        "SELECT id FROM files WHERE dir_id={} AND name=CAST('0.jpg' AS BLOB)",
        dir("New/0")
    ));
    let copies = || w.server.get(&format!("/api/copies/file/{twin}"), &w.owner);
    assert_eq!(copies().code, 200);
    let shown = "SELECT count(*) FROM shown_groups g JOIN group_members m ON m.group_id=g.id
        JOIN files f ON f.id=m.item_id WHERE g.kind='file' AND f.status='gone'";
    w.delete("Old/0/0.jpg");
    assert!(w.late(), "it was worked out while the person waited");
    assert_eq!(
        w.n(shown),
        0,
        "a finding on the pages has a file that is gone"
    );
    let said = copies();
    let said = String::from_utf8_lossy(&said.body);
    assert!(
        !said.contains(&hex_of(b"Old/0/0.jpg")) && !said.contains("Old"),
        "{said}"
    );
    // The two folders are not the same any more.
    assert_eq!(
        w.n(&format!("SELECT count(*) FROM shown_groups g JOIN group_members m ON m.group_id=g.id WHERE g.kind='folder' AND m.item_id={old}")),
        0
    );
    w.until_right();
    assert_eq!(w.n("SELECT count(*) FROM groups_off"), 0);
    assert_eq!(w.copies_of("0.jpg"), 0);
}

/// Security review of deploy 2, S1: the Safe Bin's books lie in the tree, where other programs can
/// write. A change time written there never gives a file a fingerprint: only the index's own does.
#[test]
fn a_change_time_planted_in_the_safe_bin_gives_no_fingerprint() {
    let w = world(&[], |p| {
        p.put("One/a.jpg", &noise(1, 5000));
        p.put("Two/a.jpg", &noise(1, 5000));
    });
    let st = std::fs::metadata(w.place.root().join("One/a.jpg")).unwrap();
    w.delete("One/a.jpg");
    std::thread::sleep(Duration::from_millis(20));
    let at = w.in_bin(st.ino());
    let was = std::fs::metadata(&at).unwrap();
    std::fs::write(&at, noise(9, 5000)).unwrap();
    let f = std::fs::File::options().write(true).open(&at).unwrap();
    f.set_modified(st.modified().unwrap()).unwrap();
    let now = std::fs::metadata(&at).unwrap();
    let ns = |m: &std::fs::Metadata| m.ctime() * 1_000_000_000 + m.ctime_nsec();
    let book = at
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("manifest.jsonl");
    let text = std::fs::read_to_string(&book).unwrap();
    assert!(text.contains(&ns(&was).to_string()), "{text}");
    let text = text.replace(&ns(&was).to_string(), &ns(&now).to_string());
    std::fs::write(&book, text).unwrap();
    w.put_back();
    assert_eq!(
        w.n("SELECT count(*) FROM files f JOIN dirs d ON d.id=f.dir_id
              WHERE d.name=CAST('One' AS BLOB) AND f.status<>'gone' AND f.full_hash IS NOT NULL"),
        0
    );
    assert_eq!(w.copies_of("a.jpg"), 0);
    w.until_right();
    assert_eq!(w.copies_of("a.jpg"), 0, "it is another file now");
}

/// Ruling CY 5: the marks of a copy that is too much to work out at once come from its rows,
/// before its folders are listed (which goes at an easy pace); the listing stays owed, and what
/// it finds counts: a copy that went away outside TidyDrive meanwhile is none.
#[test]
fn the_marks_of_a_large_copy_come_before_its_folders_are_listed() {
    let slow = ("TIDYDRIVE_SLOW", "pass_folder:4000".to_string());
    let w = world(&[slow], |p| {
        p.put("Photos/a.jpg", &noise(1, 5000));
        p.put("Photos/b.jpg", &noise(2, 5000));
        for i in 0..5100 {
            p.put(&format!("Keep/{i}.txt"), b"");
        }
    });
    let end = w.copy("Photos", "Keep");
    assert_eq!(end["state"], "done", "{end}");
    w.until_right();
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("b.jpg")), (2, 2));
    let owed = "SELECT count(*) FROM settings WHERE key='findings_owed'";
    assert_eq!(w.n(owed), 1, "the folders are still to be listed");
    std::fs::remove_file(w.place.root().join("Keep/Photos/a.jpg")).unwrap();
    let end = Instant::now() + Duration::from_secs(90);
    while w.n(owed) > 0 {
        assert!(Instant::now() < end, "the listing");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((w.copies_of("a.jpg"), w.copies_of("b.jpg")), (0, 2));
    assert!(!w.late());
    assert_eq!(w.n("SELECT count(*) FROM runs"), 1);
}
