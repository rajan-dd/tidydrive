//! Undo of a file action, from its History line (03 section 9, 04 E "undo").
//!
//! A rename and a move inside the Archive are undone by the reverse action, a Plan made and
//! run like any other: every check an action makes holds for its Undo too, at the Plan and
//! again under the lock (safety review 3a MUST 1): running jobs and the overlap rule, protect
//! and leave-alone marks and name rules, a left-alone folder it would go back into, the
//! Archive read-only, a file open in another program, the rules of hidden, people's and shared
//! folders. It is journaled like any action; an Undo cut part-way writes the `undone` line of
//! what went back, and the rest can still be undone.
//!
//! A new folder or file goes to the Safe Bin as an only copy, never removed outside it, and
//! only while it is still as it was made: an empty folder, an empty file (ruling U(c)). The
//! same checks hold (overlap, marks, in use, read-only). This path is replaced by 3b's delete.

use super::Action;
use super::guard::LEAVES_HIDDEN;
use super::instant::quoted;
use super::kinds::{UNDONE, offers_undo};
use super::plan::{Ran, RefWire, Request};
use super::refs::{self, said};
use crate::access::Seen;
use crate::places::{self, Ctx, Need, Place, Ref};
use crate::safe::disk::Kind;
use crate::safe::history::{self, Line};
use crate::safe::manifest::NEVER;
use crate::safe::plan::{PlanBody, PlanGroup, Thing};
use crate::safe::{Engine, Lock, Refusal, Who, count, reindex};
use crate::shield::{Shield, parent};
use crate::web_safe::Access;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Whether Undo can be pressed on a History line, and why not (`GET /api/history`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoState {
    pub can: bool,
    pub why: String,
}

/// What of each History line was undone already: by line, None when all of it, else the
/// places (hex of the paths the action had left them at) of the things that went back.
pub type Undone = HashMap<i64, Option<HashSet<String>>>;

pub const UNDONE_ALREADY: &str = "This was undone already.";

/// One thing of the line, as the action left it.
struct Item {
    from: Option<Vec<u8>>,
    to: Vec<u8>,
    kind: Kind,
    dev: i64,
    ino: i64,
    size: Option<i64>,
    mtime: Option<i64>,
}

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

fn items(line: &Line) -> Result<Vec<Item>> {
    let bad = || refused("This line does not say enough to undo it.");
    let list = line
        .detail
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;
    let hex_of = |v: &Value, key: &str| -> Option<Vec<u8>> {
        v.get(key)
            .and_then(Value::as_str)
            .and_then(|h| hex::decode(h).ok())
    };
    list.iter()
        .map(|v| {
            Ok(Item {
                from: hex_of(v, "from"),
                to: hex_of(v, "to").ok_or_else(bad)?,
                kind: match v.get("kind").and_then(Value::as_str) {
                    Some("folder") => Kind::Folder,
                    Some("file") => Kind::File,
                    _ => return Err(bad()),
                },
                dev: v.get("dev").and_then(Value::as_i64).ok_or_else(bad)?,
                ino: v.get("ino").and_then(Value::as_i64).ok_or_else(bad)?,
                size: v.get("size").and_then(Value::as_i64),
                mtime: v.get("mtime").and_then(Value::as_i64),
            })
        })
        .collect()
}

fn last(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => &path[cut + 1..],
        None => path,
    }
}

fn rel(path: &[u8]) -> RefWire {
    RefWire {
        place: "archive".into(),
        id: None,
        rel: Some(hex::encode(path)),
        batch: None,
        n: None,
    }
}

/// Every `undone` line, read once (design review 3a NIT 11).
pub fn undone_map(conn: &Connection) -> Result<Undone> {
    let rows: Vec<String> = conn
        .prepare(
            "SELECT detail FROM history WHERE kind=?1
                OR (kind='moved' AND json_extract(detail,'$.undo')=1)",
        )?
        .query_map([UNDONE], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out: Undone = HashMap::new();
    for d in rows {
        let Ok(v) = serde_json::from_str::<Value>(&d) else {
            continue;
        };
        let Some(of) = v.get("of").and_then(Value::as_i64) else {
            continue;
        };
        // The Safe Bin move of an Undo of something made: all of it.
        let items = match v.get("undo") {
            Some(Value::Bool(true)) => None,
            _ => v.get("items").and_then(Value::as_array),
        };
        match items {
            // An Undo of something made, or from before Undo said what went back: all of it.
            None => {
                out.insert(of, None);
            }
            Some(list) => {
                let back = list
                    .iter()
                    .filter_map(|i| i.get("from")?.as_str().map(String::from));
                // A line all undone stays so; otherwise what went back adds up.
                if let Some(set) = out.entry(of).or_insert_with(|| Some(HashSet::new())) {
                    set.extend(back);
                }
            }
        }
    }
    Ok(out)
}

/// Whether a line was undone already, all of it.
pub fn undone(conn: &Connection, seq: i64) -> Result<bool> {
    Ok(matches!(undone_map(conn)?.get(&seq), Some(None)))
}

impl Engine {
    fn owner_seen(&self, conn: &Connection) -> Result<(Seen, i64)> {
        Ok((
            Seen::of(conn, Who::Owner, Access::Owner)?,
            crate::scan::root_id(conn, &self.config)?,
        ))
    }

    /// Whether this person may undo this line now, and why not, without changing anything.
    pub fn undo_state(
        &self,
        conn: &Connection,
        who: &Who,
        line: &Line,
        done: &Undone,
    ) -> UndoState {
        self.undo_states(conn, who, std::slice::from_ref(line), done)
            .pop()
            .flatten()
            .unwrap_or(UndoState {
                can: false,
                why: "This line has no Undo.".into(),
            })
    }

    /// `undo_state` for each line of a History page that offers Undo (None for the others),
    /// with what every line's check needs read once for the page (design review 3a R2-5): a
    /// line undone already, or not this person's, is answered before any Plan is made.
    pub fn undo_states(
        &self,
        conn: &Connection,
        who: &Who,
        lines: &[Line],
        done: &Undone,
    ) -> Vec<Option<UndoState>> {
        let owner = std::cell::OnceCell::new();
        lines
            .iter()
            .map(|line| {
                if !offers_undo(line) {
                    return None;
                }
                Some(self.one_undo_state(conn, who, line, done, &owner))
            })
            .collect()
    }

    fn one_undo_state(
        &self,
        conn: &Connection,
        who: &Who,
        line: &Line,
        done: &Undone,
        owner: &std::cell::OnceCell<Option<(Seen, i64)>>,
    ) -> UndoState {
        let out = (|| -> Result<()> {
            let (action, list) = self.undo_items(who, line, done)?;
            let Some((seen, root_id)) = owner.get_or_init(|| self.owner_seen(conn).ok()) else {
                return Err(anyhow::anyhow!("the owner's view cannot be read"));
            };
            let cx = Ctx {
                conn,
                config: &self.config,
                root_id: *root_id,
                seen,
            };
            match action {
                Action::Rename | Action::Move => {
                    self.reverse_plan(conn, &cx, line.seq, action, &list, false)?;
                }
                _ => {
                    self.made_checks(conn, &cx, &list)?;
                }
            }
            Ok(())
        })();
        match out {
            Ok(()) => UndoState {
                can: true,
                why: String::new(),
            },
            Err(e) => UndoState {
                can: false,
                why: match e.downcast::<Refusal>() {
                    Ok(r) => r.text,
                    Err(_) => "It cannot be undone now.".into(),
                },
            },
        }
    }

    /// The first checks of an Undo: a file action's line of the Archive, this person's to undo,
    /// and the things of it not undone yet.
    fn undo_items(&self, who: &Who, line: &Line, done: &Undone) -> Result<(Action, Vec<Item>)> {
        if !offers_undo(line) {
            return Err(refused("This line has no Undo."));
        }
        let action = line
            .detail
            .get("action")
            .and_then(Value::as_str)
            .and_then(Action::parse)
            .ok_or_else(|| refused("This line has no Undo."))?;
        if !who.is_owner() {
            return Err(Refusal::not_allowed(format!(
                "Only {} can undo this in this version.",
                self.owner()
            ))
            .into());
        }
        if line.detail.get("place").and_then(Value::as_str) != Some("archive") {
            return Err(refused(
                "Only changes in the Archive can be undone in this version.",
            ));
        }
        let mut list = items(line)?;
        match done.get(&line.seq) {
            Some(None) => return Err(refused(UNDONE_ALREADY)),
            Some(Some(back)) => list.retain(|i| !back.contains(&hex::encode(&i.to))),
            None => {}
        }
        if list.is_empty() {
            return Err(refused(UNDONE_ALREADY));
        }
        Ok((action, list))
    }

    /// The reverse of a rename or a move, as a Plan of its own made with every check of an
    /// action; kept as a Plan row when `keep`. Each thing must still be the very thing the
    /// action left (device and inode; a file's size and modified time).
    fn reverse_plan(
        &self,
        conn: &Connection,
        cx: &Ctx,
        seq: i64,
        action: Action,
        list: &[Item],
        keep: bool,
    ) -> Result<(i64, super::plan::Plan)> {
        let froms: Vec<&[u8]> = list
            .iter()
            .map(|i| {
                i.from
                    .as_deref()
                    .ok_or_else(|| refused("This line has no Undo."))
            })
            .collect::<Result<_>>()?;
        let back_to = parent(froms[0]).to_vec();
        if froms.iter().any(|f| parent(f) != back_to.as_slice()) {
            return Err(refused(
                "These things came from different folders; put them back one by one.",
            ));
        }
        let req = Request {
            action,
            things: list.iter().map(|i| rel(&i.to)).collect(),
            to: (action == Action::Move).then(|| rel(&back_to)),
            name: (action == Action::Rename).then(|| hex::encode(last(froms[0]))),
            days: None,
            pick: None,
            undo_of: Some(seq),
            names: if action == Action::Move {
                froms.iter().map(|f| last(f).to_vec()).collect()
            } else {
                Vec::new()
            },
        };
        let gone = |i: &Item| {
            refused(format!(
                "{} is not as the action left it any more, so Undo would not put back what was there. Nothing was changed.",
                said(&i.to)
            ))
        };
        let plan = match self.make_plan(conn, cx, &req) {
            Ok(p) => p,
            Err(e) => {
                // A thing that is not there any more says so in Undo's own words.
                if let Some(r) = e.downcast_ref::<Refusal>()
                    && r.text == places::NOT_HERE
                {
                    return Err(gone(&list[0]));
                }
                return Err(e);
            }
        };
        for (i, t) in list.iter().zip(&plan.things) {
            let same = (t.dev, t.ino) == (i.dev, i.ino)
                && t.folder == (i.kind == Kind::Folder)
                && (i.kind == Kind::Folder || (t.size, t.mtime_ns) == (i.size, i.mtime));
            if !same {
                return Err(gone(i));
            }
        }
        if !plan.problem.is_empty() {
            return Err(refused(plan.problem.clone()));
        }
        if plan.leaves_hidden {
            return Err(refused(format!(
                "Undo would take it out of a folder hidden by a setting. {LEAVES_HIDDEN} Move it yourself; the move asks first."
            )));
        }
        // The Plan checked above is the one kept (design review 3a R2-6: not made twice).
        let id = if keep {
            self.store_plan_row(conn, cx, &plan)?
        } else {
            0
        };
        Ok((id, plan))
    }

    /// The checks of an Undo of something made: still there as it was made (an empty folder,
    /// an empty file), and every check of a move of it to the Safe Bin.
    fn made_checks(&self, conn: &Connection, cx: &Ctx, list: &[Item]) -> Result<()> {
        let shield = Shield::load(conn, &self.config.root)?;
        for item in list {
            let gone = || {
                refused(format!(
                    "{} is not where it was made any more. Nothing was changed.",
                    said(&item.to)
                ))
            };
            let names = item.to.split(|b| *b == b'/').map(<[u8]>::to_vec).collect();
            let r = Ref::Rel {
                place: Place::Archive,
                names,
            };
            let open = match places::resolve(cx, &r, Need::Change) {
                Ok(o) => o,
                Err(e) => match e.downcast::<Refusal>() {
                    Ok(r) if r.text == places::NOT_HERE => return Err(gone()),
                    Ok(r) => return Err(r.into()),
                    Err(e) => return Err(e),
                },
            };
            if !open.writable {
                return Err(refused(format!(
                    "{} is mounted read-only, so nothing can be changed.",
                    self.config.root.name
                )));
            }
            let tc = refs::open_to_change(self, &open)?;
            if tc.stat.kind != item.kind || (tc.stat.dev, tc.stat.ino) != (item.dev, item.ino) {
                return Err(gone());
            }
            if item.kind == Kind::File
                && (Some(tc.stat.size) != item.size || Some(tc.stat.mtime_ns) != item.mtime)
            {
                return Err(refused(format!(
                    "{} changed since it was made, so Undo would take more than was made. Nothing was changed.",
                    said(&item.to)
                )));
            }
            if item.kind == Kind::Folder {
                let inside = tc
                    .folder()?
                    .names()
                    .map_err(|e| refused(super::instant::plain(e)))?;
                if !inside.is_empty() {
                    return Err(refused(format!(
                        "{} holds {} now that Undo did not make. Nothing was changed.",
                        said(&item.to),
                        count(inside.len() as i64, "thing", "things")
                    )));
                }
            }
            self.may_take(conn, cx, &shield, &open, &tc)?;
        }
        // The overlap rule, as for a move of it to the Safe Bin: a job reading, writing or
        // waiting to make something in it or above it holds it.
        let req = Request {
            action: Action::Delete,
            things: list.iter().map(|i| rel(&i.to)).collect(),
            to: None,
            name: None,
            days: None,
            pick: None,
            undo_of: None,
            names: Vec::new(),
        };
        let plan = self.make_plan(conn, cx, &req)?;
        if !plan.problem.is_empty() {
            return Err(refused(plan.problem));
        }
        Ok(())
    }

    /// Undoes a file action from its History line (`POST /api/files/undo`). Gives the words
    /// for the person.
    pub fn undo_action(&self, conn: &Connection, who: &Who, seq: i64) -> Result<String> {
        let Some(line) = history::one(conn, seq)? else {
            return Err(refused("There is no such line in History."));
        };
        let done = undone_map(conn)?;
        let (action, list) = self.undo_items(who, &line, &done)?;
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        match action {
            Action::Rename | Action::Move => {
                let (id, plan) = self.reverse_plan(conn, &cx, seq, action, &list, true)?;
                match self.run_files(conn, &cx, id, &plan.button, None)? {
                    Ran::Done { text, .. } => Ok(text),
                    Ran::Job(_) => Err(refused(super::job::NOT_YET)),
                }
            }
            _ => {
                let Some(lock) = self.try_lock()? else {
                    return Err(refused(self.busy_words()));
                };
                let _holding = self.holding("the Undo");
                // Checked again under the lock, then the Safe Bin move.
                self.made_checks(conn, &cx, &list)?;
                // Its one History line is the Safe Bin move's, in Undo's words, naming this line
                // (`undone_map` reads it).
                let said = self.undo_made(&lock, conn, who, seq, &list)?;
                self.changed_now();
                Ok(said)
            }
        }
    }

    fn made_words(&self, list: &[Item]) -> String {
        if list.len() == 1 {
            format!(
                "the {} {}",
                if list[0].kind == Kind::Folder {
                    "folder"
                } else {
                    "file"
                },
                quoted(last(&list[0].to))
            )
        } else {
            count(list.len() as i64, "thing", "things")
        }
    }

    /// A new folder or file goes to the Safe Bin as an only copy, kept until it is deleted by
    /// hand, through a Plan of the engine's own and its run (keeper and only-copy rules hold).
    /// A Plan the run refuses is closed at once (design review 3a NIT 13).
    fn undo_made(
        &self,
        lock: &Lock,
        conn: &Connection,
        who: &Who,
        seq: i64,
        list: &[Item],
    ) -> Result<String> {
        let mut extras = Vec::new();
        for item in list {
            let kind = if item.kind == Kind::Folder {
                "folder"
            } else {
                "file"
            };
            extras.push(Thing {
                path: hex::encode(&item.to),
                kind: kind.into(),
                size: item.size.unwrap_or(0),
                mtime_ns: item.mtime.unwrap_or(0),
                dev: item.dev,
                ino: item.ino,
                files: (item.kind == Kind::File) as i64,
                bytes: item.size.unwrap_or(0),
                role: "extra".into(),
            });
        }
        let button = "Move it to the Safe Bin".to_string();
        let body = PlanBody {
            by: who.key(),
            only_copy: true,
            retention_days: NEVER,
            needs_dialog: false,
            button: button.clone(),
            groups: vec![PlanGroup {
                group: 0,
                kind: extras[0].kind.clone(),
                hash: String::new(),
                confidence: "only".into(),
                extras,
                keepers: Vec::new(),
            }],
            files: list.iter().filter(|i| i.kind == Kind::File).count() as i64,
            bytes: 0,
            folders: list.iter().filter(|i| i.kind == Kind::Folder).count() as i64,
            left_out: Vec::new(),
            ask: crate::safe::plan::UNDO_MADE.into(),
            typed: false,
            typed_why: String::new(),
            folder: None,
            kept_in: Vec::new(),
            undo_of: Some((seq, self.made_words(list))),
        };
        let plan = self.store_plan(conn, body)?;
        let close = || {
            conn.execute(
                "UPDATE cleanup_plans SET state='refused' WHERE id=?1 AND state IN ('open','running')",
                [&plan.id],
            )
        };
        reindex::want_scan(conn)?;
        let out = match self.run_locked(lock, conn, who, &plan.id, &button) {
            Ok(out) => out,
            Err(e) => {
                close()?;
                return Err(e);
            }
        };
        if out.moved_items == 0 {
            close()?;
            let why = out.skipped.first().cloned().unwrap_or_default();
            return Err(refused(format!("It stays where it is: {why}")));
        }
        Ok(format!(
            "Undone: {} is in the Safe Bin. Put back brings it back.",
            self.made_words(list)
        ))
    }
}
