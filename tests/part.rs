//! Deploy 2, part C: only the findings that a change can touch are worked out again
//! (`scan::part`), and they are what working out everything leaves. Made-up files only.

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
use std::sync::Arc;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::db;
use tidydrive::homes::{self, Wish};
use tidydrive::keeper::Label;
use tidydrive::marks::{self, NewMark};
use tidydrive::places::Ctx;
use tidydrive::rollup::{self, Scope};
use tidydrive::safe::back::Target;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Who};
use tidydrive::scan::part::{self, Now};
use tidydrive::scan::pass::Ended;
use tidydrive::scan::{owed, pass};
use tidydrive::shield::MarkKind;
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    engine: Engine,
}

fn world(put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    put(&place);
    // Capitals in a hidden name do not matter, and a name is left alone wherever it is.
    let text = place
        .config_text(&safety_extra(""))
        .replace("[root]\n", "[root]\nhidden_prefixes=['D0/e1','n00']\n")
        + "[[root.leave_alone]]\nname='f7'\nlabel='kept by name'\n";
    let config: Config = toml::from_str(&text).unwrap();
    config.prepare_data_dir().unwrap();
    db::create(&config.db_path()).unwrap();
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    clock.set(db::now());
    World {
        place,
        config,
        conn,
        engine,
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

    fn files(&self) -> Vec<String> {
        read_all(&self.place.root())
            .0
            .keys()
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .filter(|k| !k.starts_with('.'))
            .collect()
    }

    /// Everything the pages and exports go by, without the numbers of findings.
    fn look(&self) -> String {
        let mut out = all(&self.conn);
        for sql in [
            "SELECT 'held '||h.dir_id||h.label FROM held_names h ORDER BY 1",
            "SELECT 'plan '||p.dir_id||' '||p.state FROM plan_dirs p ORDER BY 1",
            "SELECT 'group '||kind||hex(key_hash)||' m'||members||' u'||unit_size||' f'||file_count||' r'||reclaimable||' w'||waiting||' '||nested||hidden||guard||' '||rule||' '||confidence||keeper_reason FROM groups ORDER BY 1",
            "SELECT 'copy '||hex(g.key_hash)||m.item_id||' '||m.keeper||m.role||coalesce(m.leave_label,'-')||coalesce(m.mark_label,'-')||m.inside FROM group_members m JOIN groups g ON g.id=m.group_id ORDER BY 1",
            "SELECT 'dir '||id||' '||hex(coalesce(fingerprint,''))||' '||total_size||' '||file_count FROM dirs WHERE generation<>0 ORDER BY 1",
        ] {
            let mut stmt = self.conn.prepare(sql).unwrap();
            for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
                out.push_str(&row.unwrap());
                out.push('\n');
            }
        }
        out
    }

    /// The Folders tree's counts, gone on from the last ones, are what counting everything gives,
    /// for the owner and for two family members: also which folders each of them may see. True
    /// when only the changed folders were counted.
    fn tree(&self, what: &str) -> bool {
        let root_id = tidydrive::scan::root_id(&self.conn, &self.config).unwrap();
        let mains = rollup::main_paths(&self.conn).unwrap();
        let mut part = true;
        for folders in [None, Some(vec!["d1", "x"]), Some(vec!["d0/e0", "d3"])] {
            let scope = Scope(folders.map(|f| f.iter().map(|p| p.as_bytes().to_vec()).collect()));
            let kept = rollup::get(&self.conn, root_id, &mains, &scope).unwrap();
            let whole = rollup::count(&self.conn, root_id, &mains, &scope).unwrap();
            let mut dirs: Vec<i64> = whole.counts.keys().copied().collect();
            dirs.sort_unstable();
            for d in &dirs {
                assert_eq!(
                    kept.count(*d),
                    whole.count(*d),
                    "{what}: folder {d}, {scope:?}"
                );
                assert_eq!(
                    kept.mark(*d),
                    whole.mark(*d),
                    "{what}: folder {d}, {scope:?}"
                );
                assert_eq!(kept.visible(*d), whole.visible(*d), "{what}: folder {d}");
            }
            assert_eq!(kept.counts.len(), whole.counts.len(), "{what}");
            part &= kept.part;
        }
        part
    }

    /// The findings as they are now are what working out everything from the same rows gives.
    fn as_all(&self, what: &str) {
        // Nothing is listed but the top folder.
        self.conn
            .execute_batch(
                "DELETE FROM changed_dirs; UPDATE dirs SET walked=1 WHERE generation<>0;",
            )
            .unwrap();
        let part = self.look();
        assert_eq!(self.n("SELECT count(*) FROM changed_rows"), 0, "{what}");
        owed::all_findings(&self.conn).unwrap();
        assert_eq!(self.pass(), Ended::Done);
        let whole = self.look();
        if part != whole {
            let (a, b): (Vec<&str>, Vec<&str>) = (part.lines().collect(), whole.lines().collect());
            let only = |x: &[&str], y: &[&str]| {
                x.iter()
                    .filter(|l| !y.contains(l))
                    .take(12)
                    .map(|l| l.chars().take(260).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            panic!(
                "{what}\nonly in part:\n{}\nonly from all:\n{}",
                only(&a, &b),
                only(&b, &a)
            );
        }
    }
}

/// Random own actions in an Archive with Main folders, every kind of mark, names left alone, hidden
/// folders, second names and folders that are copies of each other at every depth. What is
/// worked out of them in part, in the transaction or by the pass, is what everything gives.
#[test]
fn what_is_worked_out_in_part_is_what_everything_gives() {
    // More when asked: TIDYDRIVE_TEST_SEEDS=400.
    let seeds: u64 = std::env::var("TIDYDRIVE_TEST_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(24);
    let from: u64 = std::env::var("TIDYDRIVE_TEST_FROM")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let (mut at_once, mut later) = (0, 0);
    let (mut trees, mut in_part) = (0, 0);
    for seed in from..from + seeds {
        let dice = noise(9000 + seed, 30_000);
        let mut at = 0;
        let mut roll = |n: usize| {
            at += 1;
            dice[at] as usize % n
        };
        let w = world(|p| {
            let mut made: Vec<String> = Vec::new();
            for _ in 0..70 {
                let path = format!("d{}/e{}/g{}/f{}", roll(4), roll(3), roll(2), roll(9));
                if p.root().join(&path).exists() {
                    continue;
                }
                if roll(9) == 0 && !made.is_empty() {
                    p.link(&made[roll(made.len())].clone(), &path);
                } else {
                    let len = [0, 10, 40, 70_000, 200_000][roll(5)];
                    p.put(&path, &noise(roll(4) as u64, len));
                }
                made.push(path);
            }
            p.put("spare", b"to be deleted first");
            // Whole folders twice, one in another place in the tree.
            for (one, two) in [("d0/e0", "d3/copy"), ("d1", "d2/of d1"), ("d1/e2", "x/y/z")] {
                if !p.root().join(one).is_dir() {
                    continue;
                }
                for (path, _) in read_all(&p.root().join(one)).0 {
                    let path = String::from_utf8(path).unwrap();
                    let content = std::fs::read(p.root().join(one).join(&path)).unwrap();
                    p.put(&format!("{two}/{path}"), &content);
                }
            }
        });
        let root_id = tidydrive::scan::root_id(&w.conn, &w.config).unwrap();
        for _ in 0..roll(3) {
            let path = ["d1", "d0/e0", "x", "d2/of d1"][roll(4)];
            let wish = Wish {
                label: [Label::Home, Label::Home, Label::Old][roll(3)],
                instead: true,
                preview: false,
            };
            homes::set(&w.conn, &w.config, root_id, path.as_bytes(), wish, "Sam").unwrap();
        }
        // The Safe Bin is there from the start: the top folder is listed by no action.
        let mut batches: Vec<String> = vec![w.delete("spare").unwrap()];
        assert_eq!(w.pass(), Ended::Done);
        for round in 0..4 {
            let mut did = Vec::new();
            if roll(2) == 0 {
                let files = w.files();
                let path = files[roll(files.len())].clone();
                let up = path.rsplit_once('/').map_or("", |f| f.0).to_string();
                let kind = [
                    MarkKind::Copy,
                    MarkKind::Same,
                    MarkKind::Folder,
                    MarkKind::Tree,
                ][roll(4)];
                let hash = blake3::hash(&std::fs::read(w.place.root().join(&path)).unwrap());
                let mark = NewMark {
                    kind,
                    path: match kind {
                        MarkKind::Copy | MarkKind::Same => path.clone().into_bytes(),
                        _ => up.into_bytes(),
                    },
                    hash: (kind == MarkKind::Same).then(|| hash.as_bytes().to_vec()),
                    size: None,
                    mtime_ns: None,
                };
                marks::add(&w.conn, &w.config, root_id, &mark, "Sam").unwrap();
                did.push(format!("mark {} at {path}", kind.word()));
            }
            for n in 0..1 + roll(4) {
                let files = w.files();
                if files.is_empty() {
                    break;
                }
                let file = files[roll(files.len())].clone();
                let mut folder = file.rsplit_once('/').map_or("", |f| f.0).to_string();
                if roll(3) == 0 {
                    folder = folder.rsplit_once('/').map_or("", |f| f.0).to_string();
                }
                let other = files[roll(files.len())].clone();
                let to = other.rsplit_once('/').map_or("", |f| f.0).to_string();
                let thing = if roll(2) == 0 && !folder.is_empty() {
                    folder.clone()
                } else {
                    file.clone()
                };
                // Some take a name that is left alone or hidden, or give one up.
                let name = [format!("n{round}{n}"), "f7".into(), "e1".into()][roll(3)].clone();
                let (what, ok) = match roll(9) {
                    0 | 1 => ("rename", w.rename(&thing, &name)),
                    2 | 3 => ("move", w.moved(&thing, &to)),
                    4 | 5 => ("copy", w.copied(&thing, &to)),
                    6 => ("folder", w.folder(&to, &name)),
                    7 => match batches.pop() {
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
                did.push(format!("{what} {thing} -> {to} ({name}): {ok}"));
                trees += 1;
                in_part += i32::from(w.tree(&format!("tree, seed {seed} round {round}: {did:#?}")));
            }
            let what = format!("seed {seed} round {round}: {did:#?}");
            if roll(2) == 0 {
                let now = part::now(&w.conn, &w.config).unwrap();
                w.tree(&format!("tree at once, {what}"));
                match now {
                    Now::Right => {
                        at_once += 1;
                        w.as_all(&format!("at once, {what}"));
                    }
                    _ => later += 1,
                }
                // `as_all` took away what was to be listed: the pass lists every folder.
                w.conn
                    .execute_batch("UPDATE dirs SET walked=0 WHERE generation<>0;")
                    .unwrap();
                owed::part_findings(&w.conn).unwrap();
            }
            assert_eq!(w.pass(), Ended::Done, "{what}");
            trees += 1;
            in_part += i32::from(w.tree(&format!("tree by the pass, {what}")));
            w.as_all(&format!("by the pass, {what}"));
        }
    }
    assert!(at_once > later, "{at_once} at once, {later} later");
    assert!(
        in_part * 4 > trees * 3,
        "{in_part} of {trees} trees counted in part"
    );
}
