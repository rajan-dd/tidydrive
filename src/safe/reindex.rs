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
    Ok(())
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

/// Runs `edit` in a transaction of its own, unless the caller has one.
fn in_one<T>(conn: &Connection, edit: impl FnOnce() -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return edit();
    }
    let tx = conn.unchecked_transaction()?;
    let out = edit()?;
    tx.commit()?;
    Ok(out)
}

/// A thing was renamed, or moved to another folder of the Archive, from `from` to `to` (paths
/// below the top). The row keeps its id: a `dirs` row gets its new folder, name and depth (and
/// every folder below its new depth), a `files` row its new folder, name, extension and, when
/// given, the change time the rename gave it, so the next scan does not read it again. Then
/// every record kept by path follows (`follow_path`). The caller writes the rename beside the
/// Safe Bin (`renames.jsonl`) itself, as that file is in the tree. False when the index could
/// not follow and the settling scan will.
pub fn renamed(
    conn: &Connection,
    config: &Config,
    from: &[u8],
    to: &[u8],
    ctime_ns: Option<i64>,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        let edited = move_row(conn, root_id, done, from, to, ctime_ns)?;
        follow_path(conn, config, from, to)?;
        Ok(edited)
    })
}

fn move_row(
    conn: &Connection,
    root_id: i64,
    done: i64,
    from: &[u8],
    to: &[u8],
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
                "UPDATE files SET dir_id=?2, name=?3, ext=?4, ctime_ns=coalesce(?5,ctime_ns)
                  WHERE id=?1",
                params![
                    id,
                    new_up,
                    name,
                    crate::scan::walk::extension(name),
                    ctime_ns
                ],
            )?;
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
/// its hashes (same size, times and inode). False when the index could not follow.
pub fn added_file(
    conn: &Connection,
    config: &Config,
    dir: &[u8],
    name: &[u8],
    stat: &Stat,
    full_hash: &[u8],
    partial_hash: Option<&[u8]>,
) -> Result<bool> {
    add_file(conn, config, dir, name, stat, Some(full_hash), partial_hash)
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
pub fn follow_path(conn: &Connection, config: &Config, from: &[u8], to: &[u8]) -> Result<()> {
    // The kept copies of things in the Safe Bin, as the pages show them.
    let kept: Vec<(String, i64, Vec<u8>)> = conn
        .prepare("SELECT batch,n,keeper FROM bin_items WHERE keeper IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (batch, n, k) in kept {
        if let Some(p) = rename_path(&k, from, to) {
            conn.execute(
                "UPDATE bin_items SET keeper=?3 WHERE batch=?1 AND n=?2",
                params![batch, n, p],
            )?;
        }
    }
    // Things waiting in the Safe Bin go back to the new place (06 #12), as their manifests say
    // once the rename is written beside the Safe Bin; a thing at `from` itself is not below it.
    let waiting: Vec<(String, i64, Vec<u8>)> = conn
        .prepare("SELECT batch,n,path FROM bin_items WHERE state='in_bin'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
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
    // Proposals are made again at the next scan; the old ones would name a folder that is gone.
    let proposals: Vec<Vec<u8>> = conn
        .prepare("SELECT path FROM label_proposals")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for p in proposals {
        if rename_path(&p, from, b"").is_some() {
            conn.execute("DELETE FROM label_proposals WHERE path=?1", [p])?;
        }
    }
    for table in ["folder_labels", "protect_marks", "leave_marks"] {
        let rows: Vec<(i64, Vec<u8>)> = conn
            .prepare(&format!("SELECT rowid,path FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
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
