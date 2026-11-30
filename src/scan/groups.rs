//! Turns equal hashes and equal fingerprints into findings. Each step rebuilds its findings in
//! one transaction, so a cut in the middle leaves the earlier findings as they were.

use super::{Scan, set_phase};
use crate::db::{self, Paths};
use crate::keeper::{self, Candidate};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

struct FileRow {
    id: i64,
    dir_id: i64,
    name: Vec<u8>,
    size: i64,
    mtime_ns: i64,
    inode: (i64, i64),
    nlink: i64,
}

pub fn file_groups(scan: &mut Scan) -> Result<()> {
    let (run_id, generation, root_id) = (scan.run_id, scan.generation, scan.root_id);
    let hidden = stored_hidden(&scan.conn, root_id)?;
    scan.commit(|tx| {
        clear(tx, "file")?;
        let mut paths = Paths::default();
        let mut stmt = tx.prepare(
            "SELECT full_hash,id,dir_id,name,size,mtime_ns,dev,ino,nlink FROM files
              WHERE generation=?1 AND status='ok' AND size>0 AND full_hash IN
                (SELECT full_hash FROM (SELECT DISTINCT full_hash,dev,ino FROM files
                   WHERE generation=?1 AND status='ok' AND size>0 AND full_hash IS NOT NULL)
                 GROUP BY full_hash HAVING count(*)>1)
              ORDER BY full_hash,id",
        )?;
        let mut rows = stmt.query([generation])?;
        let mut hash: Vec<u8> = Vec::new();
        let mut members: Vec<FileRow> = Vec::new();
        while let Some(r) = rows.next()? {
            let this: Vec<u8> = r.get(0)?;
            if this != hash {
                add_file_group(tx, &mut paths, &hash, &members)?;
                members.clear();
                hash = this;
            }
            members.push(FileRow {
                id: r.get(1)?,
                dir_id: r.get(2)?,
                name: r.get(3)?,
                size: r.get(4)?,
                mtime_ns: r.get(5)?,
                inode: (r.get(6)?, r.get(7)?),
                nlink: r.get(8)?,
            });
        }
        add_file_group(tx, &mut paths, &hash, &members)?;
        apply_hidden(tx, root_id, &hidden)?;
        set_phase(tx, run_id, "folders")
    })
}

fn clear(tx: &Connection, kind: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM group_members WHERE group_id IN (SELECT id FROM groups WHERE kind=?1)",
        [kind],
    )?;
    tx.execute("DELETE FROM groups WHERE kind=?1", [kind])?;
    Ok(())
}

fn add_file_group(
    tx: &Connection,
    paths: &mut Paths,
    hash: &[u8],
    members: &[FileRow],
) -> Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    let mut candidates = Vec::with_capacity(members.len());
    for m in members {
        candidates.push(Candidate {
            path: paths.bytes(tx, m.dir_id, Some(&m.name))?,
            mtime_ns: m.mtime_ns,
            is_folder: false,
        });
    }
    let (keep, reason) = keeper::choose(&candidates);
    // Space comes back only for a physical file whose every name is in this list.
    let mut names_of: HashMap<(i64, i64), (i64, i64)> = HashMap::new();
    for m in members {
        names_of.entry(m.inode).or_insert((0, m.nlink)).0 += 1;
    }
    let keep_inode = members[keep].inode;
    let freed = names_of
        .iter()
        .filter(|(inode, (names, nlink))| **inode != keep_inode && nlink <= names)
        .count() as i64;
    let size = members[0].size;
    tx.prepare_cached(
        "INSERT INTO groups(kind,key_hash,members,unit_size,file_count,reclaimable,keeper_reason)
         VALUES('file',?1,?2,?3,1,?4,?5)",
    )?
    .execute(params![
        hash,
        members.len() as i64,
        size,
        freed * size,
        reason
    ])?;
    let group = tx.last_insert_rowid();
    let mut add = tx.prepare_cached(
        "INSERT INTO group_members(group_id,item_id,keeper,role) VALUES(?1,?2,?3,?4)",
    )?;
    for (i, m) in members.iter().enumerate() {
        let role = if i == keep {
            "keep"
        } else if m.inode == keep_inode {
            "link"
        } else {
            "extra"
        };
        add.execute(params![group, m.id, i == keep, role])?;
    }
    Ok(())
}

pub fn folder_groups(scan: &mut Scan, hidden: &[String]) -> Result<()> {
    let (run_id, generation, root_id) = (scan.run_id, scan.generation, scan.root_id);
    scan.commit(|tx| {
        clear(tx, "folder")?;
        let mut paths = Paths::default();
        let mut stmt = tx.prepare(
            "SELECT fingerprint,id,mtime_ns,total_size,file_count FROM dirs
              WHERE generation=?1 AND fingerprint IN (SELECT fingerprint FROM dirs
                WHERE generation=?1 AND fingerprint IS NOT NULL AND total_size>0
                GROUP BY fingerprint HAVING count(*)>1)
              ORDER BY fingerprint,id",
        )?;
        let mut rows = stmt.query([generation])?;
        let mut print: Vec<u8> = Vec::new();
        let mut members: Vec<(i64, i64, i64, i64)> = Vec::new();
        while let Some(r) = rows.next()? {
            let this: Vec<u8> = r.get(0)?;
            if this != print {
                add_folder_group(tx, &mut paths, &print, &members)?;
                members.clear();
                print = this;
            }
            members.push((r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?));
        }
        add_folder_group(tx, &mut paths, &print, &members)?;
        drop(rows);
        drop(stmt);
        mark_nested(tx)?;
        super::plan::write_roles(tx, generation)?;
        add_folder_space(tx, generation)?;
        tx.execute(
            "UPDATE roots SET hidden_prefixes=?2 WHERE id=?1",
            params![root_id, serde_json::to_string(hidden)?],
        )?;
        apply_hidden(tx, root_id, hidden)?;
        tx.execute(
            "UPDATE runs SET phase='done', cursor=0, state='done', finished=?2 WHERE id=?1",
            params![run_id, db::now()],
        )?;
        Ok(())
    })
    .or_else(|e| {
        // The last commit is the end of the scan; a stop arriving with it changes nothing.
        if e.is::<crate::gate::Stopped>() {
            Ok(())
        } else {
            Err(e)
        }
    })
}

fn add_folder_group(
    tx: &Connection,
    paths: &mut Paths,
    print: &[u8],
    members: &[(i64, i64, i64, i64)],
) -> Result<()> {
    let Some((_, _, total_size, file_count)) = members.first() else {
        return Ok(());
    };
    let mut candidates = Vec::with_capacity(members.len());
    for (id, mtime_ns, _, _) in members {
        candidates.push(Candidate {
            path: paths.bytes(tx, *id, None)?,
            mtime_ns: *mtime_ns,
            is_folder: true,
        });
    }
    let (keep, reason) = keeper::choose(&candidates);
    tx.prepare_cached(
        "INSERT INTO groups(kind,key_hash,members,unit_size,file_count,reclaimable,keeper_reason)
         VALUES('folder',?1,?2,?3,?4,0,?5)",
    )?
    .execute(params![
        print,
        members.len() as i64,
        total_size,
        file_count,
        reason
    ])?;
    let group = tx.last_insert_rowid();
    let mut add = tx.prepare_cached(
        "INSERT INTO group_members(group_id,item_id,keeper,role) VALUES(?1,?2,?3,?4)",
    )?;
    for (i, (id, ..)) in members.iter().enumerate() {
        add.execute(params![
            group,
            id,
            i == keep,
            if i == keep { "keep" } else { "extra" }
        ])?;
    }
    Ok(())
}

/// A finding inside folders that are themselves findings would only repeat them.
fn mark_nested(tx: &Connection) -> Result<()> {
    tx.execute_batch(
        "DROP TABLE IF EXISTS temp.dup_dirs;
         CREATE TEMP TABLE dup_dirs AS SELECT DISTINCT m.item_id AS id FROM group_members m
           JOIN groups g ON g.id=m.group_id WHERE g.kind='folder';
         CREATE UNIQUE INDEX temp.dup_dirs_id ON dup_dirs(id);
         UPDATE groups SET nested=NOT EXISTS(SELECT 1 FROM group_members m JOIN dirs d ON d.id=m.item_id
             WHERE m.group_id=groups.id AND d.parent_id NOT IN (SELECT id FROM dup_dirs))
           WHERE kind='folder';
         UPDATE groups SET nested=NOT EXISTS(SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id
             WHERE m.group_id=groups.id AND f.dir_id NOT IN (SELECT id FROM dup_dirs))
           WHERE kind='file';
         DROP TABLE temp.dup_dirs;",
    )?;
    Ok(())
}

const BELOW_EXTRAS: &str = "WITH RECURSIVE below(id) AS (
   SELECT item_id FROM group_members WHERE group_id=?1 AND role IN ('extra','link')
   UNION ALL SELECT d.id FROM dirs d JOIN below b ON d.parent_id=b.id WHERE d.generation=?2)";

/// The space a folder finding could free: each physical file once, never one the kept folder
/// also uses, and never one that has a name outside the extra folders.
fn add_folder_space(tx: &Connection, generation: i64) -> Result<()> {
    let groups: Vec<i64> = tx
        .prepare("SELECT id FROM groups WHERE kind='folder' AND nested=0")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut space = tx.prepare(&format!(
        "{BELOW_EXTRAS} SELECT coalesce(sum(size),0) FROM (
           SELECT max(size) AS size FROM files WHERE generation=?2 AND dir_id IN (SELECT id FROM below)
            GROUP BY dev,ino HAVING max(nlink)<=count(*))"
    ))?;
    // A file the keeper shares has a name outside the extras, so its link count already
    // keeps it out.
    for group in groups {
        let bytes: i64 = space.query_row(params![group, generation], |r| r.get(0))?;
        tx.execute(
            "UPDATE groups SET reclaimable=?2 WHERE id=?1",
            params![group, bytes],
        )?;
    }
    Ok(())
}

fn stored_hidden(conn: &Connection, root_id: i64) -> Result<Vec<String>> {
    let text: Option<String> = conn
        .query_row(
            "SELECT hidden_prefixes FROM roots WHERE id=?1",
            [root_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(serde_json::from_str(&text.unwrap_or_else(|| "[]".into()))?)
}

/// Saves the hidden folders from the config and marks every finding that touches them.
/// Called at start, before any page is served.
pub fn refresh_hidden(conn: &mut Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE roots SET hidden_prefixes=?2 WHERE id=?1",
        params![root_id, serde_json::to_string(hidden)?],
    )?;
    apply_hidden(&tx, root_id, hidden)?;
    tx.commit()?;
    Ok(())
}

/// Fills temp tables hidden_dirs, hidden_files and hidden_parents from the prefixes.
/// Capital letters do not matter, to be on the safe side.
pub fn find_hidden(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS hidden_dirs(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS hidden_files(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS hidden_parents(id INTEGER PRIMARY KEY);
         DELETE FROM hidden_dirs; DELETE FROM hidden_files; DELETE FROM hidden_parents;",
    )?;
    for prefix in hidden {
        let wanted: Vec<String> = prefix
            .split('/')
            .filter(|p| !p.is_empty())
            .map(str::to_lowercase)
            .collect();
        if wanted.is_empty() {
            continue;
        }
        let mut level: Vec<i64> = conn
            .prepare("SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0")?
            .query_map([root_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for (i, want) in wanted.iter().enumerate() {
            let mut next = Vec::new();
            for dir in &level {
                conn.execute("INSERT OR IGNORE INTO hidden_parents VALUES(?1)", [dir])?;
                next.extend(named(
                    conn,
                    "SELECT id,name FROM dirs WHERE parent_id=?1",
                    *dir,
                    want,
                )?);
                if i + 1 == wanted.len() {
                    for file in named(
                        conn,
                        "SELECT id,name FROM files WHERE dir_id=?1",
                        *dir,
                        want,
                    )? {
                        conn.execute("INSERT OR IGNORE INTO hidden_files VALUES(?1)", [file])?;
                    }
                }
            }
            level = next;
        }
        for dir in level {
            conn.execute(
                "INSERT OR IGNORE INTO hidden_dirs WITH RECURSIVE b(id) AS (SELECT ?1
                   UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b",
                [dir],
            )?;
        }
    }
    Ok(())
}

fn named(conn: &Connection, sql: &str, parent: i64, want: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([parent])?;
    let mut hits = Vec::new();
    while let Some(r) = rows.next()? {
        let name: Vec<u8> = r.get(1)?;
        if String::from_utf8_lossy(&name).to_lowercase() == want {
            hits.push(r.get(0)?);
        }
    }
    Ok(hits)
}

fn apply_hidden(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    find_hidden(conn, root_id, hidden)?;
    conn.execute_batch(
        "UPDATE groups SET hidden=EXISTS(SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id
             WHERE m.group_id=groups.id AND (f.dir_id IN (SELECT id FROM hidden_dirs)
               OR f.id IN (SELECT id FROM hidden_files))) WHERE kind='file';
         UPDATE groups SET hidden=EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=groups.id
             AND (m.item_id IN (SELECT id FROM hidden_dirs) OR m.item_id IN (SELECT id FROM hidden_parents)))
           WHERE kind='folder';",
    )?;
    Ok(())
}
