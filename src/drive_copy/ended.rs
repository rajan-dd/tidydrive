//! The end of a Copy to Archive: its History line first, then its state (rulings CV 3, CX 9).
//! The line is on the disk before the state says the copy is over, and holds that state. So a
//! cut between the two is mended at the next start from the line itself: a copy is never over
//! without its line, and never gets a second one.

use super::run::{end_own_scan, mark_partial};
use super::*;
use crate::safe::failpoint;
use std::collections::HashMap;

/// End lines that could not be written (a full disk), for the next start.
const OWED: &str = "history_owed";

pub(super) struct End<'a> {
    pub(super) id: i64,
    pub(super) who: &'a str,
    /// done, stopped or failed.
    pub(super) state: &'a str,
    /// The History line.
    pub(super) line: &'a str,
    /// What the copy's own page says.
    pub(super) message: &'a str,
    pub(super) detail: Value,
}

/// Ends a copy. A line that cannot be written does not keep the copy going for ever: it is
/// kept with the state and written at the next start.
pub(super) fn end(conn: &Connection, engine: &Engine, e: End) -> Result<()> {
    let mut detail = e.detail;
    detail["ended"] = json!(e.state);
    if e.message != e.line {
        detail["message"] = json!(e.message);
    }
    let written = if failpoint::fails("copy_end_line") {
        Err(anyhow!("the History line was not written"))
    } else {
        engine.log(Some(conn), e.who, "drive", "", e.line, detail.clone())
    };
    failpoint::hit("copy_end_between");
    let tx = conn.unchecked_transaction()?;
    if let Err(why) = written {
        tracing::error!(copy = e.id, "the History line of a copy's end: {why:#}");
        let mut owed = owed(&tx)?;
        owed.push(json!({"who": e.who, "text": e.line, "detail": detail}));
        db::set_setting(&tx, OWED, &Value::Array(owed).to_string())?;
    }
    over(&tx, e.id, e.state, e.message)?;
    tx.commit()?;
    failpoint::hit("copy_end_done");
    Ok(())
}

/// The state of a copy that is over, and of its own list of the drive.
fn over(tx: &Connection, id: i64, state: &str, message: &str) -> Result<()> {
    tx.execute(
        "UPDATE drive_copies SET state=?2, finished=?3, message=?4 WHERE id=?1",
        params![id, state, db::now(), message],
    )?;
    end_own_scan(tx, id, if state == "done" { "done" } else { "stopped" })?;
    mark_partial(tx, id)
}

fn owed(conn: &Connection) -> Result<Vec<Value>> {
    Ok(db::setting(conn, OWED)?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

/// At a start, before anything goes on: the end lines still owed are written; a copy whose end
/// line is there but whose state is not gets that state; a copy that was stopping, and a share
/// copy (never resumed, file 12 P 9), ends now.
pub fn at_start(conn: &Connection, engine: &Engine) -> Result<()> {
    let lines = owed(conn)?;
    if !lines.is_empty() {
        let mut left = Vec::new();
        for l in lines {
            let (who, text) = (l["who"].as_str(), l["text"].as_str());
            if let Err(e) = engine.log(
                Some(conn),
                who.unwrap_or(""),
                "drive",
                "",
                text.unwrap_or(""),
                l["detail"].clone(),
            ) {
                tracing::error!("a History line still owed: {e:#}");
                left.push(l);
            }
        }
        db::set_setting(conn, OWED, &Value::Array(left).to_string())?;
    }
    struct Open {
        id: i64,
        who: String,
        label: String,
        drive: String,
        state: String,
        created: i64,
        began: bool,
        names_of: Option<i64>,
    }
    let open: Vec<Open> = conn
        .prepare(
            "SELECT id,who,label,drive,state,created,started IS NOT NULL,names_of FROM drive_copies
              WHERE state IN ('waiting','running','stopping') ORDER BY id",
        )?
        .query_map([], |r| {
            Ok(Open {
                id: r.get(0)?,
                who: r.get(1)?,
                label: r.get(2)?,
                drive: r.get(3)?,
                state: r.get(4)?,
                created: r.get(5)?,
                began: r.get(6)?,
                names_of: r.get(7)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    if open.is_empty() {
        return Ok(());
    }
    // The last end line of each copy. An index made anew counts its copies from 1 again, so a
    // line from before the copy was made is another copy's.
    let mut ends: HashMap<i64, crate::safe::history::Line> = HashMap::new();
    for l in engine.history.read_all()?.0 {
        if l.kind == "drive"
            && l.detail["ended"].is_string()
            && let Some(id) = l.detail["names"].as_i64().or(l.detail["copy"].as_i64())
        {
            ends.insert(id, l);
        }
    }
    for c in open {
        if let Some(l) = ends.get(&c.id).filter(|l| l.at >= c.created) {
            let message = l.detail["message"].as_str().unwrap_or(&l.text);
            let state = l.detail["ended"].as_str().unwrap_or("stopped");
            let tx = conn.unchecked_transaction()?;
            over(&tx, c.id, state, message)?;
            tx.commit()?;
            continue;
        }
        let share = c.drive.strip_prefix("share:");
        let (line, message) = match (c.state.as_str(), c.names_of) {
            // Stopped before it began: it has no first line, so no last one.
            ("stopping", _) if !c.began => continue,
            ("stopping", None) => (
                "Copy to Archive stopped. The files copied so far stay in the Archive.".to_string(),
                "Stopped. The files copied so far stay in the Archive.",
            ),
            ("stopping", Some(_)) => (
                format!(
                    "Second names for the copy from {} stopped. The ones made so far stay.",
                    c.label
                ),
                "Stopped. The files copied so far stay in the Archive.",
            ),
            _ if share.is_some() => (
                "Copy to Archive stopped: TidyDrive restarted. The files copied and checked so far stay in the Archive.".to_string(),
                "TidyDrive restarted. The files copied and checked so far stay in the Archive.",
            ),
            _ => continue,
        };
        let mut detail = match c.names_of {
            Some(old) => json!({"copy": old, "names": c.id}),
            None => json!({"copy": c.id}),
        };
        if let Some(key) = share {
            detail["share"] = json!(key);
        }
        end(
            conn,
            engine,
            End {
                id: c.id,
                who: &c.who,
                state: "stopped",
                line: &line,
                message,
                detail,
            },
        )?;
    }
    Ok(())
}
