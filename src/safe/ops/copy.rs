//! Copy inside the Archive as a job (03 sections 4, 7 and 8; 04 E "copy"; 11 A).
//!
//! The steps, each on the worker, each journaled before it runs (`job.rs`):
//! - `count`: every chosen thing is found again on the disk (the very thing of the Plan), the
//!   folders are walked live; links and special files are left out and listed; the names of
//!   folders that arrive are settled (numbered, or inside a folder that is there, 11 A); the
//!   files and bytes are counted and the free space is checked (bytes + 1 GiB) before anything
//!   is written. The work list is one `counted` line of the journal.
//! - `snapshot`: a restore point of the Archive, as every job that changes it.
//! - `copy`: folders made with `make_new_folder`; each file written into a hidden part-file
//!   through disk.rs (`transfer::copy_across`), fingerprinted as it is written, read back and
//!   compared, then named without replacing anything. The journal gets `making` (the part-file's
//!   name, device and inode, before a byte goes in) and `made` (after it has its name). A name
//!   taken there is settled by the file answer of 11 A; the same content at that name is
//!   always already there. A restart goes on with the first file not done; a part-file left by
//!   the stop was taken away at the start (`recover_files`, by name, device and inode), and a
//!   copy that was named just before the stop is known by its device and inode.
//! - `check`: every copy made is there, the very file, with the size and time it was made with.
//! - `index`: the index learns of every folder and file made (`reindex::added_*`), in one
//!   transaction, so the pages are right at once; they read "not checked yet" until the
//!   settling scan.
//! - `end`: nothing of its own; the job's one History line is written when it ends, however
//!   it ends (done, stopped, failed), in `copy_history`.

use super::copy_list::{Counted, FolderDone, Replay, Work};
use super::new_number::same_numbers;
use super::plan::{FileTaken, FolderTaken, Plan, Taken};
use super::refs::said;
use super::{FileJob, Step};
use crate::gate::{Gate, Stopped};
use crate::paths::join;
use crate::safe::disk::{self, Folder, Kind, Stat};
use crate::safe::transfer::{self, Filled, Part};
use crate::safe::unsaved::{self, Again};
use crate::safe::{Engine, Refusal, reindex, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashMap;

/// At most this many files in one copy job: the work list is one line of the journal.
pub const MOST_FILES: i64 = 200_000;
/// The counters of a running job are written at most this often (milliseconds).
const TICK_MS: u128 = 500;

pub(super) fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

pub(super) fn names_of(path: &[u8]) -> Vec<Vec<u8>> {
    crate::drives::split_all(path)
}

/// Our own names never go into a copy: a part-file, the Safe Bin, `.zfs`.
pub(super) fn ours(name: &[u8]) -> bool {
    name.starts_with(crate::scan::walk::PART_FILE)
        || name == crate::scan::walk::SAFE_BIN
        || name == b".zfs"
}

/// What a file of the work list does at its name in the folder it goes into.
enum Decided {
    /// It is copied, under this name.
    Go(Vec<u8>),
    /// The same content is at the name already.
    There(Vec<u8>),
    /// It is left out, with the words.
    Left(String),
    /// It was copied and named, and may not be on the disk (`unsaved`).
    Unsaved,
}

/// The words of a folder that has its name and may not be on the disk.
pub(super) fn folder_unsaved(path: &[u8]) -> anyhow::Error {
    refused(format!(
        "The folder {} may not be saved on the disk, so nothing is put into it. Check the disk; what was copied stays",
        said(path)
    ))
}

/// Refuses to put things into the folder `path` of `place` when it, or a folder on its way, may
/// not be on the disk: they could be gone with it.
pub(super) fn into_saved(
    conn: &Connection,
    place: &crate::places::Place,
    root: &Folder,
    path: &[u8],
) -> Result<()> {
    match unsaved::on_the_way(conn, place, root, path)? {
        None => Ok(()),
        Some(up) => Err(refused(format!(
            "The folder {} may not be saved on the disk, so nothing is moved into it. Check the disk.",
            said(&up)
        ))),
    }
}

/// The size and modified time a copy must have to be the one that was named, not one changed
/// since: what it was given, as this file system keeps it.
fn as_named(fs: crate::places::FsKind, st: &Stat, size: i64, mtime: i64) -> (i64, i64) {
    if st.size == size && unsaved::as_given(fs, st.mtime_ns, mtime) {
        (st.size, st.mtime_ns)
    } else {
        (size, mtime)
    }
}

/// The open folders of one job, by path, so each file does not open its way again; and the
/// names in the open folder by their key in any capitals (`db::name_key`), read once per
/// folder, so a big folder is not listed again for each file (planning AE MUST 3).
pub(super) struct Dirs {
    /// The root of the place the copies go into.
    root: Folder,
    open: Option<(Vec<u8>, Folder)>,
    keys: Option<HashMap<String, Vec<u8>>>,
    /// The root the sources are read from, when it is not `root` (a copy between places, T8).
    src: Option<Folder>,
    /// Whether a source's device and inode may be compared with the count's (not on a drive
    /// that came back after it was away: brief 18 rule 1).
    src_inode: bool,
    /// Bytes always kept free where the copies go.
    keep: i64,
    /// Whether a copy gets its source's mode (never on a Windows format).
    set_mode: bool,
    /// The place the copies go into.
    to: crate::places::Place,
    /// Its kind of file system: how it keeps a modified time.
    fs: crate::places::FsKind,
    /// The hidden folders, where the person the job is for is not the owner: no name there is
    /// given to a copy.
    hidden: Vec<Vec<String>>,
}

impl Dirs {
    /// The folders of `to` from its root, none open yet.
    pub(super) fn of(root: Folder, to: crate::places::Place) -> Dirs {
        Dirs {
            root,
            open: None,
            keys: None,
            src: None,
            src_inode: true,
            keep: crate::drives::KEEP_FREE,
            set_mode: true,
            to,
            fs: crate::places::FsKind::Archive,
            hidden: Vec::new(),
        }
    }

    fn src(&self) -> &Folder {
        self.src.as_ref().unwrap_or(&self.root)
    }

    pub(super) fn at(&mut self, path: &[u8]) -> Result<&Folder> {
        if self.open.as_ref().is_none_or(|(p, _)| p != path) {
            let dir = self
                .root
                .open_names(&names_of(path))
                .map_err(|e| anyhow!("cannot open the folder {}: {e}", said(path)))?;
            self.open = Some((path.to_vec(), dir));
            self.keys = None;
        }
        Ok(&self.open.as_ref().expect("opened above").1)
    }

    /// The name in the folder at `path` that is `name` in any capitals, if one is there.
    fn taken_as(&mut self, path: &[u8], name: &[u8]) -> Result<Option<Vec<u8>>> {
        self.at(path)?;
        if self.keys.is_none() {
            let dir = &self.open.as_ref().expect("opened above").1;
            self.keys = Some(name_keys(dir)?);
        }
        let keys = self.keys.as_ref().expect("read above");
        Ok(keys.get(&crate::db::name_key(name)).cloned())
    }

    /// A name given in the open folder now, so the names read once stay true.
    fn named(&mut self, name: &[u8]) {
        if let Some(keys) = self.keys.as_mut() {
            keys.insert(crate::db::name_key(name), name.to_vec());
        }
    }

    /// The names read once are not true any more (a folder was made, or may have been).
    fn forget(&mut self) {
        self.keys = None;
    }
}

/// The next free name for a copy in the folder at `into` (which holds `names`), never one that
/// is hidden there from the person the job is for.
fn free_name_in(
    names: &[Vec<u8>],
    name: &[u8],
    folder: bool,
    into: &[u8],
    hidden: &[Vec<String>],
) -> Result<Vec<u8>> {
    let taken = names.iter().map(|n| crate::db::name_key(n)).collect();
    let may = |n: &[u8]| !crate::db::under_prefix(&join(into, n), hidden);
    super::guard::free_name(&taken, name, folder, may)
}

/// The names of `dir` by their key in any capitals.
fn name_keys(dir: &Folder) -> Result<HashMap<String, Vec<u8>>> {
    Ok(dir
        .names()
        .map_err(|e| anyhow!("{e}"))?
        .into_iter()
        .map(|n| (crate::db::name_key(&n), n))
        .collect())
}

/// The change time to write down with a fingerprint read just now: the file's, when it was the
/// same file by all five facts before the read and after it; else none.
fn ctime_read(before: &Stat, after: &Stat) -> Option<i64> {
    (before.five_facts() == after.five_facts()).then_some(after.ctime_ns)
}

impl Engine {
    /// A copy asked to stop, cut by a stop of the program (planning AV 1): a file it was making
    /// and had named just before the stop is its own when the name holds the very file of the
    /// `making` line (device and inode); it is named once more, as nobody knows whether the
    /// name was saved, and gets its `made` or `unsaved` line now, so the History line, its Undo
    /// and the row count it.
    pub(super) fn settle_named_copies(&self, conn: &Connection, job: &FileJob) -> Result<()> {
        let lines = self.files_journal().lines(job.id);
        let r = Replay::of(&lines);
        // On a drive: only while it is there, the same one (T8); else nothing is settled.
        let sides;
        let mut held = Vec::new();
        let mut fs = crate::places::FsKind::Archive;
        let place = super::copy_sides::place_of(&job.place_to);
        let root = if job.place_to == "archive" {
            self.root()?.open_self().map_err(|e| anyhow!("{e}"))?
        } else {
            match self.copy_sides(job) {
                Ok(s) => {
                    sides = s;
                    fs = sides.to_fs;
                    match sides.hold(&self.config) {
                        Ok(h) => held = h,
                        Err(_) => return Ok(()),
                    }
                    sides.dst.open_self().map_err(|e| anyhow!("{e}"))?
                }
                Err(_) => return Ok(()),
            }
        };
        let place_dev = match place {
            crate::places::Place::Archive => Some(self.spot(&place)?.dev),
            _ => None,
        };
        // A name taken at the last moment was given another (`renaming`): the latest counts.
        let renamed: HashMap<u64, String> = lines
            .iter()
            .filter_map(|l| l.get("renaming"))
            .filter_map(|m| Some((m.get("n")?.as_u64()?, m.get("as")?.as_str()?.to_string())))
            .collect();
        let came: HashMap<u64, (i64, i64)> = lines
            .iter()
            .filter_map(|l| l.get("came").or_else(|| l.get("making")))
            .filter_map(|m| {
                let number = |k: &str| m.get(k)?.as_i64();
                Some((m.get("n")?.as_u64()?, (number("size")?, number("mtime")?)))
            })
            .collect();
        for line in &lines {
            let Some(m) = line.get("making") else {
                continue;
            };
            let Some(n) = m.get("n").and_then(Value::as_u64).map(|n| n as usize) else {
                continue;
            };
            if r.done.contains(&n) {
                continue;
            }
            let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default();
            let as_name = renamed
                .get(&(n as u64))
                .cloned()
                .unwrap_or_else(|| text("as").to_string());
            let (Ok(dir), Ok(name), Ok(part)) = (
                hex::decode(text("dir")),
                hex::decode(&as_name),
                hex::decode(text("part")),
            ) else {
                continue;
            };
            let (Some(dev), Some(ino)) = (
                m.get("dev").and_then(Value::as_i64),
                m.get("ino").and_then(Value::as_i64),
            ) else {
                continue;
            };
            let Ok(folder) = root.open_names(&names_of(&dir)) else {
                continue;
            };
            let Ok(Some(st)) = folder.stat_maybe(&name) else {
                continue;
            };
            // Under another device number of the Archive since a restart the inode counts, with
            // the size and the time just below (`new_number`); a drive's part-file is known by
            // both numbers.
            let root_dev = place_dev.unwrap_or(dev);
            if st.kind != Kind::File || !same_numbers(dev, ino, &st, root_dev) {
                continue;
            }
            let path = join(&dir, &name);
            // An upload's modified time is in its `making` line, or in `came`; a copy's is its
            // work's. An upload of an older program has none: it stays as it is, not saved.
            let as_copied = came.get(&(n as u64)).copied().or_else(|| {
                r.counted
                    .iter()
                    .flat_map(|c| &c.work)
                    .find(|w| w.n == n)
                    .map(|w| (w.size, w.mtime))
            });
            let Some((size, mtime)) = as_copied else {
                continue;
            };
            let as_copied = as_named(fs, &st, size, mtime);
            let saved =
                match unsaved::name_again(conn, &place, &folder, &path, &part, &st, as_copied)? {
                    Again::Saved => true,
                    Again::Unsaved => false,
                    Again::Gone => continue,
                };
            let Ok(Some(st)) = folder.stat_maybe(&name) else {
                continue;
            };
            let Ok(fd) = folder.open_file(&name) else {
                continue;
            };
            let Ok((hash, read)) = disk::hash_open(&fd) else {
                continue;
            };
            self.copy_note(
                job.id,
                super::copy_list::named_line(
                    saved,
                    json!({
                        "part": hex::encode(&part), "n": n, "to": hex::encode(&path),
                        "dev": st.dev, "ino": st.ino, "size": st.size, "mtime": st.mtime_ns,
                        "ctime": ctime_read(&st, &read), "hash": hex::encode(hash),
                    }),
                ),
            )?;
        }
        drop(held);
        Ok(())
    }

    pub(super) fn copy_note(&self, id: i64, line: Value) -> Result<()> {
        self.files_journal().add(id, line, self.now())
    }

    /// The work of one step of a copy job.
    pub(super) fn copy_job_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &crate::safe::Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        let plan: Plan = serde_json::from_value(job.body.clone())
            .map_err(|e| anyhow!("the Plan of this job cannot be read: {e}"))?;
        match step {
            Step::Count => {
                // Family's jobs stay in the Archive: what is on a drive is the owner's to change.
                if !(who.is_owner() || job.drive_from.is_empty() && job.drive_to.is_empty()) {
                    return Err(refused(format!(
                        "Changing a drive is for {} only. Nothing was copied.",
                        self.owner()
                    )));
                }
                self.copy_count(conn, who, job, &plan)
            }
            Step::Snapshot => {
                let point = self.ensure_restore_point(conn)?;
                self.copy_note(job.id, json!({"restorePoint": point}))
            }
            Step::Copy => self.copy_files(conn, gate, who, job, &plan),
            Step::Check => self.copy_check(job),
            Step::Index => self.copy_index(conn, job),
            Step::End | Step::Bin => Ok(()),
        }
    }

    /// The copy step: every folder and file of the work list not done yet.
    fn copy_files(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &crate::safe::Who,
        job: &FileJob,
        plan: &Plan,
    ) -> Result<()> {
        let id = job.id;
        let mut r = Replay::of(&self.files_journal().lines(id));
        let counted = r
            .counted
            .clone()
            .ok_or_else(|| anyhow!("the journal of job {id} has no work list"))?;
        let to_path = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        // The Archive, or a drive held for this step with its identity checked (T8).
        let sides = self.copy_sides(job)?;
        if sides.dst.is_read_only().unwrap_or(true) {
            return Err(refused(format!(
                "{} What was copied stays.",
                sides.read_only_words(&self.config.root.name)
            )));
        }
        // Asked for before the first change on the disk (03 section 8).
        if sides.to_archive() {
            reindex::want(conn, &[(&to_path, false)])?;
        }
        let (mut done_files, mut done_bytes, mut skipped) = r.done_counts();
        let mut dirs = Dirs {
            root: sides.dst.open_self().map_err(|e| anyhow!("{e}"))?,
            open: None,
            keys: None,
            src: Some(sides.src.open_self().map_err(|e| anyhow!("{e}"))?),
            src_inode: sides.inode_trusted(sides.reads_a_drive()),
            keep: sides.keep_free(),
            set_mode: sides.set_mode(),
            to: sides.to.clone(),
            fs: sides.to_fs,
            hidden: Vec::new(),
        };
        if let Some(up) = unsaved::on_the_way(conn, &sides.to, &sides.dst, &to_path)? {
            return Err(folder_unsaved(&up));
        }
        let mut tick = std::time::Instant::now();
        let save = |f: i64, b: i64, s: i64| -> Result<()> {
            conn.execute(
                "UPDATE file_jobs SET done_files=?2, done_bytes=?3, skipped=?4 WHERE id=?1",
                params![id, f, b, s],
            )?;
            Ok(())
        };
        save(done_files, done_bytes, skipped)?;
        // Planning AX 4: the folder each thing goes into is asked again at the copy step
        // (whether it is left alone), by the marks as they are then (read again when their
        // version changes), also after a restart. A folder refused there stays out, and so does
        // everything inside it.
        // A drive has no folders left alone: its paths are never the Archive's.
        let load_shield = || -> Result<crate::shield::Shield> {
            if sides.to_archive() {
                crate::shield::Shield::load(conn, &self.config.root)
            } else {
                Ok(crate::shield::Shield::default())
            }
        };
        let mut shield_at = crate::marks::version(conn)?;
        let mut shield = load_shield()?;
        let left_n: std::collections::HashSet<usize> = r.left.iter().map(|(n, _)| *n).collect();
        let mut out_folders: std::collections::HashSet<usize> = counted
            .work
            .iter()
            .filter(|w| w.folder && left_n.contains(&w.n))
            .map(|w| w.n)
            .collect();
        for w in &counted.work {
            if r.done.contains(&w.n) {
                continue;
            }
            if gate.stopping() {
                save(done_files, done_bytes, skipped)?;
                return Err(Stopped.into());
            }
            if super::stop_asked(conn, id)? {
                save(done_files, done_bytes, skipped)?;
                return Err(super::job::StopAsked.into());
            }
            let leave_out = |why: String| -> Result<()> {
                self.copy_note(id, json!({"left": {"n": w.n, "why": why}}))
            };
            if let Some(u) = w.up
                && out_folders.contains(&u)
            {
                leave_out("the folder it goes into was left out".into())?;
                if w.folder {
                    out_folders.insert(w.n);
                } else {
                    skipped += 1;
                    done_files += 1;
                    done_bytes += w.size;
                }
                r.done.insert(w.n);
                continue;
            }
            let into = match w.up {
                None => to_path.clone(),
                Some(u) => match r.folders.get(&u) {
                    Some(f) => f.to.clone(),
                    None => return Err(anyhow!("the folder of item {} was not made", w.n)),
                },
            };
            // The person as they are now, for each file and folder (T10).
            let person = match who.is_owner() {
                true => None,
                false => self.still_may(conn, who, &hex::decode(&w.from)?, &into, false)?,
            };
            let now = crate::marks::version(conn)?;
            if now != shield_at {
                shield = load_shield()?;
                shield_at = now;
            }
            let name = hex::decode(&w.name)?;
            // Its own place may be hidden since the count.
            let hidden = person
                .as_ref()
                .and_then(|seen| super::guard::name_allowed(seen, &join(&into, &name)).err());
            dirs.hidden = person.map(|seen| seen.hidden).unwrap_or_default();
            // A folder it goes inside is written into too (AX 6).
            let refusal = hidden
                .or_else(|| super::instant::writes_into(&shield, &into).err())
                .or_else(|| {
                    (w.folder && (w.inside || plan.taken.folder == FolderTaken::Inside))
                        .then(|| super::instant::writes_into(&shield, &join(&into, &name)).err())
                        .flatten()
                });
            if let Some(e) = refusal {
                let why = match e.downcast::<crate::safe::Refusal>() {
                    Ok(r) => r.text,
                    Err(e) => return Err(e),
                };
                leave_out(why)?;
                if w.folder {
                    out_folders.insert(w.n);
                } else {
                    skipped += 1;
                    done_files += 1;
                    done_bytes += w.size;
                }
                r.done.insert(w.n);
                continue;
            }
            // On a drive: its lock and its identity again, for this one thing (brief 18 b, g);
            // and the folder written into loses its scan word (brief 18 m).
            let _held = sides.hold(&self.config)?;
            if !sides.to_archive() {
                crate::drives::note_changed(conn, &sides.to, &into)?;
            }
            if w.folder {
                let f = self.place_folder(conn, id, &mut dirs, &r, w, &into, plan.taken)?;
                r.folders.insert(w.n, f);
                r.done.insert(w.n);
                continue;
            }
            let outcome = self.place_file(conn, id, &mut dirs, &r, w, &into, plan.taken)?;
            match outcome {
                Some(Decided::There(_)) | Some(Decided::Left(_)) => skipped += 1,
                // Not done, and its original stays; the job goes on with the next file.
                Some(Decided::Unsaved) => {
                    skipped += 1;
                    r.done.insert(w.n);
                    save(done_files, done_bytes, skipped)?;
                    continue;
                }
                _ => {}
            }
            r.done.insert(w.n);
            done_files += 1;
            done_bytes += w.size;
            if tick.elapsed().as_millis() >= TICK_MS {
                save(done_files, done_bytes, skipped)?;
                tick = std::time::Instant::now();
            }
        }
        save(done_files, done_bytes, skipped)?;
        self.folder_times(&sides.dst, &counted, &r);
        Ok(())
    }

    /// 11 A test 37 (T1b-2): each folder the copy made gets its source folder's modified time,
    /// deepest first, once everything inside it arrived. Only folders it made (not one it went
    /// inside), each found again by device and inode; a time that cannot be set is only a time.
    fn folder_times(&self, root: &Folder, counted: &Counted, r: &Replay) {
        let mut made: Vec<(&Work, &FolderDone)> = counted
            .work
            .iter()
            .filter(|w| w.folder)
            .filter_map(|w| r.folders.get(&w.n).filter(|f| f.made).map(|f| (w, f)))
            .collect();
        made.sort_by_key(|(_, f)| std::cmp::Reverse(f.to.len()));
        for (w, f) in made {
            let names: Vec<Vec<u8>> =
                f.to.split(|b| *b == b'/')
                    .filter(|n| !n.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect();
            let Ok(dir) = root.open_names(&names) else {
                continue;
            };
            let same = dir
                .stat_self()
                .is_ok_and(|st| (st.dev, st.ino) == (f.dev, f.ino));
            if same && let Err(e) = disk::set_folder_mtime(&dir, w.mtime) {
                tracing::warn!(problem = %e, "a copied folder's time could not be set");
            }
        }
    }

    /// Makes one folder of the work list (or goes inside the one there), never over anything.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_folder(
        &self,
        conn: &Connection,
        id: i64,
        dirs: &mut Dirs,
        r: &Replay,
        w: &Work,
        into: &[u8],
        taken: Taken,
    ) -> Result<FolderDone> {
        dirs.forget();
        let place = dirs.to.clone();
        let dir = dirs.at(into)?;
        let name = hex::decode(&w.name)?;
        let done = |to: Vec<u8>, st: Stat, made: bool| -> Result<FolderDone> {
            self.copy_note(
                id,
                json!({"folder": {"n": w.n, "to": hex::encode(&to), "dev": st.dev, "ino": st.ino, "made": made}}),
            )?;
            Ok(FolderDone {
                to,
                dev: st.dev,
                ino: st.ino,
                made,
            })
        };
        // A restart (planning AE SHOULD 6, closed in T1b-2): the folder this job was making is
        // its own only by the device and inode written down before it got its name: at that
        // name it was made; still at its part-name, it gets its name now. A journal of an older
        // version holds no device and inode: there an empty folder at that name is taken, as
        // before.
        let mut part_made: Option<(Vec<u8>, Stat)> = None;
        if let Some(m) = r.making_folder.get(&w.n) {
            match (m.dev, m.ino) {
                (Some(dev), Some(ino)) => {
                    if let Ok(Some(st)) = dir.stat_maybe(&m.name)
                        && st.kind == Kind::Folder
                        && (st.dev, st.ino) == (dev, ino)
                    {
                        let path = join(into, &m.name);
                        if unsaved::is(conn, &place, dir, &path, &st)? {
                            return Err(folder_unsaved(&path));
                        }
                        let Some(part) = &m.part else {
                            return done(path, st, true);
                        };
                        // Nobody knows whether its name was saved: it is given once more.
                        let back = disk::rename_new_told(
                            dir,
                            &m.name,
                            dir,
                            part,
                            "files_unname",
                            (dev, ino),
                        );
                        if back != Ok(disk::Renamed::Saved) {
                            // It may stand there under its name still: nothing goes into it later.
                            let failed = back == Ok(disk::Renamed::Unsaved);
                            unsaved::note_as(conn, &place, dir, &path, &st, failed)?;
                            return Err(folder_unsaved(&path));
                        }
                    }
                    if let Some(part) = &m.part
                        && let Ok(Some(st)) = dir.stat_maybe(part)
                        && st.kind == Kind::Folder
                        && (st.dev, st.ino) == (dev, ino)
                    {
                        part_made = Some((part.clone(), st));
                    }
                }
                _ => {
                    if let Ok(Some(st)) = dir.stat_maybe(&m.name)
                        && st.kind == Kind::Folder
                        && dir
                            .open(&m.name)
                            .and_then(|d| d.names())
                            .is_ok_and(|n| n.is_empty())
                    {
                        return done(join(into, &m.name), st, true);
                    }
                }
            }
        }
        let mut names = dir.names().map_err(|e| anyhow!("{e}"))?;
        if w.inside || taken.folder == FolderTaken::Inside {
            let key = crate::db::name_key(&name);
            if let Some(there) = names.iter().find(|n| crate::db::name_key(n) == key)
                && let Ok(st) = dir.stat(there)
                && st.kind == Kind::Folder
            {
                let path = join(into, there);
                if unsaved::is(conn, &place, dir, &path, &st)? {
                    return Err(folder_unsaved(&path));
                }
                return done(path, st, false);
            }
        }
        // Asked before anything is made: the name itself may be one that is refused.
        let seen = self.seen_of_job(conn, id)?;
        super::guard::name_allowed(&seen, &join(into, &name))?;
        let mode = (w.mode & 0o777) | 0o700;
        // Made under a part-name first, written down with its device and inode, then named.
        let (part, part_st) = match part_made {
            Some(p) => p,
            None => {
                let part = format!(
                    "{}folder-{id}-{}",
                    String::from_utf8_lossy(crate::scan::walk::PART_FILE),
                    w.n
                )
                .into_bytes();
                let st = disk::make_part_folder(dir, &part, mode).map_err(|e| {
                    refused(format!(
                        "The folder {} could not be made: {}. What was copied stays.",
                        super::instant::quoted(&name),
                        super::instant::plain(e)
                    ))
                })?;
                (part, st)
            }
        };
        for _ in 0..5 {
            let keys = names.iter().map(|n| crate::db::name_key(n)).collect();
            let free = super::upload::free_and_allowed(&seen, into, &keys, &name, true)?;
            self.copy_note(
                id,
                json!({"making_folder": {"n": w.n, "as": hex::encode(&free), "part": hex::encode(&part), "dev": part_st.dev, "ino": part_st.ino, "in": hex::encode(into)}}),
            )?;
            // Test builds only: the naming fails as a disk error would.
            let named = if crate::safe::failpoint::fails("name_part_folder") {
                Err(rustix::io::Errno::IO)
            } else {
                disk::rename_new_told(
                    dir,
                    &part,
                    dir,
                    &free,
                    "copy_folder",
                    (part_st.dev, part_st.ino),
                )
            };
            match named {
                Ok(disk::Renamed::Unsaved) => {
                    // Nothing is in it yet: it goes again, and where it cannot, it is known.
                    let path = join(into, &free);
                    unsaved::note(conn, &place, dir, &path, &part_st)?;
                    let _ = disk::remove_made_folder(dir, &free, part_st.dev, part_st.ino);
                    return Err(folder_unsaved(&path));
                }
                Ok(disk::Renamed::Saved) => {
                    let st = dir.stat(&free).map_err(|e| anyhow!("{e}"))?;
                    let path = join(into, &free);
                    unsaved::named(conn, &place, dir, &path, &st, true);
                    return done(path, st, true);
                }
                // Made by someone else in this instant: the next free name.
                Err(rustix::io::Errno::EXIST) => {
                    names = dir.names().map_err(|e| anyhow!("{e}"))?;
                }
                Err(e) => {
                    return Err(refused(format!(
                        "The folder {} could not be made: {}. What was copied stays.",
                        super::instant::quoted(&free),
                        super::instant::plain(e)
                    )));
                }
            }
        }
        Err(refused(format!(
            "The folder {} could not be made: its name kept being taken. What was copied stays.",
            super::instant::quoted(&name)
        )))
    }

    /// What a file does at `name` in `dir`: copied under it, or under the next free name, or
    /// already there (the same content), or left out (11 A). Nothing there is ever replaced.
    /// `there_as`: the name in `dir` that is `name` in any capitals, if one is (planning AE
    /// MUST 3: a name taken in any capitals is taken, as for folders and moves).
    #[allow(clippy::too_many_arguments)]
    fn decide(
        &self,
        conn: &Connection,
        place: &crate::places::Place,
        into: &[u8],
        dir: &Folder,
        name: &[u8],
        there_as: Option<Vec<u8>>,
        w: &Work,
        src: &std::os::fd::OwnedFd,
        taken: Taken,
        hidden: &[Vec<String>],
    ) -> Result<Decided> {
        let Some(there_name) = there_as else {
            return Ok(Decided::Go(name.to_vec()));
        };
        let Some(there) = dir.stat_maybe(&there_name).map_err(|e| anyhow!("{e}"))? else {
            // Gone since the folder was read: the name is free again; taken in the next
            // instant, the naming refuses and this is asked again.
            return Ok(Decided::Go(name.to_vec()));
        };
        // One that may not be on the disk is no copy to rely on, whatever it holds.
        if there.kind == Kind::File
            && there.size == w.size
            && !unsaved::is(conn, place, dir, &join(into, &there_name), &there)?
        {
            let fd = dir.open_file(&there_name).map_err(|e| anyhow!("{e}"))?;
            let theirs = disk::hash_open(&fd).map(|(h, _)| h);
            let ours = disk::hash_open(src).map(|(h, _)| h);
            if let (Ok(a), Ok(b)) = (theirs, ours)
                && a == b
            {
                return Ok(Decided::There(there_name));
            }
        }
        match taken.file {
            FileTaken::Leave => Ok(Decided::Left(format!(
                "{} is taken there by another {}",
                super::instant::quoted(&there_name),
                if there.kind == Kind::Folder {
                    "folder"
                } else {
                    "file"
                }
            ))),
            FileTaken::Number => {
                let names = dir.names().map_err(|e| anyhow!("{e}"))?;
                let free = free_name_in(&names, name, false, into, hidden)?;
                Ok(Decided::Go(free))
            }
        }
    }

    /// Copies one file of the work list into the folder at `into`. None: copied; else what
    /// became of it instead (already there, or left out), as written in the journal.
    #[allow(clippy::too_many_arguments)]
    fn place_file(
        &self,
        conn: &Connection,
        id: i64,
        dirs: &mut Dirs,
        r: &Replay,
        w: &Work,
        into: &[u8],
        taken: Taken,
    ) -> Result<Option<Decided>> {
        let from = hex::decode(&w.from)?;
        let left = |why: String| -> Result<Option<Decided>> {
            self.copy_note(id, json!({"left": {"n": w.n, "why": why}}))?;
            Ok(Some(Decided::Left(why)))
        };
        // A read error of the disk is never "not there" nor one file left out: the job hears
        // it (planning, T8 part 4, question B).
        let disk_error = |e: rustix::io::Errno| {
            anyhow::Error::new(e).context(crate::safe::transfer::IoAt::Source)
        };
        let found = match crate::safe::verify::find(dirs.src(), &from) {
            Ok(f) => f,
            Err(e @ (rustix::io::Errno::IO | rustix::io::Errno::ROFS)) => {
                return Err(disk_error(e));
            }
            Err(_) => return left("it is not there any more".into()),
        };
        if found.stat.kind != Kind::File
            || (found.stat.size, found.stat.mtime_ns) != (w.size, w.mtime)
            || (dirs.src_inode && (found.stat.dev, found.stat.ino) != (w.dev, w.ino))
        {
            return left("it changed after it was counted".into());
        }
        let src = match found.parent.open_file(&found.name) {
            Ok(fd) => fd,
            Err(e @ rustix::io::Errno::IO) => return Err(disk_error(e)),
            Err(e) => return left(format!("it cannot be read: {}", super::instant::plain(e))),
        };
        if disk::open_for_writing(&src) == disk::Writer::Somebody {
            return left("it is open in another program".into());
        }
        let name = hex::decode(&w.name)?;
        let there_as = dirs.taken_as(into, &name)?;
        let (keep, set_mode, to_place) = (dirs.keep, dirs.set_mode, dirs.to.clone());
        let (fs, hidden) = (dirs.fs, dirs.hidden.clone());
        let dir = dirs.at(into)?;
        let made_line =
            |saved: bool,
             to_name: &[u8],
             st: &Stat,
             ctime: Option<i64>,
             hash: &[u8],
             part: &[u8],
             source: Option<&Stat>|
             -> Result<()> {
                let source = source.map(|s| json!([s.dev, s.ino, s.size, s.mtime_ns, s.ctime_ns]));
                self.copy_note(
                id,
                super::copy_list::named_line(saved, json!({
                    "source": source,
                    "part": hex::encode(part), "n": w.n, "to": hex::encode(join(into, to_name)),
                    "dev": st.dev, "ino": st.ino, "size": st.size, "mtime": st.mtime_ns,
                    "ctime": ctime, "hash": hex::encode(hash),
                })),
            )
            };
        // A restart: the copy was named just before the stop. It was read back before it was
        // named; it is known by its device and inode at the name it was to get.
        if let Some(m) = r.making.get(&w.n)
            && let Ok(Some(st)) = dir.stat_maybe(&m.to_name)
            && st.kind == Kind::File
            && (st.dev, st.ino) == (m.dev, m.ino)
        {
            let path = join(into, &m.to_name);
            let as_copied = as_named(fs, &st, w.size, w.mtime);
            let how = unsaved::name_again(conn, &to_place, dir, &path, &m.part, &st, as_copied)?;
            if !matches!(how, Again::Gone) {
                let st = dir.stat(&m.to_name).map_err(|e| anyhow!("{e}"))?;
                let fd = dir.open_file(&m.to_name).map_err(|e| anyhow!("{e}"))?;
                let (hash, read) = disk::hash_open(&fd).map_err(|e| anyhow!("{e}"))?;
                let saved = matches!(how, Again::Saved);
                made_line(
                    saved,
                    &m.to_name,
                    &st,
                    ctime_read(&st, &read),
                    &hash,
                    &m.part,
                    None,
                )?;
                dirs.named(&m.to_name);
                return Ok((!saved).then_some(Decided::Unsaved));
            }
        }
        let mut to_name = match self.decide(
            conn, &to_place, into, dir, &name, there_as, w, &src, taken, &hidden,
        )? {
            Decided::Go(n) => n,
            Decided::There(n) => {
                // On a drive that was away the numbers are other ones: the same content at
                // the name this file was getting is the job's own copy, cut at its naming.
                // It is no copy to rely on before it was named once more (ruling CY 2).
                if let Some(m) = r.making.get(&w.n).filter(|m| m.to_name == n) {
                    let st = dir.stat(&n).map_err(|e| anyhow!("{e}"))?;
                    let path = join(into, &n);
                    let is = (st.size, st.mtime_ns);
                    let how = unsaved::name_again(conn, &to_place, dir, &path, &m.part, &st, is)?;
                    if matches!(how, Again::Gone) {
                        return left("its name was taken there in that moment".into());
                    }
                    if !matches!(how, Again::Saved) {
                        let fd = dir.open_file(&n).map_err(|e| anyhow!("{e}"))?;
                        let (hash, read) = disk::hash_open(&fd).map_err(|e| anyhow!("{e}"))?;
                        made_line(false, &n, &st, ctime_read(&st, &read), &hash, &m.part, None)?;
                        return Ok(Some(Decided::Unsaved));
                    }
                }
                self.copy_note(
                    id,
                    json!({"there": {"n": w.n, "to": hex::encode(join(into, &n))}}),
                )?;
                return Ok(Some(Decided::There(n)));
            }
            Decided::Left(why) => return left(why),
            Decided::Unsaved => return Err(anyhow!("a copy is asked for only once")),
        };
        let free = crate::drives::free_space(dir)?;
        if free < w.size.saturating_add(keep) {
            // A drive that fills up stops the job; what was copied stays (brief 18 k).
            if to_place != crate::places::Place::Archive {
                return Err(super::copy_sides::Full.into());
            }
            return Err(refused(format!(
                "the disk is nearly full ({} free)",
                size_words(free)
            )));
        }
        let base = [transfer::prefix("files", id), w.n.to_string().into_bytes()].concat();
        let part_name =
            transfer::free_name(dir, &base, "-", "no free name for a part-file of the copy")?;
        let filled =
            transfer::copy_across(&src, &found.stat, dir, part_name, set_mode, |p: &Part| {
                let mut line = super::recover::making(&to_place, into, p);
                line["making"]["n"] = json!(w.n);
                // The planned size: a part-file left on a drive is removed only up to it (BT.1 3).
                line["making"]["size"] = json!(w.size);
                line["making"]["as"] = json!(hex::encode(&to_name));
                self.copy_note(id, line)?;
                crate::safe::failpoint::hit("files_making");
                Ok(())
            })
            .map_err(|e| {
                // The drive filled up: the part-file was taken away; the job stops (brief 18 k).
                let full = e.chain().any(|c| {
                    c.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOSPC)
                });
                if full && to_place != crate::places::Place::Archive {
                    super::copy_sides::Full.into()
                } else {
                    e
                }
            })?;
        let (part, hash, source_facts, copy_held) = match filled {
            Filled::Whole {
                part,
                hash,
                source,
                held,
            } => (part, hash, source, held),
            Filled::Bad { part, removed, why } => {
                self.copy_note(
                    id,
                    json!({"dropped": {"part": hex::encode(&part.name), "removed": removed}}),
                )?;
                return left(why);
            }
        };
        let drop_part = |why: Option<String>| -> Result<()> {
            let removed = part.remove(dir).unwrap_or(false);
            self.copy_note(
                id,
                json!({"dropped": {"part": hex::encode(&part.name), "removed": removed}}),
            )?;
            if let Some(why) = why {
                self.copy_note(id, json!({"left": {"n": w.n, "why": why}}))?;
            }
            Ok(())
        };
        crate::safe::failpoint::slow("files_read_back_look");
        let copy_held = copy_held.filter(transfer::Held::as_read);
        let mut tries = 0;
        let how = loop {
            match part.name_as(dir, dir, &to_name, "files_copy_name") {
                Ok(how) => break how,
                Err(rustix::io::Errno::EXIST) if tries < 5 => {
                    tries += 1;
                    // Taken in this instant: settled again, as before the copy, from the
                    // folder as it is now.
                    let there_as = name_keys(dir)?.remove(&crate::db::name_key(&name));
                    match self.decide(
                        conn, &to_place, into, dir, &name, there_as, w, &src, taken, &hidden,
                    )? {
                        Decided::Go(n) => {
                            to_name = n;
                            self.copy_note(
                                id,
                                json!({"renaming": {"n": w.n, "as": hex::encode(&to_name)}}),
                            )?;
                        }
                        Decided::There(n) => {
                            drop_part(None)?;
                            self.copy_note(
                                id,
                                json!({"there": {"n": w.n, "to": hex::encode(join(into, &n))}}),
                            )?;
                            return Ok(Some(Decided::There(n)));
                        }
                        Decided::Left(why) => {
                            drop_part(Some(why.clone()))?;
                            return Ok(Some(Decided::Left(why)));
                        }
                        Decided::Unsaved => {
                            return Err(anyhow!("a copy is asked for only once"));
                        }
                    }
                }
                Err(e) => {
                    drop_part(None)?;
                    return Err(refused(format!(
                        "The copy of {} could not be named: {}. What was copied so far stays",
                        said(&from),
                        super::instant::plain(e)
                    )));
                }
            }
        };
        crate::safe::failpoint::hit("files_named");
        crate::safe::failpoint::slow("files_named_look");
        let st = dir.stat(&to_name).unwrap_or(Stat {
            kind: Kind::File,
            size: w.size,
            mtime_ns: w.mtime,
            dev: part.dev,
            ino: part.ino,
            ..Stat::default()
        });
        if how == disk::Renamed::Unsaved {
            // Written down before anything else can read it as a copy like the others.
            unsaved::note(conn, &to_place, dir, &join(into, &to_name), &st)?;
        } else {
            unsaved::named(conn, &to_place, dir, &join(into, &to_name), &st, true);
        }
        // A test build can play the `made` line failing to be written after the naming.
        if crate::safe::failpoint::fails("files_made_write") {
            return Err(anyhow::anyhow!(
                "the journal could not be written: a test made it fail"
            ));
        }
        // Without the change time the fingerprint is not kept for the copy: the index step reads
        // it as not checked yet.
        let ctime = copy_held.filter(|h| h.is(&st)).and_then(|_| {
            super::copy_list::ctime_of_made(&st, (part.dev, part.ino), w.size, Some(w.mtime))
        });
        let saved = how == disk::Renamed::Saved;
        made_line(
            saved,
            &to_name,
            &st,
            ctime,
            &hash,
            &part.name,
            source_facts.as_ref(),
        )?;
        dirs.named(&to_name);
        if saved {
            return Ok(None);
        }
        // A drive is asked again whether it can be written, and the job goes on or stops there.
        if to_place != crate::places::Place::Archive {
            return Err(anyhow::Error::new(rustix::io::Errno::IO)
                .context(crate::safe::transfer::IoAt::Finish));
        }
        Ok(Some(Decided::Unsaved))
    }
}
