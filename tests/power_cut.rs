//! A power cut in or after a rename or a move, by every road that makes one: the disk keeps the
//! folder's new name, the journal and the History; of the index it keeps what was synced last
//! (ruling CV 2 and 4). Whatever is kept by path (Protect and leave-alone marks, Main folders,
//! shared folders, a person's folders, hidden folders) must be where the folder is, once the
//! next start has put things right. Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use server::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tidydrive::config::Config;

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

/// The roads: each takes the folder Work, with all that is kept by path in it, to a new place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Road {
    Rename,
    Move,
    RenameMany,
    MoveJob,
    Merge,
    UndoMerge,
}
use Road::*;
const ROADS: [Road; 6] = [Rename, Move, RenameMany, MoveJob, Merge, UndoMerge];

impl Road {
    /// Where Work is after it, and the name of its disk step.
    fn goes(self) -> (&'static str, &'static str) {
        match self {
            Rename => ("Job", "files_rename"),
            Move => ("Fun/Work", "files_move"),
            RenameMany => ("Job", "files_rename_many"),
            MoveJob => ("Fun/Work", "files_move"),
            Merge => ("Job", "merge_rename"),
            // Its folder went to Job first; the Undo brings it back.
            UndoMerge => ("Work", "merge_undo_rename"),
        }
    }
    fn from(self) -> &'static str {
        if self == UndoMerge { "Job" } else { "Work" }
    }
}

struct World {
    place: Place,
    path: PathBuf,
    port: u16,
    config: Config,
    kept: PathBuf,
}

impl World {
    fn new() -> World {
        let place = Place::new();
        for (path, seed) in [
            ("Work/Safe/p.txt", 1u64),
            ("Work/Left/l.txt", 2),
            ("Work/Main/m.txt", 3),
            ("Work/Shared/s.txt", 4),
            ("Work/Tara/t.txt", 5),
            ("Work/Private/hidden.txt", 6),
            ("Fun/f.txt", 7),
        ] {
            place.put(path, &noise(seed, 3000));
        }
        for i in 0..3u64 {
            place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
        }
        for i in 0..201u64 {
            place.put(&format!("{i:03}.txt"), &noise(300 + i, 150));
        }
        let port = free_port();
        let (path, _) = config_file(&place, "data", port, "", SAFETY);
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace("[root]\n", "[root]\nhidden_prefixes=['Work/Private']\n");
        std::fs::write(&path, text).unwrap();
        let config = Config::load(&path).unwrap();
        let kept = place.dir.path().join("on-the-disk");
        std::fs::create_dir(&kept).unwrap();
        World {
            place,
            path,
            port,
            config,
            kept,
        }
    }

    fn up(&self, env: &[(&str, String)]) -> (Server, String) {
        let server = launch(&self.path, self.port, env);
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < end, "no start");
            std::thread::sleep(Duration::from_millis(50));
        }
        let owner = server.login();
        (server, owner)
    }

    fn conn(&self) -> Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }

    /// Everything that is kept by path, set as the pages set it, in Work.
    fn marks(&self, server: &Server, owner: &str) {
        let conn = self.conn();
        let root_id = tidydrive::scan::root_id(&conn, &self.config).unwrap();
        let mark = tidydrive::marks::NewMark {
            kind: tidydrive::shield::MarkKind::Tree,
            path: b"Work/Safe".to_vec(),
            hash: None,
            size: None,
            mtime_ns: None,
        };
        tidydrive::marks::add(&conn, &self.config, root_id, &mark, "Sam").unwrap();
        tidydrive::leave::add(
            &conn,
            &self.config,
            root_id,
            b"Work/Left",
            "leave it",
            "Sam",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','Sam',1)",
            [b"Work/Main".to_vec()],
        )
        .unwrap();
        tidydrive::db::set_setting(&conn, "shared_folders", "[\"Work/Shared\"]").unwrap();
        server.person(owner, "Tara", "family", &["Work/Tara"]);
    }

    /// Where each of them is now.
    fn where_marks_are(&self) -> BTreeSet<String> {
        let conn = self.conn();
        let mut out = BTreeSet::new();
        for (what, sql) in [
            ("protected", "SELECT CAST(path AS TEXT) FROM protect_marks"),
            ("left alone", "SELECT CAST(path AS TEXT) FROM leave_marks"),
            ("Main", "SELECT CAST(path AS TEXT) FROM folder_labels"),
            (
                "shared",
                "SELECT value FROM settings WHERE key='shared_folders'",
            ),
            ("person", "SELECT folders FROM people"),
        ] {
            let mut stmt = conn.prepare(sql).unwrap();
            for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
                out.insert(format!("{what}: {}", row.unwrap()));
            }
        }
        out
    }

    /// The power goes and comes back: the index is what was on the disk for sure.
    fn power_back(&self) {
        let db = self.config.db_path();
        let _ = std::fs::remove_file(format!("{}-shm", db.display()));
        for end in ["", "-wal"] {
            std::fs::copy(
                self.kept.join(format!("index{end}")),
                format!("{}{end}", db.display()),
            )
            .unwrap();
        }
    }

    /// Waits until nothing is owed; the hidden file is looked for all the while.
    fn settled(&self, what: &str, server: &Server, viewer: &str) {
        let conn = self.conn();
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            let got = server.get("/api/search?q=hidden.txt", viewer);
            assert_eq!(got.code, 200, "{what}");
            assert!(
                !String::from_utf8_lossy(&got.body).contains("hidden.txt"),
                "{what}: a hidden folder shows"
            );
            if !tidydrive::safe::reindex::scan_wanted(&conn).unwrap() {
                return;
            }
            assert!(Instant::now() < end, "{what}: not put right");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn dir(&self, name: &str) -> i64 {
        self.conn()
            .query_row(
                "SELECT id FROM dirs WHERE name=CAST(?1 AS BLOB) AND depth=1",
                params![name],
                |r| r.get(0),
            )
            .unwrap()
    }
}

fn post(server: &Server, path: &str, owner: &str, body: Value) -> Value {
    let r = server.post(path, owner, &body.to_string());
    assert_eq!(r.code, 200, "{path}: {}", String::from_utf8_lossy(&r.body));
    r.json()
}

fn wait_job(server: &Server, owner: &str, id: i64) -> Value {
    server.wait_for(owner, &format!("/api/copy/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed"))
    })
}

/// The action, up to its answer (for a job: to its end). The program may stop in it.
fn go(w: &World, server: &Server, owner: &str, road: Road) {
    let act = |body: Value| {
        let plan = post(server, "/api/files/plan", owner, body);
        assert_eq!(plan["problem"], "", "{plan}");
        let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
        let ran = post(server, "/api/files/run", owner, run);
        if let Some(id) = ran["job"].as_i64() {
            // Six programs write 201 journal lines each to one disk: it can take minutes.
            let end = Instant::now() + Duration::from_secs(300);
            while server.get(&format!("/api/files/jobs/{id}"), owner).json()["state"] != "done" {
                assert!(Instant::now() < end, "the job {id} did not end");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    match road {
        Rename => act(json!({"action": "rename", "things": [rel("Work")], "name": hex_of(b"Job")})),
        Move => act(json!({"action": "move", "things": [rel("Work")], "to": rel("Fun")})),
        RenameMany => act(
            json!({"action": "rename_many", "things": [rel("000.txt"), rel("Work")],
            "names": [hex_of(b"zero.txt"), hex_of(b"Job")]}),
        ),
        MoveJob => {
            let mut many: Vec<Value> = (0..201).map(|i| rel(&format!("{i:03}.txt"))).collect();
            many.push(rel("Work"));
            act(json!({"action": "move", "things": many, "to": rel("Fun")}));
        }
        Merge => {
            let plan = post(
                server,
                "/api/copy/plan",
                owner,
                json!({"kind": "merge", "dir": w.dir("Work"), "other": w.dir("Other"), "name": "Job", "days": 30}),
            );
            let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
            post(server, "/api/copy/run", owner, run);
            let job = wait_job(server, owner, plan["id"].as_i64().unwrap());
            assert_eq!(job["renamed"], "Job", "{job}");
        }
        UndoMerge => {
            let id: i64 = w
                .conn()
                .query_row(
                    "SELECT max(id) FROM copy_jobs WHERE kind='merge'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            post(server, "/api/copy/undo", owner, json!({"id": id}));
        }
    }
}

fn exists(root: &Path, path: &str) -> bool {
    root.join(path).exists()
}

/// `cut`: the place in the disk step where the power goes, or None: after the answer.
fn cut_at(road: Road, cut: Option<&str>) {
    let (new, step) = road.goes();
    // The folder is the last thing of these two: nothing is synced after it for another one.
    let nth = match road {
        MoveJob => 202,
        RenameMany => 2,
        _ => 1,
    };
    let what = format!("{road:?}, cut at {}", cut.unwrap_or("the answer"));
    let w = World::new();
    let root = w.place.root();
    if road == UndoMerge {
        let (server, owner) = w.up(&[]);
        server.scan(&owner);
        w.marks(&server, &owner);
        go(&w, &server, &owner, Merge);
        let end = Instant::now() + Duration::from_secs(90);
        while tidydrive::safe::reindex::scan_wanted(&w.conn()).unwrap() {
            assert!(Instant::now() < end, "{what}: the merge did not settle");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let point = match cut {
        Some(end) => format!("{step}{end}:{nth}"),
        None => "none:1".into(),
    };
    let (server, owner) = w.up(&[
        ("TIDYDRIVE_POWER_COPY", w.kept.to_str().unwrap().to_string()),
        ("TIDYDRIVE_FAILPOINT", point),
    ]);
    if road != UndoMerge {
        server.scan(&owner);
        w.marks(&server, &owner);
    }
    let viewer = server.person(&owner, "Vic", "viewer", &[]);
    let answered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        go(&w, &server, &owner, road)
    }));
    if cut.is_none()
        && let Err(e) = &answered
    {
        std::panic::panic_any(format!("{what}: {:?}", e.downcast_ref::<String>()));
    }
    assert_eq!(answered.is_ok(), cut.is_none(), "{what}");
    drop(server);
    let moved = cut != Some("");
    assert_eq!(exists(&root, new), moved, "{what}");
    w.power_back();
    let (server, owner) = w.up(&[]);
    w.settled(&what, &server, &viewer);
    // A job that goes on moves the folder now, when the cut was before its disk step.
    let end = Instant::now() + Duration::from_secs(60);
    let busy =
        "SELECT (SELECT count(*) FROM file_jobs WHERE state IN ('waiting','running','stopping'))
        + (SELECT count(*) FROM copy_jobs WHERE state IN ('waiting','running','stopping'))";
    while w
        .conn()
        .query_row(busy, [], |r| r.get::<_, i64>(0))
        .unwrap()
        > 0
    {
        assert!(Instant::now() < end, "{what}: a job does not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    w.settled(&what, &server, &viewer);
    let as_they_should = |when: &str| {
        let at = if exists(&root, new) { new } else { road.from() };
        assert!(exists(&root, &format!("{at}/Safe/p.txt")), "{what}{when}");
        let want: BTreeSet<String> = [
            format!("protected: {at}/Safe"),
            format!("left alone: {at}/Left"),
            format!("Main: {at}/Main"),
            format!("shared: [\"{at}/Shared\"]"),
            format!("person: [\"{at}/Tara\"]"),
            "person: []".into(),
        ]
        .into();
        assert_eq!(w.where_marks_are(), want, "{what}{when}");
    };
    as_they_should("");
    if road == UndoMerge && !exists(&root, "Other/f0.bin") {
        // The name went back and the files not yet: a second press brings them.
        go(&w, &server, &owner, UndoMerge);
        assert!(exists(&root, "Other/f0.bin"), "{what}");
        assert!(exists(&root, new), "{what}");
    }
    server.scan_when_free(&owner);
    w.settled(&what, &server, &viewer);
    as_they_should(", after a whole scan");
}

/// Each road by itself, side by side; what failed is said together.
fn every_road(cut: Option<&'static str>) {
    let bad: Vec<String> = std::thread::scope(|s| {
        let all = ROADS.map(|r| (r, s.spawn(move || cut_at(r, cut))));
        all.into_iter()
            .filter_map(|(r, t)| {
                let e = t.join().err()?;
                let text = e.downcast_ref::<String>().cloned();
                Some(format!("{r:?}: {}", text.unwrap_or_default()))
            })
            .collect()
    });
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

/// Just before the disk step.
#[test]
fn a_power_cut_before_the_rename_keeps_every_mark_where_the_folder_is() {
    every_road(Some(""));
}

/// The rename is on the disk and nothing after it was done.
#[test]
fn a_power_cut_right_after_the_rename_takes_every_mark_along() {
    every_road(Some("_done"));
}

/// The person has the answer; the index edit is seconds old.
#[test]
fn a_power_cut_after_the_answer_takes_every_mark_along() {
    every_road(None);
}
