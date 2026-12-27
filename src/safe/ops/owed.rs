//! History lines of instant actions that could not be written (a full disk, say). What was done
//! on the disk is done, so its row ends as it ended and its line is kept as owed, in one step
//! with the row; the line is written at the next start, before the next line of an action, or
//! when the worker has nothing else to do. (As `job_history_owed` for Copy and Merge.) A row is
//! never left `running` for it: that would block other actions on these paths.

use super::instant::ACTION_ID;
use crate::db;
use crate::safe::Engine;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The setting that keeps them, oldest first.
const OWED: &str = "files_history_owed";

/// Said after the words of an action whose line is owed.
pub(super) const NOT_YET_IN_HISTORY: &str = "History could not be written just now: its line, and Undo with it, come as soon as that works again.";

/// Whether some may be owed (true at start: not looked at yet).
static ANY: AtomicBool = AtomicBool::new(true);
/// One at a time writes them, so none is written twice.
static PAYING: Mutex<()> = Mutex::new(());

/// Whether a History line may be owed (the worker asks before it opens the index).
pub fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

fn owed(conn: &Connection) -> Result<Vec<Value>> {
    Ok(db::setting(conn, OWED)?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

/// Keeps a line as owed, in the transaction that ends its row.
pub(super) fn keep(tx: &Connection, line: Value) -> Result<()> {
    let mut all = owed(tx)?;
    all.push(line);
    db::set_setting(tx, OWED, &Value::Array(all).to_string())?;
    ANY.store(true, Ordering::Relaxed);
    Ok(())
}

impl Engine {
    /// Writes the lines owed, oldest first, and gives each row its number. The first one that is
    /// refused again keeps its place, and all after it. True when none is left.
    pub fn pay_owed_actions(&self, conn: &Connection) -> Result<bool> {
        if !any() {
            return Ok(true);
        }
        let _one = PAYING.lock().unwrap_or_else(|e| e.into_inner());
        let lines = owed(conn)?;
        // The History is read once for all of them: only this program's look writes them.
        let there = if lines.is_empty() {
            Vec::new()
        } else {
            let read = self.history.read_all();
            read.map(|(all, _)| all).unwrap_or_default()
        };
        for (n, l) in lines.iter().enumerate() {
            let text = |k: &str| l[k].as_str().unwrap_or("");
            let id = l["detail"][ACTION_ID].as_i64();
            let at = l["at"].as_i64().unwrap_or_else(|| self.now());
            let seq = match self.written_after_all(conn, &there, id, at)? {
                Some(seq) => seq,
                None => {
                    let detail = l["detail"].clone();
                    let (who, kind) = (text("who"), text("kind"));
                    match self.action_line(conn, at, who, kind, text("text"), detail) {
                        Ok(line) => line.seq,
                        Err(e) => {
                            tracing::warn!(left = lines.len() - n, problem = %format!("{e:#}"), "a History line still owed");
                            return Ok(false);
                        }
                    }
                }
            };
            crate::safe::failpoint::hit("files_owed_paid");
            let tx = db::begin_write(conn)?;
            // Read again: another action can have added one meanwhile.
            let mut left = owed(&tx)?;
            left.retain(|o| o["detail"][ACTION_ID].as_i64() != id);
            db::set_setting(&tx, OWED, &Value::Array(left).to_string())?;
            tx.execute(
                "UPDATE file_jobs SET seq=?2 WHERE id=?1 AND seq IS NULL",
                params![id, seq],
            )?;
            tx.commit()?;
        }
        // Asked with the write lock, so a line kept in this moment is not passed over.
        let tx = db::begin_write(conn)?;
        let none = owed(&tx)?.is_empty();
        ANY.store(!none, Ordering::Relaxed);
        drop(tx);
        if !lines.is_empty() {
            self.changed_now();
        }
        Ok(none)
    }

    /// The History line of an instant action that ended at `at`: one that comes late says when
    /// the thing was done.
    pub(super) fn action_line(
        &self,
        conn: &Connection,
        at: i64,
        who: &str,
        kind: &str,
        text: &str,
        detail: Value,
    ) -> Result<crate::safe::history::Line> {
        if crate::safe::failpoint::fails("files_history") {
            anyhow::bail!("cannot write to the History file: a test made it fail");
        }
        self.history
            .add(Some(conn), at, who, kind, "", text, detail)
    }

    /// The number of the line of action `id`, when it is in the History file though its writer
    /// had an error (it was written and could not be synced), or a stop came before the row said so.
    fn written_after_all(
        &self,
        conn: &Connection,
        lines: &[crate::safe::history::Line],
        id: Option<i64>,
        since: i64,
    ) -> Result<Option<i64>> {
        let there = lines
            .iter()
            .find(|l| l.at >= since && id.is_some() && l.detail[ACTION_ID].as_i64() == id);
        let Some(line) = there else { return Ok(None) };
        self.history.check_and_restore(Some(conn))?;
        Ok(Some(line.seq))
    }
}

/// A line to keep: `at` is when the action began or ended, so an older action's line of the same
/// number (before the index was made anew) is never taken for it.
pub(super) fn line(at: i64, who: &str, kind: &str, text: &str, detail: &Value) -> Value {
    json!({"at": at, "who": who, "kind": kind, "text": text, "detail": detail})
}
