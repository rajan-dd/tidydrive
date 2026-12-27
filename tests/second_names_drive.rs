//! Second names in Copy to Archive (file 15 D, E, G): the drive's files the Archive has
//! already are shown in the copy's folder as second names (hard links) of the Archive's files,
//! by every rule of part E. Every second name here is made on made-up files in a temp folder.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use drive_kit::*;
use fix::{safety_extra, tree};
use running::*;
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";

struct Bench {
    place: Place,
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    drive: PathBuf,
    env: Vec<(String, String)>,
}

fn bench(
    root_lines: &str,
    archive: &[(&str, Vec<u8>)],
    on_drive: &[(&str, Vec<u8>)],
    env: &[(&str, String)],
) -> Bench {
    let place = Place::new();
    for (rel, content) in archive {
        place.put(rel, content);
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    for (rel, content) in on_drive {
        put_on(&drive, rel, content);
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "ext4")]);
    std::mem::forget(helper);
    let mut all: Vec<(&str, String)> = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    all.extend(env.iter().cloned());
    let kept: Vec<(String, String)> = all
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    let (server, config) = serve_root(
        &place,
        root_lines,
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &all,
    );
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        server,
        config,
        owner,
        drive,
        env: kept,
    }
}

impl Bench {
    fn plan(&self, cookie: &str, extra: Value) -> Value {
        let mut ask = json!({"part": KEY});
        for (k, v) in extra.as_object().unwrap() {
            ask[k] = v.clone();
        }
        let plan = self
            .server
            .post("/api/drives/plan", cookie, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        plan.json()
    }
    fn press(&self, cookie: &str, plan: &Value) -> i64 {
        let id = plan["id"].as_i64().unwrap();
        let go = self
            .server
            .post("/api/drives/copy", cookie, &json!({"id": id}).to_string());
        assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
        id
    }
    /// Plan with second names, press Copy, wait for the end and the Archive scan after it.
    fn copy(&self, cookie: &str, extra: Value) -> (Value, PathBuf) {
        let mut extra = extra;
        extra["names"] = json!(true);
        let plan = self.plan(cookie, extra);
        assert_eq!(plan["names"], true, "{plan}");
        let id = self.press(cookie, &plan);
        let job = wait_copy(&self.server, cookie, id);
        self.settled();
        (
            job,
            self.place.root().join(plan["target"].as_str().unwrap()),
        )
    }
    fn settled(&self) {
        self.server
            .wait_for(&self.owner, "/api/progress", |p| p["state"] == "done");
    }
    fn index(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn dir(&self, path: &str) -> i64 {
        let conn = self.index();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap()
    }
    /// The program stops and starts again, with the same settings.
    fn restart(&mut self) {
        let port = self.server.port;
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        let env: Vec<(&str, String)> = self
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        self.server = launch(&self.place.dir.path().join("data.toml"), port, &env);
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.owner = self.server.login();
    }
    fn list(&self, cookie: &str, id: i64, kind: &str) -> String {
        let r = self
            .server
            .get(&format!("/api/drives/copy/{id}/list/{kind}"), cookie);
        assert_eq!(r.code, 200, "{kind}: {}", String::from_utf8_lossy(&r.body));
        String::from_utf8_lossy(&r.body).into_owned()
    }
}

fn meta(p: &Path) -> std::fs::Metadata {
    std::fs::symlink_metadata(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The Archive's Photos/a.jpg (hashed, as Old/0.jpg has its size) and a new file on the drive.
type Files = Vec<(&'static str, Vec<u8>)>;

fn plain() -> (Files, Files) {
    (
        vec![
            ("Photos/a.jpg", noise(1, 4000)),
            ("Old/0.jpg", noise(2, 4000)),
        ],
        vec![
            ("DCIM/a.jpg", noise(1, 4000)),
            ("DCIM/new.jpg", noise(3, 5000)),
        ],
    )
}

#[test]
fn d_e10_files_the_archive_has_become_second_names_and_the_next_scan_reads_none() {
    let (archive, drive) = plain();
    let mut b = bench("", &archive, &drive, &[]);
    // Without the choice the Plan comes with second names (backlog 17 item 2).
    let plan = b.plan(&b.owner, json!({}));
    assert_eq!(plan["names"], true, "{plan}");
    assert_eq!(
        plan["namesDefault"], true,
        "a folder the copy makes: {plan}"
    );
    let (job, into) = b.copy(&b.owner, json!({}));
    // The program is stopped before its pass, which is run here, where its reads are counted.
    b.server.child.kill().unwrap();
    b.server.child.wait().unwrap();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 1, "{job}");
    let msg = job["message"].as_str().unwrap();
    assert!(msg.contains("1 file shown as second names"), "{msg}");
    assert!(msg.contains("0 files left out"), "{msg}");
    let kept = meta(&b.place.root().join("Photos/a.jpg"));
    let name = meta(&into.join("DCIM/a.jpg"));
    assert_eq!(
        (name.dev(), name.ino()),
        (kept.dev(), kept.ino()),
        "a second name"
    );
    assert_eq!(kept.nlink(), 2);
    assert_eq!(
        std::fs::read(into.join("DCIM/new.jpg")).unwrap(),
        noise(3, 5000)
    );
    let linked = std::fs::read_to_string(into.join("linked.csv")).unwrap();
    assert!(
        linked.contains(&format!(
            "DCIM/a.jpg,{}/DCIM/a.jpg,Photos/a.jpg\n",
            plan["target"].as_str().unwrap()
        )),
        "{linked}"
    );
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert_eq!(skipped.lines().count(), 1, "only the header: {skipped}");
    // E10: the pass after the copy reads none of the named files, and no scan after it does.
    let conn = b.index();
    assert!(
        tidydrive::scan::owed::pass_due(&conn).unwrap(),
        "the pass after the copy is still to come"
    );
    let gate = b.place.gate(&b.config);
    let upto = tidydrive::scan::owed::newest(&conn).unwrap();
    let never = std::sync::Arc::new(|| false);
    let how = tidydrive::scan::pass::run(&conn, &b.config, &gate, upto, never).unwrap();
    assert_eq!(how, tidydrive::scan::pass::Ended::Done);
    assert_eq!(
        gate.bytes_read.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "the pass read files again"
    );
    drop(conn);
    b.restart();
    b.server.scan_when_free(&b.owner);
    let read: i64 = b
        .index()
        .query_row(
            "SELECT bytes_read FROM runs WHERE state='done' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(read, 0, "the whole scan read files again");
    // The drive is never changed.
    assert_eq!(
        std::fs::read(b.drive.join("DCIM/a.jpg")).unwrap(),
        noise(1, 4000)
    );
}

#[test]
fn e1_a_name_taken_by_another_file_is_never_replaced() {
    let (archive, drive) = plain();
    let mut archive = archive;
    archive.push(("Keep/DCIM/a.jpg", noise(9, 4000)));
    let b = bench("", &archive, &drive, &[]);
    let keep = b.dir("Keep");
    let (job, _) = b.copy(&b.owner, json!({"into": {"dir": keep, "new": []}}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 0, "{job}");
    assert_eq!(
        std::fs::read(b.place.root().join("Keep/DCIM/a.jpg")).unwrap(),
        noise(9, 4000),
        "never replaced"
    );
    assert_eq!(meta(&b.place.root().join("Photos/a.jpg")).nlink(), 1);
    let id = job["id"].as_i64().unwrap();
    let skipped = b.list(&b.owner, id, "skipped");
    assert!(skipped.contains("never replaced"), "{skipped}");
}

#[test]
fn e3_a_name_that_is_not_the_checked_file_after_the_link_is_taken_away_by_device_and_inode() {
    let (archive, drive) = plain();
    let b = bench(
        "",
        &archive,
        &drive,
        &[("TIDYDRIVE_FAILSTEP", "link_after:1".into())],
    );
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 0, "{job}");
    assert!(
        !into.join("DCIM/a.jpg").exists(),
        "the name made is taken away"
    );
    assert!(b.place.root().join("Photos/a.jpg").exists());
    assert_eq!(meta(&b.place.root().join("Photos/a.jpg")).nlink(), 1);
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(skipped.contains("changed while it was named"), "{skipped}");
}

#[test]
fn e4_a_cut_between_linking_and_linked_keeps_that_very_name_and_writes_it_down() {
    let (archive, drive) = plain();
    let mut b = bench(
        "",
        &archive,
        &drive,
        &[("TIDYDRIVE_FAILPOINT", "link_made:1".into())],
    );
    let plan = b.plan(&b.owner, json!({"names": true}));
    let id = b.press(&b.owner, &plan);
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let into = b.place.root().join(plan["target"].as_str().unwrap());
    // The name was made before the cut.
    assert!(into.join("DCIM/a.jpg").exists());
    let config = b.place.dir.path().join("data.toml");
    let port = b.server.port;
    b.server = launch(
        &config,
        port,
        &[("TIDYDRIVE_FAKE_MOUNT", b.drive.display().to_string())],
    );
    let start = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < start, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    b.owner = b.server.login();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 1, "{job}");
    let kept = meta(&b.place.root().join("Photos/a.jpg"));
    assert_eq!(meta(&into.join("DCIM/a.jpg")).ino(), kept.ino());
    assert_eq!(kept.nlink(), 2, "made once");
    let linked = std::fs::read_to_string(into.join("linked.csv")).unwrap();
    assert!(linked.contains("DCIM/a.jpg,"), "{linked}");
}

#[test]
fn e5_a_left_alone_file_is_never_named_and_a_protected_one_may_be() {
    let b = bench(
        "leave_alone=[{path='Old', label='program data'}]",
        &[
            ("Old/a.jpg", noise(1, 4000)),
            ("Photos/0.jpg", noise(2, 4000)),
            ("Photos/1.jpg", noise(4, 4000)),
        ],
        &[("a.jpg", noise(1, 4000)), ("0.jpg", noise(2, 4000))],
        &[],
    );
    let conn = b.index();
    let root: i64 = conn
        .query_row("SELECT id FROM roots", [], |r| r.get(0))
        .unwrap();
    tidydrive::marks::add(
        &conn,
        &b.config,
        root,
        &tidydrive::marks::NewMark {
            kind: tidydrive::shield::MarkKind::Folder,
            path: b"Photos".to_vec(),
            hash: None,
            size: None,
            mtime_ns: None,
        },
        "test",
    )
    .unwrap();
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["linked"], 1, "{job}");
    assert_eq!(
        meta(&b.place.root().join("Old/a.jpg")).nlink(),
        1,
        "left alone"
    );
    assert!(!into.join("a.jpg").exists());
    assert_eq!(
        meta(&into.join("0.jpg")).ino(),
        meta(&b.place.root().join("Photos/0.jpg")).ino()
    );
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(skipped.contains("a.jpg,4000,"), "{skipped}");
    assert!(skipped.contains("left alone"), "{skipped}");
}

#[test]
fn e6_e7_family_names_only_their_own_files_into_their_own_folders_never_below_a_hidden_prefix() {
    let b = bench(
        "hidden_prefixes=['Kids/Asha/Diary']",
        &[
            ("Kids/Asha/0.jpg", noise(1, 4000)),
            ("Kids/Asha/Diary/1.jpg", noise(2, 4000)),
            ("Owner/Private/a.jpg", noise(3, 4000)),
            ("Kids/Ravi/2.jpg", noise(5, 4000)),
        ],
        &[
            ("0.jpg", noise(1, 4000)),
            ("1.jpg", noise(2, 4000)),
            ("a.jpg", noise(3, 4000)),
        ],
        &[],
    );
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let (job, into) = b.copy(&asha, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(
        into.starts_with(b.place.root().join("Kids/Asha")),
        "{}",
        into.display()
    );
    assert_eq!(job["linked"], 1, "only her own file: {job}");
    assert_eq!(
        meta(&into.join("0.jpg")).ino(),
        meta(&b.place.root().join("Kids/Asha/0.jpg")).ino()
    );
    assert_eq!(meta(&b.place.root().join("Owner/Private/a.jpg")).nlink(), 1);
    assert_eq!(
        meta(&b.place.root().join("Kids/Asha/Diary/1.jpg")).nlink(),
        1
    );
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(!skipped.contains("Owner"), "{skipped}");
    assert!(!skipped.contains("Diary"), "{skipped}");
    let linked = std::fs::read_to_string(into.join("linked.csv")).unwrap();
    assert!(!linked.contains("Owner"), "{linked}");
}

#[test]
fn e8_another_dataset_leaves_the_file_out_and_lists_it_never_a_real_copy() {
    let (archive, drive) = plain();
    let b = bench(
        "",
        &archive,
        &drive,
        &[("TIDYDRIVE_FAILSTEP", "link_xdev:1".into())],
    );
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 0, "{job}");
    assert!(
        !into.join("DCIM/a.jpg").exists(),
        "never a silent real copy"
    );
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(skipped.contains("another dataset"), "{skipped}");
}

#[test]
fn g_an_old_copy_shows_its_left_out_files_as_second_names_later() {
    let (archive, drive) = plain();
    let b = bench("", &archive, &drive, &[]);
    // An old copy, made with the files left out.
    let plan = b.plan(&b.owner, json!({"names": false}));
    let id = b.press(&b.owner, &plan);
    let job = wait_copy(&b.server, &b.owner, id);
    b.settled();
    assert_eq!(job["skipped"], 1, "{job}");
    let into = b.place.root().join(plan["target"].as_str().unwrap());
    assert!(!into.join("DCIM/a.jpg").exists());
    // The drive need not be plugged in.
    std::fs::remove_dir_all(&b.drive).unwrap();
    let r = b
        .server
        .post(&format!("/api/drives/copy/{id}/names"), &b.owner, "{}");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let names = r.json()["id"].as_i64().unwrap();
    let done = wait_copy(&b.server, &b.owner, names);
    assert_eq!(done["state"], "done", "{done}");
    assert!(
        done["message"]
            .as_str()
            .unwrap()
            .contains("1 left-out file"),
        "{done}"
    );
    assert_eq!(
        meta(&into.join("DCIM/a.jpg")).ino(),
        meta(&b.place.root().join("Photos/a.jpg")).ino()
    );
    let linked = std::fs::read_to_string(into.join("linked.csv")).unwrap();
    assert!(linked.contains("DCIM/a.jpg,"), "{linked}");
    // Asked again: nothing is left to show.
    let again = b
        .server
        .post(&format!("/api/drives/copy/{id}/names"), &b.owner, "{}");
    assert_eq!(again.code, 409, "{}", String::from_utf8_lossy(&again.body));
    // One History line for the job.
    let history = b.server.get("/api/history", &b.owner).json().to_string();
    assert_eq!(
        history.matches("left-out file of the copy").count(),
        1,
        "{history}"
    );
}

/// Planning's hand-in point (b), file 15 G with E6: a job of second names for a family
/// member's own copy never names a file outside their folders, even though the old copy's
/// list found the match there. It is left out and listed, with no Archive path in the list.
#[test]
fn g_on_a_family_copy_never_names_a_file_outside_their_folders() {
    let b = bench(
        "",
        &[
            ("Kids/Asha/0.jpg", noise(1, 4000)),
            ("Owner/Private/a.jpg", noise(3, 4000)),
        ],
        &[("0.jpg", noise(1, 4000)), ("a.jpg", noise(3, 4000))],
        &[],
    );
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    // Her copy, made with the files left out.
    let plan = b.plan(&asha, json!({"names": false}));
    let id = b.press(&asha, &plan);
    let job = wait_copy(&b.server, &asha, id);
    b.settled();
    assert_eq!(job["skipped"], 2, "{job}");
    let into = b.place.root().join(plan["target"].as_str().unwrap());
    let r = b
        .server
        .post(&format!("/api/drives/copy/{id}/names"), &asha, "{}");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let names = r.json()["id"].as_i64().unwrap();
    let done = wait_copy(&b.server, &asha, names);
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        meta(&into.join("0.jpg")).ino(),
        meta(&b.place.root().join("Kids/Asha/0.jpg")).ino()
    );
    assert!(!into.join("a.jpg").exists(), "never named for her");
    assert_eq!(meta(&b.place.root().join("Owner/Private/a.jpg")).nlink(), 1);
    let left = std::fs::read_to_string(into.join("left-out.csv")).unwrap();
    assert!(left.contains("a.jpg,"), "{left}");
    assert!(left.contains("outside your folders"), "{left}");
    for list in ["left-out.csv", "linked.csv", "skipped.csv", "copied.csv"] {
        let text = std::fs::read_to_string(into.join(list)).unwrap_or_default();
        assert!(!text.contains("Owner"), "{list}: {text}");
    }
    let history = b.server.get("/api/history", &asha).json().to_string();
    assert!(!history.contains("Owner"), "{history}");
}

/// Planning's hand-in point (c), file 15 E5: a file in the Safe Bin is never named. Photos/a.jpg
/// goes to the Safe Bin through a clean-up; the drive's a.jpg matches only Old/a.jpg, which is
/// left alone, so no Archive file with the content may be named, and the reason given is the
/// Safe Bin.
#[test]
fn e5_a_file_in_the_safe_bin_is_never_named() {
    let b = bench(
        "leave_alone=[{path='Old', label='program data'}]",
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Photos/0.jpg", noise(5, 4100)),
            ("Old/a.jpg", noise(1, 4000)),
            ("Old/9.jpg", noise(6, 4200)),
        ],
        &[("DCIM/a.jpg", noise(1, 4000))],
        &[],
    );
    // Photos/a.jpg into the Safe Bin, through the engine's Plan and run.
    let findings = b
        .server
        .get("/api/findings?kind=file&min=0&left=1", &b.owner)
        .json();
    let mut pick = None;
    for f in findings["rows"].as_array().unwrap() {
        let one = b
            .server
            .get(&format!("/api/finding/{}", f["id"]), &b.owner)
            .json();
        for c in one["list"].as_array().unwrap() {
            if c["path"] == "Photos/a.jpg" {
                pick = Some((f["id"].as_i64().unwrap(), c["item"].as_i64().unwrap()));
            }
        }
    }
    let (group, item) = pick.expect("Photos/a.jpg is in a finding");
    let plan = b.server.post(
        "/api/cleanup/plan",
        &b.owner,
        &json!({"ask": {"kind": "members", "members": [[group, item]]}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = b.server.post(
        "/api/cleanup/run",
        &b.owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    assert!(!b.place.root().join("Photos/a.jpg").exists());
    let binned: Vec<PathBuf> = files_below(&b.place.root().join(".tidydrive-safebin"))
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| std::fs::read(p).is_ok_and(|c| c == noise(1, 4000)))
        .collect();
    assert_eq!(binned.len(), 1, "{binned:?}");
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 0, "{job}");
    assert!(!into.join("DCIM/a.jpg").exists(), "no new name");
    assert_eq!(
        meta(&binned[0]).nlink(),
        1,
        "the Safe Bin's file keeps one name"
    );
    assert_eq!(meta(&b.place.root().join("Old/a.jpg")).nlink(), 1);
    // Nothing arrived, so no folder was made: the lists are kept by TidyDrive.
    let id = job["id"].as_i64().unwrap();
    let skipped = b.list(&b.owner, id, "skipped");
    assert!(skipped.contains("DCIM/a.jpg,4000,"), "{skipped}");
    assert!(skipped.contains("waits in the Safe Bin"), "{skipped}");
    let linked = b
        .server
        .get(&format!("/api/drives/copy/{id}/list/linked"), &b.owner);
    assert!(!String::from_utf8_lossy(&linked.body).contains("a.jpg"));
}

// ---- Round 1 of planning's change list for T2 (file 12 section AG) ----

/// Moves a file's change time and nothing else: its mode changes and goes back.
fn touch_ctime(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode((mode & 0o7777) ^ 0o004)).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode & 0o7777)).unwrap();
}

/// An old copy made with the files the Archive has left out (names off): its id and folder.
fn old_copy(b: &Bench, cookie: &str, extra: Value) -> (i64, PathBuf) {
    let mut extra = extra;
    extra["names"] = json!(false);
    let plan = b.plan(cookie, extra);
    let id = b.press(cookie, &plan);
    let job = wait_copy(&b.server, cookie, id);
    b.settled();
    assert_eq!(job["state"], "done", "{job}");
    (id, b.place.root().join(job["target"].as_str().unwrap()))
}

fn ask_names(b: &Bench, cookie: &str, id: i64) -> running::Reply {
    b.server
        .post(&format!("/api/drives/copy/{id}/names"), cookie, "{}")
}

/// A job of second names for copy `old` that waits its turn, as the press writes it down. The
/// program is stopped while it is written, so the worker takes it at the next start.
fn waiting_names_job(b: &Bench, old: i64) -> i64 {
    let conn = b.index();
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes,names,names_of)
         SELECT 0,drive,part,label,path,who,who_key,'waiting',target,created,1,4000,1,id FROM drive_copies WHERE id=?1",
        [old],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// The first copy of a drive, made before the Archive's files were read to be sure: a job of
/// second names reads the Archive's file just before it names it (ruling CL 1). A stored
/// fingerprint that its file does not hold, with the file's true times, makes no second name:
/// the next file that holds the content is named; with none, the file is left out in plain
/// words, the Archive's file keeps its one name, and the wrong row is put right.
#[test]
fn b1_second_names_of_an_old_copy_never_name_a_file_that_holds_something_else() {
    let (one, two) = (noise(71, 4000), noise(72, 5000));
    let b = bench(
        "",
        &[
            ("Photos/one.jpg", one.clone()),
            ("Photos/one-size.jpg", noise(73, 4000)),
            ("Album/two.jpg", two.clone()),
            ("Trip/two-again.jpg", two.clone()),
        ],
        &[
            ("DCIM/one.jpg", one.clone()),
            ("DCIM/two.jpg", two.clone()),
            ("DCIM/new.jpg", noise(74, 4500)),
        ],
        &[],
    );
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    assert!(!into.join("DCIM/one.jpg").exists() && !into.join("DCIM/two.jpg").exists());
    // Two Archive files get other bytes of the same size; their rows keep the old fingerprint
    // and get the files' true times, as a rename or an upload could leave them.
    let conn = b.index();
    let wrong = |rel: &str, seed: u64, was: &[u8]| {
        let path = b.place.root().join(rel);
        let modified = meta(&path).modified().unwrap();
        let other = noise(seed, was.len());
        std::fs::write(&path, &other).unwrap();
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(modified).unwrap();
        let m = meta(&path);
        let n = conn
            .execute(
                "UPDATE files SET full_hash=?3, mtime_ns=?4, ctime_ns=?5 WHERE dev=?1 AND ino=?2",
                rusqlite::params![
                    m.dev() as i64,
                    m.ino() as i64,
                    blake3::hash(was).as_bytes().to_vec(),
                    m.mtime() * 1_000_000_000 + m.mtime_nsec(),
                    m.ctime() * 1_000_000_000 + m.ctime_nsec(),
                ],
            )
            .unwrap();
        assert_eq!(n, 1, "{rel}");
        (path, other)
    };
    let (bad_one, holds_one) = wrong("Photos/one.jpg", 75, &one);
    let (bad_two, holds_two) = wrong("Album/two.jpg", 76, &two);
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    // No file holds one.jpg any more: no name, and the list says so.
    assert!(!into.join("DCIM/one.jpg").exists(), "{done}");
    let left = std::fs::read_to_string(into.join("left-out.csv")).unwrap();
    assert!(
        left.lines()
            .any(|l| l.contains("DCIM/one.jpg") && l.contains("does not hold this content")),
        "{left}"
    );
    // two.jpg is named after the file that holds it.
    assert_eq!(
        meta(&into.join("DCIM/two.jpg")).ino(),
        meta(&b.place.root().join("Trip/two-again.jpg")).ino()
    );
    assert_eq!(std::fs::read(into.join("DCIM/two.jpg")).unwrap(), two);
    for (path, holds) in [(&bad_one, &holds_one), (&bad_two, &holds_two)] {
        assert_eq!(meta(path).nlink(), 1, "{}", path.display());
        assert_eq!(&std::fs::read(path).unwrap(), holds);
        let row: Vec<u8> = conn
            .query_row(
                "SELECT full_hash FROM files WHERE dev=?1 AND ino=?2",
                [meta(path).dev() as i64, meta(path).ino() as i64],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(row, blake3::hash(holds).as_bytes(), "{}", path.display());
    }
}

/// AG MUST 1 (file 15 G, same rule as 3a must-fix b): the folder a copy made must be on the
/// disk at its path as the very folder the copy made (device and inode written down with it).
/// Gone, or another folder at that path: refused at the press and at the run, in plain words,
/// and the copy's top folder is never made again.
#[test]
fn g_must1_a_made_folder_gone_or_another_refuses_and_is_never_made_again() {
    let (archive, drive) = plain();
    let mut b = bench("", &archive, &drive, &[]);
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    assert!(into.join("DCIM/new.jpg").is_file());
    let away = b.place.dir.path().join("away");
    // Gone (moved away outside TidyDrive): the press is refused, nothing is made.
    std::fs::rename(&into, &away).unwrap();
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    let said = String::from_utf8_lossy(&r.body).into_owned();
    assert!(said.contains("not there any more"), "{said}");
    assert!(!into.exists(), "never made again");
    // Another folder at that path (same name, not the folder the copy made): refused too.
    std::fs::create_dir(&into).unwrap();
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        String::from_utf8_lossy(&r.body).contains("not the folder this copy made"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        std::fs::read_dir(&into).unwrap().count(),
        0,
        "nothing in it"
    );
    std::fs::remove_dir(&into).unwrap();
    // At the run: a job pressed while the folder was there, which goes away before its turn.
    let _ = b.server.child.kill();
    let _ = b.server.child.wait();
    let job = waiting_names_job(&b, id);
    b.restart();
    let done = wait_copy(&b.server, &b.owner, job);
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["message"]
            .as_str()
            .unwrap()
            .contains("not there any more"),
        "{done}"
    );
    assert!(!into.exists(), "the top folder is never made again");
    // Back where it was, the very folder: the job is taken and the names are made.
    std::fs::rename(&away, &into).unwrap();
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        meta(&into.join("DCIM/a.jpg")).ino(),
        meta(&b.place.root().join("Photos/a.jpg")).ino()
    );
}

/// AG MUST 1, a picked folder: found again by its index id. Renamed in TidyDrive, the names
/// go to its new place and nothing is made at the old path; gone, refused at press and run.
#[test]
fn g_must1_a_picked_folder_is_found_again_by_its_id_or_refused() {
    let mut b = bench(
        "",
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Old/0.jpg", noise(2, 4000)),
            ("Trips/Trip 2019/x.jpg", noise(9, 4100)),
        ],
        &[
            ("DCIM/a.jpg", noise(1, 4000)),
            ("DCIM/new.jpg", noise(3, 5000)),
        ],
        &[],
    );
    let trip = b.dir("Trips/Trip 2019");
    let (id, into) = old_copy(&b, &b.owner, json!({"into": {"dir": trip}}));
    assert_eq!(into, b.place.root().join("Trips/Trip 2019"));
    // Renamed in TidyDrive: the index keeps its id.
    let rename = b.server.post(
        "/api/files/plan",
        &b.owner,
        &json!({"action": "rename", "things": [{"place": "archive", "id": format!("d{trip}")}], "name": hex_of(b"Trip 2020")}).to_string(),
    );
    assert_eq!(
        rename.code,
        200,
        "{}",
        String::from_utf8_lossy(&rename.body)
    );
    let rename = rename.json();
    let ran = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": rename["id"], "confirm": rename["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    b.settled();
    let now = b.place.root().join("Trips/Trip 2020");
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        meta(&now.join("DCIM/a.jpg")).ino(),
        meta(&b.place.root().join("Photos/a.jpg")).ino()
    );
    assert!(!into.exists(), "nothing made at the old path");
    // A second old copy into the same folder, then the folder is moved away outside
    // TidyDrive and the Archive is scanned: refused at the press, nothing is made.
    let trip = b.dir("Trips/Trip 2020");
    let (id2, _) = old_copy(&b, &b.owner, json!({"into": {"dir": trip}}));
    std::fs::rename(&now, b.place.dir.path().join("away")).unwrap();
    let r = ask_names(&b, &b.owner, id2);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        String::from_utf8_lossy(&r.body).contains("not there any more"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(!now.exists());
    // At the run as well.
    let _ = b.server.child.kill();
    let _ = b.server.child.wait();
    let job = waiting_names_job(&b, id2);
    b.restart();
    let done = wait_copy(&b.server, &b.owner, job);
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["message"]
            .as_str()
            .unwrap()
            .contains("not there any more"),
        "{done}"
    );
    assert!(!now.exists(), "never made again");
}

/// AG MUST 2: the owner presses "show as second names" on a family member's copy. The lists
/// go into her folder, so they follow what she may see now: no list in her folder names a
/// path outside her folders.
#[test]
fn g_must2_lists_of_a_family_copy_follow_her_view_when_the_owner_asks() {
    let b = bench(
        "",
        &[
            ("Kids/Asha/0.jpg", noise(1, 4000)),
            ("Owner/Private/a.jpg", noise(3, 4000)),
        ],
        &[("0.jpg", noise(1, 4000)), ("a.jpg", noise(3, 4000))],
        &[],
    );
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let (id, into) = old_copy(&b, &asha, json!({}));
    assert!(into.starts_with(b.place.root().join("Kids/Asha")));
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    // The lists of her copy, wherever they are kept.
    let mut seen_any = false;
    for list in ["left-out.csv", "linked.csv", "skipped.csv", "copied.csv"] {
        let Ok(text) = std::fs::read_to_string(into.join(list)) else {
            continue;
        };
        seen_any = true;
        assert!(!text.contains("Owner"), "{list}: {text}");
    }
    assert!(seen_any, "the lists are in her folder");
    let kept = tidydrive::drive_copy::list_path(&b.config, id);
    for list in ["left-out.csv", "linked.csv", "skipped.csv"] {
        let text = std::fs::read_to_string(kept.join(list)).unwrap_or_default();
        assert!(!text.contains("Owner"), "kept {list}: {text}");
    }
    // AH MUST 2: the whole job runs by her rules, not the asker's. Her own file is named; the
    // owner-only file is not, and keeps one name.
    assert_eq!(
        meta(&into.join("0.jpg")).ino(),
        meta(&b.place.root().join("Kids/Asha/0.jpg")).ino()
    );
    assert!(!into.join("a.jpg").exists(), "never named into her folder");
    assert_eq!(meta(&b.place.root().join("Owner/Private/a.jpg")).nlink(), 1);
}

/// AH MUST 2: the copy's maker who is not family or the owner any more (made a viewer): a job
/// of second names for her copy is refused, also when the owner asks.
#[test]
fn g_must2_a_maker_who_is_not_family_any_more_is_refused() {
    let b = bench(
        "",
        &[("Kids/Asha/0.jpg", noise(1, 4000))],
        &[("0.jpg", noise(1, 4000)), ("n.jpg", noise(4, 4100))],
        &[],
    );
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let (id, into) = old_copy(&b, &asha, json!({}));
    b.index()
        .execute("UPDATE people SET role='viewer' WHERE name='Asha'", [])
        .unwrap();
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(!into.join("0.jpg").exists());
    assert_eq!(meta(&b.place.root().join("Kids/Asha/0.jpg")).nlink(), 1);
}

/// AG MUST 3: two equal files on one drive, neither in the Archive, second names on. The first
/// is copied; the second becomes a second name of it in the same job, proved by what the job
/// wrote down for the file it made (device, inode, size, both times, fingerprint read back).
#[test]
fn e_must3_a_second_equal_file_of_the_drive_becomes_a_second_name_of_the_first() {
    let b = bench(
        "",
        &[("Old/0.jpg", noise(2, 4000))],
        &[
            ("DCIM/a.jpg", noise(7, 4000)),
            ("DCIM/b.jpg", noise(7, 4000)),
        ],
        &[],
    );
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["linked"], 1, "{job}");
    let a = meta(&into.join("DCIM/a.jpg"));
    let bb = meta(&into.join("DCIM/b.jpg"));
    assert_eq!(
        (a.dev(), a.ino()),
        (bb.dev(), bb.ino()),
        "one file, two names"
    );
    assert_eq!(a.nlink(), 2);
    assert_eq!(
        std::fs::read(into.join("DCIM/b.jpg")).unwrap(),
        noise(7, 4000)
    );
    let linked = std::fs::read_to_string(into.join("linked.csv")).unwrap();
    assert!(linked.contains("DCIM/b.jpg,"), "{linked}");
    assert!(linked.contains("/DCIM/a.jpg"), "{linked}");
}

/// AG MUST 3, the proof: a file the copy made that is not as the copy wrote it down any more
/// (changed after it was named) is never named. The old copy left the second equal file out;
/// the first is changed; the later job of second names leaves the second out with the reason,
/// and the changed file keeps one name.
#[test]
fn e_must3_a_made_file_changed_since_is_never_named() {
    let b = bench(
        "",
        &[("Old/0.jpg", noise(2, 4000))],
        &[
            ("DCIM/a.jpg", noise(7, 4000)),
            ("DCIM/b.jpg", noise(7, 4000)),
        ],
        &[],
    );
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    let a = into.join("DCIM/a.jpg");
    assert!(a.is_file());
    assert!(!into.join("DCIM/b.jpg").exists());
    let mode = meta(&a).mode();
    std::thread::sleep(Duration::from_millis(20));
    touch_ctime(&a, mode);
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    assert!(!into.join("DCIM/b.jpg").exists());
    assert_eq!(meta(&a).nlink(), 1);
    let left = std::fs::read_to_string(into.join("left-out.csv")).unwrap();
    assert!(left.contains("DCIM/b.jpg,"), "{left}");
    assert!(left.contains("changed since"), "{left}");
}

/// AG MUST 4 (E2 at the Linker's level): an Archive file changed after the scan (its row no
/// longer matches the disk) is left out with its reason, keeps one name, and the next
/// candidate is tried.
#[test]
fn e2_must4_a_changed_archive_file_is_passed_over_for_the_next_one() {
    let b = bench(
        "",
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Spare/a.jpg", noise(1, 4000)),
            ("Old/0.jpg", noise(2, 4000)),
        ],
        &[("DCIM/a.jpg", noise(1, 4000))],
        &[],
    );
    // The Linker tries the index's rows in their order: the first one is changed (its change
    // time moves, the content stays), so it is passed over.
    let conn = b.index();
    let id_of = |dir: &str| -> i64 {
        conn.query_row(
            "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
            rusqlite::params![b.dir(dir), b"a.jpg".to_vec()],
            |r| r.get(0),
        )
        .unwrap()
    };
    let (changed, other) = if id_of("Photos") < id_of("Spare") {
        ("Photos/a.jpg", "Spare/a.jpg")
    } else {
        ("Spare/a.jpg", "Photos/a.jpg")
    };
    let p = b.place.root().join(changed);
    let mode = meta(&p).mode();
    std::thread::sleep(Duration::from_millis(20));
    touch_ctime(&p, mode);
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 1, "{job}");
    assert_eq!(
        meta(&into.join("DCIM/a.jpg")).ino(),
        meta(&b.place.root().join(other)).ino(),
        "the next candidate is named"
    );
    assert_eq!(meta(&p).nlink(), 1, "the changed file keeps one name");
}

/// AG MUST 4, the only candidate changed: left out with the reason, one name kept.
#[test]
fn e2_must4_a_changed_only_candidate_leaves_the_file_out_with_the_reason() {
    let b = bench(
        "",
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Old/0.jpg", noise(2, 4000)),
        ],
        &[
            ("DCIM/a.jpg", noise(1, 4000)),
            ("DCIM/new.jpg", noise(3, 5000)),
        ],
        &[],
    );
    let p = b.place.root().join("Photos/a.jpg");
    let mode = meta(&p).mode();
    std::thread::sleep(Duration::from_millis(20));
    touch_ctime(&p, mode);
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 0, "{job}");
    assert!(!into.join("DCIM/a.jpg").exists(), "never a real copy");
    assert_eq!(meta(&p).nlink(), 1);
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(skipped.contains("DCIM/a.jpg,"), "{skipped}");
    assert!(skipped.contains("changed since the last scan"), "{skipped}");
}

/// AG SHOULD 6 (E9): a names copy where nothing arrives makes no folder. Here the only file
/// cannot be named (another dataset), which is known before any folder is made.
#[test]
fn e9_should6_a_names_copy_where_nothing_arrives_makes_no_folder() {
    let b = bench(
        "",
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Old/0.jpg", noise(2, 4000)),
        ],
        &[("DCIM/a.jpg", noise(1, 4000))],
        &[("TIDYDRIVE_FAILSTEP", "link_xdev:1".into())],
    );
    let before = tree(&b.place);
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["linked"], 0, "{job}");
    assert!(!into.exists(), "no folder is made: {}", into.display());
    assert_eq!(tree(&b.place), before, "nothing in the Archive changed");
    let id = job["id"].as_i64().unwrap();
    let skipped = b.list(&b.owner, id, "skipped");
    assert!(skipped.contains("another dataset"), "{skipped}");
}

/// A copy made before its folders were written down (before 3a): no rows in
/// `drive_copy_folders`, though it copied files and made its folder.
fn as_before_the_record(b: &Bench, id: i64) {
    let conn = b.index();
    conn.execute("DELETE FROM drive_copy_folders WHERE copy=?1", [id])
        .unwrap();
    // Nor did it write down the files it made.
    conn.execute("DELETE FROM drive_copy_made WHERE copy=?1", [id])
        .unwrap_or_default();
}

/// AH MUST 1: a copy with no folder record that copied files. Its folder at the stored path,
/// holding at its written-down place a file the copy copied (size as written down, index
/// fingerprint equal), is the copy's: the job works.
#[test]
fn g_must1_r2_no_record_and_its_folder_there_works() {
    let (archive, drive) = plain();
    let b = bench("", &archive, &drive, &[]);
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    as_before_the_record(&b, id);
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        meta(&into.join("DCIM/a.jpg")).ino(),
        meta(&b.place.root().join("Photos/a.jpg")).ino()
    );
}

/// AH MUST 1: no record, the folder gone: refused at the press and at the run with
/// COPY_FOLDER_GONE, and never made again.
#[test]
fn g_must1_r2_no_record_and_its_folder_gone_is_refused_and_never_made() {
    let (archive, drive) = plain();
    let mut b = bench("", &archive, &drive, &[]);
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    as_before_the_record(&b, id);
    std::fs::rename(&into, b.place.dir.path().join("away")).unwrap();
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        String::from_utf8_lossy(&r.body).contains("not there any more"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(!into.exists(), "never made again");
    let _ = b.server.child.kill();
    let _ = b.server.child.wait();
    let job = waiting_names_job(&b, id);
    b.restart();
    let done = wait_copy(&b.server, &b.owner, job);
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["message"]
            .as_str()
            .unwrap()
            .contains("not there any more"),
        "{done}"
    );
    assert!(!into.exists(), "never made again");
}

/// AH MUST 1: no record, another folder at the stored path (it holds none of the files the copy
/// copied, though one has the same name): refused with true words; nothing is named in it.
#[test]
fn g_must1_r2_no_record_and_another_folder_is_refused() {
    let (archive, drive) = plain();
    let b = bench("", &archive, &drive, &[]);
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    as_before_the_record(&b, id);
    std::fs::rename(&into, b.place.dir.path().join("away")).unwrap();
    std::fs::create_dir_all(into.join("DCIM")).unwrap();
    std::fs::write(into.join("DCIM/new.jpg"), noise(8, 5000)).unwrap();
    b.server.scan(&b.owner);
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    let said = String::from_utf8_lossy(&r.body).into_owned();
    assert!(
        said.contains("none of the files this copy copied"),
        "{said}"
    );
    assert!(!said.contains("replaced"), "{said}");
    assert!(!into.join("DCIM/a.jpg").exists());
}

/// AH SHOULD 3: the record of the files a forgotten copy made goes with it; another copy's stays.
#[test]
fn should3_a_forgotten_copy_s_record_of_made_files_goes_with_it() {
    let b = bench(
        "",
        &[("Old/0.jpg", noise(2, 4000))],
        &[("n.jpg", noise(4, 4100))],
        &[],
    );
    let conn = b.index();
    let old = tidydrive::db::now() - 40 * 86_400;
    conn.execute(
        "INSERT INTO drive_copies(id,scan,drive,part,label,path,who,state,target,created,finished,files,bytes)
         VALUES(901,0,'0ldd15c','sdc1','Cam','/x','Sam','done',X'4472697665732f43616d',?1,?1,0,0)",
        [old],
    )
    .unwrap();
    for copy in [901, 902] {
        conn.execute(
            "INSERT INTO drive_copy_made(copy,n,path,dev,ino,size,mtime_ns,ctime_ns,hash)
             VALUES(?1,1,X'61',1,2,3,4,5,X'00')",
            [copy],
        )
        .unwrap();
    }
    let left = || -> Vec<i64> {
        conn.prepare("SELECT copy FROM drive_copy_made ORDER BY copy")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // The drives list is asked again at most once a second.
    let end = Instant::now() + Duration::from_secs(10);
    while left() != [902] && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(b.server.get("/api/drives", &b.owner).code, 200);
    }
    assert_eq!(left(), [902]);
}

// ---- T2b: F10, "Take the second names out again" (file 15 F10 and G, planning AI) ----

/// The second names job `job` made that are still that file, as the page asks for them: the
/// server makes the ordinary delete Plan of them (F6; planning AM), then the run. Gives (still,
/// gone).
fn take_names_out(b: &Bench, job: i64) -> (i64, i64) {
    let r = b.server.post(
        &format!("/api/drives/copy/{job}/names/out"),
        &b.owner,
        &json!({"days": 30}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let got = r.json();
    assert_eq!(got["ask"], "things", "{got}");
    let plan = got.clone();
    let run = b.server.post(
        "/api/cleanup/run",
        &b.owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    (
        got["count"].as_i64().unwrap(),
        got["gone"].as_i64().unwrap(),
    )
}

fn names_world() -> (Files, Files) {
    (
        vec![
            ("Photos/a.jpg", noise(1, 4000)),
            ("Photos/b.jpg", noise(5, 4300)),
            ("Old/0.jpg", noise(2, 4000)),
            ("Old/9.jpg", noise(6, 4300)),
        ],
        vec![
            ("DCIM/a.jpg", noise(1, 4000)),
            ("DCIM/b.jpg", noise(5, 4300)),
            ("DCIM/new.jpg", noise(3, 5000)),
        ],
    )
}

/// F10 for a copy: only the second names still that very file go, as an ordinary delete;
/// a name that is another file now, the copied file and the Archive's files stay.
#[test]
fn f10_a_copy_s_second_names_go_out_again_only_while_they_are_that_file() {
    let (archive, drive) = names_world();
    let b = bench("", &archive, &drive, &[]);
    let (job, into) = b.copy(&b.owner, json!({}));
    assert_eq!(job["linked"], 2, "{job}");
    // DCIM/b.jpg is another file now.
    std::fs::remove_file(into.join("DCIM/b.jpg")).unwrap();
    std::fs::write(into.join("DCIM/b.jpg"), noise(9, 4300)).unwrap();
    let (still, gone) = take_names_out(&b, job["id"].as_i64().unwrap());
    assert_eq!((still, gone), (1, 1));
    assert!(!into.join("DCIM/a.jpg").exists(), "the second name went");
    assert_eq!(
        std::fs::read(into.join("DCIM/b.jpg")).unwrap(),
        noise(9, 4300),
        "not touched"
    );
    assert!(into.join("DCIM/new.jpg").is_file(), "the copied file stays");
    assert_eq!(
        std::fs::read(b.place.root().join("Photos/a.jpg")).unwrap(),
        noise(1, 4000)
    );
    assert_eq!(meta(&b.place.root().join("Photos/b.jpg")).nlink(), 1);
}

/// F10 for the old-copy job (file 15 G: "the same Undo as F10").
#[test]
fn f10_an_old_copy_job_s_second_names_go_out_again_only_while_they_are_that_file() {
    let (archive, drive) = names_world();
    let b = bench("", &archive, &drive, &[]);
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let names = r.json()["id"].as_i64().unwrap();
    let done = wait_copy(&b.server, &b.owner, names);
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        meta(&into.join("DCIM/a.jpg")).ino(),
        meta(&b.place.root().join("Photos/a.jpg")).ino()
    );
    std::fs::remove_file(into.join("DCIM/a.jpg")).unwrap();
    std::fs::write(into.join("DCIM/a.jpg"), noise(8, 4000)).unwrap();
    let (still, gone) = take_names_out(&b, names);
    assert_eq!((still, gone), (1, 1));
    assert!(!into.join("DCIM/b.jpg").exists(), "the second name went");
    assert_eq!(
        std::fs::read(into.join("DCIM/a.jpg")).unwrap(),
        noise(8, 4000),
        "not touched"
    );
    assert!(into.join("DCIM/new.jpg").is_file());
    assert_eq!(
        std::fs::read(b.place.root().join("Photos/b.jpg")).unwrap(),
        noise(5, 4300)
    );
    assert_eq!(meta(&b.place.root().join("Photos/a.jpg")).nlink(), 1);
}

/// Planning AI: the folder proof reads at most 20 files at a press, then refuses with
/// COPY_FOLDER_UNPROVEN. Here only the 21st copied file is still as the copy made it.
#[test]
fn g_r3_the_folder_proof_reads_at_most_20_files() {
    let mut drive: Files = (0..21)
        .map(|i| {
            let name: &'static str = Box::leak(format!("DCIM/f{i:02}.jpg").into_boxed_str());
            (name, noise(200 + i as u64, 5000 + i))
        })
        .collect();
    drive.push(("DCIM/a.jpg", noise(1, 4000)));
    let (archive, _) = plain();
    let b = bench("", &archive, &drive, &[]);
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    as_before_the_record(&b, id);
    let copied: Vec<(Vec<u8>, i64)> = b
        .index()
        .prepare(
            "SELECT f.archive,f.size FROM drive_files f JOIN drive_copies c ON c.own_scan=f.scan
              WHERE c.id=?1 AND f.state='copied' ORDER BY f.n",
        )
        .unwrap()
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(copied.len(), 21);
    // The first 20 the proof reads are other content now (same size); the 21st is as copied.
    for (at, size) in &copied[..20] {
        let p = b.place.root().join(String::from_utf8_lossy(at).as_ref());
        std::fs::write(&p, noise(999, *size as usize)).unwrap();
    }
    let r = ask_names(&b, &b.owner, id);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        String::from_utf8_lossy(&r.body).contains("none of the files this copy copied"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(!into.join("DCIM/a.jpg").exists());
}

// ---- Backlog 19: the left-out files of an old copy, shown later ----

/// The reasons and counts the page gets for the drive's last copy.
fn not_shown(b: &Bench, id: i64) -> Vec<(String, i64)> {
    let copy = tidydrive::drives::copy_by_id(&b.index(), &tidydrive::safe::Who::Owner, id)
        .unwrap()
        .unwrap();
    copy["notShown"]
        .as_array()
        .unwrap_or_else(|| panic!("no counts per reason: {copy}"))
        .iter()
        .map(|r| {
            (
                r["why"].as_str().unwrap().to_string(),
                r["count"].as_i64().unwrap(),
            )
        })
        .collect()
}

/// An old copy with three folders: DCIM and Trip/Day got a file each, Only got none (all its
/// files were left out). `before_3a`: made before folders were written down.
fn old_copy_with_folders(before_3a: bool) -> (Bench, i64, PathBuf) {
    let same = |n: u64| noise(n, 4000);
    let b = bench(
        "",
        &[
            ("Photos/a.jpg", same(81)),
            ("Photos/b.jpg", same(82)),
            ("Photos/c.jpg", same(83)),
            ("Photos/d.jpg", same(84)),
        ],
        &[
            ("DCIM/a.jpg", same(81)),
            ("DCIM/b.jpg", same(82)),
            ("DCIM/new.jpg", noise(85, 4100)),
            ("Trip/Day/c.jpg", same(83)),
            ("Trip/Day/new.jpg", noise(86, 4200)),
            ("Only/d.jpg", same(84)),
        ],
        &[],
    );
    let (id, into) = old_copy(&b, &b.owner, json!({}));
    assert!(into.join("DCIM/new.jpg").is_file() && into.join("Trip/Day/new.jpg").is_file());
    assert!(!into.join("Only").exists());
    if before_3a {
        b.index()
            .execute("DELETE FROM drive_copy_folders WHERE copy=?1", [id])
            .unwrap();
    }
    (b, id, into)
}

fn names_done(b: &Bench, id: i64) -> Value {
    let r = ask_names(b, &b.owner, id);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let done = wait_copy(&b.server, &b.owner, r.json()["id"].as_i64().unwrap());
    assert_eq!(done["state"], "done", "{done}");
    done
}

/// 19 a: a folder of the copy that a person took away is not made again; one the copy never had
/// (it held only left-out files) is made. The page counts the files per reason (19 c).
#[test]
fn b19_a_folder_taken_away_from_an_old_copy_is_not_made_again() {
    for before_3a in [false, true] {
        let (b, id, into) = old_copy_with_folders(before_3a);
        let away = b.place.dir.path().join("away");
        std::fs::rename(into.join("DCIM"), &away).unwrap();
        names_done(&b, id);
        assert!(!into.join("DCIM").exists(), "before 3a: {before_3a}");
        for (name, archive) in [("Trip/Day/c.jpg", "c.jpg"), ("Only/d.jpg", "d.jpg")] {
            assert_eq!(
                meta(&into.join(name)).ino(),
                meta(&b.place.root().join("Photos").join(archive)).ino(),
                "{name}"
            );
        }
        let left = std::fs::read_to_string(into.join("left-out.csv")).unwrap();
        for name in ["DCIM/a.jpg", "DCIM/b.jpg"] {
            assert!(
                left.lines().any(|l| l.contains(name)
                    && l.contains("this folder of the copy was moved or removed since")),
                "{left}"
            );
        }
        assert_eq!(
            not_shown(&b, id),
            [(
                "their folder of the copy was moved or removed since".to_string(),
                2
            )]
        );
        // A folder the job itself made and a person then took away stays away too.
        std::fs::remove_dir_all(into.join("Only")).unwrap();
        b.index()
            .execute(
                "UPDATE drive_copy_links SET state='left' WHERE copy=?1 AND path LIKE '%/Only/%'",
                [id],
            )
            .unwrap();
        names_done(&b, id);
        assert!(!into.join("Only").exists() && !into.join("DCIM").exists());
    }
}

/// 19 a: another folder stands at the place of one the copy made: nothing is put into it.
#[test]
fn b19_another_folder_at_the_place_of_one_the_copy_made_gets_nothing() {
    let (b, id, into) = old_copy_with_folders(false);
    std::fs::rename(into.join("DCIM"), b.place.dir.path().join("away")).unwrap();
    std::fs::create_dir(into.join("DCIM")).unwrap();
    names_done(&b, id);
    assert_eq!(std::fs::read_dir(into.join("DCIM")).unwrap().count(), 0);
}

/// 19 b: a finished copy that can still show left-out files is not forgotten after a month
/// while its folder is there, with its list; once they are shown, or its folder is gone, it is.
#[test]
fn b19_a_copy_that_can_still_show_files_is_not_forgotten() {
    let (b, id, into) = old_copy_with_folders(false);
    let conn = b.index();
    let long_ago = tidydrive::db::now() - 60 * 86_400;
    conn.execute(
        "UPDATE drive_copies SET created=?1, finished=?1",
        [long_ago],
    )
    .unwrap();
    conn.execute("UPDATE drive_scans SET created=?1, finished=?1", [long_ago])
        .unwrap();
    let there = || -> (bool, i64) {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM drive_copies WHERE id=?1),(SELECT count(*) FROM drive_files)",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    let (_, files) = there();
    assert!(files > 0);
    tidydrive::drives::forget_now(&conn, &b.config).unwrap();
    assert_eq!(there(), (true, files), "kept with its list");
    std::fs::rename(&into, b.place.dir.path().join("away")).unwrap();
    tidydrive::drives::forget_now(&conn, &b.config).unwrap();
    assert_eq!(there(), (false, 0), "its folder is gone");
}

/// 19 b: when the list is gone all the same (an earlier version forgot it), the page says so.
#[test]
fn b19_the_page_says_when_the_list_of_an_old_copy_is_gone() {
    let (b, id, _) = old_copy_with_folders(false);
    let copy = |conn| tidydrive::drives::copy_by_id(conn, &tidydrive::safe::Who::Owner, id);
    let conn = b.index();
    assert_eq!(copy(&conn).unwrap().unwrap()["listGone"], false);
    conn.execute("DELETE FROM drive_files", []).unwrap();
    assert_eq!(copy(&conn).unwrap().unwrap()["listGone"], true);
}

/// Backlog 17 item 2: every copy from outside shows the files the Archive has as second names,
/// also into a folder that is there already, unless the person chose otherwise last time. The
/// choice is each person's own.
#[test]
fn b17_second_names_are_on_for_every_outside_copy_until_the_person_says_no() {
    let b = bench(
        "",
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Trips/Trip 2019/x.jpg", noise(9, 4100)),
            ("Kids/Asha/Album/y.jpg", noise(8, 4200)),
        ],
        &[
            ("DCIM/a.jpg", noise(1, 4000)),
            ("DCIM/new.jpg", noise(3, 5000)),
        ],
        &[],
    );
    // An older version kept "off" for a copy into a folder that was there, also when nobody
    // chose it: that is no choice of this person.
    b.index()
        .execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('drive_names:owner','0')",
            [],
        )
        .unwrap();
    let there = json!({"into": {"dir": b.dir("Trips/Trip 2019")}});
    // A folder that is there, a new one below it, and the dated one: the same.
    let below = json!({"into": {"dir": b.dir("Trips"), "new": [hex_of(b"Trip 2020")]}});
    for ask in [there.clone(), below, json!({})] {
        let plan = b.plan(&b.owner, ask);
        assert_eq!(plan["namesDefault"], true, "{plan}");
        assert_eq!(plan["names"], true, "{plan}");
        assert_eq!(plan["namesLast"], Value::Null, "{plan}");
    }
    // Pressed as it stands, into the folder that is there. No other file of the Archive has the
    // size of Photos/a.jpg, so the index holds no fingerprint of it: it is named all the same.
    let unread: bool = b
        .index()
        .query_row(
            "SELECT full_hash IS NULL FROM files WHERE name=CAST('a.jpg' AS BLOB)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(unread);
    let plan = b.plan(&b.owner, there.clone());
    let id = b.press(&b.owner, &plan);
    let job = wait_copy(&b.server, &b.owner, id);
    b.settled();
    assert_eq!(job["linked"], 1, "{job}");
    let (photos, trip) = (
        b.place.root().join("Photos/a.jpg"),
        b.place.root().join("Trips/Trip 2019/DCIM/a.jpg"),
    );
    assert_eq!(meta(&trip).ino(), meta(&photos).ino());
    // Never a second name on the drive.
    assert_eq!(meta(&b.drive.join("DCIM/a.jpg")).nlink(), 1);
    // Chosen "off" once: it stays off, whatever the folder, until chosen again.
    let _ = old_copy(&b, &b.owner, json!({}));
    for ask in [there.clone(), json!({})] {
        let plan = b.plan(&b.owner, ask);
        assert_eq!(plan["names"], false, "{plan}");
        assert_eq!(plan["namesLast"], false, "{plan}");
    }
    // Another person's choice is their own.
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(&asha, json!({"into": {"dir": b.dir("Kids/Asha/Album")}}));
    assert_eq!(plan["names"], true, "{plan}");
    assert_eq!(plan["namesLast"], Value::Null, "{plan}");
}
