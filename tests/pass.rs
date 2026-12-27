//! Backlog 18, part B: after TidyDrive's own actions one pass over the changed folders, in place
//! of a whole scan (`scan::owed`, `scan::pass`). Made-up files only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::hex_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::db;
use tidydrive::places::Ctx;
use tidydrive::safe::back::Target;
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Who, reindex};
use tidydrive::scan::pass::Ended;
use tidydrive::scan::{owed, pass};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    engine: Engine,
    clock: Arc<FakeClock>,
}

fn world(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    put(&place);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(db::now());
    World {
        place,
        config,
        conn,
        engine,
        clock,
    }
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

impl World {
    /// True when the action was made; a refusal is no failure of a random test.
    fn act(&self, req: Value) -> bool {
        let seen: Seen = tidydrive::access::seen(&self.conn, Caller(0), Access::Owner)
            .ok()
            .unwrap();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: tidydrive::scan::root_id(&self.conn, &self.config).unwrap(),
            seen: &seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        let Ok((id, plan)) = self.engine.plan_files(&self.conn, &cx, &req) else {
            return false;
        };
        if !plan.problem.is_empty() {
            return false;
        }
        match self
            .engine
            .run_files(&self.conn, &cx, id, &plan.button, None)
        {
            Ok(Ran::Job(job)) => self
                .engine
                .run_files_job(&self.conn, &self.place.gate(&self.config), job)
                .is_ok(),
            Ok(Ran::Done { .. }) => true,
            Err(_) => false,
        }
    }
    fn rename(&self, path: &str, name: &str) -> bool {
        self.act(
            json!({"action": "rename", "things": [rel(path)], "name": hex_of(name.as_bytes())}),
        )
    }
    fn moved(&self, path: &str, to: &str) -> bool {
        self.act(json!({"action": "move", "things": [rel(path)], "to": rel(to)}))
    }
    fn copied(&self, path: &str, to: &str) -> bool {
        self.act(json!({"action": "copy", "things": [rel(path)], "to": rel(to)}))
    }
    fn folder(&self, to: &str, name: &str) -> bool {
        self.act(json!({"action": "new_folder", "to": rel(to), "name": hex_of(name.as_bytes())}))
    }
    fn delete(&self, path: &str) -> Option<String> {
        let ask: Ask =
            serde_json::from_value(json!({"kind": "things", "things": [rel(path)]})).unwrap();
        let plan = self.engine.plan(&self.conn, &Who::Owner, &ask, 30).ok()?;
        let out = self
            .engine
            .run(&self.conn, &Who::Owner, &plan.id, &plan.body.button)
            .ok()?;
        out.batch
    }
    fn pass(&self) -> Ended {
        self.pass_when(Arc::new(|| false))
    }
    fn pass_when(&self, busy: pass::Ask) -> Ended {
        let upto = owed::newest(&self.conn).unwrap();
        let gate = self.place.gate(&self.config);
        pass::run(&self.conn, &self.config, &gate, upto, busy).unwrap()
    }
    fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    /// What a pass left is what a whole scan leaves, which reads no byte for it. But for the Main
    /// folder suggestions: they wait for the nightly scan (the plan of deploy 2, ruling CX), see
    /// `main_folder_suggestions_come_with_the_whole_scan`.
    fn as_after_a_whole_scan(&self, what: &str) {
        let look = |conn: &Connection| {
            let mut out = all(conn);
            for sql in [
                "SELECT 'held '||hex(d.name)||h.label FROM held_names h JOIN dirs d ON d.id=h.dir_id ORDER BY 1",
                "SELECT 'plan '||hex(d.name)||d.depth||' '||p.state FROM plan_dirs p JOIN dirs d ON d.id=p.dir_id ORDER BY 1",
                "SELECT 'group '||kind||hex(key_hash)||members||' '||reclaimable||' '||waiting||' '||nested||hidden||guard||rule||confidence FROM groups ORDER BY 1",
                "SELECT 'mark '||hex(g.key_hash)||coalesce(m.leave_label,'-')||coalesce(m.mark_label,'-')||m.role||count(*) FROM group_members m JOIN groups g ON g.id=m.group_id GROUP BY g.key_hash,m.leave_label,m.mark_label,m.role ORDER BY 1",
            ] {
                let mut stmt = conn.prepare(sql).unwrap();
                for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
                    out.push_str(&row.unwrap());
                    out.push('\n');
                }
            }
            out
        };
        assert_eq!(
            groups(&self.conn, "file", "1"),
            expected_files(&self.place.root()),
            "{what}: the findings"
        );
        let after_pass = look(&self.conn);
        let gate = self.place.gate(&self.config);
        let conn = self.place.scan_with(&self.config, &gate);
        let after_scan = look(&conn);
        if after_pass != after_scan {
            let (a, b): (Vec<&str>, Vec<&str>) =
                (after_pass.lines().collect(), after_scan.lines().collect());
            let only = |x: &[&str], y: &[&str]| {
                x.iter()
                    .filter(|l| !y.contains(l))
                    .take(12)
                    .map(|l| l.chars().take(300).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            panic!(
                "{what}\nonly after the pass:\n{}\nonly after the whole scan:\n{}",
                only(&a, &b),
                only(&b, &a)
            );
        }
        assert_eq!(
            gate.bytes_read.load(Ordering::Relaxed),
            0,
            "{what}: the whole scan had to read a file the pass left unread"
        );
    }
}

/// Random own actions, one pass, and the index is what a whole scan leaves: rows, findings,
/// roles, totals, held names and settled folders.
#[test]
fn after_own_actions_a_pass_leaves_what_a_whole_scan_leaves() {
    // More when asked: TIDYDRIVE_TEST_SEEDS=400.
    let seeds: u64 = std::env::var("TIDYDRIVE_TEST_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(12);
    for seed in 0..seeds {
        let dice = noise(4000 + seed, 20_000);
        let mut at = 0;
        let mut roll = |n: usize| {
            at += 1;
            dice[at] as usize % n
        };
        let w = world(|p| {
            let mut made: Vec<String> = Vec::new();
            for i in 0..90 {
                let path = format!("d{}/e{}/f{}", roll(4), roll(3), i % 9);
                if p.root().join(&path).exists() {
                    continue;
                }
                if roll(8) == 0 && !made.is_empty() {
                    p.link(&made[roll(made.len())].clone(), &path);
                } else {
                    let len = [0, 10, 70_000, 300_000][roll(4)];
                    p.put(&path, &noise(roll(3) as u64, len));
                }
                made.push(path);
            }
        });
        let mut batches: Vec<String> = Vec::new();
        for round in 0..2 {
            let mut did = Vec::new();
            for n in 0..10 {
                let (seen, _) = read_all(&w.place.root());
                let files: Vec<String> = seen
                    .keys()
                    .map(|k| String::from_utf8_lossy(k).into_owned())
                    .filter(|k| k.starts_with('d') || k.starts_with('n'))
                    .collect();
                if files.is_empty() {
                    break;
                }
                let file = files[roll(files.len())].clone();
                let folder = file.rsplit_once('/').map_or("", |f| f.0).to_string();
                let other = files[roll(files.len())].clone();
                let to = other.rsplit_once('/').map_or("", |f| f.0).to_string();
                let thing = if roll(3) == 0 && folder.contains('/') {
                    folder.clone()
                } else {
                    file.clone()
                };
                let (what, ok) = match roll(8) {
                    0 | 1 => ("rename", w.rename(&thing, &format!("n{round}{n}"))),
                    2 | 3 => ("move", w.moved(&thing, &to)),
                    4 => ("copy", w.copied(&thing, &to)),
                    5 => ("folder", w.folder(&to, &format!("n{round}{n}"))),
                    6 => match batches.pop() {
                        Some(b) => (
                            "put back",
                            w.engine.put_back(&Who::Owner, Target::Batch(&b)).is_ok(),
                        ),
                        None => ("nothing", false),
                    },
                    _ => {
                        let b = w.delete(&thing);
                        let ok = b.is_some();
                        batches.extend(b);
                        ("delete", ok)
                    }
                };
                did.push(format!("{what} {thing} -> {to}: {ok}"));
            }
            let runs = w.n("SELECT count(*) FROM runs");
            assert_eq!(w.pass(), Ended::Done, "seed {seed}: {did:#?}");
            assert_eq!(w.n("SELECT count(*) FROM runs"), runs, "a pass is no scan");
            let why: Vec<String> = w
                .conn
                .prepare("SELECT why FROM whole_owed")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(
                why.is_empty(),
                "seed {seed}: a whole scan is owed ({why:?}) after {did:#?}"
            );
            assert!(!reindex::scan_wanted(&w.conn).unwrap());
            w.as_after_a_whole_scan(&format!("seed {seed} round {round}: {did:#?}"));
        }
    }
}

/// A finding that stays the same keeps its number, so a page open on it stays right.
#[test]
fn a_finding_that_stays_keeps_its_number() {
    let w = world(|p| {
        for top in ["A", "B"] {
            p.put(&format!("{top}/x.jpg"), &noise(1, 3000));
            p.put(&format!("{top}/y.jpg"), &noise(2, 3000));
        }
        p.put("C/z.jpg", &noise(3, 3000));
        p.put("D/z.jpg", &noise(3, 3000));
    });
    let id = |k: u64| -> Option<i64> {
        w.conn
            .query_row(
                "SELECT id FROM groups WHERE kind='file' AND key_hash=?1",
                [blake3::hash(&noise(k, 3000)).as_bytes().as_slice()],
                |r| r.get(0),
            )
            .ok()
    };
    let before = id(1).unwrap();
    assert!(w.copied("A/x.jpg", "C"));
    assert!(w.delete("D/z.jpg").is_some());
    assert_eq!(w.pass(), Ended::Done);
    assert_eq!(id(1), Some(before));
    assert_eq!(id(3), None, "one copy is no finding");
    assert_eq!(
        w.n("SELECT max(members) FROM groups WHERE kind='file'"),
        3,
        "the new copy is in it"
    );
}

/// Until the pass has ended its last write, a new file reads "not checked yet": never as the
/// only one, and the findings are the ones of before.
#[test]
fn a_pass_that_gives_way_leaves_the_findings_and_goes_on_later() {
    let w = world(|p| {
        p.put("A/x.jpg", &noise(1, 300_000));
        p.put("B/x.jpg", &noise(1, 300_000));
        for i in 0..40 {
            p.put(&format!("C/{i}/f.jpg"), &noise(100 + i, 3000));
        }
    });
    // A copy's own marks are right at once, so these forty come from another program, and are
    // listed and not read yet.
    for i in 0..40 {
        w.place
            .put(&format!("B/C/{i}/f.jpg"), &noise(100 + i, 3000));
    }
    owed::changed(&w.conn, &[(b"B", true)]).unwrap();
    let upto = owed::newest(&w.conn).unwrap();
    let gate = w.place.gate(&w.config);
    let listed = pass::list_only(&w.conn, &w.config, &gate, upto, Arc::new(|| false)).unwrap();
    assert_eq!(listed, Ended::Listed);
    let before = groups(&w.conn, "file", "1");
    // Something comes at the first question, at the second, and so on: at every place where the
    // pass can end.
    let mut ended = 0;
    for after in 0..100_000 {
        let left = Mutex::new(after);
        let how = w.pass_when(Arc::new(move || {
            let mut left = left.lock().unwrap();
            *left -= 1;
            *left < 0
        }));
        if how == Ended::Done {
            break;
        }
        ended += 1;
        assert_eq!(how, Ended::GaveWay);
        assert!(reindex::scan_wanted(&w.conn).unwrap(), "after {after}");
        let now = groups(&w.conn, "file", "1");
        if now != before {
            assert_eq!(now, expected_files(&w.place.root()), "after {after}");
        } else {
            assert_eq!(
                w.n("SELECT count(*) FROM files WHERE status='added'"),
                40,
                "after {after}: not checked yet"
            );
        }
    }
    assert!(ended > 20, "it could end at {ended} places");
    assert!(!reindex::scan_wanted(&w.conn).unwrap());
    w.as_after_a_whole_scan("after all the stops");
}

/// Ruling CO d: an action in the middle of the work on the findings starts at once and is done
/// at once; the pass gives way within 2 seconds and goes on later.
#[test]
fn an_action_during_a_pass_never_waits_and_the_pass_gives_way() {
    let w = world(|p| {
        for i in 0..1500 {
            p.put(&format!("A/{}/{i}.jpg", i % 60), &noise(i, 300));
            p.put(&format!("B/{}/{i}.jpg", i % 60), &noise(i, 300));
        }
        p.put("C/one.txt", b"one");
    });
    assert!(w.copied("A/1", "C"));
    // The marks came with the copy; this the pass finds by itself, so it works them out.
    w.place.put("C/found.jpg", &noise(5, 300));
    let upto = owed::newest(&w.conn).unwrap();
    let begun = Arc::new(AtomicBool::new(false));
    let seen = begun.clone();
    std::thread::scope(|s| {
        let (config, place) = (&w.config, &w.place);
        let pass = s.spawn(move || {
            let conn = db::open(&config.db_path()).unwrap();
            let ask: pass::Ask = Arc::new(move || {
                seen.store(true, Ordering::SeqCst);
                // The machine works slowly: the pass takes long enough to be met.
                std::thread::sleep(Duration::from_micros(300));
                false
            });
            let how = pass::run(&conn, config, &place.gate(config), upto, ask).unwrap();
            (how, Instant::now())
        });
        while !begun.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Past the listing: nothing is left that is not listed, and the findings are owed.
        while w.n("SELECT count(*) FROM dirs WHERE walked=0") > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let at = Instant::now();
        assert!(w.rename("C/one.txt", "two.txt"));
        let took = at.elapsed();
        assert!(
            took < Duration::from_secs(1),
            "the rename waited {took:?} for the pass"
        );
        let (how, ended) = pass.join().unwrap();
        assert_eq!(how, Ended::GaveWay);
        assert!(
            ended.saturating_duration_since(at) < Duration::from_secs(2),
            "the pass went on for {:?}",
            ended.saturating_duration_since(at)
        );
    });
    assert_eq!(w.pass(), Ended::Done);
    w.as_after_a_whole_scan("after the action");
}

/// A file that is new to the scan and to the pass comes in when it is old enough.
#[test]
fn a_file_too_new_to_be_read_comes_into_the_findings_when_it_is_old_enough() {
    let place = Place::new();
    place.put("A/x.jpg", &noise(1, 3000));
    let set = |when: std::time::SystemTime| {
        let file = std::fs::File::options()
            .write(true)
            .open(place.root().join("A/x.jpg"))
            .unwrap();
        file.set_modified(when).unwrap();
    };
    set(std::time::SystemTime::now());
    let mut config = place.config(&safety_extra(""));
    config.scan.fresh_minutes = 10;
    let conn = place.scan(&config);
    // It is new to the scan too: listed, and read by nobody yet.
    let later: i64 = conn
        .query_row(
            "SELECT count(*) FROM changed_dirs WHERE not_before>0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(later, 1);
    assert!(!owed::pass_due(&conn).unwrap());
    // Ten minutes later.
    conn.execute("UPDATE changed_dirs SET not_before=1", [])
        .unwrap();
    set(std::time::SystemTime::now() - Duration::from_secs(3600));
    assert!(owed::pass_due(&conn).unwrap());
    let how = pass::run(&conn, &config, &place.gate(&config), 0, Arc::new(|| false)).unwrap();
    assert_eq!(how, Ended::Done);
    let status: String = conn
        .query_row("SELECT status FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "ok");
}

/// The times of the whole scan (ruling CO e).
#[test]
fn a_whole_scan_is_owed_soon_or_at_night() {
    let w = world(|p| p.put("A/x.jpg", &noise(1, 3000)));
    let now = chrono::Local::now();
    let day = chrono::Duration::days(1);
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), None);
    // The next night it is due, whether TidyDrive was on at that time or not.
    assert_eq!(
        owed::whole_now(&w.conn, now + day).unwrap(),
        Some("nightly")
    );
    // At night: a reason that can wait.
    owed::owe(&w.conn, owed::NOT_FOLLOWED, false).unwrap();
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), None);
    // Switched off by the owner: a reason that can wait still gets its one scan.
    owed::set_nightly(&w.conn, None).unwrap();
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), None);
    assert_eq!(owed::whole_now(&w.conn, now + day).unwrap(), Some("owed"));
    let conn = w.place.scan(&w.config);
    assert_eq!(owed::whole_now(&conn, now + day).unwrap(), None);
    // Soon: at once.
    owed::owe(&conn, owed::NEW_DISK, true).unwrap();
    assert_eq!(owed::whole_now(&conn, now).unwrap(), Some("owed"));
}

/// An own action during a whole scan: a pass repairs it, and no second whole scan that day.
#[test]
fn an_action_during_a_whole_scan_does_not_start_another_one_that_day() {
    let w = world(|p| {
        p.put("A/x.jpg", &noise(1, 3000));
        p.put("B/y.jpg", &noise(2, 3000));
    });
    let run = tidydrive::scan::begin(&w.conn, &w.config).unwrap();
    assert!(w.copied("A/x.jpg", "B"));
    assert!(w.folder("B", "New"));
    tidydrive::scan::run(
        db::open(&w.config.db_path()).unwrap(),
        &w.config,
        &w.place.gate(&w.config),
        run,
    )
    .unwrap();
    assert_eq!(w.pass(), Ended::Done);
    let now = chrono::Local::now();
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), None);
    assert_eq!(
        owed::whole_now(&w.conn, now + chrono::Duration::days(1)).unwrap(),
        Some("nightly")
    );
    w.as_after_a_whole_scan("an action during a whole scan");
}

/// The engine's clock: 10 seconds after the last action, at most 60 after the first.
#[test]
fn the_pass_is_due_ten_seconds_after_the_last_action_and_sixty_after_the_first() {
    let w = world(|p| p.put("A/x.jpg", b"x"));
    let start = db::now();
    w.clock.set(start);
    w.engine.changed_now();
    w.clock.set(start + 9);
    assert!(!w.engine.settle_due());
    for s in (9..60).step_by(9) {
        w.clock.set(start + s);
        assert!(!w.engine.settle_due(), "{s}");
        w.engine.changed_now();
    }
    w.clock.set(start + 60);
    assert!(w.engine.settle_due());
    assert!(!w.engine.settle_due(), "once");
}

/// What a start sees (ruling CO e, RUN SOON).
#[test]
fn a_start_knows_when_a_whole_scan_is_needed_soon() {
    let soon = |conn: &Connection| -> Vec<String> {
        conn.prepare("SELECT why FROM whole_owed WHERE soon=1 ORDER BY why")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let w = world(|p| p.put("A/x.jpg", &noise(1, 3000)));
    owed::at_start(&w.conn, &w.config, false).unwrap();
    assert_eq!(soon(&w.conn), Vec::<String>::new());
    owed::at_stop(&w.conn, &w.config).unwrap();
    owed::at_start(&w.conn, &w.config, true).unwrap();
    assert_eq!(soon(&w.conn), Vec::<String>::new(), "a clean stop");
    // Not stopped cleanly, with a job in the middle.
    owed::at_start(&w.conn, &w.config, true).unwrap();
    assert_eq!(soon(&w.conn), [owed::UNCLEAN]);
    let conn = w.place.scan(&w.config);
    assert_eq!(soon(&conn), Vec::<String>::new(), "the scan met it");
    // A setting that changes what is listed.
    let mut other = w.config.clone();
    other.scan.fresh_minutes += 5;
    owed::at_start(&conn, &other, false).unwrap();
    assert_eq!(soon(&conn), [owed::SETTINGS]);
    let conn = w.place.scan(&w.config);
    owed::at_start(&conn, &w.config, false).unwrap();
    let conn = w.place.scan(&w.config);
    // An older program ran a scan, or left its wish.
    conn.execute(
        "UPDATE runs SET kind='' WHERE id=(SELECT max(id) FROM runs)",
        [],
    )
    .unwrap();
    owed::at_start(&conn, &w.config, false).unwrap();
    assert_eq!(soon(&conn), [owed::OLDER]);
    let conn = w.place.scan(&w.config);
    db::set_setting(&conn, "rescan_wanted", "1").unwrap();
    owed::at_start(&conn, &w.config, false).unwrap();
    assert_eq!(soon(&conn), [owed::OLDER]);
    let conn = w.place.scan(&w.config);
    // Another device number.
    conn.execute("UPDATE runs SET root_dev=root_dev+1", [])
        .unwrap();
    owed::at_start(&conn, &w.config, false).unwrap();
    assert_eq!(soon(&conn), [owed::NEW_DISK]);
    let conn = w.place.scan(&w.config);
    // An older copy of the index was put back.
    conn.execute("UPDATE index_changes SET n=1", []).unwrap();
    owed::at_start(&conn, &w.config, false).unwrap();
    assert_eq!(soon(&conn), [owed::RESTORED]);
}

/// A Protect mark set while the findings are worked out is in them at the end.
#[test]
fn a_mark_set_while_the_findings_are_worked_out_is_in_them() {
    let w = world(|p| {
        p.put("A/x.jpg", &noise(1, 3000));
        p.put("B/x.jpg", &noise(1, 3000));
        p.put("C/y.jpg", &noise(2, 3000));
    });
    assert!(w.copied("C/y.jpg", "B"));
    let (config, once) = (w.config.clone(), Mutex::new(false));
    let how = w.pass_when(Arc::new(move || {
        let mut once = once.lock().unwrap();
        let conn = db::open(&config.db_path()).unwrap();
        let left: i64 = conn
            .query_row("SELECT count(*) FROM dirs WHERE walked=0", [], |r| r.get(0))
            .unwrap();
        let taken: i64 = conn
            .query_row("SELECT count(*) FROM changed_dirs", [], |r| r.get(0))
            .unwrap();
        if !*once && left == 0 && taken == 0 {
            *once = true;
            let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
            let mark = tidydrive::marks::NewMark {
                kind: tidydrive::shield::MarkKind::Folder,
                path: b"A".to_vec(),
                hash: None,
                size: None,
                mtime_ns: None,
            };
            tidydrive::marks::add(&conn, &config, root_id, &mark, "test").unwrap();
        }
        false
    }));
    assert_eq!(how, Ended::Done);
    assert_eq!(
        w.n("SELECT count(*) FROM group_members WHERE mark_label IS NOT NULL"),
        1
    );
    w.as_after_a_whole_scan("a mark in the middle");
}

/// kill -9 at each place of an action and of its pass: the next start finishes the work, and
/// the index is what a whole scan leaves. A stop in the middle of a pass needs no whole scan.
#[test]
fn a_stop_at_any_place_is_made_good_after_the_next_start() {
    let points = [
        ("files_did:1", true),
        ("files_ended:1", true),
        ("pass_listed:1", false),
        ("pass_listed:2", false),
        ("pass_worked_out:1", false),
        ("pass_putting:1", false),
        ("pass_put:1", false),
        ("pass_ending:1", false),
    ];
    std::thread::scope(|s| {
        for (point, in_job) in points {
            s.spawn(move || stop_at(point, in_job));
        }
    });
}

fn stop_at(point: &str, in_job: bool) {
    let place = Place::new();
    place.put("A/x.jpg", &noise(1, 3000));
    place.put("B/x.jpg", &noise(1, 3000));
    place.put("B/y.jpg", &noise(2, 3000));
    place.put("C/D/y.jpg", &noise(2, 3000));
    let port = server::free_port();
    let (path, config) = server::config_file(&place, "data", port, "", &safety_extra(""));
    let up = |env: &[(&str, String)]| {
        let s = server::launch(&path, port, env);
        let end = Instant::now() + Duration::from_secs(60);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "{point}: the start");
            std::thread::sleep(Duration::from_millis(50));
        }
        s
    };
    let mut first = up(&[("TIDYDRIVE_FAILPOINT", point.into())]);
    let owner = first.login();
    first.scan(&owner);
    let plan = first
        .post(
            "/api/files/plan",
            &owner,
            &json!({"action": "move", "things": [rel("C/D")], "to": rel("A")}).to_string(),
        )
        .json();
    // The marks come with the move; this the pass finds by itself, so it works them out.
    place.put("A/found.jpg", &noise(2, 3000));
    // The answer may never come: the program stops in it.
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        first.post("/api/files/run", &owner, &run)
    }));
    let end = Instant::now() + Duration::from_secs(90);
    while first.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "{point}: the program did not stop");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(first);
    assert!(place.root().join("A/D/y.jpg").exists(), "{point}");
    let conn = db::open(&config.db_path()).unwrap();
    assert!(
        reindex::scan_wanted(&conn).unwrap(),
        "{point}: the note is kept"
    );
    let second = up(&[]);
    let end = Instant::now() + Duration::from_secs(90);
    while reindex::scan_wanted(&conn).unwrap() {
        assert!(Instant::now() < end, "{point}: still outstanding");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(second);
    let runs: i64 = conn
        .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
        .unwrap();
    if in_job {
        assert!(runs <= 2, "{point}");
    } else {
        assert_eq!(runs, 1, "{point}: no whole scan for a pass that was cut");
    }
    let (engine, clock) = engine(&config);
    World {
        place,
        config,
        conn,
        engine,
        clock,
    }
    .as_after_a_whole_scan(point);
}

/// A clean stop is not needed for the older program after an undo of this version: it sees its
/// own setting, and a whole scan of its own puts everything right.
#[test]
fn what_is_outstanding_is_a_whole_scan_to_an_older_program() {
    let w = world(|p| {
        p.put("A/x.jpg", &noise(1, 3000));
        p.put("B/x.jpg", &noise(1, 3000));
    });
    assert_eq!(db::setting(&w.conn, "rescan_wanted").unwrap(), None);
    assert!(w.copied("A/x.jpg", ""));
    assert!(w.rename("A/x.jpg", "z.jpg"));
    assert!(db::setting(&w.conn, "rescan_wanted").unwrap().is_some());
    // A new row reads "added", which the older program knows from its own actions.
    w.place.scan(&w.config);
    assert_eq!(db::setting(&w.conn, "rescan_wanted").unwrap(), None);
    assert_eq!(w.n("SELECT count(*) FROM files WHERE status='added'"), 0);
}

/// Every distinct content outside the Safe Bin.
fn contents(place: &Place) -> std::collections::BTreeSet<String> {
    tree(place)
        .into_values()
        .filter_map(|e| e.content)
        .collect()
}

/// A pass works its findings out from stored fingerprints. When one is wrong, the finding is
/// wrong too, and every road to the Safe Bin must still leave one real copy of every content.
#[test]
fn wrong_fingerprints_in_a_pass_never_cost_the_last_copy() {
    // (whose fingerprint is wrong, the content it is said to be of)
    for (name, said) in [("Spare/Al/a.jpg", 1u64), ("Photos/Al/a.jpg", 2)] {
        for road in ["sure", "probably", "groups", "members", "folder", "things"] {
            let w = world(|p| {
                p.put("Photos/Al/a.jpg", &noise(1, 3000));
                p.put("Spare/Al/a.jpg", &noise(2, 3000));
                p.put("Photos/Al/b.jpg", &noise(3, 3000));
                p.put("Spare/Al/b.jpg", &noise(3, 3000));
            });
            w.conn
                .execute(
                    "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'home','owner',1)",
                    [b"Photos".to_vec()],
                )
                .unwrap();
            let ino = std::os::unix::fs::MetadataExt::ino(
                &std::fs::metadata(w.place.root().join(name)).unwrap(),
            );
            let wrong = w
                .conn
                .execute(
                    "UPDATE files SET full_hash=?2 WHERE ino=?1",
                    rusqlite::params![
                        ino as i64,
                        blake3::hash(&noise(said, 3000)).as_bytes().as_slice()
                    ],
                )
                .unwrap();
            assert_eq!(wrong, 1);
            // Own actions in both folders, so that the pass works on them.
            assert!(w.rename("Photos/Al/b.jpg", "c.jpg"));
            assert!(w.rename("Spare/Al/b.jpg", "c.jpg"));
            assert_eq!(w.pass(), Ended::Done);
            let what = format!("{road}, wrong: {name}");
            let (false_one, extra): (i64, i64) = w
                .conn
                .query_row(
                    "SELECT g.id, m.item_id FROM groups g JOIN group_members m ON m.group_id=g.id
                     WHERE g.kind='file' AND g.key_hash=?1 AND m.keeper=0",
                    [blake3::hash(&noise(said, 3000)).as_bytes().as_slice()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap_or_else(|e| panic!("{what}: the wrong finding is not there: {e}"));
            let ask = match road {
                "sure" => json!({"kind": "sure"}),
                "probably" => json!({"kind": "probably"}),
                "groups" => json!({"kind": "groups", "groups": [false_one]}),
                "members" => json!({"kind": "members", "members": [[false_one, extra]]}),
                "folder" => {
                    let dir = w.n("SELECT d.id FROM dirs d JOIN dirs u ON u.id=d.parent_id
                                   WHERE CAST(d.name AS TEXT)='Al' AND CAST(u.name AS TEXT)='Spare'");
                    json!({"kind": "folder", "dir": dir})
                }
                _ => json!({"kind": "things", "things": [rel("Spare/Al")]}),
            };
            let before = contents(&w.place);
            let ask: Ask = serde_json::from_value(ask).unwrap();
            // A refusal is right too: nothing goes.
            if let Ok(plan) = w.engine.plan(&w.conn, &Who::Owner, &ask, 30) {
                let _ = w
                    .engine
                    .run(&w.conn, &Who::Owner, &plan.id, &plan.body.button);
            }
            assert_eq!(
                before,
                contents(&w.place),
                "{what}: a last copy left its place"
            );
        }
    }
}

/// Files with several names, an inode number used again, things moved to and from the top, and
/// Undo: the index after a pass is what a whole scan leaves.
#[test]
fn links_used_numbers_the_top_folder_and_undo() {
    let w = world(|p| {
        p.put("A/x.jpg", &noise(1, 300_000));
        p.link("A/x.jpg", "B/second.jpg");
        p.put("C/x.jpg", &noise(1, 300_000));
        p.put("C/deep/y.jpg", &noise(2, 3000));
        p.put("top.jpg", &noise(2, 3000));
    });
    let settle = |what: &str| {
        assert_eq!(w.pass(), Ended::Done, "{what}");
        assert_eq!(w.n("SELECT count(*) FROM whole_owed"), 0, "{what}");
        w.as_after_a_whole_scan(what);
    };
    assert!(w.rename("B/second.jpg", "third.jpg"));
    settle("one of two names renamed");
    assert!(w.moved("C/deep", ""));
    settle("a folder moved to the top");
    assert!(w.moved("top.jpg", "deep"));
    settle("a file moved from the top");
    assert!(w.moved("C/x.jpg", ""));
    settle("a file moved to the top");
    // Put away and removed for good, then new files: the disk may use the numbers again.
    assert!(w.delete("x.jpg").is_some());
    for _ in 0..4 {
        w.clock.advance_days(400);
        w.engine.purge_due().unwrap();
    }
    for i in 0..6 {
        assert!(w.copied("deep/y.jpg", if i % 2 == 0 { "A" } else { "B" }));
        assert!(w.rename(
            if i % 2 == 0 { "A/y.jpg" } else { "B/y.jpg" },
            &format!("n{i}.jpg")
        ));
    }
    settle("new files after a purge");
    assert!(w.rename("A", "Z"));
    let seq = w.n("SELECT max(seq) FROM history");
    w.engine.undo_action(&w.conn, &Who::Owner, seq).unwrap();
    assert!(w.place.root().join("A/x.jpg").is_file());
    settle("a rename undone before the pass");
}

/// A whole scan that failed waits an hour for its next try; after a failed scan of a merge's two
/// folders a whole one comes at once, as no pass can work until then.
#[test]
fn after_a_failed_scan_a_whole_one_comes() {
    let w = world(|p| p.put("A/x.jpg", &noise(1, 3000)));
    let now = chrono::Local::now();
    let hour = chrono::Duration::minutes(61);
    w.conn
        .execute("UPDATE runs SET state='failed'", [])
        .unwrap();
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), None);
    assert_eq!(owed::whole_now(&w.conn, now + hour).unwrap(), Some("owed"));
    w.conn.execute("UPDATE runs SET scope='1'", []).unwrap();
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), Some("owed"));
}

/// Safety review of deploy 1, S-1: a pass that had taken its list and gave way to a merge's scan
/// of its own folders still lists what it had to.
#[test]
fn a_scan_of_some_folders_never_forgets_what_a_cut_pass_had_to_list() {
    let w = world(|p| {
        p.put("A/a.jpg", b"aaaa");
        p.put("A/x.jpg", b"same content");
        p.put("B/x2.jpg", b"same content");
        p.put("New/p.jpg", b"ppppp");
    });
    std::fs::remove_file(w.place.root().join("A/x.jpg")).unwrap();
    assert!(
        w.act(json!({"action": "rename", "things": [rel("A/a.jpg")], "name": hex_of(b"b.jpg")}))
    );
    // Gives way right after it took its list: no twice at its write, yes after that.
    let n = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let busy = Arc::new(move || n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2);
    assert_eq!(w.pass_when(busy), Ended::GaveWay);
    assert!(
        w.n("SELECT count(*) FROM dirs WHERE walked=0") > 0,
        "the list was taken"
    );
    let run = tidydrive::scan::begin_scoped(&w.conn, &w.config, &[b"New".to_vec()])
        .unwrap()
        .unwrap();
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    tidydrive::scan::run(conn, &w.config, &w.place.gate(&w.config), run).unwrap();
    assert!(owed::pass_due(&w.conn).unwrap(), "the rest is still owed");
    assert_eq!(w.pass(), Ended::Done);
    assert_eq!(
        w.n("SELECT count(*) FROM files WHERE CAST(name AS TEXT)='x.jpg' AND status='ok'"),
        0
    );
    w.as_after_a_whole_scan("a pass cut by a scan of some folders");
}

/// Code review of deploy 2, M1: an action that changes no row of the Archive (one on a drive)
/// brings the marks up to date and must not take the note away that folders wait to be listed.
#[test]
fn an_action_on_a_drive_never_forgets_what_a_cut_pass_had_to_list() {
    for late in [false, true] {
        let w = world(|p| {
            p.put("A/a.jpg", b"aaaa");
            p.put("A/x.jpg", b"same content");
            p.put("B/x2.jpg", b"same content");
        });
        std::fs::remove_file(w.place.root().join("A/x.jpg")).unwrap();
        assert!(w.act(
            json!({"action": "rename", "things": [rel("A/a.jpg")], "name": hex_of(b"b.jpg")})
        ));
        let n = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let busy = Arc::new(move || n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2);
        assert_eq!(w.pass_when(busy), Ended::GaveWay);
        assert!(w.n("SELECT count(*) FROM dirs WHERE walked=0") > 0);
        // The rename brought its marks with it, so only a listing is owed, and nobody waits.
        assert!(!owed::marks_late(&w.conn).unwrap(), "the marks are right");
        if late {
            w.conn
                .execute("INSERT INTO changed_rows(dir) SELECT id FROM dirs WHERE name=CAST('B' AS BLOB)", [])
                .unwrap();
        }
        w.engine.marks_now(&w.conn);
        assert!(!owed::marks_late(&w.conn).unwrap(), "late: {late}");
        assert!(
            owed::pass_due(&w.conn).unwrap(),
            "the listing is still owed"
        );
        assert_eq!(w.pass(), Ended::Done);
        assert_eq!(w.n("SELECT count(*) FROM dirs WHERE walked=0"), 0);
        w.as_after_a_whole_scan("a pass cut by an action on a drive");
    }
}

/// S-2: a whole scan that begins while an action is at work does not clear the folders that
/// action wrote down before it.
#[test]
fn a_whole_scan_begun_in_the_middle_of_an_action_leaves_its_folders_on_the_list() {
    for at_work in [true, false] {
        let w = world(|p| p.put("A/a.jpg", b"aaaa"));
        let lock = at_work.then(|| w.engine.lock().unwrap());
        owed::changed(&w.conn, &[(b"A", false)]).unwrap();
        let run = tidydrive::scan::begin(&w.conn, &w.config).unwrap();
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        tidydrive::scan::run(conn, &w.config, &w.place.gate(&w.config), run).unwrap();
        // The scan passed A; now the action's file comes.
        w.place.put("A/late.jpg", b"bbbb");
        drop(lock);
        assert_eq!(owed::pass_due(&w.conn).unwrap(), at_work);
        assert_eq!(w.n("SELECT count(*) FROM whole_owed"), i64::from(at_work));
        if at_work {
            assert_eq!(w.pass(), Ended::Done);
            assert_eq!(
                w.n(
                    "SELECT count(*) FROM files WHERE CAST(name AS TEXT)='late.jpg' AND status='ok'"
                ),
                1
            );
        }
    }
}

/// A folder comes back from the Safe Bin after its rows are gone: the person waits for the first
/// things of it only, and the pass lists the rest.
#[test]
fn a_big_folder_put_back_after_its_rows_are_gone_is_listed_by_the_pass() {
    let w = world(|p| {
        for i in 0..450u64 {
            p.put(&format!("Big/{}/f{i}.bin", i % 9), &noise(i % 100, 300));
        }
        p.put("Keep/x.jpg", &noise(1, 3000));
    });
    let live = "SELECT count(*) FROM files WHERE status IN ('ok','added') AND size=300
                 AND generation=(SELECT max(id) FROM runs WHERE state='done')";
    assert_eq!(w.n(live), 450);
    let batch = w.delete("Big").expect("deleted");
    assert_eq!(w.pass(), Ended::Done);
    assert_eq!(w.n(live), 0, "its rows are gone");
    let out = w
        .engine
        .put_back(&Who::Owner, Target::Batch(&batch))
        .unwrap();
    assert_eq!(out.back.len(), 1);
    let now = w.n(live);
    assert!(now > 0 && now <= 200, "{now} rows while the person waited");
    assert_eq!(
        w.n("SELECT count(*) FROM changed_dirs WHERE path=CAST('Big' AS BLOB) AND deep=1"),
        1
    );
    assert_eq!(w.pass(), Ended::Done);
    assert_eq!(w.n(live), 450);
    w.as_after_a_whole_scan("after the put back");
}

/// A file that is written all the time is looked at again and again, and the findings are not
/// worked out again for it; for anything else that changed they are.
#[test]
fn a_file_that_is_always_being_written_does_not_start_the_findings_again() {
    let place = Place::new();
    place.put("A/x.jpg", &noise(1, 3000));
    place.put("B/x.jpg", &noise(1, 3000));
    place.put("A/log.txt", b"one");
    let file = |name: &str| {
        std::fs::File::options()
            .append(true)
            .open(place.root().join(name))
            .unwrap()
    };
    let mut config = place.config(&safety_extra(""));
    config.scan.fresh_minutes = 10;
    file("A/log.txt")
        .set_modified(std::time::SystemTime::now())
        .unwrap();
    let conn = place.scan(&config);
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let mark = "SELECT count(*) FROM groups WHERE members=99";
    let again = || {
        conn.execute("UPDATE changed_dirs SET not_before=1", [])
            .unwrap();
        let how = pass::run(&conn, &config, &place.gate(&config), 0, Arc::new(|| false)).unwrap();
        assert_eq!(how, Ended::Done);
    };
    assert_eq!(conn.execute("UPDATE groups SET members=99", []).unwrap(), 1);
    for _ in 0..3 {
        std::io::Write::write_all(&mut file("A/log.txt"), b" more").unwrap();
        again();
        assert_eq!(n(mark), 1, "the findings were worked out again");
        assert_eq!(n("SELECT count(*) FROM changed_dirs WHERE not_before>1"), 1);
    }
    // The folder was not listed whole before, and is now; then something in it is left out that
    // was not there: both can change what is a copy of the folder.
    let not_whole = "UPDATE dirs SET listed_whole=0 WHERE name=CAST('A' AS BLOB)";
    assert_eq!(conn.execute(not_whole, []).unwrap(), 1);
    again();
    assert_eq!(n(mark), 0, "it is whole now");
    conn.execute("UPDATE groups SET members=99", []).unwrap();
    std::os::unix::fs::symlink("x.jpg", place.root().join("A/link")).unwrap();
    again();
    assert_eq!(n(mark), 0, "a link is there now");
    conn.execute("UPDATE groups SET members=99", []).unwrap();
    // Something else changed in that folder.
    std::fs::remove_file(place.root().join("A/x.jpg")).unwrap();
    again();
    assert_eq!(n(mark), 0);
}

/// The owner sets a time that has passed today: the scan comes at that time tomorrow. A time
/// that is switched off is kept for later.
#[test]
fn a_nightly_time_set_after_it_has_passed_is_for_the_next_day() {
    let w = world(|p| p.put("A/x.jpg", &noise(1, 3000)));
    w.conn
        .execute("UPDATE runs SET finished=finished-7*86400", [])
        .unwrap();
    let now = chrono::Local::now();
    let hour = chrono::Duration::hours(1);
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), Some("nightly"));
    let time = (now - hour).time();
    owed::set_nightly(&w.conn, Some(time)).unwrap();
    assert_eq!(owed::whole_now(&w.conn, now).unwrap(), None);
    assert_eq!(owed::whole_now(&w.conn, now + hour).unwrap(), None);
    assert_eq!(
        owed::whole_now(&w.conn, now + hour * 24).unwrap(),
        Some("nightly")
    );
    let hm = |t: chrono::NaiveTime| t.format("%H:%M").to_string();
    owed::set_nightly(&w.conn, None).unwrap();
    assert_eq!(hm(owed::nightly_kept(&w.conn).unwrap()), hm(time));
}

/// Of a file that comes back, only its own findings are looked at, not all findings there are.
#[test]
fn what_leaves_its_findings_does_not_walk_through_all_of_them() {
    let mut w = world(|p| {
        for name in ["A/x.jpg", "B/x.jpg", "C/x.jpg"] {
            p.put(name, &noise(1, 3000));
        }
        p.put("D/alone.jpg", &noise(2, 3000));
    });
    w.conn
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<30000)
             INSERT INTO groups(kind,unit_size,members,reclaimable,key_hash) SELECT 'file',10,2,10,randomblob(32) FROM n;
             CREATE TEMP TABLE left_files(id INTEGER PRIMARY KEY);
             CREATE TEMP TABLE left_dirs(id INTEGER PRIMARY KEY);",
        )
        .unwrap();
    for (dir, members) in [("D", 3), ("A", 2)] {
        w.conn
            .execute_batch(&format!(
                "DELETE FROM left_files; INSERT INTO left_files
                   SELECT f.id FROM files f JOIN dirs d ON d.id=f.dir_id WHERE d.name=CAST('{dir}' AS BLOB)"
            ))
            .unwrap();
        let steps = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let count = steps.clone();
        w.conn
            .progress_handler(
                100,
                Some(move || {
                    count.fetch_add(100, Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
        tidydrive::scan::groups::leave(&w.conn).unwrap();
        w.conn.progress_handler(0, None::<fn() -> bool>).unwrap();
        let steps = steps.load(Ordering::Relaxed);
        assert!(steps < 20_000, "{dir}: {steps} steps for one file");
        assert_eq!(
            w.n("SELECT members FROM groups WHERE id IN (SELECT group_id FROM group_members)"),
            members
        );
    }
}

/// One file with names in two big folders, which a program writes to all the time: the pass
/// ends all the same.
#[test]
fn a_file_with_two_names_that_is_being_written_does_not_hold_the_pass() {
    let w = world(|p| {
        for i in 0..1200u64 {
            p.put(&format!("A/f{i}.bin"), &noise(i, 40));
            p.put(&format!("B/f{i}.bin"), &noise(i + 5000, 40));
        }
        p.put("A/log.txt", b"one");
        std::fs::hard_link(p.root().join("A/log.txt"), p.root().join("B/log.txt")).unwrap();
    });
    assert!(w.folder("A", "New"));
    let over = Arc::new(AtomicBool::new(false));
    let writer = {
        let (over, path) = (over.clone(), w.place.root().join("A/log.txt"));
        std::thread::spawn(move || {
            while !over.load(Ordering::Relaxed) {
                let mut file = std::fs::File::options().append(true).open(&path).unwrap();
                std::io::Write::write_all(&mut file, b"x").unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    let end = Instant::now() + Duration::from_secs(40);
    let how = w.pass_when(Arc::new(move || Instant::now() > end));
    over.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    assert_eq!(how, Ended::Done, "the pass went to and fro");
}

/// An older program that only put something back left no wish for a scan, but a line in the
/// History: the next start of this program owes a whole scan soon.
#[test]
fn what_an_older_program_did_is_seen_at_the_next_start() {
    let w = world(|p| p.put("A/x.jpg", &noise(1, 3000)));
    let start = || {
        owed::at_start(&w.conn, &w.config, false).unwrap();
        let soon = w.n("SELECT count(*) FROM whole_owed WHERE soon=1");
        owed::at_stop(&w.conn, &w.config).unwrap();
        soon
    };
    assert_eq!(start(), 0);
    w.engine
        .log(Some(&w.conn), "Sam", "put_back", "", "One.", json!({}))
        .unwrap();
    assert_eq!(start(), 0, "a line of this program");
    w.engine
        .log(Some(&w.conn), "Sam", "put_back", "", "Two.", json!({}))
        .unwrap();
    // As the older programs write it.
    let file = w.config.data_dir.join("history.log");
    let text = std::fs::read_to_string(&file).unwrap();
    let cut = text.trim_end().rfind('\n').map_or(0, |i| i + 1);
    let older = text[cut..].replace(",\"by\":1", "");
    assert_ne!(older, text[cut..]);
    std::fs::write(&file, format!("{}{older}", &text[..cut])).unwrap();
    let check = tidydrive::safe::history::History::new(&w.config.data_dir)
        .read_all()
        .unwrap()
        .1;
    assert_eq!(check.problems, Vec::<String>::new());
    assert_eq!(start(), 1);
    // Once: after the whole scan nothing is owed at the next start.
    let conn = w.place.scan(&w.config);
    owed::at_start(&conn, &w.config, false).unwrap();
    assert_eq!(owed::whole_now(&conn, chrono::Local::now()).unwrap(), None);
}

/// A folder that cannot be read stays written down so through a pass, and comes into the index
/// with the first pass that can read it.
#[test]
fn a_folder_that_cannot_be_read_stays_known_as_such() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    place.put("locked/x.jpg", &noise(1, 3000));
    place.put("P/x.jpg", &noise(1, 3000));
    let mode = |m: u32| {
        let at = place.root().join("locked");
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
    };
    mode(0);
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let known =
        "SELECT count(*) FROM skipped WHERE name=CAST('locked' AS BLOB) AND reason='no_permission'";
    assert_eq!(n(known), 1);
    let pass = || {
        owed::changed(&conn, &[(b"P", false)]).unwrap();
        let upto = owed::newest(&conn).unwrap();
        let gate = place.gate(&config);
        let how = pass::run(&conn, &config, &gate, upto, Arc::new(|| false)).unwrap();
        assert_eq!(how, Ended::Done);
    };
    pass();
    assert_eq!(n(known), 1);
    assert_eq!(n("SELECT count(*) FROM whole_owed"), 0, "it was so before");
    mode(0o755);
    pass();
    assert_eq!(
        n("SELECT count(*) FROM skipped WHERE name=CAST('locked' AS BLOB)"),
        0
    );
    assert_eq!(
        groups(&conn, "file", "1"),
        expected_files(&place.root()),
        "its file is in the findings"
    );
}

/// A folder that could be read at the scan and cannot be read now: the pass does not take its
/// files for gone, nor for copies.
#[test]
fn files_of_a_folder_the_pass_cannot_read_are_not_gone() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    place.put("P/Trip/x.jpg", &noise(1, 3000));
    place.put("P/Trip/in/y.jpg", &noise(2, 3000));
    place.put("Keep/x.jpg", &noise(1, 3000));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let mode = |m: u32| {
        let at = place.root().join("P/Trip");
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
    };
    let pass = || {
        owed::changed(&conn, &[(b"P", true)]).unwrap();
        let upto = owed::newest(&conn).unwrap();
        let gate = place.gate(&config);
        let how = pass::run(&conn, &config, &gate, upto, Arc::new(|| false)).unwrap();
        assert_eq!(how, Ended::Done);
    };
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    mode(0);
    pass();
    let gone = n("SELECT count(*) FROM files WHERE status='gone'");
    let not_read = n("SELECT count(*) FROM files WHERE status='no_permission'");
    let found = groups(&conn, "file", "1").len();
    mode(0o755);
    pass();
    assert_eq!((gone, not_read), (0, 2));
    assert_eq!(found, 0, "a file that cannot be read is no copy");
    assert_eq!(groups(&conn, "file", "1"), expected_files(&place.root()));
    assert_eq!(n("SELECT count(*) FROM files WHERE status='ok'"), 3);
}

/// A folder that could not be read, at a pass or at a scan, can be read again. The app notes only
/// the folder it changed, not all below: the files deeper down are known again too.
#[test]
fn all_below_a_folder_that_can_be_read_again_is_looked_at_again() {
    use std::os::unix::fs::PermissionsExt;
    for by_scan in [false, true] {
        let place = Place::new();
        place.put("Photos/Trip 2019/a.jpg", &noise(1, 3000));
        place.put("Photos/Trip 2019/in/b.jpg", &noise(2, 3000));
        place.put("Photos/Trip 2019/in/deep/c.jpg", &noise(3, 3000));
        place.put("Keep/b.jpg", &noise(2, 3000));
        let config = place.config(&safety_extra(""));
        let mut conn = place.scan(&config);
        let mode = |m: u32| {
            let at = place.root().join("Photos/Trip 2019");
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
        };
        let pass = |conn: &Connection, path: &[u8]| {
            owed::changed(conn, &[(path, false)]).unwrap();
            let upto = owed::newest(conn).unwrap();
            let gate = place.gate(&config);
            let how = pass::run(conn, &config, &gate, upto, Arc::new(|| false)).unwrap();
            assert_eq!(how, Ended::Done);
        };
        let n = |conn: &Connection, status: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM files WHERE status=?1",
                [status],
                |r| r.get(0),
            )
            .unwrap()
        };
        mode(0);
        if by_scan {
            conn = place.scan(&config);
        } else {
            pass(&conn, b"Photos/Trip 2019");
        }
        let not_read = n(&conn, "no_permission");
        mode(0o755);
        pass(&conn, b"Photos");
        assert_eq!(not_read, 3, "by a scan: {by_scan}");
        assert_eq!(n(&conn, "ok"), 4, "by a scan: {by_scan}");
        assert_eq!(groups(&conn, "file", "1"), expected_files(&place.root()));
    }
}

/// A folder that was deleted and made again is known once a pass has listed it.
#[test]
fn a_folder_made_again_after_a_delete_is_known_after_the_pass() {
    let w = world(|p| {
        p.put("Big/a.jpg", &noise(1, 3000));
        p.put("Keep/a.jpg", &noise(1, 3000));
    });
    w.clock.set(db::now());
    w.delete("Big").expect("deleted");
    std::thread::sleep(Duration::from_millis(1100));
    assert!(w.folder("", "Big"));
    assert!(w.copied("Keep/a.jpg", "Big"));
    assert_eq!(w.pass(), Ended::Done);
    let ask: Ask =
        serde_json::from_value(json!({"kind": "things", "things": [rel("Big")]})).unwrap();
    let plan = w.engine.plan(&w.conn, &Who::Owner, &ask, 30).unwrap();
    let words = serde_json::to_string(&plan.body).unwrap();
    assert!(!words.contains("did not see"), "{words}");
}

/// The rows of a big copy are written in blocks, and all of them are there.
#[test]
fn every_file_of_a_big_copy_is_in_the_index() {
    let w = world(|p| {
        for i in 0..1100u64 {
            p.put(&format!("A/f{i}.bin"), &noise(i, 40));
        }
        p.put("B/x.jpg", &noise(1, 3000));
    });
    assert!(w.copied("A", "B"));
    let live = "SELECT count(*) FROM files WHERE size=40 AND status IN ('ok','added')";
    assert_eq!(w.n(live), 2200);
    assert_eq!(w.pass(), Ended::Done);
    w.as_after_a_whole_scan("after the copy");
}

/// Deploy 2 (ruling CX): a pass that works out only what changed leaves the Main folder
/// suggestions as they were; the next whole scan makes them again.
#[test]
fn main_folder_suggestions_come_with_the_whole_scan() {
    let w = world(|p| {
        p.put("A/x.jpg", &noise(1, 3000));
        p.put("B/x.jpg", &noise(1, 3000));
        p.put("C/y.jpg", &noise(2, 3000));
        p.put("D/z.jpg", &noise(3, 3000));
    });
    let look = |conn: &Connection| -> Vec<String> {
        conn.prepare("SELECT hex(path)||label||why||files FROM label_proposals ORDER BY 1")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let before = look(&w.conn);
    assert!(w.copied("C/y.jpg", "D"));
    assert_eq!(w.pass(), Ended::Done);
    assert_eq!(look(&w.conn), before, "after the pass");
    let conn = w.place.scan_with(&w.config, &w.place.gate(&w.config));
    assert_ne!(look(&conn), before, "after the whole scan");
}
