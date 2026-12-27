//! What a merge makes of files with several names, of files that stay, and of the details that
//! are written beside a file: the Plan, the copies and the words at the end agree.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use serde_json::{Value, json};
use tidydrive::config::Config;
use tidydrive::safe::copy::CopyPlan;
use tidydrive::safe::{Engine, Who};

/// An Archive with its index, and the engine that plans and runs in it.
struct World {
    place: Place,
    config: Config,
    conn: rusqlite::Connection,
    engine: Engine,
}

fn world(place: Place) -> World {
    let config = place.config(&fix::safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = fix::engine(&config);
    clock.set(chrono::Utc::now().timestamp());
    World {
        place,
        config,
        conn,
        engine,
    }
}

impl World {
    fn dir(&self, path: &str) -> i64 {
        let root = tidydrive::scan::root_id(&self.conn, &self.config).unwrap();
        (tidydrive::db::dir_at(&self.conn, root, path.as_bytes()).unwrap()).unwrap()
    }
    /// The Plan of merging Other into Keep.
    fn plan(&self) -> (i64, CopyPlan) {
        let (keep, other) = (self.dir("Keep"), self.dir("Other"));
        (self.engine)
            .plan_merge(&self.conn, &Who::Owner, keep, other, None, 30)
            .unwrap()
    }
    /// Runs it, and gives how it ended and its words.
    fn run(&self, id: i64, plan: &CopyPlan) -> (String, String) {
        (self.engine)
            .start_copy(&self.conn, &Who::Owner, id, &plan.button)
            .unwrap();
        let gate = self.place.gate(&self.config);
        self.engine.run_copy_queue(&self.conn, &gate).unwrap();
        (self.conn)
            .query_row(
                "SELECT state,message FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }
    fn live(&self) -> Vec<String> {
        (fix::tree(&self.place).into_iter())
            .filter(|(_, e)| e.kind != "Directory")
            .map(|(p, _)| String::from_utf8(p).unwrap())
            .collect()
    }
}

/// MERGE-6: files with another name elsewhere stay where they are (file 15 F4). The Plan and the
/// end say how many and why; a merge in which everything goes says nothing of it.
#[test]
fn files_that_stay_for_a_name_elsewhere_are_said() {
    for (links, stay) in [(0, 0), (1, 1), (3, 3)] {
        let place = Place::new();
        place.put("Keep/x.txt", &noise(1, 1000));
        for i in 0..3u64 {
            place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
            if i < links {
                place.link(&format!("Other/f{i}.bin"), &format!("Photos/f{i}.bin"));
            }
        }
        let w = world(place);
        let (id, plan) = w.plan();
        let said = plan.lines.join("\n");
        let first = format!(
            "{} of Other stay",
            tidydrive::safe::count(stay, "file", "files")
        );
        assert_eq!(said.contains(&first), stay > 0, "{said}");
        assert_eq!(said.contains("not go to the Safe Bin"), stay > 0, "{said}");
        let (state, said) = w.run(id, &plan);
        assert_eq!(state, "done", "{said}");
        let there = (w.live().iter())
            .filter(|f| f.starts_with("Other/"))
            .count();
        assert_eq!(there as i64, stay, "{said}");
        let words = match stay {
            0 => "",
            1 => {
                " 1 thing stayed in Other, which is still there. The first reason: Other/f0.bin and Photos/f0.bin are two names of the same file, not two copies, so it stays."
            }
            _ => {
                " 3 things stayed in Other, which is still there. The first reason: Other/f0.bin and Photos/f0.bin are two names of the same file, not two copies, so it stays."
            }
        };
        assert_eq!(said.contains("stayed in Other"), stay > 0, "{said}");
        assert!(said.contains(words), "{said}");
        assert!(
            said.contains(&format!(
                "{} of Other went",
                tidydrive::safe::count(3 - stay, "file", "files")
            )),
            "{said}"
        );
    }
}

/// MERGE-8: what Samba keeps beside a file (`user.*`) is on the copy a merge makes too, and
/// access lists are not. One that cannot be taken along never stops the merge.
#[test]
fn the_copy_of_a_merge_keeps_what_programs_wrote_beside_the_file() {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    place.put("Other/f0.bin", &noise(2, 2000));
    place.put("Other/empty.txt", b"");
    let long = vec![7u8; 3000];
    for file in ["Other/f0.bin", "Other/empty.txt"] {
        let at = place.root().join(file);
        fix::set_xattr(&at, "user.DOSATTRIB", b"0x2");
        fix::set_xattr(&at, "user.DosStream.note:$DATA", &long);
        fix::set_xattr(&at, "user.empty", b"");
        fix::set_xattr(&at, "user.NTACL", b"access");
        fix::set_xattr(&at, "user.SAMBA_PAI", b"access");
    }
    let w = world(place);
    let (id, plan) = w.plan();
    let (state, said) = w.run(id, &plan);
    assert_eq!(state, "done", "{said}");
    for file in ["Keep/f0.bin", "Keep/empty.txt"] {
        let get = |name: &str| {
            let mut b = vec![0u8; 4096];
            rustix::fs::getxattr(w.place.root().join(file), name, &mut b[..])
                .map(|n| b[..n].to_vec())
                .ok()
        };
        assert_eq!(
            get("user.DOSATTRIB").as_deref(),
            Some(&b"0x2"[..]),
            "{file}"
        );
        assert_eq!(
            get("user.DosStream.note:$DATA"),
            Some(long.clone()),
            "{file}"
        );
        assert_eq!(get("user.empty"), Some(Vec::new()), "{file}");
        assert!(!said.contains("attribute"), "all went along: {said}");
        assert_eq!(get("user.NTACL"), None, "{file}");
        assert_eq!(get("user.SAMBA_PAI"), None, "{file}");
    }
}

/// MERGE-8: only the names that are known to hold access lists stay behind. A name that merely
/// has the letters "acl" in it goes along like any other.
#[test]
fn a_name_that_only_looks_like_an_access_list_goes_along() {
    let (go, stay) = (
        [
            "user.oracle",
            "user.DosStream.miracle:$DATA",
            "user.my_acl_notes",
        ],
        [
            "user.NTACL",
            "user.ntacl",
            "user.SAMBA_PAI",
            "user.nfs4_acl",
            "user.rsync.%aacl",
            "user.rsync.%dacl",
        ],
    );
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    place.put("Other/f0.bin", &noise(2, 2000));
    for name in go.iter().chain(&stay) {
        fix::set_xattr(&place.root().join("Other/f0.bin"), name, b"kept");
    }
    let w = world(place);
    let (id, plan) = w.plan();
    let (state, said) = w.run(id, &plan);
    assert_eq!(state, "done", "{said}");
    let copy = w.place.root().join("Keep/f0.bin");
    let there = |name: &str| rustix::fs::getxattr(&copy, name, &mut [0u8; 64][..]).is_ok();
    assert_eq!(go.map(there), [true; 3], "these go along");
    assert_eq!(stay.map(there), [false; 6], "these stay behind");
}

/// MERGE-8: an attribute that the copy has no room for never stops the merge, and is said: the
/// original, which still has it, goes for good later.
#[test]
fn an_attribute_that_could_not_go_along_is_said() {
    use rustix::fs::{XattrFlags, setxattr};
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    place.put("Other/f0.bin", &noise(2, 2000));
    // As much as the file system takes for this file.
    let src = place.root().join("Other/f0.bin");
    let mut n = 0;
    for size in [1000usize, 200, 40, 8] {
        let value = vec![7u8; size];
        while setxattr(&src, format!("user.s{n}"), &value, XattrFlags::empty()).is_ok() {
            n += 1;
            if n > 300 {
                eprintln!("NOT RUN: this file system has no limit for them");
                return;
            }
        }
    }
    // A default access list on Keep: the copy gets it, and has less room for the rest.
    let mut acl = vec![2u8, 0, 0, 0];
    let mut add = |tag: u16, rights: u16, id: u32| {
        acl.extend(tag.to_le_bytes());
        acl.extend(rights.to_le_bytes());
        acl.extend(id.to_le_bytes());
    };
    add(1, 7, u32::MAX);
    (1000..1040).for_each(|user| add(2, 7, user));
    add(4, 5, u32::MAX);
    add(0x10, 7, u32::MAX);
    add(0x20, 5, u32::MAX);
    fix::set_xattr(&place.root().join("Keep"), "system.posix_acl_default", &acl);
    let w = world(place);
    let (id, plan) = w.plan();
    let (state, said) = w.run(id, &plan);
    assert_eq!(state, "done", "{said}");
    let mut names = vec![0u8; 65536];
    let copy = w.place.root().join("Keep/f0.bin");
    let len = rustix::fs::listxattr(copy, &mut names[..]).unwrap();
    let got = (names[..len].split(|c| *c == 0))
        .filter(|name| name.starts_with(b"user.s"))
        .count();
    assert!(got > 0 && got < n, "{got} of {n}: no case here");
    assert!(
        said.contains("1 file was copied without some of the extra attributes")
            && said.contains("It is: Other/f0.bin."),
        "{said}"
    );
    let detail: String = (w.conn)
        .query_row("SELECT detail FROM history WHERE kind='merged'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["without_attributes"], json!(["Other/f0.bin"]));
}

/// The same when the program stops between that copy and the end of the merge, and when the merge
/// fails after its copies: it is said once, with the right number.
#[test]
fn an_attribute_left_behind_is_said_after_a_stop_and_by_a_merge_that_failed() {
    use running::*;
    for (stop, fails, state) in [
        ("copy_named:1", "copy_detail:1", "done"),
        ("copy_half_made:2", "copy_detail:1", "done"),
        ("", "copy_detail:1,copy_detail:2,merge_tidy:1", "failed"),
    ] {
        let place = Place::new();
        place.put("Keep/x.txt", &noise(1, 1000));
        for i in 0..3u64 {
            place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
            let at = place.root().join(format!("Other/f{i}.bin"));
            fix::set_xattr(&at, "user.DOSATTRIB", b"0x2");
        }
        let port = free_port();
        let (path, config) = config_file(&place, "data", port, "", &fix::safety_extra(""));
        let conn = place.scan(&config);
        let (engine, _) = fix::engine(&config);
        let root = tidydrive::scan::root_id(&conn, &config).unwrap();
        let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
        let (id, plan) = engine
            .plan_merge(&conn, &Who::Owner, dir("Keep"), dir("Other"), None, 30)
            .unwrap();
        engine
            .start_copy(&conn, &Who::Owner, id, &plan.button)
            .unwrap();
        // The program takes up what waits when it starts.
        let env = [
            ("TIDYDRIVE_FAILPOINT", stop.to_string()),
            ("TIDYDRIVE_FAILSTEP", fails.to_string()),
        ];
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut server = launch(&path, port, &env);
        let mut stopped = false;
        let (now, said) = loop {
            assert!(std::time::Instant::now() < end, "{stop}: it did not end");
            std::thread::sleep(std::time::Duration::from_millis(50));
            if server.child.try_wait().unwrap().is_some() {
                assert!(!stopped, "{stop}: it stopped twice");
                stopped = true;
                server = launch(&path, port, &[]);
            }
            let row: (String, String) = conn
                .query_row(
                    "SELECT state,message FROM copy_jobs WHERE id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            if matches!(row.0.as_str(), "done" | "failed") {
                break row;
            }
        };
        assert_eq!(stopped, !stop.is_empty(), "{stop}");
        assert_eq!(now, state, "{stop}: {said}");
        let words = if state == "failed" {
            "2 files were copied without some"
        } else {
            "1 file was copied without some"
        };
        assert_eq!(said.matches("copied without some").count(), 1, "{said}");
        assert!(said.contains(words), "{stop}: {said}");
        assert!(said.contains(": Other/f0.bin."), "{stop}: {said}");
    }
}
