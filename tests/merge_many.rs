//! Several folders merged into one by one press (group 3 T6, route plan T6, planning BL.3), on
//! made-up files only (file 13): a set adds no shortcut; its numbers count a file two folders
//! hold once; the press claims the set and queues its merges in one transaction; each merge is
//! planned again at its turn (`plan_again`, after `who_now`), asked `job_allowed`, and waits
//! for a scan after its own copies (`scanned_after`); the new name comes with the last merge;
//! Undo of an earlier merge after a later one; Stop the rest; refusals as a whole.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::Value;
use tidydrive::config::Config;
use tidydrive::gate::Gate;
use tidydrive::safe::{Engine, Refusal, Who, copy};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    engine: Engine,
    gate: Gate,
    root_id: i64,
}

/// K stays; A, B and C go into it. A and B both hold x.jpg (the same content, which K lacks);
/// A holds a copy of K's k1.jpg; B has its own k1.jpg (other content, so it arrives beside K's);
/// C holds c1.jpg.
fn world() -> World {
    world_in("")
}

/// The same folders, inside `at` (a family member's own folder).
fn world_in(at: &str) -> World {
    let place = Place::new();
    for (p, seed, len) in [
        ("K/k1.jpg", 1, 1500),
        ("K/k2.jpg", 2, 1600),
        ("A/a1.jpg", 10, 2500),
        ("A/x.jpg", 99, 2700),
        ("A/in K.jpg", 1, 1500),
        ("B/b1.jpg", 20, 2600),
        ("B/x.jpg", 99, 2700),
        ("B/k1.jpg", 21, 1800),
        ("C/c1.jpg", 30, 2900),
    ] {
        place.put(&format!("{at}{p}"), &noise(seed, len));
    }
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, clock) = engine(&config);
    clock.set(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
    );
    let gate = place.gate(&config);
    World {
        place,
        config,
        conn,
        engine,
        gate,
        root_id,
    }
}

impl World {
    fn dir(&self, path: &str) -> i64 {
        tidydrive::db::dir_at(&self.conn, self.root_id, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    fn set(
        &self,
        who: &Who,
        keep: &str,
        others: &[&str],
        name: Option<&str>,
    ) -> (i64, copy::CopyPlan) {
        let others: Vec<i64> = others.iter().map(|o| self.dir(o)).collect();
        self.engine
            .plan_merge_many(&self.conn, who, self.dir(keep), &others, name, 30)
            .unwrap_or_else(|e| panic!("{e:#}"))
    }
    fn press(&self, who: &Who, set: &(i64, copy::CopyPlan)) -> Vec<i64> {
        self.engine
            .start_merge_many(&self.conn, who, set.0, &set.1.button)
            .unwrap_or_else(|e| panic!("{e:#}"))
    }
    fn state(&self, id: i64) -> String {
        self.conn
            .query_row("SELECT state FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn message(&self, id: i64) -> String {
        self.conn
            .query_row("SELECT message FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn result(&self, id: i64) -> Value {
        let r: String = self
            .conn
            .query_row("SELECT result FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str(&r).unwrap()
    }
    fn turn(&self) {
        self.engine
            .run_copy_queue(&self.conn, &self.gate)
            .unwrap_or_else(|e| panic!("{e:#}"));
    }
    /// Turns until no merge is left in the queue.
    fn run_all(&self) {
        for _ in 0..20 {
            let live: i64 = self
                .conn
                .query_row(
                    &format!(
                        "SELECT count(*) FROM copy_jobs WHERE state IN {}",
                        copy::LIVE
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if live == 0 {
                return;
            }
            self.turn();
        }
        panic!("the queue did not empty");
    }
    fn journal(&self, id: i64) -> Vec<Value> {
        tidydrive::safe::journal::Journal::copies(&self.config.data_dir).lines(id)
    }
    fn card(&self, id: i64) -> Value {
        copy::job(&self.conn, &Who::Owner, id).unwrap().unwrap()
    }
    /// Every content of the made-up files, by its seed and size: where it is outside the Safe
    /// Bin. None of them may have the Safe Bin as its only place.
    fn places_of(&self, seed: u64, len: usize) -> Vec<String> {
        let want = noise(seed, len);
        let root = self.place.root();
        let mut out = Vec::new();
        let mut todo = vec![root.clone()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with(".tidydrive") {
                    continue;
                }
                if p.is_dir() {
                    todo.push(p);
                } else if std::fs::read(&p).ok().as_deref() == Some(&want[..]) {
                    out.push(
                        p.strip_prefix(&root)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        out.sort();
        out
    }
}

const CONTENTS: [(u64, usize); 8] = [
    (1, 1500),
    (2, 1600),
    (10, 2500),
    (99, 2700),
    (20, 2600),
    (21, 1800),
    (30, 2900),
    (1, 1500),
];

/// BL.3 a and route plan 1: three folders into one; three merges in order, each planned again
/// at its turn, waiting for a scan after its own copies, with its own History line, batch and
/// Undo; the last one gives the new name; a file two of them hold is copied once.
#[test]
fn three_folders_into_one_each_merge_planned_again_and_the_name_with_the_last() {
    let w = world();
    let set = w.set(&Who::Owner, "K", &["A", "B", "C"], Some("Album"));
    // BL.3 b: x.jpg is in A and in B: copied once.
    let c = copy::set_count(&set.1.pairs);
    assert_eq!((c.files, c.source_files, c.already), (5, 7, 1), "{c:?}");
    assert_eq!(set.1.button, "Merge 3 folders into Album");
    assert!(
        set.1
            .lines
            .iter()
            .any(|l| l.contains("A file that two of them hold is copied once"))
    );
    let ids = w.press(&Who::Owner, &set);
    assert_eq!(ids.len(), 3);
    assert_eq!(w.state(set.0), "done", "the set row is a record only");
    assert_eq!(
        ids.iter().map(|i| w.state(*i)).collect::<Vec<_>>(),
        ["waiting", "queued", "queued"]
    );
    for (k, id) in ids.iter().enumerate() {
        let r = w.result(*id);
        assert_eq!(
            (r["set"].as_i64(), r["nth"].as_i64()),
            (Some(set.0), Some(k as i64 + 1))
        );
    }
    w.run_all();
    for id in &ids {
        assert_eq!(w.state(*id), "done", "{}", w.message(*id));
    }
    // plan_again ran for the merges that waited their turn; who_now and job_allowed with it.
    for id in &ids[1..] {
        assert!(
            w.journal(*id)
                .iter()
                .any(|l| l.get("planned again").is_some()),
            "merge {id} was not planned again"
        );
    }
    // scanned_after: each merge's Safe Bin step came after a scan that began after its copies.
    for id in &ids {
        let r = w.result(*id);
        let at = r["copiedAt"].as_i64().unwrap_or_else(|| panic!("{r}"));
        let later: i64 = w
            .conn
            .query_row(
                "SELECT count(*) FROM runs WHERE id>?1 AND state='done'",
                [at],
                |r| r.get(0),
            )
            .unwrap();
        assert!(later > 0, "no scan after the copies of {id}");
        assert!(r["batch"].is_string(), "{r}");
    }
    // The name came with the last merge only.
    assert!(w.result(ids[2])["renamed"].is_string());
    assert!(w.result(ids[0]).get("renamed").is_none());
    assert!(w.place.root().join("Album").is_dir());
    assert!(!w.place.root().join("K").exists());
    // Each merge has its own History line.
    let merged: Vec<i64> = w
        .conn
        .prepare(
            "SELECT json_extract(detail,'$.job') FROM history WHERE kind='merged' ORDER BY seq",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(merged, ids);
    // Every content is outside the Safe Bin: x.jpg once in Album, B's k1 beside K's.
    for (seed, len) in CONTENTS {
        assert!(
            !w.places_of(seed, len).is_empty(),
            "content {seed} only in the Safe Bin"
        );
    }
    assert_eq!(w.places_of(99, 2700), ["Album/x.jpg"]);
    assert!(w.place.root().join("Album/k1 (from B).jpg").exists());
    // The card of the set.
    let card = w.card(set.0)["set"].clone();
    assert_eq!(
        card["words"], "Merged 3 folders into Album: 3 done.",
        "{card}"
    );
    assert_eq!(card["nameWords"], "K is now called Album.", "{card}");
}

/// BL.3 a: a merge of a set is planned again as any merge: its folder changed since the Plan,
/// it is skipped at its turn and the others still run. BL.3 e: when the last one is skipped,
/// the card says the folder kept its name.
#[test]
fn a_changed_folder_skips_its_merge_and_the_folder_keeps_its_name() {
    let w = world();
    let set = w.set(&Who::Owner, "K", &["A", "B", "C"], Some("Album"));
    let ids = w.press(&Who::Owner, &set);
    std::fs::write(w.place.root().join("C/c1.jpg"), noise(31, 3000)).unwrap();
    w.run_all();
    assert_eq!(w.state(ids[0]), "done");
    assert_eq!(w.state(ids[1]), "done");
    assert_eq!(w.state(ids[2]), "skipped");
    // C's folders are scanned again before merge 3's turn (group 3 panel, code MUST 1), so the
    // index holds the change when it is planned again.
    assert!(
        w.message(ids[2])
            .contains("Files in C changed since the Plan."),
        "{}",
        w.message(ids[2])
    );
    assert_eq!(
        std::fs::read(w.place.root().join("C/c1.jpg")).unwrap(),
        noise(31, 3000),
        "nothing of C was moved"
    );
    assert!(
        w.place.root().join("K").is_dir(),
        "the name came with the last merge only"
    );
    assert!(!w.place.root().join("Album").exists());
    let card = w.card(set.0)["set"].clone();
    assert_eq!(
        card["nameWords"],
        "K kept its name: the last merge, which gives the new name, was skipped. It was not renamed to Album.",
        "{card}"
    );
    assert!(
        card["words"]
            .as_str()
            .unwrap()
            .contains("2 done, 1 skipped"),
        "{card}"
    );
}

/// BL.3 a: who_now and job_allowed: a family member whose folders change after the press is
/// asked again; a merge they may no longer do is skipped (at its turn) or refused (when the
/// worker takes it up), and nothing of it is done.
#[test]
fn a_family_member_whose_folders_change_is_asked_again_for_each_merge() {
    let w = world_in("Fam/");
    w.conn
        .execute(
            "INSERT INTO people(name,password,folders,created,role) VALUES('Asha','x','[\"Fam\"]',0,'family')",
            [],
        )
        .unwrap();
    let id = w.conn.last_insert_rowid();
    let asha = Who::Family {
        id,
        name: "Asha".into(),
        folders: vec![b"Fam".to_vec()],
    };
    let set = w.set(&asha, "Fam/K", &["Fam/A", "Fam/B"], None);
    let ids = w.press(&asha, &set);
    // Before the worker takes the first one up, Asha's folder is Spare only.
    w.conn
        .execute("UPDATE people SET folders='[\"Spare\"]' WHERE id=?1", [id])
        .unwrap();
    w.run_all();
    // The first is refused when the worker takes it up (who_now, job_allowed), the second at
    // its turn (plan_again): nothing of either is done.
    for id in &ids {
        assert!(
            matches!(w.state(*id).as_str(), "skipped" | "failed" | "stopped"),
            "{} {}",
            w.state(*id),
            w.message(*id)
        );
    }
    assert!(w.place.root().join("Fam/A/a1.jpg").exists());
    assert!(!w.place.root().join("Fam/K/a1.jpg").exists());
}

/// BL.3 c and route plan 8: the press claims the set and queues all its merges in one step; a
/// second press of the same Plan is refused and queues nothing.
#[test]
fn a_second_press_of_a_set_queues_nothing() {
    let w = world();
    let set = w.set(&Who::Owner, "K", &["A", "B"], None);
    let ids = w.press(&Who::Owner, &set);
    let again = w
        .engine
        .start_merge_many(&w.conn, &Who::Owner, set.0, &set.1.button)
        .unwrap_err();
    assert!(again.downcast_ref::<Refusal>().is_some(), "{again:#}");
    let merges: i64 = w
        .conn
        .query_row(
            "SELECT count(*) FROM copy_jobs WHERE kind='merge'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(merges, ids.len() as i64);
}

/// Route plan 5: the set is refused as a whole, in the words of the merge that is refused, and
/// when one folder is inside another; nothing is kept.
#[test]
fn a_set_is_refused_as_a_whole() {
    let w = world();
    let before: i64 = w
        .conn
        .query_row("SELECT count(*) FROM copy_jobs", [], |r| r.get(0))
        .unwrap();
    w.conn
        .execute(
            "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('t','file',?1,'owner',0)",
            [b"B/b1.jpg".to_vec()],
        )
        .unwrap();
    let others = [w.dir("A"), w.dir("B")];
    let e = w
        .engine
        .plan_merge_many(&w.conn, &Who::Owner, w.dir("K"), &others, None, 30)
        .unwrap_err();
    let text = format!("{e:#}");
    assert!(
        text.starts_with("B: ") && text.contains("protected"),
        "{text}"
    );
    w.place.put("A/Sub/s.jpg", &noise(40, 1000));
    let conn = w.place.scan(&w.config);
    let sub = tidydrive::db::dir_at(&conn, w.root_id, b"A/Sub")
        .unwrap()
        .unwrap();
    let e = w
        .engine
        .plan_merge_many(&conn, &Who::Owner, w.dir("K"), &[w.dir("A"), sub], None, 30)
        .unwrap_err();
    assert_eq!(
        format!("{e:#}"),
        "One folder is inside another, so they cannot be merged."
    );
    let e = w
        .engine
        .plan_merge_many(&conn, &Who::Owner, w.dir("K"), &[w.dir("K")], None, 30)
        .unwrap_err();
    assert!(format!("{e:#}").contains("not the folder that stays"));
    let after: i64 = conn
        .query_row("SELECT count(*) FROM copy_jobs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after, before, "nothing kept of a refused set");
}

/// Route plan 4: Stop the rest takes every waiting merge of the set out of the queue; the one
/// going on goes on. BL.3 e: the folder keeps its name, and the card says so.
#[test]
fn stop_the_rest_and_the_folder_keeps_its_name() {
    let w = world();
    let set = w.set(&Who::Owner, "K", &["A", "B", "C"], Some("Album"));
    let ids = w.press(&Who::Owner, &set);
    w.turn();
    assert_eq!(w.state(ids[0]), "done", "{}", w.message(ids[0]));
    let text = w.engine.stop_queued(&w.conn, &Who::Owner, set.0).unwrap();
    assert!(text.contains("stopped 2 merges of the set"), "{text}");
    w.run_all();
    assert_eq!(w.state(ids[1]), "stopped");
    assert_eq!(w.state(ids[2]), "stopped");
    assert!(w.place.root().join("K").is_dir());
    let card = w.card(set.0)["set"].clone();
    assert!(
        card["nameWords"]
            .as_str()
            .unwrap()
            .starts_with("K kept its name"),
        "{card}"
    );
}

/// BL.3 f: Undo of an earlier merge after a later one. Undo merge puts the folder back from the
/// Safe Bin and leaves its copies in the folder that stays (they are copies); no content is
/// left with the Safe Bin as its only place, and the words name the folder by its name now.
#[test]
fn undo_of_an_earlier_merge_after_a_later_one_leaves_every_file_in_a_place() {
    let w = world();
    let set = w.set(&Who::Owner, "K", &["A", "B", "C"], Some("Album"));
    let ids = w.press(&Who::Owner, &set);
    w.run_all();
    // Undo the first merge (A) after the later ones ran.
    let text = w.engine.undo_merge(&w.conn, &Who::Owner, ids[0]).unwrap();
    assert!(text.contains("(now called Album)"), "{text}");
    assert!(text.contains("stay there; they are copies"), "{text}");
    assert!(w.place.root().join("A/a1.jpg").exists());
    assert!(
        w.place.root().join("Album/a1.jpg").exists(),
        "the copy stays"
    );
    for (seed, len) in CONTENTS {
        assert!(
            !w.places_of(seed, len).is_empty(),
            "content {seed} only in the Safe Bin"
        );
    }
    // x.jpg: B's went to the Safe Bin with B (A's copy was in Album then); it is in A and
    // Album now.
    let x = w.places_of(99, 2700);
    assert!(
        x.contains(&"A/x.jpg".to_string()) && x.contains(&"Album/x.jpg".to_string()),
        "{x:?}"
    );
    // Then the second merge, then the last (which renames back).
    w.engine.undo_merge(&w.conn, &Who::Owner, ids[1]).unwrap();
    assert!(w.place.root().join("B/x.jpg").exists());
    w.engine.undo_merge(&w.conn, &Who::Owner, ids[2]).unwrap();
    assert!(w.place.root().join("K").is_dir());
    assert!(w.place.root().join("C/c1.jpg").exists());
    for (seed, len) in CONTENTS {
        assert!(
            !w.places_of(seed, len).is_empty(),
            "content {seed} only in the Safe Bin"
        );
    }
}

/// BL.3 d: the worker never runs a "merge_many" row: it is never in the queue, and a turn
/// given its id does nothing.
#[test]
fn the_worker_never_runs_the_set_row() {
    let w = world();
    let set = w.set(&Who::Owner, "K", &["A"], None);
    let order = copy::unfinished(&w.conn).unwrap();
    assert!(!order.contains(&set.0), "a planned set is not in the queue");
    w.press(&Who::Owner, &set);
    let order = copy::unfinished(&w.conn).unwrap();
    assert!(!order.contains(&set.0), "a pressed set is not in the queue");
    w.run_all();
    assert_eq!(w.state(set.0), "done");
    // The job list reads the set row and its merges.
    let jobs = copy::jobs(&w.conn, &Who::Owner, 20).unwrap();
    assert!(
        jobs.iter()
            .any(|j| j["kind"] == "merge_many" && j["set"]["words"].is_string())
    );
}

/// BL.3 b: the typed MOVE rule of one merge asks the set's numbers, the same the Plan shows:
/// all the files that go to the Safe Bin, though each merge alone would not ask it.
#[test]
fn the_typed_rule_asks_the_sets_numbers() {
    let place = Place::new();
    place.put("K/k.txt", &noise(1, 100));
    for d in ["A", "B"] {
        let dir = place.root().join(d);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5_200 {
            std::fs::write(dir.join(format!("{i:05}.txt")), b"").unwrap();
        }
    }
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _clock) = engine(&config);
    // Three earlier merges of Sam's: the "first moves" rule does not ask.
    for _ in 0..3 {
        conn.execute(
            "INSERT INTO history(at,who,kind,batch,text,detail,prev,hash) VALUES(0,'Sam','merged','','x','{}','','')",
            [],
        )
        .unwrap();
    }
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root_id, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let (_, one) = engine
        .plan_merge(&conn, &Who::Owner, dir("K"), dir("A"), None, 30)
        .unwrap();
    assert!(
        !one.typed,
        "one merge of 5,200 files alone: {}",
        one.typed_why
    );
    let (_, set) = engine
        .plan_merge_many(
            &conn,
            &Who::Owner,
            dir("K"),
            &[dir("A"), dir("B")],
            None,
            30,
        )
        .unwrap();
    assert_eq!(set.source_files, 10_400);
    assert!(set.typed, "the set: 10,400 files to the Safe Bin");
    assert!(set.typed_why.contains("10,000"), "{}", set.typed_why);
    assert!(
        set.lines.iter().any(|l| l.contains("10,400 files in all")),
        "{:?}",
        set.lines
    );
}

/// Group 3 panel, code MUST 1 (T6 with T3b): a later merge of a set whose folder gained a file,
/// or whose file already in K changed (same size), after the Plan is skipped at its turn, with
/// nothing done: no copy of it lands in K. Merge 1 scans only its own two folders, so the index
/// of B must be read again at merge 2's turn before it is planned again.
#[test]
fn a_later_merge_whose_folder_changed_after_the_plan_is_skipped_and_copies_nothing() {
    // A file added to B (merge 2: B).
    {
        let w = world();
        let set = w.set(&Who::Owner, "K", &["A", "B"], None);
        let ids = w.press(&Who::Owner, &set);
        w.place.put("B/new.jpg", &noise(77, 2200));
        w.run_all();
        assert_eq!(w.state(ids[0]), "done", "{}", w.message(ids[0]));
        assert_eq!(w.state(ids[1]), "skipped", "{}", w.message(ids[1]));
        let words = w.message(ids[1]);
        assert!(
            words.contains("B") && words.contains("Nothing was done"),
            "{words}"
        );
        // No file of B landed in K: b1.jpg's content and B's own k1.jpg are only in B.
        assert_eq!(w.places_of(20, 2600), ["B/b1.jpg"]);
        assert_eq!(w.places_of(21, 1800), ["B/k1.jpg"]);
    }
    // A file of the later merge's folder whose content is in K at the Plan ("already there",
    // not copied), changed to other content of the same size (merge 2: A, whose "in K.jpg"
    // is K's k1.jpg).
    {
        let w = world();
        let set = w.set(&Who::Owner, "K", &["C", "A"], None);
        let ids = w.press(&Who::Owner, &set);
        std::fs::write(w.place.root().join("A/in K.jpg"), noise(79, 1500)).unwrap();
        w.run_all();
        assert_eq!(w.state(ids[0]), "done", "{}", w.message(ids[0]));
        assert_eq!(w.state(ids[1]), "skipped", "{}", w.message(ids[1]));
        let words = w.message(ids[1]);
        assert!(
            words.contains("A") && words.contains("Nothing was done"),
            "{words}"
        );
        // No file of A landed in K: a1.jpg's and x.jpg's contents and the changed file are
        // only where they were (B, not in this set, holds x.jpg too).
        assert_eq!(w.places_of(10, 2500), ["A/a1.jpg"]);
        assert_eq!(w.places_of(99, 2700), ["A/x.jpg", "B/x.jpg"]);
        assert_eq!(w.places_of(79, 1500), ["A/in K.jpg"]);
    }
}

#[test]
fn a_set_or_a_merge_of_one_is_worded_for_one() {
    let w = world();
    let (_, set) = w.set(&Who::Owner, "K", &["C"], None);
    let lines = set.lines.join("\n");
    assert!(
        lines.contains("K stays. 1 folder goes into it: C."),
        "{lines}"
    );
    assert!(
        lines.contains("1 file it holds that K lacks (2.90 KB) is copied into it, in the same folder as where it was."),
        "{lines}"
    );
    assert!(
        lines.contains("Then the folder goes to the Safe Bin"),
        "{lines}"
    );
    let (_, one) = w
        .engine
        .plan_merge(&w.conn, &Who::Owner, w.dir("K"), w.dir("C"), None, 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    let lines = one.lines.join("\n");
    assert!(
        lines.contains(
            "K stays. 1 file it lacks (2.90 KB) is copied into it, in the same folder as in C."
        ),
        "{lines}"
    );
}
