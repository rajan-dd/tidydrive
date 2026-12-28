//! Copy to Archive, the job's own list of the drive after it was made: only what is chosen stays
//! in it, and what was ticked but not found is named. After a restart the drive is listed again,
//! and what was done before is kept only of files that are still as they were.

use super::lists::{Lists, TICK_NOTHING, TICK_UNREAD};
use super::pick::{Chosen, is_below};
use super::*;
use crate::drives::scan::UNREAD;

/// Takes everything not chosen out of the list `rows` (10 B). These are rows of the job's own
/// list of the drive, never of the Archive's index. A folder that could not be read and that
/// may hold something ticked is part of the choice: without its row the copy would end as if
/// nothing was missing. What was ticked and not found goes to `lists`, so that it is named.
/// Returns how many files stay, and their size.
pub(super) fn keep_chosen(
    conn: &Connection,
    lists: &Lists,
    rows: i64,
    chosen: &Chosen,
) -> Result<(i64, i64)> {
    let all: Vec<(i64, Vec<u8>, i64, String)> = conn
        .prepare("SELECT n,rel,size,state FROM drive_files WHERE scan=?1")?
        .query_map([rows], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let (kept, not): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, rel, _, state)| {
        chosen.holds(rel) || (state == UNREAD && chosen.may_hold_below(rel))
    });
    let tx = db::begin_write(conn)?;
    for (n, ..) in &not {
        tx.execute(
            "DELETE FROM drive_files WHERE scan=?1 AND n=?2",
            params![rows, n],
        )?;
    }
    tx.commit()?;
    // On a share, folders passed by or not read are named already; a tick at or below one of
    // them is named with it.
    let left = lists.left.borrow();
    let found = (kept.iter().map(|(_, rel, ..)| rel.as_slice()))
        .chain(left.iter().map(|(rel, _)| rel.as_slice()));
    let mut ticks = Vec::new();
    for tick in chosen.ticks_without(found) {
        if left.iter().any(|(folder, _)| is_below(&tick, folder)) {
            continue;
        }
        let unread =
            (kept.iter()).any(|(_, rel, _, state)| state == UNREAD && is_below(&tick, rel));
        let why = if unread { TICK_UNREAD } else { TICK_NOTHING };
        ticks.push((tick, why.to_string()));
    }
    *lists.ticks.borrow_mut() = ticks;
    Ok((
        kept.len() as i64,
        kept.iter().map(|(_, _, size, _)| size).sum(),
    ))
}

/// What the end of a copy says of ticks that brought nothing.
pub(super) fn ticks_words(ticks: &[(Vec<u8>, String)]) -> String {
    let of = |why: &str| -> Vec<Vec<u8>> {
        (ticks.iter())
            .filter(|(_, w)| w == why)
            .map(|(t, _)| t.clone())
            .collect()
    };
    let mut said = String::new();
    let nothing = of(TICK_NOTHING);
    if !nothing.is_empty() {
        said.push_str(&format!(
            " Nothing to copy was found for {} you ticked: {}. {} may be empty, or not there any more.",
            count(nothing.len() as i64, "thing", "things"),
            crate::shares::first_names(&nothing),
            if nothing.len() == 1 { "It" } else { "They" },
        ));
    }
    let unread = of(TICK_UNREAD);
    if !unread.is_empty() {
        said.push_str(&format!(
            " {} you ticked {} in a folder that could not be read, so not copied: {}.",
            count(unread.len() as i64, "thing", "things"),
            if unread.len() == 1 { "is" } else { "are" },
            crate::shares::first_names(&unread),
        ));
    }
    said
}

/// One row of the job's list.
struct Row {
    n: i64,
    rel: Vec<u8>,
    size: i64,
    mtime_ns: i64,
    ctime_ns: Option<i64>,
    ino: Option<i64>,
    state: String,
    hash: Option<Vec<u8>>,
    archive: Option<Vec<u8>>,
    proved: bool,
}

fn rows_of(conn: &Connection, scan: i64) -> Result<Vec<Row>> {
    Ok(conn
        .prepare(
            "SELECT n,rel,size,mtime_ns,ctime_ns,ino,state,hash,archive,proved
               FROM drive_files WHERE scan=?1 ORDER BY n",
        )?
        .query_map([scan], |r| {
            Ok(Row {
                n: r.get(0)?,
                rel: r.get(1)?,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                ctime_ns: r.get(4)?,
                ino: r.get(5)?,
                state: r.get(6)?,
                hash: r.get(7)?,
                archive: r.get(8)?,
                proved: r.get(9)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

/// Where the list made again after a restart waits until it takes the old one's place: beside
/// the job's own list `own`, under a number no scan has.
pub(super) fn aside(own: i64) -> i64 {
    -own
}

/// Lets go of lists that waited when TidyDrive was stopped. One worker makes them, one at a time.
pub(super) fn drop_aside(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM drive_files WHERE scan<0", [])?;
    Ok(())
}

/// After a restart: the drive as it is listed now takes the place of the job's old list, all in
/// one step. A file done before ("copied" or "have") stays done only while its size, times and
/// inode are those of its turn. Where change times and inodes mean nothing (`by_times_alone`), a
/// change cannot be seen: the file keeps its number and its fingerprint as a hint, and is read
/// again. A changed file is a new row, so that what was written
/// down of the first one (the file it made, its second name) stays true.
/// And only while its copy in the Archive is still what it was (`Made::holds`): otherwise it is
/// done again, by reading. False when the job's Stop was pressed; the old list then stays.
pub(super) fn take_place(
    conn: &Connection,
    root: &Folder,
    id: i64,
    own: i64,
    by_times_alone: bool,
    mut stop: impl FnMut() -> Result<bool>,
) -> Result<bool> {
    let now = rows_of(conn, aside(own))?;
    let made = Made::of(conn, id)?;
    let mut old: HashMap<Vec<u8>, Row> = HashMap::new();
    // Rows that were done, and whose copy in the Archive is not there as it was.
    // With each: whether what is written down of the file still holds.
    let mut lost: Vec<(i64, bool)> = Vec::new();
    for (k, mut row) in rows_of(conn, own)?.into_iter().enumerate() {
        if k % 500 == 0 && stop()? {
            return Ok(false);
        }
        if matches!(row.state.as_str(), "copied" | "have") && !made.holds(conn, root, &row)? {
            lost.push((row.n, made.stands(conn, root, &row)?));
            // One the Archive had keeps its fingerprint as a hint: it is read before it is copied.
            if row.state == "copied" {
                row.hash = None;
            }
            row.state = "listed".into();
        }
        old.insert(row.rel.clone(), row);
    }
    // A number is never used twice in one job, also not one of a row that is gone.
    let mut next: i64 = conn.query_row(
        "SELECT 1 + max((SELECT coalesce(max(n),-1) FROM drive_files WHERE scan=?2),
                        (SELECT coalesce(max(n),-1) FROM drive_copy_links WHERE copy=?1),
                        (SELECT coalesce(max(n),-1) FROM drive_copy_made WHERE copy=?1))",
        params![id, own],
        |r| r.get(0),
    )?;
    next = next.max(1 + super::cut::last_number(conn, id)?);
    let tx = db::begin_write(conn)?;
    tx.execute("DELETE FROM drive_files WHERE scan=?1", [own])?;
    {
        let mut put = tx.prepare_cached(
            "INSERT INTO drive_files(scan,n,rel,size,mtime_ns,ctime_ns,ino,state,hash,archive,proved)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        )?;
        for mut r in now {
            let same = old.remove(&r.rel).filter(|o| {
                (o.size, o.mtime_ns) == (r.size, r.mtime_ns)
                    && (by_times_alone
                        || (o.ctime_ns.is_some()
                            && o.ino.is_some()
                            && (o.ctime_ns, o.ino) == (r.ctime_ns, r.ino)))
            });
            r.n = match &same {
                Some(o) => o.n,
                None => {
                    next += 1;
                    next - 1
                }
            };
            if let Some(o) = same
                && r.state == "listed"
            {
                if by_times_alone || !matches!(o.state.as_str(), "copied" | "have") {
                    r.hash = o.hash;
                } else {
                    (r.state, r.hash, r.archive, r.proved) = (o.state, o.hash, o.archive, o.proved);
                }
            }
            put.execute(params![
                own, r.n, r.rel, r.size, r.mtime_ns, r.ctime_ns, r.ino, r.state, r.hash, r.archive,
                r.proved
            ])?;
        }
    }
    // The record of a file that is not there as it was made says nothing any more, nor does that
    // of a second name that is gone; both are written anew when the file is done again.
    // A file whose change time alone is another (its rights were changed) keeps its record: if its
    // original is not in the list any more, it is found by that and not copied twice.
    for (n, stands) in &lost {
        if !stands {
            tx.execute(
                "DELETE FROM drive_copy_made WHERE copy=?1 AND n=?2",
                [id, *n],
            )?;
        }
        if let Some(link) = made.links.get(n)
            && stat_at(root, &link.path).is_none_or(|st| (st.dev, st.ino) != (link.dev, link.ino))
        {
            tx.execute(
                "DELETE FROM drive_copy_links WHERE copy=?1 AND n=?2",
                [id, *n],
            )?;
        }
    }
    // Why a file got no second name is said only of files still in the list.
    tx.execute(
        "DELETE FROM drive_copy_links WHERE copy=?1 AND state='left'
            AND NOT EXISTS(SELECT 1 FROM drive_files f WHERE f.scan=?2 AND f.n=drive_copy_links.n)",
        params![id, own],
    )?;
    tx.execute("DELETE FROM drive_files WHERE scan=?1", [aside(own)])?;
    tx.commit()?;
    Ok(true)
}

/// The plain file at a path of the Archive, by one look. (A copy into the Archive's top has its
/// paths with a slash in front.)
fn stat_at(root: &Folder, path: &[u8]) -> Option<disk::Stat> {
    let path = path.strip_prefix(b"/").unwrap_or(path);
    open_rel(root, path)
        .and_then(|(dir, name)| dir.stat(&name))
        .ok()
        .filter(|st| st.kind == Kind::File)
}

/// A file this copy made, as it was written down when it got its name.
struct MadeFile {
    dev: i64,
    ino: i64,
    size: i64,
    mtime_ns: i64,
    ctime_ns: i64,
    hash: Vec<u8>,
}

/// A second name this copy made: of which file, and when (seconds).
struct LinkMade {
    path: Vec<u8>,
    dev: i64,
    ino: i64,
    at: i64,
}

/// What a copy wrote down of what it made, to see after a restart whether it is still so.
struct Made {
    /// By path in the Archive.
    files: HashMap<Vec<u8>, MadeFile>,
    links: HashMap<i64, LinkMade>,
    /// Files that got a second name from this copy: that alone changes their change time.
    named: std::collections::HashSet<Vec<u8>>,
}

impl Made {
    fn of(conn: &Connection, id: i64) -> Result<Made> {
        let files = conn
            .prepare(
                "SELECT path,dev,ino,size,mtime_ns,ctime_ns,hash FROM drive_copy_made
                  WHERE copy=?1 ORDER BY n",
            )?
            .query_map([id], |r| {
                Ok((
                    r.get(0)?,
                    MadeFile {
                        dev: r.get(1)?,
                        ino: r.get(2)?,
                        size: r.get(3)?,
                        mtime_ns: r.get(4)?,
                        ctime_ns: r.get(5)?,
                        hash: r.get(6)?,
                    },
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut made = Made {
            files,
            links: HashMap::new(),
            named: Default::default(),
        };
        let mut stmt = conn.prepare(
            "SELECT n,path,dev,ino,at,named FROM drive_copy_links
              WHERE copy=?1 AND state='linked' AND dev IS NOT NULL AND ino IS NOT NULL",
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(r) = rows.next()? {
            let link = LinkMade {
                path: r.get(1)?,
                dev: r.get(2)?,
                ino: r.get(3)?,
                at: r.get(4)?,
            };
            made.links.insert(r.get(0)?, link);
            if let Some(named) = r.get(5)? {
                made.named.insert(named);
            }
        }
        Ok(made)
    }

    /// Whether the Archive still has what a done row says, by one look at its file: a mark that
    /// holds says it holds that content, or it is the file this copy made, with its facts, or
    /// the file this copy gave a second name, not written since. Anything else is not known, and
    /// the file is done again: that costs a read, never a file.
    fn holds(&self, conn: &Connection, root: &Folder, row: &Row) -> Result<bool> {
        let (Some(at), Some(hash)) = (&row.archive, &row.hash) else {
            return Ok(false);
        };
        let Some(st) = stat_at(root, at).filter(|st| st.size == row.size) else {
            return Ok(false);
        };
        if unsaved::in_archive(conn, &st)? {
            return Ok(false);
        }
        if let Some(marked) = crate::proved::mark(conn, &st)? {
            return Ok(marked == *hash);
        }
        if let Some(m) = self.files.get(at.as_slice()) {
            return Ok(m.hash == *hash
                && (m.dev, m.ino, m.size, m.mtime_ns) == (st.dev, st.ino, st.size, st.mtime_ns)
                && (m.ctime_ns == st.ctime_ns || self.named.contains(at.as_slice())));
        }
        Ok(row.state == "have"
            && self.links.get(&row.n).is_some_and(|l| {
                (l.dev, l.ino) == (st.dev, st.ino)
                    && st.mtime_ns < l.at.saturating_mul(1_000_000_000)
            }))
    }

    /// Whether the record of a done row's file still stands, as `brought_before` asks: the same
    /// file, size and time, whatever its change time. Not when it may not be saved, or when a mark
    /// says it holds something else.
    fn stands(&self, conn: &Connection, root: &Folder, row: &Row) -> Result<bool> {
        let Some(m) = row.archive.as_ref().and_then(|at| self.files.get(at)) else {
            return Ok(false);
        };
        let Some(st) = row.archive.as_ref().and_then(|at| stat_at(root, at)) else {
            return Ok(false);
        };
        Ok(
            (m.dev, m.ino, m.size, m.mtime_ns) == (st.dev, st.ino, st.size, st.mtime_ns)
                && !unsaved::in_archive(conn, &st)?
                && crate::proved::mark(conn, &st)?.is_none_or(|hash| hash == m.hash),
        )
    }
}

/// A file this copy brought whose row went as the drive was listed again: the original changed or
/// was not found under its name any more. It says nothing of the drive as it is now.
pub(super) struct Brought {
    pub(super) path: Vec<u8>,
    pub(super) size: i64,
    pub(super) mtime_ns: i64,
    pub(super) hash: Vec<u8>,
}

/// The files this copy brought before a restart that belong to no file of its list now, by path.
/// Only those still in the Archive as they were made: nothing is said of one that went.
pub(super) fn brought_before(conn: &Connection, root: &Folder, id: i64) -> Result<Vec<Brought>> {
    let gone: Vec<(Brought, i64, i64)> = conn
        .prepare(
            "SELECT m.path,m.size,m.mtime_ns,m.hash,m.dev,m.ino FROM drive_copy_made m
               JOIN drive_copies c ON c.id=m.copy
              WHERE m.copy=?1 AND NOT EXISTS(
                    SELECT 1 FROM drive_files f WHERE f.scan=c.own_scan AND f.n=m.n)
              ORDER BY m.path,m.n",
        )?
        .query_map([id], |r| {
            let made = Brought {
                path: r.get(0)?,
                size: r.get(1)?,
                mtime_ns: r.get(2)?,
                hash: r.get(3)?,
            };
            Ok((made, r.get(4)?, r.get(5)?))
        })?
        .collect::<Result<_, _>>()?;
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    // The same content found again under the same name is one file, not two.
    let mut now: std::collections::HashSet<Vec<u8>> = conn
        .prepare(
            "SELECT f.archive FROM drive_files f JOIN drive_copies c ON c.own_scan=f.scan
              WHERE c.id=?1 AND f.archive IS NOT NULL AND f.state='copied'",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut brought = Vec::new();
    for (b, dev, ino) in gone {
        let there = stat_at(root, &b.path).is_some_and(|st| {
            (st.dev, st.ino, st.size, st.mtime_ns) == (dev, ino, b.size, b.mtime_ns)
        });
        if there && now.insert(b.path.clone()) {
            brought.push(b);
        }
    }
    Ok(brought)
}
