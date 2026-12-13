//! The roll-up: for every folder, how many files in it, however deep, exist only here, have a
//! copy somewhere else, and have a copy in a Main folder. It is counted from the index and only
//! paints the folder marks; the Plan checks every file again on the disk before anything moves.
//!
//! The rules, from the design that was agreed:
//! - A folder is a whole copy only when every file in it, hidden files included, has a copy in a
//!   Main folder. Never rounded: 4,252 of 4,253 is "partly a copy".
//! - A Main folder, a folder inside one and a folder that holds one are never marked as a copy.
//! - Two names of one file (hard links) are one copy, not two. A file whose only other place
//!   is another name of itself stays "only here" (the shield tells the truth about real
//!   copies); it is counted apart as having a second name elsewhere (file 15 F3).
//! - A file that is not checked yet makes its folder "not checked yet": no move is offered.
//! - Empty files say nothing either way. What waits in the Safe Bin is counted apart.
//! - With a scope (a family member), only copies inside that scope count.

use crate::db;
use crate::safe::mirror;
use crate::scan::groups::find_hidden;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// What is in one folder, however deep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Count {
    /// Files with content, checked or not, not in the Safe Bin.
    pub files: i64,
    pub bytes: i64,
    pub only: i64,
    pub only_bytes: i64,
    /// Files with a copy somewhere else (in a Main folder or not).
    pub copies: i64,
    pub copy_bytes: i64,
    /// Files with a copy in a Main folder.
    pub in_main: i64,
    pub in_main_bytes: i64,
    /// Files with no copy anywhere else but another name of themselves elsewhere (a second
    /// name): no loss if this one goes, and no space freed either. They count in `only` too.
    pub names: i64,
    pub names_bytes: i64,
    /// Files with no copy in a Main folder but another name of themselves in one (not the one
    /// they are in): already there for a merge into that folder (file 15 F5).
    pub named_main: i64,
    /// Files not read yet, changed, or unreadable.
    pub unchecked: i64,
    /// Empty files, not in the Safe Bin. They say nothing about copies, but a person counts them.
    pub empty: i64,
    /// Files that wait in the Safe Bin.
    pub binned: i64,
    pub binned_bytes: i64,
    /// Which Main folders hold the copies, and for how many files.
    pub mains: Vec<(u32, i64)>,
}

impl Count {
    fn add(&mut self, o: &Count) {
        self.files += o.files;
        self.bytes += o.bytes;
        self.only += o.only;
        self.only_bytes += o.only_bytes;
        self.copies += o.copies;
        self.copy_bytes += o.copy_bytes;
        self.in_main += o.in_main;
        self.in_main_bytes += o.in_main_bytes;
        self.names += o.names;
        self.names_bytes += o.names_bytes;
        self.named_main += o.named_main;
        self.unchecked += o.unchecked;
        self.empty += o.empty;
        self.binned += o.binned;
        self.binned_bytes += o.binned_bytes;
        for (m, n) in &o.mains {
            add_main(&mut self.mains, *m, *n);
        }
    }
}

fn add_main(list: &mut Vec<(u32, i64)>, main: u32, n: i64) {
    match list.iter_mut().find(|(m, _)| *m == main) {
        Some(x) => x.1 += n,
        None => list.push((main, n)),
    }
}

/// The mark of a folder. One per folder; the words always go beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A Main folder (solid crown).
    Main,
    /// Inside a Main folder.
    InMain,
    /// Holds a Main folder further down: never a copy.
    HoldsMain,
    /// Every file has a copy in a Main folder.
    Whole,
    /// Some files are copies, some exist only here.
    Partly,
    /// Nothing in it exists anywhere else.
    Only,
    /// Every file has a copy, but not every one in a Main folder: to decide.
    Copies,
    /// Files not checked yet stand in the way of any claim.
    Unchecked,
    /// Everything that was in it waits in the Safe Bin.
    Binned,
    Empty,
}

impl Mark {
    pub fn word(self) -> &'static str {
        match self {
            Mark::Main => "main",
            Mark::InMain => "in_main",
            Mark::HoldsMain => "holds_main",
            Mark::Whole => "whole",
            Mark::Partly => "partly",
            Mark::Only => "only",
            Mark::Copies => "copies",
            Mark::Unchecked => "unchecked",
            Mark::Binned => "binned",
            Mark::Empty => "empty",
        }
    }
}

/// Which part of the tree counts: everything, or only these folders (paths below the root).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Scope(pub Option<Vec<Vec<u8>>>);

impl Scope {
    /// Whether `path` is inside the scope: everything when the scope is everything, otherwise
    /// at or below one of its folders. `top` says what an empty folder name stands for; the
    /// callers differ on purpose (see `paths::Top`).
    pub fn holds(&self, path: &[u8], top: crate::paths::Top) -> bool {
        match &self.0 {
            None => true,
            Some(folders) => crate::paths::in_folders(folders.iter().map(Vec::as_slice), path, top),
        }
    }
}

pub struct Rollup {
    pub done: i64,
    pub counts: HashMap<i64, Count>,
    /// The Main folders' paths; a mark's number is a place in this list.
    pub mains: Vec<Vec<u8>>,
    main_dirs: Vec<Option<i64>>,
    /// For a folder that is a Main folder or inside one: which one.
    main_of: HashMap<i64, u32>,
    holds_main: HashSet<i64>,
    parent: HashMap<i64, i64>,
    in_scope: HashMap<i64, bool>,
}

impl Rollup {
    pub fn count(&self, dir: i64) -> Count {
        self.counts.get(&dir).cloned().unwrap_or_default()
    }

    pub fn parent_of(&self, dir: i64) -> Option<i64> {
        self.parent.get(&dir).copied().filter(|p| *p != 0)
    }

    pub fn visible(&self, dir: i64) -> bool {
        self.in_scope.get(&dir).copied().unwrap_or(false)
    }

    pub fn main_index(&self, dir: i64) -> Option<u32> {
        self.main_of.get(&dir).copied()
    }

    pub fn main_dir(&self, i: u32) -> Option<i64> {
        self.main_dirs.get(i as usize).copied().flatten()
    }

    pub fn mark(&self, dir: i64) -> Mark {
        if let Some(i) = self.main_of.get(&dir) {
            return if self.main_dirs[*i as usize] == Some(dir) {
                Mark::Main
            } else {
                Mark::InMain
            };
        }
        if self.holds_main.contains(&dir) {
            return Mark::HoldsMain;
        }
        let c = self.count(dir);
        if c.files == 0 {
            return if c.binned > 0 {
                Mark::Binned
            } else {
                Mark::Empty
            };
        }
        if c.unchecked == 0 && c.in_main == c.files {
            Mark::Whole
        } else if c.unchecked == 0 && c.only == c.files {
            Mark::Only
        } else if c.only > 0 && c.copies > 0 {
            Mark::Partly
        } else if c.unchecked == 0 && c.copies == c.files {
            Mark::Copies
        } else {
            // Files not read yet stand in the way of a claim about the whole folder.
            Mark::Unchecked
        }
    }

    /// The Main folder that holds most of this folder's copies.
    pub fn chief_main(&self, dir: i64) -> Option<(u32, i64)> {
        self.count(dir)
            .mains
            .iter()
            .copied()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
    }

    /// The highest folder, from this one up, that is a whole copy: where a move should start.
    pub fn top_of_copy(&self, dir: i64) -> Option<i64> {
        let mut best = None;
        let mut at = Some(dir);
        while let Some(d) = at {
            if self.mark(d) == Mark::Whole {
                best = Some(d);
            } else if best.is_some() {
                break;
            }
            at = self.parent_of(d);
        }
        best
    }

    /// The facts the pages show for a folder.
    pub fn json(&self, dir: i64) -> Value {
        let c = self.count(dir);
        let mark = self.mark(dir);
        let chief = self.chief_main(dir);
        let main_path = |i: u32| self.mains.get(i as usize).map(|p| db::lossy(p));
        let whole_of = if mark == Mark::Whole {
            match c.mains.len() {
                1 => chief.and_then(|(i, _)| main_path(i)),
                _ => None,
            }
        } else {
            None
        };
        let parent_whole = self
            .parent_of(dir)
            .is_some_and(|p| self.mark(p) == Mark::Whole);
        // Would removing this folder lose nothing, and why: every file has a real copy, or
        // another name of itself, elsewhere. Both facts stay visible (file 15 F3).
        let no_loss = if c.files > 0 && c.unchecked == 0 && c.only == c.names {
            Some(match (c.copies > 0, c.names > 0) {
                (true, true) => "both",
                (false, true) => "names",
                _ => "copies",
            })
        } else {
            None
        };
        json!({
            "mark": mark.word(), "files": c.files, "bytes": c.bytes, "only": c.only, "onlyBytes": c.only_bytes,
            "copies": c.copies, "copyBytes": c.copy_bytes, "inMain": c.in_main, "inMainBytes": c.in_main_bytes,
            "unchecked": c.unchecked, "empty": c.empty, "binned": c.binned, "binnedBytes": c.binned_bytes,
            "mainsCount": c.mains.len(), "wholeOf": whole_of,
            "chiefMain": chief.and_then(|(i, _)| main_path(i)),
            "chiefMainDir": chief.and_then(|(i, _)| self.main_dir(i)),
            "mainOf": self.main_of.get(&dir).and_then(|i| main_path(*i)),
            "partOfCopy": parent_whole && mark == Mark::Whole,
            "names": c.names, "namesBytes": c.names_bytes, "namedMain": c.named_main,
            "noLoss": no_loss,
        })
    }
}

// ---- Counting ----

struct FileRow {
    dir: i64,
    size: i64,
    ok: bool,
    dev: i64,
    ino: i64,
    nlink: i64,
}

/// Counts the whole tree. `mains` are the Main folders' paths.
pub fn count(conn: &Connection, root_id: i64, mains: &[Vec<u8>], scope: &Scope) -> Result<Rollup> {
    let done: i64 = conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?;
    let hidden_prefixes: String = conn
        .query_row(
            "SELECT hidden_prefixes FROM roots WHERE id=?1",
            [root_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "[]".into());
    find_hidden(
        conn,
        root_id,
        &serde_json::from_str::<Vec<String>>(&hidden_prefixes)?,
    )?;
    let hidden: HashSet<i64> = conn
        .prepare("SELECT id FROM hidden_dirs")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    // The folders, from the top down.
    let mut dirs: Vec<(i64, i64, i64)> = conn
        .prepare("SELECT id,parent_id,depth FROM dirs WHERE root_id=?1 AND generation>=?2")?
        .query_map(params![root_id, done], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    dirs.sort_by_key(|d| (d.2, d.0));
    let parent: HashMap<i64, i64> = dirs.iter().map(|d| (d.0, d.1)).collect();

    // Main folders, and what is inside or around them.
    let mut main_dirs = Vec::new();
    let mut own_main: HashMap<i64, u32> = HashMap::new();
    for (i, path) in mains.iter().enumerate() {
        let dir = db::dir_at(conn, root_id, path)?;
        if let Some(d) = dir {
            own_main.insert(d, i as u32);
        }
        main_dirs.push(dir);
    }
    let mut main_of: HashMap<i64, u32> = HashMap::new();
    let mut holds_main: HashSet<i64> = HashSet::new();
    for (id, up, _) in &dirs {
        if let Some(i) = own_main.get(id) {
            main_of.insert(*id, *i);
        } else if let Some(i) = main_of.get(up).copied() {
            main_of.insert(*id, i);
        }
    }
    for d in own_main.keys() {
        let mut at = parent.get(d).copied().unwrap_or(0);
        while at != 0 && !main_of.contains_key(&at) && holds_main.insert(at) {
            at = parent.get(&at).copied().unwrap_or(0);
        }
    }

    // What may be counted: the scope and what is not hidden.
    let allowed: Option<HashSet<i64>> = match &scope.0 {
        None => None,
        Some(paths) => {
            let mut set = HashSet::new();
            for p in paths {
                if let Some(d) = db::dir_at(conn, root_id, p)? {
                    set.insert(d);
                }
            }
            Some(set)
        }
    };
    let mut in_scope: HashMap<i64, bool> = HashMap::new();
    for (id, up, _) in &dirs {
        let open = !hidden.contains(id)
            && match &allowed {
                None => true,
                Some(set) => set.contains(id) || in_scope.get(up).copied().unwrap_or(false),
            };
        in_scope.insert(*id, open);
    }

    // What waits in the Safe Bin: whole folders, and single files.
    let (binned_dirs, binned_files) = mirror::in_bin_ids(conn, root_id)?;
    let mut binned_below: HashSet<i64> = HashSet::new();
    for (id, up, _) in &dirs {
        if binned_dirs.contains(id) || binned_below.contains(up) {
            binned_below.insert(*id);
        }
    }

    // The files.
    let mut files: HashMap<i64, FileRow> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id,dir_id,size,status,generation,nlink,dev,ino FROM files
              WHERE generation>=?1 AND status<>'gone' AND size>0",
        )?;
        let mut rows = stmt.query([done])?;
        while let Some(r) = rows.next()? {
            let dir: i64 = r.get(1)?;
            if !in_scope.get(&dir).copied().unwrap_or(false) {
                continue;
            }
            let status: String = r.get(3)?;
            let generation: i64 = r.get(4)?;
            files.insert(
                r.get(0)?,
                FileRow {
                    dir,
                    size: r.get(2)?,
                    ok: status == "ok" && generation <= done,
                    dev: r.get(6)?,
                    ino: r.get(7)?,
                    nlink: r.get(5)?,
                },
            );
        }
    }
    let binned = |id: i64, f: &FileRow| binned_files.contains(&id) || binned_below.contains(&f.dir);

    // The names of each file that has more than one, among the files counted.
    let mut names_of: HashMap<(i64, i64), Vec<i64>> = HashMap::new();
    for (id, f) in &files {
        if f.nlink > 1 && f.ok {
            names_of.entry((f.dev, f.ino)).or_default().push(*id);
        }
    }

    // Each file's copies, by finding.
    let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut group_of: HashMap<i64, i64> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT m.group_id,m.item_id FROM group_members m JOIN groups g ON g.id=m.group_id WHERE g.kind='file'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let (g, item): (i64, i64) = (r.get(0)?, r.get(1)?);
            if files.contains_key(&item) {
                groups.entry(g).or_default().push(item);
                group_of.insert(item, g);
            }
        }
    }

    let mut own: HashMap<i64, Count> = HashMap::new();
    // The empty files, counted apart so that every screen gives the same number of files.
    {
        let mut stmt = conn.prepare(
            "SELECT id,dir_id FROM files WHERE generation>=?1 AND status<>'gone' AND size=0",
        )?;
        let mut rows = stmt.query([done])?;
        while let Some(r) = rows.next()? {
            let (id, dir): (i64, i64) = (r.get(0)?, r.get(1)?);
            if in_scope.get(&dir).copied().unwrap_or(false)
                && !binned_files.contains(&id)
                && !binned_below.contains(&dir)
            {
                own.entry(dir).or_default().empty += 1;
            }
        }
    }
    for (id, f) in &files {
        let c = own.entry(f.dir).or_default();
        if binned(*id, f) {
            c.binned += 1;
            c.binned_bytes += f.size;
            continue;
        }
        c.files += 1;
        c.bytes += f.size;
        if !f.ok {
            c.unchecked += 1;
            continue;
        }
        let mut copy = false;
        let mut main: Option<u32> = None;
        if let Some(g) = group_of.get(id) {
            for other in &groups[g] {
                if other == id {
                    continue;
                }
                let o = &files[other];
                if !o.ok || binned(*other, o) || (o.dev == f.dev && o.ino == f.ino) {
                    continue;
                }
                copy = true;
                if let Some(m) = main_of.get(&o.dir) {
                    // A copy in the same Main folder as the file itself says nothing new.
                    if main_of.get(&f.dir) != Some(m) {
                        main = Some(*m);
                        break;
                    }
                }
            }
        }
        // Another name of this very file, not in the Safe Bin: nothing is lost when this
        // name goes, but it is not a copy.
        let mut named = false;
        let mut named_in_main = false;
        for other in names_of.get(&(f.dev, f.ino)).into_iter().flatten() {
            let o = &files[other];
            if other == id || binned(*other, o) {
                continue;
            }
            named = true;
            if let Some(m) = main_of.get(&o.dir)
                && main_of.get(&f.dir) != Some(m)
            {
                named_in_main = true;
                break;
            }
        }
        if copy {
            c.copies += 1;
            c.copy_bytes += f.size;
        } else {
            c.only += 1;
            c.only_bytes += f.size;
            if named {
                c.names += 1;
                c.names_bytes += f.size;
            }
        }
        if main.is_none() && named_in_main {
            c.named_main += 1;
        }
        if let Some(m) = main {
            c.in_main += 1;
            c.in_main_bytes += f.size;
            add_main(&mut c.mains, m, 1);
        }
    }

    // Up the tree, the deepest folders first.
    let mut counts: HashMap<i64, Count> = HashMap::new();
    for (id, up, _) in dirs.iter().rev() {
        let mut mine = own.remove(id).unwrap_or_default();
        if let Some(below) = counts.remove(&-id) {
            mine.add(&below);
        }
        if *up != 0 {
            counts.entry(-*up).or_default().add(&mine);
        }
        counts.insert(*id, mine);
    }
    counts.retain(|k, _| *k > 0);

    Ok(Rollup {
        done,
        counts,
        mains: mains.to_vec(),
        main_dirs,
        main_of,
        holds_main,
        parent,
        in_scope,
    })
}

// ---- Kept for a while: counting a large tree takes a moment ----

type Key = (String, Vec<Vec<u8>>, Scope, String);
static KEPT: Mutex<Vec<(Key, Arc<Rollup>)>> = Mutex::new(Vec::new());

/// A short text that changes whenever the roll-up could.
fn stamp(conn: &Connection, root_id: i64) -> Result<String> {
    let (done, groups, top, bin, version): (i64, i64, i64, String, String) = conn.query_row(
        "SELECT (SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1),
                (SELECT count(*) FROM groups), (SELECT coalesce(max(id),0) FROM groups),
                (SELECT count(*)||'-'||coalesce(max(moved_at),0)||'-'||coalesce(max(put_back_at),0) FROM bin_items),
                coalesce((SELECT value FROM settings WHERE key='shield_version'),'0')",
        [root_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    Ok(format!("{done}/{groups}/{top}/{bin}/{version}"))
}

/// The roll-up for these Main folders and this scope, counted again only when something changed.
pub fn get(
    conn: &Connection,
    root_id: i64,
    mains: &[Vec<u8>],
    scope: &Scope,
) -> Result<Arc<Rollup>> {
    let mut mains = mains.to_vec();
    mains.sort();
    let key: Key = (
        conn.path().unwrap_or("").to_string(),
        mains.clone(),
        scope.clone(),
        stamp(conn, root_id)?,
    );
    if let Some((_, r)) = KEPT.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return Ok(r.clone());
    }
    let r = Arc::new(count(conn, root_id, &mains, scope)?);
    let mut kept = KEPT.lock().unwrap();
    kept.retain(|(k, _)| k.0 != key.0 || k.3 == key.3);
    kept.push((key, r.clone()));
    if kept.len() > 6 {
        kept.remove(0);
    }
    Ok(r)
}

/// The shared folders: everyone sees them, the owner decides about them.
pub fn shared_folders(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    Ok(db::setting(conn, "shared_folders")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

/// What a person counts with: the owner everything, a family member their folders and the
/// shared ones.
pub fn scope_of(conn: &Connection, who: &crate::safe::Who) -> rusqlite::Result<Scope> {
    match who {
        crate::safe::Who::Family { .. } => Ok(scope_from(&own_folders(who), &shared_list(conn)?)),
        _ => Ok(Scope(None)),
    }
}

/// A person's own folders, without slashes at either end; none for anyone else. The one place
/// this list is made (the roll-up's scope and `access::Seen` both use it).
pub fn own_folders(who: &crate::safe::Who) -> Vec<Vec<u8>> {
    match who {
        crate::safe::Who::Family { folders, .. } => folders
            .iter()
            .map(|f| {
                String::from_utf8_lossy(f)
                    .trim_matches('/')
                    .as_bytes()
                    .to_vec()
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The shared folders, without slashes at either end.
pub fn shared_list(conn: &Connection) -> rusqlite::Result<Vec<Vec<u8>>> {
    Ok(shared_folders(conn)?
        .into_iter()
        .map(|s| s.trim_matches('/').as_bytes().to_vec())
        .collect())
}

/// What someone with these own folders sees: their own and the shared ones.
pub fn scope_from(own: &[Vec<u8>], shared: &[Vec<u8>]) -> Scope {
    let mut all = own.to_vec();
    all.extend(shared.iter().cloned());
    all.sort();
    all.dedup();
    Scope(Some(all))
}

/// The Main folders the owner chose.
pub fn main_paths(conn: &Connection) -> Result<Vec<Vec<u8>>> {
    Ok(conn
        .prepare("SELECT path FROM folder_labels WHERE label='home' ORDER BY path")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

/// What setting (or unsetting) a Main folder would change: the highest folders whose mark changes.
pub fn changes(before: &Rollup, after: &Rollup, most: usize) -> Vec<(i64, Mark, Mark)> {
    let mut changed: Vec<(i64, Mark, Mark)> = Vec::new();
    let mut ids: Vec<&i64> = after.counts.keys().collect();
    ids.sort();
    let changed_set: HashSet<i64> = ids
        .iter()
        .filter(|d| {
            before.mark(***d) != after.mark(***d)
                || before.count(***d).in_main != after.count(***d).in_main
        })
        .map(|d| **d)
        .collect();
    for d in &changed_set {
        // Only the highest folder of a changed branch with the same change.
        let (b, a) = (before.mark(*d), after.mark(*d));
        let up = after.parent_of(*d);
        if up.is_some_and(|p| changed_set.contains(&p) && before.mark(p) == b && after.mark(p) == a)
        {
            continue;
        }
        if !after.visible(*d) {
            continue;
        }
        changed.push((*d, b, a));
    }
    // Bigger changes first.
    changed.sort_by_key(|(d, _, _)| {
        -(after.count(*d).in_main_bytes - before.count(*d).in_main_bytes).abs()
    });
    changed.truncate(most);
    changed
}
