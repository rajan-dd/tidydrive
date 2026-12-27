//! "The Archive has it" is said, and Copy to Archive leaves a file out, only after the Archive's
//! file and the drive's file were read (rulings CK B1 and CL). Every route is tried with a stored
//! fingerprint that is wrong (put into the index by the test, as an earlier version could leave
//! it). Made-up names only (file 13).

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;

use common::*;
use drive_kit::*;
use running::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::drive_match::Archive;
use tidydrive::safe::disk::Folder;

const KEY: &str = "7e57d71e7e57d71e_fde44e5888ba";
/// A file changed less than two seconds before its read gets no mark.
const SETTLE: Duration = Duration::from_millis(2_100);

fn hash(content: &[u8]) -> Vec<u8> {
    blake3::hash(content).as_bytes().to_vec()
}

/// Other bytes of the same size in the same file, the modified time put back.
fn change_inside(path: &Path, content: &[u8]) {
    let was = std::fs::metadata(path).unwrap();
    assert_eq!(was.len(), content.len() as u64);
    std::thread::sleep(Duration::from_millis(20));
    let mut f = std::fs::File::options().write(true).open(path).unwrap();
    f.write_all(content).unwrap();
    f.set_modified(was.modified().unwrap()).unwrap();
}

/// The stored fingerprint of `name` made that of `content`, which the file does not hold.
fn poison(conn: &Connection, name: &str, content: &[u8]) {
    let n = conn
        .execute(
            "UPDATE files SET full_hash=?2, partial_hash=NULL, hashed_at=1 WHERE name=?1",
            params![name.as_bytes(), hash(content)],
        )
        .unwrap();
    assert_eq!(n, 1);
}

fn stored(conn: &Connection, name: &str) -> Option<Vec<u8>> {
    conn.query_row(
        "SELECT full_hash FROM files WHERE name=?1",
        [name.as_bytes()],
        |r| r.get(0),
    )
    .unwrap()
}

fn marks(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM proved", [], |r| r.get(0))
        .unwrap()
}

// ---- The match itself ----

struct Bare {
    place: Place,
    config: Config,
    conn: Connection,
}

fn bare(files: &[(&str, Vec<u8>)]) -> Bare {
    let place = Place::new();
    for (rel, content) in files {
        place.put(rel, content);
    }
    let config = place.config("");
    let conn = place.scan(&config);
    conn.execute("DELETE FROM proved", []).ok();
    Bare {
        place,
        config,
        conn,
    }
}

impl Bare {
    /// Where the match says the Archive has `content`, and how many bytes it read for it.
    fn has(&self, content: &[u8]) -> (Option<String>, u64) {
        let root = Folder::open_path(&self.place.root()).unwrap();
        let gate = self.place.gate(&self.config);
        let at = Archive::new(&self.conn, Some(&root))
            .unwrap()
            .find(content.len() as i64, &hash(content), None, &gate)
            .unwrap()
            .map(|p| String::from_utf8_lossy(&p).into_owned());
        (at, gate.bytes_read.load(Ordering::Relaxed))
    }
}

#[test]
fn a_wrong_stored_fingerprint_is_not_believed_and_is_put_right() {
    let gone = noise(1, 3000);
    let w = bare(&[("Old/a.jpg", noise(2, 3000))]);
    poison(&w.conn, "a.jpg", &gone);
    assert_eq!(w.has(&gone).0, None);
    assert_eq!(stored(&w.conn, "a.jpg"), Some(hash(&noise(2, 3000))));
    assert!(
        tidydrive::db::setting(&w.conn, "rescan_wanted")
            .unwrap()
            .is_some(),
        "the findings rest on it: a whole scan is owed"
    );
    let owed = w
        .conn
        .query_row(
            "SELECT count(*) FROM whole_owed WHERE why=?1",
            [tidydrive::scan::owed::NOT_AS_THOUGHT],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(owed, 1, "a whole scan, not only the pass");
}

#[test]
fn a_file_is_read_once_and_its_mark_holds_until_it_changes() {
    let (a, b) = (noise(1, 3000), noise(2, 3000));
    let w = bare(&[("Old/a.jpg", a.clone())]);
    std::thread::sleep(SETTLE);
    let first = w.has(&a);
    assert_eq!(first, (Some("Old/a.jpg".into()), 3000));
    assert_eq!(marks(&w.conn), 1);
    assert_eq!(w.has(&a), (Some("Old/a.jpg".into()), 0), "the mark holds");
    // Changed inside, size and modified time put back: the mark and the index row are of before.
    change_inside(&w.place.root().join("Old/a.jpg"), &b);
    assert_eq!(w.has(&a).0, None);
    assert_eq!(w.has(&b).0, Some("Old/a.jpg".into()));
}

#[test]
fn a_file_just_written_is_read_and_gets_no_mark() {
    let a = noise(1, 3000);
    let w = bare(&[("Old/a.jpg", a.clone())]);
    change_inside(&w.place.root().join("Old/a.jpg"), &a);
    assert_eq!(w.has(&a), (Some("Old/a.jpg".into()), 3000));
    assert_eq!(marks(&w.conn), 0);
    assert_eq!(w.has(&a).1, 3000, "read again");
}

#[test]
fn a_whole_scan_marks_what_it_reads_and_lets_old_marks_go() {
    let place = Place::new();
    place.put("Old/a.jpg", &noise(1, 3000));
    place.put("Old/b.jpg", &noise(1, 3000));
    std::thread::sleep(SETTLE);
    let config = place.config("");
    let conn = place.scan(&config);
    assert_eq!(marks(&conn), 2);
    std::fs::remove_file(place.root().join("Old/b.jpg")).unwrap();
    // A file that is gone from the disk keeps its row for a while, not as a file that is there.
    conn.execute(
        "INSERT INTO proved(dev,ino,size,mtime_ns,ctime_ns,hash,at) VALUES(1,2,3,4,5,x'00',6)",
        [],
    )
    .unwrap();
    let conn = place.scan(&config);
    let other: i64 = conn
        .query_row(
            "SELECT count(*) FROM proved WHERE dev=1 AND ino=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(other, 0);
}

/// A file this job copied in answers for its next sighting: the Archive's many other files of
/// that size are not looked at first (they cost 2,000 looks for each sighting, review of
/// b2d25e3). It is still read before it is believed, and when it changed the others are asked.
#[test]
fn a_file_this_job_copied_is_asked_before_the_others_of_its_size() {
    let a = noise(1, 3000);
    let w = bare(&[
        ("Copy/a.jpg", a.clone()),
        ("Old/a.jpg", a.clone()),
        ("Old/b.jpg", noise(2, 3000)),
    ]);
    std::thread::sleep(SETTLE);
    let root = Folder::open_path(&w.place.root()).unwrap();
    // The index's own answer first: Copy/a.jpg is unknown to it, as a job's new copy is.
    w.conn
        .execute(
            "DELETE FROM files WHERE dir_id=(SELECT id FROM dirs WHERE CAST(name AS TEXT)='Copy')",
            [],
        )
        .unwrap();
    assert_eq!(w.has(&a).0, Some("Old/a.jpg".into()));
    let ask = || {
        let gate = w.place.gate(&w.config);
        let mut archive = Archive::new(&w.conn, Some(&root)).unwrap();
        archive.add(3000, hash(&a), b"Copy/a.jpg".to_vec());
        let at = archive.find(3000, &hash(&a), None, &gate).unwrap();
        (
            at.map(|p| String::from_utf8_lossy(&p).into_owned()),
            gate.bytes_read.load(Ordering::Relaxed),
        )
    };
    assert_eq!(ask(), (Some("Copy/a.jpg".into()), 3000));
    change_inside(&w.place.root().join("Copy/a.jpg"), &noise(3, 3000));
    assert_eq!(ask().0, Some("Old/a.jpg".into()));
}

// ---- A real server with a drive ----

struct Bench {
    place: Place,
    drive: PathBuf,
    server: Server,
    config: Config,
    owner: String,
    _helper: FakeHelper,
}

fn bench(
    archive: &[(&str, Vec<u8>)],
    on_drive: &[(&str, Vec<u8>)],
    env: &[(&str, String)],
) -> Bench {
    let place = Place::new();
    for (rel, content) in archive {
        place.put(rel, content);
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    for (rel, content) in on_drive {
        put_on(&drive, rel, content);
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = helper_saying(&socket, &drive, 1_000_000);
    let mut all = env.to_vec();
    all.push(("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string()));
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
        &all,
    );
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        server,
        config,
        owner,
        _helper: helper,
    }
}

impl Bench {
    fn index(&self) -> Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn at(&self, rel: &str) -> PathBuf {
        self.place.root().join(rel)
    }
    fn scan_state(&self) -> Value {
        part_of(&self.server.get("/api/drives", &self.owner).json())["scan"].clone()
    }
    fn start_scan(&self) {
        let key = json!({"part": KEY}).to_string();
        let go = self.server.post("/api/drives/scan", &self.owner, &key);
        assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
    }
    fn scan(&self) -> Value {
        self.start_scan();
        wait_scan(&self.server, &self.owner)
    }
    fn plan(&self, names: bool) -> Value {
        let ask = json!({"part": KEY, "names": names}).to_string();
        let plan = self.server.post("/api/drives/plan", &self.owner, &ask);
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        plan.json()
    }
    fn copy(&self, names: bool) -> (Value, PathBuf) {
        let plan = self.plan(names);
        assert_eq!(plan["problem"], Value::Null, "{plan}");
        let id = plan["id"].as_i64().unwrap();
        let go = self.server.post(
            "/api/drives/copy",
            &self.owner,
            &json!({"id": id}).to_string(),
        );
        assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
        let job = wait_copy(&self.server, &self.owner, id);
        (job, self.at(plan["target"].as_str().unwrap()))
    }
    fn wait(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let scan = self.scan_state();
            if done(&scan) {
                return scan;
            }
            assert!(Instant::now() < end, "{what}: {scan}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// Route a: a drive's scan.
#[test]
fn a_drive_scan_does_not_match_by_a_wrong_stored_fingerprint() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", noise(2, 3000))],
        &[("mine.jpg", mine.clone())],
        &[],
    );
    poison(&b.index(), "a.jpg", &mine);
    let scan = b.scan();
    assert_eq!(
        (&scan["newFiles"], &scan["haveFiles"]),
        (&json!(1), &json!(0)),
        "{scan}"
    );
    assert_eq!(scan["proofBytes"], 3000, "{scan}");
}

/// Safety review of deploy 1, S-3: a finding that rested on the wrong fingerprint goes at once,
/// and the pass over the folder puts right what is left, with no wait for the night.
#[test]
fn a_finding_goes_when_a_read_shows_that_it_is_none() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("X/a.jpg", mine.clone()), ("Y/b.jpg", mine.clone())],
        &[("mine.jpg", mine.clone())],
        &[],
    );
    let conn = b.index();
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let held = "SELECT count(*) FROM group_members m JOIN groups g ON g.id=m.group_id
                  JOIN files f ON f.id=m.item_id WHERE g.kind='file' AND f.name=x'612e6a7067'";
    assert_eq!(n(held), 1);
    change_inside(&b.at("X/a.jpg"), &noise(2, 3000));
    let now = std::fs::metadata(b.at("X/a.jpg")).unwrap();
    conn.execute(
        "UPDATE files SET mtime_ns=?1, ctime_ns=?2 WHERE name=x'612e6a7067'",
        [
            now.mtime() * 1_000_000_000 + now.mtime_nsec(),
            now.ctime() * 1_000_000_000 + now.ctime_nsec(),
        ],
    )
    .unwrap();
    conn.execute("DELETE FROM proved", []).unwrap();
    assert_eq!(b.scan()["haveFiles"], 1, "Y/b.jpg is that content");
    if n("SELECT count(DISTINCT full_hash) FROM files WHERE size=3000 AND status<>'gone'") == 1 {
        // Y/b.jpg was read first and answered: X/a.jpg is asked for by its new content.
        put_on(&b.drive, "other.jpg", &noise(2, 3000));
        b.scan();
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(40);
    while n(held) > 0 || tidydrive::scan::owed::pass_due(&conn).unwrap() {
        assert!(std::time::Instant::now() < end, "the wrong finding stays");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        n("SELECT count(*) FROM files WHERE size=3000 AND status='ok'"),
        2
    );
}

/// Route b: Copy to Archive, with and without a scan before it.
#[test]
fn copy_to_archive_does_not_leave_a_file_out_by_a_wrong_stored_fingerprint() {
    for scanned in [false, true] {
        let (mine, kept) = (noise(1, 3000), noise(3, 4000));
        let b = bench(
            &[("Old/a.jpg", mine.clone()), ("Old/k.jpg", kept.clone())],
            &[("mine.jpg", mine.clone()), ("kept.jpg", kept.clone())],
            &[],
        );
        if scanned {
            assert_eq!(b.scan()["haveFiles"], 2);
            // A third file, so that there is something to copy.
            put_on(&b.drive, "new.jpg", &noise(9, 5000));
            assert_eq!(b.scan()["newFiles"], 1);
        }
        // The Archive's file is not that content any more; the index and the drive's scan say
        // it is, as an earlier version could leave them.
        change_inside(&b.at("Old/a.jpg"), &noise(2, 3000));
        let now = std::fs::metadata(b.at("Old/a.jpg")).unwrap();
        b.index()
            .execute(
                "UPDATE files SET ctime_ns=?1 WHERE name=x'612e6a7067'",
                [now.ctime() * 1_000_000_000 + now.ctime_nsec()],
            )
            .unwrap();
        poison(&b.index(), "a.jpg", &mine);
        let (job, into) = b.copy(false);
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(
            std::fs::read(into.join("mine.jpg")).ok(),
            Some(mine),
            "scanned before: {scanned}: {job}"
        );
        assert!(!into.join("kept.jpg").exists(), "{job}");
        assert_eq!(job["skipped"], 1, "{job}");
    }
}

/// The drive's side (CL 2): a file changed after the drive's scan whose five facts are as the
/// scan saw them (coarse times, or a clock put back) is read again before it is left out.
#[test]
fn a_drive_file_changed_since_its_scan_is_read_again() {
    let (was, is) = (noise(1, 3000), noise(2, 3000));
    let b = bench(
        &[("Old/a.jpg", was.clone())],
        &[("mine.jpg", was.clone()), ("new.jpg", noise(9, 5000))],
        &[],
    );
    assert_eq!(b.scan()["haveFiles"], 1);
    let path = b.drive.join("mine.jpg");
    change_inside(&path, &is);
    let now = std::fs::metadata(&path).unwrap();
    b.index()
        .execute(
            "UPDATE drive_files SET ctime_ns=?1 WHERE rel=?2",
            params![
                now.ctime() * 1_000_000_000 + now.ctime_nsec(),
                b"mine.jpg".to_vec()
            ],
        )
        .unwrap();
    let (job, into) = b.copy(false);
    assert_eq!(std::fs::read(into.join("mine.jpg")).ok(), Some(is), "{job}");
}

/// Route c: a second name is made of a file that was read, never of one picked by its stored
/// fingerprint: here the one in a Main folder, which would come first, holds something else.
#[test]
fn a_second_name_is_never_made_of_a_file_that_holds_something_else() {
    let mine = noise(1, 3000);
    let b = bench(
        &[
            ("Album/good.jpg", mine.clone()),
            ("Home/bad.jpg", noise(2, 3000)),
        ],
        &[("mine.jpg", mine.clone())],
        &[],
    );
    b.index()
        .execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','owner',1)",
            [b"Home".to_vec()],
        )
        .unwrap();
    poison(&b.index(), "bad.jpg", &mine);
    let (job, into) = b.copy(true);
    assert_eq!(job["linked"], 1, "{job}");
    assert_eq!(
        std::fs::metadata(into.join("mine.jpg")).unwrap().ino(),
        std::fs::metadata(b.at("Album/good.jpg")).unwrap().ino(),
        "{job}"
    );
    assert_eq!(std::fs::metadata(b.at("Home/bad.jpg")).unwrap().nlink(), 1);
}

/// The Archive's file changes after it was read and before the answer: it is not said.
#[test]
fn an_archive_file_changed_between_its_read_and_the_claim_is_not_claimed() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", mine.clone())],
        &[("mine.jpg", mine.clone())],
        &[("TIDYDRIVE_SLOW", "proof_claim:4000".into())],
    );
    std::thread::sleep(SETTLE);
    b.index().execute("DELETE FROM proved", []).ok();
    b.start_scan();
    // The mark is written as the read ends; the claim waits after it.
    let end = Instant::now() + Duration::from_secs(20);
    while marks(&b.index()) == 0 {
        assert!(Instant::now() < end, "no read of the Archive's file");
        std::thread::sleep(Duration::from_millis(20));
    }
    change_inside(&b.at("Old/a.jpg"), &noise(2, 3000));
    let scan = wait_scan(&b.server, &b.owner);
    assert_eq!(
        (&scan["newFiles"], &scan["haveFiles"]),
        (&json!(1), &json!(0)),
        "{scan}"
    );
}

/// A drive file that changes while the scan reads it is not matched; it is counted and named.
#[test]
fn a_drive_file_changed_while_it_is_read_is_not_matched() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", mine.clone())],
        &[("mine.jpg", mine.clone())],
        &[("TIDYDRIVE_SLOW", "drive_file_read:3000".into())],
    );
    b.start_scan();
    b.wait("compare", |s| s["step"] == "compare");
    std::thread::sleep(Duration::from_millis(1_000));
    change_inside(&b.drive.join("mine.jpg"), &noise(2, 3000));
    let scan = wait_scan(&b.server, &b.owner);
    assert_eq!(
        (&scan["haveFiles"], &scan["unread"], &scan["all"]),
        (&json!(0), &json!(1), &json!(false)),
        "{scan}"
    );
    assert_eq!(scan["notRead"], json!(["mine.jpg"]), "{scan}");
}

/// CL 5: Stop is heard while the Archive is read, and what was read is not read again.
#[test]
fn a_stopped_check_goes_on_without_reading_the_same_files_again() {
    let files: Vec<(String, Vec<u8>)> = (0..6)
        .map(|n| (format!("Old/{n}.jpg"), noise(n, 3000 + n as usize)))
        .collect();
    let archive: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, c)| (&p[..], c.clone())).collect();
    let drive: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, c)| (&p[4..], c.clone())).collect();
    let b = bench(
        &archive,
        &drive,
        &[("TIDYDRIVE_SLOW", "proof_block:500".into())],
    );
    std::thread::sleep(SETTLE);
    b.start_scan();
    let end = Instant::now() + Duration::from_secs(20);
    while marks(&b.index()) < 2 {
        assert!(Instant::now() < end, "no reads of the Archive");
        std::thread::sleep(Duration::from_millis(20));
    }
    let key = json!({"part": KEY}).to_string();
    assert_eq!(b.server.post("/api/drives/stop", &b.owner, &key).code, 200);
    let first = wait_scan(&b.server, &b.owner);
    assert_eq!(first["state"], "stopped", "{first}");
    let kept = marks(&b.index());
    assert!((2..6).contains(&kept), "{kept}");
    let second = b.scan();
    assert_eq!(
        (&second["state"], &second["haveFiles"], &second["all"]),
        (&json!("done"), &json!(6), &json!(true)),
        "{second}"
    );
    let all: i64 = files.iter().map(|(_, c)| c.len() as i64).sum();
    let read = second["proofBytes"].as_i64().unwrap();
    assert!(
        read <= all - kept * 3000,
        "{read} of {all} read again, {kept} files had marks"
    );
    // And a third time nothing at all.
    assert_eq!(b.scan()["proofBytes"], 0);
}

/// CL 3: "all" is said only when every thing on the drive was read and matched.
#[test]
fn a_drive_with_something_left_out_or_unread_is_never_said_to_be_all_in_the_archive() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", mine.clone())],
        &[("mine.jpg", mine.clone())],
        &[],
    );
    let whole = b.scan();
    assert_eq!(
        (&whole["all"], &whole["nothingNew"]),
        (&json!(true), &json!(true)),
        "{whole}"
    );
    let said = b.plan(false)["problem"].as_str().unwrap().to_string();
    assert!(
        said.contains("every file on this drive was in the Archive"),
        "{said}"
    );
    // A system folder and a link are not looked at: said, and named.
    put_on(&b.drive, "System Volume Information/x", b"x");
    std::os::unix::fs::symlink("mine.jpg", b.drive.join("link")).unwrap();
    let left = b.scan();
    assert_eq!(
        (&left["all"], &left["nothingNew"], &left["leftOut"]),
        (&json!(false), &json!(true), &json!(2)),
        "{left}"
    );
    let names = left["leftNames"].to_string();
    assert!(
        names.contains("link") && names.contains("System Volume"),
        "{left}"
    );
    let said = b.plan(false)["problem"].as_str().unwrap().to_string();
    assert!(!said.contains("every file on this drive"), "{said}");
    assert!(said.contains("System Volume Information"), "{said}");
    // A folder that cannot be opened.
    put_on(&b.drive, "Shut/y.jpg", &mine);
    let shut = b.drive.join("Shut");
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unread = b.scan();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        (&unread["all"], &unread["nothingNew"], &unread["unread"]),
        (&json!(false), &json!(false), &json!(1)),
        "{unread}"
    );
    assert_eq!(unread["notRead"], json!(["Shut"]), "{unread}");
    assert_eq!(b.plan(false)["problem"], Value::Null);
}

/// CL 6: the result of a drive's scan by an earlier version says so, claims nothing, and does
/// not stand in the way of a copy.
#[test]
fn an_old_drive_scan_claims_nothing_and_the_copy_stays_usable() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", noise(2, 3000))],
        &[("Pictures/mine.jpg", mine.clone())],
        &[],
    );
    b.scan();
    // As an earlier version left it: everything matched, nothing proved.
    b.index()
        .execute_batch(
            "UPDATE drive_scans SET proved=0, new_files=0, new_bytes=0, have_files=1, have_bytes=3000;
             UPDATE drive_files SET state='have', archive=CAST('Old/a.jpg' AS BLOB);",
        )
        .unwrap();
    let scan = b.wait("the page's list is read again", |s| s["haveFiles"] == 1);
    assert_eq!(
        (&scan["proved"], &scan["nothingNew"], &scan["all"]),
        (&json!(false), &json!(false), &json!(false)),
        "{scan}"
    );
    let inside = b
        .server
        .get(&format!("/api/drives/inside?part={KEY}&folder="), &b.owner)
        .json();
    assert_eq!(inside["proved"], false, "{inside}");
    let (job, into) = b.copy(false);
    assert_eq!(
        std::fs::read(into.join("Pictures/mine.jpg")).ok(),
        Some(mine),
        "{job}"
    );
    let after = b.wait("the copy's own scan", |s| s["byCopy"] == true);
    assert_eq!(
        (&after["proved"], &after["all"]),
        (&json!(true), &json!(true)),
        "{after}"
    );
}

/// A pause that begins while a read waits for its turn: the job's Stop is heard all the same,
/// and the card says what the read waits for.
#[test]
fn a_stop_is_heard_when_the_pause_begins_in_the_middle_of_a_read() {
    let content = noise(1, 4_000_000);
    let b = bare(&[("Old/a.jpg", content.clone())]);
    let mut slow = b.config.schedule().unwrap();
    slow.office_bytes_per_s = 1e6;
    slow.other_bytes_per_s = 1e6;
    let gate = tidydrive::gate::Gate::new(slow);
    let root = Folder::open_path(&b.place.root()).unwrap();
    let said = std::cell::RefCell::new(Vec::new());
    let beat = |_: i64, words: &str| {
        said.borrow_mut().push(words.to_string());
        Ok(gate.user_paused())
    };
    let watch = tidydrive::proved::Watch::new(&beat, 0);
    let began = Instant::now();
    let end = std::thread::scope(|s| {
        s.spawn(|| {
            // The first block is read at once; the next waits about a second for its turn.
            std::thread::sleep(Duration::from_millis(400));
            gate.set_user_paused(true);
            std::thread::sleep(Duration::from_secs(5));
            gate.set_user_paused(false);
        });
        let got = tidydrive::proved::prove(&b.conn, &root, b"Old/a.jpg", &gate, Some(&watch));
        (got.map(|p| p.is_some()), began.elapsed())
    });
    assert!(end.0.is_err(), "the read went on: {end:?}");
    assert!(end.1 < Duration::from_secs(4), "{end:?}");
    assert!(
        said.borrow().iter().any(|w| w.starts_with("Waiting: ")),
        "{:?}",
        said.borrow()
    );
}

/// The drives list is for viewers too, the names of what is on a drive are not.
#[test]
fn a_viewer_gets_no_name_of_a_thing_on_a_drive() {
    let b = bench(
        &[("Old/a.jpg", noise(1, 3000))],
        &[("a.jpg", noise(1, 3000))],
        &[],
    );
    std::os::unix::fs::symlink("a.jpg", b.drive.join("secret link")).unwrap();
    put_on(&b.drive, "secret folder/x.jpg", b"x");
    let shut = b.drive.join("secret folder");
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
    let scan = b.scan();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(scan["unread"], 1, "{scan}");
    assert!(scan.to_string().contains("secret link"), "{scan}");
    let whole = b.server.person(&b.owner, "Neha", "viewer", &[]);
    let some = b.server.person(&b.owner, "Ravi", "viewer", &["Old"]);
    for who in [whole, some] {
        let list = b.server.get("/api/drives", &who).json();
        assert!(!list.to_string().contains("secret"), "{list}");
        let scan = &part_of(&list)["scan"];
        assert_eq!(
            (&scan["unread"], &scan["leftOut"]),
            (&json!(1), &json!(1)),
            "{list}"
        );
    }
}

/// TidyDrive changed the drive after the scan: no "everything", no "nothing to copy".
#[test]
fn a_change_by_tidydrive_ends_what_the_scan_said_of_the_whole_drive() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", mine.clone())],
        &[("Trip/mine.jpg", mine.clone())],
        &[],
    );
    assert_eq!(b.scan()["all"], true);
    let late = noise(7, 4000);
    put_on(&b.drive, "Trip/late.jpg", &late);
    let place = tidydrive::places::Place::Drive(KEY.into());
    tidydrive::drives::note_changed(&b.index(), &place, b"Trip").unwrap();
    let scan = b.wait("the change is seen", |s| s["all"] == false);
    assert_eq!(
        (&scan["nothingNew"], &scan["changed"]),
        (&json!(false), &json!(true)),
        "{scan}"
    );
    let inside = b
        .server
        .get(&format!("/api/drives/inside?part={KEY}&folder="), &b.owner)
        .json();
    assert_eq!(inside["proved"], false, "{inside}");
    let (job, into) = b.copy(false);
    assert_eq!(
        std::fs::read(into.join("Trip/late.jpg")).ok(),
        Some(late),
        "{job}"
    );
    assert!(!into.join("Trip/mine.jpg").exists(), "{job}");
}

/// CL 3: empty files match nothing, and what a choice left out is said.
#[test]
fn every_file_is_said_only_of_files_that_were_matched() {
    let mine = noise(1, 3000);
    let b = bench(
        &[("Old/a.jpg", mine.clone())],
        &[("Trip/mine.jpg", mine.clone()), ("Blank/nil.txt", vec![])],
        &[],
    );
    b.scan();
    let said = b.plan(false)["problem"].as_str().unwrap().to_string();
    assert!(
        said.contains("every file on this drive that holds anything was in the Archive"),
        "{said}"
    );
    let choose = |folder: &str| {
        let ask = json!({"part": KEY, "pick": {"include": [hex_of(folder.as_bytes())]}});
        let plan = b
            .server
            .post("/api/drives/plan", &b.owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        plan.json()["problem"].as_str().unwrap().to_string()
    };
    let said = choose("Blank");
    assert!(said.contains("no file you chose held anything"), "{said}");
    std::os::unix::fs::symlink("mine.jpg", b.drive.join("Trip/link")).unwrap();
    b.scan();
    let said = choose("Trip");
    assert!(
        said.contains("every file TidyDrive read of what you chose was in the Archive")
            && said.contains("Trip/link"),
        "{said}"
    );
    let inside = b
        .server
        .get(&format!("/api/drives/inside?part={KEY}&folder="), &b.owner)
        .json();
    assert_eq!(
        (&inside["whole"], &inside["folders"][0]["have"]),
        (&json!(false), &json!(0)),
        "{inside}"
    );
}

/// The words beside a drive's file are dated.
#[test]
fn a_drive_files_word_carries_the_date_of_its_check() {
    let b = bench(
        &[("Old/a.jpg", noise(1, 3000))],
        &[("mine.jpg", noise(1, 3000))],
        &[],
    );
    let scan = b.scan();
    let list = b
        .server
        .get(&format!("/api/place/list?place=drive:{KEY}&rel="), &b.owner)
        .json();
    let row = &list["rows"][0];
    assert_eq!(row["note"], "in the Archive", "{list}");
    assert_eq!(row["checked"], scan["finished"], "{list}");
}
