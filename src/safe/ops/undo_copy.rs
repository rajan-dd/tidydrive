//! Undo of a copy (03 section 9, 04 E "undo"): what the copy made goes to the Safe Bin, by the
//! delete's way, never removed outside it. Before anything moves, every thing the copy made
//! must still be what it made: each top thing at its place, the very file or folder (device
//! and inode; a file's size and modified time), and in a folder it made nothing it did not
//! make (read from the job's journal: every copy and folder with its device and inode). Then
//! the delete's Plan of it (`Ask::Things`, `things_body`) with every check of a delete, and
//! the delete's run (`undo_by_delete`): marks, in use, read-only, the overlap rule, the keeper.

use super::copy_list::Replay;
use super::plan::RefWire;
use super::refs::{self, ToChange, said};
use super::undo::{Item, refused, rel};
use crate::places::Ctx;
use crate::safe::disk::{Folder, Kind};
use crate::safe::history::Line;
use crate::safe::plan::PlanBody;
use crate::safe::{Engine, count};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;

/// What the copy made, by path: a file (device, inode, size, time) or a folder (device, inode).
struct MadeSet {
    files: HashMap<Vec<u8>, (i64, i64, i64, i64)>,
    folders: HashMap<Vec<u8>, (i64, i64)>,
    /// False on a drive (brief 18 rule 1): device and inode are not compared, a file's size and
    /// modified time are, and a folder by its path.
    by_inode: bool,
}

impl MadeSet {
    /// Everything at and below the folder `path` (open as `dir`) was made by the copy;
    /// otherwise the words name the first thing that was not.
    fn holds_only_made(&self, dir: &Folder, path: &[u8]) -> Result<(), String> {
        let names = dir.names().map_err(super::instant::plain)?;
        for name in names {
            let p = crate::paths::join(path, &name);
            let st = dir.stat(&name).map_err(super::instant::plain)?;
            let file_made = self.files.get(&p).is_some_and(|f| {
                if self.by_inode {
                    *f == (st.dev, st.ino, st.size, st.mtime_ns)
                } else {
                    (f.2, f.3) == (st.size, st.mtime_ns)
                }
            });
            let folder_made = self
                .folders
                .get(&p)
                .is_some_and(|f| !self.by_inode || *f == (st.dev, st.ino));
            match st.kind {
                Kind::File if file_made => {}
                Kind::Folder if folder_made => {
                    let inner = dir.open(&name).map_err(super::instant::plain)?;
                    self.holds_only_made(&inner, &p)?;
                }
                _ => return Err(said(&p)),
            }
        }
        Ok(())
    }
}

impl Engine {
    /// The checks of an Undo of a copy, at the Plan of the Undo and again under the lock.
    /// Gives the delete's Plan of what the copy made, not kept.
    pub(super) fn copy_made_checks(
        &self,
        conn: &Connection,
        cx: &Ctx,
        line: &Line,
        list: &[Item],
    ) -> Result<PlanBody> {
        let job = line
            .detail
            .get("job")
            .and_then(Value::as_i64)
            .ok_or_else(|| refused("This line does not say enough to undo it."))?;
        let r = Replay::of(&self.files_journal().lines(job));
        let set = MadeSet {
            files: r
                .made
                .iter()
                .chain(&r.unsaved)
                .map(|m| (m.to.clone(), (m.dev, m.ino, m.size, m.mtime)))
                .collect(),
            folders: r
                .folders
                .values()
                .filter(|f| f.made)
                .map(|f| (f.to.clone(), (f.dev, f.ino)))
                .collect(),
            by_inode: true,
        };
        for item in list {
            let tc = self.copy_top(cx, item)?;
            if item.kind == Kind::Folder {
                let dir = tc.folder()?;
                if let Err(what) = set.holds_only_made(&dir, &item.to) {
                    return Err(refused(format!(
                        "{} holds {what}, which the copy did not make (or which changed since). Nothing was changed.",
                        said(&item.to)
                    )));
                }
            }
        }
        if list.len() > refs::MOST_THINGS {
            return Err(refused(format!(
                "Undo takes at most {} at once.",
                count(refs::MOST_THINGS as i64, "thing", "things")
            )));
        }
        // Then the delete's Plan of the top things the copy made (`Ask::Things`), with every
        // check of a delete: marks, in use, read-only, the overlap rule, rulings S and T. The
        // keeper rule decides: a copy whose source is still there goes as an extra.
        let wires: Vec<RefWire> = list.iter().map(|i| rel(&i.to)).collect();
        self.things_body(
            conn,
            &cx.seen.who,
            &wires,
            self.config.safety.default_retention_days,
        )
    }
    /// The checks of an Undo of a copy onto a drive (brief 18 l), at the Plan and again under
    /// the drive's lock: each top thing is still at its place; a file has the size and time it
    /// was made with; a folder holds nothing the copy did not make. Never by inode.
    pub(super) fn drive_copy_made_checks(
        &self,
        cx: &Ctx,
        place: &str,
        line: &Line,
        list: &[Item],
    ) -> Result<()> {
        let job = line
            .detail
            .get("job")
            .and_then(Value::as_i64)
            .ok_or_else(|| refused("This line does not say enough to undo it."))?;
        let r = Replay::of(&self.files_journal().lines(job));
        let set = MadeSet {
            files: r
                .made
                .iter()
                .chain(&r.unsaved)
                .map(|m| (m.to.clone(), (m.dev, m.ino, m.size, m.mtime)))
                .collect(),
            folders: r
                .folders
                .values()
                .filter(|f| f.made)
                .map(|f| (f.to.clone(), (f.dev, f.ino)))
                .collect(),
            by_inode: false,
        };
        for item in list {
            let gone = || {
                refused(format!(
                    "{} is not where it was made any more. Nothing was changed.",
                    said(&item.to)
                ))
            };
            let tc = self.still_there(cx, place, item, gone)?;
            let changed = || {
                refused(format!(
                    "{} holds or is something the copy did not make (or which changed since). Nothing was changed.",
                    said(&item.to)
                ))
            };
            match item.kind {
                Kind::File => {
                    let made = set.files.get(&item.to).ok_or_else(changed)?;
                    if (made.2, made.3) != (tc.stat.size, tc.stat.mtime_ns) {
                        return Err(changed());
                    }
                }
                _ => {
                    let dir = tc.folder()?;
                    if let Err(what) = set.holds_only_made(&dir, &item.to) {
                        return Err(refused(format!(
                            "{} holds {what}, which the copy did not make (or which changed since). Nothing was changed.",
                            said(&item.to)
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// The answer for a list (the jobs list the page polls, History): cheap, as lists are
    /// asked often (planning AE MUST 4). Each top thing the copy made is still there as the very
    /// same thing; the journal is not read and nothing is walked. The full check
    /// (`copy_made_checks`) stays at the press and under the lock.
    pub(super) fn copy_list_state(&self, cx: &Ctx, list: &[Item]) -> Result<()> {
        if list.len() > refs::MOST_THINGS {
            return Err(refused(format!(
                "Undo takes at most {} at once.",
                count(refs::MOST_THINGS as i64, "thing", "things")
            )));
        }
        for item in list {
            self.copy_top(cx, item)?;
        }
        Ok(())
    }

    /// One top thing the copy made, still where it made it and the very same thing (device
    /// and inode; a file's size and modified time), open to change.
    fn copy_top(&self, cx: &Ctx, item: &Item) -> Result<ToChange> {
        let gone = || {
            refused(format!(
                "{} is not where the copy made it any more. Nothing was changed.",
                said(&item.to)
            ))
        };
        let tc = self.still_there(cx, "archive", item, gone)?;
        if item.kind == Kind::File
            && (Some(tc.stat.size) != item.size || Some(tc.stat.mtime_ns) != item.mtime)
        {
            return Err(refused(format!(
                "{} changed since it was copied, so Undo would take more than the copy made. Nothing was changed.",
                said(&item.to)
            )));
        }
        Ok(tc)
    }
}
