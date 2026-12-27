//! The end of a file job, read back from its History line. A job's one line is written before
//! its row says that it is over, and the line says how it ended (`detail.ended`). So a stop of
//! the program between the two is mended at the next start from the line itself: the job does
//! not go on after its line, which would leave things done that no line names, and it never
//! gets a second one. (As `drive_copy::ended` for Copy to Archive.)

use super::kinds::{COPIED_TO, MOVED_TO, UNDONE, UPLOADED};
use super::move_across::MOVED_ACROSS;
use super::{FileJob, State};
use crate::safe::Engine;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Writes into the detail of a job's last line how the job ended.
pub(super) fn say(detail: &mut Value, state: State) {
    detail["ended"] = json!(state.word());
}

/// How a job ended, as its History line says it.
pub(super) struct Ended {
    pub(super) seq: i64,
    pub(super) state: State,
    /// What the line says.
    pub(super) text: String,
    /// What the row says before the words of the line (a delete on a drive).
    pub(super) message: String,
}

impl Engine {
    /// The last line of this job, when it was written already. The numbers of file jobs are
    /// never given twice (`ids_stay_new`), so a line that names the job is its own; one from
    /// before the job was made is another job's all the same (an index made anew). The line of
    /// a delete on a drive that did not stop part-way is not its end: its step reads it itself.
    pub(super) fn ended_in_history(
        &self,
        conn: &Connection,
        job: &FileJob,
    ) -> Result<Option<Ended>> {
        let row: Option<(i64, String, String)> = conn
            .query_row(
                "SELECT seq,text,detail FROM history
                  WHERE (kind IN (?2,?3,?4,?5,?6)
                         OR (kind='moved' AND json_extract(detail,'$.partly')=1))
                    AND json_extract(detail,'$.job')=?1 AND at>=?7 ORDER BY seq LIMIT 1",
                params![
                    job.id,
                    COPIED_TO,
                    UPLOADED,
                    MOVED_TO,
                    MOVED_ACROSS,
                    UNDONE,
                    job.created
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(row.map(|(seq, text, detail)| {
            let detail: Value = serde_json::from_str(&detail).unwrap_or(Value::Null);
            // An older program did not write down how it ended.
            let state = match detail["ended"].as_str().and_then(State::parse) {
                Some(state) => state,
                None if detail["partly"] == json!(true) => State::Stopped,
                None => State::Done,
            };
            Ended {
                seq,
                state,
                text,
                message: detail["message"].as_str().unwrap_or("").to_string(),
            }
        }))
    }
}
