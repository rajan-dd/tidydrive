//! Keeping the index right after an action, without a full scan (03 section 8, 04 E): a file or
//! folder added, a thing renamed or moved, a thing removed. It writes rows only, never the tree,
//! and never `groups` or `group_members` (the settling scan does). The rows are a help for the
//! pages: every later Safe Bin run checks keepers on the disk, so a wrong row can never cause a
//! wrong move. Each edit changes `dirs` or `files`, so the index's change count
//! (`db::index_changes`, kept by triggers) moves with it and no kept answer outlives it.
//!
//! Order (03 section 8): `want_scan` before the disk step, then the disk step, then the edit
//! here in one transaction. When the index cannot follow (the thing has no row yet, a stale
//! row holds the new name), the edit is left to the settling scan, which `want_scan` asked
//! for. A thing in the Safe Bin needs nothing: `mirror::in_bin_ids` shows it as binned.

use crate::config::Config;
use crate::db;
use crate::paths::rename_path;
use crate::rollup;
use crate::safe::disk::Stat;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// The setting that asks for one more scan (the settling scan): the number of the last scan
/// that had begun when it was asked, so only a scan begun after it settles it.
pub const WANTED: &str = "rescan_wanted";
/// The status of a file row an action added. Until the settling scan it reads as "not checked
/// yet": never as "only here" and never as a copy (no finding holds it).
pub const ADDED: &str = "added";

/// Asks for a settling scan, before the disk step of an action that changes the Archive.
pub fn want_scan(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,(SELECT coalesce(max(id),0) FROM runs))
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [WANTED],
    )?;
    Ok(())
}

/// Whether a settling scan was asked for and no scan begun since has finished.
pub fn scan_wanted(conn: &Connection) -> Result<bool> {
    Ok(db::setting(conn, WANTED)?.is_some())
}

/// At the end of a scan: the wish is met when this scan began after it was made. An action
/// during the scan keeps it for one more scan.
pub fn scan_finished(conn: &Connection, run_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM settings WHERE key=?1 AND CAST(value AS INTEGER) < ?2",
        params![WANTED, run_id],
    )?;
    conn.execute("DELETE FROM index_missed WHERE run<?1", [run_id])?;
    crate::proved::prune(conn)?;
    Ok(())
}

/// Hears the answer of an index edit after an action (ruling CK, A5): when the index could not
/// follow (`false`), or the edit failed, that is logged and written down (`index_missed`, until
/// a scan begun later has finished) and a whole scan is owed. The answer is handed on. Never
/// inside a transaction the caller rolls back on an error.
pub fn heard(conn: &Connection, what: &str, path: &[u8], got: Result<bool>) -> Result<bool> {
    let got = if crate::safe::failpoint::fails("index_follow") {
        Err(anyhow::anyhow!("a test made the index edit fail"))
    } else {
        got
    };
    match &got {
        Ok(true) => {}
        Ok(false) => missed(conn, what, path, "the index could not follow"),
        Err(e) => missed(conn, what, path, &format!("{e:#}")),
    }
    got
}

/// Logs and writes down that the index did not follow an action. The log names no path.
fn missed(conn: &Connection, what: &str, path: &[u8], why: &str) {
    tracing::warn!(
        what,
        problem = why,
        "the index did not follow an action; a whole scan is owed"
    );
    let written = conn
        .execute(
            "INSERT INTO index_missed(at,run,what,path,why)
             VALUES(?1,(SELECT coalesce(max(id),0) FROM runs),?2,?3,?4)",
            params![db::now(), what, path, why],
        )
        .map_err(anyhow::Error::from)
        .and_then(|_| want_scan(conn));
    if let Err(e) = written {
        tracing::error!(what, problem = %format!("{e:#}"), "that the index did not follow could not be written down");
    }
}

/// What one path is in the index of the last finished scan.
#[derive(Debug, Clone, Copy)]
enum Row {
    Dir {
        id: i64,
        parent: i64,
        depth: i64,
        total: i64,
        count: i64,
    },
    File {
        id: i64,
        dir: i64,
        size: i64,
    },
}

fn done_generation(conn: &Connection, root_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?)
}

/// `path` split into the folder above and the last name.
fn split(path: &[u8]) -> (&[u8], &[u8]) {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => (&path[..cut], &path[cut + 1..]),
        None => (&b""[..], path),
    }
}

/// A folder of the current index (not one left from an older scan), by path.
fn dir_now(conn: &Connection, root_id: i64, done: i64, path: &[u8]) -> Result<Option<i64>> {
    let Some(id) = db::dir_at(conn, root_id, path)? else {
        return Ok(None);
    };
    Ok(conn
        .query_row(
            "SELECT id FROM dirs WHERE id=?1 AND generation>=?2",
            params![id, done],
            |r| r.get(0),
        )
        .optional()?)
}

fn find(conn: &Connection, root_id: i64, done: i64, path: &[u8]) -> Result<Option<Row>> {
    if path.is_empty() {
        return Ok(None);
    }
    let (above, name) = split(path);
    let Some(up) = dir_now(conn, root_id, done, above)? else {
        return Ok(None);
    };
    let dir = conn
        .prepare_cached(
            "SELECT id,parent_id,depth,total_size,file_count FROM dirs
              WHERE root_id=?1 AND parent_id=?2 AND name=?3 AND generation>=?4",
        )?
        .query_row(params![root_id, up, name, done], |r| {
            Ok(Row::Dir {
                id: r.get(0)?,
                parent: r.get(1)?,
                depth: r.get(2)?,
                total: r.get(3)?,
                count: r.get(4)?,
            })
        })
        .optional()?;
    if dir.is_some() {
        return Ok(dir);
    }
    Ok(conn
        .prepare_cached(
            "SELECT id,dir_id,size FROM files
              WHERE dir_id=?1 AND name=?2 AND generation>=?3 AND status<>'gone'",
        )?
        .query_row(params![up, name, done], |r| {
            Ok(Row::File {
                id: r.get(0)?,
                dir: r.get(1)?,
                size: r.get(2)?,
            })
        })
        .optional()?)
}

/// Whether any row, of any scan, holds `name` in folder `dir` (the index's names are unique
/// per folder, old rows included).
fn name_taken(conn: &Connection, root_id: i64, dir: i64, name: &[u8]) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM dirs WHERE root_id=?1 AND parent_id=?2 AND name=?3)
                 OR EXISTS(SELECT 1 FROM files WHERE dir_id=?2 AND name=?3)",
        )?
        .query_row(params![root_id, dir, name], |r| r.get(0))?)
}

/// Gives folder row `dir` another name in the folder it is in. False, and nothing is written,
/// when a row holds that name already.
pub(super) fn rename_dir_row(
    conn: &Connection,
    root_id: i64,
    dir: i64,
    name: &[u8],
) -> Result<bool> {
    let up: i64 = conn.query_row("SELECT parent_id FROM dirs WHERE id=?1", [dir], |r| {
        r.get(0)
    })?;
    if name_taken(conn, root_id, up, name)? {
        return Ok(false);
    }
    conn.execute("UPDATE dirs SET name=?2 WHERE id=?1", params![dir, name])?;
    Ok(true)
}

fn depth_of(conn: &Connection, dir: i64) -> Result<i64> {
    Ok(conn.query_row("SELECT depth FROM dirs WHERE id=?1", [dir], |r| r.get(0))?)
}

/// `dir` and every folder above it, up to the top.
fn up_from(conn: &Connection, dir: i64) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    let mut at = Some(dir);
    while let Some(id) = at {
        if out.contains(&id) {
            break;
        }
        out.push(id);
        at = conn
            .prepare_cached("SELECT parent_id FROM dirs WHERE id=?1 AND parent_id<>0")?
            .query_row([id], |r| r.get(0))
            .optional()?;
    }
    Ok(out)
}

/// The totals of `dir` and every folder above change by `bytes` and `files`, and none of them
/// is a known whole copy of anything until the next scan (`fingerprint` NULL).
fn changed_below(conn: &Connection, dir: i64, bytes: i64, files: i64) -> Result<()> {
    for id in up_from(conn, dir)? {
        conn.prepare_cached(
            "UPDATE dirs SET total_size=total_size+?2, file_count=file_count+?3, fingerprint=NULL
              WHERE id=?1",
        )?
        .execute(params![id, bytes, files])?;
    }
    Ok(())
}

/// Runs `edit` in a transaction of its own, unless the caller has one. The write lock is taken
/// first (BEGIN IMMEDIATE): an edit reads the index and then writes, and a read begun before
/// another connection wrote (the scan after a restart) can never become a write; SQLite says
/// so at once ("database is locked", SQLITE_BUSY_SNAPSHOT) without waiting. Taken first, the
/// lock is waited for (busy_timeout) and what is read is current.
pub(super) fn in_one<T>(conn: &Connection, edit: impl FnOnce() -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return edit();
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let out = edit()?;
    tx.commit()?;
    Ok(out)
}

/// A thing was renamed, or moved to another folder of the Archive, from `from` to `to` (paths
/// below the top). The row keeps its id: a `dirs` row gets its new folder, name and depth (and
/// every folder below its new depth), a `files` row its new folder, name and extension. A file's
/// stored fingerprints stay only when the row is the file as it was just before the rename
/// (`before`: device, inode, size, both times); the row then gets the change time the rename
/// gave it (`ctime_ns`), so the next scan does not read it again. Otherwise, and when either is
/// not known, the fingerprints are dropped and the next scan reads the file (ruling CK, A2). Then
/// every record kept by path follows (`follow_path`). The caller writes the rename beside the
/// Safe Bin (`renames.jsonl`) itself, as that file is in the tree. False when the index could
/// not follow and the settling scan will.
pub fn renamed(
    conn: &Connection,
    config: &Config,
    from: &[u8],
    to: &[u8],
    before: Option<&Stat>,
    ctime_ns: Option<i64>,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        let edited = move_row(conn, root_id, done, from, to, before, ctime_ns)?;
        follow_path(conn, config, from, to, edited)?;
        Ok(edited)
    })
}

fn move_row(
    conn: &Connection,
    root_id: i64,
    done: i64,
    from: &[u8],
    to: &[u8],
    before: Option<&Stat>,
    ctime_ns: Option<i64>,
) -> Result<bool> {
    let Some(row) = find(conn, root_id, done, from)? else {
        return Ok(false);
    };
    let (above, name) = split(to);
    if name.is_empty() {
        return Ok(false);
    }
    let Some(new_up) = dir_now(conn, root_id, done, above)? else {
        return Ok(false);
    };
    if name_taken(conn, root_id, new_up, name)? {
        return Ok(false);
    }
    match row {
        Row::Dir {
            id,
            parent,
            depth,
            total,
            count,
        } => {
            // Never into itself or below itself (the disk refuses that too).
            if up_from(conn, new_up)?.contains(&id) {
                return Ok(false);
            }
            let new_depth = depth_of(conn, new_up)? + 1;
            conn.execute(
                "UPDATE dirs SET parent_id=?2, name=?3, depth=?4 WHERE id=?1",
                params![id, new_up, name, new_depth],
            )?;
            if new_depth != depth {
                conn.execute(
                    "WITH RECURSIVE below(id) AS (
                       SELECT id FROM dirs WHERE parent_id=?1
                       UNION ALL SELECT d.id FROM dirs d JOIN below b ON d.parent_id=b.id)
                     UPDATE dirs SET depth=depth+?2 WHERE id IN below",
                    params![id, new_depth - depth],
                )?;
            }
            changed_below(conn, parent, -total, -count)?;
            changed_below(conn, new_up, total, count)?;
        }
        Row::File { id, dir, size } => {
            conn.execute(
                "UPDATE files SET dir_id=?2, name=?3, ext=?4 WHERE id=?1",
                params![id, new_up, name, crate::scan::walk::extension(name)],
            )?;
            let kept = match (before, ctime_ns) {
                (Some(was), Some(ctime)) => conn.execute(
                    "UPDATE files SET ctime_ns=?2 WHERE id=?1 AND dev=?3 AND ino=?4 AND size=?5
                        AND mtime_ns=?6 AND ctime_ns=?7",
                    params![
                        id,
                        ctime,
                        was.dev,
                        was.ino,
                        was.size,
                        was.mtime_ns,
                        was.ctime_ns
                    ],
                )?,
                _ => 0,
            };
            // Its name is another now: what was proved of it is proved again (ruling CL 6).
            if let Some(was) = before {
                crate::proved::drop_mark(conn, was.dev, was.ino)?;
            }
            if kept == 0 {
                conn.execute(
                    "UPDATE files SET partial_hash=NULL, full_hash=NULL, hashed_at=NULL WHERE id=?1",
                    [id],
                )?;
            }
            changed_below(conn, dir, -size, -1)?;
            changed_below(conn, new_up, size, 1)?;
        }
    }
    Ok(true)
}

/// A folder `name` was made in the folder at `parent` (a new folder, or one a copy made). Its
/// row is shaped as the scanner leaves an empty folder of the last finished scan, without a
/// fingerprint until the next scan. False when the index could not follow.
pub fn added_folder(
    conn: &Connection,
    config: &Config,
    parent: &[u8],
    name: &[u8],
    stat: &Stat,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        let Some(up) = dir_now(conn, root_id, done, parent)? else {
            return Ok(false);
        };
        if name.is_empty() || name_taken(conn, root_id, up, name)? {
            return Ok(false);
        }
        conn.execute(
            "INSERT INTO dirs(root_id,parent_id,depth,name,mtime_ns,generation,walked,listed_whole)
             VALUES(?1,?2,?3,?4,?5,?6,1,1)",
            params![
                root_id,
                up,
                depth_of(conn, up)? + 1,
                name,
                stat.mtime_ns,
                done
            ],
        )?;
        changed_below(conn, up, 0, 0)?;
        // The pages' kept counts follow at once (`rollup::get` is kept by this version).
        crate::marks::raise_version(conn)?;
        Ok(true)
    })
}

/// A file `name` was made in the folder at `dir` (a new empty file, a copy, an upload), with
/// the BLAKE3 it was checked with and, when known, the scanner's quick hash. Its row is shaped
/// as the scanner leaves a hashed file of the last finished scan, with the status `ADDED`, so
/// it belongs to no finding and reads as "not checked yet" until the settling scan, which keeps
/// its hashes (same size, times and inode). `full_hash` is None when the file is not proved to
/// be as it was when it was checked (ruling CK, A1). False when the index could not follow.
pub fn added_file(
    conn: &Connection,
    config: &Config,
    dir: &[u8],
    name: &[u8],
    stat: &Stat,
    full_hash: Option<&[u8]>,
    partial_hash: Option<&[u8]>,
) -> Result<bool> {
    add_file(conn, config, dir, name, stat, full_hash, partial_hash)
}

/// An empty file `name` was made in the folder at `dir` (New file). Its row is shaped as the
/// scanner leaves an empty file: no hashes, as an empty file is never read nor counted as a
/// copy of anything. The status is `ADDED` until the settling scan. False when the index could
/// not follow.
pub fn added_empty_file(
    conn: &Connection,
    config: &Config,
    dir: &[u8],
    name: &[u8],
    stat: &Stat,
) -> Result<bool> {
    if stat.size != 0 {
        anyhow::bail!("a file with something in it is not an empty file");
    }
    add_file(conn, config, dir, name, stat, None, None)
}

fn add_file(
    conn: &Connection,
    config: &Config,
    dir: &[u8],
    name: &[u8],
    stat: &Stat,
    full_hash: Option<&[u8]>,
    partial_hash: Option<&[u8]>,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        let Some(up) = dir_now(conn, root_id, done, dir)? else {
            return Ok(false);
        };
        if name.is_empty() || name_taken(conn, root_id, up, name)? {
            return Ok(false);
        }
        conn.execute(
            "INSERT INTO files(dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,
                               partial_hash,full_hash,hashed_at,generation,status)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                up,
                name,
                crate::scan::walk::extension(name),
                stat.size,
                stat.mtime_ns,
                stat.ctime_ns,
                stat.dev,
                stat.ino,
                stat.nlink,
                partial_hash,
                full_hash,
                full_hash.map(|_| db::now()),
                done,
                ADDED
            ],
        )?;
        changed_below(conn, up, stat.size, 1)?;
        crate::marks::raise_version(conn)?;
        Ok(true)
    })
}

/// The thing at `path` is gone from the tree outright (an empty folder or an empty file an
/// Undo took away; never a thing moved to the Safe Bin, which needs nothing). A file row reads
/// as the scanner leaves a file it did not find (`gone`); a folder row as one an older scan
/// found, and only when nothing of the last scan is below it. False when the index could not
/// follow.
pub fn removed(conn: &Connection, config: &Config, path: &[u8]) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        match find(conn, root_id, done, path)? {
            None => Ok(false),
            Some(Row::File { id, dir, size }) => {
                conn.execute("UPDATE files SET status='gone' WHERE id=?1", [id])?;
                changed_below(conn, dir, -size, -1)?;
                crate::marks::raise_version(conn)?;
                Ok(true)
            }
            Some(Row::Dir { id, parent, .. }) => {
                let holds: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM dirs WHERE parent_id=?1 AND generation>=?2)
                         OR EXISTS(SELECT 1 FROM files WHERE dir_id=?1 AND generation>=?2
                                     AND status<>'gone')",
                    params![id, done],
                    |r| r.get(0),
                )?;
                if holds {
                    return Ok(false);
                }
                conn.execute("UPDATE dirs SET generation=0 WHERE id=?1", [id])?;
                changed_below(conn, parent, 0, 0)?;
                crate::marks::raise_version(conn)?;
                Ok(true)
            }
        }
    })
}

/// After a rename or a move of `from` to `to`: everything kept by path follows the new name:
/// the kept copies of things in the Safe Bin as the pages show them, Main folder labels, Protect
/// and leave-alone marks, people's folders and the shared folders, the three files beside the
/// index; proposals for the old path go (the next scan makes them again); and the roll-up counts
/// again (`marks::raise_version`). `rename_everywhere` of a merge is this and its own row edit.
/// `row_followed`: whether the index row has the new name; if not, its rows keep the old one
/// until the next whole scan, so a hidden place below it stays hidden there too.
pub fn follow_path(
    conn: &Connection,
    config: &Config,
    from: &[u8],
    to: &[u8],
    row_followed: bool,
) -> Result<()> {
    // Each table is asked only for the rows at or below `from`, in SQL (a path is its bytes):
    // never every row of it per thing moved, and an error is handed on, never taken as "none"
    // (code review of group 2, SHOULD 2; planning AY 2).
    let mut below = from.to_vec();
    below.push(b'/');
    let at_or_below = |col: &str| format!("({col}=?1 OR substr({col},1,?2)=?3)");
    let args = params![from, below.len() as i64, below];
    // The kept copies of things in the Safe Bin, as the pages show them.
    let kept: Vec<(String, i64, Vec<u8>)> = conn
        .prepare_cached(&format!(
            "SELECT batch,n,keeper FROM bin_items WHERE keeper IS NOT NULL AND {}",
            at_or_below("keeper")
        ))?
        .query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (batch, n, k) in kept {
        if let Some(p) = rename_path(&k, from, to) {
            conn.execute(
                "UPDATE bin_items SET keeper=?3 WHERE batch=?1 AND n=?2",
                params![batch, n, p],
            )?;
        }
    }
    // Things in the Safe Bin go back to the new place (06 #12), as their manifests say once
    // the rename is written beside the Safe Bin; a thing at `from` itself is not below it. Rows
    // put back or deleted for good follow too, so the page never names a place that moved on,
    // a hidden folder's old name among them (security review of group 2, SHOULD 4; planning AZ).
    let waiting: Vec<(String, i64, Vec<u8>)> = conn
        .prepare_cached(&format!(
            "SELECT batch,n,path FROM bin_items WHERE {}",
            at_or_below("path")
        ))?
        .query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (batch, n, p) in waiting {
        if p.as_slice() != from
            && let Some(now) = rename_path(&p, from, to)
        {
            conn.execute(
                "UPDATE bin_items SET path=?3 WHERE batch=?1 AND n=?2",
                params![batch, n, now],
            )?;
        }
    }
    // Where a row was put back to follows as well (security review of group 2, SHOULD 4).
    let back_to: Vec<(String, i64, Vec<u8>)> = conn
        .prepare_cached(&format!(
            "SELECT batch,n,put_back_to FROM bin_items WHERE put_back_to IS NOT NULL AND {}",
            at_or_below("put_back_to")
        ))?
        .query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (batch, n, p) in back_to {
        if let Some(now) = rename_path(&p, from, to) {
            conn.execute(
                "UPDATE bin_items SET put_back_to=?3 WHERE batch=?1 AND n=?2",
                params![batch, n, now],
            )?;
        }
    }
    // Proposals are made again at the next scan; the old ones would name a folder that is gone.
    let proposals: Vec<Vec<u8>> = conn
        .prepare_cached(&format!(
            "SELECT path FROM label_proposals WHERE {}",
            at_or_below("path")
        ))?
        .query_map(args, |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for p in proposals {
        if rename_path(&p, from, b"").is_some() {
            conn.execute("DELETE FROM label_proposals WHERE path=?1", [p])?;
        }
    }
    // The records of Copy to Archive kept by path (safety NIT 8 of 3a; T1b-2): its part-file
    // folder, the folders it made, the second names and the files it made, so a later "Go on",
    // Undo or "Take the second names out again" finds them under the new name. Its target is
    // the folder as picked: a waiting copy finds that folder again by its id at its start (3a
    // must-fix b), and a target is never rewritten to a place its maker may not see.
    // Tables keyed by (copy, a number or the path): the key reads the row, the path follows.
    for (table, col, key) in [
        ("drive_copies", "part_dir", "id"),
        ("drive_copy_folders", "path", "copy"),
        ("drive_copy_links", "path", "n"),
        ("drive_copy_links", "named", "n"),
        ("drive_copy_made", "path", "n"),
    ] {
        let one = table == "drive_copies";
        let rows: Vec<(i64, i64, Vec<u8>)> = conn
            .prepare_cached(&format!(
                "SELECT {},{key},{col} FROM {table} WHERE {col} IS NOT NULL AND {}",
                if one { "id" } else { "copy" },
                at_or_below(col)
            ))?
            .query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (copy, k, p) in rows {
            if let Some(n) = rename_path(&p, from, to) {
                if one {
                    conn.execute(
                        &format!("UPDATE {table} SET {col}=?2 WHERE id=?1"),
                        params![copy, n],
                    )?;
                } else if key == "copy" {
                    conn.execute(
                        &format!("UPDATE {table} SET {col}=?3 WHERE copy=?1 AND {col}=?2"),
                        params![copy, p, n],
                    )?;
                } else {
                    conn.execute(
                        &format!("UPDATE {table} SET {col}=?3 WHERE copy=?1 AND {key}=?2"),
                        params![copy, k, n],
                    )?;
                }
            }
        }
    }
    for table in ["folder_labels", "protect_marks", "leave_marks"] {
        let rows: Vec<(i64, Vec<u8>)> = conn
            .prepare_cached(&format!(
                "SELECT rowid,path FROM {table} WHERE {}",
                at_or_below("path")
            ))?
            .query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (rowid, p) in rows {
            if let Some(n) = rename_path(&p, from, to) {
                conn.execute(
                    &format!("UPDATE {table} SET path=?2 WHERE rowid=?1"),
                    params![rowid, n],
                )?;
            }
        }
    }
    let text_from = String::from_utf8_lossy(from).into_owned();
    let text_to = String::from_utf8_lossy(to).into_owned();
    let move_text = |s: &str| -> String {
        rename_path(
            s.trim_matches('/').as_bytes(),
            text_from.as_bytes(),
            text_to.as_bytes(),
        )
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_else(|| s.to_string())
    };
    let people: Vec<(i64, String)> = conn
        .prepare("SELECT id,folders FROM people")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (pid, folders) in people {
        let list: Vec<String> = serde_json::from_str(&folders).unwrap_or_default();
        let new: Vec<String> = list.iter().map(|f| move_text(f)).collect();
        if new != list {
            conn.execute(
                "UPDATE people SET folders=?2 WHERE id=?1",
                params![pid, serde_json::to_string(&new)?],
            )?;
        }
    }
    // The hidden folders follow too (planning S item 4, T1b-2), in the same step, on the safe
    // side (planning AS MUST 2): what is hidden is every entry of the settings file AND each
    // place a rename or a move took one to (the setting `hidden_follow`, entry -> places it was
    // taken to). An entry itself stays hidden, so a new folder made at the old name is hidden
    // too; a taken place that comes back to its entry (an Undo) is dropped.
    let root_id = crate::scan::root_id(conn, config)?;
    // A hidden folder is matched in any capitals, as the rules match it (`db::under_prefix`).
    let follow_key = |h: &str| -> Option<String> {
        let parts: Vec<&str> = h
            .trim_matches('/')
            .split('/')
            .filter(|p| !p.is_empty())
            .collect();
        let from_parts: Vec<&[u8]> = from
            .split(|b| *b == b'/')
            .filter(|p| !p.is_empty())
            .collect();
        if from_parts.is_empty()
            || parts.len() < from_parts.len()
            || parts
                .iter()
                .zip(&from_parts)
                .any(|(a, b)| db::name_key(a.as_bytes()) != db::name_key(b))
        {
            return None;
        }
        let mut out = text_to.trim_matches('/').to_string();
        for rest in &parts[from_parts.len()..] {
            out.push('/');
            out.push_str(rest);
        }
        Some(out)
    };
    let same = |a: &str, b: &str| db::prefix_keys(a) == db::prefix_keys(b);
    let mut taken = db::hidden_taken(conn)?;
    let mut changed = false;
    for entry in &config.root.hidden_prefixes {
        // The entry's places in any spelling of it (security review of group 2, MUST 3): kept
        // under the entry as the settings file spells it now.
        let mut found: Vec<String> = Vec::new();
        taken.retain(|k, v| {
            if db::prefix_keys(k) == db::prefix_keys(entry) {
                found.append(v);
                false
            } else {
                true
            }
        });
        let places = taken.entry(entry.clone()).or_default();
        places.extend(found);
        let mut next: Vec<String> = Vec::new();
        // The entry's own folder, and each place it was taken to, where this step takes it.
        for at in std::iter::once(entry.clone()).chain(places.iter().cloned()) {
            let now = follow_key(&at).unwrap_or_else(|| at.clone());
            if now != at {
                changed = true;
                if !row_followed && !same(&at, entry) {
                    db::leave_hidden(conn, &at)?;
                }
            }
            if !same(&now, entry) && !next.iter().any(|n| same(n, &now)) {
                next.push(now);
            }
        }
        // A taken place that is not where anything went any more, but was there before this
        // step (the entry's own folder stayed), is kept: only a place that came back to the
        // entry is dropped.
        *places = next;
    }
    // A place left behind by an earlier rename, below a folder that is renamed now: hidden
    // under both names (its old one stays in the list).
    for at in db::hidden_left(conn)? {
        if let Some(now) = follow_key(&at)
            && row_followed
        {
            db::leave_hidden(conn, &now)?;
            changed = true;
        }
    }
    taken.retain(|_, v| !v.is_empty());
    if changed {
        db::set_setting(conn, "hidden_follow", &serde_json::to_string(&taken)?)?;
    }
    // A thing moved into (or out of) a hidden folder: the whole-Archive views go by the
    // groups' hidden marks, so they are set again now, not at the next scan (security review
    // of group 2, MUST 2; planning AZ).
    let hidden = db::hidden_now(conn, &config.root.hidden_prefixes)?;
    let keys: Vec<Vec<String>> = hidden.iter().map(|h| db::prefix_keys(h)).collect();
    if changed || db::under_prefix(from, &keys) || db::under_prefix(to, &keys) {
        crate::scan::groups::hidden_moved(conn, root_id, &hidden)?;
    }
    let shared = rollup::shared_folders(conn)?;
    let new: Vec<String> = shared.iter().map(|f| move_text(f)).collect();
    if new != shared {
        db::set_setting(conn, "shared_folders", &serde_json::to_string(&new)?)?;
    }
    crate::homes::save_labels(conn, config)?;
    crate::marks::save_marks(conn, config)?;
    crate::leave::save_leave(conn, config)?;
    crate::marks::raise_version(conn)?;
    Ok(())
}

/// A second name `name` was made in the folder at `dir` for the file `was` (file 15 E10): every
/// row of that file, as the index saw it, gets its new link count and change time, and the new
/// name gets a row with the same fingerprints, so the next scan reads none of them. Folders a
/// copy made on the way get rows too. False when the index could not follow for the new name;
/// the rows of the file are followed all the same.
pub fn linked(
    conn: &Connection,
    config: &Config,
    root: &crate::safe::disk::Folder,
    dir: &[u8],
    name: &[u8],
    was: &Stat,
    made: &Stat,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    let (full, partial): (Option<Vec<u8>>, Option<Vec<u8>>) = in_one(conn, || {
        crate::proved::drop_mark(conn, was.dev, was.ino)?;
        conn.execute(
            "UPDATE files SET nlink=?5, ctime_ns=?6 WHERE dev=?1 AND ino=?2 AND size=?3
               AND ctime_ns=?4 AND mtime_ns=?8 AND status IN ('ok',?7)",
            params![
                was.dev,
                was.ino,
                was.size,
                was.ctime_ns,
                made.nlink,
                made.ctime_ns,
                ADDED,
                was.mtime_ns
            ],
        )?;
        Ok(conn
            .query_row(
                "SELECT full_hash,partial_hash FROM files WHERE dev=?1 AND ino=?2 AND size=?3
                   AND mtime_ns=?4 AND ctime_ns=?5 AND full_hash IS NOT NULL ORDER BY id LIMIT 1",
                params![was.dev, was.ino, was.size, was.mtime_ns, made.ctime_ns],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, None)))
    })?;
    let Some(full) = full else { return Ok(false) };
    // The folders on the way, as the scanner would list them.
    let mut at: Vec<u8> = Vec::new();
    let mut open = root.open_self()?;
    for n in dir.split(|b| *b == b'/').filter(|n| !n.is_empty()) {
        open = open.open(n)?;
        let next = crate::paths::join(&at, n);
        let done = done_generation(conn, root_id)?;
        if dir_now(conn, root_id, done, &next)?.is_none()
            && !added_folder(conn, config, &at, n, &open.stat_self()?)?
        {
            return Ok(false);
        }
        at = next;
    }
    add_file(
        conn,
        config,
        dir,
        name,
        made,
        Some(&full),
        partial.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// The move_job_web flake ("database is locked", code 517, in `renamed` -> `move_row`; 1 to
    /// 2 of 20 runs on fbdd518, d8887ff and c4b1bf0): a transaction of `in_one` read the index
    /// first and wrote after; when another connection (the scan after a restart) wrote in
    /// between, SQLite refused at once to let that old read become a write (SQLITE_BUSY_SNAPSHOT;
    /// the busy wait never runs for it). An edit of the index takes the write lock first, so
    /// the other writer waits for it instead.
    #[test]
    fn an_index_edit_never_fails_because_another_connection_wrote_in_between() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let conn = db::create(&path).unwrap();
        conn.execute_batch("CREATE TABLE t(n INTEGER); INSERT INTO t VALUES (0);")
            .unwrap();
        let (wrote_tx, wrote) = mpsc::channel::<()>();
        let (go_tx, go) = mpsc::channel::<()>();
        let other_path = path.clone();
        let other = std::thread::spawn(move || {
            let c = db::open(&other_path).unwrap();
            go.recv().unwrap();
            // Waits (busy_timeout) while the edit holds the write lock.
            c.execute("UPDATE t SET n=n+10", []).unwrap();
            let _ = wrote_tx.send(());
        });
        let got = in_one(&conn, || {
            let n: i64 = conn.query_row("SELECT n FROM t", [], |r| r.get(0))?;
            go_tx.send(()).unwrap();
            // The other connection's write lands now when nothing holds the lock.
            let _ = wrote.recv_timeout(Duration::from_millis(500));
            conn.execute("UPDATE t SET n=?1", [n + 1])?;
            Ok(n)
        });
        other.join().unwrap();
        assert_eq!(got.map_err(|e| format!("{e:#}")), Ok(0));
        let n: i64 = conn.query_row("SELECT n FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 11, "both edits are in, one after the other");
    }
}
