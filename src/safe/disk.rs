//! The one module that may change the tree. It can do only what the Safe Bin needs: make a
//! folder, rename without ever replacing what is there, add lines to a manifest, remove what
//! is inside the Safe Bin, and write a new file that did not exist. Every step goes one name
//! at a time from an open folder, so paths of any length work and no symlink is followed.

use super::failpoint;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Timespec, Timestamps};
use rustix::io::Errno;
use std::ffi::CString;
use std::path::Path;

/// What the file system says about one thing, enough to know it again and to make it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stat {
    pub kind: Kind,
    pub size: i64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
    pub dev: i64,
    pub ino: i64,
    pub nlink: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    File,
    Folder,
    Symlink,
    Special,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Folder => "folder",
            Kind::Symlink => "symlink",
            Kind::Special => "special",
        }
    }
}

fn nanos(secs: i64, nsec: i64) -> i64 {
    secs.saturating_mul(1_000_000_000).saturating_add(nsec)
}

fn stat_of(st: &rustix::fs::Stat) -> Stat {
    let kind = match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Folder,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Special,
    };
    Stat {
        kind,
        size: st.st_size,
        mtime_ns: nanos(st.st_mtime, st.st_mtime_nsec as i64),
        ctime_ns: nanos(st.st_ctime, st.st_ctime_nsec as i64),
        dev: st.st_dev as i64,
        ino: st.st_ino as i64,
        nlink: st.st_nlink as i64,
        mode: st.st_mode & 0o7777,
        uid: st.st_uid,
        gid: st.st_gid,
    }
}

impl Stat {
    /// The same thing with the same content, as far as the file system can tell without reading.
    /// The change time is left out: a rename changes it.
    pub fn same_thing(&self, other: &Stat) -> bool {
        self.kind == other.kind
            && self.dev == other.dev
            && self.ino == other.ino
            && (self.kind == Kind::Folder
                || (self.size == other.size && self.mtime_ns == other.mtime_ns))
    }
}

pub fn c_name(name: &[u8]) -> Result<CString, Errno> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
        return Err(Errno::INVAL);
    }
    CString::new(name).map_err(|_| Errno::INVAL)
}

/// An open folder.
pub struct Folder {
    fd: OwnedFd,
}

impl Folder {
    pub fn open_path(path: &Path) -> Result<Folder, Errno> {
        let fd = rustix::fs::openat(
            CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Folder { fd })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// The folder `name` inside this one; a symlink is refused.
    pub fn open(&self, name: &[u8]) -> Result<Folder, Errno> {
        let fd = rustix::fs::openat(
            &self.fd,
            &*c_name(name)?,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Folder { fd })
    }

    /// Down several levels, one name at a time.
    pub fn open_names(&self, names: &[Vec<u8>]) -> Result<Folder, Errno> {
        let mut at = self.open_self()?;
        for name in names {
            at = at.open(name)?;
        }
        Ok(at)
    }

    pub fn open_self(&self) -> Result<Folder, Errno> {
        let fd = rustix::fs::openat(
            &self.fd,
            c".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Folder { fd })
    }

    pub fn stat_self(&self) -> Result<Stat, Errno> {
        Ok(stat_of(&rustix::fs::fstat(&self.fd)?))
    }

    /// Never follows a symlink.
    pub fn stat(&self, name: &[u8]) -> Result<Stat, Errno> {
        Ok(stat_of(&rustix::fs::statat(
            &self.fd,
            &*c_name(name)?,
            AtFlags::SYMLINK_NOFOLLOW,
        )?))
    }

    /// None when nothing has that name.
    pub fn stat_maybe(&self, name: &[u8]) -> Result<Option<Stat>, Errno> {
        match self.stat(name) {
            Ok(st) => Ok(Some(st)),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn names(&self) -> Result<Vec<Vec<u8>>, Errno> {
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

    pub fn is_read_only(&self) -> Result<bool, Errno> {
        let st = rustix::fs::fstatvfs(&self.fd)?;
        Ok(st.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
    }

    /// Opens a file for reading, never a symlink, without waiting on a pipe.
    pub fn open_file(&self, name: &[u8]) -> Result<OwnedFd, Errno> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match rustix::fs::openat(
            &self.fd,
            &*c_name(name)?,
            flags | OFlags::NOATIME,
            Mode::empty(),
        ) {
            Err(Errno::PERM) => rustix::fs::openat(&self.fd, &*c_name(name)?, flags, Mode::empty()),
            other => other,
        }
    }

    /// Makes a folder; one that is there already is fine when it is a folder.
    pub fn make_folder(&self, name: &[u8], mode: u32) -> Result<(), Errno> {
        match rustix::fs::mkdirat(
            &self.fd,
            &*c_name(name)?,
            Mode::from_raw_mode(mode & 0o7777),
        ) {
            Ok(()) => Ok(()),
            Err(Errno::EXIST) => match self.stat(name)?.kind {
                Kind::Folder => Ok(()),
                _ => Err(Errno::EXIST),
            },
            Err(e) => Err(e),
        }
    }

    /// Gives a folder made again the mode and owner it had. Only root may give it away, so a
    /// refusal of the owner is not an error.
    pub fn set_folder_owner_mode(
        &self,
        name: &[u8],
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<(), Errno> {
        let sub = self.open(name)?;
        match rustix::fs::fchown(
            &sub.fd,
            Some(rustix::fs::Uid::from_raw(uid)),
            Some(rustix::fs::Gid::from_raw(gid)),
        ) {
            Ok(()) | Err(Errno::PERM) => {}
            Err(e) => return Err(e),
        }
        rustix::fs::fchmod(&sub.fd, Mode::from_raw_mode(mode & 0o7777))
    }

    pub fn sync(&self) -> Result<(), Errno> {
        rustix::fs::fsync(&self.fd)
    }
}

/// Renames `from` in one folder to `to` in another, and fails with EXIST rather than replace
/// anything. A file system that cannot promise that is refused (EINVAL), never worked around.
pub fn rename_new(
    from_dir: &Folder,
    from: &[u8],
    to_dir: &Folder,
    to: &[u8],
    step: &str,
) -> Result<(), Errno> {
    failpoint::hit(step);
    rustix::fs::renameat_with(
        &from_dir.fd,
        &*c_name(from)?,
        &to_dir.fd,
        &*c_name(to)?,
        RenameFlags::NOREPLACE,
    )?;
    from_dir.sync()?;
    to_dir.sync()
}

/// Appends one line to a file in `dir` (made 0600 if new) and waits until it is on the disk.
pub fn append_line(dir: &Folder, name: &[u8], line: &[u8]) -> Result<(), Errno> {
    let fd = rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::WRONLY | OFlags::APPEND | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let mut buf = line.to_vec();
    buf.push(b'\n');
    let mut done = 0;
    while done < buf.len() {
        match rustix::io::write(&fd, &buf[done..]) {
            Ok(0) => return Err(Errno::IO),
            Ok(n) => done += n,
            Err(Errno::INTR) => {}
            Err(e) => return Err(e),
        }
    }
    rustix::fs::fsync(&fd)
}

/// The whole of a small file, such as a manifest.
pub fn read_small(dir: &Folder, name: &[u8]) -> Result<Vec<u8>, Errno> {
    let fd = dir.open_file(name)?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match rustix::io::read(&fd, &mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(Errno::INTR) | Err(Errno::AGAIN) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Removes `name` and everything below it. Only ever called on a name inside the Safe Bin.
/// It never goes into another file system mounted below (EXDEV).
pub fn remove_all(dir: &Folder, name: &[u8]) -> Result<(), Errno> {
    let dev = dir.stat_self()?.dev;
    remove_on(dir, name, dev)
}

fn remove_on(dir: &Folder, name: &[u8], dev: i64) -> Result<(), Errno> {
    let st = dir.stat(name)?;
    if st.dev != dev {
        return Err(Errno::XDEV);
    }
    if st.kind == Kind::Folder {
        let sub = dir.open(name)?;
        if sub.stat_self()?.dev != dev {
            return Err(Errno::XDEV);
        }
        for child in sub.names()? {
            remove_on(&sub, &child, dev)?;
        }
        failpoint::hit("purge_unlink");
        rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, AtFlags::REMOVEDIR)?;
    } else {
        failpoint::hit("purge_unlink");
        rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, AtFlags::empty())?;
    }
    Ok(())
}

/// Writes a new file from an open source file, never replacing one. The new file gets the
/// mode and modified time of the source. Returns the BLAKE3 of what was written.
pub fn copy_new(
    src: &OwnedFd,
    dir: &Folder,
    name: &[u8],
    mode: u32,
    mtime_ns: i64,
) -> Result<Vec<u8>, Errno> {
    let c = c_name(name)?;
    let out = rustix::fs::openat(
        &dir.fd,
        &*c,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    copy_written(&out, src, dir, mode, mtime_ns).inspect_err(|_| {
        // The file is our own, made just now (EXCL): a half-written one is taken away.
        let _ = rustix::fs::unlinkat(&dir.fd, &*c, AtFlags::empty());
    })
}

fn copy_written(
    out: &OwnedFd,
    src: &OwnedFd,
    dir: &Folder,
    mode: u32,
    mtime_ns: i64,
) -> Result<Vec<u8>, Errno> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut at: u64 = 0;
    loop {
        let got = match rustix::io::pread(src, &mut buf, at) {
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e),
        };
        if got == 0 {
            break;
        }
        hasher.update(&buf[..got]);
        let mut done = 0;
        while done < got {
            match rustix::io::pwrite(out, &buf[done..got], at + done as u64) {
                Ok(0) => return Err(Errno::IO),
                Ok(n) => done += n,
                Err(Errno::INTR) => {}
                Err(e) => return Err(e),
            }
        }
        at += got as u64;
    }
    rustix::fs::fsync(out)?;
    rustix::fs::fchmod(out, Mode::from_raw_mode(mode & 0o7777))?;
    let when = Timespec {
        tv_sec: mtime_ns.div_euclid(1_000_000_000),
        tv_nsec: mtime_ns.rem_euclid(1_000_000_000) as _,
    };
    rustix::fs::futimens(
        out,
        &Timestamps {
            last_access: when,
            last_modification: when,
        },
    )?;
    rustix::fs::fsync(out)?;
    dir.sync()?;
    Ok(hasher.finalize().as_bytes().to_vec())
}

/// BLAKE3 of a whole open file, and whether it stayed the same file while it was read.
pub fn hash_open(fd: &OwnedFd) -> Result<(Vec<u8>, Stat), Errno> {
    let before = stat_of(&rustix::fs::fstat(fd)?);
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut at: u64 = 0;
    loop {
        let got = match rustix::io::pread(fd, &mut buf, at) {
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e),
        };
        if got == 0 {
            break;
        }
        hasher.update(&buf[..got]);
        at += got as u64;
    }
    let after = stat_of(&rustix::fs::fstat(fd)?);
    if after.size != before.size || after.mtime_ns != before.mtime_ns || at as i64 != after.size {
        return Err(Errno::AGAIN);
    }
    Ok((hasher.finalize().as_bytes().to_vec(), after))
}

/// Whether anybody has the file open for writing, asked of the kernel with a read lease,
/// which is refused while a writer has it open. None when the kernel will not say.
pub fn open_for_writing(fd: &OwnedFd) -> Option<bool> {
    use std::os::fd::AsRawFd;
    ignore_lease_breaks();
    // SAFETY: plain fcntl calls on a descriptor we own; no memory is passed.
    let got = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) };
    if got == 0 {
        // SAFETY: as above.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
        return Some(false);
    }
    match Errno::from_raw_os_error(std::io::Error::last_os_error().raw_os_error().unwrap_or(0)) {
        Errno::AGAIN | Errno::BUSY => Some(true),
        _ => None,
    }
}

/// A writer opening a file we hold a lease on would send SIGIO, which would end the program.
fn ignore_lease_breaks() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: sets the action for one signal to "ignore"; no handler code runs.
        unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
    });
}
