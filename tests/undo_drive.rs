//! Undo and delete on a drive when a part of it stayed, or was stopped.

#[path = "common/bench.rs"]
mod bench;
mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use bench::*;
use common::*;
use drive_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn slow() -> Vec<(&'static str, String)> {
    vec![("TIDYDRIVE_SLOW", "drive_bin_move:1500".into())]
}

fn copied(b: &Bench) -> i64 {
    let id = b.start(json!({"action": "copy", "to": on_drive("Cam"),
        "things": [in_archive("Trip/0.jpg"), in_archive("Trip/1.jpg"), in_archive("Trip/2.jpg")]}));
    assert_eq!(b.wait_end(id)["state"], "done");
    b.history()
        .into_iter()
        .find(|l| l["kind"] == "copied_to")
        .unwrap()["seq"]
        .as_i64()
        .unwrap()
}

/// One of three copies stayed at the Undo; the line is not "undone already".
#[test]
fn an_undo_on_a_drive_that_left_a_file_is_not_called_whole() {
    let b = bench(&slow(), |_| {});
    let seq = copied(&b);
    let p = b.drive.join("Cam/1.jpg");
    let (was, when) = (
        std::fs::read(&p).unwrap(),
        std::fs::metadata(&p).unwrap().modified().unwrap(),
    );
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&p, b"half").unwrap();
    let j = b.wait_end(r.json()["job"].as_i64().unwrap());
    assert!(p.exists(), "it stayed: {j}");
    // The file is again just as the copy made it.
    std::fs::write(&p, was).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(when)
        .unwrap();
    let again = undo(&b, seq);
    assert_eq!(
        again.code,
        200,
        "Cam/1.jpg is still there; the job said: {}; the answer: {}",
        j["message"],
        text(&again)
    );
    b.wait_end(again.json()["job"].as_i64().unwrap());
    assert!(!p.exists());
    assert!(text(&undo(&b, seq)).contains("This was undone already"));
}

/// An Undo stopped in the middle can be pressed again for the rest.
#[test]
fn an_undo_on_a_drive_that_was_stopped_can_be_done_for_the_rest() {
    let b = bench(&slow(), |_| {});
    let seq = copied(&b);
    let r = undo(&b, seq);
    let id = r.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while b.drive.join("Cam/0.jpg").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    let j = b.wait_end(id);
    assert!(
        b.drive.join("Cam/2.jpg").exists(),
        "stopped before the last: {j}"
    );
    let again = undo(&b, seq);
    assert_eq!(
        again.code,
        200,
        "2.jpg is still there, untouched: {}",
        text(&again)
    );
    b.wait_end(again.json()["job"].as_i64().unwrap());
    assert!(!b.drive.join("Cam/2.jpg").exists());
    assert!(text(&undo(&b, seq)).contains("This was undone already"));
}
/// A delete on a drive, stopped, does not count what stayed as moved.
#[test]
fn a_stopped_delete_on_a_drive_counts_only_what_moved() {
    let b = bench(&slow(), |d| {
        for i in 0..5u64 {
            put_on(d, &format!("Cam/{i}.jpg"), &noise(40 + i, 500))
        }
    });
    let things: Vec<Value> = (0..5).map(|i| on_drive(&format!("Cam/{i}.jpg"))).collect();
    let plan = b
        .server
        .post(
            "/api/cleanup/plan",
            &b.owner,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        )
        .json();
    let r = b.server.post(
        "/api/cleanup/run",
        &b.owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let id = r.json()["job"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(b.drive.join("Cam/1.jpg"), b"other").unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while b.drive.join("Cam/0.jpg").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(500));
    b.server.post(
        "/api/files/jobs/stop",
        &b.owner,
        &json!({"id": id}).to_string(),
    );
    let j = b.wait_end(id);
    let moved = (0..5)
        .filter(|i| !b.drive.join(format!("Cam/{i}.jpg")).exists())
        .count();
    assert!(b.drive.join("Cam/1.jpg").exists());
    let said = j["message"].as_str().unwrap();
    assert!(
        said.contains(&format!("moved {moved} of 5")),
        "{moved} went; the words: {said}"
    );
}

/// Every file and folder below `at` again under another number, with the same bytes, and the
/// times `later` on, as FAT and exFAT give them after the drive was taken out and put in.
fn plugged_in_again(at: &std::path::Path, later: Duration) {
    let new = at.with_extension("new");
    if at.is_dir() {
        std::fs::create_dir(&new).unwrap();
        for e in std::fs::read_dir(at).unwrap() {
            let e = e.unwrap();
            plugged_in_again(&e.path(), later);
            std::fs::rename(e.path(), new.join(e.file_name())).unwrap();
        }
        std::fs::remove_dir(at).unwrap();
    } else {
        let when = std::fs::metadata(at).unwrap().modified().unwrap();
        std::fs::copy(at, &new).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(when + later)
            .unwrap();
    }
    std::fs::rename(&new, at).unwrap();
}

/// Undo of a copy works after the drive was plugged in again: the files are where they were
/// made, with their size, their time as FAT keeps it, and their bytes.
#[test]
fn undo_of_a_copy_works_after_the_drive_was_plugged_in_again() {
    let b = bench(&[], |_| {});
    let seq = copied(&b);
    for i in 0..3 {
        plugged_in_again(
            &b.drive.join(format!("Cam/{i}.jpg")),
            Duration::from_secs(1),
        );
    }
    let r = undo(&b, seq);
    assert_eq!(
        r.code,
        200,
        "the files are where they were made: {}",
        text(&r)
    );
    b.wait_end(r.json()["job"].as_i64().unwrap());
    for i in 0..3 {
        assert!(!b.drive.join(format!("Cam/{i}.jpg")).exists());
    }
}

/// Another file of the same name, size and time is not the copy: it stays.
#[test]
fn undo_after_a_plug_in_leaves_a_file_with_other_bytes() {
    let b = bench(&[], |_| {});
    let seq = copied(&b);
    let p = b.drive.join("Cam/1.jpg");
    let when = std::fs::metadata(&p).unwrap().modified().unwrap();
    let mut bytes = std::fs::read(&p).unwrap();
    bytes[100] ^= 1;
    // Made while the copy is still there, so it has a number of its own.
    let other = b.drive.join("Cam/other");
    std::fs::write(&other, &bytes).unwrap();
    let f = std::fs::File::options().write(true).open(&other).unwrap();
    f.set_modified(when).unwrap();
    std::fs::rename(&other, &p).unwrap();
    let r = undo(&b, seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("the copy did not make"), "{}", text(&r));
    assert_eq!(std::fs::read(&p).unwrap(), bytes);
    assert!(b.drive.join("Cam/0.jpg").exists());
}

/// Of much, the press does not read the files: the job compares each just before it goes, and the
/// one with other bytes stays.
#[test]
fn undo_of_much_after_a_plug_in_leaves_the_reading_to_the_job() {
    for much in [2 << 30, 1000] {
        let b = bench(&[("TIDYDRIVE_MUCH", much.to_string())], |_| {});
        let seq = copied(&b);
        for i in 0..3 {
            plugged_in_again(
                &b.drive.join(format!("Cam/{i}.jpg")),
                Duration::from_secs(1),
            );
        }
        let p = b.drive.join("Cam/1.jpg");
        let when = std::fs::metadata(&p).unwrap().modified().unwrap();
        let mut bytes = std::fs::read(&p).unwrap();
        bytes[100] ^= 1;
        std::fs::write(&p, &bytes).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(when).unwrap();
        let r = undo(&b, seq);
        if much > 1000 {
            assert_eq!(r.code, 409, "{}", text(&r));
            assert!(b.drive.join("Cam/0.jpg").exists());
        } else {
            assert_eq!(r.code, 200, "{}", text(&r));
            let j = b.wait_end(r.json()["job"].as_i64().unwrap());
            assert!(!b.drive.join("Cam/0.jpg").exists(), "{j}");
            assert!(!b.drive.join("Cam/2.jpg").exists(), "{j}");
        }
        assert_eq!(std::fs::read(&p).unwrap(), bytes);
    }
}

/// A folder of much with one file of other bytes in it, of the same size and time, stays whole.
#[test]
fn undo_of_a_folder_of_much_with_other_bytes_in_it_leaves_it() {
    let b = bench(&[("TIDYDRIVE_MUCH", "1000".into())], |_| {});
    let made = b.start(json!({"action": "copy", "to": on_drive("Cam"),
        "things": [in_archive("Trip"), in_archive("Photos/a.jpg")]}));
    assert_eq!(b.wait_end(made)["state"], "done");
    let lines = b.history();
    let seq = lines.iter().find(|l| l["kind"] == "copied_to").unwrap()["seq"].clone();
    let p = b.drive.join("Cam/Trip/3.jpg");
    let when = std::fs::metadata(&p).unwrap().modified().unwrap();
    let mut bytes = std::fs::read(&p).unwrap();
    bytes[100] ^= 1;
    std::fs::write(&p, &bytes).unwrap();
    let f = std::fs::File::options().write(true).open(&p).unwrap();
    f.set_modified(when).unwrap();
    let r = undo(&b, seq.as_i64().unwrap());
    assert_eq!(r.code, 200, "{}", text(&r));
    let j = b.wait_end(r.json()["job"].as_i64().unwrap());
    assert!(!b.drive.join("Cam/a.jpg").exists(), "{j}");
    assert_eq!(std::fs::read(&p).unwrap(), bytes, "{j}");
    for i in 0..8 {
        assert!(b.drive.join(format!("Cam/Trip/{i}.jpg")).exists(), "{j}");
    }
}

/// The job reads instead of the press, so it takes nothing when it cannot know what was made: the
/// journal went between the two, or only its lines of the files did.
#[test]
fn undo_of_much_takes_nothing_the_journal_does_not_name() {
    let slow = ("TIDYDRIVE_SLOW", "undo_made_now:2000".into());
    let b = bench(&[("TIDYDRIVE_MUCH", "1000".into()), slow], |_| {});
    std::fs::create_dir_all(b.place.root().join("Bare/in")).unwrap();
    let made = b.start(json!({"action": "copy", "to": on_drive("Cam"),
        "things": [in_archive("Trip"), in_archive("Photos/a.jpg"), in_archive("Bare")]}));
    assert_eq!(b.wait_end(made)["state"], "done");
    let lines = b.history();
    let seq = lines.iter().find(|l| l["kind"] == "copied_to").unwrap()["seq"].clone();
    let seq = seq.as_i64().unwrap();
    let journal = b.place.dir.path().join(format!("data/jobs/{made}.log"));
    let whole = std::fs::read_to_string(&journal).unwrap();
    let undone = |left: Option<String>| {
        let r = undo(&b, seq);
        assert_eq!(r.code, 200, "{}", text(&r));
        match left {
            Some(left) => std::fs::write(&journal, left).unwrap(),
            None => std::fs::remove_file(&journal).unwrap(),
        }
        let j = b.wait_end(r.json()["job"].as_i64().unwrap());
        std::fs::write(&journal, &whole).unwrap();
        j
    };
    let j = undone(None);
    for all in ["Cam/a.jpg", "Cam/Trip/0.jpg", "Cam/Bare/in"] {
        assert!(b.drive.join(all).exists(), "{all}: {j}");
    }
    let no_files = whole.lines().filter(|l| !l.contains("\"made\":{"));
    let no_files: String = no_files.map(|l| format!("{l}\n")).collect();
    assert!(no_files.len() < whole.len());
    let j = undone(Some(no_files));
    assert!(b.drive.join("Cam/a.jpg").exists(), "{j}");
    assert!(b.drive.join("Cam/Trip/0.jpg").exists(), "{j}");
    // A folder of folders only is known by its own lines.
    assert!(!b.drive.join("Cam/Bare").exists(), "{j}");
    // Readable again: the same Undo can be pressed again, and takes all of it.
    let j = undone(Some(whole.clone()));
    assert!(!b.drive.join("Cam/a.jpg").exists(), "{j}");
    assert!(!b.drive.join("Cam/Trip").exists(), "{j}");
}

/// A folder the copy made is known by what it holds; one that holds more stays.
#[test]
fn undo_of_a_copied_folder_works_after_the_drive_was_plugged_in_again() {
    for more in [false, true] {
        let b = bench(&[], |_| {});
        let ask = json!({"action": "copy", "to": on_drive("Cam"), "things": [in_archive("Trip")]});
        let id = b.start(ask);
        assert_eq!(b.wait_end(id)["state"], "done");
        let trip = b.drive.join("Cam/Trip");
        plugged_in_again(&trip, Duration::from_secs(2));
        if more {
            std::fs::write(trip.join("mine.txt"), b"mine").unwrap();
        }
        let r = undo(&b, line(&b, "copied_to"));
        if more {
            assert_eq!(r.code, 409, "{}", text(&r));
            assert!(text(&r).contains("mine.txt"), "{}", text(&r));
            assert!(trip.join("0.jpg").exists());
        } else {
            assert_eq!(r.code, 200, "{}", text(&r));
            b.wait_end(r.json()["job"].as_i64().unwrap());
            assert!(!trip.exists());
        }
    }
}

/// A new name on the drive goes back for a file, and is refused in true words for a folder, as
/// nothing shows that it is the same folder.
#[test]
fn undo_of_a_rename_after_a_plug_in_is_for_files_only() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/Sub/b.jpg", b"bbbb");
    });
    let rename = |rel: &str, name: &str| {
        let ask = json!({"action": "rename", "things": [on_drive(rel)], "name": hex::encode(name)});
        let p = b.plan(ask).json();
        let press = json!({"id": p["id"], "confirm": p["button"]}).to_string();
        let r = b.server.post("/api/files/run", &b.owner, &press);
        assert_eq!(r.code, 200, "{}", text(&r));
        b.history()[0]["seq"].as_i64().unwrap()
    };
    let file = rename("Cam/a.jpg", "new.jpg");
    let folder = rename("Cam/Sub", "New");
    plugged_in_again(&b.drive.join("Cam/new.jpg"), Duration::from_secs(1));
    plugged_in_again(&b.drive.join("Cam/New"), Duration::from_secs(1));
    let r = undo(&b, folder);
    assert_eq!(r.code, 409, "{}", text(&r));
    let words = "TidyDrive cannot be sure that Cam > New is still the same folder";
    assert!(text(&r).contains(words), "{}", text(&r));
    assert!(b.drive.join("Cam/New/b.jpg").exists());
    let r = undo(&b, file);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.drive.join("Cam/a.jpg").exists());
}

fn renamed(b: &Bench, rel: &str, name: &str) -> i64 {
    let ask = json!({"action": "rename", "things": [on_drive(rel)], "name": hex::encode(name)});
    let p = b.plan(ask).json();
    let press = json!({"id": p["id"], "confirm": p["button"]}).to_string();
    let r = b.server.post("/api/files/run", &b.owner, &press);
    assert_eq!(r.code, 200, "{}", text(&r));
    b.history()[0]["seq"].as_i64().unwrap()
}

/// On exFAT the numbers of a folder say which one it is only on the mount they are from.
#[test]
fn a_folder_on_exfat_goes_back_on_the_same_mount_only() {
    let mut b = bench(&[], |d| put_on(d, "Cam/Sub/b.jpg", b"bbbb"));
    let r = undo(&b, renamed(&b, "Cam/Sub", "New"));
    assert_eq!(r.code, 200, "{}", text(&r));
    let seq = renamed(&b, "Cam/Sub", "New");
    // The same numbers, and no word that it is the same mount.
    b.server.child.kill().unwrap();
    b.env.push(("TIDYDRIVE_NO_MOUNT_ID", "1".into()));
    b.restart_after_crash();
    let r = undo(&b, seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    let words = "TidyDrive cannot be sure that Cam > New is still the same folder";
    assert!(text(&r).contains(words), "{}", text(&r));
}

/// Everything written down says another device number than the drive has now.
fn other_device(b: &Bench) {
    use std::os::unix::fs::MetadataExt;
    let dev = b.drive.metadata().unwrap().dev();
    let c = tidydrive::db::open(&b.place.dir.path().join("data/tidydrive.db")).unwrap();
    let (was, now) = (format!("\"dev\":{dev},"), format!("\"dev\":{},", dev + 7));
    let sql = "UPDATE history SET detail=replace(detail,?1,?2)";
    c.execute(sql, rusqlite::params![was, now]).unwrap();
}

/// ext4 and NTFS keep their inodes: another one is another thing, whatever its size and time;
/// the same one is the same thing, a folder too, after the drive was put in again.
#[test]
fn on_a_drive_that_keeps_its_inodes_only_the_very_thing_goes_back() {
    for format in ["ext4", "ntfs3"] {
        let b = bench_as(format, &[], |d| {
            put_on(d, "Cam/a.jpg", &noise(5, 4000));
            put_on(d, "Cam/Sub/b.jpg", b"bbbb");
        });
        let file = renamed(&b, "Cam/a.jpg", "new.jpg");
        let folder = renamed(&b, "Cam/Sub", "New");
        other_device(&b);
        let p = b.drive.join("Cam/new.jpg");
        let (kept, q) = (b.drive.join("Cam/kept"), b.drive.join("Cam/q"));
        let when = p.metadata().unwrap().modified().unwrap();
        std::fs::write(&q, noise(6, 4000)).unwrap();
        let f = std::fs::File::options().write(true).open(&q).unwrap();
        f.set_modified(when).unwrap();
        std::fs::rename(&p, &kept).unwrap();
        std::fs::rename(&q, &p).unwrap();
        let r = undo(&b, file);
        assert_eq!(r.code, 409, "{format}: {}", text(&r));
        std::fs::rename(&kept, &p).unwrap();
        for seq in [file, folder] {
            let r = undo(&b, seq);
            assert_eq!(r.code, 200, "{format}: {}", text(&r));
        }
        assert!(b.drive.join("Cam/Sub/b.jpg").exists() && b.drive.join("Cam/a.jpg").exists());
    }
}

/// An Undo of a copy to a drive, asked to stop and killed between the move of the first copy
/// and its line in the journal: what went is in History, and the rest can still be undone.
#[test]
fn a_stopped_undo_on_a_drive_knows_what_went_before_a_kill() {
    let mut b = bench(&slow(), |_| {});
    let seq = copied(&b);
    let id = undo(&b, seq).json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while b.drive.join("Cam/0.jpg").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    let stop = json!({"id": id}).to_string();
    let r = b.server.post("/api/files/jobs/stop", &b.owner, &stop);
    assert_eq!(r.code, 200, "{}", text(&r));
    b.server.child.kill().unwrap();
    b.crashed();
    assert!(b.drive.join("Cam/1.jpg").exists(), "the kill comes first");
    // The kill came just before the line of the first.
    let log = b.place.dir.path().join(format!("data/jobs/{id}.log"));
    let all = std::fs::read_to_string(&log).unwrap();
    let cut: Vec<&str> = all.lines().filter(|l| !l.contains("bin_done")).collect();
    std::fs::write(&log, cut.join("\n") + "\n").unwrap();
    b.env.truncate(1);
    b.restart_after_crash();
    let j = b.wait_end(id);
    let l = b.history()[0].clone();
    assert!(l["detail"]["job"] == id, "nothing in History: {j}");
    assert!(l["text"].as_str().unwrap().contains("1 of 3 things"), "{l}");
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    b.wait_end(r.json()["job"].as_i64().unwrap());
    for i in 0..3 {
        assert!(!b.drive.join(format!("Cam/{i}.jpg")).exists());
    }
}

/// The drive is pulled as a thing goes to its Safe Bin: the folder's save and the line of the
/// manifest fail, the journal says that it went, and the rename never reached the drive. The job
/// asks for it again. `word`: the journal's line of a thing that is done.
fn a_rename_lost_with_the_drive(b: &mut Bench, id: i64, word: &str) {
    let log = b.place.dir.path().join(format!("data/jobs/{id}.log"));
    let end = Instant::now() + Duration::from_secs(30);
    while !std::fs::read_to_string(&log)
        .unwrap_or_default()
        .contains(word)
    {
        assert!(Instant::now() < end, "no {word}");
        std::thread::sleep(Duration::from_millis(5));
    }
    b.server.child.kill().unwrap();
    b.crashed();
    let bin = b.drive.join(".tidydrive-safebin");
    let item = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().path().join("items/0"))
        .find(|p| p.exists())
        .unwrap();
    std::fs::rename(item, b.drive.join("Cam/0.jpg")).unwrap();
    b.env.truncate(1);
    b.restart_after_crash();
}

fn pulled(slow: &str) -> Vec<(&'static str, String)> {
    let fails = "drive_bin_move_sync:1,drive_bin_moved_line:1";
    vec![
        ("TIDYDRIVE_FAILSTEP", fails.into()),
        ("TIDYDRIVE_SLOW", slow.into()),
    ]
}

#[test]
fn a_thing_that_never_came_to_the_drives_bin_is_asked_for_again() {
    let mut b = bench(&pulled("undo_copy_asked:2500"), |_| {});
    let seq = copied(&b);
    let id = undo(&b, seq).json()["job"].as_i64().unwrap();
    a_rename_lost_with_the_drive(&mut b, id, "bin_done");
    let j = b.wait_end(id);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(
        j["done_files"].as_i64().or(j["doneFiles"].as_i64()),
        Some(3),
        "{j}"
    );
    for i in 0..3 {
        let copy = b.drive.join(format!("Cam/{i}.jpg"));
        assert!(!copy.exists(), "{i}: {j}");
    }
}

#[test]
fn an_original_that_never_came_to_the_drives_bin_is_asked_for_again() {
    let mut b = bench(&pulled("across_bin_item:2500"), |_| {});
    copied(&b);
    let things: Vec<_> = (0..3).map(|i| on_drive(&format!("Cam/{i}.jpg"))).collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    a_rename_lost_with_the_drive(&mut b, id, "across_done");
    let j = b.wait_end(id);
    assert_eq!(j["state"], "done", "{j}");
    for i in 0..3 {
        let original = b.drive.join(format!("Cam/{i}.jpg"));
        assert!(!original.exists(), "{i}: {j}");
    }
    let l = b.history()[0].clone();
    assert_eq!(
        l["detail"]["binned"].as_array().map(Vec::len),
        Some(3),
        "{l}"
    );
}

/// The same while its batch stays: it was put back by the person meanwhile, so it went, and it
/// does not go again.
#[test]
fn a_thing_put_back_from_the_drives_bin_does_not_go_again() {
    a_batch_that_history_names("put_back", |id| (id.to_string(), json!({})));
}

/// The line of "Empty this drive's Safe Bin" names its batches in its detail only.
#[test]
fn a_thing_of_an_emptied_bin_is_not_asked_for_again() {
    a_batch_that_history_names("purged", |id| {
        (String::new(), json!({"gone": [{"batch": id, "n": 0}]}))
    });
}

fn a_batch_that_history_names(kind: &str, line: fn(&str) -> (String, Value)) {
    let mut b = bench(&[("TIDYDRIVE_SLOW", "undo_copy_asked:2500".into())], |_| {});
    let seq = copied(&b);
    let id = undo(&b, seq).json()["job"].as_i64().unwrap();
    let log = b.place.dir.path().join(format!("data/jobs/{id}.log"));
    let end = Instant::now() + Duration::from_secs(30);
    while !std::fs::read_to_string(&log)
        .unwrap_or_default()
        .contains("bin_done")
    {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    b.server.child.kill().unwrap();
    b.crashed();
    // As its put back leaves it: at its place, its line in the manifest and in History.
    let bin = b.drive.join(".tidydrive-safebin");
    let batch = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.join("items/0").exists())
        .unwrap();
    std::fs::rename(batch.join("items/0"), b.drive.join("Cam/0.jpg")).unwrap();
    let id_of = batch.file_name().unwrap().to_str().unwrap().to_string();
    std::fs::remove_dir_all(&batch).unwrap();
    let (batch_word, detail) = line(&id_of);
    let data = b.place.dir.path().join("data");
    tidydrive::safe::history::History::new(&data)
        .add(None, 1, "Sam", kind, &batch_word, "Sam did it.", detail)
        .unwrap();
    b.env.truncate(1);
    b.restart_after_crash();
    let j = b.wait_end(id);
    assert!(b.drive.join("Cam/0.jpg").exists(), "{j}");
    assert!(!b.drive.join("Cam/1.jpg").exists(), "{j}");
}
