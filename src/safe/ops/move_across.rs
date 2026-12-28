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
//! Bin; it is refused in words, nothing changed, while a drive of it is away or read-only. A
//! copy goes only while every original of it stands at its own path again with the size, time
//! and fingerprint of the job's journal (`why_copy_stays`): never by a name alone. The copy of
//! an original that was deleted for good, or of which this cannot be shown, stays.

use super::copy_list::{Counted, Replay};
use super::copy_sides::Sides;
use super::plan::Plan;
use super::refs::said;
use super::{Action, FileJob, State, Step};
use crate::drives::bin::{self, MovedIn};
use crate::drives::change;
use crate::gate::Gate;
use crate::paths::{at_or_below, join};
use crate::places::{FsKind, Place};
use crate::safe::back::BatchDir;
use crate::safe::disk::{self, Folder, Kind};
use crate::safe::manifest;
use crate::safe::{Engine, Refusal, Who, count, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The History kind of a move between a drive and the Archive (route plan section 1).
pub const MOVED_ACROSS: &str = "moved_across";

/// A move between two different drives (BT.1 4: listed for later).
pub const TWO_DRIVES: &str =
    "Moving from one drive to another is not possible yet. Nothing was changed.";

/// So many bytes or more are not read while a page waits for its answer.
pub(super) fn much(bytes: i64) -> bool {
    bytes >= crate::safe::failpoint::much(2 << 30)
}

/// Journal words of the bin step.
const CHECKED: &str = "across_check";
const BATCH: &str = "across_batch";
const DONE_ONE: &str = "across_done";
/// One that an earlier `across_done` said was in the drive's Safe Bin, and that never came there
/// (`NewBatch::never_came`). A program from before it passes it by.
const NEVER_CAME: &str = "across_never_came";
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
/// count. (TidyDrive's own names were never copied, so one of those is new too.)
fn something_new(
    dir: &Folder,
    path: &[u8],
    known: &HashSet<Vec<u8>>,
) -> Result<bool, rustix::io::Errno> {
    for name in dir.names()? {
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

/// Whether the numbers a copy has now can be held against those it was made with: not on a drive
/// that was away since, and not on the formats that give a file a new number when they like.
fn numbers_hold(sides: &Sides) -> bool {
    use crate::places::WinFs;
    sides.inode_trusted(!sides.to_archive())
        && !matches!(sides.to_fs, FsKind::Windows(WinFs::Vfat | WinFs::Exfat))
}

/// Why a copy the job made is not there any more as it was made, or None when it is: a plain
/// file of that size and modified time (as near as the drive's format keeps it), and the very
/// same file where its numbers can be trusted (M7; T8 safety review, R2-3). With `read` its
/// content is read and compared too, but for one in the Archive that has all five facts it was
/// made with: nobody can set a change time back there.
fn copy_not_as_made(
    sides: &Sides,
    m: &super::copy_list::MadeFile,
    read: bool,
) -> Result<Option<&'static str>, rustix::io::Errno> {
    let st = match crate::safe::verify::find(&sides.dst, &m.to) {
        Ok(f) => f.stat,
        Err(rustix::io::Errno::NOENT) => return Ok(Some("is not there any more")),
        Err(e) => return Err(e),
    };
    let same = st.kind == Kind::File
        && st.size == m.size
        && crate::safe::unsaved::as_given(sides.to_fs, st.mtime_ns, m.mtime)
        && (!numbers_hold(sides) || (st.dev, st.ino) == (m.dev, m.ino));
    let untouched = sides.to_archive() && m.is_as_made(&st) && !sides.dst.times_untrusted()?;
    let same =
        same && (!read || untouched || hash_at(&sides.dst, &m.to)?.as_ref() == Some(&m.hash));
    Ok((!same).then_some("changed after it was made"))
}

/// Why a chosen thing may not go to the Safe Bin after the copy, or None when all of it was
/// copied, every copy still stands as it was made, and every source file still has its copy's
/// fingerprint (M7).
///
/// `read`: the copies are read again too (`looked_away`). `fp` is given the fingerprint (hex) a
/// chosen file was checked against, or the digest of a chosen folder, for its bin step.
fn why_it_stays(
    conn: &Connection,
    sides: &Sides,
    r: &Replay,
    c: &Counted,
    top: &[u8],
    read: bool,
    fp: &mut Option<String>,
) -> Result<Option<String>, rustix::io::Errno> {
    *fp = None;
    let under = |hexed: &str| hex::decode(hexed).is_ok_and(|p| at_or_below(&p, top));
    if let Some(own) = c.left.iter().filter(|l| under(&l.from)).find_map(|l| {
        let (_, name) = crate::safe::verify::split(&hex::decode(&l.from).ok()?);
        super::copy::ours(&name).then(|| String::from_utf8_lossy(&name).into_owned())
    }) {
        return Ok(Some(format!(
            "not all of it could be copied: {own} in it has a name that TidyDrive keeps for itself"
        )));
    }
    if c.left.iter().any(|l| under(&l.from)) {
        return Ok(Some("not all of it could be copied".into()));
    }
    let works: Vec<_> = c.work.iter().filter(|w| under(&w.from)).collect();
    if works.is_empty() {
        return Ok(Some("it was not copied".into()));
    }
    let mut known = HashSet::new();
    let mut hashes = std::collections::HashMap::new();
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
            if let Some(why) = copy_not_as_made(sides, m, read)? {
                return Ok(Some(format!("the copy of {} {why}", said(&from))));
            }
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
        hashes.extend(now.map(|h| (from, h)));
    }
    let found = match crate::safe::verify::find(&sides.src, top) {
        Ok(f) => f,
        Err(rustix::io::Errno::NOENT) => return Ok(Some("it is not there any more".into())),
        Err(e) => return Err(e),
    };
    if found.stat.kind == Kind::Folder {
        const NEW: &str = "something new is in it since it was copied";
        let dir = found.parent.open(&found.name)?;
        if something_new(&dir, top, &known)? {
            return Ok(Some(NEW.into()));
        }
        // What all of it must read as when it goes: what comes into it, or changes, after this
        // check keeps it where it is.
        match super::undo_copy::digest_as_made(&dir, top, &hashes) {
            Some(digest) => *fp = Some(hex::encode(digest)),
            None => return Ok(Some(NEW.into())),
        }
    }
    Ok(None)
}

/// Whether the bin step was taken up again after its check: the program started again, or the
/// drive was away or gave an error. Whatever the check found may be another now (a drive can have
/// been changed on another computer meanwhile), so it is made again.
fn again_after_check(lines: &[Value]) -> bool {
    let checked_at = lines.iter().rposition(|l| l.get(CHECKED).is_some());
    checked_at.is_some_and(|at| {
        lines[at..]
            .iter()
            .any(|l| l["step"] == Step::Bin.word() || l.get(super::copy_sides::AWAY).is_some())
    })
}

/// Whether nobody watched the copies for a while since the `check` step read them all: a step was
/// begun a second time, as the program started again, or the drive was away or gave an error. A
/// copy can have been written over meanwhile with its size and time put back.
fn looked_away(lines: &[Value]) -> bool {
    let read_at = (lines.iter()).rposition(|l| l["step"] == Step::Check.word());
    let Some(at) = read_at else {
        return true;
    };
    let mut begun: HashSet<&str> = HashSet::new();
    lines[at..].iter().any(|l| {
        l.get(super::copy_sides::AWAY).is_some()
            || l["step"].as_str().is_some_and(|s| !begun.insert(s))
    })
}

/// The Safe Bin Plan the job made after its last check, when it made one.
fn plan_since_check(lines: &[Value]) -> Option<&Value> {
    let from = lines
        .iter()
        .rposition(|l| l.get(CHECKED).is_some())
        .unwrap_or(0);
    lines[from..].iter().rev().find_map(|l| l.get(RUN_PLAN))
}

fn plan_state(conn: &Connection, id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT state FROM cleanup_plans WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?)
}

/// The Safe Bin batch of the Archive a job's bin step made, written with it.
fn batch_of_job(conn: &Connection, id: i64) -> Option<String> {
    conn.query_row(
        "SELECT json_extract(result,'$.batch') FROM file_jobs WHERE id=?1",
        [id],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// The paths (hex) of the items that went to a drive batch, in their order; also one that was put
/// back or deleted for good since.
fn moved_paths(b: &bin::DriveBatch) -> Vec<String> {
    b.batch
        .items
        .values()
        .filter(|s| s.moved_at.is_some())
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
    let last_part = lines.iter().rposition(|l| l.get(PART_BINNED).is_some());
    let mut binned: Vec<String> = Vec::new();
    for (at, l) in lines.iter().enumerate() {
        let path = |key: &str| {
            let i = l.get(key)?.as_u64()? as usize;
            let t = plan.things.get(i)?;
            Some((i, hex::encode(t.path_bytes())))
        };
        let mut came = Vec::new();
        if let Some((i, h)) = path(DONE_ONE)
            && !stayed.iter().any(|(s, _)| *s == i)
        {
            came.push(h);
        }
        if let Some(part) = l.get(PART_BINNED).filter(|_| last_part == Some(at))
            && part["batch"].as_str() == Some(batch.as_str())
        {
            came.extend(str_list(&part["binned"]));
        }
        for h in came {
            if !binned.contains(&h) {
                binned.push(h);
            }
        }
        if let Some((_, h)) = path(NEVER_CAME) {
            binned.retain(|b| *b != h);
        }
    }
    let key = &job.drive_from;
    Some(json!({
        "batch": batch, "place": format!("bin:{key}"), "binned": binned,
        "stays": stayed.into_iter().map(|(_, w)| w).collect::<Vec<_>>(), "part": true,
    }))
}

/// The originals of a move from a drive that the journal says are done: in the drive's Safe Bin, or
/// they stayed.
fn done_ones(lines: &[Value]) -> HashSet<usize> {
    let mut out = HashSet::new();
    for l in lines {
        let n = |key: &str| l.get(key).and_then(Value::as_u64).map(|n| n as usize);
        if let Some(i) = n(DONE_ONE) {
            out.insert(i);
        }
        if let Some(i) = n(NEVER_CAME) {
            out.remove(&i);
        }
    }
    out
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
        // has none: it is made again. So is one from before a stop of the program: the drive with
        // the copies can have been changed since. Only when its Safe Bin Plan ran already is it
        // kept. (Things of a drive are checked again in their own step, one by one.)
        let from_archive = job.place_from == "archive";
        let old_plan = plan_since_check(&lines).and_then(|p| p["id"].as_str());
        let ran = match old_plan {
            // Refused by a check that a stop then cut before it was written down: made again.
            Some(id) => !matches!(
                plan_state(conn, id)?.as_deref(),
                Some(crate::safe::run::PRESSED | "refused")
            ),
            None => false,
        };
        let again = again_after_check(&lines);
        let checked = lines
            .iter()
            .rev()
            .find_map(|l| l.get(CHECKED).cloned())
            .filter(|c| !from_archive || ran || (!again && c["seal"].is_object()));
        let checked = match checked {
            Some(c) => c,
            None => {
                let r = Replay::of(&lines);
                let counted = r
                    .counted
                    .as_ref()
                    .ok_or_else(|| anyhow!("the journal of job {} has no work list", job.id))?;
                let sides = self.copy_sides(job)?;
                let read = looked_away(&lines);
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
                        why_it_stays(conn, &sides, &r, counted, &t.path_bytes(), read, &mut fp)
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
                // Nothing runs the Plan of the check before this one: refused before the new check is
                // written down, as an older program would go on with it after a stop between the two.
                if let Some(id) = old_plan {
                    conn.execute(
                        "UPDATE cleanup_plans SET state='refused' WHERE id=?1 AND state=?2",
                        params![id, crate::safe::run::PRESSED],
                    )?;
                }
                crate::safe::failpoint::hit("across_checked_again");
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
    /// fingerprint its copy was checked against; after the step was cut, every thing not yet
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
        let mut done = done_ones(lines);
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
        let held = change::JobDrive::start(&self.config, &key, dev)?;
        let mut batch: Option<bin::NewBatch> = None;
        if let Some(id) = &batch_id {
            let _l = held.file(&self.config)?;
            let b = bin::JobBatch::open(&held.top, id)?;
            for i in self.note_across_never_came(job, plan, (&b, id), lines)? {
                done.remove(&i);
            }
            batch = b.there();
        }
        // What the batch holds as moved went, also when the program stopped before the journal
        // had its line: it is not looked for again, and never said to have stayed.
        if let Some(nb) = &batch {
            let moved: HashSet<String> = moved_paths(&nb.b).into_iter().collect();
            for &i in go {
                if moved.contains(&hex::encode(plan.things[i].path_bytes())) && done.insert(i) {
                    self.files_journal()
                        .add(job.id, json!({DONE_ONE: i}), self.now())?;
                }
            }
        }
        let left: Vec<usize> = go
            .iter()
            .copied()
            .filter(|i| !done.contains(i) && !stayed.contains(i))
            .collect();
        // The step was cut after the check: every thing not yet gone is checked against its copy
        // again (it may have been changed on another computer meanwhile).
        let mut recheck_out: Vec<(usize, String)> = Vec::new();
        if again_after_check(lines) && !left.is_empty() {
            let r = Replay::of(lines);
            let counted = r
                .counted
                .as_ref()
                .ok_or_else(|| anyhow!("the journal of job {} has no work list", job.id))?;
            let sides = self.copy_sides(job)?;
            for &i in &left {
                let t = &plan.things[i];
                let mut fp = None;
                match why_it_stays(conn, &sides, &r, counted, &t.path_bytes(), true, &mut fp) {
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
                crate::safe::failpoint::hit("across_binned");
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
            .filter(|s| s.moved_at.is_some())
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
        let known = plan_since_check(&lines).cloned();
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
                        false,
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
        // Test builds: a stop with the Plan written down and nothing moved yet.
        crate::safe::failpoint::hit("across_planned");
        let state = plan_state(conn, &plan_id)?;
        if state.as_deref() != Some(crate::safe::run::PRESSED) {
            // It ran before a restart (the start finished a cut batch off): what is in its
            // batch is what went.
            let batch = batch_of_job(conn, job.id);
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
        // It stopped before the last one: those that are left stayed too.
        if let Some(why) = out.stopped.filter(|_| out.not_moved > 0) {
            stays.push(format!(
                "{} stayed where {}: {}.",
                count(out.not_moved, "thing", "things"),
                if out.not_moved == 1 {
                    "it was"
                } else {
                    "they were"
                },
                why.trim_end_matches('.')
            ));
        }
        Ok(json!({
            "batch": out.batch, "place": "bin", "files": out.moved_files, "bytes": out.bytes,
            "binned": out.moved_paths,
            "stays": stays,
        }))
    }

    /// For a move from the Archive whose bin step did not end (no `across_bin` line: a stop was
    /// asked and the program was killed): what its batch holds, which the start finished off.
    fn archive_part_binned(
        &self,
        conn: &Connection,
        job: &FileJob,
        plan: &Plan,
        lines: &[Value],
    ) -> Option<Value> {
        let made = plan_since_check(lines)?;
        let batch = batch_of_job(conn, job.id)?;
        // One that is not finished cannot say yet what stayed (`across_history`).
        if self.batch_is_open(conn, &batch).unwrap_or(true) {
            return None;
        }
        let (files, bytes) = self.archive_batch_size(conn, &batch);
        let binned = self.archive_batch_paths(conn, Some(&batch));
        let went = |path: &[u8]| {
            let mut all = binned.iter().filter_map(|h| hex::decode(h).ok());
            all.any(|b| at_or_below(&b, path))
        };
        let part = !plan.things.iter().all(|t| went(&t.path_bytes()));
        Some(json!({
            "batch": batch, "place": "bin", "files": files, "bytes": bytes, "binned": binned,
            "stays": str_list(&made["stays"]), "part": part,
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

    fn archive_batch(&self, batch: &str) -> Result<Option<BatchDir>> {
        match self.bin(&self.root()?, false)? {
            Some(bin) => BatchDir::open(&bin, batch),
            None => Ok(None),
        }
    }

    /// The Archive's batch of a move at the press of its Undo, finished first when a stop had cut
    /// it. None: it is not there any more.
    fn batch_for_undo(&self, conn: &Connection, batch: &str) -> Result<Option<BatchDir>> {
        let Some(_lock) = self.try_lock()? else {
            return Err(refused(self.busy_words()));
        };
        let settled = (|| {
            let Some(mut bd) = self.archive_batch(batch)? else {
                return Ok(None);
            };
            if is_cut(&bd) {
                let root = self.root()?;
                // A removal that was cut is finished too: first what can be its kept copy, as for
                // a put back.
                if let Some(bin) = self.bin(&root, false)? {
                    self.settle_put_backs(&root, &bin, Some(conn))?;
                }
                let Some(now) = self.archive_batch(batch)? else {
                    return Ok(None);
                };
                bd = now;
                self.finish_batch(&root, &mut bd, Some(conn))?;
                crate::safe::mirror::write(conn, &bd.batch)?;
            }
            Ok::<_, anyhow::Error>(Some(bd).filter(|bd| !is_cut(bd)))
        })();
        match settled {
            Ok(Some(bd)) => Ok(Some(bd)),
            Ok(None) if self.archive_batch(batch).is_ok_and(|b| b.is_none()) => Ok(None),
            other => {
                if let Err(e) = other {
                    tracing::warn!(batch, problem = %format!("{e:#}"), "the batch of a move could not be finished for its Undo");
                }
                Err(refused(
                    "What went of the originals to the Safe Bin cannot be told now. Try again later. Nothing was changed.",
                ))
            }
        }
    }

    /// Writes down which originals the journal has as in the batch `id` of the drive's Safe Bin,
    /// and that never came there (`JobBatch::never_came`).
    fn note_across_never_came(
        &self,
        job: &FileJob,
        plan: &Plan,
        (batch, id): (&bin::JobBatch, &str),
        lines: &[Value],
    ) -> Result<Vec<usize>> {
        let begun = |l: &Value| l.get(BATCH).and_then(Value::as_str) == Some(id);
        let at = lines.iter().position(begun).unwrap_or(lines.len());
        let mut went = done_ones(&lines[at..]);
        for l in lines.iter().filter_map(|l| l.get(STAYED_ONE)) {
            went.retain(|i| l["i"].as_u64() != Some(*i as u64));
        }
        let paths = went.into_iter();
        let paths = paths.filter_map(|i| Some((i, plan.things.get(i)?.path_bytes())));
        let out = batch.never_came(&self.history, id, paths.collect())?;
        for i in &out {
            self.files_journal()
                .add(job.id, json!({ NEVER_CAME: i }), self.now())?;
        }
        Ok(out)
    }

    /// For a move from a drive that was asked to stop, and the program was killed before it did:
    /// what the drive's manifest holds as moved is journaled now, when the drive is there. The
    /// kill can have come between the move of an original and its line in the journal, and that
    /// original must be in History and in Undo too.
    /// A copy of the drive is not asked: it would say that nothing ever came to its Safe Bin.
    pub(super) fn note_binned_before_kill(&self, conn: &Connection, job: &FileJob) -> Result<()> {
        let Some(Place::Drive(key)) = Place::parse(&job.place_from) else {
            return Ok(());
        };
        let lines = self.files_journal().lines(job.id);
        let Some(at) = lines.iter().rposition(|l| l.get(BATCH).is_some()) else {
            return Ok(());
        };
        // An older `across_part` line is of a step that went on after it.
        if lines[at..].iter().any(|l| l.get(BINNED).is_some()) {
            return Ok(());
        }
        let id = lines[at][BATCH].as_str().unwrap_or("");
        self.right_drives(conn, job)?;
        let (_lock, top) = change::begin(&self.config, &key, change::FRESH, None)?;
        // One it was moving is looked for in the batch.
        let b = bin::JobBatch::open(&top, id)?;
        if let Ok(plan) = serde_json::from_value::<Plan>(job.body.clone()) {
            self.note_across_never_came(job, &plan, (&b, id), &lines)?;
        }
        let Some(bin::NewBatch { b, .. }) = b.there() else {
            return Ok(());
        };
        self.files_journal().add(
            job.id,
            json!({PART_BINNED: {"batch": id, "binned": moved_paths(&b)}}),
            self.now(),
        )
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
                  AND at>=?3 ORDER BY seq LIMIT 1",
                params![MOVED_ACROSS, job.id, job.created],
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
                if job.place_from == "archive" {
                    self.archive_part_binned(conn, job, &plan, &lines)
                } else {
                    part_binned(job, &plan, &lines)
                }
            })
            .unwrap_or(Value::Null);
        // Cut in the bin step of the Archive: its batch says what is known of what went.
        let mut cut = match super::load(conn, job.id)?.map(|j| j.result["batch"].clone()) {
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
        // A finished batch that never got an original: they stayed, and Undo puts none back.
        if job.place_from == "archive"
            && let Some(batch) = binned["batch"].as_str()
            && !self.batch_is_open(conn, batch)?
            && self.archive_batch(batch).is_ok_and(|b| nothing_went(&b))
        {
            for k in ["batch", "place", "binned"] {
                binned[k] = Value::Null;
            }
            cut = None;
        }
        // An original that a stop left neither here nor there: it did not stay.
        let lost: Vec<String> = match binned["batch"].as_str() {
            Some(batch) if job.place_from == "archive" && !self.batch_is_open(conn, batch)? => {
                let bd = self.archive_batch(batch).ok().flatten();
                bd.iter()
                    .flat_map(|bd| bd.batch.items.values())
                    .filter(|s| s.state == manifest::State::NotMoved)
                    .filter_map(|s| {
                        let why = s.held.as_ref()?;
                        Some(format!(" {}: {why}.", said(&s.item.path_bytes())))
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        // The bin step did not end: what went is said by count, and the rest stayed.
        let part = binned["part"].as_bool().unwrap_or(false);
        let checked = lines
            .iter()
            .rev()
            .find_map(|l| l.get(CHECKED).cloned())
            .unwrap_or(Value::Null);
        let who = &job.who.name_now(conn);
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let made = r.made.len() as i64;
        let bytes: i64 = r.made.iter().map(|m| m.size).sum();
        let on = |place: &str| match Place::parse(place) {
            Some(Place::Drive(key)) => format!(" on {}", self.drive_name(&key)),
            _ => format!(" in {}", self.config.root.name),
        };
        let from_words = match plan.things.as_slice() {
            [one] => said(&one.path_bytes()),
            many => format!(
                "{} in {}",
                count(many.len() as i64, "thing", "things"),
                said(&crate::shield::folder_of_all(
                    many.iter().map(|t| t.path_bytes())
                ))
            ),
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
        if let Some(batch) = cut.as_ref().filter(|_| went > 0 || lost.is_empty()) {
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
                " The originals of {} are in {}{}.",
                count(went, "thing", "things"),
                if job.place_from == "archive" {
                    "the Archive's Safe Bin"
                } else {
                    "the drive's own Safe Bin, kept until they are deleted by hand"
                },
                if (went as usize) < plan.things.len() && lost.is_empty() {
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
        } else if lost.is_empty() {
            text.push_str(" The originals stayed where they were.");
        }
        text.extend(lost);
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
        super::ended::say(&mut detail, ended);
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

/// Whether a batch has an item a stop left half done.
fn is_cut(bd: &BatchDir) -> bool {
    use manifest::State::*;
    let mut items = bd.batch.items.values();
    items.any(|s| matches!(s.state, Planned | Moving | PuttingBack | Purging))
}

/// Whether a batch that is there never got a thing. One held was found neither in its place nor in
/// the Safe Bin: that one did not stay.
fn nothing_went(bd: &Option<BatchDir>) -> bool {
    bd.as_ref().is_some_and(|bd| {
        let mut items = bd.batch.items.values();
        items.all(|s| s.state == manifest::State::NotMoved && s.held.is_none())
            && bd
                .items()
                .is_ok_and(|f| f.names().is_ok_and(|n| n.is_empty()))
    })
}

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

/// "<copy> stays where it is: its original, <path>, <why>."
fn stays_words(copy: &[u8], original: Option<&[u8]>, why: &str) -> String {
    let of = original.map_or(String::new(), |o| format!(", {},", said(o)));
    format!("{} stays where it is: its original{of} {why}.", said(copy))
}

/// The words of the originals that changed in the Safe Bin.
fn changed_words(changed: &[String]) -> String {
    match changed {
        [] => String::new(),
        [one] => format!(" {one}"),
        [one, more @ ..] => format!(" {one} {} more changed there too.", more.len()),
    }
}

/// What the delete job of an Undo of a move across asks each copy with (`Engine::copy_goes`).
pub(super) struct Across {
    r: Replay,
    now_at: NowAt,
}

/// The five facts of each original as it was when it was compared (`why_copy_stays`), by path.
pub(super) type Seen = Vec<(Vec<u8>, (i64, i64, i64, i64, i64))>;

/// Whether each original is still as it was seen: asked again just before its copy goes, as the
/// comparing can take long. Gives the first that is not.
fn not_as_seen(root: &Folder, seen: &Seen) -> Option<Vec<u8>> {
    let is = |(path, facts): &&(Vec<u8>, _)| {
        crate::safe::verify::find(root, path).is_ok_and(|f| f.stat.five_facts() == *facts)
    };
    seen.iter().find(|s| !is(s)).map(|(path, _)| path.clone())
}

/// Where the originals of a move stand now: a folder above them can have been renamed or moved
/// since (`renames.jsonl` beside the Safe Bin), and Put back goes to the new place; and one can
/// have come back under another name.
#[derive(Default)]
pub(super) struct NowAt {
    renames: Vec<(Vec<u8>, Vec<u8>)>,
    back: HashMap<Vec<u8>, Vec<u8>>,
    /// Whether the originals are read for their fingerprint (else only size and time are asked).
    read: bool,
    /// The originals that were deleted for good from the Safe Bin, for the words.
    gone_for_good: Vec<Vec<u8>>,
    /// How the times of the drive they came from compare.
    times: Option<bin::Times>,
}

impl NowAt {
    fn of(&self, path: &[u8]) -> Vec<u8> {
        let mut at = path.to_vec();
        for (from, to) in &self.renames {
            // Not of the very path: while the original was in the Safe Bin another thing can
            // have had its name (as `Batch::follow_renames`).
            if at != *from
                && let Some(n) = crate::paths::rename_path(&at, from, to)
            {
                at = n;
            }
        }
        for (item, to) in &self.back {
            if at_or_below(&at, item) {
                return [to.as_slice(), &at[item.len()..]].concat();
            }
        }
        at
    }

    /// Why an original that is not at its place is not there.
    fn why_not_there(&self, path: &[u8]) -> &'static str {
        if self.gone_for_good.iter().any(|p| at_or_below(path, p)) {
            "was deleted for good, so this copy may be the only one"
        } else {
            "is not there any more"
        }
    }

    /// Whether a time written down as `was` and one read `now` are the same on a disk of `fs`.
    fn same_time(&self, fs: FsKind, was: i64, now: i64) -> bool {
        crate::safe::unsaved::as_given(fs, now, was) || self.times.is_some_and(|t| t.same(was, now))
    }
}

/// Why the copy at `copy` stays at an Undo of its move, or None when every original of it is back:
/// each file the job copied into it stands at its own path below `root` with the size, the
/// modified time (as near as that disk's format keeps it) and the fingerprint the journal has,
/// saved on the disk, and each folder it made has its folder there. A name alone shows nothing:
/// another file can have it by now. `seen` is given each original as it was when it was compared.
fn why_copy_stays(
    conn: &Connection,
    from: &Place,
    (root, fs): (&Folder, FsKind),
    r: &Replay,
    now_at: &NowAt,
    copy: &[u8],
    seen: &mut Seen,
) -> Result<Option<String>> {
    let works: HashMap<usize, &super::copy_list::Work> = (r.counted.iter())
        .flat_map(|c| &c.work)
        .map(|w| (w.n, w))
        .collect();
    let original = |n: usize| {
        let from = works.get(&n).and_then(|w| hex::decode(&w.from).ok());
        from.map(|p| now_at.of(&p))
    };
    let stays = |o: Option<&[u8]>, why: &str| Ok(Some(stays_words(copy, o, why)));
    let mut known = 0;
    for (n, f) in r.folders.iter().filter(|(_, f)| f.made) {
        if !at_or_below(&f.to, copy) {
            continue;
        }
        let Some(o) = original(*n) else {
            return stays(None, "is not in the journal");
        };
        known += 1;
        match crate::safe::verify::find(root, &o) {
            Ok(f) if f.stat.kind == Kind::Folder => {}
            Err(e) if e != rustix::io::Errno::NOENT => {
                return stays(Some(&o), "could not be read again");
            }
            _ => return stays(Some(&o), now_at.why_not_there(&o)),
        }
    }
    for m in r.made.iter().chain(&r.unsaved) {
        if !at_or_below(&m.to, copy) {
            continue;
        }
        let Some(o) = original(m.n) else {
            return stays(None, "is not in the journal");
        };
        known += 1;
        let st = match crate::safe::verify::find(root, &o) {
            Ok(f) => f.stat,
            Err(rustix::io::Errno::NOENT) => {
                return stays(Some(&o), now_at.why_not_there(&o));
            }
            Err(_) => return stays(Some(&o), "could not be read again"),
        };
        let alike = st.kind == Kind::File
            && st.size == m.size
            && works
                .get(&m.n)
                .is_some_and(|w| now_at.same_time(fs, w.mtime, st.mtime_ns));
        let same = alike
            && (!now_at.read
                || match hash_at(root, &o) {
                    Ok(h) => h.is_some_and(|h| h == m.hash),
                    Err(_) => return stays(Some(&o), "could not be read again"),
                });
        if !same {
            return stays(Some(&o), "is not the file that was copied any more");
        }
        if crate::safe::unsaved::at_risk(conn, from, root, &o).unwrap_or(true) {
            return stays(Some(&o), "may not be saved on its disk");
        }
        seen.push((o, st.five_facts()));
    }
    if known == 0 {
        return stays(None, "is not in the journal");
    }
    Ok(None)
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
                return Ok(Some(self.copy_made_checks(conn, cx, line, list, None)?));
            }
            self.copy_list_state(cx, list)?;
        } else {
            self.drive_copy_made_checks(cx, &to, line, list, press)?;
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
    fn across_from_root(
        &self,
        line: &crate::safe::history::Line,
    ) -> (Place, Option<(Folder, FsKind)>) {
        let from = Place::parse(&place_word(line, "fromPlace")).unwrap_or(Place::Archive);
        let root = match &from {
            Place::Drive(key) => match change::begin(&self.config, key, change::FRESH, None) {
                Ok((_l, top)) => (top.top.open_self().ok()).map(|t| (t, top.part.fs_kind)),
                Err(_) => None,
            },
            _ => (self.root().ok())
                .and_then(|r| r.open_self().ok())
                .map(|t| (t, FsKind::Archive)),
        };
        (from, root)
    }

    /// The originals that stand at their own paths again and may not be saved on the disk there.
    fn across_back_unsaved(
        &self,
        conn: &Connection,
        line: &crate::safe::history::Line,
        went: &[String],
    ) -> Result<Vec<Vec<u8>>> {
        let (from, Some((root, _))) = self.across_from_root(line) else {
            return Ok(Vec::new());
        };
        let now_at = self.originals_now(line)?;
        let mut out = Vec::new();
        for h in went {
            let path = hex::decode(h)?;
            let now = now_at.of(&path);
            let one = if now == path {
                vec![path]
            } else {
                vec![path, now]
            };
            for path in one {
                if crate::safe::verify::find(&root, &path).is_ok()
                    && crate::safe::unsaved::at_risk(conn, &from, &root, &path)?
                {
                    out.push(path);
                }
            }
        }
        Ok(out)
    }

    /// The items of the batch the originals of the move went to, as they stand now.
    fn across_items(&self, line: &crate::safe::history::Line) -> Vec<manifest::ItemState> {
        let batch = line.detail["batch"].as_str().unwrap_or("");
        let found = match Place::parse(&place_word(line, "fromPlace")) {
            _ if batch.is_empty() => None,
            Some(Place::Drive(key)) => {
                change::batch_now(&self.config, &key, batch).map(|b| b.batch)
            }
            _ => (self.archive_batch(batch).ok().flatten()).map(|b| b.batch),
        };
        found.map_or_else(Vec::new, |b| b.items.into_values().collect())
    }

    /// `NowAt` of a move from the Archive; of one from a drive nothing is followed.
    fn originals_now(&self, line: &crate::safe::history::Line) -> Result<NowAt> {
        let mut out = NowAt {
            read: true,
            ..Default::default()
        };
        let from = place_word(line, "fromPlace");
        if from != "archive" {
            out.times = self.times_at(&from).ok().flatten();
            return Ok(out);
        }
        let root = self.root()?;
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(out);
        };
        let text = match disk::read_small(&bin, manifest::RENAMES) {
            Ok(t) => t,
            Err(rustix::io::Errno::NOENT) => Vec::new(),
            Err(e) => return Err(anyhow!("cannot read the renames of the Safe Bin: {e}")),
        };
        // From where the batch of the originals was made; without it, from the line's time.
        let batch = line.detail["batch"].as_str().filter(|b| !b.is_empty());
        let made = match batch {
            Some(id) => crate::safe::back::BatchDir::open(&bin, id)?,
            None => None,
        };
        // One whose name was taken came back under another: where Put back wrote that it went, or
        // where the folders renamed since have taken it.
        for s in made.iter().flat_map(|b| b.batch.items.values()) {
            let to = (s.put_back_to.as_ref()).and_then(|h| hex::decode(h).ok());
            let there = |p: &Vec<u8>| crate::safe::verify::find(&root, p).is_ok();
            if let Some(at) = to.into_iter().chain(s.putting_to.clone()).find(there) {
                out.back.insert(s.item.path_bytes(), at);
            }
        }
        let since = made.map(|b| (b.batch.renames_at, b.batch.created));
        for r in manifest::read_renames(&text) {
            let later = match since {
                Some((Some(at), _)) => r.pos >= at,
                Some((None, created)) => r.at >= created,
                None => r.at >= line.at,
            };
            if later && let (Ok(from), Ok(to)) = (hex::decode(&r.from), hex::decode(&r.to)) {
                out.renames.push((from, to));
            }
        }
        Ok(out)
    }

    /// For the delete job of an Undo of a move from the Archive to a drive: what is needed to
    /// ask, just before each copy goes, whether its original still stands (`copy_goes`). None
    /// for any other delete.
    pub(super) fn undo_of_across(&self, conn: &Connection, plan: &Plan) -> Result<Option<Across>> {
        let Some(of) = plan.undo_of else {
            return Ok(None);
        };
        let line = crate::safe::history::one(conn, of)?
            .ok_or_else(|| refused("The line of the move this undoes is not in History."))?;
        if line.kind != MOVED_ACROSS {
            return Ok(None);
        }
        let job = line.detail["job"].as_i64().unwrap_or(0);
        Ok(Some(Across {
            r: Replay::of(&self.files_journal().lines(job)),
            now_at: self.originals_now(&line)?,
        }))
    }

    /// Why the copy at `path` stays now, or None and its original as it was seen
    /// (`still_as_seen`). Its content is read, so no lock is held.
    pub(super) fn copy_goes(
        &self,
        conn: &Connection,
        across: &Across,
        path: &[u8],
    ) -> Result<(Option<String>, Seen)> {
        let root = self.root()?;
        let mut seen = Vec::new();
        let on = (&root, FsKind::Archive);
        let (from, r, at) = (&Place::Archive, &across.r, &across.now_at);
        let why = why_copy_stays(conn, from, on, r, at, path, &mut seen)?;
        Ok((why, seen))
    }

    /// Why the copy at `path` stays after all: its original is not as `copy_goes` saw it.
    pub(super) fn still_as_seen(&self, path: &[u8], seen: &Seen) -> Result<Option<String>> {
        let gone = not_as_seen(&self.root()?, seen);
        Ok(gone.map(|o| stays_words(path, Some(&o), "changed just now")))
    }

    /// For each copy of `list`: why it stays, or None when every original of it stands at its own
    /// path now, as the job's journal knows it.
    fn copies_that_stay(
        &self,
        conn: &Connection,
        line: &crate::safe::history::Line,
        list: &[super::undo::Item],
        now_at: &NowAt,
        seen: &mut Seen,
    ) -> Result<Vec<Option<String>>> {
        let job = line.detail["job"].as_i64().unwrap_or(0);
        let r = Replay::of(&self.files_journal().lines(job));
        let (from, root) = self.across_from_root(line);
        list.iter()
            .map(|i| match &root {
                Some((root, fs)) => {
                    why_copy_stays(conn, &from, (root, *fs), &r, now_at, &i.to, seen)
                }
                None => Ok(Some(stays_words(&i.to, None, "could not be looked at"))),
            })
            .collect()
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
        let mut body = self.across_undo_checks(conn, cx, line, list, true)?;
        let mut put_back = 0;
        // The words of each original that changed in the Safe Bin: they are always said.
        let mut changed: Vec<String> = Vec::new();
        let batch = line.detail["batch"].as_str().unwrap_or("").to_string();
        let from = place_word(line, "fromPlace");
        let to = place_word(line, "toPlace");
        // The Archive's batch itself says what went: the line may have been written before that
        // was known.
        let own = match from == "archive" && !batch.is_empty() {
            true => self.batch_for_undo(conn, &batch)?,
            false => None,
        };
        let stayed = batch.is_empty() || nothing_went(&own);
        // Read before the put back too: a drive's batch is taken away with its last item, and
        // only its list says which of them was deleted for good.
        let mut items = self.across_items(line);
        if !stayed {
            let mut went = str_list(&line.detail["binned"]);
            let in_bin = match &own {
                Some(bd) => {
                    let items = bd.batch.items.values();
                    went = (items.clone().filter(|s| s.moved_at.is_some()))
                        .map(|s| s.item.path.clone())
                        .collect();
                    (items.filter(|s| s.state == manifest::State::Moved))
                        .map(|s| s.item.n)
                        .collect()
                }
                None => self.across_in_bin(conn, line)?,
            };
            if !in_bin.is_empty() {
                match Place::parse(&from) {
                    Some(Place::Drive(key)) => {
                        // Each original back in turn; one that cannot go back (a name taken
                        // meanwhile) stays in the drive's Safe Bin, and the words say what
                        // was done (safety review round 1 SHOULD 5).
                        let (mut back, mut stays) = (0usize, Vec::new());
                        for n in in_bin {
                            match self.drive_put_back(conn, who, &key, &batch, n, None) {
                                Ok(b) => {
                                    back += 1;
                                    if b.unsaved {
                                        stays.push(b.words);
                                    } else if b.changed {
                                        changed.push(b.words);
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
                        put_back = back;
                    }
                    _ => {
                        let out = self.put_back(who, crate::safe::back::Target::Batch(&batch))?;
                        put_back = out.back.len();
                        changed = (out.back.iter().filter(|r| r.changed_in_bin))
                            .map(|r| {
                                let at = r.now_at.as_ref().unwrap_or(&r.path);
                                bin::back_words(at, true, None, false)
                            })
                            .collect();
                        // One put back before, or deleted for good, is not waited for: the copy
                        // of each is asked about below.
                        let more = self.archive_batch(&batch)?.is_some_and(|bd| {
                            let mut items = bd.batch.items.values();
                            is_cut(&bd) || items.any(|s| s.state == manifest::State::Moved)
                        });
                        if more || out.back.iter().any(|r| r.unsaved) {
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
            // Each that is back, also by a press or a put back before this one, under the name it
            // came back with.
            for now in self.across_items(line) {
                items.retain(|s| s.item.n != now.item.n);
                items.push(now);
            }
            went.extend(items.iter().filter_map(|s| s.put_back_to.clone()));
            went.sort();
            went.dedup();
            let unsaved = self.across_back_unsaved(conn, line, &went)?;
            if !unsaved.is_empty() {
                let paths: Vec<&[u8]> = unsaved.iter().map(Vec::as_slice).collect();
                let words = crate::safe::unsaved::words(
                    &paths,
                    &self.disk_name(&from),
                    crate::safe::unsaved::Keep::Copy,
                );
                let why = "The copies stay where they are.";
                if put_back == 0 {
                    return Err(refused(format!(
                        "The originals were put back.{words} {why}"
                    )));
                }
                let back = count(put_back as i64, "original", "originals");
                let changed = changed_words(&changed);
                return Ok((
                    format!("Undone in part: {back} put back.{changed}{words} {why}"),
                    None,
                ));
            }
        }
        // Now it is known of each original whether it is back: only its copy may go.
        let mut now_at = self.originals_now(line)?;
        now_at.gone_for_good = (items.iter())
            .filter(|s| s.state == manifest::State::Purged && !s.not_found)
            .map(|s| s.item.path_bytes())
            .collect();
        // Of many bytes only the size and the time are asked here, so that the page has its
        // answer: the job that takes the copies on a drive reads each original itself, just
        // before its copy goes. (Copies in the Archive go in this request: always read.)
        now_at.read = to == "archive" || !much(line.detail["bytes"].as_i64().unwrap_or(0));
        let mut seen = Vec::new();
        let stays = self.copies_that_stay(conn, line, list, &now_at, &mut seen)?;
        let left: Vec<&String> = stays.iter().flatten().collect();
        let go: Vec<super::undo::Item> = (list.iter().zip(&stays))
            .filter(|(_, why)| why.is_none())
            .map(|(i, _)| i.clone())
            .collect();
        let changed = changed_words(&changed);
        let part = left.first().map(|first| match left.len() {
            1 => first.to_string(),
            n => format!("{first} {} more stayed too.", n - 1),
        });
        if let Some(part) = part.as_ref().filter(|_| go.is_empty()) {
            if put_back == 0 {
                return Err(refused(format!("{part} Nothing was changed.")));
            }
            return Ok((
                format!(
                    "Undone in part: {} put back.{changed} {part}",
                    count(put_back as i64, "original", "originals")
                ),
                None,
            ));
        }
        let list = go.as_slice();
        if part.is_some() {
            body = self.across_undo_checks(conn, cx, line, list, true)?;
        }
        // What is said of the originals: that all are back, or which copies stay and why.
        let said_first = |all: String| match &part {
            None => format!("{all}{changed}"),
            Some(part) => {
                let others = if stayed {
                    "had stayed where they were"
                } else {
                    "are back"
                };
                format!("Undone in part:{changed} {part} The other originals {others}.")
            }
        };
        let what = format!("the move of {}", self.made_words(list));
        if to == "archive" {
            let Some(lock) = self.try_lock()? else {
                return Err(refused(self.busy_words()));
            };
            let _holding = self.holding("the Undo");
            // Each original again under the lock, by its facts: it was read a while ago.
            let gone = match self.across_from_root(line) {
                (_, Some((root, _))) => not_as_seen(&root, &seen),
                (_, None) => Some(Vec::new()),
            };
            if let Some(o) = gone {
                let what = match o.as_slice() {
                    [] => "The drive cannot be looked at just now.".to_string(),
                    o => format!("{} changed just now.", said(o)),
                };
                return Err(refused(format!(
                    "{what} The copies stay where they are; Undo can be pressed again."
                )));
            }
            let body = body.ok_or_else(|| anyhow!("the copies' Plan was not made"))?;
            let of = crate::safe::run::UndoOf {
                seq: line.seq,
                what,
                part: part.is_some(),
            };
            let said = self.undo_by_delete(&lock, conn, who, &of, list, body)?;
            self.changed_now();
            let first = said_first(if stayed {
                "The originals had stayed where they were.".into()
            } else {
                "The originals are back.".into()
            });
            return Ok((format!("{first} {said}"), None));
        }
        let wires: Vec<_> = list
            .iter()
            .map(|i| super::undo::rel_at(&to, &i.to))
            .collect();
        let plan = self.drive_delete_plan(conn, who, &wires, None, crate::safe::manifest::NEVER)?;
        let word = plan["id"].as_str().unwrap_or_default().to_string();
        self.mark_drive_undo(conn, &word, line.seq, part.is_some())?;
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
                "{} The copies{} go to the drive's Safe Bin as a job; History says when it is done.",
                said_first(format!(
                    "The originals are {} {}.",
                    if stayed { "still in" } else { "back in" },
                    self.config.root.name
                )),
                if part.is_some() { " of those" } else { "" }
            ),
            Some(job),
        ))
    }
}
