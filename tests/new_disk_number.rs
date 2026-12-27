//! The Archive has another device number after a restart of the server (as ZFS gives one at each
//! mount): a copy goes on, and Undo works, only when the inode, the size, the time and the
//! fingerprint written down still fit. The restart is played by another number in what the
//! program wrote down. Made-up files only (file 13).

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
use serde_json::json;
use std::path::Path;

/// Everything written down so far says another device number than the Archive has.
fn other_number(b: &Bench) {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(b.place.root()).unwrap().dev();
    let (was, now) = (format!("\"dev\":{dev},"), format!("\"dev\":{},", dev + 7));
    let data = b.place.dir.path().join("data");
    let c = rusqlite::Connection::open(data.join("tidydrive.db")).unwrap();
    for sql in [
        "UPDATE file_jobs SET body=replace(body,?1,?2)",
        "UPDATE history SET detail=replace(detail,?1,?2)",
    ] {
        c.execute(sql, rusqlite::params![was, now]).unwrap();
    }
    // And of the Archive's own folder: the look whether it is mounted passes it by its inode.
    let seen = c.execute(
        "UPDATE settings SET value=replace(value,?1,?2) WHERE key='archive_seen'",
        rusqlite::params![format!("{dev} "), format!("{} ", dev + 7)],
    );
    assert_eq!(seen.unwrap(), 1);
    for e in std::fs::read_dir(data.join("jobs")).unwrap().flatten() {
        let t = std::fs::read_to_string(e.path()).unwrap();
        std::fs::write(e.path(), t.replace(&was, &now)).unwrap();
    }
}

/// Other bytes of the same size with the same time: only the fingerprint tells.
fn other_bytes(path: &Path) {
    let was = std::fs::metadata(path).unwrap();
    std::fs::write(path, noise(77, was.len() as usize)).unwrap();
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(was.modified().unwrap()).unwrap();
}

/// A copy of Trip to Photos, cut while it makes its fourth file; `meanwhile` before the restart.
fn cut_copy(meanwhile: impl Fn(&Bench)) -> (Bench, serde_json::Value) {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_making:4".into())], |_| {});
    let id = b.start(
        json!({"action": "copy", "things": [in_archive("Trip")], "to": in_archive("Photos")}),
    );
    b.crashed();
    other_number(&b);
    meanwhile(&b);
    b.env.retain(|e| e.0 != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let j = b.wait_end(id);
    (b, j)
}

#[test]
fn a_copy_goes_on_under_another_number() {
    let (b, j) = cut_copy(|_| {});
    assert_eq!(j["state"], "done", "{}", j["message"]);
    let root = b.place.root();
    for i in 0..8 {
        let copy = std::fs::read(root.join(format!("Photos/Trip/{i}.jpg"))).unwrap();
        assert_eq!(copy, noise(10 + i, 3000));
    }
    // The part-file of the stop goes only by its name, device and inode (ruling M2), so it
    // stays; Undo names it, as the copy did not make it whole.
    let r = undo(&b, line(&b, "copied_to"));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains(".tidydrive-part"), "{}", text(&r));
}

#[test]
fn a_copy_does_not_go_on_over_a_copy_that_is_another_one_now() {
    let (_b, j) = cut_copy(|b| other_bytes(&b.place.root().join("Photos/Trip/0.jpg")));
    assert_eq!(j["state"], "failed", "{j}");
    let said = j["message"].as_str().unwrap();
    assert!(
        said.contains("another disk number since a restart"),
        "{said}"
    );
    assert!(said.contains("Photos > Trip > 0.jpg"), "{said}");
}

fn copied_trip() -> (Bench, i64) {
    let b = bench(&[], |_| {});
    let id = b.start(
        json!({"action": "copy", "things": [in_archive("Trip")], "to": in_archive("Photos")}),
    );
    assert_eq!(b.wait_end(id)["state"], "done");
    let seq = line(&b, "copied_to");
    other_number(&b);
    (b, seq)
}

#[test]
fn a_copy_is_undone_under_another_number() {
    let (b, seq) = copied_trip();
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!b.place.root().join("Photos/Trip").exists());
}

#[test]
fn a_copy_with_other_bytes_is_not_undone_under_another_number() {
    let (b, seq) = copied_trip();
    other_bytes(&b.place.root().join("Photos/Trip/3.jpg"));
    let r = undo(&b, seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(b.place.root().join("Photos/Trip/3.jpg").exists());
}

fn renamed(b: &Bench, from: &str, to: &str) -> i64 {
    let req = json!({"action": "rename", "things": [in_archive(from)],
        "name": running::hex_of(to.as_bytes())});
    let p = b.plan(req).json();
    let run = json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string();
    let r = b.server.post("/api/files/run", &b.owner, &run);
    assert_eq!(r.code, 200, "{}", text(&r));
    line(b, "renamed_to")
}

#[test]
fn a_rename_is_undone_under_another_number() {
    let b = bench(&[], |_| {});
    let file = renamed(&b, "Photos/a.jpg", "0.jpg");
    let folder = renamed(&b, "Trip", "Spare");
    other_number(&b);
    for seq in [folder, file] {
        let r = undo(&b, seq);
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    let root = b.place.root();
    assert!(root.join("Trip/0.jpg").exists() && root.join("Photos/a.jpg").exists());
}

/// Another folder of the name: refused, and the words say only what is known.
#[test]
fn another_folder_of_the_name_is_not_renamed_under_another_number() {
    let b = bench(&[], |_| {});
    let seq = renamed(&b, "Trip", "Spare");
    other_number(&b);
    let root = b.place.root();
    std::fs::rename(root.join("Spare"), root.join("Other")).unwrap();
    std::fs::create_dir(root.join("Spare")).unwrap();
    let r = undo(&b, seq);
    assert_eq!(r.code, 409, "{}", text(&r));
    let said = text(&r);
    assert!(
        said.contains("another disk number since a restart"),
        "{said}"
    );
    assert!(root.join("Spare").exists());
}

/// A rename stopped dead right after its disk step, then the Archive has another number;
/// `meanwhile` happens before the start. The words of its row, and whether it has a line.
fn cut_rename(meanwhile: impl Fn(&Bench)) -> (Bench, String, bool) {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_did:1".into())], |_| {});
    let name = running::hex_of(b"0.jpg");
    let req = json!({"action": "rename", "things": [in_archive("Photos/a.jpg")], "name": name});
    let p = b.plan(req).json();
    let run = json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string();
    let press = || b.server.post("/api/files/run", &b.owner, &run);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(press));
    b.crashed();
    other_number(&b);
    meanwhile(&b);
    b.env.retain(|e| e.0 != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let c = tidydrive::db::open(&b.place.dir.path().join("data/tidydrive.db")).unwrap();
    let sql = "SELECT message FROM file_jobs ORDER BY id DESC LIMIT 1";
    let words = c.query_row(sql, [], |r| r.get(0)).unwrap();
    let said = b.history().iter().any(|l| l["kind"] == "renamed_to");
    (b, words, said)
}

#[test]
fn a_rename_cut_by_a_power_cut_is_known_under_another_number() {
    let (b, words, said) = cut_rename(|_| {});
    assert!(said, "no line in History: {words}");
    let r = undo(&b, line(&b, "renamed_to"));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.place.root().join("Photos/a.jpg").exists());
}

/// Another file has the new name: nobody can say what was done, and the words say just that.
#[test]
fn a_cut_rename_that_cannot_be_shown_is_not_called_undone() {
    let (_b, words, said) = cut_rename(|b| {
        let p = b.place.root().join("Photos/0.jpg");
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, b"another").unwrap();
    });
    assert!(!said);
    assert!(words.contains("cannot be shown whether"), "{words}");
    assert!(words.contains("Photos > 0.jpg"), "{words}");
}

/// A big move stopped dead between a disk step and its line: what moved is in History.
#[test]
fn a_move_cut_after_a_thing_moved_says_so_under_another_number() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "move_job_renamed:3".into())],
        |_| {},
    );
    for n in 0..210 {
        b.place.put(&format!("Many/{n:03}.txt"), &noise(n, 40));
    }
    b.server.scan(&b.owner);
    let things: Vec<_> = (0..210)
        .map(|n| in_archive(&format!("Many/{n:03}.txt")))
        .collect();
    let id = b.start(json!({"action": "move", "things": things, "to": in_archive("Photos")}));
    b.crashed();
    other_number(&b);
    b.env.retain(|e| e.0 != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let j = b.wait_end(id);
    let went = (0..210)
        .filter(|n| b.place.root().join(format!("Photos/{n:03}.txt")).exists())
        .count();
    let l = b.history();
    let l = l.iter().find(|l| l["kind"] == "moved_to").unwrap();
    assert_eq!(l["detail"]["items"].as_array().unwrap().len(), went, "{j}");
    assert_eq!(went, 3);
}

/// Ruling DS: an Undo of a rename goes by the inode, the size and the time, no fingerprint; any
/// of them different, and it is refused.
#[test]
fn a_file_with_another_inode_size_or_time_is_not_renamed_under_another_number() {
    let b = bench(&[], |_| {});
    let seq = renamed(&b, "Photos/a.jpg", "0.jpg");
    other_number(&b);
    let p = b.place.root().join("Photos/0.jpg");
    let (was, when) = (std::fs::read(&p).unwrap(), {
        std::fs::metadata(&p).unwrap().modified().unwrap()
    });
    let set = |bytes: &[u8], at: std::time::SystemTime| {
        std::fs::write(&p, bytes).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(at).unwrap();
    };
    let refused = |what: &str| {
        let r = undo(&b, seq);
        assert_eq!(r.code, 409, "{what}: {}", text(&r));
        assert!(p.exists(), "{what}");
    };
    set(&was[..900], when);
    refused("another size");
    set(&was, when + std::time::Duration::from_secs(60));
    refused("another time");
    set(&was, when);
    let kept = p.with_file_name("kept.jpg");
    std::fs::rename(&p, &kept).unwrap();
    set(&was, when);
    refused("another inode");
    std::fs::rename(&kept, &p).unwrap();
    let r = undo(&b, seq);
    assert_eq!(r.code, 200, "{}", text(&r));
}

/// The program is cut right after `Photos/Trip/3.jpg` got its name, and that file has other bytes
/// of the same size and time at the restart: nothing shows that it is the job's own, so it is
/// neither taken for its copy nor taken away by Undo.
#[test]
fn a_file_cut_at_its_naming_is_not_known_by_its_inode_alone_under_another_number() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_named:4".into())], |_| {});
    let id = b.start(
        json!({"action": "copy", "things": [in_archive("Trip")], "to": in_archive("Photos")}),
    );
    b.crashed();
    other_number(&b);
    let named = |b: &Bench| -> Vec<std::path::PathBuf> {
        let all = std::fs::read_dir(b.place.root().join("Photos/Trip")).unwrap();
        let mut all: Vec<_> = all.map(|e| e.unwrap().path()).collect();
        all.sort();
        all
    };
    let mine = named(&b).last().unwrap().clone();
    other_bytes(&mine);
    let other = std::fs::read(&mine).unwrap();
    b.env.retain(|e| e.0 != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let j = b.wait_end(id);
    assert_eq!(j["state"], "done", "{}", j["message"]);
    // Every file has a whole copy of its own, and the other one is as it was.
    let copies: Vec<Vec<u8>> = named(&b)
        .iter()
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    for i in 0..8 {
        assert!(
            copies.contains(&noise(10 + i, 3000)),
            "{i}: {:?}",
            named(&b)
        );
    }
    assert_eq!(std::fs::read(&mine).unwrap(), other);
}

/// Stop is heard while the copies made so far are compared.
#[test]
fn a_stop_is_heard_while_copies_are_compared_under_another_number() {
    let mut b = bench(&[("TIDYDRIVE_FAILPOINT", "files_making:4".into())], |_| {});
    let id = b.start(
        json!({"action": "copy", "things": [in_archive("Trip")], "to": in_archive("Photos")}),
    );
    b.crashed();
    other_number(&b);
    b.env.retain(|e| e.0 != "TIDYDRIVE_FAILPOINT");
    b.env
        .push(("TIDYDRIVE_SLOW", "files_new_number:3000".into()));
    b.restart_after_crash();
    let ask = json!({"id": id}).to_string();
    let r = b.server.post("/api/files/jobs/stop", &b.owner, &ask);
    assert_eq!(r.code, 200, "{}", text(&r));
    let j = b.wait_end(id);
    assert_eq!(j["state"], "stopped", "{}", j["message"]);
    let left = std::fs::read_dir(b.place.root().join("Photos/Trip")).unwrap();
    let copies = left.filter(|e| {
        let name = e.as_ref().unwrap().file_name();
        name.to_string_lossy().ends_with(".jpg")
    });
    assert_eq!(copies.count(), 3, "what was copied stays, and no more came");
}
