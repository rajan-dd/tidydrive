//! Files that are online only (OneDrive and its like), on an NTFS drive that is read here. Such
//! a file has its name, size and time on the drive but not its content: the Linux driver gives
//! zeros for it. So nothing of it is ever read. Windows marks it by its attributes, which the
//! driver shows as an extended attribute; where they cannot be read, the file counts as not
//! readable, never as its zeros (drive safety update).
//!
//! A Windows or NAS share can hold such files too. The computer that shares them says so by the
//! same attributes, which the kernel's CIFS client keeps with each file it looked at
//! (`on_share`): a Windows computer does, and a read there would make it download the file. A
//! Linux or NAS computer that shares an NTFS disk with such files on it does not: they come as
//! files of the right size that hold nothing but zeros. So a file of a share that reads as
//! nothing but zeros is never taken for a real one (`fsread::Folder::open_for_view`,
//! `drive_copy::source`).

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
pub const UNSURE_WORDS: &str = "TidyDrive cannot tell whether the content of this file is on this drive, so it is not read. Nothing was changed. Open it on the computer the drive belongs to: if it is right there, copy it from there to another USB drive, or put it into the Archive with Upload.";

/// The same of a file on a share.
pub const ONLINE_SHARE: &str = "online only, not on this share";
pub const ONLINE_SHARE_WORDS: &str = "This file is online only, not on this share: only its name is here (OneDrive does this). Nothing was read or changed. To have it here, open it on the computer that shares it and choose \"Always keep on this device\".";
pub const UNSURE_SHARE: &str = "it comes as nothing but zeros, so TidyDrive cannot tell whether its content is on this share: open it on the computer it is on, or copy it to a USB drive";
pub const UNSURE_SHARE_WORDS: &str = "This file comes from the share as nothing but zeros. It may be online only (OneDrive does this), so TidyDrive cannot tell whether its content is on this share, and does not show or copy it. Nothing was changed. Open it on the computer it is on: if it is right there, copy it to the Archive from a USB drive, or with Upload.";

/// The errors an open of such a file gives. They are numbers past every one the kernel has (its
/// last is under 600, and 4095 the most a call can give), so none of them is ever taken for an
/// answer of a file system: a share gives EREMOTE itself, for a link to another server.
pub const E_ONLINE: Errno = Errno::from_raw_os_error(4001);
pub const E_UNSURE: Errno = Errno::from_raw_os_error(4002);

/// Of a file of a Mac (HFS+) drive that macOS keeps compressed. The kernel's driver knows nothing
/// of that: it shows the file with 0 bytes, as the content is in an attribute or beside the file
/// (its resource fork). The file's flag for it (UF_COMPRESSED) is told by no call; the attribute
/// macOS writes with it is (fs/hfsplus/xattr.c and inode.c of Linux 7.0). And of a file of a newer
/// Mac (APFS) drive in a kind of compression its reader cannot unpack (`mac`).
pub const PACKED_MAC: &str = "compressed by macOS; TidyDrive can't read it; copy it on a Mac";
pub const PACKED_MAC_WORDS: &str = "This file is compressed by macOS, and TidyDrive can't read it. If it shows as empty here, it is not. Nothing was changed. Copy it on a Mac to an exFAT drive, then copy it from there.";
pub const E_PACKED: Errno = Errno::from_raw_os_error(4005);

/// Whether the content of a file is on the drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    Yes,
    /// Online only.
    No,
    /// It cannot be told.
    Unsure,
    /// On a Mac drive, compressed by macOS: it shows as an empty file here (HFS+), or every read of
    /// it is an error (APFS).
    Packed,
    /// The mark of a file of a share could not be read, and why.
    Fails(Errno),
}

impl Here {
    pub fn or_refused(self) -> Result<(), Errno> {
        match self {
            Here::Yes => Ok(()),
            Here::No => Err(E_ONLINE),
            Here::Unsure => Err(E_UNSURE),
            Here::Packed => Err(E_PACKED),
            Here::Fails(e) => Err(e),
        }
    }
}

/// The words for an open refused here, by its error number; None for any other error.
pub fn words_of(code: i32) -> Option<&'static str> {
    if code == E_ONLINE.raw_os_error() {
        Some(ONLINE_WORDS)
    } else if code == E_UNSURE.raw_os_error() {
        Some(UNSURE_WORDS)
    } else if code == E_PACKED.raw_os_error() {
        Some(PACKED_MAC_WORDS)
    } else {
        None
    }
}

/// Of a file of which only a part seems to be on the share (`Zeros`).
pub const PART_SHARE: &str = "long parts of it come as nothing but zeros, as if only a part of it is on this share: open it on the computer it is on, or copy it to a USB drive";
pub const PART_SHARE_WORDS: &str = "Long parts of this file come from the share as nothing but zeros, as if only a part of it is there (OneDrive does this). Nothing was changed. Open it on the computer it is on: if it is right there, copy it to the Archive from a USB drive, or with Upload.";
pub const E_PART: Errno = Errno::from_raw_os_error(4003);

/// What the list of files not copied says of a file that was, or is in the Archive already, and
/// may not be whole.
pub const GAPS_SHARE: &str =
    "it is in the Archive, but long parts of it are zeros: open it to see that nothing is missing";

/// What a list says of a file or folder of a share whose mark cannot be read.
pub const MARK_SHARE: &str = "cannot be read here";

/// Of a file too big to be read whole before it is shown, with only zeros at the places that
/// were looked at.
pub const LOOKED_SHARE: &str =
    "TidyDrive found only zeros where it looked, and did not read all of it";
pub const LOOKED_SHARE_WORDS: &str = "TidyDrive found only zeros at the places of this file where it looked, so it does not show it: it may be online only (OneDrive does this). It did not read all of it. Copy to Archive reads it whole, and brings it if there is anything in it. Nothing was changed.";
pub const E_LOOKED: Errno = Errno::from_raw_os_error(4004);

/// The same of a file that also takes no room there, as that computer says: the copy does not
/// read such a one whole either.
pub const NO_ROOM_SHARE: &str = "TidyDrive found only zeros where it looked, and the share says that it takes no room there: open it on the computer it is on, or copy it to a USB drive";
pub const NO_ROOM_SHARE_WORDS: &str = "TidyDrive found only zeros at the places of this file where it looked, and the share says that it takes no room there. It may be online only (OneDrive does this), so TidyDrive does not show or copy it. It did not read all of it. Nothing was changed. Open it on the computer it is on: if it is right there, copy it to the Archive from a USB drive, or with Upload.";
pub const E_NO_ROOM: Errno = Errno::from_raw_os_error(4006);

/// Said beside the preview of a file that takes much less room on that computer than its size.
pub const PART_PREVIEW: &str = "Only a part of this file may be on the share: it takes much less room there than its size. A preview cannot tell. Download and Copy to Archive read all of it, and stop if long parts are missing.";

/// The same for a file of a kind that can have long empty parts, or packs well: it is never
/// refused for them.
pub const PART_PREVIEW_OTHER: &str = "This file takes much less room on that computer than its size. Its disk may compress files, or a part of this one is not there. Download cannot tell. Copy to Archive names it if long parts are zeros.";

/// Said by the Plan of a share: what the copy leaves out, and cannot be counted before.
pub const PLAN_SHARE: &str =
    "Files that come as nothing but zeros are left out and named, as they may be online only";

/// The short words (a list) and the long ones (an open) for a file of a share refused here, by
/// the error number; None for any other error.
pub fn share_words_of(code: i32) -> Option<(&'static str, &'static str)> {
    [
        (E_ONLINE, ONLINE_SHARE, ONLINE_SHARE_WORDS),
        (E_UNSURE, UNSURE_SHARE, UNSURE_SHARE_WORDS),
        (E_PART, PART_SHARE, PART_SHARE_WORDS),
        (E_LOOKED, LOOKED_SHARE, LOOKED_SHARE_WORDS),
        (E_NO_ROOM, NO_ROOM_SHARE, NO_ROOM_SHARE_WORDS),
    ]
    .into_iter()
    .find(|(e, _, _)| e.raw_os_error() == code)
    .map(|(_, short, long)| (short, long))
}

/// Whether a block holds nothing but zeros.
pub fn only_zeros(block: &[u8]) -> bool {
    block
        .chunks(4096)
        .all(|c| c.iter().fold(0, |all, b| all | b) == 0)
}

/// Kinds of file, by the end of the name, that are packed or compressed: with no long empty
/// stretch inside, unless it was never written.
const PACKED: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "mp4", "m4v", "mov", "mkv",
    "webm", "mp3", "m4a", "aac", "flac", "ogg", "opus", "wma", "wmv", "docx", "xlsx", "pptx",
    "odt", "ods", "odp", "pdf", "epub", "zip", "7z", "rar", "gz", "xz", "bz2", "zst", "cr2", "cr3",
    "nef", "arw", "orf", "rw2", "raf", "mts", "m2ts", "3gp", "mpg",
];

fn packed(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).to_lowercase();
    name.rsplit_once('.')
        .is_some_and(|(_, e)| PACKED.contains(&e))
}

/// What to say beside the preview of a file that takes so much less room than its size (over a
/// tenth, or 64 MiB) that a part of it may be missing: a preview never reads it whole.
pub fn part_note(name: &[u8], size: i64, room: u64) -> Option<&'static str> {
    let size = size.max(0) as u64;
    let less = room.saturating_add((size / 10).min(64 * 1024 * 1024)) < size;
    (size > 2 * STRETCH && less).then_some(if packed(name) {
        PART_PREVIEW
    } else {
        PART_PREVIEW_OTHER
    })
}

const STRETCH: u64 = 64 * 1024;
/// The most a computer rounds the room of a file up, as far as it is known (`Zeros::end`).
const ROUNDED: u64 = 1024 * 1024 + 2 * STRETCH;

/// Watches the content of a file of a share as it is read from its start to its end, for one
/// that is not there, or only in part, on a computer that does not say so: the stretches that
/// are missing come as zeros.
pub struct Zeros {
    packed: bool,
    /// The other computer says that it keeps the content its own way, and that it is there.
    kept_apart: bool,
    size: u64,
    room: u64,
    read: u64,
    /// The stretch being read holds something.
    seen: bool,
    /// The bytes of whole stretches of zeros.
    empty: u64,
}

impl Zeros {
    /// `room`: the bytes the file takes on the other computer's disk, as it says.
    /// `kept_apart`: `keeps_its_own_way`.
    pub fn new(name: &[u8], size: i64, room: u64, kept_apart: bool) -> Zeros {
        Zeros {
            packed: packed(name),
            kept_apart,
            size: size.max(0) as u64,
            room,
            read: 0,
            seen: false,
            empty: 0,
        }
    }

    /// The next bytes of the file.
    pub fn saw(&mut self, mut block: &[u8]) {
        while !block.is_empty() {
            let left = (STRETCH - self.read % STRETCH) as usize;
            let (now, rest) = block.split_at(left.min(block.len()));
            self.seen = self.seen || !only_zeros(now);
            self.read += now.len() as u64;
            if self.read.is_multiple_of(STRETCH) {
                if !self.seen {
                    self.empty += STRETCH;
                }
                self.seen = false;
            }
            block = rest;
        }
    }

    /// At the end of the file. All of it zeros: never taken for a real file. A packed file with
    /// empty stretches which take no room on the other computer: a part of it is missing. Any
    /// other file may be so by its nature (a disk image), and is taken as it is: Ok(true), for
    /// whoever keeps it to say so.
    ///
    /// The room is rounded up by that computer: by its disk, and by an older Samba up to a
    /// whole 1 MiB. So that much of what is empty may seem to be there, but never more than half
    /// of it: a file whose zeros were all written takes all its room, and is never refused.
    pub fn end(&self) -> Result<bool, Errno> {
        let last = self.read % STRETCH;
        let empty = self.empty + if self.seen { 0 } else { last };
        if self.read > 0 && empty == self.read {
            return Err(E_UNSURE);
        }
        let missing = self.empty > 0
            && self.room.saturating_add(empty) <= self.size + (empty / 2).min(ROUNDED);
        if missing && self.packed && !self.kept_apart {
            return Err(E_PART);
        }
        Ok(missing)
    }
}

// Windows' file attributes.
const SPARSE: u32 = 0x200;
const REPARSE: u32 = 0x400;
const OFFLINE: u32 = 0x1000;
/// Also the number of FILE_ATTRIBUTE_EA, a file with extended attributes (programs of the Linux
/// inside Windows write such files): by itself it says nothing.
const RECALL_ON_OPEN: u32 = 0x4_0000;
const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// Whether these say that the content is not there.
fn away(bits: u32) -> bool {
    bits & (OFFLINE | RECALL_ON_DATA_ACCESS) != 0
        || bits & RECALL_ON_OPEN != 0 && bits & REPARSE != 0
}

/// By the attributes alone. OneDrive's mark (a reparse point) stays on a file that is kept on
/// the drive too, so it says nothing by itself; with it, a file of which parts are not on the
/// disk (`holes`) may be of any kind Windows alone can read.
fn by_attributes(bits: u32, holes: impl FnOnce() -> bool) -> Here {
    if away(bits) {
        Here::No
    } else if bits & REPARSE != 0 && bits & SPARSE != 0 && holes() {
        Here::Unsure
    } else {
        Here::Yes
    }
}

/// The attributes as the kernel's CIFS client shows them. It answers from what it knows of a file
/// it just looked at, so right after a look at the name this asks nothing of the other computer.
const SHARE_ATTRIBUTES: &str = "user.cifs.dosattrib";

/// Of a file or folder of a share, by its path, never opening it on the other computer. Marks
/// that are only about how that computer keeps the content (a reparse point, sparse,
/// deduplicated, compressed) are its own business: it gives the content whole.
fn on_share(path: &[u8]) -> Here {
    share_mark(|buf| rustix::fs::lgetxattr(path, SHARE_ATTRIBUTES, buf))
}

fn share_mark(read: impl FnOnce(&mut [u8]) -> Result<usize, Errno>) -> Here {
    let mut raw = [0u8; 4];
    match read(&mut raw) {
        Ok(4) if away(u32::from_le_bytes(raw)) => Here::No,
        Ok(4) => Here::Yes,
        // A test build's shares are plain folders, whose files have a mark only where made up.
        Err(Errno::NODATA | Errno::OPNOTSUPP) if cfg!(feature = "testing") => Here::Yes,
        Ok(_) => Here::Fails(Errno::IO),
        Err(e) => Here::Fails(e),
    }
}

/// Of a name in an open folder of a share; a link is not followed.
pub fn in_share(dir: BorrowedFd<'_>, name: &[u8]) -> Here {
    if fsread::plain_name(name).is_none() {
        return Here::Unsure;
    }
    on_share(
        &[
            format!("/proc/self/fd/{}/", dir.as_raw_fd()).as_bytes(),
            name,
        ]
        .concat(),
    )
}

/// Whether the mark of a file of a share says that the other computer keeps the content its own
/// way (a reparse point: deduplicated, or OneDrive's), and nothing says that it is not there. Only
/// a computer that does give marks says so; the room such a file takes there tells nothing.
pub fn keeps_its_own_way(fd: BorrowedFd<'_>) -> bool {
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let mut raw = [0u8; 4];
    rustix::fs::getxattr(path.as_str(), SHARE_ATTRIBUTES, &mut raw[..]) == Ok(4)
        && u32::from_le_bytes(raw) & REPARSE != 0
        && !away(u32::from_le_bytes(raw))
}

/// Of a folder of a share, or a file opened as a path only.
pub fn of_share(fd: BorrowedFd<'_>) -> Here {
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    share_mark(|buf| rustix::fs::getxattr(path.as_str(), SHARE_ATTRIBUTES, buf))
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
    /// Mac (HFS+): only an empty file is asked whether macOS compressed it.
    Mac,
}

fn ask(fd: BorrowedFd<'_>) -> Ask {
    const NTFS3: u64 = 0x7366_746e;
    const NTFS: u64 = 0x5346_544e;
    const FUSEBLK: u64 = 0x6573_5546;
    const HFSPLUS: u64 = 0x482b;
    match rustix::fs::fstatfs(fd).map(|s| s.f_type as u64) {
        Ok(NTFS3 | NTFS) => Ask::Always,
        Ok(FUSEBLK) => Ask::IfThere,
        Ok(HFSPLUS) => Ask::Mac,
        // A test build reads the marks of made-up files on any file system.
        Ok(_) if cfg!(feature = "testing") => Ask::IfThere,
        Ok(_) => Ask::Never,
        Err(_) => Ask::Always,
    }
}

const ATTRIBUTES: &str = "system.ntfs_attrib";
/// What a Mac writes on a file it keeps compressed: "fpmc", then the kind of compression.
const MAC_PACKED: &str = "com.apple.decmpfs";
/// The same as the kernel's HFS+ driver names it.
const HFS_PACKED: &str = "osx.com.apple.decmpfs";
/// A made-up empty file with this one is read as one of an HFS+ drive that has that attribute.
#[cfg(feature = "testing")]
const TEST_PACKED: &str = "user.tidydrive_test_decmpfs";
#[cfg(feature = "testing")]
const TEST_ATTRIBUTES: &str = "user.tidydrive_test_ntfs";
/// A made-up file with this one is read as a file of a Mac (APFS) drive.
#[cfg(feature = "testing")]
const TEST_MAC: &str = "user.tidydrive_test_mac";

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
        Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::NOSYS) if ask == Ask::IfThere => mac(read),
        _ => Here::Unsure,
    }
}

/// A Mac (APFS) drive is read through a program that gives zeros, without an error, for files of
/// one kind of compression (5: the content is kept elsewhere). It unpacks 3 and 4 (zlib), 7 and 8
/// (LZVN); any other, such as LZFSE (11, 12), is an error when it is read (libfsapfs 20240429,
/// libfsapfs_compressed_data_handle.c). Said before, so that the person learns why.
fn mac(read: impl Fn(&str, &mut [u8]) -> Result<usize, Errno>) -> Here {
    let mut raw = [0u8; 4096];
    match read(MAC_PACKED, &mut raw) {
        Ok(n) if n >= 8 && raw[..4] == *b"fpmc" => {
            match u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) {
                3 | 4 | 7 | 8 => Here::Yes,
                5 => Here::Unsure,
                _ => Here::Packed,
            }
        }
        // Longer than the buffer: the content itself, so not kind 5.
        Ok(_) | Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::NOSYS | Errno::RANGE) => Here::Yes,
        Err(_) => Here::Unsure,
    }
}

/// Whether an empty file of an HFS+ drive has the attribute. A drive without a list of
/// attributes says "not supported" for each file: it has none.
fn hfs(empty: bool, read: impl Fn(&str, &mut [u8]) -> Result<usize, Errno>) -> Here {
    if !empty {
        return Here::Yes;
    }
    match read(HFS_PACKED, &mut []) {
        Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::NOSYS) => Here::Yes,
        Ok(_) | Err(Errno::RANGE) => Here::Packed,
        Err(_) => Here::Unsure,
    }
}

fn is_empty(st: &Result<rustix::fs::Stat, Errno>) -> bool {
    st.as_ref().is_ok_and(|st| {
        st.st_size == 0
            && rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::RegularFile
    })
}

fn has_holes(st: Result<rustix::fs::Stat, Errno>) -> bool {
    st.map_or(true, |st| st.st_blocks.saturating_mul(512) < st.st_size)
}

/// Of an open file or folder.
pub fn of_open(fd: impl AsFd) -> Here {
    let fd = fd.as_fd();
    #[cfg(feature = "testing")]
    if rustix::fs::fgetxattr(fd, TEST_PACKED, &mut [0u8; 8][..]).is_ok() {
        return Here::Packed;
    }
    match ask(fd) {
        Ask::Never => Here::Yes,
        Ask::Mac => hfs(is_empty(&rustix::fs::fstat(fd)), |name, buf| {
            rustix::fs::fgetxattr(fd, name, buf)
        }),
        how => judge(
            how,
            |name, buf| rustix::fs::fgetxattr(fd, name, buf),
            || has_holes(rustix::fs::fstat(fd)),
        ),
    }
}

/// Refuses an open file of a drive whose content is not there: by its mark, and where no mark can
/// say it, one that reads as nothing but zeros (`E_UNSURE`). Such a file is read until its first
/// byte that is not a zero, at most `most` bytes.
pub fn open_or_refused(fd: impl AsFd, most: u64) -> Result<(), Errno> {
    let fd = fd.as_fd();
    of_open(fd).or_refused()?;
    if !matches!(ask(fd), Ask::Never | Ask::Mac) && no_mark_says_it(fd) && zeros_only(fd, most)? {
        return Err(E_UNSURE);
    }
    Ok(())
}

/// A file of a Mac (APFS) drive: iCloud's files that are not on it have a flag that the program
/// which reads such drives does not know. And a file with the one Windows attribute of two
/// meanings (`RECALL_ON_OPEN`).
fn no_mark_says_it(fd: BorrowedFd<'_>) -> bool {
    let mut raw = [0u8; 4];
    #[cfg(feature = "testing")]
    if rustix::fs::fgetxattr(fd, TEST_MAC, &mut raw).is_ok() {
        return true;
    } else if rustix::fs::fgetxattr(fd, TEST_ATTRIBUTES, &mut raw) == Ok(4) {
        return u32::from_le_bytes(raw) & RECALL_ON_OPEN != 0;
    }
    match rustix::fs::fgetxattr(fd, ATTRIBUTES, &mut raw) {
        Ok(4) => u32::from_le_bytes(raw) & RECALL_ON_OPEN != 0,
        _ => rustix::fs::fstat(fd).is_ok_and(|st| {
            let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
            mac_mount(&table, st.st_dev)
        }),
    }
}

/// Whether the mount of this device number is one of the Mac reader's: the helper gives those the
/// source "apfs@/dev/..." or "apfs<number>@/dev/..." (`apfs_source`). One opened by a helper from
/// before that has the program's own name, and may stay open over an update.
fn mac_mount(table: &str, dev: u64) -> bool {
    let number = format!("{}:{}", rustix::fs::major(dev), rustix::fs::minor(dev));
    table
        .lines()
        .filter(|l| l.split(' ').nth(2) == Some(&number))
        .filter_map(|l| l.split_once(" - ")?.1.split(' ').nth(1))
        .any(|source| {
            source == "fsapfsmount"
                || source
                    .strip_prefix("apfs")
                    .and_then(|rest| rest.split_once("@/dev/"))
                    .is_some_and(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn zeros_only(fd: BorrowedFd<'_>, most: u64) -> Result<bool, Errno> {
    let st = rustix::fs::fstat(fd)?;
    if st.st_size == 0
        || rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::RegularFile
    {
        return Ok(false);
    }
    let mut block = vec![0u8; STRETCH as usize];
    let mut at = 0u64;
    while at < most {
        match rustix::io::pread(fd, &mut block[..], at) {
            Ok(0) => break,
            Ok(n) if !only_zeros(&block[..n]) => return Ok(false),
            Ok(n) => at += n as u64,
            Err(Errno::INTR) => {}
            Err(e) => return Err(e),
        }
        // Not at its start: a long read ahead costs less from here.
        block.resize(1024 * 1024, 0);
    }
    Ok(true)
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
        #[cfg(feature = "testing")]
        if rustix::fs::lgetxattr(path.as_slice(), TEST_PACKED, &mut [0u8; 8][..]).is_ok() {
            return Here::Packed;
        }
        if self.ask == Ask::Mac {
            let empty = is_empty(&fsread::stat_name(self.dir, &plain));
            return hfs(empty, |attr, buf| {
                rustix::fs::lgetxattr(path.as_slice(), attr, buf)
            });
        }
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
            (0x0004_1020, false, Here::No),
            // This one alone is also "has extended attributes".
            (0x0004_0020, false, Here::Yes),
            (0x0004_0020, true, Here::Yes),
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
    fn missing_stretches_are_told_from_a_file_that_is_so() {
        let look = |name: &str, bytes: &[u8], room: u64, step: usize| {
            let mut z = Zeros::new(name.as_bytes(), bytes.len() as i64, room, false);
            bytes.chunks(step).for_each(|b| z.saw(b));
            z.end()
        };
        let padded = |stretches: usize| {
            let mut b = vec![7u8; 1_000_000];
            b[65536..65536 * (1 + stretches)].fill(0);
            b
        };
        let mut part = vec![0u8; 1_000_000];
        part[..65536].fill(7);
        for step in [1_000_000, 65536, 9_999] {
            let look = |name, bytes: &[u8], room| look(name, bytes, room, step);
            assert_eq!(look("a.mp4", &part, 65536), Err(E_PART));
            assert_eq!(look("a.MP4", &part, 65536), Err(E_PART));
            // It takes its room: its zeros were written. Or it may be empty inside.
            assert_eq!(look("a.mp4", &part, 1_000_448), Ok(false));
            assert_eq!(look("a.img", &part, 1_000_448), Ok(false));
            assert_eq!(look("a.img", &part, 65536), Ok(true), "kept, and named");
            // Padding: one or two written stretches of zeros in a file that takes all its room.
            assert_eq!(look("a.mp4", &padded(1), 1_000_448), Ok(false));
            assert_eq!(look("a.pdf", &padded(2), 1_000_448), Ok(false));
            assert_eq!(look("a.mp4", &padded(4), 1_000_448), Ok(false));
            // The same stretches take no room: they are not there.
            assert_eq!(look("a.mp4", &padded(1), 1_000_448 - 65536), Err(E_PART));
            assert_eq!(
                look("a.CR3", &padded(4), 1_000_448 - 4 * 65536),
                Err(E_PART)
            );
            // Compressed by the other computer's disk, with content everywhere.
            assert_eq!(look("a.mp4", &[7; 1_000_000], 512), Ok(false));
            assert_eq!(look("a.img", &[0; 100_000], 200_000), Err(E_UNSURE));
            assert_eq!(look("a.txt", &[0; 65536], 512), Err(E_UNSURE));
            assert_eq!(look("a.txt", &[0; 3], 512), Err(E_UNSURE));
            assert_eq!(look("a.txt", &[], 0), Ok(false));
            // Its start is missing: only the block of its last byte takes room.
            let tail = [&[0; 65536][..], &[1]].concat();
            assert_eq!(look("a.jpg", &tail, 4096), Err(E_PART));
            assert_eq!(look("a.jpg", &tail, 69_632), Ok(false), "written zeros");
        }
    }

    /// Review 2, MUST 1: an older Samba rounds the room of each file up to 1 MiB. And S5: a
    /// Windows server that keeps the content apart says next to no room for a whole file.
    #[test]
    fn a_missing_part_shows_through_a_room_that_is_rounded_up() {
        const MIB: usize = 1024 * 1024;
        let look = |name: &str, bytes: &[u8], room: usize, kept_apart: bool| {
            let mut z = Zeros::new(name.as_bytes(), bytes.len() as i64, room as u64, kept_apart);
            bytes.chunks(MIB).for_each(|b| z.saw(b));
            z.end()
        };
        let mut part = vec![0u8; 3_000_000];
        part[..65_536].fill(7);
        assert_eq!(look("a.mp4", &part, MIB, false), Err(E_PART));
        assert_eq!(
            look("a.doc", &part, MIB, false),
            Ok(true),
            "kept, and named"
        );
        // Half of a bigger one is there.
        let mut half = vec![0u8; 20 * MIB];
        half[..10 * MIB + 5].fill(7);
        assert_eq!(look("a.mp4", &half, 11 * MIB, false), Err(E_PART));
        // Whole ones, with written zeros, on the same server.
        assert_eq!(look("a.mp4", &part, 3 * MIB, false), Ok(false));
        assert_eq!(look("a.mp4", &half, 20 * MIB, false), Ok(false));
        // Known not to be seen: under 1 MiB, all its room is rounded up.
        assert_eq!(look("a.mp4", &part[..900_000], MIB, false), Ok(false));
        assert_eq!(look("a.mp4", &part, 0, true), Ok(true), "kept, and named");
        assert_eq!(look("a.mp4", &[0; 90_000], 0, true), Err(E_UNSURE));
    }

    #[test]
    fn a_share_is_believed_only_when_it_says_the_attributes() {
        let bits = |b: u32| {
            share_mark(move |buf| {
                buf.copy_from_slice(&b.to_le_bytes());
                Ok(4)
            })
        };
        for away in [0x1020, 0x0040_1620, 0x0004_0420, 0x0004_1020, 0x0040_0010] {
            assert_eq!(bits(away), Here::No, "{away:#x}");
        }
        // Plain, kept on that computer, deduplicated there, compressed, sparse, with extended
        // attributes.
        for there in [0x20, 0x0420, 0x0620, 0x0820, 0x0220, 0x80, 0x0004_0020] {
            assert_eq!(bits(there), Here::Yes, "{there:#x}");
        }
        assert_eq!(share_mark(|_| Ok(2)), Here::Fails(Errno::IO));
        // Why a mark cannot be read is kept: a share that went away is not "no permission".
        use fsread::ReadError as R;
        for (e, want) in [
            (Errno::ACCESS, R::Denied),
            (Errno::PERM, R::Denied),
            (Errno::NOENT, R::Moved),
            (Errno::STALE, R::Moved),
            (Errno::IO, R::Other(5)),
            (Errno::HOSTDOWN, R::Other(112)),
        ] {
            let here = share_mark(|_| Err(e));
            assert_eq!(here, Here::Fails(e));
            assert_eq!(here.or_refused().map_err(R::from), Err(want));
        }
    }

    /// A share answers EREMOTE for a link to another server: that is no word on a file.
    #[test]
    fn our_own_errors_are_no_errors_of_the_kernel() {
        for ours in [E_ONLINE, E_UNSURE, E_PART, E_LOOKED, E_NO_ROOM] {
            assert!((4000..4096).contains(&ours.raw_os_error()));
            assert!(share_words_of(ours.raw_os_error()).is_some());
        }
        assert_eq!(words_of(4005), Some(PACKED_MAC_WORDS));
        for of_the_kernel in 1..600 {
            assert!(words_of(of_the_kernel).is_none() && share_words_of(of_the_kernel).is_none());
        }
    }

    /// HFS+: an empty file with the attribute is not empty. One without it is, and so is every
    /// one of a drive that has no attributes at all.
    #[test]
    fn a_file_macos_compressed_is_not_empty() {
        let says = |answer: Result<usize, Errno>| {
            move |name: &str, _: &mut [u8]| {
                assert_eq!(name, "osx.com.apple.decmpfs");
                answer
            }
        };
        assert_eq!(hfs(true, says(Ok(16))), Here::Packed);
        assert_eq!(hfs(true, says(Err(Errno::RANGE))), Here::Packed);
        assert_eq!(hfs(true, says(Err(Errno::NODATA))), Here::Yes);
        assert_eq!(hfs(true, says(Err(Errno::OPNOTSUPP))), Here::Yes);
        assert_eq!(hfs(true, says(Err(Errno::IO))), Here::Unsure);
        // A file with content is not asked.
        assert_eq!(hfs(false, |_, _| panic!("asked")), Here::Yes);
        assert_eq!(Here::Packed.or_refused(), Err(E_PACKED));
    }

    #[test]
    fn a_mac_drive_is_known_by_its_mount() {
        for (mount, want) in [
            ("fuse apfs@/dev/sdi2 ro,user_id=0", true),
            ("fuse apfs2@/dev/sdi2 ro,user_id=0", true),
            ("fuse fsapfsmount ro,user_id=0", true),
            ("fuse.tidydrive-read reiserfs@/dev/sdi1 ro", false),
            // A Linux drive shown through bindfs.
            ("fuse /run/tidydrive-drives/raw/x ro", false),
            ("fuse apfsx@/dev/sdi2 ro", false),
            ("fuseblk /dev/sdi1 ro", false),
        ] {
            let table = format!(
                "30 1 8:1 / / rw - ext4 /dev/a rw\n\
                 90 60 0:51 / /srv/drives/A ro,nosuid shared:9 - {mount}\n"
            );
            assert_eq!(
                mac_mount(&table, rustix::fs::makedev(0, 51)),
                want,
                "{mount}"
            );
            assert!(!mac_mount(&table, rustix::fs::makedev(0, 52)), "{mount}");
            assert!(!mac_mount(&table, rustix::fs::makedev(8, 1)), "{mount}");
        }
    }

    #[test]
    fn a_word_for_a_preview_of_a_file_that_takes_little_room() {
        assert_eq!(part_note(b"a.mp4", 3_000_000, 65_536), Some(PART_PREVIEW));
        assert_eq!(part_note(b"a.mp4", 3_000_000, 2_900_000), None);
        for other in [&b"a.doc"[..], b"a.psd", b"a.img", b"a"] {
            assert_eq!(
                part_note(other, 3_000_000, 65_536),
                Some(PART_PREVIEW_OTHER)
            );
        }
        assert_eq!(part_note(b"a.jpg", 5_000, 512), None, "a small file");
        // 90 MB of a big video are missing: less than a tenth.
        const GB: i64 = 1_000_000_000;
        assert_eq!(part_note(b"a.mp4", GB, 910_000_000), Some(PART_PREVIEW));
        assert_eq!(part_note(b"a.mp4", GB, 960_000_000), None);
    }

    #[test]
    fn ntfs_that_does_not_say_is_not_readable() {
        let no = |_: &str, _: &mut [u8]| Err(Errno::OPNOTSUPP);
        assert_eq!(judge(Ask::Always, no, || false), Here::Unsure);
        assert_eq!(judge(Ask::IfThere, no, || false), Here::Yes);
        let packed = |kind: u8| {
            move |name: &str, buf: &mut [u8]| {
                if name != MAC_PACKED {
                    return Err(Errno::NODATA);
                }
                buf[..16].copy_from_slice(&[
                    b'f', b'p', b'm', b'c', kind, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0,
                ]);
                Ok(16)
            }
        };
        assert_eq!(judge(Ask::IfThere, packed(5), || false), Here::Unsure);
        for reads in [3, 4, 7, 8] {
            assert_eq!(judge(Ask::IfThere, packed(reads), || false), Here::Yes);
        }
        // LZFSE (11, 12), stored as it is (9, 10), and kinds newer than the reader.
        for refused in [0, 1, 6, 9, 10, 11, 12, 13, 14, 200] {
            assert_eq!(
                judge(Ask::IfThere, packed(refused), || false),
                Here::Packed,
                "{refused}"
            );
        }
        let short = |_: &str, _: &mut [u8]| Ok(2);
        assert_eq!(judge(Ask::Always, short, || false), Here::Unsure);
    }
}
