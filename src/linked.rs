//! Linked folders (backlog 17, item 1a): the folders that share files with one folder, by second
//! names (the same file under another name) and by copies. It only reads the index.
//!
//! What is counted. Every file with content of the folder, however deep, that was checked and
//! does not wait in the Safe Bin; it counts once for each linked folder. When one of its other
//! names is in the linked folder it counts there as a second name, else as a copy. What this
//! person may not see, what is hidden and what waits in the Safe Bin never counts, on either
//! side (the roll-up's own rules).
//!
//! At which level a linked folder is named. Never the top folder, the folder itself, one inside
//! it or one above it. So everything outside falls into branches: the highest folders that may
//! be named. From the top of a branch down:
//! - Files that lie directly in the folder are its largest part: this folder is named.
//! - One folder in it holds every shared file of it: it is that one (and the others in it that
//!   hold some of the same files are looked at on their own).
//! - The folders in it hold the same files again (half or more of the second largest part is in
//!   another part too): they are several copies that only lie side by side, as the copies of one
//!   drive by date. Each is looked at on its own.
//! - Else its folders are the parts of one folder, which is named: Backup 2020/A with
//!   Backup 2020/B is Backup 2020.

use crate::rollup::Rollup;
use crate::scan::owed;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashMap, HashSet};

/// At most this many rows are looked at for one folder; then the answer says "counted so far".
pub const MOST_ROWS: usize = 200_000;
/// At most this many linked folders are named.
pub const MOST_FOLDERS: usize = 5;

/// One folder that shares files with the folder asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub dir: i64,
    /// Files shared as second names, and as copies only.
    pub names: i64,
    pub copies: i64,
}

impl Link {
    pub fn shared(&self) -> i64 {
        self.names + self.copies
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Links {
    /// Most shared files first; then the most second names; then the lower folder number.
    pub list: Vec<Link>,
    /// It stopped at the most rows: the counts are of what was read so far.
    pub partial: bool,
}

/// The shared files of a folder, by their number in order, and whether by a second name.
type Files = Vec<(u32, bool)>;

/// Two lists as one; a file in both is a second name when it is one in either.
fn joined(a: &Files, b: &Files) -> Files {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push((a[i].0, a[i].1 || b[j].1));
                i += 1;
                j += 1;
            }
        }
    }
    out.extend(&a[i..]);
    out.extend(&b[j..]);
    out
}

/// The folders where the members of one finding are, with a file of each: the first, and
/// whether another file than that one is there too.
type Places = Vec<(i64, (i64, i64), bool)>;

struct Reader<'c> {
    conn: &'c Connection,
    roll: &'c Rollup,
    /// Single files the owner hid, which the folders' own marks do not say.
    hidden: &'c HashSet<i64>,
    off: HashMap<i64, Option<i64>>,
    inside: HashSet<i64>,
    /// Rows that may still be looked at.
    left: usize,
    places: HashMap<i64, Places>,
}

impl Reader<'_> {
    /// Another file of a finding, or another name: in view, and outside the folder.
    fn counts(&self, file: i64, dir: i64) -> bool {
        !self.inside.contains(&dir) && self.in_view(file, dir)
    }

    fn in_view(&self, file: i64, dir: i64) -> bool {
        self.roll.visible(dir) && !self.roll.binned(file, dir) && !self.hidden.contains(&file)
    }

    /// One row or one place more; false when there may be no more.
    fn take(&mut self) -> bool {
        let more = self.left > 0;
        self.left = self.left.saturating_sub(1);
        more
    }

    /// Where the files of finding `group` are, read once; None when that is too many rows.
    fn places(&mut self, group: i64) -> Result<Option<Places>> {
        if let Some(known) = self.places.get(&group) {
            return Ok(Some(known.clone()));
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT f.id,f.dir_id,f.dev,f.ino,g.id IN (SELECT id FROM groups_off) FROM groups g
               CROSS JOIN group_members m ON m.group_id=g.id CROSS JOIN files f ON f.id=m.item_id
              WHERE g.id=?1 AND f.status='ok' AND f.generation=?2 AND f.size>0",
        )?;
        let mut rows = stmt.query(params![group, self.roll.done])?;
        let mut found: BTreeMap<i64, ((i64, i64), bool)> = BTreeMap::new();
        while let Some(r) = rows.next()? {
            if !self.take() {
                return Ok(None);
            }
            let (id, dir): (i64, i64) = (r.get(0)?, r.get(1)?);
            let is = (r.get(2)?, r.get(3)?);
            if (r.get(4)? && !self.off.contains_key(&id)) || !self.counts(id, dir) {
                continue;
            }
            let at = found.entry(dir).or_insert((is, false));
            at.1 |= at.0 != is;
        }
        let list: Places = found
            .into_iter()
            .map(|(d, (is, two))| (d, is, two))
            .collect();
        self.places.insert(group, list.clone());
        Ok(Some(list))
    }
}

/// The folders that share files with `dir`. `hidden`: single files that are hidden. `most`:
/// how many rows may be looked at.
pub fn find(
    conn: &Connection,
    roll: &Rollup,
    dir: i64,
    hidden: &HashSet<i64>,
    most: usize,
) -> Result<Links> {
    // The folder and all above it: none of these is ever named.
    let mut above = HashSet::new();
    let mut at = Some(dir);
    while let Some(d) = at {
        above.insert(d);
        at = roll.parent_of(d);
    }
    // Nothing lies outside the top folder.
    if above.len() == 1 {
        return Ok(Links::default());
    }
    let dirs: Vec<i64> = conn
        .prepare_cached(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id
               WHERE d.generation>=?2) SELECT id FROM b ORDER BY id",
        )?
        .query_map([dir, roll.done], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut to = Reader {
        conn,
        roll,
        hidden,
        off: owed::off_known(conn, roll.done, None, |f, d| {
            Ok(roll.visible(d) && !roll.binned(f, d) && !hidden.contains(&f))
        })?,
        inside: dirs.iter().copied().collect(),
        left: most,
        places: HashMap::new(),
    };

    // Which folders outside hold each file of this one.
    let mut own: BTreeMap<i64, Files> = BTreeMap::new();
    let partial = read(&mut to, &dirs, &mut own)?;

    // All folders above those, up to the top of each branch, with what is in them.
    let mut below: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut tops: Vec<i64> = Vec::new();
    let mut known: HashSet<i64> = HashSet::new();
    for d in own.keys() {
        let mut at = *d;
        // Files that lie in a folder above this one are in no folder that may be named.
        if above.contains(&at) {
            continue;
        }
        while known.insert(at) {
            match roll
                .parent_of(at)
                .filter(|p| !above.contains(p) && roll.parent_of(*p).is_some() && roll.visible(*p))
            {
                Some(p) => {
                    below.entry(p).or_default().push(at);
                    at = p;
                }
                None => {
                    tops.push(at);
                    break;
                }
            }
        }
    }
    let mut list = Vec::new();
    for top in tops {
        let whole = sum(top, &own, &below);
        name(&whole, &own, &mut list);
    }
    list.sort_by_key(|l| (-l.shared(), -l.names, l.dir));
    list.truncate(MOST_FOLDERS);
    Ok(Links { list, partial })
}

/// Reads the files of `dirs`, and notes for each folder outside which of them it holds. True
/// when it stopped at the most rows.
fn read(to: &mut Reader, dirs: &[i64], own: &mut BTreeMap<i64, Files>) -> Result<bool> {
    let conn = to.conn;
    let mut files = conn.prepare_cached(
        "SELECT id,nlink,dev,ino FROM files WHERE dir_id=?1 AND status='ok' AND generation=?2 AND size>0 ORDER BY id",
    )?;
    let mut group_of = conn.prepare_cached(
        "SELECT g.id,g.id IN (SELECT id FROM groups_off) FROM group_members m JOIN groups g ON g.id=m.group_id
          WHERE m.item_id=?1 AND g.kind='file'",
    )?;
    let mut names = conn.prepare_cached(
        "SELECT id,dir_id FROM files WHERE dev=?1 AND ino=?2 AND status='ok' AND generation=?3",
    )?;
    let mut n = 0u32;
    for d in dirs.iter().filter(|d| to.roll.visible(**d)) {
        let mut rows = files.query([*d, to.roll.done])?;
        while let Some(r) = rows.next()? {
            if !to.take() {
                return Ok(true);
            }
            let id: i64 = r.get(0)?;
            if !to.in_view(id, *d) {
                continue;
            }
            let is: (i64, i64) = (r.get(2)?, r.get(3)?);
            let mut here: BTreeMap<i64, bool> = BTreeMap::new();
            if r.get::<_, i64>(1)? > 1 {
                let mut others = names.query([is.0, is.1, to.roll.done])?;
                while let Some(o) = others.next()? {
                    if !to.take() {
                        return Ok(true);
                    }
                    let (other, odir): (i64, i64) = (o.get(0)?, o.get(1)?);
                    if to.counts(other, odir) {
                        here.insert(odir, true);
                    }
                }
            }
            let group: Option<(i64, bool)> = group_of
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            // A finding that is off the pages holds for the files that this person knows it of.
            if let Some((g, is_off)) = group
                && (!is_off || to.off.contains_key(&id))
            {
                let Some(places) = to.places(g)? else {
                    return Ok(true);
                };
                for (odir, first, two) in places {
                    if !to.take() {
                        return Ok(true);
                    }
                    if two || first != is {
                        here.entry(odir).or_insert(false);
                    }
                }
            }
            if !here.is_empty() {
                for (odir, named) in here {
                    own.entry(odir).or_default().push((n, named));
                }
                n += 1;
            }
        }
    }
    Ok(false)
}

/// A folder of a branch: every shared file in it, and the folders in it that hold some.
struct Node {
    dir: i64,
    files: Files,
    kids: Vec<Node>,
}

fn sum(dir: i64, own: &BTreeMap<i64, Files>, below: &BTreeMap<i64, Vec<i64>>) -> Node {
    let mut ids = below.get(&dir).cloned().unwrap_or_default();
    ids.sort_unstable();
    let kids: Vec<Node> = ids.into_iter().map(|k| sum(k, own, below)).collect();
    let mut files = own.get(&dir).cloned().unwrap_or_default();
    for k in &kids {
        files = joined(&files, &k.files);
    }
    Node { dir, files, kids }
}

/// The level rule (see the top of this file).
fn name(node: &Node, own: &BTreeMap<i64, Files>, out: &mut Vec<Link>) {
    let none = Files::new();
    let direct = own.get(&node.dir).unwrap_or(&none);
    let mut parts: Vec<&Files> = node.kids.iter().map(|k| &k.files).collect();
    let largest = parts.iter().map(|p| p.len()).max().unwrap_or(0);
    let apart = direct.len() < largest
        && (largest == node.files.len() || {
            parts.push(direct);
            parts.sort_by_key(|p| std::cmp::Reverse(p.len()));
            let second: HashSet<u32> = parts[1].iter().map(|f| f.0).collect();
            let again: HashSet<u32> = parts
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != 1)
                .flat_map(|(_, p)| p.iter().map(|f| f.0))
                .filter(|f| second.contains(f))
                .collect();
            again.len() * 2 >= second.len()
        });
    if apart {
        for k in &node.kids {
            name(k, own, out);
        }
        return;
    }
    let names = node.files.iter().filter(|f| f.1).count() as i64;
    out.push(Link {
        dir: node.dir,
        names,
        copies: node.files.len() as i64 - names,
    });
}
