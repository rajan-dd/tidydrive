//! A scan of one drive against the Archive's index: every file listed, then matched by content.

use super::*;
use crate::online::Here;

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
        "INSERT INTO drive_scans(drive,part,label,path,who,who_key,state,created,mark)
         VALUES(?1,?2,?3,?4,?5,?6,'waiting',?7,?8)",
        params![
            key,
            part["id"].as_str().unwrap_or(""),
            shown_name(part),
            path,
            who,
            who_key,
            db::now(),
            mark::of(part)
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
    // A copy from a Windows share is never resumed (file 12 P 9, the plan's section 6 A 4):
    // nothing is read on a share at start. What it copied and checked stays.
    conn.execute(
        "UPDATE drive_scans SET state='partial', finished=?1, message='Copy to Archive did not finish.'
          WHERE id IN (SELECT own_scan FROM drive_copies
                        WHERE drive LIKE 'share:%' AND state IN ('waiting','running'))",
        [db::now()],
    )?;
    conn.execute(
        "UPDATE drive_copies SET state='stopped', finished=?1,
                message='TidyDrive restarted. The files copied and checked so far stay in the Archive.'
          WHERE drive LIKE 'share:%' AND state IN ('waiting','running')",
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
    let (key, state): (String, String) = conn.query_row(
        "SELECT drive,state FROM drive_scans WHERE id=?1",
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
    let result = scan_steps(conn, config, gate, id, &key);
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
    key: &str,
) -> Result<bool> {
    conn.execute(
        "UPDATE drive_scans SET state='running', step='list', files=0, bytes=0, done_files=0, done_bytes=0, proved=0, proof_bytes=0, online=0, message='' WHERE id=?1",
        [id],
    )?;
    // Where this very drive is open now, not where it was when the scan was asked for: another
    // drive may be there (after a restart, or a clone plugged in since).
    let kept: Option<String> =
        conn.query_row("SELECT mark FROM drive_scans WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    let super::ident::OpenNow {
        path,
        miss,
        kept: drive_kept,
        ..
    } = super::open_now(config, key, kept.as_deref())?;
    conn.execute(
        "UPDATE drive_scans SET path=?2, incomplete=?3 WHERE id=?1",
        params![id, path, miss],
    )?;
    let drive = open_drive(config, &path)?;
    // 1. Every file, folder by folder.
    let listed = list_into(
        conn,
        &drive,
        id,
        id,
        || {
            drive_kept.still_here()?;
            stopping(conn, "drive_scans", id, gate)
        },
        |_, _| Ok(()),
    )?;
    if listed.is_none() {
        return Ok(false);
    }
    // 2. Each file against the Archive, by content: by size when it can, then by a quick
    // fingerprint of parts of the file, and only then by reading it in full.
    conn.execute("UPDATE drive_scans SET step='compare' WHERE id=?1", [id])?;
    let root = Folder::open_path(&config.root.path).ok();
    // What is read of the Archive to be sure is written down for the card, with the words of a
    // wait, and the scan's Stop is asked for between blocks.
    let beat = |read: i64, words: &str| -> Result<bool> {
        conn.execute(
            "UPDATE drive_scans SET proof_bytes=?2, message=?3 WHERE id=?1",
            params![id, read, words],
        )?;
        stopping(conn, "drive_scans", id, gate)
    };
    let watch = Watch::new(&beat, 0);
    let mut archive = Archive::new(conn, root.as_ref())?.watched(&watch);
    let rows: Vec<(i64, Vec<u8>, i64)> = conn
        .prepare(
            "SELECT n,rel,size FROM drive_files WHERE scan=?1 AND state NOT IN (?2,?3) ORDER BY n",
        )?
        .query_map(params![id, UNREAD, ONLINE], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut t = Tally::default();
    // Names the list could not read, and files that are online only, keep their rows as they
    // are, and are done.
    let listed_files: i64 =
        conn.query_row("SELECT files FROM drive_scans WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    t.done_files = listed_files - rows.len() as i64;
    let mut since = std::time::Instant::now();
    for (k, (fnum, rel, size)) in rows.iter().enumerate() {
        if since.elapsed() > Duration::from_millis(700) || k + 1 == rows.len() {
            drive_kept.still_here()?;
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
        let was = disk::stat_fd(&fd).ok().filter(|st| st.size == *size);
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
        // A file that changed while it was read is not matched: what was read is not what it is.
        crate::safe::failpoint::slow("drive_file_read");
        if was.is_none_or(|was| {
            !disk::stat_fd(&fd).is_ok_and(|is| is.five_facts() == was.five_facts())
        }) {
            t.unread += 1;
            set_file(conn, id, *fnum, UNREAD, None, None)?;
            continue;
        }
        t.how.add(Decided::Full);
        let found = match archive.find(*size, &mine, among.as_ref(), gate) {
            Ok(found) => found,
            Err(e) if e.is::<crate::drive_copy::StopAsked>() => {
                t.save(conn, id)?;
                watch.flush();
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        match found {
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
    watch.flush();
    // Read to its end: is it still that drive, and could the kernel read all of it?
    drive_kept.still_here()?;
    let miss = super::ident::miss_at_end(config, key, kept.as_deref())?;
    conn.execute(
        "UPDATE drive_scans SET incomplete=?2 WHERE id=?1 AND coalesce(incomplete,'')=''",
        params![id, miss],
    )?;
    conn.execute(
        "UPDATE drive_scans SET state='done', step='', finished=?2, unread=unread+?3, proved=1, message='' WHERE id=?1",
        params![id, db::now(), t.unread],
    )?;
    // The folders TidyDrive changed before this scan began are as this scan saw them now
    // (brief 18 m): their words come back.
    conn.execute(
        "DELETE FROM drive_changed WHERE drive=(SELECT drive FROM drive_scans WHERE id=?1)
           AND at<(SELECT created FROM drive_scans WHERE id=?1)",
        [id],
    )?;
    Ok(true)
}

/// Lists every file on a drive into drive_files under `rows` (the scan itself, or a list made
/// beside it), the figures into `scan`, folder by folder, as 'listed', or as 'reserved' when its path holds a name kept for TidyDrive (see `reserved`).
/// `stop` is asked before each folder; `saved` is told the files and bytes so far after each
/// batch. Returns the files, bytes and unreadable entries, or None when asked to stop.
pub(crate) fn list_into(
    conn: &Connection,
    drive: &Folder,
    scan: i64,
    rows: i64,
    mut stop: impl FnMut() -> Result<bool>,
    mut saved: impl FnMut(i64, i64) -> Result<()>,
) -> Result<Option<(i64, i64, i64)>> {
    conn.execute("DELETE FROM drive_files WHERE scan=?1", [rows])?;
    let mut todo: Vec<Vec<u8>> = vec![Vec::new()];
    let (mut n, mut bytes, mut unread, mut online) = (0i64, 0i64, 0i64, 0i64);
    let mut batch: Vec<(Vec<u8>, disk::Stat, &str)> = Vec::new();
    // Folders written down as not read by the look at their marks: one row each, not a second
    // when they cannot be opened either.
    let mut noted: std::collections::HashSet<Vec<u8>> = Default::default();
    // What is not listed is counted, and the first of it named: a drive with such a thing is
    // never said to be in the Archive whole (ruling CL 3).
    let (mut left_n, mut left): (i64, Vec<String>) = (0, Vec::new());
    let mut leave = |rel: &[u8]| {
        left_n += 1;
        if left.len() < NAMED {
            left.push(lossy(rel));
        }
    };
    while let Some(rel) = todo.pop() {
        if stop()? {
            return Ok(None);
        }
        let folder = if rel.is_empty() {
            drive.open_self()
        } else {
            drive.open_names(&split_all(&rel))
        };
        // A folder that cannot be read is written down as that, and the list goes on to the
        // saving below: when it is the last folder, what was listed before it is saved too.
        let read = folder.and_then(|f| f.names().map(|names| (f, names)));
        let (folder, mut names) = match read {
            Ok((folder, names)) => (Some(folder), names),
            Err(_) => {
                if !noted.contains(&rel) {
                    unread_row(&mut batch, &rel, &mut unread);
                }
                (None, Vec::new())
            }
        };
        // In name order, so of two same files on the drive the first by name is the one kept.
        names.sort();
        let marks = folder.as_ref().map(|f| crate::online::In::folder(f.fd()));
        let mut below = Vec::new();
        for name in names {
            let child = if rel.is_empty() {
                name.clone()
            } else {
                [rel.as_slice(), b"/", &name].concat()
            };
            if super::passed_by(&rel, &name) {
                if name == SAFE_BIN {
                    leave(BIN_WORDS.as_bytes());
                } else {
                    leave(&child);
                }
                continue;
            }
            let Some(Ok(st)) = folder.as_ref().map(|f| f.stat(&name)) else {
                unread_row(&mut batch, &child, &mut unread);
                continue;
            };
            // Content that is not on the drive is never taken for what a read of it gives. A
            // folder with that mark is written down too, and what does show of it is looked at.
            let here = match (&marks, st.kind) {
                (Some(m), Kind::File | Kind::Folder) => m.name(&name),
                _ => Here::Yes,
            };
            match here {
                Here::Yes => {}
                Here::No => {
                    online += 1;
                    let st = disk::Stat {
                        size: if st.kind == Kind::File { st.size } else { 0 },
                        ..st
                    };
                    batch.push((child.clone(), st, ONLINE));
                }
                Here::Unsure | Here::Packed | Here::Fails(_) => {
                    unread_row(&mut batch, &child, &mut unread);
                    if st.kind == Kind::Folder {
                        noted.insert(child.clone());
                    }
                }
            }
            match st.kind {
                Kind::Folder => below.push(child),
                Kind::File if here != Here::Yes => {}
                Kind::File => {
                    bytes += st.size;
                    let state = if reserved(&child) {
                        "reserved"
                    } else {
                        "listed"
                    };
                    batch.push((child, st, state));
                }
                _ => leave(&child),
            }
        }
        below.reverse();
        todo.extend(below);
        if batch.len() >= 2000 || todo.is_empty() {
            let tx = db::begin_write(conn)?;
            {
                let mut put = tx.prepare_cached(
                    "INSERT INTO drive_files(scan,n,rel,size,mtime_ns,ctime_ns,ino,state)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                )?;
                for (rel, st, state) in batch.drain(..) {
                    put.execute(params![
                        rows,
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
                "UPDATE drive_scans SET files=?2, bytes=?3, unread=?4, online=?5 WHERE id=?1",
                params![scan, n, bytes, unread, online],
            )?;
            tx.commit()?;
            saved(n, bytes)?;
        }
    }
    conn.execute(
        "UPDATE drive_scans SET left_n=?2, left_names=?3 WHERE id=?1",
        params![scan, left_n, serde_json::to_string(&left)?],
    )?;
    Ok(Some((n, bytes, unread)))
}

/// What a drive's own Safe Bin is called among the things a scan did not look at.
const BIN_WORDS: &str = "this drive's Safe Bin";

/// How many names of things not read or not listed are said on a card.
pub(super) const NAMED: usize = 20;

/// A folder (open or list failed) or a name (stat failed) of a drive or share that could not be
/// read: never only counted, it is a row of the list with the state "unread", so a copy names it
/// in its list of what was not copied ("could not be read; not copied") and says it in its words
/// (planning, T8 part 3). The one helper for this, for every place that is walked.
pub(crate) fn unread_row(
    batch: &mut Vec<(Vec<u8>, disk::Stat, &str)>,
    rel: &[u8],
    unread: &mut i64,
) {
    *unread += 1;
    batch.push((rel.to_vec(), disk::Stat::default(), UNREAD));
}

/// The state of a listed thing that could not be read.
pub const UNREAD: &str = "unread";
/// The state of a listed thing whose content is not on the drive (`crate::online`).
pub const ONLINE: &str = "online";

/// What the list of a share for Copy to Archive found: files, bytes, names that could not be
/// read, the folders passed by or never looked at (each with its reason, for the list of files
/// not copied), and the words of a cap that ended it early, if one did.
pub(crate) struct ShareListed {
    pub files: i64,
    pub bytes: i64,
    pub unread: i64,
    pub left: Vec<(Vec<u8>, String)>,
    pub cap: Option<String>,
}

/// `list_into` for a Windows share (file 12 P 6 to 10): one name at a time from the share's top,
/// never through a link, never onto another device than `dev`, each folder listed and looked at
/// in one read within the share's limit. A folder deeper than `shares::DEPTH` is passed by and
/// named (it may be a loop), and so is a disk mounted inside the share; the walk goes on with
/// the rest (panel round 1, safety MUST 2). The folder and name caps end the walk: every folder
/// not looked at yet is named too. A read that fails on one folder is that folder's problem
/// when the share's top still answers (code MUST 1); otherwise the copy ends in the share's
/// words (`shares::ShareStopped`). With a choice (`chosen`), only the folders that may hold what
/// is chosen are walked, and only the chosen files listed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn list_share_into(
    conn: &Connection,
    top: &crate::fsread::Folder,
    dev: i64,
    name: &str,
    chosen: Option<&crate::drive_copy::pick::Chosen>,
    scan: i64,
    mut stop: impl FnMut() -> Result<bool>,
    mut saved: impl FnMut(i64, i64) -> Result<()>,
) -> Result<Option<ShareListed>> {
    use crate::fsread::{Kind as K, ReadError};
    use crate::shares::{Cap, cap_words};
    conn.execute("DELETE FROM drive_files WHERE scan=?1", [scan])?;
    // A failed read: the folder's own problem while the share's top answers (Ok), else the end.
    let failed = |e: ReadError| -> Result<()> { crate::shares::read_or_end(name, top, e) };
    let mut todo: Vec<(Vec<u8>, usize)> = vec![(Vec::new(), 0)];
    let (mut n, mut bytes, mut unread, mut online) = (0i64, 0i64, 0i64, 0i64);
    let (mut folders, mut names_seen) = (0usize, 0usize);
    let mut cap = None;
    let mut left: Vec<(Vec<u8>, String)> = Vec::new();
    let caps = crate::shares::caps();
    let mut batch: Vec<(Vec<u8>, disk::Stat, &str)> = Vec::new();
    while let Some((rel, depth)) = todo.pop() {
        if stop()? {
            return Ok(None);
        }
        if depth > caps.depth {
            // Passed by, named, and the walk goes on.
            left.push((folder_rel(rel), crate::shares::PASSED_DEEP.into()));
            if cap.is_none() {
                cap = Some(String::new());
            }
            continue;
        }
        folders += 1;
        if folders > caps.folders {
            cap = Some(cap_words(&rel, Cap::Folders));
            left.push((folder_rel(rel), crate::shares::NOT_LOOKED_AT.into()));
            break;
        }
        let folder = if rel.is_empty() {
            Ok(top.clone())
        } else {
            crate::shares::busy_retry(|| top.open_below(&split_all(&rel), dev))
        };
        let folder = match folder {
            Ok(f) => f,
            Err(ReadError::Other(c)) if c == rustix::io::Errno::XDEV.raw_os_error() => {
                left.push((folder_rel(rel), crate::shares::OTHER_DISK.into()));
                continue;
            }
            Err(e) => {
                failed(e)?;
                record_unread(&mut left, &mut unread, folder_rel(rel));
                continue;
            }
        };
        let mut names = match crate::shares::busy_retry(|| folder.names()) {
            Ok(names) => names,
            Err(e) => {
                failed(e)?;
                record_unread(&mut left, &mut unread, folder_rel(rel));
                continue;
            }
        };
        names_seen += names.len();
        if names_seen > caps.names {
            cap = Some(cap_words(&rel, Cap::Names));
            left.push((folder_rel(rel), crate::shares::NOT_LOOKED_AT.into()));
            break;
        }
        // In name order, so of two same files the first by name is the one kept.
        names.sort();
        names.retain(|name| !super::share_passed_by(&rel, name));
        let looked = match crate::shares::busy_retry(|| folder.look_many(names.clone())) {
            Ok(l) => l,
            Err(e) => {
                failed(e)?;
                record_unread(&mut left, &mut unread, folder_rel(rel));
                continue;
            }
        };
        let mut below = Vec::new();
        for (name, st) in looked {
            let child = if rel.is_empty() {
                name.clone()
            } else {
                [rel.as_slice(), b"/", &name].concat()
            };
            // Content that is not there is never taken for what a read of it gives; whether it
            // is there must be known (`crate::online`). A folder is opened all the same, and says
            // itself when it cannot be read.
            let st = st.and_then(|(st, here)| match here {
                Here::Unsure if st.kind == K::File => Err(ReadError::Denied),
                Here::Fails(e) if st.kind == K::File => Err(e.into()),
                here => Ok((st, here)),
            });
            let (st, here) = match st {
                Ok(got) => got,
                Err(e) => {
                    // A name that cannot be looked at (file or folder, not known): named too,
                    // while the share itself still answers.
                    if chosen.is_none_or(|c| c.holds(&child) || c.may_hold_below(&child)) {
                        failed(e)?;
                        record_unread(&mut left, &mut unread, child);
                    }
                    continue;
                }
            };
            match st.kind {
                // Another disk mounted inside the share is never walked into (MUST i), and is
                // named (safety SHOULD 4).
                K::Folder if st.dev != dev => {
                    if chosen.is_none_or(|c| c.may_hold_below(&child)) {
                        left.push((folder_rel(child), crate::shares::OTHER_DISK.into()));
                    }
                }
                K::Folder if chosen.is_none_or(|c| c.may_hold_below(&child)) => {
                    // As on a drive: written down too, and what does show of it is looked at.
                    // Not a folder on the way to what was ticked: that is not left out.
                    if here == Here::No && chosen.is_none_or(|c| c.holds(&child)) {
                        online += 1;
                        let empty = crate::fsread::Facts { size: 0, ..st };
                        batch.push((child.clone(), share_stat(&empty), ONLINE));
                    }
                    below.push((child, depth + 1))
                }
                K::File if chosen.is_some_and(|c| !c.holds(&child)) => {}
                K::File if here == Here::No => {
                    online += 1;
                    batch.push((child, share_stat(&st), ONLINE));
                }
                K::File => {
                    bytes += st.size;
                    let state = if reserved(&child) {
                        "reserved"
                    } else {
                        "listed"
                    };
                    batch.push((child, share_stat(&st), state));
                }
                K::Folder => {}
                // A link is never followed. It is named, as what it leads to may be only there.
                _ if chosen.is_none_or(|c| c.holds(&child)) => {
                    left.push((child, crate::shares::LINK.into()));
                }
                _ => {}
            }
        }
        below.reverse();
        todo.extend(below);
        if batch.len() >= 2000 || todo.is_empty() {
            put_batch(conn, scan, &mut n, &mut batch, [bytes, unread, online])?;
            saved(n, bytes)?;
        }
    }
    // After a folder or name cap: every folder never looked at is named.
    if cap.as_deref().is_some_and(|c| !c.is_empty()) {
        for (rel, _) in todo.drain(..).rev() {
            left.push((folder_rel(rel), crate::shares::NOT_LOOKED_AT.into()));
        }
    }
    put_batch(conn, scan, &mut n, &mut batch, [bytes, unread, online])?;
    saved(n, bytes)?;
    Ok(Some(ShareListed {
        files: n,
        bytes,
        unread,
        left,
        cap,
    }))
}

/// What a look at a file of a share found, as the list of a drive keeps it.
fn share_stat(st: &crate::fsread::Facts) -> disk::Stat {
    disk::Stat {
        kind: Kind::File,
        size: st.size,
        mtime_ns: st.mtime_ns,
        ctime_ns: st.ctime_ns,
        dev: st.dev,
        ino: st.ino,
        nlink: st.nlink,
        ..Default::default()
    }
}

/// A folder of a walk as the list of files not copied names it: with a "/" at its end.
fn folder_rel(rel: Vec<u8>) -> Vec<u8> {
    [rel.as_slice(), b"/"].concat()
}

/// A folder or a name that could not be read: counted as unread, and named in the list of files
/// not copied with the reason, never passed by in silence (safety round 2, MUST 3).
fn record_unread(left: &mut Vec<(Vec<u8>, String)>, unread: &mut i64, rel: Vec<u8>) {
    *unread += 1;
    left.push((rel, crate::shares::UNREAD.into()));
}

/// Writes a batch of listed files of a scan, with its figures so far.
fn put_batch(
    conn: &Connection,
    scan: i64,
    n: &mut i64,
    batch: &mut Vec<(Vec<u8>, disk::Stat, &str)>,
    [bytes, unread, online]: [i64; 3],
) -> Result<()> {
    let tx = db::begin_write(conn)?;
    {
        let mut put = tx.prepare_cached(
            "INSERT INTO drive_files(scan,n,rel,size,mtime_ns,ctime_ns,ino,state)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        )?;
        for (rel, st, state) in batch.drain(..) {
            put.execute(params![
                scan,
                *n,
                rel,
                st.size,
                st.mtime_ns,
                st.ctime_ns,
                st.ino,
                state
            ])?;
            *n += 1;
        }
    }
    tx.execute(
        "UPDATE drive_scans SET files=?2, bytes=?3, unread=?4, online=?5 WHERE id=?1",
        params![scan, *n, bytes, unread, online],
    )?;
    tx.commit()?;
    Ok(())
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
        "UPDATE drive_files SET state=?3, hash=?4, archive=?5, proved=(?3='have') WHERE scan=?1 AND n=?2",
    )?
    .execute(params![scan, n, state, hash, archive])?;
    Ok(())
}
