//! Where a copy job reads and writes (T8, brief 18 i, j, k): the Archive, or a drive held for
//! the step (`drives::change::JobDrive`). A copy from the Archive to a drive, inside one drive,
//! or the copy part of a move between a drive and the Archive runs the Archive copy's steps
//! with these two roots; every file on a drive is written under the drive's lock, after its
//! identity was checked (brief 18 b, g).

use super::FileJob;
use crate::drives::change::{DriveLock, JobDrive};
use crate::places::{FsKind, Place};
use crate::safe::disk::{self, Folder};
use crate::safe::{Engine, Refusal};
use anyhow::{Result, anyhow};
use serde_json::Value;

/// A FAT32 file holds at most 4 GiB less one byte (brief 18 k).
pub const FAT_MOST: i64 = (1 << 32) - 1;
/// Why a file of 4 GiB or more is left out of a copy to a FAT32 drive.
pub const TOO_LARGE: &str = "it is too large for this drive's format";
/// The most a drive keeps free: the smaller of this and 5 percent of its size (planning BT.1 6).
pub const DRIVE_KEEP_MOST: i64 = 256 << 20;
/// Copy between two different drives (BT.1 4: listed for later).
pub const TWO_DRIVES: &str =
    "Copying from one drive to another is not possible yet. Nothing was changed.";
/// Copy from a drive into the Archive goes through Copy to Archive (BT.1 4).
pub const USE_COPY_TO_ARCHIVE: &str =
    "A copy from a drive into the Archive goes by Copy to Archive. Nothing was changed.";
/// Said on the Plan of a copy to a FAT32 drive.
pub const FAT_LINE: &str =
    "This drive's format holds no file of 4 GiB or more; such a file is left out and listed.";

/// The journal word of a drive's name, written at a job's first step on it.
pub const NAMED: &str = "drive_named";

/// A drive's name as a job's journal keeps it.
pub fn named_in(lines: &[Value], key: &str) -> Option<String> {
    lines.iter().rev().find_map(|l| {
        let n = l.get(NAMED)?;
        (n.get("key")?.as_str()? == key).then(|| n.get("name")?.as_str().map(str::to_string))?
    })
}

/// The journal word of a job that waited for its drive to come back (brief 18 i).
pub const AWAY: &str = "away";

/// Bytes always kept free on a drive: the smaller of 256 MiB and 5 percent of its size.
pub fn drive_keep(dir: &Folder) -> i64 {
    let size = disk::size_bytes(dir).unwrap_or(0);
    DRIVE_KEEP_MOST.min(size / 20)
}

/// The place of a job's column word ("archive", "drive:<key>").
pub fn place_of(word: &str) -> Place {
    Place::parse(word).unwrap_or(Place::Archive)
}

/// Whether the job has waited for its drive to come back at least once.
pub fn has_waited(lines: &[Value]) -> bool {
    lines.iter().any(|l| l.get(AWAY).is_some())
}

/// The two roots of a copy step, and the drives it holds.
pub(super) struct Sides {
    pub src: Folder,
    pub dst: Folder,
    pub from: Place,
    pub to: Place,
    /// The drives held for this step, each once.
    pub drives: Vec<JobDrive>,
    /// The target's kind of file system.
    pub to_fs: FsKind,
    /// The job waited for its drive: the device and inode numbers from before mean nothing now
    /// (brief 18 rule 1); size, modified time and fingerprint decide.
    pub resumed: bool,
}

impl Sides {
    pub fn to_archive(&self) -> bool {
        self.to == Place::Archive
    }

    pub fn reads_a_drive(&self) -> bool {
        matches!(self.from, Place::Drive(_))
    }

    /// Device and inode of a thing on this side may be trusted.
    pub fn inode_trusted(&self, on_drive: bool) -> bool {
        !(on_drive && self.resumed)
    }

    /// The locks of the drives for one file, each checked again (`JobDrive::file`).
    pub fn hold(&self, config: &crate::config::Config) -> Result<Vec<DriveLock>> {
        self.drives.iter().map(|d| d.file(config)).collect()
    }

    /// Bytes always kept free where the copies go.
    pub fn keep_free(&self) -> i64 {
        if self.to_archive() {
            crate::drives::KEEP_FREE
        } else {
            drive_keep(&self.dst)
        }
    }

    /// A copy gets its source's mode (never on a Windows format: the mount gives it).
    pub fn set_mode(&self) -> bool {
        !self.to_fs.windows()
    }

    /// The words of a target that cannot be written now.
    pub fn read_only_words(&self, archive_name: &str) -> String {
        if self.to_archive() {
            format!("{archive_name} is mounted read-only, so nothing more can be copied.")
        } else {
            crate::drives::change::ALLOW_FIRST.to_string()
        }
    }
}

impl Engine {
    /// The roots of a copy job's step: the Archive's, a drive's, or both. A drive is opened
    /// with its identity checked and its probe passed (`JobDrive::start`), on the device of the
    /// Plan until the job has waited for the drive to come back.
    pub(super) fn copy_sides(&self, job: &FileJob) -> Result<Sides> {
        let lines = self.files_journal().lines(job.id);
        let resumed = has_waited(&lines);
        let from = place_of(&job.place_from);
        let to = place_of(&job.place_to);
        let dev_of = |v: &Value| v.get("dev").and_then(Value::as_i64);
        let from_dev = job.body["things"]
            .as_array()
            .and_then(|t| t.first())
            .and_then(dev_of);
        let to_dev = dev_of(&job.body["to"]);
        let mut drives: Vec<JobDrive> = Vec::new();
        for (place, dev) in [(&from, from_dev), (&to, to_dev)] {
            if let Place::Drive(key) = place
                && !drives.iter().any(|d| d.key == *key)
            {
                drives.push(JobDrive::start(
                    &self.config,
                    key,
                    if resumed { None } else { dev },
                )?);
            }
        }
        // The drive's name, kept for the words of a job that waits for it (it is not listed
        // while it is away).
        for d in &drives {
            let known = lines.iter().any(|l| {
                l.get(NAMED)
                    .and_then(|n| n.get("key"))
                    .is_some_and(|k| k == d.key.as_str())
            });
            if !known {
                let name = if d.top.part.label.is_empty() {
                    d.top.part.name.clone()
                } else {
                    d.top.part.label.clone()
                };
                self.files_journal().add(
                    job.id,
                    serde_json::json!({NAMED: {"key": d.key, "name": name}}),
                    self.now(),
                )?;
            }
        }
        let open = |place: &Place| -> Result<Folder> {
            match place {
                Place::Archive => self.root()?.open_self().map_err(|e| anyhow!("{e}")),
                Place::Drive(key) => drives
                    .iter()
                    .find(|d| d.key == *key)
                    .expect("held above")
                    .top
                    .top
                    .open_self()
                    .map_err(|e| anyhow!("{e}")),
                _ => Err(Refusal::new(super::plan_wire::COPY_ARCHIVE_ONLY).into()),
            }
        };
        let src = open(&from)?;
        let dst = open(&to)?;
        let to_fs = match &to {
            Place::Drive(key) => drives
                .iter()
                .find(|d| d.key == *key)
                .map_or(FsKind::Unix, |d| d.top.part.fs_kind),
            _ => FsKind::Archive,
        };
        Ok(Sides {
            src,
            dst,
            from,
            to,
            drives,
            to_fs,
            resumed,
        })
    }
}

/// A drive filled up during a copy (brief 18 k): the job stops; the part-file of the file it
/// was on is taken away, and what was copied stays and is listed in History.
#[derive(Debug)]
pub struct Full;

/// The words of a job stopped by a full drive.
pub const FULL: &str = "The drive is full, so the copy stopped.";

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(FULL)
    }
}

impl std::error::Error for Full {}
