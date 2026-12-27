//! Keeping the index right after an action, without a full scan (03 section 8, 04 E): a file or
//! folder added, a thing renamed or moved, a thing removed. It writes rows only, never the tree;
//! that the findings are owed is written with the rows, and the action works them out before its
//! answer, or leaves them to the pass (`scan::part`). The rows are a help for the pages: every later Safe Bin run checks keepers on the disk, so a wrong row can never cause a
//! wrong move. Each edit changes `dirs` or `files`, so the index's change count
//! (`db::index_changes`, kept by triggers) moves with it and no kept answer outlives it.
//!
//! Order (03 section 8): `want_scan` before the disk step, then the disk step, then the edit
//! here in one transaction. When the index cannot follow (the thing has no row yet, a stale
//! row holds the new name), the edit is left to the pass, which `want_scan` asked for. The rows
//! of a thing that went to the Safe Bin say "gone" (`went`); until they do,
//! `mirror::in_bin_ids` shows it as binned.

use crate::config::Config;
use crate::db;
use crate::paths::rename_path;
use crate::rollup;
use crate::safe::disk::{Folder, Kind, Stat};
use crate::scan::owed;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// The setting that says something is outstanding (`scan::owed`): the number of the last scan
/// that had begun then. A version before the list of changed folders runs a whole scan for it.
pub const WANTED: &str = "rescan_wanted";
/// The status of a file row an action added that must be read first. Until then it reads as "not checked
/// yet": never as "only here" and never as a copy (no finding holds it).
pub const ADDED: &str = "added";

/// Writes down the folders an action is about to change, before its disk step (`scan::owed`):
/// the pass that follows lists them again. `deep`: with everything below.
pub fn want(conn: &Connection, folders: &[(&[u8], bool)]) -> Result<()> {
    crate::scan::owed::changed(conn, folders)
}

/// `want` for the folders these things are in.
pub fn want_parents<'a>(
    conn: &Connection,
    paths: impl IntoIterator<Item = &'a [u8]>,
) -> Result<()> {
    let above: std::collections::BTreeSet<&[u8]> = paths.into_iter().map(|p| split(p).0).collect();
    let folders: Vec<(&[u8], bool)> = above.into_iter().map(|p| (p, false)).collect();
    want(conn, &folders)
}

/// A whole scan is owed, at the next nightly time: what is wrong names no folder.
pub fn want_scan(conn: &Connection) -> Result<()> {
    crate::scan::owed::owe(conn, crate::scan::owed::NOT_AS_THOUGHT, false)
}

/// Whether anything is outstanding: folders to list, findings to work out, or a whole scan. The
/// setting is the only word a version before the list understands (it then scans the whole).
pub fn scan_wanted(conn: &Connection) -> Result<bool> {
    Ok(db::setting(conn, WANTED)?.is_some())
}

/// At the end of a whole scan: what was asked for before it began is met.
pub fn scan_finished(conn: &Connection, run_id: i64) -> Result<()> {
    in_one(conn, || {
        crate::scan::owed::whole_done(conn, run_id)?;
        conn.execute("DELETE FROM index_missed WHERE run<?1", [run_id])?;
        Ok(())
    })?;
    crate::proved::prune(conn)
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
        "the index did not follow an action; a pass lists its folder, and a whole scan is owed"
    );
    let written = conn
        .execute(
            "INSERT INTO index_missed(at,run,what,path,why)
             VALUES(?1,(SELECT coalesce(max(id),0) FROM runs),?2,?3,?4)",
            params![db::now(), what, path, why],
        )
        .map_err(anyhow::Error::from)
        .and_then(|_| crate::scan::owed::not_followed(conn, path));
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
    Ok(conn
        .prepare_cached(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        )?
        .query_row([root_id], |r| r.get(0))?)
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
        .prepare_cached("SELECT id FROM dirs WHERE id=?1 AND generation>=?2")?
        .query_row(params![id, done], |r| r.get(0))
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

/// Whether a row of the current index holds `name` in folder `dir`. A row an older scan left
/// (a thing that is gone) does not: it is taken over or steps aside.
fn name_taken(conn: &Connection, root_id: i64, done: i64, dir: i64, name: &[u8]) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM dirs WHERE root_id=?1 AND parent_id=?2 AND name=?3
                             AND generation>=?4)
                 OR EXISTS(SELECT 1 FROM files WHERE dir_id=?2 AND name=?3
                             AND generation>=?4 AND status<>'gone')",
        )?
        .query_row(params![root_id, dir, name, done], |r| r.get(0))?)
}

/// The row of a thing that is gone and holds a name another thing gets now (the index's names
/// are unique per folder, old rows included). It steps aside for the edit and then takes the
/// name that became free, so no row is deleted and every id stays what it was.
struct Aside {
    table: &'static str,
    up: &'static str,
    id: i64,
}

impl Aside {
    /// `name_taken` was asked before: a row found here is one of a thing that is gone.
    fn step(conn: &Connection, folder: bool, dir: i64, name: &[u8]) -> Result<Option<Aside>> {
        let (table, up) = if folder {
            ("dirs", "parent_id")
        } else {
            ("files", "dir_id")
        };
        let id: Option<i64> = conn
            .query_row(
                &format!("SELECT id FROM {table} WHERE {up}=?1 AND name=?2"),
                params![dir, name],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        // No name on a disk holds a NUL or a slash.
        let mut free = b"\0/".to_vec();
        free.extend_from_slice(id.to_string().as_bytes());
        conn.execute(
            &format!("UPDATE {table} SET name=?2 WHERE id=?1"),
            params![id, free],
        )?;
        Ok(Some(Aside { table, up, id }))
    }

    /// Its place now: the one the thing with a row of its own has left.
    fn rest(self, conn: &Connection, dir: i64, name: &[u8]) -> Result<()> {
        conn.execute(
            &format!(
                "UPDATE {} SET {}=?2, name=?3 WHERE id=?1",
                self.table, self.up
            ),
            params![self.id, dir, name],
        )?;
        Ok(())
    }
}

/// Gives folder row `dir` another name in the folder it is in. False, and nothing is written,
/// when a row holds that name already.
pub(super) fn rename_dir_row(
    conn: &Connection,
    root_id: i64,
    dir: i64,
    name: &[u8],
) -> Result<bool> {
    let (up, old): (i64, Vec<u8>) =
        conn.query_row("SELECT parent_id,name FROM dirs WHERE id=?1", [dir], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if name_taken(conn, root_id, done_generation(conn, root_id)?, up, name)? {
        return Ok(false);
    }
    let aside = Aside::step(conn, true, up, name)?;
    conn.execute("UPDATE dirs SET name=?2 WHERE id=?1", params![dir, name])?;
    if let Some(a) = aside {
        a.rest(conn, up, &old)?;
    }
    Ok(true)
}

fn depth_of(conn: &Connection, dir: i64) -> Result<i64> {
    Ok(conn
        .prepare_cached("SELECT depth FROM dirs WHERE id=?1")?
        .query_row([dir], |r| r.get(0))?)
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
pub(crate) fn in_one<T>(conn: &Connection, edit: impl FnOnce() -> Result<T>) -> Result<T> {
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
    // On the disk before the caller writes the action down as done: after that line a start does
    // not follow the rename again, and a power cut would leave the marks at the old name (CV 2).
    crate::scan::owed::on_disk(conn, || {
        let done = done_generation(conn, root_id)?;
        let edited = move_row(conn, root_id, done, from, to, before, ctime_ns)?;
        folder_times(conn, config, root_id, &[split(from).0, split(to).0])?;
        follow_path(conn, config, from, to, edited)?;
        owed::part_findings(conn)?;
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
    if name_taken(conn, root_id, done, new_up, name)? {
        return Ok(false);
    }
    let old = split(from).1;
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
            let aside = Aside::step(conn, true, new_up, name)?;
            conn.execute(
                "UPDATE dirs SET parent_id=?2, name=?3, depth=?4 WHERE id=?1",
                params![id, new_up, name, new_depth],
            )?;
            if let Some(a) = aside {
                a.rest(conn, parent, old)?;
            }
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
            let aside = Aside::step(conn, false, new_up, name)?;
            conn.execute(
                "UPDATE files SET dir_id=?2, name=?3, ext=?4 WHERE id=?1",
                params![id, new_up, name, crate::scan::walk::extension(name)],
            )?;
            if let Some(a) = aside {
                a.rest(conn, dir, old)?;
            }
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
/// fingerprint, and as not walked yet, so the next pass lists it (`scan::pass`). False when the index could not follow.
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
        if name.is_empty() || name_taken(conn, root_id, done, up, name)? {
            return Ok(false);
        }
        // The row of a folder of that name that is gone comes back to life, as a scan does it.
        conn.execute(
            "INSERT INTO dirs(root_id,parent_id,depth,name,mtime_ns,generation,walked,listed_whole)
             VALUES(?1,?2,?3,?4,?5,?6,0,1)
             ON CONFLICT(root_id,parent_id,name) DO UPDATE SET depth=?3, mtime_ns=?5, generation=?6,
               walked=0, listed_whole=1, fingerprint=NULL, total_size=0, file_count=0",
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
        folder_times(conn, config, root_id, &[parent])?;
        owed::part_findings(conn)?;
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
        if name.is_empty() || name_taken(conn, root_id, done, up, name)? {
            return Ok(false);
        }
        // The row of a file of that name that is gone comes back to life, as a scan does it; it
        // is in no finding of what it was.
        let gone: Option<i64> = conn
            .prepare_cached("SELECT id FROM files WHERE dir_id=?1 AND name=?2")?
            .query_row(params![up, name], |r| r.get(0))
            .optional()?;
        if let Some(id) = gone {
            leave_findings(conn, &[id], &[])?;
        }
        conn.prepare_cached(
            "INSERT INTO files(dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,
                               partial_hash,full_hash,hashed_at,generation,status)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(dir_id,name) DO UPDATE SET ext=?3, size=?4, mtime_ns=?5, ctime_ns=?6,
               dev=?7, ino=?8, nlink=?9, partial_hash=?10, full_hash=?11, hashed_at=?12,
               generation=?13, status=?14",
        )?
        .execute(params![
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
        ])?;
        changed_below(conn, up, stat.size, 1)?;
        folder_times(conn, config, root_id, &[dir])?;
        owed::part_findings(conn)?;
        crate::marks::raise_version(conn)?;
        Ok(true)
    })
}

/// The folders at `paths` get the modified time they have on the disk now: the action itself
/// changed it. It is shown and used to choose between copies, never to skip a folder in a scan.
/// A folder that cannot be looked at keeps what it has.
fn folder_times(conn: &Connection, config: &Config, root_id: i64, paths: &[&[u8]]) -> Result<()> {
    let Ok(root) = Folder::open_path(&config.root.path) else {
        return Ok(());
    };
    let once: std::collections::BTreeSet<&&[u8]> = paths.iter().collect();
    for path in once {
        let names: Vec<Vec<u8>> = path
            .split(|b| *b == b'/')
            .filter(|n| !n.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        let Ok(st) = root.open_names(&names).and_then(|f| f.stat_self()) else {
            continue;
        };
        if let Some(id) = db::dir_at(conn, root_id, path)? {
            conn.prepare_cached("UPDATE dirs SET mtime_ns=?2 WHERE id=?1 AND mtime_ns<>?2")?
                .execute(params![id, st.mtime_ns])?;
        }
    }
    Ok(())
}

/// These rows are of things that are gone for good: they leave their findings.
fn leave_findings(conn: &Connection, files: &[i64], dirs: &[i64]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS left_files(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS left_dirs(id INTEGER PRIMARY KEY);
         DELETE FROM left_files; DELETE FROM left_dirs;",
    )?;
    for id in files {
        conn.prepare_cached("INSERT OR IGNORE INTO left_files VALUES(?1)")?
            .execute([id])?;
    }
    for id in dirs {
        conn.prepare_cached("INSERT OR IGNORE INTO left_dirs VALUES(?1)")?
            .execute([id])?;
    }
    crate::scan::groups::leave(conn)
}

/// These files (row, folder) hold something else than the index said: the findings they, and the
/// folders they are in, belong to go, and their folders are looked at again.
pub(crate) fn not_as_thought(conn: &Connection, rows: &[(i64, i64)]) -> Result<()> {
    let files: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let mut dirs: Vec<i64> = Vec::new();
    let mut paths = db::Paths::default();
    for (_, dir) in rows {
        want(conn, &[(&paths.names(conn, *dir)?.join(&b'/'), false)])?;
        let mut at = *dir;
        while at != 0 && !dirs.contains(&at) {
            dirs.push(at);
            at = conn
                .prepare_cached("SELECT parent_id FROM dirs WHERE id=?1")?
                .query_row([at], |r| r.get(0))?;
        }
    }
    // The whole finding goes, as it can be the copy to keep that is none.
    for (kind, items) in [("file", &files), ("folder", &dirs)] {
        for item in items {
            let found: Vec<i64> = conn
                .prepare_cached(
                    "SELECT g.id FROM group_members m JOIN groups g ON g.id=m.group_id
                      WHERE m.item_id=?1 AND g.kind=?2",
                )?
                .query_map(params![item, kind], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for id in found {
                conn.prepare_cached("DELETE FROM group_members WHERE group_id=?1")?
                    .execute([id])?;
                conn.prepare_cached("DELETE FROM groups WHERE id=?1")?
                    .execute([id])?;
            }
        }
    }
    crate::marks::raise_version(conn)
}

/// The thing at `path` was removed from the Safe Bin for good. While it was in there the pages
/// left its rows out as "in the Safe Bin"; now the rows themselves say that it is gone, with
/// everything below a folder, and it leaves its findings. The caller has looked that nothing
/// stands at `path`. True also when the index has no such thing any more.
pub fn purged(conn: &Connection, root_id: i64, path: &[u8]) -> Result<bool> {
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        let Some(row) = find(conn, root_id, done, path)? else {
            return Ok(true);
        };
        let (files, dirs) = gone(conn, row)?;
        leave_findings(conn, &files, &dirs)?;
        owed::part_findings(conn)?;
        crate::marks::raise_version(conn)?;
        Ok(true)
    })
}

/// A thing that went to the Safe Bin: a file with the hash that was read for it, and its change
/// time there when nothing changed it from that reading until just after the move.
pub struct Went {
    pub path: Vec<u8>,
    pub hash: Vec<u8>,
    pub ctime: Option<i64>,
}

/// A file that came back from the Safe Bin: as it was in there just before, and as it is now,
/// the same thing by the checks of a rename.
#[derive(Debug, Clone)]
pub struct Kept {
    pub in_bin: Stat,
    pub now: Stat,
}

struct GoneRow {
    facts: (i64, i64, i64, i64, i64),
    full: Option<Vec<u8>>,
    quick: Option<Vec<u8>>,
}

/// The row that a file which was at this place left behind.
fn gone_row(
    conn: &Connection,
    root_id: i64,
    done: i64,
    dir: &[u8],
    name: &[u8],
) -> Result<Option<GoneRow>> {
    let Some(up) = dir_now(conn, root_id, done, dir)? else {
        return Ok(None);
    };
    Ok(conn
        .prepare_cached(
            "SELECT dev,ino,size,mtime_ns,ctime_ns,full_hash,partial_hash FROM files
              WHERE dir_id=?1 AND name=?2 AND status='gone'",
        )?
        .query_row(params![up, name], |r| {
            Ok(GoneRow {
                facts: (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?),
                full: r.get(5)?,
                quick: r.get(6)?,
            })
        })
        .optional()?)
}

/// These things went to the Safe Bin: their rows say "gone", with everything below a folder, as
/// the pass would leave them when it lists their folders again. Their findings are worked out by
/// the caller; that they are owed is written down with the rows.
///
/// The row of a file keeps its fingerprint and gets the change time that the move gave the file,
/// when that is known: `came_back` compares all five facts with it (ruling CX 7). The manifest
/// says that time too, but it lies in the tree, where others can write; the index does not.
pub fn went(conn: &Connection, config: &Config, root_id: i64, things: &[Went]) -> Result<()> {
    in_one(conn, || {
        let done = done_generation(conn, root_id)?;
        for t in things {
            if let Some(row) = find(conn, root_id, done, &t.path)? {
                let file = match row {
                    Row::File { id, .. } => Some(id),
                    Row::Dir { .. } => None,
                };
                gone(conn, row)?;
                if let (Some(id), Some(ctime)) = (file, t.ctime) {
                    conn.prepare_cached(
                        "UPDATE files SET ctime_ns=?2 WHERE id=?1 AND full_hash=?3",
                    )?
                    .execute(params![id, ctime, t.hash])?;
                }
            }
        }
        // The folders they were in were changed by this only: nothing to tell the person.
        let ups: std::collections::BTreeSet<&[u8]> = things
            .iter()
            .map(|t| crate::shield::parent(&t.path))
            .collect();
        folder_times(conn, config, root_id, &ups.into_iter().collect::<Vec<_>>())?;
        owed::part_findings(conn)?;
        crate::marks::raise_version(conn)
    })
}

/// The rows of a thing, and of everything below it, say "gone". Gives the files and folders.
fn gone(conn: &Connection, row: Row) -> Result<(Vec<i64>, Vec<i64>)> {
    let (up, size, count, files, dirs) = match row {
        Row::File { id, dir, size } => (dir, size, 1, vec![id], vec![]),
        Row::Dir {
            id,
            parent,
            total,
            count,
            ..
        } => {
            let dirs: Vec<i64> = conn
                .prepare_cached(
                    "WITH RECURSIVE below(id) AS (SELECT ?1
                       UNION ALL SELECT d.id FROM dirs d JOIN below b ON d.parent_id=b.id)
                     SELECT id FROM below",
                )?
                .query_map([id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut files: Vec<i64> = Vec::new();
            for d in &dirs {
                let some: Vec<i64> = conn
                    .prepare_cached("SELECT id FROM files WHERE dir_id=?1 AND status<>'gone'")?
                    .query_map([d], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                files.extend(some);
            }
            (parent, total, count, files, dirs)
        }
    };
    for id in &files {
        conn.prepare_cached("UPDATE files SET status='gone' WHERE id=?1")?
            .execute([id])?;
    }
    // A move of one name gives the file another change time under each of its names: the folders
    // of the names that stay are listed again, as the pass does it for a name it finds gone.
    for id in &files {
        conn.prepare_cached(
            "UPDATE dirs SET walked=0 WHERE walked=1 AND id IN
               (SELECT o.dir_id FROM files f JOIN files o ON o.dev=f.dev AND o.ino=f.ino
                 WHERE f.id=?1 AND f.nlink>1 AND o.status<>'gone')",
        )?
        .execute([id])?;
    }
    for id in &dirs {
        conn.prepare_cached("UPDATE dirs SET generation=0, fingerprint=NULL WHERE id=?1")?
            .execute([id])?;
    }
    changed_below(conn, up, -size, -count)?;
    Ok((files, dirs))
}

/// How many things of a folder that came back get their rows while the person waits.
const BACK_AT_ONCE: usize = 200;

/// A file or a folder came back to `path`: put back from the Safe Bin, or copied back from a
/// restore point. Rows that are still there (no scan ran while it was away) stay as they are.
/// Otherwise it gets rows again, with the folders on the way to it and everything below it,
/// without a fingerprint: the files read as "not checked yet". Of a big folder only the first
/// `BACK_AT_ONCE` things: the rest is left to the pass, as the person waits here and the lock is
/// held (security review, MUST 2). False when the index could not follow for all of it.
///
/// A file keeps its fingerprint when all five facts it rests on are the same (ruling CX 7): always
/// by its row, which stayed behind as "gone" (`went`): the thing itself as it was in the Safe Bin
/// (`kept`), a file in a folder as it is (a move of its folder changes none of its facts).
pub fn came_back(
    conn: &Connection,
    config: &Config,
    root: &Folder,
    path: &[u8],
    kept: Option<&Kept>,
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    let done = done_generation(conn, root_id)?;
    if let Some(row) = find(conn, root_id, done, path)? {
        // A pass that saw the folder gone had begun to take its files out of the index.
        if let Row::Dir { id, .. } = row
            && holds_gone(conn, id)?
        {
            want(conn, &[(path, true)])?;
        }
        crate::marks::raise_version(conn)?;
        return Ok(true);
    }
    let names: Vec<&[u8]> = path
        .split(|b| *b == b'/')
        .filter(|n| !n.is_empty())
        .collect();
    let Some((last, above)) = names.split_last() else {
        return Ok(false);
    };
    let mut at: Vec<u8> = Vec::new();
    let mut open = root.open_self()?;
    let dev = open.stat_self()?.dev;
    for n in above {
        open = open.open(n)?;
        let next = crate::paths::join(&at, n);
        if dir_now(conn, root_id, done, &next)?.is_none()
            && !added_folder(conn, config, &at, n, &open.stat_self()?)?
        {
            return Ok(false);
        }
        at = next;
    }
    let mut whole = true;
    let mut rows = 0;
    // (the folder's path, the folder open, the names in it that came back)
    let mut todo = vec![(at, open, vec![last.to_vec()])];
    while let Some((at, open, names)) = todo.pop() {
        for n in names {
            if rows == BACK_AT_ONCE {
                want(conn, &[(path, true)])?;
                return Ok(whole);
            }
            rows += 1;
            let st = open.stat(&n)?;
            // As a scan goes: files and folders of this file system, never through a link.
            if st.dev != dev || crate::scan::walk::LEFT_OUT.contains(&n.as_slice()) {
                continue;
            }
            match st.kind {
                Kind::File => {
                    let was = gone_row(conn, root_id, done, &at, &n)?;
                    let (full, quick) = match (was, kept) {
                        (Some(w), _) if w.facts == st.five_facts() => (w.full, w.quick),
                        (Some(w), Some(k))
                            if w.facts == k.in_bin.five_facts()
                                && k.now.five_facts() == st.five_facts() =>
                        {
                            (w.full, w.quick)
                        }
                        _ => (None, None),
                    };
                    let (full, quick) = (full.as_deref(), quick.as_deref());
                    whole &= add_file(conn, config, &at, &n, &st, full, quick)?;
                }
                Kind::Folder => {
                    if added_folder(conn, config, &at, &n, &st)? {
                        let below = open.open(&n)?;
                        let names = below.names()?;
                        todo.push((crate::paths::join(&at, &n), below, names));
                    } else {
                        whole = false;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(whole)
}

/// Whether a file at or below this folder reads "gone".
fn holds_gone(conn: &Connection, dir: i64) -> Result<bool> {
    Ok(conn.query_row(
        "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
         SELECT EXISTS(SELECT 1 FROM b CROSS JOIN files f ON f.dir_id=b.id WHERE f.status='gone')",
        [dir],
        |r| r.get(0),
    )?)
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
                owed::part_findings(conn)?;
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
                owed::part_findings(conn)?;
                crate::marks::raise_version(conn)?;
                Ok(true)
            }
        }
    })
}

/// Whether the folder that is at `to` now (it was at `from`) is known not to be the one copy
/// `copy` made at its top: its record there has another device or inode.
fn another_there(
    conn: &Connection,
    config: &Config,
    copy: i64,
    from: &[u8],
    to: &[u8],
) -> Result<bool> {
    let made: Option<(i64, i64)> = conn
        .query_row(
            "SELECT dev,ino FROM drive_copy_folders WHERE copy=?1 AND path=?2
                AND dev IS NOT NULL AND ino IS NOT NULL",
            params![copy, from],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some(made) = made else { return Ok(false) };
    let now = Folder::open_path(&config.root.path)
        .and_then(|root| root.open_names(&crate::drives::split_all(to)))
        .and_then(|f| f.stat_self());
    Ok(now.is_ok_and(|st| (st.dev, st.ino) != made))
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
    let other = other_places(config, from, &waiting);
    for (batch, n, p) in waiting {
        if p.as_slice() != from
            && let Some(now) =
                (other.get(&(batch.clone(), n)).cloned()).or_else(|| rename_path(&p, from, to))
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
    // Undo or "Take the second names out again" finds them under the new name. The target of a
    // finished copy follows too, below; a waiting copy finds its folder again by its id at its
    // start (3a must-fix b).
    let copies: Vec<(i64, Vec<u8>)> = conn
        .prepare_cached(&format!(
            "SELECT id,target FROM drive_copies WHERE state IN ('done','stopped','failed') AND {}",
            at_or_below("target")
        ))?
        .query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    // Another folder can have taken the place's name since (a merge that gave the folder it kept
    // the name of this copy's): the copy was never in that one, so neither its place nor the
    // folders it wrote down there follow.
    let mut strangers: Vec<(i64, Vec<u8>)> = Vec::new();
    for c in &copies {
        if let Some(n) = rename_path(&c.1, from, to)
            && another_there(conn, config, c.0, &c.1, &n)?
        {
            strangers.push(c.clone());
        }
    }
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
            if key == "copy"
                && strangers
                    .iter()
                    .any(|s| s.0 == copy && crate::paths::at_or_below(&p, &s.1))
            {
                continue;
            }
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
    // Where each finished copy is (backlog 19 item 4). A place its maker may not see is not
    // named to them (`drive_copy::shown_copy`).
    for (copy, p) in copies {
        if strangers.iter().any(|s| s.0 == copy) {
            continue;
        }
        if let Some(n) = rename_path(&p, from, to) {
            crate::drive_copy::target_is_now(conn, copy, &p, &n)?;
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
                // A mark left at the new place is of something that is not there any more (the
                // rename replaces nothing), and one path has one mark (ruling CQ 5).
                if table != "protect_marks" {
                    conn.execute(
                        &format!("DELETE FROM {table} WHERE path=?2 AND rowid<>?1"),
                        params![rowid, n],
                    )?;
                }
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
    let follow_key = |h: &str| hidden_goes(h, from, &text_to);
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

/// The places of those things of the Safe Bin (`waiting`: batch, number, place) that do not go
/// with the folder at `from`, as another folder had taken that name before: as their manifests
/// say (`Batch::follow_renames`). The manifests are asked only when a rename ever put something
/// at or above `from`; one that cannot be read leaves its things to the plain rule, and the next
/// write of the batch sets them right.
fn other_places(
    config: &Config,
    from: &[u8],
    waiting: &[(String, i64, Vec<u8>)],
) -> std::collections::HashMap<(String, i64), Vec<u8>> {
    use crate::safe::{back::BatchDir, disk, manifest};
    let mut out = std::collections::HashMap::new();
    if waiting.iter().all(|w| w.2 == from) {
        return out;
    }
    let Ok(bin) = disk::Folder::open_path(&config.root.path).and_then(|r| r.open(crate::safe::BIN))
    else {
        return out;
    };
    let renames = disk::read_small(&bin, manifest::RENAMES).unwrap_or_default();
    let taken = (manifest::read_renames(&renames).iter())
        .any(|r| hex::decode(&r.to).is_ok_and(|t| crate::paths::at_or_below(from, &t)));
    if !taken {
        return out;
    }
    let batches: std::collections::BTreeSet<&String> = waiting.iter().map(|w| &w.0).collect();
    for id in batches {
        let Ok(Some(bd)) = BatchDir::open(&bin, id) else {
            continue;
        };
        for (n, s) in bd
            .batch
            .items
            .iter()
            .filter(|(_, s)| s.path_before.is_some())
        {
            out.insert((id.clone(), i64::from(*n)), s.item.path_bytes());
        }
    }
    out
}

/// Where the hidden folder `h` is after `from` became `to`, when it is that folder or below it.
/// It is matched in any capitals, as the rules match it (`db::under_prefix`).
fn hidden_goes(h: &str, from: &[u8], to: &str) -> Option<String> {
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
    let mut out = to.trim_matches('/').to_string();
    for rest in &parts[from_parts.len()..] {
        out.push('/');
        out.push_str(rest);
    }
    Some(out)
}

/// The places `hide_first` added: (entry of the settings file, place).
#[derive(Default)]
pub struct HiddenFirst {
    added: Vec<(String, String)>,
    /// The settings file's list, for `hide_undone`.
    config: Vec<String>,
    /// What was written of it for `settle_doubts`.
    doubt: Option<Doubt>,
}

/// A thing with hidden folders in it was about to go from one place to another. Kept (the
/// setting `hidden_doubt`) till it is seen where it is: when the rename was not done, the
/// places written for it must not stay hidden for good (ruling CV 4).
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Doubt {
    from: String,
    to: String,
    dev: i64,
    ino: i64,
    /// (entry of the settings file, the hidden place it has at `from`, the one at `to`).
    places: Vec<(String, String, String)>,
    /// The rename answered an error and the disk did not say where the thing is. Without it
    /// the rename may still be going on.
    #[serde(default)]
    over: bool,
}

const DOUBT: &str = "hidden_doubt";

fn doubts(conn: &Connection) -> Result<Vec<Doubt>> {
    // One that cannot be read lets nothing go: its places stay hidden.
    Ok(db::setting(conn, DOUBT)?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

fn write_doubts(conn: &Connection, all: &[Doubt]) -> Result<()> {
    db::set_setting(conn, DOUBT, &serde_json::to_string(all)?)
}

/// Looks where each thing of `doubts` is. It is still at its old place, the very same thing, and
/// nothing at all is at the new one: the places written for the new one are let go. In every
/// other case they stay hidden, which is the safe side; and a thing seen at the new place is
/// there, so there is no doubt any more. At a start (`all`) no rename is going on; at a whole
/// scan only the ones whose rename is `over` are looked at.
pub fn settle_doubts(conn: &Connection, config: &Config, all: bool) -> Result<()> {
    if doubts(conn)?.is_empty() {
        return Ok(());
    }
    let Ok(root) = crate::safe::disk::Folder::open_path(&config.root.path) else {
        return Ok(());
    };
    let look = |path: &str| -> Result<Option<(i64, i64)>, rustix::io::Errno> {
        match crate::safe::verify::find(&root, path.as_bytes()).map(|f| f.stat) {
            Ok(st) => Ok(Some((st.dev, st.ino))),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(e) => Err(e),
        }
    };
    let same = |a: &str, b: &str| db::prefix_keys(a) == db::prefix_keys(b);
    in_one(conn, || {
        let mut taken = db::hidden_taken(conn)?;
        let (mut left, mut gone) = (Vec::new(), false);
        for d in doubts(conn)? {
            let has =
                |entry: &str, place: &str| db::taken_for(&taken, entry).any(|p| same(p, place));
            // Its places were let go, or went on with a later rename.
            if !d.places.iter().any(|(entry, _, to)| has(entry, to)) {
                continue;
            }
            if !all && !d.over {
                left.push(d);
                continue;
            }
            let is = Some((d.dev, d.ino));
            match (look(&d.from), look(&d.to)) {
                (_, Ok(there)) if there == is => {}
                (Ok(here), Ok(None))
                    if here == is
                        // Where it is must be hidden without the new place.
                        && d.places
                            .iter()
                            .all(|(entry, at, _)| same(at, entry) || has(entry, at)) =>
                {
                    for (entry, _, to) in &d.places {
                        for (k, places) in taken.iter_mut() {
                            if same(k, entry) {
                                places.retain(|p| !same(p, to));
                            }
                        }
                    }
                    gone = true;
                }
                _ => left.push(d),
            }
        }
        write_doubts(conn, &left)?;
        if gone {
            taken.retain(|_, v| !v.is_empty());
            db::set_setting(conn, "hidden_follow", &serde_json::to_string(&taken)?)?;
            hidden_again(conn, &config.root.hidden_prefixes)?;
        }
        Ok(())
    })
}

/// The pages go by the list kept with the root: it is written again in the transaction that
/// changed where hidden folders are, so no listing shows one first (security review, MUST 1).
fn hidden_again(conn: &Connection, config: &[String]) -> Result<()> {
    let roots: Vec<i64> = conn
        .prepare("SELECT id FROM roots")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let hidden = db::hidden_now(conn, config)?;
    for root in roots {
        crate::scan::groups::hidden_moved(conn, root, &hidden)?;
    }
    Ok(())
}

/// Said when the new place of a hidden folder cannot be written down.
pub const HIDE_FAILED: &str = "TidyDrive could not write down that the folder stays hidden under its new name, so it was not renamed or moved.";

/// Before the disk step of a rename or a move: each hidden folder it takes along is hidden at
/// its new place too. So a folder stays hidden also when the index edit that follows fails, or
/// the program stops in between (security review of the safety update, round 4). This is on the
/// disk when it returns, so a power cut after the rename does not lose it (ruling CT). When it
/// cannot be written, the caller does no disk step.
pub fn hide_first(
    conn: &Connection,
    config: &Config,
    from: &[u8],
    to: &[u8],
) -> Result<HiddenFirst> {
    let to = String::from_utf8_lossy(to).into_owned();
    // A name that is not text cannot be looked up again: no doubt is written for it.
    let from_text = String::from_utf8_lossy(from).into_owned();
    let same = |a: &str, b: &str| db::prefix_keys(a) == db::prefix_keys(b);
    crate::scan::owed::on_disk(conn, || {
        if crate::safe::failpoint::fails("hide_first") {
            anyhow::bail!("a test made it fail");
        }
        let mut taken = db::hidden_taken(conn)?;
        let mut added = Vec::new();
        // Every place this step takes a hidden folder to, the ones hidden already too.
        let mut goes = Vec::new();
        for entry in &config.root.hidden_prefixes {
            let places: Vec<String> = db::taken_for(&taken, entry).cloned().collect();
            for at in std::iter::once(entry).chain(&places) {
                let Some(now) = hidden_goes(at, from, &to) else {
                    continue;
                };
                goes.push((entry.clone(), at.clone(), now.clone()));
                if !same(&now, entry)
                    && !places.iter().any(|p| same(p, &now))
                    && !added.iter().any(|(e, p): &(String, String)| e == entry && same(p, &now))
                {
                    added.push((entry.clone(), now));
                }
            }
        }
        let mut more = !added.is_empty();
        for at in db::hidden_left(conn)? {
            if let Some(now) = hidden_goes(&at, from, &to) {
                db::leave_hidden(conn, &now)?;
                more = true;
            }
        }
        if !added.is_empty() {
            for (entry, place) in &added {
                taken.entry(entry.clone()).or_default().push(place.clone());
            }
            db::set_setting(conn, "hidden_follow", &serde_json::to_string(&taken)?)?;
        }
        if more {
            hidden_again(conn, &config.root.hidden_prefixes)?;
        }
        let before = doubts(conn)?;
        // A second try of the same rename whose first one is still in doubt: its places count as
        // written now.
        let (again, mut now): (Vec<Doubt>, Vec<Doubt>) = before
            .iter()
            .cloned()
            .partition(|d| d.from == from_text && d.to == to);
        for (entry, _, place) in again.iter().flat_map(|d| &d.places) {
            if !added.iter().any(|(e, p)| e == entry && same(p, place)) {
                added.push((entry.clone(), place.clone()));
            }
        }
        // A place that another hidden folder goes to now is not let go for the first one's sake.
        now.retain(|d| {
            let to = |g: &str| d.places.iter().any(|(_, _, p)| same(p, g));
            !goes.iter().any(|(_, _, g)| to(g))
        });
        let doubt = (!added.is_empty())
            .then(|| crate::safe::disk::Folder::open_path(&config.root.path).ok())
            .flatten()
            .and_then(|root| crate::safe::verify::find(&root, from).ok())
            .map(|f| Doubt {
                from: from_text.clone(),
                to: to.clone(),
                dev: f.stat.dev,
                ino: f.stat.ino,
                places: goes
                    .iter()
                    .filter(|(e, _, p)| added.iter().any(|(ae, ap)| ae == e && same(ap, p)))
                    .cloned()
                    .collect(),
                over: false,
            });
        now.extend(doubt.clone());
        if now != before {
            write_doubts(conn, &now)?;
        }
        Ok(HiddenFirst {
            added,
            config: config.root.hidden_prefixes.clone(),
            doubt,
        })
    })
    .map_err(|e| {
        tracing::error!(problem = %format!("{e:#}"), "the new place of a hidden folder could not be written down");
        super::Refusal::new(HIDE_FAILED).into()
    })
}

/// The disk step answered an error: the places written for it are taken out again, but only
/// when the thing is `still_there`, seen at its old name (`Folder::holds`). When the disk does
/// not say where it is, it may be at the new place, which stays hidden. When taking them out
/// fails, a place too many stays hidden, which is the safe side.
pub fn hide_undone(conn: &Connection, first: HiddenFirst, still_there: bool) {
    if first.added.is_empty() {
        return;
    }
    if !still_there {
        tracing::warn!(
            "a hidden folder is not seen at its old name after a rename that failed; its new place stays hidden till it is"
        );
        let over = in_one(conn, || {
            let mut all = doubts(conn)?;
            for d in &mut all {
                d.over |= Some(&*d) == first.doubt.as_ref();
            }
            write_doubts(conn, &all)
        });
        if let Err(e) = over {
            tracing::warn!(problem = %format!("{e:#}"), "it is looked at again at the next start only");
        }
        return;
    }
    let out = in_one(conn, || {
        let mut taken = db::hidden_taken(conn)?;
        for (entry, place) in &first.added {
            if let Some(places) = taken.get_mut(entry) {
                places.retain(|p| p != place);
            }
        }
        taken.retain(|_, v| !v.is_empty());
        db::set_setting(conn, "hidden_follow", &serde_json::to_string(&taken)?)?;
        let mut all = doubts(conn)?;
        all.retain(|d| Some(d) != first.doubt.as_ref());
        write_doubts(conn, &all)?;
        hidden_again(conn, &first.config)
    });
    if let Err(e) = out {
        tracing::warn!(problem = %format!("{e:#}"), "a place where no hidden folder went stays hidden");
    }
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
