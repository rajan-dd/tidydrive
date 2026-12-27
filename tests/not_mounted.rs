//! The Archive's disk is not mounted, but the folder it is mounted on is there and empty: nothing
//! is written there, nothing is said to be in the Archive, no job goes on, and nothing in the
//! index reads "gone". A renamed folder plays the disk that is away.
mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use drive_kit::*;
use running::*;
use rusqlite::Connection;
use safe_kit::*;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::safe::{Engine, Refusal};

const KEY: &str = "7e57d71e_fde44e5888ba";
/// It names nothing: family members read it too.
const NOT_MOUNTED: &str = "The Archive does not look mounted. Check its disk, then try again.";

fn away(place: &Place) {
    std::fs::rename(place.root(), place.dir.path().join("the-disk")).unwrap();
    std::fs::create_dir(place.root()).unwrap();
}

fn back(place: &Place) {
    std::fs::rename(place.root(), place.dir.path().join("below-the-mount")).unwrap();
    std::fs::rename(place.dir.path().join("the-disk"), place.root()).unwrap();
}

fn is_empty(place: &Place) {
    let there: Vec<_> = std::fs::read_dir(place.root())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(there.is_empty(), "written below the mount: {there:?}");
}

// ---- The rule ----

fn planted() -> (Place, Config, Connection) {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Kids/Asha/b.jpg", &noise(2, 3000));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    (place, config, conn)
}

fn refused(engine: &Engine) -> bool {
    match engine.root() {
        Ok(_) => false,
        Err(e) => {
            assert_eq!(e.downcast_ref::<Refusal>().unwrap().text, NOT_MOUNTED);
            true
        }
    }
}

#[test]
fn an_empty_folder_in_place_of_the_archive_is_refused_and_a_purge_does_nothing() {
    let (place, config, _conn) = planted();
    let (known, _) = engine(&config);
    assert!(!refused(&known));
    away(&place);
    // Also for a program that saw it before, and with something in the folder.
    assert!(refused(&known));
    std::fs::create_dir(place.root().join("Drives")).unwrap();
    std::fs::write(place.root().join("Drives/x.jpg"), b"x").unwrap();
    let (new, _) = engine(&config);
    assert!(refused(&new) && refused(&known));
    assert!(new.purge_due().is_err());
    assert!(!place.root().join(".tidydrive-safebin").exists());
    back(&place);
    assert!(!refused(&new) && !refused(&known));
}

#[test]
fn a_new_index_a_rename_and_an_emptied_archive_pass() {
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    assert!(!refused(&engine(&config).0), "nothing is known yet");
    let conn = place.scan(&config);
    assert!(!refused(&engine(&config).0), "an empty Archive was scanned");
    drop(conn);
    // The only top folder is renamed, then deleted, over the network; nobody looked since.
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.scan(&config);
    std::fs::rename(place.root().join("Photos"), place.root().join("Trip 2019")).unwrap();
    assert!(!refused(&engine(&config).0), "its only folder was renamed");
    std::fs::remove_dir_all(place.root().join("Trip 2019")).unwrap();
    assert!(!refused(&engine(&config).0), "its only folder was deleted");
}

/// Another device number says nothing: it is the names that count.
#[test]
fn a_new_device_number_alone_is_no_reason() {
    let (_place, config, conn) = planted();
    conn.execute_batch(
        "UPDATE settings SET value='1 1' WHERE key='archive_seen'; UPDATE runs SET root_dev=1;",
    )
    .unwrap();
    assert!(!refused(&engine(&config).0));
}

/// The files that read "gone" after a whole scan of what stands at the Archive's path now.
fn gone_after_a_scan(place: &Place, config: &Config, conn: &Connection) -> i64 {
    let run = tidydrive::scan::begin(conn, config).unwrap();
    let own = tidydrive::db::open(&config.db_path()).unwrap();
    let _ = tidydrive::scan::run(own, config, &place.gate(config), run);
    let gone = "SELECT count(*) FROM files WHERE status='gone'";
    conn.query_row(gone, [], |r| r.get(0)).unwrap()
}

fn nothing_noted(conn: &Connection) {
    let sql = "DELETE FROM settings WHERE key='archive_seen'";
    conn.execute_batch(sql).unwrap();
}

/// An older program ran while the disk was away and left something with a known name in the empty
/// folder. The disk is away again; also at the first start after the update, with nothing noted.
#[test]
fn a_few_known_names_left_below_the_mount_are_not_the_archive() {
    let six = [
        "Photos/a.jpg",
        "Kids/a.jpg",
        "Shared/a.jpg",
        "Documents/a.jpg",
        "Drives/Cam/a.jpg",
        "Work/a.jpg",
        ".DS_Store",
    ];
    // One or two top folders: those inside them are asked too.
    let two = ["Photos/2019/a.jpg", "Photos/2020/a.jpg", "Drives/Cam/a.jpg"];
    let one = [
        "Shared/Photos/a.jpg",
        "Shared/Kids/a.jpg",
        "Shared/Drives/Cam/a.jpg",
    ];
    let flat = ["Photos/a.jpg", "Photos/b.jpg", "Photos/c.jpg"];
    let cases: [(&[&str], &str); 6] = [
        (&six, "Drives/Cam/left.jpg"),
        (&six, ".DS_Store"),
        (&two, "Drives/Test Drive/left.jpg"),
        (&two, "Drives/Cam/left.jpg"),
        (&one, "Shared/Drives/Cam/left.jpg"),
        (&flat, "Photos/left.jpg"),
    ];
    for (n, (files, left)) in cases.into_iter().enumerate() {
        for noted in [true, false] {
            let place = Place::new();
            for (i, path) in files.iter().enumerate() {
                place.put(path, &noise(i as u64 + 1, 3000));
            }
            let config = place.config(&safety_extra(""));
            let conn = place.scan(&config);
            if !noted {
                nothing_noted(&conn);
            }
            away(&place);
            place.put(left, b"left");
            assert!(
                refused(&engine(&config).0),
                "case {n}, noted {noted}: {left}"
            );
            assert_eq!(
                gone_after_a_scan(&place, &config, &conn),
                0,
                "case {n}: {left}"
            );
            back(&place);
            assert!(!refused(&engine(&config).0), "case {n}: the disk is back");
        }
    }
}

/// What passes with no note of it (the first start after the update), or on a new file system:
/// at least half of the names are there.
#[test]
fn the_archive_passes_by_its_names() {
    let (place, config, conn) = planted();
    place.put("Shared/c.jpg", &noise(3, 3000));
    place.put("Work/d.jpg", &noise(4, 3000));
    place.scan(&config);
    std::fs::rename(place.root().join("Work"), place.root().join("Old")).unwrap();
    std::fs::rename(place.root().join("Kids"), place.root().join("Other")).unwrap();
    nothing_noted(&conn);
    assert!(!refused(&engine(&config).0), "two of four were renamed");
    // An older program scanned the empty folder with "Drives" in it: all else is gone.
    conn.execute_batch(
        "UPDATE dirs SET generation=0 WHERE depth>0; UPDATE files SET status='gone', generation=0;
         INSERT INTO dirs(root_id,parent_id,depth,name,generation)
           SELECT root_id,id,1,CAST('Drives' AS BLOB),generation FROM dirs WHERE parent_id=0;",
    )
    .unwrap();
    std::fs::rename(place.root().join("Old"), place.root().join("Work")).unwrap();
    nothing_noted(&conn);
    assert!(!refused(&engine(&config).0), "gone in the index, but there");
}

/// ZFS gives a new device number at each restart, the inode stays: then one name is enough.
#[test]
fn the_same_inode_and_one_known_name_pass() {
    let (place, config, conn) = planted();
    for name in ["Shared", "Work", "Old"] {
        place.put(&format!("{name}/x.jpg"), &noise(name.len() as u64, 3000));
    }
    place.scan(&config);
    for name in ["Shared", "Work", "Old", "Kids"] {
        let to = place.root().join(format!("{name} 2"));
        std::fs::rename(place.root().join(name), to).unwrap();
    }
    restarted(&conn);
    assert!(!refused(&engine(&config).0));
}

/// The only top folder was renamed over the network and the host started again before a scan: no
/// name is left, but the inode and the Safe Bin are.
#[test]
fn a_renamed_only_folder_passes_after_a_restart_by_the_safe_bin() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    std::fs::rename(place.root().join("Photos"), place.root().join("Trip 2019")).unwrap();
    restarted(&conn);
    assert!(
        refused(&engine(&config).0),
        "without a Safe Bin nothing speaks for it"
    );
    std::fs::create_dir(place.root().join(".tidydrive-safebin")).unwrap();
    assert!(!refused(&engine(&config).0));
    // A Safe Bin that an older program made below the mount says nothing: another inode.
    away(&place);
    std::fs::create_dir(place.root().join(".tidydrive-safebin")).unwrap();
    assert!(refused(&engine(&config).0));
}

/// The host started again: the inode of the root folder is as noted, the device number is not.
fn restarted(conn: &Connection) {
    let sql =
        "UPDATE settings SET value='1'||substr(value,instr(value,' ')) WHERE key='archive_seen'";
    assert_eq!(conn.execute(sql, []).unwrap(), 1);
}

fn say(file: &std::path::Path, args: &[&str]) -> (Option<i32>, String) {
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_tidydrive"))
        .arg("this-is-the-archive")
        .args(args)
        .arg("--config")
        .arg(file)
        .output()
        .unwrap();
    let words = [o.stdout, o.stderr].concat();
    (o.status.code(), String::from_utf8(words).unwrap())
}

/// The way on for an owner who put another disk in place: the command the scan names. The
/// program that runs goes on without a new start.
#[test]
fn a_replaced_archive_is_taken_after_the_owners_command() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Kids/Asha/b.jpg", &noise(2, 3000));
    let (file, config) = config_file(&place, "data", free_port(), "", &safety_extra(""));
    let conn = place.scan(&config);
    away(&place);
    let (engine, _) = engine(&config);
    assert!(refused(&engine));
    let (code, words) = say(&file, &["yes"]);
    assert_eq!(code, Some(3), "an empty folder is never taken: {words}");
    assert!(refused(&engine));

    place.put("New/c.jpg", &noise(3, 3000));
    let run = tidydrive::scan::begin(&conn, &config).unwrap();
    let open = || tidydrive::db::open(&config.db_path()).unwrap();
    let e = tidydrive::scan::run(open(), &config, &place.gate(&config), run).unwrap_err();
    assert!(
        e.to_string().contains("tidydrive this-is-the-archive"),
        "{e}"
    );
    // It only looks until it is told "yes".
    let (code, words) = say(&file, &[]);
    assert_eq!(code, Some(0), "{words}");
    assert!(words.contains("holds 1 thing:\n  New\n"), "{words}");
    assert!(refused(&engine));
    let (code, words) = say(&file, &["yes"]);
    assert_eq!(code, Some(0), "{words}");
    assert!(!refused(&engine));
    let conn = place.scan(&config);
    let ok = "SELECT count(*) FROM files WHERE status='ok'";
    let ok: i64 = conn.query_row(ok, [], |r| r.get(0)).unwrap();
    assert_eq!(ok, 1, "the index follows the new Archive");
}

#[test]
fn a_scan_with_a_stray_file_below_the_mount_marks_nothing_gone() {
    let (place, config, conn) = planted();
    away(&place);
    std::fs::write(place.root().join("stray.jpg"), b"stray").unwrap();
    let run = tidydrive::scan::begin(&conn, &config).unwrap();
    let gate = place.gate(&config);
    let open = || tidydrive::db::open(&config.db_path()).unwrap();
    let e = tidydrive::scan::run(open(), &config, &gate, run).unwrap_err();
    assert!(e.to_string().contains("does not look mounted"), "{e}");
    let gone = "SELECT count(*) FROM files WHERE status='gone'";
    let gone: i64 = conn.query_row(gone, [], |r| r.get(0)).unwrap();
    assert_eq!(gone, 0);
    back(&place);
    place.scan(&config);
}

// ---- The running program ----

struct Bench {
    place: Place,
    drive: PathBuf,
    _helper: FakeDrives,
    server: Server,
    owner: String,
    path: PathBuf,
    port: u16,
    env: Vec<(&'static str, String)>,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn bench(first: &[(&'static str, String)], on_drive: &[(&str, &[u8])]) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    place.put("Trip 2019/k.txt", b"k");
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    for (path, bytes) in on_drive {
        put_on(&drive, path, bytes);
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", "exfat")]);
    let port = free_port();
    let extra = format!(
        "{}[drives]\nsocket='{}'\nroot='{}'\n",
        safety_extra(""),
        socket.display(),
        drives.display()
    );
    let (path, _config) = config_file(&place, "data", port, "", &extra);
    let env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    let mut with = env.clone();
    with.extend(first.iter().cloned());
    let server = launch(&path, port, &with);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        _helper: helper,
        server,
        owner,
        path,
        port,
        env,
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn in_archive(rel: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(rel.as_bytes())})
}

impl Bench {
    fn stop(&mut self) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
    }
    fn start(&mut self) {
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }
    fn plan(&self, req: &Value) -> Reply {
        self.server
            .post("/api/files/plan", &self.owner, &req.to_string())
    }
    /// The words of the "no" to `req`, wherever they come.
    fn no(&self, req: Value) -> String {
        let r = self.plan(&req);
        match r.code {
            200 => r.json()["problem"].as_str().unwrap_or("").to_string(),
            _ => text(&r),
        }
    }
    fn job(&self, id: i64) -> Value {
        self.server
            .get(&format!("/api/files/jobs/{id}"), &self.owner)
            .json()
    }
}

#[test]
fn a_copy_cut_by_the_stop_does_not_go_on_into_the_empty_folder() {
    let mut b = bench(
        &[("TIDYDRIVE_SLOW", "drive_copy_begins:4000".into())],
        &[("Cam/new.jpg", b"new")],
    );
    let part = json!({"part": KEY}).to_string();
    let plan = b.server.post("/api/drives/plan", &b.owner, &part).json();
    let id = plan["id"].as_i64().unwrap();
    let go = json!({"id": id}).to_string();
    let go = b.server.post("/api/drives/copy", &b.owner, &go);
    assert_eq!(go.code, 200, "{}", text(&go));
    std::thread::sleep(Duration::from_millis(700));
    b.stop();
    away(&b.place);
    b.start();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_ne!(job["state"], "done");
    let words = job["message"].as_str().unwrap();
    assert!(words.contains("does not look mounted"), "{words}");
    is_empty(&b.place);
    // Nor does a new one begin.
    let r = b.server.post("/api/drives/plan", &b.owner, &part);
    assert!(text(&r).contains("does not look mounted"), "{}", text(&r));
    is_empty(&b.place);
}

#[test]
fn moves_uploads_and_new_folders_are_refused_and_name_nothing() {
    let mut b = bench(&[], &[("Cam/x.jpg", b"x")]);
    b.stop();
    away(&b.place);
    b.start();
    let asks = [
        json!({"action": "move", "things": [on_drive("Cam/x.jpg")], "to": in_archive("")}),
        json!({"action": "upload", "to": in_archive(""), "files": [{"name": hex_of(b"up.jpg"), "size": 3}]}),
        json!({"action": "new_folder", "to": in_archive(""), "name": hex_of(b"New")}),
        json!({"action": "new_file", "to": in_archive(""), "name": hex_of(b"new.txt")}),
    ];
    for ask in asks {
        let mut said = b.no(ask.clone());
        if said.is_empty() {
            // The Plan looks at the drive only: then the run says no.
            let plan = b.plan(&ask).json();
            let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
            let r = b.server.post("/api/files/run", &b.owner, &run.to_string());
            said = text(&r);
        }
        assert!(said.contains(NOT_MOUNTED), "{ask}: {said}");
        for name in ["Photos", "Trip", "Kids"] {
            assert!(!said.contains(name), "{said}");
        }
        is_empty(&b.place);
    }
    assert!(b.drive.join("Cam/x.jpg").exists());
}

/// A file job that was cut half way waits, is not touched, and goes on by itself when the disk
/// is there, with no new start of the program.
#[test]
fn a_file_job_waits_for_the_archive_and_goes_on_by_itself() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_named:1".into())], &[]);
    let ask = json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": in_archive("Trip 2019")});
    let plan = b.plan(&ask).json();
    let id = plan["id"].as_i64().unwrap();
    let run = json!({"id": id, "confirm": plan["button"]}).to_string();
    b.server.post("/api/files/run", &b.owner, &run);
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    away(&b.place);
    b.start();
    std::thread::sleep(Duration::from_secs(7));
    let job = b.job(id);
    assert!(
        ["running", "waiting"].contains(&job["state"].as_str().unwrap()),
        "{job}"
    );
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("does not look mounted"),
        "{job}"
    );
    is_empty(&b.place);
    back(&b.place);
    let end = Instant::now() + Duration::from_secs(30);
    let job = loop {
        let job = b.job(id);
        if ["done", "failed", "stopped"].contains(&job["state"].as_str().unwrap()) {
            break job;
        }
        assert!(Instant::now() < end, "it never went on: {job}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["doneFiles"], 1, "{job}");
    assert_eq!(
        std::fs::read(b.place.root().join("Trip 2019/a.jpg")).unwrap(),
        noise(1, 1000)
    );
    // And the rest works again.
    assert_eq!(
        b.no(json!({"action": "new_folder", "to": in_archive(""), "name": hex_of(b"New")})),
        ""
    );
}

/// The disk is back, but what a stop left half done cannot be finished for another reason: the
/// person is not sent to the disk, and the log has the reason once, not at every try.
#[test]
fn a_late_start_that_fails_says_so_and_logs_the_reason_once() {
    let mut b = bench(&[], &[]);
    b.stop();
    away(&b.place);
    b.env
        .push(("TIDYDRIVE_FAILSTEP", "late_start:1,late_start:2".into()));
    b.start();
    let new_folder = json!({"action": "new_folder", "to": in_archive(""), "name": hex_of(b"New")});
    assert!(b.no(new_folder.clone()).contains("does not look mounted"));
    back(&b.place);
    let words = |b: &Bench, part: &str, most: u64| {
        let end = Instant::now() + Duration::from_secs(most);
        loop {
            let said = b.no(new_folder.clone());
            if said.contains(part) && (!part.is_empty() || said.is_empty()) {
                return;
            }
            assert!(Instant::now() < end, "want {part:?}, got {said:?}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    words(&b, "could not finish what a stop left half done", 15);
    // It is tried again by itself, and then all works.
    words(&b, "", 45);
    let log = std::fs::read_to_string(&b.server.log).unwrap();
    let times = |part: &str| log.matches(part).count();
    assert_eq!(times("a file could not be read"), 1, "{log}");
    // (Printed once at the start too.)
    let logged = |l: &&str| l.starts_with('{') && l.contains("too little of what the index knows");
    assert_eq!(log.lines().filter(logged).count(), 1, "{log}");
}

/// More than 1000 files that are gone come first by name.
#[test]
fn many_gone_files_and_a_left_over_folder() {
    many_gone("Photos/", Some("Photos/left.jpg"));
}

#[test]
fn many_gone_files_at_the_top_and_an_empty_folder() {
    many_gone("", None);
}

fn many_gone(dir: &str, left: Option<&str>) {
    let place = Place::new();
    for n in 0..1100u64 {
        place.put(&format!("{dir}2019-{n:04}.jpg"), format!("{n}").as_bytes());
    }
    for n in 0..5u64 {
        place.put(&format!("{dir}2024-{n}.jpg"), &noise(n, 3000));
    }
    let config = place.config(&safety_extra(""));
    drop(place.scan(&config));
    for n in 0..1100u64 {
        std::fs::remove_file(place.root().join(format!("{dir}2019-{n:04}.jpg"))).unwrap();
    }
    let conn = place.scan(&config);
    let live: i64 = conn
        .query_row("SELECT count(*) FROM files WHERE status<>'gone'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(live, 5);
    away(&place);
    if let Some(left) = left {
        place.put(left, b"left");
    }
    let open = !refused(&engine(&config).0);
    assert!(
        !open,
        "in {dir:?}, left over {left:?}: the bare folder is taken for the Archive"
    );
}

/// The disk is away while the record of an old copy is looked at.
#[test]
fn the_record_of_an_old_copy_stays_while_the_archive_is_away() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Drives/Cam/b.jpg", &noise(2, 3000));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    record(&conn);
    let kept = || -> i64 {
        conn.query_row("SELECT count(*) FROM drive_copies", [], |r| r.get(0))
            .unwrap()
    };
    tidydrive::drives::forget_now(&conn, &config).unwrap();
    assert_eq!(kept(), 1, "control: kept while the Archive is there");
    away(&place);
    assert!(refused(&engine(&config).0));
    tidydrive::drives::forget_now(&conn, &config).unwrap();
    assert_eq!(kept(), 1, "forgotten while the Archive is away");
}

/// A copy that ended long ago, with one file left out as the Archive had it.
fn record(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO drive_scans(id,drive,part,label,path,who,state,created,finished) VALUES(5,'k','k','Cam','/x','Sam','done',1,1);
         INSERT INTO drive_files(scan,n,rel,size,mtime_ns,hash,archive,state) VALUES(5,1,CAST('a.jpg' AS BLOB),3000,1,x'01',CAST('Photos/a.jpg' AS BLOB),'have');
         INSERT INTO drive_copies(scan,drive,part,label,path,who,state,target,created,finished,files,bytes,copied,own_scan)
           VALUES(5,'k','k','Cam','/x','Sam','done',CAST('Drives/Cam' AS BLOB),1,1,1,3000,1,5);",
    )
    .unwrap();
}

/// The words of a job that waited, after a new start with the disk there.
#[test]
fn a_new_start_with_the_disk_there_takes_the_words_off() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    conn.execute("INSERT INTO file_jobs(action,who,state,body,created,expires) VALUES('copy','{}','waiting','{}',1,1)", []).unwrap();
    away(&place);
    assert!(!engine(&config).0.begins().unwrap());
    let words = || -> String {
        conn.query_row("SELECT message FROM file_jobs", [], |r| r.get(0))
            .unwrap()
    };
    assert!(words().contains("does not look mounted"));
    back(&place);
    assert!(engine(&config).0.begins().unwrap());
    assert_eq!(words(), "", "the disk is there");
}

/// A file job that was cut half way waits, is not touched, and goes on by itself when the disk
/// is there, with no new start of the program.
#[test]
fn a_cut_job_goes_on_also_when_its_words_could_not_be_taken_off() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_named:1".into())], &[]);
    let ask = json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": in_archive("Trip 2019")});
    let plan = b.plan(&ask).json();
    let id = plan["id"].as_i64().unwrap();
    let run = json!({"id": id, "confirm": plan["button"]}).to_string();
    b.server.post("/api/files/run", &b.owner, &run);
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    away(&b.place);
    b.start();
    std::thread::sleep(Duration::from_secs(7));
    let job = b.job(id);
    assert!(
        ["running", "waiting"].contains(&job["state"].as_str().unwrap()),
        "{job}"
    );
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("does not look mounted"),
        "{job}"
    );
    is_empty(&b.place);
    // One write fails, right after the late start was done.
    let conn = Connection::open(b.place.dir.path().join("data/tidydrive.db")).unwrap();
    conn.busy_timeout(Duration::from_secs(20)).unwrap();
    conn.execute_batch("CREATE TRIGGER no_space BEFORE UPDATE OF message ON file_jobs WHEN new.message='' AND old.message<>'' BEGIN SELECT RAISE(ABORT,'no space'); END;").unwrap();
    back(&b.place);
    let new = json!({"action": "new_folder", "to": in_archive(""), "name": hex_of(b"New")});
    let end = Instant::now() + Duration::from_secs(40);
    while !b.no(new.clone()).is_empty() {
        assert!(Instant::now() < end, "never open");
        std::thread::sleep(Duration::from_millis(100));
    }
    conn.execute_batch("DROP TRIGGER no_space").unwrap();
    println!(
        "open again; log: {}",
        std::fs::read_to_string(&b.server.log).unwrap()
    );
    let end = Instant::now() + Duration::from_secs(30);
    let job = loop {
        let job = b.job(id);
        if ["done", "failed", "stopped"].contains(&job["state"].as_str().unwrap()) {
            break job;
        }
        assert!(Instant::now() < end, "it never went on: {job}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["doneFiles"], 1, "{job}");
    assert_eq!(
        std::fs::read(b.place.root().join("Trip 2019/a.jpg")).unwrap(),
        noise(1, 1000)
    );
    // And the rest works again.
    assert_eq!(
        b.no(json!({"action": "new_folder", "to": in_archive(""), "name": hex_of(b"New")})),
        ""
    );
}
