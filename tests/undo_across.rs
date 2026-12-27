//! Undo of a move between a drive and the Archive: the copy of an original goes only while that
//! original is back at its own place, the very file that was copied.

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
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn move_all(b: &Bench, things: Vec<Value>, to: Value) {
    let id = b.start(json!({"action": "move", "things": things, "to": to}));
    let j = b.wait_end(id);
    assert_eq!(j["state"], "done", "{j}");
}

/// Delete now, typed, through the Safe Bin page's own call.
fn delete_for_good(b: &Bench, drive: bool, path: &str) {
    let page = b.server.get("/api/safebin", &b.owner).json();
    let (rows, place, typed) = if drive {
        (
            page["drives"][0]["rows"].clone(),
            format!("bin:{KEY}"),
            "delete for good",
        )
    } else {
        (
            page["items"].clone(),
            "bin".to_string(),
            "delete the last copy",
        )
    };
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == path)
        .unwrap_or_else(|| panic!("{path} is not in {page}"))
        .clone();
    // A drive's bin is asked with the mark of the drive as the page showed it.
    let (url, mark) = if drive {
        (
            "/api/safebin/delete-shown",
            page["drives"][0]["mark"].clone(),
        )
    } else {
        ("/api/safebin/delete-now", Value::Null)
    };
    let r = b.server.post(
        url,
        &b.owner,
        &json!({"batch": row["batch"], "n": row["n"], "place": place, "typed": typed, "mark": mark}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
}

/// One press of Undo, and the end of its job when it has one. Gives the answer.
fn press(b: &Bench, seq: i64) -> String {
    let r = undo(b, seq);
    if r.code == 200
        && let Some(job) = r.json()["job"].as_i64()
    {
        assert_eq!(b.wait_end(job)["state"], "done");
    }
    format!("{} {}", r.code, text(&r))
}

/// The folder of every batch in a Safe Bin, taken away by hand (an old bin, cleaned up).
fn no_batches(top: &Path) {
    let bin = top.join(".tidydrive-safebin");
    for e in std::fs::read_dir(bin).unwrap().flatten() {
        if e.path().is_dir() {
            std::fs::remove_dir_all(e.path()).unwrap();
        }
    }
}

/// One of three originals was deleted for good: its only copy stays, at every press, and the
/// answer names it. The other two are undone.
#[test]
fn the_copy_of_an_original_deleted_for_good_stays_in_the_archive() {
    let b = bench(&[], |d| {
        for i in 0..3 {
            put_on(d, &format!("Cam/{i}.jpg"), &noise(90 + i, 4000));
        }
    });
    let things = (0..3).map(|i| on_drive(&format!("Cam/{i}.jpg"))).collect();
    move_all(&b, things, in_archive("Photos"));
    delete_for_good(&b, true, "Cam/1.jpg");
    let seq = line(&b, "moved_across");
    let photos = b.place.root().join("Photos");
    for n in 0..3 {
        let said = press(&b, seq);
        assert!(
            photos.join("1.jpg").exists(),
            "press {n}: the only 1.jpg left its folder for the Safe Bin; the answer was: {said}"
        );
        assert!(said.contains("Photos > 1.jpg stays"), "press {n}: {said}");
        assert_eq!(said.contains("Undone in part"), n == 0, "press {n}: {said}");
        for i in [0, 2] {
            assert!(b.drive.join(format!("Cam/{i}.jpg")).exists(), "{said}");
            assert!(!photos.join(format!("{i}.jpg")).exists(), "{said}");
        }
        if n == 1 {
            no_batches(&b.drive);
        }
    }
}

/// The same from the Archive to a drive.
#[test]
fn the_copy_of_an_original_deleted_for_good_stays_on_the_drive() {
    let b = bench(&[], |_| {});
    let things = (0..3)
        .map(|i| in_archive(&format!("Trip/{i}.jpg")))
        .collect();
    move_all(&b, things, on_drive("Cam"));
    delete_for_good(&b, false, "Trip/1.jpg");
    let seq = line(&b, "moved_across");
    for n in 0..3 {
        let said = press(&b, seq);
        assert!(
            b.drive.join("Cam/1.jpg").exists(),
            "press {n}: the only 1.jpg went; the answer was: {said}"
        );
        assert!(said.contains("Cam > 1.jpg stays"), "press {n}: {said}");
        for i in [0, 2] {
            assert!(b.place.root().join(format!("Trip/{i}.jpg")).exists());
            assert!(!b.drive.join(format!("Cam/{i}.jpg")).exists(), "{said}");
        }
    }
}

/// The original is gone for good and another file has its name.
#[test]
fn another_file_with_the_name_of_an_original_on_the_drive_is_not_the_original() {
    let b = bench(&[], |d| put_on(d, "Cam/0.jpg", &noise(90, 4000)));
    move_all(&b, vec![on_drive("Cam/0.jpg")], in_archive("Photos"));
    delete_for_good(&b, true, "Cam/0.jpg");
    // The same size, so that only its time and its bytes tell it apart.
    put_on(&b.drive, "Cam/0.jpg", &noise(55, 4000));
    let said = press(&b, line(&b, "moved_across"));
    assert!(
        b.place.root().join("Photos/0.jpg").exists(),
        "the only copy of the old photo left its folder; the answer was: {said}"
    );
    assert!(said.starts_with("409"), "{said}");
}

#[test]
fn another_file_with_the_name_of_an_original_in_the_archive_is_not_the_original() {
    let b = bench(&[], |_| {});
    let p = b.place.root().join("Trip/0.jpg");
    let when = std::fs::metadata(&p).unwrap().modified().unwrap();
    move_all(&b, vec![in_archive("Trip/0.jpg")], on_drive("Cam"));
    delete_for_good(&b, false, "Trip/0.jpg");
    // The same size and time: only the fingerprint tells it apart.
    b.place.put("Trip/0.jpg", &noise(55, 3000));
    let f = std::fs::File::options().write(true).open(&p).unwrap();
    f.set_modified(when).unwrap();
    let said = press(&b, line(&b, "moved_across"));
    assert!(
        b.drive.join("Cam/0.jpg").exists(),
        "the only copy of the old photo left its folder; the answer was: {said}"
    );
}

/// A whole folder moved: one file of its original is gone after the Undo put it back, so at the
/// next press (the first could not take the copies away) the folder's copy stays whole.
#[test]
fn the_copy_of_a_folder_stays_while_one_file_of_its_original_is_missing() {
    let b = bench(&[], |_| {});
    move_all(&b, vec![in_archive("Trip")], on_drive("Cam"));
    let page = b.server.get("/api/safebin", &b.owner).json();
    let batch = page["items"][0]["batch"].as_str().unwrap().to_string();
    let r = b.server.post(
        "/api/safebin/put-back",
        &b.owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    std::fs::remove_file(b.place.root().join("Trip/3.jpg")).unwrap();
    let seq = line(&b, "moved_across");
    let said = press(&b, seq);
    assert!(b.drive.join("Cam/Trip/3.jpg").exists(), "{said}");
    assert!(said.contains("Trip > 3.jpg"), "{said}");
    // Once it is there again as it was, the copy may go.
    let copy = b.drive.join("Cam/Trip/3.jpg");
    let back = b.place.root().join("Trip/3.jpg");
    std::fs::copy(&copy, &back).unwrap();
    let when = std::fs::metadata(&copy).unwrap().modified().unwrap();
    let f = std::fs::File::options().write(true).open(&back).unwrap();
    f.set_modified(when).unwrap();
    let said = press(&b, seq);
    assert!(said.starts_with("200"), "{said}");
    assert!(!b.drive.join("Cam/Trip").exists(), "{said}");
}

/// Puts other bytes into the one thing named so in a Safe Bin, as a bad stick or a repair does.
fn changed_in_bin(top: &Path, size: u64) {
    let mut items: Vec<PathBuf> = Vec::new();
    find_items(&top.join(".tidydrive-safebin"), &mut items);
    items.retain(|p| std::fs::metadata(p).unwrap().len() == size);
    assert_eq!(items.len(), 1);
    std::fs::write(&items[0], b"broken by a repair").unwrap();
}

fn find_items(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            find_items(&p, out)
        } else if p.parent().unwrap().ends_with("items") {
            out.push(p)
        }
    }
}

/// An original that changed in the drive's Safe Bin comes back, and its good copy stays, also at
/// the presses after; the answer names it. The other original's copy goes.
#[test]
fn the_copy_of_an_original_that_changed_in_the_drives_bin_stays() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/0.jpg", &noise(90, 4000));
        put_on(d, "Cam/1.jpg", &noise(91, 5000));
    });
    let things = vec![on_drive("Cam/0.jpg"), on_drive("Cam/1.jpg")];
    move_all(&b, things, in_archive("Photos"));
    changed_in_bin(&b.drive, 4000);
    let photos = b.place.root().join("Photos");
    for n in 0..3 {
        let said = press(&b, line(&b, "moved_across"));
        assert!(
            photos.join("0.jpg").exists(),
            "press {n}: a broken file came back and the good copy went: {said}"
        );
        assert!(said.contains("Photos > 0.jpg stays"), "press {n}: {said}");
        if n == 0 {
            let words = "Cam/0.jpg is back. It changed in the Safe Bin";
            assert!(said.contains(words), "{said}");
        }
        assert!(!photos.join("1.jpg").exists(), "press {n}: {said}");
    }
}

/// The same in the Archive's Safe Bin.
#[test]
fn the_copy_of_an_original_that_changed_in_the_archives_bin_stays() {
    let b = bench(&[], |_| {});
    move_all(&b, vec![in_archive("Trip/0.jpg")], on_drive("Cam"));
    changed_in_bin(&b.place.root(), 3000);
    for n in 0..3 {
        let said = press(&b, line(&b, "moved_across"));
        assert!(
            b.drive.join("Cam/0.jpg").exists(),
            "press {n}: a broken file came back and the good copy went: {said}"
        );
        assert!(said.contains("Cam > 0.jpg stays"), "press {n}: {said}");
        if n == 0 {
            assert!(said.contains("It changed in the Safe Bin"), "{said}");
        }
    }
}

/// A move from the drive, asked to stop and killed right after an original went to the drive's
/// Safe Bin, before the journal had its line: History has the move and names that original, and
/// its Undo brings it back before the copies go.
#[test]
fn a_stop_and_a_kill_right_after_an_original_went_leaves_it_in_history() {
    let env = [
        ("TIDYDRIVE_SLOW", "drive_bin_move:2500".to_string()),
        ("TIDYDRIVE_FAILPOINT", "across_binned:1".to_string()),
    ];
    let mut b = bench(&env, |d| {
        for i in 0..3 {
            put_on(d, &format!("Cam/{i}.jpg"), &noise(90 + i, 4000));
        }
    });
    let things: Vec<Value> = (0..3).map(|i| on_drive(&format!("Cam/{i}.jpg"))).collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    let end = Instant::now() + Duration::from_secs(30);
    while b.job(id)["step"] != "bin" {
        assert!(Instant::now() < end, "{}", b.job(id));
        std::thread::sleep(Duration::from_millis(20));
    }
    let stop = json!({"id": id}).to_string();
    let r = b.server.post("/api/files/jobs/stop", &b.owner, &stop);
    assert_eq!(r.code, 200, "{}", text(&r));
    b.crashed();
    b.env.truncate(1);
    b.restart_after_crash();
    assert_eq!(b.wait_end(id)["state"], "stopped");
    assert!(!b.drive.join("Cam/0.jpg").exists());
    let l = b.history()[0].clone();
    assert_eq!(l["kind"], "moved_across", "{l}");
    let said = l["text"].as_str().unwrap();
    assert!(
        said.contains("The originals of 1 thing are in the drive's own Safe Bin"),
        "{said}"
    );
    let said = press(&b, line(&b, "moved_across"));
    assert!(said.starts_with("200"), "{said}");
    for i in 0..3 {
        assert!(b.drive.join(format!("Cam/{i}.jpg")).exists(), "{said}");
        let copy = b.place.root().join(format!("Photos/{i}.jpg"));
        assert!(!copy.exists(), "{said}");
    }
}

/// Stop was pressed on a move from the drive, and the program ended while the move was still
/// stopping: whatever it did up to `there` is in History with one line, and its Undo works.
fn stopped_then_killed(slow: &str, there: impl Fn(&Bench) -> bool) {
    let mut b = bench(&[("TIDYDRIVE_SLOW", slow.into())], |d| {
        for i in 0..3 {
            put_on(d, &format!("Cam/m{i}.jpg"), &noise(90 + i, 4000));
        }
    });
    let things: Vec<Value> = (0..3).map(|i| on_drive(&format!("Cam/m{i}.jpg"))).collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    let end = Instant::now() + Duration::from_secs(60);
    while !there(&b) {
        assert!(Instant::now() < end, "{}", b.job(id));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    let stop = json!({"id": id}).to_string();
    let r = b.server.post("/api/files/jobs/stop", &b.owner, &stop);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.job(id)["state"], "stopping", "the kill comes first");
    b.server.child.kill().unwrap();
    b.env.retain(|e| e.0 != "TIDYDRIVE_SLOW");
    b.restart_after_crash();
    let j = b.wait_end(id);
    let of_it = |l: &&Value| l["kind"] == "moved_across";
    let h = b.history();
    assert_eq!(h.iter().filter(of_it).count(), 1, "the job says: {j}");
    let said = press(&b, line(&b, "moved_across"));
    assert!(said.starts_with("200"), "{said}");
    for i in 0..3 {
        assert!(b.drive.join(format!("Cam/m{i}.jpg")).exists(), "{said}");
    }
}

/// The program ended in the copy step of a move that was stopping.
#[test]
fn a_move_that_was_stopping_while_it_copied_is_in_history_after_a_kill() {
    stopped_then_killed("files_source_read:1500", |b| {
        b.place.root().join("Photos/m0.jpg").exists()
    });
}

/// The program ended in the Safe Bin step of a move that was stopping.
#[test]
fn a_move_that_was_stopping_while_originals_went_is_in_history_after_a_kill() {
    stopped_then_killed("across_bin_item:3000", |b| {
        !b.drive.join("Cam/m0.jpg").exists()
    });
}

fn moved_to_drive(b: &Bench, things: Vec<Value>) -> i64 {
    move_all(b, things, on_drive("Cam"));
    line(b, "moved_across")
}

/// The copies of an undone move go to the drive's Safe Bin by a job, which can wait long. A copy
/// whose original went, or changed, meanwhile stays, and the words say why.
#[test]
fn a_copy_stays_when_its_original_goes_before_the_job_takes_it() {
    let slow = vec![("TIDYDRIVE_SLOW", "drive_bin_move:2500".to_string())];
    let b = bench(&slow, |_| {});
    let things = (0..3).map(|i| in_archive(&format!("Trip/{i}.jpg")));
    let seq = moved_to_drive(&b, things.collect());
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    let trip = |i: u32| b.place.root().join(format!("Trip/{i}.jpg"));
    let cam = |i: u32| b.drive.join(format!("Cam/{i}.jpg"));
    // The first copy is on its way to the bin; the others wait their turn.
    std::fs::remove_file(trip(1)).unwrap();
    std::fs::write(trip(2), b"written over").unwrap();
    let id = r.json()["job"].as_i64().unwrap();
    let j = b.wait_end(id);
    assert!(
        !cam(0).exists() && cam(1).exists() && cam(2).exists(),
        "{j}"
    );
    let said = j["message"].as_str().unwrap();
    assert!(
        said.contains("Trip > 1.jpg, is not there any more"),
        "{said}"
    );
    assert!(
        said.contains("Trip > 2.jpg, is not the file that was copied any more"),
        "{said}"
    );
    // The rest is not called undone: with its original back, a copy can go.
    std::fs::rename(cam(2), trip(2)).unwrap();
    std::fs::copy(trip(2), cam(2)).unwrap();
    let r = undo(&b, seq);
    assert!(!text(&r).contains("undone already"), "{}", text(&r));
}

/// The folder above the originals got another name after the move: Put back lands there, and
/// there the originals are looked for, so the copies go.
#[test]
fn an_undo_finds_the_originals_below_a_renamed_folder() {
    let b = bench(&[], |_| {});
    let seq = moved_to_drive(&b, vec![in_archive("Trip/0.jpg"), in_archive("Trip/1.jpg")]);
    let name = running::hex_of(b"Spare");
    let p = b.plan(json!({"action": "rename", "things": [in_archive("Trip")], "name": name}));
    let p = p.json();
    let run = json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string();
    let r = b.server.post("/api/files/run", &b.owner, &run);
    assert_eq!(r.code, 200, "{}", text(&r));
    let said = press(&b, seq);
    assert!(said.starts_with("200"), "{said}");
    for i in 0..2 {
        assert!(b.place.root().join(format!("Spare/{i}.jpg")).exists());
        assert!(!b.drive.join(format!("Cam/{i}.jpg")).exists(), "{said}");
    }
}

/// An original whose name was taken meanwhile came back under another one: its copy goes.
#[test]
fn an_undo_finds_an_original_that_came_back_under_another_name() {
    let b = bench(&[], |_| {});
    let seq = moved_to_drive(&b, vec![in_archive("Trip/0.jpg")]);
    b.place.put("Trip/0.jpg", b"another");
    let said = press(&b, seq);
    assert!(said.starts_with("200"), "{said}");
    let again = std::fs::read_dir(b.place.root().join("Trip")).unwrap();
    let again =
        again.filter(|e| std::fs::read(e.as_ref().unwrap().path()).unwrap() == noise(10, 3000));
    assert_eq!(again.count(), 1);
    assert!(!b.drive.join("Cam/0.jpg").exists(), "{said}");
}

/// From the Archive to a drive, asked to stop, killed right after the first original went to the
/// Archive's Safe Bin: History names it, and Undo brings it back.
#[test]
fn an_original_of_the_archive_that_went_before_a_kill_is_in_history() {
    let env = [
        ("TIDYDRIVE_SLOW", "bin_move:2500".to_string()),
        ("TIDYDRIVE_FAILPOINT", "manifest:1".to_string()),
    ];
    let mut b = bench(&env, |_| {});
    let things: Vec<Value> = (0..3)
        .map(|i| in_archive(&format!("Trip/{i}.jpg")))
        .collect();
    let id = b.start(json!({"action": "move", "things": things, "to": on_drive("Cam")}));
    b.wait_job(id, |j| j["step"] == "bin");
    std::thread::sleep(Duration::from_millis(1200));
    let stop = json!({"id": id}).to_string();
    let r = b.server.post("/api/files/jobs/stop", &b.owner, &stop);
    assert_eq!(r.code, 200, "{}", text(&r));
    b.crashed();
    b.env.truncate(1);
    b.restart_after_crash();
    b.wait_end(id);
    let there = |i: u32| b.place.root().join(format!("Trip/{i}.jpg")).exists();
    assert_eq!((there(0), there(1), there(2)), (false, true, true));
    let l = b.history();
    let l = l.iter().find(|l| l["kind"] == "moved_across").unwrap();
    let said = l["text"].as_str().unwrap();
    let want = "The originals of 1 thing are in the Archive's Safe Bin; the rest stayed";
    assert!(said.contains(want), "{said}");
    let said = press(&b, line(&b, "moved_across"));
    assert!(said.starts_with("200"), "{said}");
    for i in 0..3 {
        assert!(there(i), "{said}");
        assert!(!b.drive.join(format!("Cam/{i}.jpg")).exists(), "{said}");
    }
}

/// The manifest takes no line after the first original went to the Safe Bin, so the run stops:
/// that one is said to be there, in History and for Undo, and the others to have stayed.
#[test]
fn an_original_whose_line_was_refused_is_said_to_be_in_the_safe_bin() {
    let b = bench(&[("TIDYDRIVE_FAILSTEP", "bin_moved_line:1".into())], |_| {});
    let things: Vec<Value> = (0..3)
        .map(|i| in_archive(&format!("Trip/{i}.jpg")))
        .collect();
    let id = b.start(json!({"action": "move", "things": things, "to": on_drive("Cam")}));
    let j = b.wait_end(id);
    let there = |i: usize| b.place.root().join(format!("Trip/{i}.jpg")).exists();
    assert_eq!([there(0), there(1), there(2)], [false, true, true], "{j}");
    let words = j["message"].as_str().unwrap();
    assert!(!words.contains("The originals stayed"), "{words}");
    assert!(words.contains("in the Archive's Safe Bin"), "{words}");
    assert!(words.contains("2 things stayed where they were"), "{words}");
    let seq = line(&b, "moved_across");
    let l = b.history().into_iter().find(|l| l["seq"] == seq).unwrap();
    let went = running::hex_of(b"Trip/0.jpg");
    assert_eq!(l["detail"]["binned"], json!([went]), "{l}");
}
