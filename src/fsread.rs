//! The only module that touches the scanned tree. It can open for reading, list and stat;
//! it has no way to change anything. Every step goes one name at a time from the parent
//! folder's handle, so paths of any length work and no symlink is ever followed.

use crate::gate::{CHUNK, Gate, Stopped};
use crate::shares::io::{Guard, Limit};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::Arc;

/// Why a read of the tree did not work. Holds no path, so it is safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Stopped,
    /// Permission refused.
    Denied,
    /// The name is not there any more, or is now something else (a symlink, a folder).
    Moved,
    Other(i32),
    /// A Windows share did not answer within its time limit (file 12 P): the read was left
    /// behind and the share is closed to new work until it is connected again.
    Stuck,
    /// Too many reads on shares at once (stuck ones among them): refused, nothing was read.
    Busy,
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
            ReadError::Stuck => f.write_str("the computer stopped answering"),
            ReadError::Busy => f.write_str("too many looks at shares at once"),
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

/// What a thing in an open folder is, by its plain name; a link is not followed.
pub(crate) fn stat_name(dir: std::os::fd::BorrowedFd<'_>, name: &CStr) -> Result<Stat, Errno> {
    rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
}

fn c_name(name: &[u8]) -> Result<CString, ReadError> {
    plain_name(name).ok_or(ReadError::Moved)
}

pub struct Tree {
    root: OwnedFd,
    pub dev: i64,
}

impl Tree {
    /// Whether times and inodes of the tree cannot show that a file changed
    /// (`disk::times_untrusted`); also when that cannot be told.
    pub fn times_untrusted(&self) -> bool {
        crate::safe::disk::times_untrusted(&self.root).unwrap_or(true)
    }
}

/// An open folder of the tree. On a Windows share it carries the share's guard, and every
/// read through it, and through every folder and file opened from it, runs on a thread of its
/// own with a time limit (`shares::io`, file 12 P).
#[derive(Clone)]
pub struct Folder {
    fd: Arc<OwnedFd>,
    guard: Option<Guard>,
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
        Ok(Folder {
            fd: Arc::new(fd),
            guard: None,
        })
    }
}

/// A descriptor of the root folder, opened once (path only): what a share's folder or file
/// holds in place of its own descriptor once that went to be closed on a thread of its own.
fn no_fd() -> Option<Arc<OwnedFd>> {
    static NONE: std::sync::OnceLock<Option<Arc<OwnedFd>>> = std::sync::OnceLock::new();
    NONE.get_or_init(|| {
        rustix::fs::open("/", OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
            .ok()
            .map(Arc::new)
    })
    .clone()
}

/// A share's folder or file is closed through the share's guard by its last holder: waited
/// for at most the limit of one look, never on a share that stopped answering
/// (`shares::io::Guard::close`; part 4). A read thread that still holds it closes it there
/// when it ends.
fn let_go(fd: &mut Arc<OwnedFd>, guard: &Option<Guard>) {
    let Some(g) = guard else {
        return;
    };
    let Some(none) = no_fd() else {
        return;
    };
    if let Some(last) = Arc::into_inner(std::mem::replace(fd, none)) {
        g.close(last);
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let_go(&mut self.fd, &self.guard);
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let_go(&mut self.fd, &self.guard);
    }
}

impl Folder {
    /// Runs one read of this folder: here, or for a share on a thread of its own within the
    /// limit (`shares::io`).
    fn read<T: Send + 'static>(
        &self,
        limit: Limit,
        f: impl FnOnce(&OwnedFd) -> Result<T, ReadError> + Send + 'static,
    ) -> Result<T, ReadError> {
        match &self.guard {
            None => f(&self.fd),
            Some(g) => {
                let fd = self.fd.clone();
                g.run(limit, move || f(&fd))
            }
        }
    }

    /// A folder opened from this one: the same guard.
    fn child(&self, fd: OwnedFd) -> Folder {
        Folder {
            fd: Arc::new(fd),
            guard: self.guard.clone(),
        }
    }

    /// The same folder bound to a share's guard: every read from it on goes through the share's
    /// time limits (`shares::open_top`).
    pub fn bound(self, guard: Guard) -> Folder {
        Folder {
            fd: self.fd.clone(),
            guard: Some(guard),
        }
    }

    /// The share this folder is on, if it is on one.
    pub fn guard(&self) -> Option<&Guard> {
        self.guard.as_ref()
    }

    pub fn facts(&self) -> Result<Facts, ReadError> {
        self.read(Limit::Op, |fd| Ok(facts_of(&rustix::fs::fstat(fd)?)))
    }

    /// The folder's facts asked of the server itself, past any cache of the kernel (statx with
    /// AT_STATX_FORCE_SYNC): on a share, whether the share's top still answers right now (code
    /// round 2, SHOULD R2-2: a cached answer would list files as "cannot be opened" first).
    pub fn facts_fresh(&self) -> Result<Facts, ReadError> {
        self.read(Limit::Op, |fd| {
            rustix::fs::statx(
                fd,
                c"",
                AtFlags::EMPTY_PATH | AtFlags::STATX_FORCE_SYNC,
                rustix::fs::StatxFlags::BASIC_STATS,
            )?;
            Ok(facts_of(&rustix::fs::fstat(fd)?))
        })
    }

    /// Every name in the folder, as raw bytes, sorted.
    pub fn names(&self) -> Result<Vec<Vec<u8>>, ReadError> {
        self.read(Limit::List, |fd| {
            let mut names = Vec::new();
            for entry in Dir::read_from(fd)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    names.push(name.to_vec());
                }
            }
            names.sort();
            Ok(names)
        })
    }

    pub fn stat(&self, name: &[u8]) -> Result<Facts, ReadError> {
        let name = c_name(name)?;
        self.read(Limit::Op, move |fd| {
            let st = rustix::fs::statat(fd, &*name, AtFlags::SYMLINK_NOFOLLOW)?;
            Ok(facts_of(&st))
        })
    }

    /// Looks at several names in one read (a share: one time limit for all of them, `List`);
    /// a name that cannot be looked at gives its error in its place.
    pub fn stat_many(
        &self,
        names: Vec<Vec<u8>>,
    ) -> Result<Vec<(Vec<u8>, Result<Facts, ReadError>)>, ReadError> {
        Ok(self
            .stat_many_with(names, false)?
            .into_iter()
            .map(|(name, got)| (name, got.map(|(facts, _)| facts)))
            .collect())
    }

    /// `stat_many`; with `marks` (a share) each file and folder is asked for its mark too, else
    /// it counts as there.
    fn stat_many_with(&self, names: Vec<Vec<u8>>, marks: bool) -> Result<Vec<Looked>, ReadError> {
        // A test build may make one name of a share fail to be looked at
        // (TIDYDRIVE_SHARE_STAT_FAIL=<name>:<errno>).
        #[cfg(feature = "testing")]
        let planted: Option<(Vec<u8>, i32)> = if self.guard.is_some() {
            std::env::var("TIDYDRIVE_SHARE_STAT_FAIL")
                .ok()
                .and_then(|v| {
                    let (n, c) = v.rsplit_once(':')?;
                    Some((n.as_bytes().to_vec(), c.parse().ok()?))
                })
        } else {
            None
        };
        #[cfg(not(feature = "testing"))]
        let planted: Option<(Vec<u8>, i32)> = None;
        self.read(Limit::List, move |fd| {
            Ok(names
                .into_iter()
                .map(|name| {
                    if let Some((n, code)) = &planted
                        && *n == name
                    {
                        return (name, Err(ReadError::Other(*code)));
                    }
                    let got = c_name(&name).and_then(|c| {
                        let f = facts_of(&rustix::fs::statat(fd, &*c, AtFlags::SYMLINK_NOFOLLOW)?);
                        let here = if marks && matches!(f.kind, Kind::File | Kind::Folder) {
                            crate::online::in_share(fd.as_fd(), &name)
                        } else {
                            crate::online::Here::Yes
                        };
                        Ok((f, here))
                    });
                    (name, got)
                })
                .collect())
        })
    }

    /// `stat_many`, with whether the content of each is there (`online`): each name looked at
    /// and asked for its mark in one step, so on a share the mark comes from what the kernel
    /// just learned of the file, and asks nothing more of the other computer.
    pub fn look_many(&self, names: Vec<Vec<u8>>) -> Result<Vec<Looked>, ReadError> {
        let looked = self.stat_many_with(names, self.guard.is_some())?;
        if self.guard.is_some() {
            return Ok(looked);
        }
        let look = crate::online::In::folder(self.fd.as_fd());
        Ok(looked
            .into_iter()
            .map(|(name, got)| {
                let got = got.map(|(f, _)| (f, look.name(&name)));
                (name, got)
            })
            .collect())
    }

    /// Whether files here can be online only: on an NTFS drive read here, or on a share.
    pub fn may_hold_online(&self) -> bool {
        self.guard.is_some() || crate::online::In::folder(self.fd.as_fd()).possible()
    }

    /// Whether what is in this folder is on the drive, by the folder's own mark.
    pub fn here(&self) -> crate::online::Here {
        match self.guard {
            None => crate::online::of_open(&*self.fd),
            Some(_) => self
                .read(Limit::Op, |fd| Ok(crate::online::of_share(fd.as_fd())))
                .unwrap_or_else(not_asked),
        }
    }

    /// Whether the content of each of these files and folders is on the drive (`online`).
    pub fn here_many(&self, names: Vec<Vec<u8>>) -> Vec<(Vec<u8>, crate::online::Here)> {
        if self.guard.is_some() {
            let all = names.clone();
            let marks = move |fd: &OwnedFd| {
                Ok(names
                    .into_iter()
                    .map(|n| {
                        let here = crate::online::in_share(fd.as_fd(), &n);
                        (n, here)
                    })
                    .collect())
            };
            return self
                .read(Limit::List, marks)
                .unwrap_or_else(|e| all.into_iter().map(|n| (n, not_asked(e))).collect());
        }
        let look = crate::online::In::folder(self.fd.as_fd());
        names
            .into_iter()
            .map(|n| {
                let here = look.name(&n);
                (n, here)
            })
            .collect()
    }

    /// Opens a folder by a path the config gives (the Archive's root, the drives' place).
    pub fn open_path(path: &Path) -> Result<Folder, ReadError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        Ok(Folder {
            fd: Arc::new(rustix::fs::openat(CWD, path, flags, Mode::empty())?),
            guard: None,
        })
    }

    /// Opens the one named folder inside this one, never through a symlink: a link, a file or
    /// anything else answers `Moved`. The way a drive's mount folder is opened, and every
    /// folder below it.
    pub fn open_folder(&self, name: &[u8]) -> Result<Folder, ReadError> {
        let name = c_name(name)?;
        let fd = self.read(Limit::Op, move |fd| {
            Ok(open_quietly(fd, &name, OFlags::RDONLY | OFlags::DIRECTORY)?)
        })?;
        Ok(self.child(fd))
    }

    /// The folder at `names` below this one, one name at a time, never through a link and
    /// never onto another device than `dev` (each step looked at before and after it is
    /// opened); on a share in one read within its limit. A name that is not a folder answers
    /// `Moved`; another device answers `Other(EXDEV)`.
    pub fn open_below(&self, names: &[Vec<u8>], dev: i64) -> Result<Folder, ReadError> {
        let names: Vec<CString> = names.iter().map(|n| c_name(n)).collect::<Result<_, _>>()?;
        let me = self.fd.clone();
        let fd = self.read(Limit::Op, move |_| {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY;
            let mut at = open_quietly(&*me, c".", flags)?;
            for name in &names {
                let st = facts_of(&rustix::fs::statat(
                    &at,
                    &**name,
                    AtFlags::SYMLINK_NOFOLLOW,
                )?);
                if st.kind != Kind::Folder {
                    return Err(ReadError::Moved);
                }
                if st.dev != dev {
                    return Err(ReadError::Other(Errno::XDEV.raw_os_error()));
                }
                let next = open_quietly(&at, name, flags)?;
                if facts_of(&rustix::fs::fstat(&next)?).dev != dev {
                    return Err(ReadError::Other(Errno::XDEV.raw_os_error()));
                }
                at = next;
            }
            Ok(at)
        })?;
        Ok(self.child(fd))
    }

    /// The id of the mount this folder is on: the kernel's unique mount id, never given to
    /// another mount (STATX_MNT_ID_UNIQUE, Linux 6.8), or the plain mount id on an older kernel
    /// (code round 1, SHOULD 3: a share mounted again is told apart even when its anonymous
    /// device number is handed out again).
    pub fn mount_id(&self) -> Result<u64, ReadError> {
        const UNIQUE: u32 = 0x4000;
        self.read(Limit::Op, |fd| {
            let want =
                rustix::fs::StatxFlags::MNT_ID | rustix::fs::StatxFlags::from_bits_retain(UNIQUE);
            let st = rustix::fs::statx(fd, c"", AtFlags::EMPTY_PATH, want)?;
            Ok(st.stx_mnt_id)
        })
    }

    /// True when the folder is on a mount that refuses every write.
    pub fn is_read_only(&self) -> Result<bool, ReadError> {
        self.read(Limit::Op, |fd| {
            let st = rustix::fs::fstatvfs(fd)?;
            Ok(st.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
        })
    }

    /// The names in the folder with the kind the folder itself tells (None when it does not
    /// say), unsorted; None when it holds more than `most` names.
    pub fn names_up_to(
        &self,
        most: usize,
    ) -> Result<Option<Vec<(Vec<u8>, Option<Kind>)>>, ReadError> {
        self.read(Limit::List, move |fd| names_up_to(fd, most))
    }

    /// Whether the folder holds a folder, or a name whose kind the folder does not tell. It
    /// stops at the first one, and after `most` names it says yes without reading on: a tree
    /// only needs to know whether to offer an arrow. Names `skip` says are passed by.
    pub fn holds_folder(
        &self,
        most: usize,
        skip: impl Fn(&[u8]) -> bool + Send + 'static,
    ) -> Result<bool, ReadError> {
        self.read(Limit::List, move |fd| {
            let mut seen = 0;
            for entry in Dir::read_from(fd)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name == b"." || name == b".." || skip(name) {
                    continue;
                }
                if matches!(entry.file_type(), FileType::Directory | FileType::Unknown) {
                    return Ok(true);
                }
                seen += 1;
                if seen >= most {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// Opens one regular file to show or send it: read only, never through a symlink, never
    /// waiting on a pipe, without touching its access time where that is allowed. Anything
    /// that is not a regular file is refused before it is opened, and again by its handle.
    ///
    /// The name is first opened as a path only (`O_PATH`), which opens no device driver and no
    /// pipe; only when that handle is a regular file is it opened to read, through the handle
    /// itself, so a name swapped for a device node in between is never opened (safety review
    /// #3). The handle read from must be the very file the path handle saw.
    ///
    /// A file whose content is not there is refused (`online`): by its mark before it is opened,
    /// so a Windows computer never downloads it for us, and on a share also one that reads as
    /// nothing but zeros.
    pub fn open_for_view(&self, name: &[u8]) -> Result<View, ReadError> {
        let view = self.open_marked(name)?;
        view.zeros_refused(LOOK_WHOLE)?;
        Ok(view)
    }

    /// `open_for_view` for a zip: a file is opened once for it, so more of one is read to be
    /// sure than for a preview, which opens it again for each part the browser asks for.
    pub fn open_for_zip(&self, name: &[u8]) -> Result<View, ReadError> {
        let view = self.open_marked(name)?;
        view.zeros_refused(ZIP_WHOLE)?;
        Ok(view)
    }

    /// `open_for_view` for a reader that reads the whole file and itself refuses one of nothing
    /// but zeros (`drive_copy::source`): here only a file is refused that takes no room on the
    /// other computer and shows nothing where it was looked at, so its zeros are not all read.
    pub fn open_for_copy(&self, name: &[u8]) -> Result<View, ReadError> {
        let view = self.open_marked(name)?;
        if view.takes_no_room() {
            view.zeros_refused(0)?;
        }
        Ok(view)
    }

    fn open_marked(&self, name: &[u8]) -> Result<View, ReadError> {
        // A test build may make one file of a share fail (TIDYDRIVE_SHARE_FAIL=<name>:<errno>).
        #[cfg(feature = "testing")]
        if self.guard.is_some()
            && let Some((n, code)) = std::env::var("TIDYDRIVE_SHARE_FAIL").ok().and_then(|v| {
                v.rsplit_once(':')
                    .map(|(a, b)| (a.to_string(), b.to_string()))
            })
            && n.as_bytes() == name
            && let Ok(code) = code.parse::<i32>()
        {
            return Err(ReadError::Other(code));
        }
        let own = name.to_vec();
        let name = c_name(name)?;
        let ours = self.guard.is_none();
        let (fd, facts, blocks, kept_apart) = self.read(Limit::Op, move |fd| {
            let (fd, st) = open_for_view(fd, &name, !ours)?;
            if ours {
                crate::online::open_or_refused(&fd, ZIP_WHOLE)?;
            }
            let kept_apart = !ours && crate::online::keeps_its_own_way(fd.as_fd());
            Ok((fd, facts_of(&st), st.st_blocks, kept_apart))
        })?;
        Ok(View {
            fd: Arc::new(fd),
            facts,
            blocks,
            kept_apart,
            name: own,
            guard: self.guard.clone(),
        })
    }

    fn open_file(&self, name: &[u8]) -> Result<OwnedFd, ReadError> {
        // NONBLOCK so that a file swapped for a pipe cannot hold us up.
        let name = c_name(name)?;
        let ours = self.guard.is_none();
        self.read(Limit::Op, move |fd| {
            let fd = open_quietly(fd, &name, OFlags::RDONLY | OFlags::NONBLOCK)?;
            if ours {
                crate::online::open_or_refused(&fd, u64::MAX)?;
            } else {
                crate::online::of_share(fd.as_fd()).or_refused()?;
            }
            Ok(fd)
        })
    }
}

/// Marks that were not read at all: too many looks at shares at once (`Errno::AGAIN`, which says
/// nothing of the files), or the share.
fn not_asked(e: ReadError) -> crate::online::Here {
    crate::online::Here::Fails(match e {
        ReadError::Busy => Errno::AGAIN,
        ReadError::Denied => Errno::ACCESS,
        ReadError::Moved => Errno::NOENT,
        _ => Errno::IO,
    })
}

/// A name looked at, with whether its content is there.
pub type Looked = (Vec<u8>, Result<(Facts, crate::online::Here), ReadError>);

/// `Folder::open_for_view` on an open folder: the file's handle and what it is. On a share the
/// file's mark is asked before it is opened to read.
fn open_for_view(dir: &OwnedFd, name: &CStr, share: bool) -> Result<(OwnedFd, Stat), ReadError> {
    let only_path = rustix::fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let seen = facts_of(&rustix::fs::fstat(&only_path)?);
    if seen.kind != Kind::File {
        return Err(ReadError::Moved);
    }
    if share {
        crate::online::of_share(only_path.as_fd()).or_refused()?;
    }
    let through = format!(
        "/proc/self/fd/{}",
        rustix::fd::AsRawFd::as_raw_fd(&only_path)
    );
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(
        CWD,
        through.as_str(),
        flags | OFlags::NOATIME,
        Mode::empty(),
    ) {
        Err(Errno::PERM) => rustix::fs::openat(CWD, through.as_str(), flags, Mode::empty())?,
        other => other?,
    };
    let st = rustix::fs::fstat(&fd)?;
    let facts = facts_of(&st);
    if facts.kind != Kind::File || (facts.dev, facts.ino) != (seen.dev, seen.ino) {
        return Err(ReadError::Moved);
    }
    Ok((fd, st))
}

/// `Folder::names_up_to` on an open folder.
#[allow(clippy::type_complexity)]
fn names_up_to(
    fd: &OwnedFd,
    most: usize,
) -> Result<Option<Vec<(Vec<u8>, Option<Kind>)>>, ReadError> {
    let mut out = Vec::new();
    for entry in Dir::read_from(fd)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if out.len() == most {
            return Ok(None);
        }
        let kind = match entry.file_type() {
            FileType::RegularFile => Some(Kind::File),
            FileType::Directory => Some(Kind::Folder),
            FileType::Symlink => Some(Kind::Symlink),
            FileType::Unknown => None,
            _ => Some(Kind::Special),
        };
        out.push((name.to_vec(), kind));
    }
    Ok(Some(out))
}

/// One file open to be shown or sent. Reads go straight to the disk: a person is waiting, so
/// the scan's rate limits do not apply.
pub struct View {
    fd: Arc<OwnedFd>,
    /// The file as it was when it was opened.
    pub facts: Facts,
    /// The blocks of 512 bytes it takes on the disk, as the file system says.
    blocks: i64,
    /// `online::keeps_its_own_way`.
    kept_apart: bool,
    name: Vec<u8>,
    /// The share it is on, if it is on one: every block is read within the share's limit.
    guard: Option<Guard>,
}

/// Device, inode, size, both times and blocks.
type RefusedKey = (i64, i64, i64, i64, i64, i64);
static REFUSED: std::sync::Mutex<std::collections::VecDeque<RefusedKey>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
const MOST_REFUSED: usize = 1000;

/// A file that shows nothing but zeros where it was looked at is read whole up to this size to
/// find its content; a bigger one is not shown.
const LOOK_WHOLE: u64 = 4 * 1024 * 1024;
/// The same for a zip.
const ZIP_WHOLE: u64 = 64 * 1024 * 1024;
/// How many places of a file are looked at, its start and its end among them, and how much there.
const LOOKS: u64 = 16;
const LOOK: usize = 64 * 1024;

impl View {
    /// Whether the file system says that the file has a size but takes no room on the disk.
    /// Samba says one block of 512 bytes for a file with none. A small file can have its content
    /// elsewhere (NTFS, btrfs, ZFS), and so can a compressed one: by itself this says nothing.
    fn takes_no_room(&self) -> bool {
        self.facts.size > 512 && self.blocks <= 1
    }

    /// What watches the content of this file while it is read whole (a file of a share).
    pub fn zeros(&self) -> crate::online::Zeros {
        crate::online::Zeros::new(&self.name, self.facts.size, self.room(), self.kept_apart)
    }

    fn room(&self) -> u64 {
        self.blocks.max(0) as u64 * 512
    }

    /// What to say beside a preview of a file of a share of which a part may be missing.
    pub fn preview_note(&self) -> Option<&'static str> {
        if !self.on_share() || self.kept_apart {
            None
        } else if self.refused_before() {
            Some(crate::online::PART_SHARE_WORDS)
        } else {
            crate::online::part_note(&self.name, self.facts.size, self.room())
        }
    }

    /// This very file, as it is now: one whose content arrives there later takes other room.
    fn as_it_is(&self) -> RefusedKey {
        let f = &self.facts;
        (f.dev, f.ino, f.size, f.mtime_ns, f.ctime_ns, self.blocks)
    }

    /// Kept in memory, while the program runs: a download of this file ended without its last
    /// block, as a part of it is missing (`view::pump`). A browser cannot say why, and asks again
    /// by itself; the next one is refused at once, in words.
    pub fn remember_refused(&self) {
        let mut kept = REFUSED.lock().unwrap_or_else(|p| p.into_inner());
        let key = self.as_it_is();
        if !kept.contains(&key) {
            if kept.len() == MOST_REFUSED {
                kept.pop_front();
            }
            kept.push_back(key);
        }
    }

    pub fn refused_before(&self) -> bool {
        let kept = REFUSED.lock().unwrap_or_else(|p| p.into_inner());
        kept.contains(&self.as_it_is())
    }

    /// Whether it is on a share.
    pub fn on_share(&self) -> bool {
        self.guard.is_some()
    }

    /// Refuses a file of a share that shows nothing but zeros (`online::E_UNSURE`): such a file
    /// may be online only on a computer that does not say so. A file with content shows it at
    /// its first block, most of the time, which whoever opened it reads next anyway. Else 16
    /// places are looked at, then the whole of a file of up to `whole` bytes; a bigger one is
    /// refused with words of its own (`online::E_LOOKED`), as not all of it was read.
    fn zeros_refused(&self, whole: u64) -> Result<(), ReadError> {
        let size = self.facts.size.max(0) as u64;
        if self.guard.is_none() || size == 0 {
            return Ok(());
        }
        let mut small = vec![0u8; LOOK];
        let last = size.saturating_sub(LOOK as u64);
        let mut at = None;
        for i in 0..LOOKS {
            let next = last / (LOOKS - 1) * i + last % (LOOKS - 1) * i / (LOOKS - 1);
            if at == Some(next) {
                continue;
            }
            at = Some(next);
            let got = self.read_at(next, &mut small)?;
            if !crate::online::only_zeros(&small[..got]) {
                return Ok(());
            }
        }
        if size > LOOK as u64 && size <= whole {
            let mut block = vec![0u8; 1024 * 1024];
            let mut at = 0;
            while at < size {
                let got = self.read_at(at, &mut block)?;
                if got == 0 {
                    break;
                }
                if !crate::online::only_zeros(&block[..got]) {
                    return Ok(());
                }
                at += got as u64;
            }
        } else if size > LOOK as u64 * LOOKS {
            // The places did not cover it, so no more is said than what was seen.
            return Err(if self.takes_no_room() {
                crate::online::E_NO_ROOM.into()
            } else {
                crate::online::E_LOOKED.into()
            });
        }
        Err(crate::online::E_UNSURE.into())
    }

    /// Reads up to `buf.len()` bytes at `offset`; 0 at the end of the file. On a share the
    /// block is read on a thread of its own within its time limit (`Limit::Block`).
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, ReadError> {
        let Some(g) = &self.guard else {
            return pread_all(&self.fd, offset, buf);
        };
        let (fd, want) = (self.fd.clone(), buf.len());
        let block = g.run(Limit::Block, move || {
            let mut block = vec![0u8; want];
            let got = pread_all(&fd, offset, &mut block)?;
            block.resize(got, 0);
            Ok(block)
        })?;
        buf[..block.len()].copy_from_slice(&block);
        Ok(block.len())
    }

    /// Closes the file; its facts stay. For a long list of chosen files, of which only the facts
    /// are asked: one open file each would soon be more than a program may have. A read of it
    /// from now on is an error.
    pub fn close(&mut self) {
        match &self.guard {
            Some(_) => let_go(&mut self.fd, &self.guard),
            None => {
                if let Some(none) = no_fd() {
                    self.fd = none;
                }
            }
        }
    }

    /// The facts of the open file now (a share: within its time limit).
    pub fn facts_now(&self) -> Result<Facts, ReadError> {
        let Some(g) = &self.guard else {
            return Ok(facts_of(&rustix::fs::fstat(&*self.fd)?));
        };
        let fd = self.fd.clone();
        g.run(Limit::Op, move || Ok(facts_of(&rustix::fs::fstat(&*fd)?)))
    }
}

/// One read of up to `buf.len()` bytes at `offset`.
fn pread_all(fd: &OwnedFd, offset: u64, buf: &mut [u8]) -> Result<usize, ReadError> {
    loop {
        match rustix::io::pread(fd, &mut *buf, offset) {
            Err(Errno::INTR) => continue,
            other => return Ok(other?),
        }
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
        // The scanned tree is never a share; a share's words if it ever were.
        Err(ReadError::Stuck | ReadError::Busy) => Ok(HashOutcome::Failed(0)),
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

/// What the disk says of the folder `path` below `root` ("" is `root`) in one call for the whole
/// path; None: nothing there. Only to compare with what it said before, since a link on the way
/// is followed: a name that comes into a folder, or goes, changes the folder's change time.
pub fn folder_seen(root: &Path, path: &[u8]) -> Result<Option<Facts>, Errno> {
    use std::os::unix::ffi::OsStrExt;
    let at = root.join(std::ffi::OsStr::from_bytes(path));
    match rustix::fs::statat(rustix::fs::CWD, &at, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(facts_of(&st))),
        Err(Errno::NOENT | Errno::NOTDIR) if !path.is_empty() => Ok(None),
        Err(e) => Err(e),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shares::io::tests::{closed_within, slow_to_close};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn guard_for(key: &str) -> Guard {
        Guard::new(key, "Kids", 7, PathBuf::from("/nonexistent/drives.sock"))
    }

    fn view_on(fd: OwnedFd, g: Guard) -> View {
        let facts = facts_of(&rustix::fs::fstat(&fd).unwrap());
        View {
            fd: Arc::new(fd),
            facts,
            blocks: 8,
            kept_apart: false,
            name: b"a".to_vec(),
            guard: Some(g),
        }
    }

    /// Part 4 (planning's part-3 ruling 2, then real_5c): a share's file is closed through the
    /// share's guard. A close that answers is over when the file is let go, as it always was:
    /// the next read never overlaps it (in the VM an overlapping read hung 30 s when the server
    /// was stopped, 2 of 7 runs of real_5c, against 0 of 8 before).
    #[test]
    fn a_shares_close_that_answers_is_over_when_it_is_let_go() {
        let _one = crate::shares::io::tests::one_at_a_time();
        let (fd, _peer) = crate::shares::io::tests::lingering(2);
        let view = view_on(fd, guard_for("fsread-c1"));
        let t0 = Instant::now();
        drop(view);
        let took = t0.elapsed();
        assert!(
            took >= Duration::from_millis(1500),
            "the close was not waited for: {took:?}"
        );
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert!(!crate::shares::io::stopped("fsread-c1"));
    }

    /// A close that does not answer within the share's limit for one look (15 s) is left
    /// behind like a read: whoever let go of the file goes on, the share is marked stopped
    /// answering (no new work starts on it), and the file is closed when the kernel lets go.
    #[test]
    fn a_shares_close_past_its_limit_marks_the_share_stopped_answering() {
        let _one = crate::shares::io::tests::one_at_a_time();
        let (fd, peer) = crate::shares::io::tests::lingering(20);
        let view = view_on(fd, guard_for("fsread-c2"));
        let t0 = Instant::now();
        drop(view);
        let took = t0.elapsed();
        assert!(took >= Limit::Op.time(), "{took:?}");
        assert!(took < Limit::Op.time() + Duration::from_secs(2), "{took:?}");
        assert!(crate::shares::io::stopped("fsread-c2"));
        assert!(closed_within(peer, 25), "the file was never closed");
        crate::shares::io::connected_again("fsread-c2");
    }

    /// A folder: only the last of its holders closes it, through the guard as a file.
    #[test]
    fn a_shares_folder_is_closed_by_its_last_holder_through_the_guard() {
        let _one = crate::shares::io::tests::one_at_a_time();
        let (fd, _peer) = crate::shares::io::tests::lingering(2);
        let folder = Folder {
            fd: Arc::new(fd),
            guard: Some(guard_for("fsread-c3")),
        };
        let other = folder.clone();
        let t0 = Instant::now();
        drop(folder);
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "{:?}",
            t0.elapsed()
        );
        let t0 = Instant::now();
        drop(other);
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(1500), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    /// A share that stopped answering already: its file is let go at once and closed on a
    /// thread of its own (never on the caller's).
    #[test]
    fn a_file_of_a_share_that_stopped_answering_is_let_go_at_once() {
        let _one = crate::shares::io::tests::one_at_a_time();
        crate::shares::io::mark_stopped("fsread-c4", 7);
        let (fd, peer) = slow_to_close();
        let view = view_on(fd, guard_for("fsread-c4"));
        let t0 = Instant::now();
        drop(view);
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "{:?}",
            t0.elapsed()
        );
        assert!(closed_within(peer, 15));
        crate::shares::io::connected_again("fsread-c4");
    }

    /// Off a share nothing changes: the close is where it always was.
    #[test]
    fn a_folder_off_a_share_is_closed_at_once() {
        let (fd, peer) = slow_to_close();
        let folder = Folder {
            fd: Arc::new(fd),
            guard: None,
        };
        let t0 = Instant::now();
        drop(folder);
        assert!(t0.elapsed() >= Duration::from_secs(2), "{:?}", t0.elapsed());
        assert!(closed_within(peer, 5));
    }
}
