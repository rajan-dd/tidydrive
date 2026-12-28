//! Undo of a copy (03 section 9, 04 E "undo"): what the copy made goes to the Safe Bin, by the
//! delete's way, never removed outside it. Before anything moves, every thing the copy made
//! must still be what it made: each top thing at its place, the very file or folder (device
//! and inode; a file's size and modified time), and in a folder it made nothing it did not
//! make (read from the job's journal: every copy and folder with its device and inode). Then
//! the delete's Plan of it (`Ask::Things`, `things_body`) with every check of a delete, and
//! the delete's run (`undo_by_delete`): marks, in use, read-only, the overlap rule, the keeper.

use super::copy_list::Replay;
use super::new_number::{print_at, same_numbers};
use super::plan::RefWire;
use super::refs::{self, ToChange, said};
use super::undo::{Item, refused, rel};
use crate::drives::bin::Times;
use crate::places::Ctx;
use crate::safe::disk::{Folder, Kind, Stat};
use crate::safe::history::Line;
use crate::safe::plan::PlanBody;
use crate::safe::{Engine, count};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// What the copy made, by path: a file (device, inode, size, time, fingerprint) or a folder
/// (device, inode).
struct MadeSet {
    files: HashMap<Vec<u8>, (i64, i64, i64, i64, String)>,
    folders: HashMap<Vec<u8>, (i64, i64)>,
    /// On a drive (brief 18 rule 1), how it keeps times: a file with other numbers is known by its
    /// size, its modified time and its fingerprint, and a folder by its path. None in the Archive.
    on_drive: Option<Times>,
    /// Whether the fingerprint is asked on a drive: at the press, not for a list, which asks
    /// often and changes nothing.
    prints: bool,
    /// The device number of the Archive now: a thing written down with another one is taken as
    /// made only by its inode, size, time and fingerprint (`new_number`).
    root_dev: i64,
    /// The files whose fingerprint was compared, with their facts then: not read again while
    /// these are the same.
    read: Option<Read>,
}

/// The five facts of files whose fingerprint fitted, by path: filled before the engine lock is
/// taken, so nothing big is read while it is held.
pub(super) type Read = std::rc::Rc<std::cell::RefCell<HashMap<Vec<u8>, (i64, i64, i64, i64, i64)>>>;

impl MadeSet {
    /// Whether the file `name` in `dir`, at `path` and seen as `st`, is one the copy made.
    fn is_made_file(&self, dir: &Folder, name: &[u8], path: &[u8], st: &Stat) -> bool {
        let Some((dev, ino, size, mtime, hash)) = self.files.get(path) else {
            return false;
        };
        let very_same = (*dev, *ino, *mtime) == (st.dev, st.ino, st.mtime_ns);
        if let Some(times) = self.on_drive {
            return *size == st.size
                && times.same(*mtime, st.mtime_ns)
                && (very_same || !self.prints || print_at(dir, name).is_some_and(|h| h == *hash));
        }
        if (*size, *mtime) != (st.size, st.mtime_ns) {
            return false;
        }
        if very_same {
            return true;
        }
        if !same_numbers(*dev, *ino, st, self.root_dev) {
            return false;
        }
        let known = self.read.as_ref().map(|r| r.borrow());
        if known.is_some_and(|r| r.get(path) == Some(&st.five_facts())) {
            return true;
        }
        let fits = print_at(dir, name).is_some_and(|h| h == *hash);
        if fits && let Some(read) = &self.read {
            let facts = st.five_facts();
            read.borrow_mut().insert(path.to_vec(), facts);
        }
        fits
    }

    /// Everything at and below the folder `path` (open as `dir`) was made by the copy;
    /// otherwise the words name the first thing that was not.
    fn holds_only_made(&self, dir: &Folder, path: &[u8]) -> Result<(), String> {
        let names = dir.names().map_err(super::instant::plain)?;
        for name in names {
            let p = crate::paths::join(path, &name);
            let st = dir.stat(&name).map_err(super::instant::plain)?;
            let file_made = st.kind == Kind::File && self.is_made_file(dir, &name, &p, &st);
            let folder_made = self.folders.get(&p).is_some_and(|f| {
                self.on_drive.is_some() || same_numbers(f.0, f.1, &st, self.root_dev)
            });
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

/// What a copy, an upload or a move onto a drive made, for the job of its Undo.
#[derive(Default)]
pub(super) struct MadeNow {
    /// The fingerprint of each file, by path: a file that reads otherwise now is not the one that
    /// was made, whatever its size and time say, and stays.
    pub(super) hashes: HashMap<Vec<u8>, String>,
    /// Every file and folder it made. None when this is no Undo of a copy.
    known: Option<HashSet<Vec<u8>>>,
}

impl MadeNow {
    /// A folder then goes only when each file in it is compared, also when the journal names none.
    pub(super) fn of_a_copy(&self) -> bool {
        self.known.is_some()
    }

    /// Whether nothing shows that the copy made the thing at `path`, so it stays: the journal can
    /// have become unreadable since the press, which leaves the reading of much to the job.
    pub(super) fn does_not_know(&self, path: &[u8]) -> bool {
        self.known.as_ref().is_some_and(|k| !k.contains(path))
    }
}

/// The digest the folder `path` (open as `dir`) must read as (`verify::content`) when every file
/// still in it holds what the copy or the upload made (`made`, by path). Names and sizes are the
/// folder's own now; no file is read. None: something in it was not made, or cannot be looked at.
pub(super) fn digest_as_made(
    dir: &Folder,
    path: &[u8],
    made: &HashMap<Vec<u8>, String>,
) -> Option<Vec<u8>> {
    let mut digest = crate::safe::verify::FolderDigest::new();
    for name in dir.names().ok()? {
        let p = crate::paths::join(path, &name);
        let st = dir.stat(&name).ok()?;
        let hash = match st.kind {
            Kind::File => hex::decode(made.get(&p)?).ok()?,
            Kind::Folder => digest_as_made(&dir.open(&name).ok()?, &p, made)?,
            _ => return None,
        };
        digest.add(&name, st.kind, st.size, &hash);
    }
    Some(digest.end())
}

impl Engine {
    /// What the line `seq` made, for the run of its Undo on a drive (`MadeNow`).
    pub(super) fn made_now(&self, conn: &Connection, seq: i64) -> Result<MadeNow> {
        crate::safe::failpoint::slow("undo_made_now");
        let line = crate::safe::history::one(conn, seq)?
            .ok_or_else(|| refused("The line this undoes is not in History."))?;
        let copied = line.kind == super::move_across::MOVED_ACROSS
            || matches!(line.detail["action"].as_str(), Some("copy" | "upload"));
        let Some(job) = line.detail["job"].as_i64().filter(|_| copied) else {
            return Ok(MadeNow::default());
        };
        let r = Replay::of(&self.files_journal().lines(job));
        let files = r.made.iter().chain(&r.unsaved).map(|m| &m.to);
        let folders = r.folders.values().filter(|f| f.made).map(|f| &f.to);
        let known = files.chain(folders).cloned().collect();
        Ok(MadeNow {
            known: Some(known),
            hashes: (r.made.into_iter().chain(r.unsaved))
                .filter(|m| !m.hash.is_empty())
                .map(|m| (m.to, m.hash))
                .collect(),
        })
    }

    /// The checks of an Undo of a copy, at the Plan of the Undo and again under the lock.
    /// Gives the delete's Plan of what the copy made, not kept. `read`: what an earlier call
    /// for the same press read already.
    pub(super) fn copy_made_checks(
        &self,
        conn: &Connection,
        cx: &Ctx,
        line: &Line,
        list: &[Item],
        read: Option<Read>,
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
                .map(|m| {
                    (
                        m.to.clone(),
                        (m.dev, m.ino, m.size, m.mtime, m.hash.clone()),
                    )
                })
                .collect(),
            folders: r
                .folders
                .values()
                .filter(|f| f.made)
                .map(|f| (f.to.clone(), (f.dev, f.ino)))
                .collect(),
            on_drive: None,
            prints: true,
            root_dev: self.spot(&crate::places::Place::Archive)?.dev,
            read,
        };
        // What a setting names in it is said before anything it holds is.
        let rules = super::guard::Rules::load(cx.conn)?;
        for item in list {
            if !cx.seen.is_owner() {
                rules.bin(cx, &item.to)?;
            }
            let tc = self.copy_top(cx, item)?;
            if item.kind == Kind::File
                && item.dev != tc.stat.dev
                && !set.is_made_file(&tc.parent, &tc.name, &item.to, &tc.stat)
            {
                return Err(refused(format!(
                    "{} Nothing was changed.",
                    self.new_number_words(&item.to)
                )));
            }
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
        self.things_body_made(
            conn,
            &cx.seen.who,
            &wires,
            self.config.safety.default_retention_days,
        )
    }
    /// The checks of an Undo of a copy onto a drive (brief 18 l), at the Plan and again under
    /// the drive's lock: each top thing is still at its place; a file has the size and time it
    /// was made with, and with `press` its fingerprint when its numbers are others (the drive was
    /// taken out since; of many bytes the job of the Undo reads them instead); a folder holds
    /// nothing the copy did not make.
    pub(super) fn drive_copy_made_checks(
        &self,
        cx: &Ctx,
        place: &str,
        line: &Line,
        list: &[Item],
        press: bool,
    ) -> Result<()> {
        let job = line
            .detail
            .get("job")
            .and_then(Value::as_i64)
            .ok_or_else(|| refused("This line does not say enough to undo it."))?;
        let times = self
            .times_at(place)?
            .ok_or_else(|| refused("This line does not say enough to undo it."))?;
        let r = Replay::of(&self.files_journal().lines(job));
        // Many bytes are not read here, so that the page has its answer: the job of the Undo
        // compares each file with the same fingerprint itself, just before it moves
        // (`made_now`), and one that differs stays. Without all fingerprints it could not.
        let (mut bytes, mut all_known) = (0i64, true);
        for m in r.made.iter().chain(&r.unsaved) {
            bytes = bytes.saturating_add(m.size);
            all_known &= !m.hash.is_empty();
        }
        let left_to_job = all_known && super::move_across::much(bytes);
        let set = MadeSet {
            files: r
                .made
                .iter()
                .chain(&r.unsaved)
                .map(|m| {
                    (
                        m.to.clone(),
                        (m.dev, m.ino, m.size, m.mtime, m.hash.clone()),
                    )
                })
                .collect(),
            folders: r
                .folders
                .values()
                .filter(|f| f.made)
                .map(|f| (f.to.clone(), (f.dev, f.ino)))
                .collect(),
            on_drive: Some(times),
            prints: press && !left_to_job,
            root_dev: 0,
            read: None,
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
                    if !set.is_made_file(&tc.parent, &tc.name, &item.to, &tc.stat) {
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
