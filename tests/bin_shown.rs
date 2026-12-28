//! "Empty this drive's Safe Bin" and "Put back all of these" act on what the page showed, and on
//! nothing that came later: a delete that lands between showing and pressing stays, and an old
//! page that does not say what it showed is refused. Only the server's answers are used, so this
//! file also builds on the code before this change. Made-up names only (file 13).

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

/// The helper's id of the part: its disk stands in a dock that gives its own serial number, so a
/// copy of the drive in the same dock has the same key (`ident::key_of`).
const ID: &str = "sdb-DOCK1/sdb1";
const KEY: &str = "7e57d71e_77a5682504eb";
const PLACE: &str = "bin:7e57d71e_77a5682504eb";
/// The most rows of one drive's Safe Bin that the page draws.
const MOST_ON_PAGE: u32 = 500;

struct Bench {
    _place: Place,
    drive: PathBuf,
    _helper: FakeDrives,
    server: Server,
    owner: String,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn bench(fill: impl Fn(&Path)) -> Bench {
    bench_with(None, fill)
}

/// `slow`: the steps of the server that wait (`TIDYDRIVE_SLOW`).
fn bench_with(slow: Option<&str>, fill: impl Fn(&Path)) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let mut part = test_part(&drive, "mounted-rw", "exfat");
    part["id"] = json!(ID);
    let helper = fake_drives(&socket, vec![part]);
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
    let mut env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    env.extend(slow.map(|s| ("TIDYDRIVE_SLOW", s.to_string())));
    let server = launch(&path, port, &env);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        _place: place,
        drive,
        _helper: helper,
        server,
        owner,
    }
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn delete_plan(&self, things: Vec<Value>) -> Reply {
        self.server.post(
            "/api/cleanup/plan",
            &self.owner,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        )
    }

    /// Plan and press a delete on the drive, and wait for its job.
    fn delete(&self, paths: &[&str]) -> Value {
        let plan = self.delete_plan(paths.iter().map(|p| on_drive(p)).collect());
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

    fn section(&self) -> Option<Value> {
        self.server.get("/api/safebin", &self.owner).json()["drives"]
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

/// What the page sends for Empty: the list it was given.
fn ask_for(section: &Value) -> Value {
    json!({"place": PLACE, "typed": "delete for good", "shown": section["shown"], "mark": section["mark"]})
}

fn paths(section: &Value) -> Vec<String> {
    let mut out: Vec<String> = section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

impl Bench {
    fn empty(&self, ask: &Value) -> Reply {
        self.server
            .post("/api/safebin/empty-shown", &self.owner, &ask.to_string())
    }

    /// One item's button on the page: Delete now, or Put back.
    fn one(&self, what: &str, section: &Value, path: &str) -> Reply {
        let rows = section["rows"].as_array().unwrap();
        let row = rows.iter().find(|r| r["path"] == path).unwrap();
        let ask = json!({"batch": row["batch"], "n": row["n"], "place": PLACE,
            "typed": "delete for good", "mark": section["mark"]});
        self.server.post(
            &format!("/api/safebin/{what}"),
            &self.owner,
            &ask.to_string(),
        )
    }

    fn lines(&self, kind: &str) -> usize {
        self.server.get("/api/history", &self.owner).json()["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["kind"] == kind)
            .count()
    }

    fn purged_lines(&self) -> usize {
        self.lines("purged")
    }

    /// Puts files of these numbers into a batch of the drive's bin as a delete does, line by line.
    fn put_in_batch(&self, batch: &str, numbers: std::ops::Range<u32>) {
        let dir = self.bin().join(batch);
        let mut lines = String::new();
        for n in numbers {
            let file = dir.join("items").join(n.to_string());
            std::fs::write(&file, b"later").unwrap();
            // The facts are the file's own, as a delete writes them: another file standing at the
            // item's name is held back by its time.
            let st = std::fs::metadata(&file).unwrap();
            let time = std::os::unix::fs::MetadataExt::mtime(&st) * 1_000_000_000;
            let path = hex_of(format!("Cam/n{n}.jpg").as_bytes());
            for line in [
                json!({"t": "item", "n": n, "kind": "file", "path": path, "parents": [], "size": 5,
                    "mtime_ns": time, "mode": 0, "uid": 0, "gid": 0, "dev": 1, "ino": 1, "hash": "00",
                    "files": 1, "bytes": 5, "group": 0, "keeper": null, "only_copy": true,
                    "retention_days": -1}),
                json!({"t": "moved", "n": n, "at": 1, "ino": 1, "purge_after": null}),
            ] {
                lines.push_str(&line.to_string());
                lines.push('\n');
            }
        }
        std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join("manifest.jsonl"))
            .unwrap()
            .write_all(lines.as_bytes())
            .unwrap();
    }
}

/// The fault: a thing deleted after the page was loaded was removed for good, unseen.
#[test]
fn a_delete_after_the_page_was_loaded_stays() {
    let b = bench(|d| {
        for name in ["a", "b", "late1", "late2"] {
            put_on(d, &format!("Cam/{name}.jpg"), name.as_bytes());
        }
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let page = b.section().unwrap();
    assert_eq!(page["items"], 2, "{page}");
    b.delete(&["Cam/late1.jpg", "Cam/late2.jpg"]);
    let r = b.empty(&ask_for(&page));
    assert_eq!(r.code, 200, "{}", text(&r));
    let now = b.section().expect("what came later is still in the bin");
    assert_eq!(paths(&now), ["Cam/late1.jpg", "Cam/late2.jpg"], "{now}");
    let said = text(&r);
    assert!(said.contains("removed 2 items"), "{said}");
    assert!(
        said.contains("2 things deleted since this page was loaded stay in the Safe Bin."),
        "{said}"
    );
    // It is whole: it comes back with its content.
    let row = &now["rows"].as_array().unwrap()[0];
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": row["batch"], "n": row["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let path = row["path"].as_str().unwrap();
    let name = path.trim_start_matches("Cam/").trim_end_matches(".jpg");
    assert_eq!(
        std::fs::read(b.drive.join(path)).unwrap(),
        name.as_bytes(),
        "{path}"
    );
}

/// The same for a delete that was still filling the very batch the page showed.
#[test]
fn what_came_later_into_a_shown_batch_stays() {
    let b = bench(|d| put_on(d, "Cam/a.jpg", b"aaaa"));
    b.delete(&["Cam/a.jpg"]);
    let page = b.section().unwrap();
    let batch = page["rows"][0]["batch"].as_str().unwrap().to_string();
    b.put_in_batch(&batch, 1..2);
    let r = b.empty(&ask_for(&page));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.bin().join(&batch).join("items/1").exists());
    assert_eq!(paths(&b.section().unwrap()), ["Cam/n1.jpg"]);
    assert!(
        text(&r).contains("1 thing deleted since this page was loaded stays in the Safe Bin."),
        "{}",
        text(&r)
    );
}

/// A page from before this change asks at the old addresses and does not say what it showed:
/// refused in words, nothing removed. The new addresses refuse an ask without the list or mark.
#[test]
fn an_old_page_is_refused() {
    let b = bench(|d| put_on(d, "Cam/a.jpg", b"aaaa"));
    b.delete(&["Cam/a.jpg"]);
    let page = b.section().unwrap();
    let row = &page["rows"][0];
    let before = files_below(&b.bin());
    let empty = json!({"place": PLACE, "typed": "delete for good"});
    let mut list_only = empty.clone();
    list_only["shown"] = page["shown"].clone();
    let mut mark_only = empty.clone();
    mark_only["mark"] = page["mark"].clone();
    let mut one = empty.clone();
    one["batch"] = row["batch"].clone();
    one["n"] = row["n"].clone();
    for (path, ask) in [
        ("empty", &empty),
        ("delete-now", &one),
        ("empty-shown", &list_only),
        ("empty-shown", &mark_only),
        ("delete-shown", &one),
    ] {
        let r = b
            .server
            .post(&format!("/api/safebin/{path}"), &b.owner, &ask.to_string());
        assert_eq!(r.code, 409, "{path} {ask}: {}", text(&r));
        let said = r.json()["error"].as_str().unwrap().to_string();
        assert!(
            said.contains("Load the page again") && said.contains("Nothing was removed"),
            "{said}"
        );
        assert_eq!(files_below(&b.bin()), before, "{path}");
    }
    assert_eq!(b.purged_lines() + b.lines("emptying"), 0);
}

/// A copy of the drive put in its place has the same key, batches and numbers. A press of the
/// page that showed the first one does nothing on it; a page loaded since does.
#[test]
fn another_plug_in_of_the_same_drive_is_left_alone() {
    let b = bench(|d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let page = b.section().unwrap();
    assert!(page["mark"].is_string(), "{page}");
    let before = files_below(&b.bin());
    b._helper.set("id", json!("sdk-DOCK1/sdk1"));
    let now = b.section().expect("the same key");
    assert_eq!(now["shown"], page["shown"], "nothing else tells them apart");
    assert_ne!(now["mark"], page["mark"]);
    for r in [
        b.empty(&ask_for(&page)),
        b.one("delete-shown", &page, "Cam/a.jpg"),
        b.one("put-back", &page, "Cam/a.jpg"),
    ] {
        assert_eq!(r.code, 409, "{}", text(&r));
        assert!(
            text(&r).contains("Load the page again. Nothing was changed."),
            "{}",
            text(&r)
        );
        assert_eq!(files_below(&b.bin()), before);
    }
    assert_eq!(b.purged_lines() + b.lines("emptying"), 0);
    let r = b.one("delete-shown", &now, "Cam/a.jpg");
    assert_eq!(r.code, 200, "{}", text(&r));
    let r = b.empty(&ask_for(&now));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.section().is_none());
}

/// The normal case empties the bin; the same press sent again (its answer was lost) removes
/// nothing more, says so, writes no second History line, and leaves what came in between.
#[test]
fn a_press_sent_again_does_no_harm() {
    let b = bench(|d| {
        for name in ["a", "b", "late"] {
            put_on(d, &format!("Cam/{name}.jpg"), b"xxxx");
        }
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let ask = ask_for(&b.section().unwrap());
    let r = b.empty(&ask);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("removed 2 items"), "{}", text(&r));
    assert!(!text(&r).contains("since this page"), "{}", text(&r));
    assert!(b.section().is_none(), "an empty bin has no section");
    b.delete(&["Cam/late.jpg"]);
    let r = b.empty(&ask);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("Nothing was removed"), "{}", text(&r));
    assert_eq!(paths(&b.section().unwrap()), ["Cam/late.jpg"]);
    assert_eq!((b.lines("emptying"), b.purged_lines()), (1, 1));
}

/// A thing put back after the page was loaded is not touched and not counted as removed: fewer
/// than shown is fine. One new thing of the same size in its stead stays: the count and the
/// bytes are the same as shown, the things are not.
#[test]
fn one_put_back_and_one_new_of_the_same_size() {
    let b = bench(|d| {
        for name in ["a", "b", "new"] {
            put_on(d, &format!("Cam/{name}.jpg"), b"same");
        }
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let page = b.section().unwrap();
    let rows = page["rows"].as_array().unwrap();
    let a = rows.iter().find(|r| r["path"] == "Cam/a.jpg").unwrap();
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": a["batch"], "n": a["n"], "place": PLACE}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    b.delete(&["Cam/new.jpg"]);
    let now = b.section().unwrap();
    assert_eq!(
        (&now["items"], &now["bytes"]),
        (&page["items"], &page["bytes"])
    );
    let r = b.empty(&ask_for(&page));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("removed 1 item "), "{}", text(&r));
    assert!(text(&r).contains("1 thing deleted since"), "{}", text(&r));
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"same");
    assert_eq!(paths(&b.section().unwrap()), ["Cam/new.jpg"]);
}

/// Empty, or Delete now of each, pressed while a delete still fills the bin: what had come when the page was loaded goes,
/// the rest stays whole, and the delete ends as it should.
#[test]
fn a_delete_still_running_keeps_what_it_adds() {
    for one_by_one in [false, true] {
        delete_still_running(one_by_one);
    }
}

fn delete_still_running(one_by_one: bool) {
    let names = ["Cam/0.jpg", "Cam/1.jpg", "Cam/2.jpg", "Cam/3.jpg"];
    let b = bench_with(Some("drive_bin_move:1000"), |d| {
        for name in names {
            put_on(d, name, name.as_bytes());
        }
    });
    let plan = b.delete_plan(names.iter().map(|p| on_drive(p)).collect());
    let plan = plan.json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let r = b
        .server
        .post("/api/cleanup/run", &b.owner, &run.to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = r.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let page = loop {
        if let Some(s) = b.section() {
            break s;
        }
        assert!(Instant::now() < end, "nothing came into the bin");
        std::thread::sleep(Duration::from_millis(20));
    };
    let shown = paths(&page);
    assert!(shown.len() < names.len(), "the delete still runs: {page}");
    if one_by_one {
        for path in &shown {
            let r = b.one("delete-shown", &page, path);
            assert_eq!(r.code, 200, "{}", text(&r));
        }
    } else {
        let r = b.empty(&ask_for(&page));
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    let job = b.wait_job(job);
    assert_eq!(job["state"], "done", "{job}");
    let left: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !shown.iter().any(|s| s == n))
        .collect();
    assert_eq!(paths(&b.section().expect("the rest stays")), left);
    assert!(names.iter().all(|n| !b.drive.join(n).exists()));
}

/// The end line of Empty cannot be written: the count is said all the same. When History cannot be
/// written from the start, nothing is removed.
#[test]
fn the_count_is_kept_when_history_cannot_be_written() {
    let b = bench_with(Some("drive_bin_purge:1500"), |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
        put_on(d, "Cam/c.jpg", b"cccc");
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    let ask = ask_for(&b.section().unwrap());
    let log = b._place.dir.path().join("data/history.log");
    let kept = b._place.dir.path().join("data/history.kept");
    let r = std::thread::scope(|s| {
        let press = s.spawn(|| b.empty(&ask));
        std::thread::sleep(Duration::from_millis(700));
        std::fs::rename(&log, &kept).unwrap();
        std::fs::create_dir(&log).unwrap();
        press.join().unwrap()
    });
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("removed 2 items"), "{}", text(&r));
    assert!(
        text(&r).contains("could not be written to History"),
        "{}",
        text(&r)
    );
    std::fs::remove_dir(&log).unwrap();
    std::fs::rename(&kept, &log).unwrap();
    b.delete(&["Cam/c.jpg"]);
    let ask = ask_for(&b.section().unwrap());
    std::fs::rename(&log, &kept).unwrap();
    std::fs::create_dir(&log).unwrap();
    let r = b.empty(&ask);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("nothing was removed"), "{}", text(&r));
    assert_eq!(paths(&b.section().unwrap()), ["Cam/c.jpg"]);
}

/// A thing that was shown and is not found is said, never counted as removed, and nothing is
/// written of it: on a damaged drive it may still be there. The same for a batch whose manifest
/// cannot be read.
#[test]
fn what_is_not_found_is_said_and_not_called_removed() {
    let b = bench(|d| {
        for name in ["a", "b", "c"] {
            put_on(d, &format!("Cam/{name}.jpg"), b"xxxx");
        }
    });
    b.delete(&["Cam/a.jpg", "Cam/b.jpg"]);
    b.delete(&["Cam/c.jpg"]);
    let page = b.section().unwrap();
    let rows = page["rows"].as_array().unwrap();
    let row = |p: &str| rows.iter().find(|r| r["path"] == p).unwrap().clone();
    let dir = |r: &Value| b.bin().join(r["batch"].as_str().unwrap());
    let (a, c) = (row("Cam/a.jpg"), row("Cam/c.jpg"));
    let file = dir(&a).join("items").join(a["n"].to_string());
    let aside = b._place.dir.path().join("aside");
    std::fs::rename(&file, &aside).unwrap();
    std::fs::write(dir(&c).join("manifest.jsonl"), b"damaged").unwrap();
    let r = b.empty(&ask_for(&page));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("removed 1 item "), "{}", text(&r));
    assert!(
        text(&r).contains("2 things that this page showed were not found"),
        "{}",
        text(&r)
    );
    let manifest = std::fs::read_to_string(dir(&a).join("manifest.jsonl")).unwrap();
    assert_eq!(
        manifest.matches("\"t\":\"purged\"").count(),
        1,
        "{manifest}"
    );
    assert!(dir(&c).join("items").join(c["n"].to_string()).exists());
    // It is found again: it is still listed and comes back.
    std::fs::rename(&aside, &file).unwrap();
    let now = b.section().unwrap();
    assert_eq!(paths(&now), ["Cam/a.jpg"]);
    let r = b.one("put-back", &now, "Cam/a.jpg");
    assert_eq!(r.code, 200, "{}", text(&r));
}

/// Empty that stops part-way (the drive goes away after the first item) says how many went and how
/// many are left, never "Nothing was changed", and has its History line; the same press goes on
/// when the drive is back.
#[test]
fn an_empty_that_stops_part_way_says_what_went() {
    let b = bench_with(Some("drive_bin_purge:2500"), |d| {
        for n in 0..3 {
            put_on(d, &format!("Cam/{n}.jpg"), b"xxxx");
        }
    });
    b.delete(&["Cam/0.jpg", "Cam/1.jpg", "Cam/2.jpg"]);
    let ask = ask_for(&b.section().unwrap());
    let r = std::thread::scope(|s| {
        let press = s.spawn(|| b.empty(&ask));
        // While the first item goes, another stick takes the drive's place.
        std::thread::sleep(Duration::from_millis(1000));
        b._helper.set("uuid", json!("0BADF00D"));
        press.join().unwrap()
    });
    assert_eq!(r.code, 409, "{}", text(&r));
    let said = r.json()["error"].as_str().unwrap().to_string();
    assert!(said.contains("removed 1 item "), "{said}");
    assert!(said.contains("2 items are left"), "{said}");
    assert!(!said.contains("Nothing was"), "{said}");
    assert_eq!(b.purged_lines(), 1);
    b._helper.set("uuid", json!("7E57D71E"));
    std::thread::sleep(Duration::from_millis(2200));
    let r = b.empty(&ask);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("removed 2 items"), "{}", text(&r));
    assert!(b.section().is_none());
    assert_eq!(b.purged_lines(), 2);
}

/// The page draws only the first rows of a long list, and asks about all of them by count and
/// size: Empty takes all that were counted, and still nothing newer.
#[test]
fn a_list_longer_than_the_page_is_emptied_as_counted() {
    let b = bench(|d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/late.jpg", b"late");
    });
    b.delete(&["Cam/a.jpg"]);
    let batch = b.section().unwrap()["rows"][0]["batch"]
        .as_str()
        .unwrap()
        .to_string();
    b.put_in_batch(&batch, 1..MOST_ON_PAGE + 5);
    let page = b.section().unwrap();
    assert_eq!(page["items"], MOST_ON_PAGE + 5);
    assert_eq!(
        page["rows"].as_array().unwrap().len(),
        MOST_ON_PAGE as usize
    );
    b.delete(&["Cam/late.jpg"]);
    let r = b.empty(&ask_for(&page));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(paths(&b.section().unwrap()), ["Cam/late.jpg"]);
}

/// "Put back all of these" on the Archive's Safe Bin sends the mark the page got with the batch:
/// what a delete still running added since stays, and the answer says so.
#[test]
fn put_back_all_of_these_stops_at_the_mark_of_the_page() {
    let place = Place::new();
    for n in 0..3 {
        place.put(&format!("Photos/{n}.jpg"), &noise(n, 100));
    }
    let planted = plant_binned(
        &place,
        &[b"Photos/0.jpg", b"Photos/1.jpg", b"Photos/2.jpg"],
        &[None, None, None],
        30,
        T0,
    );
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let page = server.get("/api/safebin", &owner).json();
    assert_eq!(
        page["batches"][&planted.batch],
        json!({"waiting": 3, "upTo": 2}),
        "{page}"
    );
    // A page loaded when only the first two were in.
    let r = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": planted.batch, "upTo": 1}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(exists(&place, "Photos/0.jpg") && exists(&place, "Photos/1.jpg"));
    assert!(!exists(&place, "Photos/2.jpg"));
    assert!(
        r.json()["not_back"]
            .to_string()
            .contains("1 thing deleted since this page was loaded stays in the Safe Bin."),
        "{}",
        text(&r)
    );
}
