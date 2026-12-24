//! Backlog 18, step 1: what today's whole scans hide. Each test here does one of TidyDrive's own
//! actions and then looks at the index with NO later scan (the B tests say where they scan, to
//! show that a scan does not mend it either). They are written to fail at 3890f0c; the change
//! that ends the whole scan after an own action must make them pass. Made-up names only (file 13).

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
use tidydrive::safe::back::Target;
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
    fn delete(&self, path: &str, days: i64) -> String {
        let ask: Ask =
            serde_json::from_value(json!({"kind": "things", "things": [rel(path)]})).unwrap();
        let plan = self
            .engine
            .plan(&self.conn, &Who::Owner, &ask, days)
            .unwrap();
        let out = self
            .engine
            .run(&self.conn, &Who::Owner, &plan.id, &plan.body.button)
            .unwrap();
        assert!(out.moved_items > 0, "{out:?}");
        out.batch.unwrap()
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

// ---- A3: a purged thing comes back on the pages ----

#[test]
fn a3_a_thing_purged_from_the_safe_bin_stays_off_the_pages() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", &noise(1, 3000));
        p.put("Keep/a.jpg", &noise(1, 3000));
    });
    w.delete("Old/a.jpg", 30);
    assert!(
        w.shown("Old/a.jpg").is_none(),
        "hidden while in the Safe Bin"
    );
    for _ in 0..4 {
        w.clock.advance_days(31);
        w.engine.purge_due().unwrap();
    }
    let state: String = w
        .conn
        .query_row("SELECT state FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "purged");
    assert!(!w.at("Old/a.jpg").exists());
    assert!(
        w.shown("Old/a.jpg").is_none(),
        "the pages show a file that was removed for good"
    );
}

/// A whole folder removed for good: nothing below it is shown, and a finding with one copy left
/// is no finding any more.
#[test]
fn a3_a_purged_folder_leaves_with_all_it_held_and_its_findings_go() {
    let w = world_with(|p| {
        for top in ["Old/Trip", "Keep/Trip"] {
            p.put(&format!("{top}/a.jpg"), &noise(1, 3000));
            p.put(&format!("{top}/Day/b.jpg"), &noise(2, 3000));
        }
        p.put("Old/notes.txt", b"notes");
        p.put("Third/a.jpg", &noise(1, 3000));
    });
    let findings = || -> Vec<(String, i64)> {
        w.conn
            .prepare("SELECT kind,members FROM groups ORDER BY kind,members")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let file = |n: i64| ("file".to_string(), n);
    // Trip, and Day inside it.
    let folder = || ("folder".to_string(), 2);
    assert_eq!(findings(), [file(2), file(3), folder(), folder()]);
    // A chosen folder goes as an only copy: it leaves for good by the owner's hand only.
    let batch = w.delete("Old/Trip", 30);
    let (words, _) = w.engine.delete_words(&batch, 0).unwrap();
    w.engine.delete_now(&Who::Owner, &batch, 0, &words).unwrap();
    assert!(!w.at("Old/Trip").exists());
    let items: Vec<String> = w
        .conn
        .prepare("SELECT kind||' '||state||' '||only_copy||' '||coalesce(held,'') FROM bin_items")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(items, ["folder purged 1 "]);
    for gone in ["Old/Trip/a.jpg", "Old/Trip/Day/b.jpg"] {
        assert!(w.shown(gone).is_none(), "{gone}");
    }
    assert!(w.shown("Old/notes.txt").is_some());
    // a.jpg has two copies left (Keep and Third); b.jpg and the folder have one.
    assert_eq!(findings(), [file(2)]);
}

// ---- A4: Put back and copy back edit nothing; a 'gone' row blocks its name ----

#[test]
fn a4_a_thing_put_back_after_a_scan_is_in_the_index() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", &noise(1, 3000));
        p.put("Keep/a.jpg", &noise(1, 3000));
    });
    let batch = w.delete("Old/a.jpg", 30);
    // Any scan while it is in the Safe Bin marks its row gone.
    w.place.scan(&w.config);
    w.engine
        .put_back(&Who::Owner, Target::Batch(&batch))
        .unwrap();
    assert!(w.at("Old/a.jpg").is_file());
    assert!(
        w.shown("Old/a.jpg").is_some(),
        "put back, and not in the index"
    );
}

#[test]
fn a4_a_file_copied_back_from_a_restore_point_is_in_the_index() {
    let w = world_with(|p| {
        p.put("Keep/a.jpg", &noise(1, 3000));
    });
    let name = "tidydrive-20261201-000000";
    let snap = w.place.root().join(format!(".zfs/snapshot/{name}/Keep"));
    std::fs::create_dir_all(&snap).unwrap();
    std::fs::write(snap.join("notes.txt"), b"the old notes").unwrap();
    w.engine
        .copy_back(&w.conn, &Who::Owner, name, b"Keep/notes.txt")
        .unwrap();
    assert!(w.at("Keep/notes.txt").is_file());
    assert!(
        w.shown("Keep/notes.txt").is_some(),
        "copied back, and not in the index"
    );
}

/// A whole folder put back after a scan: every file below it is shown again.
#[test]
fn a4_a_folder_put_back_after_a_scan_is_in_the_index_with_all_it_holds() {
    let w = world_with(|p| {
        for top in ["Old/Trip", "Keep/Trip"] {
            p.put(&format!("{top}/a.jpg"), &noise(1, 3000));
            p.put(&format!("{top}/Day/b.jpg"), &noise(2, 3000));
        }
    });
    let batch = w.delete("Old/Trip", 30);
    w.place.scan(&w.config);
    assert!(w.shown("Old/Trip/a.jpg").is_none());
    w.engine
        .put_back(&Who::Owner, Target::Batch(&batch))
        .unwrap();
    for back in ["Old/Trip/a.jpg", "Old/Trip/Day/b.jpg"] {
        assert!(w.at(back).is_file());
        assert!(w.shown(back).is_some(), "{back}");
    }
    w.place.scan(&w.config);
    assert_eq!(
        hash(&noise(2, 3000)),
        w.shown("Old/Trip/Day/b.jpg").unwrap().1.unwrap()
    );
}

/// A folder renamed to a name that a folder now gone had, and back: each time only the folder
/// that is there is shown, and its files keep what is known of them.
#[test]
fn a5_a_folder_takes_the_name_of_one_that_is_gone_and_goes_back() {
    let w = world_with(|p| {
        p.put("Work/Trip/a.jpg", &noise(1, 3000));
        p.put("Work/Old/b.jpg", &noise(2, 3000));
        p.put("Keep/a.jpg", &noise(1, 3000));
    });
    std::fs::remove_dir_all(w.at("Work/Old")).unwrap();
    w.place.scan(&w.config);
    for (from, name, to) in [
        ("Work/Trip", "Old", "Work/Old"),
        ("Work/Old", "Trip", "Work/Trip"),
    ] {
        w.rename(from, name);
        assert!(w.shown(&format!("{from}/a.jpg")).is_none(), "{from}");
        let (_, full, _) = w.shown(&format!("{to}/a.jpg")).unwrap();
        assert_eq!(full.unwrap(), hash(&noise(1, 3000)));
        assert!(w.shown(&format!("{to}/b.jpg")).is_none());
    }
}

/// A file another program removed, seen gone by a scan; then TidyDrive copies one to that name.
#[test]
fn a4_a_gone_row_does_not_block_a_new_file_of_that_name() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", &noise(1, 3000));
        p.put("Keep/a.jpg", &noise(2, 3000));
    });
    std::fs::remove_file(w.at("Keep/a.jpg")).unwrap();
    w.place.scan(&w.config);
    w.act(json!({"action": "copy", "things": [rel("Old/a.jpg")], "to": rel("Keep")}));
    assert!(w.at("Keep/a.jpg").is_file());
    assert!(
        w.shown("Keep/a.jpg").is_some(),
        "copied, and not in the index"
    );
}

// ---- A5: a follow that says "I could not" is not heard ----

/// The new name has a gone row, so `reindex::renamed` answers false; the rename says it is done
/// and the index keeps the old name, which is not on the disk.
#[test]
fn a5_a_rename_the_index_could_not_follow_does_not_leave_the_old_name() {
    let w = world_with(|p| {
        p.put("Old/a.jpg", &noise(1, 3000));
        p.put("Old/b.jpg", &noise(2, 3000));
    });
    std::fs::remove_file(w.at("Old/b.jpg")).unwrap();
    w.place.scan(&w.config);
    w.rename("Old/a.jpg", "b.jpg");
    assert!(w.at("Old/b.jpg").is_file() && !w.at("Old/a.jpg").exists());
    assert_eq!(
        (
            w.shown("Old/a.jpg").is_some(),
            w.shown("Old/b.jpg").is_some()
        ),
        (false, true),
        "(the old name shown, the new name shown)"
    );
}

/// The same for a new folder whose name an older scan knew.
#[test]
fn a5_a_new_folder_the_index_could_not_follow_is_in_the_index() {
    let w = world_with(|p| {
        p.put("Work/Album/a.jpg", &noise(1, 3000));
        p.put("Work/notes.txt", b"notes");
    });
    std::fs::remove_dir_all(w.at("Work/Album")).unwrap();
    w.place.scan(&w.config);
    w.act(json!({"action": "new_folder", "to": rel("Work"), "name": hex_of(b"Album")}));
    assert!(w.at("Work/Album").is_dir());
    let root = tidydrive::scan::root_id(&w.conn, &w.config).unwrap();
    let there: bool = match tidydrive::db::dir_at(&w.conn, root, b"Work/Album").unwrap() {
        None => false,
        Some(id) => w
            .conn
            .query_row(
                "SELECT generation>=(SELECT max(generation) FROM runs WHERE state='done') FROM dirs WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap(),
    };
    assert!(there, "made, and not in the index");
}

// ---- A6: the parent folder's time, and the quick hash of a copy ----

#[test]
fn a6_a_follow_gives_the_parent_folder_its_new_time() {
    let w = world_with(|p| p.put("Old/a.jpg", &noise(1, 3000)));
    w.rename("Old/a.jpg", "b.jpg");
    let root = tidydrive::scan::root_id(&w.conn, &w.config).unwrap();
    let dir = tidydrive::db::dir_at(&w.conn, root, b"Old")
        .unwrap()
        .unwrap();
    let stored: i64 = w
        .conn
        .query_row("SELECT mtime_ns FROM dirs WHERE id=?1", [dir], |r| r.get(0))
        .unwrap();
    let m = std::fs::metadata(w.at("Old")).unwrap();
    assert_eq!(stored, m.mtime() * 1_000_000_000 + m.mtime_nsec());
}

const BIG: usize = 400 * 1024;

#[test]
fn a6_a_copy_of_a_big_file_has_its_quick_hash() {
    let w = world_with(|p| {
        p.put("Old/a.mov", &noise(1, BIG));
        p.put("Keep/notes.txt", b"notes");
    });
    w.act(json!({"action": "copy", "things": [rel("Old/a.mov")], "to": rel("Keep")}));
    let (_, full, quick) = w.shown("Keep/a.mov").unwrap();
    assert!(full.is_some());
    assert!(quick.is_some(), "no quick hash");
}

/// What the missing quick hash costs: ten big files of one size, all different, told apart by
/// their quick hashes; after one of them is copied the next scan reads all of them in full.
#[test]
fn a6_a_copy_does_not_make_the_next_scan_read_every_file_of_its_size() {
    let w = world_with(|p| {
        for i in 0..10 {
            p.put(&format!("Old/{i}.mov"), &noise(i, BIG));
        }
        p.put("Keep/notes.txt", b"notes");
    });
    w.act(json!({"action": "copy", "things": [rel("Old/0.mov")], "to": rel("Keep")}));
    let conn = w.place.scan(&w.config);
    let read: i64 = conn
        .query_row(
            "SELECT bytes_read FROM runs WHERE state='done' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // The copied file itself may be read (its source had no full hash); the nine others not.
    assert!(
        read <= 2 * BIG as i64,
        "the scan read {read} bytes, {} files of this size",
        read / BIG as i64
    );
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
