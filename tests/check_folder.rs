//! Backlog 18, Part E: a folder that something outside TidyDrive changed says so, and "Check
//! this folder" looks at it again without a whole scan; a Merge whose files are not checked has
//! them looked at by itself. Each person asks only about what they are shown. Made-up files only.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::time::Duration;

const NOT_LISTED: &str = "This folder is not in the list any more.";

struct World {
    place: Place,
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    /// Family, with Owner (where Owner/Private is hidden) and Kids/Ravi.
    ravi: String,
    /// A viewer of Owner, and one of everything.
    neha: String,
    all: String,
    conn: Connection,
}

fn world() -> World {
    let place = Place::new();
    place.put("Owner/Private/notes.txt", b"private notes");
    place.put("Owner/Album/x.jpg", &noise(3, 3000));
    place.put("Kids/Ravi/r.txt", &noise(5, 3000));
    place.put("Kids/Asha/s.txt", &noise(6, 3000));
    std::thread::sleep(Duration::from_millis(2100));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Owner", "Kids/Ravi"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Owner"]);
    let all = server.person(&owner, "Lee", "viewer", &[]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    World {
        place,
        server,
        config,
        owner,
        ravi,
        neha,
        all,
        conn,
    }
}

impl World {
    fn id(&self, path: &str) -> i64 {
        let root = tidydrive::scan::root_id(&self.conn, &self.config).unwrap();
        tidydrive::db::dir_at(&self.conn, root, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn says(&self, who: &str, dir: i64) -> Value {
        let r = self.server.get(&format!("/api/tree/{dir}/rows"), who);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()["check"].clone()
    }
    fn check(&self, who: &str, dir: i64) -> (u16, String) {
        let r = self
            .server
            .post(&format!("/api/tree/{dir}/check"), who, "{}");
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    }
    fn names(&self, who: &str, dir: i64) -> Vec<String> {
        let r = self.server.get(&format!("/api/tree/{dir}/rows"), who);
        (r.json()["rows"].as_array().unwrap().iter())
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    }
    fn until_checked(&self) {
        let end = std::time::Instant::now() + Duration::from_secs(60);
        while self.n("SELECT count(*) FROM changed_dirs") > 0
            || self.n("SELECT count(*) FROM settings WHERE key='findings_owed'") > 0
        {
            assert!(std::time::Instant::now() < end, "the check did not end");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// One scan, the first one, and none owed.
    fn no_whole_scan(&self) {
        assert_eq!(self.n("SELECT count(*) FROM runs"), 1, "no whole scan");
        assert_eq!(self.n("SELECT count(*) FROM whole_owed"), 0, "none owed");
    }
}

/// The folder says that it differs, the check finds the new file and takes the old one out, and
/// no whole scan runs or is owed. A folder that is as it was says nothing.
#[test]
fn a_folder_changed_outside_is_checked_by_itself() {
    let w = world();
    let album = w.id("Owner/Album");
    assert_eq!(w.says(&w.owner, album), "");
    w.place.put("Owner/Album/new.jpg", &noise(6, 3000));
    std::fs::remove_file(w.place.root().join("Owner/Album/x.jpg")).unwrap();
    assert_eq!(w.says(&w.owner, album), "differs");
    assert_eq!(w.says(&w.owner, w.id("Kids")), "", "only that one");
    assert_eq!(w.check(&w.owner, album).0, 200);
    w.until_checked();
    assert_eq!(w.says(&w.owner, album), "");
    assert_eq!(w.names(&w.owner, album), ["new.jpg"]);
    // Its copy in another folder is found.
    assert_eq!(
        w.n("SELECT count(*) FROM shown_groups WHERE kind='file' AND members=2"),
        1
    );
    w.no_whole_scan();
}

/// A folder that is gone from the disk: the one above it is looked at, and the row goes.
#[test]
fn a_folder_gone_from_the_disk_leaves_the_list_without_a_whole_scan() {
    let w = world();
    let album = w.id("Owner/Album");
    std::fs::remove_dir_all(w.place.root().join("Owner/Album")).unwrap();
    assert_eq!(w.says(&w.owner, album), "differs");
    assert_eq!(w.check(&w.owner, album).0, 200);
    w.until_checked();
    assert_eq!(w.check(&w.owner, album).0, 404);
    assert_eq!(w.names(&w.owner, w.id("Owner")), Vec::<String>::new());
    w.no_whole_scan();
}

/// Ruling CX 5: a person asks only about folders they are shown whole; a hidden folder, one of
/// somebody else and one that is not there get the same words, and nothing is written. A viewer
/// is told nothing and starts nothing.
#[test]
fn each_person_asks_only_about_what_they_are_shown() {
    let w = world();
    let (hidden, others) = (w.id("Owner/Private"), w.id("Kids/Asha"));
    w.place.put("Owner/Private/new.txt", b"new");
    w.place.put("Kids/Asha/new.txt", b"new");
    w.place.put("Owner/Album/new.txt", b"new");
    let refused = |who: &str, dir: i64| {
        let (code, words) = w.check(who, dir);
        assert_eq!(code, 404, "{words}");
        assert!(words.contains(NOT_LISTED), "{words}");
        words
    };
    // On the way to their own folders: shown for its name only.
    let on_the_way = w.id("Kids");
    let gone = refused(&w.ravi, 99_999);
    for dir in [hidden, others, on_the_way] {
        assert_eq!(refused(&w.ravi, dir), gone);
    }
    assert_eq!(refused(&w.owner, hidden), refused(&w.owner, 99_999));
    for who in [&w.neha, &w.all] {
        assert_eq!(w.check(who, w.id("Owner/Album")).0, 403);
        assert_eq!(w.says(who, w.id("Owner/Album")), "");
    }
    assert_eq!(w.says(&w.ravi, on_the_way), "");
    assert_eq!(w.n("SELECT count(*) FROM changed_dirs"), 0, "nothing asked");
    // Their own: found, and what is hidden stays unsaid.
    assert_eq!(w.says(&w.ravi, w.id("Owner/Album")), "differs");
    assert_eq!(w.check(&w.ravi, w.id("Owner/Album")).0, 200);
    w.until_checked();
    assert_eq!(w.names(&w.ravi, w.id("Owner/Album")).len(), 2);
    assert_eq!(w.names(&w.ravi, w.id("Owner")), ["Album"]);
    w.no_whole_scan();
}

/// A folder that cannot be read, and a check while a scan runs, would owe a whole scan: they
/// are refused in words and nothing is written.
#[test]
fn what_would_owe_a_whole_scan_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let w = world();
    let album = w.id("Owner/Album");
    let at = w.place.root().join("Owner/Album");
    let set = |mode| std::fs::set_permissions(&at, std::fs::Permissions::from_mode(mode)).unwrap();
    set(0o000);
    // The root user reads it all the same.
    if std::fs::read_dir(&at).is_err() {
        let (code, words) = w.check(&w.owner, album);
        assert_eq!(code, 409, "{words}");
        assert!(words.contains("cannot read this folder"), "{words}");
    }
    set(0o755);
    w.conn
        .execute(
            "INSERT INTO runs(root_id,started,phase,state) SELECT root_id,started,phase,'running' FROM runs",
            [],
        )
        .unwrap();
    let (code, words) = w.check(&w.owner, album);
    assert_eq!(code, 409, "{words}");
    assert!(words.contains("A scan is running"), "{words}");
    assert_eq!(w.n("SELECT count(*) FROM changed_dirs"), 0);
    assert_eq!(w.n("SELECT count(*) FROM whole_owed"), 0);
}

/// Merge (and a copy of what is not in a Main folder) with a file that is not checked: the Plan
/// is refused in words, and the file is looked at by itself, without a whole scan.
#[test]
fn a_merge_with_an_unchecked_file_has_it_checked_by_itself() {
    let w = world();
    w.conn
        .execute(
            "UPDATE files SET status='added', full_hash=NULL WHERE name=CAST('s.txt' AS BLOB)",
            [],
        )
        .unwrap();
    let plan = || {
        let r = w.server.post(
            "/api/copy/plan",
            &w.owner,
            &json!({"kind": "merge", "dir": w.id("Kids/Ravi"), "other": w.id("Kids/Asha"), "days": 30})
                .to_string(),
        );
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    };
    let (code, words) = plan();
    assert_ne!(code, 200);
    assert!(
        words.contains("1 file in Kids › Asha is not checked yet")
            && words.contains("TidyDrive checks it now."),
        "{words}"
    );
    assert!(!words.contains("Scan again"), "{words}");
    w.until_checked();
    let (code, words) = plan();
    assert_eq!(code, 200, "{words}");
    w.no_whole_scan();
}

/// UI review of deploy 2, M1: after an own action the folder says nothing, neither while it is on
/// the list nor while a pass is about to list it. Only what came from outside is said.
#[test]
fn own_actions_say_nothing_above_the_rows() {
    let w = world();
    let album = w.id("Owner/Album");
    let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let quiet = |what: &str| {
        assert_eq!(w.says(&w.owner, album), "", "{what}");
        let owed = w.n("SELECT count(*) FROM changed_dirs");
        w.conn
            .execute("UPDATE dirs SET walked=0 WHERE id=?1", [album])
            .unwrap();
        w.conn.execute("DELETE FROM changed_dirs", []).unwrap();
        assert_eq!(w.says(&w.owner, album), "", "{what}: taken by a pass");
        w.conn
            .execute("UPDATE dirs SET walked=1 WHERE id=?1", [album])
            .unwrap();
        assert_eq!(w.says(&w.owner, album), "", "{what}: nothing is owed");
        assert!(owed > 0, "{what}: it was on the list");
    };
    let act = |body: Value| {
        let plan = w
            .server
            .post("/api/files/plan", &w.owner, &body.to_string());
        let plan = plan.json();
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let r = w.server.post("/api/files/run", &w.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        if let Some(job) = r.json()["job"].as_i64() {
            w.server
                .wait_for(&w.owner, &format!("/api/files/jobs/{job}"), |j| {
                    j["state"] == "done"
                });
        }
    };
    act(
        json!({"action": "rename", "things": [rel("Owner/Album/x.jpg")], "name": hex_of(b"y.jpg")}),
    );
    quiet("a rename");
    act(json!({"action": "copy", "things": [rel("Kids/Ravi/r.txt")], "to": rel("Owner/Album")}));
    quiet("a copy");
    let ask = json!({"ask": {"kind": "things", "things": [rel("Owner/Album/r.txt")]}, "days": 30});
    let plan = w
        .server
        .post("/api/cleanup/plan", &w.owner, &ask.to_string())
        .json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let r = w
        .server
        .post("/api/cleanup/run", &w.owner, &run.to_string());
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    quiet("a delete");
}

/// Security review of deploy 2, S2: a person who asks again and again cannot keep the pass from
/// ending: only a few asks count in a short while.
#[test]
fn asking_again_and_again_is_refused_in_words_and_never_forgotten() {
    let w = world();
    let dirs = [w.id("Owner/Album"), w.id("Kids/Ravi")];
    let newest =
        || w.n("SELECT coalesce(max(seq),0) FROM sqlite_sequence WHERE name='changed_dirs'");
    let mut refused = 0;
    for i in 0..12 {
        let before = newest();
        let (code, words) = w.check(&w.ravi, dirs[i % 2]);
        if code == 200 {
            assert_eq!(
                newest(),
                before + 1,
                "ask {i} was answered but not written down"
            );
        } else {
            assert_eq!(code, 429, "{words}");
            assert!(words.contains("was not started"), "{words}");
            assert_eq!(newest(), before);
            refused += 1;
        }
        w.conn.execute("DELETE FROM changed_dirs", []).unwrap();
    }
    assert_eq!(refused, 8);
    // Another person has asks of their own.
    let now = newest();
    assert_eq!(w.check(&w.owner, dirs[0]).0, 200);
    assert_eq!(newest(), now + 1);
    // What is on the list already is no new ask, however often it is asked for.
    w.conn
        .execute(
            "INSERT INTO changed_dirs(path,run,deep,at,not_before) VALUES(CAST('Kids/Ravi' AS BLOB),0,0,0,0)",
            [],
        )
        .unwrap();
    let now = newest();
    assert_eq!(w.check(&w.ravi, dirs[1]).0, 200);
    assert_eq!(newest(), now);
}
