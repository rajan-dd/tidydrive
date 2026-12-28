//! The one module that may change the tree. It can do only what the Safe Bin needs: make a
//! folder, rename without ever replacing what is there, add lines to a manifest, remove what
//! is inside the Safe Bin, and write a new file that did not exist. Every step goes one name
//! at a time from an open folder, so paths of any length work and no symlink is followed.

use super::failpoint;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{
    Access, AtFlags, CWD, Dir, FileType, IFlags, Mode, OFlags, RenameFlags, StatxAttributes,
    StatxFlags, Timespec, Timestamps,
};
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

/// What an open file is.
pub fn stat_fd(fd: &OwnedFd) -> Result<Stat, Errno> {
    Ok(stat_of(&rustix::fs::fstat(fd)?))
}

/// `Folder::times_untrusted`, for any open folder.
pub fn times_untrusted(fd: &OwnedFd) -> Result<bool, Errno> {
    const MSDOS: i64 = 0x4d44;
    const EXFAT: i64 = 0x2011_bab0;
    const FUSEBLK: i64 = 0x6573_5546;
    const CIFS: i64 = 0xFF53_4D42;
    const SMB2: i64 = 0xFE53_4D42;
    let st = rustix::fs::fstatfs(fd)?;
    Ok(matches!(
        st.f_type as i64,
        MSDOS | EXFAT | FUSEBLK | CIFS | SMB2
    ))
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

    /// The five facts a stored fingerprint of a file rests on: device, inode, size, modified
    /// time and change time (ruling CK). A program can put size and modified time back; the
    /// change time shows it.
    pub fn five_facts(&self) -> (i64, i64, i64, i64, i64) {
        (self.dev, self.ino, self.size, self.mtime_ns, self.ctime_ns)
    }
}

pub fn c_name(name: &[u8]) -> Result<CString, Errno> {
    crate::fsread::plain_name(name).ok_or(Errno::INVAL)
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

    /// Whether `name` is seen here as the very thing with this device and inode (a link is not
    /// followed). False also when the disk does not answer.
    pub fn holds(&self, name: &[u8], (dev, ino): (i64, i64)) -> bool {
        // A test build can play the disk not answering (TIDYDRIVE_FAILSTEP=look_after:n).
        !failpoint::fails("look_after")
            && self
                .stat(name)
                .is_ok_and(|st| (st.dev, st.ino) == (dev, ino))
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

    /// The names of the folder with the inode number the folder itself has for each, in no order:
    /// nothing in it is looked at.
    pub fn names_and_numbers(&self) -> Result<Vec<(Vec<u8>, u64)>, Errno> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.fd)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push((name.to_vec(), entry.ino()));
            }
        }
        Ok(names)
    }

    /// Whether the folder is on a file system whose change times and inode numbers do not show
    /// that a file changed: FAT and exFAT (and anything through FUSE, which may be either), and
    /// every Windows share (CIFS, SMB 2 and 3: inode numbers mean something only inside one
    /// mount, file 12 P 9).
    pub fn times_untrusted(&self) -> Result<bool, Errno> {
        times_untrusted(&self.fd)
    }

    pub fn is_read_only(&self) -> Result<bool, Errno> {
        let st = rustix::fs::fstatvfs(&self.fd)?;
        Ok(st.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
    }

    /// Opens a file for reading, never a symlink, without waiting on a pipe. A file that is
    /// online only is refused (`online::E_ONLINE`): its zeros are never read as its content.
    pub fn open_file(&self, name: &[u8]) -> Result<OwnedFd, Errno> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match rustix::fs::openat(
            &self.fd,
            &*c_name(name)?,
            flags | OFlags::NOATIME,
            Mode::empty(),
        ) {
            Err(Errno::PERM) => rustix::fs::openat(&self.fd, &*c_name(name)?, flags, Mode::empty()),
            other => other,
        }?;
        crate::online::open_or_refused(&fd, u64::MAX)?;
        Ok(fd)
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

/// Saves the thing just renamed to `to` itself. On FAT a rename writes the new name with no size
/// and no place of the content; the kernel adds the two when it saves the thing, up to half a
/// minute later. A drive pulled before that had an empty file under the new name, and nothing
/// under the old one, whatever was saved of the two folders. Other systems have no such gap.
fn save_renamed(dir: &Folder, name: &[u8]) -> Result<(), Errno> {
    const MSDOS: i64 = 0x4d44;
    if rustix::fs::fstatfs(&dir.fd)?.f_type as i64 != MSDOS {
        return Ok(());
    }
    let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let thing = rustix::fs::openat(&dir.fd, &*c_name(name)?, how, Mode::empty())?;
    rustix::fs::fsync(&thing)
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
    // A test build can play the disk failing before the rename is done
    // (TIDYDRIVE_FAILSTEP=<step>_not:n).
    #[cfg(feature = "testing")]
    if failpoint::fails(&format!("{step}_not")) {
        return Err(Errno::IO);
    }
    rustix::fs::renameat_with(
        &from_dir.fd,
        &*c_name(from)?,
        &to_dir.fd,
        &*c_name(to)?,
        RenameFlags::NOREPLACE,
    )?;
    // A test build can play the folder sync failing after the rename itself was done
    // (TIDYDRIVE_FAILSTEP=<step>_sync:n).
    #[cfg(feature = "testing")]
    if failpoint::fails(&format!("{step}_sync")) {
        return Err(Errno::IO);
    }
    // The new name first. FAT writes each folder by itself: with the old folder first, a drive
    // pulled between the two has the thing under neither name.
    save_renamed(to_dir, to)?;
    to_dir.sync()?;
    #[cfg(feature = "testing")]
    failpoint::slow(&format!("{step}_between"));
    from_dir.sync()?;
    #[cfg(feature = "testing")]
    failpoint::hit(&format!("{step}_done"));
    Ok(())
}

/// How a thing got its new name.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renamed {
    /// The name is on the disk.
    Saved,
    /// The name is seen, but its folder could not be saved: it may be gone after a power cut or
    /// an unplug. Never a reason to let an original go (ruling CY 2, `unsaved`).
    Unsaved,
}

/// `rename_new` for a thing known by its device and inode (`want`), and whether it was saved. When the rename answers an
/// error but was done after all (a folder sync failed after it), the thing is at `to` and not
/// at `from` any more: that is the rename done, and Ok, so what was done is never written down
/// as not done (safety review of group 2, SHOULD 3(a); planning AX). EXIST is never a rename
/// done: nothing was renamed, whatever holds the name.
pub fn rename_new_told(
    from_dir: &Folder,
    from: &[u8],
    to_dir: &Folder,
    to: &[u8],
    step: &str,
    want: (i64, i64),
) -> Result<Renamed, Errno> {
    match rename_new(from_dir, from, to_dir, to, step) {
        Ok(()) => Ok(Renamed::Saved),
        Err(Errno::EXIST) => Err(Errno::EXIST),
        Err(e) => {
            if to_dir.holds(to, want) && !from_dir.holds(from, want) {
                tracing::warn!(problem = %e, step, "a rename was done, but a folder sync after it failed");
                Ok(Renamed::Unsaved)
            } else {
                Err(e)
            }
        }
    }
}

/// Makes `to_name` in `to_dir` a second name (a hard link) of the file `from_name` in
/// `from_dir`: the only place that links (file 15 E1). `want` is the Archive file as it was
/// shown to be right (device, inode, size, modified and change time, a plain file); the name
/// is looked at first and must still be that file. linkat never follows a link and never
/// replaces anything: a name that is taken gives EXIST. After the link the new name is looked
/// at: when it is not that very file (device and inode), the name just made is taken away
/// again by `remove_if_same` only (E3), and the answer is STALE. TidyDrive's own names are
/// refused (INVAL). Gives the new name's facts, on the disk before this returns.
pub fn link_new(
    from_dir: &Folder,
    from_name: &[u8],
    to_dir: &Folder,
    to_name: &[u8],
    want: &Stat,
) -> Result<Stat, Errno> {
    if our_own(to_name) || our_own(from_name) {
        return Err(Errno::INVAL);
    }
    let now = from_dir.stat(from_name)?;
    if now.kind != Kind::File
        || want.kind != Kind::File
        || (now.dev, now.ino, now.size, now.mtime_ns, now.ctime_ns)
            != (want.dev, want.ino, want.size, want.mtime_ns, want.ctime_ns)
    {
        return Err(Errno::STALE);
    }
    failpoint::hit("link_new");
    // A test build can play another dataset here (TIDYDRIVE_FAILSTEP=link_xdev:n).
    if failpoint::fails("link_xdev") {
        return Err(Errno::XDEV);
    }
    rustix::fs::linkat(
        &from_dir.fd,
        &*c_name(from_name)?,
        &to_dir.fd,
        &*c_name(to_name)?,
        AtFlags::empty(),
    )?;
    failpoint::hit("link_made");
    let made = to_dir.stat(to_name)?;
    // A test build can play a name swapped in that instant (TIDYDRIVE_FAILSTEP=link_after:n):
    // the name just made is then taken away by its device and inode, as for a real swap.
    if failpoint::fails("link_after") {
        remove_if_same(to_dir, to_name, &made)?;
        to_dir.sync()?;
        return Err(Errno::STALE);
    }
    if made.kind != Kind::File || (made.dev, made.ino) != (want.dev, want.ino) {
        take_back_wrong_name(to_dir, to_name, &made, want)?;
        to_dir.sync()?;
        return Err(Errno::STALE);
    }
    to_dir.sync()?;
    Ok(made)
}

/// After a link that named the wrong file (E3): takes away the name `name` only while it still
/// holds that wrong file (`made`, by device and inode). When the name holds the right file
/// (`want`) again, or some third file, nothing is removed. True when the name was taken away.
pub fn take_back_wrong_name(
    dir: &Folder,
    name: &[u8],
    made: &Stat,
    want: &Stat,
) -> Result<bool, Errno> {
    if (made.dev, made.ino) == (want.dev, want.ino) {
        return Ok(false);
    }
    remove_if_same(dir, name, made)
}

/// Appends one line to a file in `dir` (made 0600 if new) and waits until it is on the disk.
/// When the file ends in half a line (a power cut, a full disk), that one is ended first: the
/// new line glued to it could not be read either.
pub fn append_line(dir: &Folder, name: &[u8], line: &[u8]) -> Result<(), Errno> {
    let fd = rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::RDWR | OFlags::APPEND | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let len = rustix::fs::fstat(&fd)?.st_size as u64;
    let mut last = [b'\n'];
    if len > 0 {
        pread_from(&fd, &mut last, len - 1)?;
    }
    let mut buf = Vec::with_capacity(line.len() + 2);
    if last != [b'\n'] {
        buf.push(b'\n');
    }
    buf.extend_from_slice(line);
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

/// Removes `name` and everything below it. Only ever called on a name inside the Safe Bin, after
/// `make_removable`. It never goes into anything mounted below (EXDEV). `gone` is set as soon as
/// something of it went, so that after an error the caller knows whether it is still whole.
pub fn remove_all(dir: &Folder, name: &[u8], gone: &mut bool) -> Result<(), Errno> {
    let dev = dir.stat_self()?.dev;
    remove_on(dir, name, dev, gone)
}

fn remove_on(dir: &Folder, name: &[u8], dev: i64, gone: &mut bool) -> Result<(), Errno> {
    let st = dir.stat(name)?;
    if st.dev != dev {
        return Err(Errno::XDEV);
    }
    // A test build can play a thing that stays (`failpoint::stuck`).
    if failpoint::stuck(name, st.mode).is_some() {
        return Err(Errno::PERM);
    }
    let how = if st.kind == Kind::Folder {
        // A folder of the same disk can be mounted here too: what is in it is not the item's.
        if attributes(dir, name).is_some_and(|(is, _)| is.contains(StatxAttributes::MOUNT_ROOT)) {
            return Err(Errno::XDEV);
        }
        let sub = dir.open(name)?;
        if sub.stat_self()?.dev != dev {
            return Err(Errno::XDEV);
        }
        for child in sub.names()? {
            remove_on(&sub, &child, dev, gone)?;
        }
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    failpoint::hit("purge_unlink");
    rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, how)?;
    *gone = true;
    Ok(())
}

/// Why `remove_all` could not go on, in words.
pub fn not_removed(e: Errno) -> String {
    match e {
        Errno::PERM | Errno::ACCESS => "TidyDrive has no permission to remove all of it".into(),
        Errno::XDEV | Errno::BUSY => "something is mounted in it".into(),
        Errno::ROFS => "the disk is read-only".into(),
        e => format!("the disk gave an error ({e})"),
    }
}

/// The kernel's marks of `name`, and which marks its file system tells at all. None when the
/// kernel does not say.
fn attributes(dir: &Folder, name: &[u8]) -> Option<(StatxAttributes, StatxAttributes)> {
    let x = rustix::fs::statx(
        &dir.fd,
        &*c_name(name).ok()?,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::BASIC_STATS,
    )
    .ok()?;
    Some((x.stx_attributes, x.stx_attributes_mask))
}

/// Looks at all of `name`, a thing in the Safe Bin, before the first part of it is removed: Err
/// with the reason in words when some of it would stay, and then nothing was changed. A folder in
/// it that is this program's own user's and only lacks the owner's bits gets them, by its open
/// descriptor; never the folder the thing is in. Only called once its kept copy was proved.
pub fn make_removable(dir: &Folder, name: &[u8]) -> Result<(), String> {
    open_up(dir, name).map(|_| ())
}

/// As `make_removable`; gives what takes the bits back (`Removable::as_before`) when nothing of
/// the thing went after all.
pub fn open_up(dir: &Folder, name: &[u8]) -> Result<Removable, String> {
    let mut look = Removable::new(false);
    match look.all(dir, name) {
        Ok(()) => Ok(look),
        Err(why) => {
            look.as_before(dir, name);
            Err(why)
        }
    }
}

/// The same look, which changes nothing and so needs no proof before it: Err when some of the
/// thing would stay. What is in a folder that cannot be read before it gets its bits is not seen.
pub fn can_go(dir: &Folder, name: &[u8]) -> Result<(), String> {
    Removable::new(true).all(dir, name)
}

/// One look of `make_removable`.
pub struct Removable {
    /// Only looks: no folder gets any bit.
    only_look: bool,
    me: u32,
    /// Folders that got the owner's bits, by their names below the thing.
    opened: Vec<(Vec<Vec<u8>>, Stat)>,
    /// Folders that need them once the whole thing was looked at.
    todo: Vec<(Vec<Vec<u8>>, Stat)>,
    /// The file system does not know FS_IOC_GETFLAGS.
    no_marks: bool,
}

impl Removable {
    fn new(only_look: bool) -> Removable {
        Removable {
            only_look,
            me: rustix::process::geteuid().as_raw(),
            opened: Vec::new(),
            todo: Vec::new(),
            no_marks: false,
        }
    }

    fn all(&mut self, dir: &Folder, name: &[u8]) -> Result<(), String> {
        let up = dir
            .stat_self()
            .map_err(|e| format!("the Safe Bin cannot be read ({e})"))?;
        if let Err(e) = may_change(dir) {
            return Err(format!("the Safe Bin's own folder cannot be changed ({e})"));
        }
        self.one(dir, &up, name, &mut Vec::new())?;
        if self.only_look {
            return Ok(());
        }
        for (path, st) in std::mem::take(&mut self.todo) {
            self.add_bits(dir, name, &path, &st)?;
        }
        Ok(())
    }

    /// `name` in the open folder `dir` (seen as `up`), and all below it. `path`: its names below
    /// the thing that is looked at.
    fn one(
        &mut self,
        dir: &Folder,
        up: &Stat,
        name: &[u8],
        path: &mut Vec<Vec<u8>>,
    ) -> Result<(), String> {
        let not_seen = |e: Errno| format!("{} cannot be looked at ({e})", at(path));
        let st = dir.stat(name).map_err(not_seen)?;
        if st.dev != up.dev || self.mounted_on(dir, name, &st) {
            return Err(format!("something is mounted on {}", at(path)));
        }
        if self.locked(dir, name, &st) {
            return Err(format!("{} is locked against changes", at(path)));
        }
        let other = || format!("{} belongs to another user", at(path));
        // In a folder with the sticky bit only the owner of a thing, or of the folder, removes it.
        let sticky = up.mode & 0o1000 != 0 && self.me != 0;
        if sticky && st.uid != self.me && up.uid != self.me {
            return Err(other());
        }
        if st.kind != Kind::Folder {
            return Ok(());
        }
        let mine = st.uid == self.me;
        if mine && self.me != 0 && st.mode & 0o500 != 0o500 {
            if self.only_look {
                return Ok(());
            }
            self.add_bits_here(dir, name, path, &st)?;
        }
        let sub = match dir.open(name) {
            Err(Errno::ACCESS) if !mine => return Err(other()),
            sub => sub.map_err(not_seen)?,
        };
        let now = sub.stat_self().map_err(not_seen)?;
        if (now.dev, now.ino) != (st.dev, st.ino) {
            return Err("it changed while it was looked at".into());
        }
        let names = sub.names().map_err(not_seen)?;
        if names.is_empty() {
            return Ok(());
        }
        let stays = failpoint::stuck(name, st.mode) == Some("other user");
        match may_change(&sub) {
            _ if stays => return Err(other()),
            Ok(()) => {}
            Err(Errno::ACCESS) if mine && st.mode & 0o700 != 0o700 => {
                self.todo.push((path.clone(), st));
            }
            Err(Errno::ACCESS) if !mine => return Err(other()),
            Err(Errno::PERM) => return Err(format!("{} is locked against changes", at(path))),
            Err(e) => return Err(format!("{} cannot be changed ({e})", at(path))),
        }
        for child in names {
            path.push(child);
            let child = path.last().expect("just added").clone();
            self.one(&sub, &now, &child, path)?;
            path.pop();
        }
        Ok(())
    }

    fn mounted_on(&self, dir: &Folder, name: &[u8], st: &Stat) -> bool {
        failpoint::stuck(name, st.mode) == Some("mount")
            || attributes(dir, name).is_some_and(|(is, _)| is.contains(StatxAttributes::MOUNT_ROOT))
    }

    /// Whether `name` has the mark "immutable" or "append only", which no permission gets past.
    fn locked(&mut self, dir: &Folder, name: &[u8], st: &Stat) -> bool {
        if failpoint::stuck(name, st.mode) == Some("locked") {
            return true;
        }
        let marks = StatxAttributes::IMMUTABLE | StatxAttributes::APPEND;
        if let Some((is, told)) = attributes(dir, name)
            && told.contains(marks)
        {
            return is.intersects(marks);
        }
        if self.no_marks || !matches!(st.kind, Kind::File | Kind::Folder) {
            return false;
        }
        let Ok(c) = c_name(name) else { return false };
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let Ok(fd) = rustix::fs::openat(&dir.fd, &*c, flags, Mode::empty()) else {
            return false;
        };
        match rustix::fs::ioctl_getflags(&fd) {
            Ok(is) => is.intersects(IFlags::IMMUTABLE | IFlags::APPEND),
            Err(e) => {
                self.no_marks = matches!(e, Errno::NOTTY | Errno::OPNOTSUPP | Errno::NOSYS);
                false
            }
        }
    }

    /// Gives the folder `name` in `dir` the owner's bits.
    fn add_bits_here(
        &mut self,
        dir: &Folder,
        name: &[u8],
        path: &[Vec<u8>],
        st: &Stat,
    ) -> Result<(), String> {
        // Without the set-id and sticky bits: the service may not set those.
        change_mode(dir, name, st, st.mode & 0o777 | 0o700)
            .map_err(|e| format!("{} cannot be changed ({e})", at(path)))?;
        self.opened.push((path.to_vec(), *st));
        Ok(())
    }

    fn add_bits(
        &mut self,
        dir: &Folder,
        name: &[u8],
        path: &[Vec<u8>],
        st: &Stat,
    ) -> Result<(), String> {
        let (up, last) = above(dir, name, path)
            .map_err(|e| format!("{} cannot be looked at ({e})", at(path)))?;
        self.add_bits_here(up.as_ref().unwrap_or(dir), last, path, st)
    }

    /// The thing stays: every folder has its own bits again, the last one first. (A stop of the
    /// program between the bits and this leaves them: that is accepted, they only give the
    /// owner's rights to the owner.)
    pub fn as_before(&self, dir: &Folder, name: &[u8]) {
        for (path, st) in self.opened.iter().rev() {
            let done = above(dir, name, path).and_then(|(up, last)| {
                let up = up.as_ref().unwrap_or(dir);
                change_mode(up, last, st, st.mode)
                    .or_else(|_| change_mode(up, last, st, st.mode & 0o777))
            });
            if let Err(e) = done {
                tracing::warn!(problem = %e, "a folder in the Safe Bin did not get its own permissions again");
            }
        }
    }
}

/// The folder that the last name of `path` (below `name` in `dir`) is in, and that name; None
/// for `dir` itself.
fn above<'a>(
    dir: &Folder,
    name: &'a [u8],
    path: &'a [Vec<u8>],
) -> Result<(Option<Folder>, &'a [u8]), Errno> {
    match path.split_last() {
        None => Ok((None, name)),
        Some((last, up)) => Ok((Some(dir.open(name)?.open_names(up)?), last)),
    }
}

/// Changes the mode of the folder `name` in `dir`, only while it is the very folder seen as `st`:
/// by an open descriptor, which needs no permission to read the folder and follows no link.
fn change_mode(dir: &Folder, name: &[u8], st: &Stat, mode: u32) -> Result<(), Errno> {
    use std::os::fd::AsRawFd;
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&dir.fd, &*c_name(name)?, flags, Mode::empty())?;
    let now = stat_fd(&fd)?;
    if (now.dev, now.ino) != (st.dev, st.ino) {
        return Err(Errno::STALE);
    }
    let this = format!("/proc/self/fd/{}", fd.as_raw_fd());
    rustix::fs::chmod(this, Mode::from_raw_mode(mode))
}

/// Whether this program may take names out of the open folder: asked of the kernel.
fn may_change(dir: &Folder) -> Result<(), Errno> {
    let want = Access::WRITE_OK | Access::EXEC_OK;
    rustix::fs::accessat(&dir.fd, c".", want, AtFlags::EACCESS)
}

/// The words for a place in a thing: "it", or "'a/b' in it".
fn at(path: &[Vec<u8>]) -> String {
    if path.is_empty() {
        return "it".into();
    }
    format!("'{}' in it", String::from_utf8_lossy(&path.join(&b'/')))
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
    copy_new_noted(src, dir, name, mode, mtime_ns, &mut |_| Ok(()))
}

/// As copy_new, and `made` is told the new file's device and inode as soon as it exists, before
/// anything is written into it, so a cut part-way can find this file again and only this one.
/// When `made` or the copy fails, the new file is taken away, and only while its name still
/// holds that very file (same device and inode); whatever else has the name by then stays.
pub fn copy_new_noted(
    src: &OwnedFd,
    dir: &Folder,
    name: &[u8],
    mode: u32,
    mtime_ns: i64,
    made: &mut dyn FnMut(&Stat) -> Result<(), Errno>,
) -> Result<Vec<u8>, Errno> {
    copy_new_from(
        &mut |buf, at| pread_from(src, buf, at),
        dir,
        name,
        mode,
        mtime_ns,
        made,
    )
}

/// One read of an open file at an offset, again after a signal.
fn pread_from(src: &OwnedFd, buf: &mut [u8], at: u64) -> Result<usize, Errno> {
    loop {
        match rustix::io::pread(src, &mut *buf, at) {
            Err(Errno::INTR) => continue,
            other => return other,
        }
    }
}

/// As copy_new_noted, reading the source through `read` (a block at an offset; 0 at its end):
/// a share's file is read block by block within the share's time limits while the new file
/// is written here, in the thread that writes (file 12 P; the plan's section 6 A 1).
pub fn copy_new_from(
    read: &mut dyn FnMut(&mut [u8], u64) -> Result<usize, Errno>,
    dir: &Folder,
    name: &[u8],
    mode: u32,
    mtime_ns: i64,
    made: &mut dyn FnMut(&Stat) -> Result<(), Errno>,
) -> Result<Vec<u8>, Errno> {
    let c = c_name(name)?;
    let out = rustix::fs::openat(
        &dir.fd,
        &*c,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    // Without its device and inode the file cannot be told from another one: it then stays.
    let st = stat_of(&rustix::fs::fstat(&out)?);
    made(&st)
        .and_then(|()| copy_written(&out, read, dir, mode, mtime_ns))
        .inspect_err(|_| {
            let _ = remove_if_same(dir, name, &st);
        })
}

fn copy_written(
    out: &OwnedFd,
    read: &mut dyn FnMut(&mut [u8], u64) -> Result<usize, Errno>,
    dir: &Folder,
    mode: u32,
    mtime_ns: i64,
) -> Result<Vec<u8>, Errno> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut at: u64 = 0;
    loop {
        let mut got = read(&mut buf, at)?;
        // Test builds only: a disk that ends a file too early and gives no error.
        if failpoint::fails("copy_short_read") {
            got = 0;
        }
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
    let (hash, _, after) = hash_between(fd)?;
    Ok((hash, after))
}

/// `hash_open`, with the file's facts from before the read too: only when all five are the same
/// after it can nobody have written into the file meanwhile and put its time back.
///
/// What the server still has in memory of the file is let go first, so that a copy just written
/// is read from the disk it is on: a bad stick can take every write and keep nothing. (Only what
/// is saved is let go, and the kernel may keep some; ZFS has its own memory.)
pub fn hash_between(fd: &OwnedFd) -> Result<(Vec<u8>, Stat, Stat), Errno> {
    let _ = rustix::fs::fadvise(fd, 0, None, rustix::fs::Advice::DontNeed);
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
    Ok((hasher.finalize().as_bytes().to_vec(), before, after))
}

/// Nobody writes into a file while this is held, as far as the kernel can say it: a read lease,
/// which whoever opens the file to write breaks (they wait until it is let go of, so it is held
/// for moments only). It closes the instant between a file's naming, which changes its change
/// time itself, and the look at that time.
pub struct Unwritten {
    fd: OwnedFd,
    /// The kernel gave the lease; some file systems have none.
    leased: bool,
}

impl Unwritten {
    /// None when somebody has the file open to write already.
    pub fn hold(fd: OwnedFd) -> Option<Unwritten> {
        use std::os::fd::AsRawFd;
        ignore_lease_breaks();
        // SAFETY: a plain fcntl call on a descriptor we own; no memory is passed.
        let got = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) };
        let no = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if got != 0 && matches!(Errno::from_raw_os_error(no), Errno::AGAIN | Errno::BUSY) {
            return None;
        }
        Some(Unwritten {
            fd,
            leased: got == 0,
        })
    }

    pub fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    /// Whether nobody asked to write into it since.
    pub fn still(&self) -> bool {
        use std::os::fd::AsRawFd;
        // SAFETY: as above.
        !self.leased
            || unsafe { libc::fcntl(self.fd.as_raw_fd(), libc::F_GETLEASE) } == libc::F_RDLCK
    }
}

/// What the kernel says about a file being open for writing (`open_for_writing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writer {
    /// Nobody has it open for writing.
    Nobody,
    /// Another program has it open for writing.
    Somebody,
    /// Only the file's owner (or root) may ask, and another user owns it.
    NotOwner,
    /// The kernel cannot say: a file system without leases, for one.
    Unknown,
}

/// Whether anybody has the file open for writing, asked of the kernel with a read lease,
/// which is refused while a writer has it open.
///
/// Before an original leaves its place because its content is kept elsewhere (a clean-up, the
/// Safe Bin step of a merge and of a move between a drive and the Archive: `verify::content`),
/// only `Nobody` lets it go. A copy or a plain rename is refused for `Somebody` only.
pub fn open_for_writing(fd: &OwnedFd) -> Writer {
    use std::os::fd::AsRawFd;
    // A test build can answer as for a file that another user owns.
    if failpoint::fails("lease_not_owner") {
        return Writer::NotOwner;
    }
    ignore_lease_breaks();
    // SAFETY: plain fcntl calls on a descriptor we own; no memory is passed.
    let got = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) };
    if got == 0 {
        // SAFETY: as above.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
        return Writer::Nobody;
    }
    match Errno::from_raw_os_error(std::io::Error::last_os_error().raw_os_error().unwrap_or(0)) {
        Errno::AGAIN | Errno::BUSY => Writer::Somebody,
        Errno::ACCESS => Writer::NotOwner,
        _ => Writer::Unknown,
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

/// How a copy was made: blocks shared with the source (a ZFS block clone), or written out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    Cloned,
    Written,
}

/// Makes a new, empty part-file `name` in `dir` for a copy, never replacing anything (EXCL),
/// and says which file it is (device and inode), so that the caller can write that down before
/// anything goes into it. Only a name that starts with the part-file prefix is made here.
pub fn make_part_file(dir: &Folder, name: &[u8]) -> Result<(OwnedFd, Stat), Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    let c = c_name(name)?;
    failpoint::hit("copy_new_file");
    let out = rustix::fs::openat(
        &dir.fd,
        &*c,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let st = stat_of(&rustix::fs::fstat(&out)?);
    failpoint::hit("copy_part_made");
    Ok((out, st))
}

/// How many names a part-file may try before the copy gives up.
const PART_NAME_TRIES: u32 = 100;

/// The first free name for a part-file in `dir`: `base`, then `base` with `sep` and 2, 3 and so
/// on, up to 100 names in all. EXIST when every one is in use. A name that cannot be looked at
/// (no permission, a disk error) gives that error: it is never taken to be in use.
pub fn free_part_name(dir: &Folder, base: &[u8], sep: &str) -> Result<Vec<u8>, Errno> {
    if !base.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    let mut name = base.to_vec();
    for k in 2..=PART_NAME_TRIES + 1 {
        if dir.stat_maybe(&name)?.is_none() {
            return Ok(name);
        }
        name = [base, format!("{sep}{k}").as_bytes()].concat();
    }
    Err(Errno::EXIST)
}

/// Fills a file made by `make_part_file` with the content of `src`. It first asks the file
/// system to share the source's blocks (FICLONE, a ZFS block clone or a reflink), and writes the
/// bytes out when it will not. The file gets the source's mode, modified time and, where
/// allowed, owner and `user.*` attributes. On an error the caller takes the part-file away with
/// `remove_own_part`. Gives how it was made, and whether all those attributes went along.
pub fn fill_part_file(
    out: &OwnedFd,
    src: &OwnedFd,
    dir: &Folder,
    from: &Stat,
) -> Result<(Made, bool), Errno> {
    failpoint::hit("copy_half_made");
    let made = if from.size > 0 && clone_into(out, src) {
        Made::Cloned
    } else {
        copy_written(
            out,
            &mut |buf, at| pread_from(src, buf, at),
            dir,
            from.mode,
            from.mtime_ns,
        )?;
        // Test builds only: a written copy taken as a clone, on a file system without clones.
        if failpoint::fails("pretend_clone") {
            Made::Cloned
        } else {
            Made::Written
        }
    };
    let whole = copy_user_details(out, src);
    match rustix::fs::fchown(
        out,
        Some(rustix::fs::Uid::from_raw(from.uid)),
        Some(rustix::fs::Gid::from_raw(from.gid)),
    ) {
        Ok(()) | Err(Errno::PERM) => {}
        Err(e) => return Err(e),
    }
    // chown can clear set-id bits, so the mode and time come after it.
    rustix::fs::fchmod(out, Mode::from_raw_mode(from.mode & 0o7777))?;
    let when = Timespec {
        tv_sec: from.mtime_ns.div_euclid(1_000_000_000),
        tv_nsec: from.mtime_ns.rem_euclid(1_000_000_000) as _,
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
    Ok((made, whole))
}

/// The names under `user.*` known to hold an access list, in small letters: Samba's (its
/// `security_acl_name` and its inheritance flags), the NFS ones, and those rsync writes for files
/// it may not own. Only these: another name can have "acl" in it by chance.
const ACCESS_LISTS: [&[u8]; 10] = [
    b"user.ntacl",
    b"user.samba_pai",
    b"user.nfs4_acl",
    b"user.nfs4acl",
    b"user.nfs4acl_ndr",
    b"user.nfs4acl_xdr",
    b"user.posix_acl_access",
    b"user.posix_acl_default",
    b"user.rsync.%aacl",
    b"user.rsync.%dacl",
];

/// Copies what programs keep beside a file under `user.*` (Samba: the Hidden flag, the date it was
/// made, streams) onto a part-file, as well as it can: what cannot be read or set is left out,
/// never fails a copy, and is told: false when something did not go along. Never who may read it: no `security.*`, `trusted.*` or `system.*`
/// (ACLs), and not the access lists some programs keep under `user.*` (`ACCESS_LISTS`, MERGE-8).
fn copy_user_details(out: &OwnedFd, src: &OwnedFd) -> bool {
    // The most Linux gives for a list of names, and for one value.
    let mut names = vec![0u8; 65_536];
    let mut value = vec![0u8; 65_536];
    let n = match rustix::fs::flistxattr(src, &mut names[..]) {
        Ok(n) => n,
        // A file system that keeps none has none to leave behind.
        Err(e) => return e == Errno::OPNOTSUPP,
    };
    let mut whole = true;
    for name in names[..n].split(|b| *b == 0) {
        let small = name.to_ascii_lowercase();
        if !small.starts_with(b"user.") || ACCESS_LISTS.contains(&small.as_slice()) {
            continue;
        }
        let went = match rustix::fs::fgetxattr(src, name, &mut value[..]) {
            // Taken away since the list was read.
            Err(Errno::NODATA) => true,
            Err(_) => false,
            // Test builds only: one that the copy has no room for.
            Ok(_) if failpoint::fails("copy_detail") => false,
            Ok(len) => {
                let none = rustix::fs::XattrFlags::empty();
                rustix::fs::fsetxattr(out, name, &value[..len], none).is_ok()
            }
        };
        whole &= went;
    }
    whole
}

/// Makes a new empty folder under a part-name only TidyDrive uses (`.tidydrive-part-…`), never
/// over anything, and gives its device and inode (T1b-2, planning AE SHOULD 6): a job writes
/// them down, then gives the folder its name with `rename_new`, so after a stop the folder at
/// that name is known to be its own by device and inode, never taken because it is empty.
pub fn make_part_folder(dir: &Folder, name: &[u8], mode: u32) -> Result<Stat, Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    failpoint::hit("make_part_folder");
    match rustix::fs::mkdirat(&dir.fd, &*c_name(name)?, Mode::from_raw_mode(mode & 0o777)) {
        Ok(()) => {}
        // Left by a stop before it was written down: a part-name only TidyDrive uses, and
        // empty, so it is that same folder, never one of anyone else's.
        Err(Errno::EXIST) => {
            let st = dir.stat(name)?;
            let empty = st.kind == Kind::Folder && dir.open(name)?.names()?.is_empty();
            if !empty {
                return Err(Errno::EXIST);
            }
            return Ok(st);
        }
        Err(e) => return Err(e),
    }
    dir.sync()?;
    dir.stat(name)
}

/// Sets the modified time of an open folder (11 A test 37; T1b-2): a folder a copy made gets the
/// source folder's time after everything inside it arrived. On the folder itself, never by path.
pub fn set_folder_mtime(folder: &Folder, mtime_ns: i64) -> Result<(), Errno> {
    let when = Timespec {
        tv_sec: mtime_ns.div_euclid(1_000_000_000),
        tv_nsec: mtime_ns.rem_euclid(1_000_000_000) as _,
    };
    rustix::fs::futimens(
        &folder.fd,
        &Timestamps {
            last_access: when,
            last_modification: when,
        },
    )?;
    rustix::fs::fsync(&folder.fd)
}

/// Takes away the empty folder at `name` only while it is the very folder (device and inode) a
/// job made (T1b-2, planning AQ 3: the Undo of a move that kept the layout). A folder with
/// anything in it stays: the system refuses to take it (NOTEMPTY), which is the check of
/// emptiness at that very moment. False when it stays or is another thing.
pub fn remove_made_folder(dir: &Folder, name: &[u8], dev: i64, ino: i64) -> Result<bool, Errno> {
    if our_own(name) {
        return Err(Errno::INVAL);
    }
    match dir.stat_maybe(name)? {
        Some(st) if st.kind == Kind::Folder && st.dev == dev && st.ino == ino => {}
        _ => return Ok(false),
    }
    failpoint::hit("remove_made_folder");
    match rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, AtFlags::REMOVEDIR) {
        Ok(()) => {
            dir.sync()?;
            Ok(true)
        }
        Err(Errno::NOTEMPTY) | Err(Errno::EXIST) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Takes away an empty part-folder this program made (`make_part_folder`) and could not name:
/// only while the part-name still holds that very folder (device and inode, as written down)
/// and it is empty. False when it is not there, is another one, or holds something; then it
/// stays. A name without the part-file prefix is refused (safety review of group 2, NIT 8).
pub fn remove_part_folder(dir: &Folder, name: &[u8], dev: i64, ino: i64) -> Result<bool, Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    match dir.stat_maybe(name)? {
        Some(st) if st.kind == Kind::Folder && st.dev == dev && st.ino == ino => {}
        _ => return Ok(false),
    }
    match rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, AtFlags::REMOVEDIR) {
        Ok(()) => {
            dir.sync()?;
            Ok(true)
        }
        Err(Errno::NOTEMPTY) | Err(Errno::EXIST) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Takes away an EMPTY part-folder a job left on a drive (planning BT.1 3, for folders): only a
/// name with the part prefix, a folder on the device `dev`, and only while it is empty (the
/// kernel refuses to remove a folder with anything in it). False when it is not there, not a
/// folder, on another device, or not empty: that is left alone.
pub fn remove_empty_part_folder(dir: &Folder, name: &[u8], dev: i64) -> Result<bool, Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    match dir.stat_maybe(name)? {
        Some(st) if st.kind == Kind::Folder && st.dev == dev => {}
        _ => return Ok(false),
    }
    match rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, AtFlags::REMOVEDIR) {
        Ok(()) => {
            dir.sync()?;
            Ok(true)
        }
        Err(Errno::NOTEMPTY) | Err(Errno::EXIST) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Takes away a batch folder of a drive's Safe Bin whose items are all settled: exactly its
/// `manifest.jsonl` (a plain file on the device `dev`), its `items` folder (only when empty) and
/// then the batch folder itself (only when empty). Anything else someone put in the batch folder
/// stays, and so does the folder (security review round 1 SHOULD 3). True when it went.
pub fn remove_settled_batch(bin: &Folder, batch: &[u8], dev: i64) -> Result<bool, Errno> {
    let b = bin.open(batch)?;
    let st = b.stat_self()?;
    if st.kind != Kind::Folder || st.dev != dev {
        return Ok(false);
    }
    match b.stat_maybe(b"items")? {
        Some(i) if i.kind == Kind::Folder && i.dev == dev => {
            match rustix::fs::unlinkat(&b.fd, c"items", AtFlags::REMOVEDIR) {
                Ok(()) => {}
                Err(Errno::NOTEMPTY) | Err(Errno::EXIST) => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        None => {}
        Some(_) => return Ok(false),
    }
    if let Some(m) = b.stat_maybe(b"manifest.jsonl")? {
        if m.kind != Kind::File || m.dev != dev {
            return Ok(false);
        }
        rustix::fs::unlinkat(&b.fd, c"manifest.jsonl", AtFlags::empty())?;
    }
    b.sync()?;
    match rustix::fs::unlinkat(&bin.fd, &*c_name(batch)?, AtFlags::REMOVEDIR) {
        Ok(()) => {
            bin.sync()?;
            Ok(true)
        }
        Err(Errno::NOTEMPTY) | Err(Errno::EXIST) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Takes away a part-file this program made, and only while the name still holds the very file
/// it made (same device and inode, as written down when it was made). False when something
/// else has the name: that is left alone. A name without the part-file prefix is refused.
pub fn remove_own_part(dir: &Folder, name: &[u8], dev: i64, ino: i64) -> Result<bool, Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    remove_if_same(
        dir,
        name,
        &Stat {
            kind: Kind::File,
            dev,
            ino,
            ..Stat::default()
        },
    )
}

/// Takes away the file at `name` only while it is the very file `made` says (a plain file of
/// the same device and inode). False when something else has the name: that is left alone.
/// Linux cannot remove by open file, so another program could still swap the name between the
/// look and the removal; use this only for names a person would not use or for a file this
/// program made a moment before.
fn remove_if_same(dir: &Folder, name: &[u8], made: &Stat) -> Result<bool, Errno> {
    match dir.stat_maybe(name)? {
        Some(st) if st.kind == Kind::File && st.dev == made.dev && st.ino == made.ino => {
            rustix::fs::unlinkat(&dir.fd, &*c_name(name)?, AtFlags::empty())?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// FICLONE: the new file shares the source's blocks. False when the file system says no
/// (another pool, block cloning turned off, or no support), so the bytes are written instead.
fn clone_into(out: &OwnedFd, src: &OwnedFd) -> bool {
    use std::os::fd::AsRawFd;
    const FICLONE: libc::c_ulong = 0x4004_9409;
    // SAFETY: an ioctl between two descriptors we hold; no memory is passed.
    unsafe { libc::ioctl(out.as_raw_fd(), FICLONE as _, src.as_raw_fd()) == 0 }
}

/// The space this program may still write on the folder's file system.
/// The size of the file system `dir` is on (a drive keeps 5 percent of it free, BT.1 6).
pub fn size_bytes(dir: &Folder) -> Result<i64, Errno> {
    #[cfg(feature = "testing")]
    if let Some(n) = std::env::var("TIDYDRIVE_FAKE_SIZE")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
    {
        return Ok(n);
    }
    let st = rustix::fs::fstatvfs(&dir.fd)?;
    Ok((st.f_blocks as i64).saturating_mul(st.f_frsize as i64))
}

pub fn free_bytes(dir: &Folder) -> Result<i64, Errno> {
    let st = rustix::fs::fstatvfs(&dir.fd)?;
    Ok((st.f_bavail as i64).saturating_mul(st.f_frsize as i64))
}

/// Names this module makes only for TidyDrive itself: the Safe Bin, a part-file, `.zfs`. A file
/// or folder a person names never gets one of them (the places refuse them first).
fn our_own(name: &[u8]) -> bool {
    name == crate::scan::walk::SAFE_BIN
        || name == b".zfs"
        || name.starts_with(crate::scan::walk::PART_FILE)
}

/// Makes a new, empty folder, and fails with EXIST when anything has the name (ruling M6): for
/// folders a person names and folders a copy makes. `Folder::make_folder`, which takes a folder
/// that is there already, stays for the engine's own folders. No set-id or sticky bit is given.
pub fn make_new_folder(dir: &Folder, name: &[u8], mode: u32) -> Result<(), Errno> {
    if our_own(name) {
        return Err(Errno::INVAL);
    }
    failpoint::hit("make_new_folder");
    rustix::fs::mkdirat(&dir.fd, &*c_name(name)?, Mode::from_raw_mode(mode & 0o777))?;
    // A test build can play the folder sync failing after it was made.
    if failpoint::fails("make_new_folder_sync") {
        return Err(Errno::IO);
    }
    dir.sync()
}

/// Makes an empty new file, never replacing one (O_EXCL, no link followed), with `mode` without
/// set-id or sticky bits, on the disk before this returns.
pub fn make_empty_file(dir: &Folder, name: &[u8], mode: u32) -> Result<(), Errno> {
    if our_own(name) {
        return Err(Errno::INVAL);
    }
    failpoint::hit("make_empty_file");
    let fd = rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(mode & 0o777))?;
    rustix::fs::fsync(&fd)?;
    dir.sync()
}

/// A new file opened to read and write, never over anything (EXCL, no link followed), mode
/// 0600: only a part-file name (the drive's write probe, T8).
pub fn create_new_rw(dir: &Folder, name: &[u8]) -> Result<OwnedFd, Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
}

/// A small new file with these bytes, never over one that is there (EXCL, no link followed),
/// on the disk before this returns: the READ ME of a drive's Safe Bin (T8).
pub fn write_new_small(dir: &Folder, name: &[u8], bytes: &[u8], mode: u32) -> Result<(), Errno> {
    if our_own(name) {
        return Err(Errno::INVAL);
    }
    let fd = rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(mode & 0o666),
    )?;
    let mut at = 0usize;
    while at < bytes.len() {
        match rustix::io::pwrite(&fd, &bytes[at..], at as u64) {
            Ok(0) => return Err(Errno::IO),
            Ok(n) => at += n,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e),
        }
    }
    rustix::fs::fsync(&fd)?;
    dir.sync()
}

/// `make_empty_file` on a drive of a Windows format: the mount gives every file its owner and
/// mode, so none is set (brief 18 k); never replacing one, on the disk before this returns.
pub fn make_empty_file_as_is(dir: &Folder, name: &[u8]) -> Result<(), Errno> {
    if our_own(name) {
        return Err(Errno::INVAL);
    }
    failpoint::hit("make_empty_file");
    let fd = rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )?;
    rustix::fs::fsync(&fd)?;
    dir.sync()
}

/// A new part-file being filled from a stream (an upload): made with O_EXCL and mode 0600,
/// fingerprinted as it is written. `finish` gives it its mode and time and says its BLAKE3; the
/// caller reads it back, names it with `rename_new`, or takes it away with `remove_own_part`.
pub struct NewFile {
    fd: OwnedFd,
    dir: Folder,
    hasher: blake3::Hasher,
    made: Stat,
}

/// Makes a new part-file `name` in `dir` to fill from a stream. Only a part-file name is made
/// here, and never over anything (EXCL); `made()` says which file it is, to be written down
/// before anything goes into it (ruling M2).
pub fn new_file(dir: &Folder, name: &[u8]) -> Result<NewFile, Errno> {
    if !name.starts_with(crate::scan::walk::PART_FILE) {
        return Err(Errno::INVAL);
    }
    failpoint::hit("new_file");
    let fd = rustix::fs::openat(
        &dir.fd,
        &*c_name(name)?,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let made = stat_of(&rustix::fs::fstat(&fd)?);
    Ok(NewFile {
        fd,
        dir: dir.open_self()?,
        hasher: blake3::Hasher::new(),
        made,
    })
}

impl NewFile {
    /// The file as it was made: its device and inode name it for a clean-up.
    pub fn made(&self) -> Stat {
        self.made
    }

    /// Adds `bytes` at the end.
    pub fn write(&mut self, bytes: &[u8]) -> Result<(), Errno> {
        let mut done = 0;
        while done < bytes.len() {
            match rustix::io::write(&self.fd, &bytes[done..]) {
                Ok(0) => return Err(Errno::IO),
                Ok(n) => done += n,
                Err(Errno::INTR) => {}
                Err(e) => return Err(e),
            }
        }
        self.hasher.update(bytes);
        Ok(())
    }

    /// Gives the file `mode` (without set-id or sticky bits) and, when known, the modified time
    /// it had; puts it on the disk; returns the BLAKE3 of everything written.
    pub fn finish(self, mode: u32, mtime_ns: Option<i64>) -> Result<Vec<u8>, Errno> {
        self.finish_with(Some(mode), mtime_ns)
    }

    /// `finish`, with `mode` None where the mount gives every file its mode (a drive of a
    /// Windows format, brief 18 k), so none is set.
    pub fn finish_with(self, mode: Option<u32>, mtime_ns: Option<i64>) -> Result<Vec<u8>, Errno> {
        failpoint::hit("new_file_written");
        if let Some(mode) = mode {
            rustix::fs::fchmod(&self.fd, Mode::from_raw_mode(mode & 0o777))?;
        }
        if let Some(t) = mtime_ns {
            let when = Timespec {
                tv_sec: t.div_euclid(1_000_000_000),
                tv_nsec: t.rem_euclid(1_000_000_000) as _,
            };
            rustix::fs::futimens(
                &self.fd,
                &Timestamps {
                    last_access: when,
                    last_modification: when,
                },
            )?;
        }
        rustix::fs::fsync(&self.fd)?;
        self.dir.sync()?;
        Ok(self.hasher.finalize().as_bytes().to_vec())
    }
}

/// Opens the one named folder inside `parent` without following a link: a drive's folder in
/// the place for drives, to write to it. Whether it is a mount of its own (another device than
/// `parent`) is the caller's check, as places does it for reading.
pub fn open_mount(parent: &Folder, name: &[u8]) -> Result<Folder, Errno> {
    parent.open(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ruling M2: a part-file is taken away only while its name still holds the very file
    /// that was made (same device and inode). Another file put at that name stays.
    #[test]
    fn remove_own_part_leaves_another_file_at_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Folder::open_path(tmp.path()).unwrap();
        let name = b".tidydrive-part-test-1";
        let (fd, made) = make_part_file(&dir, name).unwrap();
        drop(fd);

        // Someone puts another file at the same name (a new inode).
        let path = tmp.path().join(std::str::from_utf8(name).unwrap());
        std::fs::rename(&path, tmp.path().join("moved away")).unwrap();
        std::fs::write(&path, b"someone else's file").unwrap();
        assert_eq!(remove_own_part(&dir, name, made.dev, made.ino), Ok(false));
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's file");

        // The file that was made, back at its name: it goes.
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(tmp.path().join("moved away"), &path).unwrap();
        assert_eq!(remove_own_part(&dir, name, made.dev, made.ino), Ok(true));
        assert!(!path.exists());

        // A name without the part-file prefix is refused, whatever stands there.
        std::fs::write(tmp.path().join("photo.jpg"), b"x").unwrap();
        assert_eq!(
            remove_own_part(&dir, b"photo.jpg", made.dev, made.ino),
            Err(Errno::INVAL)
        );
        assert!(tmp.path().join("photo.jpg").exists());
    }

    /// Stage 0 NIT: a copy that fails part-way takes away only the very file it made (same
    /// device and inode), never whatever has its name by then.
    #[test]
    fn a_failed_copy_takes_away_only_the_file_it_made() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Folder::open_path(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("source"), b"what is copied").unwrap();
        let src = dir.open_file(b"source").unwrap();
        // A source that cannot be read: the copy fails while it is written.
        let unreadable: OwnedFd = std::fs::OpenOptions::new()
            .write(true)
            .open(tmp.path().join("source"))
            .unwrap()
            .into();
        let name = b"photo (restored).jpg";
        let path = tmp.path().join(std::str::from_utf8(name).unwrap());
        let other = tmp.path().join("someone else's");
        // While the copy is made, someone puts another file at its name (a new inode).
        let swap = |_: &Stat| {
            std::fs::write(&other, b"someone else's file").unwrap();
            std::fs::rename(&other, &path).unwrap();
            Ok(())
        };

        // A write error after the swap: the other file stays.
        let got = copy_new_noted(&unreadable, &dir, name, 0o644, 0, &mut |st| swap(st));
        assert!(got.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's file");
        std::fs::remove_file(&path).unwrap();

        // The note fails after the swap: the other file stays.
        let got = copy_new_noted(&src, &dir, name, 0o644, 0, &mut |st| {
            swap(st)?;
            Err(Errno::IO)
        });
        assert_eq!(got, Err(Errno::IO));
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's file");
        std::fs::remove_file(&path).unwrap();

        // Nothing swapped: the half-made file is our own, and it goes.
        assert!(copy_new(&unreadable, &dir, name, 0o644, 0).is_err());
        assert!(!path.exists());
        // And a good copy is made as before.
        copy_new(&src, &dir, name, 0o644, 0).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"what is copied");
    }
}
