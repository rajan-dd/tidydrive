//! The steps of file jobs on a drive (T8). A step that is not built for drives yet refuses in
//! words, so no job ever reads a drive's paths as the Archive's.

use super::copy_sides::AWAY;
use super::job::NOT_YET;
use super::{Action, FileJob, State, Step};
use crate::gate::Gate;
use crate::safe::{Engine, Refusal, Who};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The journal key of a drive's read or write error (question B).
const IO_ERROR: &str = "io_error";

/// How often the worker asks whether a drive a job waits for is back (route plan section 4).
pub const AWAY_LOOK: std::time::Duration = std::time::Duration::from_secs(30);
/// Whether some job may wait for a drive (true at start: not looked at yet).
static ANY_AWAY: AtomicBool = AtomicBool::new(true);
static LAST_LOOK: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// After Allow changes or a stop of a waiting job: the worker's next idle look asks the drives.
pub fn look_for_away_now() {
    ANY_AWAY.store(true, Ordering::Relaxed);
    *LAST_LOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Whether some job may wait for a drive (the worker's idle tick asks before it opens the index).
pub fn any_away() -> bool {
    ANY_AWAY.load(Ordering::Relaxed)
}

/// The words of a job ended by read or write errors of a drive that is still there (planning,
/// T8 part 4, question B).
pub const IO_WORDS: &str =
    "The drive gave read or write errors. Finished files are kept; check the drive.";

/// The words of a job that waited for a drive known by its number alone.
pub const NUMBER_ALONE: &str = "This job waited for a drive that the version before knew only by its number. A copy of the drive has the same number, so TidyDrive stopped the job. What was finished is kept; for the rest, start again on the drive you mean.";

/// What became of a step's error on a drive that is still there (`io_error_on_drive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoNext {
    /// Not a read or write error of a drive of this job.
    NotIo,
    /// The first one, and the drive passed its probe again: the step goes on.
    Again,
    /// The job ended stopped, with `IO_WORDS`.
    Ended,
}

/// Whether the error is the disk's read or write error (EIO), or a file system that turned
/// itself read-only under the job after one (EROFS): the drive keys it came from among
/// `from` and `to` (empty keys are the Archive). None when it is no such error.
fn io_error_keys(e: &anyhow::Error, from: &str, to: &str) -> Option<Vec<String>> {
    use crate::safe::transfer::IoAt;
    use rustix::io::Errno;
    let io = e.chain().any(|c| {
        c.downcast_ref::<Errno>()
            .is_some_and(|x| matches!(*x, Errno::IO | Errno::ROFS))
            || c.downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error)
                .is_some_and(|n| n == Errno::IO.raw_os_error() || n == Errno::ROFS.raw_os_error())
    }) || {
        let words = format!("{e:#}");
        words.contains("(os error 5)") || words.contains("(os error 30)")
    };
    if !io {
        return None;
    }
    let keys: Vec<&str> = match e.downcast_ref::<IoAt>() {
        Some(IoAt::Source) => vec![from],
        Some(IoAt::Target | IoAt::Finish) => vec![to],
        None => vec![from, to],
    };
    let mut keys: Vec<String> = keys
        .into_iter()
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    keys.dedup();
    (!keys.is_empty()).then_some(keys)
}

/// The marks (`drives/mark.rs`) of the drives a job is made for, to be kept with it.
pub(super) fn marks_now(keys: &[&str]) -> Option<String> {
    let marks: serde_json::Map<String, serde_json::Value> = keys
        .iter()
        .filter_map(|k| crate::drives::mark::seen(k).map(|m| (k.to_string(), m)))
        .collect();
    (!marks.is_empty()).then(|| serde_json::Value::Object(marks).to_string())
}

/// The words of a job waiting for its drive (BT.1 2).
pub fn waiting_words(name: &str) -> String {
    format!("The drive is gone. Waiting for {name}. Plug it in and allow changes, or press Stop.")
}

/// Said when a delete on a drive ends while the drive cannot be asked what went.
const NOT_ASKED: &str = "The drive could not be asked whether one more thing went to its Safe Bin; look there when it is back.";

impl Engine {
    /// Refused when a drive of the job is not surely the one it was made for: a clone, or a drive
    /// that gives no serial and was unplugged meanwhile. One that is away is not asked: the job
    /// waits for it.
    pub(super) fn right_drives(&self, conn: &Connection, job: &FileJob) -> Result<()> {
        if job.drive_from.is_empty() && job.drive_to.is_empty() {
            return Ok(());
        }
        let kept: Option<String> =
            conn.query_row("SELECT marks FROM file_jobs WHERE id=?1", [job.id], |r| {
                r.get(0)
            })?;
        let kept: serde_json::Value = kept
            .and_then(|k| serde_json::from_str(&k).ok())
            .unwrap_or(serde_json::Value::Null);
        for key in [&job.drive_from, &job.drive_to] {
            if !key.is_empty()
                && crate::drives::change::part_now(&self.config, key, crate::drives::change::FRESH)
                    .is_ok()
                && !crate::drives::mark::key_is_of(kept.get(key), key)
            {
                return Err(Refusal::new(crate::drives::NOT_SURE).into());
            }
        }
        Ok(())
    }

    /// One step of a job that reads or writes a drive.
    pub(super) fn drive_job_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        _who: &Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        match (job.action, step) {
            (Action::Delete, Step::Bin) => self.drive_delete_step(conn, gate, job),
            (Action::Delete, _) => Ok(()),
            // Copy from the Archive to a drive, or inside one drive (brief 18; BT.1 4): the
            // Archive copy's steps on two roots (`copy_sides`).
            (Action::Copy, _) if Self::copy_on_drives_allowed(job) => {
                self.copy_job_step(conn, gate, _who, job, step)
            }
            // A move between a drive and the Archive (brief 18 j): copy, check, then each
            // original to its own place's Safe Bin (`move_across`).
            (Action::Move, _) if super::move_across::is_across(job) => {
                self.move_across_step(conn, gate, _who, job, step)
            }
            // A move inside one drive past what an instant one takes, or one that keeps the
            // layout of ticks: one rename each (`drive_move`).
            (Action::Move, _) if super::drive_move::is_on_one_drive(job) => {
                self.drive_move_step(conn, gate, _who, job, step)
            }
            _ => Err(Refusal::new(NOT_YET).into()),
        }
    }

    /// The copies a file job makes on drives: from the Archive to a drive, and inside one
    /// drive. Between two drives, and from a drive to the Archive (Copy to Archive does that),
    /// never.
    fn copy_on_drives_allowed(job: &FileJob) -> bool {
        match (job.drive_from.is_empty(), job.drive_to.is_empty()) {
            (true, false) => job.place_from == "archive",
            (false, false) => job.drive_from == job.drive_to,
            _ => false,
        }
    }

    /// Writes the name of each drive of the job in its journal, once: a job that waits for
    /// its drive names it, though the helper no longer lists it (code review round 1 MUST 3).
    pub(super) fn name_drives(&self, job: &FileJob) -> Result<()> {
        let lines = self.files_journal().lines(job.id);
        for key in [&job.drive_from, &job.drive_to] {
            if key.is_empty() || super::copy_sides::named_in(&lines, key).is_some() {
                continue;
            }
            let name = self.drive_name(key);
            if name == "the drive" {
                continue;
            }
            self.files_journal().add(
                job.id,
                json!({super::copy_sides::NAMED: {"key": key, "name": name}}),
                self.now(),
            )?;
        }
        Ok(())
    }

    /// A step of a drive job failed: when its drive is away now (brief 18 i), the job waits for
    /// it as "The drive is gone" (`waiting` with `result.away`), its step kept, and `true` is
    /// given. A stop asked meanwhile ends it stopped instead.
    pub(super) fn went_away(
        &self,
        conn: &Connection,
        job: &FileJob,
        step: Step,
        e: &anyhow::Error,
    ) -> Result<bool> {
        let keys: Vec<&String> = [&job.drive_from, &job.drive_to]
            .into_iter()
            .filter(|k| !k.is_empty())
            .collect();
        let Some(key) = keys
            .into_iter()
            .find(|k| crate::drives::change::away_now(&self.config, k))
        else {
            return Ok(false);
        };
        // What was found for this drive is forgotten: the mount it comes back on is probed
        // and swept once again.
        crate::drives::change::forget_probe(key);
        let name = super::copy_sides::named_in(&self.files_journal().lines(job.id), key)
            .unwrap_or_else(|| self.drive_name(key));
        let words = waiting_words(&name);
        self.files_journal().add(
            job.id,
            json!({AWAY: {"key": key, "step": step.word(), "why": format!("{e:#}")}}),
            self.now(),
        )?;
        // Kept as a planned row past its hour (`AWAY_ROW`, planning T8 part 4 A): the older
        // program never runs it, and refuses to press it.
        let waits = conn.execute(
            "UPDATE file_jobs SET state='planned', expires=?6, message=?2,
                    result=json_set(coalesce(nullif(result,''),'{}'),'$.away',json_object('key',?3,'at',?4,'name',?5))
              WHERE id=?1 AND state='running'",
            params![job.id, words, key, self.now(), name, super::AWAY_EXPIRES],
        )?;
        ANY_AWAY.store(true, Ordering::Relaxed);
        if waits == 0 {
            // Asked to stop meanwhile.
            self.files_journal()
                .add(job.id, json!({"stopped": step.word()}), self.now())?;
            let job = super::load(conn, job.id)?.unwrap_or_else(|| job.clone());
            self.finish_files_job_pub(conn, &job, State::Stopped, super::job::STOPPED)?;
        }
        tracing::warn!(job = job.id, drive = %key, "a drive job waits for its drive");
        Ok(true)
    }

    /// A step's read or write error on a drive the helper still lists (planning, T8 part 4,
    /// question B): the drive is probed again, once per job. When it passes and this is the
    /// job's first such error, the step goes on (`IoNext::Again`); when the probe fails or the
    /// error comes again, the job ends stopped with `IO_WORDS`: what was finished stays, in
    /// History and its Undo; a part-file left goes at the next writable mount (BT.1 3).
    pub(super) fn io_error_on_drive(
        &self,
        conn: &Connection,
        job: &FileJob,
        step: Step,
        e: &anyhow::Error,
    ) -> Result<IoNext> {
        let Some(keys) = io_error_keys(e, &job.drive_from, &job.drive_to) else {
            return Ok(IoNext::NotIo);
        };
        // A drive the helper no longer lists was pulled: that is the waiting path.
        if !keys
            .iter()
            .all(|k| crate::drives::change::listed_now(&self.config, k))
        {
            return Ok(IoNext::NotIo);
        }
        let before = self
            .files_journal()
            .lines(job.id)
            .iter()
            .any(|l| l.get(IO_ERROR).is_some());
        self.files_journal().add(
            job.id,
            json!({IO_ERROR: {"keys": keys, "step": step.word(), "why": format!("{e:#}")}}),
            self.now(),
        )?;
        tracing::warn!(job = job.id, problem = %format!("{e:#}"), "a drive gave a read or write error");
        if !before
            && keys
                .iter()
                .all(|k| crate::drives::change::probe_again(&self.config, k))
        {
            return Ok(IoNext::Again);
        }
        // A stick that was really pulled can still be listed for a moment after its first
        // error: asked once more, a drive that is away now is waited for (code review round 1
        // SHOULD 2).
        if keys
            .iter()
            .any(|k| crate::drives::change::away_now(&self.config, k))
        {
            return Ok(IoNext::NotIo);
        }
        self.files_journal().add(
            job.id,
            json!({"stopped": step.word(), "io": true}),
            self.now(),
        )?;
        let job = super::load(conn, job.id)?.unwrap_or_else(|| job.clone());
        self.finish_files_job_pub(conn, &job, State::Stopped, IO_WORDS)?;
        Ok(IoNext::Ended)
    }

    /// The worker's idle look at jobs waiting for a drive (brief 18 i; BT.1 1, 2): a stop asked
    /// of one ends it at once; one whose drive is back, the same UUID mounted for changes, goes
    /// on (the next step's start checks the identity and the probe again). The drives are asked
    /// at most every `AWAY_LOOK`, or at once after Allow changes (`look_for_away_now`). Gives
    /// the jobs to run now.
    pub fn away_due(&self, conn: &Connection) -> Result<Vec<i64>> {
        if !ANY_AWAY.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        let rows: Vec<(i64, String, String)> = conn
            .prepare(&format!(
                "SELECT id,state,coalesce(json_extract(result,'$.away.key'),'') FROM file_jobs
                  WHERE {} OR (state='stopping' AND json_valid(result)
                               AND json_extract(result,'$.away') IS NOT NULL)
                  ORDER BY id",
                super::AWAY_ROW
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        if rows.is_empty() {
            ANY_AWAY.store(false, Ordering::Relaxed);
            return Ok(Vec::new());
        }
        let look = {
            let mut last = LAST_LOOK.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.is_none_or(|t| t.elapsed() >= AWAY_LOOK);
            if due {
                *last = Some(std::time::Instant::now());
            }
            due
        };
        // One helper answer per drive per look, whatever the number of rows waiting for it
        // (safety review round 1 SHOULD 6, code NIT 2).
        let mut asked: std::collections::HashMap<String, bool> = Default::default();
        let mut away = |key: &str| -> bool {
            *asked
                .entry(key.to_string())
                .or_insert_with(|| crate::drives::change::away_now(&self.config, key))
        };
        let mut out = Vec::new();
        for (id, state, key) in rows {
            if state == State::Stopping.word() {
                out.push(id);
            } else if crate::drives::number_alone(&key) {
                // Made by a version that knew a drive by its number only: nobody can say which
                // drive it waits for, as a copy of the drive has the same number.
                let was = conn.execute(
                    &format!(
                        "UPDATE file_jobs SET state='stopping' WHERE id=?1 AND {}",
                        super::AWAY_ROW
                    ),
                    [id],
                )?;
                if was == 1
                    && let Some(job) = super::load(conn, id)?
                {
                    self.files_journal()
                        .add(id, json!({"stopped": "number alone"}), self.now())?;
                    self.finish_files_job_pub(conn, &job, State::Stopped, NUMBER_ALONE)?;
                }
            } else if look && !away(&key) {
                let wrong = match super::load(conn, id)? {
                    Some(job) => match self.right_drives(conn, &job) {
                        Ok(()) => false,
                        Err(e) if e.is::<Refusal>() => true,
                        Err(e) => {
                            tracing::warn!(
                                job = id,
                                "the job's drive cannot be checked now: {e:#}"
                            );
                            continue;
                        }
                    },
                    None => false,
                };
                if wrong {
                    // Another drive with the same key, or one that cannot be told from it.
                    let was = conn.execute(
                        &format!(
                            "UPDATE file_jobs SET state='stopping' WHERE id=?1 AND {}",
                            super::AWAY_ROW
                        ),
                        [id],
                    )?;
                    if was == 1
                        && let Some(job) = super::load(conn, id)?
                    {
                        self.files_journal().add(
                            id,
                            json!({"stopped": "another drive"}),
                            self.now(),
                        )?;
                        self.finish_files_job_pub(
                            conn,
                            &job,
                            State::Stopped,
                            crate::drives::NOT_SURE,
                        )?;
                    }
                    continue;
                }
                conn.execute(
                    &format!(
                        "UPDATE file_jobs SET state='waiting', result=json_remove(result,'$.away'), message=''
                          WHERE id=?1 AND {}",
                        super::AWAY_ROW
                    ),
                    [id],
                )?;
                tracing::info!(job = id, drive = %key, "the drive is back; the job goes on");
                out.push(id);
            }
        }
        Ok(out)
    }

    /// For a delete on a drive that ends before its step did: every thing the batch's manifest
    /// holds as moved gets its line in the journal, when it has none. An error when the drive
    /// cannot be asked now and something can have gone unsaid. A copy of the drive is not asked: it
    /// would say that nothing ever came to its Safe Bin.
    fn note_deleted_before_kill(&self, conn: &Connection, job: &FileJob) -> Result<()> {
        if job.action != Action::Delete {
            return Ok(());
        }
        let lines = self.files_journal().lines(job.id);
        let Some(id) = (lines.iter().rev()).find_map(|l| l.get("bin_batch")?.as_str()) else {
            return Ok(());
        };
        let Ok(plan) = serde_json::from_value::<super::plan::Plan>(job.body.clone()) else {
            return Ok(());
        };
        let done = super::drive_delete::done_of(&lines);
        if lines.iter().any(|l| l.get("bin_words").is_some()) {
            return Ok(());
        }
        use crate::drives::{bin, change};
        let asked = self
            .right_drives(conn, job)
            .and_then(|()| change::begin(&self.config, &job.drive_from, change::FRESH, None));
        let (_lock, top) = match asked {
            Ok(held) => held,
            // The journal says it of each thing.
            Err(_) if done.len() >= plan.things.len() => return Ok(()),
            Err(e) => return Err(e),
        };
        let b = bin::JobBatch::open(&top, id)?;
        self.note_never_came(job, &plan, (&b, id), &lines)?;
        let Some(nb) = b.there() else {
            return Ok(());
        };
        for (i, t) in plan.things.iter().enumerate() {
            if !done.contains_key(&i) && nb.has(&t.path_bytes()).is_some() {
                let line = serde_json::json!({"bin_done": i});
                self.files_journal().add(job.id, line, self.now())?;
            }
        }
        Ok(())
    }

    /// The end of a job on a drive: its row says what its History line says.
    pub(super) fn finish_drive_job(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<()> {
        // A kill can have come between the move of a thing and its line in the journal: what the
        // drive's manifest holds went, and is said, in History and can be undone.
        let unasked = match self.note_deleted_before_kill(conn, job) {
            Ok(()) => false,
            Err(e) => {
                tracing::warn!(job = job.id, problem = %format!("{e:#}"), "the drive was not asked what went");
                true
            }
        };
        let lines = self.files_journal().lines(job.id);
        let mut words = lines
            .iter()
            .rev()
            .find_map(|l| l.get("bin_words").and_then(serde_json::Value::as_str))
            .map(str::to_string);
        // A delete cut short (the drive went away, or a refusal part-way) after some things
        // went: never "nothing was changed"; what went is said, and written in History.
        let stays: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.get("bin_stayed").and_then(serde_json::Value::as_str))
            .collect();
        let went_at: Vec<usize> = (super::drive_delete::done_of(&lines).into_iter())
            .filter_map(|(i, went)| went.then_some(i))
            .collect();
        let went = went_at.len();
        let mut message = message.to_string();
        if words.is_none() && went > 0 && job.action == Action::Delete && state != State::Done {
            let batch = lines
                .iter()
                .rev()
                .find_map(|l| l.get("bin_batch").and_then(serde_json::Value::as_str))
                .unwrap_or("")
                .to_string();
            let all = job.body["things"].as_array().map_or(0, Vec::len);
            let mut text = format!(
                "{} moved {} of {} on the drive to the drive's Safe Bin before it stopped; they are there on the drive.",
                job.who.name,
                went,
                crate::safe::count(all as i64, "thing", "things")
            );
            let mut detail = serde_json::json!({"job": job.id, "partly": true});
            // An Undo that stopped names what went, so the rest can be undone too.
            if let Ok(plan) = serde_json::from_value::<super::plan::Plan>(job.body.clone()) {
                let paths: Vec<Vec<u8>> = (went_at.iter())
                    .filter_map(|i| plan.things.get(*i))
                    .map(|t| t.path_bytes())
                    .collect();
                text.push_str(super::drive_delete::say_undo(&mut detail, &plan, &paths));
            }
            // Written once, keyed by the job (planning P5-2, T8 part 6): a line written before
            // a stop of the program is used again at the next start, never written twice. The
            // line of the whole step counts too: the stop can come before the journal has it.
            let written: Option<String> = conn
                .query_row(
                    "SELECT text FROM history WHERE kind='moved' AND json_extract(detail,'$.job')=?1
                       AND at>=?2 ORDER BY seq LIMIT 1",
                    [job.id, job.created],
                    |r| r.get(0),
                )
                .optional()?;
            let text = match written {
                Some(written) => written,
                None => {
                    let key = job.drive_from.clone();
                    detail["place"] = serde_json::json!(format!("bin:{key}"));
                    super::ended::say(&mut detail, state);
                    // The row says this before the words of the line.
                    detail["message"] = serde_json::json!(message);
                    self.history.add(
                        Some(conn),
                        self.now(),
                        &job.who.name,
                        "moved",
                        &batch,
                        &text,
                        detail,
                    )?;
                    text
                }
            };
            message = message.replace(" Nothing was changed.", "");
            words = Some(text);
        }
        if unasked {
            message = message.replace(" Nothing was changed.", "");
            message.push_str(&format!(" {NOT_ASKED}"));
        }
        crate::safe::failpoint::hit("drive_end_between");
        let message = message.as_str();
        let text = match (state, words) {
            (State::Done, Some(w)) => w,
            (State::Done, None) => match stays.first() {
                Some(why) => format!("Nothing was moved. The first reason: {why}"),
                None => "Nothing was moved.".to_string(),
            },
            (_, Some(w)) if message.is_empty() => w,
            (_, Some(w)) => format!("{message} {w}"),
            (_, None) => message.to_string(),
        };
        self.end_files_job(conn, job, state, &text)?;
        self.changed_now();
        Ok(())
    }
}
