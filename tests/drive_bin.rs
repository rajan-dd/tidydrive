//! T8 (brief 18 section 2): delete on a drive into the drive's own Safe Bin (e, f), identity in
//! it (d), Put back, Delete now and Empty (q), the READ ME never an item (r), a bin TidyDrive
//! did not make (BT.1 7), runs that go to their end when the page goes away or are finished at
//! the next writable mount (BT.1 9). The drive is a plain folder the test build calls a mount
//! of its own; the formats' loop images are in scripts/test-drive-changes.sh. Made-up names
//! only (file 13).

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

    /// What the page sends for Empty: the list it was given.
    fn empty_ask(&self) -> Value {
        let page = self.section(&self.owner).expect("a section");
        let shown = &page["shown"];
        assert!(shown.as_array().is_some_and(|s| !s.is_empty()), "{page}");
        json!({"place": PLACE, "typed": "delete for good", "shown": shown, "mark": page["mark"]})
    }

    fn bin(&self) -> PathBuf {
        self.drive.join(".tidydrive-safebin")
    }
}

/// Group 4, code 1: a list (what the Immich page showed of its files) says nothing of things on
/// a drive. A delete that names both is refused, never planned with the list unread.
#[test]
fn a_delete_on_a_drive_with_a_list_is_refused() {
    let b = bench(&[], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
    let ask = |listed: Value| {
        let things = [on_drive("Cam/a.jpg")];
        let ask = json!({"kind": "things", "things": things, "listed": listed});
        let body = json!({"ask": ask, "days": 30}).to_string();
        b.server.post("/api/cleanup/plan", &b.owner, &body)
    };
    let r = ask(json!([{"id": "f1", "size": 4, "mtime_ns": "1", "ino": "1"}]));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("Nothing was changed."), "{}", text(&r));
    assert_eq!(ask(json!([])).code, 200);
}

/// (e, f, q, r) A delete on a drive: a job, typed MOVE for an only copy of more than one file,
/// the Plan's words; the things wait in the drive's own Safe Bin, which the Safe Bin page shows
/// in a section of its own; the READ ME is never an item; the Archive is untouched.
#[test]
fn a_delete_on_a_drive_goes_to_the_drive_bin() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/Trip/b.jpg", b"bbbbb");
        put_on(d, "Cam/Trip/c.jpg", b"cc");
    });
    let archive = tree(&b.place);
    let plan = b.delete_plan(&b.owner, vec![on_drive("Cam/a.jpg"), on_drive("Cam/Trip")]);
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    let notes = plan["notes"].to_string();
    assert!(
        notes.contains("stays in this drive's Safe Bin until you delete it"),
        "{plan}"
    );
    assert!(
        notes.contains(
            "This drive has no restore points. The Safe Bin on the drive is the way back."
        ),
        "{plan}"
    );
    assert_eq!(plan["files"], 3, "{plan}");
    assert_eq!(plan["onlyCopy"], true);
    assert_eq!(plan["typed"], true, "{plan}");
    // Without MOVE typed: refused, nothing moves.
    let r = b.server.post(
        "/api/cleanup/run",
        &b.owner,
        &json!({"plan": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(b.drive.join("Cam/a.jpg").exists());
    let job = b.delete(&["Cam/a.jpg", "Cam/Trip"]);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.drive.join("Cam/a.jpg").exists() && !b.drive.join("Cam/Trip").exists());
    let section = b.section(&b.owner).expect("a section for the drive");
    assert_eq!(section["items"], 2, "{section}");
    assert_eq!(section["bytes"], 11, "{section}");
    let paths: Vec<&str> = section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert!(
        paths.contains(&"Cam/a.jpg") && paths.contains(&"Cam/Trip"),
        "{section}"
    );
    assert!(!section.to_string().contains("READ ME"), "{section}");
    // The History line names the drive's bin.
    let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
    let moved = lines
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "moved")
        .unwrap()
        .clone();
    assert_eq!(moved["detail"]["place"], PLACE, "{moved}");
    tree_check(&b.place, &archive, &[]);
    // The Archive's Safe Bin holds nothing of it.
    assert_eq!(b.server.get("/api/safebin", &b.owner).json()["total"], 0);
}

/// Family may look at a drive's Safe Bin, not change it; a viewer sees no drive at all.
#[test]
fn only_the_owner_changes_a_drive_and_its_bin() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    b.delete(&["Cam/a.jpg"]);
    let asha = b.server.person(&b.owner, "Asha", "family", &["Photos"]);
    let viewer = b.server.person(&b.owner, "Tara", "viewer", &["Photos"]);
    let r = b.delete_plan(&asha, vec![on_drive("Cam/b.jpg")]);
    assert!(r.code == 403 || r.code == 409, "{} {}", r.code, text(&r));
    assert!(b.drive.join("Cam/b.jpg").exists());
    let s = b.section(&asha).expect("family sees the section");
    assert_eq!(s["canAct"], false, "{s}");
    assert!(
        b.server.get("/api/safebin", &viewer).json()["drives"]
            .as_array()
            .is_none_or(|d| d.is_empty())
    );
    let row = &b.section(&b.owner).unwrap()["rows"][0];
    let r = b.server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": row["batch"], "n": row["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 403, "{}", text(&r));
    let r = b.server.post(
        "/api/safebin/empty-shown",
        &asha,
        &b.empty_ask().to_string(),
    );
    assert_eq!(r.code, 403, "{}", text(&r));
    assert_eq!(b.section(&b.owner).unwrap()["items"], 1);
}

/// (d, q) Put back, never over anything; a name taken there in other capitals keeps it in the
/// bin; Delete now with its words; Empty with its words.
#[test]
fn put_back_delete_now_and_empty_on_a_drive_bin() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
        put_on(d, "Cam/c.jpg", b"cccc");
        put_on(d, "Cam/d.jpg", b"dddd");
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg", "Cam/c.jpg", "Cam/d.jpg"]);
    let rows = b.section(&b.owner).unwrap()["rows"]
        .as_array()
        .unwrap()
        .clone();
    let row = |p: &str| rows.iter().find(|r| r["path"] == p).unwrap().clone();
    // Put back of a: it is back with its content.
    let a = row("Cam/a.jpg");
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": a["batch"], "n": a["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
    // A new B.JPG stands where b was: one name on this format, so b stays in the bin.
    put_on(&b.drive, "Cam/B.JPG", b"new");
    let bb = row("Cam/b.jpg");
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": bb["batch"], "n": bb["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("stays in this drive's Safe Bin"),
        "{}",
        text(&r)
    );
    assert_eq!(std::fs::read(b.drive.join("Cam/B.JPG")).unwrap(), b"new");
    // Delete now: the words, then gone for good.
    let c = row("Cam/c.jpg");
    let mark = b.section(&b.owner).unwrap()["mark"].clone();
    let w = b.server.get(
        &format!(
            "/api/safebin/delete-words/{}/{}?place={PLACE}",
            c["batch"].as_str().unwrap(),
            c["n"]
        ),
        &b.owner,
    );
    assert_eq!(w.code, 200, "{}", text(&w));
    assert_eq!(w.json()["words"], "delete for good");
    let wrong = b.server.post(
        "/api/safebin/delete-shown",
        &b.owner,
        &json!({"batch": c["batch"], "n": c["n"], "typed": "yes", "place": PLACE, "mark": mark})
            .to_string(),
    );
    assert_eq!(wrong.code, 409, "{}", text(&wrong));
    let r = b.server.post(
        "/api/safebin/delete-shown",
        &b.owner,
        &json!({"batch": c["batch"], "n": c["n"], "typed": "delete for good", "place": PLACE, "mark": mark})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.section(&b.owner).unwrap()["items"], 2);
    // Empty: a thing in the folder that is not TidyDrive's stays, and the answer says so.
    std::fs::write(b.bin().join("notes from another computer.txt"), b"keep").unwrap();
    let r = b.server.post(
        "/api/safebin/empty-shown",
        &b.owner,
        &b.empty_ask().to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let said = r.json()["text"].as_str().unwrap().to_string();
    assert!(
        said.contains("2 items") && said.contains("not TidyDrive's"),
        "{said}"
    );
    assert!(b.section(&b.owner).is_none(), "an empty bin has no section");
    assert_eq!(
        std::fs::read(b.bin().join("notes from another computer.txt")).unwrap(),
        b"keep"
    );
    assert!(
        std::fs::read_to_string(b.bin().join("READ ME.txt"))
            .unwrap()
            .len()
            > 10
    );
    // The things left are as they were.
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
    assert!(!b.drive.join("Cam/c.jpg").exists() && !b.drive.join("Cam/d.jpg").exists());
}

/// (d) An item that changed while in the bin is put back with the words that say so.
#[test]
fn an_item_changed_in_a_drive_bin_says_so_when_put_back() {
    let b = bench(&[], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
    b.delete(&["Cam/a.jpg"]);
    let row = b.section(&b.owner).unwrap()["rows"][0].clone();
    let item = b
        .bin()
        .join(row["batch"].as_str().unwrap())
        .join("items")
        .join(row["n"].to_string());
    std::fs::write(&item, b"AAAA").unwrap();
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": row["batch"], "n": row["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        r.json()["text"]
            .as_str()
            .unwrap()
            .contains("changed in the Safe Bin"),
        "{}",
        text(&r)
    );
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"AAAA");
}

/// BT.1 7: a bin TidyDrive did not make is used, never trusted. A manifest that names "..",
/// an absolute path, TidyDrive's own name, or an item that is a link is never put back; a
/// stray file is never an item and never removed.
#[test]
fn a_planted_drive_bin_is_never_trusted() {
    let b = bench(&[], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
    let bin = b.bin();
    let batch = "20261219-120000-abcdef";
    let items = bin.join(batch).join("items");
    std::fs::create_dir_all(&items).unwrap();
    let outside = b.place.dir.path().join("outside.txt");
    std::fs::write(&outside, b"secret").unwrap();
    let mut manifest = String::new();
    manifest.push_str(&json!({"t": "batch", "batch": batch, "version": 1, "created": 1, "by": "owner", "plan": "x", "root_dev": 1}).to_string());
    manifest.push('\n');
    for (n, path) in [
        (0, "../evil.txt"),
        (1, "/etc/evil"),
        (2, "Cam/.tidydrive-safebin"),
        (3, "Cam/link.txt"),
    ] {
        manifest.push_str(&json!({"t": "item", "n": n, "kind": "file", "path": hex_of(path.as_bytes()), "parents": [],
            "size": 6, "mtime_ns": 0, "mode": 0, "uid": 0, "gid": 0, "dev": 1, "ino": 1, "hash": "00", "files": 1,
            "bytes": 6, "group": 0, "keeper": null, "only_copy": true, "retention_days": -1}).to_string());
        manifest.push('\n');
        manifest.push_str(
            &json!({"t": "moved", "n": n, "at": 1, "ino": 1, "purge_after": null}).to_string(),
        );
        manifest.push('\n');
        if n < 3 {
            std::fs::write(items.join(n.to_string()), b"evil!!").unwrap();
        }
    }
    std::os::unix::fs::symlink(&outside, items.join("3")).unwrap();
    std::fs::write(bin.join(batch).join("manifest.jsonl"), manifest).unwrap();
    std::fs::write(bin.join("stray.bin"), b"stray").unwrap();
    std::fs::create_dir_all(bin.join("not-a-batch")).unwrap();
    let section = b.section(&b.owner).expect("the planted batch is listed");
    assert_eq!(section["items"], 4, "{section}");
    for n in 0..4 {
        let r = b.server.post(
            "/api/safebin/put-back",
            &b.owner,
            &json!({"batch": batch, "n": n, "place": PLACE}).to_string(),
        );
        assert_eq!(r.code, 409, "item {n}: {}", text(&r));
    }
    assert!(!b.drive.parent().unwrap().join("evil.txt").exists());
    assert!(!b.drive.join("Cam/link.txt").exists());
    assert_eq!(std::fs::read(&outside).unwrap(), b"secret");
    let r = b.server.post(
        "/api/safebin/empty-shown",
        &b.owner,
        &b.empty_ask().to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        r.json()["text"]
            .as_str()
            .unwrap()
            .contains("2 things in the folder are not TidyDrive's"),
        "{}",
        text(&r)
    );
    assert!(bin.join("stray.bin").exists() && bin.join("not-a-batch").is_dir());
    assert_eq!(
        std::fs::read(&outside).unwrap(),
        b"secret",
        "a link in a bin is removed as a link, never followed"
    );
}

/// (e) Nothing in a drive's bin goes by itself: the daily clean-up of the Safe Bin, run with a
/// clock far past any retention, leaves it.
#[test]
fn retention_never_takes_anything_from_a_drive_bin() {
    let b = bench(&[], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
    b.delete(&["Cam/a.jpg"]);
    let before = files_below(&b.bin());
    let config = tidydrive::config::Config::load(&b.path).unwrap();
    let (engine, clock) = engine(&config);
    clock.advance_days(4000);
    engine.purge_due().unwrap();
    assert_eq!(files_below(&b.bin()), before);
    assert_eq!(b.section(&b.owner).unwrap()["items"], 1);
}

/// BT.1 9: Empty runs to its end in the request when the page goes away in the middle.
#[test]
fn empty_goes_on_when_the_page_goes_away() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_purge:300".into())], |d| {
        for i in 0..5 {
            put_on(d, &format!("Cam/{i}.jpg"), b"x");
        }
    });
    b.delete(&[
        "Cam/0.jpg",
        "Cam/1.jpg",
        "Cam/2.jpg",
        "Cam/3.jpg",
        "Cam/4.jpg",
    ]);
    let body = b.empty_ask().to_string();
    let host = b.server.host();
    let mut s = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
    write!(
        s,
        "POST /api/safebin/empty-shown HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        b.owner,
        body.len()
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(400));
    drop(s);
    let end = Instant::now() + Duration::from_secs(10);
    while b.section(&b.owner).is_some() {
        assert!(Instant::now() < end, "Empty did not go on to its end");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// BT.1 9: Empty cut by a stop of the program in the middle is finished at the next writable
/// mount, once the drive is proven the same: the item it was removing goes, the others stay.
#[test]
fn an_empty_cut_off_is_finished_at_the_next_mount() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "drive_bin_purge:2".into())],
        |d| {
            for i in 0..3 {
                put_on(d, &format!("Cam/{i}.jpg"), b"x");
            }
        },
    );
    b.delete(&["Cam/0.jpg", "Cam/1.jpg", "Cam/2.jpg"]);
    // The program stops dead in the middle: no answer comes.
    let body = b.empty_ask().to_string();
    let host = b.server.host();
    let mut s = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
    write!(
        s,
        "POST /api/safebin/empty-shown HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        b.owner,
        body.len()
    )
    .unwrap();
    b.restart_after_crash();
    drop(s);
    // The section reads the manifest as it is: one item is half removed ("purging").
    let before = b.section(&b.owner).map(|s| s["items"].clone());
    assert_eq!(
        before,
        Some(json!(1)),
        "one gone, one being removed, one waiting"
    );
    // What went is told although the end line was never written.
    let history = b.server.get("/api/history", &b.owner).json()["lines"].clone();
    assert!(
        history
            .to_string()
            .contains("began to empty the Safe Bin of Test Drive: 3 items"),
        "{history}"
    );
    // The first change of the new mount settles it.
    let r = b.server.post(
        "/api/files/plan",
        &b.owner,
        &json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}).to_string(),
    );
    let plan = r.json();
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let manifest_text: String = std::fs::read_dir(b.bin())
        .unwrap()
        .flatten()
        .filter(|e| e.path().join("manifest.jsonl").exists())
        .map(|e| std::fs::read_to_string(e.path().join("manifest.jsonl")).unwrap())
        .collect();
    assert_eq!(
        manifest_text.matches("\"t\":\"purged\"").count(),
        2,
        "{manifest_text}"
    );
    assert_eq!(b.section(&b.owner).unwrap()["items"], 1);
}

/// A delete on a drive that stops part-way (here the drive is no longer the one the Plan was
/// made for, after the first thing went) never says "Nothing was changed": what went is said
/// and is in History.
#[test]
fn a_delete_cut_short_says_what_went() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_move:3000".into())], |d| {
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
    // While the first thing moves, the drive goes away (another stick in its folder).
    std::thread::sleep(Duration::from_millis(700));
    b._helper.set("uuid", json!("0BADF00D"));
    // Brief 18 i (T8 part 2): a delete cut by the drive going away waits for it as "The drive
    // is gone"; the owner's Stop ends it, with what went said (before part 2 it ended failed).
    for _ in 0..600 {
        let j = b
            .server
            .get(&format!("/api/files/jobs/{id}"), &b.owner)
            .json();
        if j["state"] == "waiting" {
            assert!(
                j["message"]
                    .as_str()
                    .unwrap()
                    .contains("Plug it in and allow changes, or press Stop."),
                "{j}"
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_job(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let said = job["message"].as_str().unwrap_or_default().to_string();
    assert!(!said.contains("Nothing was changed"), "{job}");
    assert!(said.contains("1 of 2 things"), "{job}");
    let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
    assert!(
        lines
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["kind"] == "moved" && l["detail"]["partly"] == true),
        "{lines}"
    );
    assert!(!b.drive.join("Cam/a.jpg").exists() && b.drive.join("Cam/b.jpg").exists());
}

/// A POST sent as a page would, whose answer is never read (the tab closes).
fn post_and_leave(b: &Bench, path: &str, body: &Value) -> TcpStream {
    let body = body.to_string();
    let host = b.server.host();
    let mut s = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        b.owner,
        body.len()
    )
    .unwrap();
    s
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
        .map(|mut r| {
            r["mark"] = section["mark"].clone();
            r
        })
        .unwrap_or(Value::Null)
}

/// BT.1 9: Put back on a drive bin goes on to its end when the page goes away in the middle.
#[test]
fn put_back_goes_on_when_the_page_goes_away() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_put_back:1200".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
    });
    b.delete(&["Cam/a.jpg"]);
    let a = row_of(&b, "Cam/a.jpg");
    let s = post_and_leave(
        &b,
        "/api/safebin/put-back",
        &json!({"batch": a["batch"], "n": a["n"], "place": PLACE}),
    );
    std::thread::sleep(Duration::from_millis(300));
    drop(s);
    let end = Instant::now() + Duration::from_secs(10);
    while !b.drive.join("Cam/a.jpg").exists() {
        assert!(Instant::now() < end, "Put back did not go on to its end");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
}

/// BT.1 9: Delete now on a drive bin goes on to its end when the page goes away in the middle.
#[test]
fn delete_now_goes_on_when_the_page_goes_away() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_purge:1200".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let a = row_of(&b, "Cam/a.jpg");
    let s = post_and_leave(
        &b,
        "/api/safebin/delete-shown",
        &json!({"batch": a["batch"], "n": a["n"], "place": PLACE, "mark": a["mark"], "typed": "delete for good"}),
    );
    std::thread::sleep(Duration::from_millis(300));
    drop(s);
    let end = Instant::now() + Duration::from_secs(10);
    while row_of(&b, "Cam/a.jpg") != Value::Null {
        assert!(Instant::now() < end, "Delete now did not go on to its end");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_ne!(row_of(&b, "Cam/b.jpg"), Value::Null, "the other item stays");
}

/// BT.1 9: Put back and Delete now cut by a stop of the program in the middle are finished at
/// the next writable mount: the item being put back is in the bin again (it never moved), whole,
/// and can be put back; the item being removed is gone; nothing is half done.
#[test]
fn cut_put_back_and_delete_now_are_finished_at_the_next_mount() {
    for (step, path, body) in [
        ("drive_put_back", "/api/safebin/put-back", json!({})),
        (
            "drive_bin_purge",
            "/api/safebin/delete-shown",
            json!({"typed": "delete for good"}),
        ),
    ] {
        let mut b = bench(&[("TIDYDRIVE_FAILPOINT", format!("{step}:1"))], |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
        });
        b.delete(&["Cam/a.jpg"]);
        let a = row_of(&b, "Cam/a.jpg");
        let mut ask = body.clone();
        ask["batch"] = a["batch"].clone();
        ask["n"] = a["n"].clone();
        ask["place"] = json!(PLACE);
        ask["mark"] = a["mark"].clone();
        let s = post_and_leave(&b, path, &ask);
        b.restart_after_crash();
        drop(s);
        // The first change of the new mount settles it.
        let r = b.server.post(
            "/api/files/plan",
            &b.owner,
            &json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")})
                .to_string(),
        );
        let plan = r.json();
        let r = b.server.post(
            "/api/files/run",
            &b.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        );
        assert_eq!(r.code, 200, "{step}: {}", text(&r));
        let manifest: String = std::fs::read_dir(b.bin())
            .unwrap()
            .flatten()
            .filter(|e| e.path().join("manifest.jsonl").exists())
            .map(|e| std::fs::read_to_string(e.path().join("manifest.jsonl")).unwrap())
            .collect();
        if step == "drive_put_back" {
            // It never moved: in the bin again, whole, and Put back brings it.
            assert!(manifest.contains("\"t\":\"putting_back\""), "{manifest}");
            assert!(!b.drive.join("Cam/a.jpg").exists());
            let a = row_of(&b, "Cam/a.jpg");
            assert_ne!(a, Value::Null, "{step}: the item is listed again");
            let r = b.server.post(
                "/api/safebin/put-back",
                &b.owner,
                &json!({"batch": a["batch"], "n": a["n"], "place": PLACE}).to_string(),
            );
            assert_eq!(r.code, 200, "{}", text(&r));
            assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
        } else {
            assert_eq!(
                manifest.matches("\"t\":\"purging\"").count(),
                manifest.matches("\"t\":\"purged\"").count(),
                "{manifest}"
            );
            assert_eq!(row_of(&b, "Cam/a.jpg"), Value::Null);
        }
    }
}

/// Ruling CY 2: a put back on a drive stopped dead right after its rename. Its name is written once
/// more, and when that cannot be saved, it is written down before the books say "put back".
#[test]
fn a_put_back_cut_after_its_rename_is_named_again() {
    for fails in [true, false] {
        let point = ("TIDYDRIVE_FAILPOINT", "drive_put_back_done:1".to_string());
        let mut b = bench(&[point], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
        b.delete(&["Cam/a.jpg"]);
        let a = row_of(&b, "Cam/a.jpg");
        let ask = json!({"batch": a["batch"], "n": a["n"], "place": PLACE});
        let s = post_and_leave(&b, "/api/safebin/put-back", &ask);
        let step = if fails { 1 } else { 1000 };
        b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
        b.env
            .push(("TIDYDRIVE_FAILSTEP", format!("put_back_again_sync:{step}")));
        b.restart_after_crash();
        drop(s);
        let ask = json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")});
        let r = b.server.post("/api/files/plan", &b.owner, &ask.to_string());
        let plan = r.json();
        let run = json!({"id": plan["id"], "confirm": plan["button"]}).to_string();
        let r = b.server.post("/api/files/run", &b.owner, &run);
        assert_eq!(r.code, 200, "{}", text(&r));
        assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
        assert_eq!(row_of(&b, "Cam/a.jpg"), Value::Null, "not in the bin");
        let conn = tidydrive::db::open(&b.place.dir.path().join("data/tidydrive.db")).unwrap();
        let noted: i64 = conn
            .query_row(
                "SELECT count(*) FROM unsaved WHERE path=CAST('Cam/a.jpg' AS BLOB)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(noted, i64::from(fails), "fails: {fails}");
    }
}

/// Planning P5-2 (T8 part 6): a delete on a drive cut short writes its "moved part of it" History
/// line first, then ends its row. The program stopped dead between the two and started again:
/// the job ends stopped with exactly one such line, and what went can be put back.
#[test]
fn a_delete_cut_short_and_stopped_between_its_line_and_its_end_has_one_line() {
    let mut b = bench(
        &[
            ("TIDYDRIVE_SLOW", "drive_bin_move:3000".into()),
            ("TIDYDRIVE_FAILPOINT", "drive_end_between:1".into()),
        ],
        |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
            put_on(d, "Cam/b.jpg", b"bbbb");
        },
    );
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
    std::thread::sleep(Duration::from_millis(700));
    b._helper.set("uuid", json!("0BADF00D"));
    for _ in 0..600 {
        let j = b
            .server
            .get(&format!("/api/files/jobs/{id}"), &b.owner)
            .json();
        if j["state"] == "waiting" {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Stop: its line is written, then the program stops dead before the row ends.
    let _ = b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    b.restart_after_crash();
    b._helper.set("uuid", json!("7E57D71E"));
    let job = b.wait_job(id);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap_or_default()
            .contains("1 of 2 things"),
        "{job}"
    );
    let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
    let partly = lines
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| {
            l["kind"] == "moved" && l["detail"]["partly"] == true && l["detail"]["job"] == id
        })
        .count();
    assert_eq!(partly, 1, "exactly one line for what went: {lines}");
    // What went is in the drive's Safe Bin, and comes back.
    assert!(!b.drive.join("Cam/a.jpg").exists() && b.drive.join("Cam/b.jpg").exists());
    let a = row_of(&b, "Cam/a.jpg");
    assert_ne!(a, Value::Null, "the item is listed in the drive's Safe Bin");
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": a["batch"], "n": a["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
}

/// After the merge of T9 on T8 (planning BT.2 ruling 11): a delete that names a thing of a
/// Windows share together with a thing of a drive goes to the drive's delete (`names_a_drive`)
/// and stops there in the share's words, by rule (409), whichever comes first, before anything
/// is looked up (a pass-through arm met the role check only after the drive's thing had been
/// resolved: 403): a share key is never taken for a drive key, and nothing on the drive moves.
#[test]
fn a_delete_naming_a_share_and_a_drive_is_refused_in_the_shares_words() {
    let b = bench(&[], |d| put_on(d, "Cam/a.jpg", b"aaaa"));
    let share = json!({"place": "share:0123456789abcdef", "rel": hex_of(b"notes.txt")});
    for things in [
        vec![on_drive("Cam/a.jpg"), share.clone()],
        vec![share.clone(), on_drive("Cam/a.jpg")],
    ] {
        let r = b.delete_plan(&b.owner, things.clone());
        assert_eq!(r.code, 409, "{things:?}: {}", text(&r));
        assert!(
            text(&r).contains(
                "Nothing on a Windows share can be changed in TidyDrive. Nothing was changed."
            ),
            "{things:?}: {}",
            text(&r)
        );
    }
    assert!(b.drive.join("Cam/a.jpg").exists());
    assert!(!b.bin().exists(), "no Safe Bin was made on the drive");
}

/// Put back, Delete now and Empty on a drive are done on the drive first; their History line
/// comes after. Stopped dead before the line: the first change of the next mount writes it,
/// once, naming the person and what it was.
#[test]
fn a_drive_bin_action_stopped_before_its_history_line_gets_it_at_the_next_mount() {
    let delete = "delete for good";
    for (path, kind, says) in [
        ("put-back", "put_back", "put back on Test Drive: Cam/a.jpg"),
        ("delete-shown", "purged", "removed Cam/a.jpg ("),
        ("empty-shown", "purged", "removed Cam/a.jpg ("),
    ] {
        let point = ("TIDYDRIVE_FAILPOINT", "drive_bin_line:1".to_string());
        let mut b = bench(&[point], |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
            put_on(d, "Cam/b.jpg", b"bbbb");
        });
        b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
        let a = row_of(&b, "Cam/a.jpg");
        let mark = b.section(&b.owner).unwrap()["mark"].clone();
        let ask = match path {
            "empty-shown" => b.empty_ask(),
            _ => {
                json!({"batch": a["batch"], "n": a["n"], "place": PLACE, "typed": delete, "mark": mark})
            }
        };
        let s = post_and_leave(&b, &format!("/api/safebin/{path}"), &ask);
        b.restart_after_crash();
        drop(s);
        let of_kind = |b: &Bench| -> Vec<Value> {
            b.server.get("/api/history", &b.owner).json()["lines"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|l| l["kind"] == kind)
                .cloned()
                .collect()
        };
        for name in ["Trip", "New"] {
            let ask = json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(name.as_bytes())});
            let plan = b.server.post("/api/files/plan", &b.owner, &ask.to_string());
            let plan = plan.json();
            let run = json!({"id": plan["id"], "confirm": plan["button"]}).to_string();
            let r = b.server.post("/api/files/run", &b.owner, &run);
            assert_eq!(r.code, 200, "{path}: {}", text(&r));
            let lines = of_kind(&b);
            assert_eq!(lines.len(), 1, "{path}: {lines:?}");
            let said = lines[0]["text"].as_str().unwrap();
            assert!(said.starts_with("Sam ") && said.contains(says), "{said}");
        }
        // One that goes to its end after that has its own line, and only that one.
        let r = b.server.post(
            "/api/safebin/empty-shown",
            &b.owner,
            &b.empty_ask().to_string(),
        );
        assert_eq!(r.code, 200, "{path}: {}", text(&r));
        assert!(b.section(&b.owner).is_none());
        let want = if kind == "purged" { 2 } else { 1 };
        assert_eq!(of_kind(&b).len(), want, "{path}");
    }
}

/// The save of a drive's folder failed as a thing went from it to the drive's Safe Bin: another
/// program's file that came into that folder may have been in the same save.
#[test]
fn a_failed_save_as_a_thing_leaves_a_drives_folder_is_a_doubt_about_its_other_files() {
    let b = bench(
        &[("TIDYDRIVE_FAILSTEP", "drive_bin_move_sync:1".into())],
        |d| {
            put_on(d, "Cam/a.jpg", &noise(5, 1000));
            put_on(d, "Cam/theirs.jpg", &noise(6, 1000));
        },
    );
    let job = b.delete(&["Cam/a.jpg"]);
    assert_eq!(job["state"], "done", "{job}");
    // Who asks next, or the worker's regular look, writes it down.
    let end = Instant::now() + Duration::from_secs(20);
    let noted = || -> i64 {
        let sql = "SELECT count(*) FROM unsaved WHERE path=CAST('Cam/theirs.jpg' AS BLOB)";
        let db = b.place.dir.path().join("data/tidydrive.db");
        tidydrive::db::open(&db)
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    };
    while noted() == 0 {
        assert!(Instant::now() < end, "it was not noted");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A folder put back on a drive to a path where one in doubt was, with a folder on its way that
/// is made again and was in doubt too: they are other ones, and take things in.
#[test]
fn a_folder_put_back_where_one_in_doubt_was_takes_things_in() {
    let b = bench(&[], |d| put_on(d, "Cam/Sub/a.jpg", &noise(5, 1000)));
    b.delete(&["Cam/Sub"]);
    // Others were at both paths, may not be saved, and are gone.
    let place = tidydrive::places::Place::Drive(KEY.into());
    let conn = tidydrive::db::open(&b.place.dir.path().join("data/tidydrive.db")).unwrap();
    std::fs::rename(b.drive.join("Cam"), b.drive.join("Old Cam")).unwrap();
    std::fs::create_dir_all(b.drive.join("Cam/Sub")).unwrap();
    let is = |path: &str| -> bool {
        let (up, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = tidydrive::safe::disk::Folder::open_path(&b.drive.join(up)).unwrap();
        let st = dir.stat(name.as_bytes()).unwrap();
        tidydrive::safe::unsaved::is(&conn, &place, &dir, path.as_bytes(), &st).unwrap()
    };
    for path in ["Cam/Sub", "Cam"] {
        let (up, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = tidydrive::safe::disk::Folder::open_path(&b.drive.join(up)).unwrap();
        let st = dir.stat(name.as_bytes()).unwrap();
        tidydrive::safe::unsaved::note_unsure(&conn, &place, &dir, path.as_bytes(), &st).unwrap();
        assert!(is(path));
    }
    // Kept elsewhere, so that no new folder gets their numbers.
    std::fs::rename(b.drive.join("Cam"), b.drive.join("Others")).unwrap();
    let a = row_of(&b, "Cam/Sub");
    let ask = json!({"batch": a["batch"], "n": a["n"], "place": PLACE});
    let r = b
        .server
        .post("/api/safebin/put-back", &b.owner, &ask.to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.drive.join("Cam/Sub/a.jpg").exists());
    assert!(!is("Cam"), "the folder made on the way");
    assert!(!is("Cam/Sub"), "the folder put back");
    assert!(is("Others"), "the one noted");
}

/// A put back on a drive stopped dead right after its rename, and the thing holds something else
/// at the next start: it is in doubt, and the other files of its folder are not, as nobody saw a
/// save fail.
#[test]
fn a_cut_put_back_with_other_content_is_a_doubt_about_itself_only() {
    let point = ("TIDYDRIVE_FAILPOINT", "drive_put_back_done:1".to_string());
    let mut b = bench(&[point], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/theirs.jpg", b"bbbb");
    });
    b.delete(&["Cam/a.jpg"]);
    let a = row_of(&b, "Cam/a.jpg");
    let ask = json!({"batch": a["batch"], "n": a["n"], "place": PLACE});
    let s = post_and_leave(&b, "/api/safebin/put-back", &ask);
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    put_on(&b.drive, "Cam/a.jpg", b"another");
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    drop(s);
    let ask = json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")});
    let plan = (b.server)
        .post("/api/files/plan", &b.owner, &ask.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"]}).to_string();
    let r = b.server.post("/api/files/run", &b.owner, &run);
    assert_eq!(r.code, 200, "{}", text(&r));
    let conn = tidydrive::db::open(&b.place.dir.path().join("data/tidydrive.db")).unwrap();
    let noted: String = conn
        .query_row(
            "SELECT group_concat(CAST(path AS TEXT)) FROM unsaved",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(noted, "Cam/a.jpg");
}

/// A thing that is in the drive's Safe Bin counts as moved, also when the error came after its
/// rename: its "moved" line was refused, or its folder could not be saved.
#[test]
fn a_delete_whose_error_came_after_the_move_says_that_it_moved() {
    for step in ["drive_bin_moved_line:1", "drive_bin_move_sync:1"] {
        let env = [("TIDYDRIVE_FAILSTEP", step.to_string())];
        let b = bench(&env, |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
            put_on(d, "Cam/b.jpg", b"bbbb");
        });
        let job = b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
        assert!(!b.drive.join("Cam/a.jpg").exists(), "{step}");
        assert_eq!(job["state"], "done", "{step}: {job}");
        assert_eq!(job["doneFiles"], 2, "{step}: {job}");
        let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
        let mut lines = lines.as_array().unwrap().iter();
        let line = lines.find(|l| l["kind"] == "moved").expect("a line");
        let said = line["text"].as_str().unwrap();
        assert!(said.contains("moved 2 files"), "{step}: {said}");
        assert_eq!(b.section(&b.owner).unwrap()["items"], 2, "{step}");
    }
}

impl Bench {
    /// One batch per thing, and its row on the Safe Bin page.
    fn batches_of(&self, paths: &[&str]) -> Vec<Value> {
        let one = |p: &&str| {
            self.delete(&[p]);
            let rows = self.section(&self.owner).unwrap()["rows"].clone();
            let mut rows = rows.as_array().unwrap().iter();
            rows.find(|r| r["path"] == **p).unwrap().clone()
        };
        paths.iter().map(one).collect()
    }

    fn delete_now(&self, row: &Value) -> Reply {
        let mark = self.section(&self.owner).unwrap()["mark"].clone();
        let body = json!({"batch": row["batch"], "n": row["n"], "typed": "delete for good", "place": PLACE, "mark": mark});
        self.server
            .post("/api/safebin/delete-shown", &self.owner, &body.to_string())
    }

    fn empty(&self) -> Reply {
        let body = self.empty_ask().to_string();
        self.server
            .post("/api/safebin/empty-shown", &self.owner, &body)
    }

    /// The batches that lines of History name as removed for good, oldest first.
    fn told_gone(&self) -> Vec<String> {
        let lines = self.server.get("/api/history", &self.owner).json()["lines"].clone();
        let mut out = Vec::new();
        for l in lines.as_array().unwrap().iter().rev() {
            if l["kind"] == "purged" {
                match l["detail"]["gone"].as_array() {
                    Some(gone) => out.extend(gone.iter().map(|g| g["batch"].clone())),
                    None => out.push(l["batch"].clone()),
                }
            }
        }
        out.iter().map(|b| b.as_str().unwrap().into()).collect()
    }

    /// Whether the History file can be written (a folder stands in its place meanwhile).
    fn history_takes_lines(&self, yes: bool) {
        let data = self.place.dir.path().join("data");
        let (file, aside) = (data.join("history.log"), data.join("aside.log"));
        if yes {
            std::fs::remove_dir(&file).unwrap();
            std::fs::rename(aside, file).unwrap();
        } else {
            std::fs::rename(&file, aside).unwrap();
            std::fs::create_dir(file).unwrap();
        }
    }
}

/// A removal for good whose History line could not be written is told before the batch that
/// knows of it goes, whatever action comes next.
#[test]
fn a_batch_goes_only_after_its_removal_is_in_history() {
    for next in ["delete now", "empty", "put back"] {
        let b = bench(&[], |d| {
            put_on(d, "Cam/a.jpg", b"aaaa");
            put_on(d, "Cam/b.jpg", b"bbbb");
        });
        let rows = b.batches_of(&["Cam/a.jpg", "Cam/b.jpg"]);
        let id = |i: usize| rows[i]["batch"].as_str().unwrap().to_string();
        b.history_takes_lines(false);
        let r = b.delete_now(&rows[0]);
        // It is gone, and the answer says that History does not have it yet.
        assert_eq!(r.code, 200, "{}", text(&r));
        assert!(
            text(&r).contains("could not be written to History now"),
            "{}",
            text(&r)
        );
        assert!(b.bin().join(id(0)).exists(), "the batch waits for its line");
        assert!(b.told_gone().is_empty());
        b.history_takes_lines(true);
        let mut want = vec![id(1), id(0)];
        let r = match next {
            "delete now" => b.delete_now(&rows[1]),
            "empty" => b.empty(),
            _ => {
                want.remove(0);
                let body = json!({"batch": rows[1]["batch"], "n": rows[1]["n"], "place": PLACE});
                b.server
                    .post("/api/safebin/put-back", &b.owner, &body.to_string())
            }
        };
        assert_eq!(r.code, 200, "{}", text(&r));
        let mut told = b.told_gone();
        want.sort();
        told.sort();
        assert_eq!(told, want, "{next}");
        assert!(
            !b.bin().join(id(0)).exists(),
            "{next}: it is told, so it goes"
        );
    }
}

/// One item of an Empty cannot be removed: it is held, the rest goes, and the next Empty takes
/// it. History says each time what went, and nothing else.
#[test]
fn an_empty_that_ends_in_an_error_says_what_went() {
    let env = [("TIDYDRIVE_FAILSTEP", "drive_bin_remove:2".to_string())];
    let b = bench(&env, |d| {
        for n in ["a", "b", "c"] {
            put_on(d, &format!("Cam/{n}.jpg"), b"aaaa");
        }
    });
    let rows = b.batches_of(&["Cam/a.jpg", "Cam/b.jpg", "Cam/c.jpg"]);
    // As Empty goes through them.
    let mut order: Vec<&str> = rows.iter().map(|r| r["batch"].as_str().unwrap()).collect();
    order.sort();
    let newest = || -> String {
        let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
        lines[0]["text"].as_str().unwrap().to_string()
    };
    let r = b.empty();
    assert_eq!(r.code, 200, "{}", text(&r));
    for said in [newest(), text(&r)] {
        assert!(said.contains("removed 2 items (8 bytes)"), "{said}");
        assert!(
            said.contains("1 item cannot be removed now and stayed"),
            "{said}"
        );
    }
    assert_eq!(
        b.told_gone(),
        [order[0], order[2]],
        "not the one that stayed"
    );
    let section = b.section(&b.owner).unwrap();
    assert_eq!(section["items"], 1, "{section}");
    assert_eq!(section["rows"][0]["batch"], order[1], "{section}");
    assert!(b.bin().join(order[1]).exists());
    let r = b.empty();
    assert_eq!(r.code, 200, "{}", text(&r));
    for said in [newest(), text(&r)] {
        assert!(said.contains("removed 1 item (4 bytes)"), "{said}");
        assert!(!said.contains("stayed"), "{said}");
    }
    assert_eq!(b.told_gone(), [order[0], order[2], order[1]]);
    assert!(b.section(&b.owner).is_none());
}
