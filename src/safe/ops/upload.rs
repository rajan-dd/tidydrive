//! Upload (group 3 T5, file 12 BL.2): files from the browser into a folder of the Archive.
//!
//! The Plan lists the browser's files (names, sizes, and the folders of a dropped folder) and
//! keeps the work list they arrive by, as a copy job's count step would (`copy_list::Counted`).
//! The press makes the job `receiving`: it does not wait for the worker, which goes on with
//! copies, moves and merges. Then one request per file (`receive`): the file's place comes
//! from the Plan, never from the request; it goes into a part-file made with O_EXCL and
//! written down with its device and inode before a byte goes in; it is fingerprinted while it
//! is written, read back, and named without replacing anything, "name (2)" where its name is
//! taken in any capitals. The journal lines are a copy job's (`making_folder`, `folder`,
//! `making`, `made`, `dropped`, `left`), so the end, History, Undo and the clean-up after a
//! restart are a copy's.
//!
//! The job ends by one rule (BL.2 f): when every file of the Plan is made or refused, the
//! server ends it; Stop ends it early; no file for `IDLE_SECS` ends it as stopped (BL.2 b).

use super::copy_list::{Counted, FolderDone, Replay, Work};
use super::plan::{Plan, enough};
use super::plan_wire::{FolderTaken, Taken, UploadWire};
use super::refs::said;
use super::{FileJob, State, load};
use crate::places::{self, FsKind};
use crate::safe::disk::{self, Kind, NewFile, Stat};
use crate::safe::transfer::{self, Part};
use crate::safe::{Engine, Refusal, Who, count, reindex, size_words};
use crate::shield::parent;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

/// One file of an upload is at most this big (64 GiB).
pub const MOST_FILE: i64 = 64 << 30;
/// An upload holds at most this many files (as a copy job: `copy::MOST_FILES`).
pub const MOST_ENTRIES: usize = super::copy::MOST_FILES as usize;
/// A `receiving` job that gets no byte for this long ends as stopped (BL.2 b).
pub const IDLE_SECS: i64 = 600;
/// The one answer for a job that is not receiving, is someone else's, or is not there
/// (BL.2 d): it says nothing of which.
pub const NOT_WAITING: &str = "There is no upload like that waiting for files.";
/// Said when a file of the Plan comes a second time.
pub const SENT_ALREADY: &str = "That file of the upload was sent already.";
/// Said in the job's words and History when no file came for `IDLE_SECS`.
pub const IDLE_WORDS: &str = "No file arrived for 10 minutes, so the upload ended";
/// Said when the person stopped the upload.
pub const STOPPED_WORDS: &str = "Stopped by the person";
/// Why an upload to a drive ended when the drive went away (planning BT.1 5).
pub const DRIVE_GONE: &str = "The drive is gone";

/// The upload part of a Plan: the work list (folders before what is in them) and, for each of
/// the browser's files in its order, the work item it is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadPlan {
    pub work: Vec<Work>,
    pub entries: Vec<usize>,
}

/// An answer the route gives as "not there" (404) rather than "not now".
#[derive(Debug)]
pub struct NotThere(pub String);

impl std::fmt::Display for NotThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotThere {}

/// A request that does not fit the Plan: the size or the length sent (400).
#[derive(Debug)]
pub struct BadRequest(pub String);

impl std::fmt::Display for BadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadRequest {}

/// What the program keeps of the uploads that are receiving, in memory while they receive
/// (round 1, MUST 4: no file reads the journal or parses the Plan again): each job's work list,
/// the files made or refused ("settled") and those in flight, asked under one lock; when the
/// last byte came; the files being named; whether the job is being ended.
#[derive(Default)]
pub struct Uploads {
    inner: Mutex<HashMap<i64, Live>>,
    /// Told when a file has been named (`upload_end` waits for files being named).
    named: Condvar,
    /// Folders of a dropped folder are made one at a time, so two files cannot both make one.
    folders: Mutex<()>,
    /// A job is ended once.
    ending: Mutex<()>,
}

/// One receiving upload.
struct Live {
    who: String,
    to: Vec<u8>,
    up: Arc<UploadPlan>,
    /// How many files (not folders) the Plan has.
    files: usize,
    /// Made or refused: each file is settled once (the end rule, BL.2 f).
    settled: HashSet<usize>,
    flight: HashSet<usize>,
    /// Files past their last check and being named now (round 1, MUST 1).
    naming: usize,
    last: i64,
    ending: bool,
    folders: HashMap<usize, FolderDone>,
    /// An upload to a drive (T8): its key and the device of the Plan.
    drive: Option<(String, i64)>,
}

impl Uploads {
    fn with<T>(&self, f: impl FnOnce(&mut HashMap<i64, Live>) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Whether the job is being ended (stopped, idle) or over: a file in flight stops.
    pub fn ending(&self, job: i64) -> bool {
        self.with(|m| m.get(&job).is_none_or(|l| l.ending))
    }

    /// A file left out (or cut): not in flight, settled.
    fn settle(&self, job: i64, n: usize) {
        self.with(|m| {
            if let Some(l) = m.get_mut(&job) {
                l.flight.remove(&n);
                l.settled.insert(n);
            }
        });
        self.named.notify_all();
    }
}

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    if a.is_empty() {
        b.to_vec()
    } else {
        [a, b"/", b].concat()
    }
}

/// The names of one upload entry: its folders and its name, each checked as a name typed for
/// the target (BL.2 e: `check_name`, our own names refused, no empty name, no "." or "..", no
/// slash inside a name).
fn entry_names(f: &UploadWire, fs: FsKind) -> Result<(Vec<Vec<u8>>, Vec<u8>)> {
    let bad = || refused("A file's name cannot be read.");
    let name = hex::decode(&f.name).map_err(|_| bad())?;
    if name.contains(&b'/') {
        return Err(refused("A name cannot hold a slash."));
    }
    let mut folders = Vec::new();
    if let Some(rel) = &f.rel {
        let rel = hex::decode(rel).map_err(|_| bad())?;
        if !rel.is_empty() {
            for part in rel.split(|b| *b == b'/') {
                if part.is_empty() {
                    return Err(refused("A folder of a dropped folder has no name."));
                }
                places::check_name(part, fs)?;
                folders.push(part.to_vec());
            }
        }
    }
    places::check_name(&name, fs)?;
    Ok((folders, name))
}

/// The work list of an upload: each folder once, before what is in it; each file in the
/// order the browser sends them. Gives the work list, the work item of each entry, the files
/// and the bytes.
pub fn work_list(files: &[UploadWire], fs: FsKind) -> Result<UploadPlan> {
    if files.is_empty() {
        return Err(refused("Choose the files to upload."));
    }
    if files.len() > MOST_ENTRIES {
        return Err(refused(format!(
            "An upload takes at most {} files at once. Choose fewer.",
            count(MOST_ENTRIES as i64, "file", "files")
        )));
    }
    let mut work: Vec<Work> = Vec::new();
    let mut folder_n: HashMap<Vec<Vec<u8>>, usize> = HashMap::new();
    let mut paths: HashSet<Vec<u8>> = HashSet::new();
    let mut entries = Vec::new();
    for f in files {
        if f.size < 0 {
            return Err(refused("A file's size cannot be read."));
        }
        if f.size > MOST_FILE {
            return Err(refused(format!(
                "A file of an upload may be at most {}.",
                size_words(MOST_FILE)
            )));
        }
        let (folders, name) = entry_names(f, fs)?;
        let mut up: Option<usize> = None;
        for depth in 1..=folders.len() {
            let key = folders[..depth].to_vec();
            if let Some(n) = folder_n.get(&key) {
                up = Some(*n);
                continue;
            }
            let n = work.len();
            work.push(Work {
                n,
                up,
                from: hex::encode(key.join(&b'/')),
                name: hex::encode(&folders[depth - 1]),
                folder: true,
                inside: false,
                size: 0,
                mtime: 0,
                dev: 0,
                ino: 0,
                mode: 0o755,
            });
            folder_n.insert(key, n);
            up = Some(n);
        }
        let path = join(&folders.join(&b'/'), &name);
        // Two files of one upload at one place, in any capitals: the second would be numbered
        // silently, so the Plan says it instead.
        if !paths.insert(crate::db::name_key(&path).into_bytes()) {
            return Err(refused(format!(
                "Two of the files chosen are both {}. Choose one of them.",
                said(&path)
            )));
        }
        let n = work.len();
        work.push(Work {
            n,
            up,
            from: hex::encode(&path),
            name: hex::encode(&name),
            folder: false,
            inside: false,
            size: f.size,
            mtime: 0,
            dev: 0,
            ino: 0,
            mode: 0o644,
        });
        entries.push(n);
    }
    Ok(UploadPlan { work, entries })
}

impl UploadPlan {
    pub fn files(&self) -> i64 {
        self.entries.len() as i64
    }

    pub fn bytes(&self) -> i64 {
        self.work.iter().filter(|w| !w.folder).map(|w| w.size).sum()
    }

    fn counted(&self) -> Counted {
        Counted {
            work: self.work.clone(),
            files: self.files(),
            bytes: self.bytes(),
            left: Vec::new(),
        }
    }
}

/// The work items a file needs before it: its folders, outermost first.
fn chain(work: &[Work], n: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut up = work.get(n).and_then(|w| w.up);
    while let Some(u) = up {
        out.push(u);
        up = work.get(u).and_then(|w| w.up);
    }
    out.reverse();
    out
}

/// A file of an upload being received: its part-file, written down, filling. Dropped before
/// it was finished or cut (the request ended between its start and its writer, round 1 MUST
/// 3), it cleans up after itself: the part-file goes by device and inode, the `dropped` and
/// `left` lines are written, and the file is settled as refused.
pub struct Receiving {
    job: i64,
    n: usize,
    work: Work,
    into: Vec<u8>,
    dir: disk::Folder,
    file: Option<NewFile>,
    part: Part,
    written: i64,
    uploads: Arc<Uploads>,
    data_dir: PathBuf,
    at: i64,
    /// Finished or cut: nothing left to clean.
    over: bool,
    /// An upload to a drive: its key and the device of the Plan (T8).
    drive: Option<(String, i64)>,
}

impl Receiving {
    /// Adds the next bytes. More than the Plan's size is refused.
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.written = self.written.saturating_add(bytes.len() as i64);
        if self.written > self.work.size {
            return Err(anyhow!("more bytes came than the file has"));
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| anyhow!("the part-file is closed"))?;
        // Test builds: the drive's write error (code review round 1 SHOULD 3).
        let wrote = if crate::safe::failpoint::fails("upload_write_eio") {
            Err(rustix::io::Errno::IO)
        } else {
            file.write(bytes)
        };
        // The disk's own error is kept in the chain (ruling B reads it); the words are plain.
        wrote.map_err(|e| {
            anyhow::Error::new(e).context(format!(
                "it could not be written: {}",
                super::instant::plain(e)
            ))
        })
    }

    pub fn job(&self) -> i64 {
        self.job
    }
}

impl Drop for Receiving {
    fn drop(&mut self) {
        if self.over {
            return;
        }
        drop(self.file.take());
        let removed = self.part.remove(&self.dir).unwrap_or(false);
        let journal = crate::safe::journal::Journal::jobs(&self.data_dir);
        let _ = journal.add(
            self.job,
            json!({"dropped": {"part": hex::encode(&self.part.name), "removed": removed}}),
            self.at,
        );
        let _ = journal.add(
            self.job,
            json!({"left": {"n": self.n, "why": "the browser stopped sending it before it began"}}),
            self.at,
        );
        self.uploads.settle(self.job, self.n);
    }
}

impl Engine {
    /// The upload part of a Plan (`make_plan`): the work list, the lines (names taken at the
    /// top of the target, folders to be made, the bytes and the free space) and the button.
    pub(super) fn upload_plan(
        &self,
        plan: &mut Plan,
        files: &[UploadWire],
        to: Option<&crate::places::Open>,
        fs: FsKind,
    ) -> Result<()> {
        let up = work_list(files, fs)?;
        plan.files = up.files();
        plan.bytes = up.bytes();
        let target = plan.to.as_ref().map(super::plan::said).unwrap_or_default();
        plan.button = format!("Upload {} to {target}", count(plan.files, "file", "files"));
        plan.lines.clear();
        plan.lines.push(format!(
            "{} ({}) in all.",
            count(plan.files, "file", "files"),
            size_words(plan.bytes)
        ));
        let folders = up.work.iter().filter(|w| w.folder).count() as i64;
        if folders > 0 {
            plan.lines.push(format!(
                "{} made in {target}, as in what was chosen.",
                count(folders, "folder is", "folders are")
            ));
        }
        if let Some(places::Thing::Folder(dir)) = to.map(|o| &o.thing) {
            // The names at the top of the target as they are now: each one taken in any
            // capitals arrives numbered (nothing is ever replaced; a folder is never mixed in).
            if let Ok(Some(names)) = dir.names_up_to(places::MOST_NAMES) {
                let mut keys: HashSet<String> =
                    names.iter().map(|(n, _)| crate::db::name_key(n)).collect();
                for w in up.work.iter().filter(|w| w.up.is_none()) {
                    let name = hex::decode(&w.name)?;
                    let free = super::instant::first_free_in(&keys, &name, w.folder)?;
                    if free != name {
                        plan.lines.push(format!(
                            "{} is taken there: it arrives as {}.",
                            super::instant::quoted(&name),
                            super::instant::quoted(&free)
                        ));
                    }
                    keys.insert(crate::db::name_key(&free));
                }
            }
            let names: Vec<Vec<u8>> = plan
                .to
                .as_ref()
                .map(|t| crate::drives::split_all(&t.path_bytes()))
                .unwrap_or_default();
            // On a drive: its top under its lock, the very drive of the Plan (T8); it keeps
            // the smaller of 256 MiB and 5 percent free (BT.1 6).
            let drive = match to.map(|o| &o.place) {
                Some(crate::places::Place::Drive(key)) => {
                    Some((key.clone(), to.map_or(0, |o| o.dev)))
                }
                _ => None,
            };
            let (_lock, top, keep) = self.upload_top(&drive)?;
            let target_dir = top
                .open_names(&names)
                .map_err(|e| refused(format!("The folder cannot be opened: {e}")))?;
            let free = crate::drives::free_space(&target_dir)?;
            plan.free = Some(free);
            if drive.is_some() {
                if free < plan.bytes.saturating_add(keep) {
                    plan.problem = format!(
                        "There is not enough space on the drive: {} to upload, {} free, and {} is kept free.",
                        size_words(plan.bytes),
                        size_words(free),
                        size_words(keep)
                    );
                }
                if to.is_some_and(|o| o.fs_kind == FsKind::Windows(places::WinFs::Vfat))
                    && up
                        .work
                        .iter()
                        .any(|w| !w.folder && w.size > super::copy_sides::FAT_MOST)
                {
                    plan.problem = format!(
                        "A file of 4 GiB or more cannot go onto this drive: {}. Nothing was changed.",
                        super::copy_sides::TOO_LARGE
                    );
                }
            } else if !enough(free, plan.bytes) {
                plan.problem = format!(
                    "There is not enough space: {} to upload, {} free, and 1 GB is kept free.",
                    size_words(plan.bytes),
                    size_words(free)
                );
            }
        }
        plan.upload = Some(up);
        Ok(())
    }

    /// The press of an upload's Plan, under the run's checks: the job receives files from now
    /// on (it does not wait for the worker). Its work list goes into its journal, the restore
    /// point is made, and the settling scan is asked for before the first file (03 section 8).
    /// What the job needs while it receives is kept in memory from here (`Uploads`).
    pub(super) fn upload_start(&self, conn: &Connection, id: i64, plan: &Plan) -> Result<()> {
        let up = plan
            .upload
            .as_ref()
            .ok_or_else(|| refused("This Plan has no files to upload. Make a new one."))?;
        // An upload to a drive (T8, brief 18 n): the drive there, the same one, open for
        // changes and probed; no restore point (a drive has none) and no scan of the Archive.
        let drive = match plan
            .to
            .as_ref()
            .map(|t| crate::places::Place::parse(&t.place))
        {
            Some(Some(crate::places::Place::Drive(key))) => {
                let dev = plan.to.as_ref().map_or(0, |t| t.dev);
                drop(self.upload_top(&Some((key.clone(), dev)))?);
                Some((key, dev))
            }
            _ => None,
        };
        if drive.is_none() {
            let root = self.root()?;
            if root.is_read_only().unwrap_or(true) {
                return Err(refused(format!(
                    "{} is mounted read-only, so nothing can be uploaded. Nothing was changed.",
                    self.config.root.name
                )));
            }
        }
        let who: String = conn.query_row(
            "SELECT json_extract(who,'$.key') FROM file_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let point = if drive.is_none() {
            let p = self.ensure_restore_point(conn)?;
            reindex::want(conn, &[(&to, false)])?;
            Some(p)
        } else {
            None
        };
        let claimed = conn.execute(
            "UPDATE file_jobs SET state='receiving', step='copy', started=?2
              WHERE id=?1 AND state='planned'",
            params![id, self.now()],
        )?;
        if claimed == 0 {
            return Err(refused("That Plan was used already. Make a new one."));
        }
        super::recover::live_here(id, self.files_journal().lines(id).len());
        if let Some(point) = point {
            self.copy_note(id, json!({"restorePoint": point}))?;
        }
        self.copy_note(id, json!({"counted": up.counted()}))?;
        let now = self.now();
        let files = up.work.iter().filter(|w| !w.folder).count();
        self.uploads.with(|m| {
            m.insert(
                id,
                Live {
                    who,
                    to,
                    up: Arc::new(up.clone()),
                    files,
                    settled: HashSet::new(),
                    flight: HashSet::new(),
                    naming: 0,
                    last: now,
                    ending: false,
                    folders: HashMap::new(),
                    drive,
                },
            );
        });
        Ok(())
    }

    /// The start of one file of a receiving upload: the person's own job, a file of its Plan,
    /// neither made nor refused nor in flight (asked under one lock, round 1 MUST 4), with the
    /// size the Plan holds; its folders are made (once, numbered where taken, never mixed into a
    /// folder that is there); its part-file is made and written down with its device and inode
    /// before a byte goes in. A size that is not the Plan's (the file changed on the computer
    /// since the Plan) refuses that file, in words, and the job ends by its one rule (MUST 5).
    pub fn upload_begin(
        &self,
        conn: &Connection,
        who: &Who,
        id: i64,
        entry: usize,
        size: i64,
    ) -> Result<Receiving> {
        enum Ask {
            Go(Arc<UploadPlan>, usize, Vec<u8>, Option<(String, i64)>),
            Wrong(usize, i64),
        }
        let now = self.now();
        crate::safe::failpoint::slow("upload_take");
        let ask = self.uploads.with(|m| -> Result<Ask> {
            let live = m
                .get_mut(&id)
                .filter(|l| !l.ending && l.who == who.key())
                .ok_or_else(|| NotThere(NOT_WAITING.into()))?;
            let n = *live
                .up
                .entries
                .get(entry)
                .ok_or_else(|| NotThere("That file is not in this upload's Plan.".into()))?;
            if live.settled.contains(&n) || live.flight.contains(&n) {
                return Err(refused(SENT_ALREADY));
            }
            let want = live.up.work[n].size;
            if size != want {
                live.settled.insert(n);
                return Ok(Ask::Wrong(n, want));
            }
            live.flight.insert(n);
            live.last = now;
            Ok(Ask::Go(
                live.up.clone(),
                n,
                live.to.clone(),
                live.drive.clone(),
            ))
        })?;
        let (up, n, to, drive) = match ask {
            Ask::Go(up, n, to, drive) => (up, n, to, drive),
            Ask::Wrong(n, want) => {
                let words = format!(
                    "it changed on the computer since the Plan: {} now, {} in the Plan",
                    size_words(size),
                    size_words(want)
                );
                let _ = self.copy_note(id, json!({"left": {"n": n, "why": words}}));
                let _ = conn.execute("UPDATE file_jobs SET skipped=skipped+1 WHERE id=?1", [id]);
                let _ = self.upload_maybe_end(conn, id);
                return Err(BadRequest(format!(
                    "The file was not kept: {words}. Make a new Plan to upload it."
                ))
                .into());
            }
        };
        let work = up.work[n].clone();
        match self.upload_place(conn, id, &to, &up, n, &work, &drive) {
            Ok(rec) => Ok(rec),
            Err(e) => {
                // Refused before a byte: the file is left out, in words, and the job may end.
                let why = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.clone(),
                    None => format!("{e:#}"),
                };
                let _ = self.copy_note(id, json!({"left": {"n": n, "why": why}}));
                self.uploads.settle(id, n);
                if !self.upload_drive_gone(conn, id) {
                    let _ = self.upload_maybe_end(conn, id);
                }
                Err(e)
            }
        }
    }

    /// The folders of the file, then its part-file, written down.
    #[allow(clippy::too_many_arguments)]
    fn upload_place(
        &self,
        conn: &Connection,
        id: i64,
        to_path: &[u8],
        up: &UploadPlan,
        n: usize,
        work: &Work,
        drive: &Option<(String, i64)>,
    ) -> Result<Receiving> {
        // The Archive's top, or the drive's under its lock with its identity checked (T8); the
        // lock is let go once the part-file is written down (the bytes go into its open handle).
        let (_lock, top, keep) = self.upload_top(drive)?;
        // Asked for before each change on the disk (03 section 8); a scan that runs now may
        // or may not see the file; the one asked for follows.
        if drive.is_none() {
            reindex::want(conn, &[(to_path, false)])?;
        }
        let place = match drive {
            Some((key, _)) => crate::places::Place::Drive(key.clone()),
            None => crate::places::Place::Archive,
        };
        if let Some(up) = crate::safe::unsaved::on_the_way(conn, &place, &top, to_path)? {
            return Err(super::copy::folder_unsaved(&up));
        }
        let mut dirs = super::copy::Dirs::of(top, place.clone());
        let into = {
            let _one = self
                .uploads
                .folders
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut made: HashMap<usize, FolderDone> = self
                .uploads
                .with(|m| m.get(&id).map(|l| l.folders.clone()).unwrap_or_default());
            let need = chain(&up.work, n);
            // The journal is read only when a folder is still to be made (a folder whose making
            // was cut is its own only by what the journal wrote down).
            let r = if need.iter().any(|f| !made.contains_key(f)) {
                Replay::of(&self.files_journal().lines(id))
            } else {
                Replay::default()
            };
            for f in need {
                if made.contains_key(&f) {
                    continue;
                }
                let w = &up.work[f];
                let into = match w.up {
                    None => to_path.to_vec(),
                    Some(u) => made
                        .get(&u)
                        .map(|d| d.to.clone())
                        .ok_or_else(|| anyhow!("the folder above was not made"))?,
                };
                let taken = Taken {
                    file: Default::default(),
                    folder: FolderTaken::Number,
                };
                let done = self.place_folder(conn, id, &mut dirs, &r, w, &into, taken)?;
                made.insert(f, done.clone());
                self.uploads.with(|m| {
                    if let Some(l) = m.get_mut(&id) {
                        l.folders.insert(f, done);
                    }
                });
            }
            match work.up {
                None => to_path.to_vec(),
                Some(u) => made
                    .get(&u)
                    .map(|d| d.to.clone())
                    .ok_or_else(|| anyhow!("the folder of the file was not made"))?,
            }
        };
        let dir = dirs.at(&into)?.open_self().map_err(|e| anyhow!("{e}"))?;
        if drive.is_some() {
            // The folder written into loses its scan word (brief 18 m).
            crate::drives::note_changed(conn, &place, &into)?;
        }
        let free = crate::drives::free_space(&dir)?;
        if free < work.size.saturating_add(keep) {
            return Err(refused(format!(
                "the disk is nearly full ({} free)",
                size_words(free)
            )));
        }
        let base = [transfer::prefix("upload", id), n.to_string().into_bytes()].concat();
        let part_name = transfer::free_name(
            &dir,
            &base,
            "-",
            "no free name for a part-file of the upload",
        )?;
        let file = disk::new_file(&dir, &part_name).map_err(|e| {
            refused(format!(
                "it could not be made: {}",
                super::instant::plain(e)
            ))
        })?;
        let part = Part::made(part_name, &file.made());
        // Written down before a byte goes in (ruling M2): a restart takes it away by name,
        // device and inode.
        let mut line = super::recover::making(&place, &into, &part);
        line["making"]["n"] = json!(n);
        // The planned size: a part-file left on a drive is removed only up to it (BT.1 3).
        line["making"]["size"] = json!(work.size);
        line["making"]["as"] = json!(work.name);
        if let Err(e) = self.copy_note(id, line) {
            let _ = part.remove(&dir);
            return Err(e);
        }
        Ok(Receiving {
            job: id,
            n,
            work: work.clone(),
            into,
            dir,
            file: Some(file),
            part,
            written: 0,
            uploads: self.uploads.clone(),
            data_dir: self.config.data_dir.clone(),
            at: self.now(),
            over: false,
            drive: drive.clone(),
        })
    }

    /// A byte came for this job now (the idle time starts again).
    pub fn upload_seen(&self, id: i64) {
        let now = self.now();
        self.uploads.with(|m| {
            if let Some(l) = m.get_mut(&id) {
                l.last = now;
            }
        });
    }

    /// The end of one file: every byte the Plan said, put on the disk with its time, read back
    /// and compared, then, the job still receiving, named without replacing anything ("name
    /// (2)" where taken in any capitals) and written down. The last look at the job, the naming
    /// and the `made` line are one step against `upload_end`, which waits for files being named
    /// (round 1, MUST 1). Gives the name it got. Then the job may end.
    pub fn upload_finish_file(
        &self,
        conn: &Connection,
        mut rec: Receiving,
        mtime_ms: Option<i64>,
    ) -> Result<Vec<u8>> {
        let id = rec.job;
        if rec.written != rec.work.size {
            let words = format!(
                "it was cut short: {} of {} came",
                size_words(rec.written),
                size_words(rec.work.size)
            );
            self.upload_cut(conn, rec, &words);
            return Err(refused(format!("The file was {words}.")));
        }
        let file = rec.file.take().expect("filled until now");
        let mtime = mtime_ms.map(|ms| ms.saturating_mul(1_000_000));
        let hash = match file.finish(rec.work.mode, mtime) {
            Ok(h) => h,
            Err(e) => {
                let words = format!(
                    "it could not be put on the disk: {}",
                    super::instant::plain(e)
                );
                let io = matches!(e, rustix::io::Errno::IO | rustix::io::Errno::ROFS);
                self.upload_cut_io(conn, rec, &words, io);
                return Err(refused(format!("The file {words}.")));
            }
        };
        // Read back: what is on the disk is what came.
        let back = rec.part.open(&rec.dir).and_then(|fd| disk::hash_open(&fd));
        match back {
            Ok((got, st)) if rec.part.read_back_as(&got, Some(st.ino), &hash) => {
                // Its work has no modified time (the browser gives it last), so what came is
                // written down before it gets its name: a stop in that instant can then tell
                // the file as it came from one changed since (`settle_named_copies`).
                let came = json!({"came": {"n": rec.n, "size": st.size, "mtime": st.mtime_ns}});
                if let Err(e) = self.copy_note(id, came) {
                    let words = format!("it could not be written down: {e:#}");
                    self.upload_cut(conn, rec, &words);
                    return Err(refused(format!("The file was not kept: {words}.")));
                }
            }
            _ => {
                let words = "what was read back from the disk was not what came";
                self.upload_cut(conn, rec, words);
                return Err(refused(format!("The file was not kept: {words}.")));
            }
        }
        crate::safe::failpoint::slow("upload_named");
        // The last look: the job still receiving, this file is being named now.
        let go = self.uploads.with(|m| match m.get_mut(&id) {
            Some(l) if !l.ending => {
                l.naming += 1;
                true
            }
            _ => false,
        });
        if !go {
            self.upload_cut(conn, rec, "the upload was stopped while it came");
            return Err(refused("The upload was stopped. This file was not kept."));
        }
        let named = self.upload_name(conn, &mut rec, &hash, mtime);
        self.uploads.with(|m| {
            if let Some(l) = m.get_mut(&id) {
                l.naming -= 1;
                if named.is_ok() {
                    l.flight.remove(&rec.n);
                    l.settled.insert(rec.n);
                    l.last = self.now();
                }
            }
        });
        self.uploads.named.notify_all();
        match named {
            Ok((to_name, disk::Renamed::Unsaved)) => {
                rec.over = true;
                self.changed_now();
                let on_drive = rec.drive.is_some();
                if !(on_drive
                    && (self.upload_drive_gone(conn, id) || self.upload_io_stop(conn, id)))
                {
                    self.upload_maybe_end(conn, id)?;
                }
                Err(refused(format!(
                    "{} came, but it may not be saved on the disk. Keep the original, and check the disk.",
                    super::instant::quoted(&to_name)
                )))
            }
            Ok((to_name, disk::Renamed::Saved)) => {
                rec.over = true;
                self.changed_now();
                self.upload_maybe_end(conn, id)?;
                Ok(to_name)
            }
            Err(words) => {
                self.upload_cut(conn, rec, &words);
                Err(refused(format!("The file was not kept: {words}.")))
            }
        }
    }

    /// Names a file that came whole and writes it down (`made`, the job's counters). Gives the
    /// words when it could not be named, and whether its name was saved on the disk.
    fn upload_name(
        &self,
        conn: &Connection,
        rec: &mut Receiving,
        hash: &[u8],
        mtime: Option<i64>,
    ) -> std::result::Result<(Vec<u8>, disk::Renamed), String> {
        let id = rec.job;
        let name = hex::decode(&rec.work.name).map_err(|e| e.to_string())?;
        let mut to_name = name.clone();
        let mut named = None;
        crate::safe::failpoint::slow("upload_naming");
        // On a drive: its lock, and the same drive, open for changes, on the Plan's device.
        let _lock = match &rec.drive {
            Some((key, dev)) => Some(
                crate::drives::change::begin(
                    &self.config,
                    key,
                    crate::drives::change::FRESH_JOB,
                    Some(*dev),
                )
                .map_err(|e| match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.trim_end_matches('.').to_lowercase(),
                    None => format!("{e:#}"),
                })?
                .0,
            ),
            None => None,
        };
        for _ in 0..5 {
            let names = rec.dir.names().map_err(|e| e.to_string())?;
            to_name = super::instant::first_free_name(&names, &name, false)
                .map_err(|e| format!("{e:#}"))?;
            if to_name != name {
                self.copy_note(
                    id,
                    json!({"renaming": {"n": rec.n, "as": hex::encode(&to_name)}}),
                )
                .map_err(|e| format!("{e:#}"))?;
            }
            match rec
                .part
                .name_as(&rec.dir, &rec.dir, &to_name, "files_upload_name")
            {
                Ok(how) => {
                    // Test builds: a stop dead right after the name was given, before it is
                    // written down (group 3 safety SHOULD 2).
                    crate::safe::failpoint::hit("upload_named_file");
                    named = Some(how);
                    break;
                }
                Err(rustix::io::Errno::EXIST) => continue,
                Err(e) => {
                    return Err(format!(
                        "it could not be named: {}",
                        super::instant::plain(e)
                    ));
                }
            }
        }
        let Some(how) = named else {
            return Err("its name kept being taken".into());
        };
        let saved = how == disk::Renamed::Saved;
        let st = rec.dir.stat(&to_name).unwrap_or(Stat {
            kind: Kind::File,
            size: rec.work.size,
            mtime_ns: mtime.unwrap_or(0),
            dev: rec.part.dev,
            ino: rec.part.ino,
            ..Stat::default()
        });
        // Named: from here the file is in the Archive, so it is written down whatever happens.
        rec.over = true;
        if !saved {
            let place = match &rec.drive {
                Some((key, _)) => crate::places::Place::Drive(key.clone()),
                None => crate::places::Place::Archive,
            };
            let path = join(&rec.into, &to_name);
            if let Err(e) = crate::safe::unsaved::note(conn, &place, &rec.dir, &path, &st) {
                tracing::warn!(problem = %format!("{e:#}"), job = id, "a file that may not be saved could not be written down");
            }
        }
        let line = super::copy_list::named_line(
            saved,
            json!({
                "part": hex::encode(&rec.part.name), "n": rec.n,
                "to": hex::encode(join(&rec.into, &to_name)),
                "dev": st.dev, "ino": st.ino, "size": st.size, "mtime": st.mtime_ns,
                "ctime": super::copy_list::ctime_of_made(
                    &st, (rec.part.dev, rec.part.ino), rec.work.size, mtime),
                "hash": hex::encode(hash),
            }),
        );
        if let Err(e) = self.copy_note(id, line) {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "an uploaded file was named but not written down");
        }
        let _ = if saved {
            conn.execute(
                "UPDATE file_jobs SET done_files=done_files+1, done_bytes=done_bytes+?2 WHERE id=?1",
                params![id, rec.work.size],
            )
        } else {
            conn.execute("UPDATE file_jobs SET skipped=skipped+1 WHERE id=?1", [id])
        };
        Ok((to_name, how))
    }

    /// A file that did not arrive whole (a short body, a client gone, a write error, a stop):
    /// its part-file goes, by name, device and inode; it is left out in words.
    pub fn upload_cut(&self, conn: &Connection, rec: Receiving, why: &str) {
        self.upload_cut_io(conn, rec, why, false)
    }

    /// `upload_cut` of a file whose disk gave a read or write error (`io`): on a drive that is
    /// still listed, ruling B (planning T8 part 4 B; code review round 1 SHOULD 3): the drive
    /// is probed again once; when it passes the upload goes on with its next file; when it
    /// fails, or the error comes again, the upload ends stopped with the ruled words.
    pub fn upload_cut_io(&self, conn: &Connection, mut rec: Receiving, why: &str, io: bool) {
        rec.over = true;
        drop(rec.file.take());
        let removed = rec.part.remove(&rec.dir).unwrap_or(false);
        let id = rec.job;
        let _ = self.copy_note(
            id,
            json!({"dropped": {"part": hex::encode(&rec.part.name), "removed": removed}}),
        );
        let _ = self.copy_note(id, json!({"left": {"n": rec.n, "why": why}}));
        let _ = conn.execute("UPDATE file_jobs SET skipped=skipped+1 WHERE id=?1", [id]);
        self.uploads.settle(id, rec.n);
        if self.upload_drive_gone(conn, id) {
            return;
        }
        if io && self.upload_io_stop(conn, id) {
            return;
        }
        if let Err(e) = self.upload_maybe_end(conn, id) {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the upload could not be ended");
        }
    }

    /// The one rule of the end (BL.2 f): when every file of the Plan is made or left out, and
    /// none is in flight, the server ends the job.
    fn upload_maybe_end(&self, conn: &Connection, id: i64) -> Result<()> {
        let all = self.uploads.with(|m| {
            m.get(&id)
                .is_some_and(|l| !l.ending && l.flight.is_empty() && l.settled.len() >= l.files)
        });
        if all {
            self.upload_end(conn, id, State::Done, "")?;
        }
        Ok(())
    }

    /// Ends a receiving upload, once: the index learns of what arrived, its one History line
    /// (with Undo when something arrived), the row's end. A file still in flight stops and its
    /// part-file goes; a file being named is waited for, so it is in History and Undo (round 1,
    /// MUST 1).
    pub fn upload_end(&self, conn: &Connection, id: i64, state: State, why: &str) -> Result<()> {
        let _once = self
            .uploads
            .ending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        {
            let mut m = self.uploads.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(l) = m.get_mut(&id) {
                l.ending = true;
            }
            while m.get(&id).is_some_and(|l| l.naming > 0) {
                m = self
                    .uploads
                    .named
                    .wait(m)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
        let out = self.upload_end_now(conn, id, state, why);
        if out.is_err() {
            // Not ended after all (a busy database, a journal not read): the job is still
            // receiving, so it may end again, by its rule, as idle or by Stop (group 3 panel,
            // code SHOULD 4); a file that waited for the end is not held back.
            self.uploads.with(|m| {
                if let Some(l) = m.get_mut(&id) {
                    l.ending = false;
                }
            });
        }
        out
    }

    /// The end itself, once no file of it is being named: History, the row, the part-folders.
    fn upload_end_now(&self, conn: &Connection, id: i64, state: State, why: &str) -> Result<()> {
        if crate::safe::failpoint::fails("upload_end") {
            anyhow::bail!("the end of the upload failed (a test step)");
        }
        let Some(job) = load(conn, id)? else {
            self.uploads.with(|m| m.remove(&id));
            return Ok(());
        };
        if job.state != State::Receiving {
            self.uploads.with(|m| m.remove(&id));
            return Ok(());
        }
        // A file named just before a stop of the program (or a kill) and not yet written down
        // as made is its own when its name holds the very part-file (device and inode): it is
        // written down now, so History and Undo have it (group 3 safety SHOULD 2, BR).
        if let Err(e) = self.settle_named_copies(conn, &job) {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the files named before the end could not be settled");
        }
        // Its folders again: a whole scan that began while the bytes came took them off the
        // list, and may have passed them before the files had their names.
        let r = Replay::of(&self.files_journal().lines(id));
        let paths: Vec<&[u8]> = (r.made.iter().map(|m| &m.to[..]))
            .chain(r.folders.values().filter(|f| f.made).map(|f| &f.to[..]))
            .collect();
        if job.place_to == "archive"
            && !paths.is_empty()
            && let Err(e) = reindex::want_parents(conn, paths)
        {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the folders of the upload could not be written down");
        }
        if let Err(e) = self.copy_index(conn, &job) {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the index did not learn of the upload");
        }
        let (seq, text) = self.upload_history(conn, &job, state, why)?;
        let r = Replay::of(&self.files_journal().lines(id));
        let (_, _, skipped) = r.done_counts();
        let made = r.made.len() as i64;
        let made_bytes: i64 = r.made.iter().map(|m| m.size).sum();
        conn.execute(
            "UPDATE file_jobs SET seq=coalesce(seq,?2), done_files=?3, done_bytes=?4, skipped=?5
              WHERE id=?1",
            params![id, seq, made, made_bytes, skipped],
        )?;
        self.say_unsaved(conn, id, r.unsaved.len())?;
        conn.execute(
            "UPDATE file_jobs SET state=?2, step='end', finished=?3, message=?4
              WHERE id=?1 AND state='receiving'",
            params![id, state.word(), self.now(), text],
        )?;
        for note in self.sweep_part_folders(id) {
            tracing::warn!("{note}");
        }
        self.changed_now();
        self.uploads.with(|m| m.remove(&id));
        Ok(())
    }

    /// Ends the person's receiving upload at once (Stop): what arrived stays; a file in flight
    /// stops and its part-file goes.
    pub(super) fn upload_stop(&self, conn: &Connection, id: i64) -> Result<usize> {
        let receiving: bool = conn
            .query_row(
                "SELECT state='receiving' FROM file_jobs WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if !receiving {
            return Ok(0);
        }
        self.upload_end(conn, id, State::Stopped, STOPPED_WORDS)?;
        Ok(1)
    }

    /// The worker's look, between its jobs. An upload with a file in flight is not idle (a big
    /// file's fsync and read-back bring no bytes, round 1 MUST 2; a body that stands still is
    /// cut by the route after 60 s); one that got no byte for `IDLE_SECS` with nothing in
    /// flight ends as stopped, saying what arrived (BL.2 b). One whose every file is settled
    /// ends by its rule (a request that ended before its writer settles its file without the
    /// engine at hand, MUST 3). Cheap when nothing is receiving.
    pub fn upload_idle(&self, conn: &Connection) -> Result<()> {
        let now = self.now();
        let (idle, all): (Vec<i64>, Vec<i64>) = self.uploads.with(|m| {
            let quiet = |l: &Live| !l.ending && l.flight.is_empty() && l.naming == 0;
            (
                m.iter()
                    .filter(|(_, l)| quiet(l) && now - l.last >= IDLE_SECS)
                    .map(|(id, _)| *id)
                    .collect(),
                m.iter()
                    .filter(|(_, l)| quiet(l) && l.settled.len() >= l.files)
                    .map(|(id, _)| *id)
                    .collect(),
            )
        });
        for id in all {
            self.upload_end(conn, id, State::Done, "")?;
        }
        for id in idle {
            self.upload_end(conn, id, State::Stopped, IDLE_WORDS)?;
        }
        Ok(())
    }

    /// Whether any upload is receiving in this program (the worker looks for idle ones then).
    pub fn uploads_receiving(&self) -> bool {
        self.uploads.with(|m| !m.is_empty())
    }

    /// At start: a `receiving` job found then ends as stopped; nothing waits for bytes that
    /// will not come. Its part-file was taken away before (`recover_files`).
    pub(super) fn upload_recover(&self, conn: &Connection) -> Result<Vec<String>> {
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM file_jobs WHERE state='receiving' ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut notes = Vec::new();
        for id in ids {
            let done = self.upload_end(
                conn,
                id,
                State::Stopped,
                "The program restarted while files came",
            );
            if done.is_err() {
                self.job_waits(conn, id, done, &mut notes)?;
                continue;
            }
            notes.push(format!(
                "file job {id}: the upload that was receiving ended"
            ));
        }
        Ok(notes)
    }

    /// The one History line of an upload, however it ended, written once (a line already
    /// written for this job is used again).
    pub(super) fn upload_history(
        &self,
        conn: &Connection,
        job: &FileJob,
        ended: State,
        why: &str,
    ) -> Result<(i64, String)> {
        if let Some(row) = conn
            .query_row(
                "SELECT seq,text FROM history WHERE kind=?1 AND json_extract(detail,'$.job')=?2
                  AND json_extract(detail,'$.action')='upload' ORDER BY seq LIMIT 1",
                params![super::kinds::UPLOADED, job.id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return Ok(row);
        }
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        let r = Replay::of(&self.files_journal().lines(job.id));
        let who = &job.who.name;
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let made = r.made.len() as i64;
        let bytes: i64 = r.made.iter().map(|m| m.size).sum();
        let total = plan.upload.as_ref().map_or(0, |u| u.files());
        let what = if made > 0 {
            format!("{} ({})", count(made, "file", "files"), size_words(bytes))
        } else {
            "no file".to_string()
        };
        let on = match crate::places::Place::parse(&job.place_to) {
            Some(crate::places::Place::Drive(key)) => format!(" on {}", self.drive_name(&key)),
            _ => String::new(),
        };
        // It came, but it may not be on the disk: "no file" would say more than is known.
        let did = if made == 0 && !r.unsaved.is_empty() {
            "started an upload".to_string()
        } else {
            format!("uploaded {what}")
        };
        let mut text = format!("{who} {did} to {}{on}.", said(&to));
        let left = r.left.len() as i64;
        if left > 0 {
            text.push_str(&format!(
                " {} {} not kept.",
                count(left, "file", "files"),
                if left == 1 { "was" } else { "were" }
            ));
        }
        text.push_str(&r.unsaved_words(&self.disk_name(&job.place_to)));
        match ended {
            State::Done => {}
            _ => text.push_str(&format!(
                " {}, after {made} of {total} files{}.",
                why.trim_end_matches('.'),
                if made > 0 {
                    "; what arrived stays and can be undone"
                } else {
                    ""
                }
            )),
        }
        let mut detail = super::kinds::Detail {
            action: super::Action::Upload,
            job: Some(job.id),
            place: if job.place_to.is_empty() {
                "archive"
            } else {
                &job.place_to
            },
            from: &[],
            to: Some(to.as_slice()),
            files: made,
            bytes,
        }
        .json();
        let items = r.top_made();
        if items.len() > super::refs::MOST_THINGS {
            detail["items"] = json!([]);
            detail["tooMany"] = json!(true);
        } else {
            detail["items"] = Value::Array(items);
        }
        detail["left"] = json!(left);
        if !r.unsaved.is_empty() {
            detail["unsaved"] = json!(r.unsaved.len());
        }
        if ended != State::Done {
            detail["partly"] = json!(true);
        }
        let line = self.history.add(
            Some(conn),
            self.now(),
            who,
            super::kinds::UPLOADED,
            "",
            &text,
            detail,
        )?;
        Ok((line.seq, text))
    }
}

impl Engine {
    /// Where an upload writes (T8): the Archive's top, or a drive's, held under its lock with
    /// its identity checked (the same UUID mounted for changes, the Plan's device, the probe
    /// passed); and the bytes always kept free there.
    fn upload_top(
        &self,
        drive: &Option<(String, i64)>,
    ) -> Result<(Option<crate::drives::change::DriveLock>, disk::Folder, i64)> {
        match drive {
            None => {
                let root = self.root()?;
                if root.is_read_only().unwrap_or(true) {
                    return Err(refused(format!(
                        "{} is mounted read-only, so nothing more can be uploaded.",
                        self.config.root.name
                    )));
                }
                let top = root.open_self().map_err(|e| anyhow!("{e}"))?;
                Ok((None, top, crate::drives::KEEP_FREE))
            }
            Some((key, dev)) => {
                let (lock, top) = crate::drives::change::begin(
                    &self.config,
                    key,
                    crate::drives::change::FRESH_JOB,
                    Some(*dev),
                )?;
                let top = top.top.open_self().map_err(|e| anyhow!("{e}"))?;
                let keep = super::copy_sides::drive_keep(&top);
                Ok((Some(lock), top, keep))
            }
        }
    }

    /// An upload to a drive whose drive went away ends at once, stopped, with "The drive is
    /// gone" (planning BT.1 5): whole, checked files stay and are in History and Undo; a
    /// part-file goes at the drive's next writable mount (BT.1 3). Gives whether it ended.
    /// Ruling B for an upload to a drive (`upload_cut_io`): true when the upload was ended.
    fn upload_io_stop(&self, conn: &Connection, id: i64) -> bool {
        let key = self.uploads.with(|m| {
            m.get(&id)
                .and_then(|l| l.drive.as_ref().map(|d| d.0.clone()))
        });
        let Some(key) = key else {
            return false;
        };
        let journal = crate::safe::journal::Journal::jobs(&self.config.data_dir);
        let before = journal
            .lines(id)
            .iter()
            .any(|l| l.get("upload_io").is_some());
        let _ = journal.add(id, json!({"upload_io": {"key": key}}), self.now());
        tracing::warn!(
            job = id,
            "a drive gave a read or write error under an upload"
        );
        if !before && crate::drives::change::probe_again(&self.config, &key) {
            return false;
        }
        if let Err(e) = self.upload_end(conn, id, State::Stopped, super::drive_job::IO_WORDS) {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the upload could not be ended");
        }
        true
    }

    fn upload_drive_gone(&self, conn: &Connection, id: i64) -> bool {
        let key = self.uploads.with(|m| {
            m.get(&id)
                .and_then(|l| l.drive.as_ref().map(|d| d.0.clone()))
        });
        let Some(key) = key else {
            return false;
        };
        if !crate::drives::change::away_now(&self.config, &key) {
            return false;
        }
        if let Err(e) = self.upload_end(conn, id, State::Stopped, DRIVE_GONE) {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the upload whose drive went away could not be ended");
        }
        true
    }
}

/// The place the parent of a made thing is (for the index).
pub fn above(path: &[u8]) -> &[u8] {
    parent(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(name: &str, size: i64, rel: Option<&str>) -> UploadWire {
        UploadWire {
            name: hex::encode(name),
            size,
            rel: rel.map(hex::encode),
        }
    }

    #[test]
    fn a_dropped_folder_makes_each_folder_once_before_what_is_in_it() {
        let up = work_list(
            &[
                wire("a.jpg", 10, Some("Trip/Day 1")),
                wire("b.jpg", 20, Some("Trip/Day 1")),
                wire("c.jpg", 30, Some("Trip")),
                wire("d.txt", 40, None),
            ],
            FsKind::Archive,
        )
        .unwrap();
        let names: Vec<(bool, String)> = up
            .work
            .iter()
            .map(|w| {
                (
                    w.folder,
                    String::from_utf8(hex::decode(&w.name).unwrap()).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            names,
            vec![
                (true, "Trip".into()),
                (true, "Day 1".into()),
                (false, "a.jpg".into()),
                (false, "b.jpg".into()),
                (false, "c.jpg".into()),
                (false, "d.txt".into()),
            ]
        );
        assert_eq!(up.entries, vec![2, 3, 4, 5]);
        assert_eq!(chain(&up.work, 3), vec![0, 1]);
        assert_eq!(up.files(), 4);
        assert_eq!(up.bytes(), 100);
    }

    #[test]
    fn bad_names_are_refused_at_the_plan() {
        for (name, rel) in [
            ("", None),
            (".", None),
            ("..", None),
            ("a/b", None),
            ("ok.txt", Some("")),
            ("ok.txt", Some("Trip//Day")),
            ("ok.txt", Some("Trip/..")),
            ("ok.txt", Some("./x")),
            (".tidydrive-part-x", None),
        ] {
            let mut w = wire(name, 1, rel);
            if rel == Some("") {
                // An empty folder path means no folder: fine.
                w.rel = Some(String::new());
                assert!(work_list(&[w], FsKind::Archive).is_ok());
                continue;
            }
            assert!(
                work_list(&[w], FsKind::Archive).is_err(),
                "{name:?} in {rel:?} must be refused"
            );
        }
        // The same place twice, in any capitals.
        assert!(
            work_list(
                &[wire("A.jpg", 1, Some("T")), wire("a.JPG", 1, Some("t"))],
                FsKind::Archive
            )
            .is_err()
        );
        // Too big a file.
        assert!(work_list(&[wire("big", MOST_FILE + 1, None)], FsKind::Archive).is_err());
    }
}
