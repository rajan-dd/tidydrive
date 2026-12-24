//! What the index still owes after TidyDrive's own actions (backlog 18): the folders they
//! changed (`changed_dirs`), which one pass lists again (`pass`), and the reasons for a whole
//! scan (`whole_owed`), which run soon or at the next nightly time.
//!
//! An action writes its folders down before its disk step, and that commit is on the disk before
//! the step begins, so a power cut can lose the index edit but never the note of it. While
//! anything is outstanding the setting `reindex::WANTED` is set too: a version before these
//! lists sees only that, and scans the whole.

use crate::config::Config;
use crate::db;
use crate::safe::reindex::{WANTED, in_one};
use anyhow::Result;
use chrono::{DateTime, Duration, Local, NaiveTime, TimeZone};
use rusqlite::{Connection, OptionalExtension, params};

// The reasons, as they are kept and logged.
pub const NEW_DISK: &str = "the file system has another device number";
pub const RESTORED: &str = "the index was made again or is an older copy";
pub const UNCLEAN: &str = "TidyDrive stopped in the middle of a job";
pub const SETTINGS: &str = "the settings changed what is listed";
pub const OLDER: &str = "an older version ran, or this is the first start with the list";
pub const DURING_SCAN: &str = "an action during a scan";
pub const NOT_FOLLOWED: &str = "the index did not follow an action";
pub const HIDDEN_NOT_FOLLOWED: &str = "the index did not follow an action at a hidden folder";
pub const NOT_AS_THOUGHT: &str = "a file was not what the index said";
pub const NOT_LISTED: &str = "a changed folder could not be listed whole";
pub const MANY: &str = "many folders changed";

/// Findings are to be worked out again: rows changed and no pass has ended since.
const FINDINGS: &str = "findings_owed";
const PASS_ENDED: &str = "pass_ended";
/// The nightly whole scan: "off", or its time as "HH:MM"; not set: `NIGHT`.
const NIGHTLY: &str = "nightly_scan";
const NIGHT: (u32, u32) = (3, 0);
/// The time that is kept while the nightly scan is off, and the moment the setting was changed.
const NIGHTLY_KEPT: &str = "nightly_kept";
const NIGHTLY_SET: &str = "nightly_set";
/// Set while the program runs; found at a start, the last stop was not a clean one.
const RUNNING: &str = "program_running";
const LISTED_BY: &str = "listed_by";
pub const LISTED_AT: &str = "pass_listed_at";
/// The last line of the History that a start of this program has looked at.
const HISTORY_SEEN: &str = "history_seen";
/// Raise it when a scan lists other things than before.
const LIST_VERSION: u32 = 1;
/// A failed whole scan is tried again after this long, not at once.
const AGAIN_AFTER: i64 = 3600;

/// The root of the last finished scan; there is one root in the settings file.
fn root(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT root_id FROM runs WHERE state='done' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

fn set_wanted(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,(SELECT coalesce(max(id),0) FROM runs))
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [WANTED],
    )?;
    Ok(())
}

/// The old wish goes once nothing is outstanding.
fn clear_wanted(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM settings WHERE key=?1 AND NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0)
           AND NOT EXISTS(SELECT 1 FROM whole_owed)
           AND NOT EXISTS(SELECT 1 FROM settings WHERE key=?2)",
        [WANTED, FINDINGS],
    )?;
    Ok(())
}

/// Runs `edit` with a commit that is on the disk when it returns (outside of a transaction).
pub(crate) fn on_disk<T>(conn: &Connection, edit: impl FnOnce() -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return edit();
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    let out = in_one(conn, edit);
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    crate::safe::failpoint::on_disk_now(conn);
    out
}

/// Before the disk step of an action: these folders will have changed (`true`: with everything
/// below). An action while a scan runs can be missed by that scan, so it also owes a whole one.
pub fn changed(conn: &Connection, folders: &[(&[u8], bool)]) -> Result<()> {
    on_disk(conn, || {
        let root = root(conn)?;
        for (path, deep) in folders {
            let dir = match root {
                Some(root) => db::dir_at(conn, root, path)?,
                None => None,
            };
            conn.prepare_cached(
                "DELETE FROM changed_dirs WHERE path=?1 AND deep<=?2 AND not_before=0 AND dir IS ?3",
            )?
            .execute(params![path, deep, dir])?;
            conn.prepare_cached(
                "INSERT INTO changed_dirs(run,dir,path,deep,at)
                 VALUES((SELECT coalesce(max(id),0) FROM runs),?1,?2,?3,?4)",
            )?
            .execute(params![dir, path, deep, db::now()])?;
        }
        if super::unfinished(conn)?.is_some() {
            owe_row(conn, DURING_SCAN, false)?;
        }
        set_wanted(conn)
    })
}

/// The index did not follow an action at `path`: its place is listed again, with everything
/// below, and a whole scan is owed at night. Until then the files there read "not checked yet".
/// When `path` is a hidden folder, lies in one or holds one, the whole scan is owed soon (ruling
/// CT); so it is when the list of hidden folders cannot be read.
pub fn not_followed(conn: &Connection, path: &[u8]) -> Result<()> {
    changed(conn, &[(path, true)])?;
    if let Some(root) = root(conn)?
        && let Some(dir) = db::dir_at(conn, root, path)?
        && !path.is_empty()
    {
        conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             UPDATE files SET status='added' WHERE status='ok' AND dir_id IN (SELECT id FROM b)",
            [dir],
        )?;
    }
    if db::hidden_keys(conn).map_or(true, |keys| db::touches_prefix(path, &keys)) {
        return owe(conn, HIDDEN_NOT_FOLLOWED, true);
    }
    owe(conn, NOT_FOLLOWED, false)
}

fn owe_row(conn: &Connection, why: &str, soon: bool) -> Result<()> {
    conn.execute(
        "INSERT INTO whole_owed(why,soon,run,at) VALUES(?1,?2,(SELECT coalesce(max(id),0) FROM runs),?3)
         ON CONFLICT(why) DO UPDATE SET soon=max(soon,?2), run=excluded.run",
        params![why, soon, db::now()],
    )?;
    set_wanted(conn)
}

/// A whole scan is owed: soon, or at the next nightly time.
pub fn owe(conn: &Connection, why: &str, soon: bool) -> Result<()> {
    tracing::info!(why, soon, "a whole scan is owed");
    in_one(conn, || owe_row(conn, why, soon))
}

/// A whole scan that began as run `run_id` has ended: it met all that was asked before it.
pub fn whole_done(conn: &Connection, run_id: i64) -> Result<()> {
    conn.execute("DELETE FROM changed_dirs WHERE run<?1", [run_id])?;
    conn.execute("DELETE FROM whole_owed WHERE run<?1", [run_id])?;
    conn.execute("DELETE FROM settings WHERE key=?1", [FINDINGS])?;
    clear_wanted(conn)
}

/// The number of the newest folder an action wrote down.
pub fn newest(conn: &Connection) -> Result<i64> {
    // `sqlite_sequence` would count the folders that only wait to be looked at later too.
    Ok(conn.query_row(
        "SELECT coalesce(max(seq),0) FROM changed_dirs WHERE not_before=0",
        [],
        |r| r.get(0),
    )?)
}

pub struct Entry {
    pub dir: Option<i64>,
    pub path: Vec<u8>,
    pub deep: bool,
}

/// Whether a pass has nothing to do but to look again at files that were too new to be read.
pub fn only_later(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0)
            AND NOT EXISTS(SELECT 1 FROM settings WHERE key=?1)",
        [FINDINGS],
        |r| r.get(0),
    )?)
}

/// What a pass takes: the folders written down up to `upto` that are due.
pub fn due(conn: &Connection, upto: i64, now: i64) -> Result<Vec<Entry>> {
    Ok(conn
        .prepare(
            "SELECT dir,path,deep FROM changed_dirs
              WHERE (not_before=0 AND seq<=?1) OR (not_before>0 AND not_before<=?2) ORDER BY seq",
        )?
        .query_map(params![upto, now], |r| {
            Ok(Entry {
                dir: r.get(0)?,
                path: r.get(1)?,
                deep: r.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

/// The pass has marked these folders in the index as not listed; from here that mark and the
/// findings owed say what is left to do. In the transaction that sets the marks.
pub fn taken(conn: &Connection, upto: i64, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM changed_dirs
          WHERE (not_before=0 AND seq<=?1) OR (not_before>0 AND not_before<=?2)",
        params![upto, now],
    )?;
    db::set_setting(conn, FINDINGS, "1")?;
    set_wanted(conn)
}

/// The folders a pass had taken and not listed when it had to end go back on the list, for a
/// scan that carries the rows of all folders but its own over as they are. The folders of the
/// scan itself (`scope_dirs`) are listed by it.
pub fn give_back(conn: &Connection, root_id: i64, done: i64) -> Result<()> {
    let left: Vec<i64> = conn
        .prepare(
            "SELECT id FROM dirs WHERE root_id=?1 AND generation>=?2 AND walked=0
               AND id NOT IN (SELECT id FROM scope_dirs) ORDER BY id",
        )?
        .query_map(params![root_id, done], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if left.is_empty() {
        return Ok(());
    }
    let mut paths = db::Paths::default();
    let mut add = conn.prepare(
        "INSERT INTO changed_dirs(run,dir,path,deep,at)
         VALUES((SELECT coalesce(max(id),0) FROM runs),?1,?2,0,?3)",
    )?;
    for id in left {
        let path = paths.names(conn, id)?.join(&b'/');
        add.execute(params![id, path, db::now()])?;
        conn.prepare_cached("UPDATE dirs SET walked=1, listed_whole=0 WHERE id=?1")?
            .execute([id])?;
    }
    set_wanted(conn)
}

/// A whole scan begins to read the disk. An action that is in the middle of its work wrote its
/// folders down before the scan was there, and can change a folder the scan has passed: they
/// stay on the list, and another whole scan is owed at night (S-2). The lock says whether one is
/// at work: each action holds it from before that note until the index followed.
pub fn whole_begins(conn: &Connection, config: &Config, run_id: i64) -> Result<()> {
    if !crate::safe::action_at_work(config)? {
        return Ok(());
    }
    in_one(conn, || {
        conn.execute(
            "UPDATE changed_dirs SET run=?1 WHERE run<?1 AND not_before=0",
            [run_id],
        )?;
        owe_row(conn, DURING_SCAN, false)
    })
}

/// A folder is looked at again at `when`: a file in it is still too new to be read, or was
/// being written.
pub fn look_later(conn: &Connection, dir: i64, path: &[u8], when: i64) -> Result<()> {
    conn.prepare_cached("DELETE FROM changed_dirs WHERE path=?1 AND not_before>0")?
        .execute([path])?;
    conn.prepare_cached(
        "INSERT INTO changed_dirs(run,dir,path,deep,at,not_before)
         VALUES((SELECT coalesce(max(id),0) FROM runs),?1,?2,0,?3,?4)",
    )?
    .execute(params![dir, path, db::now(), when])?;
    Ok(())
}

/// All folders written down before `at` are listed: the index is as the disk was then.
pub fn listed_at(conn: &Connection, at: i64) -> Result<()> {
    db::set_setting(conn, LISTED_AT, &at.to_string())
}

pub fn findings_done(conn: &Connection) -> Result<()> {
    db::set_setting(conn, PASS_ENDED, &db::now().to_string())?;
    conn.execute("DELETE FROM settings WHERE key=?1", [FINDINGS])?;
    clear_wanted(conn)
}

/// Whether a pass has something to do now.
pub fn pass_due(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before<=?1)
             OR EXISTS(SELECT 1 FROM settings WHERE key=?2)",
        params![db::now(), FINDINGS],
        |r| r.get(0),
    )?)
}

/// What the findings rest on now: when the last whole scan, or the pass over changed folders
/// after it, ended, and which of the two. For the pages, exports and tests that go by them.
pub fn findings_from(conn: &Connection) -> Result<Option<(i64, &'static str)>> {
    let scan: Option<i64> = conn.query_row(
        "SELECT max(finished) FROM runs WHERE state='done'",
        [],
        |r| r.get(0),
    )?;
    let pass: Option<i64> = db::setting(conn, PASS_ENDED)?.and_then(|t| t.parse().ok());
    Ok(match (scan, pass) {
        (Some(scan), Some(pass)) if pass > scan => Some((pass, "pass")),
        (Some(scan), _) => Some((scan, "scan")),
        (None, _) => None,
    })
}

// ---- The whole scan: soon, or at night ----

/// The nightly time the owner set; None when it is off.
pub fn nightly(conn: &Connection) -> Result<Option<NaiveTime>> {
    Ok(match db::setting(conn, NIGHTLY)?.as_deref() {
        Some("off") => None,
        Some(text) => Some(NaiveTime::parse_from_str(text, "%H:%M").unwrap_or_else(|_| night())),
        None => Some(night()),
    })
}

pub fn set_nightly(conn: &Connection, at: Option<NaiveTime>) -> Result<()> {
    let kept = nightly_kept(conn)?;
    let text = |t: NaiveTime| t.format("%H:%M").to_string();
    db::set_setting(conn, NIGHTLY_KEPT, &text(at.unwrap_or(kept)))?;
    db::set_setting(conn, NIGHTLY_SET, &db::now().to_string())?;
    db::set_setting(conn, NIGHTLY, &at.map_or("off".into(), text))
}

/// The time the switch shows: the one that holds, or the one that held before it was off.
pub fn nightly_kept(conn: &Connection) -> Result<NaiveTime> {
    if let Some(at) = nightly(conn)? {
        return Ok(at);
    }
    Ok(db::setting(conn, NIGHTLY_KEPT)?
        .and_then(|t| NaiveTime::parse_from_str(&t, "%H:%M").ok())
        .unwrap_or_else(night))
}

fn night() -> NaiveTime {
    NaiveTime::from_hms_opt(NIGHT.0, NIGHT.1, 0).unwrap_or_default()
}

/// The last moment at or before `now` when the clock was `at`. A time that a change to summer
/// time leaves out is an hour later that day.
fn last_time(now: DateTime<Local>, at: NaiveTime) -> DateTime<Local> {
    let on = |days: i64| {
        let day = (now - Duration::days(days)).date_naive();
        let naive = day.and_time(at);
        Local
            .from_local_datetime(&naive)
            .earliest()
            .or_else(|| {
                Local
                    .from_local_datetime(&(naive + Duration::hours(1)))
                    .earliest()
            })
            .unwrap_or(now)
    };
    let today = on(0);
    if today <= now { today } else { on(1) }
}

/// The kind of the whole scan that is to start now, if one is: "owed" or "nightly". `now` is
/// given for the tests. Never when no scan was ever made: the first one is the person's own.
pub fn whole_now(conn: &Connection, now: DateTime<Local>) -> Result<Option<&'static str>> {
    let last: Option<(String, i64, bool)> = conn
        .query_row(
            "SELECT state,coalesce(finished,started),scope IS NULL FROM runs ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((state, ended, whole)) = last else {
        return Ok(None);
    };
    if state == "running" {
        return Ok(None);
    }
    // A whole scan that failed is not tried again at once. After a failed scan of a merge's two
    // folders a whole one comes at once: no pass can work on the index until then.
    if state == "failed" && whole && now.timestamp() - ended < AGAIN_AFTER {
        return Ok(None);
    }
    let soon: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM whole_owed WHERE soon=1)",
        [],
        |r| r.get(0),
    )?;
    if soon || state == "failed" {
        return Ok(Some("owed"));
    }
    let owed: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM whole_owed)", [], |r| r.get(0))?;
    let set = nightly(conn)?;
    if set.is_none() && !owed {
        return Ok(None);
    }
    let night = last_time(now, set.unwrap_or_else(night)).timestamp();
    // A whole scan that ran at that time or ended after it is that night's scan.
    let had: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE state='done' AND scope IS NULL AND finished>=?1)",
        [night],
        |r| r.get(0),
    )?;
    if had {
        return Ok(None);
    }
    // A time set after it had passed today is for tomorrow: no scan comes in the middle of the
    // day because the owner changed the time.
    let changed: i64 = db::setting(conn, NIGHTLY_SET)?
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    if set.is_some() && night < changed {
        return Ok(None);
    }
    // With the nightly scan off, only a reason of before that time counts.
    if set.is_none() {
        let before: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM whole_owed WHERE at<?1)",
            [night],
            |r| r.get(0),
        )?;
        return Ok(before.then_some("owed"));
    }
    Ok(Some("nightly"))
}

// ---- At a start ----

fn list_stamp(config: &Config) -> String {
    format!(
        "{LIST_VERSION} {} {}",
        config.root.path.display(),
        config.scan.fresh_minutes
    )
}

/// At a start, before any job goes on: the reasons for a whole scan soon that only a start can
/// see. `jobs`: a job was cut short by the last stop.
pub fn at_start(conn: &Connection, config: &Config, jobs: bool) -> Result<()> {
    let clean = db::setting(conn, RUNNING)?.is_none();
    db::set_setting(conn, RUNNING, "1")?;
    let last: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT state,kind,root_dev FROM runs ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let stamp = list_stamp(config);
    let listed_by = db::setting(conn, LISTED_BY)?;
    let Some((_, kind, dev)) = last else {
        return db::set_setting(conn, LISTED_BY, &stamp);
    };
    let wish_alone: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1)
            AND NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0) AND NOT EXISTS(SELECT 1 FROM whole_owed)
            AND NOT EXISTS(SELECT 1 FROM settings WHERE key=?2)",
        [WANTED, FINDINGS],
        |r| r.get(0),
    )?;
    // An older program that only put back or removed things left no wish, but each of its
    // actions has a line in the History.
    let seen: i64 = db::setting(conn, HISTORY_SEEN)?
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    let (line, older) = crate::safe::history::History::new(&config.data_dir).older_after(seen)?;
    if kind.is_empty() || wish_alone || older {
        owe(conn, OLDER, true)?;
    }
    db::set_setting(conn, HISTORY_SEEN, &line.to_string())?;
    if listed_by.is_some_and(|was| was != stamp) {
        owe(conn, SETTINGS, true)?;
    }
    // After its reason: a stop between the two must not lose it.
    db::set_setting(conn, LISTED_BY, &stamp)?;
    if !clean && jobs {
        owe(conn, UNCLEAN, true)?;
    }
    let now_dev = crate::fsread::Tree::open(&config.root.path)
        .map(|tree| tree.dev)
        .ok();
    if dev != 0 && now_dev.is_some_and(|now| now != dev) {
        owe(conn, NEW_DISK, true)?;
    }
    if crate::index_seen::behind(conn, config)? {
        owe(conn, RESTORED, true)?;
    }
    Ok(())
}

/// At a clean stop.
pub fn at_stop(conn: &Connection, config: &Config) -> Result<()> {
    crate::index_seen::keep(conn, config)?;
    conn.execute("DELETE FROM settings WHERE key=?1", [RUNNING])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_time_is_today_or_yesterday() {
        let at = NaiveTime::from_hms_opt(3, 0, 0).unwrap();
        let day = |d, h, m| Local.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
        assert_eq!(last_time(day(23, 3, 0), at), day(23, 3, 0));
        assert_eq!(last_time(day(23, 2, 59), at), day(22, 3, 0));
        assert_eq!(last_time(day(23, 18, 0), at), day(23, 3, 0));
    }
}
