//! Part-files: a copy is made in a hidden part-file and gets its real name only after it was
//! read back and found whole. This is the one place for the steps every copy shares: the part
//! name, which file it is (device and inode), reading it back, naming it without replacing
//! anything, and taking away only our own part-file.
//!
//! Each kind of job keeps its own prefix (ruling M2), its own way of numbering a name that is
//! taken, and its own place where the device and inode are written down before anything goes
//! into the file: the copy journal for Copy and Merge, the job's row for Copy to Archive.
//! The writing itself stays in disk.rs.

use super::disk::{self, Folder, Stat};
use anyhow::{Result, anyhow};
use rustix::io::Errno;
use std::os::fd::OwnedFd;

/// ".tidydrive-part-<kind>-<job>-": the start of every part-file name of one job.
pub fn prefix(kind: &str, job: i64) -> Vec<u8> {
    [
        crate::scan::walk::PART_FILE,
        format!("{kind}-{job}-").as_bytes(),
    ]
    .concat()
}

/// The first free part-file name from `base`, then with `sep` and 2, 3 and so on (see
/// `disk::free_part_name`). `none_free` is said when every name is taken.
pub fn free_name(dir: &Folder, base: &[u8], sep: &str, none_free: &str) -> Result<Vec<u8>> {
    disk::free_part_name(dir, base, sep).map_err(|e| match e {
        Errno::EXIST => anyhow!("{none_free}"),
        e => anyhow!("cannot look at a part-file name: {e}"),
    })
}

/// One part-file this program made: its name, and the device and inode it had when it was
/// made, as written down before anything went into it. (No Debug: with it, clippy would ask a
/// unit test of drive_copy.rs, which this stage may not change, for `expect_err`.)
#[derive(Clone, PartialEq, Eq)]
pub struct Part {
    pub name: Vec<u8>,
    pub dev: i64,
    pub ino: i64,
}

impl Part {
    pub fn made(name: Vec<u8>, st: &Stat) -> Part {
        Part {
            name,
            dev: st.dev,
            ino: st.ino,
        }
    }

    /// Opens the part-file again, to read back what is on the disk now.
    pub fn open(&self, dir: &Folder) -> Result<OwnedFd, Errno> {
        dir.open_file(&self.name)
    }

    /// Whether what was read back is what was written: the same BLAKE3 and, when the reader
    /// knows which file it read (`ino`), this very file.
    pub fn read_back_as(&self, got: &[u8], ino: Option<i64>, want: &[u8]) -> bool {
        got == want && ino.is_none_or(|i| i == self.ino)
    }

    /// Gives the copy its name `to` in `to_dir`, never replacing anything.
    pub fn name_as(
        &self,
        dir: &Folder,
        to_dir: &Folder,
        to: &[u8],
        step: &str,
    ) -> Result<(), Errno> {
        disk::rename_new_known(dir, &self.name, to_dir, to, step, (self.dev, self.ino))
    }

    /// Takes the part-file away, only while its name still holds this very file (ruling M2).
    /// False when something else has the name: that stays.
    pub fn remove(&self, dir: &Folder) -> Result<bool, Errno> {
        disk::remove_own_part(dir, &self.name, self.dev, self.ino)
    }
}

/// What became of one file copied into a part-file by `copy_across`.
pub enum Filled {
    /// Written, fingerprinted as it was written, read back and found the same: the part-file
    /// waits to be named (`Part::name_as`); `hash` is the BLAKE3 of what was read from the
    /// source.
    Whole { part: Part, hash: Vec<u8> },
    /// Not copied, in plain words. The part-file was taken away again (`removed` says whether
    /// its name still held it).
    Bad {
        part: Part,
        removed: bool,
        why: String,
    },
}

/// Which side of a copy a disk error came from (planning, T8 part 4, question B: a read or
/// write error on a drive ends a drive job in its own words, never one of the Archive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoAt {
    /// Reading the original.
    Source,
    /// Writing the copy.
    Target,
    /// Putting the copy on the disk (its sync), on the copy's side.
    Finish,
}

impl std::fmt::Display for IoAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            IoAt::Source => "cannot read the source",
            IoAt::Target => "cannot write the copy",
            IoAt::Finish => "cannot finish the copy",
        })
    }
}

/// The source's size and modified time as the file system says them now.
fn size_and_time(fd: &OwnedFd) -> Result<(i64, i64), Errno> {
    let st = rustix::fs::fstat(fd)?;
    Ok((
        st.st_size,
        st.st_mtime
            .saturating_mul(1_000_000_000)
            .saturating_add(st.st_mtime_nsec as i64),
    ))
}

/// Copies the open file `src` (as `from` says it is) into a new part-file `part_name` of
/// `dir` (03 section 4, rules 2 and 3): the part-file is made with O_EXCL through disk.rs, and
/// `noted` is called with its name, device and inode before a single byte goes into it (the
/// journal's `making` line: after a stop, only such a line lets it be taken away). Each block
/// read from the source is fingerprinted as it is written (`disk::NewFile`); the file gets the
/// source's mode (without set-id or sticky bits) and modified time, is put on the disk, then
/// read back: it counts only when its BLAKE3 equals what was read from the source, and the
/// source's size and modified time were the same before and after the read. Otherwise the
/// part-file is taken away and the words say why. An error that is not about this one file
/// (the disk refused a write) also takes the part-file away, then is given back.
pub fn copy_across(
    src: &OwnedFd,
    from: &Stat,
    dir: &Folder,
    part_name: Vec<u8>,
    set_mode: bool,
    noted: impl FnOnce(&Part) -> Result<()>,
) -> Result<Filled> {
    let mut out = disk::new_file(dir, &part_name)
        .map_err(|e| anyhow!("cannot make a part-file for the copy: {e}"))?;
    let part = Part::made(part_name, &out.made());
    if let Err(e) = noted(&part) {
        let _ = part.remove(dir);
        return Err(e);
    }
    let bad = |part: Part, why: &str| -> Result<Filled> {
        let removed = part.remove(dir).unwrap_or(false);
        Ok(Filled::Bad {
            part,
            removed,
            why: why.to_string(),
        })
    };
    let fail = |part: &Part, e: anyhow::Error| -> anyhow::Error {
        let _ = part.remove(dir);
        e
    };
    let before = match size_and_time(src) {
        Ok(b) => b,
        Err(e) => return Err(fail(&part, anyhow!("cannot look at the source: {e}"))),
    };
    if before != (from.size, from.mtime_ns) {
        return bad(part, "it changed after it was counted");
    }
    let mut buf = vec![0u8; 1024 * 1024];
    let mut at: u64 = 0;
    loop {
        // A test build can play a read error of the disk (planning, T8 part 4, question B).
        let read = if super::failpoint::fails("files_read_eio") {
            Err(Errno::IO)
        } else {
            rustix::io::pread(src, &mut buf, at)
        };
        let got = match read {
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            // The disk's own error is kept, with which side gave it (question B).
            Err(e) => return Err(fail(&part, anyhow::Error::new(e).context(IoAt::Source))),
        };
        if got == 0 {
            break;
        }
        let wrote = if super::failpoint::fails("files_write_eio") {
            Err(Errno::IO)
        } else {
            out.write(&buf[..got])
        };
        if let Err(e) = wrote {
            // The disk's own error is kept, so a full drive is told apart (brief 18 k).
            return Err(fail(&part, anyhow::Error::new(e).context(IoAt::Target)));
        }
        at += got as u64;
    }
    let after = match size_and_time(src) {
        Ok(a) => a,
        Err(e) => return Err(fail(&part, anyhow!("cannot look at the source: {e}"))),
    };
    if after != before || at as i64 != before.0 {
        drop(out);
        return bad(part, "it changed while it was copied");
    }
    let hash = match out.finish_with(set_mode.then_some(from.mode), Some(from.mtime_ns)) {
        Ok(h) => h,
        Err(e) => {
            return Err(fail(&part, anyhow::Error::new(e).context(IoAt::Finish)));
        }
    };
    // Read back what is on the disk now: this very file, the same fingerprint.
    let back = part.open(dir).and_then(|fd| disk::hash_open(&fd));
    let same = matches!(&back, Ok((got, st)) if part.read_back_as(got, Some(st.ino), &hash))
        && !super::failpoint::fails("files_read_back");
    if !same {
        return bad(
            part,
            "the copy did not read back the same as the original, so it was taken away again",
        );
    }
    Ok(Filled::Whole { part, hash })
}
