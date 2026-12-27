//! The helper on the host that mounts USB drives: the list, with what this program knows about
//! each part, and Allow changes / Read-only / Eject.

use super::ident::{
    is_twin, may_miss, miss_words, missed, past_words, same_number, the_part_or_gone,
};
use super::*;

/// Said when the helper cannot be reached.
pub(super) const NOT_RUNNING: &str = "The drive helper is not running on the server.";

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
    // Never with a drive's lock held (brief 18 g): a test build says so in its log, which the
    // tests read.
    #[cfg(feature = "testing")]
    if super::change::held_here() {
        tracing::error!(op = %request["op"], "a drive helper call was made with a drive's lock held");
    }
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
    list_and(conn, config, true)
}

/// The helper's list as `list` gives it; with `forget`, what is known about drives gone for a
/// month is let go too. Only the Drives page lets go (as before 2a): a look at a place only
/// reads (safety review R2-2).
fn list_and(conn: &Connection, config: &Config, forget: bool) -> Result<Value> {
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
    // Shares: key, display name, state and device only, whatever the helper sent (MUST j).
    crate::shares::clean_list(&mut answer);
    super::mark::put_marks(&mut answer);
    let mut here = Vec::new();
    let all = answer.clone();
    if let Some(drives) = answer.get_mut("drives").and_then(Value::as_array_mut) {
        for drive in drives {
            let mut busy = Vec::new();
            let mut waits = Vec::new();
            if let Some(parts) = drive.get_mut("parts").and_then(Value::as_array_mut) {
                for part in parts {
                    let key = part_key(part);
                    super::change::remember_name(&key, &super::shown_name(part));
                    here.push(key.clone());
                    let path = part.get("path").and_then(Value::as_str).unwrap_or("");
                    let inside = !path.is_empty() && under(&config.drives.root, path);
                    if !inside && let Some(o) = part.as_object_mut() {
                        // A path the program would not read from does not count as open.
                        o.insert("path".into(), Value::Null);
                    }
                    // Two drives that cannot be told apart: nothing kept is shown for either.
                    let twin = is_twin(&all, part);
                    let mut scan = if twin { None } else { last_scan(conn, part)? };
                    let copy = if twin {
                        None
                    } else {
                        last_copy(conn, &key, Some(part))?
                    };
                    // A check that was not of this drive as it is now is not shown; why is.
                    let lost = scan.as_mut().map_or(Value::Null, |s| s["lost"].take());
                    if lost.is_string() {
                        scan = None;
                    }
                    for job in [&scan, &copy].into_iter().flatten() {
                        if matches!(
                            job["state"].as_str(),
                            Some("waiting" | "running" | "stopping")
                        ) {
                            busy.push(job["what"].clone());
                        }
                    }
                    // File jobs on the drive (copy, move, upload, delete): running ones hold
                    // Eject; ones waiting for the drive are said (UI review round 1 MUST 6).
                    let (jobs, waiting) = crate::safe::ops::file_jobs_on_drive(conn, &key)?;
                    busy.extend(jobs.into_iter().map(Value::from));
                    waits.extend(waiting);
                    // Only facts of the drive go into the list that every person's answer
                    // is made from; a copy is a person's, and `drive_copy::for_person` adds
                    // the one each person may see (design review 2b R3, NIT A).
                    let miss = miss_words(may_miss(part), part);
                    let same = same_number(&all, part);
                    // Of a drive that is closed now nothing is known: no word on what it was.
                    let lost = if part["path"].is_string() {
                        lost
                    } else {
                        json!("")
                    };
                    if let Some(o) = part.as_object_mut() {
                        o.insert("key".into(), json!(key));
                        o.insert("twin".into(), json!(if twin { TWINS } else { "" }));
                        o.insert("sameNumber".into(), json!(same));
                        // Why files on it may not show, in words ("" when none are held back).
                        o.insert("mayMiss".into(), json!(miss));
                        o.insert("checkLost".into(), lost);
                        o.insert("scan".into(), scan.unwrap_or(Value::Null));
                        // The write probe of this run of the program (T8): "ok", "unsafe" or
                        // "unchecked".
                        o.insert("changes".into(), json!(super::change::probe_word(&key)));
                    }
                }
            }
            if let Some(o) = drive.as_object_mut() {
                o.insert("busy".into(), json!(busy));
                o.insert("waits".into(), json!(waits));
            }
        }
    }
    if forget {
        forget_old(conn, config, &here)?;
    }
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
    fresh(conn, config, true)
}

/// The same list for a look at a place: never lets go of anything (safety review R2-2).
pub fn fresh_list_to_look(conn: &Connection, config: &Config) -> Result<Value> {
    fresh(conn, config, false)
}

fn fresh(conn: &Connection, config: &Config, forget: bool) -> Result<Value> {
    {
        let last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((at, v)) = last.as_ref()
            && at.elapsed() < Duration::from_secs(1)
        {
            return Ok(v.clone());
        }
    }
    let v = list_and(conn, config, forget)?;
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some((std::time::Instant::now(), v.clone()));
    Ok(v)
}

/// After a change (Scan, Eject, Allow changes): the next look asks the helper again.
pub fn forget_list() {
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// The part with this key in the fresh list (`fresh_list`).
pub fn listed_part(conn: &Connection, config: &Config, key: &str) -> Result<Value> {
    let answer = fresh_list_to_look(conn, config)?;
    if answer["away"] == Value::Bool(true) {
        return refuse(NOT_RUNNING);
    }
    Ok(the_part_or_gone(&answer, key)?.1.clone())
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

/// The part of a drive the helper lists now, by its key: (drive id, part).
pub fn find_part(config: &Config, key: &str) -> Result<(String, Value)> {
    let mut answer = call(
        &config.drives.socket,
        &json!({"op": "list"}),
        Duration::from_secs(60),
    )
    .map_err(|e| {
        if e.is::<Away>() {
            anyhow::Error::new(Refusal::new(NOT_RUNNING))
        } else {
            e
        }
    })?;
    super::mark::put_marks(&mut answer);
    let (drive, part) = the_part_or_gone(&answer, key)?;
    let mut part = part.clone();
    let path = part["path"].as_str().unwrap_or("");
    if !under(&config.drives.root, path)
        && let Some(o) = part.as_object_mut()
    {
        o.insert("path".into(), Value::Null);
    }
    Ok((drive.to_string(), part))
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
/// A drive's label as a folder name TidyDrive makes: the dated folder's, and part of a family
/// member's "From <drive> <day>". Signs Windows cannot use, control characters and marks that
/// turn the direction of writing become a space, so the name passes `check_name` for the
/// Archive (ruling N2, security confirm R2-2); a name that still would not is "USB drive".
pub(crate) fn folder_name(label: &str) -> String {
    let clean: String = label
        .chars()
        .map(|c| {
            if c == '/'
                || c.is_control()
                || "\\:*?\"<>|".contains(c)
                || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                c
            }
        })
        .collect();
    let clean: String = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.trim_start_matches('.').chars().take(80).collect();
    let clean = clean.trim_end_matches(['.', ' ']).trim().to_string();
    let fine = |n: &str| {
        crate::places::check_name(n.as_bytes(), crate::places::FsKind::Archive).is_ok()
            && crate::places::check_name(
                format!("From {n} 2026-12-11").as_bytes(),
                crate::places::FsKind::Archive,
            )
            .is_ok()
    };
    if clean.is_empty() || !fine(&clean) {
        "USB drive".into()
    } else {
        clean
    }
}

/// The first names of a scan that could not be read, or changed while they were read.
fn unread_names(conn: &Connection, scan: i64) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached(
        "SELECT rel FROM drive_files WHERE scan=?1 AND state=?2 ORDER BY n LIMIT ?3",
    )?
    .query_map(
        params![scan, super::scan::UNREAD, super::scan::NAMED as i64],
        |r| Ok(lossy(&r.get::<_, Vec<u8>>(0)?)),
    )?
    .collect()
}

pub(super) fn last_scan(conn: &Connection, part: &Value) -> Result<Option<Value>> {
    let key = &part_key(part);
    Ok(conn
        .query_row(
            "SELECT id,state,step,created,finished,files,bytes,done_files,done_bytes,new_files,new_bytes,
                    have_files,have_bytes,empty_files,unread,message,
                    EXISTS(SELECT 1 FROM drive_copies c WHERE c.own_scan=drive_scans.id),
                    by_size,by_quick,by_full,proved,proof_bytes,left_n,left_names,incomplete,online,mark
               FROM drive_scans WHERE drive=?1 AND state<>'partial' ORDER BY id DESC LIMIT 1",
            [key],
            |r| {
                let (id, state): (i64, String) = (r.get(0)?, r.get(1)?);
                let (new, unread, left): (i64, i64, i64) = (r.get(9)?, r.get(14)?, r.get(22)?);
                let mark: Option<String> = r.get(26)?;
                let busy = matches!(state.as_str(), "waiting" | "running" | "stopping" | "copying");
                let lost = if busy { "" } else { super::mark::misfit(mark.as_deref(), part) };
                // A scan by a version that did not know which drive it was of, nor looked for
                // files that are online only, proves nothing any more.
                let proved = r.get::<_, bool>(20)? && mark.is_some();
                // Nothing to copy: every file the scan read is in the Archive, by a read of the
                // Archive's files too. "All" is said only when nothing was left out of it either
                // (ruling CL 3).
                // TidyDrive's own change on the drive since then ends both.
                let changed = super::changed_since(conn, key, r.get(3)?)?;
                // Nor of a drive whose files may not all show, now or when it was scanned, of
                // files that are online only, or of a drive on which no file was found: that is
                // never "everything" (drive safety update).
                let kept_miss: Option<String> = r.get(24)?;
                let asked = kept_miss.is_some();
                let miss = missed(kept_miss, part);
                let online: i64 = r.get(25)?;
                let files: i64 = r.get(5)?;
                let nothing_new = state == "done"
                    && proved
                    && !changed
                    && new == 0
                    && unread == 0
                    && online == 0
                    && files > 0
                    && miss.is_empty()
                    && may_miss(part).is_empty();
                let not_read = if state == "done" && unread > 0 {
                    unread_names(conn, id)?
                } else {
                    Vec::new()
                };
                let left_names: Value =
                    serde_json::from_str(&r.get::<_, String>(23)?).unwrap_or_else(|_| json!([]));
                Ok(json!({
                    "lost": (!lost.is_empty()).then_some(lost),
                    "proved": proved, "changed": changed, "nothingNew": nothing_new, "all": nothing_new && left == 0,
                    "proofBytes": r.get::<_, i64>(21)?, "notRead": not_read,
                    "mayMiss": past_words(&miss, asked, may_miss(part)), "online": online,
                    "leftOut": left.max(0), "leftNames": left_names,
                    "what": "a scan", "id": id, "state": state,
                    "step": r.get::<_, String>(2)?, "created": r.get::<_, i64>(3)?,
                    "finished": r.get::<_, Option<i64>>(4)?, "files": files,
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
        "picked": r.get::<_, bool>(19)?,
        // The lists are kept by TidyDrive, not in the folder: a picked folder, or a copy that
        // made no folder because nothing arrived (3a must-fix d).
        "listsKept": r.get::<_, bool>(19)? || r.get::<_, bool>(20)?,
        // Second names (file 15 D): asked for, and how many were made.
        "names": r.get::<_, bool>(21)?, "linked": r.get::<_, i64>(22)?,
        // Folders or files of a share that could not be read: the copy is not whole.
        "unread": r.get::<_, i64>(23)?,
        // A list of files not copied was written: the page offers it (UI review round 3, R3-1).
        "notCopied": r.get::<_, bool>(24)?,
        // What was read of the Archive to be sure it has the files that were left out.
        "proofBytes": r.get::<_, i64>(25)?,
        // Files that are online only, and why files of the drive may not have shown.
        "online": r.get::<_, Option<i64>>(26)?.unwrap_or(0),
        "mayMiss": past_words(&r.get::<_, Option<String>>(27)?.unwrap_or_default(), true, ""),
        "mark": r.get::<_, Option<String>>(28)?,
    }))
}

pub(super) const COPY_COLS: &str = "id,state,created,finished,target,files,bytes,done_files,done_bytes,copied,skipped,failed,message,scan,step,copied_bytes,by_size,by_quick,by_full,picked,lists_kept,names,
  (SELECT count(*) FROM drive_copy_links l WHERE l.copy=drive_copies.id AND l.state='linked'),unread,not_copied,proof_bytes,
  (SELECT s.online FROM drive_scans s WHERE s.id=own_scan),(SELECT s.incomplete FROM drive_scans s WHERE s.id=own_scan),mark";

/// What the page says of a copy's second names: how many files were not shown and why, one
/// line per reason (backlog 19 c), and whether its list of files is gone, so that no more can
/// be shown (19 b).
fn with_names(conn: &Connection, copy: Option<Value>) -> Result<Option<Value>> {
    let Some(mut copy) = copy else {
        return Ok(None);
    };
    let id = copy["id"].as_i64().unwrap_or(0);
    let rows: Vec<(String, i64)> = conn
        .prepare_cached(
            "SELECT coalesce(why,''),count(*) FROM drive_copy_links WHERE copy=?1 AND state='left'
              GROUP BY 1",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut why: std::collections::BTreeMap<String, i64> = Default::default();
    for (words, n) in rows {
        *why.entry(crate::drive_copy::why_of_many(&words))
            .or_default() += n;
    }
    let mut why: Vec<(String, i64)> = why.into_iter().collect();
    why.sort_by_key(|(_, n)| -n);
    let gone: bool = conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM drive_copies c JOIN drive_files f ON f.scan=c.own_scan WHERE c.id=?1)",
        [id],
        |r| r.get(0),
    )?;
    let left_out = copy["skipped"].as_i64() > copy["linked"].as_i64();
    if let Some(o) = copy.as_object_mut() {
        o.insert(
            "notShown".into(),
            json!(
                why.iter()
                    .map(|(w, n)| json!({"why": w, "count": n}))
                    .collect::<Vec<_>>()
            ),
        );
        o.insert("listGone".into(), json!(left_out && gone));
    }
    Ok(Some(copy))
}

/// The newest Copy to Archive of a drive or share. `part`: the drive as it is listed now; a share
/// has none.
pub fn last_copy(conn: &Connection, key: &str, part: Option<&Value>) -> Result<Option<Value>> {
    let copy = conn
        .query_row(
            &format!(
                "SELECT {COPY_COLS} FROM drive_copies WHERE drive=?1 AND state<>'planned' AND names_of IS NULL ORDER BY id DESC LIMIT 1"
            ),
            [key],
            copy_json,
        )
        .optional()?;
    with_names(conn, fitting(copy, part))
}

/// A copy that ended is shown only for the drive it was made from, as it still is.
fn fitting(copy: Option<Value>, part: Option<&Value>) -> Option<Value> {
    let mut copy = copy?;
    let mark = copy.as_object_mut()?.remove("mark");
    let busy = matches!(
        copy["state"].as_str(),
        Some("waiting" | "running" | "stopping")
    );
    let mark = mark.as_ref().and_then(Value::as_str);
    (busy || part.is_none_or(|p| super::mark::misfit(mark, p).is_empty())).then_some(copy)
}

/// The newest Copy to Archive of a drive made by one person (design review 2b round 3, NIT B).
pub fn last_copy_by(
    conn: &Connection,
    key: &str,
    part: Option<&Value>,
    who_key: &str,
) -> Result<Option<Value>> {
    let copy = conn
        .query_row(
            &format!(
                "SELECT {COPY_COLS} FROM drive_copies WHERE drive=?1 AND who_key=?2 AND state<>'planned' AND names_of IS NULL
                  ORDER BY id DESC LIMIT 1"
            ),
            [key, who_key],
            copy_json,
        )
        .optional()?;
    with_names(conn, fitting(copy, part))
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
    with_names(
        conn,
        conn.query_row(
            &format!("SELECT {COPY_COLS} FROM drive_copies WHERE id=?1"),
            [id],
            copy_json,
        )
        .optional()?
        .map(|mut copy| {
            copy.as_object_mut().map(|o| o.remove("mark"));
            copy
        }),
    )
}

/// `forget_old` now, with no drive connected.
pub fn forget_now(conn: &Connection, config: &Config) -> Result<()> {
    forget_old(conn, config, &[])
}

/// Lets go of what is known about drives that have not been seen for a month.
pub(super) fn forget_old(conn: &Connection, config: &Config, here: &[String]) -> Result<()> {
    let before = db::now() - KEEP_DAYS * 86_400;
    let old: Vec<(i64, String)> = conn
        .prepare("SELECT id,drive FROM drive_scans WHERE coalesce(finished,created)<?1")?
        .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, drive) in old {
        if here.contains(&drive) {
            continue;
        }
        // The list of a copy that can still show its left-out files stays with it.
        let copy: Option<i64> = conn
            .query_row(
                "SELECT id FROM drive_copies WHERE own_scan=?1 AND names_of IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(copy) = copy
            && crate::drive_copy::may_show_later(conn, config, copy)?
        {
            continue;
        }
        conn.execute("DELETE FROM drive_files WHERE scan=?1", [id])?;
        conn.execute(
            "DELETE FROM drive_scans WHERE id=?1 AND state IN ('done','failed','stopped','partial')",
            [id],
        )?;
    }
    // A copy whose part-file is still written down keeps its row: the clean-up at start finds
    // the part-file by it (safety review R2-2).
    let gone: Vec<i64> = conn
        .prepare(
            "SELECT id FROM drive_copies WHERE coalesce(finished,created)<?1 AND state IN ('done','failed','stopped','planned')
                AND part_name IS NULL",
        )?
        .query_map([before], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in gone {
        // Its left-out files can still be shown as second names (backlog 19 b).
        if crate::drive_copy::may_show_later(conn, config, id)? {
            continue;
        }
        conn.execute("DELETE FROM drive_copies WHERE id=?1", [id])?;
        // The record of the folders it made goes with it (design review 3a #5).
        conn.execute("DELETE FROM drive_copy_folders WHERE copy=?1", [id])?;
        // And the record of the second names it made (file 15 E4): the names themselves stay.
        conn.execute("DELETE FROM drive_copy_links WHERE copy=?1", [id])?;
        // And the record of the files it made, which proved its second names (planning AH
        // SHOULD 3).
        conn.execute("DELETE FROM drive_copy_made WHERE copy=?1", [id])?;
        // Its lists go with it: they are in TidyDrive's data folder, never in the Archive
        // (safety review 2b NIT 6, security review 2b NIT 6).
        let lists = crate::drive_copy::list_path(config, id);
        if lists.exists()
            && let Err(e) = std::fs::remove_dir_all(&lists)
        {
            tracing::warn!(copy = id, "its lists stay in the data folder: {e}");
        }
    }
    Ok(())
}

/// What TidyDrive is doing on a drive now, in words: "Stop the scan first", or None.
pub fn busy_on(conn: &Connection, keys: &[String]) -> Result<Option<String>> {
    busy_words(conn, keys, true)
}

/// `busy_on` for Allow changes: a file job that waits for this drive to come back does not
/// count, as it reads and writes nothing now (planning BT.1 MUST 1).
pub fn busy_on_now(conn: &Connection, keys: &[String]) -> Result<Option<String>> {
    busy_words(conn, keys, false)
}

fn busy_words(conn: &Connection, keys: &[String], away_too: bool) -> Result<Option<String>> {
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
        if let Some(words) = crate::safe::ops::busy_on_drive_words(conn, key, away_too)? {
            return Ok(Some(words));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::folder_name;
    use crate::places::{FsKind, check_name};

    /// Security confirm R2-2: a hostile made-up label still makes a name the Archive takes.
    #[test]
    fn a_hostile_drive_label_makes_a_name_the_archive_takes() {
        for (label, want) in [
            ("Test Drive", "Test Drive"),
            ("Cam: \"Trip\" *?<>|\\ 2019", "Cam Trip 2019"),
            ("Cam\u{202E}gpj.exe", "Cam gpj.exe"),
            ("Cam\u{2066}\u{200F}\u{061C}x", "Cam x"),
            ("Cam\tx\u{85}y", "Cam x y"),
            ("..Cam..", "Cam"),
            (".tidydrive-safebin", "tidydrive-safebin"),
            ("CON", "USB drive"),
            ("", "USB drive"),
            ("?*:", "USB drive"),
        ] {
            let got = folder_name(label);
            assert_eq!(got, want, "{label:?}");
            assert!(
                check_name(got.as_bytes(), FsKind::Archive).is_ok(),
                "{got:?}"
            );
            let from = format!("From {got} 2026-12-11");
            assert!(
                check_name(from.as_bytes(), FsKind::Archive).is_ok(),
                "{from:?}"
            );
        }
    }
}
