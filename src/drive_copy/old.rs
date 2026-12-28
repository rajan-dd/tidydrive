//! Copies made before second names (file 15 G): a finished Copy to Archive that left out files
//! the Archive had already can show them in its folder as second names, later. It works from
//! that copy's own list and the index, with every rule of part E; the drive need not be
//! plugged in. A job of its own (a row of `drive_copies` with `names_of` set), with progress,
//! Stop and one History line, and the same record of names as a copy makes (for Undo, F10).

use super::file::{Maker, TAKEN_AWAY, clean_parts};
use super::landing::Landing;
use super::link::{Linked, Linker};
use super::lists::{Lists, archive_paths_for, list_path, write_left_out, write_linked};
use super::*;

/// The files of copy `old` that were left out and have no second name yet: (n, rel, size,
/// fingerprint, where the match found it).
type Left = (i64, Vec<u8>, i64, Vec<u8>, Vec<u8>);

fn left_out(conn: &Connection, old: i64, own: i64) -> Result<Vec<Left>> {
    Ok(conn
        .prepare(
            "SELECT n,rel,size,hash,archive FROM drive_files
              WHERE scan=?2 AND state='have' AND hash IS NOT NULL AND archive IS NOT NULL AND size>0
                AND n NOT IN (SELECT n FROM drive_copy_links WHERE copy=?1 AND state='linked')
              ORDER BY n",
        )?
        .query_map(params![old, own], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?)
}

fn parent_of(path: &[u8]) -> &[u8] {
    path.iter()
        .rposition(|b| *b == b'/')
        .map_or(&b""[..], |cut| &path[..cut])
}

/// The folders copy `old` had below its own, as on the drive: every folder above a file that
/// arrived, copied or as a second name (backlog 19 a).
pub(super) fn folders_had(
    conn: &Connection,
    old: i64,
    own: i64,
) -> Result<std::collections::HashSet<Vec<u8>>> {
    let mut stmt = conn.prepare(
        "SELECT rel FROM drive_files WHERE scan=?2 AND (state='copied'
            OR n IN (SELECT n FROM drive_copy_links WHERE copy=?1 AND state='linked'))",
    )?;
    let mut rows = stmt.query(params![old, own])?;
    let mut out = std::collections::HashSet::new();
    while let Some(r) = rows.next()? {
        let rel: Vec<u8> = r.get(0)?;
        let mut at = parent_of(&rel);
        while !at.is_empty() && out.insert(at.to_vec()) {
            at = parent_of(at);
        }
    }
    Ok(out)
}

/// Whether copy `old` can still show left-out files as second names: it is a finished copy
/// with such files on its list, and a folder it made or was copied into is there. Its record is
/// then kept, however old it is (backlog 19 b).
pub fn may_show_later(conn: &Connection, config: &crate::config::Config, old: i64) -> Result<bool> {
    let left: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM drive_copies c JOIN drive_files f ON f.scan=c.own_scan
            WHERE c.id=?1 AND c.names_of IS NULL AND c.state IN ('done','stopped','failed')
              AND f.state='have' AND f.hash IS NOT NULL AND f.archive IS NOT NULL AND f.size>0
              AND f.n NOT IN (SELECT n FROM drive_copy_links WHERE copy=?1 AND state='linked'))",
        [old],
        |r| r.get(0),
    )?;
    if !left {
        return Ok(false);
    }
    let Ok(root) = Folder::open_path(&config.root.path) else {
        // Not known now: nothing is forgotten on a guess.
        return Ok(true);
    };
    let (target, dir): (Vec<u8>, Option<i64>) = conn.query_row(
        "SELECT target,target_dir FROM drive_copies WHERE id=?1",
        [old],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut places = vec![target.clone()];
    if let Some(dir) = dir {
        places.push(db::Paths::default().bytes(conn, dir, None)?);
    }
    let made: Vec<Vec<u8>> = conn
        .prepare("SELECT path FROM drive_copy_folders WHERE copy=?1 ORDER BY length(path)")?
        .query_map([old], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    // The folders above its own ("Drives", and the drive's) hold other copies too: that they are
    // there says nothing of this one.
    let above = |p: &[u8]| p != target && crate::paths::at_or_below(&target, p);
    places.extend(made.into_iter().filter(|p| !above(p)));
    Ok(places
        .iter()
        .any(|p| !p.is_empty() && root.open_names(&split_all(p)).is_ok()))
}

/// Said when the folder of an old copy is gone (planning AG MUST 1).
pub const COPY_FOLDER_GONE: &str = "The folder of this copy is not there any more: it was moved, removed, or renamed outside TidyDrive. No second name was made. The owner can say where it is now, below Earlier copies on the Drives and shares page.";

/// Said when another folder stands where the folder of an old copy was (planning AG MUST 1).
pub const COPY_FOLDER_OTHER: &str = "The folder at the place of this copy is not the folder this copy made: it was replaced outside TidyDrive. No second name was made.";

/// The folder of copy `old` now, as the very folder it must be (planning AG MUST 1, the rule
/// of 3a must-fix b), with that folder open when it is there:
/// - a picked folder is found again by its index id (followed after a rename by TidyDrive); a
///   new folder made below a picked one, by its written-down place, which follows its own
///   renames too, and only where that is not it by the pick's id and the new name;
/// - a folder the copy made must be on the disk at that path with the device and inode the
///   copy wrote down for it (`drive_copy_folders`);
/// - a copy that made no folder (nothing arrived) has none yet: nothing may stand there, and
///   the first second name makes it, written down with this copy.
///
/// Gone, or another folder there: refused. The top folder is never made again.
pub(super) fn copy_folder(
    conn: &Connection,
    engine: &Engine,
    root: &Folder,
    old: i64,
) -> Result<(Vec<u8>, Option<Folder>)> {
    let (stored, picked, new): (Vec<u8>, bool, Option<String>) = conn.query_row(
        "SELECT target,picked,target_new FROM drive_copies WHERE id=?1",
        [old],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let open = |path: &[u8]| root.open_names(&split_all(path));
    // The folder the copy made at its top, as it wrote it down when it made it.
    let made = made_top(conn, old, &stored)?;
    let new_below_pick = new.as_deref().is_some_and(|n| n != "[]");
    let at_stored = picked
        && new_below_pick
        && match (&made, open(&stored)) {
            (_, Err(_)) => false,
            (Some((Some(dev), Some(ino))), Ok(f)) => f
                .stat_self()
                .is_ok_and(|st| (st.dev, st.ino) == (*dev, *ino)),
            (Some(_), Ok(_)) => false,
            (None, Ok(f)) => {
                holds_a_copied_file(conn, engine, &f, &stored, &copied_files(conn, old)?)?
            }
        };
    let now = if picked && !at_stored {
        match super::plan::refind_target(conn, engine, old) {
            Ok(p) => p,
            Err(e)
                if e.downcast_ref::<Refusal>()
                    .is_some_and(|r| r.text == super::plan::PICKED_GONE) =>
            {
                return refuse(COPY_FOLDER_GONE);
            }
            Err(e) => return Err(e),
        }
    } else {
        stored.clone()
    };
    match made {
        Some((Some(dev), Some(ino))) => {
            let Ok(f) = open(&now) else {
                return refuse(COPY_FOLDER_GONE);
            };
            let st = f.stat_self().map_err(|e| anyhow!("{e}"))?;
            if (st.dev, st.ino) != (dev, ino) {
                return refuse(COPY_FOLDER_OTHER);
            }
            Ok((now, Some(f)))
        }
        // Its making was cut before it was written down whole: not known to be the copy's.
        Some(_) => match open(&now) {
            Ok(_) => refuse(COPY_FOLDER_OTHER),
            Err(_) => refuse(COPY_FOLDER_GONE),
        },
        // A picked folder itself, found again by its id.
        None if picked && !new_below_pick => match open(&now) {
            Ok(f) => Ok((now, Some(f))),
            Err(_) => refuse(COPY_FOLDER_GONE),
        },
        // No record. A copy that copied no file made no folder: nothing may stand there now
        // (open point (a), accepted). A copy that copied files and has no record was made
        // before folders were written down (before 3a went live): its folder is proved by a
        // file it copied (planning AH MUST 1).
        None => {
            let copied = copied_files(conn, old)?;
            if copied.is_empty() {
                if now.is_empty() || open(&now).is_ok() {
                    return refuse(COPY_FOLDER_OTHER);
                }
                return Ok((now, None));
            }
            let Ok(top) = open(&now) else {
                return refuse(COPY_FOLDER_GONE);
            };
            if holds_a_copied_file(conn, engine, &top, &now, &copied)? {
                Ok((now, Some(top)))
            } else {
                refuse(COPY_FOLDER_UNPROVEN)
            }
        }
    }
}

/// What copy `old` wrote down of its own folder, which is at `at` now: (device, inode).
pub(super) type Made = (Option<i64>, Option<i64>);

pub(super) fn made_top(conn: &Connection, old: i64, at: &[u8]) -> Result<Option<Made>> {
    Ok(conn
        .query_row(
            "SELECT dev,ino FROM drive_copy_folders WHERE copy=?1 AND path=?2",
            params![old, at],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// How many of the files a copy copied are looked at, at most, to prove its folder (planning AI).
pub const PROOF_FILES: usize = 20;

/// The files copy `old` copied, as its own list wrote them down: where each was put in the
/// Archive (its place below the copy's own folder), its size and the fingerprint the copy read
/// back. The path written down is the one of that day; the copy's folder may have a new name or
/// place since, so of it only as many names as the file's place on the drive has are taken.
pub(super) type Copied = Vec<(Vec<u8>, i64, Vec<u8>)>;

pub(super) fn copied_files(conn: &Connection, old: i64) -> Result<Copied> {
    Ok(conn
        .prepare(
            "SELECT f.archive,f.size,f.hash,f.rel FROM drive_files f JOIN drive_copies c ON c.own_scan=f.scan
              WHERE c.id=?1 AND f.state='copied' AND f.archive IS NOT NULL AND f.hash IS NOT NULL
              ORDER BY f.n",
        )?
        .query_map([old], |r| {
            let (at, rel): (Vec<u8>, Vec<u8>) = (r.get(0)?, r.get(3)?);
            Ok((last_names(&at, split_all(&rel).len()), r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?)
}

/// The last `k` names of a path.
fn last_names(path: &[u8], k: usize) -> Vec<u8> {
    let names = split_all(path);
    names[names.len().saturating_sub(k)..].join(&b'/')
}

/// Whether the folder found at the copy's place (`top`, at `now`) holds, at its written-down
/// place, at least one file the copy copied: a plain file of the size written down, whose index row (the same device and inode as on the disk) has the
/// fingerprint the copy read back (planning AH MUST 1); the first PROOF_FILES of them, in the
/// copy's order (planning AI). The index keeps no fingerprint of a
/// file whose size no other file has; for such a row the file is read now (read only) and its
/// BLAKE3 must be the copy's, read from that very file (device and inode).
pub(super) fn holds_a_copied_file(
    conn: &Connection,
    engine: &Engine,
    top: &Folder,
    now: &[u8],
    copied: &Copied,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, &engine.config)?;
    // At most PROOF_FILES of them are looked at, so a press stays quick (planning AI); then the
    // folder is not known to be the copy's (COPY_FOLDER_UNPROVEN).
    for (rel, size, hash) in copied.iter().take(PROOF_FILES) {
        let (above, name) = split(rel);
        let Ok(dir) = top.open_names(&above) else {
            continue;
        };
        let Ok(st) = dir.stat(&name) else { continue };
        if st.kind != Kind::File || st.size != *size {
            continue;
        }
        let dir_path = crate::paths::join(now, &above.join(&b'/'));
        let row: Option<(Option<Vec<u8>>, i64, i64, i64)> =
            match db::dir_at(conn, root_id, &dir_path)? {
                Some(dir_id) => conn
                    .query_row(
                        "SELECT full_hash,size,dev,ino FROM files
                          WHERE dir_id=?1 AND name=?2 AND status IN ('ok','added')",
                        params![dir_id, name],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()?,
                None => None,
            };
        // Not in the index yet (copied a moment ago): the file is read.
        let (full, isize, dev, ino) = row.unwrap_or((None, *size, st.dev, st.ino));
        if isize != *size || (dev, ino) != (st.dev, st.ino) {
            continue;
        }
        let same = match full {
            Some(full) => full == *hash,
            None => dir.open_file(&name).ok().is_some_and(|fd| {
                crate::safe::disk::hash_open(&fd).is_ok_and(|(got, after)| {
                    got == *hash && (after.dev, after.ino) == (st.dev, st.ino)
                })
            }),
        };
        if same {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Said when a folder stands at the place of an old copy made before folders were written down,
/// but none of the files the copy copied is in it (planning AH MUST 1).
pub const COPY_FOLDER_UNPROVEN: &str = "The folder at the place of this copy holds none of the files this copy copied, so it is not known to be this copy's folder. No second name was made.";

/// Said when the person who made a copy is not family or the owner any more (planning AH
/// MUST 2): the job runs by their rules, so it cannot run.
pub const MAKER_GONE: &str = "The person who made this copy is not family or the owner any more, so no second names can be made for it.";

/// "Show the left-out files in this folder as second names" on a finished copy: the owner, or
/// the family member who made the copy. Gives the new job's id; the caller hands it to the
/// worker.
pub fn start_old_names(conn: &Connection, engine: &Engine, seen: &Seen, old: i64) -> Result<i64> {
    let row: Option<(String, String, String, String, String, Vec<u8>, Option<i64>, String, Option<i64>)> = conn
        .query_row(
            "SELECT drive,part,label,path,who_key,target,own_scan,state,names_of FROM drive_copies WHERE id=?1",
            [old],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            },
        )
        .optional()?;
    let Some((drive, part, label, path, by, _target, own, state, names_of)) = row else {
        return refuse("That copy is not known any more.");
    };
    let may =
        seen.is_owner() || (seen.access == crate::web_safe::Access::Family && by == seen.who.key());
    if !may {
        return Err(Refusal::not_allowed(
            "Only the owner, or the person who made the copy, can show its left-out files as second names.",
        )
        .into());
    }
    if names_of.is_some() || !matches!(state.as_str(), "done" | "stopped" | "failed") {
        return refuse("That copy is not a finished Copy to Archive.");
    }
    let Some(own) = own else {
        return refuse("That copy has no list of its files.");
    };
    if busy_on(conn, std::slice::from_ref(&drive))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    // The job runs by the rules of the person who made the copy, as they are now (planning AH
    // MUST 2), whoever asks.
    if Seen::of_key(conn, &by)?.is_none() {
        return refuse(MAKER_GONE);
    }
    let left = left_out(conn, old, own)?;
    if left.is_empty() {
        return refuse("That copy left no file out that could be shown as a second name.");
    }
    // The copy's folder must be the very one (planning AG MUST 1); asked again at the run.
    let (target, _) = copy_folder(conn, engine, &engine.root()?, old)?;
    let bytes: i64 = left.iter().map(|l| l.2).sum();
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes,names,names_of)
         VALUES(0,?1,?2,?3,?4,?5,?6,'waiting',?7,?8,?9,?10,1,?11)",
        params![
            drive,
            part,
            label,
            path,
            seen.who.name(&engine.config.safety.owner_name),
            seen.who.key(),
            target,
            db::now(),
            left.len() as i64,
            bytes,
            old
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Runs a job of second names for an old copy. Returns whether the Archive may have changed.
pub(super) fn run_names(
    conn: &Connection,
    engine: &Engine,
    gate: &Gate,
    id: i64,
    old: i64,
) -> Result<bool> {
    let (state, who, label, target): (String, String, String, Vec<u8>) = conn.query_row(
        "SELECT state,who,label,target FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if state == "stopping" {
        return super::ended::stop_waiting(conn, engine, id);
    }
    if !matches!(state.as_str(), "waiting" | "running") {
        return Ok(false);
    }
    conn.execute(
        "UPDATE drive_copies SET state='running', started=coalesce(started,?2) WHERE id=?1",
        params![id, db::now()],
    )?;
    crate::safe::reindex::want(conn, &[(&target, true)])?;
    let result = names_steps(conn, engine, gate, id, old);
    if let Ok(root) = engine.root()
        && let Err(e) = clean_parts(conn, &root, id, &target)
    {
        tracing::warn!(copy = id, "{e}");
    }
    let (state, text) = match result {
        Ok(Some(text)) => ("done", text),
        Ok(None) => (
            "stopped",
            format!("Second names for the copy from {label} stopped. The ones made so far stay."),
        ),
        Err(e) if e.is::<Stopped>() => return Err(e),
        Err(e) => {
            let reason = match e.downcast_ref::<Refusal>() {
                Some(r) => r.text.clone(),
                None => e.to_string(),
            };
            (
                "failed",
                format!(
                    "Second names for the copy from {label} stopped: {reason}. The ones made so far stay."
                ),
            )
        }
    };
    super::ended::end(
        conn,
        engine,
        super::ended::End {
            id,
            who: &who,
            state,
            line: &text,
            message: &text,
            detail: json!({"copy": old, "names": id}),
        },
    )?;
    Ok(true)
}

fn names_steps(
    conn: &Connection,
    engine: &Engine,
    gate: &Gate,
    id: i64,
    old: i64,
) -> Result<Option<String>> {
    let root = engine.root()?;
    if root.is_read_only().unwrap_or(true) {
        return refuse(format!("{} is mounted read-only", engine.config.root.name));
    }
    let who_key: String =
        conn.query_row("SELECT who_key FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    if Seen::of_key(conn, &who_key)?.is_none() {
        return Err(Refusal::not_allowed(
            "the person who asked may not change the Archive any more",
        )
        .into());
    }
    let (label, own, picked, maker_key): (String, i64, bool, String) = conn.query_row(
        "SELECT label,own_scan,picked,who_key FROM drive_copies WHERE id=?1",
        [old],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    // The whole job, Landing, Linker and lists, runs by the rules of the person who made the
    // copy, as they are now, also when someone else asked (planning AH MUST 2).
    let Some(planner) = Seen::of_key(conn, &maker_key)? else {
        return refuse(MAKER_GONE);
    };
    // The copy's folder now, as the very folder it must be (planning AG MUST 1): never made
    // again when it is gone or another folder stands there.
    let (target, top) = copy_folder(conn, engine, &root, old)?;
    conn.execute(
        "UPDATE drive_copies SET target=?2 WHERE id=?1",
        params![id, target],
    )?;
    // The copy's folder, as the person's rules are now (E7, 08).
    let mut landing = Landing::load(conn, engine, &planner)?.made_by(conn, old)?;
    if picked {
        landing = landing.picked(&target);
    }
    landing.target(&target, !picked)?;
    let maker = Maker {
        conn,
        job: old,
        root: &root,
        top: top.map(|f| (target.clone(), f)),
        had: Some(folders_had(conn, old, own)?),
        to_make: Default::default(),
    };
    let read_before: i64 = conn.query_row(
        "SELECT proof_bytes FROM drive_copies WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    let beat = |read: i64, words: &str| -> Result<bool> {
        conn.execute(
            "UPDATE drive_copies SET proof_bytes=?2, message=?3 WHERE id=?1",
            params![id, read, words],
        )?;
        stopping(conn, "drive_copies", id, gate)
    };
    let watch = crate::proved::Watch::new(&beat, read_before);
    let mut linker = Linker::new(conn, engine, &root, old, id, &planner, gate, &watch)?;
    let items = left_out(conn, old, own)?;
    let mut since = Instant::now();
    let (mut done, mut done_bytes) = (0i64, 0i64);
    for (n, rel, size, hash, found) in &items {
        if since.elapsed() > Duration::from_millis(700) {
            conn.execute(
                "UPDATE drive_copies SET done_files=?2, done_bytes=?3 WHERE id=?1",
                params![id, done, done_bytes],
            )?;
            if stopping(conn, "drive_copies", id, gate)? {
                return Ok(None);
            }
            since = Instant::now();
        }
        let path = crate::paths::join(&target, rel);
        match landing.file(&path) {
            Some((reason, _)) => {
                linker.left(*n, &path, &reason)?;
            }
            None if maker.taken_away(parent_of(&path))? => {
                linker.left(*n, &path, TAKEN_AWAY)?;
            }
            None => match linker.link(&maker, &target, *n, rel, *size, hash, found) {
                Ok(Linked::Made | Linked::Left) => {}
                Err(e) if e.is::<Stopped>() => return Err(e),
                Err(e) if e.is::<StopAsked>() => {
                    watch.flush();
                    return Ok(None);
                }
                // Taken away while its files were read.
                Err(e)
                    if e.downcast_ref::<Refusal>()
                        .is_some_and(|r| r.text == TAKEN_AWAY) =>
                {
                    linker.left(*n, &path, TAKEN_AWAY)?;
                }
                Err(e) => {
                    linker.left(*n, &path, &format!("no second name could be made ({e})"))?;
                }
            },
        }
        done += 1;
        done_bytes += size;
    }
    watch.flush();
    let made: i64 = conn.query_row(
        "SELECT count(*) FROM drive_copy_links WHERE copy=?1 AND job=?2 AND state='linked'",
        params![old, id],
        |r| r.get(0),
    )?;
    conn.execute(
        "UPDATE drive_copies SET done_files=?2, done_bytes=?3, skipped=?4 WHERE id=?1",
        params![id, done, done_bytes, done - made],
    )?;
    let parts = Parts { conn, job: id };
    let lists = Lists {
        parts: &parts,
        root: &root,
        target: target.clone(),
        // The lists of a copy follow what the person who made the copy may see now, also when
        // someone else (the owner) asked for the second names (planning AG MUST 2).
        paths: archive_paths_for(conn, &maker_key)?,
        data: picked.then(|| list_path(&engine.config, old)),
        kept: list_path(&engine.config, old),
        to_make: None,
        copy: old,
        names: true,
        // Said only in the list of files not copied, which is not written here.
        share: false,
        left: Default::default(),
        gaps: Default::default(),
        ticks: Default::default(),
    };
    if let Err(e) = write_linked(conn, &lists, own) {
        tracing::warn!(copy = old, "linked.csv was not written: {e}");
    }
    if let Err(e) = write_left_out(conn, &lists, own, id) {
        tracing::warn!(copy = old, "left-out.csv was not written: {e}");
    }
    Ok(Some(format!(
        "{} of the copy from {label} shown in {} as second names of files the Archive already has (no extra space); {} left out.",
        count(made, "left-out file", "left-out files"),
        if target.is_empty() {
            engine.config.root.name.clone()
        } else {
            lossy(&target)
        },
        count(done - made, "file", "files"),
    )))
}

/// File 15 F10 (and G: the same Undo for a job of second names): the second names job `id` made
/// that are still that very file, as places for the delete (`Ask::Things`), with how many are
/// not that file any more. Never one whose other name, the file it was made of, is not there as
/// that same file, or goes too: it can be the last name of its content. (A file can be written
/// down as a second name of itself: the person's own in a folder they picked, or one that this
/// copy brought before a restart.) For a copy, every second name of it (its own and later jobs'); for a
/// job of second names, the ones that job made. The delete is the owner's in this version.
pub fn names_still(
    conn: &Connection,
    engine: &Engine,
    seen: &Seen,
    id: i64,
) -> Result<(Vec<crate::safe::ops::plan::RefWire>, i64)> {
    if !seen.is_owner() {
        return Err(Refusal::not_allowed(
            "Only the owner can take second names out again in this version.",
        )
        .into());
    }
    let names_of: Option<Option<i64>> = conn
        .query_row("SELECT names_of FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(names_of) = names_of else {
        return refuse("That copy is not known any more.");
    };
    let sql = if names_of.is_some() {
        "SELECT path,dev,ino,named FROM drive_copy_links WHERE job=?1 AND state='linked' ORDER BY n"
    } else {
        "SELECT path,dev,ino,named FROM drive_copy_links WHERE copy=?1 AND state='linked' ORDER BY n"
    };
    type Row = (Vec<u8>, Option<i64>, Option<i64>, Option<Vec<u8>>);
    let rows: Vec<Row> = conn
        .prepare(sql)?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    // (A copy into the Archive's top has its paths with a slash in front.)
    let plain = |path: &[u8]| path.strip_prefix(b"/").unwrap_or(path).to_vec();
    let all: std::collections::HashSet<Vec<u8>> = rows.iter().map(|r| plain(&r.0)).collect();
    let root = engine.root()?;
    let (mut things, mut gone) = (Vec::new(), 0i64);
    for (path, dev, ino, named) in rows {
        let is_it = |path: &[u8]| {
            let (above, name) = split(path);
            root.open_names(&above)
                .and_then(|d| d.stat(&name))
                .is_ok_and(|st| st.kind == Kind::File && Some((st.dev, st.ino)) == dev.zip(ino))
        };
        let stays = named.is_some_and(|other| !all.contains(&plain(&other)) && is_it(&other));
        if stays && is_it(&path) {
            things.push(crate::safe::ops::plan::RefWire {
                place: "archive".into(),
                id: None,
                rel: Some(hex::encode(&path)),
                batch: None,
                n: None,
            });
        } else {
            gone += 1;
        }
    }
    if things.is_empty() {
        return refuse(
            "None of the second names of this copy can be taken out: they are not there as that file any more, or the file they were made of is not there.",
        );
    }
    Ok((things, gone))
}
