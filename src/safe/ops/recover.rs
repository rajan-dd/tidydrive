//! Recovery of file jobs at start (03 section 7, ruling M2), after `Engine::recover` and before
//! the worker takes the unfinished jobs again: a part-file a job was making when the program
//! stopped is taken away, but only while its name, device and inode all match the journal's
//! `making` line; nothing is ever removed at a final name. A job that was asked to stop is
//! stopped. What a step wrote of its own goes on from the journal at its step.

use super::job::STOPPED;
use super::new_number::same_numbers;
use super::{BUSY, State};
use crate::places::Place;
use crate::safe::Engine;
use crate::safe::disk::{Folder, Kind, Stat};
use crate::safe::transfer::Part;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The journal line written before a part-file gets anything: where it is and which file it is.
pub fn making(place: &Place, dir: &[u8], part: &Part) -> Value {
    json!({"making": {
        "place": place.word(), "dir": hex::encode(dir), "part": hex::encode(&part.name),
        "dev": part.dev, "ino": part.ino,
    }})
}

/// The journal line written once the part-file has its final name (or was taken away).
pub fn made(part: &Part) -> Value {
    json!({"made": {"part": hex::encode(&part.name)}})
}

/// A part-file named in a `making` line with no `made` or `dropped` line after it.
pub(in crate::safe) struct Open {
    place: String,
    pub(in crate::safe) dir: Vec<u8>,
    pub(in crate::safe) part: Part,
}

pub(in crate::safe) fn open_parts(lines: &[Value]) -> Vec<Open> {
    let mut out: Vec<Open> = Vec::new();
    for line in lines {
        if let Some(m) = line.get("making") {
            let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default();
            let (Ok(dir), Ok(name)) = (hex::decode(text("dir")), hex::decode(text("part"))) else {
                continue;
            };
            let (Some(dev), Some(ino)) = (
                m.get("dev").and_then(Value::as_i64),
                m.get("ino").and_then(Value::as_i64),
            ) else {
                continue;
            };
            out.push(Open {
                place: text("place").to_string(),
                dir,
                part: Part { name, dev, ino },
            });
        }
        for closed in ["made", "unsaved", "dropped"] {
            if let Some(part) = line
                .get(closed)
                .and_then(|c| c.get("part"))
                .and_then(Value::as_str)
            {
                out.retain(|o| hex::encode(&o.part.name) != part);
            }
        }
    }
    out
}

/// Whether no part-file of these journal lines is still open.
pub(super) fn nothing_open(lines: &[Value]) -> bool {
    open_parts(lines).is_empty()
}

/// An upload that is over and has no open part-file: no start reads its journal again
/// (`recover_files`). Kept in its row's `result`.
pub(super) fn upload_settled(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE file_jobs SET result=json_set(CASE WHEN json_valid(result) THEN result ELSE '{}' END,'$.settled',1)
          WHERE id=?1",
        [id],
    )?;
    Ok(())
}

impl Engine {
    /// Cleans up after file jobs that were busy when the program stopped. Returns notes for the
    /// log. A part-file on a place that cannot be opened now (a drive away) stays named in the
    /// journal for the next start.
    pub fn recover_files(&self, conn: &Connection) -> Result<Vec<String>> {
        self.ids_stay_new(conn)?;
        crate::safe::recover::forget_waits(conn, true)?;
        self.pay_owed(conn)?;
        self.pay_owed_actions(conn)?;
        let mut notes = self.recover_instant(conn)?;
        notes.extend(self.recover_undo_merge(conn)?);
        let ids: Vec<i64> = conn
            .prepare(&format!(
                "SELECT id FROM file_jobs WHERE state IN {BUSY} ORDER BY id"
            ))?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        // Uploads in any state too (group 3 panel, safety MUST 1): an upload that ended (Stop)
        // while a file was still coming leaves that file's part-file to its writer, and a stop
        // of the program before the writer took it away leaves it open in the journal. Nothing
        // writes at this start, so every open part of an upload goes, by name, device and inode.
        // Not those that ended with nothing open (`upload_settled`): their journals are not read.
        let busy: Vec<(i64, String, String)> = conn
            .prepare(&format!(
                "SELECT id,state,action FROM file_jobs WHERE state IN {BUSY}
                    OR (action=?1 AND state<>'planned' AND coalesce(CASE WHEN json_valid(result)
                        THEN json_extract(result,'$.settled') END,0)=0) ORDER BY id"
            ))?
            .query_map([super::Action::Upload.word()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let waiting = self.ends_waiting();
        for (id, state, action) in busy {
            if waiting.contains(&id) || self.runs_now(id) {
                continue;
            }
            let done = self.recover_job(conn, id, &state, &action, &mut notes);
            self.job_waits(conn, id, done, &mut notes)?;
        }
        // An upload that was receiving: nothing waits for bytes that will not come (BL.2).
        notes.extend(self.upload_recover(conn)?);
        // A job ended at this start: its empty part-folders go too (group 3 T7). One that goes
        // on keeps them; it names them when it gets there.
        for id in ids {
            let ended: bool = conn.query_row(
                &format!("SELECT state NOT IN {BUSY} FROM file_jobs WHERE id=?1"),
                [id],
                |r| r.get(0),
            )?;
            if ended {
                notes.extend(self.sweep_part_folders(id));
            }
        }
        Ok(notes)
    }

    /// What `recover_files` does for one job.
    fn recover_job(
        &self,
        conn: &Connection,
        id: i64,
        state: &str,
        action: &str,
        notes: &mut Vec<String>,
    ) -> Result<()> {
        let journal = self.files_journal();
        for open in open_parts(&journal.lines(id)) {
            let place = Place::parse(&open.place);
            if place != Some(Place::Archive) {
                notes.push(format!(
                    "file job {id}: a part-file on {} waits until it can be opened",
                    open.place
                ));
                continue;
            }
            let names: Vec<Vec<u8>> = if open.dir.is_empty() {
                Vec::new()
            } else {
                open.dir.split(|b| *b == b'/').map(<[u8]>::to_vec).collect()
            };
            let dir = match self.root().and_then(|r| {
                r.open_names(&names)
                    .map_err(|e| anyhow::anyhow!("cannot open the folder: {e}"))
            }) {
                Ok(dir) => dir,
                Err(e) => {
                    notes.push(format!("file job {id}: {e}"));
                    continue;
                }
            };
            match open.part.remove(&dir) {
                Ok(gone) => {
                    journal.add(
                        id,
                        json!({"dropped": {"part": hex::encode(&open.part.name), "removed": gone}}),
                        self.now(),
                    )?;
                    notes.push(format!(
                        "file job {id}: {} part-file {}",
                        if gone {
                            "took away its"
                        } else {
                            "left another file at its"
                        },
                        String::from_utf8_lossy(&open.part.name)
                    ));
                }
                Err(e) => notes.push(format!("file job {id}: part-file not taken away: {e}")),
            }
        }
        // What it moved is told from its batch: it waits until that one is finished. One asked to
        // stop ends below, and its words name the batch.
        if state != State::Stopping.word()
            && let Some(job) = super::load(conn, id)?
            && let Some(batch) = job.result["batch"].as_str()
            && self.batch_is_open(conn, batch)?
        {
            return Err(BatchWaits(batch.to_string()).into());
        }
        // Its last line was written before the stop of the program: it ended as that says.
        if state == State::Stopping.word()
            && let Some(job) = super::load(conn, id)?
            && let Some(e) = self.ended_in_history(conn, &job)?
        {
            self.finish_files_job_pub(conn, &job, e.state, &e.message)?;
            return Ok(());
        }
        // A move between a drive and the Archive asked to stop ends as a stop of it does
        // while the program runs: what was copied, and what went, is in History.
        if state == State::Stopping.word()
            && let Some(job) = super::load(conn, id)?
            && super::move_across::is_across(&job)
        {
            // A drive that is away: the lines of the journal say what went.
            if let Err(e) = self.note_binned_before_kill(conn, &job) {
                notes.push(format!(
                    "file job {id}: the drive was not asked what went: {e:#}"
                ));
            }
            self.finish_files_job_pub(conn, &job, State::Stopped, STOPPED)?;
            return Ok(());
        }
        if action == super::Action::Upload.word()
            && State::parse(state).is_some_and(State::ended)
            && nothing_open(&journal.lines(id))
        {
            upload_settled(conn, id)?;
        }
        // A copy asked to stop gets its one History line of what was copied, then stops.
        if state == State::Stopping.word()
            && action == super::Action::Copy.word()
            && let Some(job) = super::load(conn, id)?
            && serde_json::from_value::<super::plan::Plan>(job.body.clone()).is_ok()
        {
            // A file named just before the stop is counted with the rest (planning AV 1).
            if let Err(e) = self.settle_named_copies(conn, &job) {
                notes.push(format!("file job {id}: a copy named at the stop: {e:#}"));
            }
            if let Err(e) = self.copy_index(conn, &job) {
                notes.push(format!(
                    "file job {id}: the index did not learn of its copies: {e:#}"
                ));
            }
            let (seq, text) = self.copy_history(conn, &job, State::Stopped, STOPPED)?;
            // The row says what the History line says (planning AV 1).
            let (files, bytes, skipped) =
                super::copy_list::Replay::of(&journal.lines(id)).done_counts();
            conn.execute(
                "UPDATE file_jobs SET state='stopped', finished=?2, message=?3, seq=?4,
                        done_files=?5, done_bytes=?6, skipped=?7
                  WHERE id=?1 AND state='stopping'",
                params![id, self.now(), text, seq, files, bytes, skipped],
            )?;
            return Ok(());
        }
        // A move asked to stop: its one History line of what moved, then it stops.
        if state == State::Stopping.word()
            && action == super::Action::Move.word()
            && let Some(job) = super::load(conn, id)?
            && super::move_job::is_inside_one_place(&job)
        {
            let (seq, text) = self.move_history(conn, &job, State::Stopped, STOPPED)?;
            conn.execute(
                "UPDATE file_jobs SET state='stopped', finished=?2, message=?3, seq=?4
                  WHERE id=?1 AND state='stopping'",
                params![id, self.now(), text, seq],
            )?;
            return Ok(());
        }
        // A move inside one drive asked to stop ends as a stop of it does while the program
        // runs.
        if state == State::Stopping.word()
            && let Some(job) = super::load(conn, id)?
            && super::drive_move::is_on_one_drive(&job)
        {
            self.finish_files_job_pub(conn, &job, State::Stopped, STOPPED)?;
            return Ok(());
        }
        // A delete on a drive asked to stop ends as a stop of it does while the program
        // runs: what went is said and in History, its line written once (T8 part 6; before,
        // it read "Nothing was moved." although things had gone to the drive's Safe Bin).
        if state == State::Stopping.word()
            && action == super::Action::Delete.word()
            && let Some(job) = super::load(conn, id)?
            && (!job.drive_from.is_empty() || !job.drive_to.is_empty())
        {
            self.finish_drive_job(conn, &job, State::Stopped, STOPPED)?;
            return Ok(());
        }
        // A delete asked to stop: its batch was finished off already (`Engine::recover`).
        if state == State::Stopping.word()
            && action == super::Action::Delete.word()
            && let Some(job) = super::load(conn, id)?
        {
            let text = self.delete_job_words(conn, &job, State::Stopped, STOPPED)?;
            conn.execute(
                "UPDATE file_jobs SET state='stopped', finished=?2, message=?3
                  WHERE id=?1 AND state='stopping'",
                params![id, self.now(), text],
            )?;
            return Ok(());
        }
        if state == State::Stopping.word() {
            conn.execute(
                "UPDATE file_jobs SET state='stopped', finished=?2, message=?3
                  WHERE id=?1 AND state='stopping'",
                params![id, self.now(), STOPPED],
            )?;
        }
        Ok(())
    }

    /// Whether the start could not finish what this job had begun (`job_waits`).
    pub fn job_is_waiting(&self, id: i64) -> bool {
        let wait = self.jobs_wait.lock().unwrap_or_else(|e| e.into_inner());
        wait.contains_key(&id)
    }

    fn is_batch_done(&self, batch: &str) -> bool {
        let done = self.batches_done.lock().unwrap_or_else(|e| e.into_inner());
        done.contains(batch)
    }

    /// Whether a batch of the Archive's Safe Bin was neither gone through to its end since the
    /// start, nor has the History line of its run.
    pub(super) fn batch_is_open(&self, conn: &Connection, batch: &str) -> Result<bool> {
        Ok(crate::safe::recover::waiting(conn)?.contains_key(batch)
            || !(self.is_batch_done(batch) || super::delete_job::moved_line(conn, batch).is_some()))
    }

    /// Whether some job waited for a batch that was gone through since (the worker's idle tick
    /// asks before it opens the index).
    pub fn any_job_freed(&self) -> bool {
        let wait = self.jobs_wait.lock().unwrap_or_else(|e| e.into_inner());
        wait.values().flatten().any(|b| self.is_batch_done(b))
    }

    /// The jobs that waited only for their batch, which was gone through since the start: the
    /// worker goes on with them now.
    pub fn jobs_freed(&self, conn: &Connection) -> Result<Vec<i64>> {
        let due: Vec<(i64, String)> = {
            let wait = self.jobs_wait.lock().unwrap_or_else(|e| e.into_inner());
            wait.iter()
                .filter_map(|(id, batch)| Some((*id, batch.clone()?)))
                .filter(|(_, batch)| self.is_batch_done(batch))
                .collect()
        };
        let mut out = Vec::new();
        for (id, batch) in due {
            let Some(job) = super::load(conn, id)? else {
                self.job_ended(conn, id)?;
                continue;
            };
            let mut notes = Vec::new();
            let (state, action) = (job.state.word(), job.action.word());
            let done = self.recover_job(conn, id, state, action, &mut notes);
            if done.is_ok() {
                self.job_ended(conn, id)?;
                out.push(id);
            } else {
                // The batch waits again: the next round that gets through it asks again.
                let mut all = self.batches_done.lock().unwrap_or_else(|e| e.into_inner());
                all.remove(&batch);
            }
            self.job_waits(conn, id, done, &mut notes)?;
            for note in notes {
                tracing::warn!(note = %note, "a file job that waited");
            }
        }
        Ok(out)
    }

    /// A job does not wait any more.
    pub(super) fn job_ended(&self, conn: &Connection, id: i64) -> Result<()> {
        crate::safe::recover::note_waits(conn, &format!("job {id}"), None)?;
        let mut wait = self.jobs_wait.lock().unwrap_or_else(|e| e.into_inner());
        wait.remove(&id);
        Ok(())
    }

    /// One job that cannot be finished at the start never stops the others, or the program: it
    /// is said, and stays as it is for the next start. The worker does not go on with it.
    pub(crate) fn job_waits(
        &self,
        conn: &Connection,
        id: i64,
        done: Result<()>,
        notes: &mut Vec<String>,
    ) -> Result<()> {
        let Err(e) = done else { return Ok(()) };
        let mut wait = self.jobs_wait.lock().unwrap_or_else(|e| e.into_inner());
        let batch = e.downcast_ref::<BatchWaits>().map(|b| b.0.clone());
        let when = match batch {
            Some(_) => "It goes on once that is done, or you can stop it",
            None => "It is left as it is, and tried again at the next start of TidyDrive",
        };
        wait.insert(id, batch);
        let words = format!("File job {id} cannot be finished now: {e:#}. {when}.");
        crate::safe::recover::note_waits(conn, &format!("job {id}"), Some(&words))?;
        notes.push(words);
        Ok(())
    }

    /// An instant action (or an Undo) cut by a stop of the program part-way: what its journal
    /// says was done, and a step it was in that the disk shows was made (the very thing, by
    /// device and inode, at its new place), becomes its History line, so it can be undone;
    /// nothing done goes unrecorded (safety review 3a MUST 2). A step that cannot be shown to
    /// have happened is left out. Then the job ends.
    /// An action's number is the row's id (`action_id` in its History line, the name of its
    /// journal): after the index is made again its ids would start at 1 again, while the
    /// History file and the journals outlive it (3c must-fix, design 3b item 8). So at every
    /// start the next id is put above every number the History file and the journals already
    /// use; an id is never given twice.
    pub fn ids_stay_new(&self, conn: &Connection) -> Result<()> {
        let mut used: i64 =
            conn.query_row("SELECT coalesce(max(id),0) FROM file_jobs", [], |r| {
                r.get(0)
            })?;
        for l in self.history.read_all()?.0 {
            if let Some(id) = l
                .detail
                .get(super::instant::ACTION_ID)
                .and_then(Value::as_i64)
            {
                used = used.max(id);
            }
            if let Some(id) = l.detail.get("job").and_then(Value::as_i64)
                && l.detail.get("action").is_some()
            {
                used = used.max(id);
            }
        }
        if let Ok(dir) = std::fs::read_dir(self.config.data_dir.join("jobs")) {
            for e in dir.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if let Some(id) = name
                    .strip_suffix(".log")
                    .and_then(|n| n.parse::<i64>().ok())
                {
                    used = used.max(id);
                }
            }
        }
        let now: Option<i64> = conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name='file_jobs'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match now {
            Some(seq) if seq >= used => {}
            Some(_) => {
                conn.execute(
                    "UPDATE sqlite_sequence SET seq=?1 WHERE name='file_jobs'",
                    [used],
                )?;
            }
            None if used > 0 => {
                conn.execute(
                    "INSERT INTO sqlite_sequence(name,seq) VALUES('file_jobs',?1)",
                    [used],
                )?;
            }
            None => {}
        }
        Ok(())
    }

    pub fn recover_instant(&self, conn: &Connection) -> Result<Vec<String>> {
        self.recover_instants(conn, None)
    }

    /// The ends of instant actions that wait (`ends_wait`): tried again by the worker's idle look
    /// and written from the journal, as at a start. Until then the row is `running`, so nothing
    /// else touches these things. The rest of the time nothing is opened.
    pub fn finish_ends(&self, open: impl FnOnce() -> Result<Connection>) -> Result<()> {
        let waiting = self.ends_waiting();
        if waiting.is_empty() {
            return Ok(());
        }
        // Under the lock no action is in the middle of its work: these are over on the disk.
        let Some(_lock) = self.try_lock()? else {
            return Ok(());
        };
        let _holding = self.holding("the end of a change");
        let conn = open()?;
        let notes = self.recover_instants(&conn, Some(&waiting))?;
        // Said once, not at every look.
        if self.ends_waiting() != waiting {
            for note in notes {
                tracing::warn!(note = %note, "the end of an action");
            }
            self.changed_now();
        }
        Ok(())
    }

    fn recover_instants(
        &self,
        conn: &Connection,
        only: Option<&BTreeSet<i64>>,
    ) -> Result<Vec<String>> {
        let rows: Vec<CutRow> = conn
            .prepare(
                "SELECT id,who,body,coalesce(started,created) FROM file_jobs
                  WHERE state IN ('running','stopping') ORDER BY id",
            )?
            .query_map([], |r| {
                Ok(CutRow {
                    id: r.get(0)?,
                    who: r.get(1)?,
                    body: r.get(2)?,
                    started: r.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let why = match only {
            None => "the program stopped",
            Some(_) => "its end could not be written down at once",
        };
        let mut notes = Vec::new();
        let mut history: Option<Vec<crate::safe::history::Line>> = None;
        for row in rows {
            // At a late start (`begin_late`): not one that began since and runs.
            if only.is_some_and(|ids| !ids.contains(&row.id))
                || (only.is_none() && self.runs_now(row.id))
            {
                continue;
            }
            let Ok(plan) = serde_json::from_str::<super::plan::Plan>(&row.body) else {
                continue;
            };
            if !plan.instant {
                continue;
            }
            // One whose end cannot be written now keeps neither the program from starting nor
            // the others from ending: its row stays `running`, and it is tried again.
            match self.end_cut(conn, &row, &plan, why, &mut history, &mut notes) {
                Ok(true) => self.end_came(row.id),
                Ok(false) => self.end_waits(row.id),
                Err(e) => {
                    notes.push(format!("file action {}: its end waits: {e:#}", row.id));
                    self.end_waits(row.id);
                }
            }
        }
        Ok(notes)
    }

    /// The end of one instant action cut part-way. False when its records could not follow yet.
    fn end_cut(
        &self,
        conn: &Connection,
        row: &CutRow,
        plan: &super::plan::Plan,
        why: &str,
        history: &mut Option<Vec<crate::safe::history::Line>>,
        notes: &mut Vec<String>,
    ) -> Result<bool> {
        let (id, started) = (row.id, row.started);
        let who_name = serde_json::from_str::<crate::safe::copy::WhoSaved>(&row.who)
            .map(|w| w.name_now(conn))
            .unwrap_or_else(|_| self.owner().to_string());
        // Its journal, without lines older than this action (another action's of the same
        // number, before the index was made again).
        let lines: Vec<Value> = self
            .files_journal()
            .lines(id)
            .into_iter()
            .filter(|l| l["at"].as_i64().unwrap_or(0) >= started)
            .collect();
        // Its History line was written (it names this row), or the journal says it ended:
        // only the row's end was cut. Never a second line for one action. The History
        // file is the record (the index copy of a line can be missing), read once.
        if history.is_none() {
            *history = Some(self.history.read_all()?.0);
        }
        // Its line, and never an older one of the same number (a line written before this
        // action began is another action's, 3c must-fix).
        let written = history.iter().flatten().find(|l| {
            l.detail
                .get(super::instant::ACTION_ID)
                .and_then(Value::as_i64)
                == Some(id)
                && l.at >= started
        });
        if written.is_some() || lines.iter().any(|l| l.get("ended").is_some()) {
            // A line of part of the action ends the row failed, with its words (safety
            // NIT 4).
            let part_way = written.is_some_and(|l| {
                l.detail.get("partly") == Some(&Value::Bool(true))
                    || l.detail.get("whole") == Some(&Value::Bool(false))
            });
            conn.execute(
                "UPDATE file_jobs SET state=?4, finished=?2, seq=coalesce(seq,?3),
                   message=CASE WHEN ?4='failed' THEN ?5 ELSE message END
                  WHERE id=?1 AND state IN ('running','stopping')",
                params![
                    id,
                    self.now(),
                    written.map(|l| l.seq),
                    if part_way { "failed" } else { "done" },
                    written.map(|l| l.text.clone()).unwrap_or_default()
                ],
            )?;
            super::instant::set_followed(conn, id, None)?;
            return Ok(true);
        }
        let spot = self.spot(&Place::Archive)?;
        // An action on a drive (T8): its steps are `doing_at` / `did_at`, its paths the
        // drive's. Nothing of the Archive follows them; a step begun and not written as
        // done is not looked for (the drive may be away), so it is not counted.
        let drive =
            plan.things.iter().chain(plan.to.iter()).find_map(
                |t| match crate::places::Place::parse(&t.place) {
                    Some(p @ crate::places::Place::Drive(_)) => Some(p),
                    _ => None,
                },
            );
        let (doing_key, did_key) = super::instant::step_keys(drive.is_some());
        let mut done = Vec::new();
        let mut doing: Option<Value> = None;
        for line in &lines {
            if let Some(step) = line.get(doing_key) {
                doing = Some(step.clone());
            }
            if let Some(d) = line.get(did_key).and_then(done_of) {
                done.push(d);
                doing = None;
            }
        }
        // The path of a step begun of which nobody can say whether it was made.
        let mut unknown = None;
        if drive.is_none()
            && let Some(step) = &doing
        {
            match made_meanwhile(&spot.root, spot.dev, step) {
                Meanwhile::Made(d) => done.push(d),
                Meanwhile::NotMade => {}
                Meanwhile::Unknown(at) => unknown = Some(at),
            }
        }
        if done.is_empty() {
            // On a drive a step begun may have been done: the words do not say it was not.
            let words = if drive.is_some() && doing.is_some() {
                "The program stopped in the middle of a change on the drive. Look at the drive to see whether it was made.".to_string()
            } else if let Some(at) = &unknown {
                format!(
                    "The program stopped in the middle of this change, and it cannot be shown whether it was made. Look at {} to see.",
                    super::refs::said(at)
                )
            } else {
                "The program stopped before anything was changed.".to_string()
            };
            conn.execute(
                "UPDATE file_jobs SET state='failed', finished=?2, message=?3
                  WHERE id=?1 AND state IN ('running','stopping')",
                params![id, self.now(), words],
            )?;
            return Ok(true);
        }
        // The records kept by path follow each rename and move that was done, as the run
        // would have done next (design review 3a round 2, R2-1): the index row keeps its id,
        // marks, labels and Safe Bin records name the new place. Each step exactly once: in a
        // chain (1 to 2, 2 to 3) the old path of one step is the new one of another, so a
        // step repeated would take the wrong thing's records along. The index says how many
        // had followed, in the same transaction as the records. (Its line beside the Safe
        // Bin can be written twice, for the step the stop was in; the second one finds
        // nothing at the old path, as no step came after it.)
        let ours = lines
            .iter()
            .any(|l| l.get(super::instant::COUNTED).is_some());
        let had = match super::instant::followed(conn, id)? {
            // An action of a program before this one, which did not count: every step but
            // its last had followed before the next one began.
            0 if !ours => done.len() - 1,
            n => n,
        };
        for (n, d) in done.iter().enumerate() {
            let Some(from) = &d.from else { continue };
            if let Some(place) = &drive {
                if let Err(e) = self.follows_in(conn, place, from, &d.to, None, None, None) {
                    notes.push(format!("file action {id}: {e:#}"));
                }
                continue;
            }
            if n < had {
                continue;
            }
            // Nothing says a file was not changed around the stop, so its row keeps no
            // fingerprint (ruling CK, A2); the next scan reads it.
            let step = super::instant::StepOf { id, n };
            if let Err(e) = self.follows(conn, from, &d.to, None, None, Some(step)) {
                notes.push(format!(
                    "file action {id}: the records of a rename could not follow: {e:#}"
                ));
                // The index was not edited: the steps after it would take the wrong things
                // along. The next look or start goes on here.
                if super::instant::followed(conn, id)? <= n {
                    return Ok(false);
                }
            }
        }
        let mut why = why.to_string();
        if let Some(at) = &unknown {
            why.push_str(&format!(
                ", and it cannot be shown whether the last step was made (look at {})",
                super::refs::said(at)
            ));
        }
        let (text, said) = super::lines::part_way(plan, &who_name, &done, &why);
        self.end_instant(conn, id, plan, &who_name, &text, &said, &done, false)?;
        notes.push(format!(
            "file action {id}: {} things done before the stop are in History",
            done.len()
        ));
        Ok(true)
    }
}

/// The row of an instant action that was cut part-way.
struct CutRow {
    id: i64,
    who: String,
    body: String,
    started: i64,
}

/// The batch of a job was not gone through since the program started.
#[derive(Debug)]
struct BatchWaits(String);
impl std::fmt::Display for BatchWaits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "its batch {} of the Safe Bin is not finished yet",
            self.0
        )
    }
}
impl std::error::Error for BatchWaits {}

/// A `did` line back into what was done.
fn done_of(v: &Value) -> Option<super::instant::Done> {
    let text = |k: &str| v.get(k).and_then(Value::as_str);
    let num = |k: &str| v.get(k).and_then(Value::as_i64);
    let kind = match text("kind")? {
        "folder" => crate::safe::disk::Kind::Folder,
        _ => crate::safe::disk::Kind::File,
    };
    Some(super::instant::Done {
        from: text("from").and_then(|h| hex::decode(h).ok()),
        to: hex::decode(text("to")?).ok()?,
        stat: crate::safe::disk::Stat {
            kind,
            size: num("size").unwrap_or(0),
            mtime_ns: num("mtime").unwrap_or(0),
            dev: num("dev")?,
            ino: num("ino")?,
            ..Default::default()
        },
        mount: text("mount").map(str::to_string),
    })
}

/// What the disk shows of a step the program was in when it stopped.
enum Meanwhile {
    Made(super::instant::Done),
    NotMade,
    /// Neither can be shown; the path to look at.
    Unknown(Vec<u8>),
}

/// Whether the step was made: a rename or a move whose very thing is at its new place, or a new
/// folder or empty file at its name that holds nothing (taken as made by the step; its Undo only
/// puts it in the Safe Bin, and only while it is still empty). The thing is known by its device
/// and inode; under another device number since a restart (`root_dev`), by the inode and a
/// file's size and time too. When it is at neither place, nobody can say.
fn made_meanwhile(root: &Folder, root_dev: i64, step: &Value) -> Meanwhile {
    let path = |k: &str| {
        let hexed = step.get(k).and_then(Value::as_str)?;
        hex::decode(hexed).ok()
    };
    let num = |k: &str| step.get(k).and_then(Value::as_i64);
    let Some(to) = path("to") else {
        return Meanwhile::NotMade;
    };
    let at = |p: &[u8]| crate::safe::verify::find(root, p).map(|f| f.stat);
    let (Some(dev), Some(ino)) = (num("dev"), num("ino")) else {
        let (above, name) = crate::safe::verify::split(&to);
        let seen = root.open_names(&above).and_then(|dir| {
            let st = dir.stat(&name)?;
            let empty = match st.kind {
                Kind::Folder => dir.open(&name)?.names()?.is_empty(),
                Kind::File => st.size == 0,
                _ => false,
            };
            Ok((st, empty))
        });
        return match seen {
            Ok((stat, true)) => Meanwhile::Made(super::instant::Done {
                from: None,
                to,
                stat,
                mount: None,
            }),
            Err(Errno::NOENT) => Meanwhile::NotMade,
            _ => Meanwhile::Unknown(to),
        };
    };
    let is_it = |st: &Stat| {
        same_numbers(dev, ino, st, root_dev)
            && (dev == st.dev
                || st.kind == Kind::Folder
                || (Some(st.size), Some(st.mtime_ns)) == (num("size"), num("mtime")))
    };
    if let Ok(stat) = at(&to)
        && is_it(&stat)
    {
        let from = path("from");
        return Meanwhile::Made(super::instant::Done {
            from,
            to,
            stat,
            mount: None,
        });
    }
    match path("from").map(|from| at(&from)) {
        Some(Ok(st)) if is_it(&st) => Meanwhile::NotMade,
        _ => Meanwhile::Unknown(to),
    }
}

impl Engine {
    /// The empty part-folders a file job made and could not name (a name kept being taken, a
    /// refusal, a disk error), taken away once the job has ended: each only while its part-name
    /// still holds that very folder and it is empty (`disk::remove_part_folder`). 03 section 4
    /// rule 2: part-names are cleaned at the end, after a stop and at start-up (safety review of
    /// group 2, NIT 8; group 3 T7). Done once per job (a `parts_swept` line); a note for each
    /// that could not be looked at.
    pub(crate) fn sweep_part_folders(&self, id: i64) -> Vec<String> {
        let journal = self.files_journal();
        let lines = journal.lines(id);
        if lines.iter().any(|l| l.get("parts_swept").is_some()) {
            return Vec::new();
        }
        // A job that made no part-folder gets no journal line: its journal stays as it was.
        let parts = part_folders(&lines);
        if parts.is_empty() {
            return Vec::new();
        }
        // A job onto a drive: its part-folders are the drive's, never read as Archive paths;
        // they go at the drive's next writable mount (`sweep_drive_parts`).
        let onto_drive = crate::db::open(&self.config.db_path())
            .ok()
            .and_then(|c| {
                c.query_row("SELECT place_to FROM file_jobs WHERE id=?1", [id], |r| {
                    r.get::<_, String>(0)
                })
                .ok()
            })
            .is_some_and(|p| p.starts_with("drive:"));
        if onto_drive {
            return Vec::new();
        }
        let mut notes = Vec::new();
        let mut gone = 0i64;
        for (above, part, dev, ino) in parts {
            let names: Vec<Vec<u8>> = if above.is_empty() {
                Vec::new()
            } else {
                above.split(|b| *b == b'/').map(<[u8]>::to_vec).collect()
            };
            // A folder not there any more holds nothing of it to take away.
            if let Ok(dir) = self
                .root()
                .and_then(|r| r.open_names(&names).map_err(|e| anyhow::anyhow!("{e}")))
            {
                match crate::safe::disk::remove_part_folder(&dir, &part, dev, ino) {
                    Ok(true) => gone += 1,
                    Ok(false) => {}
                    Err(e) => notes.push(format!(
                        "file job {id}: the empty part-folder {} was not taken away: {e}",
                        String::from_utf8_lossy(&part)
                    )),
                }
            }
        }
        if journal
            .add(id, json!({"parts_swept": gone}), self.now())
            .is_err()
        {
            notes.push(format!("file job {id}: the journal could not be written"));
        }
        notes
    }
}

/// The part-folders a job's journal says it made: (folder it is in, part-name, device, inode).
/// A copy's line names its folder (`in`); a move's line names the folder to be made, whose
/// parent it is in. Lines of an older version without either are passed by.
fn part_folders(lines: &[Value]) -> Vec<(Vec<u8>, Vec<u8>, i64, i64)> {
    let mut out = Vec::new();
    for l in lines {
        let Some(m) = l.get("making_folder") else {
            continue;
        };
        let (above, at) = match m.as_str() {
            Some(path) => {
                let Ok(path) = hex::decode(path) else {
                    continue;
                };
                (crate::shield::parent(&path).to_vec(), l)
            }
            None => match m.get("in").and_then(Value::as_str).map(hex::decode) {
                Some(Ok(into)) => (into, m),
                _ => continue,
            },
        };
        let part = at
            .get("part")
            .and_then(Value::as_str)
            .and_then(|h| hex::decode(h).ok());
        let (dev, ino) = (
            at.get("dev").and_then(Value::as_i64),
            at.get("ino").and_then(Value::as_i64),
        );
        if let (Some(part), Some(dev), Some(ino)) = (part, dev, ino) {
            out.push((above, part, dev, ino));
        }
    }
    out
}

/// The file jobs this run of the program runs now (or takes in uploads for), each with the
/// count of its journal's lines when it began running here: while such a job is busy, the
/// part-files it named since then are its own, being written, and no sweep touches them (safety
/// review round 1 MUST 2). A part-file named before (an earlier run of the program, or before
/// the drive went away) goes by the rule below.
static LIVE_HERE: std::sync::Mutex<Option<std::collections::HashMap<i64, usize>>> =
    std::sync::Mutex::new(None);

/// Marks a file job as running in this run of the program from its journal's line `from` on.
pub fn live_here(id: i64, from: usize) {
    LIVE_HERE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .insert(id, from);
}

fn live_from(id: i64) -> Option<usize> {
    LIVE_HERE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|s| s.get(&id).copied())
}

/// Whether the name a part-file was to get (its last one in these journal lines) is a file of
/// just its size, or nobody can say. When nothing has that name (somebody renamed it since):
/// whether another file of the folder has its size, time and content. An older journal does not hold the name: then any file does.
fn named_too(lines: &[Value], dir: &crate::safe::disk::Folder, part: &[u8], size: i64) -> bool {
    if size == 0 {
        return false;
    }
    let of = |kind: &str, m: &Value| -> Option<(Value, Vec<u8>)> {
        let m = m.get(kind)?;
        Some((
            m.get("n")?.clone(),
            hex::decode(m.get("as")?.as_str()?).ok()?,
        ))
    };
    let hexed = hex::encode(part);
    let mut at = lines.iter();
    let making = at.rfind(|l| {
        let named = l.get("making").and_then(|m| m.get("part"));
        named.and_then(Value::as_str) == Some(&*hexed)
    });
    let began = at.len() + 1;
    let there = |name: &Vec<u8>| match dir.stat_maybe(name) {
        Ok(Some(s)) => s.kind == crate::safe::disk::Kind::File && s.size == size,
        Ok(None) => false,
        Err(_) => true,
    };
    if let Some((n, first)) = making.and_then(|l| of("making", l)) {
        let later = lines.iter().skip(began).filter_map(|l| of("renaming", l));
        let last = later
            .filter(|(m, _)| *m == n)
            .map(|(_, name)| name)
            .next_back();
        let name = last.unwrap_or(first);
        return there(&name)
            || (matches!(dir.stat_maybe(&name), Ok(None)) && same_as_another(dir, part));
    }
    dir.names()
        .map_or(true, |names| names.iter().filter(|n| *n != part).any(there))
}

/// Whether another file of the folder has the size, time (as FAT keeps it) and content of `part`,
/// or nobody can say.
fn same_as_another(dir: &crate::safe::disk::Folder, part: &[u8]) -> bool {
    use crate::safe::disk::{Kind, hash_open};
    const GRAIN: u64 = 2_000_000_000;
    let hash = |name: &[u8]| Some(hash_open(&dir.open_file(name).ok()?).ok()?.0);
    let (Ok(st), Ok(names)) = (dir.stat(part), dir.names()) else {
        return true;
    };
    let mut own = None;
    names.iter().filter(|n| *n != part).any(|n| {
        let like = dir.stat(n).map_or(true, |s| {
            let apart = s.mtime_ns.abs_diff(st.mtime_ns);
            s.kind == Kind::File && s.size == st.size && apart <= GRAIN
        });
        like && match (own.get_or_insert_with(|| hash(part)), hash(n)) {
            (Some(a), Some(b)) => *a == b,
            _ => true,
        }
    })
}

/// The part-files file jobs left on a drive (planning BT.1 3, narrowing M2 for vfat and exfat),
/// removed at a writable mount of the same drive, from the probe that passed on it (the caller
/// holds the drive's lock, so no part-file is being written). A part-file goes only when all
/// hold: a job of this drive named it in a `making` line with the planned size, in the folder
/// that line names, and no later line says it was finished (`made`) or taken away
/// (`dropped`); at that name stands a plain file, not a link, on the drive's device, no larger
/// than the planned size; on ext4 and ntfs3, on the mount it was made on, its inode is the one
/// written down. Nothing at a final name is ever removed (a part-file's name is TidyDrive's
/// own). Gives how many went.
pub fn sweep_drive_parts(
    config: &crate::config::Config,
    key: &str,
    top: &crate::safe::disk::Folder,
    mount_dev: i64,
    fs: crate::places::FsKind,
) -> usize {
    let Ok(conn) = crate::db::open(&config.db_path()) else {
        return 0;
    };
    // Jobs of a version before knew the drive by its number alone; the size, device and inode
    // asked below still have to be those of the part-file.
    let number = crate::drives::number_in(key).unwrap_or(key);
    let ids: Vec<(i64, bool)> = match conn
        .prepare(
            "SELECT id, state IN ('receiving','running','stopping','waiting') FROM file_jobs
              WHERE ?1<>'' AND (drive_from IN (?1,?2) OR drive_to IN (?1,?2))
               AND action IN ('copy','move','upload') ORDER BY id",
        )
        .and_then(|mut s| {
            s.query_map([key, number], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
            })?
            .collect::<Result<Vec<(i64, bool)>, _>>()
        }) {
        Ok(ids) => ids,
        Err(_) => return 0,
    };
    let journal = crate::safe::journal::Journal::jobs(&config.data_dir);
    let place = Place::Drive(key.to_string()).word();
    let place_before = Place::Drive(number.to_string()).word();
    let by_inode = !matches!(
        fs,
        crate::places::FsKind::Windows(crate::places::WinFs::Vfat | crate::places::WinFs::Exfat)
    );
    let mut gone = 0;
    for (id, busy) in ids {
        let lines = journal.lines(id);
        // A busy job this run runs writes the part-files it named since it began here: those
        // are never swept.
        let live: std::collections::HashSet<String> = match live_from(id).filter(|_| busy) {
            Some(from) => lines
                .iter()
                .skip(from)
                .filter_map(|l| Some(l.get("making")?.get("part")?.as_str()?.to_string()))
                .collect(),
            None => Default::default(),
        };
        let sizes: std::collections::HashMap<String, i64> = lines
            .iter()
            .filter_map(|l| l.get("making"))
            .filter_map(|m| {
                Some((
                    m.get("part")?.as_str()?.to_string(),
                    m.get("size")?.as_i64()?,
                ))
            })
            .collect();
        for open in open_parts(&lines) {
            if (open.place != place && open.place != place_before)
                || live.contains(&hex::encode(&open.part.name))
            {
                continue;
            }
            let Some(&most) = sizes.get(&hex::encode(&open.part.name)) else {
                continue;
            };
            let names: Vec<Vec<u8>> = crate::drives::split_all(&open.dir);
            let Ok(dir) = top.open_names(&names) else {
                continue;
            };
            let Ok(Some(st)) = dir.stat_maybe(&open.part.name) else {
                continue;
            };
            if st.kind != crate::safe::disk::Kind::File
                || st.dev != mount_dev
                || st.size > most
                || (by_inode && st.dev == open.part.dev && st.ino != open.part.ino)
            {
                continue;
            }
            // On FAT a drive pulled at the naming can show a file under both names, with one
            // content for the two: taking one away takes the content of the other.
            if !by_inode && named_too(&lines, &dir, &open.part.name, st.size) {
                continue;
            }
            if let Ok(true) =
                crate::safe::disk::remove_own_part(&dir, &open.part.name, st.dev, st.ino)
            {
                gone += 1;
                let _ = journal.add(
                    id,
                    json!({"dropped": {"part": hex::encode(&open.part.name), "removed": true, "sweep": key}}),
                    crate::db::now(),
                );
            }
        }
        // Part-folders a copy onto this drive was making (`making_folder` with no `folder` line
        // after it): an empty one goes, by its exact name in its journaled folder, on the
        // drive's device; on ext4 and ntfs3, on the same mount, its inode too. One with anything
        // in it stays.
        let onto: bool = conn
            .query_row(
                "SELECT drive_to=?2 FROM file_jobs WHERE id=?1",
                rusqlite::params![id, key],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !onto {
            continue;
        }
        let made: std::collections::HashSet<u64> = lines
            .iter()
            .filter_map(|l| l.get("folder")?.get("n")?.as_u64())
            .collect();
        for m in lines.iter().filter_map(|l| l.get("making_folder")) {
            let (Some(n), Some(part), Some(into)) = (
                m.get("n").and_then(serde_json::Value::as_u64),
                m.get("part")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|h| hex::decode(h).ok()),
                m.get("in")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|h| hex::decode(h).ok()),
            ) else {
                continue;
            };
            if made.contains(&n) {
                continue;
            }
            let Ok(dir) = top.open_names(&crate::drives::split_all(&into)) else {
                continue;
            };
            let Ok(Some(st)) = dir.stat_maybe(&part) else {
                continue;
            };
            let (dev, ino) = (
                m.get("dev").and_then(serde_json::Value::as_i64),
                m.get("ino").and_then(serde_json::Value::as_i64),
            );
            if st.dev != mount_dev || (by_inode && dev == Some(st.dev) && ino != Some(st.ino)) {
                continue;
            }
            if let Ok(true) = crate::safe::disk::remove_empty_part_folder(&dir, &part, mount_dev) {
                gone += 1;
                let _ = journal.add(
                    id,
                    json!({"dropped_folder": {"part": hex::encode(&part), "n": n, "sweep": key}}),
                    crate::db::now(),
                );
            }
        }
    }
    gone
}
