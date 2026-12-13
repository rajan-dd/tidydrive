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
use crate::places::{self, Ctx, Need, Place, Ref};
use crate::safe::disk::{Folder, Kind};
use crate::safe::history::Line;
use crate::safe::plan::PlanBody;
use crate::safe::{Engine, Refusal, count};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;

/// What the copy made, by path: a file (device, inode, size, time) or a folder (device, inode).
struct MadeSet {
    files: HashMap<Vec<u8>, (i64, i64, i64, i64)>,
    folders: HashMap<Vec<u8>, (i64, i64)>,
}

impl MadeSet {
    /// Everything at and below the folder `path` (open as `dir`) was made by the copy;
    /// otherwise the words name the first thing that was not.
    fn holds_only_made(&self, dir: &Folder, path: &[u8]) -> Result<(), String> {
        let names = dir.names().map_err(super::instant::plain)?;
        for name in names {
            let p = crate::paths::join(path, &name);
            let st = dir.stat(&name).map_err(super::instant::plain)?;
            match st.kind {
                Kind::File
                    if self.files.get(&p) == Some(&(st.dev, st.ino, st.size, st.mtime_ns)) => {}
                Kind::Folder if self.folders.get(&p) == Some(&(st.dev, st.ino)) => {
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
                .map(|m| (m.to.clone(), (m.dev, m.ino, m.size, m.mtime)))
                .collect(),
            folders: r
                .folders
                .values()
                .filter(|f| f.made)
                .map(|f| (f.to.clone(), (f.dev, f.ino)))
                .collect(),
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
        let names = item.to.split(|b| *b == b'/').map(<[u8]>::to_vec).collect();
        let r = Ref::Rel {
            place: Place::Archive,
            names,
        };
        let open = match places::resolve(cx, &r, Need::Change) {
            Ok(o) => o,
            Err(e) => match e.downcast::<Refusal>() {
                Ok(r) if r.text == places::NOT_HERE => return Err(gone()),
                Ok(r) => return Err(r.into()),
                Err(e) => return Err(e),
            },
        };
        if !open.writable {
            return Err(refused(format!(
                "{} is mounted read-only, so nothing can be changed.",
                self.config.root.name
            )));
        }
        let tc = refs::open_to_change(self, &open)?;
        if tc.stat.kind != item.kind || (tc.stat.dev, tc.stat.ino) != (item.dev, item.ino) {
            return Err(gone());
        }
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
