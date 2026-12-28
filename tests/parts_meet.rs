//! Where the parts meet: a move between a drive and the Archive.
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
use std::time::{Duration, Instant, SystemTime};

const FILE: &str = "Cam/only.jpg";

/// A folder that holds the whole of an older stick, its Safe Bin too.
#[test]
fn a_safe_bin_inside_a_moved_folder_is_not_called_moved() {
    let b = bench(&[], |d| {
        put_on(d, "Old stick/a.jpg", &noise(90, 4000));
        put_on(
            d,
            "Old stick/.tidydrive-safebin/20250101-000000-abcd/items/0",
            &noise(91, 5000),
        );
        put_on(d, "Old stick/.tidydrive-part-x", &noise(92, 600));
    });
    let id = b.start(
        json!({"action": "move", "things": [on_drive("Old stick")], "to": in_archive("Photos")}),
    );
    let j = b.wait_end(id);
    let copied = b
        .place
        .root()
        .join("Photos/Old stick/.tidydrive-safebin")
        .exists();
    let stayed = b.drive.join("Old stick/a.jpg").exists();
    assert!(
        copied || stayed || j.to_string().contains("left out"),
        "not copied, not said, and it left its place"
    );
}

/// Same the other way.
#[test]
fn a_safe_bin_inside_a_folder_moved_to_a_drive() {
    let b = bench(&[], |_| {});
    b.place.put("Old/a.jpg", &noise(90, 4000));
    b.place.put(
        "Old/.tidydrive-safebin/20250101-000000-abcd/items/0",
        &noise(91, 5000),
    );
    b.server.scan(&b.owner);
    let id =
        b.start(json!({"action": "move", "things": [in_archive("Old")], "to": on_drive("Cam")}));
    let j = b.wait_end(id);
    let stayed = b.place.root().join("Old/a.jpg").exists();
    assert!(stayed || j.to_string().contains("left out"));
}

/// A file that comes into a chosen folder after the check of all, before that folder's turn.
#[test]
fn a_file_that_came_into_a_folder_after_its_check_keeps_the_folder_there() {
    let b = bench(&[("TIDYDRIVE_SLOW", "across_bin_item:4000".into())], |d| {
        put_on(d, "One/a.jpg", &noise(90, 4000));
        put_on(d, "Two/b.jpg", &noise(91, 5000));
    });
    let id = b.start(json!({"action": "move", "things": [on_drive("One"), on_drive("Two")], "to": in_archive("Photos")}));
    let end = Instant::now() + Duration::from_secs(60);
    while b.drive.join("One").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    put_on(&b.drive, "Two/new.jpg", &noise(92, 6000));
    put_on(&b.drive, "Two/b.jpg", &noise(93, 5000));
    let j = b.wait_end(id);
    assert!(!b.place.root().join("Photos/Two/new.jpg").exists(), "{j}");
    assert!(
        b.drive.join("Two/new.jpg").exists(),
        "never copied, and in the drive's Safe Bin as moved"
    );
}

fn delete_job(b: &Bench, path: &str) -> i64 {
    let ask = json!({"ask": {"kind": "things", "things": [on_drive(path)]}, "days": 30});
    let p = b
        .server
        .post("/api/cleanup/plan", &b.owner, &ask.to_string())
        .json();
    let run = json!({"plan": p["id"], "confirm": p["button"], "typed": "MOVE"});
    let r = b
        .server
        .post("/api/cleanup/run", &b.owner, &run.to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    r.json()["job"].as_i64().unwrap()
}

/// FAT after a pull between the two folder saves of a rename: the file has both names, and one
/// chain of clusters. Played with a second name.
#[test]
fn a_thing_at_both_names_after_a_cut_is_not_called_moved() {
    let env = [("TIDYDRIVE_FAILPOINT", "drive_bin_move_done:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| {
        put_on(d, "Cam/only.jpg", &noise(90, 4000))
    });
    let id = delete_job(&b, "Cam/only.jpg");
    b.crashed();
    let mut found = Vec::new();
    for (p, _) in files_below(&b.drive) {
        if p.parent().unwrap().ends_with("items") {
            found.push(p);
        }
    }
    assert_eq!(found.len(), 1);
    std::fs::hard_link(&found[0], b.drive.join("Cam/only.jpg")).unwrap();
    b.env.truncate(1);
    b.restart_after_crash();
    let j = b.wait_end(id);
    assert_eq!(j["state"], "done", "{j}");
    // It was not moved, so it is moved now, under another number. The first name in the bin has
    // the same content on FAT: it is no item, and nothing removes it.
    let page = b.server.get("/api/safebin", &b.owner).json();
    let rows = page["drives"][0]["rows"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_ne!(rows[0]["n"], 0, "{rows:?}");
    assert!(!b.drive.join("Cam/only.jpg").exists());
    assert!(found[0].exists());
}

fn sh(c: &str) -> String {
    let o = (std::process::Command::new("sh").arg("-c").arg(c))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{c}: {said}");
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

/// The two folders of a rename are saved one after the other, the new name first: a drive pulled
/// between the two has the file. (ext2 has no journal, so its image shows what was saved.)
#[test]
#[ignore = "needs root and a loop device"]
fn a_drive_pulled_between_the_two_saves_of_a_rename_has_the_new_name() {
    let img = tempfile::NamedTempFile::new().unwrap();
    img.as_file().set_len(20 << 20).unwrap();
    let i = img.path().display().to_string();
    let env = [("TIDYDRIVE_SLOW", "drive_bin_move_between:4000".into())];
    let b = bench_as("ext4", &env, |d| {
        let d = d.display();
        sh(&format!(
            "mkfs.ext2 -q -F {i} && mount -o loop {i} '{d}' && mkdir '{d}/Cam'"
        ));
        put_on(
            std::path::Path::new(&d.to_string()),
            "Cam/only.jpg",
            &noise(90, 4000),
        );
        sh(&format!("sync -f '{d}'"));
    });
    let id = delete_job(&b, "Cam/only.jpg");
    let end = Instant::now() + Duration::from_secs(60);
    while b.drive.join("Cam/only.jpg").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(1000));
    let pulled = tempfile::NamedTempFile::new().unwrap();
    std::fs::copy(img.path(), pulled.path()).unwrap();
    let batch = sh(&format!(
        "ls '{}' | grep -v READ",
        b.drive.join(".tidydrive-safebin").display()
    ));
    let names = sh(&format!(
        "debugfs -R 'ls -p /.tidydrive-safebin/{batch}/items' {}",
        pulled.path().display()
    ));
    b.wait_end(id);
    sh(&format!("umount -l '{}'", b.drive.display()));
    assert!(names.contains("/0/"), "{names}");
}

/// Real FAT: when a delete or a put back is said to be done, the drive itself has the whole file
/// under its new name. The image is copied right then, as if the drive were pulled out.
#[test]
#[ignore = "needs root and a loop device"]
fn a_fat_drive_pulled_after_a_delete_or_a_put_back_has_the_whole_file() {
    let img = tempfile::NamedTempFile::new().unwrap();
    img.as_file().set_len(70 << 20).unwrap();
    let i = img.path().display().to_string();
    let b = bench_as("vfat", &[], |d| {
        let at = d.display();
        sh(&format!(
            "mkfs.vfat -F 32 -s 1 {i} && mount -o loop {i} '{at}' && mkdir '{at}/Cam'"
        ));
        put_on(d, FILE, &noise(90, 40_000));
        sh(&format!("sync -f '{at}'"));
    });
    // What a pulled drive holds: every file with 40,000 bytes of the right content.
    let pulled = || -> Vec<String> {
        let copy = tempfile::NamedTempFile::new().unwrap();
        std::fs::copy(img.path(), copy.path()).unwrap();
        let at = tempfile::tempdir().unwrap();
        let (c, d) = (copy.path().display(), at.path().display());
        sh(&format!("mount -o loop,ro {c} '{d}'"));
        let all = files_below(at.path()).into_iter();
        let whole = all.filter(|(_, content)| *content == noise(90, 40_000));
        let whole = whole.map(|(p, _)| p.display().to_string()).collect();
        sh(&format!("umount '{d}'"));
        whole
    };
    let id = delete_job(&b, FILE);
    let j = b.wait_end(id);
    let deleted = pulled();
    put_back(&b);
    let back = pulled();
    sh(&format!("umount -l '{}'", b.drive.display()));
    assert_eq!(j["state"], "done", "{j}");
    assert!(deleted.iter().any(|p| p.contains("/items/")), "{deleted:?}");
    assert!(back.iter().any(|p| p.ends_with(FILE)), "{back:?}");
}

/// The copies on a drive are read back from the drive, not from the server's memory.
#[test]
#[ignore = "needs root and a loop device"]
fn a_copy_on_a_drive_is_read_back_from_the_drive() {
    let img = tempfile::NamedTempFile::new().unwrap();
    img.as_file().set_len(200 << 20).unwrap();
    let at = std::sync::Mutex::new(String::new());
    let b = bench_as("ext4", &[], |d| {
        let i = img.path().display();
        sh(&format!(
            "mkfs.ext4 -q -F {i} && mount -o loop {i} '{}' && mkdir '{}/Cam'",
            d.display(),
            d.display()
        ));
        *at.lock().unwrap() = sh(&format!("findmnt -no SOURCE '{}'", d.display()));
    });
    let dev = at.lock().unwrap().rsplit('/').next().unwrap().to_string();
    let read = || -> u64 {
        let s = std::fs::read_to_string(format!("/sys/block/{dev}/stat")).unwrap();
        s.split_whitespace().nth(2).unwrap().parse::<u64>().unwrap() * 512
    };
    b.place.put("Big/v.mov", &noise(5, 40 << 20));
    b.server.scan(&b.owner);
    let before = read();
    let id = b.start(
        json!({"action": "move", "things": [in_archive("Big/v.mov")], "to": on_drive("Cam")}),
    );
    let j = b.wait_end(id);
    let got = read() - before;
    let gone = !b.place.root().join("Big/v.mov").exists();
    sh(&format!("umount -l '{}'", b.drive.display()));
    assert!(gone, "{j}");
    assert!(got >= 40 << 20, "the check read {got} bytes from the drive");
}

/// FAT after a pull between the two folder saves of a put back: the file has neither name.
#[test]
fn a_put_back_that_left_the_file_nowhere_is_not_called_back() {
    let said = put_back_cut(false);
    assert!(
        !said.contains("only.jpg is back"),
        "called back, and it is nowhere: {said}"
    );
    assert!(
        said.contains("only.jpg was not found on the drive"),
        "{said}"
    );
}

/// The same pull, with both names saved: it is back, and the name in the bin is not an item.
#[test]
fn a_put_back_that_left_both_names_is_back() {
    let said = put_back_cut(true);
    assert!(said.contains("only.jpg is back"), "{said}");
}

/// A put back cut after its rename, then the file under neither name or under `both`. Gives what
/// History says once the next change on the drive settled it.
fn put_back_cut(both: bool) -> String {
    let env = [("TIDYDRIVE_FAILPOINT", "drive_put_back_done:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| {
        put_on(d, "Cam/only.jpg", &noise(90, 4000))
    });
    let id = delete_job(&b, "Cam/only.jpg");
    assert_eq!(b.wait_end(id)["state"], "done");
    let page = b.server.get("/api/safebin", &b.owner).json();
    let row = page["drives"][0]["rows"][0].clone();
    let ask = json!({"batch": row["batch"], "n": row["n"], "place": format!("bin:{KEY}"), "mark": page["drives"][0]["mark"]}).to_string();
    // The program is gone in the middle: no answer comes.
    let (server, owner) = (&b.server, b.owner.clone());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.post("/api/safebin/put-back", &owner, &ask);
    }));
    b.crashed();
    assert!(b.drive.join("Cam/only.jpg").exists());
    let in_bin = (b.drive.join(".tidydrive-safebin"))
        .join(row["batch"].as_str().unwrap())
        .join("items")
        .join(row["n"].to_string());
    if both {
        std::fs::hard_link(b.drive.join("Cam/only.jpg"), &in_bin).unwrap();
    } else {
        std::fs::remove_file(b.drive.join("Cam/only.jpg")).unwrap();
    }
    b.env.truncate(1);
    b.restart_after_crash();
    // The first change on the drive settles what was cut.
    let r = b.server.post(
        "/api/files/plan",
        &b.owner,
        &json!({"action": "new_folder", "to": on_drive("Cam"), "name": running::hex_of(b"New")})
            .to_string(),
    );
    let p = r.json();
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": p["id"], "confirm": p["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let said: Vec<String> = b
        .history()
        .iter()
        .map(|l| l["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(b.drive.join("Cam/only.jpg").exists(), both);
    assert_eq!(in_bin.exists(), both);
    let page = b.server.get("/api/safebin", &b.owner).json();
    assert!(page["drives"].as_array().unwrap().is_empty(), "{page}");
    said.join("\n")
}

/// The drive goes and comes back (another mount) with a copy that a copy job relied on changed on
/// another computer, size and time put back: the original in the Archive stays.
#[test]
fn a_copy_changed_with_its_time_put_back_while_the_program_was_down_keeps_the_original() {
    let env = [("TIDYDRIVE_FAILPOINT", "files_bin:1".to_string())];
    let mut b = bench_as("vfat", &env, |_| {});
    let id =
        b.start(json!({"action": "move", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.crashed();
    let copy = b.drive.join("Cam/Trip/3.jpg");
    let when = std::fs::metadata(&copy).unwrap().modified().unwrap();
    std::fs::write(&copy, noise(77, 3000)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&copy)
        .unwrap()
        .set_modified(when)
        .unwrap();
    b.env.truncate(1);
    b.restart_after_crash();
    let j = b.wait_end(id);
    assert!(b.place.root().join("Trip/3.jpg").exists(), "{j}");
}

/// FAT after a pull between the saves of a naming: a copy has its name and its part-name, with one
/// content for the two (played with a second name). The sweep leaves that part-file, and a move
/// of the folder off the drive says why it stays.
#[test]
fn a_part_file_that_shares_a_copys_content_stays_on_fat() {
    for (fs, stays) in [("vfat", true), ("ntfs", false)] {
        let (b, part) = after_a_cut_naming(fs, true);
        assert_eq!(part.exists(), stays, "{fs}");
        for i in 0..8 {
            let copy = b.drive.join(format!("Cam/Trip/{i}.jpg"));
            assert_eq!(std::fs::read(copy).unwrap(), noise(10 + i, 3000));
        }
        let id = b.start(
            json!({"action": "move", "things": [on_drive("Cam/Trip")], "to": in_archive("Photos")}),
        );
        let j = b.wait_end(id).to_string();
        assert_eq!(b.drive.join("Cam/Trip").exists(), stays, "{fs} {j}");
        assert_eq!(j.contains("TidyDrive keeps for itself"), stays, "{fs} {j}");
    }
}

fn section(b: &Bench) -> Value {
    b.server.get("/api/safebin", &b.owner).json()["drives"][0].clone()
}

fn empty(b: &Bench) -> String {
    let s = section(b);
    let ask = json!({"place": format!("bin:{KEY}"), "typed": "delete for good", "shown": s["shown"], "mark": s["mark"]});
    let r = b
        .server
        .post("/api/safebin/empty-shown", &b.owner, &ask.to_string());
    text(&r)
}

/// Put back of the first row; the answer is not looked at (the program may stop in it).
fn put_back(b: &Bench) {
    let s = section(b);
    let row = &s["rows"][0];
    let ask = json!({"batch": row["batch"], "n": row["n"], "place": format!("bin:{KEY}"), "mark": s["mark"]}).to_string();
    let (server, owner) = (&b.server, b.owner.clone());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.post("/api/safebin/put-back", &owner, &ask);
    }));
}

fn in_bin(b: &Bench) -> Vec<PathBuf> {
    (files_below(&b.drive).into_iter())
        .map(|(p, _)| p)
        .filter(|p| p.to_string_lossy().contains("/items/"))
        .map(|p| b.drive.join(p))
        .collect()
}

fn new_folder(b: &Bench) {
    let r = b.plan(
        json!({"action": "new_folder", "to": on_drive("Cam"), "name": running::hex_of(b"New")}),
    );
    let p = r.json();
    let ask = json!({"id": p["id"], "confirm": p["button"]}).to_string();
    let r = b.server.post("/api/files/run", &b.owner, &ask);
    assert_eq!(r.code, 200, "{}", text(&r));
}

fn said(b: &Bench) -> String {
    let h = b.history();
    let l: Vec<&str> = h.iter().filter_map(|l| l["text"].as_str()).collect();
    l.join("\n")
}

fn restart(b: &mut Bench) {
    b.env.truncate(1);
    b.restart_after_crash();
}

fn set_time(p: &Path, t: SystemTime) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

fn time(p: &Path) -> SystemTime {
    std::fs::metadata(p).unwrap().modified().unwrap()
}

const HOUR: Duration = Duration::from_secs(3600);

/// FAT: pulled between the two saves of a delete's rename (both names, one content), plugged in
/// again after the clocks changed, so every time on the drive reads one hour other.
#[test]
fn both_names_after_a_delete_and_a_clock_change_then_empty() {
    let env = [("TIDYDRIVE_FAILPOINT", "drive_bin_move_done:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| put_on(d, FILE, &noise(90, 4000)));
    let id = delete_job(&b, FILE);
    b.crashed();
    let bin = in_bin(&b).remove(0);
    let own = b.drive.join(FILE);
    std::fs::hard_link(&bin, &own).unwrap();
    set_time(&own, time(&own) + HOUR);
    restart(&mut b);
    let j = b.wait_end(id);
    let before = own.exists();
    let words = empty(&b);
    assert!(
        !own.exists() || bin.exists(),
        "the content of the file that is still at its own place was freed (own before: {before}); job {j}; empty said {words}"
    );
}

/// The same with a put back.
#[test]
fn both_names_after_a_put_back_and_a_clock_change_then_empty() {
    let env = [("TIDYDRIVE_FAILPOINT", "drive_put_back_done:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| put_on(d, FILE, &noise(90, 4000)));
    let id = delete_job(&b, FILE);
    b.wait_end(id);
    let bin = in_bin(&b).remove(0);
    put_back(&b);
    b.crashed();
    let own = b.drive.join(FILE);
    std::fs::hard_link(&own, &bin).unwrap();
    set_time(&own, time(&own) + HOUR);
    restart(&mut b);
    new_folder(&b);
    let words = empty(&b);
    assert!(
        !own.exists() || bin.exists(),
        "put back, and its content freed by Empty: {words}"
    );
}

/// FAT: the save of the old folder failed, so the drive still has the old name when it comes back,
/// and the books say "moved" already.
#[test]
fn both_names_after_a_failed_save_of_the_old_folder_then_empty() {
    let env = [("TIDYDRIVE_FAILSTEP", "drive_bin_move_sync:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| put_on(d, FILE, &noise(90, 4000)));
    let id = delete_job(&b, FILE);
    b.wait_end(id);
    let bin = in_bin(&b).remove(0);
    b.server.child.kill().unwrap();
    let own = b.drive.join(FILE);
    std::fs::hard_link(&bin, &own).unwrap();
    restart(&mut b);
    new_folder(&b);
    // Also when the page showed why it stays.
    let words = empty(&b) + &empty(&b);
    assert!(
        !own.exists() || bin.exists(),
        "the content of the file at its own place was freed: {words}"
    );
}

/// A put back cut before its rename, and somebody's other file of the same size and time at the
/// place since.
#[test]
fn another_file_at_the_place_is_not_the_one_put_back() {
    let env = [("TIDYDRIVE_FAILPOINT", "drive_put_back:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| put_on(d, FILE, &noise(90, 4000)));
    let id = delete_job(&b, FILE);
    b.wait_end(id);
    let bin = in_bin(&b).remove(0);
    put_back(&b);
    b.crashed();
    assert!(bin.exists() && !b.drive.join(FILE).exists());
    put_on(&b.drive, FILE, &noise(91, 4000));
    set_time(&b.drive.join(FILE), time(&bin));
    restart(&mut b);
    new_folder(&b);
    assert!(bin.exists());
    let s = section(&b);
    assert_eq!(
        s["items"],
        1,
        "the only copy is in the bin, on no list; History: {}",
        said(&b)
    );
}

/// A copy to a drive cut at the naming of its third file, gone on with after the drive came back.
/// `both`: the file came back under both names. Gives where the part-file was.
fn after_a_cut_naming(fs: &str, both: bool) -> (Bench, PathBuf) {
    let env = [("TIDYDRIVE_FAILPOINT", "files_copy_name:3".to_string())];
    let mut b = bench_as(fs, &env, |_| {});
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.crashed();
    let part = (files_below(&b.drive).into_iter().map(|(p, _)| p))
        .find(|p| p.to_string_lossy().contains(".tidydrive-part"))
        .expect("a part-file");
    let part = b.drive.join(part);
    if both {
        let name = (0..8).map(|i| part.with_file_name(format!("{i}.jpg")));
        let name = name.into_iter().find(|p| !p.exists()).unwrap();
        std::fs::hard_link(&part, name).unwrap();
    }
    b.env.truncate(1);
    b.helper.set("state", json!("mounted-ro"));
    b.restart_after_crash();
    b.wait_job(id, |j| j["state"] == "waiting");
    b.helper
        .opens
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let part_of = json!({"part": "sdb1"}).to_string();
    let r = (b.server).post("/api/drives/allow-changes", &b.owner, &part_of);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.wait_end(id)["state"], "done");
    (b, part)
}

#[test]
fn a_folder_with_a_cut_naming_can_be_moved_off_the_drive() {
    let (b, part) = after_a_cut_naming("vfat", false);
    let id = b.start(
        json!({"action": "move", "things": [on_drive("Cam/Trip")], "to": in_archive("Photos")}),
    );
    let j = b.wait_end(id);
    assert!(
        !b.drive.join("Cam/Trip").exists(),
        "part there: {}; {j}",
        part.exists()
    );
}

#[test]
fn a_copy_with_a_cut_naming_can_be_undone() {
    let (b, part) = after_a_cut_naming("vfat", false);
    let r = undo(&b, line(&b, "copied_to"));
    assert_eq!(r.code, 200, "part there: {}; {}", part.exists(), text(&r));
}

/// With files of other sizes the same cut leaves nothing.
#[test]
fn a_part_file_goes_when_no_file_has_its_size() {
    let env = [("TIDYDRIVE_FAILPOINT", "files_copy_name:3".to_string())];
    let mut b = bench_as("vfat", &env, |_| {});
    for i in 0..5 {
        b.place.put(
            &format!("Mixed/{i}.jpg"),
            &noise(40 + i, 3000 + 10 * i as usize),
        );
    }
    b.server.scan(&b.owner);
    let id =
        b.start(json!({"action": "copy", "things": [in_archive("Mixed")], "to": on_drive("Cam")}));
    b.crashed();
    restart(&mut b);
    b.wait_end(id);
    let left = (files_below(&b.drive).into_iter()).map(|(p, _)| p.display().to_string());
    let left: Vec<String> = left.filter(|p| p.contains("tidydrive-part")).collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The digest made from the names fits what is read, for legal content of all kinds.
#[test]
fn folders_of_all_kinds_move_off_a_drive() {
    for fs in ["vfat", "exfat", "ntfs", "ext4"] {
        let b = bench_as(fs, &[], |d| {
            put_on(d, "All/a.jpg", &noise(1, 4000));
            put_on(d, "All/Été ñ 日本/zero.txt", b"");
            put_on(d, "All/.hidden/x", b"x");
            put_on(d, "All/a", b"y");
            put_on(d, "All/a b/a.jpg", &noise(1, 4000));
            std::fs::create_dir_all(d.join("All/empty/deeper")).unwrap();
            std::fs::hard_link(d.join("All/a.jpg"), d.join("All/second.jpg")).unwrap();
            for i in 0..300 {
                put_on(d, &format!("All/many/{i}.txt"), format!("{i}").as_bytes());
            }
            std::fs::create_dir_all(d.join("Nothing")).unwrap();
        });
        let id = b.start(json!({"action": "move", "things": [on_drive("All"), on_drive("Nothing")], "to": in_archive("Photos")}));
        let j = b.wait_end(id);
        assert!(!b.drive.join("All").exists(), "{fs} {j}");
        assert!(!b.drive.join("Nothing").exists(), "{fs} {j}");
        assert!(b.place.root().join("Photos/All/many/299.txt").exists());
    }
}

/// FAT: a pull between the two saves, and the file changed at its own place on another computer
/// since. It is held in the bin with the reason first, and goes only after the page showed that.
#[test]
fn a_thing_changed_at_its_place_after_a_cut_is_held_in_the_bin() {
    let env = [("TIDYDRIVE_FAILPOINT", "drive_put_back_done:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| put_on(d, FILE, &noise(90, 4000)));
    let id = delete_job(&b, FILE);
    b.wait_end(id);
    let bin = in_bin(&b).remove(0);
    put_back(&b);
    b.crashed();
    std::fs::copy(b.drive.join(FILE), &bin).unwrap();
    std::fs::write(b.drive.join(FILE), noise(91, 4100)).unwrap();
    restart(&mut b);
    new_folder(&b);
    let row = section(&b)["rows"][0].to_string();
    assert!(row.contains("can share their content"), "{row}");
}

fn rows(b: &Bench) -> Vec<Value> {
    section(b)["rows"].as_array().cloned().unwrap_or_default()
}

/// Delete now of a row as the page shows it.
fn delete_row(b: &Bench, row: &Value) -> String {
    let s = section(b);
    let ask = json!({"batch": row["batch"], "n": row["n"], "place": format!("bin:{KEY}"),
        "typed": "delete for good", "mark": s["mark"], "held": row["heldMark"]});
    text(
        &b.server
            .post("/api/safebin/delete-shown", &b.owner, &ask.to_string()),
    )
}

/// The save of the old folder failed; the drive is seen again with the file at both names.
fn at_both() -> (Bench, PathBuf, PathBuf) {
    let env = [("TIDYDRIVE_FAILSTEP", "drive_bin_move_sync:1".to_string())];
    let mut b = bench_as("vfat", &env, |d| put_on(d, FILE, &noise(90, 4000)));
    let id = delete_job(&b, FILE);
    b.wait_end(id);
    let bin = in_bin(&b).remove(0);
    b.server.child.kill().unwrap();
    let own = b.drive.join(FILE);
    std::fs::hard_link(&bin, &own).unwrap();
    restart(&mut b);
    (b, bin, own)
}

/// FAT: deleted a second time, then one of the two goes.
#[test]
fn deleted_twice_then_one_of_the_two_goes() {
    let (b, bin, own) = at_both();
    let id = delete_job(&b, FILE);
    b.wait_end(id);
    assert!(!own.exists());
    let rows = rows(&b);
    if rows.len() == 1 {
        return; // The one that never left its place is on no list: nothing removes it.
    }
    let words = delete_row(&b, rows.last().unwrap());
    let left = in_bin(&b);
    // On FAT the content of the one that waits is free now. Played: its clusters used by another file.
    if left.len() == 1 {
        let t = time(&left[0]);
        std::fs::write(&left[0], noise(99, 4000)).unwrap();
        set_time(&left[0], t);
        let s = section(&b);
        let row = &s["rows"][0];
        let ask = json!({"batch": row["batch"], "n": row["n"], "place": format!("bin:{KEY}"), "mark": s["mark"]});
        let back = text(
            &b.server
                .post("/api/safebin/put-back", &b.owner, &ask.to_string()),
        );
        panic!(
            "one went and its content with it, the other waited: {words}; bin {}; put back says {back}",
            bin.exists()
        );
    }
}

/// Moved to another folder by TidyDrive instead, then Empty.
#[test]
fn moved_elsewhere_then_empty() {
    let (b, bin, own) = at_both();
    new_folder(&b);
    let id =
        b.plan(json!({"action": "move", "things": [on_drive(FILE)], "to": on_drive("Cam/New")}));
    let p = id.json();
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": p["id"], "confirm": p["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let moved = b.drive.join("Cam/New/only.jpg");
    for _ in 0..100 {
        if moved.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(moved.exists() && !own.exists());
    let words = empty(&b);
    assert!(
        bin.exists(),
        "the content of the moved file was freed: {words}"
    );
}

/// The way out the words name: delete that one too, and Empty.
#[test]
fn deleted_copied_again_deleted_again_then_empty() {
    let b = bench_as("exfat", &[], |_| {});
    for _ in 0..2 {
        let id = b.start(
            json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}),
        );
        b.wait_end(id);
        empty(&b);
        let id = delete_job(&b, "Cam/Trip");
        b.wait_end(id);
    }
    let words = empty(&b) + &empty(&b);
    assert!(in_bin(&b).is_empty(), "{words}");
}

/// A copy cut at its naming (both names); the finished name is changed on another computer
/// before the drive is back: the sweep takes the part-file.
#[test]
fn part_file_of_a_copy_renamed_elsewhere() {
    let env = [("TIDYDRIVE_FAILPOINT", "files_copy_name:3".to_string())];
    let mut b = bench_as("vfat", &env, |_| {});
    b.start(json!({"action": "copy", "things": [in_archive("Trip")], "to": on_drive("Cam")}));
    b.crashed();
    let part = (files_below(&b.drive).into_iter().map(|(p, _)| p))
        .find(|p| p.to_string_lossy().contains(".tidydrive-part"))
        .unwrap();
    let part = b.drive.join(part);
    std::fs::hard_link(&part, part.with_file_name("Beach.jpg")).unwrap();
    restart(&mut b);
    std::thread::sleep(Duration::from_secs(3));
    new_folder(&b);
    assert!(
        part.exists(),
        "the content of Beach.jpg was freed with the part-file"
    );
}
