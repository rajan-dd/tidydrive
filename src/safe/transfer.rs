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
        disk::rename_new(dir, &self.name, to_dir, to, step)
    }

    /// Takes the part-file away, only while its name still holds this very file (ruling M2).
    /// False when something else has the name: that stays.
    pub fn remove(&self, dir: &Folder) -> Result<bool, Errno> {
        disk::remove_own_part(dir, &self.name, self.dev, self.ino)
    }
}
