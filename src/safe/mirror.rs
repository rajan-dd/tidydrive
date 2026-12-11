//! The index's copy of the manifests, for the pages. The manifests are the truth: the copy is
//! made again from them, and where the two disagree the manifest wins and the item is held.

use super::manifest::{Batch, ItemState, State};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

fn rank(state: &str) -> i32 {
    match state {
        "planned" => 0,
        "moving" => 1,
        "in_bin" | "not_moved" => 2,
        "putting_back" | "purging" => 3,
        "put_back" | "purged" => 4,
        _ => 9,
    }
}

#[derive(Debug, Clone)]
struct Row {
    kind: String,
    path: Vec<u8>,
    size: i64,
    ino: i64,
    hash: String,
    state: String,
}

/// Items whose index copy says something the manifest does not: another path, file or hash,
/// or a later state than the manifest has. A copy that is only behind (after a crash) is fine.
pub fn disagreements(conn: &Connection, batch: &Batch) -> Result<Vec<(u32, String)>> {
    let mut out = Vec::new();
    for (n, s) in &batch.items {
        let row: Option<Row> = conn
            .prepare_cached(
                "SELECT kind,path,size,ino,hash,state FROM bin_items WHERE batch=?1 AND n=?2",
            )?
            .query_row(params![batch.id, n], |r| {
                Ok(Row {
                    kind: r.get(0)?,
                    path: r.get(1)?,
                    size: r.get(2)?,
                    ino: r.get(3)?,
                    hash: r.get(4)?,
                    state: r.get(5)?,
                })
            })
            .optional()?;
        let Some(row) = row else { continue };
        let i = &s.item;
        let mut diff = Vec::new();
        if row.path != i.path_bytes() {
            diff.push("its old place");
        }
        if row.kind != i.kind || row.size != i.size || row.ino != i.ino || row.hash != i.hash {
            diff.push("what it is");
        }
        if rank(&row.state) > rank(s.state.word()) {
            diff.push("what happened to it");
        }
        if !diff.is_empty() {
            out.push((*n, diff.join(" and ")));
        }
    }
    Ok(out)
}

/// Writes the index copy of one batch from its manifest.
pub fn write(conn: &Connection, batch: &Batch) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO bin_batches(id,created,by_who,plan) VALUES(?1,?2,?3,?4)
         ON CONFLICT(id) DO NOTHING",
        params![batch.id, batch.created, batch.by, batch.plan],
    )?;
    tx.execute("DELETE FROM bin_items WHERE batch=?1", [&batch.id])?;
    for s in batch.items.values() {
        insert(&tx, &batch.id, &batch.by, s)?;
    }
    tx.commit()?;
    Ok(())
}

fn insert(conn: &Connection, batch: &str, by: &str, s: &ItemState) -> Result<()> {
    let i = &s.item;
    conn.prepare_cached(
        "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,ino,hash,files,bytes,grp,keeper,only_copy,
           retention_days,state,moved_at,purge_after,announced_at,put_back_at,put_back_to,purged_at,held,
           changed_in_bin,not_moved_why,by_who)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)",
    )?
    .execute(params![
        batch,
        i.n,
        i.kind,
        i.path_bytes(),
        i.size,
        i.mtime_ns,
        i.ino,
        i.hash,
        i.files,
        i.bytes,
        i.group,
        i.keeper_bytes(),
        i.only_copy,
        i.retention_days,
        s.state.word(),
        s.moved_at,
        s.purge_after,
        s.announced_at,
        s.put_back_at,
        s.put_back_to.as_ref().and_then(|t| hex::decode(t).ok()),
        s.purged_at,
        s.held,
        s.changed_in_bin,
        s.not_moved_why,
        by,
    ])?;
    Ok(())
}

/// The index ids of what is now in the Safe Bin: whole folders, and single files. The index
/// still lists them until the next scan ends, so the pages leave these out.
///
/// Looking each binned path up in the index takes long for a big Safe Bin, and the Overview
/// and the Plan ask on every load (Stage 0 panel, design 5). So the answer is kept, and worked
/// out again as soon as anything it comes from may have changed: the binned paths themselves
/// (read every time, so any change of the Safe Bin counts), rows added to the index (the
/// highest ids), a finished scan, a folder renamed in the index (`index_renamed`, and the
/// shield version raised after it), or another index file.
pub fn in_bin_ids(conn: &Connection, root_id: i64) -> Result<(HashSet<i64>, HashSet<i64>)> {
    let paths = in_bin_paths(conn)?;
    // An index in memory has no name to tell it from another one: nothing is kept for it.
    let db = match conn.path() {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => return look_up_ids(conn, root_id, &paths),
    };
    let (top_dir, top_file, version, done): (i64, i64, String, i64) = conn.query_row(
        "SELECT coalesce((SELECT max(id) FROM dirs),0), coalesce((SELECT max(id) FROM files),0),
                coalesce((SELECT value FROM settings WHERE key='shield_version'),'0'),
                (SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1)",
        [root_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let key = BinnedKey {
        db,
        root_id,
        stamp: (
            top_dir,
            top_file,
            version,
            done,
            RENAMED.load(Ordering::SeqCst),
        ),
        paths,
    };
    if let Some((k, ids)) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *k == key
    {
        return Ok(ids.clone());
    }
    let ids = look_up_ids(conn, root_id, &key.paths)?;
    *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, ids.clone()));
    Ok(ids)
}

/// What the kept answer of `in_bin_ids` was worked out from.
#[derive(PartialEq, Eq)]
struct BinnedKey {
    db: String,
    root_id: i64,
    /// Highest folder and file ids, the shield version, the last finished scan, renames.
    stamp: (i64, i64, String, i64, u64),
    paths: HashSet<Vec<u8>>,
}

type BinnedIds = (HashSet<i64>, HashSet<i64>);
static KEPT: Mutex<Option<(BinnedKey, BinnedIds)>> = Mutex::new(None);
static RENAMED: AtomicU64 = AtomicU64::new(0);

/// Called right after a folder was renamed in the index, so the kept binned ids are not used
/// again: the same path may now be another folder.
pub fn index_renamed() {
    RENAMED.fetch_add(1, Ordering::SeqCst);
}

fn look_up_ids(
    conn: &Connection,
    root_id: i64,
    in_bin: &HashSet<Vec<u8>>,
) -> Result<(HashSet<i64>, HashSet<i64>)> {
    let mut dirs = HashSet::new();
    let mut files = HashSet::new();
    // Many binned files share a folder: each folder is looked up once.
    let mut folder: HashMap<Vec<u8>, Option<i64>> = HashMap::new();
    for path in in_bin {
        let (above, name) = match path.iter().rposition(|b| *b == b'/') {
            Some(cut) => (&path[..cut], &path[cut + 1..]),
            None => (&b""[..], &path[..]),
        };
        let up = match folder.get(above) {
            Some(d) => *d,
            None => {
                let d = crate::db::dir_at(conn, root_id, above)?;
                folder.insert(above.to_vec(), d);
                d
            }
        };
        let Some(up) = up else { continue };
        if let Some(d) = conn
            .prepare_cached("SELECT id FROM dirs WHERE root_id=?1 AND parent_id=?2 AND name=?3")?
            .query_row(params![root_id, up, name], |r| r.get::<_, i64>(0))
            .optional()?
        {
            dirs.insert(d);
            continue;
        }
        if let Some(f) = conn
            .prepare_cached("SELECT id FROM files WHERE dir_id=?1 AND name=?2")?
            .query_row(params![up, name], |r| r.get::<_, i64>(0))
            .optional()?
        {
            files.insert(f);
        }
    }
    Ok((dirs, files))
}

/// Paths now in the Safe Bin, so a new Plan leaves them out.
pub fn in_bin_paths(conn: &Connection) -> Result<HashSet<Vec<u8>>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT path FROM bin_items WHERE state IN ('{}','{}','{}')",
        State::Moved.word(),
        State::Moving.word(),
        State::PuttingBack.word()
    ))?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}
