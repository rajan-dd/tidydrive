//! T8 (brief 18 i, j, k; planning BT.1 1, 2, 3, 4, 6, 10): file jobs on a drive. A copy from
//! the Archive to a drive and inside one drive; a drive pulled mid-job waits as "The drive is
//! gone" and goes on when it is back and changes are allowed again; Stop of such a job; Eject
//! asks, never a dead end; a file of 4 GiB to FAT32 is left out; part-files left on a drive go
//! at its next writable mount by the rule; the two ways of knowing a probed mount are picked at
//! run time and shown. The drive is a plain folder the test build calls a mount of its own; the
//! formats' loop images are in scripts/test-drive-changes.sh. Made-up names only (file 13).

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
use safe_kit::*;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";

struct Bench {
    place: Place,
    drive: PathBuf,
    helper: FakeDrives,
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

fn bench_as(fstype: &str, first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    bench_root(fstype, "", first, fill)
}

/// A bench whose config has more lines in its `[root]` table (hidden folders, for one).
fn bench_root(
    fstype: &str,
    root_lines: &str,
    first: &[(&'static str, String)],
    fill: impl Fn(&Path),
) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    for i in 0..8 {
        place.put(&format!("Trip/{i}.jpg"), &noise(10 + i, 3000));
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(drive.join("Cam")).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", fstype)]);
    let port = free_port();
    let (path, _config) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
    );
    if !root_lines.is_empty() {
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("[root]\n", &format!("[root]\n{root_lines}\n"));
        std::fs::write(&path, text).unwrap();
    }
    let mut env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    env.extend(first.iter().cloned());
    let server = launch(&path, port, &env);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        helper,
        server,
        owner,
        path,
        port,
        env,
    }
}

fn bench(first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    bench_as("exfat", first, fill)
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn in_archive(rel: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(rel.as_bytes())})
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn plan(&self, req: Value) -> Reply {
        self.server
            .post("/api/files/plan", &self.owner, &req.to_string())
    }

    /// Plan and press; the job's id.
    fn start(&self, req: Value) -> i64 {
        let plan = self.plan(req);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        assert!(plan["problem"].as_str().unwrap_or("").is_empty(), "{plan}");
        let r = self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["job"].as_i64().expect("a copy is a job")
    }

    fn job(&self, id: i64) -> Value {
        self.server
            .get(&format!("/api/files/jobs/{id}"), &self.owner)
            .json()
    }

    fn wait_job(&self, id: i64, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..800 {
            let j = self.job(id);
            if done(&j) {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the job did not get there: {}", self.job(id));
    }

    fn wait_end(&self, id: i64) -> Value {
        self.wait_job(id, |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        })
    }

    fn history(&self) -> Vec<Value> {
        self.server.get("/api/history", &self.owner).json()["lines"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// The program has stopped at its failpoint. A test that takes the drive away at the restart
    /// waits for this first: on a slow machine the job would else find its drive gone and wait.
    fn crashed(&mut self) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn restart_after_crash(&mut self) {
        self.crashed();
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }

    /// The drive opens for changes when the helper is asked to, not before: else the worker's
    /// look could let a waiting job go on before the press, which is then rightly refused.
    fn allow_changes(&self) -> Reply {
        self.helper
            .opens
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.server.post(
            "/api/drives/allow-changes",
            &self.owner,
            &json!({"part": "sdb1"}).to_string(),
        )
    }

    fn disk(&self) -> String {
        self.server.get("/api/drives", &self.owner).json()["drives"][0]["id"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

/// (BT.1 4) Copy from the Archive to a drive, and inside one drive, through the file jobs: the
/// very bytes arrive, the job ends done, and History names the drive and its place.
#[test]
fn a_copy_from_the_archive_to_a_drive_and_inside_it() {
    let b = bench(&[], |d| put_on(d, "Cam/x.jpg", b"xxxx"));
    let id = b.start(
        json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": on_drive("Cam")}),
    );
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(),
        noise(1, 1000)
    );
    let id = b.start(json!({"action": "copy", "things": [on_drive("Cam")], "to": on_drive("")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam (2)/x.jpg")).unwrap(),
        b"xxxx"
    );
    let lines = b.history();
    let copies: Vec<&Value> = lines.iter().filter(|l| l["kind"] == "copied_to").collect();
    assert_eq!(copies.len(), 2, "{lines:?}");
    for l in copies {
        assert_eq!(l["detail"]["place"], format!("drive:{KEY}"), "{l}");
        assert!(l["text"].as_str().unwrap().contains("on Test Drive"), "{l}");
    }
    // Nothing of the Archive was touched by the copy's index step.
    assert!(b.place.root().join("Photos/a.jpg").exists());
}

/// (BT.1 4) Between two drives, and from a drive into the Archive by the file jobs, a copy is
/// refused in words (Copy to Archive does the second); nothing is changed.
#[test]
fn a_copy_from_a_drive_into_the_archive_points_to_copy_to_archive() {
    let b = bench(&[], |d| put_on(d, "Cam/x.jpg", b"xxxx"));
    let r = b.plan(
        json!({"action": "copy", "things": [on_drive("Cam/x.jpg")], "to": in_archive("Photos")}),
    );
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("Copy to Archive"), "{}", text(&r));
    assert!(text(&r).contains("Nothing was changed"), "{}", text(&r));
    assert!(!b.place.root().join("Photos/x.jpg").exists());
}

/// (k; BT.1 6) A file of 4 GiB or more is left out of a copy to FAT32 with the words, and the
/// job says so: never a plain "done". The big file is sparse: it takes no room.
#[test]
fn a_file_of_4_gib_is_left_out_of_a_copy_to_fat32() {
    let b = bench_as("vfat", &[], |_| {});
    let big = b.place.root().join("Trip/big.mov");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(1u64 << 32).unwrap();
    drop(f);
    let plan =
        b.plan(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    assert!(text(&plan).contains("4 GiB"), "{}", text(&plan));
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(said.contains("1 thing was left out"), "{job}");
    assert!(!b.drive.join("Cam/Trip/big.mov").exists());
    assert!(b.drive.join("Cam/Trip/7.jpg").exists());
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "copied_to")
        .unwrap();
    assert_eq!(line["detail"]["left"], 1, "{line}");
}

/// (T8 17) A small file going to FAT32 under an ordinary name is affected by neither of the
/// drive's limits, so the Plan says neither line.
#[test]
fn a_small_plain_file_to_fat32_has_no_limit_lines() {
    let b = bench_as("vfat", &[], |_| {});
    let plan = b.plan(
        json!({"action": "copy", "things": [in_archive("Trip/7.jpg")], "to": on_drive("Cam")}),
    );
    let t = text(&plan);
    assert!(!t.contains("4 GiB") && !t.contains("cannot hold"), "{t}");
}

/// (i; BT.1 1, 2) The drive goes away in the middle of a copy: the job waits as "The drive is
/// gone" with the Jobs page words, never holds other work (an Archive copy runs and ends),
/// Allow changes is not refused because of it, Eject asks a plain question; plugged in and
/// allowed again, the job goes on and ends done with every file there.
#[test]
fn a_drive_pulled_mid_copy_waits_and_goes_on_when_it_is_back() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_locked:400".into())], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.wait_job(id, |j| {
        j["done_files"].as_i64().unwrap_or(0) >= 1 || j["doneFiles"].as_i64().unwrap_or(0) >= 1
    });
    b.helper.set("state", json!("mounted-ro"));
    let job = b.wait_job(id, |j| j["state"] == "waiting");
    let said = job["message"].as_str().unwrap();
    assert!(
        said.contains("Waiting for Test Drive. Plug it in and allow changes, or press Stop."),
        "{job}"
    );
    // The job view says how many of the chosen things are folders (the Jobs title).
    assert_eq!(job["folders"], 1, "{job}");
    // The Drives page says it once: "is waiting", not "waits for it" (T8 R2-3).
    let list = b.server.get("/api/drives", &b.owner).json().to_string();
    assert!(
        list.contains("is waiting: allow changes to let it go on"),
        "{list}"
    );
    // Other work goes on: a copy inside the Archive runs to its end meanwhile.
    let other = b.start(
        json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": in_archive("")}),
    );
    assert_eq!(b.wait_end(other)["state"], "done");
    assert_eq!(b.job(id)["state"], "waiting");
    // Eject asks; it is never a dead end.
    let r = b.server.post(
        "/api/drives/eject",
        &b.owner,
        &json!({"disk": b.disk()}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        r.json()["ask"],
        "A copy to this drive is waiting. Eject anyway? The job keeps waiting."
    );
    // Plugged in again (read-only, as the helper mounts it), then Allow changes: not refused.
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    for i in 0..8 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/Trip/{i}.jpg"))).unwrap(),
            noise(10 + i, 3000)
        );
    }
    let left: Vec<String> = std::fs::read_dir(b.drive.join("Cam/Trip"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".tidydrive-part"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Drive safety update, ruling 2: a drive that is plugged in while a job waits may be a clone of the one it waits for: the job writes nothing on it and ends in words.
#[test]
fn a_waiting_job_never_goes_on_on_a_drive_that_may_be_another() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_locked:400".into())], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.wait_job(id, |j| {
        j["done_files"].as_i64().unwrap_or(0) >= 1 || j["doneFiles"].as_i64().unwrap_or(0) >= 1
    });
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    let had = std::fs::read_dir(b.drive.join("Cam/Trip")).unwrap().count();
    // As if it had been started on another plug-in, of a disk of another size.
    let db = rusqlite::Connection::open(b.place.dir.path().join("data/tidydrive.db")).unwrap();
    let n = db
        .execute(
            "UPDATE file_jobs SET marks=replace(replace(marks,'\"plug\":\"','\"plug\":\"other-'),'\"disk\":\"','\"disk\":\"other-') WHERE id=?1",
            [id],
        )
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(b.allow_changes().code, 200);
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(
        job["message"].as_str().unwrap().contains("cannot be sure"),
        "{job}"
    );
    assert_eq!(
        std::fs::read_dir(b.drive.join("Cam/Trip")).unwrap().count(),
        had
    );
    // Its History line is about the drive it was made for, so its Undo is refused on this one.
    let (seq, kept): (i64, String) = db
        .query_row(
            "SELECT h.seq, json_extract(h.detail,'$.driveMarks') = j.marks FROM history h JOIN file_jobs j ON j.id=?1
              WHERE json_extract(h.detail,'$.job')=?1",
            [id],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)?.to_string())),
        )
        .unwrap();
    assert_eq!(kept, "1", "the marks of the job, not of the drive here now");
    let r = b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": seq}).to_string(),
    );
    assert_ne!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("cannot be sure"), "{}", text(&r));
}

/// (i) Stop ends a job that waits for its drive: what it copied stays and is said and in
/// History, with its Undo; it is never undone blind.
#[test]
fn stop_ends_a_job_waiting_for_its_drive() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_locked:400".into())], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.wait_job(id, |j| {
        j["done_files"].as_i64().unwrap_or(0) >= 1 || j["doneFiles"].as_i64().unwrap_or(0) >= 1
    });
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    let r = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "copied_to")
        .expect("a History line for what was copied");
    assert_eq!(line["detail"]["partly"], true, "{line}");
    let copied = std::fs::read_dir(b.drive.join("Cam/Trip"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert!(copied >= 1, "what was copied stays");
}

/// (BT.1 3) A part-file a copy left on the drive (the program stopped dead while writing it)
/// goes at the next writable mount, by the rule: its exact name, its folder, no bigger than
/// planned. A file at a final name is never removed.
#[test]
fn a_part_file_left_on_a_drive_goes_at_the_next_mount() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_making:3".into())], |_| {});
    let plan = b
        .plan(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}))
        .json();
    let _ = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    // The drive is gone at the restart (the stick was pulled with the program).
    b.crashed();
    b.helper.set("state", json!("mounted-ro"));
    b.restart_after_crash();
    let parts = |b: &Bench| -> Vec<String> {
        std::fs::read_dir(b.drive.join("Cam/Trip"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".tidydrive-part"))
            .collect()
    };
    assert_eq!(parts(&b).len(), 1, "the part-file waits for the drive");
    assert!(b.drive.join("Cam/Trip/0.jpg").exists());
    let jobs = b.server.get("/api/files/jobs", &b.owner).json();
    let id = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["action"] == "copy")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    // The worker finds the job at the start, and then that its drive is away.
    b.wait_job(id, |j| j["state"] == "waiting");
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(parts(&b).is_empty(), "{:?}", parts(&b));
    for i in 0..8 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/Trip/{i}.jpg"))).unwrap(),
            noise(10 + i, 3000)
        );
    }
}

/// Planning (T8 part 1, question 3): the way a probed mount is known is picked at run time:
/// "mount id" where the kernel gives a unique one, "each hold" where it does not (forced here
/// by the test switch); GET /api/drives says which, and a copy works on both.
#[test]
fn the_mount_check_is_picked_at_run_time_and_shown() {
    for (env, word) in [
        (vec![], "mount id"),
        (
            vec![("TIDYDRIVE_NO_MOUNT_ID", "1".to_string())],
            "each hold",
        ),
    ] {
        let b = bench(&env, |_| {});
        let id = b.start(
            json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}),
        );
        assert_eq!(b.wait_end(id)["state"], "done");
        let list = b.server.get("/api/drives", &b.owner).json();
        assert_eq!(list["mountCheck"], word, "{list}");
        assert!(b.drive.join("Cam/Trip/7.jpg").exists());
    }
}

/// (l) Undo of a copy onto a drive sends what it made to the drive's own Safe Bin; the
/// Archive's things of the same names are never touched.
#[test]
fn undo_of_a_copy_on_a_drive_never_touches_the_archive() {
    let b = bench(&[], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Photos")], "to": on_drive("")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    let seq = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "copied_to")
        .unwrap()["seq"]
        .as_i64()
        .unwrap();
    let r = b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": seq}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let r = r.json();
    if let Some(job) = r["job"].as_i64() {
        b.wait_end(job);
    }
    assert!(
        b.place.root().join("Photos/a.jpg").exists(),
        "the Archive's own stays"
    );
    assert!(!b.drive.join("Photos/a.jpg").exists(), "{r}");
    assert!(b.drive.join(".tidydrive-safebin").exists());
}

fn moved_across(b: &Bench) -> Value {
    b.history()
        .into_iter()
        .find(|l| l["kind"] == "moved_across")
        .expect("a moved_across line")
}

fn undo(b: &Bench, seq: i64) -> Reply {
    b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": seq}).to_string(),
    )
}

fn files_below(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_below(&p));
            } else {
                out.push(p.display().to_string());
            }
        }
    }
    out
}

/// (j; BT.1 11) A move from a drive into the Archive: the Plan says where the space goes, with
/// the size; the copies arrive with the very bytes; the originals go to the drive's own Safe Bin
/// (never a rename across devices); one moved_across line. Its Undo puts the originals back on
/// the drive and sends the copies to the Archive's Safe Bin.
#[test]
fn a_move_from_a_drive_into_the_archive_and_its_undo() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
        put_on(d, "Cam/Roll/1.jpg", &noise(71, 2000));
        put_on(d, "Cam/Roll/2.jpg", &noise(72, 2000));
    });
    let req = json!({"action": "move", "things": [on_drive("Cam/x.jpg"), on_drive("Cam/Roll")],
                     "to": in_archive("Photos")});
    let plan = b.plan(req.clone());
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let said = text(&plan);
    // 9,000 bytes in all, the folder counted on the drive.
    assert!(
        said.contains("The originals (9.00 KB) go to Test Drive's own Safe Bin"),
        "{said}"
    );
    let id = b.start(req);
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    let root = b.place.root();
    assert_eq!(
        std::fs::read(root.join("Photos/x.jpg")).unwrap(),
        noise(70, 5000)
    );
    assert_eq!(
        std::fs::read(root.join("Photos/Roll/2.jpg")).unwrap(),
        noise(72, 2000)
    );
    assert!(!b.drive.join("Cam/x.jpg").exists());
    assert!(!b.drive.join("Cam/Roll").exists());
    let in_bin = files_below(&b.drive.join(".tidydrive-safebin"));
    assert!(
        in_bin.iter().filter(|p| p.contains("/items/")).count() >= 3,
        "{in_bin:?}"
    );
    let line = moved_across(&b);
    let t = line["text"].as_str().unwrap();
    assert!(t.contains("moved 3 files"), "{t}");
    assert!(t.contains("drive's own Safe Bin"), "{t}");
    assert_eq!(line["detail"]["fromPlace"], format!("drive:{KEY}"));
    assert_eq!(line["detail"]["toPlace"], "archive");
    assert_eq!(line["undo"]["can"], true, "{line}");
    // Undo: the originals back on the drive, the copies in the Archive's Safe Bin.
    let r = undo(&b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        std::fs::read(b.drive.join("Cam/x.jpg")).unwrap(),
        noise(70, 5000)
    );
    assert_eq!(
        std::fs::read(b.drive.join("Cam/Roll/1.jpg")).unwrap(),
        noise(71, 2000)
    );
    assert!(!root.join("Photos/x.jpg").exists());
    assert!(!root.join("Photos/Roll").exists());
    let line = moved_across(&b);
    assert_eq!(line["undo"]["can"], false, "{line}");
}

/// (j; BT.1 11) A move from the Archive to a drive: the Plan's line says the originals stay in
/// the Archive's Safe Bin, with the size; the originals go there by a Safe Bin Plan run inside
/// the job; Undo puts them back and sends the copies to the drive's own Safe Bin as a job.
#[test]
fn a_move_from_the_archive_to_a_drive_and_its_undo() {
    let b = bench(&[], |_| {});
    let req = json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")});
    let plan = b.plan(req.clone());
    assert_eq!(plan.code, 200, "{}", text(&plan));
    assert!(
        text(&plan).contains("go to the Archive's Safe Bin once their copies are checked"),
        "{}",
        text(&plan)
    );
    let id = b.start(req);
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    let root = b.place.root();
    assert!(!root.join("Trip").exists());
    for i in 0..8 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/Trip/{i}.jpg"))).unwrap(),
            noise(10 + i, 3000)
        );
    }
    let bin = b.server.get("/api/safebin", &b.owner).json();
    assert!(bin.to_string().contains("Trip"), "{bin}");
    let line = moved_across(&b);
    assert!(
        line["text"]
            .as_str()
            .unwrap()
            .contains("Archive's Safe Bin"),
        "{line}"
    );
    assert_eq!(line["undo"]["can"], true, "{line}");
    let r = undo(&b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    if let Some(job) = r.json()["job"].as_i64() {
        assert_eq!(b.wait_end(job)["state"], "done");
    }
    assert_eq!(
        std::fs::read(root.join("Trip/3.jpg")).unwrap(),
        noise(13, 3000)
    );
    assert!(!b.drive.join("Cam/Trip").exists());
    let in_bin = files_below(&b.drive.join(".tidydrive-safebin"));
    assert!(in_bin.iter().any(|p| p.contains("/items/")), "{in_bin:?}");
}

/// A file that comes into a folder, or changes in it, after its copy was checked and before the
/// originals go to the Safe Bin: the drive does not have it, so the folder stays and that is
/// said; the other folder goes (ruling CK, B2 and B3).
#[test]
fn a_file_new_or_changed_after_the_check_of_a_move_keeps_its_folder() {
    for file in ["Trip/late.jpg", "Trip/0.jpg"] {
        let b = bench(&[("TIDYDRIVE_SLOW", "across_plan:2500".into())], |_| {});
        let id = b.start(json!({"action": "move",
            "things": [in_archive("Trip"), in_archive("Photos")], "to": on_drive("Cam")}));
        b.wait_job(id, |j| j["step"] == "bin");
        // The check of so few files is over long before the wait that follows it.
        std::thread::sleep(Duration::from_millis(1200));
        b.place.put(file, &noise(77, 3000));
        let job = b.wait_end(id);
        let root = b.place.root();
        assert_eq!(
            std::fs::read(root.join(file)).ok(),
            Some(noise(77, 3000)),
            "{file}: {job}"
        );
        assert!(root.join("Trip/1.jpg").exists(), "{job}");
        assert!(!root.join("Photos").exists(), "{job}");
        let said = format!("{job} {}", moved_across(&b));
        assert!(
            said.contains("something new is in it, or it changed"),
            "{said}"
        );
    }
}

/// A move from the Archive to a drive that a stop of the program cut just before the first
/// original went: the program is off, and its Safe Bin batch is there and holds nothing.
fn cut_before_the_first_original() -> Bench {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "journal_write:1".into())], |_| {});
    let plan =
        b.plan(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    let plan = plan.json();
    let _ = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.crashed();
    assert!(b.drive.join("Cam/Trip/7.jpg").exists());
    assert!(b.place.root().join("Trip/7.jpg").exists());
    b
}

/// Its Undo takes only the copies away, and says truly where the originals are: "still in" when
/// none of them ever moved, "back in" when one was put back (by a press before or by hand).
fn undo_takes_only_the_copies(b: &Bench, originals: &str) {
    let line = moved_across(b);
    let r = undo(b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    let said = format!("The originals are {originals} ");
    assert!(text(&r).contains(&said), "{said}: {}", text(&r));
    if let Some(id) = r.json()["job"].as_i64() {
        assert_eq!(b.wait_end(id)["state"], "done");
    }
    assert!(!b.drive.join("Cam/Trip").exists());
    for i in 0..8 {
        let one = b.place.root().join(format!("Trip/{i}.jpg"));
        assert_eq!(std::fs::read(one).unwrap(), noise(10 + i, 3000));
    }
}

#[test]
fn a_move_cut_before_any_original_went_has_no_batch_and_can_be_undone() {
    let mut b = cut_before_the_first_original();
    b.restart_after_crash();
    let id = b.server.get("/api/files/jobs", &b.owner).json()["jobs"][0]["id"].clone();
    b.wait_end(id.as_i64().unwrap());
    let line = moved_across(&b);
    assert!(line["detail"]["batch"].is_null(), "{line}");
    let said = line["text"].as_str().unwrap();
    assert!(
        said.contains("The originals stayed where they were"),
        "{said}"
    );
    undo_takes_only_the_copies(&b, "still in");
}

/// The line was written while the batch could not be read: Undo asks the batch at the press.
#[test]
fn undo_of_a_cut_move_decides_from_the_batch_at_the_press() {
    use std::os::unix::fs::PermissionsExt;
    let mut b = cut_before_the_first_original();
    let bin = b.place.root().join(".tidydrive-safebin");
    let mode = |m| std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0);
    b.restart_after_crash();
    let id = b.server.get("/api/files/jobs", &b.owner).json()["jobs"][0]["id"].clone();
    let r = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    b.wait_end(id.as_i64().unwrap());
    let line = moved_across(&b);
    assert!(line["detail"]["batch"].is_string(), "{line}");
    let r = undo(&b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("Try again later"), "{}", text(&r));
    mode(0o700);
    undo_takes_only_the_copies(&b, "still in");
}

/// The one Undo of a move is refused: the words name `one`, and no copy goes.
fn undo_keeps_the_copies(b: &Bench, copies: &Path, one: &str, why: &str) {
    let many = files_below(copies).len();
    let r = undo(b, moved_across(b)["seq"].as_i64().unwrap());
    if let Some(id) = r.json()["job"].as_i64() {
        b.wait_end(id);
    }
    assert_eq!(files_below(copies).len(), many, "{}", text(&r));
    assert_eq!(r.code, 409, "{}", text(&r));
    for word in [one, why, "Nothing was changed"] {
        assert!(text(&r).contains(word), "{word}: {}", text(&r));
    }
}

/// Of an original that is another file now than the one copied.
const CHANGED: &str = "is not the file that was copied any more";

/// (Review S1) The originals stayed, and one of them was changed or deleted since: its copy may be
/// the only one, so Undo takes none. With the original back as it was, the same Undo ends.
#[test]
fn undo_of_a_move_whose_originals_stayed_looks_at_each_of_them() {
    let mut b = cut_before_the_first_original();
    b.restart_after_crash();
    let id = b.server.get("/api/files/jobs", &b.owner).json()["jobs"][0]["id"].clone();
    b.wait_end(id.as_i64().unwrap());
    let one = b.place.root().join("Trip/3.jpg");
    let kept = b.place.root().join("Photos/kept.jpg");
    let copies = b.drive.join("Cam/Trip");
    std::fs::rename(&one, &kept).unwrap();
    let gone = "is not there any more";
    undo_keeps_the_copies(&b, &copies, "its original, Trip > 3.jpg,", gone);
    std::fs::write(&one, noise(99, 3000)).unwrap();
    undo_keeps_the_copies(&b, &copies, "its original, Trip > 3.jpg,", CHANGED);
    std::fs::rename(&kept, &one).unwrap();
    undo_takes_only_the_copies(&b, "still in");
}

/// (Review S1) After the stop the original is neither in its place nor in the Safe Bin: History
/// does not say that it stayed, and Undo keeps the copies until it is there again.
#[test]
fn a_cut_move_whose_original_is_gone_keeps_the_copies() {
    let mut b = cut_before_the_first_original();
    let (trip, aside) = (
        b.place.root().join("Trip"),
        b.place.root().join("Photos/Aside"),
    );
    std::fs::rename(&trip, &aside).unwrap();
    b.restart_after_crash();
    let id = b.server.get("/api/files/jobs", &b.owner).json()["jobs"][0]["id"].clone();
    b.wait_end(id.as_i64().unwrap());
    let line = moved_across(&b);
    let said = line["text"].as_str().unwrap();
    assert!(!said.contains("stayed where they were"), "{said}");
    assert!(
        said.contains("Trip: after a restart it was found neither in its place nor"),
        "{said}"
    );
    let copies = b.drive.join("Cam/Trip");
    undo_keeps_the_copies(&b, &copies, "its original, Trip,", "is not there any more");
    std::fs::rename(&aside, &trip).unwrap();
    undo_takes_only_the_copies(&b, "back in");
}

/// (Review S2) One of two originals was deleted for good in the drive's Safe Bin: Undo puts the
/// other back and takes its copy; the copy of the deleted one stays, also at a second press.
#[test]
fn undo_of_a_move_keeps_the_copy_when_its_original_was_deleted_for_good() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
        put_on(d, "Cam/y.jpg", &noise(71, 5000));
    });
    let id = b.start(json!({"action": "move",
        "things": [on_drive("Cam/x.jpg"), on_drive("Cam/y.jpg")], "to": in_archive("Photos")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    let page = b.server.get("/api/safebin", &b.owner).json();
    let row = (page["drives"][0]["rows"].as_array().unwrap().iter())
        .find(|r| r.to_string().contains("x.jpg"))
        .unwrap();
    let r = b.server.post(
        "/api/safebin/delete-shown",
        &b.owner,
        &json!({"batch": row["batch"], "n": row["n"], "place": format!("bin:{KEY}"),
                "mark": page["drives"][0]["mark"], "typed": "delete for good"})
        .to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let seq = moved_across(&b)["seq"].as_i64().unwrap();
    let r = undo(&b, seq);
    let photos = b.place.root().join("Photos");
    assert!(photos.join("x.jpg").exists(), "{}", text(&r));
    assert!(!photos.join("y.jpg").exists(), "{}", text(&r));
    assert_eq!(
        std::fs::read(b.drive.join("Cam/y.jpg")).unwrap(),
        noise(71, 5000)
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    for word in [
        "Undone in part: Photos > x.jpg stays where it is",
        "Cam > x.jpg, was deleted for good, so this copy may be the only one",
    ] {
        assert!(text(&r).contains(word), "{word}: {}", text(&r));
    }
    // The drive's batch went with its last item, so the next press cannot say more than this.
    undo_keeps_the_copies(
        &b,
        &photos,
        "its original, Cam > x.jpg,",
        "is not there any more",
    );
}

/// The Archive's originals: one put back by hand before the Undo is no reason to press twice; one
/// deleted for good keeps its own copy, and the words do not say to press again.
#[test]
fn undo_of_a_move_from_the_archive_with_a_part_put_back_or_deleted() {
    for (deleted, path) in [(false, "put-back"), (true, "delete-now")] {
        let b = bench(&[], |_| {});
        let id = b.start(json!({"action": "move",
            "things": [in_archive("Trip/0.jpg"), in_archive("Trip/1.jpg")], "to": on_drive("Cam")}));
        assert_eq!(b.wait_end(id)["state"], "done");
        let line = moved_across(&b);
        let batch = &line["detail"]["batch"];
        let n = (0..2)
            .find(|n| line["detail"]["binned"][*n] == json!(hex_of(b"Trip/0.jpg")))
            .unwrap();
        let words = b.server.get(
            &format!("/api/safebin/delete-words/{}/{n}", batch.as_str().unwrap()),
            &b.owner,
        );
        let r = b.server.post(
            &format!("/api/safebin/{path}"),
            &b.owner,
            &json!({"batch": batch, "n": n, "typed": words.json()["words"]}).to_string(),
        );
        assert_eq!(r.code, 200, "{path}: {}", text(&r));
        let r = undo(&b, line["seq"].as_i64().unwrap());
        assert_eq!(r.code, 200, "{path}: {}", text(&r));
        if let Some(id) = r.json()["job"].as_i64() {
            b.wait_end(id);
        }
        assert!(b.place.root().join("Trip/1.jpg").exists());
        for one in ["0.jpg", "1.jpg"] {
            let copy = b.drive.join("Cam").join(one);
            let stays = deleted && one == "0.jpg";
            assert_eq!(copy.exists(), stays, "{path} {one}: {}", text(&r));
        }
        if deleted {
            assert!(
                text(&r).contains(
                    "Trip > 0.jpg, was deleted for good, so this copy may be the only one"
                ),
                "{}",
                text(&r)
            );
            assert!(!text(&r).contains("pressed again"), "{}", text(&r));
        }
    }
}

/// One original was put back by hand before the Undo and may not be saved: the copies stay, also
/// when the Undo itself puts the other one back.
#[test]
fn undo_of_a_move_asks_also_of_an_original_put_back_before() {
    let b = bench(&fail_sync("put_back_rename"), |_| {});
    let id = b.start(json!({"action": "move",
        "things": [in_archive("Trip/0.jpg"), in_archive("Trip/1.jpg")], "to": on_drive("Cam")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    let line = moved_across(&b);
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": line["detail"]["batch"], "n": 0}).to_string(),
    );
    assert!(text(&r).contains("may not be saved"), "{}", text(&r));
    let r = undo(&b, line["seq"].as_i64().unwrap());
    if let Some(id) = r.json()["job"].as_i64() {
        b.wait_end(id);
    }
    assert!(text(&r).contains("may not be saved"), "{}", text(&r));
    for one in ["0.jpg", "1.jpg"] {
        assert!(b.place.root().join("Trip").join(one).exists());
        assert!(b.drive.join("Cam").join(one).exists(), "{}", text(&r));
    }
}

/// A stop of the program cuts an Undo as it puts the originals back: pressed again it ends.
#[test]
fn an_undo_of_a_move_cut_half_way_ends_at_the_next_press() {
    let mut b = bench(&[], |_| {});
    let id =
        b.start(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    let seq = moved_across(&b)["seq"].as_i64().unwrap();
    b.server.child.kill().unwrap();
    b.env
        .push(("TIDYDRIVE_FAILPOINT", "after_put_back_rename:1".into()));
    b.restart_after_crash();
    // The program stops before it answers.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| undo(&b, seq)));
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    assert!(b.drive.join("Cam/Trip/7.jpg").exists());
    undo_takes_only_the_copies(&b, "back in");
}

/// (j, l) Undo of a move across while its drive is away: refused in words, nothing changed.
#[test]
fn undo_of_a_move_across_is_refused_while_the_drive_is_away() {
    let b = bench(&[], |d| put_on(d, "Cam/x.jpg", &noise(70, 5000)));
    let id = b.start(
        json!({"action": "move", "things": [on_drive("Cam/x.jpg")], "to": in_archive("Photos")}),
    );
    assert_eq!(b.wait_end(id)["state"], "done");
    let seq = moved_across(&b)["seq"].as_i64().unwrap();
    b.helper.set("state", json!("unmounted"));
    let r = undo(&b, seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("Test Drive is away or not open for changes, so this move cannot be undone now. Nothing was changed."),
        "{}",
        text(&r)
    );
    assert!(b.place.root().join("Photos/x.jpg").exists());
    assert_eq!(moved_across(&b)["undo"]["can"], false);
}

/// (j: M7) A source that changed after its copy was checked is never sent to the Safe Bin as
/// moved: the program stops dead before the bin step, the file is changed, and at the restart
/// the job reads it again, keeps it where it is and says why.
#[test]
fn a_source_changed_after_the_copy_stays_where_it_is() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_bin:1".into())], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
        put_on(d, "Cam/y.jpg", &noise(73, 5000));
    });
    let plan = b
        .plan(
            json!({"action": "move", "things": [on_drive("Cam/x.jpg"), on_drive("Cam/y.jpg")],
                     "to": in_archive("Photos")}),
        )
        .json();
    let _ = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    // The stick is out at the restart, so the job waits; meanwhile the source changes (same
    // size, other bytes), then the stick is back.
    b.crashed();
    b.helper.set("state", json!("mounted-ro"));
    b.restart_after_crash();
    std::fs::write(b.drive.join("Cam/x.jpg"), noise(99, 5000)).unwrap();
    let jobs = b.server.get("/api/files/jobs", &b.owner).json();
    let id = jobs["jobs"][0]["id"].as_i64().unwrap();
    // While the job still runs, the press is rightly refused: it waits for its drive first.
    b.wait_job(id, |j| j["state"] == "waiting");
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam/x.jpg")).unwrap(),
        noise(99, 5000)
    );
    assert!(!b.drive.join("Cam/y.jpg").exists());
    let t = moved_across(&b)["text"].as_str().unwrap().to_string();
    assert!(t.contains("x.jpg stayed where it was"), "{t}");
    assert!(t.contains("changed after it was copied"), "{t}");
}

/// (i, j, o) The drive is pulled after the copy and before the originals move: the job waits
/// as "The drive is gone"; nothing of the drive went to a bin; plugged in and allowed again, it
/// goes on, checks again and ends done.
#[test]
fn a_drive_pulled_mid_move_waits_and_goes_on() {
    // The pause outlasts the helper answer a job step may use (2 s).
    let b = bench(&[("TIDYDRIVE_SLOW", "across_bin:3500".into())], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
    });
    let id = b.start(
        json!({"action": "move", "things": [on_drive("Cam/x.jpg")], "to": in_archive("Photos")}),
    );
    b.wait_job(id, |j| j["step"] == "bin");
    b.helper.set("state", json!("mounted-ro"));
    let job = b.wait_job(id, |j| j["state"] == "waiting");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("The drive is gone. Waiting for Test Drive."),
        "{job}"
    );
    assert!(b.drive.join("Cam/x.jpg").exists());
    assert!(b.place.root().join("Photos/x.jpg").exists());
    // Eject asks, naming the kind and the direction (planning, part 2 ruling 3).
    let r = b.server.post(
        "/api/drives/eject",
        &b.owner,
        &json!({"disk": b.disk()}).to_string(),
    );
    assert_eq!(
        r.json()["ask"],
        "A move from this drive is waiting. Eject anyway? The job keeps waiting."
    );
    // Plugged in and open for changes again.
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{} {}", text(&r), b.job(id));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.drive.join("Cam/x.jpg").exists());
    assert_eq!(
        moved_across(&b)["detail"]["binned"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// Planning, part 2 rulings 1 and 3: Read-only of a drive a job waits for is refused with
/// words that name the job and say how to go on; Stop, then Read-only works. Never a dead end.
#[test]
fn read_only_while_a_job_waits_says_how_to_go_on_and_works_after_stop() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_locked:400".into())], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.wait_job(id, |j| j["doneFiles"].as_i64().unwrap_or(0) >= 1);
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    let read_only = || {
        b.server.post(
            "/api/drives/read-only",
            &b.owner,
            &json!({"part": "sdb1"}).to_string(),
        )
    };
    let r = read_only();
    assert_eq!(r.code, 409, "{}", text(&r));
    assert_eq!(
        r.json()["error"],
        "A copy to this drive is waiting. Let it finish or press Stop on the Jobs page, then make it read-only."
    );
    let r = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.wait_end(id)["state"], "stopped");
    let r = read_only();
    assert_eq!(r.code, 200, "{}", text(&r));
}

fn upload_file(name: &str, size: usize) -> Value {
    json!({"name": hex_of(name.as_bytes()), "size": size})
}

impl Bench {
    /// An upload's Plan into `to` on the drive, pressed: the job's id.
    fn start_upload(&self, files: Value, to: &str) -> i64 {
        let r = self.plan(json!({"action": "upload", "to": on_drive(to), "files": files}));
        assert_eq!(r.code, 200, "{}", text(&r));
        let p = r.json();
        assert_eq!(p["problem"], "", "{p}");
        let run = self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
        );
        assert_eq!(run.code, 200, "{}", text(&run));
        p["id"].as_i64().unwrap()
    }

    /// One file of an upload; None when the program went away before it answered.
    fn send(&self, job: i64, n: usize, body: &[u8]) -> Option<Reply> {
        use std::io::{Read, Write};
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let host = self.server.host();
        let head = format!(
            "POST /api/files/upload?job={job}&n={n}&size={}&mtime=1700000000000 HTTP/1.1\r\n\
             Connection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\n\
             Cookie: {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
            body.len(),
            self.owner,
            body.len()
        );
        s.write_all(head.as_bytes()).ok()?;
        let _ = s.write_all(body);
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all);
        let at = all.windows(4).position(|x| x == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&all[..at]).into_owned();
        let code = head.split(' ').nth(1)?.parse().ok()?;
        Some(Reply {
            code,
            head,
            body: all[at + 4..].to_vec(),
        })
    }
}

/// (n) An upload into a folder of a drive (owner only, as every change on a drive): the bytes
/// arrive on the drive, the job ends by its rule, History names the drive, and Undo sends what
/// arrived to the drive's own Safe Bin; nothing of the Archive is touched.
#[test]
fn an_upload_to_a_drive_and_its_undo() {
    let b = bench(&[], |_| {});
    let (x, y) = (noise(80, 3000), noise(81, 4000));
    let job = b.start_upload(
        json!([upload_file("x.jpg", x.len()), upload_file("y.jpg", y.len())]),
        "Cam",
    );
    for (n, data) in [(0usize, &x), (1, &y)] {
        let r = b.send(job, n, data).expect("an answer");
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    let j = b.wait_end(job);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(std::fs::read(b.drive.join("Cam/x.jpg")).unwrap(), x);
    assert_eq!(std::fs::read(b.drive.join("Cam/y.jpg")).unwrap(), y);
    assert!(!b.place.root().join("Cam").exists());
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "uploaded")
        .unwrap();
    assert!(
        line["text"].as_str().unwrap().contains("on Test Drive"),
        "{line}"
    );
    assert_eq!(line["detail"]["place"], format!("drive:{KEY}"));
    let r = undo(&b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    if let Some(j) = r.json()["job"].as_i64() {
        assert_eq!(b.wait_end(j)["state"], "done");
    }
    assert!(!b.drive.join("Cam/x.jpg").exists());
    let in_bin = files_below(&b.drive.join(".tidydrive-safebin"));
    assert!(
        in_bin.iter().filter(|p| p.contains("/items/")).count() >= 2,
        "{in_bin:?}"
    );
}

/// (n; BT.1 5) The drive is pulled in the middle of an upload: the upload ends stopped with
/// "The drive is gone"; the whole, checked file that arrived before stays and is in History
/// with its Undo.
#[test]
fn an_upload_whose_drive_is_pulled_ends_stopped_with_the_drive_gone() {
    let b = bench(&[], |_| {});
    let (x, y) = (noise(80, 3000), noise(81, 4000));
    let job = b.start_upload(
        json!([upload_file("x.jpg", x.len()), upload_file("y.jpg", y.len())]),
        "Cam",
    );
    let r = b.send(job, 0, &x).expect("an answer");
    assert_eq!(r.code, 200, "{}", text(&r));
    b.helper.set("state", json!("mounted-ro"));
    // (The helper's answer may be up to 2 s old for a job's step.)
    std::thread::sleep(Duration::from_millis(2100));
    let r = b.send(job, 1, &y).expect("an answer");
    assert_ne!(r.code, 200, "{}", text(&r));
    let j = b.wait_end(job);
    assert_eq!(j["state"], "stopped", "{j}");
    let said = j["message"].as_str().unwrap();
    assert!(said.contains("The drive is gone"), "{j}");
    assert!(said.contains("uploaded 1 file"), "{j}");
    assert_eq!(std::fs::read(b.drive.join("Cam/x.jpg")).unwrap(), x);
    assert!(!b.drive.join("Cam/y.jpg").exists());
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "uploaded")
        .unwrap();
    assert_eq!(line["detail"]["files"], 1, "{line}");
    assert_eq!(
        line["detail"]["items"].as_array().unwrap().len(),
        1,
        "{line}"
    );
}

/// Group 3 safety SHOULD 2 (BR), fixed where T8 touches upload's end: the program is stopped
/// dead right after a file got its name and before that was written down. At the next start the
/// file is whole, and it is in the upload's History line and its Undo. (Into a drive here; the
/// same end serves the Archive.)
#[test]
fn a_file_named_just_before_a_kill_is_in_history_and_undo() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "upload_named_file:1".into())],
        |_| {},
    );
    let x = noise(80, 3000);
    let job = b.start_upload(json!([upload_file("x.jpg", x.len())]), "Cam");
    let _ = b.send(job, 0, &x);
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    b.allow_changes();
    let j = b.wait_end(job);
    assert_eq!(j["state"], "stopped", "{j}");
    assert_eq!(std::fs::read(b.drive.join("Cam/x.jpg")).unwrap(), x);
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "uploaded")
        .unwrap();
    assert_eq!(line["detail"]["files"], 1, "{line}");
    assert_eq!(line["undo"]["can"], true, "{line}");
    let r = undo(&b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    if let Some(j) = r.json()["job"].as_i64() {
        assert_eq!(b.wait_end(j)["state"], "done");
    }
    assert!(!b.drive.join("Cam/x.jpg").exists());
}

/// BT.1 3, for folders (the gap part 2 left): a part-folder a copy onto the drive was making when
/// the program stopped dead stays while the drive is away (the job is stopped meanwhile, so it
/// never takes it back itself) and is taken away at the next writable mount, empty and by its
/// exact journaled name, on the drive's device; nothing at a final name is touched.
#[test]
fn a_part_folder_left_on_a_drive_goes_at_the_next_mount() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "copy_folder:1".into())], |_| {});
    let plan = b
        .plan(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}))
        .json();
    let _ = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.crashed();
    b.helper.set("state", json!("mounted-ro"));
    b.restart_after_crash();
    let parts = |b: &Bench| -> Vec<String> {
        std::fs::read_dir(b.drive.join("Cam"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".tidydrive-part"))
            .collect()
    };
    assert_eq!(parts(&b).len(), 1, "the part-folder waits for the drive");
    let jobs = b.server.get("/api/files/jobs", &b.owner).json();
    let id = jobs["jobs"][0]["id"].as_i64().unwrap();
    b.wait_job(id, |j| j["state"] == "waiting");
    let r = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.wait_end(id)["state"], "stopped");
    assert_eq!(
        parts(&b).len(),
        1,
        "never taken away while the drive is not proven"
    );
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(parts(&b).is_empty(), "{:?}", parts(&b));
    assert!(b.drive.join("Cam").is_dir());
}

// ---------------------------------------------------------------------------------------------
// Planning, T8 part 4, question A: a job that waits for its drive is a `planned` row with
// `result.away` and an expiry long past, so the older program (pkg-fbdd518) never runs it from
// its worker or its start, and refuses to press it; this program reads it as waiting.

fn db_of(b: &Bench) -> rusqlite::Connection {
    rusqlite::Connection::open(b.place.dir.path().join("data/tidydrive.db")).unwrap()
}

fn raw_row(b: &Bench, id: i64) -> (String, i64, String) {
    db_of(b)
        .query_row(
            "SELECT state,expires,result FROM file_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

/// The checks of ruling A on a job waiting for its drive, then the drive back.
fn waits_as_a_plan_past_its_hour(b: &Bench, id: i64) {
    let job = b.wait_job(id, |j| j["state"] == "waiting");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("The drive is gone. Waiting for Test Drive."),
        "{job}"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (state, expires, result) = raw_row(b, id);
    assert_eq!(state, "planned", "the row is a planned row");
    assert!(expires < now - 3600, "its expiry is long past: {expires}");
    assert!(result.contains("\"away\""), "{result}");
    // The row names its drive (ruling A c; code review round 1 MUST 3): the busy check of a
    // deploy or undo reads this name.
    let away: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(away["away"]["name"], "Test Drive", "{result}");
    // The older program clears Plans past their hour when it makes a Plan: this one stays.
    let gone = db_of(b)
        .execute(
            "DELETE FROM file_jobs WHERE state='planned' AND expires<?1",
            [now],
        )
        .unwrap();
    assert_eq!(gone, 0, "the row was cleared");
    assert_eq!(raw_row(b, id).0, "planned");
    // A new Plan in this program does not clear it either.
    let p = b.plan(
        json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": in_archive("")}),
    );
    assert_eq!(p.code, 200, "{}", text(&p));
    assert_eq!(raw_row(b, id).0, "planned");
    // Pressing it as a Plan is refused, and changes nothing.
    let before = raw_row(b, id);
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": id, "confirm": job["button"]}).to_string(),
    );
    assert_ne!(r.code, 200, "{}", text(&r));
    assert_eq!(raw_row(b, id), before);
    let r = b.server.post(
        "/api/cleanup/run",
        &b.owner,
        &json!({"plan": format!("drive-{id}"), "confirm": job["button"], "typed": "MOVE"})
            .to_string(),
    );
    assert_ne!(r.code, 200, "{}", text(&r));
    assert_eq!(raw_row(b, id), before);
    // The Jobs list shows it, waiting.
    let list = b.server.get("/api/files/jobs", &b.owner).json();
    let row = list["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id)
        .cloned()
        .expect("the waiting job is listed");
    assert_eq!(row["state"], "waiting", "{row}");
    // Eject asks, as for any job waiting for its drive.
    let r = b.server.post(
        "/api/drives/eject",
        &b.owner,
        &json!({"disk": b.disk()}).to_string(),
    );
    assert!(
        r.json()["ask"]
            .as_str()
            .unwrap_or("")
            .ends_with("is waiting. Eject anyway? The job keeps waiting."),
        "{}",
        text(&r)
    );
    // The drive back: the job goes on and ends done.
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{} {}", text(&r), b.job(id));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
}

#[test]
fn a_copy_waiting_for_its_drive_is_a_plan_past_its_hour() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_locked:400".into())], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.wait_job(id, |j| j["doneFiles"].as_i64().unwrap_or(0) >= 1);
    b.helper.set("state", json!("mounted-ro"));
    waits_as_a_plan_past_its_hour(&b, id);
    for i in 0..8 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/Trip/{i}.jpg"))).unwrap(),
            noise(10 + i, 3000)
        );
    }
}

/// Drive safety update, ruling 2: a job of the version before waits for a drive by its number
/// alone. A clone has the same number, so it never goes on by itself: it ends stopped, in words.
#[test]
fn a_job_waiting_for_a_drive_by_its_number_alone_ends_stopped() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_locked:400".into())], |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.wait_job(id, |j| j["doneFiles"].as_i64().unwrap_or(0) >= 1);
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    let there = files_below(&b.drive).len();
    db_of(&b)
        .execute(
            "UPDATE file_jobs SET drive_to='7e57d71e', place_to='drive:7e57d71e',
                    result=json_set(result,'$.away.key','7e57d71e') WHERE id=?1",
            [id],
        )
        .unwrap();
    b.helper.set("state", json!("mounted-rw"));
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_job(id, |j| j["state"] == "stopped" || j["state"] == "done");
    assert_eq!(job["state"], "stopped", "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(said.contains("knew only by its number"), "{job}");
    assert!(
        files_below(&b.drive).len() <= there,
        "nothing more was copied"
    );
}

#[test]
fn a_move_waiting_for_its_drive_is_a_plan_past_its_hour() {
    let b = bench(&[("TIDYDRIVE_SLOW", "across_bin:3500".into())], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
    });
    let id = b.start(
        json!({"action": "move", "things": [on_drive("Cam/x.jpg")], "to": in_archive("Photos")}),
    );
    b.wait_job(id, |j| j["step"] == "bin");
    b.helper.set("state", json!("mounted-ro"));
    waits_as_a_plan_past_its_hour(&b, id);
    assert!(!b.drive.join("Cam/x.jpg").exists());
    assert_eq!(
        std::fs::read(b.place.root().join("Photos/x.jpg")).unwrap(),
        noise(70, 5000)
    );
}

#[test]
fn a_delete_waiting_for_its_drive_is_a_plan_past_its_hour() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_move:3000".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    let plan = b
        .server
        .post(
            "/api/cleanup/plan",
            &b.owner,
            &json!({"ask": {"kind": "things", "things": [on_drive("Cam/a.jpg"), on_drive("Cam/b.jpg")]}, "days": 30})
                .to_string(),
        )
        .json();
    let r = b.server.post(
        "/api/cleanup/run",
        &b.owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let id = r.json()["job"].as_i64().unwrap();
    b.wait_job(id, |j| j["step"] == "bin");
    std::thread::sleep(Duration::from_millis(700));
    b.helper.set("state", json!("mounted-ro"));
    waits_as_a_plan_past_its_hour(&b, id);
    assert!(!b.drive.join("Cam/a.jpg").exists());
    assert!(!b.drive.join("Cam/b.jpg").exists());
}

// ---------------------------------------------------------------------------------------------
// Planning, T8 part 4, question B: a read or write error (EIO) on a drive that is still listed:
// one probe again; when it passes the job goes on once; when the probe fails or the error comes
// again the job ends stopped (never waiting), in words, and what was finished stays, in History
// and its Undo. (The real error: scripts/test-drive-changes.sh, a device-mapper "error" table
// switched in mid-read and mid-write over a loop image.)

const IO_WORDS: &str =
    "The drive gave read or write errors. Finished files are kept; check the drive.";

fn part_files_below(dir: &Path) -> Vec<String> {
    files_below(dir)
        .into_iter()
        .filter(|n| n.contains(".tidydrive-part"))
        .collect()
}

#[test]
fn one_write_error_on_a_drive_probes_it_again_and_the_copy_goes_on() {
    let b = bench(
        &[("TIDYDRIVE_FAILSTEP", "files_write_eio:3".into())],
        |_| {},
    );
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    for i in 0..8 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/Trip/{i}.jpg"))).unwrap(),
            noise(10 + i, 3000)
        );
    }
    assert!(part_files_below(&b.drive).is_empty());
    // The error was heard (the job's journal), not missed.
    let journal =
        std::fs::read_to_string(b.place.dir.path().join(format!("data/jobs/{id}.log"))).unwrap();
    assert!(journal.contains("\"io_error\""), "{journal}");
}

#[test]
fn write_errors_that_come_again_stop_the_copy_in_words() {
    let b = bench(
        &[("TIDYDRIVE_FAILSTEP", "files_write_eio:3+".into())],
        |_| {},
    );
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(job["message"].as_str().unwrap().contains(IO_WORDS), "{job}");
    // The finished files stay, whole, in History with their Undo.
    let made: Vec<String> = files_below(&b.drive.join("Cam/Trip"))
        .into_iter()
        .filter(|n| !n.contains(".tidydrive-part"))
        .collect();
    assert_eq!(made.len(), 2, "{made:?}");
    for i in 0..2 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/Trip/{i}.jpg"))).unwrap(),
            noise(10 + i, 3000)
        );
    }
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "copied_to")
        .expect("a History line for what was copied");
    assert_eq!(line["detail"]["partly"], true, "{line}");
    assert_eq!(job["canUndo"], true, "{job}");
    assert!(part_files_below(&b.drive).is_empty());
}

#[test]
fn a_drive_that_fails_its_probe_after_an_error_stops_the_job() {
    // The hook fails only the probe made again after the error (not "the 2nd probe" by
    // number), so this runs the same with and without a unique mount id (code review round 2
    // SHOULD R2-1, made a MUST of round 2 by planning).
    let b = bench(
        &[(
            "TIDYDRIVE_FAILSTEP",
            "files_write_eio:3,drive_probe_again_fail:1+".into(),
        )],
        |_| {},
    );
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(job["message"].as_str().unwrap().contains(IO_WORDS), "{job}");
    let changes = || {
        let drives = b.server.get("/api/drives", &b.owner).json();
        drives["drives"][0]["parts"][0]["changes"].clone()
    };
    assert_eq!(changes(), "unsafe");
    // The drive stays unsafe until the owner allows changes again: a later change of the drive
    // never runs on a passing probe alone (DEPLOY-t8-lines.md).
    let list = b.server.get("/api/drives", &b.owner).json();
    let mark = list["drives"][0]["parts"][0]["mark"].clone();
    assert!(mark.is_object(), "{list}");
    let r = b.server.post(
        "/api/safebin/empty-shown",
        &b.owner,
        &json!({"place": format!("bin:{KEY}"), "typed": "delete for good", "shown": [], "mark": mark.to_string()})
            .to_string(),
    );
    assert_ne!(r.code, 200, "{}", text(&r));
    assert!(
        text(&r).contains("cannot be changed safely"),
        "{}",
        text(&r)
    );
    assert_eq!(changes(), "unsafe");
    let r =
        b.plan(json!({"action": "copy", "things": [in_archive("Photos")], "to": on_drive("Cam")}));
    assert!(
        text(&r).contains("cannot be changed safely"),
        "{}",
        text(&r)
    );
    assert!(!b.drive.join("Cam/Photos").exists());
    assert_eq!(changes(), "unsafe");
    // Allow changes again: a new probe, which passes, and the drive can be changed.
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(changes(), "ok");
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Photos")], "to": on_drive("Cam")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    assert!(b.drive.join("Cam/Photos/a.jpg").exists());
}

#[test]
fn read_errors_on_a_drive_stop_a_move_from_it_and_leave_the_originals() {
    let b = bench(&[("TIDYDRIVE_FAILSTEP", "files_read_eio:2+".into())], |d| {
        for i in 0..4 {
            put_on(d, &format!("Cam/r{i}.jpg"), &noise(80 + i, 4000));
        }
    });
    let things: Vec<Value> = (0..4).map(|i| on_drive(&format!("Cam/r{i}.jpg"))).collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(job["message"].as_str().unwrap().contains(IO_WORDS), "{job}");
    // Nothing was taken from the drive by a move that did not get to its Safe Bin step.
    for i in 0..4 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/r{i}.jpg"))).unwrap(),
            noise(80 + i, 4000)
        );
    }
    assert!(part_files_below(&b.place.root()).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Panel round 1 (group 4, T8).

impl Bench {
    /// Plan and press a delete of these drive paths; the job's id.
    fn drive_delete(&self, paths: &[&str]) -> i64 {
        let things: Vec<Value> = paths.iter().map(|p| on_drive(p)).collect();
        let plan = self.server.post(
            "/api/cleanup/plan",
            &self.owner,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        );
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let r = self.server.post(
            "/api/cleanup/run",
            &self.owner,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["job"].as_i64().unwrap()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.server.log).unwrap_or_default()
    }

    fn journal(&self, id: i64) -> String {
        std::fs::read_to_string(self.place.dir.path().join(format!("data/jobs/{id}.log")))
            .unwrap_or_default()
    }

    fn wait_journal(&self, id: i64, word: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.journal(id).contains(word) {
            assert!(Instant::now() < end, "no {word} in the journal of job {id}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn lines_of_job(&self, kind: &str, id: i64) -> Vec<Value> {
        self.history()
            .into_iter()
            .filter(|l| l["kind"] == kind && l["detail"]["job"] == id)
            .collect()
    }
}

const LOCK_HELD_CALL: &str = "a drive helper call was made with a drive's lock held";

/// Code review round 1 MUST 1 (brief 18 g): the drive helper is never asked while a drive's
/// lock is held: not by the probe made again after a write error, not by a job's file, not by
/// an instant change, a delete step or Empty. A test build says so in its log when it is.
#[test]
fn no_helper_call_is_made_with_a_drive_lock_held() {
    let b = bench(&[("TIDYDRIVE_FAILSTEP", "files_write_eio:3".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    // A write error: the drive is probed again (`probe_again`), and the copy goes on.
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    // Answers kept by the program go stale meanwhile: each change asks afresh.
    std::thread::sleep(Duration::from_millis(2100));
    let r = b.plan(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"New")}));
    let p = r.json();
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": p["id"], "confirm": p["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    std::thread::sleep(Duration::from_millis(2100));
    let del = b.drive_delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    assert_eq!(b.wait_end(del)["state"], "done");
    let page = b.server.get("/api/safebin", &b.owner).json();
    let shown = page["drives"][0]["shown"].clone();
    assert!(shown.as_array().is_some_and(|s| !s.is_empty()), "{page}");
    let r = b.server.post(
        "/api/safebin/empty-shown",
        &b.owner,
        &json!({"place": format!("bin:{KEY}"), "typed": "delete for good", "shown": shown, "mark": page["drives"][0]["mark"]})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("removed 2 items"), "{}", text(&r));
    let log = b.log();
    assert!(log.contains("drive probed again after an error"), "{log}");
    assert!(!log.contains(LOCK_HELD_CALL), "{log}");
}

/// Code review round 1 MUST 2 = safety S4 (ruling B): a read or write error of a drive that is
/// still listed, in a delete's Safe Bin step, keeps its errno: one probe again, then the job
/// ends stopped in the ruled words, saying what went; never "The drive is gone".
#[test]
fn a_read_error_in_a_drive_bin_step_stops_the_delete_in_words() {
    let b = bench(&[("TIDYDRIVE_FAILSTEP", "drive_bin_eio:2+".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    let id = b.drive_delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(said.contains(IO_WORDS), "{job}");
    assert!(said.contains("1 of 2 things"), "{job}");
    assert!(!said.contains("gone"), "{job}");
    assert_eq!(b.lines_of_job("moved", id).len(), 1);
    assert!(!b.drive.join("Cam/a.jpg").exists());
    assert!(b.drive.join("Cam/b.jpg").exists());
    assert!(b.journal(id).contains("\"io_error\""));
}

/// The same for a move from the drive, at its check step and at its Safe Bin step: stopped in
/// the ruled words, every original still on the drive or in its Safe Bin, nothing lost.
#[test]
fn read_errors_at_the_check_or_bin_step_of_a_move_from_a_drive_stop_it_in_words() {
    for hook in ["across_check_eio:1+", "drive_bin_eio:1+"] {
        let b = bench(&[("TIDYDRIVE_FAILSTEP", hook.into())], |d| {
            put_on(d, "Cam/x.jpg", &noise(70, 5000));
            put_on(d, "Cam/y.jpg", &noise(71, 5000));
        });
        let id = b.start(json!({"action": "move",
            "things": [on_drive("Cam/x.jpg"), on_drive("Cam/y.jpg")], "to": in_archive("Photos")}));
        let job = b.wait_end(id);
        assert_eq!(job["state"], "stopped", "{hook}: {job}");
        assert!(
            job["message"].as_str().unwrap().contains(IO_WORDS),
            "{hook}: {job}"
        );
        assert!(b.drive.join("Cam/x.jpg").exists(), "{hook}");
        assert!(b.drive.join("Cam/y.jpg").exists(), "{hook}");
        assert_eq!(
            std::fs::read(b.place.root().join("Photos/x.jpg")).unwrap(),
            noise(70, 5000)
        );
    }
}

/// Code review round 1 MUST 4 (P5-2): the main History line of a whole delete on a drive is
/// keyed by its job: a stop of the program between the line and its journal line leaves one
/// line after the next start, not two.
#[test]
fn a_drive_delete_stopped_between_its_line_and_its_journal_has_one_line() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "drive_line_between:1".into())],
        |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
            put_on(d, "Cam/b.jpg", b"bbbb");
        },
    );
    let id = b.drive_delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    b.restart_after_crash();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    let lines = b.lines_of_job("moved", id);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0]["text"].as_str().unwrap().contains("moved 2 files"),
        "{lines:?}"
    );
}

/// Security review round 1 MUST 1 (ruling S(ii), AE MUST 2): a drive is in sight of family, so
/// a hidden Archive thing copied or moved onto it leaves hiding: said, through the dialog. A
/// Move of a folder that is (or holds) a hidden one is refused at the Plan, before any copy.
/// A drive folder whose path is the same as an Archive hidden folder is never taken as hidden.
#[test]
fn a_hidden_folder_going_to_a_drive_is_said_or_refused() {
    let b = bench_root("exfat", "hidden_prefixes=['Owner/Private']", &[], |d| {
        put_on(d, "Owner/Private/d.txt", b"dddd")
    });
    b.place.put("Owner/Private/a.txt", b"aaaa");
    b.place.put("Owner/Open/o.txt", b"oooo");
    b.server.scan(&b.owner);
    let leaves = "Family and viewers will see it there";
    for (what, thing) in [
        ("copy", "Owner/Private/a.txt"),
        ("copy", "Owner"),
        ("move", "Owner/Private/a.txt"),
    ] {
        let r =
            b.plan(json!({"action": what, "things": [in_archive(thing)], "to": on_drive("Cam")}));
        assert_eq!(r.code, 200, "{what} {thing}: {}", text(&r));
        let p = r.json();
        assert!(text(&r).contains(leaves), "{what} {thing}: {p}");
        assert_eq!(p["needsDialog"], true, "{what} {thing}: {p}");
    }
    // A Move of the hidden folder itself, or of one that holds it: refused at the Plan.
    for thing in ["Owner/Private", "Owner"] {
        let r =
            b.plan(json!({"action": "move", "things": [in_archive(thing)], "to": on_drive("Cam")}));
        let said = text(&r);
        assert!(
            r.code != 200 || !r.json()["problem"].as_str().unwrap_or("").is_empty(),
            "{thing}: {said}"
        );
        assert!(said.contains("hidden from family"), "{thing}: {said}");
    }
    assert!(!b.drive.join("Cam/Private").exists());
    assert!(!b.drive.join("Cam/Owner").exists());
    // A drive folder named like the hidden one, moved into the Archive: no such line.
    let r = b.plan(json!({"action": "move", "things": [on_drive("Owner/Private")], "to": in_archive("Photos")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!text(&r).contains(leaves), "{}", text(&r));
    assert!(
        r.json()["problem"].as_str().unwrap_or("").is_empty(),
        "{}",
        text(&r)
    );
}

/// The drive is open for changes again without a press here (allowed on another page, say): the
/// worker's own look finds it and the job goes on. While it runs, Allow changes waits for it.
#[test]
fn a_waiting_job_goes_on_by_the_workers_own_look_and_a_press_then_waits() {
    let b = bench(&[("TIDYDRIVE_SLOW", "across_bin:6000".into())], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
    });
    let id = b.start(
        json!({"action": "move", "things": [on_drive("Cam/x.jpg")], "to": in_archive("Photos")}),
    );
    b.wait_job(id, |j| j["step"] == "bin");
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    b.helper.set("state", json!("mounted-rw"));
    b.wait_job(id, |j| j["state"] == "running" && j["step"] == "bin");
    let r = b.allow_changes();
    assert_eq!(r.code, 409, "{} {}", text(&r), b.job(id));
    assert!(
        text(&r).contains("A move from this drive is"),
        "{}",
        text(&r)
    );
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.drive.join("Cam/x.jpg").exists());
    assert_eq!(
        moved_across(&b)["detail"]["binned"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// Safety review round 1 MUST 1 (M7): a move from a drive never sends to its Safe Bin an
/// original that changed while the drive was away: after the wait each original left is
/// checked against its copy again; one that changed stays on the drive, and the words say so.
#[test]
fn an_original_changed_while_the_drive_was_away_stays_on_the_drive() {
    let b = bench(&[("TIDYDRIVE_SLOW", "across_bin_item:3500".into())], |d| {
        for i in 0..3 {
            put_on(d, &format!("Cam/m{i}.jpg"), &noise(90 + i, 4000));
        }
    });
    let things: Vec<Value> = (0..3).map(|i| on_drive(&format!("Cam/m{i}.jpg"))).collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.wait_journal(id, "across_done");
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    // Rewritten on another computer while it was away: other bytes, the same size.
    std::fs::write(b.drive.join("Cam/m2.jpg"), noise(99, 4000)).unwrap();
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam/m2.jpg")).unwrap(),
        noise(99, 4000),
        "the changed original is still on the drive"
    );
    assert!(!b.drive.join("Cam/m0.jpg").exists());
    let line = moved_across(&b);
    let t = line["text"].as_str().unwrap();
    assert!(t.contains("m2.jpg") && t.contains("stayed"), "{t}");
    assert_eq!(
        line["detail"]["binned"].as_array().unwrap().len(),
        2,
        "{line}"
    );
}

/// Safety review round 1 SHOULD 3: a delete on a drive that waited for it leaves a file that is
/// no longer as the Plan showed it (changed on another computer meanwhile), and says so.
#[test]
fn a_file_changed_while_a_delete_waited_stays_on_the_drive() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_move:3000".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    let id = b.drive_delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    b.wait_job(id, |j| j["step"] == "bin");
    std::thread::sleep(Duration::from_millis(700));
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    std::fs::write(b.drive.join("Cam/b.jpg"), b"bbbbbbbb").unwrap();
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam/b.jpg")).unwrap(),
        b"bbbbbbbb"
    );
    assert!(!b.drive.join("Cam/a.jpg").exists());
    let t = b.lines_of_job("moved", id)[0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(t.contains("1 thing stayed"), "{t}");
}

/// Safety review round 1 MUST 2 (BT.1 3, 10): without a unique mount id a delete on a drive
/// probes once, at its start, not once per thing.
#[test]
fn a_delete_on_a_drive_probes_once_without_a_mount_id() {
    let b = bench(&[("TIDYDRIVE_NO_MOUNT_ID", "1".into())], |d| {
        for i in 0..6 {
            put_on(d, &format!("Cam/p{i}.jpg"), b"pppp");
        }
    });
    let paths: Vec<String> = (0..6).map(|i| format!("Cam/p{i}.jpg")).collect();
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let probes = |log: String| {
        log.lines()
            .filter(|l| l.contains("\"message\":\"drive probe\""))
            .count()
    };
    let before = probes(b.log());
    let id = b.drive_delete(&refs);
    assert_eq!(b.wait_end(id)["state"], "done");
    assert_eq!(probes(b.log()) - before, 1, "{}", b.log());
}

/// Safety review round 1 MUST 2 (BT.1 3): a part-file of an upload still arriving is never
/// swept, also where each hold of the drive's lock probes again: every file arrives.
#[test]
fn an_upload_to_a_drive_keeps_every_file_without_a_mount_id() {
    let b = bench(&[("TIDYDRIVE_NO_MOUNT_ID", "1".into())], |_| {});
    let job = b.start_upload(
        json!([
            upload_file("u0.jpg", 3000),
            upload_file("u1.jpg", 3000),
            upload_file("u2.jpg", 3000)
        ]),
        "Cam",
    );
    for i in 0..3 {
        let r = b
            .send(job, i, &noise(40 + i as u64, 3000))
            .expect("an answer");
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    let end = b.wait_end(job);
    assert_eq!(end["state"], "done", "{end}");
    for i in 0..3 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/u{i}.jpg"))).unwrap(),
            noise(40 + i as u64, 3000)
        );
    }
    assert!(
        !b.log()
            .contains("part-files left on the drive were removed"),
        "{}",
        b.log()
    );
}

/// UI review round 1 MUST 2: a copy Plan to a drive says the drive's real free space, less what
/// is always kept free on it, and "enough" by it; never "0 bytes".
#[test]
fn a_copy_plan_to_a_drive_says_the_drives_free_space() {
    let b = bench(&[], |_| {});
    let p = b
        .plan(json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": on_drive("Cam")}))
        .json();
    let free = p["free"].as_i64().expect("the drive's free space");
    assert!(free > 0, "{p}");
    assert_eq!(p["enough"], true, "{p}");
}

/// Safety review round 1 SHOULD 5: Undo of a move from a drive that puts back some originals
/// and meets a name taken meanwhile says it was undone in part, never "Nothing was changed".
#[test]
fn undo_of_a_move_from_a_drive_with_a_name_taken_is_undone_in_part() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
        put_on(d, "Cam/y.jpg", &noise(71, 5000));
    });
    let id = b.start(json!({"action": "move",
        "things": [on_drive("Cam/x.jpg"), on_drive("Cam/y.jpg")], "to": in_archive("Photos")}));
    assert_eq!(b.wait_end(id)["state"], "done");
    put_on(&b.drive, "Cam/y.jpg", b"someone else's");
    let line = moved_across(&b);
    let r = undo(&b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    let said = text(&r);
    assert!(said.contains("Undone in part"), "{said}");
    assert!(!said.contains("Nothing was changed"), "{said}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam/x.jpg")).unwrap(),
        noise(70, 5000)
    );
    assert_eq!(
        std::fs::read(b.drive.join("Cam/y.jpg")).unwrap(),
        b"someone else's"
    );
    assert!(b.place.root().join("Photos/x.jpg").exists());
    assert!(b.place.root().join("Photos/y.jpg").exists());
}

/// Security review round 1 SHOULD 3 (BT.1 7): when the last item of a batch on a drive goes,
/// only what TidyDrive made goes with it: a file someone put in the batch folder stays, and so
/// does the folder.
#[test]
fn a_stray_file_in_a_drive_bin_batch_stays_when_its_items_go() {
    let b = bench(&[], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
    assert_eq!(b.wait_end(b.drive_delete(&["Cam/a.jpg"]))["state"], "done");
    let page = b.server.get("/api/safebin", &b.owner).json();
    let row = page["drives"][0]["rows"][0].clone();
    let batch = row["batch"].as_str().expect("a drive bin row").to_string();
    let folder = b.drive.join(".tidydrive-safebin").join(&batch);
    std::fs::write(folder.join("notes.txt"), b"mine").unwrap();
    let r = b.server.post(
        "/api/safebin/delete-shown",
        &b.owner,
        &json!({"batch": batch, "n": row["n"], "place": format!("bin:{KEY}"), "mark": page["drives"][0]["mark"],
                "typed": "delete for good"})
        .to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"mine");
    assert!(!folder.join("items").exists());
}

/// Code review round 1 SHOULD 3 (ruling B): an upload to a drive that is still listed, whose
/// writes fail: one probe again, then the upload ends stopped in the ruled words, not with
/// every later file left out one by one.
#[test]
fn write_errors_under_an_upload_to_a_drive_stop_it_in_words() {
    let b = bench(
        &[("TIDYDRIVE_FAILSTEP", "upload_write_eio:1+".into())],
        |_| {},
    );
    let job = b.start_upload(
        json!([
            upload_file("w0.jpg", 3000),
            upload_file("w1.jpg", 3000),
            upload_file("w2.jpg", 3000)
        ]),
        "Cam",
    );
    for i in 0..3 {
        let _ = b.send(job, i, &noise(50 + i as u64, 3000));
    }
    let end = b.wait_end(job);
    assert_eq!(end["state"], "stopped", "{end}");
    assert!(
        end["message"].as_str().unwrap().contains(
            "The drive gave read or write errors. Finished files are kept; check the drive"
        ),
        "{end}"
    );
    assert!(b.log().contains("drive probed again after an error"));
    assert!(part_files_below(&b.drive).is_empty());
}

/// Code review round 1 SHOULD 6 (list d): the older program's end-of-job sweep writes a
/// `parts_swept` line into a drive job's journal (it looks under the Archive and removes
/// nothing). That line never stops the drive's own sweep at its next writable mount.
#[test]
fn an_older_parts_swept_line_never_keeps_a_part_folder_on_a_drive() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "copy_folder:1".into())], |_| {});
    let plan = b
        .plan(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}))
        .json();
    let _ = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.crashed();
    b.helper.set("state", json!("mounted-ro"));
    b.restart_after_crash();
    let parts = |b: &Bench| -> usize {
        std::fs::read_dir(b.drive.join("Cam"))
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".tidydrive-part")
            })
            .count()
    };
    assert_eq!(parts(&b), 1);
    let jobs = b.server.get("/api/files/jobs", &b.owner).json();
    let id = jobs["jobs"][0]["id"].as_i64().unwrap();
    b.wait_job(id, |j| j["state"] == "waiting");
    let r = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.wait_end(id)["state"], "stopped");
    // The line the older program writes at a job's end, as it writes it.
    use std::io::Write as _;
    let mut j = std::fs::OpenOptions::new()
        .append(true)
        .open(b.place.dir.path().join(format!("data/jobs/{id}.log")))
        .unwrap();
    writeln!(j, "{}", json!({"at": 1_797_000_000i64, "parts_swept": 0})).unwrap();
    drop(j);
    assert!(b.journal(id).contains("parts_swept"));
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(parts(&b), 0);
}

/// UI review round 1 MUST 2: a copy to a drive with room on it is never refused by the
/// Archive's own rule (1 GiB kept free); one that does not fit says so with the drive's
/// numbers. (The drive here, by the test hooks: 500,000 bytes free of 1,000,000; 50,000 kept.)
#[test]
fn a_copy_to_a_drive_is_judged_by_the_drives_own_room() {
    let b = bench(
        &[
            ("TIDYDRIVE_FAKE_FREE", "500000".into()),
            ("TIDYDRIVE_FAKE_SIZE", "1000000".into()),
        ],
        |_| {},
    );
    let fits = b
        .plan(json!({"action": "copy", "things": [in_archive("Photos/a.jpg")], "to": on_drive("Cam")}))
        .json();
    assert_eq!(fits["enough"], true, "{fits}");
    assert_eq!(fits["problem"], "", "{fits}");
    b.place.put("Big/big.bin", &noise(5, 600_000));
    b.server.scan(&b.owner);
    let big = b
        .plan(
            json!({"action": "copy", "things": [in_archive("Big/big.bin")], "to": on_drive("Cam")}),
        )
        .json();
    assert_eq!(big["enough"], false, "{big}");
    assert!(
        big["problem"]
            .as_str()
            .unwrap()
            .starts_with("There is not enough free space on the drive"),
        "{big}"
    );
}

// ---------------------------------------------------------------------------------------------
// Panel round 2 (group 4, T8).

/// Safety review round 2 MUST R2-1: a move from a drive that stops in the middle of its Safe
/// Bin step (ruling B: a read error, the probe again, the error again) says what went: History
/// names the original now in the drive's own Safe Bin and keeps its batch, and its Undo puts
/// that original back before the copies go to the Archive's Safe Bin.
#[test]
fn a_move_from_a_drive_cut_in_its_bin_step_says_what_went_and_undo_puts_it_back_first() {
    let b = bench(&[("TIDYDRIVE_FAILSTEP", "drive_bin_eio:2+".into())], |d| {
        for i in 0..3 {
            put_on(d, &format!("Cam/m{i}.jpg"), &noise(90 + i, 4000));
        }
    });
    let things: Vec<Value> = (0..3).map(|i| on_drive(&format!("Cam/m{i}.jpg"))).collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(said.contains(IO_WORDS), "{job}");
    assert!(!said.contains("gone"), "{job}");
    // The first original went into the drive's Safe Bin; the other two stayed.
    assert!(!b.drive.join("Cam/m0.jpg").exists());
    assert!(b.drive.join("Cam/m1.jpg").exists());
    assert!(b.drive.join("Cam/m2.jpg").exists());
    let line = moved_across(&b);
    let words = line["text"].as_str().unwrap();
    assert!(
        words.contains("The originals of 1 thing are in the drive's own Safe Bin"),
        "{words}"
    );
    assert!(words.contains("the rest stayed where they were"), "{words}");
    assert!(
        !words.contains("The originals stayed where they were"),
        "{words}"
    );
    assert!(words.contains(IO_WORDS), "{words}");
    assert_eq!(job["message"].as_str().unwrap(), words);
    let batch = line["detail"]["batch"].as_str().unwrap_or("").to_string();
    assert!(!batch.is_empty(), "{line}");
    assert_eq!(line["detail"]["binPlace"], format!("bin:{KEY}"), "{line}");
    assert_eq!(
        line["detail"]["binned"],
        json!([hex_of(b"Cam/m0.jpg")]),
        "{line}"
    );
    // The drive's Safe Bin holds that one original, in that batch.
    let page = b.server.get("/api/safebin", &b.owner).json();
    assert_eq!(page["drives"][0]["items"], 1, "{page}");
    assert_eq!(page["drives"][0]["rows"][0]["batch"], batch, "{page}");
    // Undo: the original back first, then the copies to the Archive's Safe Bin.
    let seq = line["seq"].as_i64().unwrap();
    let before = b
        .history()
        .iter()
        .filter_map(|l| l["seq"].as_i64())
        .max()
        .unwrap();
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("The originals are back"), "{}", text(&r));
    for i in 0..3 {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/m{i}.jpg"))).unwrap(),
            noise(90 + i, 4000)
        );
        assert!(!b.place.root().join(format!("Photos/m{i}.jpg")).exists());
    }
    let page = b.server.get("/api/safebin", &b.owner).json();
    assert!(
        page["drives"]
            .as_array()
            .is_none_or(|d| d.iter().all(|s| s["items"] == 0)),
        "{page}"
    );
    let after: Vec<Value> = b
        .history()
        .into_iter()
        .filter(|l| l["seq"].as_i64().unwrap() > before)
        .collect();
    let put = after
        .iter()
        .find(|l| l["kind"] == "put_back")
        .unwrap_or_else(|| panic!("a put_back line: {after:?}"));
    let copies = after
        .iter()
        .find(|l| l["kind"] != "put_back")
        .unwrap_or_else(|| panic!("the copies' line: {after:?}"));
    assert!(
        put["seq"].as_i64() < copies["seq"].as_i64(),
        "the original goes back before the copies go: {after:?}"
    );
}

/// Coordinator's ruling CQ 3: a folder goes to the drive's Safe Bin only as its Plan showed it.
/// A file put in it after the Plan, or in the moment before the folder moves, keeps the whole
/// folder where it is, and the words name the file.
#[test]
fn a_file_put_in_a_drives_folder_after_the_plan_keeps_the_folder() {
    for fstype in ["exfat", "ntfs3", "ext4"] {
        let b = bench_as(
            fstype,
            &[("TIDYDRIVE_SLOW", "drive_bin_move:2500".into())],
            |d| {
                put_on(d, "Trip/a.jpg", b"aaaa");
                put_on(d, "Trip/Day/b.jpg", b"bbbb");
                put_on(d, "Walk/c.jpg", b"cccc");
                put_on(d, "Quiet/Day/d.jpg", b"dddd");
            },
        );
        // While the first one waits just before its rename, a file comes into it; the second
        // one gets its file before the run looks at it at all; the third one stays as it was.
        let id = b.drive_delete(&["Trip", "Walk", "Quiet"]);
        b.wait_job(id, |j| j["step"] == "bin");
        std::thread::sleep(Duration::from_millis(900));
        assert!(b.drive.join("Trip/a.jpg").exists(), "too late: {fstype}");
        put_on(&b.drive, "Trip/Day/late.jpg", b"late");
        put_on(&b.drive, "Walk/new.jpg", b"new");
        let job = b.wait_end(id);
        assert_eq!(job["state"], "done", "{fstype}: {job}");
        for kept in [
            "Trip/a.jpg",
            "Trip/Day/late.jpg",
            "Walk/c.jpg",
            "Walk/new.jpg",
        ] {
            assert!(b.drive.join(kept).exists(), "{fstype}: {kept}");
        }
        assert!(!b.drive.join("Quiet").exists(), "{fstype}");
        let said = b.journal(id);
        assert!(
            said.contains("Trip > Day > late.jpg turned up in it"),
            "{fstype}: {said}"
        );
        assert!(
            said.contains("Walk > new.jpg turned up in it"),
            "{fstype}: {said}"
        );
        let t = b.lines_of_job("moved", id)[0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(t.contains("2 things stayed"), "{fstype}: {t}");
    }
}

/// The same for a file of the folder that changed after the Plan, also with its size kept; and a
/// folder that is as it was goes, after the drive was away in between.
#[test]
fn a_drives_folder_goes_only_as_the_plan_showed_it_also_after_the_drive_was_away() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_move:3000".into())], |d| {
        put_on(d, "First/a.jpg", b"aaaa");
        put_on(d, "Same/Day/b.jpg", b"bbbb");
        put_on(d, "Other/c.jpg", b"cccc");
    });
    let id = b.drive_delete(&["First", "Same", "Other"]);
    b.wait_job(id, |j| j["step"] == "bin");
    std::thread::sleep(Duration::from_millis(700));
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    std::thread::sleep(Duration::from_millis(2100));
    std::fs::write(b.drive.join("Other/c.jpg"), b"CCCC").unwrap();
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.drive.join("First").exists() && !b.drive.join("Same").exists());
    assert_eq!(std::fs::read(b.drive.join("Other/c.jpg")).unwrap(), b"CCCC");
    let said = b.journal(id);
    assert!(said.contains("changed since the Plan was made"), "{said}");
}

// ---------------------------------------------------------------------------------------------
// Ruling CY 2: a file whose name is seen but whose folder could not be saved on the disk is not
// finished. Its original never goes, History names it, and Undo still knows it.

/// "1 file may not be saved on `place`", with the file's name: in the job, on its card and in
/// History, and in its list of what was left out.
fn told_unsaved(b: &Bench, job: &Value, kind: &str, place: &str, name: &str) -> Value {
    let said = job["message"].as_str().unwrap_or_default();
    let want = format!("1 file may not be saved on {place}: ");
    assert!(said.contains(&want) && said.contains(name), "{job}");
    assert_eq!(job["unsaved"], 1, "{job}");
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == kind && l["detail"]["job"] == job["id"])
        .expect("a History line");
    assert!(line["text"].as_str().unwrap().contains(&want), "{line}");
    assert_eq!(line["detail"]["unsaved"], 1, "{line}");
    line
}

fn undone(b: &Bench, line: &Value) {
    let r = undo(b, line["seq"].as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    if let Some(job) = r.json()["job"].as_i64() {
        assert_eq!(b.wait_end(job)["state"], "done");
    }
}

fn fail_sync(step: &str) -> [(&'static str, String); 1] {
    [("TIDYDRIVE_FAILSTEP", format!("{step}_sync:1"))]
}

#[test]
fn a_move_to_a_drive_keeps_the_original_of_a_copy_that_may_not_be_saved() {
    let b = bench(&fail_sync("files_copy_name"), |_| {});
    let root = b.place.root();
    let id =
        b.start(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    let job = b.wait_end(id);
    assert_eq!(files_below(&root.join("Trip")).len(), 8, "{job}");
    assert_eq!(job["state"], "done", "{job}");
    let line = told_unsaved(&b, &job, "moved_across", "Test Drive", "0.jpg");
    assert!(
        line["text"]
            .as_str()
            .unwrap()
            .contains("The originals stayed where they were"),
        "{line}"
    );
    assert_eq!(line["detail"]["files"], 7, "{line}");
    // Undo knows the file too: the folder on the drive goes whole.
    undone(&b, &line);
    assert!(!b.drive.join("Cam/Trip").exists());
    assert_eq!(files_below(&root.join("Trip")).len(), 8);
}

#[test]
fn a_second_try_of_a_move_never_takes_the_unsaved_copy_for_one_there_already() {
    let b = bench(&fail_sync("files_copy_name"), |_| {});
    let root = b.place.root();
    let req =
        json!({"action": "move", "things": [in_archive("Trip/0.jpg")], "to": on_drive("Cam")});
    let job = b.wait_end(b.start(req.clone()));
    assert!(root.join("Trip/0.jpg").exists(), "{job}");
    told_unsaved(&b, &job, "moved_across", "Test Drive", "0.jpg");
    // The drive is well again: the file goes there afresh, and only then the original goes.
    let job = b.wait_end(b.start(req));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.drive.join("Cam/0 (2).jpg")).ok(),
        Some(noise(10, 3000)),
        "{job}"
    );
    assert!(!root.join("Trip/0.jpg").exists(), "{job}");
}

#[test]
fn a_move_from_a_drive_keeps_the_original_of_a_copy_that_may_not_be_saved() {
    let b = bench(&fail_sync("files_copy_name"), |d| {
        put_on(d, "Src/x.jpg", &noise(70, 5000));
        put_on(d, "Src/y.jpg", &noise(71, 5000));
    });
    let job = b.wait_end(
        b.start(json!({"action": "move", "things": [on_drive("Src")], "to": in_archive("Photos")})),
    );
    assert_eq!(files_below(&b.drive.join("Src")).len(), 2, "{job}");
    let line = told_unsaved(&b, &job, "moved_across", "Archive", "x.jpg");
    undone(&b, &line);
    assert!(!b.place.root().join("Photos/Src").exists());
    assert_eq!(files_below(&b.drive.join("Src")).len(), 2);
}

#[test]
fn a_move_whose_folder_may_not_be_saved_stops_and_keeps_the_original() {
    let b = bench(&fail_sync("copy_folder"), |_| {});
    let job = b.wait_end(
        b.start(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")})),
    );
    assert_eq!(files_below(&b.place.root().join("Trip")).len(), 8, "{job}");
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("Cam > Trip may not be saved"),
        "{job}"
    );
}

/// A stop dead right after the naming: nobody knows whether the name was saved. It is given once
/// more, and when that cannot be saved the original stays.
#[test]
fn a_copy_named_just_before_a_kill_is_named_again_before_its_original_goes() {
    for fails in [true, false] {
        let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_named:1".into())], |_| {});
        let id = b.start(
            json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}),
        );
        b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
        let step = if fails { 1 } else { 1000 };
        b.env.push((
            "TIDYDRIVE_FAILSTEP",
            format!("files_name_again_sync:{step}"),
        ));
        b.restart_after_crash();
        b.allow_changes();
        let job = b.wait_end(id);
        let left = files_below(&b.place.root().join("Trip")).len();
        assert_eq!(left, if fails { 8 } else { 0 }, "{job}");
        assert_eq!(files_below(&b.drive.join("Cam/Trip")).len(), 8, "{job}");
        if fails {
            told_unsaved(&b, &job, "moved_across", "Test Drive", "0.jpg");
        }
    }
}

/// The same where the drive's format keeps the time to 2 seconds only, and where its files have
/// other numbers after it was away: the job's own copy is never taken for one there already.
#[test]
fn a_cut_copy_with_a_coarse_time_or_a_new_number_is_named_again_before_its_original_goes() {
    for (fails, renumbered) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_named:1".into())], |_| {});
        // Of the original: a time that the format cannot keep.
        let time = std::time::UNIX_EPOCH + Duration::new(1_600_000_001, 123_456_789);
        let at = b.place.root().join("Trip/0.jpg");
        let f = std::fs::File::options().write(true).open(&at).unwrap();
        f.set_modified(time).unwrap();
        drop(f);
        let id = b.start(
            json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}),
        );
        b.crashed();
        let copy = b.drive.join("Cam/Trip/0.jpg");
        if renumbered {
            let other = b.drive.join("Cam/other");
            std::fs::copy(&copy, &other).unwrap();
            std::fs::rename(&other, &copy).unwrap();
        }
        let f = std::fs::File::options().write(true).open(&copy).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
        drop(f);
        b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
        let step = if fails { 1 } else { 1000 };
        b.env.push((
            "TIDYDRIVE_FAILSTEP",
            format!("files_name_again_sync:{step}"),
        ));
        b.restart_after_crash();
        b.allow_changes();
        let job = b.wait_end(id);
        let said = format!("fails: {fails}, renumbered: {renumbered}: {job}");
        assert_eq!(at.exists(), fails, "{said}");
        assert_eq!(files_below(&b.drive.join("Cam/Trip")).len(), 8, "{said}");
        if fails {
            told_unsaved(&b, &job, "moved_across", "Test Drive", "0.jpg");
        }
    }
}

/// The copy went and came back while the move was still copying, and that may not be saved: asked
/// again just before the original goes.
#[test]
fn a_copy_that_came_into_doubt_after_it_was_made_keeps_its_original() {
    let slow = ("TIDYDRIVE_SLOW", "across_bin:4000".to_string());
    let b = bench(&[slow], |_| {});
    let at = b.place.root().join("Trip/0.jpg");
    let id = b.start(
        json!({"action": "move", "things": [in_archive("Trip/0.jpg")], "to": on_drive("Cam")}),
    );
    let copy = b.drive.join("Cam/0.jpg");
    let end = Instant::now() + Duration::from_secs(30);
    while !b.journal(id).contains("\"made\"") {
        assert!(Instant::now() < end, "the copy");
        std::thread::sleep(Duration::from_millis(20));
    }
    use tidydrive::safe::disk::Folder;
    let dir = Folder::open_path(copy.parent().unwrap()).unwrap();
    let st = dir.stat(b"0.jpg").unwrap();
    let place = tidydrive::places::Place::Drive("7e57d71e_fde44e5888ba".into());
    tidydrive::safe::unsaved::note(&db_of(&b), &place, &dir, b"Cam/0.jpg", &st).unwrap();
    let job = b.wait_end(id);
    assert!(at.exists(), "{job}");
}

#[test]
fn an_upload_to_a_drive_that_may_not_be_saved_says_so_to_the_sender() {
    let b = bench(&fail_sync("files_upload_name"), |_| {});
    let (x, y) = (noise(80, 3000), noise(81, 4000));
    let id = b.start_upload(
        json!([upload_file("x.jpg", x.len()), upload_file("y.jpg", y.len())]),
        "Cam",
    );
    let r = b.send(id, 0, &x).expect("an answer");
    assert_ne!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("Keep the original"), "{}", text(&r));
    let r = b.send(id, 1, &y).expect("an answer");
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["doneFiles"], 1, "{job}");
    let line = told_unsaved(&b, &job, "uploaded", "Test Drive", "x.jpg");
    undone(&b, &line);
    assert!(files_below(&b.drive.join("Cam")).is_empty());
}

/// Undo of a move puts the originals back first and then takes the copies away: not while an
/// original that is back may not be saved, also not at a second press.
#[test]
fn undo_of_a_move_keeps_the_copies_while_an_original_may_not_be_saved() {
    let b = bench(&fail_sync("put_back_rename"), |_| {});
    let job = b.wait_end(
        b.start(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")})),
    );
    assert_eq!(job["state"], "done", "{job}");
    let seq = moved_across(&b)["seq"].as_i64().unwrap();
    for press in 0..2 {
        let r = undo(&b, seq);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(files_below(&b.drive.join("Cam/Trip")).len(), 8, "{press}");
        assert_eq!(files_below(&b.place.root().join("Trip")).len(), 8);
        assert!(
            text(&r).contains("may not be saved on Archive"),
            "{}",
            text(&r)
        );
        assert!(
            text(&r).contains("copies stay where they are"),
            "{}",
            text(&r)
        );
    }
    let b = bench(&fail_sync("drive_put_back"), |d| {
        put_on(d, "Src/x.jpg", &noise(70, 5000));
    });
    let job = b.wait_end(
        b.start(json!({"action": "move", "things": [on_drive("Src")], "to": in_archive("Photos")})),
    );
    assert_eq!(job["state"], "done", "{job}");
    let seq = moved_across(&b)["seq"].as_i64().unwrap();
    for press in 0..2 {
        let r = undo(&b, seq);
        assert!(b.place.root().join("Photos/Src/x.jpg").exists(), "{press}");
        assert!(b.drive.join("Src/x.jpg").exists());
        assert!(text(&r).contains("may not be saved on"), "{}", text(&r));
        assert!(
            text(&r).contains("copies stay where they are"),
            "{}",
            text(&r)
        );
    }
}

/// A copy of two files onto the drive, and its Undo cut by a stop of the program just after the
/// first of them went and before the job wrote that down (`stop`: Stop was pressed before). The
/// program runs again; the line of the copy, the job and the two paths, first the one that went.
fn an_undo_cut_after_its_first_file(b: &mut Bench, stop: bool) -> (i64, i64, Vec<String>) {
    let id = b.start(
        json!({"action": "copy", "things": [in_archive("Trip/0.jpg"), in_archive("Trip/1.jpg")],
               "to": on_drive("")}),
    );
    assert_eq!(b.wait_end(id)["state"], "done");
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "copied_to")
        .unwrap();
    let seq = line["seq"].as_i64().unwrap();
    let mut made: Vec<String> = line["detail"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| String::from_utf8(hex::decode(i["to"].as_str().unwrap()).unwrap()).unwrap())
        .collect();
    let r = undo(b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = r.json()["job"].as_i64().unwrap();
    if stop {
        // While the first thing waits just before its rename.
        b.wait_job(job, |j| j["step"] == "bin");
        std::thread::sleep(Duration::from_millis(500));
        let r = b.server.post(
            "/api/files/jobs/stop",
            &b.owner,
            &json!({"id": job}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    b.crashed();
    b.env
        .retain(|(k, _)| !["TIDYDRIVE_FAILPOINT", "TIDYDRIVE_SLOW"].contains(k));
    b.restart_after_crash();
    made.sort_by_key(|p| b.drive.join(p).exists());
    assert!(!b.drive.join(&made[0]).exists() && b.drive.join(&made[1]).exists() || !stop);
    (seq, job, made)
}

fn cut_after_a_rename() -> [(&'static str, String); 2] {
    [
        ("TIDYDRIVE_SLOW", "drive_bin_move:2500".into()),
        ("TIDYDRIVE_FAILPOINT", "drive_bin_move_done:1".into()),
    ]
}

/// Review N1: a thing that went just before the program stopped, with no line in the job's
/// journal yet, counts as gone when the job then ends as stopped; the rest can be undone.
#[test]
fn a_stopped_undo_counts_what_went_just_before_a_crash() {
    let mut b = bench(&cut_after_a_rename(), |_| {});
    let (seq, job, made) = an_undo_cut_after_its_first_file(&mut b, true);
    assert_eq!(b.wait_end(job)["state"], "stopped");
    let lines = b.lines_of_job("moved", job);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["detail"]["of"], seq, "{lines:?}");
    assert_eq!(
        lines[0]["detail"]["items"],
        json!([{"from": hex_of(made[0].as_bytes())}]),
        "{lines:?}"
    );
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        b.wait_end(r.json()["job"].as_i64().unwrap())["state"],
        "done"
    );
    assert!(!b.drive.join(&made[1]).exists());
    let r = undo(&b, seq);
    assert!(text(&r).contains("undone already"), "{}", text(&r));
}

/// Review N1: the same when the job goes on after the restart: that thing did not stay.
#[test]
fn an_undo_that_goes_on_after_a_crash_does_not_say_that_a_thing_stayed() {
    let mut b = bench(&cut_after_a_rename(), |_| {});
    let (seq, job, made) = an_undo_cut_after_its_first_file(&mut b, false);
    assert_eq!(b.wait_end(job)["state"], "done");
    assert!(made.iter().all(|p| !b.drive.join(p).exists()));
    let lines = b.lines_of_job("moved", job);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let said = lines[0]["text"].as_str().unwrap();
    assert!(
        said.contains("moved 2 files") && !said.contains("stayed"),
        "{said}"
    );
    let r = undo(&b, seq);
    assert!(text(&r).contains("undone already"), "{}", text(&r));
}

impl Bench {
    /// The end of a job, and that it stays so with its one line of this kind.
    fn ended_with_one_line(&self, id: i64, kind: &str, state: &str) -> (Value, Value) {
        let job = self.wait_end(id);
        assert_eq!(job["state"], state, "{job}");
        let lines = self.lines_of_job(kind, id);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(job["seq"], lines[0]["seq"], "{job}");
        (job, lines[0].clone())
    }
}

/// A move between a drive and the Archive that ended stopped, and the program stopped dead
/// between its line and its row: it does not go on at the next start, which would send the
/// originals to the Safe Bin with no line that says so.
#[test]
fn a_move_across_cut_after_its_line_does_not_go_on() {
    let env = [
        ("TIDYDRIVE_FAILSTEP", "drive_bin_eio:1+".into()),
        ("TIDYDRIVE_FAILPOINT", "files_logged:1".into()),
    ];
    let mut b = bench(&env, |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
        put_on(d, "Cam/y.jpg", &noise(71, 5000));
    });
    let things = [on_drive("Cam/x.jpg"), on_drive("Cam/y.jpg")];
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.env
        .retain(|(k, _)| !matches!(*k, "TIDYDRIVE_FAILSTEP" | "TIDYDRIVE_FAILPOINT"));
    b.restart_after_crash();
    b.allow_changes();
    b.ended_with_one_line(id, "moved_across", "stopped");
    assert!(b.drive.join("Cam/x.jpg").exists());
    assert!(b.drive.join("Cam/y.jpg").exists());
}

/// Stop was pressed on a move between the Archive and a drive, and the program stopped dead
/// before the move did: it ends stopped, and History says what it copied.
#[test]
fn a_move_across_asked_to_stop_before_a_kill_is_in_history() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_making:2".into())], |d| {
        put_on(d, "Cam/x.jpg", &noise(70, 5000));
        put_on(d, "Cam/y.jpg", &noise(71, 5000));
    });
    let things = [on_drive("Cam/x.jpg"), on_drive("Cam/y.jpg")];
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.crashed();
    let n = db_of(&b)
        .execute("UPDATE file_jobs SET state='stopping' WHERE id=?1", [id])
        .unwrap();
    assert_eq!(n, 1);
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let (_, line) = b.ended_with_one_line(id, "moved_across", "stopped");
    assert!(b.place.root().join("Photos/x.jpg").exists());
    assert_eq!(line["detail"]["files"], 1, "{line}");
    assert!(b.drive.join("Cam/x.jpg").exists());
}

/// A whole delete on a drive wrote its line, Stop was pressed, and the program stopped dead
/// before the journal had the line: the line it has is its one line.
#[test]
fn a_drive_delete_asked_to_stop_after_its_line_gets_no_second_one() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "drive_line_between:1".into())],
        |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
            put_on(d, "Cam/b.jpg", b"bbbb");
        },
    );
    let id = b.drive_delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    b.crashed();
    db_of(&b)
        .execute("UPDATE file_jobs SET state='stopping' WHERE id=?1", [id])
        .unwrap();
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    b.wait_end(id);
    let lines = b.lines_of_job("moved", id);
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// A delete on a drive that ended part-way, and the program stopped dead between its line and
/// its row: it does not go on at the next start, and ends as its line says.
#[test]
fn a_drive_delete_cut_after_its_line_does_not_go_on() {
    let env = [
        ("TIDYDRIVE_FAILSTEP", "drive_bin_eio:2+".into()),
        ("TIDYDRIVE_FAILPOINT", "drive_end_between:1".into()),
    ];
    let mut b = bench(&env, |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    let id = b.drive_delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    b.env
        .retain(|(k, _)| !matches!(*k, "TIDYDRIVE_FAILSTEP" | "TIDYDRIVE_FAILPOINT"));
    b.restart_after_crash();
    b.allow_changes();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(
        said.contains(IO_WORDS) && said.contains("1 of 2 things"),
        "{job}"
    );
    assert_eq!(b.lines_of_job("moved", id).len(), 1);
    assert!(!b.drive.join("Cam/a.jpg").exists());
    assert!(b.drive.join("Cam/b.jpg").exists());
}

// ---------------------------------------------------------------------------------------------
// The copy looked at again, and a job taken up again (safety review of T8, round 2: R2-3, R2-4,
// R2-5).

impl Bench {
    /// Waits until every file of the job was copied, checked and is about to see its original go.
    fn wait_bin_step(&self, id: i64) {
        self.wait_journal(id, "\"step\":\"bin\"");
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// A copy that was deleted, cut or replaced after it was made: its original stays, both ways.
#[test]
fn a_copy_gone_or_changed_since_it_was_made_keeps_its_original() {
    let slow = [("TIDYDRIVE_SLOW", "across_bin:2500".to_string())];
    for (fs, what) in [("exfat", "gone"), ("exfat", "cut"), ("ext4", "replaced")] {
        let b = bench_as(fs, &slow, |d| put_on(d, "Src/x.jpg", &noise(70, 5000)));
        let root = b.place.root();
        for (from, to, file) in [
            (in_archive("Trip"), on_drive("Cam"), "Trip/0.jpg"),
            (on_drive("Src"), in_archive("Photos"), "Src/x.jpg"),
        ] {
            let away = file.starts_with("Trip");
            let copy = match away {
                true => b.drive.join("Cam").join(file),
                false => root.join("Photos").join(file),
            };
            let id = b.start(json!({"action": "move", "things": [from], "to": to}));
            b.wait_bin_step(id);
            match what {
                "gone" => std::fs::remove_file(&copy).unwrap(),
                "cut" => {
                    let f = std::fs::File::options().write(true).open(&copy).unwrap();
                    let when = f.metadata().unwrap().modified().unwrap();
                    f.set_len(100).unwrap();
                    f.set_modified(when).unwrap();
                }
                // Another file of the same size and time.
                _ => {
                    let when = copy.metadata().unwrap().modified().unwrap();
                    let other = copy.with_extension("other");
                    std::fs::write(&other, noise(7, 5000)).unwrap();
                    let f = std::fs::File::options().write(true).open(&other).unwrap();
                    f.set_len(copy.metadata().unwrap().len()).unwrap();
                    f.set_modified(when).unwrap();
                    std::fs::rename(&other, &copy).unwrap();
                }
            }
            let job = b.wait_end(id);
            let original = if away { &root } else { &b.drive }.join(file);
            assert!(original.exists(), "{fs} {what} {file}: {job}");
            let said = job["message"].as_str().unwrap();
            let why = match what {
                "gone" => "is not there any more",
                _ => "changed after it was made",
            };
            assert!(said.contains(why), "{fs} {what} {file}: {said}");
        }
    }
}

/// The program stopped dead after an original went into the drive's Safe Bin and before the
/// journal had its line, and the drive was away meanwhile: that original went, and is not said to
/// have stayed.
#[test]
fn an_original_binned_just_before_a_kill_is_not_said_to_have_stayed() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "across_binned:1".into())], |d| {
        put_on(d, "Src/x.jpg", &noise(70, 5000));
        put_on(d, "Src/y.jpg", &noise(71, 5000));
    });
    let things = [on_drive("Src/x.jpg"), on_drive("Src/y.jpg")];
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.crashed();
    assert!(!b.drive.join("Src/x.jpg").exists());
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.helper.set("state", json!("mounted-ro"));
    b.restart_after_crash();
    b.wait_job(id, |j| j["state"] == "waiting");
    b.allow_changes();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.drive.join("Src/y.jpg").exists(), "{job}");
    let line = moved_across(&b);
    assert!(!line["text"].as_str().unwrap().contains("stayed"), "{line}");
    let binned = json!([hex_of(b"Src/x.jpg"), hex_of(b"Src/y.jpg")]);
    assert_eq!(line["detail"]["binned"], binned, "{line}");
}

/// The program stopped dead in the bin step of a move from a drive, and a chosen folder was
/// changed on another computer before the program started again: the folder is checked again,
/// and stays. The one that is as it was copied goes.
#[test]
fn a_folder_changed_while_the_program_was_stopped_is_checked_again_and_stays() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "across_binned:1".into())], |d| {
        for f in ["A", "B", "C"] {
            put_on(d, &format!("Src/{f}/1.jpg"), &noise(70, 5000));
        }
    });
    let things = ["A", "B", "C"].map(|f| on_drive(&format!("Src/{f}")));
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.crashed();
    put_on(&b.drive, "Src/B/new.jpg", &noise(72, 5000));
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.drive.join("Src/B/new.jpg").exists(), "{job}");
    assert!(b.drive.join("Src/B/1.jpg").exists(), "{job}");
    assert!(!b.drive.join("Src/A").exists(), "{job}");
    assert!(!b.drive.join("Src/C").exists(), "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(said.contains("something new is in it"), "{said}");
}

/// The other way: the program stopped dead with the check done and the Plan for the Archive's
/// Safe Bin written, and a copy went from the drive before the start. The original of that copy
/// stays; the other goes. Also when the drive is away at the start.
#[test]
fn a_copy_gone_while_the_program_was_stopped_keeps_its_original() {
    for away in [false, true] {
        let mut b = bench(
            &[("TIDYDRIVE_FAILPOINT", "across_planned:1".into())],
            |_| {},
        );
        let root = b.place.root();
        let things = [in_archive("Trip"), in_archive("Photos")];
        let id = b.start(json!({"action": "move", "things": things, "to": on_drive("Cam")}));
        b.crashed();
        assert_eq!(files_below(&root.join("Trip")).len(), 8);
        std::fs::remove_file(b.drive.join("Cam/Trip/3.jpg")).unwrap();
        b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
        if away {
            b.helper.set("state", json!("mounted-ro"));
        }
        b.restart_after_crash();
        if away {
            b.wait_job(id, |j| j["state"] == "waiting");
            b.allow_changes();
        }
        let job = b.wait_end(id);
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(files_below(&root.join("Trip")).len(), 8, "{job}");
        assert!(!root.join("Photos").exists(), "{job}");
        let said = job["message"].as_str().unwrap();
        assert!(said.contains("is not there any more"), "{said}");
    }
}

/// Writes zeros over a file, with its size and its modified time as before.
fn zeros_over(path: &Path) {
    let f = std::fs::File::options().write(true).open(path).unwrap();
    let is = f.metadata().unwrap();
    std::fs::write(path, vec![0; is.len() as usize]).unwrap();
    f.set_modified(is.modified().unwrap()).unwrap();
}

/// The program stopped dead in the bin step, or before it with the copies checked, and a copy was
/// written over before the start, with its size and time as before: the copy is read again, and
/// its original stays. Also when the drive is away at the start, and both ways.
#[test]
fn a_copy_written_over_while_the_program_was_stopped_keeps_its_original() {
    for (point, away) in [
        ("across_planned:1", false),
        ("across_planned:1", true),
        ("files_bin:1", false),
    ] {
        let mut b = bench(&[("TIDYDRIVE_FAILPOINT", point.into())], |_| {});
        let root = b.place.root();
        let things = [in_archive("Trip"), in_archive("Photos")];
        let id = b.start(json!({"action": "move", "things": things, "to": on_drive("Cam")}));
        b.crashed();
        zeros_over(&b.drive.join("Cam/Trip/3.jpg"));
        b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
        if away {
            b.helper.set("state", json!("mounted-ro"));
        }
        b.restart_after_crash();
        if away {
            b.wait_job(id, |j| j["state"] == "waiting");
            b.allow_changes();
        }
        let job = b.wait_end(id);
        assert_eq!(files_below(&root.join("Trip")).len(), 8, "{point}: {job}");
        assert!(!root.join("Photos").exists(), "{point}: {job}");
        let said = job["message"].as_str().unwrap();
        assert!(said.contains("changed after it was made"), "{said}");
    }
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "across_binned:1".into())], |d| {
        for n in 0..3 {
            put_on(d, &format!("Src/{n}.jpg"), &noise(70 + n, 5000));
        }
    });
    let things = [0, 1, 2].map(|n| on_drive(&format!("Src/{n}.jpg")));
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.crashed();
    zeros_over(&b.place.root().join("Photos/1.jpg"));
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let job = b.wait_end(id);
    assert!(b.drive.join("Src/1.jpg").exists(), "{job}");
    assert!(!b.drive.join("Src/2.jpg").exists(), "{job}");
}

/// A move is checked again after a stop: the Safe Bin Plan of the check before is refused before
/// the new check is written down. So a stop between the two leaves no Plan that a program from
/// before could still run.
#[test]
fn the_plan_of_a_check_before_a_stop_is_refused_before_the_new_check_counts() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "across_planned:1".into())],
        |_| {},
    );
    let id =
        b.start(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.crashed();
    let plans = |b: &Bench, state: &str| -> i64 {
        let sql = "SELECT count(*) FROM cleanup_plans WHERE state=?1";
        db_of(b).query_row(sql, [state], |r| r.get(0)).unwrap()
    };
    assert_eq!(plans(&b, "pressed"), 1);
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.env
        .push(("TIDYDRIVE_FAILPOINT", "across_checked_again:1".into()));
    b.server.child.wait().unwrap();
    b.server = launch(&b.path, b.port, &b.env);
    b.crashed();
    assert_eq!(plans(&b, "pressed"), 0);
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.place.root().join("Trip").exists(), "{job}");
}

/// Things of the Archive and of a drive in one Copy or Move are refused at the Plan (T8 safety
/// review, 7).
#[test]
fn things_of_two_places_in_one_copy_or_move_are_refused() {
    let b = bench(&[], |d| put_on(d, "Src/x.jpg", &noise(70, 5000)));
    for action in ["copy", "move"] {
        let r = b.plan(json!({"action": action, "to": on_drive("Cam"),
            "things": [in_archive("Photos/a.jpg"), on_drive("Src/x.jpg")]}));
        assert_eq!(r.code, 409, "{action}: {}", text(&r));
        assert!(text(&r).contains("not both"), "{action}: {}", text(&r));
    }
}

/// The target of an upload is renamed on the drive by hand while a file comes: the file is not
/// kept, and is not in the renamed folder.
#[test]
fn an_upload_whose_target_on_a_drive_was_renamed_by_hand_keeps_nothing() {
    let slow = ("TIDYDRIVE_SLOW", "upload_named:1500".to_string());
    let b = bench(&[slow], |_| {});
    let data = noise(80, 3000);
    let job = b.start_upload(json!([upload_file("x.jpg", data.len())]), "Cam");
    let r = std::thread::scope(|s| {
        let sent = s.spawn(|| b.send(job, 0, &data).expect("an answer"));
        std::thread::sleep(Duration::from_millis(700));
        std::fs::rename(b.drive.join("Cam"), b.drive.join("Old")).unwrap();
        sent.join().unwrap()
    });
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("the folder was moved"), "{}", text(&r));
    assert_eq!(std::fs::read_dir(b.drive.join("Old")).unwrap().count(), 0);
    b.wait_end(job);
}
