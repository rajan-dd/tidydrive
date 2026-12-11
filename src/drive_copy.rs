//! Copy to Archive: the files of a USB drive that the Archive lacks go into
//! Archive/Drives/<drive>/<day>/, in the drive's own layout. No Scan is needed first, and each
//! drive file is read at most once: it is fingerprinted while it is copied, and a copy that turns
//! out to be in the Archive already is taken away again. Fingerprints from an earlier Scan are
//! used when the file has not changed since, so a known duplicate is not read at all.
//! Nothing on the drive is ever changed.

use crate::db;
use crate::drive_match::{self, Among, Archive, Decided, HowDecided, quick_print};
use crate::drives::{
    ArchivePaths, KEEP_FREE, PART, busy_on, folder_name, free_space, hash_fd, list_into,
    open_drive, part_key, shown_name, split_all, stopping,
};
use crate::gate::{Gate, Stopped};
use crate::safe::disk::{self, Folder, Kind};
use crate::safe::verify::split;
use crate::safe::{Engine, Refusal, Who, count, lossy, refuse, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

/// The day in the owner's clock, for the folder name: "2026-12-10".
fn day(engine: &Engine, at: i64) -> String {
    let off = engine.config.safety.day_offset().unwrap_or(0) as i64;
    chrono::DateTime::from_timestamp(at + off, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// What the drive holds, as its helper says: the used space, or size less free.
fn used_on(part: &Value) -> Option<i64> {
    part["used"].as_i64().or_else(|| {
        let size = part["size"].as_i64()?;
        let free = part["free"].as_i64()?;
        Some((size - free).max(0))
    })
}

/// A Plan for Copy to Archive. Nothing is copied yet. With a finished scan it says how much is
/// new; without one, the Archive must have room for everything the drive holds.
pub fn plan_copy(conn: &Connection, engine: &Engine, who: &Who, part: &Value) -> Result<Value> {
    let key = part_key(part);
    let config = &engine.config;
    if busy_on(conn, std::slice::from_ref(&key))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    let path = part["path"].as_str().unwrap_or("").to_string();
    if path.is_empty() {
        return refuse("This drive is not open, so nothing can be copied from it.");
    }
    // The last scan counts only when it finished; a copy that finished is as good as one.
    let scan: Option<(i64, i64, i64, i64, i64, i64, i64)> = conn
        .query_row(
            "SELECT id,new_files,new_bytes,have_files,have_bytes,empty_files,unread
               FROM drive_scans WHERE drive=?1 ORDER BY id DESC LIMIT 1",
            [&key],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let done: Option<String> = conn
        .query_row(
            "SELECT state FROM drive_scans WHERE drive=?1 ORDER BY id DESC LIMIT 1",
            [&key],
            |r| r.get(0),
        )
        .optional()?;
    let scan = scan.filter(|_| done.as_deref() == Some("done"));
    let scanned = scan.is_some();
    let (scan_id, new_files, new_bytes, have_files, have_bytes, empty, unread) =
        scan.unwrap_or((0, 0, 0, 0, 0, 0, 0));
    let used = used_on(part);
    // The most the Archive may have to take: what is new, or without a scan the whole drive.
    let need = if scanned {
        new_bytes
    } else {
        used.unwrap_or(0)
    };
    let label = shown_name(part);
    let now = engine.now();
    let base = format!(
        "{}/{}/{}",
        config.drives.folder,
        folder_name(&label),
        day(engine, now)
    );
    let root = engine.root()?;
    let mut target = base.clone();
    let mut k = 2;
    while on_disk(&root, target.as_bytes()) {
        target = format!("{base} ({k})");
        k += 1;
    }
    let free = free_space(&root).unwrap_or(i64::MAX);
    conn.execute(
        "DELETE FROM drive_copies WHERE drive=?1 AND state='planned'",
        [&key],
    )?;
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'planned',?8,?9,?10,?11)",
        params![
            scan_id,
            key,
            part["id"].as_str().unwrap_or(""),
            label,
            path,
            who.name(&config.safety.owner_name),
            who.key(),
            target.as_bytes(),
            now,
            new_files,
            need
        ],
    )?;
    let id = conn.last_insert_rowid();
    let enough = free >= need.saturating_add(KEEP_FREE);
    let lines = if scanned {
        let mut lines = vec![
            format!(
                "{} new · {} · will be copied",
                count(new_files, "file", "files"),
                size_words(new_bytes)
            ),
            format!(
                "{} already in the Archive · skipped",
                count(have_files, "file", "files")
            ),
        ];
        if empty > 0 {
            lines.push(format!(
                "{} empty · skipped, as they hold nothing",
                count(empty, "file", "files")
            ));
        }
        if unread > 0 {
            lines.push(format!(
                "{} could not be read on the drive · left out",
                count(unread, "file or folder", "files or folders")
            ));
        }
        lines
    } else {
        vec![
            "Each file is read once: new ones are copied, ones the Archive has are skipped".into(),
            format!(
                "The drive holds {}; the Archive has {} free",
                size_words(need),
                size_words(free)
            ),
        ]
    };
    let problem = if !enough && scanned {
        Some(format!(
            "The Archive has {} free; this needs {} and 1 GB to spare.",
            size_words(free),
            size_words(new_bytes)
        ))
    } else if !enough {
        Some(format!(
            "The Archive has {} free, and this drive holds {}. Scan it first to see how much of it is new.",
            size_words(free),
            size_words(need)
        ))
    } else if scanned && new_files == 0 {
        Some("Every file on this drive is in the Archive already. Nothing to copy.".to_string())
    } else {
        None
    };
    Ok(json!({
        "id": id, "target": target, "scanned": scanned, "files": new_files, "bytes": new_bytes,
        "have": have_files, "haveBytes": have_bytes, "empty": empty, "unread": unread,
        "used": used, "need": need, "free": free, "enough": enough, "lines": lines,
        "problem": problem,
    }))
}

fn on_disk(root: &Folder, path: &[u8]) -> bool {
    let (above, name) = split(path);
    root.open_names(&above)
        .ok()
        .and_then(|f| f.stat_maybe(&name).ok().flatten())
        .is_some()
}

/// The press of Copy to Archive on a Plan, by the person who made the Plan and no one else
/// (ruling M11), so History names who really pressed it.
pub fn start_copy(conn: &Connection, who: &Who, id: i64) -> Result<()> {
    let (state, drive, expires, by): (String, String, i64, String) = conn
        .query_row(
            "SELECT state,drive,created,who_key FROM drive_copies WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| Refusal::new("That Plan is gone. Make a new one."))?;
    if by != who.key() {
        return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
    }
    if state != "planned" {
        return refuse("That Plan was used already.");
    }
    if db::now() - expires > 3600 {
        return refuse("That Plan is more than an hour old. Make a new one.");
    }
    if busy_on(conn, std::slice::from_ref(&drive))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])?;
    Ok(())
}

struct CopyRow {
    drive: String,
    part: String,
    label: String,
    path: String,
    who: String,
    who_key: String,
    target: Vec<u8>,
    step: String,
    own_scan: Option<i64>,
}

/// Runs Copy to Archive. A restart goes on where it was: the files done are known from the
/// job's own list of the drive. Returns whether anything may have changed in the Archive.
pub fn run_copy(conn: &Connection, engine: &Engine, gate: &Gate, id: i64) -> Result<bool> {
    let (row, state) = conn.query_row(
        "SELECT drive,part,label,path,who,target,step,own_scan,state,who_key FROM drive_copies
          WHERE id=?1",
        [id],
        |r| {
            Ok((
                CopyRow {
                    drive: r.get(0)?,
                    part: r.get(1)?,
                    label: r.get(2)?,
                    path: r.get(3)?,
                    who: r.get(4)?,
                    target: r.get(5)?,
                    step: r.get(6)?,
                    own_scan: r.get(7)?,
                    who_key: r.get(9)?,
                },
                r.get::<_, String>(8)?,
            ))
        },
    )?;
    if state == "stopping" {
        conn.execute(
            "UPDATE drive_copies SET state='stopped', finished=?2, message='Stopped before it began.' WHERE id=?1",
            params![id, db::now()],
        )?;
        end_own_scan(conn, id, "stopped")?;
        return Ok(false);
    }
    if !matches!(state.as_str(), "waiting" | "running") {
        return Ok(false);
    }
    let first = state == "waiting";
    conn.execute(
        "UPDATE drive_copies SET state='running', started=coalesce(started,?2) WHERE id=?1",
        params![id, db::now()],
    )?;
    if first {
        engine.log(
            Some(conn),
            &row.who,
            "drive",
            "",
            &format!(
                "Copy to Archive began: {} into {}.",
                row.label,
                lossy(&row.target)
            ),
            json!({"copy": id}),
        )?;
    }
    let result = copy_steps(conn, engine, gate, id, &row);
    if let Ok(root) = engine.root() {
        let _ = clean_parts(conn, &root, id, &row.target);
    }
    let copied: i64 = conn.query_row("SELECT copied FROM drive_copies WHERE id=?1", [id], |r| {
        r.get(0)
    })?;
    let after = if copied == 0 {
        "Nothing was copied."
    } else {
        "The files copied so far stay in the Archive."
    };
    let (state, text) = match result {
        Ok(Some(text)) => ("done", text),
        Ok(None) => ("stopped", format!("Copy to Archive stopped. {after}")),
        Err(e) if e.is::<Stopped>() => return Err(e),
        Err(e) => {
            let reason = match e.downcast_ref::<Refusal>() {
                Some(r) => r.text.clone(),
                None => e.to_string(),
            };
            // A reason may end in "?" already: no stop is added after it.
            let end = if reason.ends_with(['.', '?', '!']) {
                ""
            } else {
                "."
            };
            (
                "failed",
                format!("Copy to Archive stopped: {reason}{end} {after}"),
            )
        }
    };
    conn.execute(
        "UPDATE drive_copies SET state=?2, finished=?3, message=?4 WHERE id=?1",
        params![id, state, db::now(), text],
    )?;
    end_own_scan(conn, id, if state == "done" { "done" } else { "stopped" })?;
    engine.log(
        Some(conn),
        &row.who,
        "drive",
        "",
        &text,
        json!({"copy": id}),
    )?;
    Ok(true)
}

/// The job's own list of the drive is closed: done, it stands for a finished scan (so Look
/// inside works and the drive shows as all in the Archive); otherwise it only keeps the
/// fingerprints it made.
fn end_own_scan(conn: &Connection, id: i64, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE drive_scans SET state=?2, step='', finished=?3,
                message=CASE WHEN ?2='done' THEN 'Made by Copy to Archive.' ELSE 'Copy to Archive did not finish.' END
          WHERE id=(SELECT own_scan FROM drive_copies WHERE id=?1) AND state='copying'",
        params![id, state, db::now()],
    )?;
    Ok(())
}

/// A fingerprint from an earlier scan or copy of the drive, with the facts the file had then.
struct Known {
    size: i64,
    mtime_ns: i64,
    ctime_ns: Option<i64>,
    ino: Option<i64>,
    hash: Vec<u8>,
    have: bool,
}

impl Known {
    /// Whether the fingerprint still holds: the file has the same size, modified time, change
    /// time and inode, the facts the Archive's scan trusts. A program may change content and
    /// put size and modified time back (VeraCrypt does); the change time shows it. A fact
    /// that differs, or was not written down, means "read it again", never "the same".
    fn holds_for(&self, size: i64, mtime_ns: i64, ctime_ns: Option<i64>, ino: Option<i64>) -> bool {
        self.size == size
            && self.mtime_ns == mtime_ns
            && self.ctime_ns.is_some()
            && self.ctime_ns == ctime_ns
            && self.ino.is_some()
            && self.ino == ino
    }
}

/// One file of the job's own list.
struct Item {
    n: i64,
    rel: Vec<u8>,
    size: i64,
    mtime_ns: i64,
    ctime_ns: Option<i64>,
    ino: Option<i64>,
    state: String,
}

/// Running figures of a copy.
#[derive(Default)]
struct Tally {
    done_files: i64,
    done_bytes: i64,
    copied: i64,
    copied_bytes: i64,
    skipped: i64,
    skipped_bytes: i64,
    failed: i64,
    failed_bytes: i64,
    empty: i64,
    how: HowDecided,
}

impl Tally {
    fn count(&mut self, state: &str, size: i64) {
        self.done_files += 1;
        self.done_bytes += size;
        match state {
            "copied" => {
                self.copied += 1;
                self.copied_bytes += size;
            }
            "have" => {
                self.skipped += 1;
                self.skipped_bytes += size;
            }
            "empty" => self.empty += 1,
            _ => {
                self.failed += 1;
                self.failed_bytes += size;
            }
        }
    }
}

/// What became of one drive file, to be written down with the next save.
struct Outcome {
    n: i64,
    state: &'static str,
    hash: Option<Vec<u8>>,
    archive: Option<Vec<u8>>,
    /// How it was told apart from the Archive's files, or found among them.
    how: Option<Decided>,
}

fn copy_steps(
    conn: &Connection,
    engine: &Engine,
    gate: &Gate,
    id: i64,
    row: &CopyRow,
) -> Result<Option<String>> {
    let drive = open_drive(&engine.config, &row.path)?;
    let root = engine.root()?;
    if root.is_read_only().unwrap_or(true) {
        return refuse(format!("{} is mounted read-only", engine.config.root.name));
    }
    // This job's part-file left by a cut (a crash, a power cut) goes first.
    clean_parts(conn, &root, id, &row.target)?;
    let target = make_folders(&root, &row.target, None)?;
    let parts = Parts { conn, job: id };
    let lists = Lists {
        parts: &parts,
        target: &target,
        target_path: &row.target,
        paths: archive_paths_for(conn, &row.who_key)?,
    };
    // 1. The job's own list of the drive. It is kept as a scan of the drive, so the next copy
    // or scan can use the fingerprints this one makes.
    let own = match row.own_scan {
        Some(own) => own,
        None => {
            conn.execute(
                "INSERT INTO drive_scans(drive,part,label,path,who,who_key,state,step,created)
                 VALUES(?1,?2,?3,?4,?5,?6,'copying','list',?7)",
                params![
                    row.drive,
                    row.part,
                    row.label,
                    row.path,
                    row.who,
                    row.who_key,
                    db::now()
                ],
            )?;
            let own = conn.last_insert_rowid();
            conn.execute(
                "UPDATE drive_copies SET own_scan=?2 WHERE id=?1",
                params![id, own],
            )?;
            own
        }
    };
    if row.step != "copy" {
        conn.execute(
            "UPDATE drive_copies SET step='list', files=0, bytes=0, done_files=0, done_bytes=0 WHERE id=?1",
            [id],
        )?;
        let listed = list_into(
            conn,
            &drive,
            own,
            || stopping(conn, "drive_copies", id, gate),
            |files, bytes| {
                conn.execute(
                    "UPDATE drive_copies SET files=?2, bytes=?3 WHERE id=?1",
                    params![id, files, bytes],
                )?;
                Ok(())
            },
        )?;
        let Some((files, bytes, _)) = listed else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE drive_copies SET step='copy', files=?2, bytes=?3 WHERE id=?1",
            params![id, files, bytes],
        )?;
        conn.execute("UPDATE drive_scans SET step='copy' WHERE id=?1", [own])?;
    }
    // 2. What is known already: fingerprints from earlier scans and copies of this drive. The
    // newest scan that saw a file wins, also when it kept no fingerprint of it. On FAT and
    // exFAT the change time and inode cannot show a change, so nothing is known there.
    let mut seen: HashMap<Vec<u8>, Option<Known>> = HashMap::new();
    if !drive.times_untrusted().unwrap_or(true) {
        let mut stmt = conn.prepare(
            "SELECT f.rel,f.size,f.mtime_ns,f.ctime_ns,f.ino,f.hash,f.state FROM drive_files f
               JOIN drive_scans s ON s.id=f.scan
              WHERE s.drive=?1 AND f.scan<>?2 ORDER BY f.scan",
        )?;
        let mut rows = stmt.query(params![row.drive, own])?;
        while let Some(r) = rows.next()? {
            let state: String = r.get(6)?;
            let hash: Option<Vec<u8>> = r.get(5)?;
            let known = match hash {
                Some(hash) => Some(Known {
                    size: r.get(1)?,
                    mtime_ns: r.get(2)?,
                    ctime_ns: r.get(3)?,
                    ino: r.get(4)?,
                    hash,
                    have: state == "have" || state == "copied",
                }),
                None => None,
            };
            seen.insert(r.get(0)?, known);
        }
    }
    let known: HashMap<Vec<u8>, Known> = seen
        .into_iter()
        .filter_map(|(rel, k)| Some((rel, k?)))
        .collect();
    let items: Vec<Item> = conn
        .prepare(
            "SELECT n,rel,size,mtime_ns,ctime_ns,ino,state FROM drive_files WHERE scan=?1 ORDER BY n",
        )?
        .query_map([own], |r| {
            Ok(Item {
                n: r.get(0)?,
                rel: r.get(1)?,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                ctime_ns: r.get(4)?,
                ino: r.get(5)?,
                state: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let todo = |it: &Item| it.state == "listed" || it.state == "new";
    let mut archive = Archive::new(conn, Some(&root))?;
    // Files done before a restart are counted, and the ones copied are Archive files now.
    let mut t = Tally::default();
    {
        let mut stmt = conn.prepare(
            "SELECT n,size,hash,archive FROM drive_files WHERE scan=?1 AND state='copied'",
        )?;
        let mut rows = stmt.query([own])?;
        while let Some(r) = rows.next()? {
            let size: i64 = r.get(1)?;
            let (Some(hash), Some(at)) = (r.get::<_, Option<Vec<u8>>>(2)?, r.get(3)?) else {
                continue;
            };
            archive.add(size, hash, at);
        }
    }
    for it in items.iter().filter(|it| !todo(it)) {
        t.count(&it.state, it.size);
    }
    // How the files done before a restart were decided is kept with the job.
    t.how = conn.query_row(
        "SELECT by_size,by_quick,by_full FROM drive_copies WHERE id=?1",
        [id],
        |r| {
            Ok(HowDecided {
                size: r.get(0)?,
                quick: r.get(1)?,
                full: r.get(2)?,
            })
        },
    )?;
    // 3. Room for the worst case: every file not known to be in the Archive is new.
    let worst: i64 = items
        .iter()
        .filter(|it| todo(it) && it.size > 0)
        .filter(|it| {
            !known
                .get(&it.rel)
                .is_some_and(|k| k.have && k.holds_for(it.size, it.mtime_ns, it.ctime_ns, it.ino))
        })
        .map(|it| it.size)
        .sum();
    let free = free_space(&target).unwrap_or(i64::MAX);
    if free < worst.saturating_add(KEEP_FREE) {
        return Err(Refusal::not_allowed(format!(
            "the Archive has {} free, and this copy may need up to {} and 1 GB to spare. Scan the drive first to see how much of it is new, or make room",
            size_words(free),
            size_words(worst)
        ))
        .into());
    }
    // 4. Each file, read once.
    let mut why: HashMap<i64, String> = HashMap::new();
    let mut pending: Vec<Outcome> = Vec::new();
    let mut since = Instant::now();
    for it in items.iter().filter(|it| todo(it)) {
        if since.elapsed() > Duration::from_millis(700) {
            save(conn, id, own, &mut pending, &t)?;
            if stopping(conn, "drive_copies", id, gate)? {
                write_lists(conn, &lists, own, &why);
                return Ok(None);
            }
            since = Instant::now();
        }
        let outcome = one_file(
            &drive,
            &root,
            &target,
            &row.target,
            &parts,
            it,
            known.get(&it.rel),
            &mut archive,
            gate,
        );
        let outcome = match outcome {
            Ok(o) => o,
            Err(e) if e.is::<Stopped>() => {
                save(conn, id, own, &mut pending, &t)?;
                return Err(e);
            }
            Err(e) => match e.downcast::<Refusal>() {
                // A full Archive stops everything; one unreadable file does not.
                Ok(r) if r.not_allowed => {
                    save(conn, id, own, &mut pending, &t)?;
                    write_lists(conn, &lists, own, &why);
                    return Err(r.into());
                }
                Ok(r) => {
                    why.insert(it.n, r.text);
                    failed(it.n)
                }
                Err(e) => {
                    why.insert(it.n, e.to_string());
                    failed(it.n)
                }
            },
        };
        if outcome.state == "copied"
            && let (Some(h), Some(at)) = (&outcome.hash, &outcome.archive)
        {
            archive.add(it.size, h.clone(), at.clone());
        }
        t.count(outcome.state, it.size);
        if let Some(how) = outcome.how {
            t.how.add(how);
        }
        pending.push(outcome);
    }
    save(conn, id, own, &mut pending, &t)?;
    write_lists(conn, &lists, own, &why);
    // The job's list now stands for a scan of the drive.
    conn.execute(
        "UPDATE drive_scans SET done_files=files, done_bytes=bytes, new_files=?2, new_bytes=?3,
                have_files=?4, have_bytes=?5, empty_files=?6, by_size=?7, by_quick=?8, by_full=?9
          WHERE id=?1",
        params![
            own,
            t.failed,
            t.failed_bytes,
            t.copied + t.skipped,
            t.copied_bytes + t.skipped_bytes,
            t.empty,
            t.how.size,
            t.how.quick,
            t.how.full
        ],
    )?;
    let mut text = format!(
        "Copied {} ({}) from {} into {}; {} already in the Archive.",
        count(t.copied, "file", "files"),
        size_words(t.copied_bytes),
        row.label,
        lossy(&row.target),
        count(t.skipped, "file was", "files were"),
    );
    text.push(' ');
    text.push_str(&drive_match::words(&t.how));
    if t.failed > 0 {
        text.push_str(&format!(
            " {} could not be copied; see not-copied.csv there.",
            count(t.failed, "file", "files")
        ));
    }
    Ok(Some(text))
}

fn failed(n: i64) -> Outcome {
    Outcome {
        n,
        state: "new",
        hash: None,
        archive: None,
        how: None,
    }
}

/// Writes down what became of the files since the last save, with the job's figures.
fn save(conn: &Connection, id: i64, own: i64, pending: &mut Vec<Outcome>, t: &Tally) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    {
        let mut set = tx.prepare_cached(
            "UPDATE drive_files SET state=?3, hash=?4, archive=?5 WHERE scan=?1 AND n=?2",
        )?;
        for o in pending.drain(..) {
            set.execute(params![own, o.n, o.state, o.hash, o.archive])?;
        }
    }
    tx.execute(
        "UPDATE drive_copies SET done_files=?2, done_bytes=?3, copied=?4, skipped=?5, failed=?6,
                copied_bytes=?7, by_size=?8, by_quick=?9, by_full=?10 WHERE id=?1",
        params![
            id,
            t.done_files,
            t.done_bytes,
            t.copied,
            t.skipped,
            t.failed,
            t.copied_bytes,
            t.how.size,
            t.how.quick,
            t.how.full
        ],
    )?;
    tx.commit()?;
    Ok(())
}

/// One drive file: skipped unread when a fingerprint says the Archive has it, otherwise copied
/// once into a part-file while it is fingerprinted, then kept or taken away.
#[allow(clippy::too_many_arguments)]
fn one_file(
    drive: &Folder,
    root: &Folder,
    target: &Folder,
    target_path: &[u8],
    parts: &Parts,
    it: &Item,
    known: Option<&Known>,
    archive: &mut Archive,
    gate: &Gate,
) -> Result<Outcome> {
    if it.size == 0 {
        return Ok(Outcome {
            n: it.n,
            state: "empty",
            hash: None,
            archive: None,
            how: None,
        });
    }
    let shown = lossy(&it.rel);
    let (above, name) = split(&it.rel);
    let from_dir = drive
        .open_names(&above)
        .map_err(|e| Refusal::new(format!("{shown}: cannot open its folder ({e})")))?;
    let st = from_dir
        .stat(&name)
        .map_err(|e| Refusal::new(format!("{shown}: cannot be found ({e})")))?;
    if st.kind != Kind::File {
        return refuse(format!("{shown} is not a plain file any more"));
    }
    // A fingerprint from before counts while the file is just as it was then.
    let known =
        known.filter(|k| k.holds_for(st.size, st.mtime_ns, Some(st.ctime_ns), Some(st.ino)));
    if let Some(k) = known
        && let Some(at) = archive.find(st.size, &k.hash, None, gate)?
    {
        return Ok(Outcome {
            n: it.n,
            state: "have",
            hash: Some(k.hash.clone()),
            archive: Some(at),
            how: Some(Decided::Full),
        });
    }
    let src = from_dir
        .open_file(&name)
        .map_err(|e| Refusal::new(format!("{shown}: cannot be opened ({e})")))?;
    // How it will be told apart. `compare` is Some when the copy must be compared after it is
    // made (with the files a quick fingerprint left, or with every file of its size).
    let (how, mut compare): (Decided, Option<Option<Among>>) = if known.is_some() {
        (Decided::Full, None)
    } else if !archive.has_size(st.size) {
        (Decided::Size, None)
    } else {
        match quick_print(&src, st.size) {
            Ok(Some(q)) => {
                let among = archive.quick_matches(st.size, &q)?;
                if among.is_empty() {
                    (Decided::Quick, None)
                } else {
                    (Decided::Full, Some(Some(among)))
                }
            }
            Ok(None) => (Decided::Full, Some(None)),
            Err(e) => return refuse(format!("{shown}: cannot be read ({e})")),
        }
    };
    let free = free_space(target).unwrap_or(i64::MAX);
    if free < st.size.saturating_add(KEEP_FREE) {
        return Err(Refusal::not_allowed(format!(
            "the Archive is nearly full ({} free)",
            size_words(free)
        ))
        .into());
    }
    let file_mode = target.stat_self().map(|s| s.mode & 0o666).unwrap_or(0o644) | 0o600;
    // The part-file sits at the top of the job's folder; folders are made only for a keeper.
    let (part, written) = match parts.make(&src, target, &it.n.to_string(), file_mode, st.mtime_ns)
    {
        Ok(made) => made,
        Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOSPC) => {
            return Err(Refusal::not_allowed("the Archive is full").into());
        }
        Err(e) => return Err(anyhow!("{shown}: cannot be copied ({e})")),
    };
    let gone = |why: String| -> Result<Outcome> {
        parts.drop(target, &part);
        refuse(why)
    };
    let after = from_dir.stat(&name).ok();
    if !after.is_some_and(|a| {
        a.size == st.size
            && a.mtime_ns == st.mtime_ns
            && a.ctime_ns == st.ctime_ns
            && a.ino == st.ino
    }) {
        return gone(format!(
            "{shown}: it changed on the drive while it was copied, so the copy was taken away"
        ));
    }
    // A file that changed since its fingerprint was made (same time, other content) is
    // compared as if nothing were known.
    if known.is_some_and(|k| k.hash != written) {
        compare = Some(None);
    }
    // A copy whose content the Archive has: taken away again, nothing kept.
    if let Some(among) = compare {
        let found = match archive.find(st.size, &written, among.as_ref(), gate) {
            Ok(f) => f,
            Err(e) => {
                parts.drop(target, &part);
                return Err(e);
            }
        };
        if let Some(at) = found {
            parts.drop(target, &part);
            return Ok(Outcome {
                n: it.n,
                state: "have",
                hash: Some(written),
                archive: Some(at),
                how: Some(how),
            });
        }
    }
    // New: the copy is read back from the Archive and compared before it gets its name.
    let back = match target.open_file(&part.name) {
        Ok(fd) => fd,
        Err(e) => return gone(format!("{shown}: cannot read the copy back ({e})")),
    };
    let got = match hash_fd(&back, gate) {
        Ok(h) => h,
        Err(e) => {
            parts.drop(target, &part);
            return Err(e);
        }
    };
    if got != written {
        return gone(format!(
            "{shown}: the copy did not match the drive, so it was taken away"
        ));
    }
    let dir_rel = above.join(&b'/');
    let dir = match make_folders(root, &dir_rel, Some(target)) {
        Ok(d) => d,
        Err(e) => {
            parts.drop(target, &part);
            return Err(e);
        }
    };
    // Its name: the same as on the drive, or " (2)" when another file has it. The same name
    // with the same content is this file, copied before a restart.
    let mut final_name = name.clone();
    let mut k = 2;
    loop {
        match dir.stat_maybe(&final_name).map_err(|e| anyhow!("{e}"))? {
            None => break,
            Some(there) => {
                if there.kind == Kind::File && there.size == st.size {
                    let same = dir
                        .open_file(&final_name)
                        .ok()
                        .and_then(|fd| hash_fd(&fd, gate).ok())
                        .is_some_and(|h| h == written);
                    if same {
                        parts.drop(target, &part);
                        return Ok(Outcome {
                            n: it.n,
                            state: "copied",
                            hash: Some(written),
                            archive: Some(
                                [
                                    target_path,
                                    b"/",
                                    rel_with(&dir_rel, &final_name).as_slice(),
                                ]
                                .concat(),
                            ),
                            how: Some(how),
                        });
                    }
                }
                final_name = with_number(&name, k);
                k += 1;
            }
        }
    }
    if let Err(e) = disk::rename_new(target, &part.name, &dir, &final_name, "drive_copy_rename") {
        parts.drop(target, &part);
        return Err(anyhow!("{shown}: cannot be named ({e})"));
    }
    Ok(Outcome {
        n: it.n,
        state: "copied",
        hash: Some(written),
        archive: Some(
            [
                target_path,
                b"/",
                rel_with(&dir_rel, &final_name).as_slice(),
            ]
            .concat(),
        ),
        how: Some(how),
    })
}

/// One part-file of this job: its name at the top of the job's folder, and the device and
/// inode it had when it was made.
struct Part {
    name: Vec<u8>,
    dev: i64,
    ino: i64,
}

/// The part-files of one job. Each has a name of this job's own (`.tidydrive-part-drive-<job>-`)
/// and is written down with the job, device and inode, the moment it exists. So after a cut
/// only that very file is taken away; a file of the same name that is not it stays (ruling M2).
struct Parts<'a> {
    conn: &'a Connection,
    job: i64,
}

impl Parts<'_> {
    /// Copies `src` into a new part-file in `dir`. Returns the part and the BLAKE3 written.
    fn make(
        &self,
        src: &OwnedFd,
        dir: &Folder,
        what: &str,
        mode: u32,
        mtime_ns: i64,
    ) -> Result<(Part, Vec<u8>)> {
        let base = format!("drive-{}-{what}", self.job);
        let mut name = [PART, base.as_bytes()].concat();
        let mut k = 2;
        // A file of that name that is not written down as ours is left as it is.
        while !matches!(dir.stat_maybe(&name), Ok(None)) {
            if k > 100 {
                return Err(anyhow!("no free name for a part-file"));
            }
            name = [PART, format!("{base}.{k}").as_bytes()].concat();
            k += 1;
        }
        let mut made: Option<(i64, i64)> = None;
        let mut noted: Result<()> = Ok(());
        let hash = disk::copy_new_noted(src, dir, &name, mode, mtime_ns, &mut |st| {
            made = Some((st.dev, st.ino));
            noted = self
                .conn
                .execute(
                    "UPDATE drive_copies SET part_name=?2, part_dev=?3, part_ino=?4 WHERE id=?1",
                    params![self.job, name, st.dev, st.ino],
                )
                .map(drop)
                .map_err(anyhow::Error::from);
            noted.as_ref().map_err(|_| rustix::io::Errno::IO).copied()
        });
        noted?;
        let hash = hash?;
        let (dev, ino) = made.ok_or_else(|| anyhow!("the part-file was not made"))?;
        Ok((Part { name, dev, ino }, hash))
    }

    /// Takes the part-file away again, only while it is the very file that was made.
    fn drop(&self, dir: &Folder, part: &Part) {
        let _ = disk::remove_own_part(dir, &part.name, part.dev, part.ino);
    }
}

/// Takes away this job's part-file left by a cut: only the one written down with the job, at
/// the top of its folder, and only while its name, device and inode all match.
fn clean_parts(conn: &Connection, root: &Folder, id: i64, target: &[u8]) -> Result<()> {
    let (name, dev, ino): (Option<Vec<u8>>, Option<i64>, Option<i64>) = conn.query_row(
        "SELECT part_name,part_dev,part_ino FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if let (Some(name), Some(dev), Some(ino)) = (name, dev, ino)
        && let Ok(dir) = root.open_names(&split_all(target))
    {
        // A file system that refuses now keeps the note, to be tried again on the next start.
        disk::remove_own_part(&dir, &name, dev, ino).map_err(|e| anyhow!("{e}"))?;
    }
    conn.execute(
        "UPDATE drive_copies SET part_name=NULL, part_dev=NULL, part_ino=NULL WHERE id=?1",
        [id],
    )?;
    Ok(())
}

/// Makes the folders of `path` below the root that are missing, each like the folder above it.
fn make_folders(root: &Folder, path: &[u8], start: Option<&Folder>) -> Result<Folder> {
    let names = split_all(path);
    let mut at = match start {
        Some(f) => f.open_self(),
        None => root.open_self(),
    }
    .map_err(|e| anyhow!("cannot open the Archive: {e}"))?;
    for name in names {
        if at.stat_maybe(&name).map_err(|e| anyhow!("{e}"))?.is_none() {
            let st = at.stat_self().map_err(|e| anyhow!("{e}"))?;
            at.make_folder(&name, st.mode | 0o700)
                .map_err(|e| anyhow!("cannot make the folder {}: {e}", lossy(&name)))?;
            let _ = at.set_folder_owner_mode(&name, st.mode & 0o7777, st.uid, st.gid);
        }
        at = at
            .open(&name)
            .map_err(|e| anyhow!("cannot open the folder {}: {e}", lossy(&name)))?;
    }
    Ok(at)
}

fn with_number(name: &[u8], k: usize) -> Vec<u8> {
    let dot = name.iter().rposition(|b| *b == b'.').filter(|d| *d > 0);
    match dot {
        Some(d) => [&name[..d], format!(" ({k})").as_bytes(), &name[d..]].concat(),
        None => [name, format!(" ({k})").as_bytes()].concat(),
    }
}

fn rel_with(dir: &[u8], name: &[u8]) -> Vec<u8> {
    if dir.is_empty() {
        name.to_vec()
    } else {
        [dir, b"/", name].concat()
    }
}

/// One cell of a list. A drive file may be named like a formula ("=HYPERLINK(...).txt"), and
/// spreadsheets would run it, so the same mark goes in front as in the findings export.
fn csv_field(text: &str) -> String {
    let text = crate::export::safe_cell(text);
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// What the lists of one job need: where they go, and which Archive paths the person who
/// planned the copy may read in them.
struct Lists<'a> {
    parts: &'a Parts<'a>,
    target: &'a Folder,
    target_path: &'a [u8],
    paths: ArchivePaths,
}

/// The Archive paths the planner of a copy may see, from the key kept with the Plan.
fn archive_paths_for(conn: &Connection, who_key: &str) -> Result<ArchivePaths> {
    let who = match who_key {
        "owner" => Some(Who::Owner),
        key => match key
            .strip_prefix("family:")
            .and_then(|n| n.parse::<i64>().ok())
        {
            Some(id) => crate::auth::family(conn, id)?.map(|(name, folders)| Who::Family {
                id,
                name,
                folders: folders.into_iter().map(String::into_bytes).collect(),
            }),
            None => None,
        },
    };
    match who {
        Some(who) => ArchivePaths::of(conn, &who),
        None => Ok(ArchivePaths::none()),
    }
}

/// copied.csv, skipped.csv and, when needed, not-copied.csv in the target folder, from the
/// job's own list. They are for the person; a list that cannot be written undoes nothing.
/// Where a skipped file's copy is, is given only when the planner may see that place (or it
/// is in this job's own folder); otherwise the list says "in the Archive".
fn write_lists(conn: &Connection, lists: &Lists, own: i64, why: &HashMap<i64, String>) {
    let mut copied = String::from("drive path,size,blake3,copied to\n");
    let mut skipped = String::from("drive path,size,blake3,already in the Archive at\n");
    let mut failed = String::from("drive path,why\n");
    let mut any_failed = false;
    let rows = conn
        .prepare(
            "SELECT n,rel,size,hash,archive,state FROM drive_files
              WHERE scan=?1 AND state IN ('copied','have','new','reserved') ORDER BY n",
        )
        .and_then(|mut stmt| {
            stmt.query_map([own], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()
        });
    let Ok(rows) = rows else { return };
    let ours = [lists.target_path, b"/"].concat();
    for (n, rel, size, hash, at, state) in rows {
        let at = at.unwrap_or_default();
        let shown = if at.is_empty() || at.starts_with(&ours) || lists.paths.shows(&at) {
            lossy(&at)
        } else {
            "in the Archive".into()
        };
        let line = |out: &mut String| {
            out.push_str(&format!(
                "{},{},{},{}\n",
                csv_field(&lossy(&rel)),
                size,
                hex::encode(hash.as_deref().unwrap_or_default()),
                csv_field(&shown)
            ));
        };
        match state.as_str() {
            "copied" => line(&mut copied),
            "have" => line(&mut skipped),
            _ => {
                any_failed = true;
                let reason = if state == "reserved" {
                    "its name is kept for TidyDrive's own use"
                } else {
                    why.get(&n)
                        .map(String::as_str)
                        .unwrap_or("could not be copied")
                };
                failed.push_str(&format!(
                    "{},{}\n",
                    csv_field(&lossy(&rel)),
                    csv_field(reason)
                ));
            }
        }
    }
    let _ = write_list(lists.parts, lists.target, "copied.csv", &copied);
    let _ = write_list(lists.parts, lists.target, "skipped.csv", &skipped);
    if any_failed {
        let _ = write_list(lists.parts, lists.target, "not-copied.csv", &failed);
    }
}

fn write_list(parts: &Parts, dir: &Folder, name: &str, text: &str) -> Result<()> {
    let mode = dir.stat_self().map(|s| s.mode & 0o666).unwrap_or(0o644) | 0o600;
    let tmp = memory_file(text.as_bytes())?;
    let (part, _) = parts.make(&tmp, dir, name, mode, db::now() * 1_000_000_000)?;
    let mut final_name = name.as_bytes().to_vec();
    let mut k = 2;
    while dir.stat_maybe(&final_name).ok().flatten().is_some() {
        final_name = with_number(name.as_bytes(), k);
        k += 1;
    }
    disk::rename_new(dir, &part.name, dir, &final_name, "drive_list_rename").map_err(|e| {
        parts.drop(dir, &part);
        anyhow!("{e}")
    })?;
    Ok(())
}

/// copy_new reads with pread, so the list is put in an unnamed file in memory first.
fn memory_file(text: &[u8]) -> Result<OwnedFd> {
    let fd = rustix::fs::memfd_create("tidydrive-list", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(|e| anyhow!("{e}"))?;
    let mut f = std::fs::File::from(fd);
    f.write_all(text)?;
    Ok(OwnedFd::from(f))
}

#[cfg(test)]
mod tests {
    use super::csv_field;

    #[test]
    fn list_cells_never_start_a_formula() {
        for bad in [
            "=1+1.txt", "+1.txt", "-1.txt", "@a.txt", "\ta.txt", "\ra.txt",
        ] {
            assert!(
                csv_field(bad).trim_start_matches('"').starts_with('\''),
                "{bad:?}"
            );
        }
        assert_eq!(csv_field("=a,b.txt"), "\"'=a,b.txt\"");
        assert_eq!(csv_field("Photos/=a.jpg"), "Photos/=a.jpg");
        assert_eq!(csv_field("say \"hi\".txt"), "\"say \"\"hi\"\".txt\"");
    }
}
