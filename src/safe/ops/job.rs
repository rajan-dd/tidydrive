//! A file job on the worker: its steps in order, each written to the job's journal before it
//! runs, a stop between steps, and the end of the job. A job cut short by a restart goes on at
//! the step it was on; nothing in a step may rely on a file handle kept from an earlier one.

use super::{Action, FileJob, State, Step, load};
use crate::access::Seen;
use crate::gate::{Gate, Stopped};
use crate::safe::journal::Journal;
use crate::safe::{Engine, Refusal, Who, failpoint};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// Said by a step whose work its stage has not brought yet. Nothing was changed.
pub const NOT_YET: &str =
    "This action comes with a later version of TidyDrive. Nothing was changed.";

/// Whether `step` has anything to do for this job (03 section 7: a step that does not apply is
/// skipped).
pub fn applies(job: &FileJob, step: Step) -> bool {
    let archive_changes = job.place_to == "archive"
        || (matches!(job.action, Action::Move | Action::Delete) && job.place_from == "archive");
    match step {
        Step::Count | Step::End => true,
        Step::Snapshot | Step::Index => archive_changes,
        // For a big move inside one place, the copy step is where each thing is renamed into
        // the target folder.
        Step::Copy => matches!(job.action, Action::Copy | Action::Move | Action::Upload),
        Step::Check => {
            matches!(job.action, Action::Copy | Action::Upload)
                || (job.action == Action::Move && job.place_from != job.place_to)
        }
        Step::Bin => {
            job.action == Action::Delete
                || (job.action == Action::Move && job.place_from != job.place_to)
        }
    }
}

impl Engine {
    /// The journal of file jobs: `jobs/<id>.log` in the data folder.
    pub fn files_journal(&self) -> Journal {
        Journal::jobs(&self.config.data_dir)
    }

    fn files_note(&self, id: i64, line: Value) -> Result<()> {
        self.files_journal().add(id, line, self.now())
    }

    /// The worker's part of a file job. A program stop (`gate.stopping()`) leaves the job as it
    /// is, to go on at the next start; a stop the person asked for ends it after this step; a
    /// step that refuses or fails ends it as failed, with the words.
    pub fn run_files_job(&self, conn: &Connection, gate: &Gate, id: i64) -> Result<()> {
        let Some(job) = load(conn, id)? else {
            return Ok(());
        };
        // An instant action is never the worker's: its end is written by `finish_ends`.
        if job.body["instant"] == true {
            return Ok(());
        }
        // Its last line was written, and the program stopped before the row said so: the job
        // ended then, as its line says. Nothing more is done.
        if matches!(job.state, State::Running | State::Stopping)
            && let Some(e) = self.ended_in_history(conn, &job)?
        {
            return self.finish_files_job(conn, &job, e.state, &e.message);
        }
        // A job waiting for its drive runs only once `away_due` saw the drive back.
        if job.state == State::Waiting && job.result.get("away").is_some_and(|a| !a.is_null()) {
            return Ok(());
        }
        match job.state {
            State::Waiting | State::Running => {}
            State::Stopping => return self.finish_files_job(conn, &job, State::Stopped, STOPPED),
            _ => return Ok(()),
        }
        // The person as the index knows them now: one who is gone or lost a folder meanwhile
        // gets no more than they may do today.
        let Some(who) = Who::from_key(conn, &job.who.key)? else {
            self.files_note(id, json!({"failed": GONE}))?;
            return self.finish_files_job(conn, &job, State::Failed, GONE);
        };
        let started = conn.execute(
            "UPDATE file_jobs SET state='running', started=coalesce(started,?2)
              WHERE id=?1 AND state IN ('waiting','running')",
            params![id, self.now()],
        )?;
        if started == 0 {
            // Asked to stop between the look above and now.
            return self.run_files_job(conn, gate, id);
        }
        // The very drives it was made for, never a clone plugged in since.
        if let Err(e) = self.right_drives(conn, &job) {
            let Ok(r) = e.downcast::<Refusal>() else {
                return Err(anyhow::anyhow!("the drives of the job cannot be checked"));
            };
            self.files_note(id, json!({"stopped": "another drive"}))?;
            return self.finish_files_job(conn, &job, State::Stopped, &r.text);
        }
        super::recover::live_here(id, self.files_journal().lines(id).len());
        // Each drive's name, kept in the journal at the job's start, for the words of a job
        // that waits for it (code review round 1 MUST 3).
        self.name_drives(&job)?;
        // The Archive may have another device number since a restart of the server.
        let job = if job.action == Action::Copy || super::move_across::is_across(&job) {
            match self.with_new_number(conn, gate, job.clone()) {
                Ok(job) => job,
                Err(e) if e.is::<Refusal>() => {
                    let words = e.downcast_ref::<Refusal>().map_or("", |r| &r.text);
                    self.files_note(id, json!({"failed": words}))?;
                    return self.finish_files_job(conn, &job, State::Failed, words);
                }
                Err(e) if e.is::<StopAsked>() => {
                    self.files_note(id, json!({"stopped": job.step}))?;
                    return self.finish_files_job(conn, &job, State::Stopped, STOPPED);
                }
                Err(e) => return Err(e),
            }
        } else {
            job
        };
        let from = Step::parse(&job.step).unwrap_or(Step::Count);
        for step in Step::ALL.into_iter().skip_while(|s| *s != from) {
            if !applies(&job, step) {
                continue;
            }
            if gate.stopping() {
                return Err(Stopped.into());
            }
            if super::stop_asked(conn, id)? {
                self.files_note(id, json!({"stopped": step.word()}))?;
                return self.finish_files_job(conn, &job, State::Stopped, STOPPED);
            }
            self.files_note(id, json!({"step": step.word()}))?;
            conn.execute(
                "UPDATE file_jobs SET step=?2 WHERE id=?1",
                params![id, step.word()],
            )?;
            failpoint::hit(step.failpoint());
            match self.files_step(conn, gate, &who, &job, step) {
                Ok(()) => {}
                Err(e) if e.is::<Stopped>() => return Err(e),
                // The person asked it to stop, in the middle of a step: it ends after the file
                // it was on.
                Err(e) if e.is::<StopAsked>() => {
                    self.files_note(id, json!({"stopped": step.word()}))?;
                    return self.finish_files_job(conn, &job, State::Stopped, STOPPED);
                }
                // A drive that filled up stops the job (brief 18 k).
                Err(e) if e.is::<super::copy_sides::Full>() => {
                    self.files_note(id, json!({"stopped": step.word(), "full": true}))?;
                    return self.finish_files_job(
                        conn,
                        &job,
                        State::Stopped,
                        super::copy_sides::FULL,
                    );
                }
                Err(e) => {
                    // A read or write error of a drive still there (planning, T8 part 4, B):
                    // one probe again; the step goes on once, else the job ends stopped in
                    // words.
                    if !job.drive_from.is_empty() || !job.drive_to.is_empty() {
                        match self.io_error_on_drive(conn, &job, step, &e)? {
                            super::drive_job::IoNext::Again => {
                                return self.run_files_job(conn, gate, id);
                            }
                            super::drive_job::IoNext::Ended => return Ok(()),
                            super::drive_job::IoNext::NotIo => {}
                        }
                    }
                    // A drive that went away: the job waits for it (brief 18 i), never undone
                    // blind; whatever the error was, it is the drive's absence that is said.
                    if self.went_away(conn, &job, step, &e)? {
                        return Ok(());
                    }
                    let words = match e.downcast_ref::<Refusal>() {
                        Some(r) => r.text.clone(),
                        None => format!("It could not go on: {e:#}"),
                    };
                    self.files_note(id, json!({"failed": words, "step": step.word()}))?;
                    return self.finish_files_job(conn, &job, State::Failed, &words);
                }
            }
        }
        self.files_note(id, json!({"done": true}))?;
        self.finish_files_job(conn, &job, State::Done, "")
    }

    /// Ends a job, however it ends. A copy writes its one History line first (`copy_history`;
    /// a line already written for it is used again), and the row gets that line's number and
    /// its words, so Undo can be offered on the job.
    fn finish_files_job(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<()> {
        if job.action == Action::Delete && (!job.drive_from.is_empty() || !job.drive_to.is_empty())
        {
            return self.finish_drive_job(conn, job, state, message);
        }
        // (A row whose body is not a Plan is not a copy any page asked for: nothing to say.)
        let across = super::move_across::is_across(job);
        if (job.action == Action::Copy || across)
            && serde_json::from_value::<super::plan::Plan>(job.body.clone()).is_ok()
        {
            // A copy that ends early: a copy named and not yet written as made (its `made`
            // line could not be written) is settled first, by device and inode, so the History
            // line, its Undo, the index and the row count it (planning AX 3(b)); then the index
            // learns at once of what it made (the settling scan, asked for before its first
            // copy, follows anyway).
            if state != State::Done {
                if let Err(e) = self.settle_named_copies(conn, job) {
                    tracing::warn!(problem = %format!("{e:#}"), job = job.id, "the copies named before the end could not be settled");
                }
                if let Err(e) = self.copy_index(conn, job) {
                    tracing::warn!(problem = %format!("{e:#}"), job = job.id, "the index did not learn of a copy cut short");
                }
            }
            let (seq, text) = if across {
                self.across_history(conn, job, state, message)?
            } else {
                self.copy_history(conn, job, state, message)?
            };
            conn.execute(
                "UPDATE file_jobs SET seq=?2 WHERE id=?1 AND seq IS NULL",
                params![job.id, seq],
            )?;
            let r = super::copy_list::Replay::of(&self.files_journal().lines(job.id));
            self.say_unsaved(conn, job.id, r.unsaved.len())?;
            // The row says what the History line says (planning AV 1, AX 3(b)).
            if state != State::Done {
                let (files, bytes, skipped) = r.done_counts();
                conn.execute(
                    "UPDATE file_jobs SET done_files=?2, done_bytes=?3, skipped=?4 WHERE id=?1",
                    params![job.id, files, bytes, skipped],
                )?;
            }
            self.changed_now();
            self.marks_now(conn);
            self.end_files_job(conn, job, state, &text)?;
            return Ok(());
        }
        // A move inside one drive: its History line is written only when something moved.
        if super::drive_move::is_on_one_drive(job)
            && serde_json::from_value::<super::plan::Plan>(job.body.clone()).is_ok()
        {
            let text = self.drive_move_end(conn, job, state, message)?;
            self.changed_now();
            return self.end_files_job(conn, job, state, &text);
        }
        // A move job refused at its start (nothing begun to move) writes no "moved 0 files"
        // line: its row says why (code review of group 2, NIT 12; planning AY).
        if job.action == Action::Move
            && state == State::Failed
            && !self
                .files_journal()
                .lines(job.id)
                .iter()
                .any(|l| l.get("moving").is_some())
        {
            return self.end_files_job(conn, job, state, message);
        }
        if job.action == Action::Move
            && super::move_job::is_inside_one_place(job)
            && serde_json::from_value::<super::plan::Plan>(job.body.clone()).is_ok()
        {
            let (_, text) = self.move_history(conn, job, state, message)?;
            self.changed_now();
            self.marks_now(conn);
            self.end_files_job(conn, job, state, &text)?;
            return Ok(());
        }
        if job.action == Action::Delete {
            let text = self.delete_job_words(conn, job, state, message)?;
            self.end_files_job(conn, job, state, &text)?;
            self.changed_now();
            return Ok(());
        }
        self.end_files_job(conn, job, state, message)
    }

    /// Asked by a job again and again while it runs (T10): may the person it is for still do this,
    /// as they are now? `from`: what is taken or read (`moves`: taken away from there); `into`:
    /// the folder of the Archive it goes to. Gives their view of this moment, None for the owner,
    /// for whom there is nothing to ask.
    pub(super) fn still_may(
        &self,
        conn: &Connection,
        who: &Who,
        from: &[u8],
        into: &[u8],
        moves: bool,
    ) -> Result<Option<Seen>> {
        if !matches!(who, Who::Family { .. }) {
            return Ok(None);
        }
        let (seen, _) = self.seen_for(conn, who)?;
        if !seen.sees(from) {
            return Err(Refusal::not_allowed(LOST).into());
        }
        if moves && !seen.may_change(from) || !seen.may_write_into(into) {
            return Err(Refusal::not_allowed(crate::places::ONLY_YOURS).into());
        }
        Ok(Some(seen))
    }

    /// The work of one step. Each stage of the file actions brings its own; until then a step
    /// with something to do refuses (`NOT_YET`), and a job with nothing in it just ends.
    fn files_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        let things = job
            .body
            .get("things")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        match (job.action, step) {
            (_, Step::End) => Ok(()),
            _ if things == 0 && job.files == 0 => Ok(()),
            // A job on a drive runs only through the steps made for drives (T8); every other
            // step would read the Archive's paths.
            _ if !job.drive_from.is_empty() || !job.drive_to.is_empty() => {
                self.drive_job_step(conn, gate, who, job, step)
            }
            // Copy inside the Archive (track T1a).
            (Action::Copy, _) => self.copy_job_step(conn, gate, who, job, step),
            // Delete (T1b-1): the clean-up run of its Plan is the Safe Bin step; it makes its
            // own restore point and tells the index itself.
            (Action::Delete, Step::Bin) => self.delete_job_step(conn, gate, who, job),
            (Action::Delete, _) => Ok(()),
            // Move inside the Archive past what an instant move takes (T1b-2).
            (Action::Move, _) if super::move_job::is_inside_one_place(job) => {
                self.move_job_step(conn, gate, who, job, step)
            }
            _ => Err(Refusal::new(NOT_YET).into()),
        }
    }

    /// Writes on the row how many of the job's files may not be saved on the disk, so no page
    /// says a plain "Done" of it.
    pub(super) fn say_unsaved(&self, conn: &Connection, id: i64, n: usize) -> Result<()> {
        if n > 0 {
            conn.execute(
                "UPDATE file_jobs SET result=json_set(CASE WHEN json_valid(result) THEN result ELSE '{}' END,'$.unsaved',?2)
                  WHERE id=?1",
                params![id, n as i64],
            )?;
        }
        Ok(())
    }

    /// `finish_files_job` for the other parts of the file jobs.
    pub(super) fn finish_files_job_pub(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<()> {
        self.finish_files_job(conn, job, state, message)
    }

    /// Ends a job in `state` with `message`, once.
    pub(super) fn end_files_job(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<()> {
        conn.execute(
            "UPDATE file_jobs SET state=?2, finished=?3, message=?4
              WHERE id=?1 AND state IN ('waiting','running','stopping')",
            params![job.id, state.word(), self.now(), message],
        )?;
        for note in self.sweep_part_folders(job.id) {
            tracing::warn!("{note}");
        }
        Ok(())
    }
}

/// A step that saw the person's stop between two files: the job ends after the file it was
/// on (not a failure, and not a stop of the program).
#[derive(Debug)]
pub struct StopAsked;

impl std::fmt::Display for StopAsked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the person asked the job to stop")
    }
}

impl std::error::Error for StopAsked {}

/// Said when a job stopped because the person asked.
pub const STOPPED: &str = "Stopped. What was done stays; nothing more was done.";
/// Said when a job comes to something its person may not look at any more.
pub const LOST: &str = "What is left is outside your folders now.";
/// Said when the person who asked for a job is no longer known.
pub const GONE: &str =
    "The person who asked for this is no longer known to TidyDrive, or may only look now.";
