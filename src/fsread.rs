//! The only module that touches the scanned tree. It can open for reading, list and stat;
//! it has no way to change anything. Every step goes one name at a time from the parent
//! folder's handle, so paths of any length work and no symlink is ever followed.

use crate::gate::{CHUNK, Gate, Stopped};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::path::Path;

/// Why a read of the tree did not work. Holds no path, so it is safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Stopped,
    /// Permission refused.
    Denied,
    /// The name is not there any more, or is now something else (a symlink, a folder).
    Moved,
    Other(i32),
}

impl From<Errno> for ReadError {
    fn from(e: Errno) -> Self {
        match e {
            Errno::ACCESS | Errno::PERM => ReadError::Denied,
            Errno::NOENT
            | Errno::LOOP
            | Errno::NOTDIR
            | Errno::ISDIR
            | Errno::STALE
            | Errno::NXIO => ReadError::Moved,
            other => ReadError::Other(other.raw_os_error()),
        }
    }
}
impl From<Stopped> for ReadError {
    fn from(_: Stopped) -> Self {
        ReadError::Stopped
    }
}
impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Stopped => f.write_str("stopped"),
            ReadError::Denied => f.write_str("no permission"),
            ReadError::Moved => f.write_str("moved or replaced"),
            ReadError::Other(n) => write!(f, "read error {n}"),
        }
    }
}
impl std::error::Error for ReadError {}

/// What we remember about one file, to know later whether it is still the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub size: i64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
    pub dev: i64,
    pub ino: i64,
    pub nlink: i64,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Symlink,
    Special,
}

impl Facts {
    /// Same content as far as the file system can tell. The link count may change freely.
    pub fn same_file(&self, other: &Facts) -> bool {
        self.kind == other.kind
            && self.size == other.size
            && self.mtime_ns == other.mtime_ns
            && self.ctime_ns == other.ctime_ns
            && self.dev == other.dev
            && self.ino == other.ino
    }
}

fn nanos(secs: i64, nsec: i64) -> i64 {
    secs.saturating_mul(1_000_000_000).saturating_add(nsec)
}

fn facts_of(st: &Stat) -> Facts {
    let kind = match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Folder,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Special,
    };
    Facts {
        size: st.st_size,
        mtime_ns: nanos(st.st_mtime, st.st_mtime_nsec as i64),
        ctime_ns: nanos(st.st_ctime, st.st_ctime_nsec as i64),
        dev: st.st_dev as i64,
        ino: st.st_ino as i64,
        nlink: st.st_nlink as i64,
        kind,
    }
}

/// Opens without touching the access time where that is allowed (only a file's owner may).
fn open_quietly(parent: impl AsFd + Copy, name: &CStr, flags: OFlags) -> Result<OwnedFd, Errno> {
    let flags = flags | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    match rustix::fs::openat(parent, name, flags | OFlags::NOATIME, Mode::empty()) {
        Err(Errno::PERM) => rustix::fs::openat(parent, name, flags, Mode::empty()),
        other => other,
    }
}

/// One plain name inside a folder, never a way out of it: not "", ".", "..", and no "/" or NUL.
/// The Safe Bin's disk.rs keeps the same rule by calling this.
pub fn plain_name(name: &[u8]) -> Option<CString> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
        return None;
    }
    CString::new(name).ok()
}

fn c_name(name: &[u8]) -> Result<CString, ReadError> {
    plain_name(name).ok_or(ReadError::Moved)
}

pub struct Tree {
    root: OwnedFd,
    pub dev: i64,
}

/// An open folder of the tree.
pub struct Folder {
    fd: OwnedFd,
}

impl Tree {
    pub fn open(path: &Path) -> Result<Tree, ReadError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = rustix::fs::openat(CWD, path, flags, Mode::empty())?;
        let dev = facts_of(&rustix::fs::fstat(&root)?).dev;
        Ok(Tree { root, dev })
    }

    /// True when the tree is on a mount that refuses every write.
    pub fn is_read_only(&self) -> Result<bool, ReadError> {
        let st = rustix::fs::fstatvfs(&self.root)?;
        Ok(st.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
    }

    /// Opens the folder at `names` (one entry per level, root first).
    pub fn folder(&self, names: &[Vec<u8>]) -> Result<Folder, ReadError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY;
        let mut fd = open_quietly(&self.root, c".", flags)?;
        for name in names {
            fd = open_quietly(&fd, &c_name(name)?, flags)?;
        }
        Ok(Folder { fd })
    }
}

impl Folder {
    pub fn facts(&self) -> Result<Facts, ReadError> {
        Ok(facts_of(&rustix::fs::fstat(&self.fd)?))
    }

    /// Every name in the folder, as raw bytes, sorted.
    pub fn names(&self) -> Result<Vec<Vec<u8>>, ReadError> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.fd)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(name.to_vec());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn stat(&self, name: &[u8]) -> Result<Facts, ReadError> {
        let st = rustix::fs::statat(&self.fd, &*c_name(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(facts_of(&st))
    }

    fn open_file(&self, name: &[u8]) -> Result<OwnedFd, ReadError> {
        // NONBLOCK so that a file swapped for a pipe cannot hold us up.
        Ok(open_quietly(
            &self.fd,
            &c_name(name)?,
            OFlags::RDONLY | OFlags::NONBLOCK,
        )?)
    }
}

/// How a try at hashing one file ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashOutcome {
    Hashed(Vec<u8>),
    /// It is not the file we listed, or it changed while being read.
    Changed,
    Denied,
    Failed(i32),
}

/// Reads exactly `buf.len()` bytes at `offset`; false when the file ends early.
fn read_at(fd: &OwnedFd, gate: &Gate, buf: &mut [u8], offset: u64) -> Result<bool, ReadError> {
    let mut done = 0;
    while done < buf.len() {
        let step = (buf.len() - done).min(CHUNK);
        gate.before_read(step)?;
        let got = match rustix::io::pread(fd, &mut buf[done..done + step], offset + done as u64) {
            Err(Errno::INTR) => continue,
            other => other?,
        };
        if got == 0 {
            return Ok(false);
        }
        gate.after_read(got);
        done += got;
    }
    Ok(true)
}

/// Files up to this size are not worth a partial hash.
pub const SMALL: i64 = 256 * 1024;
const PART: usize = 64 * 1024;
const MIDDLE_FROM: i64 = 64 * 1024 * 1024;

fn partial(fd: &OwnedFd, gate: &Gate, size: i64) -> Result<Option<Vec<u8>>, ReadError> {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; PART];
    let size = size as u64;
    let mut spots = vec![0, size - PART as u64];
    if size as i64 > MIDDLE_FROM {
        spots.push(size / 2 - PART as u64 / 2);
    }
    for at in spots {
        if !read_at(fd, gate, &mut buf, at)? {
            return Ok(None);
        }
        hasher.update(&buf);
    }
    Ok(Some(hasher.digest128().to_be_bytes().to_vec()))
}

fn full(fd: &OwnedFd, gate: &Gate, size: i64) -> Result<Option<Vec<u8>>, ReadError> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let size = size as u64;
    let mut done: u64 = 0;
    // Asks the gate only for what is left, so a small file does not pay for a whole chunk.
    // A file that grew is caught by the look at it afterwards.
    while done < size {
        let step = (size - done).min(CHUNK as u64) as usize;
        gate.before_read(step)?;
        let got = match rustix::io::pread(fd, &mut buf[..step], done) {
            Err(Errno::INTR) => continue,
            other => other?,
        };
        if got == 0 {
            return Ok(None);
        }
        gate.after_read(got);
        hasher.update(&buf[..got]);
        done += got as u64;
    }
    Ok(Some(hasher.finalize().as_bytes().to_vec()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashKind {
    Partial,
    Full,
}

/// Hashes one file, and only accepts the hash if the file is the one in `want` before the
/// read, and still is afterwards, both through the open handle and by its name.
pub fn hash_file(
    tree: &Tree,
    folder_names: &[Vec<u8>],
    name: &[u8],
    want: &Facts,
    kind: HashKind,
    gate: &Gate,
) -> Result<HashOutcome, Stopped> {
    match hash_inner(tree, folder_names, name, want, kind, gate) {
        Ok(outcome) => Ok(outcome),
        Err(ReadError::Stopped) => Err(Stopped),
        Err(ReadError::Denied) => Ok(HashOutcome::Denied),
        Err(ReadError::Moved) => Ok(HashOutcome::Changed),
        Err(ReadError::Other(code)) => Ok(HashOutcome::Failed(code)),
    }
}

fn hash_inner(
    tree: &Tree,
    folder_names: &[Vec<u8>],
    name: &[u8],
    want: &Facts,
    kind: HashKind,
    gate: &Gate,
) -> Result<HashOutcome, ReadError> {
    gate.before_stat()?;
    let folder = tree.folder(folder_names)?;
    let fd = folder.open_file(name)?;
    if !facts_of(&rustix::fs::fstat(&fd)?).same_file(want) {
        return Ok(HashOutcome::Changed);
    }
    let hash = match kind {
        HashKind::Partial => partial(&fd, gate, want.size)?,
        HashKind::Full => full(&fd, gate, want.size)?,
    };
    gate.before_stat()?;
    let by_handle = facts_of(&rustix::fs::fstat(&fd)?);
    let by_name = folder.stat(name)?;
    match hash {
        Some(hash) if by_handle.same_file(want) && by_name.same_file(want) => {
            Ok(HashOutcome::Hashed(hash))
        }
        _ => Ok(HashOutcome::Changed),
    }
}

/// Looks at one file by its path, without opening it.
pub fn stat_path(
    tree: &Tree,
    folder_names: &[Vec<u8>],
    name: &[u8],
    gate: &Gate,
) -> Result<Facts, ReadError> {
    gate.before_stat()?;
    tree.folder(folder_names)?.stat(name)
}

/// The names in one folder.
pub fn list_folder(
    tree: &Tree,
    folder_names: &[Vec<u8>],
    gate: &Gate,
) -> Result<Vec<Vec<u8>>, ReadError> {
    gate.before_stat()?;
    tree.folder(folder_names)?.names()
}
