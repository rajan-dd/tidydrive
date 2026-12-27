//! Move as a job (T1b-2; file 17 T1 "Move as a job (renames; lifts INSTANT_MOST)"; planning
//! AQ): a move inside the Archive of more than an instant one takes runs on the worker, thing
//! by thing, with progress and Stop.
//!
//! - Every rename is the no-replace rename of disk.rs (`rename_new`). A name taken at the run
//!   follows the person's answer (`taken`): a file left out when they chose so, else the next
//!   free name. Nothing is ever replaced (AQ 1).
//! - The job holds its things and its target from the press (the overlap rule reads busy file
//!   jobs). At its start, under the engine lock, every check of the Plan runs again: the things
//!   and the target are the very ones of the Plan, the hidden-folder and people's-folder rules,
//!   protected and left alone, a file open for writing, the target not inside a thing that
//!   moves, nothing into a folder left alone (AQ 2).
//! - Each move is written in the job's journal before (`moving`) and after (`moved`); a restart
//!   goes on at the step it was on, and a `moving` whose thing is at its new name, by device
//!   and inode, is taken as moved. Stop is looked at before every thing: what moved stays
//!   moved; the one History line says how many went and how many stayed, and its Undo moves
//!   back exactly those (AQ 4). The job's end looks at the disk the same way, so a rename done
//!   and not yet written as done (a kill while Stop was asked, a record that could not be
//!   written) is counted as moved, with its records (planning AW, safety MUST 1).
//! - An Undo that runs as a job puts each thing back under its OLD name. Every old name is
//!   looked at before anything moves, at the start and again at the moves: one that is taken
//!   refuses the whole Undo in words that name it, and nothing moves; a name taken later, in
//!   the middle, leaves that thing where it is. A name is never numbered (planning AW, safety
//!   MUST 2), as for the instant Undo (`move_into`).
//! - At each move, under the lock: a name that differs from the Plan's is asked of the rules
//!   of hidden folders again (a different answer: the thing stays, CHANGED_SINCE), and the
//!   folder it goes into is asked again whether it is left alone, by the marks as they are then
//!   (planning AX 4).

use super::guard::{CHANGED_SINCE, Rules, free_name};
use super::instant::{
    ACTION_ID, Done, after_rename, names_in, plain, same_place_move_allowed, writes_into,
};
use super::job::StopAsked;
use super::new_number::same_numbers;
use super::plan::{FileTaken, Plan};
use super::refs::said;
use super::{FileJob, State, Step};
use crate::db::name_key;
use crate::gate::{Gate, Stopped};
use crate::paths::join;
use crate::paths::last_name as last;
use crate::places::Ctx;
use crate::safe::disk::Kind;
use crate::safe::{Engine, Refusal, count, lossy, reindex};
use crate::shield::parent;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// Whether a file job is a move inside one place (the Archive), which this job does. A move
/// between places is not a job of this version.
pub fn is_inside_one_place(job: &FileJob) -> bool {
    job.place_from == job.place_to && job.place_from == "archive"
}

/// In a `moved` line: the index could not follow this one at once.
const DOUBT: &str = "doubt";

/// What the journal says so far: the things moved (by their number in the Plan), with the
/// path each arrived at, and those left where they were, with why.
#[derive(Default)]
struct Sofar {
    moved: HashMap<usize, Vec<u8>>,
    left: Vec<(usize, String)>,
    /// A move begun and not written as done: the number and the path it was to get.
    pending: Vec<(usize, Vec<u8>)>,
    /// Things moved whose place in the index could not be put right at once.
    doubts: i64,
}

fn sofar(lines: &[Value]) -> Sofar {
    let mut s = Sofar::default();
    let mut moving: HashMap<usize, Vec<u8>> = HashMap::new();
    for l in lines {
        if let Some(n) = l.get("moving").and_then(Value::as_u64) {
            // The path it was to get is `to`: the journal writes its own time as `at`, so a
            // path written as `at` was lost under it (found by the test of planning AW).
            let name = l["to"]
                .as_str()
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_default();
            moving.insert(n as usize, name);
        }
        if let Some(n) = l.get("moved").and_then(Value::as_u64) {
            let to = l["to"]
                .as_str()
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_default();
            moving.remove(&(n as usize));
            s.moved.insert(n as usize, to);
            s.doubts += i64::from(l.get(DOUBT).is_some());
        }
        if let Some(n) = l.get("left").and_then(Value::as_u64) {
            moving.remove(&(n as usize));
            s.left.push((
                n as usize,
                l["why"].as_str().unwrap_or_default().to_string(),
            ));
        }
    }
    s.pending = moving.into_iter().collect();
    s.pending.sort();
    s
}

/// A folder things go into, with its names (in any capitals: `keys`).
struct Dest {
    dir: crate::safe::disk::Folder,
    path: Vec<u8>,
    names: Vec<Vec<u8>>,
    keys: HashSet<String>,
}

impl Dest {
    fn of(dir: crate::safe::disk::Folder, path: Vec<u8>) -> Result<Dest> {
        let names = names_in(&dir)?;
        let keys = names.iter().map(|n| name_key(n)).collect();
        Ok(Dest {
            dir,
            path,
            names,
            keys,
        })
    }
}

/// A folder the job made or began to make, from its journal: its device and inode once it got
/// its name, and the part-name it was made under with that folder's device and inode.
#[derive(Default, Clone)]
struct Made {
    made: Option<(i64, i64)>,
    part: Option<(Vec<u8>, i64, i64)>,
}

fn made_folders(lines: &[Value]) -> HashMap<Vec<u8>, Made> {
    let mut out: HashMap<Vec<u8>, Made> = HashMap::new();
    for l in lines {
        if let Some(p) = l.get("making_folder").and_then(Value::as_str)
            && let Ok(p) = hex::decode(p)
        {
            let e = out.entry(p).or_default();
            if let (Some(part), Some(dev), Some(ino)) = (
                l.get("part")
                    .and_then(Value::as_str)
                    .and_then(|h| hex::decode(h).ok()),
                l["dev"].as_i64(),
                l["ino"].as_i64(),
            ) {
                e.part = Some((part, dev, ino));
            }
        }
        if let Some(p) = l.get("folder").and_then(Value::as_str)
            && let Ok(p) = hex::decode(p)
        {
            out.entry(p).or_default().made = Some((
                l["dev"].as_i64().unwrap_or(0),
                l["ino"].as_i64().unwrap_or(0),
            ));
        }
    }
    out
}

/// The old names an Undo's Plan gives back, one per thing; empty for a move that is not an
/// Undo.
fn old_names(plan: &Plan) -> Result<Vec<Vec<u8>>> {
    plan.names
        .iter()
        .map(|h| hex::decode(h).map_err(|_| refused("That name cannot be read.")))
        .collect()
}

/// The first sentence of CHANGED_SINCE, as the reason a thing stayed.
fn changed_since() -> String {
    CHANGED_SINCE
        .split_once(". ")
        .map_or(CHANGED_SINCE, |(a, _)| a)
        .to_string()
}

impl Engine {
    fn move_note(&self, id: i64, line: Value) -> Result<()> {
        self.files_journal().add(id, line, self.now())
    }

    /// An Undo (planning AW, safety MUST 2): every old name must be free where it goes back,
    /// or the whole Undo is refused in words that name it, and nothing moves; as the instant
    /// Undo (`move_into`). A folder of the layout that is not there yet is made, so its names
    /// are free.
    fn old_names_free(&self, root: &crate::safe::disk::Folder, plan: &Plan) -> Result<()> {
        if plan.names.is_empty() {
            return Ok(());
        }
        for (_, to, place) in super::overlap::arrivals(plan) {
            if place != "archive" {
                continue;
            }
            let (above, name) = crate::safe::verify::split(&to);
            let Ok(dir) = root.open_names(&above) else {
                continue;
            };
            let names = names_in(&dir)?;
            crate::places::taken_name(&names, &name, None).map_err(|r| {
                refused(format!(
                    "{} It cannot go back; nothing was changed.",
                    r.text
                ))
            })?;
        }
        Ok(())
    }

    /// A move begun and not written as done (`pending`): done when the thing is at its new
    /// name, by device and inode, and not at its old one; then its records follow and it gets
    /// its `moved` line now. Else it was not done. Nothing is changed on the disk.
    fn settle_pending(
        &self,
        conn: &Connection,
        id: i64,
        plan: &Plan,
        root: &crate::safe::disk::Folder,
        s: &mut Sofar,
    ) -> Result<()> {
        if s.pending.is_empty() {
            return Ok(());
        }
        let root_dev = self.spot(&crate::places::Place::Archive)?.dev;
        for (n, at) in std::mem::take(&mut s.pending) {
            let Some(t) = plan.things.get(n) else {
                continue;
            };
            let from = t.path_bytes();
            // Under another device number since a restart: by the inode, and a file's size and
            // time too (`new_number`).
            let is_it = |path: &[u8]| {
                crate::safe::verify::find(root, path).is_ok_and(|f| {
                    let st = &f.stat;
                    same_numbers(t.dev, t.ino, st, root_dev)
                        && (t.dev == st.dev
                            || t.folder
                            || (Some(st.size), Some(st.mtime_ns)) == (t.size, t.mtime_ns))
                })
            };
            if !is_it(&from) && is_it(&at) {
                let followed = self.record_rename(conn, &from, &at, None, None, None);
                self.moved_note(id, n, &at, &followed)?;
                s.doubts += i64::from(matches!(followed, Ok(Some(_))));
                s.moved.insert(n, at);
                followed?;
            }
        }
        Ok(())
    }

    /// The `moved` line of one thing, with the doubt when the index could not follow it.
    fn moved_note(
        &self,
        id: i64,
        n: usize,
        at: &[u8],
        followed: &Result<Option<anyhow::Error>>,
    ) -> Result<()> {
        let mut line = json!({"moved": n, "to": hex::encode(at)});
        if matches!(followed, Ok(Some(_))) {
            line[DOUBT] = json!(true);
        }
        self.move_note(id, line)
    }

    pub(super) fn move_job_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &crate::safe::Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        let plan: Plan = serde_json::from_value(job.body.clone())
            .map_err(|e| anyhow!("the Plan of this job cannot be read: {e}"))?;
        match step {
            Step::Count => self.move_checks(conn, who, job, &plan),
            Step::Snapshot => {
                let point = self.ensure_restore_point(conn)?;
                self.move_note(job.id, json!({"restorePoint": point}))
            }
            Step::Copy => self.move_things(conn, gate, who, job, &plan),
            _ => Ok(()),
        }
    }

    /// AQ 2: at its start, under the engine lock, every check of the Plan again.
    fn move_checks(
        &self,
        conn: &Connection,
        who: &crate::safe::Who,
        job: &FileJob,
        plan: &Plan,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return Err(refused(format!(
                "{} is mounted read-only, so nothing can be moved.",
                self.config.root.name
            )));
        }
        let (seen, root_id) = self.seen_for(conn, who)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let found = self.found_again(&cx, plan)?;
        self.checked_again(conn, &cx, job.id, plan)?;
        let to = found
            .to
            .as_ref()
            .ok_or_else(|| refused(super::refs::PICK_FOLDER))?;
        let shield = crate::shield::Shield::load(conn, &self.config.root)?;
        writes_into(&shield, &to.path)?;
        // With a layout, the folders below the target too (planning AS MUST 1).
        for f in super::overlap::arrival_folders(plan) {
            writes_into(&shield, &f)?;
        }
        for thing in &found.things {
            same_place_move_allowed(&thing.path, &to.path)?;
            let tc = super::refs::open_to_change(self, thing)?;
            self.may_take(conn, &cx, &shield, thing, &tc)?;
        }
        self.old_names_free(&root, plan)?;
        self.move_note(job.id, json!({"checked": found.things.len()}))
    }

    /// The renames, one thing at a time, each written down before and after.
    fn move_things(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &crate::safe::Who,
        job: &FileJob,
        plan: &Plan,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let root = self.root()?;
        let to = plan
            .to
            .as_ref()
            .ok_or_else(|| refused(super::refs::PICK_FOLDER))?;
        let to_path = to.path_bytes();
        let target = crate::safe::verify::find(&root, &to_path)
            .ok()
            .filter(|f| (f.stat.dev, f.stat.ino) == (to.dev, to.ino) && f.stat.kind == Kind::Folder)
            .and_then(|f| f.parent.open(&f.name).ok())
            .or_else(|| {
                (to_path.is_empty())
                    .then(|| root.open_self().ok())
                    .flatten()
            })
            .ok_or_else(|| {
                refused(format!(
                    "{} is not the folder of the Plan any more. Nothing more was moved.",
                    said(&to_path)
                ))
            })?;
        super::copy::into_saved(conn, &crate::places::Place::Archive, &root, &to_path)?;
        let from: Vec<Vec<u8>> = plan.things.iter().map(|t| t.path_bytes()).collect();
        reindex::want_parents(conn, from.iter().map(Vec::as_slice))?;
        reindex::want(conn, &[(&to_path, false)])?;
        let mut s = sofar(&self.files_journal().lines(job.id));
        // A move begun before a restart: done when the thing is at its new name, by device and
        // inode; else it was not done and is done now.
        let fresh = s.moved.is_empty() && s.pending.is_empty() && s.left.is_empty();
        self.settle_pending(conn, job.id, plan, &root, &mut s)?;
        // An Undo: its old names, looked at again before the first move (the lock was let go
        // since the checks). After a part of it moved, a name taken leaves only that thing.
        let olds = old_names(plan)?;
        if fresh {
            self.old_names_free(&root, plan)?;
        }
        // Where things go: the target, and for a move that keeps the layout the folders below
        // it, found or made as needed (AQ 3), each with its names.
        let mut dests: HashMap<Vec<u8>, Dest> = HashMap::new();
        dests.insert(Vec::new(), Dest::of(target, to_path.clone())?);
        let made = made_folders(&self.files_journal().lines(job.id));
        let left_done: HashSet<usize> = s.left.iter().map(|l| l.0).collect();
        // Planning AS SHOULD 5: the lock was let go between the checks and now (and a restart
        // goes on here), so each thing is asked again at its move whether it may be taken, by
        // the marks as they are then (read again when they change).
        let (seen, root_id) = self.seen_for(conn, who)?;
        let mut shield_at = crate::marks::version(conn)?;
        let mut shield = crate::shield::Shield::load(conn, &self.config.root)?;
        let mut rules = Rules::load(conn)?;
        let mut last_count = std::time::Instant::now();
        // What stayed so far, counted here, so the counts never read the journal again
        // (planning AS MUST 3).
        let stayed = std::cell::Cell::new(s.left.len());
        for (n, t) in plan.things.iter().enumerate() {
            if s.moved.contains_key(&n) || left_done.contains(&n) {
                continue;
            }
            if gate.stopping() {
                return Err(Stopped.into());
            }
            if super::stop_asked(conn, job.id)? {
                return Err(StopAsked.into());
            }
            let from = t.path_bytes();
            // The person as they are now, for each thing (T10), and what settings name.
            if !who.is_owner() {
                rules = Rules::load(conn)?;
            }
            let into = match plan.layout.get(n) {
                Some(rel) => join(&to_path, &hex::decode(rel)?),
                None => to_path.clone(),
            };
            let now = self.still_may(conn, who, &from, &into, true)?;
            let cx = Ctx {
                conn,
                config: &self.config,
                root_id,
                seen: now.as_ref().unwrap_or(&seen),
            };
            let left = |why: String| -> Result<()> {
                self.move_note(job.id, json!({"left": n, "why": why}))?;
                stayed.set(stayed.get() + 1);
                Ok(())
            };
            let found = match crate::safe::verify::find(&root, &from) {
                Ok(f) if (f.stat.dev, f.stat.ino) == (t.dev, t.ino) => f,
                Ok(_) => {
                    left("it was replaced by something else".into())?;
                    continue;
                }
                Err(_) => {
                    left("it is not there any more".into())?;
                    continue;
                }
            };
            let now = crate::marks::version(conn)?;
            if now != shield_at {
                shield = crate::shield::Shield::load(conn, &self.config.root)?;
                rules = Rules::load(conn)?;
                shield_at = now;
            }
            if let Err(e) = self.may_take_at(
                conn,
                &cx,
                &shield,
                &from,
                &found.parent,
                &found.name,
                &found.stat,
            ) {
                match e.downcast::<crate::safe::Refusal>() {
                    Ok(r) => {
                        left(r.text)?;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            let rel = plan
                .layout
                .get(n)
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_default();
            if let Err(why) = self.dest_for(conn, job.id, &root, &mut dests, &made, &rel, &from) {
                left(why)?;
                continue;
            }
            let Dest {
                dir: target,
                path: dest_path,
                names,
                keys,
            } = dests.get_mut(&rel).expect("made just now");
            // AX 4: the folder it goes into, asked again at its move (left alone since?).
            if let Err(e) = writes_into(&shield, dest_path) {
                match e.downcast::<crate::safe::Refusal>() {
                    Ok(r) => {
                        left(r.text)?;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            let folder = found.stat.kind == Kind::Folder;
            let own = last(&from).to_vec();
            let old = olds.get(n).cloned();
            let planned = old.clone().unwrap_or_else(|| {
                plan.arrive_as
                    .get(n)
                    .and_then(|h| hex::decode(h).ok())
                    .unwrap_or_else(|| own.clone())
            });
            let old_taken = |name: &[u8]| {
                format!(
                    "its old name {} is taken there now, so it cannot go back",
                    super::instant::quoted(name)
                )
            };
            let may = |n: &[u8]| super::guard::may_land(&cx, &from, &join(dest_path, n)).is_ok();
            let mut name = planned.clone();
            if keys.contains(&name_key(&name)) {
                if old.is_some() {
                    left(old_taken(&name))?;
                    continue;
                }
                if !folder && plan.taken.file == FileTaken::Leave {
                    left("its name is taken there, and you chose to leave such files out".into())?;
                    continue;
                }
                name = free_name(keys, &own, folder, may)?;
            }
            // AQ 1: the no-replace rename; a name taken in that instant gets the next free one
            // (never for an Undo: its old name, or it stays).
            let mut tries = 0;
            let moved = loop {
                // The folders settings name can change while the job runs: to a family member
                // they are asked again for every thing.
                if !who.is_owner()
                    && let Err(e) = rules.take(&cx, &from, &join(dest_path, &name))
                {
                    match e.downcast::<Refusal>() {
                        Ok(r) => break Err(r.text),
                        Err(e) => return Err(e),
                    }
                }
                // AX 4: a name other than the Plan's is asked of the hidden-folder rules again;
                // a different answer leaves the thing where it is.
                if name != planned {
                    let was = rules.take(&cx, &from, &join(dest_path, &planned));
                    let now = rules.take(&cx, &from, &join(dest_path, &name));
                    match (was, now) {
                        (Ok(a), Ok(b)) if a == b => {}
                        _ => break Err(changed_since()),
                    }
                }
                self.move_note(
                    job.id,
                    json!({"moving": n, "to": hex::encode(join(dest_path, &name))}),
                )?;
                crate::safe::failpoint::slow("move_job");
                let to_there = join(dest_path, &name);
                let hidden = match reindex::hide_first(conn, &self.config, &from, &to_there) {
                    Ok(h) => h,
                    Err(e) => break Err(format!("{e}").trim_end_matches('.').to_string()),
                };
                let step = crate::safe::disk::rename_new_told(
                    &found.parent,
                    &found.name,
                    target,
                    &name,
                    "files_move",
                    (found.stat.dev, found.stat.ino),
                );
                if step.is_err() {
                    let is = (found.stat.dev, found.stat.ino);
                    reindex::hide_undone(conn, hidden, found.parent.holds(&found.name, is));
                }
                match step {
                    Ok(how) => {
                        let (dir, archive) = (&found.parent, crate::places::Place::Archive);
                        let (was, to) = ((dir, from.as_slice()), (&*target, to_there.as_slice()));
                        crate::safe::unsaved::renamed(conn, &archive, how, was, to);
                        break Ok(());
                    }
                    Err(rustix::io::Errno::EXIST) if old.is_some() => {
                        break Err(old_taken(&name));
                    }
                    Err(rustix::io::Errno::EXIST) if tries < 5 => {
                        tries += 1;
                        *names = names_in(target)?;
                        *keys = names.iter().map(|n| name_key(n)).collect();
                        if !folder && plan.taken.file == FileTaken::Leave {
                            break Err("its name was taken there in that moment".to_string());
                        }
                        name = free_name(keys, &own, folder, may)?;
                    }
                    Err(e) => break Err(plain(e)),
                }
            };
            if let Err(why) = moved {
                left(why)?;
                continue;
            }
            let at = join(dest_path, &name);
            // A test build can stop the program here: renamed, not yet written as done.
            crate::safe::failpoint::hit("move_job_renamed");
            let (_, ctime) = after_rename(target, &name, &found.stat);
            let followed = self.record_rename(conn, &from, &at, Some(&found.stat), ctime, None);
            // A test build can play the `moved` line failing to be written.
            if crate::safe::failpoint::fails("move_job_moved_write") {
                return Err(anyhow!(
                    "the journal could not be written: a test made it fail"
                ));
            }
            // The thing moved: its record comes before anything that did not follow is heard.
            self.moved_note(job.id, n, &at, &followed)?;
            s.moved.insert(n, at);
            followed?;
            keys.insert(name_key(&name));
            names.push(name);
            if last_count.elapsed() >= std::time::Duration::from_millis(500) {
                self.move_counts(conn, job.id, s.moved.len(), stayed.get())?;
                last_count = std::time::Instant::now();
            }
        }
        self.move_counts(conn, job.id, s.moved.len(), stayed.get())?;
        if let Some(of) = plan.undo_of {
            self.take_away_made(conn, &root, of)?;
        }
        Ok(())
    }

    /// The Undo of a move that kept the layout: the folders that move made and that are empty
    /// again go, deepest first, each only while it is the very folder made (device and inode);
    /// a folder with anything in it stays (AQ 3).
    fn take_away_made(
        &self,
        conn: &Connection,
        root: &crate::safe::disk::Folder,
        of: i64,
    ) -> Result<()> {
        let Some(line) = crate::safe::history::one(conn, of)? else {
            return Ok(());
        };
        let detail = &line.detail;
        let mut made: Vec<(Vec<u8>, i64, i64)> = detail["made"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| {
                        Some((
                            hex::decode(m["path"].as_str()?).ok()?,
                            m["dev"].as_i64()?,
                            m["ino"].as_i64()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        made.sort_by_key(|m| std::cmp::Reverse(m.0.len()));
        for (path, dev, ino) in made {
            let Ok(up) = root.open_names(
                &parent(&path)
                    .split(|b| *b == b'/')
                    .filter(|n| !n.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect::<Vec<_>>(),
            ) else {
                continue;
            };
            if crate::safe::disk::remove_made_folder(&up, last(&path), dev, ino).unwrap_or(false) {
                // Written down when it did not follow; the Undo itself is done (A5).
                let got = reindex::removed(conn, &self.config, &path);
                let _heard = reindex::heard(conn, "folder taken away", &path, got);
            }
        }
        Ok(())
    }

    /// The folder below the target a thing of a move that keeps the layout goes into (`rel`,
    /// "" for the target), found or made as needed, one name at a time (AQ 3). A folder made is
    /// written down before it is made (`making_folder`) and with its device and inode after
    /// (`folder`), and the index learns of it. A folder begun before a restart and there now,
    /// empty, is taken as made. The words of why the thing stays, when it cannot go there.
    #[allow(clippy::too_many_arguments)]
    fn dest_for(
        &self,
        conn: &Connection,
        id: i64,
        root: &crate::safe::disk::Folder,
        dests: &mut HashMap<Vec<u8>, Dest>,
        made: &HashMap<Vec<u8>, Made>,
        rel: &[u8],
        from: &[u8],
    ) -> std::result::Result<(), String> {
        if dests.contains_key(rel) {
            return Ok(());
        }
        let top = dests.get(&Vec::new()).expect("the target").path.clone();
        // The folder of the same place at the source, for its mode.
        let src_up = parent(from);
        let src_anchor = &src_up[..src_up.len().saturating_sub(rel.len())];
        let mut at_rel: Vec<u8> = Vec::new();
        for comp in rel.split(|b| *b == b'/').filter(|c| !c.is_empty()) {
            let parent_rel = at_rel.clone();
            at_rel = join(&at_rel, comp);
            if dests.contains_key(&at_rel) {
                continue;
            }
            let path = join(&top, &at_rel);
            let up = dests.get(&parent_rel).expect("made before");
            let there = up.dir.stat_maybe(comp).map_err(plain)?;
            let begun = made.get(&path).and_then(|m| m.part.clone());
            match there {
                // Made before a stop: its own only by the device and inode written down when it
                // was made under its part-name (planning AQ 3, AE SHOULD 6).
                Some(st)
                    if st.kind == Kind::Folder
                        && begun
                            .as_ref()
                            .is_some_and(|(_, d, i)| (st.dev, st.ino) == (*d, *i)) =>
                {
                    self.move_note(
                        id,
                        json!({"folder": hex::encode(&path), "dev": st.dev, "ino": st.ino}),
                    )
                    .map_err(|e| format!("{e:#}"))?;
                }
                // A folder that was there: things go into it; it is not one the job made.
                Some(st) if st.kind == Kind::Folder => {}
                Some(_) => {
                    return Err(format!(
                        "something that is not a folder has the name {} there",
                        crate::safe::ops::instant::quoted(comp)
                    ));
                }
                None => {
                    let src = if src_anchor.is_empty() {
                        at_rel.clone()
                    } else {
                        join(src_anchor.strip_suffix(b"/").unwrap_or(src_anchor), &at_rel)
                    };
                    let mode = crate::safe::verify::find(root, &src)
                        .map(|f| f.stat.mode)
                        .unwrap_or(0o755);
                    // Under a part-name first, written down with its device and inode, then
                    // named without replacing anything.
                    let (part, pst) = match begun.as_ref().and_then(|(p, d, i)| {
                        up.dir
                            .stat_maybe(p)
                            .ok()
                            .flatten()
                            .filter(|st| st.kind == Kind::Folder && (st.dev, st.ino) == (*d, *i))
                            .map(|st| (p.clone(), st))
                    }) {
                        Some(p) => p,
                        None => {
                            // The same part-name for the same folder after a restart.
                            let part = format!(
                                "{}folder-{id}-{}",
                                String::from_utf8_lossy(crate::scan::walk::PART_FILE),
                                &blake3::hash(&path).to_hex()[..16]
                            )
                            .into_bytes();
                            let st = crate::safe::disk::make_part_folder(
                                &up.dir,
                                &part,
                                (mode & 0o777) | 0o700,
                            )
                            .map_err(|e| {
                                format!("the folder it goes into could not be made: {}", plain(e))
                            })?;
                            (part, st)
                        }
                    };
                    self.move_note(
                        id,
                        json!({"making_folder": hex::encode(&path), "part": hex::encode(&part), "dev": pst.dev, "ino": pst.ino}),
                    )
                    .map_err(|e| format!("{e:#}"))?;
                    crate::safe::disk::rename_new(&up.dir, &part, &up.dir, comp, "move_folder")
                        .map_err(|e| {
                            format!("the folder it goes into could not be made: {}", plain(e))
                        })?;
                    let st = up.dir.stat(comp).map_err(plain)?;
                    self.move_note(
                        id,
                        json!({"folder": hex::encode(&path), "dev": st.dev, "ino": st.ino}),
                    )
                    .map_err(|e| format!("{e:#}"))?;
                    let above = join(&top, &parent_rel);
                    let got = reindex::added_folder(conn, &self.config, &above, comp, &st);
                    let _heard = reindex::heard(conn, "folder of a move", &path, got);
                }
            }
            // Things go into it: the pass lists it again.
            reindex::want(conn, &[(&path, false)]).map_err(|e| format!("{e:#}"))?;
            let dir = up.dir.open(comp).map_err(plain)?;
            let d = Dest::of(dir, path).map_err(|e| format!("{e:#}"))?;
            dests.insert(at_rel.clone(), d);
        }
        Ok(())
    }

    fn move_counts(&self, conn: &Connection, id: i64, moved: usize, stayed: usize) -> Result<()> {
        conn.execute(
            "UPDATE file_jobs SET done_files=?2, skipped=?3 WHERE id=?1",
            params![id, moved as i64, stayed as i64],
        )?;
        Ok(())
    }

    /// The one History line of a move job, however it ended (AQ 4): what moved, from where to
    /// where, how many stayed; its items are exactly the things moved, so its Undo moves back
    /// exactly those. A line already written for the job is used again. Gives (seq, words).
    pub(super) fn move_history(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<(i64, String)> {
        let lines = self.files_journal().lines(job.id);
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        let mut s = sofar(&lines);
        // By the line itself, not by the journal: the stop can come before the journal has it.
        if let Some(e) = self.ended_in_history(conn, job)? {
            let moved = s.moved.len().min(plan.things.len());
            conn.execute(
                "UPDATE file_jobs SET seq=?2, done_files=?3, skipped=?4 WHERE id=?1",
                params![
                    job.id,
                    e.seq,
                    moved as i64,
                    (plan.things.len() - moved) as i64
                ],
            )?;
            return Ok((e.seq, e.text));
        }
        let root = self.root()?;
        // Planning AW (safety MUST 1): a rename done and not written as done (a kill while
        // Stop was asked, a record that could not be written) is found on the disk by device
        // and inode, as the delete job does, and counted as moved, with its records: History,
        // its Undo, the index and the hidden folders all follow it.
        if !s.pending.is_empty() {
            let _lock = self.lock()?;
            self.settle_pending(conn, job.id, &plan, &root, &mut s)?;
        }
        let mut moved: Vec<(usize, &Vec<u8>)> = s.moved.iter().map(|(n, at)| (*n, at)).collect();
        moved.sort();
        let done: Vec<Done> = moved
            .iter()
            .filter_map(|(n, at)| {
                let st = crate::safe::verify::find(&root, at).ok()?.stat;
                Some(Done {
                    from: Some(plan.things.get(*n)?.path_bytes()),
                    to: (*at).clone(),
                    stat: st,
                    mount: None,
                })
            })
            .collect();
        let who_name = job.who.name_now(conn);
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let from_folder = plan
            .things
            .first()
            .map(|t| parent(&t.path_bytes()).to_vec())
            .unwrap_or_default();
        let files = done.iter().filter(|d| d.stat.kind == Kind::File).count() as i64;
        let what = if files as usize == done.len() {
            count(files, "file", "files")
        } else if files == 0 {
            count(done.len() as i64, "folder", "folders")
        } else {
            count(done.len() as i64, "thing", "things")
        };
        let stayed = plan.things.len() - done.len();
        // An Undo that ran as a job says it in Undo's words, as the instant Undo does, with the
        // folder they went back to (for a layout, the folder that holds them all) (code review
        // of group 2, SHOULD 5; planning AY 5).
        let mut text = if plan.undo_of.is_some() {
            if stayed == 0 {
                format!(
                    "{who_name} undid a move: {what} went back to {}.",
                    said(&to)
                )
            } else {
                format!(
                    "{who_name} undid part of a move: {} of {} went back to {}.",
                    done.len(),
                    count(plan.things.len() as i64, "thing", "things"),
                    said(&to)
                )
            }
        } else {
            format!(
                "{who_name} moved {what} from {} to {}.",
                said(&from_folder),
                said(&to)
            )
        };
        if stayed > 0 {
            text.push_str(&format!(
                " {} stayed where {}.",
                count(stayed as i64, "thing", "things"),
                if stayed == 1 { "it was" } else { "they were" }
            ));
        }
        match state {
            State::Stopped => text.push_str(" Then it stopped: Stop was pressed."),
            State::Failed if !message.is_empty() => {
                text.push_str(&format!(" Then it stopped: {message}"))
            }
            _ => {}
        }
        if plan.undo_of.is_some() && stayed > 0 {
            text.push_str(" The rest can still be undone from the line of the move.");
        }
        if s.doubts > 0 {
            text.push_str(&format!(
                " The list of files could not follow {} of them yet; the next scan puts that right. Check the marks set on them (Protected, Main folders, Leave alone).",
                s.doubts
            ));
        }
        for (n, why) in s.left.iter().take(20) {
            if let Some(t) = plan.things.get(*n) {
                text.push_str(&format!(" {} stayed: {why}.", lossy(last(&t.path_bytes()))));
            }
        }
        let whole = state == State::Done && stayed == 0;
        let (kind, mut detail) = super::lines::line_of(&plan, &done, whole);
        detail[ACTION_ID] = json!(job.id);
        detail["job"] = json!(job.id);
        super::ended::say(&mut detail, state);
        // The folders it made, by device and inode: its Undo takes away those that are empty
        // again (AQ 3).
        let mut made: Vec<(Vec<u8>, (i64, i64))> = made_folders(&lines)
            .into_iter()
            .filter_map(|(p, m)| m.made.map(|m| (p, m)))
            .collect();
        made.sort();
        if !made.is_empty() {
            detail["made"] =
                json!(made
                .iter()
                .map(|(p, (dev, ino))| json!({"path": hex::encode(p), "dev": dev, "ino": ino}))
                .collect::<Vec<_>>());
        }
        let line = self
            .history
            .add(Some(conn), self.now(), &who_name, kind, "", &text, detail)?;
        crate::safe::failpoint::hit("move_line_between");
        self.move_note(job.id, json!({"ended": line.seq}))
            .unwrap_or_else(|e| tracing::warn!(problem = %format!("{e:#}"), job = job.id, "the end of a move job could not be written in its journal"));
        conn.execute(
            "UPDATE file_jobs SET seq=?2, done_files=?3, skipped=?4 WHERE id=?1",
            params![job.id, line.seq, done.len() as i64, stayed as i64],
        )?;
        Ok((line.seq, text))
    }
}
