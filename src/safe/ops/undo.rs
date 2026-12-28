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
use super::new_number::{mount_word, numbers_change, same_mount, same_numbers};
use super::plan::{Ran, RefWire, Request};
use super::refs::{self, said};
use crate::access::Seen;
use crate::drives::bin::Times;
use crate::drives::change;
use crate::paths::last_name as last;
use crate::places::{self, Ctx, Need, Place, Ref};
use crate::safe::disk::{Kind, Stat};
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

/// The mount each drive is on now, asked once for a page of History lines.
type Mounts = std::cell::RefCell<HashMap<String, Result<Option<String>, String>>>;

/// How the things of a line on a drive are known again (`same_on_drive`).
pub(super) struct OnDrive {
    pub(super) times: Times,
    /// The mount it is on now (`mount_word`): asked only where the numbers hold no longer than it.
    mount: Option<String>,
}

pub const UNDONE_ALREADY: &str = "This was undone already.";

/// One thing of the line, as the action left it.
#[derive(Clone)]
pub(super) struct Item {
    pub(super) from: Option<Vec<u8>>,
    pub(super) to: Vec<u8>,
    pub(super) kind: Kind,
    pub(super) dev: i64,
    pub(super) ino: i64,
    pub(super) size: Option<i64>,
    pub(super) mtime: Option<i64>,
    /// `Done::mount`.
    mount: Option<String>,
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
                mount: (v.get("mount").and_then(Value::as_str)).map(str::to_string),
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

/// Said for a line that is not there, and for another person's.
const NO_LINE: &str = "There is no such line in History.";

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
        let view = std::cell::OnceCell::new();
        let mounts = Mounts::default();
        lines
            .iter()
            .map(|line| {
                if !offers_undo(line) {
                    return None;
                }
                Some(self.one_undo_state(conn, who, line, done, &view, &mounts))
            })
            .collect()
    }

    fn one_undo_state(
        &self,
        conn: &Connection,
        who: &Who,
        line: &Line,
        done: &Undone,
        view: &std::cell::OnceCell<Option<(Seen, i64)>>,
        mounts: &Mounts,
    ) -> UndoState {
        let out = (|| -> Result<()> {
            let (action, list) = self.undo_items(conn, who, line, done)?;
            self.line_drives(line)?;
            let Some((seen, root_id)) = view.get_or_init(|| self.seen_for(conn, who).ok()) else {
                return Err(anyhow::anyhow!("the person's view cannot be read"));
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
                    self.moved_list_state(&cx, line, &list)?;
                }
                Action::Rename | Action::RenameMany | Action::Move => {
                    // Test builds only: hold the full Plan of a list's Undo state, so a test can
                    // tell whether a poll makes it (planning AY 4).
                    crate::safe::failpoint::slow("undo_list_plan");
                    self.reverse_plan(conn, &cx, line, action, &list, mounts, false)?;
                }
                // A list asks often: the cheap answer (planning AE MUST 4); the press asks all.
                // An upload is undone as a copy is (03 section 7, group 3 T5).
                Action::Copy | Action::Upload if place_of(line) == "archive" => {
                    self.copy_list_state(&cx, &list)?;
                }
                // A copy or upload onto a drive: never read as Archive paths (T8).
                Action::Copy | Action::Upload => {
                    self.drive_copy_made_checks(&cx, &place_of(line), line, &list, false)?;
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
    fn undo_items(
        &self,
        conn: &Connection,
        who: &Who,
        line: &Line,
        done: &Undone,
    ) -> Result<(Action, Vec<Item>)> {
        // Another person's line answers as one that is not there (T10), before anything of it.
        if !history::is_theirs(conn, who, line)? {
            return Err(refused(NO_LINE));
        }
        if !offers_undo(line) {
            return Err(refused("This line has no Undo."));
        }
        let action = line
            .detail
            .get("action")
            .and_then(Value::as_str)
            .and_then(Action::parse)
            .ok_or_else(|| refused("This line has no Undo."))?;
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
    /// the action left it and the very same thing (`same_thing`), open to change, in the words of
    /// the full check (`reverse_plan`).
    fn moved_list_state(&self, cx: &Ctx, line: &Line, list: &[Item]) -> Result<()> {
        for item in list {
            // Under a button nobody pressed, the reason is enough: no "Nothing was changed."
            // (UI review of round 2, NIT 9; group 3 T7).
            let gone = || not_as_left(item, false);
            let (tc, on) = self.still_there_on(cx, &place_of(line), item, false, gone)?;
            let times = on.as_ref().map(|on| on.times);
            if item.kind != Kind::Folder && !as_written(item, tc.stat.size, tc.stat.mtime_ns, times)
            {
                return Err(gone());
            }
        }
        Ok(())
    }

    /// The thing an action made or left at `item.to`: still there, the very same thing (its
    /// kind, device and inode; in the Archive the inode only, when its number is another one
    /// since a restart: `new_number`; on a drive see `same_on_drive`) and open to change;
    /// `gone()` when it is not there or not the same. The callers compare a file's size and
    /// modified time in their own words, and look at what a folder on a drive holds. One check
    /// for a move's Undo state, a made thing's Undo and a copy's Undo (code review of round 2,
    /// NIT 2; group 3 T7).
    pub(super) fn still_there(
        &self,
        cx: &Ctx,
        place: &str,
        item: &Item,
        gone: impl Fn() -> anyhow::Error,
    ) -> Result<refs::ToChange> {
        Ok(self.still_there_on(cx, place, item, true, gone)?.0)
    }

    /// As `still_there`, with how things are known again on a drive. `content`: the caller looks at
    /// what a folder holds, so a folder on a drive with other numbers is not refused here.
    pub(super) fn still_there_on(
        &self,
        cx: &Ctx,
        place: &str,
        item: &Item,
        content: bool,
        gone: impl Fn() -> anyhow::Error,
    ) -> Result<(refs::ToChange, Option<OnDrive>)> {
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
        let drive = match &place {
            Place::Drive(key) => Some(crate::drives::change::begin(
                &self.config,
                key,
                crate::drives::change::FRESH,
                Some(open.dev),
            )?),
            _ => None,
        };
        let on = drive.as_ref().map(|(_, top)| OnDrive {
            times: top.part.times(),
            mount: mount_word(&top.top),
        });
        let tc = refs::open_to_change(self, &open)?;
        let by_content = content && on.is_some() && item.kind == Kind::Folder;
        if !(by_content && tc.stat.kind == Kind::Folder) {
            // Only a list asks without a look at what a folder holds.
            self.same_thing(item, &tc.stat, on.as_ref(), content, &gone)?;
        }
        Ok((tc, on))
    }

    /// Whether `now`, found at `item.to`, is the thing written down, by its kind and numbers.
    /// `on`: for a drive, how it keeps times and the mount it is on now; None in the Archive.
    fn same_thing(
        &self,
        item: &Item,
        now: &Stat,
        on: Option<&OnDrive>,
        pressed: bool,
        gone: impl Fn() -> anyhow::Error,
    ) -> Result<()> {
        if let Some(on) = on {
            return same_on_drive(item, now, on, pressed, gone);
        }
        if now.kind == item.kind && (now.dev, now.ino) == (item.dev, item.ino) {
            return Ok(());
        }
        let root_dev = self.spot(&Place::Archive)?.dev;
        if item.dev == root_dev {
            return Err(gone());
        }
        if now.kind == item.kind && same_numbers(item.dev, item.ino, now, root_dev) {
            return Ok(());
        }
        Err(refused(format!(
            "{} Nothing was changed.",
            self.new_number_words(&item.to)
        )))
    }

    /// How the times of a line's place compare: None in the Archive (the very same time).
    pub(super) fn times_at(&self, place: &str) -> Result<Option<Times>> {
        match Place::parse(place) {
            Some(Place::Drive(key)) => {
                let part = change::part_now(&self.config, &key, change::FRESH)?;
                Ok(Some(part.times()))
            }
            _ => Ok(None),
        }
    }

    /// How the things of a line at `place` are known again now; None in the Archive.
    fn on_now(&self, place: &str, list: &[Item], mounts: &Mounts) -> Result<Option<OnDrive>> {
        let Some(times) = self.times_at(place)? else {
            return Ok(None);
        };
        let mut on = OnDrive { times, mount: None };
        if numbers_change(times.fs)
            && list.iter().any(|i| i.kind == Kind::Folder)
            && let Some(Place::Drive(key)) = Place::parse(place)
        {
            let asked = mounts.borrow().get(&key).cloned();
            let now = asked.unwrap_or_else(|| {
                let now = change::begin(&self.config, &key, change::FRESH, None)
                    .map(|(_lock, top)| mount_word(&top.top))
                    .map_err(|e| e.to_string());
                mounts.borrow_mut().insert(key, now.clone());
                now
            });
            on.mount = now.map_err(|why| refused(&why))?;
        }
        Ok(Some(on))
    }

    /// The reverse of a rename or a move, as a Plan of its own made with every check of an
    /// action; kept as a Plan row when `keep`. Each thing must still be the very thing the
    /// action left (`same_thing`).
    #[allow(clippy::too_many_arguments)]
    fn reverse_plan(
        &self,
        conn: &Connection,
        cx: &Ctx,
        line: &Line,
        action: Action,
        list: &[Item],
        mounts: &Mounts,
        keep: bool,
    ) -> Result<(i64, super::plan::Plan)> {
        let place = &place_of(line);
        let on = self.on_now(place, list, mounts)?;
        let froms: Vec<&[u8]> = list
            .iter()
            .map(|i| {
                i.from
                    .as_deref()
                    .ok_or_else(|| refused("This line has no Undo."))
            })
            .collect::<Result<_>>()?;
        let back_to = crate::shield::folder_of_all(&froms);
        // A move that kept the layout (T1b-2): each thing goes back into its own folder, below
        // the folder that holds them all.
        let mut layout: Vec<Vec<u8>> = Vec::new();
        if froms.iter().any(|f| parent(f) != back_to.as_slice()) {
            if action != Action::Move {
                return Err(refused(
                    "These things came from different folders; put them back one by one.",
                ));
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
            undo_of: Some(line.seq),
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
                // A thing that is not there any more says so in Undo's own words. When all the
                // things are there, what is gone is the folder they came from.
                if let Some(r) = e.downcast_ref::<Refusal>()
                    && r.text == places::NOT_HERE
                {
                    return Err(match list.iter().find(|i| !is_there(cx, place, i)) {
                        Some(i) => gone(i),
                        None => old_folder_gone(&back_to, list),
                    });
                }
                return Err(e);
            }
        };
        for (i, t) in list.iter().zip(&plan.things) {
            let now = Stat {
                kind: if t.folder { Kind::Folder } else { Kind::File },
                dev: t.dev,
                ino: t.ino,
                size: t.size.unwrap_or(-1),
                mtime_ns: t.mtime_ns.unwrap_or(0),
                ..Default::default()
            };
            self.same_thing(i, &now, on.as_ref(), true, || gone(i))?;
            let times = on.as_ref().map(|on| on.times);
            if i.kind != Kind::Folder && !as_written(i, now.size, now.mtime_ns, times) {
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
        self.things_body_made(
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
            return Err(refused(NO_LINE));
        };
        let done = undone_map(conn)?;
        let (action, list) = self.undo_items(conn, who, &line, &done)?;
        self.line_drives(&line)?;
        let (seen, root_id) = self.seen_for(conn, who)?;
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
                    self.reverse_plan(conn, &cx, &line, action, &list, &Mounts::default(), true)?;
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
                // Under another device number every file is read for its fingerprint: before the
                // lock, which every other change waits for; under it only the facts are compared.
                let read = super::undo_copy::Read::default();
                let root_dev = self.spot(&Place::Archive)?.dev;
                if list.iter().any(|i| i.dev != root_dev) {
                    self.copy_made_checks(conn, &cx, &line, &list, Some(read.clone()))?;
                }
                let Some(lock) = self.try_lock()? else {
                    return Err(refused(super::overlap::hold_words(who, self.busy_words())));
                };
                let _holding = self.holding("the Undo");
                // Checked again under the lock, then the delete's run.
                let body = self.copy_made_checks(conn, &cx, &line, &list, Some(read))?;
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
                    part: false,
                };
                let said = self.undo_by_delete(&lock, conn, who, &of, &list, body)?;
                self.changed_now();
                Ok((said, None))
            }
            // Something made on a drive goes to the drive's own Safe Bin, by the delete job.
            _ if place_of(&line) != "archive" => {
                let place = place_of(&line);
                if matches!(action, Action::Copy | Action::Upload) {
                    self.drive_copy_made_checks(&cx, &place, &line, &list, true)?;
                } else {
                    self.made_still_there(&cx, &place, &list)?;
                }
                let wires: Vec<RefWire> = list.iter().map(|i| rel_at(&place, &i.to)).collect();
                let plan = self.drive_delete_plan(conn, who, &wires, None, manifest::NEVER)?;
                let word = plan["id"].as_str().unwrap_or_default().to_string();
                self.mark_drive_undo(conn, &word, seq, false)?;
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
                    return Err(refused(super::overlap::hold_words(who, self.busy_words())));
                };
                let _holding = self.holding("the Undo");
                // Checked again under the lock, then the delete's run.
                let body = self.made_checks(conn, &cx, &list)?;
                // Its one History line is the Safe Bin move's, in Undo's words, naming this line
                // (`undone_map` reads it).
                let of = UndoOf {
                    seq,
                    what: format!("making {}", self.made_words(&list)),
                    part: false,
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
        let times = self.times_at(place)?;
        for item in list {
            let gone = || {
                refused(format!(
                    "{} is not where it was made any more. Nothing was changed.",
                    said(&item.to)
                ))
            };
            let tc = self.still_there(cx, place, item, gone)?;
            if item.kind == Kind::File && !as_written(item, tc.stat.size, tc.stat.mtime_ns, times) {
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
        if !out.skipped.is_empty() || (out.stopped.is_some() && out.moved_items < list.len() as i64)
        {
            let why = out.skipped.first().cloned().unwrap_or_default();
            return Ok(format!(
                "Undone in part: {} of {} went to the Safe Bin; Put back brings {} back. {why} What stayed can be undone again.",
                out.moved_items,
                count(list.len() as i64, "thing", "things"),
                if out.moved_items == 1 { "it" } else { "them" }
            ));
        }
        Ok(format!(
            "Undone: {} {} in the Safe Bin. Put back brings {} back.",
            self.made_words(list),
            if list.len() == 1 { "is" } else { "are" },
            if list.len() == 1 { "it" } else { "them" }
        ))
    }
}

/// Whether a file has the size and the modified time written down: the very same time in the
/// Archive (None), on a drive as near as it keeps times (`Times::same`).
pub(super) fn as_written(item: &Item, size: i64, mtime: i64, times: Option<Times>) -> bool {
    Some(size) == item.size
        && (item.mtime).is_some_and(|m| times.map_or(m == mtime, |t| t.same(m, mtime)))
}

/// Whether `now`, on a drive, is the thing written down. A drive has another device number after
/// it was taken out and put in again, so that one is never asked for.
///
/// - Most formats (ext4, NTFS, ...) keep the inode: it must be the one written down, and a file
///   has its size and time too. Another inode is another thing.
/// - FAT and exFAT give every file and folder a new inode then, and the old one to something else.
///   A file is known by its place, size and time; before a copy goes to the Safe Bin its
///   fingerprint is compared as well (`undo_copy`), and a name put back takes nothing away. A
///   folder is known by its numbers, but only on the very mount they are from (`mount`); else
///   nothing shows that it is the same one, so it is refused, and the words say just that.
fn same_on_drive(
    item: &Item,
    now: &Stat,
    on: &OnDrive,
    pressed: bool,
    gone: impl Fn() -> anyhow::Error,
) -> Result<()> {
    if now.kind != item.kind {
        return Err(gone());
    }
    let folder = item.kind == Kind::Folder;
    let written = || as_written(item, now.size, now.mtime_ns, Some(on.times));
    if !numbers_change(on.times.fs) {
        let same = now.ino == item.ino && (folder || written());
        return if same { Ok(()) } else { Err(gone()) };
    }
    if folder {
        let numbers = (now.dev, now.ino) == (item.dev, item.ino);
        if numbers && same_mount(item.mount.as_deref(), on.mount.as_deref()) {
            return Ok(());
        }
        return Err(folder_not_sure(item, pressed));
    }
    if !written() {
        return Err(gone());
    }
    Ok(())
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

/// Whether something stands where the action left this thing.
fn is_there(cx: &Ctx, place: &str, item: &Item) -> bool {
    let r = Ref::Rel {
        place: Place::parse(place).unwrap_or(Place::Archive),
        names: item.to.split(|b| *b == b'/').map(<[u8]>::to_vec).collect(),
    };
    match places::resolve(cx, &r, Need::Change) {
        Ok(_) => true,
        Err(e) => !matches!(e.downcast_ref::<Refusal>(), Some(r) if r.text == places::NOT_HERE),
    }
}

/// The words when the things are where the action left them, and the folder they came from is
/// not there any more.
fn old_folder_gone(folder: &[u8], list: &[Item]) -> anyhow::Error {
    let (whose, them) = match list {
        [one] => (said(&one.to), "it"),
        _ => ("the things".to_string(), "them"),
    };
    refused(format!(
        "The folder {} is not there any more, and {whose} came from it, so Undo cannot put {them} back. Nothing was changed.",
        said(folder)
    ))
}

/// The words for a renamed or moved folder on a drive that nothing sure tells from another one:
/// the drive was opened again since, or FAT gave the folder another number meanwhile.
fn folder_not_sure(item: &Item, pressed: bool) -> anyhow::Error {
    refused(format!(
        "TidyDrive cannot be sure that {} is still the same folder: the drive may have been closed or unplugged since then. Rename it or move it back yourself.{}",
        said(&item.to),
        if pressed { " Nothing was changed." } else { "" }
    ))
}
