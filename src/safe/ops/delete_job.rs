//! Delete as a job (T1b-1; the 3c must-fix of planning W(b); planning AO): a delete Plan (ask
//! "things", by the owner; planning AP MUST 1) bigger than an instant one is pressed in the
//! dialog as today, then runs on the worker as a file job with progress and Stop. Every other
//! Plan runs in the request as before. The moving is the clean-up engine's own run
//! (`Engine::run_job`), so there is one delete path: every check at the Plan, under the lock
//! and at each move is the run's, as for a small delete.
//!
//! - The press (AO 1): the button words and typed MOVE as today, the Plan's hour at the press.
//!   The Plan turns `pressed`, so only this job can run it.
//! - From the press (AO 2): the job, waiting or running, holds the chosen things (its body is a
//!   delete Plan for the overlap rule, `things::delete_plan`), both ways with merges. At its
//!   start `things_again` runs under the lock; a refusal ends the job with those words and
//!   nothing moved.
//! - AO 3: the Plan row is `running` from the run's start to its end, on every way out (the run
//!   and `released_on_error`).
//! - AO 4: a Stop leaves the rest where it is; the one History line says how many went and how
//!   many stayed.
//! - AO 5: a restart in the middle: the batch is finished off at the start as today (its line
//!   says what had moved), and the job ends as stopped with that line's words. It does not go
//!   on by itself.
//! - AO 6: one History line per delete, the run's; the job row points at it.

use super::job::StopAsked;
use super::plan::INSTANT_FILES;
use super::{Action, FileJob, NewJob, State};
use crate::gate::Gate;
use crate::places::Ctx;
use crate::safe::plan::{self as cleanup, PlanBody};
use crate::safe::run::{PRESSED, RunOutcome};
use crate::safe::{Engine, Refusal, Who, count};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// What the press of a delete gave: the run itself (a small delete, as before), or its job.
pub enum Pressed {
    Ran(RunOutcome),
    Job { id: i64, text: String },
}

/// Whether a delete Plan runs as a job: more than an instant action takes (03 section 7: 200
/// files or things, or 1 GiB).
pub fn runs_as_job(body: &PlanBody) -> bool {
    let things: usize = body.groups.iter().map(|g| g.extras.len()).sum();
    body.files > INSTANT_FILES
        || body.bytes > super::plan::INSTANT_BYTES
        || things as i64 > INSTANT_FILES
}

/// Said when a delete job is stopped before its run began.
pub const STOPPED_BEFORE: &str = "Stopped before it began. Nothing was moved.";

impl Engine {
    /// The press of a delete's button. A small Plan runs here, as before; a bigger one is
    /// checked as a run would check it before anything moves, then waits for the worker as a
    /// job (the caller queues `Job::Files`).
    pub fn press_delete(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
    ) -> Result<Pressed> {
        // Only a delete (ask "things") runs as a job (planning AP MUST 1), family's too since they
        // see their own jobs (T10): a clean-up by findings or rules answers in the request as
        // before, for the pages that read that answer.
        let big = cleanup::load(conn, plan_id)?
            .is_some_and(|(_, _, b)| b.ask == cleanup::THINGS && runs_as_job(&b));
        if !big {
            return Ok(Pressed::Ran(self.run(conn, who, plan_id, confirm)?));
        }
        let mut made = None;
        self.refusal_logged(conn, who, plan_id, None, || {
            made = Some(self.press_job(conn, who, plan_id, confirm)?);
            Ok(RunOutcome::default())
        })?;
        let (id, text) = made.expect("a pressed job");
        Ok(Pressed::Job { id, text })
    }

    fn press_job(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
    ) -> Result<(i64, String)> {
        let Some((state, expires, body)) = cleanup::load(conn, plan_id)? else {
            return Err(Refusal::new(crate::safe::run::NO_PLAN).into());
        };
        // The checks of a run before anything moves (`run_inner`), at the press.
        self.may_run(conn, who, &state, "open", Some(expires), &body, confirm)?;
        if body.ask == cleanup::THINGS {
            self.things_again(conn, who, &body, None)?;
        }
        let (seen, root_id) = self.seen_for(conn, who)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        // What it holds from the press: what was chosen, or for a clean-up by rules every
        // thing it moves.
        let paths: Vec<Vec<u8>> = if body.chosen.is_empty() {
            body.groups
                .iter()
                .flat_map(|g| g.extras.iter().map(|t| t.path_bytes()))
                .collect()
        } else {
            body.chosen
                .iter()
                .map(|h| hex::decode(h).unwrap_or_default())
                .collect()
        };
        let mut hold = super::things::delete_plan(&cx, &paths);
        hold.instant = false;
        hold.button = body.button.clone();
        hold.files = body.files;
        hold.bytes = body.bytes;
        let hold = serde_json::to_value(&hold)?;
        let tx = crate::db::begin_write(conn)?;
        let pressed = conn.execute(
            "UPDATE cleanup_plans SET state=?2 WHERE id=?1 AND state='open'",
            params![plan_id, PRESSED],
        )?;
        if pressed == 0 {
            return Err(Refusal::new("That Plan was used already. Make a new one.").into());
        }
        let id = self.store_files_plan(
            conn,
            who,
            &NewJob {
                action: Action::Delete,
                body: &hold,
                place_from: "archive",
                place_to: "",
                drive_from: "",
                drive_to: "",
                files: body.files,
                bytes: body.bytes,
            },
        )?;
        conn.execute(
            "UPDATE file_jobs SET state='waiting', step='', result=?2 WHERE id=?1",
            params![id, json!({"plan": plan_id, "confirm": confirm}).to_string()],
        )?;
        tx.commit()?;
        let things: usize = body.groups.iter().map(|g| g.extras.len()).sum();
        let text = format!(
            "{} asked to move {} to the Safe Bin. It runs as a job; History says when it is done.",
            who.name(self.owner()),
            count(things as i64, "thing", "things")
        );
        Ok((id, text))
    }

    /// The Safe Bin step of a delete job: the clean-up run of its Plan, or, after a restart in
    /// the middle, the end of the job with the words of its batch.
    pub(super) fn delete_job_step(
        &self,
        conn: &Connection,
        _gate: &Gate,
        who: &Who,
        job: &FileJob,
    ) -> Result<()> {
        let plan_id = job.result["plan"].as_str().unwrap_or_default().to_string();
        let confirm = job.result["confirm"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let state: Option<String> = conn
            .query_row(
                "SELECT state FROM cleanup_plans WHERE id=?1",
                [&plan_id],
                |r| r.get(0),
            )
            .optional()?;
        if state.as_deref() == Some("ran")
            && let Some(batch) = job.result["batch"].as_str()
            && let Some((seq, text, _)) = moved_line(conn, batch)
        {
            // It ran to its end, and the program stopped before the job's row said so.
            conn.execute(
                "UPDATE file_jobs SET seq=?2, result=json_set(result,'$.text',?3) WHERE id=?1",
                params![job.id, seq, text],
            )?;
            return Ok(());
        }
        if state.as_deref() != Some(PRESSED) {
            // Begun before a restart: the start finished its batch off (AO 5).
            return Err(StopAsked.into());
        }
        // Refused, with its line, before a stop of the program: it is not tried again.
        let ran = match refused_why(conn, job) {
            Some(why) => Err(Refusal::new(why).into()),
            None => self.run_job(conn, who, &plan_id, &confirm, job.id),
        };
        match ran {
            Ok(out) => {
                let seq = out
                    .batch
                    .as_deref()
                    .and_then(|b| moved_line(conn, b).map(|l| l.0));
                conn.execute(
                    "UPDATE file_jobs SET done_files=?2, done_bytes=?3, skipped=?4, seq=?5,
                       result=json_set(result,'$.text',?6) WHERE id=?1",
                    params![
                        job.id,
                        out.moved_files,
                        out.bytes,
                        out.skipped.len() as i64 + out.not_moved,
                        seq,
                        out.text
                    ],
                )?;
                if out.stopped.is_some() {
                    return Err(StopAsked.into());
                }
                Ok(())
            }
            Err(e) => {
                // Refused before anything moved: the Plan is spent, and the job ends with the
                // run's words (AO 2).
                conn.execute(
                    "UPDATE cleanup_plans SET state='refused' WHERE id=?1 AND state=?2",
                    params![plan_id, PRESSED],
                )?;
                if e.is::<Refusal>()
                    && let Some(seq) = refused_line(conn, &plan_id)
                {
                    conn.execute(
                        "UPDATE file_jobs SET seq=?2 WHERE id=?1 AND seq IS NULL",
                        params![job.id, seq],
                    )?;
                }
                Err(e)
            }
        }
    }

    /// The words a delete job ends with: its run's History line, or, after a restart in the
    /// middle, the line the start wrote for its batch; a job stopped before its run began spends
    /// its Plan and says nothing was moved.
    pub(super) fn delete_job_words(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<String> {
        let now = super::load(conn, job.id)?
            .map(|j| j.result)
            .unwrap_or(Value::Null);
        if let Some(text) = now["text"].as_str() {
            return Ok(text.to_string());
        }
        let plan_id = now["plan"].as_str().unwrap_or_default();
        if let Some(batch) = now["batch"].as_str()
            && let Some((seq, text, detail)) = moved_line(conn, batch)
        {
            // The row's counts are those of the History line (planning AV 1: after a restart
            // the row, the line and the words all say the same).
            let skipped = detail["skipped"].as_array().map_or(0, |a| a.len()) as i64;
            conn.execute(
                "UPDATE file_jobs SET seq=coalesce(seq,?2), done_files=?3, done_bytes=?4, skipped=?5
                  WHERE id=?1",
                params![
                    job.id,
                    seq,
                    detail["files"].as_i64().unwrap_or(0),
                    detail["bytes"].as_i64().unwrap_or(0),
                    skipped
                ],
            )?;
            return Ok(format!("TidyDrive was stopped while this ran. {text}"));
        }
        if let Some(batch) = now["batch"].as_str()
            && state == State::Stopped
            && self.batch_is_open(conn, batch)?
        {
            return Ok(format!(
                "Stopped. What it moved is in the Safe Bin; batch {batch} could not be finished."
            ));
        }
        let spent = conn.execute(
            "UPDATE cleanup_plans SET state='stopped' WHERE id=?1 AND state=?2",
            params![plan_id, PRESSED],
        )?;
        if spent > 0 && state == State::Stopped {
            return Ok(STOPPED_BEFORE.to_string());
        }
        if state == State::Stopped {
            // Its Plan was spent without a batch: the program stopped before the first move.
            return Ok(
                "TidyDrive was stopped before this moved anything. Nothing was moved.".into(),
            );
        }
        Ok(message.to_string())
    }
}

/// The History line of a batch: (number, words, detail).
pub(super) fn moved_line(conn: &Connection, batch: &str) -> Option<(i64, String, Value)> {
    conn.query_row(
        "SELECT seq,text,detail FROM history WHERE kind='moved' AND batch=?1 ORDER BY seq DESC LIMIT 1",
        [batch],
        |r| {
            let detail: String = r.get(2)?;
            Ok((
                r.get(0)?,
                r.get(1)?,
                serde_json::from_str(&detail).unwrap_or(Value::Null),
            ))
        },
    )
    .ok()
}

/// Why the run of this job was refused, when its History line says so already.
fn refused_why(conn: &Connection, job: &FileJob) -> Option<String> {
    conn.query_row(
        "SELECT json_extract(detail,'$.why') FROM history
          WHERE kind='refused' AND json_extract(detail,'$.job')=?1 AND at>=?2 ORDER BY seq LIMIT 1",
        [job.id, job.created],
        |r| r.get(0),
    )
    .ok()
}

/// The History line of a refused run of a Plan.
fn refused_line(conn: &Connection, plan_id: &str) -> Option<i64> {
    conn.query_row(
        "SELECT seq FROM history WHERE kind='refused' AND json_extract(detail,'$.plan')=?1
           ORDER BY seq DESC LIMIT 1",
        [plan_id],
        |r| r.get(0),
    )
    .ok()
}
