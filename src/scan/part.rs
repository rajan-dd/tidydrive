//! Works out again only the findings that what changed can touch (backlog 18, deploy 2). What
//! changed is in `changed_rows` and `changed_keys`, which SQLite itself writes with each edit.
//!
//! It leaves what working out everything leaves, but for the numbers of new findings and the Main
//! folder suggestions, which wait for the nightly scan: `tests/part.rs` compares the two after
//! random actions. It works on the tables of the names `dirs`, `groups` and so on: the real ones
//! in a transaction (`now`), or the pass's temporary ones that stand in for them.

use super::groups::{self, Scope};
use super::{folders, owed};
use crate::config::Config;
use crate::db;
use crate::fsread::SMALL;
use crate::shield::Shield;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// More findings and files touched than this are not worked out while a person waits.
pub const AT_ONCE: i64 = 5000;

/// The files a scan would read: without a hash, and sharing their size, and then their quick
/// hash, with another one. `among`: more words for the sizes that count.
pub(super) fn to_read(full: bool, among: &str) -> String {
    // Nearly every file is live: with `among`, SQLite is to go by the size and not by the status.
    let live = match among {
        "" => "status IN ('ok','added')",
        _ => "+status IN ('ok','added')",
    };
    let shared = format!(
        "SELECT size FROM (SELECT DISTINCT size,dev,ino FROM files
          WHERE generation=?1 AND {live} AND size>0 {among}) GROUP BY size HAVING count(*)>1"
    );
    if !full {
        return format!(
            "SELECT min(id) FROM files WHERE generation=?1 AND {live} AND size>{SMALL} {among}
                AND partial_hash IS NULL AND full_hash IS NULL AND size IN ({shared})
              GROUP BY dev,ino ORDER BY ino"
        );
    }
    format!(
        "SELECT min(id) FROM files WHERE generation=?1 AND {live} {among}
            AND full_hash IS NULL AND size IN ({shared})
            AND (size<={SMALL}
              OR (size,partial_hash) IN (SELECT size,partial_hash FROM
                   (SELECT DISTINCT size,partial_hash,dev,ino FROM files
                     WHERE generation=?1 AND {live} AND partial_hash IS NOT NULL {among})
                   GROUP BY size,partial_hash HAVING count(*)>1)
              OR size IN (SELECT size FROM files WHERE generation=?1 AND {live}
                   AND size>{SMALL} AND full_hash IS NOT NULL AND partial_hash IS NULL {among}))
          GROUP BY dev,ino ORDER BY ino"
    )
}

/// Only the sizes in the temporary table `part_sizes`.
pub(super) const SIZES: &str = "AND size IN (SELECT size FROM temp.part_sizes)";

/// Fills `part_sizes` with the sizes of the files directly in the changed folders: no other file
/// can need to be read now that did not before.
pub(super) fn sizes(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS part_sizes(size INTEGER PRIMARY KEY);
         DELETE FROM temp.part_sizes;
         INSERT OR IGNORE INTO temp.part_sizes SELECT f.size FROM main.changed_rows c
           CROSS JOIN main.files f ON f.dir_id=c.dir WHERE f.status IN ('ok','added') AND f.size>0;",
    )?;
    Ok(())
}

/// How much there is to look at: the files directly in the changed folders, and all below the
/// folders that moved. Stops counting after `most`.
fn touched(conn: &Connection, most: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT count(*) FROM (
           SELECT 1 FROM (WITH RECURSIVE m(id) AS (SELECT dir FROM main.changed_rows WHERE moved=1
                 UNION SELECT d.id FROM m CROSS JOIN main.dirs d ON d.parent_id=m.id)
               SELECT id FROM m UNION SELECT dir FROM main.changed_rows) c
             LEFT JOIN main.files f ON f.dir_id=c.id
           UNION ALL SELECT 1 FROM main.changed_keys LIMIT ?1)",
        [most + 1],
        |r| r.get(0),
    )?)
}

/// Whether so much changed that working out everything takes less time: one touched file costs
/// here what several cost there (measured with 300,000 files; the two leave the same findings).
pub(super) fn large(conn: &Connection, done: i64) -> Result<bool> {
    let files: i64 = conn.query_row(
        "SELECT count(*) FROM files WHERE generation=?1 AND status<>'gone'",
        [done],
        |r| r.get(0),
    )?;
    let most = (files / 4).max(AT_ONCE);
    Ok(touched(conn, most)? > most)
}

/// What came of working out the findings in the transaction of the edit.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Now {
    /// They are right; no file of the change is "not checked yet" any more.
    Right,
    /// They are right for what is known; some files must be read first, and stay "not checked".
    Reading,
    /// Left to the pass: too much, or everything is owed, or no finished scan.
    Later,
}

/// Brings the findings up to date with the rows inside the transaction that changed them. The
/// edit stands whatever comes of it: a failure here is undone alone, and the findings stay owed.
pub fn now(conn: &Connection, config: &Config) -> Result<Now> {
    owed::part_findings(conn)?;
    // Inside the transaction of the edit, which has the write lock.
    conn.execute_batch("SAVEPOINT part_findings")?;
    let done = if crate::safe::failpoint::fails("part_findings") {
        Err(anyhow::anyhow!("a test made it fail"))
    } else {
        at_once(conn, config)
    };
    match done {
        Ok(how) => {
            conn.execute_batch("RELEASE part_findings")?;
            if how != Now::Later {
                return Ok(how);
            }
        }
        Err(e) => {
            if !e.is::<groups::TooMuch>() {
                tracing::warn!(problem = %format!("{e:#}"), "the findings of an action are left to the pass");
            }
            conn.execute_batch("ROLLBACK TO part_findings; RELEASE part_findings")?;
        }
    }
    if crate::safe::failpoint::fails("lost_off") {
        anyhow::bail!("a test made it fail");
    }
    owed::lost_off(conn)?;
    crate::marks::raise_version(conn)?;
    Ok(Now::Later)
}

fn at_once(conn: &Connection, config: &Config) -> Result<Now> {
    let last: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT root_id,generation,state FROM runs ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((root_id, done, state)) = last else {
        return Ok(Now::Later);
    };
    if state != "done"
        || owed::all_owed(conn)?
        || !groups::is_settled(conn, &config.root)?
        || touched(conn, AT_ONCE)? > AT_ONCE
    {
        return Ok(Now::Later);
    }
    let how = put_now(conn, config, root_id, done)?;
    if how == Now::Right {
        owed::part_done(conn, done)?;
    }
    crate::marks::raise_version(conn)?;
    Ok(how)
}

/// The findings in the real tables. New files that nothing has to be read for count from now on.
fn put_now(conn: &Connection, config: &Config, root_id: i64, done: i64) -> Result<Now> {
    sizes(conn)?;
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS part_unread(size INTEGER PRIMARY KEY);
         DELETE FROM temp.part_unread;",
    )?;
    for full in [false, true] {
        conn.prepare_cached(&format!(
            "INSERT OR IGNORE INTO temp.part_unread SELECT size FROM files WHERE id IN ({})",
            to_read(full, SIZES)
        ))?
        .execute([done])?;
    }
    // A file of a size that is still to be read can be a copy nobody knows of yet.
    conn.execute(
        "UPDATE files SET status='ok' WHERE status='added' AND generation=?1
            AND dir_id IN (SELECT dir FROM changed_rows)
            AND size NOT IN (SELECT size FROM temp.part_unread)",
        [done],
    )?;
    let (hidden, problem) = db::hidden_or_kept(conn, &config.root.hidden_prefixes)?;
    if let Some(words) = problem {
        tracing::error!(problem = words, "hidden folders at the findings");
    }
    let most = crate::safe::failpoint::block(AT_ONCE as usize) as i64;
    refresh(conn, config, (root_id, done), &hidden, Some(most), &|| {
        Ok(())
    })?;
    groups::keep_hidden(conn, root_id, &hidden)?;
    owed::rows_known(conn)?;
    // The pass reads these, and goes by the noted folders to find them.
    let unread = conn.execute(
        "INSERT INTO changed_rows(dir) SELECT DISTINCT dir_id FROM files WHERE status='added' AND generation=?1",
        [done],
    )?;
    Ok(if unread > 0 { Now::Reading } else { Now::Right })
}

/// Works out the touched findings. Afterwards the temporary table `touched` holds every finding
/// that can be another one now. `most`: `groups::TooMuch` when more files than that are settled
/// anew (a person waits).
pub(super) fn refresh(
    c: &Connection,
    config: &Config,
    (root_id, done): (i64, i64),
    hidden: &[String],
    most: Option<i64>,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let root = &config.root;
    // part_dirs: the changed folders. part_up: they and every folder above. part_keys: the
    // contents (of files and of folders) whose findings are looked at again.
    c.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS part_dirs(id INTEGER PRIMARY KEY, moved INTEGER NOT NULL);
         CREATE TEMP TABLE IF NOT EXISTS part_up(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS part_keys(key BLOB PRIMARY KEY) WITHOUT ROWID;
         DELETE FROM temp.part_dirs; DELETE FROM temp.part_up; DELETE FROM temp.part_keys;
         INSERT INTO temp.part_dirs SELECT dir,moved FROM main.changed_rows;
         INSERT INTO temp.part_up WITH RECURSIVE u(id) AS (SELECT id FROM temp.part_dirs
             UNION SELECT d.parent_id FROM u CROSS JOIN dirs d ON d.id=u.id WHERE d.parent_id<>0)
           SELECT id FROM u;
         INSERT OR IGNORE INTO temp.part_keys SELECT key FROM main.changed_keys;
         INSERT OR IGNORE INTO temp.part_keys SELECT f.full_hash FROM temp.part_dirs p
           CROSS JOIN main.files f ON f.dir_id=p.id WHERE f.full_hash IS NOT NULL;
         INSERT OR IGNORE INTO temp.part_keys SELECT g.key_hash FROM temp.part_dirs p
           CROSS JOIN main.files f ON f.dir_id=p.id CROSS JOIN group_members m ON m.item_id=f.id
           CROSS JOIN groups g ON g.id=m.group_id WHERE g.kind='file';
         INSERT OR IGNORE INTO temp.part_keys SELECT g.key_hash FROM temp.part_up p
           CROSS JOIN group_members m ON m.item_id=p.id
           CROSS JOIN groups g ON g.id=m.group_id WHERE g.kind='folder';",
    )?;
    prints(c, done, check)?;
    held_names(c, &Shield::load(c, root)?, done)?;
    let keys: Vec<Vec<u8>> = c
        .prepare("SELECT key FROM temp.part_keys ORDER BY key")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for (i, key) in keys.iter().enumerate() {
        if i % 256 == 0 {
            check()?;
        }
        file_finding(c, done, key)?;
        folder_finding(c, done, key)?;
    }
    check()?;
    groups::settle(c, root, root_id, done, Scope::Part(most))?;
    check()?;
    groups::hidden_in_part(c, root_id, hidden)
}

/// The fingerprints and totals of the changed folders and all above them, deepest first.
fn prints(c: &Connection, done: i64, check: &dyn Fn() -> Result<()>) -> Result<()> {
    type Kept = (Option<Vec<u8>>, i64, i64);
    let some: Vec<(i64, bool, Kept)> = c
        .prepare(
            "SELECT d.id,d.listed_whole,d.fingerprint,d.total_size,d.file_count
               FROM temp.part_up p CROSS JOIN dirs d ON d.id=p.id
              WHERE d.generation=?1 ORDER BY d.depth DESC, d.id",
        )?
        .query_map([done], |r| {
            Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?, r.get(4)?)))
        })?
        .collect::<Result<_, _>>()?;
    for (i, (dir, whole, had)) in some.into_iter().enumerate() {
        if i % 64 == 0 {
            check()?;
        }
        let o = folders::one(c, done, dir, whole)?;
        for print in had.0.iter().chain(&o.fingerprint) {
            c.prepare_cached("INSERT OR IGNORE INTO temp.part_keys VALUES(?1)")?
                .execute([print])?;
        }
        let now = (o.fingerprint, o.total_size, o.file_count);
        if now != had {
            c.prepare_cached(
                "UPDATE dirs SET fingerprint=?2,total_size=?3,file_count=?4 WHERE id=?1",
            )?
            .execute(params![dir, now.0, now.1, now.2])?;
        }
    }
    Ok(())
}

/// Which of the changed folders directly hold something left alone by its name.
fn held_names(c: &Connection, shield: &Shield, done: i64) -> Result<()> {
    let some: Vec<(i64, bool)> = c
        .prepare(
            "SELECT p.id,d.id IS NOT NULL FROM temp.part_dirs p LEFT JOIN dirs d ON d.id=p.id AND d.generation=?1",
        )?
        .query_map([done], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (dir, there) in some {
        let label = if there {
            shield.named_in(c, dir, done)?
        } else {
            None
        };
        match label {
            Some(label) => c
                .prepare_cached(
                    "INSERT INTO held_names(dir_id,label) VALUES(?1,?2) ON CONFLICT(dir_id) DO UPDATE SET label=?2",
                )?
                .execute(params![dir, label])?,
            None => c
                .prepare_cached("DELETE FROM held_names WHERE dir_id=?1")?
                .execute([dir])?,
        };
    }
    Ok(())
}

fn file_finding(c: &Connection, done: i64, hash: &[u8]) -> Result<()> {
    let rows: Vec<(i64, i64, (i64, i64))> = c
        .prepare_cached(
            "SELECT id,size,dev,ino FROM files
              WHERE full_hash=?1 AND generation=?2 AND +status='ok' AND size>0 ORDER BY id",
        )?
        .query_map(params![hash, done], |r| {
            Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?)))
        })?
        .collect::<Result<_, _>>()?;
    // The names of one file are one copy.
    let two = rows.iter().any(|r| r.2 != rows[0].2);
    let members: Vec<i64> = rows.iter().filter(|_| two).map(|r| r.0).collect();
    let size = rows.first().map_or(0, |r| r.1);
    fit(c, "file", hash, &members, size, 1)
}

fn folder_finding(c: &Connection, done: i64, print: &[u8]) -> Result<()> {
    let rows: Vec<(i64, i64, i64)> = c
        .prepare_cached(
            "SELECT id,total_size,file_count FROM dirs WHERE fingerprint=?1 AND generation=?2 ORDER BY id",
        )?
        .query_map(params![print, done], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let two = rows.iter().filter(|r| r.1 > 0).count() > 1;
    let members: Vec<i64> = rows.iter().filter(|_| two).map(|r| r.0).collect();
    let (size, files) = rows.last().map_or((0, 0), |r| (r.1, r.2));
    fit(c, "folder", print, &members, size, files)
}

/// The finding of this content becomes one of these copies: a new one, one less, or the same one
/// with its number. What its copies are is settled later.
fn fit(
    c: &Connection,
    kind: &str,
    key: &[u8],
    members: &[i64],
    size: i64,
    files: i64,
) -> Result<()> {
    let group: Option<i64> = c
        .prepare_cached("SELECT id FROM groups WHERE key_hash=?1 AND kind=?2")?
        .query_row(params![key, kind], |r| r.get(0))
        .optional()?;
    let Some(group) = group else {
        return groups::add_group(c, kind, key, members, size, files);
    };
    if members.is_empty() {
        c.prepare_cached("DELETE FROM group_members WHERE group_id=?1")?
            .execute([group])?;
        c.prepare_cached("DELETE FROM groups WHERE id=?1")?
            .execute([group])?;
        return Ok(());
    }
    let had: Vec<i64> = c
        .prepare_cached("SELECT item_id FROM group_members WHERE group_id=?1 ORDER BY item_id")?
        .query_map([group], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in had.iter().filter(|id| members.binary_search(id).is_err()) {
        c.prepare_cached("DELETE FROM group_members WHERE group_id=?1 AND item_id=?2")?
            .execute([group, *id])?;
    }
    for id in members.iter().filter(|id| had.binary_search(id).is_err()) {
        c.prepare_cached("INSERT INTO group_members(group_id,item_id,role) VALUES(?1,?2,'check')")?
            .execute([group, *id])?;
    }
    c.prepare_cached(
        "UPDATE groups SET members=?2,unit_size=?3,file_count=?4
          WHERE id=?1 AND (members<>?2 OR unit_size<>?3 OR file_count<>?4)",
    )?
    .execute(params![group, members.len() as i64, size, files])?;
    Ok(())
}
