//! The History lines that the shares' own threads leave (`shares::io::take_events`): a share that
//! stopped answering and was closed. The worker's look and the pages both write them, from the one
//! list here, so a line that is refused is kept whoever took it. It is tried again at the pace of
//! the worker's looks, and says when the thing happened.

use crate::db;
use crate::safe::{Engine, failpoint};
use crate::shares::io;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::json;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a line that was refused waits.
const AGAIN: Duration = Duration::from_secs(10);
const KIND: &str = "share";

struct Line {
    at: i64,
    text: String,
    /// It was refused once: it can be in the file all the same (written, and not synced).
    tried: bool,
}

struct Waiting {
    lines: Vec<Line>,
    /// After a refusal, when they are tried again.
    again: Option<Instant>,
    /// The refusal was said in the log; it is said once until they are written.
    said: bool,
}

/// Locked while they are written, so none is written twice.
static WAITING: Mutex<Waiting> = Mutex::new(Waiting {
    lines: Vec::new(),
    again: None,
    said: false,
});

/// Writes the lines that wait, if there are any and their time has come. `open` gives the index.
pub fn write<C: std::borrow::Borrow<Connection>>(
    engine: &Engine,
    owner: &str,
    open: impl FnOnce() -> Result<C>,
) {
    let mut w = WAITING.lock().unwrap_or_else(|p| p.into_inner());
    let new = io::take_events().into_iter().map(|(when, text)| Line {
        at: engine.now() - when.elapsed().as_secs() as i64,
        text,
        tried: false,
    });
    w.lines.extend(new);
    if w.lines.is_empty() || w.again.is_some_and(|at| at > Instant::now()) {
        return;
    }
    match put(&mut w.lines, engine, owner, open) {
        Ok(()) => (w.again, w.said) = (None, false),
        Err(e) => {
            w.again = Some(Instant::now() + AGAIN);
            if !std::mem::replace(&mut w.said, true) {
                tracing::warn!(problem = %format!("{e:#}"), "a share line of History was not written; it is tried again");
            }
        }
    }
}

fn put<C: std::borrow::Borrow<Connection>>(
    lines: &mut Vec<Line>,
    engine: &Engine,
    owner: &str,
    open: impl FnOnce() -> Result<C>,
) -> Result<()> {
    if failpoint::fails("share_lines_open") {
        anyhow::bail!("the index cannot be opened: a test made it fail");
    }
    let conn = open()?;
    let conn = conn.borrow();
    // The count of stuck share reads, for doctor.
    let _ = db::set_setting(conn, "shares_stuck", &io::stuck().to_string());
    if lines.iter().any(|l| l.tried) {
        let (there, _) = engine.history.read_all()?;
        let had = lines.len();
        lines.retain(|l| {
            !l.tried
                || !there
                    .iter()
                    .any(|h| h.kind == KIND && h.at == l.at && h.text == l.text)
        });
        if lines.len() < had {
            // The index copy of History has them too then.
            engine.history.check_and_restore(Some(conn))?;
        }
    }
    while let Some(l) = lines.first_mut() {
        l.tried = true;
        engine.log_at(l.at, Some(conn), owner, KIND, "", &l.text, json!({}))?;
        // A test build can play a line that is written and could not be synced.
        if failpoint::fails("share_lines_sync") {
            anyhow::bail!("the History file cannot be saved: a test made it fail");
        }
        lines.remove(0);
    }
    Ok(())
}
