//! The helper on the host that mounts USB drives: the list, with what this program knows about
//! each part, and Allow changes / Read-only / Eject.

use super::*;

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

/// The helper's list is asked at most once a second, however many pages and routes look (the
/// Drives page, the list of places, every listing and preview of a drive).
static LAST: std::sync::Mutex<Option<(std::time::Instant, Value)>> = std::sync::Mutex::new(None);

/// The helper's list as `list` gives it, at most one second old.
pub fn fresh_list(conn: &Connection, config: &Config) -> Result<Value> {
    {
        let last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((at, v)) = last.as_ref()
            && at.elapsed() < Duration::from_secs(1)
        {
            return Ok(v.clone());
        }
    }
    let v = list(conn, config)?;
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some((std::time::Instant::now(), v.clone()));
    Ok(v)
}

/// After a change (Scan, Eject, Allow changes): the next look asks the helper again.
pub fn forget_list() {
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// The part with this key in the fresh list (`fresh_list`).
pub fn listed_part(conn: &Connection, config: &Config, key: &str) -> Result<Value> {
    let answer = fresh_list(conn, config)?;
    if answer["away"] == Value::Bool(true) {
        return refuse("The drive helper is not running on the server.");
    }
    for drive in answer["drives"].as_array().into_iter().flatten() {
        for part in drive["parts"].as_array().into_iter().flatten() {
            if part_key(part) == key {
                return Ok(part.clone());
            }
        }
    }
    refuse("That drive is not connected any more.")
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

pub(super) fn last_scan(conn: &Connection, key: &str) -> Result<Option<Value>> {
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

pub(super) fn copy_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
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

pub(super) const COPY_COLS: &str = "id,state,created,finished,target,files,bytes,done_files,done_bytes,copied,skipped,failed,message,scan,step,copied_bytes,by_size,by_quick,by_full";

pub(super) fn last_copy(conn: &Connection, key: &str) -> Result<Option<Value>> {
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
pub(super) fn forget_old(conn: &Connection, here: &[String]) -> Result<()> {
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
