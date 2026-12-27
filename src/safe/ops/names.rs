//! Delete of files with more than one name (file 15 F6, which replaced ruling W(a); planning AI
//! and AJ). The names of one file are one copy:
//! - a name whose file keeps another name outside the Safe Bin and outside this delete goes to
//!   the Safe Bin as an ordinary item (a second name), never an only copy, and frees no space;
//! - when the delete takes every name of a file, it is one file, and the only-copy rule is asked
//!   of its content as for any file;
//! - a name the Archive's scan never saw cannot be checked, so the Plan is refused;
//! - under the lock, before the first move, every such file is as the Plan found it: the same
//!   link count, the same names inside the delete, and each other name still there and still
//!   the very same file (device and inode). Anything else refuses the whole run.
//!
//! Links are never followed; every name is found one name at a time from the top.

use super::things::{CHANGED_SINCE, hard_link_words, other_name};
use crate::access::Seen;
use crate::db::Paths;
use crate::paths::at_or_below;
use crate::safe::Refusal;
use crate::safe::disk::{Folder, Kind, Stat};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap, HashSet};

/// One file with more than one name at or below what a delete chooses, as the Plan found it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NamesFact {
    pub dev: i64,
    pub ino: i64,
    pub size: i64,
    /// Its link count on the disk at the Plan.
    pub nlink: i64,
    /// Hex of its names this delete takes (chosen, or inside a chosen folder), sorted.
    pub inside: Vec<String>,
    /// Hex of its names outside this delete and outside the Safe Bin, in sight of the person the
    /// Plan is for, found on the disk as this very file: they keep it.
    pub outside: Vec<String>,
}

impl NamesFact {
    /// Whether the file keeps another name: then each name this delete takes is a second name.
    pub fn keeps(&self) -> bool {
        !self.outside.is_empty()
    }

    pub fn inside_paths(&self) -> Vec<Vec<u8>> {
        self.inside
            .iter()
            .map(|h| hex::decode(h).unwrap_or_default())
            .collect()
    }

    /// The name that stands for the file when the delete takes every name of it (the first).
    pub fn first(&self) -> Vec<u8> {
        self.inside_paths().into_iter().next().unwrap_or_default()
    }
}

/// Every file with more than one name at or below the chosen things, on the disk now, by
/// device and inode: (link count, size, its names here, sorted).
type Linked = BTreeMap<(i64, i64), (i64, i64, Vec<Vec<u8>>)>;

pub(crate) fn linked_below(root: &Folder, chosen: &[Vec<u8>]) -> Linked {
    let mut out = Linked::new();
    for path in chosen {
        // A thing not there any more is the run's to say, item by item.
        if let Ok(found) = crate::safe::verify::find(root, path) {
            walk(&found.parent, &found.name, &found.stat, path, &mut out);
        }
    }
    for (_, _, names) in out.values_mut() {
        names.sort();
        names.dedup();
    }
    out
}

fn walk(parent: &Folder, name: &[u8], stat: &Stat, path: &[u8], out: &mut Linked) {
    match stat.kind {
        Kind::File if stat.nlink > 1 => {
            let e = out
                .entry((stat.dev, stat.ino))
                .or_insert((stat.nlink, stat.size, Vec::new()));
            e.0 = stat.nlink;
            e.2.push(path.to_vec());
        }
        Kind::Folder => {
            let Ok(dir) = parent.open(name) else { return };
            let Ok(mut names) = dir.names() else { return };
            names.sort();
            for child in names {
                if let Ok(st) = dir.stat(&child) {
                    walk(&dir, &child, &st, &crate::paths::join(path, &child), out);
                }
            }
        }
        _ => {}
    }
}

/// The Plan's record of names by device and inode, so each look is one read of a map.
pub(crate) fn by_inode(facts: &[NamesFact]) -> HashMap<(i64, i64), &NamesFact> {
    facts.iter().map(|f| ((f.dev, f.ino), f)).collect()
}

/// Whether a path holds a name TidyDrive keeps for itself (the Safe Bin, a part-file).
fn ours_on_the_way(path: &[u8]) -> bool {
    path.split(|b| *b == b'/').any(crate::places::ours)
}

/// The Plan's look (F6): every file with more than one name at or below `chosen`, with its
/// names inside this delete and the other names that keep it. A name the index does not know
/// (the scan never saw it) refuses the Plan with today's sentence: it cannot be checked again.
pub(crate) fn names_at_plan(
    conn: &Connection,
    root: &Folder,
    chosen: &[Vec<u8>],
    in_bin: &HashSet<Vec<u8>>,
    seen: &Seen,
) -> Result<Vec<NamesFact>> {
    let mut paths = Paths::default();
    let mut facts = Vec::new();
    let chosen_set: HashSet<Vec<u8>> = chosen.iter().cloned().collect();
    for ((dev, ino), (nlink, size, inside)) in linked_below(root, chosen) {
        let rows: Vec<(i64, Vec<u8>)> = conn
            .prepare_cached(
                "SELECT dir_id,name FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone' ORDER BY id",
            )?
            .query_map(params![dev, ino], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut outside: Vec<Vec<u8>> = Vec::new();
        let mut binned_paths = 0i64;
        for (dir, name) in rows {
            let p = paths.bytes(conn, dir, Some(&name))?;
            if inside.contains(&p) || crate::paths::at_or_below_one_of(&p, &chosen_set) {
                continue;
            }
            // A name in the Safe Bin does not keep the file (planning AJ).
            if in_bin.contains(&p) || ours_on_the_way(&p) {
                binned_paths += 1;
                continue;
            }
            // Only a name that is this very file on the disk now keeps it.
            let same = crate::safe::verify::find(root, &p)
                .is_ok_and(|f| f.stat.kind == Kind::File && (f.stat.dev, f.stat.ino) == (dev, ino));
            if same && !outside.contains(&p) {
                outside.push(p);
            }
        }
        let binned_items: i64 = conn.query_row(
            "SELECT count(*) FROM bin_items WHERE kind='file' AND dev=?1 AND ino=?2
               AND state IN ('in_bin','moving','putting_back')",
            params![dev, ino],
            |r| r.get(0),
        )?;
        let known = inside.len() as i64 + outside.len() as i64 + binned_paths.max(binned_items);
        if nlink > known {
            let first = &inside[0];
            let other = other_name(conn, &mut paths, dev, ino, first)?.filter(|p| seen.sees(p));
            // To anyone but the owner a name they may not see is not there: the file goes, or
            // stays, by the copies in their sight.
            if seen.is_owner() || other.is_some() {
                return Err(Refusal::new(hard_link_words(first, other.as_deref())).into());
            }
        }
        // A name out of the person's sight keeps nothing for them, and is not told of (T10).
        outside.retain(|p| seen.sees(p));
        outside.sort();
        facts.push(NamesFact {
            dev,
            ino,
            size,
            nlink,
            inside: inside.iter().map(hex::encode).collect(),
            outside: outside.iter().map(hex::encode).collect(),
        });
    }
    Ok(facts)
}

/// Under the lock, before the first move (F6 "checked again under the lock"): every file with
/// more than one name at or below what is chosen is as the Plan found it. A name made since the
/// Plan refuses the run with today's sentence (ruling X(1)); any other change, such as another
/// name gone or another file there now, with the one sentence of section Z.
pub(crate) fn names_as_planned(
    conn: &Connection,
    root: &Folder,
    chosen: &[Vec<u8>],
    facts: &[NamesFact],
    seen: &Seen,
) -> Result<()> {
    let now = linked_below(root, chosen);
    let by_inode = by_inode(facts);
    for ((dev, ino), (nlink, _, inside)) in &now {
        let Some(f) = by_inode.get(&(*dev, *ino)) else {
            let first = &inside[0];
            let other = other_name(conn, &mut Paths::default(), *dev, *ino, first)?
                .filter(|p| seen.sees(p));
            if !seen.is_owner() && other.is_none() {
                return Err(Refusal::new(CHANGED_SINCE).into());
            }
            return Err(Refusal::new(hard_link_words(first, other.as_deref())).into());
        };
        if *nlink != f.nlink || *inside != f.inside_paths() {
            return Err(Refusal::new(CHANGED_SINCE).into());
        }
    }
    for f in facts {
        if !now.contains_key(&(f.dev, f.ino)) {
            return Err(Refusal::new(CHANGED_SINCE).into());
        }
        for o in &f.outside {
            let p = hex::decode(o).unwrap_or_default();
            let same = crate::safe::verify::find(root, &p).is_ok_and(|found| {
                found.stat.kind == Kind::File && (found.stat.dev, found.stat.ino) == (f.dev, f.ino)
            });
            if !same {
                return Err(Refusal::new(CHANGED_SINCE).into());
            }
        }
    }
    Ok(())
}

/// At the move of one item of a delete (F6): every file with more than one name at or below it
/// is as the Plan found it (the same link count, no name the Plan did not know), and the other
/// names that keep it are still that very file. Why it stays, or None.
pub(crate) fn still_as_planned(
    root: &Folder,
    parent: &Folder,
    name: &[u8],
    stat: &Stat,
    path: &[u8],
    facts: &HashMap<(i64, i64), &NamesFact>,
) -> Option<String> {
    let mut here = Linked::new();
    walk(parent, name, stat, path, &mut here);
    for ((dev, ino), (nlink, _, names)) in here {
        let Some(f) = facts.get(&(dev, ino)) else {
            return Some("it has another name now, not two copies, so it stays".into());
        };
        let known = f.inside_paths();
        if nlink != f.nlink || names.iter().any(|n| !known.contains(n)) {
            return Some("its names changed since the Plan, so it stays".into());
        }
        for o in &f.outside {
            let p = hex::decode(o).unwrap_or_default();
            let same = crate::safe::verify::find(root, &p).is_ok_and(|found| {
                found.stat.kind == Kind::File && (found.stat.dev, found.stat.ino) == (dev, ino)
            });
            if !same {
                return Some("its other name is not the same file any more, so it stays".into());
            }
        }
    }
    None
}

/// Whether every name that keeps a file at or below `path` is still in the person's sight.
pub(crate) fn kept_in_sight(facts: &[NamesFact], path: &[u8], seen: &Seen) -> bool {
    let sees = |o: &String| hex::decode(o).is_ok_and(|p| seen.sees(&p));
    // Compared as the hex they are kept in, since each of many things asks this of all of them.
    let at = hex::encode(path);
    let here = |p: &String| {
        (p.strip_prefix(&at)).is_some_and(|rest| rest.is_empty() || rest.starts_with("2f"))
    };
    (facts.iter().filter(|f| f.inside.iter().any(here))).all(|f| f.outside.iter().all(sees))
}

/// The names of second names at or below `folder`: names this delete takes of files that keep
/// another name (they go with the folder and free no space), and further names of a file the
/// delete takes whole (counted once). Gives (second names, names counted again, their bytes).
pub(crate) fn in_folder(facts: &[NamesFact], folder: &[u8]) -> (i64, i64, i64) {
    let (mut seconds, mut again, mut bytes) = (0i64, 0i64, 0i64);
    for f in facts {
        let first = f.first();
        for p in f.inside_paths() {
            if !at_or_below(&p, folder) {
                continue;
            }
            if f.keeps() {
                seconds += 1;
                bytes += f.size;
            } else if p != first {
                again += 1;
                bytes += f.size;
            }
        }
    }
    (seconds, again, bytes)
}

/// The dialog's line (F6): how many are second names, and that they free no space.
pub(crate) fn words(n: i64) -> String {
    if n == 1 {
        "1 second name goes too: the file stays under its other name, so it frees no space."
            .to_string()
    } else {
        format!(
            "{} second names go too: the files stay under their other names, so they free no space.",
            n
        )
    }
}
