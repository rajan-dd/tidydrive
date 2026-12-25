//! The checks of each item against the index and the disk (ROUTE-PLAN-IMMICH section 4, rows 9
//! to 14), for a slice of items on one connection (`web::with_db`). Each item ends ready, with
//! its file id, or refused with one reason. Row 13 (already in the Safe Bin) is asked first:
//! a binned file is in the index no more, nor at its path, so the others would only say that. Row 14
//! is the Delete Plan's own per-thing checks (`Engine::things_each`), not a copy of them. It
//! only reads (scripts/check-readonly.sh).

use super::{Item, TIME_SLACK_NS};
use crate::access::Seen;
use crate::config::Config;
use crate::places::{self, Ctx, Need, Place, Ref};
use crate::safe::ops::plan::RefWire;
use crate::safe::{Engine, Refusal, Who};
use crate::web_safe::Access;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashSet;

pub const NOT_INDEXED: &str =
    "TidyDrive's index does not know this file. Scan, then read the album again.";
pub const CHANGED_SINCE_SCAN: &str =
    "This file changed since the last scan. Scan, then read the album again.";
/// Planning ruling 6: Immich's size, or its time more than 2 s from the file's.
pub const NOT_WHAT_IMMICH_SAW: &str =
    "This file changed since Immich saw it (its size or time differs). Look at it in Immich again.";
pub const BINNED: &str = "It is already in the Safe Bin.";

/// An item that passed every check.
#[derive(Debug, Clone)]
pub struct Ready {
    pub file: i64,
    pub size: i64,
    /// What the list showed of the file, carried into the delete's Plan and checked again at
    /// the run (planning MUST 7): its modified time, inode and the scan's content hash.
    pub mtime_ns: i64,
    pub ino: i64,
    pub hash: Option<Vec<u8>>,
    /// Other copies that would stay, counted by the Delete Plan's keeper rule (`copies_outside`);
    /// set once the whole list is checked.
    pub copies: i64,
}

/// One item to check: its place in the list, the item, its Archive path (rows 1 to 8 passed).
pub struct Asked<'a> {
    pub n: usize,
    pub item: &'a Item,
    pub path: Vec<u8>,
}

/// Rows 9 to 14 for each item of a slice, as the owner.
pub fn check_slice(
    conn: &Connection,
    config: &Config,
    engine: &Engine,
    in_bin: &HashSet<Vec<u8>>,
    asked: &[Asked],
) -> Result<Vec<(usize, Result<Ready, String>)>> {
    let seen = Seen::of(conn, Who::Owner, Access::Owner)?;
    let root_id = crate::scan::root_id(conn, config)?;
    let cx = Ctx {
        conn,
        config,
        root_id,
        seen: &seen,
    };
    let mut out: Vec<(usize, Result<Ready, String>)> = Vec::with_capacity(asked.len());
    let mut passed: Vec<(usize, Ready)> = Vec::new();
    for a in asked {
        match one(&cx, in_bin, a)? {
            Ok(ready) => passed.push((a.n, ready)),
            Err(words) => out.push((a.n, Err(words))),
        }
    }
    // Row 14: the Delete Plan's checks of each thing, all of this slice at once.
    let wires: Vec<RefWire> = passed
        .iter()
        .map(|(_, r)| RefWire {
            place: "archive".into(),
            id: Some(format!("f{}", r.file)),
            rel: None,
            batch: None,
            n: None,
        })
        .collect();
    let each = engine.things_each(conn, &wires)?;
    for ((n, ready), answer) in passed.into_iter().zip(each) {
        out.push((
            n,
            match answer {
                Ok(()) => Ok(ready),
                Err(refusal) => Err(refusal.text),
            },
        ));
    }
    Ok(out)
}

/// Rows 9 to 13 for one item; the refusal words, or the file and what the index knows of it.
fn one(cx: &Ctx, in_bin: &HashSet<Vec<u8>>, a: &Asked) -> Result<Result<Ready, String>> {
    // Row 13: in the Safe Bin while nothing stands at its path (BU item 1, T8). Before row 9: a
    // delete takes the file out of the index at once (backlog 18, deploy 2).
    if in_bin.contains(&a.path) {
        return Ok(Err(BINNED.into()));
    }
    // Row 9: a file row of the last finished scan (a folder at the path is not a file).
    let Some(file) = crate::db::file_at(cx.conn, cx.root_id, &a.path)? else {
        return Ok(Err(NOT_INDEXED.into()));
    };
    // Row 10: opened one name at a time, no link, no other disk, nothing odd.
    let open = match places::resolve(
        cx,
        &Ref::Id {
            place: Place::Archive,
            file: true,
            id: file,
        },
        Need::Change,
    ) {
        Ok(open) => open,
        Err(e) => match e.downcast::<Refusal>() {
            Ok(r) => return Ok(Err(r.text)),
            Err(e) => return Err(e),
        },
    };
    let places::Thing::File(view) = &open.thing else {
        return Ok(Err(NOT_INDEXED.into()));
    };
    let f = view.facts;
    // Row 11: the file as the scan saw it (`Stat::same_thing`'s rule: size, time, inode).
    if open.indexed != Some((f.size, f.mtime_ns, f.ino)) {
        return Ok(Err(CHANGED_SINCE_SCAN.into()));
    }
    // Row 12: the file Immich showed.
    if a.item.size.is_some_and(|s| s != f.size)
        || a.item.modified_ns.abs_diff(f.mtime_ns) > TIME_SLACK_NS.unsigned_abs()
    {
        return Ok(Err(NOT_WHAT_IMMICH_SAW.into()));
    }
    let hash: Option<Vec<u8>> = cx
        .conn
        .prepare_cached("SELECT full_hash FROM files WHERE id=?1")?
        .query_row([file], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(Ok(Ready {
        file,
        size: f.size,
        mtime_ns: f.mtime_ns,
        ino: f.ino,
        hash,
        copies: 0,
    }))
}

/// How many copies of this file's content would stay if every ready item of the list went:
/// the Delete Plan's own keeper rule (`as_extra`: the file's finding with its content's hash;
/// a copy that is `ok`, of the same hash, another file (not the same inode), not in the Safe
/// Bin, not on a removable place), leaving out every other ready item of this same list
/// (safety MUST 1 of the T15 panel). The Plan dialog still has the last word.
pub fn copies_outside(
    conn: &Connection,
    config: &Config,
    in_bin: &HashSet<Vec<u8>>,
    ready: &HashSet<i64>,
    file: i64,
) -> Result<i64> {
    let mine: Option<(i64, i64, Option<Vec<u8>>)> = conn
        .prepare_cached("SELECT dev,ino,full_hash FROM files WHERE id=?1")?
        .query_row([file], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((dev, ino, Some(hash))) = mine else {
        return Ok(0);
    };
    let group: Option<i64> = conn
        .prepare_cached(
            "SELECT g.id FROM group_members m JOIN shown_groups g ON g.id=m.group_id
              WHERE m.item_id=?1 AND g.kind='file' AND g.key_hash=?2 LIMIT 1",
        )?
        .query_row(rusqlite::params![file, hash], |r| r.get(0))
        .optional()?;
    let Some(group) = group else {
        return Ok(0);
    };
    let others: Vec<(i64, i64, Vec<u8>, i64, i64, Option<Vec<u8>>, String)> = conn
        .prepare_cached(
            "SELECT f.id,f.dir_id,f.name,f.dev,f.ino,f.full_hash,f.status
               FROM group_members m JOIN files f ON f.id=m.item_id
              WHERE m.group_id=?1 AND f.id<>?2",
        )?
        .query_map(rusqlite::params![group, file], |r| {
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
    let away = crate::scan::plan::Away::new(&config.root);
    let mut paths = crate::db::Paths::default();
    let mut n = 0;
    for (id, dir, name, odev, oino, ohash, status) in others {
        if ready.contains(&id)
            || status != "ok"
            || ohash.as_deref() != Some(&hash[..])
            || (odev, oino) == (dev, ino)
        {
            continue;
        }
        let path = paths.bytes(conn, dir, Some(&name))?;
        if in_bin.contains(&path) || away.uncounted_place(&path, false) {
            continue;
        }
        n += 1;
    }
    Ok(n)
}
