//! A move between a drive and the Archive (brief 18 j; planning BT.1 11): copy, check by
//! fingerprint, then each original to its own place's Safe Bin. Never a rename across devices
//! and never a time comparison to judge a copy.
//!
//! The steps: `count`, `snapshot`, `copy`, `check` and `index` are the copy job's on two roots
//! (`copy_sides`). The `bin` step is this file's:
//! - each chosen thing goes only when ALL of it was copied: nothing of it left out, every file
//!   of it made (or there already with the same content), and every source file read again
//!   now with the fingerprint of its copy (M7); nothing new in it since the count. Otherwise it
//!   stays where it was, whole, and the words say why;
//! - a drive's things go into the drive's own Safe Bin (`bin::NewBatch::move_in`, a no-replace
//!   rename on the drive), kept until deleted by hand;
//! - the Archive's things go by a Safe Bin Plan run inside the job (`things_body`, every check
//!   of a delete, the keeper rule: a thing whose only other copy is on the drive goes as an
//!   only copy, kept until deleted by hand).
//!
//! One History line, `moved_across` (route plan, ruling M17), however the job ends. Its Undo
//! puts the originals back from their bin, then sends the copies to the other place's Safe
//! Bin; it is refused in words, nothing changed, while a drive of it is away or read-only.

use super::copy_list::{Counted, Replay};
use super::copy_sides::Sides;
use super::plan::Plan;
use super::refs::said;
use super::{Action, FileJob, State, Step};
use crate::drives::bin::{self, MovedIn};
use crate::drives::change;
use crate::gate::Gate;
use crate::paths::{at_or_below, join};
use crate::places::Place;
use crate::safe::disk::{self, Folder, Kind};
use crate::safe::{Engine, Refusal, Who, count, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashSet;

/// The History kind of a move between a drive and the Archive (route plan section 1).
pub const MOVED_ACROSS: &str = "moved_across";

/// A move between two different drives (BT.1 4: listed for later).
pub const TWO_DRIVES: &str =
    "Moving from one drive to another is not possible yet. Nothing was changed.";

/// Journal words of the bin step.
const CHECKED: &str = "across_check";
const BATCH: &str = "across_batch";
const DONE_ONE: &str = "across_done";
/// A chosen thing of the drive that stayed where it was at the bin step, with the words why.
const STAYED_ONE: &str = "across_stayed";
/// What the drive's manifest held as moved when the bin step ended early (an error, a stop, or
/// the drive going away): the batch and the paths (hex), from the batch as the step wrote it.
const PART_BINNED: &str = "across_part";
const RUN_PLAN: &str = "across_plan";
const BINNED: &str = "across_bin";

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// Whether a job is a move between a drive and the Archive.
pub fn is_across(job: &FileJob) -> bool {
    job.action == Action::Move
        && job.place_from != job.place_to
        && ((job.place_from == "archive") != (job.place_to == "archive"))
}

/// The BT.1 11 line of a Plan: where the originals go, with their size.
pub fn bin_line(from: &Place, bytes: Option<i64>, drive_name: &str) -> String {
    let size = bytes
        .filter(|b| *b > 0)
        .map(|b| format!(" ({})", size_words(b)))
        .unwrap_or_default();
    match from {
        Place::Drive(_) => format!(
            "The originals{size} go to {drive_name}'s own Safe Bin once their copies are checked; they stay there, taking room on the drive, until you delete them."
        ),
        _ => format!(
            "The originals{size} go to the Archive's Safe Bin once their copies are checked; files with no other checked copy in the Archive stay there, taking room in the Archive, until you delete them."
        ),
    }
}

/// A whole file's fingerprint at `path` below `root`; None when it is not a plain file there.
fn hash_at(root: &Folder, path: &[u8]) -> Result<Option<String>, rustix::io::Errno> {
    let f = match crate::safe::verify::find(root, path) {
        Ok(f) => f,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e),
    };
    if f.stat.kind != Kind::File {
        return Ok(None);
    }
    let fd = f.parent.open_file(&f.name)?;
    let (h, _) = disk::hash_open(&fd)?;
    Ok(Some(hex::encode(h)))
}

/// What a thing of the Archive is just now, all of it: a folder by the digest of every file in it
/// (`held::look`), a file by its five facts. Empty when it cannot be looked at whole.
fn seal_of(conn: &Connection, root_id: i64, root: &Folder, path: &[u8]) -> Result<String> {
    let Ok(f) = crate::safe::verify::find(root, path) else {
        return Ok(String::new());
    };
    if f.stat.kind != Kind::Folder {
        return Ok(format!("{:?}", f.stat.five_facts()));
    }
    let (apart, own) = (HashSet::new(), Default::default());
    Ok(super::held::look(conn, root_id, root, path, &apart, &own)?.digest)
}

/// Whether something below `dir` (at `path`) is not in `known`: a thing that arrived after the
/// count. TidyDrive's own names are passed by, as the copy passes them by.
fn something_new(
    dir: &Folder,
    path: &[u8],
    known: &HashSet<Vec<u8>>,
) -> Result<bool, rustix::io::Errno> {
    for name in dir.names()? {
        if super::copy::ours(&name) {
            continue;
        }
        let p = join(path, &name);
        if !known.contains(&p) {
            return Ok(true);
        }
        if dir.stat(&name)?.kind == Kind::Folder && something_new(&dir.open(&name)?, &p, known)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Why a chosen thing may not go to the Safe Bin after the copy, or None when all of it was
/// copied and every source file still has its copy's fingerprint (M7).
///
/// `fp` is given the fingerprint (hex) a chosen file was checked against, for its bin step.
fn why_it_stays(
    conn: &Connection,
    sides: &Sides,
    r: &Replay,
    c: &Counted,
    top: &[u8],
    fp: &mut Option<String>,
) -> Result<Option<String>, rustix::io::Errno> {
    *fp = None;
    let under = |hexed: &str| hex::decode(hexed).is_ok_and(|p| at_or_below(&p, top));
    if c.left.iter().any(|l| under(&l.from)) {
        return Ok(Some("not all of it could be copied".into()));
    }
    let works: Vec<_> = c.work.iter().filter(|w| under(&w.from)).collect();
    if works.is_empty() {
        return Ok(Some("it was not copied".into()));
    }
    let mut known = HashSet::new();
    for w in &works {
        let from = hex::decode(&w.from).unwrap_or_default();
        known.insert(from.clone());
        if let Some((_, why)) = r.left.iter().find(|(n, _)| *n == w.n) {
            return Ok(Some(format!(
                "{} was left out ({})",
                said(&from),
                why.trim_end_matches('.')
            )));
        }
        if w.folder {
            continue;
        }
        // Its folder could not be saved after the naming (ruling CY 2): no copy to rely on.
        if r.unsaved.iter().any(|m| m.n == w.n) {
            return Ok(Some(format!(
                "the copy of {} may not be saved",
                said(&from)
            )));
        }
        let (to, want) = if let Some(m) = r.made.iter().find(|m| m.n == w.n) {
            (&m.to, Some(m.hash.clone()))
        } else if let Some((_, to)) = r.there.iter().find(|(n, _)| *n == w.n) {
            (to, hash_at(&sides.dst, to)?)
        } else {
            return Ok(Some("not all of it was copied".into()));
        };
        // Asked again now: it can have gone and come back since. Nobody to ask is no yes.
        if crate::safe::unsaved::doubt(conn, &sides.to, &sides.dst, to).unwrap_or(true) {
            return Ok(Some(format!(
                "the copy of {} may not be saved",
                said(&from)
            )));
        }
        let now = hash_at(&sides.src, &from)?;
        if want.is_none() || now != want {
            return Ok(Some(format!("{} changed after it was copied", said(&from))));
        }
        if from.as_slice() == top {
            fp.clone_from(&now);
        }
    }
    let found = match crate::safe::verify::find(&sides.src, top) {
        Ok(f) => f,
        Err(rustix::io::Errno::NOENT) => return Ok(Some("it is not there any more".into())),
        Err(e) => return Err(e),
    };
    if found.stat.kind == Kind::Folder
        && something_new(&found.parent.open(&found.name)?, top, &known)?
    {
        return Ok(Some("something new is in it since it was copied".into()));
    }
    Ok(None)
}

/// The paths (hex) of the items a drive batch holds as moved, in their order.
fn moved_paths(b: &bin::DriveBatch) -> Vec<String> {
    b.batch
        .items
        .values()
        .filter(|s| s.state == crate::safe::manifest::State::Moved)
        .map(|s| s.item.path.clone())
        .collect()
}

/// For a move from a drive whose bin step did not end (no `across_bin` line): its batch, from
/// the journal's `across_batch` line, and the originals in it: those the drive's manifest held
/// as moved when the step ended (`across_part`), and every thing journaled done that did not
/// stay. None when no batch was made (safety review round 2 MUST R2-1).
fn part_binned(job: &FileJob, plan: &Plan, lines: &[Value]) -> Option<Value> {
    let batch = lines
        .iter()
        .rev()
        .find_map(|l| l.get(BATCH).and_then(Value::as_str).map(str::to_string))?;
    let stayed: Vec<(usize, String)> = lines
        .iter()
        .filter_map(|l| {
            let s = l.get(STAYED_ONE)?;
            Some((
                s.get("i")?.as_u64()? as usize,
                s.get("why")?.as_str()?.to_string(),
            ))
        })
        .collect();
    let mut binned: Vec<String> = Vec::new();
    for l in lines {
        if let Some(i) = l.get(DONE_ONE).and_then(Value::as_u64).map(|n| n as usize)
            && !stayed.iter().any(|(s, _)| *s == i)
            && let Some(t) = plan.things.get(i)
        {
            let h = hex::encode(t.path_bytes());
            if !binned.contains(&h) {
                binned.push(h);
            }
        }
    }
    if let Some(part) = lines.iter().rev().find_map(|l| l.get(PART_BINNED))
        && part["batch"].as_str() == Some(batch.as_str())
    {
        for h in str_list(&part["binned"]) {
            if !binned.contains(&h) {
                binned.push(h);
            }
        }
    }
    let key = &job.drive_from;
    Some(json!({
        "batch": batch, "place": format!("bin:{key}"), "binned": binned,
        "stays": stayed.into_iter().map(|(_, w)| w).collect::<Vec<_>>(), "part": true,
    }))
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect()
}

impl Engine {
    /// One step of a move between a drive and the Archive.
    pub(super) fn move_across_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        match step {
            Step::Bin => self.move_across_bin(conn, gate, who, job),
            _ => self.copy_job_step(conn, gate, who, job, step),
        }
    }

    /// The bin step: which chosen things go (decided once, journaled), then each to its own
    /// place's Safe Bin.
    fn move_across_bin(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &Who,
        job: &FileJob,
    ) -> Result<()> {
        // Test builds: a pause after the copy was checked, before any original moves (a drive
        // pulled then, brief 18 i).
        crate::safe::failpoint::slow("across_bin");
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        let lines = self.files_journal().lines(job.id);
        if lines.iter().any(|l| l.get(BINNED).is_some()) {
            return Ok(());
        }
        // Things of the Archive carry a seal from before their check. A check by an earlier version
        // has none: it is made again, unless its Safe Bin Plan is there already.
        let from_archive = job.place_from == "archive";
        let planned = lines.iter().any(|l| l.get(RUN_PLAN).is_some());
        let checked = lines
            .iter()
            .rev()
            .find_map(|l| l.get(CHECKED).cloned())
            .filter(|c| !from_archive || planned || c["seal"].is_object());
        let checked = match checked {
            Some(c) => c,
            None => {
                let r = Replay::of(&lines);
                let counted = r
                    .counted
                    .as_ref()
                    .ok_or_else(|| anyhow!("the journal of job {} has no work list", job.id))?;
                let sides = self.copy_sides(job)?;
                let mut go = Vec::new();
                let mut stays = Vec::new();
                let mut fps = serde_json::Map::new();
                let mut seals = serde_json::Map::new();
                let root_id = crate::scan::root_id(conn, &self.config)?;
                for (i, t) in plan.things.iter().enumerate() {
                    let mut fp = None;
                    if from_archive {
                        let seal = seal_of(conn, root_id, &sides.src, &t.path_bytes())?;
                        seals.insert(i.to_string(), json!(seal));
                    }
                    // Test builds: the drive's read error at the check (code review round 1
                    // MUST 2).
                    let asked = if crate::safe::failpoint::fails("across_check_eio") {
                        Err(rustix::io::Errno::IO)
                    } else {
                        why_it_stays(conn, &sides, &r, counted, &t.path_bytes(), &mut fp)
                    };
                    match asked {
                        Ok(None) => {
                            go.push(i);
                            if let Some(fp) = fp {
                                fps.insert(i.to_string(), json!(fp));
                            }
                        }
                        Ok(Some(why)) => {
                            stays.push(format!("{} stayed where it was: {why}.", t.shown))
                        }
                        Err(e) if bin::is_away(e) => return Err(bin::away_or(e)),
                        Err(e) => stays.push(format!(
                            "{} stayed where it was: it could not be read again ({}).",
                            t.shown,
                            super::instant::plain(e)
                        )),
                    }
                }
                // Every drive of the move still there, the same one, before the answer is kept:
                // a drive that went away while being read is waited for, not taken as "changed".
                drop(sides.hold(&self.config)?);
                let c = json!({"go": go, "stays": stays, "fp": fps, "seal": seals});
                self.files_journal()
                    .add(job.id, json!({CHECKED: c}), self.now())?;
                c
            }
        };
        let go: Vec<usize> = checked["go"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_u64().map(|n| n as usize))
            .collect();
        let out = if go.is_empty() {
            json!({"files": 0, "bytes": 0})
        } else if job.place_from == "archive" {
            self.across_archive_bin(conn, who, job, &plan, &go, &checked)?
        } else {
            self.across_drive_bin(conn, gate, job, &plan, &go, &checked, &lines)?
        };
        self.files_journal()
            .add(job.id, json!({BINNED: out}), self.now())
    }

    /// The drive's things into the drive's own Safe Bin, one batch. The drive is held for the
    /// step (`JobDrive`: one probe at its start, planning BT.1 10), each thing under the drive's
    /// lock with its identity checked again. Each original goes only while it still reads as the
    /// fingerprint its copy was checked against; after the drive was away, every thing not yet
    /// gone is checked against its copy again first (M7; safety review round 1 MUST 1). A step
    /// cut short goes on with its batch.
    #[allow(clippy::too_many_arguments)]
    fn across_drive_bin(
        &self,
        conn: &Connection,
        gate: &Gate,
        job: &FileJob,
        plan: &Plan,
        go: &[usize],
        checked: &Value,
        lines: &[Value],
    ) -> Result<Value> {
        let key = job.drive_from.clone();
        let done: HashSet<usize> = lines
            .iter()
            .filter_map(|l| l.get(DONE_ONE).and_then(Value::as_u64))
            .map(|n| n as usize)
            .collect();
        let batch_id = lines
            .iter()
            .rev()
            .find_map(|l| l.get(BATCH).and_then(Value::as_str).map(str::to_string));
        // The device of the Plan, until the job has waited for the drive to come back.
        let dev = (!super::copy_sides::has_waited(lines))
            .then(|| plan.things.first().map(|t| t.dev))
            .flatten();
        // What stayed in this step before a stop or a wait (journaled, one line each).
        let mut stays: Vec<String> = lines
            .iter()
            .filter_map(|l| l.get(STAYED_ONE)?.get("why")?.as_str().map(str::to_string))
            .collect();
        let stayed: HashSet<usize> = lines
            .iter()
            .filter_map(|l| l.get(STAYED_ONE)?.get("i")?.as_u64().map(|n| n as usize))
            .collect();
        let mut fps: std::collections::HashMap<usize, String> = checked["fp"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(i, v)| Some((i.parse().ok()?, v.as_str()?.to_string())))
            .collect();
        // The drive was away after the check: every thing not yet gone is checked against its
        // copy again (it may have been changed on another computer meanwhile).
        let checked_at = lines.iter().rposition(|l| l.get(CHECKED).is_some());
        let away_after = checked_at.is_some_and(|at| {
            lines[at..]
                .iter()
                .any(|l| l.get(super::copy_sides::AWAY).is_some())
        });
        let left: Vec<usize> = go
            .iter()
            .copied()
            .filter(|i| !done.contains(i) && !stayed.contains(i))
            .collect();
        let mut recheck_out: Vec<(usize, String)> = Vec::new();
        if away_after && !left.is_empty() {
            let r = Replay::of(lines);
            let counted = r
                .counted
                .as_ref()
                .ok_or_else(|| anyhow!("the journal of job {} has no work list", job.id))?;
            let sides = self.copy_sides(job)?;
            for &i in &left {
                let t = &plan.things[i];
                let mut fp = None;
                match why_it_stays(conn, &sides, &r, counted, &t.path_bytes(), &mut fp) {
                    Ok(None) => {
                        if let Some(fp) = fp {
                            fps.insert(i, fp);
                        }
                    }
                    Ok(Some(why)) => {
                        recheck_out.push((i, format!("{} stayed where it was: {why}.", t.shown)))
                    }
                    Err(e) if bin::is_away(e) => return Err(bin::away_or(e)),
                    Err(e) => recheck_out.push((
                        i,
                        format!(
                            "{} stayed where it was: it could not be read again ({}).",
                            t.shown,
                            super::instant::plain(e)
                        ),
                    )),
                }
            }
            drop(sides.hold(&self.config)?);
        }
        for (i, why) in recheck_out {
            self.files_journal().add(
                job.id,
                json!({STAYED_ONE: {"i": i, "why": why}}),
                self.now(),
            )?;
            stays.push(why);
        }
        let stayed: HashSet<usize> = self
            .files_journal()
            .lines(job.id)
            .iter()
            .filter_map(|l| l.get(STAYED_ONE)?.get("i")?.as_u64().map(|n| n as usize))
            .collect();
        let held = change::JobDrive::start(&self.config, &key, dev)?;
        let mut batch: Option<bin::NewBatch> = None;
        if let Some(id) = &batch_id {
            let _l = held.file(&self.config)?;
            if let Some(b) = held
                .top
                .bin(false)?
                .and_then(|bin| bin::open_batch(&bin, id.as_bytes()))
            {
                batch = Some(bin::NewBatch::resume(b)?);
            }
        }
        // The loop, so that a step that ends early still journals what its batch holds.
        let looped = (|| -> Result<()> {
            for &i in go {
                if done.contains(&i) || stayed.contains(&i) {
                    continue;
                }
                if gate.stopping() {
                    return Err(crate::gate::Stopped.into());
                }
                let t = &plan.things[i];
                let _lock = held.file(&self.config)?;
                let top = &held.top;
                let nb = match &mut batch {
                    Some(b) => b,
                    None => {
                        let bin = top.bin(true)?.ok_or_else(|| refused(change::BIN_ODD))?;
                        let b = bin::new_batch(
                            top,
                            &bin,
                            self.now(),
                            &job.who.key,
                            &format!("{}{}", super::drive_delete::ID_WORD, job.id),
                        )?;
                        self.files_journal()
                            .add(job.id, json!({BATCH: b.b.id}), self.now())?;
                        batch.insert(b)
                    }
                };
                let path = t.path_bytes();
                if let MovedIn::Stays(why) = nb.move_in(
                    top,
                    &path,
                    self.now(),
                    fps.get(&i).map(String::as_str),
                    None,
                )? {
                    let why = format!("{} stayed where it was: {why}.", t.shown);
                    self.files_journal().add(
                        job.id,
                        json!({STAYED_ONE: {"i": i, "why": why}}),
                        self.now(),
                    )?;
                    stays.push(why);
                }
                crate::drives::note_changed(
                    conn,
                    &Place::Drive(key.clone()),
                    crate::shield::parent(&path),
                )?;
                self.files_journal()
                    .add(job.id, json!({DONE_ONE: i}), self.now())?;
                crate::safe::failpoint::slow("across_bin_item");
            }
            Ok(())
        })();
        if let Err(e) = looped {
            // The step ended early: what the drive's manifest holds as moved is journaled, so
            // History and its Undo name the originals now in the drive's Safe Bin (safety
            // review round 2 MUST R2-1). The `across_done` lines say the same as a fallback.
            if let Some(nb) = &batch {
                let binned: Vec<String> = moved_paths(&nb.b);
                if let Err(j) = self.files_journal().add(
                    job.id,
                    json!({PART_BINNED: {"batch": nb.b.id, "binned": binned}}),
                    self.now(),
                ) {
                    tracing::warn!(job = job.id, problem = %format!("{j:#}"), "what a cut bin step moved could not be journaled");
                }
            }
            return Err(e);
        }
        let Some(nb) = batch else {
            return Ok(json!({"files": 0, "bytes": 0, "stays": stays}));
        };
        let b = nb.close(self.now())?;
        let moved: Vec<&crate::safe::manifest::ItemState> = b
            .batch
            .items
            .values()
            .filter(|s| s.state == crate::safe::manifest::State::Moved)
            .collect();
        let binned: Vec<String> = moved.iter().map(|s| s.item.path.clone()).collect();
        Ok(json!({
            "batch": b.id, "place": format!("bin:{key}"),
            "files": moved.iter().map(|s| s.item.files).sum::<i64>(),
            "bytes": moved.iter().map(|s| s.item.bytes).sum::<i64>(),
            "binned": binned, "stays": stays,
        }))
    }

    /// The Archive's things by a Safe Bin Plan run inside the job: every check of a delete,
    /// asked now, under the Safe Bin lock; this job's own hold on them does not count.
    fn across_archive_bin(
        &self,
        conn: &Connection,
        who: &Who,
        job: &FileJob,
        plan: &Plan,
        go: &[usize],
        checked: &Value,
    ) -> Result<Value> {
        let lines = self.files_journal().lines(job.id);
        let known = lines.iter().rev().find_map(|l| l.get(RUN_PLAN).cloned());
        let (plan_id, button, mut stays) = match known {
            Some(p) => (
                p["id"].as_str().unwrap_or_default().to_string(),
                p["button"].as_str().unwrap_or_default().to_string(),
                str_list(&p["stays"]),
            ),
            None => {
                crate::safe::failpoint::slow("across_plan");
                // A Plan nobody sees must not take what was never copied, or changed since (ruling
                // CK, B3 and B2): the Plan writes down what each thing holds, and only then is
                // each compared with its seal from before its check. What comes after the Plan is
                // refused by the run, which compares with the Plan.
                let root = self.root()?;
                let root_id = crate::scan::root_id(conn, &self.config)?;
                let mut stays: Vec<String> = Vec::new();
                let mut left = go.to_vec();
                let body = loop {
                    if left.is_empty() {
                        return Ok(json!({"files": 0, "bytes": 0, "stays": stays}));
                    }
                    let wires: Vec<_> = left
                        .iter()
                        .map(|&i| super::undo::rel(&plan.things[i].path_bytes()))
                        .collect();
                    let body = self.things_body_for(
                        conn,
                        who,
                        &wires,
                        self.config.safety.default_retention_days,
                        Some(job.id),
                    )?;
                    let before = left.len();
                    let mut still = Vec::new();
                    for i in left {
                        let t = &plan.things[i];
                        let was = checked["seal"][i.to_string()].as_str();
                        let now = seal_of(conn, root_id, &root, &t.path_bytes())?;
                        if now.is_empty() || was != Some(now.as_str()) {
                            stays.push(format!(
                                "{} stayed where it was: something new is in it, or it changed, since it was copied.",
                                t.shown
                            ));
                        } else {
                            still.push(i);
                        }
                    }
                    left = still;
                    if left.len() == before {
                        break body;
                    }
                };
                let button = body.button.clone();
                let stored = self.store_plan(conn, body)?;
                conn.execute(
                    "UPDATE cleanup_plans SET state=?2 WHERE id=?1 AND state='open'",
                    params![stored.id, crate::safe::run::PRESSED],
                )?;
                self.files_journal().add(
                    job.id,
                    json!({RUN_PLAN: {"id": stored.id, "button": button, "stays": stays}}),
                    self.now(),
                )?;
                (stored.id, button, stays)
            }
        };
        let state: Option<String> = conn
            .query_row(
                "SELECT state FROM cleanup_plans WHERE id=?1",
                [&plan_id],
                |r| r.get(0),
            )
            .optional()?;
        let batch_of_job = || -> Option<String> {
            conn.query_row(
                "SELECT json_extract(result,'$.batch') FROM file_jobs WHERE id=?1",
                [job.id],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
        };
        if state.as_deref() != Some(crate::safe::run::PRESSED) {
            // It ran before a restart (the start finished a cut batch off): what is in its
            // batch is what went.
            let batch = batch_of_job();
            let (files, bytes) = batch
                .as_deref()
                .map(|b| self.archive_batch_size(conn, b))
                .unwrap_or((0, 0));
            return Ok(
                json!({"batch": batch, "place": "bin", "files": files, "bytes": bytes,
                             "binned": self.archive_batch_paths(conn, batch.as_deref()),
                             "stays": stays}),
            );
        }
        let out = self.run_job(conn, who, &plan_id, &button, job.id)?;
        stays.extend(out.skipped);
        Ok(json!({
            "batch": out.batch, "place": "bin", "files": out.moved_files, "bytes": out.bytes,
            "binned": self.archive_batch_paths(conn, out.batch.as_deref()),
            "stays": stays,
        }))
    }

    fn archive_batch_size(&self, conn: &Connection, batch: &str) -> (i64, i64) {
        conn.query_row(
            "SELECT coalesce(sum(files),0),coalesce(sum(bytes),0) FROM bin_items WHERE batch=?1 AND state=?2",
            params![batch, crate::safe::manifest::State::Moved.word()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0))
    }

    fn archive_batch_paths(&self, conn: &Connection, batch: Option<&str>) -> Vec<String> {
        let Some(batch) = batch else {
            return Vec::new();
        };
        conn.prepare("SELECT path FROM bin_items WHERE batch=?1 AND state=?2 ORDER BY n")
            .and_then(|mut s| {
                s.query_map(
                    params![batch, crate::safe::manifest::State::Moved.word()],
                    |r| r.get::<_, Vec<u8>>(0),
                )?
                .collect::<Result<Vec<_>, _>>()
            })
            .unwrap_or_default()
            .iter()
            .map(hex::encode)
            .collect()
    }

    /// The one History line of a move between a drive and the Archive, however it ended,
    /// written once. Gives its number and its words.
    pub(super) fn across_history(
        &self,
        conn: &Connection,
        job: &FileJob,
        ended: State,
        why: &str,
    ) -> Result<(i64, String)> {
        if let Some(row) = conn
            .query_row(
                "SELECT seq,text FROM history WHERE kind=?1 AND json_extract(detail,'$.job')=?2
                  ORDER BY seq LIMIT 1",
                params![MOVED_ACROSS, job.id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return Ok(row);
        }
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        let lines = self.files_journal().lines(job.id);
        let r = Replay::of(&lines);
        let mut binned = lines
            .iter()
            .rev()
            .find_map(|l| l.get(BINNED).cloned())
            .or_else(|| {
                (job.place_from != "archive")
                    .then(|| part_binned(job, &plan, &lines))
                    .flatten()
            })
            .unwrap_or(Value::Null);
        // Cut in the bin step of the Archive: its batch says what is known of what went.
        let cut = match super::load(conn, job.id)?.map(|j| j.result["batch"].clone()) {
            Some(Value::String(batch)) if binned.is_null() && job.place_from == "archive" => {
                Some(batch)
            }
            _ => None,
        };
        if let Some(batch) = &cut {
            let (files, bytes) = self.archive_batch_size(conn, batch);
            binned = json!({"batch": batch, "place": "bin", "files": files, "bytes": bytes,
                            "binned": self.archive_batch_paths(conn, Some(batch))});
        }
        // The bin step did not end: what went is said by count, and the rest stayed.
        let part = binned["part"].as_bool().unwrap_or(false);
        let checked = lines
            .iter()
            .rev()
            .find_map(|l| l.get(CHECKED).cloned())
            .unwrap_or(Value::Null);
        let who = &job.who.name;
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let made = r.made.len() as i64;
        let bytes: i64 = r.made.iter().map(|m| m.size).sum();
        let on = |place: &str| match Place::parse(place) {
            Some(Place::Drive(key)) => format!(" on {}", self.drive_name(&key)),
            _ => format!(" in {}", self.config.root.name),
        };
        let from_words = match plan.things.as_slice() {
            [one] => said(&one.path_bytes()),
            many => {
                let up = many.first().map(|t| t.path_bytes()).unwrap_or_default();
                format!(
                    "{} in {}",
                    count(many.len() as i64, "thing", "things"),
                    said(crate::shield::parent(&up))
                )
            }
        };
        let what = if made > 0 {
            format!("{} ({})", count(made, "file", "files"), size_words(bytes))
        } else {
            "no file".to_string()
        };
        let went = binned["binned"].as_array().map_or(0, Vec::len) as i64;
        let bin_bytes = binned["bytes"].as_i64().unwrap_or(0);
        // Copied, but not for sure on the disk: "no file" would say more than is known.
        let did = if made == 0 && !r.unsaved.is_empty() {
            "started a move".to_string()
        } else {
            format!("moved {what}")
        };
        let mut text = format!(
            "{who} {did} from {from_words}{} to {}{}.",
            on(&job.place_from),
            said(&to),
            on(&job.place_to)
        );
        if let Some(batch) = &cut {
            text.push_str(&format!(
                " What went of the originals is in the Archive's Safe Bin; batch {batch} {}.",
                if self.batch_is_open(conn, batch)? {
                    "could not be finished"
                } else {
                    "has it"
                }
            ));
        } else if went > 0 && part {
            text.push_str(&format!(
                " The originals of {} are in the drive's own Safe Bin, kept until they are deleted by hand{}.",
                count(went, "thing", "things"),
                if (went as usize) < plan.things.len() {
                    "; the rest stayed where they were"
                } else {
                    ""
                }
            ));
        } else if went > 0 {
            text.push_str(&if job.place_from == "archive" {
                format!(
                    " The originals ({}) are in the Archive's Safe Bin.",
                    size_words(bin_bytes)
                )
            } else {
                format!(
                    " The originals ({}) are in the drive's own Safe Bin, kept until they are deleted by hand.",
                    size_words(bin_bytes)
                )
            });
        } else {
            text.push_str(" The originals stayed where they were.");
        }
        let mut stays = str_list(&checked["stays"]);
        stays.extend(str_list(&binned["stays"]));
        if let Some(first) = stays.first() {
            text.push(' ');
            text.push_str(first);
            if stays.len() > 1 {
                text.push_str(&format!(" {} more stayed too.", stays.len() - 1));
            }
            text.push_str(" What stayed is in both places now.");
        }
        let left = (r.left.len() + r.counted.as_ref().map_or(0, |c| c.left.len())) as i64;
        if left > 0 {
            text.push_str(&format!(
                " {} {} left out.",
                count(left, "thing", "things"),
                if left == 1 { "was" } else { "were" }
            ));
        }
        text.push_str(&r.unsaved_words(&self.disk_name(&job.place_to)));
        match ended {
            State::Done => {}
            State::Stopped if why == super::copy_sides::FULL => text.push_str(&format!(
                " The drive filled up, so it stopped{}.",
                if made > 0 {
                    "; what was copied stays and can be undone"
                } else {
                    ""
                }
            )),
            // Read or write errors of a drive still there (planning, T8 part 4, B): nothing
            // more went to a Safe Bin.
            State::Stopped
                if [
                    super::drive_job::IO_WORDS,
                    super::drive_job::NUMBER_ALONE,
                    crate::drives::NOT_SURE,
                ]
                .contains(&why) =>
            {
                text.push_str(&format!(" It stopped. {why}"))
            }
            State::Stopped => text.push_str(&format!(
                " It was stopped{}.",
                if made > 0 {
                    "; what was copied stays and can be undone"
                } else {
                    ""
                }
            )),
            _ => text.push_str(&format!(
                " Then it stopped: {}.{}",
                why.trim_end_matches('.'),
                if made > 0 {
                    " What was copied stays and can be undone."
                } else {
                    ""
                }
            )),
        }
        let from: Vec<Vec<u8>> = plan.things.iter().map(|t| t.path_bytes()).collect();
        let mut detail = super::kinds::Detail {
            action: Action::Move,
            job: Some(job.id),
            place: &job.place_to,
            from: &from,
            to: Some(to.as_slice()),
            files: made,
            bytes,
        }
        .json();
        let items = r.top_made();
        if items.len() > super::refs::MOST_THINGS {
            detail["items"] = json!([]);
            detail["tooMany"] = json!(true);
        } else {
            detail["items"] = Value::Array(items);
        }
        detail["across"] = json!(true);
        // The drive's name, for the words of an Undo asked while it is away.
        let key = if job.drive_from.is_empty() {
            &job.drive_to
        } else {
            &job.drive_from
        };
        detail["driveName"] =
            json!(super::copy_sides::named_in(&lines, key).unwrap_or_else(|| self.drive_name(key)));
        detail["fromPlace"] = json!(job.place_from);
        detail["toPlace"] = json!(job.place_to);
        // A cut step's batch is kept only when an original is in it, so its Undo puts that
        // back first; with none in it, the Undo has nothing to put back.
        let keep_batch = !part || went > 0;
        detail["batch"] = if keep_batch {
            binned["batch"].clone()
        } else {
            Value::Null
        };
        detail["binPlace"] = if keep_batch {
            binned["place"].clone()
        } else {
            Value::Null
        };
        detail["binned"] = if keep_batch {
            binned["binned"].clone()
        } else {
            Value::Null
        };
        detail["stayed"] = json!(stays);
        if !r.unsaved.is_empty() {
            detail["unsaved"] = json!(r.unsaved.len());
        }
        detail["left"] = json!(left);
        if ended != State::Done {
            detail["partly"] = json!(true);
        }
        let batch = detail["batch"].as_str().unwrap_or("").to_string();
        let line = self.history.add(
            Some(conn),
            self.now(),
            who,
            MOVED_ACROSS,
            &batch,
            &text,
            detail,
        )?;
        crate::safe::failpoint::hit("files_logged");
        Ok((line.seq, text))
    }
}

// ---------------------------------------------------------------------------------------------
// Undo of a move between a drive and the Archive (brief 18 j, l).

/// The drive keys of a `moved_across` line, each once.
fn drives_of(line: &crate::safe::history::Line) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["fromPlace", "toPlace"] {
        if let Some(Place::Drive(key)) = line.detail[k].as_str().and_then(Place::parse)
            && !out.contains(&key)
        {
            out.push(key);
        }
    }
    out
}

fn place_word(line: &crate::safe::history::Line, k: &str) -> String {
    line.detail[k].as_str().unwrap_or("archive").to_string()
}

impl Engine {
    /// The checks of an Undo of a move across, for a list (cheap) and at the press (with
    /// `press`, the full check of the copies, whose Safe Bin Plan is given when they are in the
    /// Archive): every drive of it there and open for changes; the copies as the move made them.
    pub(super) fn across_undo_checks(
        &self,
        conn: &Connection,
        cx: &crate::places::Ctx,
        line: &crate::safe::history::Line,
        list: &[super::undo::Item],
        press: bool,
    ) -> Result<Option<crate::safe::plan::PlanBody>> {
        for key in drives_of(line) {
            if change::part_now(&self.config, &key, change::FRESH).is_err() {
                let name = line.detail["driveName"]
                    .as_str()
                    .map_or_else(|| self.drive_name(&key), str::to_string);
                return Err(refused(format!(
                    "{name} is away or not open for changes, so this move cannot be undone now. Nothing was changed."
                )));
            }
        }
        let to = place_word(line, "toPlace");
        if to == "archive" {
            if press {
                return Ok(Some(self.copy_made_checks(conn, cx, line, list)?));
            }
            self.copy_list_state(cx, list)?;
        } else {
            self.drive_copy_made_checks(cx, &to, line, list)?;
        }
        Ok(None)
    }

    /// The originals of the move still in their Safe Bin batch: the item numbers (a drive's)
    /// or how many (the Archive's).
    fn across_in_bin(
        &self,
        conn: &Connection,
        line: &crate::safe::history::Line,
    ) -> Result<Vec<u32>> {
        let batch = line.detail["batch"].as_str().unwrap_or("");
        if batch.is_empty() {
            return Ok(Vec::new());
        }
        let moved = crate::safe::manifest::State::Moved;
        match Place::parse(&place_word(line, "fromPlace")) {
            Some(Place::Drive(key)) => {
                let (_lock, top) = change::begin(&self.config, &key, change::FRESH, None)?;
                let Some(b) = top
                    .bin(false)?
                    .and_then(|bin| bin::open_batch(&bin, batch.as_bytes()))
                else {
                    return Ok(Vec::new());
                };
                Ok(b.batch
                    .items
                    .values()
                    .filter(|s| s.state == moved)
                    .map(|s| s.item.n)
                    .collect())
            }
            _ => {
                let mut stmt =
                    conn.prepare("SELECT n FROM bin_items WHERE batch=?1 AND state=?2 ORDER BY n")?;
                let rows = stmt
                    .query_map(params![batch, moved.word()], |r| r.get::<_, u32>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        }
    }

    /// The top the originals of the move came from, when it can be opened now.
    fn across_from_root(&self, line: &crate::safe::history::Line) -> (Place, Option<Folder>) {
        let from = Place::parse(&place_word(line, "fromPlace")).unwrap_or(Place::Archive);
        let root = match &from {
            Place::Drive(key) => match change::begin(&self.config, key, change::FRESH, None) {
                Ok((_l, top)) => top.top.open_self().ok(),
                Err(_) => None,
            },
            _ => self.root().ok().and_then(|r| r.open_self().ok()),
        };
        (from, root)
    }

    /// The originals that stand at their own paths again and may not be saved on the disk there.
    fn across_back_unsaved(
        &self,
        conn: &Connection,
        line: &crate::safe::history::Line,
    ) -> Result<Vec<Vec<u8>>> {
        let (from, Some(root)) = self.across_from_root(line) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for h in str_list(&line.detail["binned"]) {
            let path = hex::decode(h)?;
            if crate::safe::verify::find(&root, &path).is_ok()
                && crate::safe::unsaved::at_risk(conn, &from, &root, &path)?
            {
                out.push(path);
            }
        }
        Ok(out)
    }

    /// Whether every original the move sent to a Safe Bin stands at its own path again (a
    /// first Undo put them back, and its second half could not run then).
    fn across_back_already(&self, line: &crate::safe::history::Line) -> bool {
        let binned = str_list(&line.detail["binned"]);
        if binned.is_empty() {
            return false;
        }
        let (_, Some(root)) = self.across_from_root(line) else {
            return false;
        };
        binned
            .iter()
            .all(|h| hex::decode(h).is_ok_and(|p| crate::safe::verify::find(&root, &p).is_ok()))
    }

    /// The press of an Undo of a move across: the originals back from their bin first, then
    /// the copies to their own place's Safe Bin (the Archive's at once; a drive's by the delete
    /// job). Its History lines: Put back's, and the copies' Safe Bin move naming this line.
    pub(super) fn undo_across(
        &self,
        conn: &Connection,
        who: &Who,
        cx: &crate::places::Ctx,
        line: &crate::safe::history::Line,
        list: &[super::undo::Item],
    ) -> Result<(String, Option<i64>)> {
        let body = self.across_undo_checks(conn, cx, line, list, true)?;
        let batch = line.detail["batch"].as_str().unwrap_or("").to_string();
        let from = place_word(line, "fromPlace");
        let to = place_word(line, "toPlace");
        if !batch.is_empty() {
            let in_bin = self.across_in_bin(conn, line)?;
            if in_bin.is_empty() {
                let unsaved = self.across_back_unsaved(conn, line)?;
                if !unsaved.is_empty() {
                    let paths: Vec<&[u8]> = unsaved.iter().map(Vec::as_slice).collect();
                    return Err(refused(format!(
                        "The originals were put back.{} The copies stay where they are.",
                        crate::safe::unsaved::words(
                            &paths,
                            &self.disk_name(&from),
                            crate::safe::unsaved::Keep::Copy
                        )
                    )));
                }
                if !self.across_back_already(line) {
                    return Err(refused(
                        "The originals are not in the Safe Bin any more (put back or deleted), so Undo cannot bring them back. Nothing was changed.",
                    ));
                }
            } else {
                match Place::parse(&from) {
                    Some(Place::Drive(key)) => {
                        // Each original back in turn; one that cannot go back (a name taken
                        // meanwhile) stays in the drive's Safe Bin, and the words say what
                        // was done (safety review round 1 SHOULD 5).
                        let (mut back, mut stays) = (0usize, Vec::new());
                        for n in in_bin {
                            match self.drive_put_back(conn, who, &key, &batch, n, None) {
                                Ok((words, unsaved)) => {
                                    back += 1;
                                    if unsaved {
                                        stays.push(words);
                                    }
                                }
                                Err(e) => match e.downcast_ref::<Refusal>() {
                                    Some(r) => stays.push(
                                        r.text
                                            .trim_end_matches(" Nothing was changed.")
                                            .to_string(),
                                    ),
                                    None => return Err(e),
                                },
                            }
                        }
                        if let Some(first) = stays.first() {
                            if back == 0 {
                                return Err(refused(format!("{first} Nothing was changed.")));
                            }
                            let more = if stays.len() > 1 {
                                format!(" {} more stayed too.", stays.len() - 1)
                            } else {
                                String::new()
                            };
                            return Ok((
                                format!(
                                    "Undone in part: {} put back. {first}{more} The copies stay where they are; Undo can be pressed again.",
                                    count(back as i64, "original", "originals")
                                ),
                                None,
                            ));
                        }
                    }
                    _ => {
                        let out = self.put_back(who, crate::safe::back::Target::Batch(&batch))?;
                        if !out.not_back.is_empty() || out.back.iter().any(|r| r.unsaved) {
                            return Ok((
                                format!(
                                    "Undone in part: {} The copies stay where they are; Undo can be pressed again.",
                                    out.text
                                ),
                                None,
                            ));
                        }
                    }
                }
            }
        }
        let what = format!("the move of {}", self.made_words(list));
        if to == "archive" {
            let Some(lock) = self.try_lock()? else {
                return Err(refused(self.busy_words()));
            };
            let _holding = self.holding("the Undo");
            let body = body.ok_or_else(|| anyhow!("the copies' Plan was not made"))?;
            let of = crate::safe::run::UndoOf {
                seq: line.seq,
                what,
            };
            let said = self.undo_by_delete(&lock, conn, who, &of, list, body)?;
            self.changed_now();
            return Ok((format!("The originals are back. {said}"), None));
        }
        let wires: Vec<_> = list
            .iter()
            .map(|i| super::undo::rel_at(&to, &i.to))
            .collect();
        let plan =
            self.drive_delete_plan(conn, who, &wires, false, crate::safe::manifest::NEVER)?;
        let word = plan["id"].as_str().unwrap_or_default().to_string();
        self.mark_drive_undo(conn, &word, line.seq)?;
        let (job, _) = self.drive_delete_press(
            conn,
            who,
            &word,
            plan["button"].as_str().unwrap_or(""),
            super::plan::TYPED,
        )?;
        self.changed_now();
        Ok((
            format!(
                "The originals are back in {}. The copies go to the drive's Safe Bin as a job; History says when it is done.",
                self.config.root.name
            ),
            Some(job),
        ))
    }
}
