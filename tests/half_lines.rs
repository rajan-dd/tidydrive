//! GAPS-3: a line of a manifest or a journal that was written only in half (a power cut, a full
//! disk) spoils no line after it. A delete on a drive that goes on then lists every file it moved.
//! BIN-2: half a line of History (the case with a real full disk is in history_half_line.rs).
#![allow(dead_code)]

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
use std::io::Write;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";
const PLACE: &str = "bin:7e57d71e_fde44e5888ba";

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

fn bench(first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", "exfat")]);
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

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn restart_after_crash(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }

    fn delete_plan(&self, cookie: &str, things: Vec<Value>) -> Reply {
        self.server.post(
            "/api/cleanup/plan",
            cookie,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        )
    }

    /// Plan and press a delete on the drive, and wait for its job.
    fn delete(&self, paths: &[&str]) -> Value {
        let plan = self.delete_plan(&self.owner, paths.iter().map(|p| on_drive(p)).collect());
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
        if plan["typed"] == true {
            run["typed"] = json!("MOVE");
        }
        let r = self
            .server
            .post("/api/cleanup/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", text(&r));
        let id = r.json()["job"]
            .as_i64()
            .expect("a delete on a drive is a job");
        self.wait_job(id)
    }

    fn wait_job(&self, id: i64) -> Value {
        for _ in 0..600 {
            let j = self
                .server
                .get(&format!("/api/files/jobs/{id}"), &self.owner)
                .json();
            if matches!(j["state"].as_str(), Some("done" | "failed" | "stopped")) {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the job did not end");
    }

    fn section(&self, cookie: &str) -> Option<Value> {
        self.server.get("/api/safebin", cookie).json()["drives"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["place"] == PLACE)
            .cloned()
    }

    fn bin(&self) -> PathBuf {
        self.drive.join(".tidydrive-safebin")
    }
}

fn row_of(b: &Bench, path: &str) -> Value {
    let Some(section) = b.section(&b.owner) else {
        return Value::Null;
    };
    section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == path)
        .cloned()
        .unwrap_or(Value::Null)
}

fn manifest(bin: &Path) -> PathBuf {
    let mut all = files_below(bin).into_iter();
    all.find(|(p, _)| p.ends_with("manifest.jsonl")).unwrap().0
}

fn allow(b: &Bench) {
    // The worker's own look can be first: then the job goes on already.
    let r = b.server.post(
        "/api/drives/allow-changes",
        &b.owner,
        &json!({"part": KEY}).to_string(),
    );
    println!("allow {} {}", r.code, text(&r));
}

/// A delete of two files on a drive that the power cut at `point`; the manifest is then as `cut`
/// leaves it, and the job goes on after the start.
fn cut_delete(point: &str, cut: impl Fn(&str) -> String) -> (Bench, Value) {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", point.into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    let plan = b
        .delete_plan(&b.owner, vec![on_drive("Cam/a.jpg"), on_drive("Cam/b.jpg")])
        .json();
    let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
    if plan["typed"] == true {
        run["typed"] = json!("MOVE");
    }
    let r = b
        .server
        .post("/api/cleanup/run", &b.owner, &run.to_string());
    let id = r.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let m = manifest(&b.bin());
    let was = std::fs::read_to_string(&m).unwrap();
    std::fs::write(&m, cut(&was)).unwrap();
    b.restart_after_crash();
    allow(&b);
    let job = b.wait_job(id);
    println!("job {}\nsection {:?}", job["message"], b.section(&b.owner));
    (b, job)
}

/// GAPS-3, with a real stop of the program: the "item" line that the program itself wrote for the
/// second file is on the drive only in half.
#[test]
fn a_delete_that_goes_on_after_half_an_item_line_lists_every_file() {
    let (b, _) = cut_delete("drive_bin_move:2", |was| {
        let at = was.rfind("{\"t\":\"item\"").unwrap();
        was[..at + 200].to_string()
    });
    assert!(!b.drive.join("Cam/b.jpg").exists());
    assert_ne!(
        row_of(&b, "Cam/b.jpg"),
        Value::Null,
        "b.jpg is in the drive's bin but listed nowhere"
    );
}

/// The same with no torn line: the job goes on and both are listed.
#[test]
fn a_delete_that_goes_on_after_a_clean_cut_lists_every_file() {
    let (b, _) = cut_delete("drive_bin_move:2", |was| {
        was[..was.rfind("{\"t\":\"item\"").unwrap()].to_string()
    });
    assert!(!b.drive.join("Cam/b.jpg").exists());
    assert_ne!(row_of(&b, "Cam/b.jpg"), Value::Null);
    assert_ne!(row_of(&b, "Cam/a.jpg"), Value::Null);
}

/// GAPS-3: the cut comes in the "moved" line, just after the rename.
#[test]
fn half_a_moved_line_does_not_hide_the_file() {
    let (b, _) = cut_delete("drive_bin_move_done:2", |was| {
        format!("{was}{{\"t\":\"moved\",\"n\":1,\"at\":17")
    });
    assert!(!b.drive.join("Cam/b.jpg").exists());
    assert_ne!(
        row_of(&b, "Cam/b.jpg"),
        Value::Null,
        "b.jpg is in the drive's bin but not listed"
    );
}

/// The writer itself: half a line gets its end, a whole one no empty line after it.
#[test]
fn a_line_after_half_a_line_can_be_read() {
    use tidydrive::safe::disk::{Folder, append_line};
    let tmp = tempfile::tempdir().unwrap();
    let dir = Folder::open_path(tmp.path()).unwrap();
    let file = tmp.path().join("list");
    append_line(&dir, b"list", b"one").unwrap();
    append_line(&dir, b"list", b"two").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"one\ntwo\n");
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    f.write_all(b"thr").unwrap();
    append_line(&dir, b"list", b"four").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"one\ntwo\nthr\nfour\n");
}

/// A History that an older program went on with after half a line: the numbers began at 1 again.
/// The next line gets a number that no line had, with the index and without it.
#[test]
fn a_history_with_numbers_given_twice_goes_on_after_the_highest() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = tidydrive::db::create(&tmp.path().join("index.db")).unwrap();
    let log = tidydrive::safe::history::History::new(tmp.path());
    let add = |conn, text: &str| {
        log.add(conn, T0, "Sam", "moved", "", text, json!({}))
            .unwrap()
    };
    for text in ["one", "two", "three"] {
        add(Some(&conn), text);
    }
    // What the older program wrote: the half line with line 1 glued to it, then line 1.
    let text = std::fs::read_to_string(log.path()).unwrap();
    let first = text.lines().next().unwrap();
    std::fs::write(
        log.path(),
        format!("{text}{{\"seq\":4,\"at{first}\n{first}\n"),
    )
    .unwrap();
    assert_eq!(add(Some(&conn), "with the index").seq, 4);
    std::fs::write(
        log.path(),
        format!("{text}{{\"seq\":4,\"at{first}\n{first}\n"),
    )
    .unwrap();
    assert_eq!(add(None, "without it").seq, 4);
}

/// Half a line at the end that is longer than what is read of the file at first.
#[test]
fn a_long_half_line_hides_no_line_before_it() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tidydrive::safe::history::History::new(tmp.path());
    let add = |text: &str| {
        log.add(None, T0, "Sam", "moved", "", text, json!({}))
            .unwrap()
    };
    let one = add("one");
    let mut text = std::fs::read(log.path()).unwrap();
    text.extend_from_slice(&[b'x'; 300_000]);
    std::fs::write(log.path(), text).unwrap();
    let two = add("two");
    assert_eq!((two.seq, &two.prev), (2, &one.hash));
    assert_eq!(log.read_all().unwrap().0.len(), 2);
}
