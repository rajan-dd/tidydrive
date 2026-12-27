//! Where Copy to Archive reads from: a USB drive's top, as always, or a Windows share's top
//! (group 4 T9). On a share every read goes through the share's time limits (`shares::io`): a
//! folder opened, a name looked at, a block of a file. A read that does not answer ends the copy
//! as stopped in the share's words (`ShareStopped`); a read that fails is looked at once more
//! from the share's top: while the top answers it is this one file's problem, listed as on a
//! drive, and the copy goes on (panel round 1, code MUST 1). A full table of share reads is
//! waited for, bounded. The worker itself never waits longer than one limit (file 12 P 1 to 4).

use super::*;
use crate::fsread::{self, ReadError};

pub use crate::shares::ShareStopped;

pub(super) enum Source {
    Drive(Folder),
    Share(ShareTop),
}

pub(super) struct ShareTop {
    pub(super) top: fsread::Folder,
    pub(super) name: String,
    pub(super) dev: i64,
}

/// The share a folder or file was opened on: its name, and its top to look at again.
#[derive(Clone)]
pub(super) struct ShareCx {
    name: String,
    top: fsread::Folder,
}

/// A folder of the source, opened.
pub(super) enum SrcDir {
    Drive(Folder),
    Share(fsread::Folder, ShareCx),
}

/// A file of the source, opened to be read.
pub(super) enum SrcFile {
    Drive(OwnedFd),
    Share(fsread::View, ShareCx),
}

/// A Stop pressed while one file of a share was copied: the part-file is gone, and the job
/// ends as stopped (safety round 1, SHOULD 5).
#[derive(Debug)]
pub struct StopAsked;
impl std::fmt::Display for StopAsked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped")
    }
}
impl std::error::Error for StopAsked {}

impl ShareTop {
    fn cx(&self) -> ShareCx {
        ShareCx {
            name: self.name.clone(),
            top: self.top.clone(),
        }
    }
}

/// A read on a share that did not work: the end of the copy in the share's words when the
/// share does not answer, or this one file's problem (listed, the copy goes on) when its top
/// still answers (`shares::read_or_end`).
fn share_fail(cx: &ShareCx, e: ReadError, what: &str) -> anyhow::Error {
    match crate::shares::read_or_end(&cx.name, &cx.top, e) {
        Ok(()) => Refusal::new(format!("{what} ({e})")).into(),
        Err(end) => end,
    }
}

use crate::shares::busy_retry;

impl Source {
    /// The source of a copy row: the drive's top, or the share's (found in the helper's list
    /// now, opened through `shares::open_top`, and on the very device the Plan saw: a share
    /// mounted again since is not the one the Plan was made for, MUST i).
    pub(super) fn open(
        conn: &Connection,
        engine: &Engine,
        row: &run::CopyRow,
    ) -> Result<(Source, &'static str)> {
        let Some(key) = row.drive.strip_prefix("share:") else {
            // This very drive, where it is open now; the job's list says whether files of it may
            // not show, and once said stays said (a copy that goes on after a restart).
            let (path, miss) =
                crate::drives::open_now(&engine.config, &row.drive, row.mark.as_deref())?;
            let drive = open_drive(&engine.config, &path)?;
            return Ok((Source::Drive(drive), miss));
        };
        let share = crate::shares::find(conn, &engine.config, key)?;
        // A share that cannot be opened now ends the copy stopped, in its words (code NIT 5).
        let top = crate::shares::open_top(&engine.config, &share).map_err(|e| {
            match e.downcast::<Refusal>() {
                Ok(r) => ShareStopped(r.text).into(),
                Err(e) => e,
            }
        })?;
        let dev = share.dev_number().unwrap_or(-1);
        let mount = crate::shares::mount_now(&share.name, &top, busy_retry(|| top.mount_id()))?;
        if row.source_dev.is_none_or(|d| d != dev)
            || row.source_mnt.is_none_or(|m| Some(m) != mount)
        {
            return Err(ShareStopped(format!(
                "{} was connected again since the Plan was made, so TidyDrive does not go on with it. Nothing was changed there.",
                share.name
            ))
            .into());
        }
        Ok((
            Source::Share(ShareTop {
                top,
                name: share.name,
                dev,
            }),
            "",
        ))
    }

    /// What the source is, in a person's words: "drive" or "share".
    pub(super) fn word(&self) -> &'static str {
        match self {
            Source::Drive(_) => "drive",
            Source::Share(_) => "share",
        }
    }

    /// Whether fingerprints made before may be trusted for an unchanged file: never on a share
    /// (file 12 P 9: inode numbers mean something only inside one mount, and nothing is reused
    /// after a reconnect), not on FAT and exFAT.
    pub(super) fn times_untrusted(&self) -> bool {
        match self {
            Source::Drive(d) => d.times_untrusted().unwrap_or(true),
            Source::Share(_) => true,
        }
    }

    pub(super) fn dir(&self, names: &[Vec<u8>], shown: &str) -> Result<SrcDir> {
        match self {
            Source::Drive(d) => {
                Ok(SrcDir::Drive(d.open_names(names).map_err(|e| {
                    Refusal::new(format!("{shown}: cannot open its folder ({e})"))
                })?))
            }
            Source::Share(s) => Ok(SrcDir::Share(
                busy_retry(|| s.top.open_below(names, s.dev)).map_err(|e| match e {
                    ReadError::Other(c) if c == rustix::io::Errno::XDEV.raw_os_error() => {
                        Refusal::new(format!(
                            "{shown}: its folder is on another disk, so it is not copied"
                        ))
                        .into()
                    }
                    e => share_fail(&s.cx(), e, &format!("{shown}: cannot open its folder")),
                })?,
                s.cx(),
            )),
        }
    }
}

fn stat_from(f: fsread::Facts) -> disk::Stat {
    disk::Stat {
        kind: match f.kind {
            fsread::Kind::File => Kind::File,
            fsread::Kind::Folder => Kind::Folder,
            fsread::Kind::Symlink => Kind::Symlink,
            fsread::Kind::Special => Kind::Special,
        },
        size: f.size,
        mtime_ns: f.mtime_ns,
        ctime_ns: f.ctime_ns,
        dev: f.dev,
        ino: f.ino,
        nlink: f.nlink,
        ..Default::default()
    }
}

impl SrcDir {
    pub(super) fn stat(&self, name: &[u8], shown: &str) -> Result<disk::Stat> {
        match self {
            SrcDir::Drive(d) => d
                .stat(name)
                .map_err(|e| Refusal::new(format!("{shown}: cannot be found ({e})")).into()),
            SrcDir::Share(d, share) => busy_retry(|| d.stat(name))
                .map(stat_from)
                .map_err(|e| share_fail(share, e, &format!("{shown}: cannot be found"))),
        }
    }

    /// The facts of a name after it was copied: None when it cannot be looked at (a share that
    /// stopped answering stops the copy).
    pub(super) fn stat_after(&self, name: &[u8]) -> Result<Option<disk::Stat>> {
        match self {
            SrcDir::Drive(d) => Ok(d.stat(name).ok()),
            SrcDir::Share(d, share) => match busy_retry(|| d.stat(name)) {
                Ok(f) => Ok(Some(stat_from(f))),
                Err(e) => match crate::shares::read_or_end(&share.name, &share.top, e) {
                    Ok(()) => Ok(None),
                    Err(end) => Err(end),
                },
            },
        }
    }

    pub(super) fn open(&self, name: &[u8], shown: &str) -> Result<SrcFile> {
        match self {
            SrcDir::Drive(d) => Ok(SrcFile::Drive(d.open_file(name).map_err(|e| {
                Refusal::new(match e {
                    crate::online::E_ONLINE => crate::online::ONLINE.to_string(),
                    crate::online::E_UNSURE => crate::online::UNSURE.to_string(),
                    e => format!("{shown}: cannot be opened ({e})"),
                })
            })?)),
            SrcDir::Share(d, share) => Ok(SrcFile::Share(
                busy_retry(|| d.open_for_view(name))
                    .map_err(|e| share_fail(share, e, &format!("{shown}: cannot be opened")))?,
                share.clone(),
            )),
        }
    }
}

impl SrcFile {
    /// The quick fingerprint of the drive match (`drive_match::quick_print`).
    pub(super) fn quick(&self, size: i64, shown: &str) -> Result<Option<Vec<u8>>> {
        match self {
            SrcFile::Drive(fd) => quick_print(fd, size)
                .map_err(|e| Refusal::new(format!("{shown}: cannot be read ({e})")).into()),
            SrcFile::Share(view, share) => {
                let mut failed = None;
                let got = crate::drive_match::quick_print_with(size, &mut |buf, at| {
                    busy_retry(|| view.read_at(at, buf)).map_err(|e| {
                        failed = Some(e);
                        anyhow!("cannot read: {e}")
                    })
                });
                match (got, failed) {
                    (Ok(q), _) => Ok(q),
                    (Err(_), Some(e)) => {
                        Err(share_fail(share, e, &format!("{shown}: cannot be read")))
                    }
                    (Err(e), None) => {
                        Err(Refusal::new(format!("{shown}: cannot be read ({e})")).into())
                    }
                }
            }
        }
    }

    /// Copies the file into a new file `name` in `dir` (`disk::copy_new_from`). A share's
    /// blocks are each read within the share's limit; the new file is written here. When the
    /// share stops answering, the new file is taken away by `disk` (only while it is that very
    /// file) and the error says so: `Err(Ok(ShareStopped))`.
    /// `beat` is asked every 4 blocks of a share's file: true when the job's Stop was pressed
    /// (safety round 1, SHOULD 5); a long file of a slow share then stops between blocks.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn copy_into(
        &self,
        dir: &Folder,
        name: &[u8],
        mode: u32,
        mtime_ns: i64,
        made: &mut dyn FnMut(&disk::Stat) -> Result<(), rustix::io::Errno>,
        beat: &dyn Fn() -> Result<bool>,
    ) -> Result<Vec<u8>, CopyFail> {
        match self {
            SrcFile::Drive(fd) => {
                disk::copy_new_noted(fd, dir, name, mode, mtime_ns, made).map_err(CopyFail::Disk)
            }
            SrcFile::Share(view, share) => {
                let mut failed = None;
                let mut asked: Option<anyhow::Error> = None;
                let mut blocks = 0u32;
                let got = disk::copy_new_from(
                    &mut |buf, at| {
                        blocks += 1;
                        if blocks.is_multiple_of(4) {
                            match beat() {
                                Ok(false) => {}
                                Ok(true) => {
                                    asked = Some(StopAsked.into());
                                    return Err(rustix::io::Errno::CANCELED);
                                }
                                Err(e) => {
                                    asked = Some(e);
                                    return Err(rustix::io::Errno::CANCELED);
                                }
                            }
                        }
                        busy_retry(|| view.read_at(at, buf)).map_err(|e| {
                            failed = Some(e);
                            rustix::io::Errno::IO
                        })
                    },
                    dir,
                    name,
                    mode,
                    mtime_ns,
                    made,
                );
                if let Some(e) = asked {
                    return Err(CopyFail::Share(e));
                }
                match (got, failed) {
                    (Ok(h), _) => Ok(h),
                    (Err(_), Some(e)) => {
                        Err(CopyFail::Share(share_fail(share, e, "cannot be read")))
                    }
                    (Err(e), None) => Err(CopyFail::Disk(e)),
                }
            }
        }
    }
}

/// Why a copy of one file did not work: the Archive's side, or the share's.
pub(super) enum CopyFail {
    Disk(rustix::io::Errno),
    Share(anyhow::Error),
}
