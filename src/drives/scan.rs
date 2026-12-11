//! A scan of one drive against the Archive's index: every file listed, then matched by content.

use super::*;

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

pub(super) fn scan_steps(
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

#[derive(Default)]
pub(super) struct Tally {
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

pub(super) fn set_file(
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
