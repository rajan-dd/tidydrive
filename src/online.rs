//! Files that are online only (OneDrive and its like), on an NTFS drive that is read here. Such
//! a file has its name, size and time on the drive but not its content: the Linux driver gives
//! zeros for it. So nothing of it is ever read. Windows marks it by its attributes, which the
//! driver shows as an extended attribute; where they cannot be read, the file counts as not
//! readable, never as its zeros (drive safety update).

use crate::fsread;
use rustix::fd::{AsFd, AsRawFd, BorrowedFd};
use rustix::io::Errno;

/// What a list says of such a file.
pub const ONLINE: &str = "online only, not on this drive";
/// Said when one is to be opened.
pub const ONLINE_WORDS: &str = "This file is online only, not on this drive: only its name is here (OneDrive does this). Nothing was read or changed. To have it here, open it on the computer the drive belongs to and choose \"Always keep on this device\".";
/// What a list says of a file of which that cannot be told.
pub const UNSURE: &str =
    "cannot be read here: TidyDrive cannot tell whether its content is on this drive";
pub const UNSURE_WORDS: &str = "TidyDrive cannot tell whether the content of this file is on this drive, so it is not read. Nothing was changed.";

/// The errors an open of such a file gives: no file system gives them for an open here.
pub const E_ONLINE: Errno = Errno::REMOTE;
pub const E_UNSURE: Errno = Errno::NOANO;

/// Whether the content of a file is on the drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    Yes,
    /// Online only.
    No,
    /// It cannot be told.
    Unsure,
}

impl Here {
    pub fn or_refused(self) -> Result<(), Errno> {
        match self {
            Here::Yes => Ok(()),
            Here::No => Err(E_ONLINE),
            Here::Unsure => Err(E_UNSURE),
        }
    }
}

/// The words for an open refused here, by its error number; None for any other error.
pub fn words_of(code: i32) -> Option<&'static str> {
    if code == E_ONLINE.raw_os_error() {
        Some(ONLINE_WORDS)
    } else if code == E_UNSURE.raw_os_error() {
        Some(UNSURE_WORDS)
    } else {
        None
    }
}

// Windows' file attributes.
const SPARSE: u32 = 0x200;
const REPARSE: u32 = 0x400;
const OFFLINE: u32 = 0x1000;
const RECALL_ON_OPEN: u32 = 0x4_0000;
const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// By the attributes alone. OneDrive's mark (a reparse point) stays on a file that is kept on
/// the drive too, so it says nothing by itself; with it, a file of which parts are not on the
/// disk (`holes`) may be of any kind Windows alone can read.
fn by_attributes(bits: u32, holes: impl FnOnce() -> bool) -> Here {
    if bits & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0 {
        Here::No
    } else if bits & REPARSE != 0 && bits & SPARSE != 0 && holes() {
        Here::Unsure
    } else {
        Here::Yes
    }
}

/// How the files of one file system are asked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// No such files here.
    Never,
    /// NTFS through FUSE, or another format through it, which has no such attributes.
    IfThere,
    /// NTFS: attributes that cannot be read mean "cannot tell".
    Always,
}

fn ask(fd: BorrowedFd<'_>) -> Ask {
    const NTFS3: u64 = 0x7366_746e;
    const NTFS: u64 = 0x5346_544e;
    const FUSEBLK: u64 = 0x6573_5546;
    match rustix::fs::fstatfs(fd).map(|s| s.f_type as u64) {
        Ok(NTFS3 | NTFS) => Ask::Always,
        Ok(FUSEBLK) => Ask::IfThere,
        // A test build reads the marks of made-up files on any file system.
        Ok(_) if cfg!(feature = "testing") => Ask::IfThere,
        Ok(_) => Ask::Never,
        Err(_) => Ask::Always,
    }
}

const ATTRIBUTES: &str = "system.ntfs_attrib";
#[cfg(feature = "testing")]
const TEST_ATTRIBUTES: &str = "user.tidydrive_test_ntfs";

fn judge(
    ask: Ask,
    read: impl Fn(&str, &mut [u8]) -> Result<usize, Errno>,
    holes: impl FnOnce() -> bool,
) -> Here {
    let mut raw = [0u8; 4];
    #[cfg(feature = "testing")]
    if read(TEST_ATTRIBUTES, &mut raw) == Ok(4) {
        return by_attributes(u32::from_le_bytes(raw), holes);
    }
    match read(ATTRIBUTES, &mut raw) {
        Ok(4) => by_attributes(u32::from_le_bytes(raw), holes),
        // Another format through FUSE has no such attribute, and says so.
        Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::NOSYS) if ask == Ask::IfThere => Here::Yes,
        _ => Here::Unsure,
    }
}

fn has_holes(st: Result<rustix::fs::Stat, Errno>) -> bool {
    st.map_or(true, |st| st.st_blocks.saturating_mul(512) < st.st_size)
}

/// Of an open file or folder.
pub fn of_open(fd: impl AsFd) -> Here {
    let fd = fd.as_fd();
    match ask(fd) {
        Ask::Never => Here::Yes,
        how => judge(
            how,
            |name, buf| rustix::fs::fgetxattr(fd, name, buf),
            || has_holes(rustix::fs::fstat(fd)),
        ),
    }
}

/// Of the files and folders in one open folder, by name, without opening them. A link is not
/// followed; it has no such mark.
pub struct In<'a> {
    dir: BorrowedFd<'a>,
    ask: Ask,
}

impl<'a> In<'a> {
    pub fn folder(dir: BorrowedFd<'a>) -> In<'a> {
        In { dir, ask: ask(dir) }
    }

    /// Whether there can be such files here at all.
    pub fn possible(&self) -> bool {
        self.ask != Ask::Never
    }

    pub fn name(&self, name: &[u8]) -> Here {
        if !self.possible() {
            return Here::Yes;
        }
        let Some(plain) = fsread::plain_name(name) else {
            return Here::Unsure;
        };
        let mut path = format!("/proc/self/fd/{}/", self.dir.as_raw_fd()).into_bytes();
        path.extend_from_slice(name);
        judge(
            self.ask,
            |attr, buf| rustix::fs::lgetxattr(path.as_slice(), attr, buf),
            || has_holes(fsread::stat_name(self.dir, &plain)),
        )
    }
}

/// A folder with more names than this is not looked through for a move or delete as a whole.
const MOST_LOOKED: usize = 1_000_000;

/// The first thing in a folder, at any depth, whose content is not here or cannot be told, with
/// its path below the folder ("" for the folder itself). What cannot be read, and what is past
/// `MOST_LOOKED`, counts as "cannot be told". For a move or delete that would take the folder as
/// a whole. Only paths are kept for later, never open folders: a folder can hold thousands.
pub fn first_in(dir: &fsread::Folder, dev: i64) -> Option<(Here, Vec<u8>)> {
    first_in_up_to(dir, dev, MOST_LOOKED)
}

fn first_in_up_to(dir: &fsread::Folder, dev: i64, most: usize) -> Option<(Here, Vec<u8>)> {
    if !dir.may_hold_online() {
        return None;
    }
    let own = dir.here();
    if own != Here::Yes {
        return Some((own, Vec::new()));
    }
    let mut seen = 0;
    let mut todo: Vec<Vec<Vec<u8>>> = vec![Vec::new()];
    while let Some(way) = todo.pop() {
        #[cfg(test)]
        tests::count_open_files();
        let looked = dir
            .open_below(&way, dev)
            .and_then(|at| Ok((at.stat_many(at.names()?)?, at)));
        let Ok((looked, at)) = looked else {
            return Some((Here::Unsure, way.join(&b'/')));
        };
        let path = |name: &[u8]| crate::paths::join(&way.join(&b'/'), name);
        let mut names = Vec::new();
        for (name, facts) in looked {
            seen += 1;
            let Ok(f) = facts else {
                return Some((Here::Unsure, path(&name)));
            };
            if seen > most {
                return Some((Here::Unsure, path(&name)));
            }
            // Another disk mounted in it is not the drive's.
            if f.dev != dev {
                continue;
            }
            if f.kind == fsread::Kind::Folder {
                todo.push([way.as_slice(), std::slice::from_ref(&name)].concat());
            }
            if matches!(f.kind, fsread::Kind::File | fsread::Kind::Folder) {
                names.push(name);
            }
        }
        for (name, here) in at.here_many(names) {
            if here != Here::Yes {
                return Some((here, path(&name)));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marks_windows_gives() {
        for (bits, holes, want) in [
            (0x1620, true, Here::No),
            (0x1620, false, Here::No),
            (0x0004_0410, false, Here::No),
            (0x0040_0020, false, Here::No),
            // Kept on this device: OneDrive's mark, all of it on the disk.
            (0x0420, false, Here::Yes),
            (0x0420, true, Here::Yes),
            (0x0620, false, Here::Yes),
            (0x0620, true, Here::Unsure),
            // An ordinary sparse file, and a plain one.
            (0x0220, true, Here::Yes),
            (0x0020, false, Here::Yes),
        ] {
            assert_eq!(by_attributes(bits, || holes), want, "{bits:#x} {holes}");
        }
    }

    thread_local!(static MOST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

    fn open_files() -> usize {
        std::fs::read_dir("/proc/self/fd").unwrap().count()
    }

    /// Called by the walk itself at each folder.
    pub(super) fn count_open_files() {
        MOST.set(MOST.get().max(open_files()));
    }

    /// Every folder of a wide one is looked at with few files open, and the walk has an end.
    #[test]
    fn a_wide_folder_is_looked_through_with_few_open_files() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..1500 {
            std::fs::create_dir_all(tmp.path().join(format!("d{i}/in"))).unwrap();
        }
        let dir = fsread::Folder::open_path(tmp.path()).unwrap();
        let dev = dir.facts().unwrap().dev;
        let before = open_files();
        MOST.set(0);
        assert_eq!(first_in(&dir, dev), None);
        let most = MOST.get();
        assert!(
            most > 0 && most < before + 200,
            "{before} files open before, {most} meanwhile"
        );
        let (here, _) = first_in_up_to(&dir, dev, 100).unwrap();
        assert_eq!(here, Here::Unsure, "past the limit nothing is promised");
    }

    #[test]
    fn ntfs_that_does_not_say_is_not_readable() {
        let no = |_: &str, _: &mut [u8]| Err(Errno::OPNOTSUPP);
        assert_eq!(judge(Ask::Always, no, || false), Here::Unsure);
        assert_eq!(judge(Ask::IfThere, no, || false), Here::Yes);
        let short = |_: &str, _: &mut [u8]| Ok(2);
        assert_eq!(judge(Ask::Always, short, || false), Here::Unsure);
    }
}
