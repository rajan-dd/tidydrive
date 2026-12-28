//! Undo and deletes on a drive that do only a part, and Undo after the drive was plugged in
//! again (stage formats, second list: OPS2-3, 4, 5, 6 and the app's part of DRIVES-8). The drive
//! is a plain folder the test build calls a mount of its own. Another plug-in is played with
//! what a FAT or exFAT driver does then: every file and folder gets another inode number, and a
//! time is read back rounded to 2 seconds. The real formats are looked at in the test guest
//! (scripts/test-drive-changes.sh). Made-up names only (file 13).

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
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";

struct Bench {
    place: Place,
    drive: PathBuf,
    server: Server,
    owner: String,
    helper: FakeDrives,
}

fn bench(fstype: &str, env: &[(&str, &str)], fill: impl Fn(&Path)) -> Bench {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Trip/{i}.jpg"), &noise(10 + i, 3000));
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", fstype)]);
    let mut all: Vec<(&str, String)> = env.iter().map(|(k, v)| (*k, v.to_string())).collect();
    all.push(("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string()));
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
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
        drive,
        server,
        owner,
        helper,
    }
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
    fn post(&self, path: &str, body: Value) -> Reply {
        self.server.post(path, &self.owner, &body.to_string())
    }

    /// Plan and press; the answer of the press.
    fn act(&self, req: Value) -> Value {
        let plan = self.post("/api/files/plan", req);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        assert_eq!(plan["problem"].as_str().unwrap_or(""), "", "{plan}");
        let r = self.post(
            "/api/files/run",
            json!({"id": plan["id"], "confirm": plan["button"]}),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    }

    /// Plan and press a delete of these things of the drive; the job's id.
    fn delete(&self, paths: &[&str]) -> i64 {
        let things: Vec<Value> = paths.iter().map(|p| on_drive(p)).collect();
        let plan = self.post(
            "/api/cleanup/plan",
            json!({"ask": {"kind": "things", "things": things}, "days": 30}),
        );
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let r = self.post(
            "/api/cleanup/run",
            json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["job"].as_i64().unwrap()
    }

    fn undo(&self, seq: i64) -> Reply {
        self.post("/api/files/undo", json!({"seq": seq}))
    }

    /// Presses Undo, which must be taken, and waits for its job when it is one.
    fn undone(&self, seq: i64) {
        let r = self.undo(seq);
        assert_eq!(r.code, 200, "{}", text(&r));
        if let Some(job) = r.json()["job"].as_i64() {
            assert_eq!(self.end_of(job)["state"], "done");
        }
    }

    fn stop(&self, job: i64) {
        let r = self.post("/api/files/jobs/stop", json!({"id": job}));
        assert_eq!(r.code, 200, "{}", text(&r));
    }

    fn end_of(&self, job: i64) -> Value {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let j = self
                .server
                .get(&format!("/api/files/jobs/{job}"), &self.owner)
                .json();
            if matches!(j["state"].as_str(), Some("done" | "failed" | "stopped")) {
                return j;
            }
            assert!(Instant::now() < end, "the job did not end: {j}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_journal(&self, job: i64, word: &str) {
        let path = self.place.dir.path().join(format!("data/jobs/{job}.log"));
        let end = Instant::now() + Duration::from_secs(30);
        while !std::fs::read_to_string(&path)
            .unwrap_or_default()
            .contains(word)
        {
            assert!(Instant::now() < end, "no {word} in the journal of {job}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The newest History line of this kind.
    fn line(&self, kind: &str) -> Value {
        let lines = self.server.get("/api/history", &self.owner).json()["lines"].clone();
        lines
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} line in {lines}"))
            .clone()
    }

    /// Copies two files of the Archive onto the drive; the line's number and the two paths on
    /// the drive, in the order an Undo takes them.
    fn two_copied(&self) -> (i64, Vec<String>) {
        let job = self.act(
            json!({"action": "copy", "things": [in_archive("Trip/0.jpg"), in_archive("Trip/1.jpg")],
                   "to": on_drive("")}),
        )["job"]
            .as_i64()
            .expect("a copy is a job");
        assert_eq!(self.end_of(job)["state"], "done");
        let line = self.line("copied_to");
        let made = line["detail"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| String::from_utf8(hex::decode(i["to"].as_str().unwrap()).unwrap()).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(made.len(), 2, "{line}");
        (line["seq"].as_i64().unwrap(), made)
    }
}

/// OPS2-3: an Undo on a drive that left a thing undid only a part. The line says which part, and
/// what stayed can be undone again from the line of the copy.
#[test]
fn an_undo_on_a_drive_that_left_something_can_be_pressed_again() {
    let b = bench(
        "exfat",
        &[("TIDYDRIVE_SLOW", "drive_bin_move:2000")],
        |_| {},
    );
    let (seq, made) = b.two_copied();
    let second = b.drive.join(&made[1]);
    let (was, time) = (
        std::fs::read(&second).unwrap(),
        std::fs::metadata(&second).unwrap().modified().unwrap(),
    );
    let r = b.undo(seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = r.json()["job"].as_i64().unwrap();
    // While the first thing goes, somebody writes to the second: it stays.
    b.wait_journal(job, "bin_batch");
    std::fs::write(&second, b"written by somebody").unwrap();
    assert_eq!(b.end_of(job)["state"], "done");
    assert!(!b.drive.join(&made[0]).exists() && second.exists());
    let line = b.line("moved");
    assert_eq!(line["detail"]["undo_part"], true, "{line}");
    assert!(line["detail"]["undo"].is_null(), "{line}");
    assert_eq!(line["detail"]["of"], seq, "{line}");
    assert_eq!(
        line["detail"]["items"],
        json!([{"from": hex_of(made[0].as_bytes())}]),
        "{line}"
    );
    // As it is now it is not what the copy made: refused, and never "undone already".
    let r = b.undo(seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(!text(&r).contains("undone already"), "{}", text(&r));
    assert_eq!(std::fs::read(&second).unwrap(), b"written by somebody");
    // The very copy again: the rest is undone, and then all of it is.
    std::fs::write(&second, was).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&second)
        .unwrap()
        .set_modified(time)
        .unwrap();
    b.undone(seq);
    assert!(!second.exists());
    let r = b.undo(seq);
    assert!(text(&r).contains("undone already"), "{}", text(&r));
}

/// OPS2-3, `finish_drive_job`: the same for an Undo that was stopped part-way.
#[test]
fn a_stopped_undo_on_a_drive_can_be_pressed_again() {
    let b = bench(
        "exfat",
        &[("TIDYDRIVE_SLOW", "drive_bin_move:2000")],
        |_| {},
    );
    let (seq, made) = b.two_copied();
    let r = b.undo(seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = r.json()["job"].as_i64().unwrap();
    b.wait_journal(job, "bin_batch");
    b.stop(job);
    assert_eq!(b.end_of(job)["state"], "stopped");
    assert!(!b.drive.join(&made[0]).exists() && b.drive.join(&made[1]).exists());
    let line = b.line("moved");
    assert_eq!(line["detail"]["partly"], true, "{line}");
    assert_eq!(line["detail"]["undo_part"], true, "{line}");
    assert_eq!(line["detail"]["of"], seq, "{line}");
    b.undone(seq);
    assert!(!b.drive.join(&made[1]).exists());
    let r = b.undo(seq);
    assert!(text(&r).contains("undone already"), "{}", text(&r));
}

/// OPS2-5: a stopped delete counts only what went, never what stayed.
#[test]
fn a_stopped_delete_does_not_count_what_stayed() {
    let b = bench("exfat", &[("TIDYDRIVE_SLOW", "drive_bin_move:3000")], |d| {
        for n in ["a", "b", "c", "d"] {
            put_on(d, &format!("Cam/{n}.jpg"), n.as_bytes());
        }
    });
    let job = b.delete(&["Cam/a.jpg", "Cam/b.jpg", "Cam/c.jpg", "Cam/d.jpg"]);
    // b changes while a goes, so it stays; the stop comes while c goes.
    b.wait_journal(job, "bin_batch");
    std::fs::write(b.drive.join("Cam/b.jpg"), b"written by somebody").unwrap();
    b.wait_journal(job, "bin_stayed");
    b.stop(job);
    let end = b.end_of(job);
    assert_eq!(end["state"], "stopped", "{end}");
    let there = |n: &str| b.drive.join(format!("Cam/{n}.jpg")).exists();
    assert!(!there("a") && there("b") && !there("c") && there("d"));
    let said = end["message"].as_str().unwrap();
    assert!(said.contains("2 of 4 things"), "{said}");
    assert!(
        b.line("moved")["text"]
            .as_str()
            .unwrap()
            .contains("2 of 4 things")
    );
}

fn set_time(path: &Path, ns: i64) {
    let t = std::time::UNIX_EPOCH + Duration::from_nanos(ns as u64);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn time_of(path: &Path) -> i64 {
    std::fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64
}

/// The drive plugged in again, as a FAT driver shows it: everything below `dir` has another inode
/// number, and each file's time is the one on the disk (whole 2 seconds), `earlier` minutes
/// earlier (a drive opened with the server's time zone, `time_offset`).
fn plugged_in_again(dir: &Path, earlier: i64) {
    // The whole list first: each name below is made anew while this goes on.
    let names: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    for p in names {
        let new = dir.join(".fresh");
        if p.is_dir() {
            plugged_in_again(&p, earlier);
            std::fs::create_dir(&new).unwrap();
            let inside: Vec<_> = std::fs::read_dir(&p).unwrap().collect();
            for c in inside {
                let c = c.unwrap();
                std::fs::rename(c.path(), new.join(c.file_name())).unwrap();
            }
            std::fs::remove_dir(&p).unwrap();
        } else {
            let t = time_of(&p) / 2_000_000_000 * 2_000_000_000 - earlier * 60_000_000_000;
            std::fs::copy(&p, &new).unwrap();
            set_time(&new, t);
        }
        std::fs::rename(&new, &p).unwrap();
    }
}

fn hexed(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| hex_of(n.as_bytes())).collect()
}

/// Every kind of change on a drive whose Undo compares files, made on `b`; the numbers of their
/// History lines, newest last.
fn changes(b: &Bench) -> Vec<(&'static str, i64)> {
    let done = |r: Value| r["seq"].as_i64().expect("done at once");
    let mut out = vec![
        (
            "rename",
            done(b.act(
                json!({"action": "rename", "things": [on_drive("Cam/a.jpg")],
                              "name": hex_of(b"a2.jpg")}),
            )),
        ),
        (
            "rename many",
            done(b.act(json!({"action": "rename_many",
                              "things": [on_drive("Cam/b.jpg"), on_drive("Cam/c.jpg")],
                              "names": hexed(&["b2.jpg", "c2.jpg"])}))),
        ),
        (
            "move",
            done(
                b.act(json!({"action": "move", "things": [on_drive("Cam/d.jpg")],
                              "to": on_drive("Other")})),
            ),
        ),
        (
            "new folder",
            done(b.act(json!({"action": "new_folder", "to": on_drive(""),
                              "name": hex_of(b"New")}))),
        ),
        (
            "new file",
            done(b.act(json!({"action": "new_file", "to": on_drive(""),
                              "name": hex_of(b"new.txt")}))),
        ),
    ];
    let job = b.act(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("")}));
    assert_eq!(b.end_of(job["job"].as_i64().unwrap())["state"], "done");
    out.push(("copy", b.line("copied_to")["seq"].as_i64().unwrap()));
    out
}

fn a_cam(d: &Path) {
    for n in ["a", "b", "c", "d"] {
        put_on(d, &format!("Cam/{n}.jpg"), n.as_bytes());
    }
    std::fs::create_dir(d.join("Other")).unwrap();
}

fn all_undone(b: &Bench) {
    for n in ["a", "b", "c", "d"] {
        assert_eq!(
            std::fs::read(b.drive.join(format!("Cam/{n}.jpg"))).unwrap(),
            n.as_bytes()
        );
    }
    for gone in ["New", "new.txt", "Trip", "Other/d.jpg", "Cam/a2.jpg"] {
        assert!(!b.drive.join(gone).exists(), "{gone}");
    }
    assert_eq!(
        std::fs::read_dir(b.place.root().join("Trip"))
            .unwrap()
            .count(),
        3
    );
}

/// OPS2-4: Undo works after the drive was plugged in again, on FAT and on exFAT, by the size and
/// the time of each file; a file that is another one now is still refused.
#[test]
fn undo_on_a_drive_that_was_plugged_in_again() {
    for fstype in ["vfat", "exfat"] {
        let b = bench(fstype, &[], a_cam);
        let lines = changes(&b);
        plugged_in_again(&b.drive, 0);
        // Written since, with the same size: refused, and it stays as it is.
        let a = b.drive.join("Cam/a2.jpg");
        let time = time_of(&a);
        set_time(&a, time + 4_000_000_000);
        let r = b.undo(lines[0].1);
        assert_eq!(r.code, 409, "{fstype}: {}", text(&r));
        assert!(a.exists(), "{fstype}");
        set_time(&a, time);
        for (what, seq) in lines.iter().rev() {
            println!("{fstype}: {what}");
            b.undone(*seq);
        }
        all_undone(&b);
    }
}

/// OPS2-4: a file with the size and the time of the copy, but other content, is not what the
/// copy made: the whole Undo is refused, as in the Archive, and both files stay.
#[test]
fn undo_of_a_copy_on_a_drive_compares_the_content() {
    let b = bench("vfat", &[], |_| {});
    let (seq, made) = b.two_copied();
    plugged_in_again(&b.drive, 0);
    let second = b.drive.join(&made[1]);
    let time = time_of(&second);
    let other = noise(99, 3000);
    std::fs::write(&second, &other).unwrap();
    set_time(&second, time);
    let first = std::fs::read(b.drive.join(&made[0])).unwrap();
    let r = b.undo(seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    let words = format!("{} holds or is something the copy did not make", made[1]);
    for word in [words.as_str(), "Nothing was changed"] {
        assert!(text(&r).contains(word), "{word}: {}", text(&r));
    }
    assert_eq!(std::fs::read(b.drive.join(&made[0])).unwrap(), first);
    assert_eq!(first.len(), 3000);
    assert_eq!(std::fs::read(&second).unwrap(), other);
}

/// OPS2-4: a renamed folder has nothing sure to compare once the drive was plugged in again: its
/// Undo is refused in true words. Before that it works.
#[test]
fn undo_of_a_folder_rename_needs_the_same_plug_in() {
    let b = bench("exfat", &[], a_cam);
    let rename = || {
        b.act(json!({"action": "rename", "things": [on_drive("Cam")], "name": hex_of(b"Cam 2")}))
            ["seq"]
            .as_i64()
            .unwrap()
    };
    b.undone(rename());
    assert!(b.drive.join("Cam/a.jpg").exists());
    let seq = rename();
    plugged_in_again(&b.drive, 0);
    let r = b.undo(seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("cannot be sure that Cam 2 is still the same folder"),
        "{}",
        text(&r)
    );
    assert!(b.drive.join("Cam 2/a.jpg").exists() && !b.drive.join("Cam").exists());
}

/// DRIVES-8: a drive the helper now opens with the server's time zone shows the times from before
/// that many minutes earlier. An older bin item and an older Undo count as unchanged; any other
/// difference is a change.
#[test]
fn times_from_before_the_time_zone_still_count() {
    for fstype in ["vfat", "exfat"] {
        let b = bench(fstype, &[], |d| {
            a_cam(d);
            put_on(d, "Bin/x.jpg", b"xxxx");
            put_on(d, "Bin/y.jpg", b"yyyy");
        });
        let lines = changes(&b);
        assert_eq!(
            b.end_of(b.delete(&["Bin/x.jpg", "Bin/y.jpg"]))["state"],
            "done"
        );
        plugged_in_again(&b.drive, 330);
        // The helper says nothing of a zone: the times are other ones.
        let r = b.undo(lines[0].1);
        assert_eq!(r.code, 409, "{fstype}: {}", text(&r));
        b.helper.set("time_offset_min", json!(330));
        // Off by another minute: changed.
        let a = b.drive.join("Cam/a2.jpg");
        let time = time_of(&a);
        set_time(&a, time - 60_000_000_000);
        let r = b.undo(lines[0].1);
        assert_eq!(r.code, 409, "{fstype}: {}", text(&r));
        set_time(&a, time);
        let bin = b.server.get("/api/safebin", &b.owner).json()["drives"][0].clone();
        for row in bin["rows"].as_array().unwrap() {
            let y = row["path"] == "Bin/y.jpg";
            if y {
                let item = format!(
                    ".tidydrive-safebin/{}/items/{}",
                    row["batch"].as_str().unwrap(),
                    row["n"]
                );
                let item = b.drive.join(item);
                set_time(&item, time_of(&item) - 60_000_000_000);
            }
            let r = b.post(
                "/api/safebin/put-back",
                json!({"batch": row["batch"], "n": row["n"], "place": bin["place"]}),
            );
            assert_eq!(r.code, 200, "{fstype}: {}", text(&r));
            assert_eq!(
                text(&r).contains("changed in the Safe Bin"),
                y,
                "{fstype}: {}",
                text(&r)
            );
        }
        for (what, seq) in lines.iter().rev() {
            println!("{fstype}: {what}");
            b.undone(*seq);
        }
        all_undone(&b);
    }
}

/// Review S1: NTFS and the Linux formats keep a folder's number on the disk, so its Undo works
/// after the drive was closed and opened again, also from a line that names no mount (an older
/// one). FAT and exFAT give numbers anew: refused, in words that are true for both cases. (The
/// test build gives no mount id here, so no line can name its mount.)
#[test]
fn undo_of_a_folder_rename_after_the_drive_was_closed_and_opened() {
    for (fstype, sure) in [
        ("ntfs", true),
        ("ext4", true),
        ("vfat", false),
        ("exfat", false),
    ] {
        let b = bench(fstype, &[("TIDYDRIVE_NO_MOUNT_ID", "1")], a_cam);
        let done = b.act(
            json!({"action": "rename", "things": [on_drive("Cam")], "name": hex_of(b"Cam 2")}),
        );
        let seq = done["seq"].as_i64().unwrap();
        let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
        let line = lines.as_array().unwrap().iter().find(|l| l["seq"] == seq);
        assert!(line.expect("its line")["detail"]["mount"].is_null());
        if sure {
            b.undone(seq);
            assert!(b.drive.join("Cam/a.jpg").exists(), "{fstype}");
        } else {
            let r = b.undo(seq);
            assert_eq!(r.code, 409, "{fstype}: {}", text(&r));
            assert!(text(&r).contains("closed or unplugged"), "{}", text(&r));
            assert!(b.drive.join("Cam 2/a.jpg").exists(), "{fstype}");
        }
    }
}

/// Review S2: a move inside a drive that needs a job (more than 200 things). Its line says which
/// mount the numbers of a moved folder are of: its Undo works on that mount, and is refused in
/// true words once the drive was plugged in again.
#[test]
fn a_move_of_many_things_inside_a_drive_and_its_undo() {
    let b = bench("exfat", &[], |d| {
        for i in 0..200 {
            put_on(d, &format!("Cam/{i}.jpg"), format!("x{i}").as_bytes());
        }
        put_on(d, "Cam/Sub/y.jpg", b"y");
        std::fs::create_dir(d.join("Other")).unwrap();
    });
    let all_in = |here: &str, other: &str| {
        for i in 0..200 {
            let one = std::fs::read(b.drive.join(format!("{here}/{i}.jpg")));
            assert_eq!(one.unwrap(), format!("x{i}").as_bytes(), "{here} {i}");
        }
        assert_eq!(
            std::fs::read(b.drive.join(here).join("Sub/y.jpg")).unwrap(),
            b"y"
        );
        let count = |dir: &str| std::fs::read_dir(b.drive.join(dir)).unwrap().count();
        assert_eq!((count(here), count(other)), (201, 0), "{here}");
    };
    // Moves all of it; the number of the move's line in History.
    let move_all = || -> i64 {
        let mut things: Vec<Value> = (0..200)
            .map(|i| on_drive(&format!("Cam/{i}.jpg")))
            .collect();
        things.push(on_drive("Cam/Sub"));
        let r = b.act(json!({"action": "move", "things": things, "to": on_drive("Other")}));
        let job = r["job"].as_i64().expect("201 things are a job");
        let end = b.end_of(job);
        assert_eq!(end["state"], "done", "{end}");
        let lines = b.server.get("/api/history", &b.owner).json()["lines"].clone();
        let line = lines[0].clone();
        assert_eq!(line["detail"]["action"], "move", "{line}");
        let items = line["detail"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 201);
        let sub = (items.iter())
            .find(|i| i["to"] == hex_of(b"Other/Sub"))
            .expect("the folder is in the line");
        assert!(sub["mount"].is_string(), "{sub}");
        line["seq"].as_i64().unwrap()
    };
    let seq = move_all();
    all_in("Other", "Cam");
    b.undone(seq);
    all_in("Cam", "Other");

    let seq = move_all();
    plugged_in_again(&b.drive, 0);
    let r = b.undo(seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    for word in [
        "cannot be sure that Other > Sub is still the same folder",
        "closed or unplugged",
        "Nothing was changed",
    ] {
        assert!(text(&r).contains(word), "{word}: {}", text(&r));
    }
    all_in("Other", "Cam");
}

/// Review S3: the same inside a copied folder: with one file of other content (same size, same
/// time) the folder is not what the copy made and stays whole; as the copy made it, it goes,
/// also when a file of it was deleted since.
#[test]
fn undo_of_a_copied_folder_compares_the_content_inside() {
    for fstype in ["vfat", "ntfs"] {
        let b = bench(fstype, &[], |_| {});
        let job = b.act(
            json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("")}),
        )["job"]
            .as_i64()
            .unwrap();
        assert_eq!(b.end_of(job)["state"], "done");
        let seq = b.line("copied_to")["seq"].as_i64().unwrap();
        let one = b.drive.join("Trip/1.jpg");
        let (was, time) = (std::fs::read(&one).unwrap(), time_of(&one));
        let other = noise(99, 3000);
        std::fs::write(&one, &other).unwrap();
        set_time(&one, time);
        let r = b.undo(seq);
        assert_eq!(r.code, 200, "{fstype}: {}", text(&r));
        b.end_of(r.json()["job"].as_i64().unwrap());
        assert_eq!(std::fs::read(&one).unwrap(), other, "{fstype}");
        assert!(b.drive.join("Trip/0.jpg").exists(), "{fstype}");
        std::fs::write(&one, &was).unwrap();
        set_time(&one, time);
        std::fs::remove_file(b.drive.join("Trip/2.jpg")).unwrap();
        b.undone(seq);
        assert!(!b.drive.join("Trip").exists(), "{fstype}");
    }
}

/// A move inside a drive of things from different folders, as the page sends what is ticked in
/// two folders: its Undo puts each thing back into its own folder.
#[test]
fn undo_of_a_move_of_things_from_different_folders() {
    for fstype in ["exfat", "ntfs"] {
        let b = bench(fstype, &[], |d| {
            for f in [
                "Cam/a.jpg",
                "Cam/Sub/b.jpg",
                "Notes/c.txt",
                "Notes/Old/d.txt",
            ] {
                put_on(d, f, f.as_bytes());
            }
            std::fs::create_dir(d.join("Other")).unwrap();
        });
        let from = ["Cam/a.jpg", "Cam/Sub/b.jpg", "Notes/c.txt", "Notes/Old"];
        let things: Vec<Value> = from.iter().map(|p| on_drive(p)).collect();
        let pick = json!({"base": on_drive(""), "include": things});
        let r = b.act(json!({"action": "move", "pick": pick, "to": on_drive("Other")}));
        let job = r["job"]
            .as_i64()
            .expect("a move that keeps the layout is a job");
        assert_eq!(b.end_of(job)["state"], "done");
        for f in [
            "Cam/a.jpg",
            "Cam/Sub/b.jpg",
            "Notes/c.txt",
            "Notes/Old/d.txt",
        ] {
            assert!(b.drive.join("Other").join(f).exists(), "{fstype} {f}");
        }
        b.undone(b.line("moved_to")["seq"].as_i64().unwrap());
        for f in [
            "Cam/a.jpg",
            "Cam/Sub/b.jpg",
            "Notes/c.txt",
            "Notes/Old/d.txt",
        ] {
            assert_eq!(
                std::fs::read(b.drive.join(f)).unwrap(),
                f.as_bytes(),
                "{fstype} {f}"
            );
        }
        assert_eq!(std::fs::read_dir(b.drive.join("Other")).unwrap().count(), 0);
    }
}
