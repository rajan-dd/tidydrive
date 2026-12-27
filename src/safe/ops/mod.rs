//! The file actions engine (handover 04 E): copy, move, rename, delete, new folder, new file
//! and upload, each first a Plan the engine makes and then a run of that Plan.
//!
//! One `file_jobs` row is both the Plan and, once started, the job (as `copy_jobs` is):
//! `planned -> waiting -> running -> done | failed | stopped`, with `stopping` while a stop is
//! asked. Instant actions (new, rename, a small move inside one place) run in the request under
//! the engine lock; the others are jobs on the one worker (`Job::Files`), with a journal, Stop,
//! and a resume after a restart.
//!
//! Instant actions came in Stage 3a; Copy inside the Archive as a job in track T1a (`copy`).
//! A step of another job that has work to do refuses in words until its stage brings it.

pub mod copy;
mod copy_count;
mod copy_end;
pub mod copy_list;
mod copy_plan;
pub mod copy_sides;
pub mod delete_job;
pub mod drive_delete;
pub mod drive_job;
mod drive_move;
mod ended;
mod family_delete;
pub mod guard;
pub mod held;
pub mod held_drive;
pub mod instant;
mod instant_many;
pub mod job;
mod job_lists;
pub mod kinds;
mod lines;
mod many;
pub mod move_across;
pub mod move_job;
pub mod names;
mod new_number;
pub mod overlap;
pub mod owed;
mod pick;
pub mod plan;
pub mod plan_wire;
pub mod recover;
pub mod refs;
pub mod things;
mod things_facts;
pub mod undo;
mod undo_copy;
pub mod upload;
pub mod view;

use super::{Engine, Refusal, Who};
use crate::safe::copy::{WhoSaved, save_who};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The table of file jobs, made at every start (`db::create`) like the drives' tables.
pub const TABLES: &str = "
CREATE TABLE IF NOT EXISTS file_jobs(
  id INTEGER PRIMARY KEY AUTOINCREMENT, action TEXT NOT NULL, who TEXT NOT NULL, state TEXT NOT NULL,
  step TEXT NOT NULL DEFAULT '', body TEXT NOT NULL, result TEXT NOT NULL DEFAULT '{}',
  place_from TEXT NOT NULL DEFAULT '', place_to TEXT NOT NULL DEFAULT '',
  drive_from TEXT NOT NULL DEFAULT '', drive_to TEXT NOT NULL DEFAULT '',
  created INTEGER NOT NULL, expires INTEGER NOT NULL, started INTEGER, finished INTEGER,
  files INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0,
  done_files INTEGER NOT NULL DEFAULT 0, done_bytes INTEGER NOT NULL DEFAULT 0,
  skipped INTEGER NOT NULL DEFAULT 0, message TEXT NOT NULL DEFAULT '', seq INTEGER);
CREATE INDEX IF NOT EXISTS file_jobs_state ON file_jobs(state);
CREATE TRIGGER IF NOT EXISTS file_jobs_away_kept BEFORE DELETE ON file_jobs
  WHEN old.state='planned' AND CASE WHEN json_valid(old.result)
       THEN json_extract(old.result,'$.away') END IS NOT NULL
BEGIN SELECT RAISE(IGNORE); END;
";

/// A job that waits for its drive (brief 18 i; planning, T8 part 4, question A) is kept as a
/// `planned` row with `result.away` and an expiry long past (`AWAY_EXPIRES`): the older program
/// (pkg-fbdd518) never runs a planned row from its worker or its start, and refuses to press
/// one past its hour. This program reads such a row as `State::Waiting` (`load`) and never
/// looks at its expiry. The trigger `file_jobs_away_kept` keeps the row when the older program
/// clears Plans past their hour. For SQL: the rows that wait for a drive.
pub const AWAY_ROW: &str = "(state='planned' AND CASE WHEN json_valid(result) \
     THEN json_extract(result,'$.away') END IS NOT NULL)";

/// The expiry of a row that waits for its drive: long past, so the older program refuses to
/// press it ("more than an hour old").
pub const AWAY_EXPIRES: i64 = 1;

/// What a person asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Copy,
    Move,
    Delete,
    Rename,
    NewFolder,
    NewFile,
    Upload,
    /// Rename many (file 17 section 7): things of one folder, each with its new name, as one
    /// action: checked whole first, one History line, one Undo (`many.rs`).
    RenameMany,
}

impl Action {
    pub const ALL: [Action; 8] = [
        Action::Copy,
        Action::Move,
        Action::Delete,
        Action::Rename,
        Action::NewFolder,
        Action::NewFile,
        Action::Upload,
        Action::RenameMany,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Action::Copy => "copy",
            Action::Move => "move",
            Action::Delete => "delete",
            Action::Rename => "rename",
            Action::NewFolder => "new_folder",
            Action::NewFile => "new_file",
            Action::Upload => "upload",
            Action::RenameMany => "rename_many",
        }
    }

    pub fn parse(word: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|a| a.word() == word)
    }
}

/// Where a file job is. `waiting`, `running`, `stopping` and `receiving` are busy (`BUSY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// A Plan, not started; it expires after an hour.
    Planned,
    Waiting,
    Running,
    /// A stop was asked; the job ends after the file it is on.
    Stopping,
    /// An upload whose Plan was pressed: it takes the browser's files, one request each, and
    /// never waits for the worker (group 3 T5, BL.2 a).
    Receiving,
    Done,
    Failed,
    Stopped,
}

impl State {
    pub const ALL: [State; 8] = [
        State::Planned,
        State::Waiting,
        State::Running,
        State::Stopping,
        State::Receiving,
        State::Done,
        State::Failed,
        State::Stopped,
    ];

    pub fn word(self) -> &'static str {
        match self {
            State::Planned => "planned",
            State::Waiting => "waiting",
            State::Running => "running",
            State::Stopping => "stopping",
            State::Receiving => "receiving",
            State::Done => "done",
            State::Failed => "failed",
            State::Stopped => "stopped",
        }
    }

    pub fn parse(word: &str) -> Option<State> {
        State::ALL.into_iter().find(|s| s.word() == word)
    }

    /// The job holds its things and its drives: Eject, Read-only and overlapping actions wait.
    pub fn busy(self) -> bool {
        matches!(
            self,
            State::Waiting | State::Running | State::Stopping | State::Receiving
        )
    }

    /// The job is over and changes no more.
    pub fn ended(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Stopped)
    }
}

/// The busy states, for SQL.
pub const BUSY: &str = "('waiting','running','stopping','receiving')";

/// The rows of busy jobs and of jobs waiting for a drive (`AWAY_ROW`), for SQL: they hold
/// their things and their drives.
pub fn busy_or_away() -> String {
    format!("(state IN {BUSY} OR {AWAY_ROW})")
}

/// The steps of a job, in order (03 section 7). A step that does not apply is skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Walk the chosen things, count files and bytes, check names and free space; refuse
    /// before anything is written.
    Count,
    /// A restore point of the Archive, when the Archive changes.
    Snapshot,
    /// Each file into a part-file, fingerprinted, read back, then named without replacing.
    Copy,
    /// Every made file is there with the size written down.
    Check,
    /// The sources of a move between places, or the things deleted, go to their Safe Bin.
    Bin,
    /// The index learns of the change (`reindex`).
    Index,
    /// History, and the settling scan.
    End,
}

impl Step {
    pub const ALL: [Step; 7] = [
        Step::Count,
        Step::Snapshot,
        Step::Copy,
        Step::Check,
        Step::Bin,
        Step::Index,
        Step::End,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Step::Count => "count",
            Step::Snapshot => "snapshot",
            Step::Copy => "copy",
            Step::Check => "check",
            Step::Bin => "bin",
            Step::Index => "index",
            Step::End => "end",
        }
    }

    pub fn parse(word: &str) -> Option<Step> {
        Step::ALL.into_iter().find(|s| s.word() == word)
    }

    /// The failpoint just before the step's work, for the crash tests.
    pub fn failpoint(self) -> &'static str {
        match self {
            Step::Count => "files_count",
            Step::Snapshot => "files_snapshot",
            Step::Copy => "files_copy",
            Step::Check => "files_check",
            Step::Bin => "files_bin",
            Step::Index => "files_index",
            Step::End => "files_end",
        }
    }
}

/// One row of `file_jobs`.
#[derive(Debug, Clone)]
pub struct FileJob {
    pub id: i64,
    pub action: Action,
    /// The person, as saved when the Plan was made.
    pub who: WhoSaved,
    pub state: State,
    pub step: String,
    /// The Plan, as JSON (`Plan`).
    pub body: Value,
    pub result: Value,
    pub place_from: String,
    pub place_to: String,
    pub drive_from: String,
    pub drive_to: String,
    pub created: i64,
    pub expires: i64,
    pub started: Option<i64>,
    pub finished: Option<i64>,
    pub files: i64,
    pub bytes: i64,
    pub done_files: i64,
    pub done_bytes: i64,
    pub skipped: i64,
    pub message: String,
    pub seq: Option<i64>,
}

/// One file job by id; None when there is no such row.
/// Whether the person asked this file job to stop: one cheap look at its state, never the
/// whole row and its Plan (code review of group 2, SHOULD 1; planning AY 1). The copy job, the
/// move job and the steps between them all ask this.
pub fn stop_asked(conn: &Connection, id: i64) -> Result<bool> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .prepare_cached("SELECT state FROM file_jobs WHERE id=?1")?
        .query_row([id], |r| r.get::<_, String>(0))
        .optional()?
        .is_some_and(|s| s == State::Stopping.word()))
}

pub fn load(conn: &Connection, id: i64) -> Result<Option<FileJob>> {
    let row = conn
        .query_row(
            "SELECT id,action,who,state,step,body,result,place_from,place_to,drive_from,drive_to,
                    created,expires,started,finished,files,bytes,done_files,done_bytes,skipped,message,seq
               FROM file_jobs WHERE id=?1",
            [id],
            |r| {
                Ok((
                    (
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ),
                    (
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                    ),
                    (
                        r.get::<_, i64>(11)?,
                        r.get::<_, i64>(12)?,
                        r.get::<_, Option<i64>>(13)?,
                        r.get::<_, Option<i64>>(14)?,
                    ),
                    (
                        r.get::<_, i64>(15)?,
                        r.get::<_, i64>(16)?,
                        r.get::<_, i64>(17)?,
                        r.get::<_, i64>(18)?,
                        r.get::<_, i64>(19)?,
                        r.get::<_, String>(20)?,
                        r.get::<_, Option<i64>>(21)?,
                    ),
                ))
            },
        )
        .optional()?;
    let Some((
        (id, action, who, state, step, body, result),
        (place_from, place_to, drive_from, drive_to),
        (created, expires, started, finished),
        (files, bytes, done_files, done_bytes, skipped, message, seq),
    )) = row
    else {
        return Ok(None);
    };
    let bad = |what: &str| anyhow::anyhow!("file job {id} has an unknown {what}");
    let result: Value = serde_json::from_str(&result).unwrap_or_default();
    let mut state = State::parse(&state).ok_or_else(|| bad("state"))?;
    // A job waiting for its drive is kept as a planned row (`AWAY_ROW`): it is a waiting job.
    if state == State::Planned && result.get("away").is_some_and(|a| !a.is_null()) {
        state = State::Waiting;
    }
    Ok(Some(FileJob {
        id,
        action: Action::parse(&action).ok_or_else(|| bad("action"))?,
        who: serde_json::from_str(&who)?,
        state,
        step,
        body: serde_json::from_str(&body)?,
        result,
        place_from,
        place_to,
        drive_from,
        drive_to,
        created,
        expires,
        started,
        finished,
        files,
        bytes,
        done_files,
        done_bytes,
        skipped,
        message,
        seq,
    }))
}

/// What a new row holds: the Plan and where it reads and writes.
pub struct NewJob<'a> {
    pub action: Action,
    pub body: &'a Value,
    pub place_from: &'a str,
    pub place_to: &'a str,
    pub drive_from: &'a str,
    pub drive_to: &'a str,
    pub files: i64,
    pub bytes: i64,
}

/// A Plan is good for this long (seconds), like every other Plan.
pub const PLAN_LIFE: i64 = 3600;

impl Engine {
    /// Keeps a new Plan as a `planned` row and gives its id. Plans past their hour go first.
    pub fn store_files_plan(&self, conn: &Connection, who: &Who, job: &NewJob) -> Result<i64> {
        let now = self.now();
        conn.execute(
            &format!(
                "DELETE FROM file_jobs WHERE state='planned' AND expires<?1 AND NOT {AWAY_ROW}"
            ),
            [now],
        )?;
        conn.execute(
            "INSERT INTO file_jobs(action,who,state,body,place_from,place_to,drive_from,drive_to,
                                   created,expires,files,bytes,marks)
             VALUES(?1,?2,'planned',?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                job.action.word(),
                serde_json::to_string(&save_who(who, self.owner()))?,
                serde_json::to_string(job.body)?,
                job.place_from,
                job.place_to,
                job.drive_from,
                job.drive_to,
                now,
                now + PLAN_LIFE,
                job.files,
                job.bytes,
                drive_job::marks_now(&[job.drive_from, job.drive_to]),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Asks a job to stop: the owner or the person who started it. A job still waiting stops at
    /// once; a running one ends after the file it is on. Nothing done is undone by a stop.
    pub fn stop_files_job(&self, conn: &Connection, who: &Who, id: i64) -> Result<()> {
        // Another person's job answers as a missing one (T10).
        let Some(job) = load(conn, id)?.filter(|j| who.is_owner() || j.who.key == who.key()) else {
            return Err(Refusal::new("There is no such job.").into());
        };
        // Its end waits, or it is over in this moment: nothing is left to stop.
        if job.state.busy() && job.body["instant"] == true {
            return Err(Refusal::new(
                "That is done already, so there is nothing to stop. Its line in History comes as soon as it can be written.",
            )
            .into());
        }
        let away = job.result.get("away").is_some_and(|a| !a.is_null());
        // One the start could not finish is not run by the worker: it ends here, with what it did
        // said. When that still cannot be written down, the next start ends it.
        if matches!(job.state, State::Waiting | State::Running | State::Stopping)
            && self.job_is_waiting(id)
        {
            match self.finish_files_job_pub(conn, &job, State::Stopped, job::STOPPED) {
                Ok(()) => return self.job_ended(conn, id),
                Err(e) => {
                    tracing::warn!(problem = %format!("{e:#}"), job = id, "a job that waits could not be ended")
                }
            }
        }
        crate::safe::failpoint::slow("stop_files_job");
        let changed = match job.state {
            // A job waiting for its drive (brief 18 i): the worker ends it at its next idle
            // look, with what it did said and kept; never undone blind.
            State::Waiting if away => {
                let n = conn.execute(
                    &format!("UPDATE file_jobs SET state='stopping' WHERE id=?1 AND {AWAY_ROW}"),
                    [id],
                )?;
                drive_job::look_for_away_now();
                // Its drive came back in that instant (`away_due`), and the job goes on or is
                // about to: it is asked to stop as a running one.
                match n {
                    0 => conn.execute(
                        "UPDATE file_jobs SET state='stopping'
                          WHERE id=?1 AND state IN ('waiting','running')",
                        [id],
                    )?,
                    n => n,
                }
            }
            // A delete waiting for the worker spends its Plan: nothing was moved.
            State::Waiting if job.action == Action::Delete => {
                let changed = conn.execute(
                    "UPDATE file_jobs SET state='stopped', finished=?2, message=?3
                     WHERE id=?1 AND state='waiting'",
                    params![id, self.now(), delete_job::STOPPED_BEFORE],
                )?;
                conn.execute(
                    "UPDATE cleanup_plans SET state='stopped' WHERE id=?1 AND state=?2",
                    params![
                        job.result["plan"].as_str().unwrap_or_default(),
                        crate::safe::run::PRESSED
                    ],
                )?;
                changed
            }
            State::Waiting => conn.execute(
                "UPDATE file_jobs SET state='stopped', finished=?2,
                   message='Stopped before it began. Nothing was done.'
                 WHERE id=?1 AND state='waiting'",
                params![id, self.now()],
            )?,
            State::Running => conn.execute(
                "UPDATE file_jobs SET state='stopping' WHERE id=?1 AND state='running'",
                [id],
            )?,
            // An upload: it ends at once; what arrived stays, a file in flight goes (BL.2 f).
            State::Receiving => self.upload_stop(conn, id)?,
            State::Stopping => 1,
            _ => 0,
        };
        if changed == 0 {
            // It changed since it was read: it began, or another press asked it to stop (and it
            // may have stopped already). A job that was over before this press is refused.
            conn.execute(
                "UPDATE file_jobs SET state='stopping' WHERE id=?1 AND state='running'",
                [id],
            )?;
            let live = matches!(
                job.state,
                State::Waiting | State::Running | State::Receiving
            );
            let stops = load(conn, id)?
                .is_some_and(|j| matches!(j.state, State::Stopping | State::Stopped));
            if !(live && stops) {
                return Err(Refusal::new("That job is not running.").into());
            }
        }
        Ok(())
    }
}

/// For SQL: the row is an instant action. It runs in its request, never on the worker.
pub const INSTANT_ROW: &str = "coalesce(CASE WHEN json_valid(body) \
     THEN json_extract(body,'$.instant') END,0)=1";

/// On start: jobs that were waiting, running or asked to stop, oldest first. The worker takes
/// them again after `Engine::recover` and `Engine::recover_files`. An instant action that is
/// still `running` then is done on the disk, and its end waits (`finish_ends`): the worker would
/// end it as failed, "Nothing was changed.".
pub fn unfinished(conn: &Connection) -> Result<Vec<i64>> {
    Ok(conn
        .prepare(&format!(
            "SELECT id FROM file_jobs WHERE state IN {BUSY} AND NOT {INSTANT_ROW} ORDER BY id"
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

/// Whether any file job or instant action was cut short by the last stop.
pub fn any_busy(conn: &Connection) -> Result<bool> {
    let sql = format!("SELECT EXISTS(SELECT 1 FROM file_jobs WHERE state IN {BUSY})");
    Ok(conn.query_row(&sql, [], |r| r.get(0))?)
}

/// What a job does to the drive `key`, naming the kind and the direction, for the words of
/// Eject and Read-only (planning, part 2 ruling 3): "A copy to this drive", "A copy from this
/// drive", "A move on this drive", "A delete on this drive", "An upload to this drive".
pub fn job_on_drive(action: &str, from: &str, to: &str, key: &str) -> String {
    let kind = match Action::parse(action) {
        Some(Action::Copy) => "A copy",
        Some(Action::Move) => "A move",
        Some(Action::Delete) => return "A delete on this drive".into(),
        Some(Action::Upload) => return "An upload to this drive".into(),
        Some(Action::Rename | Action::RenameMany) => return "A rename on this drive".into(),
        _ => return "A change on this drive".into(),
    };
    let way = match (from == key, to == key) {
        (true, true) => "on",
        (false, true) => "to",
        _ => "from",
    };
    format!("{kind} {way} this drive")
}

/// The words of a busy file job on the drive `key` (`drives::busy_on`), or None. A job that
/// waits for this drive to come back counts only with `away_too`.
pub fn busy_on_drive_words(conn: &Connection, key: &str, away_too: bool) -> Result<Option<String>> {
    let rows: Vec<(String, String, String, String, String)> = conn
        .prepare_cached(&format!(
            "SELECT action,state,coalesce(result,''),drive_from,drive_to FROM file_jobs
              WHERE {} AND ?1<>'' AND (drive_from=?1 OR drive_to=?1) ORDER BY id",
            busy_or_away()
        ))?
        .query_map([key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    for (action, state, result, from, to) in rows {
        let away = state == State::Planned.word()
            && serde_json::from_str::<Value>(&result)
                .ok()
                .is_some_and(|r| r.get("away").is_some_and(|a| !a.is_null()));
        if away && !away_too {
            continue;
        }
        let what = job_on_drive(&action, &from, &to, key);
        return Ok(Some(if away {
            format!("{what} is waiting. Let it finish or press Stop on the Jobs page first.")
        } else {
            let now = match state.as_str() {
                "waiting" => "is waiting its turn",
                "receiving" => "is receiving files",
                "stopping" => "is stopping",
                _ => "is running",
            };
            format!("{what} {now}. Stop it on the Jobs page first; nothing was changed.")
        }));
    }
    Ok(None)
}

/// The file jobs on the drive `key` for the Drives page (UI review round 1 MUST 6): those that
/// read or write it now ("A copy to this drive is running"), and those that wait for it to come
/// back or for changes to be allowed again.
pub fn file_jobs_on_drive(conn: &Connection, key: &str) -> Result<(Vec<String>, Vec<String>)> {
    // The list of drives is worth more than what runs on them: a read error is logged, and the
    // page stays up (T8 R2-5).
    jobs_read(conn, key).or_else(|e| {
        tracing::warn!(problem = %format!("{e:#}"), "the jobs on a drive could not be read");
        Ok(Default::default())
    })
}

fn jobs_read(conn: &Connection, key: &str) -> Result<(Vec<String>, Vec<String>)> {
    let rows: Vec<(String, String, String, String, String)> = conn
        .prepare_cached(&format!(
            "SELECT action,state,coalesce(result,''),drive_from,drive_to FROM file_jobs
              WHERE {} AND ?1<>'' AND (drive_from=?1 OR drive_to=?1) ORDER BY id",
            busy_or_away()
        ))?
        .query_map([key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    let (mut busy, mut waits) = (Vec::new(), Vec::new());
    for (action, state, result, from, to) in rows {
        let what = job_on_drive(&action, &from, &to, key);
        let away = state == State::Planned.word()
            && serde_json::from_str::<Value>(&result)
                .ok()
                .is_some_and(|r| r.get("away").is_some_and(|a| !a.is_null()));
        if away {
            waits.push(format!(
                "{what} is waiting: allow changes to let it go on, or press Stop on the Jobs page"
            ));
            continue;
        }
        let now = match state.as_str() {
            "waiting" => "is waiting its turn",
            "receiving" => "is receiving files",
            "stopping" => "is stopping",
            _ => "is running",
        };
        busy.push(format!("{what} {now}"));
    }
    Ok((busy, waits))
}

/// What job waits for one of these drives to come back, naming its kind and direction ("A
/// copy to this drive", ...), for the question of Eject and the words of Read-only (planning
/// BT.1 1; part 2 rulings 1 and 3); None when none waits.
pub fn waiting_for(conn: &Connection, keys: &[String]) -> Result<Option<String>> {
    for key in keys {
        let row: Option<(String, String, String)> = conn
            .query_row(
                &format!(
                    "SELECT action,drive_from,drive_to FROM file_jobs WHERE {AWAY_ROW} AND ?1<>''
                       AND (drive_from=?1 OR drive_to=?1) ORDER BY id LIMIT 1"
                ),
                [key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((a, from, to)) = row {
            return Ok(Some(job_on_drive(&a, &from, &to, key)));
        }
    }
    Ok(None)
}

/// Whether a busy file job reads or writes the drive with this key (for `drives::busy_on`).
pub fn busy_on_drive(conn: &Connection, key: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT EXISTS(SELECT 1 FROM file_jobs WHERE {}
               AND ?1<>'' AND (drive_from=?1 OR drive_to=?1))",
            busy_or_away()
        ))?
        .query_row([key], |r| r.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_go_both_ways() {
        for a in Action::ALL {
            assert_eq!(Action::parse(a.word()), Some(a));
            // The JSON word is the same as the column's.
            assert_eq!(serde_json::to_value(a).unwrap(), a.word());
        }
        for s in State::ALL {
            assert_eq!(State::parse(s.word()), Some(s));
            assert_eq!(BUSY.contains(&format!("'{}'", s.word())), s.busy());
            assert!(!(s.busy() && s.ended()));
        }
        for s in Step::ALL {
            assert_eq!(Step::parse(s.word()), Some(s));
        }
        assert_eq!(Action::parse("copied"), None);
    }

    /// T8 R2-5: the Drives page stays up when the jobs cannot be read.
    #[test]
    fn jobs_on_a_drive_that_cannot_be_read_are_none() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let (busy, waits) = file_jobs_on_drive(&conn, "7E57D71E").unwrap();
        assert!(busy.is_empty() && waits.is_empty());
    }
}
