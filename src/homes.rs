//! What the owner says about folders: Home, Old copies, or not decided yet. Kept in the index
//! and in a small file beside it. TidyDrive proposes labels after a scan; a proposal counts
//! for nothing until the owner takes it.

use crate::config::{Config, RootConfig};
use crate::db::{self, Paths};
use crate::findings::View;
use crate::keeper::{self, Label};
use crate::paths::below;
use crate::scan::groups::{self, Scope, Touched};
use crate::scan::sets::{content_key, inode_key};
use crate::shield::{Shield, folder_word, parent, upwards};
use crate::{beside, marks};
use anyhow::{Result, bail};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Two folders that share this much of their contents are the same folder twice.
const SAME_SHARE: f64 = 0.94;
/// At most this many proposals.
const MOST: usize = 200;

// ---- Reading the labels ----

#[derive(Default)]
pub struct Labels {
    known: HashMap<Vec<u8>, Label>,
}

impl Labels {
    pub fn load(conn: &Connection) -> Result<Labels> {
        let mut known = HashMap::new();
        let mut stmt = conn.prepare("SELECT path,label FROM folder_labels")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let word: String = r.get(1)?;
            if let Some(label) = Label::from_word(&word) {
                known.insert(r.get(0)?, label);
            }
        }
        Ok(Labels { known })
    }

    /// The label of the nearest folder that has one; Home for a folder that holds a Home.
    pub fn of(&self, path: &[u8], is_folder: bool) -> Option<Label> {
        if self.known.is_empty() {
            return None;
        }
        let holds_home = is_folder
            && self
                .known
                .iter()
                .any(|(p, l)| *l == Label::Home && below(p, path));
        if holds_home {
            return Some(Label::Home);
        }
        upwards(path)
            .find_map(|p| self.known.get(p).copied())
            .filter(|l| *l != Label::Undecided)
    }

    /// Which Home a path is in, as a number: the same for two paths in one Home, 0 for none.
    /// A folder that holds a Home is a Home of its own here.
    pub fn home_of(&self, path: &[u8], is_folder: bool) -> u64 {
        let root = match self.of(path, is_folder) {
            Some(Label::Home) => upwards(path).find(|p| self.known.contains_key(*p)),
            _ => return 0,
        };
        let key = match root {
            Some(root) if self.known.get(root) == Some(&Label::Home) => [b"in ", root].concat(),
            _ => [b"holds ", path].concat(),
        };
        u64::from_le_bytes(blake3::hash(&key).as_bytes()[..8].try_into().unwrap()) | 1
    }

    /// The folders chosen as Home.
    pub fn homes(&self) -> impl Iterator<Item = &[u8]> {
        self.known
            .iter()
            .filter(|(_, l)| **l == Label::Home)
            .map(|(p, _)| p.as_slice())
    }

    pub fn own(&self, path: &[u8]) -> Option<Label> {
        self.known.get(path).copied()
    }
}

// ---- The file beside the index ----

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    path: String,
    path_hex: String,
    label: String,
    set_by: String,
    set: i64,
}

const NOTE: &str = "What the owner said about folders: home, old or undecided.";

/// Takes back what is only in the file. True when there was something.
pub fn start(tx: &Connection, config: &Config) -> Result<bool> {
    let have: i64 = tx.query_row("SELECT count(*) FROM folder_labels", [], |r| r.get(0))?;
    let path = config.labels_path();
    let read = beside::read_list::<Saved>(&path).and_then(|list| {
        if list
            .iter()
            .any(|s| hex::decode(&s.path_hex).is_err() || Label::from_word(&s.label).is_none())
        {
            bail!("it holds a label that this TidyDrive does not know");
        }
        Ok(list)
    });
    let mut back = 0;
    for s in beside::take(&path, read, have > 0)? {
        back += tx.execute(
            "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            params![hex::decode(&s.path_hex)?, s.label, s.set_by, s.set],
        )?;
    }
    save(tx, config)?;
    Ok(back > 0)
}

/// Writes the labels file again from the index, after paths changed.
pub fn save_labels(tx: &Connection, config: &Config) -> Result<()> {
    save(tx, config)
}

fn save(tx: &Connection, config: &Config) -> Result<()> {
    let list: Vec<Saved> = tx
        .prepare("SELECT path,label,set_by,created FROM folder_labels ORDER BY id")?
        .query_map([], |r| {
            let path: Vec<u8> = r.get(0)?;
            Ok(Saved {
                path: db::lossy(&path),
                path_hex: hex::encode(&path),
                label: r.get(1)?,
                set_by: r.get(2)?,
                set: r.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    beside::write_list(&config.labels_path(), NOTE, list)
}

// ---- Changing a label ----

/// The figures a label changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub sure: i64,
    pub probably: i64,
    pub waiting: i64,
}

impl Totals {
    pub fn read(conn: &Connection) -> Result<Totals> {
        // The confidence of a file inside an extra folder is the folder finding's; the figure
        // by file finding is close, and never counts a byte twice.
        Ok(conn.query_row(
            "SELECT coalesce(sum(CASE WHEN confidence='sure' THEN reclaimable END),0),
                    coalesce(sum(CASE WHEN confidence<>'sure' THEN reclaimable END),0),
                    coalesce(sum(waiting),0) FROM shown_groups WHERE kind='file' AND hidden=0",
            [],
            |r| {
                Ok(Totals {
                    sure: r.get(0)?,
                    probably: r.get(1)?,
                    waiting: r.get(2)?,
                })
            },
        )?)
    }
    pub fn json(self) -> Value {
        json!({"frees": self.sure + self.probably, "sure": self.sure, "probably": self.probably, "waiting": self.waiting})
    }
}

pub enum Change {
    /// Nothing but the figures before and after; nothing is kept.
    /// `ready` is false while a scan runs: the figures are not known then.
    Preview {
        before: Totals,
        after: Totals,
        ready: bool,
    },
    Done {
        settled: bool,
    },
    /// A Home that is nearly the same stands in the way.
    Twin(Vec<u8>),
    /// The folder has this label already.
    Same,
}

fn generation_done(conn: &Connection, root_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?)
}

#[derive(Clone, Copy)]
pub struct Wish {
    pub label: Label,
    /// A Home that is nearly the same stops being one.
    pub instead: bool,
    /// Only show what it would change.
    pub preview: bool,
}

/// Sets a label, or only shows what it would change.
pub fn set(
    conn: &Connection,
    config: &Config,
    root_id: i64,
    path: &[u8],
    wish: Wish,
    set_by: &str,
) -> Result<Change> {
    let Wish {
        label,
        instead,
        preview,
    } = wish;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let current = groups::is_settled(&tx, &config.root)?;
    let before = Totals::read(&tx)?;
    if Labels::load(&tx)?.own(path) == Some(label) {
        return Ok(Change::Same);
    }
    let mut trees = vec![path.to_vec()];
    if label == Label::Home
        && let Some(twin) = twin(&tx, root_id, path)?
    {
        if !instead && !preview {
            return Ok(Change::Twin(twin));
        }
        put(&tx, &twin, Label::Undecided, set_by)?;
        trees.push(twin);
    }
    put(&tx, path, label, set_by)?;
    marks::raise_version(&tx)?;
    let scope = if current {
        Scope::Touched(Touched {
            trees,
            hashes: Vec::new(),
        })
    } else {
        Scope::All
    };
    let settled = groups::settle_if_ready(&tx, &config.root, root_id, scope)?;
    if preview {
        // Dropping the transaction takes everything back.
        let after = Totals::read(&tx)?;
        return Ok(Change::Preview {
            before,
            after,
            ready: settled,
        });
    }
    save(&tx, config)?;
    tx.commit()?;
    Ok(Change::Done { settled })
}

/// Takes away what was said about a folder, so it is as if nothing was ever said (for Undo).
pub fn clear(conn: &Connection, config: &Config, root_id: i64, path: &[u8]) -> Result<bool> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let current = groups::is_settled(&tx, &config.root)?;
    if tx.execute("DELETE FROM folder_labels WHERE path=?1", [path])? == 0 {
        return Ok(false);
    }
    marks::raise_version(&tx)?;
    let scope = if current {
        Scope::Touched(Touched {
            trees: vec![path.to_vec()],
            hashes: Vec::new(),
        })
    } else {
        Scope::All
    };
    groups::settle_if_ready(&tx, &config.root, root_id, scope)?;
    save(&tx, config)?;
    tx.commit()?;
    Ok(true)
}

fn put(tx: &Connection, path: &[u8], label: Label, set_by: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,?2,?3,?4)
         ON CONFLICT(path) DO UPDATE SET label=?2,set_by=?3,created=?4",
        params![path, label.word(), set_by, db::now()],
    )?;
    Ok(())
}

// ---- Two folders that are the same folder twice ----

/// Every different content at or below a folder. The names of one file are one content, also of
/// a file that was never read as no other file has its size (backlog 17): two folders joined by
/// second names compare as two folders joined by copies do.
pub fn contents_below(conn: &Connection, dir: i64, generation: i64) -> Result<HashSet<u128>> {
    contents_seen(conn, dir, generation, "")
}

/// `only`: what the query adds for one reader (`View::not_hidden`).
pub fn contents_seen(
    conn: &Connection,
    dir: i64,
    generation: i64,
    only: &str,
) -> Result<HashSet<u128>> {
    let mut out = HashSet::new();
    let mut stmt = conn.prepare_cached(&format!(
        "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
         SELECT id,full_hash,nlink,dev,ino FROM files WHERE dir_id IN (SELECT id FROM b) AND generation>=?2
            AND size>0 AND status<>'gone'{only}"
    ))?;
    let mut rows = stmt.query(params![dir, generation])?;
    while let Some(r) = rows.next()? {
        let hash = r.get_ref(1)?.as_blob_or_null()?;
        out.insert(if hash.is_none() && r.get::<_, i64>(2)? > 1 {
            inode_key(r.get(3)?, r.get(4)?)
        } else {
            content_key(hash, r.get(0)?)
        });
    }
    Ok(out)
}

pub fn nearly_same(a: &HashSet<u128>, b: &HashSet<u128>) -> bool {
    let (small, large) = if a.len() < b.len() { (a, b) } else { (b, a) };
    if large.is_empty() || (small.len() as f64) < SAME_SHARE * large.len() as f64 {
        return false;
    }
    let shared = small.iter().filter(|k| large.contains(k)).count();
    shared as f64 >= SAME_SHARE * large.len() as f64
}

/// A Home that is nearly the same as this folder; not one inside it or around it.
pub fn twin(conn: &Connection, root_id: i64, path: &[u8]) -> Result<Option<Vec<u8>>> {
    let generation = generation_done(conn, root_id)?;
    let Some(dir) = db::dir_at(conn, root_id, path)? else {
        return Ok(None);
    };
    let homes: Vec<Vec<u8>> = conn
        .prepare("SELECT path FROM folder_labels WHERE label='home' AND path<>?1 ORDER BY id")?
        .query_map([path], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut mine = None;
    for home in homes {
        if below(&home, path) || below(path, &home) {
            continue;
        }
        let Some(other) = db::dir_at(conn, root_id, &home)? else {
            continue;
        };
        if mine.is_none() {
            mine = Some(contents_below(conn, dir, generation)?);
        }
        if nearly_same(
            mine.as_ref().unwrap(),
            &contents_below(conn, other, generation)?,
        ) {
            return Ok(Some(home));
        }
    }
    Ok(None)
}

/// Every pair of Homes that became nearly the same after they were chosen.
fn same_homes(conn: &Connection, root_id: i64) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let generation = generation_done(conn, root_id)?;
    let homes: Vec<Vec<u8>> = conn
        .prepare("SELECT path FROM folder_labels WHERE label='home' ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if homes.len() < 2 {
        return Ok(Vec::new());
    }
    let mut seen: Vec<(Vec<u8>, HashSet<u128>)> = Vec::new();
    let mut out = Vec::new();
    for home in homes {
        let Some(dir) = db::dir_at(conn, root_id, &home)? else {
            continue;
        };
        let mine = contents_below(conn, dir, generation)?;
        for (other, theirs) in &seen {
            if !below(&home, other) && !below(other, &home) && nearly_same(&mine, theirs) {
                out.push((other.clone(), home.clone()));
            }
        }
        seen.push((home, mine));
    }
    Ok(out)
}

// ---- Proposals ----

/// The one reason of a proposal that says nothing of any other folder.
pub const NAME_WHY: &str = "Its name looks like a backup or a second copy.";

#[derive(Default, Clone)]
struct Tally {
    /// Copies in findings, and their bytes.
    files: i64,
    bytes: i64,
    kept: i64,
}

/// At the first start of a version that makes proposals, so that they do not wait for a scan.
pub fn propose_once(tx: &Connection, root: &RootConfig, root_id: i64) -> Result<()> {
    if db::setting(tx, "proposed")?.is_none() {
        propose(tx, root, root_id, generation_done(tx, root_id)?)?;
    }
    Ok(())
}

/// The second names of files that are in no finding, as they have no copy: (folder, size, whether
/// this is the name to keep, by the names, depth and time that choose among copies too). They
/// join two folders as copies do, so they count for the proposals (backlog 17). Not what is
/// hidden, and not what waits in the Safe Bin.
fn named_apart(
    conn: &Connection,
    root_id: i64,
    generation: i64,
    paths: &mut Paths,
) -> Result<Vec<(i64, i64, bool)>> {
    type Row = (i64, i64, i64, i64, Vec<u8>, i64, i64);
    let rows: Vec<Row> = conn
        .prepare(
            "SELECT dev,ino,id,dir_id,name,size,mtime_ns FROM files f
              WHERE nlink>1 AND status='ok' AND size>0 AND generation>=?1
                AND NOT EXISTS(SELECT 1 FROM group_members m JOIN groups g ON g.id=m.group_id
                                WHERE m.item_id=f.id AND g.kind='file')
              ORDER BY dev,ino,id",
        )?
        .query_map([generation], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    if rows.is_empty() {
        return Ok(out);
    }
    // Nothing else of a candidate says which name is the better one.
    const PLAIN: keeper::Candidate = keeper::Candidate {
        path: Vec::new(),
        mtime_ns: 0,
        is_folder: false,
        label: None,
        home: 0,
        protected: None,
        in_kept: false,
        can_keep: true,
        can_go: true,
        inode: (0, 0),
    };
    let labels = Labels::load(conn)?;
    let hidden = db::hidden_keys(conn)?;
    let (bin_dirs, bin_files) = crate::safe::mirror::in_bin_ids(conn, root_id)?;
    for names in rows.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
        let mut places = Vec::new();
        for (_, _, id, dir, name, size, mtime_ns) in names {
            let path = paths.bytes(conn, *dir, Some(name))?;
            if bin_files.contains(id)
                || db::under_prefix(&path, &hidden)
                || paths
                    .chain(conn, *dir)?
                    .iter()
                    .any(|d| bin_dirs.contains(d))
            {
                continue;
            }
            places.push((*dir, *size, path, *mtime_ns));
        }
        if places.len() < 2 {
            continue;
        }
        let list: Vec<keeper::Candidate> = places
            .iter()
            .map(|(_, _, path, mtime_ns)| keeper::Candidate {
                path: path.clone(),
                mtime_ns: *mtime_ns,
                label: labels.of(path, false),
                ..PLAIN
            })
            .collect();
        let best = keeper::best_among(&list, &(0..list.len()).collect::<Vec<_>>());
        out.extend(
            places
                .iter()
                .enumerate()
                .map(|(i, p)| (p.0, p.1, i == best)),
        );
    }
    Ok(out)
}

/// Looks for folders that are likely Homes or Old copies. Called at the end of a scan.
pub fn propose(tx: &Connection, root: &RootConfig, root_id: i64, generation: i64) -> Result<()> {
    tx.execute("DELETE FROM label_proposals", [])?;
    db::set_setting(tx, "proposed", "1")?;
    let mut paths = Paths::default();
    let mut tally: HashMap<i64, Tally> = HashMap::new();
    let rows: Vec<(i64, i64, i64, i64)> = tx
        .prepare(
            "SELECT f.dir_id,count(*),sum(f.size),sum(m.role IN ('keep','in_kept','both')) FROM groups g
               JOIN group_members m ON m.group_id=g.id JOIN files f ON f.id=m.item_id
              WHERE g.kind='file' AND g.hidden=0 GROUP BY f.dir_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    for (dir, files, bytes, kept) in rows {
        for id in paths.chain(tx, dir)? {
            let t = tally.entry(id).or_default();
            t.files += files;
            t.bytes += bytes;
            t.kept += kept;
        }
    }
    for (dir, size, kept) in named_apart(tx, root_id, generation, &mut paths)? {
        for id in paths.chain(tx, dir)? {
            let t = tally.entry(id).or_default();
            t.files += 1;
            t.bytes += size;
            t.kept += i64::from(kept);
        }
    }
    let shield = Shield::load(tx, root)?;
    let mut found: Vec<(Vec<u8>, Label, &str, Tally, Option<Vec<u8>>)> = Vec::new();

    // The topmost folders with a backup-like name.
    let mut ids: Vec<i64> = tally.keys().copied().collect();
    ids.sort_unstable();
    for id in &ids {
        let names = paths.names(tx, *id)?;
        let Some((last, above)) = names.split_last() else {
            continue;
        };
        let path = names.join(&b'/');
        if keeper::is_dump_name(last)
            && !above.iter().any(|n| keeper::is_dump_name(n))
            && !shield.whole_folder(&path).stays()
        {
            found.push((path, Label::Old, NAME_WHY, tally[id].clone(), None));
        }
    }

    // The topmost folders with an ordinary name. A single folder around everything is passed.
    let mut level: Vec<i64> = db::dir_at(tx, root_id, b"")?.into_iter().collect();
    let mut tops: Vec<i64> = Vec::new();
    while !level.is_empty() {
        tops.clear();
        for dir in &level {
            let below: Vec<i64> = tx
                .prepare_cached("SELECT id FROM dirs WHERE parent_id=?1 AND generation>=?2")?
                .query_map([*dir, generation], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            tops.extend(below.into_iter().filter(|id| tally.contains_key(id)));
        }
        if tops.len() != 1 {
            break;
        }
        level = tops.clone();
    }
    let mut tops_found = Vec::new();
    for id in tops {
        let path = paths.bytes(tx, id, None)?;
        let dump = path.split(|b| *b == b'/').any(keeper::is_dump_name);
        if !dump && !shield.whole_folder(&path).stays() {
            let set = contents_below(tx, id, generation)?;
            tops_found.push((path, tally[&id].clone(), set));
        }
    }
    for (i, (path, t, set)) in tops_found.iter().enumerate() {
        let twin = tops_found
            .iter()
            .enumerate()
            .find(|(j, other)| *j != i && nearly_same(set, &other.2))
            .map(|(_, other)| other.0.clone());
        let (label, why) = if twin.is_some() {
            (
                Label::Undecided,
                "Another folder is nearly the same, so only one of them can be a Main folder.",
            )
        } else if t.kept * 2 >= t.files {
            (
                Label::Home,
                "Its name is clean, and most of its copies are the ones to keep.",
            )
        } else {
            (
                Label::Undecided,
                "Its name is clean, but most of its copies look better elsewhere.",
            )
        };
        found.push((path.clone(), label, why, t.clone(), twin));
    }
    found.sort_by(|a, b| b.3.bytes.cmp(&a.3.bytes).then(a.0.cmp(&b.0)));
    found.truncate(MOST);
    for (path, label, why, t, twin) in found {
        tx.execute(
            "INSERT OR REPLACE INTO label_proposals(path,label,why,files,bytes,twin) VALUES(?1,?2,?3,?4,?5,?6)",
            params![path, label.word(), why, t.files, t.bytes, twin],
        )?;
    }
    Ok(())
}

// ---- The Homes page ----

/// `hidden`: true for a folder that is never shown.
pub fn list(view: &View, hidden: impl Fn(&[u8]) -> Result<bool>) -> Result<Value> {
    let (conn, root_id) = (view.conn, view.root_id);
    let labels: Vec<(Vec<u8>, String, String, i64)> = conn
        .prepare("SELECT path,label,set_by,created FROM folder_labels ORDER BY label,path")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let same = same_homes(conn, root_id)?;
    let mut rows = Vec::new();
    let mut known = HashSet::new();
    for (path, label, set_by, created) in labels {
        known.insert(path.clone());
        if hidden(&path)? {
            continue;
        }
        let (there, files, bytes) = marks::there(view, &path)?;
        rows.push(json!({
            "path": folder_word(&path), "dir": db::dir_at(conn, root_id, &path)?, "label": label,
            "setBy": set_by, "created": created, "there": there, "files": files, "bytes": bytes,
        }));
    }
    let proposals: Vec<(Vec<u8>, String, String, i64, i64, Option<Vec<u8>>)> = conn
        .prepare(
            "SELECT path,label,why,files,bytes,twin FROM label_proposals ORDER BY bytes DESC,path",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut offers = Vec::new();
    for (path, label, why, files, bytes, twin) in proposals {
        // A folder the owner spoke about, or one below it, needs no proposal.
        if known.contains(&path)
            || upwards(parent(&path)).any(|p| known.contains(p))
            || hidden(&path)?
        {
            continue;
        }
        if let Some(twin) = &twin
            && hidden(twin)?
        {
            continue;
        }
        offers.push(json!({
            "path": folder_word(&path), "dir": db::dir_at(conn, root_id, &path)?, "label": label, "why": why,
            "files": files, "bytes": bytes, "twin": twin.map(|t| folder_word(&t)),
        }));
    }
    let mut pairs: Vec<Value> = Vec::new();
    for (a, b) in &same {
        if !hidden(a)? && !hidden(b)? {
            pairs.push(json!([folder_word(a), folder_word(b)]));
        }
    }
    Ok(json!({"rows": rows, "offers": offers, "same": pairs, "totals": Totals::read(conn)?.json()}))
}

/// A short text that changes when a label that decides something does.
pub fn stamp(conn: &Connection) -> Result<String> {
    let list: String = conn.query_row(
        "SELECT coalesce(group_concat(hex(path)||label,' '),'') FROM
           (SELECT path,label FROM folder_labels WHERE label<>'undecided' ORDER BY path)",
        [],
        |r| r.get(0),
    )?;
    Ok(blake3::hash(list.as_bytes()).to_hex()[..16].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(list: &[(&str, Label)]) -> Labels {
        Labels {
            known: list
                .iter()
                .map(|(p, l)| (p.as_bytes().to_vec(), *l))
                .collect(),
        }
    }

    #[test]
    fn the_nearest_label_counts() {
        let l = labels(&[
            ("Photos", Label::Home),
            ("Photos/dump", Label::Old),
            ("Photos/new", Label::Undecided),
            ("A/B", Label::Home),
        ]);
        assert_eq!(l.of(b"Photos/x/y", false), Some(Label::Home));
        assert_eq!(l.of(b"Photos2/x", false), None);
        assert_eq!(l.of(b"Photos/dump/x", false), Some(Label::Old));
        assert_eq!(l.of(b"Photos/new/x", false), None);
        // A folder around a Home counts as one, so that the Home never goes with it.
        assert_eq!(l.of(b"A", true), Some(Label::Home));
        assert_eq!(l.of(b"A", false), None);
        assert_eq!(l.of(b"AB", true), None);
    }

    #[test]
    fn nearly_the_same() {
        let set = |r: std::ops::Range<u128>| r.collect::<HashSet<u128>>();
        assert!(nearly_same(&set(0..100), &set(0..94)));
        assert!(!nearly_same(&set(0..100), &set(0..93)));
        assert!(!nearly_same(&set(0..100), &set(50..150)));
        assert!(!nearly_same(&set(0..0), &set(0..0)));
    }
}
