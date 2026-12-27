//! Delete (`things.rs`), its facts and words: what a Plan found of each chosen thing on the disk
//! (`ChosenFact`), the dialog's lines, counting what is below a folder, the words of a file
//! with two names, the index rows a Plan reads, and a delete as a file action's Plan for the
//! overlap rule. Split out of `things.rs` in T1b-2 (planning X(3)); nothing changed in it.

use super::Action;
use super::plan::{Plan as OpsPlan, RefWire};
use crate::db::{self, Paths};
use crate::places::{self, Ctx};
use crate::safe::folder::TYPED_FILES;
use crate::safe::plan::Thing;
use crate::safe::{Refusal, lossy};
use crate::shield::parent;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// A file's index row, when it is the same file as on the disk now.
pub(super) struct Row {
    pub(super) id: i64,
    pub(super) size: i64,
    pub(super) mtime_ns: i64,
    pub(super) dev: i64,
    pub(super) ino: i64,
    pub(super) hash: Vec<u8>,
}

/// Section Z: said when a chosen thing is not the very thing of the Plan any more, or a folder
/// now crosses a line the Plan did not. One sentence for every "it changed under the lock"
/// (design review round 2, NIT D): `guard::CHANGED_SINCE`.
pub use super::guard::CHANGED_SINCE;

/// A chosen thing as the Plan found it on the disk, to find it again at the run.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChosenFact {
    /// Hex of the path.
    pub path: String,
    pub folder: bool,
    pub dev: i64,
    pub ino: i64,
    /// A file's size and modified time.
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    /// A file's change time: it stands for the content the Plan did not read, as a write in
    /// place moves it whatever is done to the size and the modified time (ruling CK, B2).
    /// None in a Plan of an earlier version.
    ///
    /// It is proof only where the kernel keeps change times itself. Not on FAT and exFAT: they
    /// keep none, and an inode number there can be another file's after the next mount; the
    /// delete on a drive does not rest on it. And a program that writes through a memory map
    /// moves the time only when the page is first written or flushed, so a write in the very
    /// moment of the look can be missed; the file is then in the Safe Bin, not lost
    /// (ruling CQ 1; both are for T11).
    #[serde(default)]
    pub ctime_ns: Option<i64>,
    /// "extra", "only", or "whole" (a folder that is a whole copy).
    pub role: String,
    /// A whole copy: how many of its files go as extras of their findings.
    pub extras: i64,
}

/// The lines of a delete that ask for more: MOVE typed for more than 10,000 files (or a folder
/// too big to count), MOVE typed for an only copy of more than one file, and the big-delete
/// line for more than 200 files or 1 GiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Lines {
    pub many: bool,
    pub only_many: bool,
    pub big: bool,
}

/// What a folder holds on the disk, counted without following a link. Counting stops past
/// 10,000 files (`capped`): that many already asks for MOVE.
#[derive(Debug, Clone, Copy, Default)]
pub struct Counted {
    pub files: i64,
    pub bytes: i64,
    pub empty: i64,
    pub capped: bool,
}

/// Counts what is at `path` on the disk (a file is one). Something that cannot be read is
/// counted as too big to count, which asks for MOVE.
pub fn count_on_disk(root: &crate::safe::disk::Folder, path: &[u8]) -> Counted {
    let mut c = Counted::default();
    match crate::safe::verify::find(root, path) {
        Ok(f) => count_below(&f.parent, &f.name, &f.stat, &mut c),
        Err(_) => c.capped = true,
    }
    c
}

pub(super) fn count_below(
    parent: &crate::safe::disk::Folder,
    name: &[u8],
    stat: &crate::safe::disk::Stat,
    c: &mut Counted,
) {
    use crate::safe::disk::Kind;
    if c.capped {
        return;
    }
    if c.files > TYPED_FILES {
        c.capped = true;
        return;
    }
    match stat.kind {
        Kind::File => {
            c.files += 1;
            c.bytes += stat.size;
            if stat.size == 0 {
                c.empty += 1;
            }
        }
        Kind::Folder => match parent.open(name).and_then(|d| d.names().map(|n| (d, n))) {
            Ok((dir, names)) => {
                for n in names {
                    match dir.stat(&n) {
                        Ok(st) => count_below(&dir, &n, &st, c),
                        Err(_) => c.capped = true,
                    }
                }
            }
            Err(_) => c.capped = true,
        },
        // Links are never followed, and nothing else is a file.
        _ => {}
    }
}

/// The lines the chosen things cross, counted on the disk now.
pub(super) fn lines_now(root: &crate::safe::disk::Folder, facts: &[ChosenFact]) -> Lines {
    let (mut files, mut bytes, mut capped, mut only_many) = (0i64, 0i64, false, false);
    for fact in facts {
        let path = hex::decode(&fact.path).unwrap_or_default();
        let c = count_on_disk(root, &path);
        files += c.files;
        bytes += c.bytes;
        capped |= c.capped;
        let left = match fact.role.as_str() {
            "only" => c.files,
            // A whole copy's files go as extras; what else it holds goes with the folder.
            "whole" => c.files - c.empty - fact.extras,
            _ => 0,
        };
        only_many |= left > 1 || (fact.role != "extra" && c.capped);
    }
    let many = capped || files > TYPED_FILES;
    Lines {
        many,
        only_many,
        big: many || files > super::plan::INSTANT_FILES || bytes > super::plan::INSTANT_BYTES,
    }
}

/// Said for a thing in the Archive's own Safe Bin.
pub const IN_THE_BIN: &str =
    "This is in the Safe Bin already. To remove it for good, use Delete now on the Safe Bin page.";
/// Said for a thing on a drive or in a drive's Safe Bin (planning ruling W(c)).
pub const ON_A_DRIVE: &str = "Things on a drive are deleted by themselves, never together with things of the Archive; a drive's Safe Bin only puts back or deletes for good. Nothing was changed.";
/// The line of a delete of more than 200 files or 1 GiB (planning ruling W(b)).
pub const BIG: &str = "This is a big delete: it can take a while, as every file is read once more before it moves. It goes on if you close the page; History shows it when it is done.";

/// Today's sentence for two names of one file (03 section 4.11, as a clean-up says it), in a
/// refusal of the whole Plan or run: kept for a name the scan never saw and a name made since
/// the Plan (F6, planning AJ).
pub(super) fn hard_link_words(path: &[u8], other: Option<&[u8]>) -> String {
    let other = match other {
        Some(o) => lossy(o),
        None => "another name of it".to_string(),
    };
    format!(
        "Nothing was moved: {} and {other} are two names of the same file, not two copies, so it stays.",
        lossy(path)
    )
}

/// Another name of the file (device, inode) in the index, when it knows one.
pub(super) fn other_name(
    conn: &Connection,
    paths: &mut Paths,
    dev: i64,
    ino: i64,
    path: &[u8],
) -> Result<Option<Vec<u8>>> {
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT dir_id,name FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone' ORDER BY id",
        )?
        .query_map(params![dev, ino], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (dir, name) in rows {
        let p = paths.bytes(conn, dir, Some(&name))?;
        if p != path {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// The index row of a file at `path`, when it is checked (`ok`, with its full hash).
pub(super) fn file_row(conn: &Connection, root_id: i64, path: &[u8]) -> Result<Option<Row>> {
    let name = path.rsplit(|b| *b == b'/').next().unwrap_or(&[]);
    let Some(dir) = db::dir_at(conn, root_id, parent(path))? else {
        return Ok(None);
    };
    let row: Option<(i64, i64, i64, i64, i64, Option<Vec<u8>>, String)> = conn
        .query_row(
            "SELECT id,size,mtime_ns,dev,ino,full_hash,status FROM files
              WHERE dir_id=?1 AND name=?2 AND status<>'gone' ORDER BY generation DESC LIMIT 1",
            params![dir, name],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    Ok(
        row.and_then(|(id, size, mtime_ns, dev, ino, hash, status)| {
            let hash = hash.filter(|_| status == "ok")?;
            Some(Row {
                id,
                size,
                mtime_ns,
                dev,
                ino,
                hash,
            })
        }),
    )
}

pub(super) fn folder_fact(open: &places::Open, path: &[u8]) -> Result<ChosenFact> {
    let places::Thing::Folder(f) = &open.thing else {
        return Err(refused(super::refs::CHANGED));
    };
    let facts = f.facts().map_err(|_| refused(super::refs::CHANGED))?;
    Ok(ChosenFact {
        path: hex::encode(path),
        folder: true,
        dev: facts.dev,
        ino: facts.ino,
        size: None,
        mtime_ns: None,
        ctime_ns: None,
        role: "only".into(),
        extras: 0,
    })
}

pub(super) fn folder_thing(
    open: &places::Open,
    path: &[u8],
    files: i64,
    bytes: i64,
    role: &str,
) -> Result<Thing> {
    let places::Thing::Folder(f) = &open.thing else {
        return Err(refused(super::refs::CHANGED));
    };
    let facts = f.facts().map_err(|_| refused(super::refs::CHANGED))?;
    Ok(Thing {
        path: hex::encode(path),
        kind: "folder".into(),
        size: bytes,
        mtime_ns: facts.mtime_ns,
        dev: facts.dev,
        ino: facts.ino,
        files,
        bytes,
        role: role.into(),
    })
}

/// A delete as a file action's Plan, for the overlap rule only.
pub(crate) fn delete_plan(cx: &Ctx, chosen: &[Vec<u8>]) -> OpsPlan {
    let things = chosen
        .iter()
        .map(|p| super::plan::Thing {
            r: RefWire::archive(p),
            place: "archive".into(),
            path: hex::encode(p),
            shown: lossy(p),
            folder: false,
            dev: 0,
            ino: 0,
            size: None,
            mtime_ns: None,
            held: None,
        })
        .collect();
    OpsPlan {
        by: cx.seen.who.key(),
        action: Action::Delete,
        things,
        to: None,
        name: None,
        days: None,
        instant: true,
        needs_dialog: true,
        typed: false,
        button: String::new(),
        lines: Vec::new(),
        files: 0,
        bytes: 0,
        counting: false,
        problem: String::new(),
        left_out: Vec::new(),
        undo_of: None,
        undo_part: false,
        names: Vec::new(),
        leaves_hidden: false,
        enters_hidden: false,
        arrive_as: Vec::new(),
        // A delete is not a copy: none of a copy's answers, names taken or free space.
        taken: Default::default(),
        clashes: Vec::new(),
        free: None,
        free_on_drive: false,
        rest_of: None,
        own: Vec::new(),
        layout: Vec::new(),
        upload: None,
    }
}
