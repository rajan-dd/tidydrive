//! USB drives, through the helper on the host: the list, Allow changes / Read-only / Eject, and
//! a scan of one drive against the Archive's index. Copy to Archive is in drive_copy.rs. Nothing
//! here writes to a drive, and a scan writes nothing to the Archive either.

use crate::config::Config;
use crate::db;
use crate::drive_match::{Archive, Decided, HowDecided, quick_print};
use crate::gate::{Gate, Stopped};
use crate::safe::disk::{self, Folder, Kind};
use crate::safe::verify::split;
use crate::safe::{Refusal, Who, lossy, refuse};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// Space the Archive keeps free, as for any other copy.
pub(crate) const KEEP_FREE: i64 = 1 << 30;
/// How long finished scans and copies of a drive that is gone are kept.
const KEEP_DAYS: i64 = 30;
/// Folders that Windows and Mac keep for themselves at the top of a drive.
const SYSTEM: [&[u8]; 8] = [
    b"System Volume Information",
    b"$RECYCLE.BIN",
    b"$Recycle.Bin",
    b".Trashes",
    b".Spotlight-V100",
    b".fseventsd",
    b".TemporaryItems",
    b"lost+found",
];
/// Our own files in the middle of being made; Archive scans pass them by.
pub(crate) const PART: &[u8] = crate::scan::walk::PART_FILE;

/// Whether a drive path holds a name the Archive keeps for TidyDrive itself: a part-file, the
/// Safe Bin or `.zfs`. Such a file is never copied in: Archive scans would pass it by, and a
/// part-file's name could be taken for one of our own.
pub(crate) fn reserved(rel: &[u8]) -> bool {
    rel.split(|b| *b == b'/')
        .any(|n| n.starts_with(PART) || crate::scan::walk::LEFT_OUT.contains(&n))
}

pub const TABLES: &str = "
CREATE TABLE IF NOT EXISTS drive_scans(
  id INTEGER PRIMARY KEY AUTOINCREMENT, drive TEXT NOT NULL, part TEXT NOT NULL, label TEXT NOT NULL,
  path TEXT NOT NULL, who TEXT NOT NULL, state TEXT NOT NULL, step TEXT NOT NULL DEFAULT '',
  created INTEGER NOT NULL, finished INTEGER,
  files INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0,
  done_files INTEGER NOT NULL DEFAULT 0, done_bytes INTEGER NOT NULL DEFAULT 0,
  new_files INTEGER NOT NULL DEFAULT 0, new_bytes INTEGER NOT NULL DEFAULT 0,
  have_files INTEGER NOT NULL DEFAULT 0, have_bytes INTEGER NOT NULL DEFAULT 0,
  empty_files INTEGER NOT NULL DEFAULT 0, unread INTEGER NOT NULL DEFAULT 0,
  message TEXT NOT NULL DEFAULT '', by_size INTEGER NOT NULL DEFAULT 0,
  by_quick INTEGER NOT NULL DEFAULT 0, by_full INTEGER NOT NULL DEFAULT 0,
  who_key TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS drive_scans_drive ON drive_scans(drive, id);
CREATE TABLE IF NOT EXISTS drive_files(
  scan INTEGER NOT NULL, n INTEGER NOT NULL, rel BLOB NOT NULL, size INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL, hash BLOB, archive BLOB, state TEXT NOT NULL,
  ctime_ns INTEGER, ino INTEGER,
  PRIMARY KEY(scan, n)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS drive_copies(
  id INTEGER PRIMARY KEY AUTOINCREMENT, scan INTEGER NOT NULL, drive TEXT NOT NULL, part TEXT NOT NULL,
  label TEXT NOT NULL, path TEXT NOT NULL, who TEXT NOT NULL, state TEXT NOT NULL,
  target BLOB NOT NULL, created INTEGER NOT NULL, started INTEGER, finished INTEGER,
  files INTEGER NOT NULL, bytes INTEGER NOT NULL, done_files INTEGER NOT NULL DEFAULT 0,
  done_bytes INTEGER NOT NULL DEFAULT 0, copied INTEGER NOT NULL DEFAULT 0,
  skipped INTEGER NOT NULL DEFAULT 0, failed INTEGER NOT NULL DEFAULT 0,
  message TEXT NOT NULL DEFAULT '', step TEXT NOT NULL DEFAULT '',
  copied_bytes INTEGER NOT NULL DEFAULT 0, own_scan INTEGER, by_size INTEGER NOT NULL DEFAULT 0,
  by_quick INTEGER NOT NULL DEFAULT 0, by_full INTEGER NOT NULL DEFAULT 0,
  part_name BLOB, part_dev INTEGER, part_ino INTEGER, who_key TEXT NOT NULL DEFAULT '');
";

/// The helper could not be reached: no drive support on this machine, or it is not running.
#[derive(Debug)]
pub struct Away;
impl std::fmt::Display for Away {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the drive helper is not running")
    }
}
impl std::error::Error for Away {}

/// One question to the helper and its answer: one JSON line each way.
pub fn call(socket: &Path, request: &Value, wait: Duration) -> Result<Value> {
    let mut stream = UnixStream::connect(socket).map_err(|_| Away)?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.set_read_timeout(Some(wait))?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(stream.take(4 << 20)).read_line(&mut answer)?;
    if answer.trim().is_empty() {
        return Err(anyhow!("the drive helper gave no answer"));
    }
    Ok(serde_json::from_str(answer.trim())?)
}

/// The helper's list, with what this program knows about each part added: the last scan, a
/// running copy, and whether TidyDrive is busy on it.
pub fn list(conn: &Connection, config: &Config) -> Result<Value> {
    let mut answer = match call(
        &config.drives.socket,
        &json!({"op": "list"}),
        Duration::from_secs(60),
    ) {
        Ok(a) => a,
        Err(e) if e.is::<Away>() => {
            return Ok(json!({"ok": true, "drives": [], "away": true}));
        }
        Err(e) => return Err(e),
    };
    if answer.get("ok") != Some(&Value::Bool(true)) {
        return Ok(answer);
    }
    let mut here = Vec::new();
    if let Some(drives) = answer.get_mut("drives").and_then(Value::as_array_mut) {
        for drive in drives {
            let mut busy = Vec::new();
            if let Some(parts) = drive.get_mut("parts").and_then(Value::as_array_mut) {
                for part in parts {
                    let key = part_key(part);
                    here.push(key.clone());
                    let path = part.get("path").and_then(Value::as_str).unwrap_or("");
                    let inside = !path.is_empty() && under(&config.drives.root, path);
                    if !inside && let Some(o) = part.as_object_mut() {
                        // A path the program would not read from does not count as open.
                        o.insert("path".into(), Value::Null);
                    }
                    let scan = last_scan(conn, &key)?;
                    let copy = last_copy(conn, &key)?;
                    for job in [&scan, &copy].into_iter().flatten() {
                        if matches!(
                            job["state"].as_str(),
                            Some("waiting" | "running" | "stopping")
                        ) {
                            busy.push(job["what"].clone());
                        }
                    }
                    if let Some(o) = part.as_object_mut() {
                        o.insert("key".into(), json!(key));
                        o.insert("scan".into(), scan.unwrap_or(Value::Null));
                        o.insert("copy".into(), copy.unwrap_or(Value::Null));
                    }
                }
            }
            if let Some(o) = drive.as_object_mut() {
                o.insert("busy".into(), json!(busy));
            }
        }
    }
    forget_old(conn, &here)?;
    // For the Scan notice: whether the Archive could take the whole drive.
    let free = Folder::open_path(&config.root.path)
        .ok()
        .and_then(|f| free_space(&f).ok());
    if let Some(o) = answer.as_object_mut() {
        o.insert("archiveFree".into(), json!(free));
        o.insert("keepFree".into(), json!(KEEP_FREE));
    }
    Ok(answer)
}

/// Asks the helper to change something. A refusal from it comes back as a plain answer.
pub fn ask(config: &Config, request: &Value) -> Result<Value> {
    let answer = call(&config.drives.socket, request, Duration::from_secs(180)).map_err(|e| {
        if e.is::<Away>() {
            anyhow::Error::new(Refusal::new(
                "The drive helper is not running on the server, so drives cannot be changed.",
            ))
        } else {
            e
        }
    })?;
    if answer.get("ok") == Some(&Value::Bool(true)) {
        return Ok(answer);
    }
    let mut text = answer
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("The drive helper said no.")
        .to_string();
    if let Some(users) = answer.get("users").and_then(Value::as_array)
        && !users.is_empty()
        && !text.contains(users[0].as_str().unwrap_or("\u{0}"))
    {
        let names: Vec<&str> = users.iter().filter_map(Value::as_str).collect();
        text = format!("{text} In use by: {}.", names.join(", "));
    }
    refuse(text)
}

/// The key a drive's part is known by from one plug-in to the next: its file system's UUID.
pub fn part_key(part: &Value) -> String {
    let uuid = part.get("uuid").and_then(Value::as_str).unwrap_or("");
    if uuid.is_empty() {
        part.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        uuid.to_lowercase()
    }
}

pub(crate) fn under(root: &Path, path: &str) -> bool {
    let p = Path::new(path);
    p.is_absolute()
        && p.starts_with(root)
        && p != root
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// The part of a drive the helper lists now, by its key: (drive id, part).
pub fn find_part(config: &Config, key: &str) -> Result<(String, Value)> {
    let answer = call(
        &config.drives.socket,
        &json!({"op": "list"}),
        Duration::from_secs(60),
    )
    .map_err(|e| {
        if e.is::<Away>() {
            anyhow::Error::new(Refusal::new(
                "The drive helper is not running on the server.",
            ))
        } else {
            e
        }
    })?;
    for drive in answer["drives"].as_array().into_iter().flatten() {
        for part in drive["parts"].as_array().into_iter().flatten() {
            if part_key(part) == key || part["id"].as_str() == Some(key) {
                let mut part = part.clone();
                let path = part["path"].as_str().unwrap_or("");
                if !under(&config.drives.root, path)
                    && let Some(o) = part.as_object_mut()
                {
                    o.insert("path".into(), Value::Null);
                }
                return Ok((drive["id"].as_str().unwrap_or("").to_string(), part));
            }
        }
    }
    refuse("That drive is not connected any more.")
}

/// What a person sees of a drive: its label, or what it is.
pub fn shown_name(part: &Value) -> String {
    let label = part["label"].as_str().unwrap_or("").trim();
    if label.is_empty() {
        "USB drive".into()
    } else {
        label.to_string()
    }
}

/// A folder name made from a drive's label: no slashes or control characters.
pub(crate) fn folder_name(label: &str) -> String {
    let clean: String = label
        .chars()
        .map(|c| if c == '/' || c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim().to_string();
    if clean.is_empty() {
        "USB drive".into()
    } else {
        clean.chars().take(80).collect()
    }
}

fn last_scan(conn: &Connection, key: &str) -> Result<Option<Value>> {
    Ok(conn
        .query_row(
            "SELECT id,state,step,created,finished,files,bytes,done_files,done_bytes,new_files,new_bytes,
                    have_files,have_bytes,empty_files,unread,message,
                    EXISTS(SELECT 1 FROM drive_copies c WHERE c.own_scan=drive_scans.id),
                    by_size,by_quick,by_full
               FROM drive_scans WHERE drive=?1 ORDER BY id DESC LIMIT 1",
            [key],
            |r| {
                Ok(json!({
                    "what": "a scan", "id": r.get::<_, i64>(0)?, "state": r.get::<_, String>(1)?,
                    "step": r.get::<_, String>(2)?, "created": r.get::<_, i64>(3)?,
                    "finished": r.get::<_, Option<i64>>(4)?, "files": r.get::<_, i64>(5)?,
                    "bytes": r.get::<_, i64>(6)?, "doneFiles": r.get::<_, i64>(7)?,
                    "doneBytes": r.get::<_, i64>(8)?, "newFiles": r.get::<_, i64>(9)?,
                    "newBytes": r.get::<_, i64>(10)?, "haveFiles": r.get::<_, i64>(11)?,
                    "haveBytes": r.get::<_, i64>(12)?, "emptyFiles": r.get::<_, i64>(13)?,
                    "unread": r.get::<_, i64>(14)?, "message": r.get::<_, String>(15)?,
                    "byCopy": r.get::<_, bool>(16)?,
                    "by": {"size": r.get::<_, i64>(17)?, "quick": r.get::<_, i64>(18)?, "full": r.get::<_, i64>(19)?},
                }))
            },
        )
        .optional()?)
}

fn copy_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let target: Vec<u8> = r.get(4)?;
    Ok(json!({
        "what": "Copy to Archive", "id": r.get::<_, i64>(0)?, "state": r.get::<_, String>(1)?,
        "created": r.get::<_, i64>(2)?, "finished": r.get::<_, Option<i64>>(3)?,
        "target": lossy(&target), "files": r.get::<_, i64>(5)?, "bytes": r.get::<_, i64>(6)?,
        "doneFiles": r.get::<_, i64>(7)?, "doneBytes": r.get::<_, i64>(8)?,
        "copied": r.get::<_, i64>(9)?, "skipped": r.get::<_, i64>(10)?, "failed": r.get::<_, i64>(11)?,
        "message": r.get::<_, String>(12)?, "scan": r.get::<_, i64>(13)?,
        "step": r.get::<_, String>(14)?, "copiedBytes": r.get::<_, i64>(15)?,
        "by": {"size": r.get::<_, i64>(16)?, "quick": r.get::<_, i64>(17)?, "full": r.get::<_, i64>(18)?},
    }))
}

const COPY_COLS: &str = "id,state,created,finished,target,files,bytes,done_files,done_bytes,copied,skipped,failed,message,scan,step,copied_bytes,by_size,by_quick,by_full";

fn last_copy(conn: &Connection, key: &str) -> Result<Option<Value>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {COPY_COLS} FROM drive_copies WHERE drive=?1 AND state<>'planned' ORDER BY id DESC LIMIT 1"
            ),
            [key],
            copy_json,
        )
        .optional()?)
}

/// One Copy to Archive, for the person who planned it or the owner.
pub fn copy_by_id(conn: &Connection, who: &Who, id: i64) -> Result<Option<Value>> {
    let by: Option<String> = conn
        .query_row("SELECT who_key FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    match by {
        None => return Ok(None),
        Some(by) if by != who.key() && !who.is_owner() => {
            return Err(Refusal::not_allowed("That copy was started by someone else.").into());
        }
        Some(_) => {}
    }
    Ok(conn
        .query_row(
            &format!("SELECT {COPY_COLS} FROM drive_copies WHERE id=?1"),
            [id],
            copy_json,
        )
        .optional()?)
}

/// Lets go of what is known about drives that have not been seen for a month.
fn forget_old(conn: &Connection, here: &[String]) -> Result<()> {
    let before = db::now() - KEEP_DAYS * 86_400;
    let old: Vec<(i64, String)> = conn
        .prepare("SELECT id,drive FROM drive_scans WHERE coalesce(finished,created)<?1")?
        .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, drive) in old {
        if here.contains(&drive) {
            continue;
        }
        conn.execute("DELETE FROM drive_files WHERE scan=?1", [id])?;
        conn.execute(
            "DELETE FROM drive_scans WHERE id=?1 AND state IN ('done','failed','stopped')",
            [id],
        )?;
    }
    conn.execute(
        "DELETE FROM drive_copies WHERE coalesce(finished,created)<?1 AND state IN ('done','failed','stopped','planned')",
        [before],
    )?;
    Ok(())
}

/// What TidyDrive is doing on a drive now, in words: "Stop the scan first", or None.
pub fn busy_on(conn: &Connection, keys: &[String]) -> Result<Option<String>> {
    for key in keys {
        let scan: Option<String> = conn
            .query_row(
                "SELECT state FROM drive_scans WHERE drive=?1 AND state IN ('waiting','running','stopping') LIMIT 1",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        if scan.is_some() {
            return Ok(Some("Stop the scan of this drive first.".into()));
        }
        let copy: Option<String> = conn
            .query_row(
                "SELECT state FROM drive_copies WHERE drive=?1 AND state IN ('waiting','running','stopping') LIMIT 1",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        if copy.is_some() {
            return Ok(Some("Stop Copy to Archive first.".into()));
        }
    }
    Ok(None)
}

/// A new scan of one part of a drive, waiting for the worker. `who` is the person's name, for
/// History; `who_key` says who may stop it.
pub fn new_scan(conn: &Connection, who: &str, who_key: &str, part: &Value) -> Result<i64> {
    let key = part_key(part);
    if busy_on(conn, std::slice::from_ref(&key))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    let path = match part["path"].as_str() {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => return refuse("This drive is not open, so it cannot be scanned."),
    };
    conn.execute(
        "INSERT INTO drive_scans(drive,part,label,path,who,who_key,state,created)
         VALUES(?1,?2,?3,?4,?5,?6,'waiting',?7)",
        params![
            key,
            part["id"].as_str().unwrap_or(""),
            shown_name(part),
            path,
            who,
            who_key,
            db::now()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Asks a running scan or copy to stop after the file it is on: the owner any, anyone else
/// only their own (ruling M11).
pub fn stop(conn: &Connection, key: &str, who: &Who) -> Result<bool> {
    let by = if who.is_owner() {
        String::new()
    } else {
        who.key()
    };
    let a = conn.execute(
        "UPDATE drive_scans SET state='stopping'
          WHERE drive=?1 AND state IN ('waiting','running') AND (?2='' OR who_key=?2)",
        params![key, by],
    )?;
    let b = conn.execute(
        "UPDATE drive_copies SET state='stopping'
          WHERE drive=?1 AND state IN ('waiting','running') AND (?2='' OR who_key=?2)",
        params![key, by],
    )?;
    if a + b == 0 && !who.is_owner() && busy_on(conn, &[key.to_string()])?.is_some() {
        return Err(Refusal::not_allowed(
            "Only the person who started it, or the owner, can stop it.",
        )
        .into());
    }
    Ok(a + b > 0)
}

/// Scans and copies that were cut short by a restart: they start again.
pub fn unfinished(conn: &Connection) -> Result<(Vec<i64>, Vec<i64>)> {
    conn.execute(
        "UPDATE drive_scans SET state='stopped', finished=?1, message='Stopped.' WHERE state='stopping'",
        [db::now()],
    )?;
    conn.execute(
        "UPDATE drive_scans SET state='stopped', finished=?1, message='Copy to Archive did not finish.'
          WHERE state='copying' AND id IN (SELECT own_scan FROM drive_copies WHERE state='stopping')",
        [db::now()],
    )?;
    conn.execute(
        "UPDATE drive_copies SET state='stopped', finished=?1, message='Stopped. The files copied so far stay in the Archive.' WHERE state='stopping'",
        [db::now()],
    )?;
    let scans = conn
        .prepare("SELECT id FROM drive_scans WHERE state IN ('waiting','running') ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let copies = conn
        .prepare("SELECT id FROM drive_copies WHERE state IN ('waiting','running') ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok((scans, copies))
}

fn state_of(conn: &Connection, table: &str, id: i64) -> Result<String> {
    Ok(conn.query_row(
        &format!("SELECT state FROM {table} WHERE id=?1"),
        [id],
        |r| r.get(0),
    )?)
}

pub(crate) fn stopping(conn: &Connection, table: &str, id: i64, gate: &Gate) -> Result<bool> {
    if gate.stopping() {
        return Err(Stopped.into());
    }
    Ok(state_of(conn, table, id)? == "stopping")
}

/// Opens a drive's folder for reading, only below the drives' own place. Each name below that
/// place is opened without following a symlink, and the folder must be a mount of its own: a
/// folder on the same device as the place for drives is an empty mount folder (the drive is
/// gone), and reading it would call the drive "all in the Archive" (06-tests rule 5).
pub(crate) fn open_drive(config: &Config, path: &str) -> Result<Folder> {
    use std::os::unix::ffi::OsStrExt;
    if !under(&config.drives.root, path) {
        return refuse("That drive is not open in TidyDrive's place for drives.");
    }
    let gone = || {
        anyhow::Error::new(Refusal::new(
            "The drive cannot be opened. Was it unplugged?",
        ))
    };
    let rest = Path::new(path)
        .strip_prefix(&config.drives.root)
        .map_err(|_| gone())?;
    let top = Folder::open_path(&config.drives.root).map_err(|_| gone())?;
    let mut at = top.open_self().map_err(|_| gone())?;
    for part in rest.components() {
        let std::path::Component::Normal(name) = part else {
            return refuse("That drive is not open in TidyDrive's place for drives.");
        };
        let name = name.as_bytes();
        if at.stat(name).is_ok_and(|st| st.kind == Kind::Symlink) {
            return refuse("The drive's folder is a symlink, so it is not read.");
        }
        at = at.open(name).map_err(|_| gone())?;
    }
    let dev = at.stat_self().map_err(|_| gone())?.dev;
    if dev == top.stat_self().map_err(|_| gone())?.dev && !fake_mount(path) {
        return refuse(
            "The drive's folder holds no drive: nothing is mounted there. Was it unplugged?",
        );
    }
    Ok(at)
}

/// A test build may be told that one folder is a mount of its own (TIDYDRIVE_FAKE_MOUNT), as
/// the test drives are plain folders on the same disk as the place for drives.
fn fake_mount(path: &str) -> bool {
    #[cfg(feature = "testing")]
    if std::env::var("TIDYDRIVE_FAKE_MOUNT").is_ok_and(|p| p == path) {
        return true;
    }
    let _ = path;
    false
}

/// BLAKE3 of an open file, checking for a stop every few megabytes.
pub(crate) fn hash_fd(fd: &OwnedFd, gate: &Gate) -> Result<Vec<u8>> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut at: u64 = 0;
    loop {
        if gate.stopping() {
            return Err(Stopped.into());
        }
        let got = match rustix::io::pread(fd, &mut buf, at) {
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(anyhow!("cannot read: {e}")),
        };
        if got == 0 {
            break;
        }
        hasher.update(&buf[..got]);
        at += got as u64;
    }
    Ok(hasher.finalize().as_bytes().to_vec())
}

pub(crate) fn open_rel(base: &Folder, rel: &[u8]) -> Result<(Folder, Vec<u8>), rustix::io::Errno> {
    let (above, name) = split(rel);
    Ok((base.open_names(&above)?, name))
}

/// Runs one scan: every file on the drive is listed, then each is matched by content against
/// the Archive's index. Files of a size the Archive does not have are new without being read.
pub fn run_scan(conn: &Connection, config: &Config, gate: &Gate, id: i64) -> Result<()> {
    let (path, state): (String, String) = conn.query_row(
        "SELECT path,state FROM drive_scans WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if state == "stopping" {
        conn.execute(
            "UPDATE drive_scans SET state='stopped', finished=?2, message='Stopped.' WHERE id=?1",
            params![id, db::now()],
        )?;
        return Ok(());
    }
    if !matches!(state.as_str(), "waiting" | "running") {
        return Ok(());
    }
    let result = scan_steps(conn, config, gate, id, &path);
    match result {
        Ok(true) => Ok(()),
        Ok(false) => {
            conn.execute(
                "UPDATE drive_scans SET state='stopped', finished=?2, message='Stopped. Scan again to see the whole drive.' WHERE id=?1",
                params![id, db::now()],
            )?;
            Ok(())
        }
        Err(e) if e.is::<Stopped>() => Err(e),
        Err(e) => {
            let text = match e.downcast_ref::<Refusal>() {
                Some(r) => r.text.clone(),
                None => format!("The scan stopped: {e}"),
            };
            conn.execute(
                "UPDATE drive_scans SET state='failed', finished=?2, message=?3 WHERE id=?1",
                params![id, db::now(), text],
            )?;
            Ok(())
        }
    }
}

fn scan_steps(
    conn: &Connection,
    config: &Config,
    gate: &Gate,
    id: i64,
    path: &str,
) -> Result<bool> {
    conn.execute(
        "UPDATE drive_scans SET state='running', step='list', files=0, bytes=0, done_files=0, done_bytes=0 WHERE id=?1",
        [id],
    )?;
    let drive = open_drive(config, path)?;
    // 1. Every file, folder by folder.
    let listed = list_into(
        conn,
        &drive,
        id,
        || stopping(conn, "drive_scans", id, gate),
        |_, _| Ok(()),
    )?;
    if listed.is_none() {
        return Ok(false);
    }
    // 2. Each file against the Archive, by content: by size when it can, then by a quick
    // fingerprint of parts of the file, and only then by reading it in full.
    conn.execute("UPDATE drive_scans SET step='compare' WHERE id=?1", [id])?;
    let root = Folder::open_path(&config.root.path).ok();
    let mut archive = Archive::new(conn, root.as_ref())?;
    let rows: Vec<(i64, Vec<u8>, i64)> = conn
        .prepare("SELECT n,rel,size FROM drive_files WHERE scan=?1 ORDER BY n")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut t = Tally::default();
    let mut since = std::time::Instant::now();
    for (k, (fnum, rel, size)) in rows.iter().enumerate() {
        if since.elapsed() > Duration::from_millis(700) || k + 1 == rows.len() {
            if stopping(conn, "drive_scans", id, gate)? {
                return Ok(false);
            }
            t.save(conn, id)?;
            since = std::time::Instant::now();
        }
        t.done_files += 1;
        t.done_bytes += size;
        if *size == 0 {
            t.empty += 1;
            set_file(conn, id, *fnum, "empty", None, None)?;
            continue;
        }
        if !archive.has_size(*size) {
            t.how.add(Decided::Size);
            t.new_files += 1;
            t.new_bytes += size;
            set_file(conn, id, *fnum, "new", None, None)?;
            continue;
        }
        let Ok(fd) = open_rel(&drive, rel).and_then(|(f, name)| f.open_file(&name)) else {
            t.unread += 1;
            set_file(conn, id, *fnum, "unread", None, None)?;
            continue;
        };
        let among = match quick_print(&fd, *size) {
            Ok(Some(q)) => {
                let among = archive.quick_matches(*size, &q)?;
                if among.is_empty() {
                    t.how.add(Decided::Quick);
                    t.new_files += 1;
                    t.new_bytes += size;
                    set_file(conn, id, *fnum, "new", None, None)?;
                    continue;
                }
                Some(among)
            }
            Ok(None) => None,
            Err(_) => {
                t.unread += 1;
                set_file(conn, id, *fnum, "unread", None, None)?;
                continue;
            }
        };
        let mine = match hash_fd(&fd, gate) {
            Ok(h) => h,
            Err(e) if e.is::<Stopped>() => return Err(e),
            Err(_) => {
                t.unread += 1;
                set_file(conn, id, *fnum, "unread", None, None)?;
                continue;
            }
        };
        t.how.add(Decided::Full);
        match archive.find(*size, &mine, among.as_ref(), gate)? {
            Some(at) => {
                t.have_files += 1;
                t.have_bytes += size;
                set_file(conn, id, *fnum, "have", Some(&mine), Some(&at))?;
            }
            None => {
                t.new_files += 1;
                t.new_bytes += size;
                set_file(conn, id, *fnum, "new", Some(&mine), None)?;
            }
        }
    }
    t.save(conn, id)?;
    conn.execute(
        "UPDATE drive_scans SET state='done', step='', finished=?2, unread=unread+?3 WHERE id=?1",
        params![id, db::now(), t.unread],
    )?;
    Ok(true)
}

pub(crate) fn split_all(rel: &[u8]) -> Vec<Vec<u8>> {
    rel.split(|b| *b == b'/')
        .filter(|n| !n.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

/// Lists every file on a drive into drive_files under `scan`, folder by folder, as 'listed', or
/// as 'reserved' when its path holds a name kept for TidyDrive (see `reserved`).
/// `stop` is asked before each folder; `saved` is told the files and bytes so far after each
/// batch. Returns the files, bytes and unreadable entries, or None when asked to stop.
pub(crate) fn list_into(
    conn: &Connection,
    drive: &Folder,
    scan: i64,
    mut stop: impl FnMut() -> Result<bool>,
    mut saved: impl FnMut(i64, i64) -> Result<()>,
) -> Result<Option<(i64, i64, i64)>> {
    conn.execute("DELETE FROM drive_files WHERE scan=?1", [scan])?;
    let mut todo: Vec<Vec<u8>> = vec![Vec::new()];
    let (mut n, mut bytes, mut unread) = (0i64, 0i64, 0i64);
    let mut batch: Vec<(Vec<u8>, disk::Stat, &str)> = Vec::new();
    while let Some(rel) = todo.pop() {
        if stop()? {
            return Ok(None);
        }
        let folder = if rel.is_empty() {
            drive.open_self()
        } else {
            drive.open_names(&split_all(&rel))
        };
        let Ok(folder) = folder else {
            unread += 1;
            continue;
        };
        let Ok(mut names) = folder.names() else {
            unread += 1;
            continue;
        };
        // In name order, so of two same files on the drive the first by name is the one kept.
        names.sort();
        let mut below = Vec::new();
        for name in names {
            if rel.is_empty() && SYSTEM.contains(&name.as_slice()) {
                continue;
            }
            let Ok(st) = folder.stat(&name) else {
                unread += 1;
                continue;
            };
            let child = if rel.is_empty() {
                name.clone()
            } else {
                [rel.as_slice(), b"/", &name].concat()
            };
            match st.kind {
                Kind::Folder => below.push(child),
                Kind::File => {
                    bytes += st.size;
                    let state = if reserved(&child) {
                        "reserved"
                    } else {
                        "listed"
                    };
                    batch.push((child, st, state));
                }
                _ => {}
            }
        }
        below.reverse();
        todo.extend(below);
        if batch.len() >= 2000 || todo.is_empty() {
            let tx = conn.unchecked_transaction()?;
            {
                let mut put = tx.prepare_cached(
                    "INSERT INTO drive_files(scan,n,rel,size,mtime_ns,ctime_ns,ino,state)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                )?;
                for (rel, st, state) in batch.drain(..) {
                    put.execute(params![
                        scan,
                        n,
                        rel,
                        st.size,
                        st.mtime_ns,
                        st.ctime_ns,
                        st.ino,
                        state
                    ])?;
                    n += 1;
                }
            }
            tx.execute(
                "UPDATE drive_scans SET files=?2, bytes=?3, unread=?4 WHERE id=?1",
                params![scan, n, bytes, unread],
            )?;
            tx.commit()?;
            saved(n, bytes)?;
        }
    }
    Ok(Some((n, bytes, unread)))
}

/// The space TidyDrive may still write in the Archive. A test build may pretend it is less
/// (TIDYDRIVE_FAKE_FREE, in bytes), to try a nearly full Archive.
pub(crate) fn free_space(dir: &Folder) -> Result<i64> {
    #[cfg(feature = "testing")]
    if let Some(n) = std::env::var("TIDYDRIVE_FAKE_FREE")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
    {
        return Ok(n);
    }
    disk::free_bytes(dir).map_err(|e| anyhow!("cannot see the free space: {e}"))
}

#[derive(Default)]
struct Tally {
    done_files: i64,
    done_bytes: i64,
    new_files: i64,
    new_bytes: i64,
    have_files: i64,
    have_bytes: i64,
    empty: i64,
    unread: i64,
    how: HowDecided,
}

impl Tally {
    fn save(&self, conn: &Connection, id: i64) -> Result<()> {
        conn.execute(
            "UPDATE drive_scans SET done_files=?2, done_bytes=?3, new_files=?4, new_bytes=?5,
                    have_files=?6, have_bytes=?7, empty_files=?8, by_size=?9, by_quick=?10,
                    by_full=?11 WHERE id=?1",
            params![
                id,
                self.done_files,
                self.done_bytes,
                self.new_files,
                self.new_bytes,
                self.have_files,
                self.have_bytes,
                self.empty,
                self.how.size,
                self.how.quick,
                self.how.full
            ],
        )?;
        Ok(())
    }
}

fn set_file(
    conn: &Connection,
    scan: i64,
    n: i64,
    state: &str,
    hash: Option<&[u8]>,
    archive: Option<&[u8]>,
) -> Result<()> {
    conn.prepare_cached(
        "UPDATE drive_files SET state=?3, hash=?4, archive=?5 WHERE scan=?1 AND n=?2",
    )?
    .execute(params![scan, n, state, hash, archive])?;
    Ok(())
}

/// Where in the Archive a person may be told a drive file's copy is: the owner anywhere, a
/// family member only inside their own and the shared folders. Elsewhere they hear only "in
/// the Archive", so a drive cannot be used to find out what private folders hold.
pub(crate) struct ArchivePaths(Option<Vec<Vec<u8>>>);

impl ArchivePaths {
    pub(crate) fn of(conn: &Connection, who: &Who) -> Result<ArchivePaths> {
        Ok(ArchivePaths(crate::rollup::scope_of(conn, who)?.0))
    }

    /// No path at all, for a person who is not known any more.
    pub(crate) fn none() -> ArchivePaths {
        ArchivePaths(Some(Vec::new()))
    }

    pub(crate) fn shows(&self, path: &[u8]) -> bool {
        match &self.0 {
            None => true,
            Some(folders) => folders.iter().any(|f| {
                !f.is_empty()
                    && path.starts_with(f)
                    && (path.len() == f.len() || path[f.len()] == b'/')
            }),
        }
    }
}

/// The files of a scan, folder by folder, for looking inside a drive: what each holds, and for
/// each file whether the Archive has it, and where when the person may see that.
pub fn browse(conn: &Connection, who: &Who, key: &str, folder: &str) -> Result<Value> {
    let paths = ArchivePaths::of(conn, who)?;
    let Some(scan) = conn
        .query_row(
            "SELECT id FROM drive_scans WHERE drive=?1 AND state='done' ORDER BY id DESC LIMIT 1",
            [key],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return refuse("Scan the drive first.");
    };
    let folder = folder.trim_matches('/');
    let prefix: Vec<u8> = if folder.is_empty() {
        Vec::new()
    } else {
        [folder.as_bytes(), b"/"].concat()
    };
    let mut folders: HashMap<Vec<u8>, (i64, i64, i64)> = HashMap::new();
    let mut files = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT rel,size,state,archive FROM drive_files WHERE scan=?1 AND substr(rel,1,?2)=?3",
    )?;
    let mut rows = stmt.query(params![scan, prefix.len() as i64, prefix])?;
    while let Some(r) = rows.next()? {
        let rel: Vec<u8> = r.get(0)?;
        let size: i64 = r.get(1)?;
        let mut state: String = r.get(2)?;
        if state == "copied" {
            // Copied in by Copy to Archive: the Archive has it now.
            state = "have".into();
        } else if state == "reserved" {
            // Left out by Copy to Archive for its name: the Archive does not have it.
            state = "new".into();
        }
        let rest = &rel[prefix.len()..];
        match rest.iter().position(|b| *b == b'/') {
            Some(p) => {
                let e = folders.entry(rest[..p].to_vec()).or_default();
                e.0 += 1;
                e.1 += size;
                if state == "new" {
                    e.2 += 1;
                }
            }
            None => {
                let archive: Option<Vec<u8>> = r.get(3)?;
                files.push(json!({
                    "name": lossy(rest), "size": size, "state": state,
                    "archive": archive.filter(|a| paths.shows(a)).map(|a| lossy(&a)),
                }));
            }
        }
    }
    let mut out_folders: Vec<Value> = folders
        .into_iter()
        .map(|(name, (files, bytes, new))| {
            json!({"name": lossy(&name), "files": files, "bytes": bytes, "new": new})
        })
        .collect();
    out_folders.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    files.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(json!({"folder": folder, "folders": out_folders, "files": files}))
}
