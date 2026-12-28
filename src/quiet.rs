//! The nightly pause as the owner set it on the page: a window in which no scan reads. The
//! config file (`[pause]`) gives the window until they do; from then on the page's word counts.

use crate::config::{Config, clock_time};
use crate::db;
use crate::gate::Gate;
use anyhow::Result;
use chrono::NaiveTime;
use rusqlite::Connection;

/// "off", or the window as "HH:MM-HH:MM". A version before this one does not read it, and goes
/// by the config file.
const PAUSE: &str = "night_pause";
/// The window that is kept while the pause is off.
const KEPT: &str = "night_pause_kept";

/// From when to when no scan reads.
pub type Window = (NaiveTime, NaiveTime);

fn parse(text: &str) -> Option<Window> {
    let (from, to) = text.split_once('-')?;
    Some((clock_time(from).ok()?, clock_time(to).ok()?)).filter(|(from, to)| from != to)
}

fn text((from, to): Window) -> String {
    format!("{}-{}", from.format("%H:%M"), to.format("%H:%M"))
}

/// No pause, as the gate takes it: the same time twice.
pub const NONE: Window = (NaiveTime::MIN, NaiveTime::MIN);

/// The config file's window; None when it has none (the same time twice).
pub fn of_config(config: &Config) -> Result<Option<Window>> {
    let window = (
        clock_time(&config.pause.start)?,
        clock_time(&config.pause.end)?,
    );
    Ok(Some(window).filter(|(from, to)| from != to))
}

/// The nightly pause that holds; None when it is off.
pub fn window(conn: &Connection, config: &Config) -> Result<Option<Window>> {
    match db::setting(conn, PAUSE)?.as_deref() {
        Some("off") => Ok(None),
        // One that cannot be read is no word of the owner.
        Some(kept) if parse(kept).is_some() => Ok(parse(kept)),
        _ => of_config(config),
    }
}

/// The window the page shows: the one that holds, or the one that held before it was off.
pub fn kept(conn: &Connection, config: &Config) -> Result<Window> {
    if let Some(now) = window(conn, config)? {
        return Ok(now);
    }
    let kept = db::setting(conn, KEPT)?.and_then(|t| parse(&t));
    if let Some(kept) = kept {
        return Ok(kept);
    }
    let usual = crate::config::PauseWindow::default();
    Ok((clock_time(&usual.start)?, clock_time(&usual.end)?))
}

/// Keeps the owner's word: a window, or None for no pause.
pub fn set(conn: &Connection, config: &Config, to: Option<Window>) -> Result<()> {
    let shown = to.map_or_else(|| kept(conn, config), Ok)?;
    db::set_setting(conn, KEPT, &text(shown))?;
    db::set_setting(conn, PAUSE, &to.map_or("off".into(), text))
}

/// Gives the gate the pause that holds.
pub fn follow(conn: &Connection, config: &Config, gate: &Gate) -> Result<()> {
    gate.set_pause(window(conn, config)?.unwrap_or(NONE));
    Ok(())
}
