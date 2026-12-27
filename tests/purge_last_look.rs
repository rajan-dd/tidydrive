//! BIN-4: a file of the kept folder that goes while the rest of that folder is read stops the
//! removal for good, on its due day, at "Delete now" and when a cut removal is finished at the
//! start. Nothing is held for it: the kept folder is only read again.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Who, disk, manifest};

struct Bench {
    place: Place,
    engine: Engine,
    clock: std::sync::Arc<FakeClock>,
    batch: String,
}

/// "Old" is in the Safe Bin for 30 days, "Keep" is its kept copy: a small file, then a big one.
/// The big one takes long enough to read that somebody can act meanwhile.
fn binned() -> Bench {
    let place = Place::new();
    for top in ["Keep", "Old"] {
        place.put(&format!("{top}/a.jpg"), &noise(1, 3000));
        place.put(&format!("{top}/n.jpg"), &vec![7u8; 200_000_000]);
    }
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let item = tidydrive::db::dir_at(&conn, root, b"Old").unwrap().unwrap();
    let group = conn
        .query_row(
            "SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id
              WHERE m.item_id=?1 AND g.kind='folder'",
            [item],
            |r| r.get(0),
        )
        .unwrap();
    let ask = Ask::Members {
        members: vec![(group, item)],
    };
    let plan = engine.plan(&conn, &Who::Owner, &ask, 30).unwrap();
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{out:?}");
    Bench {
        place,
        engine,
        clock,
        batch: out.batch.unwrap(),
    }
}

impl Bench {
    /// Does `act` while a person takes Keep/a.jpg away: the `nth` time that Keep is read, when
    /// its small file was read already and the big one is being read.
    fn while_read<T>(&self, nth: usize, act: impl FnOnce() -> T) -> T {
        let done = AtomicBool::new(false);
        let gone = self.place.root().join("Keep/a.jpg");
        let reads = || {
            let open = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
            let big = self.place.root().join("Keep/n.jpg");
            open.into_iter()
                .any(|e| std::fs::read_link(e.path()).is_ok_and(|p| p == big))
        };
        let (out, went) = std::thread::scope(|s| {
            let person = s.spawn(|| {
                let (mut seen, mut was) = (0, false);
                while !done.load(Ordering::SeqCst) {
                    let now = reads();
                    seen += usize::from(now && !was);
                    was = now;
                    if seen == nth {
                        std::fs::remove_file(&gone).unwrap();
                        return true;
                    }
                }
                false
            });
            let out = act();
            done.store(true, Ordering::SeqCst);
            (out, person.join().unwrap())
        });
        assert!(went, "NOT RUN: the read was not seen");
        out
    }

    fn assert_a_copy_is_left(&self) {
        let want = blake3::hash(&noise(1, 3000)).to_hex().to_string();
        let bin = bin_picture(&self.place);
        assert!(
            bin.values().any(|e| e.content.as_deref() == Some(&want)),
            "no copy of a.jpg is left anywhere"
        );
    }

    fn put_back(&self) {
        self.place.put("Keep/a.jpg", &noise(1, 3000));
    }
}

#[test]
fn what_is_due_waits_when_a_kept_file_went_while_it_was_read() {
    let b = binned();
    b.clock.advance_days(29);
    b.engine.purge_due().unwrap();
    b.clock.advance_days(2);
    let round = b.while_read(1, || b.engine.purge_due().unwrap());
    b.assert_a_copy_is_left();
    assert_eq!((round.purged, round.held, round.later), (0, 0, 1));
    // The file is there again: the next round reads all of it again, and the item goes.
    b.put_back();
    let round = b.engine.purge_due().unwrap();
    assert_eq!((round.purged, round.held, round.later), (1, 0, 0));
}

#[test]
fn delete_now_says_to_try_again_when_a_kept_file_went_while_it_was_read() {
    let b = binned();
    // Read once for the words, once for the removal.
    let said = b.while_read(2, || {
        b.engine
            .delete_now(&Who::Owner, &b.batch, 0, "delete for good")
    });
    b.assert_a_copy_is_left();
    assert_eq!(
        said.unwrap_err().to_string(),
        "Old stays in the Safe Bin: its kept copy, Keep, changed while it was read. Try again later."
    );
}

#[test]
fn a_cut_removal_is_not_finished_when_a_kept_file_went_while_it_was_read() {
    let b = binned();
    // The program stopped just after it wrote that the removal begins.
    let line = manifest::encode(&manifest::Line::Purging { n: 0, at: T0 });
    let bin = b.place.root().join(".tidydrive-safebin").join(&b.batch);
    let dir = disk::Folder::open_path(&bin).unwrap();
    disk::append_line(&dir, manifest::NAME, &line).unwrap();
    let said = b.while_read(1, || b.engine.recover().unwrap());
    b.assert_a_copy_is_left();
    assert!(
        said.iter().any(|l| l.contains("changed while it was read")),
        "{said:?}"
    );
}

/// The same when the kept copy was read at the place of the folder it was in, and the renames
/// alone lead to another one: the last look is at the copy that was read.
#[test]
fn the_last_look_is_at_the_place_where_the_kept_copy_was_read() {
    let b = binned();
    let renames = b.place.root().join(".tidydrive-safebin/renames.jsonl");
    let line = |from: &str, to: &str| {
        let line = manifest::Rename {
            at: T0,
            from: hex::encode(from),
            to: hex::encode(to),
            pos: 0,
        };
        serde_json::to_string(&line).unwrap() + "\n"
    };
    // Work took the name Keep and gave it back (an Undo merge); nothing of Keep is in Work.
    std::fs::write(&renames, line("Work", "Keep") + &line("Keep", "Work")).unwrap();
    b.place.put("Work/b.txt", b"b");
    b.clock.advance_days(29);
    b.engine.purge_due().unwrap();
    b.clock.advance_days(2);
    let round = b.while_read(1, || b.engine.purge_due().unwrap());
    b.assert_a_copy_is_left();
    assert_eq!((round.purged, round.held, round.later), (0, 0, 1));
    b.put_back();
    let round = b.engine.purge_due().unwrap();
    assert_eq!((round.purged, round.held, round.later), (1, 0, 0));
}

/// Of a folder whose removal was cut, what is left is compared with the kept copy after that was
/// read whole: a kept file that goes meanwhile stops the end of the removal too.
#[test]
fn a_part_that_is_left_stays_when_a_kept_file_went_while_the_two_were_compared() {
    let b = binned();
    let line = manifest::encode(&manifest::Line::Purging { n: 0, at: T0 });
    let bin = b.place.root().join(".tidydrive-safebin").join(&b.batch);
    let dir = disk::Folder::open_path(&bin).unwrap();
    disk::append_line(&dir, manifest::NAME, &line).unwrap();
    std::fs::remove_file(bin.join("items/0/a.jpg")).unwrap();
    // Read once whole, and once beside what is left.
    let said = b.while_read(2, || b.engine.recover().unwrap());
    assert!(bin.join("items/0/n.jpg").exists(), "{said:?}");
    assert!(
        said.iter().any(|l| l.contains("changed while it was read")),
        "{said:?}"
    );
    // The file is there again: the next start finishes it.
    b.put_back();
    b.engine.recover().unwrap();
    assert!(!bin.join("items/0").exists());
}
