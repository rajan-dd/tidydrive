//! Lists every folder under the root. A folder is marked walked in the same transaction as its
//! last entries, so after a cut the walk goes on with the folders that are not marked.

use super::{Scan, set_phase};
use crate::db::{self, Paths};
use crate::fsread::{Facts, Kind, ReadError};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;

/// Never entered, wherever they are.
pub const SAFE_BIN: &[u8] = b".tidydrive-safebin";
pub const LEFT_OUT: [&[u8]; 2] = [b".zfs", SAFE_BIN];
/// The start of the name of a file TidyDrive is in the middle of making (Copy to Archive). It
/// is not a real file yet, so it is never listed.
pub const PART_FILE: &[u8] = b".tidydrive-part-";

pub(super) enum Found {
    Folder {
        dir_id: i64,
        depth: i64,
        name: Vec<u8>,
        facts: Facts,
    },
    File {
        dir_id: i64,
        name: Vec<u8>,
        facts: Facts,
    },
    Skipped {
        dir_id: i64,
        name: Vec<u8>,
        reason: &'static str,
    },
    Walked {
        dir_id: i64,
        mtime_ns: i64,
        whole: bool,
    },
}

pub fn walk(scan: &mut Scan) -> Result<()> {
    let root_dir = match super::scope_of(&scan.conn, scan.run_id)? {
        Some(scope) => match carry(scan, &scope)? {
            Some(root_dir) => root_dir,
            None => add_root(scan)?,
        },
        None => add_root(scan)?,
    };
    let mut found: Vec<Found> = Vec::new();
    let mut noted: HashSet<i64> = HashSet::new();
    loop {
        let todo: Vec<i64> = scan
            .conn
            .prepare_cached(
                "SELECT id FROM dirs WHERE generation=?1 AND walked=0 ORDER BY id LIMIT 200",
            )?
            .query_map([scan.generation], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if todo.is_empty() {
            break;
        }
        for dir_id in todo {
            // Worked out for each folder: TidyDrive may rename or move folders during a scan.
            let mut names = Paths::default().names(&scan.conn, dir_id)?;
            let mut problem = problem_of(read_folder(scan, &names, dir_id, &mut found))?;
            if problem.is_some() {
                // Renamed or moved just now: once more, where it is by now.
                let now = Paths::default().names(&scan.conn, dir_id)?;
                if now != names {
                    names = now;
                    problem = problem_of(read_folder(scan, &names, dir_id, &mut found))?;
                }
            }
            if problem == Some(ReadError::Moved) && dir_id != root_dir {
                not_at_its_place(scan, dir_id, &names, &mut noted)?;
            }
            match problem {
                None => {}
                Some(e) if dir_id == root_dir => bail!("cannot read the root folder ({e})"),
                Some(e) => {
                    let (parent_id, name) = scan.conn.query_row(
                        "SELECT parent_id,name FROM dirs WHERE id=?1",
                        [dir_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?;
                    found.push(Found::Skipped {
                        dir_id: parent_id,
                        name,
                        reason: reason_of(e),
                    });
                    found.push(Found::Walked {
                        dir_id,
                        mtime_ns: 0,
                        whole: false,
                    });
                }
            }
            if scan.batch_due(found.len()) {
                write(scan, &mut found)?;
            }
        }
        write(scan, &mut found)?;
    }
    finish(scan)
}

/// Why something was not read, as `skipped` and the status of a file say it.
fn reason_of(e: ReadError) -> &'static str {
    match e {
        ReadError::Denied => "no_permission",
        _ => "error",
    }
}

/// What stopped the reading of a folder, if anything did; a stop of the scan goes on up.
fn problem_of(outcome: Result<()>) -> Result<Option<ReadError>> {
    match outcome {
        Ok(()) => Ok(None),
        Err(e) => match e.downcast_ref::<ReadError>() {
            Some(ReadError::Stopped) | None => Err(e),
            Some(problem) => Ok(Some(*problem)),
        },
    }
}

/// A folder the scan was to read is not where the index has it: somebody renamed, moved or
/// deleted it, or a folder above it, since that one was listed. The topmost that is not there is
/// written down once (`noted`), and the pass after the scan lists it again.
pub(super) fn not_at_its_place(
    scan: &Scan,
    dir_id: i64,
    names: &[Vec<u8>],
    noted: &mut HashSet<i64>,
) -> Result<()> {
    // From the folder itself up to the root.
    let chain = Paths::default().chain(&scan.conn, dir_id)?;
    if chain.iter().any(|id| noted.contains(id)) {
        return Ok(());
    }
    let mut top = names.len();
    for n in 1..names.len() {
        scan.gate.before_stat()?;
        if scan.tree.folder(&names[..n]).err() == Some(ReadError::Moved) {
            top = n;
            break;
        }
    }
    let id = names
        .len()
        .checked_sub(top)
        .and_then(|up| chain.get(up))
        .copied()
        .unwrap_or(dir_id);
    noted.insert(id);
    super::owed::look_again(&scan.conn, id, &names[..top].join(&b'/'), true)
}

/// When a folder was not at its place, somebody can have moved it into one that this scan had
/// listed before: nothing in the index says where. A folder something was moved into has another
/// time than when it was listed, so each one with another time is listed again by the pass after
/// the scan. One look at each folder, and only after such a move; a scan of some folders leaves
/// that to the whole scan that is then owed.
pub(super) fn changed_since(scan: &Scan) -> Result<()> {
    let moved = super::owed::looks_again(&scan.conn, scan.run_id)?;
    if !moved || super::scope_of(&scan.conn, scan.run_id)?.is_some() {
        return Ok(());
    }
    let mut after = 0;
    loop {
        // One that could not be listed has no time.
        let some: Vec<(i64, i64)> = scan
            .conn
            .prepare_cached(
                "SELECT id,mtime_ns FROM dirs WHERE generation=?1 AND walked=1 AND mtime_ns<>0 AND id>?2
                  ORDER BY id LIMIT 200",
            )?
            .query_map([scan.generation, after], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        if some.is_empty() {
            return Ok(());
        }
        for (dir, mtime_ns) in some {
            after = dir;
            let names = Paths::default().names(&scan.conn, dir)?;
            scan.gate.before_stat()?;
            match scan.tree.folder(&names).and_then(|f| f.facts()) {
                Ok(now) if now.mtime_ns != mtime_ns => {
                    super::owed::look_again(&scan.conn, dir, &names.join(&b'/'), false)?;
                }
                Err(ReadError::Stopped) => return Err(ReadError::Stopped.into()),
                // One that is not there has changed the folder above it.
                Ok(_) | Err(_) => {}
            }
        }
    }
}

/// The folder at `path` when it is in the index of the scan `done` (not a row an older scan
/// left), and so is every folder above it.
pub(super) fn scope_dir(
    conn: &Connection,
    root_id: i64,
    done: i64,
    path: &[u8],
) -> Result<Option<i64>> {
    let Some(id) = db::dir_at(conn, root_id, path)? else {
        return Ok(None);
    };
    let mut at = id;
    loop {
        let row: Option<(i64, i64)> = conn
            .prepare_cached("SELECT parent_id,generation FROM dirs WHERE id=?1 AND root_id=?2")?
            .query_row(params![at, root_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        match row {
            Some((parent, generation)) if generation >= done => {
                if parent == 0 {
                    return Ok(Some(id));
                }
                at = parent;
            }
            _ => return Ok(None),
        }
    }
}

/// A scan of some folders only: every row of the last finished scan outside these folders is
/// carried over to this scan as it is (status, hashes and all, unread), and the folders
/// themselves are set to be listed again; the walk then lists them and all below them as in
/// any scan, and what it does not find there is gone, as in any scan. One transaction, done
/// once (the run's cursor says so), so a cut before it or after it goes on rightly.
///
/// None when it cannot be done rightly: the scan was then made a whole scan (in the same
/// transaction) and the caller walks from the top. That is when the last finished scan is not
/// the newest but one, when a folder is not in its index any more, or when the file system
/// has another device number than the rows to carry (two names of one file would then look
/// like two files).
fn carry(scan: &mut Scan, scope: &[Vec<u8>]) -> Result<Option<i64>> {
    let (run_id, root_id, generation, dev) =
        (scan.run_id, scan.root_id, scan.generation, scan.tree.dev);
    let top: Option<i64> = scan
        .conn
        .query_row(
            "SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0",
            [root_id],
            |r| r.get(0),
        )
        .optional()?;
    let carried: i64 =
        scan.conn
            .query_row("SELECT cursor FROM runs WHERE id=?1", [run_id], |r| {
                r.get(0)
            })?;
    if carried == 1
        && let Some(top) = top
    {
        return Ok(Some(top));
    }
    // Each folder asked for must still be an ordinary folder of this file system, as the
    // listing of the folder above it would find it; anything else is for a whole scan.
    let mut seen: Vec<Option<Facts>> = Vec::new();
    for path in scope {
        let mut names: Vec<Vec<u8>> = path
            .split(|b| *b == b'/')
            .filter(|n| !n.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        let Some(name) = names.pop() else {
            seen.push(None);
            continue;
        };
        scan.gate.before_stat()?;
        let facts = match scan.tree.folder(&names).and_then(|f| f.stat(&name)) {
            Ok(facts) if facts.kind == Kind::Folder && facts.dev == dev => Some(facts),
            Err(ReadError::Stopped) => return Err(ReadError::Stopped.into()),
            _ => None,
        };
        seen.push(facts);
    }
    let scope = scope.to_vec();
    let mut whole = false;
    scan.commit(|tx| {
        let last: Option<(i64, String)> = tx
            .query_row(
                "SELECT generation,state FROM runs WHERE root_id=?1 AND id<?2 ORDER BY id DESC LIMIT 1",
                params![root_id, run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let done = match last {
            Some((done, state)) if state == "done" => Some(done),
            _ => None,
        };
        let mut tops: Vec<i64> = Vec::new();
        if let Some(done) = done {
            for path in &scope {
                match scope_dir(tx, root_id, done, path)? {
                    Some(id) if Some(id) != top => tops.push(id),
                    _ => {
                        tops.clear();
                        break;
                    }
                }
            }
        }
        let other_dev: bool = match done {
            Some(done) => tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM files f JOIN dirs d ON d.id=f.dir_id
                   WHERE d.root_id=?1 AND f.generation>=?2 AND f.status<>'gone' AND f.dev<>?3)",
                params![root_id, done, dev],
                |r| r.get(0),
            )?,
            None => false,
        };
        let not_folders = seen.iter().any(Option::is_none);
        let (Some(done), false, false, false) = (done, tops.is_empty(), other_dev, not_folders)
        else {
            tx.execute("UPDATE runs SET scope=NULL WHERE id=?1", [run_id])?;
            whole = true;
            return Ok(());
        };
        fill_scope_dirs(tx, &tops)?;
        // What a pass had still to list outside them stays its work: this scan would list those
        // folders without seeing what is gone from them (safety review of deploy 1, S-1).
        super::owed::give_back(tx, root_id, done)?;
        // Files first, while their folders still tell the rows to carry from the rest. A row
        // outside that is another name of a file with a name inside is not carried: what is
        // done to the file inside changes it too, so `relink` looks at it on the disk.
        tx.execute(
            "UPDATE files SET generation=?3 WHERE generation>=?2 AND generation<>?3 AND status<>'gone'
               AND dir_id IN (SELECT id FROM dirs WHERE root_id=?1 AND generation>=?2)
               AND dir_id NOT IN (SELECT id FROM scope_dirs)
               AND NOT EXISTS(SELECT 1 FROM files s WHERE s.dev=files.dev AND s.ino=files.ino
                    AND s.id<>files.id AND s.generation>=?2 AND s.status<>'gone'
                    AND s.dir_id IN (SELECT id FROM scope_dirs))",
            params![root_id, done, generation],
        )?;
        tx.execute(
            "UPDATE skipped SET generation=?3 WHERE generation<>?3
               AND dir_id IN (SELECT id FROM dirs WHERE root_id=?1 AND generation>=?2)
               AND dir_id NOT IN (SELECT id FROM scope_dirs)",
            params![root_id, done, generation],
        )?;
        tx.execute(
            "UPDATE dirs SET generation=?3 WHERE root_id=?1 AND generation>=?2 AND generation<>?3
               AND id NOT IN (SELECT id FROM scope_dirs)",
            params![root_id, done, generation],
        )?;
        for (id, facts) in tops.iter().zip(&seen) {
            let mtime_ns = facts.as_ref().map_or(0, |f| f.mtime_ns);
            tx.execute(
                "UPDATE dirs SET generation=?2, walked=0, mtime_ns=?3 WHERE id=?1",
                params![id, generation, mtime_ns],
            )?;
        }
        tx.execute_batch("DELETE FROM scope_dirs;")?;
        tx.execute("UPDATE runs SET cursor=1 WHERE id=?1", [run_id])?;
        Ok(())
    })?;
    if whole {
        tracing::info!(run = run_id, "the scan of some folders became a whole scan");
        return Ok(None);
    }
    Ok(top)
}

/// Every folder at and below `tops`, of any scan, into the temporary table `scope_dirs`.
fn fill_scope_dirs(conn: &Connection, tops: &[i64]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS scope_dirs(id INTEGER PRIMARY KEY);
         DELETE FROM scope_dirs;",
    )?;
    for id in tops {
        conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             INSERT OR IGNORE INTO scope_dirs SELECT id FROM b",
            [id],
        )?;
    }
    Ok(())
}

/// At the end of the walk of a scan of some folders: every file outside them that is (or at
/// the last scan was) another name of a file with a name inside is looked at on the disk, as
/// the walk of a whole scan would: a new name, a name taken away or a change made inside
/// changes what is true of the other names too (link count, change time, content). A name
/// that is still a file gets its row written as the walk writes one (its hashes stay only
/// when nothing changed); one that is not there is gone. Doing it twice changes nothing.
fn relink(scan: &mut Scan, scope: &[Vec<u8>]) -> Result<()> {
    let (root_id, generation, run_id) = (scan.root_id, scan.generation, scan.run_id);
    let mut tops = Vec::new();
    for path in scope {
        if let Some(id) = db::dir_at(&scan.conn, root_id, path)? {
            tops.push(id);
        }
    }
    let done: i64 = scan.conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1 AND id<?2",
        params![root_id, run_id],
        |r| r.get(0),
    )?;
    fill_scope_dirs(&scan.conn, &tops)?;
    let rows: Vec<(i64, i64, Vec<u8>)> = scan
        .conn
        .prepare(
            "SELECT f.id,f.dir_id,f.name FROM files f JOIN dirs d ON d.id=f.dir_id
              WHERE d.root_id=?1 AND d.generation=?3 AND f.status<>'gone'
                AND f.dir_id NOT IN (SELECT id FROM scope_dirs)
                AND ((f.generation>=?2 AND f.generation<>?3)
                  OR (f.generation=?3 AND EXISTS(SELECT 1 FROM files s
                        WHERE s.dev=f.dev AND s.ino=f.ino AND s.id<>f.id AND s.generation=?3
                          AND s.status<>'gone' AND s.dir_id IN (SELECT id FROM scope_dirs))))
              ORDER BY f.id",
        )?
        .query_map(params![root_id, done, generation], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    scan.conn.execute_batch("DELETE FROM scope_dirs;")?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut found: Vec<Found> = Vec::new();
    let mut gone: Vec<i64> = Vec::new();
    let mut unread: Vec<(i64, &str)> = Vec::new();
    let mut noted: HashSet<i64> = HashSet::new();
    for (id, dir_id, name) in rows {
        let names = Paths::default().names(&scan.conn, dir_id)?;
        scan.gate.before_stat()?;
        let folder = match scan.tree.folder(&names) {
            Ok(folder) => folder,
            Err(ReadError::Stopped) => return Err(ReadError::Stopped.into()),
            // Nobody looked at the file, so nothing says that it is gone.
            Err(e) => {
                if e == ReadError::Moved {
                    not_at_its_place(scan, dir_id, &names, &mut noted)?;
                }
                unread.push((id, reason_of(e)));
                continue;
            }
        };
        match folder.stat(&name) {
            Ok(facts) if facts.kind == Kind::File && facts.dev == scan.tree.dev => {
                found.push(Found::File {
                    dir_id,
                    name,
                    facts,
                });
            }
            Err(ReadError::Stopped) => return Err(ReadError::Stopped.into()),
            Ok(_) | Err(ReadError::Moved) => gone.push(id),
            Err(e) => unread.push((id, reason_of(e))),
        }
    }
    let fresh_ns = scan.settings.fresh_minutes as i64 * 60_000_000_000;
    let now_ns = chrono::Local::now().timestamp_nanos_opt().unwrap_or(0);
    scan.commit(|tx| {
        for row in found {
            write_one(tx, root_id, generation, fresh_ns, now_ns, row)?;
        }
        for id in gone {
            tx.execute("UPDATE files SET status='gone' WHERE id=?1", [id])?;
        }
        for (id, why) in unread {
            tx.execute(
                "UPDATE files SET generation=?2, status=?3, partial_hash=NULL, full_hash=NULL,
                   hashed_at=NULL WHERE id=?1",
                params![id, generation, why],
            )?;
        }
        Ok(())
    })
}

fn add_root(scan: &mut Scan) -> Result<i64> {
    let (root_id, generation) = (scan.root_id, scan.generation);
    scan.conn.execute(
        "INSERT INTO dirs(root_id,parent_id,depth,name,generation) VALUES(?1,0,0,x'',?2)
         ON CONFLICT(root_id,parent_id,name) DO UPDATE SET
           walked=CASE WHEN generation=?2 THEN walked ELSE 0 END, generation=?2",
        params![root_id, generation],
    )?;
    Ok(scan.conn.query_row(
        "SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0",
        [root_id],
        |r| r.get(0),
    )?)
}

/// What one name in a folder is; None for a file TidyDrive is in the middle of making.
pub(super) fn entry(
    folder: &crate::fsread::Folder,
    gate: &crate::gate::Gate,
    dev: i64,
    dir_id: i64,
    depth: i64,
    name: Vec<u8>,
) -> Result<Option<Found>, ReadError> {
    if name.starts_with(PART_FILE) {
        return Ok(None);
    }
    let skipped = |name, reason| {
        Ok(Some(Found::Skipped {
            dir_id,
            name,
            reason,
        }))
    };
    if LEFT_OUT.contains(&name.as_slice()) {
        return skipped(name, "left_out");
    }
    gate.before_stat()?;
    let facts = match folder.stat(&name) {
        Ok(facts) => facts,
        Err(ReadError::Stopped) => return Err(ReadError::Stopped),
        Err(ReadError::Denied) => return skipped(name, "no_permission"),
        Err(_) => return skipped(name, "error"),
    };
    match facts.kind {
        Kind::Folder if facts.dev != dev => skipped(name, "other_file_system"),
        Kind::Folder => Ok(Some(Found::Folder {
            dir_id,
            depth: depth + 1,
            name,
            facts,
        })),
        Kind::File => Ok(Some(Found::File {
            dir_id,
            name,
            facts,
        })),
        Kind::Symlink => skipped(name, "symlink"),
        Kind::Special => skipped(name, "special"),
    }
}

/// Entries of a huge folder are written part by part; only `Walked` closes the folder.
fn read_folder(
    scan: &mut Scan,
    folder_names: &[Vec<u8>],
    dir_id: i64,
    found: &mut Vec<Found>,
) -> Result<()> {
    scan.gate.before_stat()?;
    let folder = scan.tree.folder(folder_names)?;
    let before = folder.facts()?;
    if before.dev != scan.tree.dev {
        // Another file system is mounted here; its files are not ours to list.
        return Err(ReadError::Other(0).into());
    }
    let names = folder.names()?;
    let depth = folder_names.len() as i64;
    for name in names {
        let Some(entry) = entry(&folder, scan.gate, scan.tree.dev, dir_id, depth, name)? else {
            continue;
        };
        found.push(entry);
        if scan.batch_due(found.len()) {
            write(scan, found)?;
        }
    }
    let after = folder.facts()?;
    let whole = after.mtime_ns == before.mtime_ns && after.ctime_ns == before.ctime_ns;
    found.push(Found::Walked {
        dir_id,
        mtime_ns: after.mtime_ns,
        whole,
    });
    Ok(())
}

pub(crate) fn extension(name: &[u8]) -> String {
    let text = String::from_utf8_lossy(name);
    match text.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 12 => ext.to_lowercase(),
        _ => String::new(),
    }
}

fn write(scan: &mut Scan, found: &mut Vec<Found>) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let rows = std::mem::take(found);
    let (root_id, generation) = (scan.root_id, scan.generation);
    let fresh_ns = scan.settings.fresh_minutes as i64 * 60_000_000_000;
    let now_ns = chrono::Local::now().timestamp_nanos_opt().unwrap_or(0);
    scan.commit(|tx| {
        for row in rows {
            write_one(tx, root_id, generation, fresh_ns, now_ns, row)?;
        }
        Ok(())
    })
}

pub(super) fn write_one(
    tx: &Connection,
    root_id: i64,
    generation: i64,
    fresh_ns: i64,
    now_ns: i64,
    row: Found,
) -> Result<()> {
    match row {
        Found::Folder {
            dir_id,
            depth,
            name,
            facts,
        } => {
            tx.prepare_cached(
                "INSERT INTO dirs(root_id,parent_id,depth,name,mtime_ns,generation)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(root_id,parent_id,name) DO UPDATE SET depth=?3, mtime_ns=?5,
                   walked=CASE WHEN generation=?6 THEN walked ELSE 0 END, generation=?6",
            )?
            .execute(params![
                root_id,
                dir_id,
                depth,
                name,
                facts.mtime_ns,
                generation
            ])?;
        }
        Found::File {
            dir_id,
            name,
            facts,
        } => {
            // A clock-skewed future date is not "fresh"; only a near one is. A file TidyDrive
            // made and fingerprinted itself, and that is as it was then by all five facts, need
            // not grow old first.
            let fresh = (now_ns - facts.mtime_ns).abs() < fresh_ns;
            let status = if fresh { "fresh" } else { "ok" };
            tx.prepare_cached(
                "INSERT INTO files(dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,generation,status)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                 ON CONFLICT(dir_id,name) DO UPDATE SET
                   partial_hash=CASE WHEN size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND ino=?8 THEN partial_hash END,
                   full_hash=CASE WHEN size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND ino=?8 THEN full_hash END,
                   hashed_at=CASE WHEN size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND ino=?8 THEN hashed_at END,
                   status=CASE WHEN ?11='fresh' AND status IN ('ok','added') AND full_hash IS NOT NULL
                     AND size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND dev=?7 AND ino=?8 THEN 'ok' ELSE ?11 END,
                   size=?4, mtime_ns=?5, ctime_ns=?6, dev=?7, ino=?8, nlink=?9, generation=?10",
            )?
            .execute(params![
                dir_id, name, extension(&name), facts.size, facts.mtime_ns, facts.ctime_ns,
                facts.dev, facts.ino, facts.nlink, generation, status
            ])?;
        }
        Found::Skipped {
            dir_id,
            name,
            reason,
        } => {
            tx.prepare_cached(
                "INSERT INTO skipped(dir_id,name,reason,generation) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(dir_id,name) DO UPDATE SET reason=?3, generation=?4",
            )?
            .execute(params![dir_id, name, reason, generation])?;
        }
        Found::Walked {
            dir_id,
            mtime_ns,
            whole,
        } => {
            tx.prepare_cached(
                "UPDATE dirs SET walked=1, mtime_ns=?2, listed_whole=?3 WHERE id=?1",
            )?
            .execute(params![dir_id, mtime_ns, whole])?;
        }
    }
    Ok(())
}

/// What the index held below a folder that this scan could not read is not gone: nobody looked.
/// Its rows stay, with a status that says that they were not read; without their hashes, so that
/// nothing takes them for copies.
fn keep_unread(tx: &Connection, root_id: i64, run_id: i64, generation: i64) -> Result<()> {
    let done: i64 = tx.query_row(
        "SELECT max(coalesce(max(generation),1),1) FROM runs WHERE state='done' AND root_id=?1 AND id<?2",
        params![root_id, run_id],
        |r| r.get(0),
    )?;
    // The folders `walk` could not open (`Walked` with no time), and the names that were not
    // even to be looked at and were folders at the last scan.
    let unread: Vec<(i64, String)> = tx
        .prepare(
            "SELECT d.id,coalesce((SELECT s.reason FROM skipped s WHERE s.dir_id=d.parent_id AND s.name=d.name
                   AND s.generation=?2 AND s.reason='no_permission'),'error') FROM dirs d
              WHERE d.root_id=?1 AND d.generation=?2 AND d.walked=1 AND d.listed_whole=0 AND d.mtime_ns=0
             UNION SELECT d.id,s.reason FROM skipped s
               JOIN dirs d ON d.root_id=?1 AND d.parent_id=s.dir_id AND d.name=s.name
              WHERE s.generation=?2 AND s.reason IN ('no_permission','error') AND d.generation>=?3",
        )?
        .query_map(params![root_id, generation, done], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    for (dir, status) in unread {
        let below: Vec<i64> = tx
            .prepare_cached(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id
                    WHERE d.generation>=?3 AND d.generation<>?2)
                 SELECT id FROM b",
            )?
            .query_map(params![dir, generation, done], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in below {
            tx.prepare_cached(
                "UPDATE files SET generation=?2, status=?4, partial_hash=NULL, full_hash=NULL, hashed_at=NULL
                  WHERE dir_id=?1 AND generation>=?3 AND generation<>?2 AND status<>'gone'",
            )?
            .execute(params![id, generation, done, status])?;
            tx.prepare_cached(
                "UPDATE dirs SET generation=?2, walked=1, listed_whole=0 WHERE id=?1 AND generation<>?2",
            )?
            .execute([id, generation])?;
        }
    }
    Ok(())
}

fn finish(scan: &mut Scan) -> Result<()> {
    if let Some(scope) = super::scope_of(&scan.conn, scan.run_id)? {
        relink(scan, &scope)?;
    }
    let (run_id, generation, root_id) = (scan.run_id, scan.generation, scan.root_id);
    let now_files: i64 = scan.conn.query_row(
        "SELECT count(*) FROM files WHERE generation=?1",
        [generation],
        |r| r.get(0),
    )?;
    let had_files: bool = scan.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM files f JOIN dirs d ON d.id=f.dir_id
           WHERE d.root_id=?1 AND f.generation<>?2 AND f.status<>'gone')",
        params![root_id, generation],
        |r| r.get(0),
    )?;
    if now_files == 0 && had_files {
        // Also when it is the very folder of the last scan: with nothing in it, all would be gone.
        bail!("{}", crate::mounted::NOTHING_THERE);
    }
    let is = crate::mounted::tree_is(&scan.tree)?;
    scan.commit(|tx| {
        keep_unread(tx, root_id, run_id, generation)?;
        // "Gone" folders stay as rows, so a returning folder keeps its id.
        tx.execute(
            "UPDATE files SET status='gone' WHERE generation<>?1 AND status<>'gone'",
            [generation],
        )?;
        tx.execute("DELETE FROM skipped WHERE generation<>?1", [generation])?;
        tx.execute(
            "UPDATE dirs SET fingerprint=NULL WHERE fingerprint IS NOT NULL",
            [],
        )?;
        tx.execute(
            "UPDATE runs SET files_seen=(SELECT count(*) FROM files WHERE generation=?2),
               dirs_seen=(SELECT count(*) FROM dirs WHERE generation=?2) WHERE id=?1",
            params![run_id, generation],
        )?;
        if now_files > 0 {
            crate::mounted::seen(tx, is)?;
        }
        set_phase(tx, run_id, "size-group")
    })?;
    tracing::info!(
        run = run_id,
        files = now_files,
        at = db::now(),
        "walk finished"
    );
    Ok(())
}
