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
//! A new folder or file goes to the Safe Bin by the delete's own Plan and run (`Ask::Things`,
//! `things.rs`; ruling U(c)), so the keeper and only-copy rules hold for Undo too, with every
//! check of a delete (overlap, rulings S and T, marks, in use, read-only), and nothing is ever
//! removed outside the Safe Bin. Undo goes only while the thing is still as it was made, by
//! its History line: the same device and inode, a file's size and modified time, a folder
//! holding nothing. The 24-hour rule is not asked, as for every delete (03 section 6).
//!
//! A copy is undone the same way (`undo_copy`): what it made goes to the Safe Bin by the
//! delete's Plan and run, only while every file and folder of it is still as the copy made it.

use super::Action;
use super::guard::LEAVES_HIDDEN;
use super::instant::quoted;
use super::kinds::{UNDONE, offers_undo};
use super::plan::{Ran, RefWire, Request};
use super::refs::{self, said};
use crate::access::Seen;
use crate::paths::last_name as last;
use crate::places::{self, Ctx, Need, Place, Ref};
use crate::safe::disk::Kind;
use crate::safe::history::{self, Line};
use crate::safe::manifest;
use crate::safe::plan::PlanBody;
use crate::safe::run::UndoOf;
use crate::safe::{Engine, Lock, Refusal, Who, count, reindex};
use crate::shield::parent;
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
pub(super) struct Item {
    pub(super) from: Option<Vec<u8>>,
    pub(super) to: Vec<u8>,
    pub(super) kind: Kind,
    pub(super) dev: i64,
    pub(super) ino: i64,
    pub(super) size: Option<i64>,
    pub(super) mtime: Option<i64>,
}

pub(super) fn refused(text: impl Into<String>) -> anyhow::Error {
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

pub(super) fn rel(path: &[u8]) -> RefWire {
    RefWire::archive(path)
}

/// A path below the top of the place a History line names ("archive" or "drive:<key>").
pub(super) fn rel_at(place: &str, path: &[u8]) -> RefWire {
    RefWire {
        place: place.to_string(),
        id: None,
        rel: Some(hex::encode(path)),
        batch: None,
        n: None,
    }
}

/// The place word of a file action's History line: "archive", or "drive:<key>" (T8).
fn place_of(line: &Line) -> String {
    line.detail
        .get("place")
        .and_then(Value::as_str)
        .unwrap_or("archive")
        .to_string()
}

/// A move or Rename many line of more things than this gets the cheap Undo state in a list
/// (`moved_list_state`); up to it, the whole reverse Plan, as before group 2. The same bound
/// as a move done at once (INSTANT_MOST).
const FULL_LIST_STATE: usize = super::plan::INSTANT_MOST;

/// Every `undone` line, read once (design review 3a NIT 11).
pub fn undone_map(conn: &Connection) -> Result<Undone> {
    let rows: Vec<String> = conn
        .prepare(
            "SELECT detail FROM history WHERE kind=?1
                OR (kind='moved' AND (json_extract(detail,'$.undo')=1
                                      OR json_extract(detail,'$.undo_part')=1))",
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
            self.line_drives(line)?;
            let Some((seen, root_id)) = owner.get_or_init(|| self.owner_seen(conn).ok()) else {
                return Err(anyhow::anyhow!("the owner's view cannot be read"));
            };
            let cx = Ctx {
                conn,
                config: &self.config,
                root_id: *root_id,
                seen,
            };
            // A move between a drive and the Archive (T8): its own checks.
            if line.kind == super::move_across::MOVED_ACROSS {
                self.across_undo_checks(conn, &cx, line, &list, false)?;
                return Ok(());
            }
            match action {
                // A big move asked by a list (the Jobs poll every 4 s, a History page): the
                // cheap answer, each thing still as the move left it, as Copy has (code review
                // of group 2, SHOULD 4; planning AY 4). The press makes the whole reverse Plan.
                Action::Move | Action::RenameMany if list.len() > FULL_LIST_STATE => {
                    self.moved_list_state(&cx, &place_of(line), &list)?;
                }
                Action::Rename | Action::RenameMany | Action::Move => {
                    // Test builds only: hold the full Plan of a list's Undo state, so a test can
                    // tell whether a poll makes it (planning AY 4).
                    crate::safe::failpoint::slow("undo_list_plan");
                    self.reverse_plan(conn, &cx, &place_of(line), line.seq, action, &list, false)?;
                }
                // A list asks often: the cheap answer (planning AE MUST 4); the press asks all.
                // An upload is undone as a copy is (03 section 7, group 3 T5).
                Action::Copy | Action::Upload if place_of(line) == "archive" => {
                    self.copy_list_state(&cx, &list)?;
                }
                // A copy or upload onto a drive: never read as Archive paths (T8).
                Action::Copy | Action::Upload => {
                    self.drive_copy_made_checks(&cx, &place_of(line), line, &list)?;
                }
                _ if place_of(line) != "archive" => {
                    self.made_still_there(&cx, &place_of(line), &list)?;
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

    /// An Undo on a drive is for the very drive the line is about, never for its clone.
    fn line_drives(&self, line: &Line) -> Result<()> {
        use crate::drives::{change, mark};
        for key in history::drives_in(&line.detail) {
            change::answers(&self.config)?;
            if change::part_now(&self.config, &key, change::FRESH).is_ok()
                && !mark::key_is_of(line.detail[history::DRIVE_MARKS].get(&key), &key)
            {
                return Err(refused(
                    "TidyDrive cannot be sure that the drive plugged in now is the one this change was made on: a copy of a drive can look the same. Nothing was changed.",
                ));
            }
        }
        Ok(())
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
        // The Archive's changes, and a drive's (T8, brief 18 l); never a Safe Bin's.
        let place = place_of(line);
        let drive_line = matches!(Place::parse(&place), Some(Place::Drive(_)));
        if place != "archive" && !drive_line {
            return Err(refused(
                "Only changes in the Archive and on drives can be undone in this version.",
            ));
        }
        if drive_line
            && !matches!(
                action,
                Action::Rename
                    | Action::RenameMany
                    | Action::Move
                    | Action::NewFolder
                    | Action::NewFile
                    | Action::Copy
                    | Action::Upload
            )
        {
            return Err(refused(
                "This change on a drive cannot be undone in this version. Nothing was changed.",
            ));
        }
        let mut list = items(line)?;
        if list.is_empty() {
            return Err(refused(if line.detail.get("tooMany").is_some() {
                "This copy made too many things in folders that were there before to undo in one step. Move them to the Safe Bin with Delete, a folder at a time."
            } else {
                "Nothing was made, so there is nothing to undo."
            }));
        }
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

    /// The cheap Undo state of a big move or Rename many, for a list: each thing still where
    /// the action left it and the very same thing (device and inode; a file's size and
    /// modified time), open to change, in the words of the full check (`reverse_plan`).
    fn moved_list_state(&self, cx: &Ctx, place: &str, list: &[Item]) -> Result<()> {
        for item in list {
            // Under a button nobody pressed, the reason is enough: no "Nothing was changed."
            // (UI review of round 2, NIT 9; group 3 T7).
            let gone = || not_as_left(item, false);
            let tc = self.still_there(cx, place, item, gone)?;
            if item.kind != Kind::Folder
                && (Some(tc.stat.size), Some(tc.stat.mtime_ns)) != (item.size, item.mtime)
            {
                return Err(gone());
            }
        }
        Ok(())
    }

    /// The thing an action made or left at `item.to`: still there, the very same thing (its
    /// kind, device and inode) and open to change; `gone()` when it is not there or not the
    /// same. The callers compare a file's size and modified time in their own words. One check
    /// for a move's Undo state, a made thing's Undo and a copy's Undo (code review of round 2,
    /// NIT 2; group 3 T7).
    pub(super) fn still_there(
        &self,
        cx: &Ctx,
        place: &str,
        item: &Item,
        gone: impl Fn() -> anyhow::Error,
    ) -> Result<refs::ToChange> {
        let names = item.to.split(|b| *b == b'/').map(<[u8]>::to_vec).collect();
        let place = Place::parse(place).unwrap_or(Place::Archive);
        let r = Ref::Rel {
            place: place.clone(),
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
            return Err(refused(match place {
                Place::Drive(_) => crate::drives::change::ALLOW_FIRST.to_string(),
                _ => format!(
                    "{} is mounted read-only, so nothing can be changed.",
                    self.config.root.name
                ),
            }));
        }
        // On a drive, the thing is opened under the drive's lock, as every change does.
        let _drive = match &place {
            Place::Drive(key) => Some(crate::drives::change::begin(
                &self.config,
                key,
                crate::drives::change::FRESH,
                Some(open.dev),
            )?),
            _ => None,
        };
        let tc = refs::open_to_change(self, &open)?;
        if tc.stat.kind != item.kind || (tc.stat.dev, tc.stat.ino) != (item.dev, item.ino) {
            return Err(gone());
        }
        Ok(tc)
    }

    /// The reverse of a rename or a move, as a Plan of its own made with every check of an
    /// action; kept as a Plan row when `keep`. Each thing must still be the very thing the
    /// action left (device and inode; a file's size and modified time).
    #[allow(clippy::too_many_arguments)]
    fn reverse_plan(
        &self,
        conn: &Connection,
        cx: &Ctx,
        place: &str,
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
        let mut back_to = parent(froms[0]).to_vec();
        // A move that kept the layout (T1b-2): each thing goes back into its own folder, below
        // the folder that holds them all.
        let mut layout: Vec<Vec<u8>> = Vec::new();
        if froms.iter().any(|f| parent(f) != back_to.as_slice()) {
            if action != Action::Move {
                return Err(refused(
                    "These things came from different folders; put them back one by one.",
                ));
            }
            for f in &froms {
                while !crate::paths::within(parent(f), &back_to) {
                    back_to = parent(&back_to).to_vec();
                }
            }
            layout = froms
                .iter()
                .map(|f| {
                    let up = parent(f);
                    if back_to.is_empty() {
                        up.to_vec()
                    } else {
                        up.get(back_to.len() + 1..).unwrap_or_default().to_vec()
                    }
                })
                .collect();
        }
        let req = Request {
            action,
            things: list.iter().map(|i| rel_at(place, &i.to)).collect(),
            to: (action == Action::Move).then(|| rel_at(place, &back_to)),
            name: (action == Action::Rename).then(|| hex::encode(last(froms[0]))),
            days: None,
            pick: None,
            taken: None,
            rest_of: None,
            undo_of: Some(seq),
            names: if matches!(action, Action::Move | Action::RenameMany) {
                froms.iter().map(|f| last(f).to_vec()).collect()
            } else {
                Vec::new()
            },
            new_names: Vec::new(),
            layout,
            files: Vec::new(),
        };
        let gone = |i: &Item| not_as_left(i, true);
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
    /// an empty file), by its History line; then the delete's Plan of it (`Ask::Things`) with
    /// every check of a delete. Gives that Plan, not kept.
    fn made_checks(&self, conn: &Connection, cx: &Ctx, list: &[Item]) -> Result<PlanBody> {
        for item in list {
            let gone = || {
                refused(format!(
                    "{} is not where it was made any more. Nothing was changed.",
                    said(&item.to)
                ))
            };
            let tc = self.still_there(cx, "archive", item, gone)?;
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
        }
        // The delete of what was made, as any delete: marks, in use, the overlap rule, rulings
        // S and T. A new folder or file has no checked copy, so it goes as an only copy.
        let wires: Vec<RefWire> = list.iter().map(|i| rel(&i.to)).collect();
        self.things_body(
            conn,
            &cx.seen.who,
            &wires,
            self.config.safety.default_retention_days,
        )
    }

    /// Undoes a file action from its History line (`POST /api/files/undo`). Gives the words
    /// for the person.
    pub fn undo_action(&self, conn: &Connection, who: &Who, seq: i64) -> Result<String> {
        self.undo_or_job(conn, who, seq).map(|(text, _)| text)
    }

    /// As `undo_action`; the Undo of a big move runs as a move job (T1b-2), whose id is given
    /// for the caller to hand to the worker.
    pub fn undo_or_job(
        &self,
        conn: &Connection,
        who: &Who,
        seq: i64,
    ) -> Result<(String, Option<i64>)> {
        let Some(line) = history::one(conn, seq)? else {
            return Err(refused("There is no such line in History."));
        };
        let done = undone_map(conn)?;
        let (action, list) = self.undo_items(who, &line, &done)?;
        self.line_drives(&line)?;
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        // A move between a drive and the Archive (T8): originals back, copies to the bin.
        if line.kind == super::move_across::MOVED_ACROSS {
            return self.undo_across(conn, who, &cx, &line, &list);
        }
        match action {
            Action::Rename | Action::RenameMany | Action::Move => {
                let (id, plan) =
                    self.reverse_plan(conn, &cx, &place_of(&line), seq, action, &list, true)?;
                match self.run_files(conn, &cx, id, &plan.button, None)? {
                    Ran::Done { text, .. } => Ok((text, None)),
                    Ran::Job(job) => Ok((
                        format!(
                            "The Undo moves {} back as a job; History says when it is done.",
                            count(plan.things.len() as i64, "thing", "things")
                        ),
                        Some(job),
                    )),
                }
            }
            // What the copy made goes by the delete's Plan and run, as a new folder does: the
            // keeper rule decides extra or only copy, and its History line names this line.
            // (Only the Archive's: a copy or upload onto a drive is undone by the drive's
            // branch below, never read as Archive paths.)
            Action::Copy | Action::Upload if place_of(&line) == "archive" => {
                let Some(lock) = self.try_lock()? else {
                    return Err(refused(self.busy_words()));
                };
                let _holding = self.holding("the Undo");
                // Checked again under the lock, then the delete's run.
                let body = self.copy_made_checks(conn, &cx, &line, &list)?;
                // What was undone, after "undid": a copy says so (planning AE SHOULD 5).
                let of = UndoOf {
                    seq,
                    what: format!(
                        "the {} of {}",
                        if action == Action::Upload {
                            "upload"
                        } else {
                            "copy"
                        },
                        self.made_words(&list)
                    ),
                };
                let said = self.undo_by_delete(&lock, conn, who, &of, &list, body)?;
                self.changed_now();
                Ok((said, None))
            }
            // Something made on a drive goes to the drive's own Safe Bin, by the delete job.
            _ if place_of(&line) != "archive" => {
                let place = place_of(&line);
                if matches!(action, Action::Copy | Action::Upload) {
                    self.drive_copy_made_checks(&cx, &place, &line, &list)?;
                } else {
                    self.made_still_there(&cx, &place, &list)?;
                }
                let wires: Vec<RefWire> = list.iter().map(|i| rel_at(&place, &i.to)).collect();
                let plan = self.drive_delete_plan(conn, who, &wires, false, manifest::NEVER)?;
                let word = plan["id"].as_str().unwrap_or_default().to_string();
                self.mark_drive_undo(conn, &word, seq)?;
                let (job, _) = self.drive_delete_press(
                    conn,
                    who,
                    &word,
                    plan["button"].as_str().unwrap_or(""),
                    super::plan::TYPED,
                )?;
                Ok((
                    format!(
                        "The Undo moves {} to the drive's Safe Bin as a job; History says when it is done.",
                        self.made_words(&list)
                    ),
                    Some(job),
                ))
            }
            _ => {
                let Some(lock) = self.try_lock()? else {
                    return Err(refused(self.busy_words()));
                };
                let _holding = self.holding("the Undo");
                // Checked again under the lock, then the delete's run.
                let body = self.made_checks(conn, &cx, &list)?;
                // Its one History line is the Safe Bin move's, in Undo's words, naming this line
                // (`undone_map` reads it).
                let of = UndoOf {
                    seq,
                    what: format!("making {}", self.made_words(&list)),
                };
                let said = self.undo_by_delete(&lock, conn, who, &of, &list, body)?;
                self.changed_now();
                Ok((said, None))
            }
        }
    }

    /// What an action made on a drive is still there as it was made: an empty folder, a file
    /// of the size and time it had (brief 18 l: Undo is refused when the drive holds something
    /// Undo did not make).
    fn made_still_there(&self, cx: &Ctx, place: &str, list: &[Item]) -> Result<()> {
        for item in list {
            let gone = || {
                refused(format!(
                    "{} is not where it was made any more. Nothing was changed.",
                    said(&item.to)
                ))
            };
            let tc = self.still_there(cx, place, item, gone)?;
            if item.kind == Kind::File && Some(tc.stat.size) != item.size {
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
        }
        Ok(())
    }

    pub(super) fn made_words(&self, list: &[Item]) -> String {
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

    /// A new folder or file goes to the Safe Bin by the delete's Plan (`made_checks`) and its
    /// run, under the lock already held; it is an only copy there, kept until it is deleted by
    /// hand. The run's History line marks it as the Undo of line `of.seq`, from here only. A Plan
    /// the run refuses is closed at once (design review 3a NIT 13).
    pub(super) fn undo_by_delete(
        &self,
        lock: &Lock,
        conn: &Connection,
        who: &Who,
        of: &UndoOf,
        list: &[Item],
        body: PlanBody,
    ) -> Result<String> {
        let button = body.button.clone();
        let mut body = body;
        body.undo_of = Some(of.seq);
        body.undo_what = of.what.clone();
        let plan = self.store_plan(conn, body)?;
        let close = || {
            conn.execute(
                "UPDATE cleanup_plans SET state='refused' WHERE id=?1 AND state IN ('open','running')",
                [&plan.id],
            )
        };
        reindex::want_parents(conn, list.iter().map(|i| i.to.as_slice()))?;
        let out = match self.run_undo_locked(lock, conn, who, &plan.id, &button, of) {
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
        // Planning AX 5: only what went is said to be in the Safe Bin.
        if !out.skipped.is_empty() || out.stopped.is_some() {
            let why = out.skipped.first().cloned().unwrap_or_default();
            return Ok(format!(
                "Undone in part: {} of {} went to the Safe Bin; Put back brings {} back. {why} What stayed can be undone again.",
                out.moved_items,
                count(list.len() as i64, "thing", "things"),
                if out.moved_items == 1 { "it" } else { "them" }
            ));
        }
        Ok(format!(
            "Undone: {} is in the Safe Bin. Put back brings it back.",
            self.made_words(list)
        ))
    }
}

/// "<thing> is not as the action left it any more, so Undo would not put back what was there."
/// One sentence for the press and the list (code review of round 2, NIT 2); the press says
/// "Nothing was changed." too, the list does not (UI review of round 2, NIT 9; group 3 T7).
pub(super) fn not_as_left(item: &Item, pressed: bool) -> anyhow::Error {
    refused(format!(
        "{} is not as the action left it any more, so Undo would not put back what was there.{}",
        said(&item.to),
        if pressed { " Nothing was changed." } else { "" }
    ))
}
