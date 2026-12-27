//! The index's copy of the manifests, for the pages. The manifests are the truth: the copy is
//! made again from them, and where the two disagree the manifest wins and the item is held.

use super::disk::Folder;
use super::manifest::{Batch, ItemState, State};
use crate::fsread::{Facts, folder_seen};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use rustix::io::Errno;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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
        // The place the program before took it to is no disagreement, only an older rule: the
        // index learns the manifest's at the next write.
        if row.path != i.path_bytes() && s.path_before.as_ref() != Some(&row.path) {
            diff.push("its old place");
        }
        // An index row of a thing not yet moved holds the Plan's facts; the move writes what it
        // found into the manifest (size, inode, fingerprint), which the index learns at the next
        // write. A stop between the two is not a disagreement (T1b-2; safety 3b item 5).
        let planned = rank(&row.state) <= rank("planned");
        if row.kind != i.kind
            || (!planned && (row.size != i.size || row.ino != i.ino || row.hash != i.hash))
        {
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

/// Writes the index copy of one batch from its manifest. What was removed for good since the
/// last time is gone from the index too: from here on nothing else would leave it out.
pub fn write(conn: &Connection, batch: &Batch) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let known: Vec<(u32, Vec<u8>)> = tx
        .prepare("SELECT n,path FROM bin_items WHERE batch=?1 AND state<>?2")?
        .query_map(params![batch.id, State::Purged.word()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let purged: Vec<&[u8]> = known
        .iter()
        .filter(|(n, _)| batch.items.get(n).is_some_and(|s| s.state == State::Purged))
        .map(|(_, path)| path.as_slice())
        .collect();
    tx.execute(
        "INSERT INTO bin_batches(id,created,by_who,plan) VALUES(?1,?2,?3,?4)
         ON CONFLICT(id) DO NOTHING",
        params![batch.id, batch.created, batch.by, batch.plan],
    )?;
    tx.execute("DELETE FROM bin_items WHERE batch=?1", [&batch.id])?;
    for s in batch.items.values() {
        insert(&tx, &batch.id, &batch.by, s)?;
    }
    if !purged.is_empty() {
        let roots: Vec<(i64, String)> = tx
            .prepare("SELECT id,path FROM roots")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (root_id, root) in roots {
            let mut disk = Standing::new(Path::new(&root));
            if disk.top.is_none() {
                continue;
            }
            // Something new at that path has the row now, or gets one from the next scan.
            for path in purged.iter().filter(|p| !disk.stands(p)) {
                super::reindex::want_parents(&tx, [*path])?;
                super::reindex::purged(&tx, root_id, path)?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

fn insert(conn: &Connection, batch: &str, by: &str, s: &ItemState) -> Result<()> {
    let i = &s.item;
    conn.prepare_cached(
        "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,ino,hash,files,bytes,grp,keeper,only_copy,
           retention_days,state,moved_at,purge_after,announced_at,put_back_at,put_back_to,purged_at,held,
           changed_in_bin,not_moved_why,by_who,dev)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26)",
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
        i.dev,
    ])?;
    Ok(())
}

/// The index ids of what is now in the Safe Bin: whole folders, and single files. The index
/// still lists them until the next scan ends, so the pages leave these out.
///
/// Looking each binned path up in the index takes long for a big Safe Bin, and the Overview
/// and the Plan ask on every load (Stage 0 panel, design 5). So the answer is kept, and worked
/// out again as soon as anything it comes from may have changed: the binned paths themselves
/// (`in_bin_kept`, so any change of the Safe Bin and any new thing at a binned path counts), and the change count of `dirs` and
/// `files` that SQLite keeps by triggers (`db::index_changes`), so a rename, a delete or a new
/// row by any connection counts. The paths, the count and the rows are read in one read
/// transaction: an old snapshot reads its own count and never keeps or gets the answer of
/// another. An answer is kept only from a read that holds no change of its own, which a
/// rollback could take back.
pub fn in_bin_ids(conn: &Connection, root_id: i64) -> Result<(HashSet<i64>, HashSet<i64>)> {
    // One snapshot for everything below; the caller's own transaction when it has one.
    // It only reads, so it takes no write lock.
    let own = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let root: String = conn.query_row("SELECT path FROM roots WHERE id=?1", [root_id], |r| {
        r.get(0)
    })?;
    let in_bin = in_bin_kept(conn, Path::new(&root))?;
    // An index in memory has no name to tell it from another one: nothing is kept for it.
    let db = match conn.path() {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => return look_up_ids(conn, root_id, &in_bin.paths),
    };
    let (changes, made) = crate::db::index_changes(conn)?;
    let key = BinnedKey {
        db,
        root_id,
        changes,
        made,
        paths: in_bin.stamp,
    };
    if let Some((k, ids)) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *k == key
    {
        return Ok(ids.clone());
    }
    let ids = look_up_ids(conn, root_id, &in_bin.paths)?;
    // Only a read with no change of its own pending may be kept: a change a transaction made
    // and then rolls back would leave its count to the next change, with other rows.
    let clean =
        own.is_some() || conn.transaction_state(Some("main"))? != rusqlite::TransactionState::Write;
    drop(own);
    if clean {
        *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, ids.clone()));
    }
    Ok(ids)
}

/// What the kept answer of `in_bin_ids` was worked out from.
#[derive(PartialEq, Eq)]
struct BinnedKey {
    db: String,
    root_id: i64,
    /// The change count of `dirs` and `files`, and the index file's stamp.
    changes: i64,
    made: Vec<u8>,
    /// The binned paths (`InBin::stamp`).
    paths: blake3::Hash,
}

type BinnedIds = (HashSet<i64>, HashSet<i64>);
static KEPT: Mutex<Option<(BinnedKey, BinnedIds)>> = Mutex::new(None);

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

fn binned_rows() -> String {
    format!(
        "SELECT path FROM bin_items WHERE state IN ('{}','{}','{}')",
        State::Moved.word(),
        State::Moving.word(),
        State::PuttingBack.word()
    )
}

/// Paths now in the Safe Bin, so a new Plan leaves them out. THE rule for every page and Plan
/// (hotfix-ui item 1, planning BU): a path counts as in the Safe Bin only while nothing stands at
/// that path on the disk. A new file or folder made where a binned one was is a new thing, never
/// the binned one. `root` is the Archive's top folder.
pub fn in_bin_paths(conn: &Connection, root: &Path) -> Result<HashSet<Vec<u8>>> {
    let mut stmt = conn.prepare(&binned_rows())?;
    let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
    let listed: Vec<Vec<u8>> = rows.collect::<Result<_, _>>()?;
    // A test build can make this look long (TIDYDRIVE_SLOW=bin_look:ms).
    super::failpoint::slow("bin_look");
    let mut disk = Standing::new(root);
    Ok(listed.into_iter().filter(|p| !disk.stands(p)).collect())
}

/// The answer of `in_bin_paths`, for the pages.
pub struct InBin {
    pub paths: HashSet<Vec<u8>>,
    /// The same for the same paths.
    pub stamp: blake3::Hash,
}

/// What a kept `InBin` was worked out from.
struct Looked {
    db: String,
    root: PathBuf,
    /// The change count of the Safe Bin's rows, with the index file's stamp.
    rows: (i64, Vec<u8>),
    /// The folder of each binned path as it was just before the look; None: not there.
    folders: Vec<(Vec<u8>, Option<Facts>)>,
    in_bin: Arc<InBin>,
}

static LOOKED: Mutex<Option<Looked>> = Mutex::new(None);

/// `in_bin_paths` for the pages, which ask on every load: with a big Safe Bin a look at the disk
/// for each binned path takes long. A name can only come into a folder with a new change time of
/// that folder, so while the rows are the same and each folder of a binned path is the same with
/// the same change time, the answer is the one before. It is kept only when every folder had
/// been at rest for a while when it was looked at (`proved::settled`). A Plan and a move look at each path
/// (`in_bin_paths`).
pub fn in_bin_kept(conn: &Connection, root: &Path) -> Result<Arc<InBin>> {
    let look = || -> Result<Arc<InBin>> {
        let paths = in_bin_paths(conn, root)?;
        let mut sorted: Vec<&Vec<u8>> = paths.iter().collect();
        sorted.sort_unstable();
        let mut all = blake3::Hasher::new();
        for path in sorted {
            all.update(&(path.len() as u64).to_le_bytes());
            all.update(path);
        }
        let stamp = all.finalize();
        Ok(Arc::new(InBin { paths, stamp }))
    };
    let Some(db) = conn.path().filter(|p| !p.is_empty()).map(str::to_string) else {
        return look();
    };
    // The count and the rows as of one moment.
    let own = match conn.is_autocommit() {
        true => Some(conn.unchecked_transaction()?),
        false => None,
    };
    let rows = crate::db::bin_changes(conn)?;
    if let Some(k) = LOOKED.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && (k.db == db && k.root == root && k.rows == rows)
        && (k.folders.iter()).all(|(f, was)| folder_seen(root, f).is_ok_and(|is| is == *was))
    {
        return Ok(k.in_bin.clone());
    }
    // Rows that a rollback could take back are kept for nobody.
    if own.is_none() && conn.transaction_state(Some("main"))? == rusqlite::TransactionState::Write {
        return look();
    }
    let mut folders: Vec<Vec<u8>> = (conn.prepare(&binned_rows())?)
        .query_map([], |r| {
            let path = r.get_ref(0)?.as_blob()?;
            let cut = path.iter().rposition(|b| *b == b'/').unwrap_or(0);
            Ok(path[..cut].to_vec())
        })?
        .collect::<Result<_, _>>()?;
    folders.sort_unstable();
    folders.dedup();
    // Before the look: what comes into a folder after this is seen the next time.
    let folders: Option<Vec<_>> = (folders.into_iter())
        .map(|f| {
            let is = folder_seen(root, &f).ok()?;
            is.is_none_or(|st| crate::proved::settled(st.ctime_ns))
                .then_some((f, is))
        })
        .collect();
    let in_bin = look()?;
    let looked = folders.map(|folders| Looked {
        db,
        root: root.to_path_buf(),
        rows,
        folders,
        in_bin: in_bin.clone(),
    });
    *LOOKED.lock().unwrap_or_else(|e| e.into_inner()) = looked;
    Ok(in_bin)
}

/// The folders that went to the Safe Bin since the last whole scan, or the last pass that listed
/// all changed folders, began. The index still has the
/// row of each, but a folder that stands at such a path now is another one (`ops::held`).
pub(crate) fn folders_binned_since_scan(
    conn: &Connection,
    root_id: i64,
) -> Result<HashSet<Vec<u8>>> {
    Ok(conn
        .prepare(&format!(
            "SELECT path FROM bin_items WHERE kind='folder' AND state IN ('{}','{}') AND coalesce(moved_at,0)>=max(
               (SELECT coalesce(max(started),0) FROM runs WHERE state='done' AND scope IS NULL AND root_id=?1),
               coalesce((SELECT CAST(value AS INTEGER) FROM settings WHERE key='{}'),0))",
            State::Moved.word(),
            State::Moving.word(),
            crate::scan::owed::LISTED_AT,
        ))?
        .query_map([root_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

/// One binned path by the same rule: true while the index's bin row for `path` names a thing in
/// the Safe Bin and nothing stands at `path` under `root`.
pub fn still_binned(root: &Path, path: &[u8]) -> bool {
    !Standing::new(root).stands(path)
}

/// The most folders `Standing` holds open at a time.
const MOST_OPEN: usize = 64;

/// Looks at the Archive's disk, one name at a time and never through a link, for whether
/// anything stands at a path. When the disk cannot answer (the top cannot be opened, or a
/// folder on the way gives an error other than "not there") the answer is "nothing new stands
/// there", so the bin row keeps its old meaning and Plans keep leaving the path out.
struct Standing {
    top: Option<Folder>,
    /// Folders already opened, by their path; None when the folder is not there.
    folders: HashMap<Vec<u8>, Option<Folder>>,
}

impl Standing {
    fn new(root: &Path) -> Standing {
        Standing {
            top: Folder::open_path(root).ok(),
            folders: HashMap::new(),
        }
    }

    fn stands(&mut self, path: &[u8]) -> bool {
        let Some(top) = &self.top else { return false };
        if path.is_empty() {
            return false;
        }
        let (above, name) = match path.iter().rposition(|b| *b == b'/') {
            Some(cut) => (&path[..cut], &path[cut + 1..]),
            None => (&b""[..], path),
        };
        if !self.folders.contains_key(above) {
            let names: Vec<Vec<u8>> = if above.is_empty() {
                Vec::new()
            } else {
                above.split(|b| *b == b'/').map(<[u8]>::to_vec).collect()
            };
            let opened = match top.open_names(&names) {
                Ok(f) => Some(f),
                // Nothing there on the way: nothing stands at the path.
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => None,
                Err(_) => return false,
            };
            // Not one open folder for each of a very long list.
            if self.folders.len() >= MOST_OPEN {
                self.folders.clear();
            }
            self.folders.insert(above.to_vec(), opened);
        }
        match self.folders.get(above) {
            Some(Some(folder)) => matches!(folder.stat_maybe(name), Ok(Some(_))),
            _ => false,
        }
    }
}
