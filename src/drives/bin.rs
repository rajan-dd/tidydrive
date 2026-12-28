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
use crate::safe::history::History;
use crate::safe::manifest::{self, Batch, Item, ItemState, Line, Part, State, Told};
use crate::safe::unsaved::{self, Out};
use crate::safe::untold;
use crate::safe::verify::{self, Look};
use rustix::io::Errno;

/// A manifest bigger than this is not read (it would not be one TidyDrive wrote for a drive).
const MOST_MANIFEST: i64 = 64 << 20;

/// Said for an item that is not in the drive's Safe Bin (any more).
pub const NOT_IN_BIN: &str = "That is not in this drive's Safe Bin any more. Nothing was changed.";

/// Before the reason why an item stays whose removal was begun, when nobody can say whether a
/// part of it went.
const MAY_BE_GONE: &str = "a part of it may be gone, and what is there cannot be removed now: ";
/// Said of an item whose removal was cut off and that was not found then, but is there.
const SEEN_AGAIN: &str = "it was not found on the drive for a time after its removal was begun, and a part of it may be gone";
/// Why an item stays that is not, by its size, time or number of files, what TidyDrive moved in.
const NOT_AS_MOVED: &str = "what is there now is not what was moved there: something was changed, added or put in its place since. Look at it first";
/// Why an item of a FAT drive stays while the same thing stands at its old place (`both`).
const TWIN: &str = "the same thing stands at its old place too, and on this drive the two can be one: removing this one could take the content of the other. Make a copy of that one, delete it, and then delete this one";
/// The same, of another thing of its kind there: it may be the same one, changed since.
const TWIN_CHANGED: &str = "a move of it was cut off, and something with its name stands at its old place. On this drive the two can share their content: open that one, and make a copy of it, before you delete this one";
/// Why an item of a FAT drive stays whose old folder could not be saved as it was moved in: the
/// drive can show it under both names later, with one content (`finish_cut` looks then).
const NOT_SAVED: &str = "the drive could not save that it left its old place, so it may be seen there again. Eject the drive, put it in again, and look there before you delete this one";
/// Why an item stays whose removal was cut off and that is more than the rest of it.
const CHANGED_SINCE: &str = "something in it was added or changed since its removal began";
/// Why a thing whose move was cut off is not in the bin.
const CUT_OFF: &str = "the move was cut off before it was done";
/// Said of an item whose removal was cut off, until it is settled.
const NOT_ENDED: &str = "it could not be removed to its end, and a part of it may be gone. TidyDrive tries again at the next Put back, Delete now or Empty here";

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

    /// The things that are in the batch, by its manifest; one whose move was cut short counts
    /// when it is there by its number.
    pub fn went(&self) -> Vec<&Item> {
        let items = self.items().ok();
        self.batch
            .items
            .values()
            .filter(|s| match s.state {
                State::Moved => true,
                State::Moving => items
                    .as_ref()
                    .is_some_and(|d| d.stat(s.item.n.to_string().as_bytes()).is_ok()),
                _ => false,
            })
            .map(|s| &s.item)
            .collect()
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
    let mut b = DriveBatch {
        id: String::from_utf8_lossy(id).into_owned(),
        dir,
        batch,
    };
    // One that was taken off the list as it was not found, and is there: a failing drive did not
    // show it then. It waits again.
    // (One that cannot be looked at is listed too: only "not there" says that it is not.)
    if b.batch.items.values().any(|s| s.not_found) {
        let items = b.items();
        for s in b.batch.items.values_mut() {
            let gone = match &items {
                Ok(items) => match items.stat(s.item.n.to_string().as_bytes()) {
                    // Something of somebody else that has its name is not the item.
                    Ok(st) => !may_be(&s.item, &st),
                    Err(e) => e == Errno::NOENT,
                },
                Err(e) => *e == Errno::NOENT,
            };
            if s.state == State::Purged && s.not_found && !gone {
                s.state = State::Moved;
            }
        }
    }
    Some(b)
}

/// Whether what stands at an item's name can be the item, by what a look tells: its kind, and of
/// a file its size and time. Asked without knowing the drive's format, so the time as FAT keeps
/// it counts too: within 2 s, or whole quarters of an hour away (another time zone, `Times`).
/// Of a folder only the kind: a part of it may have gone.
fn may_be(item: &Item, st: &disk::Stat) -> bool {
    if item.is_folder() || st.kind != Kind::File {
        return item.is_folder() && st.kind == Kind::Folder;
    }
    const GRAIN: i64 = 2_000_000_000;
    const QUARTER: i64 = 900_000_000_000;
    let apart = (st.mtime_ns.abs_diff(item.mtime_ns)).min(i64::MAX as u64) as i64;
    let zone = apart <= 104 * QUARTER && (apart + GRAIN) % QUARTER <= 2 * GRAIN;
    st.size == item.size && (apart <= GRAIN || zone)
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
    /// Why it could not be removed for good at the last try.
    pub held: Option<String>,
    /// Which time that was (`held_mark`).
    pub held_mark: Option<String>,
    /// Its removal is not finished, so it cannot be put back now.
    pub purging: bool,
    /// Its removal was begun once.
    pub begun: bool,
}

/// Why an item is held, in the words of its row.
fn held_words(s: &ItemState) -> Option<String> {
    let cut = s.state == State::Purging;
    s.held.clone().or_else(|| {
        if cut {
            Some(NOT_ENDED.into())
        } else {
            (s.not_found && s.removal_begun).then(|| SEEN_AGAIN.into())
        }
    })
}

/// Tells one time an item was held from the next: the page sends back the one it showed, so
/// that nothing goes whose reason to stay nobody has read. None when it is not held.
fn held_mark(s: &ItemState) -> Option<String> {
    let why = held_words(s)?;
    let of = format!("{}\0{why}", s.held_at.unwrap_or(0));
    Some(blake3::hash(of.as_bytes()).to_hex()[..16].to_string())
}

/// What waits in the bin, newest first.
pub fn rows(bin: &Folder) -> Result<(Vec<Row>, usize)> {
    let (all, foreign) = batches(bin)?;
    let mut out = Vec::new();
    for b in all.iter().rev() {
        for s in b.batch.items.values() {
            let purging = s.state == State::Purging;
            if s.state != State::Moved && !purging {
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
                held: held_words(s),
                held_mark: held_mark(s),
                purging,
                begun: s.removal_begun,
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

/// How the times of one drive compare.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    pub fs: FsKind,
    /// The minutes east of UTC the helper opened a FAT or exFAT drive with (`time_offset_min`);
    /// 0 for none.
    pub offset_min: i64,
}

impl Times {
    /// Whether the drive keeps its times as the clock on the wall showed them.
    fn fat(self) -> bool {
        use crate::places::WinFs;
        matches!(self.fs, FsKind::Windows(WinFs::Vfat | WinFs::Exfat))
    }

    /// Whether a time written down before (`was`) and one read `now` are the same time.
    ///
    /// FAT keeps a file's time as the clock on the wall showed it. Before the helper gave the
    /// server's zone at the mount, that was read as UTC; now it is read `offset_min` earlier. So
    /// a time that is earlier by just that much is the same one, written down before (DRIVES-8).
    /// Never the other way round, and no other difference.
    pub fn same(self, was: i64, now: i64) -> bool {
        if same_time(self.fs, was, now) {
            return true;
        }
        self.fat()
            && self.offset_min != 0
            && was
                .checked_sub(self.offset_min * 60_000_000_000)
                .is_some_and(|was| same_time(self.fs, was, now))
    }

    /// Whether a file with the time `t_ns`, read now in an item that was moved in at `moved` and
    /// whose removal began at `at` (both seconds), was written after that.
    ///
    /// On FAT the time can be the one of another clock: with an offset, one written as UTC before
    /// the helper gave the zone; without one, the wall clock of a Windows computer, taken for the
    /// owner's (`clock_min`). It is taken for that only when it cannot be a true time, as it is
    /// later than `now`, and is from before the move by the other clock. In every other case it
    /// is newer: an item held for nothing costs one more press, a file somebody wrote is lost.
    /// Two seconds are the grain of FAT.
    pub fn newer(self, t_ns: i64, at: i64, moved: i64, now: i64, clock_min: i64) -> bool {
        let t = t_ns / 1_000_000_000;
        if t <= at.saturating_add(2) {
            return false;
        }
        let fat = self.fat();
        let other = match self.offset_min {
            0 => t.saturating_sub(clock_min.saturating_mul(60)),
            m => t.saturating_add(m.saturating_mul(60)),
        };
        !(fat && t > now.saturating_add(2) && other <= moved.saturating_add(2))
    }
}

/// Whether the item in the bin is still the very thing the manifest wrote at the move: kind,
/// size, modified time and fingerprint (brief 18 d). Err holds why it cannot be read.
fn still_same(items: &Folder, n: u32, item: &Item, times: Times) -> Result<bool, String> {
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
    if kind == Kind::File && (st.size != item.size || !times.same(item.mtime_ns, st.mtime_ns)) {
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
    /// The "moved" line of a thing that is in the bin, when the drive refused that line: it is
    /// written before anything else is.
    owed: Vec<Line>,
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
    // The manifest's name too is on the drive before anything moves in beside it.
    b.dir.sync().ok();
    Ok(NewBatch {
        b,
        items,
        next: 0,
        owed: Vec::new(),
    })
}

/// What happened to one thing of a delete on a drive.
pub enum MovedIn {
    Moved { files: i64, bytes: i64 },
    Stays(String),
}

/// The batch of a job that goes on after a stop, or that ends after one.
pub enum JobBatch {
    There(Box<NewBatch>),
    /// Its folder is not on the drive.
    Gone,
    /// It is there and cannot be read: nothing is known.
    Unread,
}

/// Whether a line of History is about something of the batch `id`. The line of "Empty this
/// drive's Safe Bin" is about several, named in its detail.
fn names_batch(line: &crate::safe::history::Line, id: &str) -> bool {
    let of = |k: &str| line.detail[k].as_array().into_iter().flatten();
    line.batch == id || (of("gone").chain(of("off_list"))).any(|g| g["batch"].as_str() == Some(id))
}

impl JobBatch {
    pub fn open(top: &DriveTop, id: &str) -> Result<JobBatch> {
        let Some(bin) = top.bin(false)? else {
            return Ok(JobBatch::Gone);
        };
        Ok(match open_batch(&bin, id.as_bytes()) {
            Some(b) => JobBatch::There(Box::new(NewBatch::resume(top, b)?)),
            None => match bin.stat_maybe(id.as_bytes()).map_err(away_or)? {
                Some(_) => JobBatch::Unread,
                None => JobBatch::Gone,
            },
        })
    }

    /// Those of `paths` that the job's journal says went into this batch, and that never came
    /// there: the drive was pulled in that instant, and the rename never reached it. (A batch left
    /// with nothing in it is taken away as the drive comes back. If anything of it was put back or
    /// deleted for good, `history` names it, and then nothing is said here.)
    pub fn never_came<T>(
        &self,
        history: &History,
        id: &str,
        paths: Vec<(T, Vec<u8>)>,
    ) -> Result<Vec<T>> {
        let all = matches!(self, JobBatch::Gone)
            && !paths.is_empty()
            && !history.read_all()?.0.iter().any(|l| names_batch(l, id));
        let never = |path: &[u8]| match self {
            JobBatch::There(b) => b.never_came(path),
            _ => all,
        };
        let out = paths.into_iter().filter(|(_, path)| never(path));
        Ok(out.map(|(i, _)| i).collect())
    }

    pub fn there(self) -> Option<NewBatch> {
        match self {
            JobBatch::There(b) => Some(*b),
            _ => None,
        }
    }
}

impl NewBatch {
    /// A batch a stopped delete began, to go on with. What went into the bin and has no "moved"
    /// line yet gets it first. What still stands at its own place too was not moved (`both`).
    fn resume(top: &DriveTop, mut b: DriveBatch) -> Result<NewBatch> {
        let items = b
            .items()
            .map_err(|e| anyhow!("cannot open the batch's items folder: {e}"))?;
        let next = b.batch.items.keys().max().map_or(0, |n| n + 1);
        let begun: Vec<(u32, i64, Both)> = (b.batch.items.values())
            .filter(|s| s.state == State::Moving)
            .map(|s| {
                let at = s.moving_at.unwrap_or(b.batch.created);
                (s.item.n, at, both(top, &items, &s.item))
            })
            .collect();
        for (n, at, twin) in begun {
            match items.stat(n.to_string().as_bytes()) {
                Ok(_) if twin == Both::Same => b.add(Line::NotMoved {
                    n,
                    at,
                    why: CUT_OFF.into(),
                })?,
                Ok(st) => {
                    b.add(moved_line(n, at, st.ino))?;
                    if twin == Both::Other {
                        let s = b.batch.items[&n].clone();
                        hold(&mut b, &s, at, TWIN_CHANGED)?;
                    }
                }
                Err(Errno::NOENT) => {}
                Err(e) => return Err(away_or(e)),
            }
        }
        Ok(NewBatch {
            b,
            items,
            next,
            owed: Vec::new(),
        })
    }

    /// The thing at `path` when this batch has it in the bin already (the step was cut before
    /// its job wrote so down), or had it: its files and bytes.
    pub fn has(&self, path: &[u8]) -> Option<MovedIn> {
        let path = hex::encode(path);
        let mut items = self.b.batch.items.values();
        items
            .find(|s| went_in(s) && s.item.path == path)
            .map(|s| MovedIn::Moved {
                files: s.item.files,
                bytes: s.item.bytes,
            })
    }

    /// The files and bytes of what went to the bin.
    pub fn held(&self) -> (i64, i64) {
        let items = self.b.batch.items.values();
        (items.filter(|s| went_in(s))).fold((0, 0), |a, s| (a.0 + s.item.files, a.1 + s.item.bytes))
    }

    /// Whether the thing at `path`, said to be in this batch, never came there.
    fn never_came(&self, path: &[u8]) -> bool {
        let path = hex::encode(path);
        let mut items = self.b.batch.items.values();
        // `NotMoved` where the look at the drive as it came back settled it. One that was put back
        // meanwhile is another thing.
        items
            .rfind(|s| s.item.path == path)
            .is_some_and(|s| matches!(s.state, State::Moving | State::NotMoved))
    }

    fn write_owed(&mut self) -> Result<()> {
        while let Some(line) = self.owed.first() {
            self.b.add(line.clone())?;
            self.owed.remove(0);
        }
        Ok(())
    }

    /// Moves the thing at `path` (below the drive's top) into the batch, as an only copy kept
    /// until it is deleted by hand: its facts and fingerprint first in the manifest, then one
    /// no-replace rename on the drive. Never across devices.
    ///
    /// `expect`: for a move from the drive, the fingerprint (hex) its copy was checked against;
    /// a thing that reads otherwise now changed after it was copied and stays where it is (M7;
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
            && hex::encode(&content.hash) != want
        {
            return Ok(MovedIn::Stays("it changed after it was copied".into()));
        }
        self.write_owed()?;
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
        let mut lines = Vec::new();
        match disk::rename_new_told(
            &parent,
            name,
            &self.items,
            &key,
            "drive_bin_move",
            (st.dev, st.ino),
        ) {
            Ok(disk::Renamed::Saved) => {}
            Ok(disk::Renamed::Unsaved) => {
                let place = Place::Drive(top.part.key.clone());
                unsaved::note_near_later(&place, &parent, crate::shield::parent(path));
                if top.part.times().fat() {
                    lines.push(Line::Held {
                        n,
                        at: now,
                        why: NOT_SAVED.into(),
                    });
                }
            }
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
        // It is in the bin whatever becomes of its line: it is never said to have stayed.
        lines.insert(0, moved_line(n, now, ino));
        for line in lines {
            let wrote =
                if !self.owed.is_empty() || crate::safe::failpoint::fails("drive_bin_moved_line") {
                    Err(anyhow!("a line before it waits, or a test made it fail"))
                } else {
                    self.b.add(line.clone())
                };
            if let Err(e) = wrote {
                tracing::warn!(problem = %format!("{e:#}"), "a line of a drive's manifest waits");
                self.b.batch.apply(&line);
                self.owed.push(line);
            }
        }
        Ok(MovedIn::Moved {
            files: content.files,
            bytes: content.bytes,
        })
    }

    pub fn close(mut self, now: i64) -> Result<DriveBatch> {
        self.write_owed()?;
        self.b.add(Line::Closed { at: now })?;
        Ok(self.b)
    }
}

/// The manifest's line of a thing that is in the bin.
fn moved_line(n: u32, at: i64, ino: i64) -> Line {
    Line::Moved {
        n,
        at,
        ino,
        purge_after: None,
        ctime: None,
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

/// What a put back did: its words, whether what is back may not be saved on the drive, and
/// whether it changed in the Safe Bin.
pub struct CameBack {
    pub words: String,
    pub unsaved: bool,
    pub changed: bool,
}

/// Puts one item back where it was, never over anything: missing folders on the way are made
/// again; a name taken there leaves it in the bin, in words. Says "changed in the Safe Bin"
/// when it is not what was moved (BT.1 7).
pub fn put_back(
    conn: &Connection,
    top: &DriveTop,
    key: &str,
    batch: &str,
    n: u32,
    by: &str,
    now: i64,
) -> Result<CameBack> {
    let place = Place::Drive(key.to_string());
    let bin = top
        .bin(false)?
        .ok_or_else(|| anyhow::Error::new(Refusal::new(NOT_IN_BIN)))?;
    let mut all = batches(&bin)?.0;
    let Some(b) = find(&mut all, batch, n) else {
        return refuse(NOT_IN_BIN);
    };
    let item = b.batch.items[&n].item.clone();
    let state = b.batch.items[&n].clone();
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
    let changed = match still_same(&items, n, &item, top.part.times()) {
        Ok(same) => !same,
        Err(why) => {
            return refuse(format!(
                "{shown} cannot be put back: {why}. Nothing was changed."
            ));
        }
    };
    // Whether a part of it went at a removal that was begun before.
    let part = if changed {
        match stays_as(&items, &state, top.part.times(), false) {
            manifest::REST_STAYS => Some(Part::Gone),
            MAY_BE_GONE => Some(Part::Maybe),
            _ => None,
        }
    } else {
        None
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
                    Ok(()) => {
                        if let Ok(st) = at.stat(folder) {
                            unsaved::named(conn, &place, &at, &way, &st, true);
                        }
                    }
                    Err(Errno::EXIST) => {}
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
    } else if let Ok(st) = at.stat(name) {
        unsaved::named(conn, &place, &at, &path, &st, false);
    }
    b.add(Line::PutBack {
        n,
        at: now,
        to: item.path.clone(),
        by: by.to_string(),
        changed,
        told: Some(Told {
            unsaved,
            part,
            ..Default::default()
        }),
    })?;
    crate::safe::failpoint::hit("drive_bin_line");
    Ok(CameBack {
        words: back_words(&shown, changed, part, unsaved),
        unsaved,
        changed,
    })
}

/// What a put back says. `part`: whether a part of it went at a removal begun before.
pub(crate) fn back_words(shown: &str, changed: bool, part: Option<Part>, unsaved: bool) -> String {
    let mut words = if part == Some(Part::Gone) {
        format!(
            "Only a part of {shown} is back: its removal was stopped before, and what was removed then is gone for good."
        )
    } else if part == Some(Part::Maybe) {
        format!(
            "{shown} is back, but it is not quite what was deleted: its removal was begun before, and a part of it may be gone for good."
        )
    } else if changed {
        format!("{shown} is back. It changed in the Safe Bin, so it is not quite what was deleted.")
    } else {
        format!("{shown} is back.")
    };
    if unsaved {
        words.push_str(" But it may not be saved on the drive. Check the drive, and keep any other copy of it.");
    }
    words
}

/// Said of a thing that was asked to go and is not on the drive.
pub(crate) fn off_list_words(path: &str, name: &str, by: &str) -> String {
    format!(
        "{path} was not found on the drive; taken off the list of the Safe Bin of {name} by {by}. Nothing was removed."
    )
}

/// What Delete now did.
pub struct Deleted {
    pub path: String,
    pub bytes: i64,
    /// Only a part of it went: why the rest stays.
    pub rest: Option<String>,
    /// It was not there: only its row went.
    pub not_found: bool,
}

/// Said when this very press found that an item is not what the page showed.
pub fn held_just_now(path: &str, why: Option<&str>) -> String {
    format!(
        "{path} stays in this drive's Safe Bin: {}. Nothing of it was removed now. Load the page again and look at it first.",
        why.unwrap_or("its removal was begun before and did not end")
    )
}

/// Removes one item for good: only the item TidyDrive moved there (its number in its batch),
/// never anything else in the bin. Refuses when nothing of it went.
/// `held`: the `held_mark` of the row the page showed.
pub fn delete_now(
    top: &DriveTop,
    batch: &str,
    n: u32,
    held: Option<&str>,
    by: &str,
    now: i64,
) -> Result<Deleted> {
    let bin = top
        .bin(false)?
        .ok_or_else(|| anyhow::Error::new(Refusal::new(NOT_IN_BIN)))?;
    let mut all = batches(&bin)?.0;
    let Some(b) = find(&mut all, batch, n) else {
        return refuse(NOT_IN_BIN);
    };
    let state = &b.batch.items[&n];
    let item = state.item.clone();
    let path = lossy(&item.path_bytes());
    let told = held_mark(state).is_none_or(|m| Some(&*m) == held);
    if !told || top.just_held.iter().any(|(b, i)| b == batch && *i == n) {
        return refuse(held_just_now(&path, held_words(state).as_deref()));
    }
    let there = (b.items()).and_then(|i| i.stat(n.to_string().as_bytes()).map(|_| i));
    let items = match there {
        Ok(items) => items,
        // Somebody took it, or the whole `items` folder, away: the row goes, or it would stay
        // for ever.
        Err(Errno::NOENT) => {
            b.add(Line::Purged {
                n,
                at: now,
                by: by.to_string(),
                not_found: true,
                told: Some(Told::default()),
            })?;
            return Ok(Deleted {
                path,
                bytes: 0,
                rest: None,
                not_found: true,
            });
        }
        Err(e) => return Err(away_or(e)),
    };
    let rest = match remove_item(top, b, &items, n, by, now)? {
        Ok(()) => None,
        Err(s) if s.part => Some(s.reason),
        Err(s) => {
            return refuse(format!("{path} stays in this drive's Safe Bin: {}.", s.why));
        }
    };
    Ok(Deleted {
        path,
        bytes: item.bytes,
        rest,
        not_found: false,
    })
}

/// An item that could not be removed, or not all of it.
struct Stuck {
    /// As it is written with the item.
    why: String,
    /// The reason alone.
    reason: String,
    /// A part of it went in this try.
    part: bool,
}

/// What is there of an item, by its names only: nothing is read.
#[derive(Default)]
struct Left {
    files: i64,
    bytes: i64,
    /// A file in it has a time that the caller calls newer.
    newer: bool,
    /// A link or an odd thing: no item had one when it was moved.
    odd: bool,
}

fn left_of(
    dir: &Folder,
    name: &[u8],
    dev: i64,
    newer: &dyn Fn(i64) -> bool,
    out: &mut Left,
) -> Result<(), Errno> {
    let st = dir.stat(name)?;
    if st.dev != dev {
        return Err(Errno::XDEV);
    }
    match st.kind {
        Kind::Folder => {
            let sub = dir.open(name)?;
            for child in sub.names()? {
                left_of(&sub, &child, dev, newer, out)?;
            }
        }
        Kind::File => {
            out.files += 1;
            out.bytes = out.bytes.saturating_add(st.size);
            out.newer |= newer(st.mtime_ns) || newer(st.ctime_ns);
        }
        _ => out.odd = true,
    }
    Ok(())
}

fn left(items: &Folder, key: &[u8], newer: &dyn Fn(i64) -> bool) -> Result<Left, Errno> {
    let mut out = Left::default();
    left_of(items, key, items.stat_self()?.dev, newer, &mut out)?;
    Ok(out)
}

/// Why what is there of an item whose removal was cut off is more than the rest of it: somebody
/// added to it or changed it since, and nobody asked for that to go. None when nothing says so.
/// (The manifest knows of a folder only the count, the size and one digest of all of it.)
fn changed_since(
    items: &Folder,
    s: &ItemState,
    times: Times,
    now: i64,
    clock_min: i64,
) -> Option<String> {
    let key = s.item.n.to_string().into_bytes();
    let item = &s.item;
    let newer = |t: i64| {
        s.purging_at
            .is_some_and(|at| times.newer(t, at, s.moved_at.unwrap_or(at), now, clock_min))
    };
    let changed = match (items.stat(&key), left(items, &key, &newer)) {
        // It is all gone: only its last line is missing.
        (Err(Errno::NOENT), _) => false,
        (Err(e), _) | (_, Err(e)) => {
            return Some(format!(
                "what is left of it cannot be looked at ({})",
                match e {
                    Errno::XDEV => "something is mounted in it".into(),
                    e => e.to_string(),
                }
            ));
        }
        (Ok(st), Ok(left)) => {
            let other = if item.is_folder() {
                st.kind != Kind::Folder
            } else {
                st.kind != Kind::File
                    || st.size != item.size
                    || !times.same(item.mtime_ns, st.mtime_ns)
            };
            other || left.newer || left.odd || left.files > item.files || left.bytes > item.bytes
        }
    };
    changed.then(|| CHANGED_SINCE.into())
}

/// The words before the reason why an item stays: whether a part of it went, now (`gone`) or at a
/// try before (`s`: as it was before this one).
fn stays_as(items: &Folder, s: &ItemState, times: Times, gone: bool) -> &'static str {
    let known = (s.held.as_deref()).is_some_and(|h| h.starts_with(manifest::REST_STAYS));
    if gone || known {
        return manifest::REST_STAYS;
    }
    if !s.removal_begun || !s.item.is_folder() {
        return manifest::CANNOT_GO;
    }
    let key = s.item.n.to_string().into_bytes();
    match left(items, &key, &|_| false) {
        Ok(left) if left.files < s.item.files => manifest::REST_STAYS,
        Ok(_) if still_same(items, s.item.n, &s.item, times) == Ok(true) => manifest::CANNOT_GO,
        _ => MAY_BE_GONE,
    }
}

/// An item that stays is in the bin again, with why. `s`: as it was before the try.
fn hold(b: &mut DriveBatch, s: &ItemState, now: i64, why: &str) -> Result<()> {
    let n = s.item.n;
    if b.batch.items[&n].state == State::Purging {
        b.add(Line::Moved {
            n,
            at: s.moved_at.unwrap_or(now),
            ino: s.bin_ino.unwrap_or(s.item.ino),
            purge_after: None,
            ctime: None,
        })?;
    }
    b.add(Line::Held {
        n,
        at: now,
        why: why.to_string(),
    })
}

/// Every item of the batch is gone from the bin (put back, deleted for good, never moved in).
/// Never one with an item that was not found: a failing drive can show a folder as empty, and the
/// manifest is all that knows the item when it is seen again.
fn is_settled(b: &DriveBatch) -> bool {
    let gone = |s: State| matches!(s, State::PutBack | State::Purged | State::NotMoved);
    (b.batch.items.values()).all(|s| gone(s.state) && !s.not_found)
        && match b.items() {
            Ok(items) => items.names().is_ok_and(|n| n.is_empty()),
            Err(e) => e == Errno::NOENT,
        }
}

/// A settled batch whose folder holds something TidyDrive did not put there: it stays.
fn holds_other(b: &DriveBatch) -> bool {
    let ours = |n: &Vec<u8>| n == manifest::NAME || n == manifest::ITEMS;
    is_settled(b) && b.dir.names().is_ok_and(|names| !names.iter().all(ours))
}

/// How many things stand at the name of an item that is not in the bin: put there by somebody
/// else, or the second name of one that is at its own place (`both`). They are not on the
/// list, and stay.
fn strangers(b: &DriveBatch) -> usize {
    let Ok(items) = b.items() else {
        return 0;
    };
    (b.batch.items.values())
        .filter(|s| match s.state {
            State::NotMoved | State::PutBack => true,
            State::Purged => s.not_found,
            _ => false,
        })
        .filter(|s| items.stat(s.item.n.to_string().as_bytes()).is_ok())
        .count()
}

/// Whether an item looks as it did when it was moved in, by its names, sizes and times only:
/// nothing is read. One whose shown reason says that it changed, or that a part may be gone, was
/// looked at with that reason.
fn as_moved(items: &Folder, s: &ItemState, times: Times) -> bool {
    let key = s.item.n.to_string().into_bytes();
    let said = [NOT_AS_MOVED, CHANGED_SINCE, SEEN_AGAIN];
    if held_words(s).is_some_and(|why| said.iter().any(|w| why.contains(w))) {
        return true;
    }
    let Ok(st) = items.stat(&key) else {
        // Its removal says why it cannot be looked at.
        return true;
    };
    if !s.item.is_folder() {
        // On FAT the server's summer time moves every time by an hour: that is no change.
        const HOUR: u64 = 3_600_000_000_000;
        const GRAIN: u64 = 2_000_000_000;
        let apart = s.item.mtime_ns.abs_diff(st.mtime_ns);
        let zone = times.fat() && (apart.saturating_add(GRAIN)) % HOUR <= 2 * GRAIN;
        return may_be(&s.item, &st) && (zone || times.same(s.item.mtime_ns, st.mtime_ns));
    }
    st.kind == Kind::Folder
        && left(items, &key, &|_| false).map_or(true, |l| {
            !l.odd && l.files <= s.item.files && l.bytes <= s.item.bytes
        })
}

/// Removes one item for good, once all of it was looked at. When it cannot go, or not all of it
/// went, it is in the bin again, held with the reason (Err).
fn remove_item(
    top: &DriveTop,
    b: &mut DriveBatch,
    items: &Folder,
    n: u32,
    by: &str,
    now: i64,
) -> Result<Result<(), Stuck>> {
    let times = top.part.times();
    let s = b.batch.items[&n].clone();
    let key = n.to_string().into_bytes();
    let mut gone = false;
    let mut error = None;
    let there = !matches!(items.stat(&key), Err(Errno::NOENT));
    let look = if there && s.state == State::Moved && !as_moved(items, &s, times) {
        // Nobody was told: the page shows it with this reason, and then it may go.
        Err(NOT_AS_MOVED.into())
    } else if there && looks_the_same(top, items, &s.item).is_some_and(|(_, same)| same) {
        // Whatever was told: it goes only once the other is not there any more.
        Err(TWIN.into())
    } else if there {
        disk::make_removable(items, &key)
    } else {
        Ok(())
    };
    let reason = match look {
        Err(why) => why,
        Ok(()) => {
            if s.state != State::Purging {
                b.add(Line::Purging { n, at: now })?;
            }
            crate::safe::failpoint::slow("drive_bin_purge");
            crate::safe::failpoint::hit("drive_bin_purge");
            // Test builds: the drive gives an error and takes no line any more.
            if crate::safe::failpoint::fails("drive_bin_cut") {
                return Err(away_or(Errno::IO));
            }
            // Test builds: something in it is not there any more, the rest is.
            // Or it cannot be removed.
            let tried = if crate::safe::failpoint::fails("drive_bin_noent") {
                Err(Errno::NOENT)
            } else if crate::safe::failpoint::fails("drive_bin_remove") {
                Err(Errno::ACCESS)
            } else {
                disk::remove_all(items, &key, &mut gone)
            };
            let done = match tried {
                // "Not there" can be of something in it, while the rest is still there: only the
                // item's own name says that it is gone.
                Ok(()) | Err(Errno::NOENT) => match items.stat(&key) {
                    Err(Errno::NOENT) => Ok(()),
                    Ok(_) => Err(None),
                    Err(e) => Err(Some(e)),
                },
                Err(e) => Err(Some(e)),
            };
            match done {
                Ok(()) => {
                    items.sync().ok();
                    b.add(Line::Purged {
                        n,
                        at: now,
                        by: by.to_string(),
                        not_found: false,
                        told: Some(Told {
                            bytes: s.item.bytes,
                            ..Default::default()
                        }),
                    })?;
                    crate::safe::failpoint::hit("drive_bin_line");
                    return Ok(Ok(()));
                }
                Err(e) => {
                    error = e;
                    e.map_or_else(
                        || "something in it changed while it was removed".into(),
                        disk::not_removed,
                    )
                }
            }
        }
    };
    let why = format!("{}{reason}", stays_as(items, &s, times, gone));
    match (hold(b, &s, now, &why), error) {
        (Ok(()), _) => Ok(Err(Stuck {
            why,
            reason,
            part: gone,
        })),
        // The drive went away, or takes no change any more.
        (Err(_), Some(e)) => Err(away_or(e)),
        (Err(e), None) => Err(e),
    }
}

/// A batch whose every item is gone (put back or deleted for good) is taken away whole: its
/// manifest and empty items folder. Only a batch TidyDrive reads as its own.
/// Never the batch of a delete that has not ended. Only once History has its lines
/// (`tell_then_drop`): the manifest is what they are written from.
fn drop_if_empty(conn: Option<&Connection>, bin: &Folder, b: &DriveBatch) {
    if is_settled(b)
        && !being_filled(conn, b)
        && let Ok(st) = bin.stat_self()
    {
        // Exactly what TidyDrive made: anything else in the batch folder stays, with it.
        let _ = disk::remove_settled_batch(bin, b.id.as_bytes(), st.dev);
    }
}

/// Writes the lines of History that the batches of a drive still owe, and takes away each batch
/// left with nothing in it: the manifest is the only thing that knows of those lines. One whose
/// lines cannot be written stays, for the next look. After Put back, Delete now and Empty only
/// the batches left with nothing are looked at; at the first change of a mount `all`.
pub fn tidy(config: &Config, conn: Option<&Connection>, top: &DriveTop, now: i64, all: bool) {
    let Ok(Some(bin)) = top.bin(false) else {
        return;
    };
    let Ok((batches, _)) = batches(&bin) else {
        return;
    };
    let mut said = None;
    for b in batches.iter().filter(|b| all || is_settled(b)) {
        match untold::tell_drive(config, conn, &top.part, &b.batch, &mut said, now) {
            Ok(()) => drop_if_empty(conn, &bin, b),
            Err(e) => {
                tracing::error!(batch = b.id, problem = %format!("{e:#}"), "a line of a drive's Safe Bin was not written")
            }
        }
    }
}

/// The things of one batch that the Safe Bin page counted, for its Empty button: first and last
/// number of each run of items. A number is never used twice in a batch, and a batch name never
/// twice, so whatever is deleted later is never in it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Shown {
    pub batch: String,
    pub items: Vec<(u32, u32)>,
    /// The held ones of them, by number, with the mark of the reason the page showed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<(u32, String)>,
}

/// All that wait of `rows` (each batch's together, by number, as `rows()` gives them), not only
/// the first ones the page draws: the question before Empty says the count and size of all of them.
pub fn shown_of(rows: &[Row]) -> Vec<Shown> {
    let mut out: Vec<Shown> = Vec::new();
    for r in rows.iter().filter(|r| !r.purging) {
        match out.last_mut() {
            Some(s) if s.batch == r.batch => match s.items.last_mut() {
                Some(run) if run.1.checked_add(1) == Some(r.n) => run.1 = r.n,
                _ => s.items.push((r.n, r.n)),
            },
            _ => out.push(Shown {
                batch: r.batch.clone(),
                items: vec![(r.n, r.n)],
                held: Vec::new(),
            }),
        }
        if let (Some(mark), Some(s)) = (&r.held_mark, out.last_mut()) {
            s.held.push((r.n, mark.clone()));
        }
    }
    out
}

/// What Empty did.
#[derive(Debug, Default)]
pub struct Emptied {
    pub items: usize,
    /// The items that went: batch and number.
    pub gone: Vec<(String, u32)>,
    pub bytes: i64,
    /// Items left because the run reached its most, or stopped.
    pub left: usize,
    /// Why the run stopped part-way. What is counted above is gone all the same.
    pub stopped: Option<anyhow::Error>,
    /// The item the run stopped at had begun to go: it may be removed in part.
    pub in_part: bool,
    /// Items the page did not show, as they came later: they stay.
    pub later: usize,
    /// Items that stay as their removal was begun before: not in the page's count, or held only
    /// just now.
    pub before: usize,
    /// Items that stay as the page did not show why they are held.
    pub untold: usize,
    /// What a removal that was cut off before had left, settled first.
    pub cut: Settled,
    /// Items that lost a part in this run, their rest held with its reason; and the first one's
    /// path and reason.
    pub parts: usize,
    pub first_part: Option<(String, String)>,
    /// Things the page showed that were not found: nothing was removed for them.
    pub missing: usize,
    /// Whole items that cannot be removed now; each is held with its reason.
    pub stuck: usize,
    /// Things in the bin that are not TidyDrive's, left as they are.
    pub foreign: usize,
}

/// One press of Empty: who and when, at most `most` items, and what the page showed: the list
/// and the drive's mark.
pub struct Press<'a> {
    pub by: &'a str,
    pub now: i64,
    pub most: usize,
    pub shown: &'a [Shown],
    pub mark: &'a str,
}

/// Refuses when the drive is not on the plug-in the page showed: a copy of a drive has the same
/// key, the same batches and the same numbers.
pub fn as_shown(top: &DriveTop, mark: &str) -> Result<()> {
    if super::mark::same_here(mark, &top.part) {
        Ok(())
    } else {
        refuse(super::mark::OTHER_PLUG)
    }
}

/// Whether item `n`, whose file is not found, should be there: its batch says that it waits, or
/// cannot be read, or does not know it. False when it was put back or removed since.
fn should_be_there(bin: &Folder, batch: &str, n: u32) -> bool {
    match open_batch(bin, batch.as_bytes()) {
        Some(b) => (b.batch.items.get(&n)).is_none_or(|s| s.state == State::Moved),
        None => !matches!(bin.stat(batch.as_bytes()), Err(Errno::NOENT)),
    }
}

/// Whether the delete (or move) that fills this batch has not ended: the batch's own first line
/// names its job. Its folder then stays, and is not closed, whatever is left in it.
fn being_filled(conn: Option<&Connection>, b: &DriveBatch) -> bool {
    let job = (b.batch.plan)
        .strip_prefix(crate::safe::ops::drive_delete::ID_WORD)
        .and_then(|n| n.parse::<i64>().ok());
    let Some(job) = job else { return false };
    let state = conn.map(|c| {
        c.query_row("SELECT state FROM file_jobs WHERE id=?1", [job], |r| {
            r.get::<_, String>(0)
        })
        .optional()
    });
    match state {
        Some(Ok(state)) => state.is_some_and(|s| !matches!(&*s, "done" | "failed" | "stopped")),
        // Nobody can say: it stays.
        _ => true,
    }
}

/// Empties a drive's Safe Bin: every item TidyDrive moved there that the page showed, for good,
/// at most `most` items per press, each under the drive's lock (taken per item) and on the
/// plug-in the page showed. What came later stays, and nothing else in the folder is touched.
/// `begun` is told how many items and bytes will go, before the first one does. An error after
/// that does not lose the count: it is in `stopped`. `line` writes the History line of what was
/// done and says whether it is written: only then the batches left with nothing go.
pub fn empty(
    config: &Config,
    conn: &Connection,
    key: &str,
    press: &Press,
    begun: &mut dyn FnMut(usize, i64) -> Result<()>,
    line: &mut dyn FnMut(&Emptied) -> bool,
) -> Result<()> {
    let (by, now, most) = (press.by, press.now, press.most);
    let mut out = Emptied::default();
    let mut runs: std::collections::HashMap<&str, Vec<(u32, u32)>> = Default::default();
    for s in press.shown {
        runs.entry(&s.batch).or_default().extend(&s.items);
    }
    let was_shown = |batch: &str, n: u32| {
        runs.get(batch)
            .is_some_and(|r| r.iter().any(|(a, z)| (*a..=*z).contains(&n)))
    };
    // The drive held for the whole Empty: identity and probe once at its start (planning BT.1
    // 10; safety review round 1 MUST 2), each item then under the lock with the drive checked.
    let held = change::JobDrive::start(config, key, None)?;
    let locked = || {
        let lock = held.file(config)?;
        as_shown(&held.top, press.mark)?;
        Ok::<_, anyhow::Error>(lock)
    };
    let lock = locked()?;
    let bin = match held.top.bin(false)? {
        Some(b) => b,
        None => {
            line(&out);
            return Ok(());
        }
    };
    out.cut = change::settle_removals(config, key, &held.top);
    // What was held just now, here or as the drive was opened, is not what the page showed: it
    // stays, with its reason to read first.
    let mut just_held = out.cut.held.clone();
    just_held.extend_from_slice(&held.top.just_held);
    let held_now = |batch: &str, n: u32| just_held.iter().any(|(b, i)| b == batch && *i == n);
    let (mut all, foreign) = batches(&bin)?;
    out.foreign = foreign + all.iter().map(strangers).sum::<usize>();
    let mut untold = std::collections::HashSet::new();
    let told: std::collections::HashSet<(&str, u32, &str)> = (press.shown.iter())
        .flat_map(|s| s.held.iter().map(|(n, m)| (&*s.batch, *n, &**m)))
        .collect();
    for b in &all {
        for s in b.batch.items.values() {
            let n = s.item.n;
            if s.state == State::Moved
                && was_shown(&b.id, n)
                && !held_now(&b.id, n)
                && held_mark(s).is_some_and(|m| !told.contains(&(&*b.id, n, &*m)))
            {
                untold.insert((b.id.clone(), n));
            }
        }
    }
    out.untold = untold.len();
    // What was shown and is in no batch that can be read. A batch that is gone was emptied.
    for (id, runs) in &runs {
        let total: usize = (runs.iter())
            .map(|(a, z)| (z.saturating_sub(*a) as usize).saturating_add(1))
            .fold(0, usize::saturating_add);
        let known = match all.iter().find(|b| b.id == *id) {
            Some(b) => (b.batch.items.keys())
                .filter(|n| was_shown(id, **n))
                .count(),
            None if !manifest::valid_batch_name(id.as_bytes())
                || matches!(bin.stat(id.as_bytes()), Err(Errno::NOENT)) =>
            {
                total
            }
            None => {
                out.foreign = out.foreign.saturating_sub(1);
                0
            }
        };
        out.missing = out.missing.saturating_add(total.saturating_sub(known));
    }
    drop(lock);
    let waiting = |b: &DriveBatch| -> Vec<(u32, i64)> {
        let items = b.batch.items.values();
        items
            .filter(|s| s.state == State::Moved && was_shown(&b.id, s.item.n))
            .filter(|s| !held_now(&b.id, s.item.n))
            .filter(|s| untold.is_empty() || !untold.contains(&(b.id.clone(), s.item.n)))
            .map(|s| (s.item.n, s.item.bytes))
            .collect()
    };
    let to_go: Vec<(u32, i64)> = all.iter().flat_map(&waiting).take(most).collect();
    if !to_go.is_empty() {
        begun(to_go.len(), to_go.iter().map(|i| i.1).sum())?;
    }
    for b in all.iter_mut() {
        for (n, bytes) in waiting(b) {
            if out.items >= most || out.stopped.is_some() {
                out.left += 1;
                continue;
            }
            let again = match locked() {
                Ok(lock) => lock,
                Err(e) => {
                    out.stopped = Some(e);
                    out.left += 1;
                    continue;
                }
            };
            let items = (b.items()).and_then(|i| i.stat(n.to_string().as_bytes()).map(|_| i));
            let items = match items {
                Ok(items) => items,
                // Nothing is written of a thing that is not found: on a damaged drive it may
                // still be there. One put back or removed by another press is not this one's.
                Err(Errno::NOENT) => {
                    if should_be_there(&bin, &b.id, n) {
                        out.missing += 1;
                    }
                    continue;
                }
                Err(e) => {
                    out.stopped = Some(away_or(e));
                    out.left += 1;
                    continue;
                }
            };
            let gone = match remove_item(&held.top, b, &items, n, by, now) {
                Ok(gone) => gone,
                Err(e) => {
                    out.stopped = Some(e);
                    let s = &b.batch.items[&n];
                    if s.state == State::Moved && !s.removal_begun {
                        out.left += 1;
                    } else {
                        out.in_part = true;
                    }
                    continue;
                }
            };
            drop(again);
            if let Err(s) = gone {
                if s.part {
                    out.parts += 1;
                    let path = lossy(&b.batch.items[&n].item.path_bytes());
                    out.first_part.get_or_insert((path, s.reason));
                } else {
                    out.stuck += 1;
                }
                continue;
            }
            out.gone.push((b.id.clone(), n));
            out.items += 1;
            out.bytes += bytes;
        }
        // Read again under the lock: a delete that still runs may have put more in this batch.
        if out.stopped.is_none()
            && b.batch.items.values().all(|s| s.state != State::Moved)
            && let Ok(_lock) = locked()
            && let Some(b) = open_batch(&bin, b.id.as_bytes())
            && !being_filled(Some(conn), &b)
            && holds_other(&b)
        {
            out.foreign += 1;
        }
    }
    // Read at the end, so that what came while this ran is said too.
    if let Ok((rows, _)) = rows(&bin) {
        // One whose removal was begun is no new one: the page showed it apart from its count.
        let others = (rows.iter()).filter(|r| !was_shown(&r.batch, r.n) || held_now(&r.batch, r.n));
        let (before, later): (Vec<_>, Vec<_>) = others.partition(|r| r.begun);
        out.before = before.len();
        out.later = later.len();
    }
    // It is done and said: a batch that cannot go now goes at the next look.
    if line(&out)
        && let Ok(_lock) = locked()
    {
        tidy(config, Some(conn), &held.top, now, false);
    }
    Ok(())
}

/// Finishes what a cut Put back, Delete now, Empty or delete left half done (BT.1 9): at the
/// first change of a new mount (a removal: also before each Put back, Delete now and Empty),
/// under the drive's lock, with the drive proven the same (the
/// caller's `DriveTop`). An item being removed is removed; one being put back is in the bin
/// again or back at its place, by where it is; one being moved in is in the bin or where it
/// was, and so is one whose move the drive could not save (`NOT_SAVED`). One that cannot be settled never stops the others. `conn`: the index, where a thing put
/// back that may not be saved is written down. `removals`: only the items being removed.
/// `clock_min`: minutes east of UTC of the owner's clock (`Times::newer`). The caller writes its
/// line of History, and then `tidy` takes away the batches left with nothing.
pub fn finish_cut(
    top: &DriveTop,
    place: &Place,
    conn: Option<&Connection>,
    now: i64,
    removals: bool,
    clock_min: i64,
) -> Settled {
    let mut out = Settled::default();
    let Ok(Some(bin)) = top.bin(false) else {
        return out;
    };
    let Ok((mut all, _)) = batches(&bin) else {
        return out;
    };
    for b in all.iter_mut() {
        let mut states = b.batch.items.values().map(|s| s.state);
        if removals && !states.any(|s| s == State::Purging) {
            continue;
        }
        let half = |s: &ItemState| matches!(s.state, State::PuttingBack | State::Moving);
        let halves = !removals && b.batch.items.values().any(half);
        let mut opened = b.items();
        // The whole folder is gone, and something was on its way in or out: that is settled by
        // where it is now. First what is not at its place either: nobody can say that it was
        // moved back, or not moved. The rest needs the folder: an empty one is what the batch had
        // at first. In this order, a stop at any point leaves nothing that is told wrongly after.
        if halves && matches!(opened, Err(Errno::NOENT)) {
            let nowhere: Vec<u32> = (b.batch.items.values())
                .filter(|s| half(s) && !still_there(top, s))
                .map(|s| s.item.n)
                .collect();
            let mut told = true;
            for n in nowhere {
                let line = Line::Purged {
                    n,
                    at: now,
                    by: "TidyDrive".into(),
                    not_found: true,
                    told: Some(Told::default()),
                };
                if b.add(line).is_ok() {
                    out.items += 1;
                } else {
                    told = false;
                }
            }
            if told && b.dir.make_folder(manifest::ITEMS, 0o700).is_ok() {
                opened = b.items();
            }
        }
        let items = match opened {
            Ok(items) => items,
            // The whole folder is gone: nobody can say who removed what was in it.
            Err(Errno::NOENT) => {
                let all = b.batch.items.values();
                let cut: Vec<u32> = all
                    .filter(|s| s.state == State::Purging)
                    .map(|s| s.item.n)
                    .collect();
                for n in cut {
                    let line = Line::Purged {
                        n,
                        at: now,
                        by: "TidyDrive".into(),
                        not_found: true,
                        told: Some(Told::default()),
                    };
                    if b.add(line).is_ok() {
                        out.items += 1;
                        out.not_found.push((b.id.clone(), n));
                    }
                }
                continue;
            }
            Err(_) => continue,
        };
        let cut: Vec<(u32, State, Item, Option<i64>)> = b
            .batch
            .items
            .values()
            .filter(|s| match s.state {
                State::Purging => true,
                State::PuttingBack | State::Moving => !removals,
                State::Moved => !removals && s.held.as_deref() == Some(NOT_SAVED),
                _ => false,
            })
            .map(|s| (s.item.n, s.state, s.item.clone(), s.bin_ino))
            .collect();
        for (n, state, item, ino) in cut {
            // Whether a part of it went, for the words of one that is back.
            let part = b.batch.items[&n].lost_part();
            let key = n.to_string().into_bytes();
            // Only "not there" says that it is not in the bin.
            let in_bin = match items.stat(&key) {
                Ok(st) => Some(st),
                Err(Errno::NOENT) => None,
                Err(_) => continue,
            };
            // It may have gone just before the cut, or a failing drive does not show it: nobody saw
            // it go, so it is not said to be removed, and it is listed again when it is seen.
            if state == State::Purging && in_bin.is_none() {
                if b.add(Line::Purged {
                    n,
                    at: now,
                    by: "TidyDrive".into(),
                    not_found: true,
                    told: Some(Told::default()),
                })
                .is_ok()
                {
                    out.items += 1;
                    out.not_found.push((b.id.clone(), n));
                }
                continue;
            }
            let done = match state {
                State::Purging => {
                    let times = top.part.times();
                    let s = b.batch.items[&n].clone();
                    // What somebody added or changed since is not "the rest" that was to go.
                    let done = match changed_since(&items, &s, times, now, clock_min) {
                        Some(why) => {
                            let why = format!("{}{why}", stays_as(&items, &s, times, false));
                            hold(b, &s, now, &why).map(|()| Err(why))
                        }
                        None => remove_item(top, b, &items, n, "TidyDrive", now)
                            .map(|r| r.map_err(|s| s.why)),
                    };
                    match done {
                        Ok(Ok(())) => {
                            out.removed.push((b.id.clone(), n));
                            out.bytes += item.bytes;
                            true
                        }
                        Ok(Err(why)) => {
                            out.held.push((b.id.clone(), n));
                            out.stuck
                                .push(format!("{}: {why}", lossy(&item.path_bytes())));
                            true
                        }
                        Err(e) => {
                            tracing::warn!(batch = b.id, n, problem = %format!("{e:#}"), "an item of a drive's Safe Bin could not be removed");
                            false
                        }
                    }
                }
                State::PuttingBack | State::Moving => {
                    match in_bin.map(|st| (st, both(top, &items, &item))) {
                        // It is at its own place, so that is where it is. The name in the bin is left
                        // alone for ever: removing it could take the content of the other.
                        Some((_, Both::Same)) => b
                            .add(if state == State::Moving {
                                Line::NotMoved {
                                    n,
                                    at: now,
                                    why: CUT_OFF.into(),
                                }
                            } else {
                                Line::PutBack {
                                    n,
                                    at: now,
                                    to: item.path.clone(),
                                    by: "TidyDrive".into(),
                                    changed: false,
                                    told: Some(Told {
                                        part,
                                        ..Default::default()
                                    }),
                                }
                            })
                            .is_ok(),
                        Some((st, twin)) => {
                            let moved = b.add(Line::Moved {
                                n,
                                at: now,
                                ino: st.ino,
                                purge_after: None,
                                ctime: None,
                            });
                            let s = b.batch.items[&n].clone();
                            let done = moved.and_then(|()| match twin {
                                Both::Other => hold(b, &s, now, TWIN_CHANGED),
                                _ => Ok(()),
                            });
                            if done.is_ok() && twin == Both::Other {
                                out.held.push((b.id.clone(), n));
                            }
                            done.is_ok()
                        }
                        // In neither place: nobody can say that it is back.
                        None if state == State::PuttingBack && not_at_its_place(top, &item) => b
                            .add(Line::Purged {
                                n,
                                at: now,
                                by: "TidyDrive".into(),
                                not_found: true,
                                told: Some(Told::default()),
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
                                out => b.add(Line::PutBack {
                                    n,
                                    at: now,
                                    to: item.path.clone(),
                                    by: "TidyDrive".into(),
                                    changed: false,
                                    told: Some(Told {
                                        unsaved: out == Out::Unsaved,
                                        part,
                                        ..Default::default()
                                    }),
                                }),
                            }
                            .is_ok()
                        }
                        None => b
                            .add(Line::NotMoved {
                                n,
                                at: now,
                                why: CUT_OFF.into(),
                            })
                            .is_ok(),
                    }
                }
                // It stands at its old place again: it never left it, and the name in the bin is
                // left alone for ever, as above.
                State::Moved if in_bin.is_some() && both(top, &items, &item) == Both::Same => b
                    .add(Line::NotMoved {
                        n,
                        at: now,
                        why: NOT_SAVED.into(),
                    })
                    .is_ok(),
                _ => false,
            };
            if done {
                out.items += 1;
            }
        }
        // A delete that goes on when the drive is back fills it further.
        if !b.batch.closed && out.items > 0 && !being_filled(conn, b) {
            let _ = b.add(Line::Closed { at: now });
        }
    }
    out
}

/// What stands at the own place of a thing that is in the bin by its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Both {
    /// Nothing that can be it.
    No,
    /// The same, with the same content.
    Same,
    /// One of its kind, and not the same: it was changed since, or is another.
    Other,
}

/// Whether a thing that is in the bin by its number stands at its own place as well. FAT writes
/// the two folders of a rename one after the other, so a drive pulled in between shows it under
/// both names, with one content for the two. Any other format has it under one name.
/// Both are read when they look the same: somebody can have put another thing there.
fn both(top: &DriveTop, items: &Folder, item: &Item) -> Both {
    let Some((own, same)) = looks_the_same(top, items, item) else {
        return Both::No;
    };
    let read = |dir: &Folder, name: &[u8]| {
        let st = dir.stat(name).ok()?;
        let look = Look {
            now: 0,
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: Some(st.dev),
        };
        verify::content(dir, name, &st, &look).ok().map(|c| c.hash)
    };
    let key = item.n.to_string().into_bytes();
    if same
        && let Some(hash) = read(&own.parent, &own.name)
        && read(items, &key) == Some(hash)
    {
        return Both::Same;
    }
    Both::Other
}

/// What stands at the item's own place on FAT when it is of the kind of what is in the bin, and
/// whether the two look the same now: size and time, or of a folder its files and bytes. The two
/// are held against each other and not against the manifest, as the clock may have changed since.
fn looks_the_same(top: &DriveTop, items: &Folder, item: &Item) -> Option<(verify::Found, bool)> {
    if !top.part.times().fat() {
        return None;
    }
    let key = item.n.to_string().into_bytes();
    let st = items.stat(&key).ok()?;
    let own = verify::find(&top.top, &item.path_bytes()).ok()?;
    if own.stat.kind != st.kind {
        return None;
    }
    let same = if st.kind == Kind::Folder {
        let all = |dir: &Folder, name: &[u8]| left(dir, name, &|_| false).ok();
        match (all(items, &key), all(&own.parent, &own.name)) {
            (Some(a), Some(b)) => (a.files, a.bytes) == (b.files, b.bytes),
            // It cannot be told: it counts as the same, so nothing goes.
            _ => true,
        }
    } else {
        const GRAIN: u64 = 2_000_000_000;
        st.size == own.stat.size && st.mtime_ns.abs_diff(own.stat.mtime_ns) <= GRAIN
    };
    Some((own, same))
}

fn not_at_its_place(top: &DriveTop, item: &Item) -> bool {
    let found = verify::find(&top.top, &item.path_bytes());
    matches!(found, Err(Errno::NOENT | Errno::NOTDIR))
}

/// Whether an item on its way stands at its own place. One that was moving in may have been
/// changed there since, so its kind is enough; one that was put back looks as it did. A drive that
/// cannot say counts as yes: only "not there" shows that it is not.
fn still_there(top: &DriveTop, s: &ItemState) -> bool {
    match verify::find(&top.top, &s.item.path_bytes()) {
        Ok(f) if s.state == State::Moving => (f.stat.kind == Kind::Folder) == s.item.is_folder(),
        Ok(f) => may_be(&s.item, &f.stat),
        Err(e) => !matches!(e, Errno::NOENT | Errno::NOTDIR),
    }
}

/// Whether an item came into the bin, also when it is not there any more. Not one that the drive
/// showed at its old place again (`NOT_SAVED`).
fn went_in(s: &ItemState) -> bool {
    s.moved_at.is_some() && s.state != State::NotMoved
}

/// What `finish_cut` did.
#[derive(Debug, Default)]
pub struct Settled {
    pub items: usize,
    /// Of these, the ones whose removal was finished (batch and number), and their bytes.
    pub removed: Vec<(String, u32)>,
    pub bytes: i64,
    /// Of these, the ones being removed that were not found: taken off the list.
    pub not_found: Vec<(String, u32)>,
    /// Of these, the ones that cannot be removed now, in words.
    pub stuck: Vec<String>,
    /// The same ones: batch and number.
    pub held: Vec<(String, u32)>,
}

/// A put back cut before its last line, with nothing in the bin any more: what is at its place is
/// named once more, so that its name is on the disk for sure, or it is written down that it may
/// not be (ruling CY 2). Something else there: it was put back and changed since.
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
        Err(_) => return Out::Unknown,
    };
    let st = &found.stat;
    let fs = top.part.fs_kind;
    // The inode numbers of a Windows format are other ones at each mount.
    let same = (st.kind == Kind::Folder) == item.is_folder()
        && (Some(st.ino) == ino || fs.windows())
        && (item.is_folder()
            || (st.size == item.size
                && (unsaved::as_given(fs, st.mtime_ns, item.mtime_ns)
                    || top.part.times().same(item.mtime_ns, st.mtime_ns))));
    let key = n.to_string().into_bytes();
    let (out, failed) = if same {
        unsaved::out_again(items, &key, &found.parent, &found.name, (st.dev, st.ino))
    } else {
        (Out::Unsaved, false)
    };
    if failed && out != Out::Unsaved {
        unsaved::note_near_later(place, &found.parent, crate::shield::parent(&path));
    }
    if out == Out::Saved || out == Out::InBin {
        return out;
    }
    match conn.filter(|_| out == Out::Unsaved) {
        Some(c) if unsaved::note_as(c, place, &found.parent, &path, st, failed).is_ok() => out,
        Some(_) => Out::Unknown,
        None => {
            unsaved::note_found_later(place, &found.parent, &path, st, failed);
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
    let (mut rows, _) = rows(&bin).ok()?;
    rows.retain(|r| !r.purging);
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
            // Of two drives that cannot be told apart, neither bin is offered.
            if part["twin"].as_str().is_some_and(|w| !w.is_empty()) {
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
            let Ok((mut rows, _)) = rows(&bin) else {
                continue;
            };
            let key = part_key(part);
            // What is being removed at this moment is not one that could not be.
            if rows.iter().any(|r| r.purging) && change::bin_is_busy(&key) {
                rows.retain(|r| !r.purging);
            }
            if rows.is_empty() {
                continue;
            }
            let waiting = rows.iter().filter(|r| !r.purging);
            let (count, bytes) = waiting.fold((0, 0), |(n, sum), r| (n + 1, sum + r.bytes));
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
            let shown: Vec<Value> = rows
                .iter()
                .take(MOST_SECTION_ROWS)
                .map(|r| {
                    let can_act = can_act && !r.purging;
                    json!({
                        "batch": r.batch, "n": r.n, "kind": r.kind, "path": lossy(&r.path),
                        "size": r.size, "modified": r.mtime_ns / 1_000_000_000, "files": r.files,
                        "bytes": r.bytes, "movedAt": r.moved_at, "onlyCopy": true,
                        "retentionDays": manifest::NEVER,
                        "state": if r.purging { "purging" } else { "in_bin" }, "held": r.held,
                        "heldMark": r.held_mark,
                        "canAct": can_act,
                        "lockedWhy": locked_why,
                    })
                })
                .collect();
            out.push(json!({
                "place": format!("bin:{key}"), "key": key, "name": shown_name(part),
                "items": count, "bytes": bytes, "rows": shown, "canAct": can_act,
                // Beside `items`: Empty finishes these first.
                "unfinished": rows.len() - count,
                "lockedWhy": locked_why,
                // Sent back by Empty: what `items` and `bytes` count, and so nothing newer.
                "mark": if can_act { super::mark::of(part) } else { None },
                "shown": if can_act { shown_of(&rows) } else { Vec::new() },
            }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Times, may_be};
    use crate::places::FsKind;
    use crate::safe::disk::{Kind, Stat};
    use crate::safe::manifest::Item;

    const MIN: i64 = 60_000_000_000;
    const T: i64 = 1_700_000_000_000_000_000;

    fn same(fstype: &str, offset_min: i64, was: i64, now: i64) -> bool {
        let fs = FsKind::of_fstype(fstype);
        Times { fs, offset_min }.same(was, now)
    }

    #[test]
    fn a_time_of_another_clock_is_not_newer_on_fat_only() {
        let newer = |fstype: &str, offset_min, t: i64, clock_min| {
            let fs = FsKind::of_fstype(fstype);
            // Moved in at 1000 minutes, its removal begun at 1010, looked at at 1030.
            let at = |min: i64| min * 60;
            Times { fs, offset_min }.newer(t * MIN, at(1010), at(1000), at(1030), clock_min)
        };
        for fs in ["vfat", "exfat", "ntfs", "ext4"] {
            assert!(
                !newer(fs, 0, 1009, 330) && !newer(fs, 330, 1009, 330),
                "{fs}"
            );
            assert!(newer(fs, 0, 1011, 0) && newer(fs, 330, 1011, 330), "{fs}");
        }
        for fs in ["vfat", "exfat"] {
            // No zone given: Windows wrote it at 990 on a clock 330 minutes ahead.
            assert!(!newer(fs, 0, 990 + 330, 330));
            // The same after the removal began, or after the move.
            assert!(newer(fs, 0, 1011 + 330, 330) && newer(fs, 0, 1005 + 330, 330));
            // Somebody wrote it at 1020: that can be a true time, so it is newer.
            assert!(newer(fs, 0, 1020, 330) && newer(fs, -300, 1020, 0));
            // West of UTC, written as UTC before the zone was given.
            assert!(!newer(fs, -300, 990 + 300, 0) && newer(fs, -300, 1011 + 300, 0));
        }
        for fs in ["ntfs", "ext4"] {
            assert!(newer(fs, 0, 990 + 330, 330) && newer(fs, -300, 990 + 300, 0));
        }
    }

    fn item(kind: &str) -> Item {
        serde_json::from_value(serde_json::json!({
            "n": 1, "kind": kind, "path": "61", "parents": [], "size": 5, "mtime_ns": T, "mode": 0,
            "uid": 0, "gid": 0, "dev": 1, "ino": 1, "hash": "00", "files": 1, "bytes": 5,
            "group": 0, "keeper": null, "only_copy": true, "retention_days": -1,
        }))
        .unwrap()
    }

    #[test]
    fn an_item_is_known_again_by_its_size_and_time() {
        let file = |size, mtime_ns| Stat {
            kind: Kind::File,
            size,
            mtime_ns,
            ..Default::default()
        };
        let sec = 1_000_000_000;
        for away in [0, 2 * sec, -2 * sec, 60 * MIN, -345 * MIN - sec, 840 * MIN] {
            assert!(may_be(&item("file"), &file(5, T + away)), "{away}");
        }
        for away in [3 * sec, 7 * MIN, -61 * MIN, 27 * 60 * MIN] {
            assert!(!may_be(&item("file"), &file(5, T + away)), "{away}");
        }
        assert!(!may_be(&item("file"), &file(4, T)));
        assert!(!may_be(&item("folder"), &file(5, T)));
    }

    /// The server's zone went from winter to summer time since a file was moved in.
    #[test]
    fn summer_time_changes_no_item_on_fat() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1");
        std::fs::write(&file, b"12345").unwrap();
        let (secs, hour) = ((T / 1_000_000_000) as u64, 3600);
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs - hour);
        let open = std::fs::File::options().write(true).open(&file).unwrap();
        open.set_modified(at).unwrap();
        let items = crate::safe::disk::Folder::open_path(dir.path()).unwrap();
        let mut line = serde_json::to_value(item("file")).unwrap();
        line["t"] = "item".into();
        let head = serde_json::json!({"t": "batch", "batch": "x", "version": 1, "created": 1,
            "by": "owner", "plan": "x", "root_dev": 1});
        let batch = super::Batch::read(format!("{head}\n{line}\n").as_bytes()).unwrap();
        let state = batch.items[&1].clone();
        for (fs, same) in [
            ("vfat", true),
            ("exfat", true),
            ("ntfs", false),
            ("ext4", false),
        ] {
            let times = Times {
                fs: FsKind::of_fstype(fs),
                offset_min: 120,
            };
            assert_eq!(super::as_moved(&items, &state, times), same, "{fs}");
        }
        // Another difference is a change, on FAT too: no whole hour, and not the server's zone.
        let times = Times {
            fs: FsKind::of_fstype("vfat"),
            offset_min: 120,
        };
        for (off, same) in [(3601, true), (900, false), (3610, false), (90, false)] {
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs - off);
            open.set_modified(at).unwrap();
            assert_eq!(super::as_moved(&items, &state, times), same, "{off} s");
        }
    }

    #[test]
    fn a_time_from_before_the_zone_counts_as_the_same_on_fat_only() {
        for fs in ["vfat", "exfat"] {
            assert!(same(fs, 330, T, T) && same(fs, 330, T, T - 330 * MIN));
            assert!(same(fs, 330, T + 1_999_999_999, T - 330 * MIN));
            assert!(same(fs, -300, T, T + 300 * MIN), "west of UTC");
            // The other way round, another difference, or no zone given: changed.
            assert!(!same(fs, 330, T, T + 330 * MIN));
            assert!(!same(fs, 330, T, T - 331 * MIN) && !same(fs, 330, T, T - 329 * MIN));
            assert!(!same(fs, 0, T, T - 330 * MIN));
        }
        for fs in ["ntfs", "ext4"] {
            assert!(same(fs, 330, T, T) && !same(fs, 330, T, T - 330 * MIN));
        }
    }
}
