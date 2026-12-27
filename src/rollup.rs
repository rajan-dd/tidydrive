//! The roll-up: for every folder, how many files in it, however deep, exist only here, have a
//! copy somewhere else, and have a copy in a Main folder. It is counted from the index and only
//! paints the folder marks; the Plan checks every file again on the disk before anything moves.
//!
//! The rules, from the design that was agreed:
//! - A folder is a whole copy only when every file in it, hidden files included, has a copy in a
//!   Main folder. Never rounded: 4,252 of 4,253 is "partly a copy".
//! - Where every file has a copy or another name of itself in a Main folder, and at least one has
//!   only the name, the folder is a whole copy "by second names" (backlog 17): a mark of its own,
//!   so "whole copy" keeps meaning real copies.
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
    pub named_main_bytes: i64,
    /// Files with a copy or another name, but none outside this folder: they go with it.
    pub inside: i64,
    /// Of these, the ones with a real copy: they count in `copies` too, but for this folder the
    /// copies are no reason to say that they are kept elsewhere (file 15 F3).
    pub twins: i64,
    pub twin_bytes: i64,
    /// Files not read yet, changed, or unreadable.
    pub unchecked: i64,
    /// Empty files, not in the Safe Bin. They say nothing about copies, but a person counts them.
    pub empty: i64,
    /// Files that wait in the Safe Bin.
    pub binned: i64,
    pub binned_bytes: i64,
    /// Which Main folders hold the copies or, for a file with no copy in one, its other name; and
    /// for how many files.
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
        self.named_main_bytes += o.named_main_bytes;
        self.inside += o.inside;
        self.twins += o.twins;
        self.twin_bytes += o.twin_bytes;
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
    /// Every file has a copy or another name of itself in a Main folder, and some only the name.
    WholeNamed,
    /// Some files are kept outside this folder too, some only in it.
    Partly,
    /// Nothing in it exists anywhere else; a file can be in it more than once.
    Only,
    /// Every file has a copy outside this folder, but not every one in a Main folder: to decide.
    Copies,
    /// Files not checked yet stand in the way of any claim.
    Unchecked,
    /// Everything that was in it waits in the Safe Bin.
    Binned,
    Empty,
}

impl Mark {
    /// Everything in the folder is in a Main folder too, as copies or as second names.
    pub fn is_copy(self) -> bool {
        matches!(self, Mark::Whole | Mark::WholeNamed)
    }

    pub fn word(self) -> &'static str {
        match self {
            Mark::Main => "main",
            Mark::InMain => "in_main",
            Mark::HoldsMain => "holds_main",
            Mark::Whole => "whole",
            Mark::WholeNamed => "whole_named",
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
    /// Only the changed folders were counted, the rest is from an earlier roll-up.
    pub part: bool,
    /// The Main folders' paths; a mark's number is a place in this list.
    pub mains: Vec<Vec<u8>>,
    main_dirs: Vec<Option<i64>>,
    /// For a folder that is a Main folder or inside one: which one.
    main_of: HashMap<i64, u32>,
    holds_main: HashSet<i64>,
    /// Those that hold a Main folder this scope may show: the rest are said to nobody but the
    /// owner (`shown_mark`).
    holds_shown: HashSet<i64>,
    parent: HashMap<i64, i64>,
    in_scope: HashMap<i64, bool>,
    /// What each folder holds directly, and what else the next count can go on from.
    own: HashMap<i64, Count>,
    within: Within,
    binned_files: HashSet<i64>,
    binned_below: HashSet<i64>,
    /// Single files at a hidden prefix: left out of every count, as what is in a hidden folder.
    hidden_files: HashSet<i64>,
    seq: Seq,
}

/// How far the notes of changed folders (`mark_log`) were when a roll-up was counted, and which
/// index file they are in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seq {
    n: i64,
    made: Vec<u8>,
}

impl Rollup {
    pub fn count(&self, dir: i64) -> Count {
        self.counts.get(&dir).cloned().unwrap_or_default()
    }

    pub fn parent_of(&self, dir: i64) -> Option<i64> {
        self.parent.get(&dir).copied().filter(|p| *p != 0)
    }

    /// Whether a file of the folder `dir` is in the Safe Bin, by itself or with a folder.
    pub fn binned(&self, file: i64, dir: i64) -> bool {
        self.binned_files.contains(&file) || self.binned_below.contains(&dir)
    }

    pub fn visible(&self, dir: i64) -> bool {
        self.in_scope.get(&dir).copied().unwrap_or(false)
    }

    /// Whether a file of the folder `dir` is in the counts at all: in scope and not hidden.
    pub fn counts_file(&self, file: i64, dir: i64) -> bool {
        self.visible(dir) && !self.hidden_files.contains(&file)
    }

    pub fn main_index(&self, dir: i64) -> Option<u32> {
        self.main_of.get(&dir).copied()
    }

    pub fn main_dir(&self, i: u32) -> Option<i64> {
        self.main_dirs.get(i as usize).copied().flatten()
    }

    /// The mark that every rule goes by: a folder that holds any Main folder is never a copy.
    pub fn mark(&self, dir: i64) -> Mark {
        self.mark_by(dir, &self.holds_main)
    }

    /// The mark as a person who is not the owner is told it: a Main folder they may not see
    /// says nothing, not even that a folder of theirs holds one.
    pub fn shown_mark(&self, dir: i64) -> Mark {
        self.mark_by(dir, &self.holds_shown)
    }

    fn mark_by(&self, dir: i64, holds_main: &HashSet<i64>) -> Mark {
        if let Some(i) = self.main_of.get(&dir) {
            return if self.main_dirs[*i as usize] == Some(dir) {
                Mark::Main
            } else {
                Mark::InMain
            };
        }
        if holds_main.contains(&dir) {
            return Mark::HoldsMain;
        }
        let c = self.count(dir);
        // Copies of each other inside this folder are not kept elsewhere: they are only here.
        let (here, kept) = (c.only + c.twins, c.copies - c.twins);
        if c.files == 0 {
            return if c.binned > 0 {
                Mark::Binned
            } else {
                Mark::Empty
            };
        }
        if c.unchecked == 0 && c.in_main == c.files {
            Mark::Whole
        } else if c.unchecked == 0 && c.in_main + c.named_main == c.files {
            Mark::WholeNamed
        } else if c.unchecked == 0 && here == c.files {
            Mark::Only
        } else if here > 0 && kept > 0 {
            Mark::Partly
        } else if c.unchecked == 0 && kept == c.files {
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

    /// Every file is kept elsewhere too, but not every one in a Main folder: it waits for a
    /// decision, whether copies or second names join it to the other folder. A name inside this
    /// very folder is no reason (snapshots of one folder that share their files): it goes too.
    /// `mark`: the folder's mark as the reader is told it.
    pub fn undecided(&self, dir: i64, mark: Mark) -> bool {
        match mark {
            Mark::Copies => true,
            Mark::Only | Mark::Partly => {
                let c = self.count(dir);
                c.unchecked == 0 && c.only == c.names && c.inside == 0
            }
            _ => false,
        }
    }

    /// The highest folder, from this one up, that is a whole copy: where a move should start.
    /// `owner`: by the mark the owner is told, otherwise by `shown_mark`.
    pub fn top_of_copy(&self, dir: i64, owner: bool) -> Option<i64> {
        let mark = |d| {
            if owner {
                self.mark(d)
            } else {
                self.shown_mark(d)
            }
        };
        let mut best = None;
        let mut at = Some(dir);
        while let Some(d) = at {
            if mark(d).is_copy() {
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
        self.json_by(dir, Rollup::mark)
    }

    /// The same for a person who is not the owner (`shown_mark`).
    pub fn shown_json(&self, dir: i64) -> Value {
        self.json_by(dir, Rollup::shown_mark)
    }

    fn json_by(&self, dir: i64, mark_of: fn(&Rollup, i64) -> Mark) -> Value {
        let c = self.count(dir);
        let mark = mark_of(self, dir);
        let chief = self.chief_main(dir);
        let main_path = |i: u32| self.mains.get(i as usize).map(|p| db::lossy(p));
        let whole_of = if mark.is_copy() {
            match c.mains.len() {
                1 => chief.and_then(|(i, _)| main_path(i)),
                _ => None,
            }
        } else {
            None
        };
        let parent_whole = self
            .parent_of(dir)
            .is_some_and(|p| mark_of(self, p).is_copy());
        // Would removing this folder lose nothing, and why: every file has a real copy, or
        // another name of itself, outside this folder. Both facts stay visible (file 15 F3).
        let no_loss = if c.files > 0 && c.unchecked == 0 && c.only == c.names && c.inside == 0 {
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
            "partOfCopy": parent_whole && mark.is_copy(),
            "names": c.names, "namesBytes": c.names_bytes, "namedMain": c.named_main,
            "namedMainBytes": c.named_main_bytes, "undecided": self.undecided(dir, mark), "inside": c.inside,
            "twins": c.twins, "twinBytes": c.twin_bytes,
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
    count_from(conn, root_id, mains, scope, None)
}

/// More files than this in the folders to count again, and all is counted: that is as fast.
const MOST_AGAIN: usize = 40_000;

/// Counts from an earlier roll-up of the same Main folders and scope: the folders as they are
/// now, and only the files whose marks can be other ones. What one person may see is worked out
/// from the folders each time, as for a whole count.
fn count_from(
    conn: &Connection,
    root_id: i64,
    mains: &[Vec<u8>],
    scope: &Scope,
    before: Option<&Rollup>,
) -> Result<Rollup> {
    // One snapshot: the notes and the rows they are about. The caller's own when it has one.
    // It only reads, so it takes no write lock.
    let _one = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let (mut now, dirs) = shape(conn, root_id, mains, scope)?;
    let again = match before {
        Some(b) => count_again(conn, b, &now)?,
        None => None,
    };
    now.part = again.is_some();
    (now.own, now.within) = match (again, before) {
        (Some(again), Some(b)) => {
            let (mut own, mut within) = (b.own.clone(), b.within.clone());
            own.retain(|d, _| !again.contains(d) && now.parent.contains_key(d));
            within.retain(|d, _| !again.contains(d) && now.parent.contains_key(d));
            let new = own_counts(conn, &now, Some(&again))?;
            own.extend(new.0);
            within.extend(new.1);
            (own, within)
        }
        _ => own_counts(conn, &now, None)?,
    };
    let mut inside: HashMap<i64, Inside> = HashMap::new();
    for (top, more) in now.within.values().flatten() {
        inside.entry(*top).or_default().add(more);
    }

    // Up the tree, the deepest folders first.
    let mut counts: HashMap<i64, Count> = HashMap::with_capacity(dirs.len());
    for (id, up, _) in dirs.iter().rev() {
        let mine = {
            let c = counts.entry(*id).or_default();
            if let Some(own) = now.own.get(id) {
                c.add(own);
            }
            if let Some(i) = inside.get(id) {
                c.inside += i.files;
                c.twins += i.twins;
                c.twin_bytes += i.twin_bytes;
            }
            c.mains.sort_unstable();
            c.clone()
        };
        if *up != 0 {
            counts.entry(*up).or_default().add(&mine);
        }
    }
    counts.retain(|k, _| now.parent.contains_key(k));
    now.counts = counts;
    Ok(now)
}

/// The folders whose own files have to be counted again: those with changed rows or findings,
/// those that are now another folder's, hidden, in a Main folder or in the Safe Bin when they
/// were not, and those that hold a copy or another name of a file in one of these. None: count
/// everything.
fn count_again(conn: &Connection, before: &Rollup, now: &Rollup) -> Result<Option<HashSet<i64>>> {
    let whole: i64 = conn.query_row("SELECT whole FROM mark_seq", [], |r| r.get(0))?;
    if before.done != now.done
        || before.seq.made != now.seq.made
        || before.mains != now.mains
        || whole > before.seq.n
        || before.seq.n > now.seq.n
    {
        return Ok(None);
    }
    let mut first: HashSet<i64> = conn
        .prepare("SELECT dir FROM mark_log WHERE at>?1 UNION SELECT dir FROM changed_rows")?
        .query_map([before.seq.n], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for d in now.parent.keys() {
        if before.in_scope.get(d) != now.in_scope.get(d)
            || before.main_of.get(d) != now.main_of.get(d)
            || before.binned_below.contains(d) != now.binned_below.contains(d)
        {
            first.insert(*d);
        }
    }
    // A folder that is in another one now: how far up its files' copies are changed with it, for
    // all below it.
    let moved: Vec<i64> = now
        .parent
        .iter()
        .filter(|(d, up)| before.parent.get(d).is_some_and(|b| b != *up))
        .map(|(d, _)| *d)
        .collect();
    if !moved.is_empty() {
        let mut below: HashMap<i64, Vec<i64>> = HashMap::new();
        for (d, up) in &now.parent {
            below.entry(*up).or_default().push(*d);
        }
        let mut open = moved;
        while let Some(d) = open.pop() {
            first.insert(d);
            open.extend(below.get(&d).into_iter().flatten());
        }
    }
    // A folder that is gone: what had a copy in it has lost it.
    first.extend(before.parent.keys().filter(|d| !now.parent.contains_key(d)));
    {
        let mut dir_of = conn.prepare_cached("SELECT dir_id FROM files WHERE id=?1")?;
        for id in before
            .binned_files
            .symmetric_difference(&now.binned_files)
            .chain(before.hidden_files.symmetric_difference(&now.hidden_files))
        {
            first.extend(dir_of.query_row([id], |r| r.get::<_, i64>(0)).optional()?);
        }
    }
    // Their files, and where the copies and the other names of these are.
    let mut all = first.clone();
    let mut seen = 0usize;
    let mut files = conn.prepare_cached("SELECT id,nlink,dev,ino FROM files WHERE dir_id=?1")?;
    let mut copies = conn.prepare_cached(
        "SELECT o.group_id,f.dir_id FROM group_members m CROSS JOIN groups g ON g.id=m.group_id AND g.kind='file'
           CROSS JOIN group_members o ON o.group_id=g.id CROSS JOIN files f ON f.id=o.item_id
          WHERE m.item_id=?1",
    )?;
    let mut group_of =
        conn.prepare_cached("SELECT group_id FROM group_members WHERE item_id=?1")?;
    let mut names = conn.prepare_cached("SELECT dir_id FROM files WHERE dev=?1 AND ino=?2")?;
    let mut groups: HashSet<i64> = HashSet::new();
    for dir in &first {
        let mut rows = files.query([dir])?;
        while let Some(r) = rows.next()? {
            let (id, nlink): (i64, i64) = (r.get(0)?, r.get(1)?);
            seen += 1;
            // One look at each finding, however many of its copies are here.
            let known = group_of
                .query_map([id], |r| r.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            if known.iter().any(|g| !groups.contains(g)) {
                let mut out = copies.query([id])?;
                while let Some(o) = out.next()? {
                    seen += 1;
                    groups.insert(o.get(0)?);
                    all.insert(o.get(1)?);
                }
            }
            if nlink > 1 {
                let mut out = names.query([r.get::<_, i64>(2)?, r.get(3)?])?;
                while let Some(o) = out.next()? {
                    all.insert(o.get(0)?);
                }
            }
            if seen > MOST_AGAIN {
                return Ok(None);
            }
        }
    }
    let mut size = conn.prepare_cached("SELECT count(*) FROM files WHERE dir_id=?1")?;
    let mut n = 0usize;
    for dir in &all {
        n += size.query_row([dir], |r| r.get::<_, i64>(0))? as usize;
        if n > MOST_AGAIN {
            return Ok(None);
        }
    }
    Ok(Some(all))
}

type Dirs = Vec<(i64, i64, i64)>;

/// The folders of a roll-up, without any count: who may see which, the Main folders, what waits
/// in the Safe Bin. With the list of folders (id, parent, depth) from the top down.
fn shape(
    conn: &Connection,
    root_id: i64,
    mains: &[Vec<u8>],
    scope: &Scope,
) -> Result<(Rollup, Dirs)> {
    let seq = Seq {
        n: conn.query_row("SELECT n FROM mark_seq", [], |r| r.get(0))?,
        made: db::index_changes(conn)?.1,
    };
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
    let hidden_files: HashSet<i64> = conn
        .prepare("SELECT id FROM hidden_files")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    // The folders, from the top down.
    let mut dirs: Dirs = conn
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
    let mut holds_shown: HashSet<i64> = HashSet::new();
    for d in own_main.keys().filter(|d| in_scope.get(d) == Some(&true)) {
        let mut at = parent.get(d).copied().unwrap_or(0);
        while at != 0 && !main_of.contains_key(&at) && holds_shown.insert(at) {
            at = parent.get(&at).copied().unwrap_or(0);
        }
    }

    // What waits in the Safe Bin: whole folders, and single files.
    let (binned_dirs, binned_files) = mirror::in_bin_ids(conn, root_id)?;
    let mut binned_below: HashSet<i64> = HashSet::new();
    for (id, up, _) in &dirs {
        if binned_dirs.contains(id) || binned_below.contains(up) {
            binned_below.insert(*id);
        }
    }

    Ok((
        Rollup {
            done,
            counts: HashMap::new(),
            part: false,
            mains: mains.to_vec(),
            main_dirs,
            main_of,
            holds_main,
            holds_shown,
            parent,
            in_scope,
            own: HashMap::new(),
            within: HashMap::new(),
            binned_files,
            binned_below,
            hidden_files,
            seq,
        },
        dirs,
    ))
}

/// Files whose copies and names are all inside one folder; of these, the ones with a real copy.
#[derive(Debug, Clone, Copy, Default)]
struct Inside {
    files: i64,
    twins: i64,
    twin_bytes: i64,
}

impl Inside {
    fn add(&mut self, o: &Inside) {
        self.files += o.files;
        self.twins += o.twins;
        self.twin_bytes += o.twin_bytes;
    }
}

/// For the files each folder holds directly: from which folder up all their copies and names are
/// inside, and how many files these are.
type Within = HashMap<i64, Vec<(i64, Inside)>>;

/// The folders from the top down to `dir`.
fn line_of(parent: &HashMap<i64, i64>, dir: i64) -> Vec<i64> {
    let mut line = vec![dir];
    let mut at = dir;
    while let Some(up) = parent.get(&at).copied().filter(|p| *p != 0) {
        line.push(up);
        at = up;
    }
    line.reverse();
    line
}

/// The deepest folder that holds both, for two folders in one tree.
fn above_both(parent: &HashMap<i64, i64>, a: i64, b: i64) -> i64 {
    if a == b {
        return a;
    }
    line_of(parent, a)
        .into_iter()
        .zip(line_of(parent, b))
        .take_while(|(x, y)| x == y)
        .last()
        .map_or(0, |(x, _)| x)
}

/// What each of these folders holds directly, or every folder; and how far up the copies and
/// names of these files are all inside.
fn own_counts(
    conn: &Connection,
    roll: &Rollup,
    only: Option<&HashSet<i64>>,
) -> Result<(HashMap<i64, Count>, Within)> {
    let (done, in_scope, main_of) = (roll.done, &roll.in_scope, &roll.main_of);
    let (binned_files, binned_below) = (&roll.binned_files, &roll.binned_below);
    // `count_dirs`: these folders. `count_files`: their files, all copies of these and all names.
    let (which, which_copies, which_dirs) = match only {
        None => ("", "", ""),
        Some(dirs) => {
            conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS count_dirs(id INTEGER PRIMARY KEY);
                 CREATE TEMP TABLE IF NOT EXISTS count_files(id INTEGER PRIMARY KEY);
                 DELETE FROM count_dirs; DELETE FROM count_files;",
            )?;
            let mut add = conn.prepare_cached("INSERT INTO count_dirs VALUES(?1)")?;
            for d in dirs {
                add.execute([d])?;
            }
            conn.execute_batch(
                "INSERT INTO count_files SELECT f.id FROM count_dirs d CROSS JOIN files f ON f.dir_id=d.id;
                 INSERT OR IGNORE INTO count_files SELECT o.id FROM count_dirs d
                   CROSS JOIN files f ON f.dir_id=d.id AND f.nlink>1
                   CROSS JOIN files o ON o.dev=f.dev AND o.ino=f.ino;
                 INSERT OR IGNORE INTO count_files SELECT o.item_id FROM
                   (SELECT DISTINCT m.group_id AS g FROM count_dirs d CROSS JOIN files f ON f.dir_id=d.id
                     CROSS JOIN group_members m ON m.item_id=f.id) t
                   CROSS JOIN groups g ON g.id=t.g AND g.kind='file'
                   CROSS JOIN group_members o ON o.group_id=g.id;",
            )?;
            (
                " AND id IN (SELECT id FROM count_files)",
                " AND m.item_id IN (SELECT id FROM count_files)",
                " AND dir_id IN (SELECT id FROM count_dirs)",
            )
        }
    };

    let mut files: HashMap<i64, FileRow> = HashMap::new();
    let off = crate::scan::owed::off_known(conn, done, None, |file, dir| {
        Ok(roll.counts_file(file, dir) && !roll.binned(file, dir))
    })?;
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT id,dir_id,size,status,generation,nlink,dev,ino FROM shown_files
              WHERE generation>=?1 AND status<>'gone' AND size>0{which}"
        ))?;
        let mut rows = stmt.query([done])?;
        while let Some(r) = rows.next()? {
            let dir: i64 = r.get(1)?;
            if !in_scope.get(&dir).copied().unwrap_or(false) {
                continue;
            }
            let status: String = r.get(3)?;
            let generation: i64 = r.get(4)?;
            let id: i64 = r.get(0)?;
            if roll.hidden_files.contains(&id) {
                continue;
            }
            let known = status == "ok" || (status == "off" && off.contains_key(&id));
            files.insert(
                id,
                FileRow {
                    dir,
                    size: r.get(2)?,
                    ok: known && generation <= done,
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
    // In one order, as the copies below.
    for names in names_of.values_mut() {
        names.sort_unstable();
    }

    // Each file's copies, by finding.
    let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut group_of: HashMap<i64, i64> = HashMap::new();
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT m.group_id,m.item_id FROM group_members m JOIN shown_groups g ON g.id=m.group_id WHERE g.kind='file'{which_copies}"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let (g, item): (i64, i64) = (r.get(0)?, r.get(1)?);
            if files.contains_key(&item) {
                groups.entry(g).or_default().push(item);
                group_of.insert(item, g);
            }
        }
    }
    for (item, g) in &off {
        if let Some(g) = g
            && files.contains_key(item)
        {
            groups.entry(*g).or_default().push(*item);
            group_of.insert(*item, *g);
        }
    }
    // In one order whatever came first: the Main folder that is named goes by it.
    for members in groups.values_mut() {
        members.sort_unstable();
    }

    // The deepest folder that holds every member of a finding, and every name of a file. Each two
    // folders are looked up once: the files of a folder have their copies in the same few.
    let mut known: HashMap<(i64, i64), i64> = HashMap::new();
    let mut both = |a: i64, b: i64| {
        if a == b {
            return a;
        }
        *known
            .entry((a.min(b), a.max(b)))
            .or_insert_with(|| above_both(&roll.parent, a, b))
    };
    let mut deepest = |members: &[i64]| {
        members
            .iter()
            .map(|m| (m, &files[m]))
            .filter(|(m, f)| f.ok && !binned(**m, f))
            .map(|(_, f)| f.dir)
            .reduce(&mut both)
    };
    let top_of_group: HashMap<i64, i64> = groups
        .iter()
        .filter_map(|(g, m)| Some((*g, deepest(m)?)))
        .collect();
    let top_of_names: HashMap<(i64, i64), i64> = names_of
        .iter()
        .filter_map(|(k, m)| Some((*k, deepest(m)?)))
        .collect();
    let mut within: Within = HashMap::new();

    let mut own: HashMap<i64, Count> = HashMap::new();
    // The empty files, counted apart so that every screen gives the same number of files.
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT id,dir_id FROM files WHERE generation>=?1 AND status<>'gone' AND size=0{which_dirs}"
        ))?;
        let mut rows = stmt.query([done])?;
        while let Some(r) = rows.next()? {
            let (id, dir): (i64, i64) = (r.get(0)?, r.get(1)?);
            if in_scope.get(&dir).copied().unwrap_or(false)
                && !roll.hidden_files.contains(&id)
                && !binned_files.contains(&id)
                && !binned_below.contains(&dir)
            {
                own.entry(dir).or_default().empty += 1;
            }
        }
    }
    for (id, f) in &files {
        if only.is_some_and(|o| !o.contains(&f.dir)) {
            continue;
        }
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
        let mut named_in_main: Option<u32> = None;
        for other in names_of.get(&(f.dev, f.ino)).into_iter().flatten() {
            let o = &files[other];
            if other == id || binned(*other, o) {
                continue;
            }
            named = true;
            if let Some(m) = main_of.get(&o.dir)
                && main_of.get(&f.dir) != Some(m)
            {
                named_in_main = Some(*m);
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
        if copy || named {
            let tops = [
                group_of.get(id).and_then(|g| top_of_group.get(g)),
                top_of_names.get(&(f.dev, f.ino)).filter(|_| f.nlink > 1),
            ];
            // Each of the two holds this file's own folder already.
            let top = tops
                .into_iter()
                .flatten()
                .copied()
                .reduce(&mut both)
                .unwrap_or(f.dir);
            let one = Inside {
                files: 1,
                twins: copy as i64,
                twin_bytes: if copy { f.size } else { 0 },
            };
            add_top(within.entry(f.dir).or_default(), top, one);
        }
        if let (None, Some(m)) = (main, named_in_main) {
            c.named_main += 1;
            c.named_main_bytes += f.size;
            add_main(&mut c.mains, m, 1);
        }
        if let Some(m) = main {
            c.in_main += 1;
            c.in_main_bytes += f.size;
            add_main(&mut c.mains, m, 1);
        }
    }

    Ok((own, within))
}

fn add_top(list: &mut Vec<(i64, Inside)>, top: i64, one: Inside) {
    match list.iter_mut().find(|(t, _)| *t == top) {
        Some(x) => x.1.add(&one),
        None => list.push((top, one)),
    }
}

// ---- Kept for a while: counting a large tree takes a moment ----

type Key = (String, Vec<Vec<u8>>, Scope, String);
static KEPT: Mutex<Vec<(Key, Arc<Rollup>)>> = Mutex::new(Vec::new());

/// A short text that changes whenever the roll-up could. What counts as in the Safe Bin goes by
/// the disk too (`mirror::in_bin_kept`): a new thing at a binned path is not the binned one.
fn stamp(conn: &Connection, root_id: i64) -> Result<String> {
    let root: String = conn.query_row("SELECT path FROM roots WHERE id=?1", [root_id], |r| {
        r.get(0)
    })?;
    let paths = mirror::in_bin_kept(conn, std::path::Path::new(&root))?.stamp;
    let (done, groups, top, bin, version): (i64, i64, i64, String, String) = conn.query_row(
        "SELECT (SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1),
                (SELECT count(*) FROM groups), (SELECT coalesce(max(id),0) FROM groups),
                (SELECT count(*)||'-'||coalesce(max(moved_at),0)||'-'||coalesce(max(put_back_at),0) FROM bin_items),
                coalesce((SELECT value FROM settings WHERE key='shield_version'),'0')",
        [root_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    Ok(format!("{done}/{groups}/{top}/{bin}/{version}/{paths}"))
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
    // The newest one of the same Main folders and scope, to go on from.
    let before = KEPT
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(k, _)| (&k.0, &k.1, &k.2) == (&key.0, &key.1, &key.2))
        .map(|(_, r)| r.clone());
    let r = Arc::new(count_from(conn, root_id, &mains, scope, before.as_deref())?);
    // Never one with changes that can still be undone: the notes of them would go too.
    if !conn.is_autocommit()
        && conn.transaction_state(Some("main"))? == rusqlite::TransactionState::Write
    {
        return Ok(r);
    }
    let mut kept = KEPT.lock().unwrap();
    kept.retain(|(k, _)| (&k.0, &k.1, &k.2) != (&key.0, &key.1, &key.2));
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

/// The files that have a copy or another name in a Main folder, and their bytes.
fn in_mains(c: &Count) -> (i64, i64) {
    (
        c.in_main + c.named_main,
        c.in_main_bytes + c.named_main_bytes,
    )
}

/// What setting (or unsetting) a Main folder would change: the highest folders whose mark changes,
/// by the marks the owner is told, or anyone else (`shown_mark`).
pub fn changes(
    before: &Rollup,
    after: &Rollup,
    most: usize,
    owner: bool,
) -> Vec<(i64, Mark, Mark)> {
    let mark = |roll: &Rollup, d: i64| {
        if owner {
            roll.mark(d)
        } else {
            roll.shown_mark(d)
        }
    };
    let mut changed: Vec<(i64, Mark, Mark)> = Vec::new();
    let mut ids: Vec<&i64> = after.counts.keys().collect();
    ids.sort();
    let changed_set: HashSet<i64> = ids
        .iter()
        .filter(|d| {
            mark(before, ***d) != mark(after, ***d)
                || in_mains(&before.count(***d)).0 != in_mains(&after.count(***d)).0
        })
        .map(|d| **d)
        .collect();
    for d in &changed_set {
        // Only the highest folder of a changed branch with the same change.
        let (b, a) = (mark(before, *d), mark(after, *d));
        let up = after.parent_of(*d);
        if up.is_some_and(|p| {
            changed_set.contains(&p) && mark(before, p) == b && mark(after, p) == a
        }) {
            continue;
        }
        if !after.visible(*d) {
            continue;
        }
        changed.push((*d, b, a));
    }
    // Bigger changes first.
    changed.sort_by_key(|(d, _, _)| {
        -(in_mains(&after.count(*d)).1 - in_mains(&before.count(*d)).1).abs()
    });
    changed.truncate(most);
    changed
}
