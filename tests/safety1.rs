//! The small safety update (rulings CK and CL): what the index says after TidyDrive's own actions
//! is true or not said (A1, A2, A5), "the Archive has it" never rests on a stored fingerprint
//! (B1, with proved.rs), and a delete takes only what its Plan saw (B2, B3). Each test failed at
//! 3890f0c first. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use server::*;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::drive_match::Archive;
use tidydrive::places::Ctx;
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::disk::Folder;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Who, mirror};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    engine: Engine,
    clock: Arc<FakeClock>,
}

fn world_with(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    put(&place);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(tidydrive::db::now());
    World {
        place,
        config,
        conn,
        engine,
        clock,
    }
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn hash(content: &[u8]) -> Vec<u8> {
    blake3::hash(content).as_bytes().to_vec()
}

fn hash_on_disk(path: &Path) -> Vec<u8> {
    hash(&std::fs::read(path).unwrap())
}

/// The file's row as the pages read it (nothing gone, not in the Safe Bin): id, full hash,
/// quick hash.
type FileRow = (i64, Option<Vec<u8>>, Option<Vec<u8>>);
fn shown(conn: &Connection, config: &Config, path: &str) -> Option<FileRow> {
    let root = tidydrive::scan::root_id(conn, config).unwrap();
    let (dir, name) = path.rsplit_once('/').unwrap();
    let dir = tidydrive::db::dir_at(conn, root, dir.as_bytes()).unwrap()?;
    let row = conn
        .query_row(
            "SELECT id,full_hash,partial_hash FROM files WHERE dir_id=?1 AND name=?2 AND status<>'gone'
               AND generation>=(SELECT coalesce(max(generation),0) FROM runs WHERE state='done')",
            params![dir, name.as_bytes()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    let (_, files) = mirror::in_bin_ids(conn, root).unwrap();
    (!files.contains(&row.0)).then_some(row)
}

/// Other bytes of the same size, and the modified time put back: only the change time tells.
fn change_inside(path: &Path, content: &[u8], keep_time: bool) {
    let was = std::fs::metadata(path).unwrap();
    assert_eq!(was.len(), content.len() as u64);
    // The change time must move on, whatever the clock's step is.
    std::thread::sleep(Duration::from_millis(20));
    let mut f = std::fs::File::options().write(true).open(path).unwrap();
    f.write_all(content).unwrap();
    if keep_time {
        f.set_modified(was.modified().unwrap()).unwrap();
    }
    drop(f);
    let now = std::fs::metadata(path).unwrap();
    assert_eq!(now.ino(), was.ino());
    assert_ne!(
        (now.ctime(), now.ctime_nsec()),
        (was.ctime(), was.ctime_nsec())
    );
}

impl World {
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    fn shown(&self, path: &str) -> Option<FileRow> {
        shown(&self.conn, &self.config, path)
    }
    fn act(&self, req: Value) {
        let seen: Seen = tidydrive::access::seen(&self.conn, Caller(0), Access::Owner)
            .ok()
            .unwrap();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: tidydrive::scan::root_id(&self.conn, &self.config).unwrap(),
            seen: &seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        let (id, plan) = self.engine.plan_files(&self.conn, &cx, &req).unwrap();
        assert_eq!(plan.problem, "", "{plan:?}");
        match self
            .engine
            .run_files(&self.conn, &cx, id, &plan.button, None)
            .unwrap()
        {
            Ran::Job(job) => self
                .engine
                .run_files_job(&self.conn, &self.place.gate(&self.config), job)
                .unwrap(),
            Ran::Done { .. } => {}
        }
    }
    fn rename(&self, path: &str, name: &str) {
        self.act(
            json!({"action": "rename", "things": [rel(path)], "name": hex_of(name.as_bytes())}),
        );
    }
    /// Where the drive match says the Archive has this content, as a scan of a USB drive and
    /// Copy to Archive ask it.
    fn archive_has(&self, content: &[u8]) -> Option<String> {
        let root = Folder::open_path(&self.place.root()).unwrap();
        Archive::new(&self.conn, Some(&root))
            .unwrap()
            .find(
                content.len() as i64,
                &hash(content),
                None,
                &self.place.gate(&self.config),
            )
            .unwrap()
            .map(|p| String::from_utf8_lossy(&p).into_owned())
    }
    fn on_disk_anywhere(&self, content: &[u8]) -> bool {
        let want = blake3::hash(content).to_hex().to_string();
        tree(&self.place)
            .values()
            .any(|e| e.content.as_deref() == Some(&want))
    }
}

// ---- A real server, for the ends of jobs ----

fn wait_up(server: &Server) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", server.port)).is_err() {
        assert!(
            Instant::now() < end,
            "{}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn planned_and_pressed(server: &Server, owner: &str, req: Value) -> i64 {
    let plan = server.post("/api/files/plan", owner, &req.to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let p = plan.json();
    assert_eq!(p["problem"], "", "{p}");
    let run = server.post(
        "/api/files/run",
        owner,
        &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    p["id"].as_i64().unwrap()
}

fn send(server: &Server, owner: &str, job: i64, n: usize, body: &[u8]) -> Value {
    let mut s = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    let host = server.host();
    let len = body.len();
    s.write_all(
        format!(
            "POST /api/files/upload?job={job}&n={n}&size={len}&mtime=1700000000000 HTTP/1.1\r\n\
             Connection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\n\
             Cookie: {owner}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\n\r\n"
        )
        .as_bytes(),
    )
    .unwrap();
    s.write_all(body).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let at = all.windows(4).position(|x| x == b"\r\n\r\n").unwrap();
    assert!(
        all.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&all)
    );
    serde_json::from_slice(&all[at + 4..]).unwrap()
}

/// The stored hash of `path`, if it has one, is the hash of what is on the disk.
fn assert_hash_true(conn: &Connection, config: &Config, place: &Place, path: &str) {
    let stored = shown(conn, config, path).and_then(|r| r.1);
    let real = hash_on_disk(&place.root().join(path));
    assert!(
        stored.as_ref().is_none_or(|h| *h == real),
        "{path}: the index says {}, the file is {}",
        hex_of(&stored.unwrap()),
        hex_of(&real)
    );
}

// ---- A1: the index step stores the journal's hash with whatever size and times are there now ----

/// An upload never has the check step: a file changed by another program after it arrived, while
/// the rest still comes, gets the hash of what was uploaded with the times of what is there.
#[test]
fn a1_a_file_changed_before_its_upload_ends_does_not_keep_the_uploads_hash() {
    let place = Place::new();
    place.put("Photos/old.jpg", &noise(1, 900));
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let (a, b) = (noise(10, 3000), noise(11, 4000));
    let files = json!([
        {"name": hex_of(b"a.jpg"), "size": a.len()},
        {"name": hex_of(b"b.jpg"), "size": b.len()},
    ]);
    let job = planned_and_pressed(
        &server,
        &owner,
        json!({"action": "upload", "to": rel("Photos"), "files": files}),
    );
    assert_eq!(send(&server, &owner, job, 0, &a)["ended"], false);
    change_inside(&place.root().join("Photos/a.jpg"), &noise(12, 3000), false);
    assert_eq!(send(&server, &owner, job, 1, &b)["ended"], true);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_hash_true(&conn, &config, &place, "Photos/a.jpg");
}

/// A copy cut short: the program stops after the second copy is named, another program changes
/// the first copy, the job goes on after the restart and its check fails it; the end of a failed
/// job then edits the index all the same.
#[test]
fn a1_a_copy_changed_before_its_job_failed_does_not_keep_the_sources_hash() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 3000));
    place.put("Photos/Trip 2019/b.jpg", &noise(2, 3000));
    place.put("Photos/Trip 2019/c.jpg", &noise(3, 3000));
    place.put("Keep/notes.txt", b"notes");
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    let mut server = launch(
        &path,
        port,
        &[("TIDYDRIVE_FAILPOINT", "files_named:2".into())],
    );
    wait_up(&server);
    let owner = server.login();
    server.scan(&owner);
    let job = planned_and_pressed(
        &server,
        &owner,
        json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}),
    );
    let _ = server.child.wait();
    let first = ["a", "b", "c"]
        .map(|n| format!("Keep/Trip 2019/{n}.jpg"))
        .into_iter()
        .find(|p| place.root().join(p).exists())
        .expect("a copy was made");
    change_inside(&place.root().join(&first), &noise(12, 3000), false);
    drop(server);
    let server = launch(&path, port, &[]);
    wait_up(&server);
    let owner = server.login();
    let end = server.wait_for(&owner, &format!("/api/files/jobs/{job}"), |j| {
        j["state"] == "failed" || j["state"] == "done" || j["state"] == "stopped"
    });
    assert_eq!(end["state"], "failed", "{end}");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_hash_true(&conn, &config, &place, &first);
}

// ---- A2: a rename takes the new change time without comparing the row first ----

#[test]
fn a2_a_rename_of_a_file_changed_since_the_scan_does_not_keep_its_old_hash() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", &noise(1, 3000));
        p.put("Keep/a.jpg", &noise(1, 3000));
    });
    assert_eq!(w.shown("Old/a.jpg").unwrap().1, Some(hash(&noise(1, 3000))));
    change_inside(&w.at("Old/a.jpg"), &noise(9, 3000), true);
    w.rename("Old/a.jpg", "b.jpg");
    assert_hash_true(&w.conn, &w.config, &w.place, "Old/b.jpg");
}

// ---- A5: a follow that says "I could not" is recorded and logged ----

/// What was written down of actions the index did not follow: (what, path).
fn missed(conn: &Connection) -> Vec<(String, String)> {
    conn.prepare("SELECT what,path FROM index_missed ORDER BY id")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                String::from_utf8_lossy(&r.get::<_, Vec<u8>>(1)?).into_owned(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn scan_owed(conn: &Connection) -> bool {
    tidydrive::db::setting(conn, "rescan_wanted")
        .unwrap()
        .is_some()
}

/// The new name has a gone row, so `reindex::renamed` answers false. It is written down until
/// the whole scan that is owed has finished.
#[test]
fn a5_a_rename_the_index_could_not_follow_is_written_down() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", &noise(1, 3000));
        p.put("Old/b.jpg", &noise(2, 3000));
    });
    // Taken away by hand and no scan since: the index still has a file of that name.
    std::fs::remove_file(w.at("Old/b.jpg")).unwrap();
    w.rename("Old/a.jpg", "b.jpg");
    assert!(w.at("Old/b.jpg").is_file() && !w.at("Old/a.jpg").exists());
    let said = missed(&w.conn);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].1.contains("Old/b.jpg") || said[0].1.contains("Old/a.jpg"),
        "{said:?}"
    );
    assert!(scan_owed(&w.conn));
    w.place.scan(&w.config);
    assert_eq!(missed(&w.conn), []);
    assert!(!scan_owed(&w.conn));
}

/// The index edit fails with an error (a test build's failpoint): the rename is done all the
/// same, and the failure is written down and in the log, without the file's name in the log.
#[test]
fn a5_an_index_edit_that_fails_is_written_down_and_logged() {
    let place = Place::new();
    place.put("Old/secret name.jpg", &noise(1, 3000));
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "index_follow:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ask = json!({"action": "rename", "things": [rel("Old/secret name.jpg")], "name": hex_of(b"b.jpg")});
    let p = server
        .post("/api/files/plan", &owner, &ask.to_string())
        .json();
    // The answer says that it stopped after the rename; the rename stays and can be undone.
    server.post(
        "/api/files/run",
        &owner,
        &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
    );
    assert!(place.root().join("Old/b.jpg").is_file());
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let said = missed(&conn);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(scan_owed(&conn));
    let log = std::fs::read_to_string(&server.log).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains("did not follow"))
        .expect("the log says it");
    assert!(!line.contains("secret name"), "{line}");
}

// ---- B1: "the Archive has it" from a stored hash that is wrong ----

/// The Archive's two files of this content were changed by another program (size and time put
/// back), then renamed in TidyDrive. The old content is nowhere in the Archive, but the drive
/// match says it is: a drive's file of that content is not copied, and is called safe.
#[test]
fn b1_the_drive_match_does_not_trust_a_hash_a_rename_kept() {
    let gone = noise(1, 3000);
    let w = world_with(|p| {
        p.put("Old/a.jpg", &gone);
        p.put("Keep/a.jpg", &gone);
    });
    change_inside(&w.at("Old/a.jpg"), &noise(8, 3000), true);
    change_inside(&w.at("Keep/a.jpg"), &noise(9, 3000), true);
    assert_eq!(w.archive_has(&gone), None, "before the rename it is seen");
    w.rename("Old/a.jpg", "b.jpg");
    assert!(!w.on_disk_anywhere(&gone));
    let at_once = w.archive_has(&gone);
    // Two whole scans later the same.
    w.place.scan(&w.config);
    w.place.scan(&w.config);
    let after_scans = w.archive_has(&gone);
    assert_eq!(
        (at_once, after_scans),
        (None, None),
        "(at once, after two scans)"
    );
}

/// The same through an upload (A1): what was uploaded is not in the Archive any more.
#[test]
fn b1_the_drive_match_does_not_trust_a_hash_an_upload_kept() {
    let place = Place::new();
    place.put("Photos/old.jpg", &noise(1, 900));
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let (a, b) = (noise(10, 3000), noise(11, 4000));
    let files = json!([
        {"name": hex_of(b"a.jpg"), "size": a.len()},
        {"name": hex_of(b"b.jpg"), "size": b.len()},
    ]);
    let job = planned_and_pressed(
        &server,
        &owner,
        json!({"action": "upload", "to": rel("Photos"), "files": files}),
    );
    send(&server, &owner, job, 0, &a);
    change_inside(&place.root().join("Photos/a.jpg"), &noise(12, 3000), false);
    assert_eq!(send(&server, &owner, job, 1, &b)["ended"], true);
    drop(server);
    place.scan(&config);
    let conn = place.scan(&config);
    let root = Folder::open_path(&place.root()).unwrap();
    let said = Archive::new(&conn, Some(&root))
        .unwrap()
        .find(a.len() as i64, &hash(&a), None, &place.gate(&config))
        .unwrap()
        .map(|p| String::from_utf8_lossy(&p).into_owned());
    assert_eq!(said, None, "after two whole scans");
}

// ---- B2: an only copy goes by its path alone ----

/// Between the Plan and its button another file took the path (an older file moved there).
#[test]
fn b2_an_only_copy_run_leaves_a_file_that_is_not_the_plans() {
    let w = world_with(|p| {
        p.put("Work/one.txt", &noise(1, 2000));
        p.put("Other/notes.txt", &noise(2, 5000));
    });
    let (item, _, _) = w.shown("Work/one.txt").unwrap();
    let plan = w
        .engine
        .plan(
            &w.conn,
            &Who::Owner,
            &Ask::OnlyCopy {
                item_kind: "file".into(),
                item,
            },
            30,
        )
        .unwrap();
    std::fs::rename(w.at("Other/notes.txt"), w.at("Work/one.txt")).unwrap();
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(
        (out.moved_items, w.at("Work/one.txt").is_file()),
        (0, true),
        "another file than the Plan's went to the Safe Bin: {out:?}"
    );
}

// ---- B3: a whole-copy folder takes along what the index does not know ----

/// The folder is a whole copy by the index; a file was put in it after the scan. The Plan may
/// name it, or the run may leave it; today it does neither.
#[test]
fn b3_a_whole_copy_folder_names_or_leaves_a_file_the_index_does_not_know() {
    let w = world_with(|p| {
        p.put("Photos/Album/a.jpg", &noise(1, 3000));
        p.put("Photos/Album/b.jpg", &noise(2, 3000));
        p.put("Spare/Album/a.jpg", &noise(1, 3000));
        p.put("Spare/Album/b.jpg", &noise(2, 3000));
        p.put("Spare/notes.txt", b"notes");
    });
    w.conn
        .execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','owner',1)",
            [b"Photos".to_vec()],
        )
        .unwrap();
    w.place.put("Spare/Album/new.jpg", &noise(3, 3000));
    let ask: Ask =
        serde_json::from_value(json!({"kind": "things", "things": [rel("Spare/Album")]})).unwrap();
    let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
    let body = serde_json::to_string(&plan.body).unwrap();
    println!("B3 the Plan: {body}");
    let named = body.contains("new.jpg") || body.contains(&hex_of(b"Spare/Album/new.jpg"));
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    let rows: Vec<(String, i64, i64)> = w
        .conn
        .prepare("SELECT path,only_copy,retention_days FROM bin_items ORDER BY path")
        .unwrap()
        .query_map([], |r| {
            Ok((
                String::from_utf8_lossy(&r.get::<_, Vec<u8>>(0)?).into_owned(),
                r.get(1)?,
                r.get(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    println!("B3 the Safe Bin (path, only copy, days): {rows:?}");
    // What limits the harm today: it is never removed by time.
    for _ in 0..4 {
        w.clock.advance_days(400);
        w.engine.purge_due().unwrap();
    }
    let kept = bin_picture(&w.place)
        .values()
        .any(|e| e.content.as_deref() == Some(blake3::hash(&noise(3, 3000)).to_hex().as_str()));
    println!("B3 the new file is still in the Safe Bin after 1600 days: {kept}");
    assert!(
        kept || w.at("Spare/Album/new.jpg").is_file(),
        "the new file is lost"
    );
    assert!(
        named || w.at("Spare/Album/new.jpg").is_file(),
        "a file the Plan did not name went along: {out:?}"
    );
}

/// The same file, changed inside with its size and modified time put back: only what it holds
/// tells, and the Plan read that.
#[test]
fn b2_an_only_copy_run_leaves_a_file_changed_inside_since_the_plan() {
    let w = world_with(|p| p.put("Work/one.txt", &noise(1, 2000)));
    let (item, _, _) = w.shown("Work/one.txt").unwrap();
    let ask = Ask::OnlyCopy {
        item_kind: "file".into(),
        item,
    };
    let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
    change_inside(&w.at("Work/one.txt"), &noise(5, 2000), true);
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 0, "{out:?}");
    assert_eq!(hash_on_disk(&w.at("Work/one.txt")), hash(&noise(5, 2000)));
    let said = format!("{out:?}");
    assert!(
        said.contains("one.txt") && said.contains("changed since the Plan was made"),
        "{said}"
    );
}

/// A file that is put into the folder between the Plan and its button: the Plan did not name it,
/// so the folder stays, whole, and that is said. The words name the folder; when the new file
/// makes the delete one that asks for the typed MOVE (an only copy of more than one file), the
/// words of that check come first (`delete_fix.rs`, s1).
#[test]
fn b3_a_file_put_in_a_folder_after_the_plan_keeps_the_folder() {
    let w = world_with(|p| {
        p.put("Spare/Album/a.jpg", &noise(1, 3000));
        p.put("Spare/Two/a.jpg", &noise(2, 3000));
        p.put("Spare/Two/b.jpg", &noise(4, 3000));
        p.put("Spare/notes.txt", b"notes");
    });
    for (folder, words) in [
        (
            "Spare/Two",
            "Nothing was moved: Spare > Two stays, as Spare > Two > late.jpg turned up in it",
        ),
        (
            "Spare/Album",
            "Something changed since this was asked. Nothing was changed. Spare > Album stays, as Spare > Album > late.jpg turned up in it",
        ),
    ] {
        let ask: Ask =
            serde_json::from_value(json!({"kind": "things", "things": [rel(folder)]})).unwrap();
        let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
        w.place.put(&format!("{folder}/late.jpg"), &noise(3, 3000));
        let said = w
            .engine
            .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap_err()
            .to_string();
        assert!(said.contains(words), "{said}");
        assert!(w.at(&format!("{folder}/late.jpg")).is_file());
        assert!(w.at(&format!("{folder}/a.jpg")).is_file());
        let binned: i64 = w
            .conn
            .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(binned, 0);
    }
}

/// More unknown files than a Plan can name: no Plan, and the words say to scan first.
#[test]
fn b3_a_folder_with_too_many_unknown_files_gets_no_plan() {
    let w = world_with(|p| {
        p.put("Spare/Album/a.jpg", &noise(1, 3000));
        p.put("Spare/notes.txt", b"notes");
    });
    for n in 0..60 {
        w.place.put(&format!("Spare/Album/new{n}.jpg"), b"new");
    }
    let ask: Ask =
        serde_json::from_value(json!({"kind": "things", "things": [rel("Spare/Album")]})).unwrap();
    let said = match w.engine.plan(&w.conn, &Who::Owner, &ask, 30) {
        Err(e) => e.to_string(),
        Ok(plan) => panic!("a Plan was made: {:?}", plan.body),
    };
    assert!(said.to_lowercase().contains("scan"), "{said}");
    assert!(w.at("Spare/Album/new59.jpg").is_file());
}

// ---- Found by the reviews of the first version ----

fn things(w: &World, path: &str) -> tidydrive::safe::plan::PlanAnswer {
    let ask: Ask =
        serde_json::from_value(json!({"kind": "things", "things": [rel(path)]})).unwrap();
    w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap()
}

/// The pages' own delete: a file that is an only copy, changed inside after the Plan with its
/// size and modified time put back, stays and is named; so does a folder that holds such a file.
#[test]
fn b2_a_delete_from_the_pages_leaves_a_file_changed_inside_since_the_plan() {
    let w = world_with(|p| {
        p.put("Work/one.txt", &noise(1, 2000));
        p.put("Trip/in/two.txt", &noise(2, 2000));
        p.put("Keep/notes.txt", b"notes");
    });
    for (chosen, file, seed) in [
        ("Work/one.txt", "Work/one.txt", 5),
        ("Trip/in", "Trip/in/two.txt", 6),
    ] {
        let plan = things(&w, chosen);
        change_inside(&w.at(file), &noise(seed, 2000), true);
        let out = w
            .engine
            .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button);
        assert_eq!(
            hash_on_disk(&w.at(file)),
            hash(&noise(seed, 2000)),
            "{chosen}"
        );
        let said = match out {
            Ok(out) => {
                assert_eq!(out.moved_items, 0, "{out:?}");
                format!("{out:?}")
            }
            Err(e) => e.to_string(),
        };
        assert!(
            said.contains(chosen.rsplit('/').next().unwrap()) && said.contains("changed"),
            "{said}"
        );
    }
}

/// Every name of one file chosen at once: taking the first name moves the file's change time,
/// which is this run's own doing, so the other names go too.
#[test]
fn b2_a_delete_of_every_name_of_a_file_takes_them_all() {
    let w = world_with(|p| {
        p.put("Work/one.txt", &noise(1, 2000));
        p.link("Work/one.txt", "Work/two.txt");
        p.link("Work/one.txt", "Trip/three.txt");
        p.put("Keep/notes.txt", b"notes");
    });
    let ask: Ask = serde_json::from_value(json!({"kind": "things",
        "things": [rel("Work/one.txt"), rel("Work/two.txt"), rel("Trip")]}))
    .unwrap();
    let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
    let out = w
        .engine
        .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.skipped, Vec::<String>::new(), "{out:?}");
    assert!(!w.at("Trip").exists() && !w.at("Work/two.txt").exists());
}

/// A new file where a binned one was, and a new folder where a binned one was: the index still
/// has the old rows, but these are not the things it knows, so the Plan names them.
#[test]
fn b3_a_new_thing_where_a_binned_one_was_is_named() {
    let w = world_with(|p| {
        p.put("Spare/Album/a.jpg", &noise(1, 3000));
        p.put("Spare/Album/b.jpg", &noise(2, 3000));
        p.put("Spare/Album/Sub/c.jpg", &noise(3, 3000));
        p.put("Keep/notes.txt", b"notes");
    });
    for path in ["Spare/Album/a.jpg", "Spare/Album/Sub"] {
        let plan = things(&w, path);
        w.engine
            .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap();
    }
    assert!(!w.at("Spare/Album/a.jpg").exists() && !w.at("Spare/Album/Sub").exists());
    w.place.put("Spare/Album/a.jpg", &noise(7, 3000));
    w.place.put("Spare/Album/Sub/c.jpg", &noise(8, 3000));
    let notes = things(&w, "Spare/Album").body.notes.join("\n");
    assert!(
        notes.contains("a.jpg") && notes.contains("Sub") && !notes.contains("b.jpg"),
        "{notes}"
    );
}

/// The chosen folder itself came after the last scan: that is said.
#[test]
fn b3_a_chosen_folder_the_index_does_not_know_is_named() {
    let w = world_with(|p| p.put("Keep/notes.txt", b"notes"));
    w.place.put("New/x.jpg", &noise(1, 3000));
    let notes = things(&w, "New").body.notes.join("\n");
    assert!(
        notes.contains("did not see") && notes.contains("New"),
        "{notes}"
    );
}

/// A1 with the modified time put back: only the change time tells.
#[test]
fn a1_an_uploaded_file_changed_with_its_time_put_back_does_not_keep_the_uploads_hash() {
    let place = Place::new();
    place.put("Photos/old.jpg", &noise(1, 900));
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let (a, b) = (noise(10, 3000), noise(11, 4000));
    let files = json!([
        {"name": hex_of(b"a.jpg"), "size": a.len()},
        {"name": hex_of(b"b.jpg"), "size": b.len()},
    ]);
    let job = planned_and_pressed(
        &server,
        &owner,
        json!({"action": "upload", "to": rel("Photos"), "files": files}),
    );
    send(&server, &owner, job, 0, &a);
    change_inside(&place.root().join("Photos/a.jpg"), &noise(12, 3000), true);
    assert_eq!(send(&server, &owner, job, 1, &b)["ended"], true);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_hash_true(&conn, &config, &place, "Photos/a.jpg");
}

/// Another file put at the copy's name between its naming and the look that writes it down.
#[test]
fn a1_a_file_put_in_place_of_a_copy_does_not_get_the_copys_hash() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Keep/notes.txt", b"notes");
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "files_named_look:1500".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ask = json!({"action": "copy", "things": [rel("Photos/a.jpg")], "to": rel("Keep")});
    let job = planned_and_pressed(&server, &owner, ask);
    let made = place.root().join("Keep/a.jpg");
    let end = Instant::now() + Duration::from_secs(20);
    while !made.exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let time = std::fs::metadata(&made).unwrap().modified().unwrap();
    let other = place.dir.path().join("other");
    std::fs::write(&other, noise(9, 3000)).unwrap();
    let f = std::fs::File::options().write(true).open(&other).unwrap();
    f.set_modified(time).unwrap();
    std::fs::rename(&other, &made).unwrap();
    server.wait_for(&owner, &format!("/api/files/jobs/{job}"), |j| {
        ["failed", "done", "stopped"].contains(&j["state"].as_str().unwrap_or(""))
    });
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_hash_true(&conn, &config, &place, "Keep/a.jpg");
}

/// A file late in a list, changed inside while the things before it are moved.
#[test]
fn a2_a_file_changed_while_others_are_moved_does_not_keep_its_old_hash() {
    let place = Place::new();
    for n in ["a", "b"] {
        place.put(&format!("Old/{n}.jpg"), &noise(1, 3000));
    }
    place.put("Keep/notes.txt", b"notes");
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_SLOW", "files_next_thing:1000".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ask = json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/b.jpg")], "to": rel("Keep")});
    std::thread::scope(|s| {
        s.spawn(|| planned_and_pressed(&server, &owner, ask));
        let end = Instant::now() + Duration::from_secs(20);
        while !place.root().join("Keep/a.jpg").exists() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        change_inside(&place.root().join("Old/b.jpg"), &noise(9, 3000), true);
    });
    assert!(place.root().join("Keep/b.jpg").exists());
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    assert_hash_true(&conn, &config, &place, "Keep/b.jpg");
}
