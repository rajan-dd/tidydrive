//! The end of a Copy to Archive: its History line first, then its state (rulings CV 3, CX 9).
//! The line is on the disk before the state says the copy is over, and holds that state. So a
//! cut between the two is mended at the next start from the line itself: a copy is never over
//! without its line, and never gets a second one.

use super::run::{end_own_scan, mark_partial};
use super::*;
use crate::safe::failpoint;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// End lines that could not be written (a full disk): for the worker's next look, or the next
/// start.
const OWED: &str = "history_owed";
/// Whether some may be owed (true at start: not looked at yet).
static ANY: AtomicBool = AtomicBool::new(true);
/// One at a time writes them, so none is written twice.
static PAYING: Mutex<()> = Mutex::new(());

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

/// Files of a share whose content was read whole and has long parts of zeros that take no room
/// there: copied, or in the Archive already, and perhaps not whole. Kept with the copy as they are
/// saved (`run::save`), so that a copy that is stopped or cut says them too.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Gaps {
    count: usize,
    names: Vec<String>,
}

impl Gaps {
    pub(super) fn add(&mut self, rel: &[u8]) {
        self.count += 1;
        if self.names.len() < 3 {
            self.names.push(lossy(rel));
        }
    }

    /// As the copy keeps them; None when there are none.
    pub(super) fn kept(&self) -> Result<Option<String>> {
        Ok(match self.count {
            0 => None,
            _ => Some(serde_json::to_string(self)?),
        })
    }

    /// The words of the ones kept with a copy, with a space before them; "" when there are none.
    /// Its list of files not copied has them all, if one was written: not after a power cut.
    pub(super) fn words_of(conn: &Connection, id: i64) -> Result<String> {
        let kept: Option<(Option<String>, bool)> = conn
            .query_row(
                "SELECT gaps,not_copied<>0 FROM drive_copies WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (kept, listed) = kept.unwrap_or_default();
        let gaps: Gaps = kept
            .and_then(|k| serde_json::from_str(&k).ok())
            .unwrap_or_default();
        Ok(gaps.words(listed))
    }

    fn words(&self, listed: bool) -> String {
        if self.count == 0 {
            return String::new();
        }
        let more = match self.count.saturating_sub(self.names.len()) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        format!(
            " {} long parts that are nothing but zeros: {}{more}.{} Open {} to see that nothing is missing before you remove anything from the share.",
            count(self.count as i64, "file has", "files have"),
            self.names.join(", "),
            if listed && !more.is_empty() {
                " All are in the list of files not copied."
            } else {
                ""
            },
            if self.count == 1 { "it" } else { "them" },
        )
    }
}

/// Ends a copy. A line that cannot be written does not keep the copy going for ever: it is
/// kept with the state, and written at the worker's next look or the next start.
pub(super) fn end(conn: &Connection, engine: &Engine, e: End) -> Result<()> {
    let mut detail = e.detail;
    // The words of a copy that came to its end have them already.
    let gaps = Gaps::words_of(conn, e.id)?;
    let with = |text: &str| match text.contains(&gaps) {
        true => text.to_string(),
        false => format!("{text}{gaps}"),
    };
    let (line, message) = (with(e.line), with(e.message));
    let e = End {
        line: &line,
        message: &message,
        detail: Value::Null,
        ..e
    };
    detail["ended"] = json!(e.state);
    if e.message != e.line {
        detail["message"] = json!(e.message);
    }
    let at = engine.now();
    let written = end_line(conn, engine, at, e.who, e.line, &detail);
    failpoint::hit("copy_end_between");
    let tx = db::begin_write(conn)?;
    if let Err(why) = written {
        tracing::error!(copy = e.id, "the History line of a copy's end: {why:#}");
        let mut owed = owed(&tx)?;
        owed.push(json!({"at": at, "who": e.who, "text": e.line, "detail": detail}));
        db::set_setting(&tx, OWED, &Value::Array(owed).to_string())?;
    }
    over(&tx, e.id, e.state, e.message)?;
    tx.commit()?;
    ANY.store(true, Ordering::Relaxed);
    failpoint::hit("copy_end_done");
    Ok(())
}

fn end_line(
    conn: &Connection,
    engine: &Engine,
    at: i64,
    who: &str,
    text: &str,
    detail: &Value,
) -> Result<()> {
    if failpoint::fails("copy_end_line") {
        return Err(anyhow!("the History line was not written"));
    }
    engine.log_at(at, Some(conn), who, "drive", "", text, detail.clone())?;
    // A test build can play a line that is written and could not be synced.
    if failpoint::fails("copy_end_line_sync") {
        return Err(anyhow!("the History file could not be saved"));
    }
    Ok(())
}

/// The worker's regular look: the end lines still owed.
pub fn pay_later(open: impl FnOnce() -> Result<Connection>, engine: &Engine) {
    if ANY.swap(false, Ordering::Relaxed)
        && let Err(e) = open().and_then(|conn| pay(&conn, engine))
    {
        ANY.store(true, Ordering::Relaxed);
        tracing::warn!(problem = %format!("{e:#}"), "the History lines of copies that are over still wait");
    }
}

/// Writes the end lines owed, each with the time its copy ended. One that is in the History file
/// though its writer had an error is not written again.
fn pay(conn: &Connection, engine: &Engine) -> Result<()> {
    let _one = PAYING.lock().unwrap_or_else(|e| e.into_inner());
    let lines = owed(conn)?;
    if lines.is_empty() {
        return Ok(());
    }
    let there = engine.history.read_all()?.0;
    let mut found = false;
    let mut paid = Vec::new();
    let mut refused = None;
    for l in lines {
        let text = l["text"].as_str().unwrap_or("");
        let at = l["at"].as_i64();
        let is_it = |h: &crate::safe::history::Line| {
            Some(h.at) == at && h.kind == "drive" && h.text == text && h.detail == l["detail"]
        };
        if there.iter().any(is_it) {
            found = true;
        } else {
            let who = l["who"].as_str().unwrap_or("");
            // A program from before this kept no time.
            let at = at.unwrap_or_else(|| engine.now());
            if let Err(e) = end_line(conn, engine, at, who, text, &l["detail"]) {
                refused = Some(e);
                break;
            }
        }
        paid.push(l);
    }
    if found {
        // The index copy of History has it too then.
        engine.history.check_and_restore(Some(conn))?;
    }
    if !paid.is_empty() {
        let tx = db::begin_write(conn)?;
        // Read again: another copy can have ended meanwhile.
        let mut left = owed(&tx)?;
        left.retain(|l| !paid.contains(l));
        db::set_setting(&tx, OWED, &Value::Array(left).to_string())?;
        tx.commit()?;
        engine.changed_now();
    }
    refused.map_or(Ok(()), Err)
}

/// The words of a copy that was stopped while TidyDrive was not running it: the History line, and
/// what its own page says.
fn stopped_words(label: &str, names_of: Option<i64>) -> (String, &'static str) {
    let line = match names_of {
        None => "Copy to Archive stopped. The files copied so far stay in the Archive.".to_string(),
        Some(_) => {
            format!("Second names for the copy from {label} stopped. The ones made so far stay.")
        }
    };
    let message = "Stopped. The files copied so far stay in the Archive.";
    (line, message)
}

fn detail_of(id: i64, drive: &str, names_of: Option<i64>) -> Value {
    let mut detail = match names_of {
        Some(old) => json!({"copy": old, "names": id}),
        None => json!({"copy": id}),
    };
    if let Some(key) = drive.strip_prefix("share:") {
        detail["share"] = json!(key);
    }
    detail
}

/// Where the files are, when that is not where the Plan said: for the end of a copy cut short.
fn other_folder_words(conn: &Connection, id: i64) -> Result<&'static str> {
    let made: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM drive_copy_made WHERE copy=?1)",
        [id],
        |r| r.get(0),
    )?;
    Ok(match made && super::plan::other_folder(conn, id)? {
        true => super::plan::OTHER_FOLDER,
        false => "",
    })
}

/// Copy `id` was asked to stop before the worker came to it. One that never began has no first
/// line, so no last one. One that had begun before a restart ends as it does at a start: the file
/// it was cut at is noted (`cut`), then its History line, then its state. Gives whether it had
/// begun.
pub(super) fn stop_waiting(conn: &Connection, engine: &Engine, id: i64) -> Result<bool> {
    let (began, who, label, drive, names_of, target): (
        bool,
        String,
        String,
        String,
        Option<i64>,
        Vec<u8>,
    ) = conn.query_row(
        "SELECT started IS NOT NULL,who,label,drive,names_of,target FROM drive_copies WHERE id=?1",
        [id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )?;
    if !began {
        let tx = db::begin_write(conn)?;
        over(&tx, id, "stopped", "Stopped before it began.")?;
        tx.commit()?;
        return Ok(false);
    }
    // A part-file the start could not take away, or that has its name.
    if let Ok(root) = engine.root()
        && let Err(e) = super::file::clean_parts(conn, &root, id, &target)
    {
        tracing::warn!(copy = id, "{e}");
    }
    super::cut::at_end(conn, engine, id);
    let (mut line, message) = stopped_words(&label, names_of);
    line.push_str(other_folder_words(conn, id)?);
    end(
        conn,
        engine,
        End {
            id,
            who: &who,
            state: "stopped",
            line: &line,
            message,
            detail: detail_of(id, &drive, names_of),
        },
    )?;
    Ok(true)
}

/// The state of a copy that is over, and of its own list of the drive.
fn over(tx: &Connection, id: i64, state: &str, message: &str) -> Result<()> {
    tx.execute(
        "UPDATE drive_copies SET state=?2, finished=?3, message=?4 WHERE id=?1",
        params![id, state, db::now(), message],
    )?;
    super::plan::forget_other_folder(tx, id)?;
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
    if let Err(e) = pay(conn, engine) {
        tracing::error!("a History line still owed: {e:#}");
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
            let tx = db::begin_write(conn)?;
            over(&tx, c.id, state, message)?;
            tx.commit()?;
            continue;
        }
        let share = c.drive.starts_with("share:");
        let (mut line, message) = match c.state.as_str() {
            // Stopped before it began: it has no first line, so no last one.
            "stopping" if !c.began => continue,
            "stopping" => stopped_words(&c.label, c.names_of),
            _ if share => (
                "Copy to Archive stopped: TidyDrive restarted. The files copied and checked so far stay in the Archive.".to_string(),
                "TidyDrive restarted. The files copied and checked so far stay in the Archive.",
            ),
            _ => continue,
        };
        line.push_str(other_folder_words(conn, c.id)?);
        end(
            conn,
            engine,
            End {
                id: c.id,
                who: &c.who,
                state: "stopped",
                line: &line,
                message,
                detail: detail_of(c.id, &c.drive, c.names_of),
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_say_where_the_other_names_are_when_there_is_a_list() {
        let mut gaps = Gaps::default();
        assert_eq!((gaps.words(true), gaps.kept().unwrap()), ("".into(), None));
        for name in ["a", "b", "c"] {
            gaps.add(name.as_bytes());
        }
        assert!(!gaps.words(true).contains("All are in"));
        gaps.add(b"d");
        let said = gaps.words(true);
        assert!(
            said.contains("a, b, c and 1 more. All are in the list of files not copied. Open"),
            "{said}"
        );
        assert!(!gaps.words(false).contains("All are in"));
    }
}
