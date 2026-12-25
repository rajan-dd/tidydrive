//! A drive's own Safe Bin (T8; brief 18 c, d, e, f, q, r; planning BT.1 7 and 9).
//!
//! It lives on the drive, one name below its top (`change::open_bin`), and is read live from
//! the manifests in it: the index's `bin_items` stay the Archive's alone (M4). A batch is a
//! folder `<bin>/<batch>/` with `manifest.jsonl` and `items/<n>`, as in the Archive.
//!
//! Identity of an item (brief 18 d, one rule for every format): its size, its modified time
//! (2 s apart at most on vfat and exfat, exactly on ext4 and ntfs3) and its BLAKE3 (a folder:
//! the digest of every name, kind, size and file hash below it), as the manifest wrote them at
//! the move. Never the inode, which a remount or a FAT driver may change.
//!
//! A bin TidyDrive did not make is used but never trusted (BT.1 7): a batch is read only when
//! its name and manifest are TidyDrive's; every path from a manifest is checked name by name,
//! stays inside the drive and never replaces anything; whatever is not a valid batch or the
//! READ ME is not TidyDrive's and is never listed or removed.
//!
//! Nothing in a drive's bin ever goes by itself: no retention, no purge (brief 18 e).

use super::change::{self, DriveTop, README};
use super::*;
use crate::places::{FsKind, Place};
use crate::safe::manifest::{self, Batch, Item, Line, State};
use crate::safe::unsaved::{self, Out};
use crate::safe::verify::{self, Look};
use rustix::io::Errno;

/// A manifest bigger than this is not read (it would not be one TidyDrive wrote for a drive).
const MOST_MANIFEST: i64 = 64 << 20;

/// Said for an item that is not in the drive's Safe Bin (any more).
pub const NOT_IN_BIN: &str = "That is not in this drive's Safe Bin any more. Nothing was changed.";

/// One batch folder of a drive's Safe Bin, open, with its manifest read.
pub struct DriveBatch {
    pub id: String,
    pub dir: Folder,
    pub batch: Batch,
}

impl DriveBatch {
    /// Adds a line to the manifest, on the disk before this returns.
    pub fn add(&mut self, line: Line) -> Result<()> {
        disk::append_line(&self.dir, manifest::NAME, &manifest::encode(&line))
            .map_err(|e| anyhow!("cannot write to the drive's manifest: {e}"))?;
        self.batch.apply(&line);
        Ok(())
    }

    pub fn items(&self) -> Result<Folder, Errno> {
        self.dir.open(manifest::ITEMS)
    }
}

/// Opens one batch by its name: a valid batch name, a real folder on the bin's device (never a
/// link), a manifest that is a plain file of a sane size and reads as a batch. None otherwise:
/// it is not TidyDrive's.
pub fn open_batch(bin: &Folder, id: &[u8]) -> Option<DriveBatch> {
    if !manifest::valid_batch_name(id) {
        return None;
    }
    let dev = bin.stat_self().ok()?.dev;
    let dir = bin.open(id).ok()?;
    let st = dir.stat_self().ok()?;
    if st.kind != Kind::Folder || st.dev != dev {
        return None;
    }
    let m = dir.stat(manifest::NAME).ok()?;
    if m.kind != Kind::File || m.size > MOST_MANIFEST {
        return None;
    }
    let text = disk::read_small(&dir, manifest::NAME).ok()?;
    let batch = Batch::read(&text)?;
    if batch.id.as_bytes() != id {
        return None;
    }
    Some(DriveBatch {
        id: String::from_utf8_lossy(id).into_owned(),
        dir,
        batch,
    })
}

/// Every batch of the bin, oldest first, and how many things in the bin are not TidyDrive's
/// (not a valid batch, not the READ ME).
pub fn batches(bin: &Folder) -> Result<(Vec<DriveBatch>, usize)> {
    let mut names = bin
        .names()
        .map_err(|e| anyhow!("cannot read the drive's Safe Bin: {e}"))?;
    names.sort();
    let mut out = Vec::new();
    let mut foreign = 0;
    for name in names {
        if name == README || name.starts_with(PART) {
            continue;
        }
        match open_batch(bin, &name) {
            Some(b) => out.push(b),
            None => foreign += 1,
        }
    }
    Ok((out, foreign))
}

/// One item that waits in a drive's Safe Bin.
#[derive(Debug, Clone)]
pub struct Row {
    pub batch: String,
    pub n: u32,
    pub kind: String,
    pub path: Vec<u8>,
    pub size: i64,
    pub mtime_ns: i64,
    pub files: i64,
    pub bytes: i64,
    pub moved_at: Option<i64>,
    pub by: String,
}

/// What waits in the bin, newest first.
pub fn rows(bin: &Folder) -> Result<(Vec<Row>, usize)> {
    let (all, foreign) = batches(bin)?;
    let mut out = Vec::new();
    for b in all.iter().rev() {
        for s in b.batch.items.values() {
            if s.state != State::Moved {
                continue;
            }
            out.push(Row {
                batch: b.id.clone(),
                n: s.item.n,
                kind: s.item.kind.clone(),
                path: s.item.path_bytes(),
                size: s.item.size,
                mtime_ns: s.item.mtime_ns,
                files: s.item.files,
                bytes: s.item.bytes,
                moved_at: s.moved_at,
                by: b.batch.by.clone(),
            });
        }
    }
    Ok((out, foreign))
}

/// The modified times of two readings are the same time: within 2 s on FAT formats, which keep
/// times to 2 s, and exactly on the others (brief 18 d).
pub fn same_time(fs: FsKind, a: i64, b: i64) -> bool {
    use crate::places::WinFs;
    match fs {
        FsKind::Windows(WinFs::Vfat) | FsKind::Windows(WinFs::Exfat) => {
            (a - b).abs() <= 2_000_000_000
        }
        _ => a == b,
    }
}

/// Whether the item in the bin is still the very thing the manifest wrote at the move: kind,
/// size, modified time and fingerprint (brief 18 d). Err holds why it cannot be read.
fn still_same(items: &Folder, n: u32, item: &Item, fs: FsKind) -> Result<bool, String> {
    let key = n.to_string().into_bytes();
    let st = items
        .stat(&key)
        .map_err(|e| format!("it cannot be found ({e})"))?;
    let kind = if item.is_folder() {
        Kind::Folder
    } else {
        Kind::File
    };
    if st.kind != kind {
        return Ok(false);
    }
    if kind == Kind::File && (st.size != item.size || !same_time(fs, st.mtime_ns, item.mtime_ns)) {
        return Ok(false);
    }
    let look = Look {
        now: 0,
        not_recent: false,
        not_in_use: false,
        shield: None,
        dev: Some(st.dev),
    };
    let c = verify::content(items, &key, &st, &look)?;
    Ok(hex::encode(&c.hash) == item.hash)
}

/// Every name of a path from a manifest, checked by the rules of names (BT.1 7): none empty,
/// "." or "..", none of TidyDrive's own, none too long, no NUL; so the path stays inside the
/// drive. None when one fails.
pub fn safe_names(path: &[u8]) -> Option<Vec<Vec<u8>>> {
    if path.is_empty() || path.len() > crate::places::MOST_PATH {
        return None;
    }
    let mut out = Vec::new();
    for name in path.split(|b| *b == b'/') {
        if name.is_empty()
            || name == b"."
            || name == b".."
            || name.len() > crate::places::MOST_NAME
            || name.contains(&0)
            || crate::places::ours(name)
        {
            return None;
        }
        out.push(name.to_vec());
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// Moving things in (a delete on a drive).

/// A batch being made for a delete on a drive.
pub struct NewBatch {
    pub b: DriveBatch,
    items: Folder,
    next: u32,
}

/// Makes a new batch folder in the bin with its manifest's first line, never over anything.
pub fn new_batch(top: &DriveTop, bin: &Folder, now: i64, by: &str, plan: &str) -> Result<NewBatch> {
    let mut id = manifest::batch_name(now);
    for _ in 0..20 {
        match disk::make_new_folder(bin, id.as_bytes(), 0o700) {
            Ok(()) => break,
            Err(Errno::EXIST) => id = manifest::batch_name(now),
            Err(e) => return Err(anyhow!("cannot make a batch in the drive's Safe Bin: {e}")),
        }
    }
    let dir = bin
        .open(id.as_bytes())
        .map_err(|e| anyhow!("cannot open the new batch: {e}"))?;
    dir.make_folder(manifest::ITEMS, 0o700)
        .map_err(|e| anyhow!("cannot make the batch's items folder: {e}"))?;
    dir.sync().ok();
    let items = dir
        .open(manifest::ITEMS)
        .map_err(|e| anyhow!("cannot open the batch's items folder: {e}"))?;
    let mut b = DriveBatch {
        id: id.clone(),
        dir,
        batch: Batch {
            id: id.clone(),
            created: now,
            by: by.to_string(),
            plan: plan.to_string(),
            root_dev: top.dev(),
            items: Default::default(),
            bad_lines: 0,
            closed: false,
            renames_at: None,
        },
    };
    b.add(Line::Batch {
        batch: id,
        version: manifest::VERSION,
        created: now,
        by: by.to_string(),
        plan: plan.to_string(),
        root_dev: top.dev(),
        renames_at: None,
        fs_kind: Some(top.part.fstype.clone()),
        place: Some(format!("drive:{}", top.part.key)),
    })?;
    Ok(NewBatch { b, items, next: 0 })
}

/// What happened to one thing of a delete on a drive.
pub enum MovedIn {
    Moved { files: i64, bytes: i64 },
    Stays(String),
}

impl NewBatch {
    /// A batch a stopped delete began, to go on with.
    pub fn resume(b: DriveBatch) -> Result<NewBatch> {
        let items = b
            .items()
            .map_err(|e| anyhow!("cannot open the batch's items folder: {e}"))?;
        let next = b.batch.items.keys().max().map_or(0, |n| n + 1);
        Ok(NewBatch { b, items, next })
    }

    /// Moves the thing at `path` (below the drive's top) into the batch, as an only copy kept
    /// until it is deleted by hand: its facts and fingerprint first in the manifest, then one
    /// no-replace rename on the drive. Never across devices.
    ///
    /// `expect`: for a move from the drive, the fingerprint (hex) its copy was checked against;
    /// a file that reads otherwise now changed after it was copied and stays where it is (M7;
    /// safety review round 1 MUST 1). A read or write error of the drive keeps its errno, so
    /// ruling B handles it (code review round 1 MUST 2).
    ///
    /// `as_planned`: for a folder, asked before it is read and again just before its rename; its
    /// words are why the folder stays.
    pub fn move_in(
        &mut self,
        top: &DriveTop,
        path: &[u8],
        now: i64,
        expect: Option<&str>,
        as_planned: Option<&FolderCheck>,
    ) -> Result<MovedIn> {
        let Some(names) = safe_names(path) else {
            return Ok(MovedIn::Stays("its name cannot be used".into()));
        };
        let (name, above) = names.split_last().expect("one name at least");
        // Test builds: the drive's read error, as the stick gives one (code review round 1
        // MUST 2).
        if crate::safe::failpoint::fails("drive_bin_eio") {
            return Err(away_or(Errno::IO));
        }
        let parent = match top.top.open_names(above) {
            Ok(p) => p,
            Err(Errno::NOENT) => return Ok(MovedIn::Stays("it is not there any more".into())),
            Err(e) => return Err(away_or(e)),
        };
        let st = match parent.stat(name) {
            Ok(st) => st,
            Err(Errno::NOENT) => return Ok(MovedIn::Stays("it is not there any more".into())),
            Err(e) => return Err(away_or(e)),
        };
        if st.dev != top.dev() {
            return Ok(MovedIn::Stays("it is on another disk".into()));
        }
        if !matches!(st.kind, Kind::File | Kind::Folder) {
            return Ok(MovedIn::Stays(
                "it is a link or an odd thing, which is never moved".into(),
            ));
        }
        if let Some(ask) = as_planned
            && st.kind == Kind::Folder
            && let Some(why) = ask(&parent, name).map_err(away_or)?
        {
            return Ok(MovedIn::Stays(why));
        }
        let look = Look {
            now,
            not_recent: false,
            not_in_use: true,
            shield: None,
            dev: Some(top.dev()),
        };
        let content = match verify::content(&parent, name, &st, &look) {
            Ok(c) => c,
            // The drive's read error, not the thing's: the job's (ruling B or the wait).
            Err(why) if why.contains("(os error 5)") || why.contains("(os error 30)") => {
                return Err(anyhow!("cannot read it on the drive: {why}"));
            }
            Err(why) => return Ok(MovedIn::Stays(why)),
        };
        if let Some(want) = expect
            && st.kind == Kind::File
            && hex::encode(&content.hash) != want
        {
            return Ok(MovedIn::Stays("it changed after it was copied".into()));
        }
        let n = self.next;
        self.next += 1;
        let windows = top.part.fs_kind.windows();
        let item = Item {
            n,
            kind: st.kind.word().to_string(),
            path: hex::encode(path),
            parents: Vec::new(),
            size: st.size,
            mtime_ns: st.mtime_ns,
            mode: if windows { 0 } else { st.mode },
            uid: if windows { 0 } else { st.uid },
            gid: if windows { 0 } else { st.gid },
            dev: st.dev,
            ino: st.ino,
            hash: hex::encode(&content.hash),
            files: content.files,
            bytes: content.bytes,
            group: 0,
            keeper: None,
            keeper_ino: None,
            only_copy: true,
            retention_days: manifest::NEVER,
            twins_at: None,
        };
        self.b.add(Line::Item(item))?;
        self.b.add(Line::Moving { n, at: now })?;
        crate::safe::failpoint::slow("drive_bin_move");
        if let Some(ask) = as_planned
            && st.kind == Kind::Folder
            && let Some(why) = ask(&parent, name).map_err(away_or)?
        {
            self.b.add(Line::NotMoved {
                n,
                at: now,
                why: why.clone(),
            })?;
            return Ok(MovedIn::Stays(why));
        }
        let key = n.to_string().into_bytes();
        match disk::rename_new_known(
            &parent,
            name,
            &self.items,
            &key,
            "drive_bin_move",
            (st.dev, st.ino),
        ) {
            Ok(()) => {}
            Err(e) if is_away(e) => return Err(away_or(e)),
            Err(e) => {
                let why = crate::safe::ops::instant::plain(e);
                self.b.add(Line::NotMoved {
                    n,
                    at: now,
                    why: why.clone(),
                })?;
                return Ok(MovedIn::Stays(why));
            }
        }
        let ino = self.items.stat(&key).map(|s| s.ino).unwrap_or(st.ino);
        self.b.add(Line::Moved {
            n,
            at: now,
            ino,
            purge_after: None,
            ctime: None,
        })?;
        Ok(MovedIn::Moved {
            files: content.files,
            bytes: content.bytes,
        })
    }

    pub fn close(mut self, now: i64) -> Result<DriveBatch> {
        self.b.add(Line::Closed { at: now })?;
        Ok(self.b)
    }
}

/// Why the folder of this name may not go now, or None when it is as its Plan showed it.
pub type FolderCheck<'a> = dyn Fn(&disk::Folder, &[u8]) -> Result<Option<String>, Errno> + 'a;

/// A disk error that means the drive went away (brief 18 i): EIO, ENODEV; ENOENT only when the
/// top itself is gone (the caller asks that).
pub fn is_away(e: Errno) -> bool {
    matches!(e, Errno::IO | Errno::NODEV | Errno::NXIO | Errno::SHUTDOWN)
}

/// The error of a drive in a Safe Bin step, its errno kept in the chain: a read or write error
/// of a drive that is still listed is then handled by ruling B (one probe again, then stopped
/// in words), one of a drive that was pulled by the waiting path (code review round 1 MUST 2).
pub fn away_or(e: Errno) -> anyhow::Error {
    if is_away(e) {
        anyhow::Error::new(e).context(Gone)
    } else {
        anyhow::Error::new(e).context("the drive refused it")
    }
}

/// The drive went away in the middle of a step (brief 18 i).
#[derive(Debug)]
pub struct Gone;
impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The drive is gone.")
    }
}
impl std::error::Error for Gone {}

// ---------------------------------------------------------------------------------------------
// Put back, Delete now, Empty: each runs in the request to its end (BT.1 9), under the drive's
// lock per item, with the bin marked busy for Eject and Read-only.

fn find<'a>(all: &'a mut [DriveBatch], batch: &str, n: u32) -> Option<&'a mut DriveBatch> {
    all.iter_mut().find(|b| {
        b.id == batch
            && b.batch
                .items
                .get(&n)
                .is_some_and(|s| s.state == State::Moved)
    })
}

/// Puts one item back where it was, never over anything: missing folders on the way are made
/// again; a name taken there leaves it in the bin, in words. Says "changed in the Safe Bin"
/// when it is not what was moved (BT.1 7). Gives the words,
/// and whether what is back may not be saved on the drive.
pub fn put_back(
    conn: &Connection,
    top: &DriveTop,
    key: &str,
    batch: &str,
    n: u32,
    by: &str,
    now: i64,
) -> Result<(String, bool)> {
    let place = Place::Drive(key.to_string());
    let bin = top
        .bin(false)?
        .ok_or_else(|| anyhow::Error::new(Refusal::new(NOT_IN_BIN)))?;
    let mut all = batches(&bin)?.0;
    let Some(b) = find(&mut all, batch, n) else {
        return refuse(NOT_IN_BIN);
    };
    let item = b.batch.items[&n].item.clone();
    let path = item.path_bytes();
    let shown = lossy(&path);
    let Some(names) = safe_names(&path) else {
        return refuse(format!(
            "{shown} has a name TidyDrive does not put back. Nothing was changed."
        ));
    };
    let items = b
        .items()
        .map_err(|_| anyhow::Error::new(Refusal::new(NOT_IN_BIN)))?;
    // Only a plain file or folder of the kind that was moved is ever put back: never a link or
    // anything else a planted bin may hold (BT.1 7).
    let want = if item.is_folder() {
        Kind::Folder
    } else {
        Kind::File
    };
    match items.stat(n.to_string().as_bytes()) {
        Ok(st) if st.kind == want && st.dev == top.dev() => {}
        Ok(_) => {
            return refuse(format!(
                "{shown} in the Safe Bin is not what was moved there, so it is not put back. Nothing was changed."
            ));
        }
        Err(_) => return refuse(NOT_IN_BIN),
    }
    let changed = match still_same(&items, n, &item, top.part.fs_kind) {
        Ok(same) => !same,
        Err(why) => {
            return refuse(format!(
                "{shown} cannot be put back: {why}. Nothing was changed."
            ));
        }
    };
    let (name, above) = names.split_last().expect("one name at least");
    // The folders on the way, made again where they are missing (never through a link).
    let mut at = top.top.open_self().map_err(away_or)?;
    for (i, folder) in above.iter().enumerate() {
        let way = above[..=i].join(&b'/');
        let may_be_gone = || {
            refuse(format!(
                "{shown} stays in this drive's Safe Bin: its folder {} may not be saved on the drive. Check the drive.",
                lossy(&way)
            ))
        };
        if let Ok(Some(st)) = at.stat_maybe(folder)
            && unsaved::is(conn, &place, &at, &way, &st)?
        {
            return may_be_gone();
        }
        at = match at.open(folder) {
            Ok(f) => f,
            Err(Errno::NOENT) => {
                let mode = if top.part.fs_kind.windows() {
                    0o777
                } else {
                    0o755
                };
                match disk::make_new_folder(&at, folder, mode) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(_) if matches!(at.stat_maybe(folder), Ok(Some(_))) => {
                        unsaved::folder_made(conn, &place, &at, &way)?;
                        return may_be_gone();
                    }
                    Err(e) => {
                        return refuse(format!(
                            "{shown} cannot be put back: a folder on its way cannot be made ({}). Nothing was changed.",
                            crate::safe::ops::instant::plain(e)
                        ));
                    }
                }
                at.open(folder).map_err(|_| {
                    anyhow::Error::new(Refusal::new(format!(
                        "{shown} cannot be put back: a folder on its way is not a folder. Nothing was changed."
                    )))
                })?
            }
            Err(_) => {
                return refuse(format!(
                    "{shown} cannot be put back: something on its way is not a folder. Nothing was changed."
                ));
            }
        };
        if at.stat_self().map(|s| s.dev).ok() != Some(top.dev()) {
            return refuse(format!(
                "{shown} cannot be put back: its folder is on another disk. Nothing was changed."
            ));
        }
    }
    // A name there in any capitals is taken (one name on the Windows formats).
    let there = at.names().map_err(away_or)?;
    if crate::places::taken_by(&there, name, None).is_some() {
        return refuse(format!(
            "Something named {} is there already, so {shown} stays in this drive's Safe Bin. Nothing was changed.",
            crate::safe::ops::instant::quoted(name)
        ));
    }
    let key = n.to_string().into_bytes();
    let st = items.stat(&key).map_err(away_or)?;
    b.add(Line::PuttingBack {
        n,
        at: now,
        to: item.path.clone(),
    })?;
    // Test builds: a pause here, so a test can close the page in the middle (BT.1 9).
    crate::safe::failpoint::slow("drive_put_back");
    let is = (st.dev, st.ino);
    let how = match disk::rename_new_told(&items, &key, &at, name, "drive_put_back", is) {
        Ok(how) => how,
        Err(e) => {
            // It is still in the bin: the item is in the bin again.
            b.add(Line::Moved {
                n,
                at: now,
                ino: st.ino,
                purge_after: None,
                ctime: None,
            })?;
            return refuse(format!(
                "{shown} could not be put back: {}. Nothing was changed.",
                crate::safe::ops::instant::plain(e)
            ));
        }
    };
    let unsaved = how == disk::Renamed::Unsaved;
    if unsaved {
        // First, before the books say "put back": without it, the next look at a cut put back
        // names it again (`finish_cut`).
        unsaved::note(conn, &place, &at, &path, &at.stat(name).unwrap_or(st))?;
    }
    b.add(Line::PutBack {
        n,
        at: now,
        to: item.path.clone(),
        by: by.to_string(),
        changed,
    })?;
    let mut words = if changed {
        format!("{shown} is back. It changed in the Safe Bin, so it is not quite what was deleted.")
    } else {
        format!("{shown} is back.")
    };
    if unsaved {
        words.push_str(" But it may not be saved on the drive. Check the drive, and keep any other copy of it.");
    }
    Ok((words, unsaved))
}

/// Removes one item for good: only the item TidyDrive moved there (its number in its batch),
/// never anything else in the bin. Gives the size freed.
pub fn delete_now(
    top: &DriveTop,
    batch: &str,
    n: u32,
    by: &str,
    now: i64,
) -> Result<(String, i64)> {
    let bin = top
        .bin(false)?
        .ok_or_else(|| anyhow::Error::new(Refusal::new(NOT_IN_BIN)))?;
    let mut all = batches(&bin)?.0;
    let Some(b) = find(&mut all, batch, n) else {
        return refuse(NOT_IN_BIN);
    };
    let item = b.batch.items[&n].item.clone();
    let items = b
        .items()
        .map_err(|_| anyhow::Error::new(Refusal::new(NOT_IN_BIN)))?;
    remove_item(b, &items, n, by, now)?;
    Ok((lossy(&item.path_bytes()), item.bytes))
}

fn remove_item(b: &mut DriveBatch, items: &Folder, n: u32, by: &str, now: i64) -> Result<()> {
    b.add(Line::Purging { n, at: now })?;
    crate::safe::failpoint::slow("drive_bin_purge");
    crate::safe::failpoint::hit("drive_bin_purge");
    match disk::remove_all(items, n.to_string().as_bytes()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(e) => return Err(away_or(e)),
    }
    items.sync().ok();
    b.add(Line::Purged {
        n,
        at: now,
        by: by.to_string(),
    })
}

/// A batch whose every item is gone (put back or deleted for good) is taken away whole: its
/// manifest and empty items folder. Only a batch TidyDrive reads as its own.
/// Gives true when the batch was settled but its folder stayed, holding something TidyDrive did
/// not put there (counted with the things that are not TidyDrive's).
fn drop_if_empty(bin: &Folder, b: &DriveBatch) -> bool {
    if b.batch
        .items
        .values()
        .any(|s| !matches!(s.state, State::PutBack | State::Purged | State::NotMoved))
    {
        return false;
    }
    if let Ok(items) = b.items()
        && items.names().is_ok_and(|n| n.is_empty())
        && let Ok(st) = bin.stat_self()
    {
        // Exactly what TidyDrive made: anything else in the batch folder stays, with it.
        return matches!(
            disk::remove_settled_batch(bin, b.id.as_bytes(), st.dev),
            Ok(false)
        );
    }
    false
}

/// What Empty did.
#[derive(Debug, Default, Clone, Copy)]
pub struct Emptied {
    pub items: usize,
    pub bytes: i64,
    /// Items left because the run reached its most.
    pub left: usize,
    /// Things in the bin that are not TidyDrive's, left as they are.
    pub foreign: usize,
}

/// Empties a drive's Safe Bin: every item TidyDrive moved there, for good, at most `most` items
/// per press, each under the drive's lock (taken per item). Nothing else in the folder is
/// touched.
pub fn empty(config: &Config, key: &str, by: &str, now: i64, most: usize) -> Result<Emptied> {
    let mut out = Emptied::default();
    // The drive held for the whole Empty: identity and probe once at its start (planning BT.1
    // 10; safety review round 1 MUST 2), each item then under the lock with the drive checked.
    let held = change::JobDrive::start(config, key, None)?;
    let lock = held.file(config)?;
    let bin = match held.top.bin(false)? {
        Some(b) => b,
        None => return Ok(out),
    };
    let (mut all, foreign) = batches(&bin)?;
    out.foreign = foreign;
    drop(lock);
    for b in all.iter_mut() {
        let waiting: Vec<u32> = b
            .batch
            .items
            .values()
            .filter(|s| s.state == State::Moved)
            .map(|s| s.item.n)
            .collect();
        for n in waiting {
            if out.items >= most {
                out.left += 1;
                continue;
            }
            let again = held.file(config)?;
            let bytes = b.batch.items[&n].item.bytes;
            let items = b.items().map_err(away_or)?;
            remove_item(b, &items, n, by, now)?;
            drop(again);
            out.items += 1;
            out.bytes += bytes;
        }
        if drop_if_empty(&bin, b) {
            out.foreign += 1;
        }
    }
    Ok(out)
}

/// After Put back and Delete now: a batch left with nothing in it goes.
pub fn tidy(top: &DriveTop) {
    if let Ok(Some(bin)) = top.bin(false)
        && let Ok((all, _)) = batches(&bin)
    {
        for b in &all {
            let _ = drop_if_empty(&bin, b);
        }
    }
}

/// Finishes what a cut Put back, Delete now, Empty or delete left half done (BT.1 9): at the
/// first change of a new mount, under the drive's lock, with the drive proven the same (the
/// caller's `DriveTop`). An item being removed is removed; one being put back is in the bin
/// again or back at its place, by where it is; one being moved in is in the bin or where it
/// was. Gives how many items it settled. `conn`: the index, where a thing put back that may not be
/// saved is written down.
pub fn finish_cut(top: &DriveTop, place: &Place, conn: Option<&Connection>, now: i64) -> usize {
    let Ok(Some(bin)) = top.bin(false) else {
        return 0;
    };
    let Ok((mut all, _)) = batches(&bin) else {
        return 0;
    };
    let mut settled = 0;
    for b in all.iter_mut() {
        let Ok(items) = b.items() else { continue };
        let cut: Vec<(u32, State, Item, Option<i64>)> = b
            .batch
            .items
            .values()
            .filter(|s| matches!(s.state, State::Purging | State::PuttingBack | State::Moving))
            .map(|s| (s.item.n, s.state, s.item.clone(), s.bin_ino))
            .collect();
        for (n, state, item, ino) in cut {
            let key = n.to_string().into_bytes();
            // Only "not there" says that it is not in the bin.
            let in_bin = match items.stat(&key) {
                Ok(st) => Some(st),
                Err(Errno::NOENT) => None,
                Err(_) => continue,
            };
            let done = match state {
                State::Purging => remove_item(b, &items, n, "TidyDrive", now).is_ok(),
                State::PuttingBack | State::Moving => match in_bin {
                    Some(st) => b
                        .add(Line::Moved {
                            n,
                            at: now,
                            ino: st.ino,
                            purge_after: None,
                            ctime: None,
                        })
                        .is_ok(),
                    None if state == State::PuttingBack => {
                        match back_again(top, place, conn, &items, n, &item, ino) {
                            Out::InBin => b.add(Line::Moved {
                                n,
                                at: now,
                                ino: ino.unwrap_or(item.ino),
                                purge_after: None,
                                ctime: None,
                            }),
                            // Asked again at the next mount or start.
                            Out::Unknown => Err(anyhow!("nobody knows where it is")),
                            _ => b.add(Line::PutBack {
                                n,
                                at: now,
                                to: item.path.clone(),
                                by: "TidyDrive".into(),
                                changed: false,
                            }),
                        }
                        .is_ok()
                    }
                    None => b
                        .add(Line::NotMoved {
                            n,
                            at: now,
                            why: "the move was cut off before it was done".into(),
                        })
                        .is_ok(),
                },
                _ => false,
            };
            if done {
                settled += 1;
            }
        }
        if !b.batch.closed && settled > 0 {
            let _ = b.add(Line::Closed { at: now });
        }
        let _ = drop_if_empty(&bin, b);
    }
    settled
}

/// A put back cut before its last line, with nothing in the bin any more: what is at its place is
/// named once more, so that its name is on the disk for sure, or it is written down that it may
/// not be (ruling CY 2). Nothing there, or something else: it was put back and went elsewhere.
fn back_again(
    top: &DriveTop,
    place: &Place,
    conn: Option<&Connection>,
    items: &Folder,
    n: u32,
    item: &Item,
    ino: Option<i64>,
) -> Out {
    let path = item.path_bytes();
    let found = match verify::find(&top.top, &path) {
        Ok(f) => f,
        Err(Errno::NOENT | Errno::NOTDIR) => return Out::Saved,
        Err(_) => return Out::Unknown,
    };
    let st = &found.stat;
    let fs = top.part.fs_kind;
    // The inode numbers of a Windows format are other ones at each mount.
    let same = (st.kind == Kind::Folder) == item.is_folder()
        && (Some(st.ino) == ino || fs.windows())
        && (item.is_folder()
            || (st.size == item.size && unsaved::as_given(fs, st.mtime_ns, item.mtime_ns)));
    let key = n.to_string().into_bytes();
    let out = if same {
        unsaved::out_again(items, &key, &found.parent, &found.name, (st.dev, st.ino))
    } else {
        Out::Unsaved
    };
    if out == Out::Saved || out == Out::InBin {
        return out;
    }
    match conn.filter(|_| out == Out::Unsaved) {
        Some(c) if unsaved::note(c, place, &found.parent, &path, st).is_ok() => out,
        Some(_) => Out::Unknown,
        None => {
            unsaved::note_later(place, &found.parent, &path, st);
            Out::Unknown
        }
    }
}

/// How many items wait in the drive's bin and their bytes; None when it has no bin.
pub fn size_of(top: &Folder) -> Option<(usize, i64)> {
    let bin = top.open(SAFE_BIN).ok()?;
    let dev = top.stat_self().ok()?.dev;
    let st = bin.stat_self().ok()?;
    if st.kind != Kind::Folder || st.dev != dev {
        return None;
    }
    let (rows, _) = rows(&bin).ok()?;
    Some((rows.len(), rows.iter().map(|r| r.bytes).sum()))
}

/// At most this many rows of one drive's Safe Bin on the page.
const MOST_SECTION_ROWS: usize = crate::places::MOST_ROWS;

/// The Safe Bin page's sections, one per plugged-in drive whose bin holds something (brief 18
/// q), each with its size and its first rows, read live. Owner and family see them; acting
/// (`canAct`) is the owner's, on a drive with changes allowed.
pub fn sections(conn: &Connection, config: &Config, owner: bool) -> Vec<Value> {
    let Ok(list) = fresh_list_to_look(conn, config) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for drive in list["drives"].as_array().into_iter().flatten() {
        for part in drive["parts"].as_array().into_iter().flatten() {
            let state = part["state"].as_str().unwrap_or("");
            if state != "mounted-rw" && state != "mounted-ro" {
                continue;
            }
            let Some(path) = part["path"].as_str() else {
                continue;
            };
            let Ok(top) = open_drive(config, path) else {
                continue;
            };
            let Ok(bin) = top.open(SAFE_BIN) else {
                continue;
            };
            let dev = top.stat_self().map(|s| s.dev).ok();
            if bin.stat_self().ok().map(|s| (s.kind, Some(s.dev))) != Some((Kind::Folder, dev)) {
                continue;
            }
            let Ok((rows, _)) = rows(&bin) else {
                continue;
            };
            if rows.is_empty() {
                continue;
            }
            let key = part_key(part);
            let can_act = owner && state == "mounted-rw";
            // The owner sees why the buttons are greyed on a drive that is read-only (03
            // section 5; UI review round 1 MUST 5).
            let locked_why = if owner && !can_act {
                if part["can_allow_changes"] == Value::Bool(false) {
                    change::FORMAT_READ_ONLY
                } else {
                    change::ALLOW_FIRST
                }
            } else {
                ""
            };
            let bytes: i64 = rows.iter().map(|r| r.bytes).sum();
            let shown: Vec<Value> = rows
                .iter()
                .take(MOST_SECTION_ROWS)
                .map(|r| {
                    json!({
                        "batch": r.batch, "n": r.n, "kind": r.kind, "path": lossy(&r.path),
                        "size": r.size, "modified": r.mtime_ns / 1_000_000_000, "files": r.files,
                        "bytes": r.bytes, "movedAt": r.moved_at, "onlyCopy": true,
                        "retentionDays": manifest::NEVER, "state": "in_bin", "canAct": can_act,
                        "lockedWhy": locked_why,
                    })
                })
                .collect();
            out.push(json!({
                "place": format!("bin:{key}"), "key": key, "name": shown_name(part),
                "items": rows.len(), "bytes": bytes, "rows": shown, "canAct": can_act,
                "lockedWhy": locked_why,
            }));
        }
    }
    out
}
