//! A file job on the worker: its steps in order, each written to the job's journal before it
//! runs, a stop between steps, and the end of the job. A job cut short by a restart goes on at
//! the step it was on; nothing in a step may rely on a file handle kept from an earlier one.

use super::{Action, FileJob, State, Step, load};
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
        match job.state {
            State::Waiting | State::Running => {}
            State::Stopping => return self.end_files_job(conn, &job, State::Stopped, STOPPED),
            _ => return Ok(()),
        }
        // The person as the index knows them now: one who is gone or lost a folder meanwhile
        // gets no more than they may do today.
        let Some(who) = Who::from_key(conn, &job.who.key)? else {
            self.files_note(id, json!({"failed": GONE}))?;
            return self.end_files_job(conn, &job, State::Failed, GONE);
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
        let from = Step::parse(&job.step).unwrap_or(Step::Count);
        for step in Step::ALL.into_iter().skip_while(|s| *s != from) {
            if !applies(&job, step) {
                continue;
            }
            if gate.stopping() {
                return Err(Stopped.into());
            }
            if load(conn, id)?.is_some_and(|j| j.state == State::Stopping) {
                self.files_note(id, json!({"stopped": step.word()}))?;
                return self.end_files_job(conn, &job, State::Stopped, STOPPED);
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
                Err(e) => {
                    let words = match e.downcast_ref::<Refusal>() {
                        Some(r) => r.text.clone(),
                        None => format!("It could not go on: {e:#}"),
                    };
                    self.files_note(id, json!({"failed": words, "step": step.word()}))?;
                    return self.end_files_job(conn, &job, State::Failed, &words);
                }
            }
        }
        self.files_note(id, json!({"done": true}))?;
        self.end_files_job(conn, &job, State::Done, "")
    }

    /// The work of one step. Each stage of the file actions brings its own; until then a step
    /// with something to do refuses (`NOT_YET`), and a job with nothing in it just ends.
    fn files_step(
        &self,
        _conn: &Connection,
        _gate: &Gate,
        _who: &Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        let things = job
            .body
            .get("things")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        match step {
            Step::End => Ok(()),
            _ if things == 0 && job.files == 0 => Ok(()),
            _ => Err(Refusal::new(NOT_YET).into()),
        }
    }

    /// Ends a job in `state` with `message`, once.
    fn end_files_job(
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
        Ok(())
    }
}

/// Said when a job stopped because the person asked.
pub const STOPPED: &str = "Stopped. What was done stays; nothing more was done.";
/// Said when the person who asked for a job is no longer known.
pub const GONE: &str = "The person who asked for this is no longer known to TidyDrive.";
