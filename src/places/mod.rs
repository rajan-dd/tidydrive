//! Places: the Archive, each plugged-in drive, each Windows share and the Safe Bin, and how the browser names a
//! thing in one of them. The browser sends a place and an index id, or a place and the hex of a
//! path below the place's top; only this module turns that into an open folder or file, one
//! name at a time from the place's own top, never through a symlink and never out of the place.
//! It only reads: listing, opening to show, and the rules of who may look where.

use crate::access::Seen;
use crate::config::Config;
use crate::db::{self, Paths};
use crate::drives::{self, ArchivePaths};
use crate::fsread::{self, Kind, ReadError};
use crate::safe::Refusal;
use crate::scan::walk::SAFE_BIN;
use crate::web_safe::Access;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::cmp::Ordering;

/// At most this many rows in one listing.
pub const MOST_ROWS: usize = 500;
/// A folder with more names than this is not listed live.
pub const MOST_NAMES: usize = 200_000;
/// A path from the browser is at most this many bytes.
pub const MOST_PATH: usize = 4096;
/// One name is at most this many bytes.
pub const MOST_NAME: usize = 255;
/// The tree asks each of this many folders whether it holds folders; later ones say "maybe".
const MOST_PROBED: usize = 500;
/// The tree reads at most this many names of a folder to know whether it holds folders.
const PROBE_NAMES: usize = 2000;

pub const LINK: &str = "This is a shortcut (link). TidyDrive does not follow links.";
pub const ODD_THING: &str = "TidyDrive does not open this kind of thing.";
pub const OTHER_DISK: &str = "This is on another disk, so it is not shown here.";
pub const NOT_HERE: &str = "This is not there any more. It may have been moved or renamed.";
pub const TOO_MANY: &str = "Too many to show here.";
pub const UNREADABLE: &str = "It cannot be read now. If it is on a drive, was the drive unplugged?";
pub const VIEWERS: &str = "Only the owner and family can open drives. You can see their names.";

/// The routes of this module, each checked by `query_allows` before its handler runs.
pub const ROUTES: [&str; 4] = [
    "/api/places",
    "/api/place/list",
    "/api/place/tree",
    "/api/view",
];

/// Where things are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Archive,
    /// One part of a USB drive, by its key (`drives::part_key`, the file system's UUID).
    Drive(String),
    /// The Archive's Safe Bin, as a place to look into.
    Bin,
    /// A drive's own Safe Bin.
    DriveBin(String),
    /// A Windows share of another computer, by its key (`shares::key_of`): a place to look at
    /// and copy from, never to change (file 18 section 3).
    Share(String),
}

fn key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Place {
    /// "archive", "bin", "drive:<key>", "bin:<key>" or "share:<key>".
    pub fn parse(word: &str) -> Option<Place> {
        match word {
            "archive" => Some(Place::Archive),
            "bin" => Some(Place::Bin),
            _ => {
                if let Some(key) = word.strip_prefix("drive:") {
                    key_ok(key).then(|| Place::Drive(key.to_string()))
                } else if let Some(key) = word.strip_prefix("bin:") {
                    key_ok(key).then(|| Place::DriveBin(key.to_string()))
                } else if let Some(key) = word.strip_prefix("share:") {
                    crate::shares::key_ok(key).then(|| Place::Share(key.to_string()))
                } else {
                    None
                }
            }
        }
    }

    pub fn word(&self) -> String {
        match self {
            Place::Archive => "archive".into(),
            Place::Bin => "bin".into(),
            Place::Drive(key) => format!("drive:{key}"),
            Place::DriveBin(key) => format!("bin:{key}"),
            Place::Share(key) => format!("share:{key}"),
        }
    }

    /// On a drive, or in a drive's Safe Bin.
    pub fn on_drive(&self) -> bool {
        matches!(self, Place::Drive(_) | Place::DriveBin(_))
    }

    /// A drive's key (its file system's UUID). Never a share's: a share key is never taken
    /// for a drive key anywhere (ruling BT.2.11).
    pub fn key(&self) -> Option<&str> {
        match self {
            Place::Drive(key) | Place::DriveBin(key) => Some(key),
            _ => None,
        }
    }

    /// The key a stream of this place is counted and cut by: a drive's key, or "share:<key>"
    /// for a share (so Disconnect and a time-out reach every stream of that share, and a share
    /// can never stand for a drive in the stream table).
    pub fn stream_key(&self) -> Option<String> {
        match self {
            Place::Drive(key) | Place::DriveBin(key) => Some(key.clone()),
            Place::Share(_) => Some(self.word()),
            _ => None,
        }
    }
}

/// The file systems that Windows makes: their names follow Windows rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinFs {
    Vfat,
    Exfat,
    Ntfs,
}

/// The kind of file system a place is on. On a Unix one, device and inode numbers say which
/// file is which and a name is any bytes but "/" and NUL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsKind {
    Unix,
    Windows(WinFs),
    /// The Archive: a Unix file system that is also opened from Windows over the share, so a
    /// name typed for it follows the Windows rules too, and must be plain text with no marks
    /// that turn the direction of writing (ruling N2).
    Archive,
}

impl FsKind {
    /// From the drive helper's `fstype`.
    pub fn of_fstype(fstype: &str) -> FsKind {
        match fstype.to_ascii_lowercase().as_str() {
            "vfat" | "fat" | "fat12" | "fat16" | "fat32" | "msdos" => FsKind::Windows(WinFs::Vfat),
            "exfat" => FsKind::Windows(WinFs::Exfat),
            "ntfs" | "ntfs3" | "ntfs-3g" => FsKind::Windows(WinFs::Ntfs),
            _ => FsKind::Unix,
        }
    }
    pub fn windows(self) -> bool {
        matches!(self, FsKind::Windows(_))
    }
    /// Whether a typed name must also be one Windows can use.
    fn windows_names(self) -> bool {
        matches!(self, FsKind::Windows(_) | FsKind::Archive)
    }
}

/// How the browser names a thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    /// An Archive file or folder by its index id ("f12", "d34"; "d0" is the top).
    Id { place: Place, file: bool, id: i64 },
    /// A path below the place's top, already split into checked names; none is the top.
    Rel { place: Place, names: Vec<Vec<u8>> },
    /// Inside an item of a Safe Bin: its batch and number, and a path below the item.
    Binned {
        place: Place,
        batch: String,
        n: u32,
        names: Vec<Vec<u8>>,
    },
}

impl Ref {
    pub fn place(&self) -> &Place {
        match self {
            Ref::Id { place, .. } | Ref::Rel { place, .. } | Ref::Binned { place, .. } => place,
        }
    }

    /// From the parts of a request: `place` and one of `id`, `rel`, or `batch` with `n`.
    pub fn from_parts(
        place: &str,
        id: Option<&str>,
        rel: Option<&str>,
        batch: Option<&str>,
        n: Option<u32>,
    ) -> Result<Ref, Refusal> {
        let place = Place::parse(place).ok_or_else(|| Refusal::new("There is no such place."))?;
        let names = names_from_hex(rel.unwrap_or(""))?;
        match (id, batch, n) {
            (Some(id), None, None) => {
                if place != Place::Archive || rel.is_some() {
                    return Err(Refusal::new("Only the Archive names things by number."));
                }
                let (file, number) = match id.split_at_checked(1) {
                    Some(("f", n)) => (true, n),
                    Some(("d", n)) => (false, n),
                    _ => return Err(Refusal::new("There is no such file or folder.")),
                };
                let id = number
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 0 && !number.starts_with('+'))
                    .ok_or_else(|| Refusal::new("There is no such file or folder."))?;
                Ok(Ref::Id { place, file, id })
            }
            (None, Some(batch), Some(n)) => {
                if !matches!(place, Place::Bin | Place::DriveBin(_)) {
                    return Err(Refusal::new(
                        "Only the Safe Bin has items to open this way.",
                    ));
                }
                Ok(Ref::Binned {
                    place,
                    batch: batch.to_string(),
                    n,
                    names,
                })
            }
            (None, None, None) => Ok(Ref::Rel { place, names }),
            _ => Err(Refusal::new(
                "Name a file by its number, its path, or its Safe Bin item.",
            )),
        }
    }
}

/// What `resolve` opened.
pub enum Thing {
    Folder(fsread::Folder),
    File(fsread::View),
}

/// A thing found and opened in its place, with what the rest of the program needs to know.
pub struct Open {
    pub place: Place,
    /// The names from the place's top (for a Safe Bin item: from the item).
    pub names: Vec<Vec<u8>>,
    /// The path as a person sees it, below the place's top.
    pub shown: String,
    /// The path in the Archive the access rules were checked on (a binned item: its old path).
    pub path: Vec<u8>,
    pub fs_kind: FsKind,
    /// The place takes changes now: a writable Archive, a drive with changes allowed.
    pub writable: bool,
    /// The device of the place's top.
    pub dev: i64,
    pub key: Option<String>,
    pub thing: Thing,
    /// For an Archive file by id: its size, modified time and inode in the index.
    pub indexed: Option<(i64, i64, i64)>,
}

/// What `resolve` needs to know of the person and the program.
pub struct Ctx<'a> {
    pub conn: &'a Connection,
    pub config: &'a Config,
    pub root_id: i64,
    pub seen: &'a Seen,
}

/// The words of a refusal, or the error as text.
pub fn refusal_text(e: &anyhow::Error) -> String {
    e.downcast_ref::<Refusal>()
        .map(|r| r.text.clone())
        .unwrap_or_else(|| e.to_string())
}

pub(crate) fn refused(text: &str) -> anyhow::Error {
    Refusal::new(text).into()
}

pub(crate) fn not_allowed(text: &str) -> anyhow::Error {
    Refusal::not_allowed(text).into()
}

mod list;
mod names;
mod resolve;
mod roles;
pub use list::*;
pub use names::*;
pub use resolve::*;
pub use roles::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_words_both_ways() {
        for word in [
            "archive",
            "bin",
            "drive:7e57d71e",
            "bin:7e57d71e",
            "share:0123456789abcdef",
        ] {
            assert_eq!(Place::parse(word).unwrap().word(), word);
        }
        for bad in [
            "",
            "Archive",
            "drive:",
            "drive:../x",
            "drive:a/b",
            "bin:a b",
            "usb:1",
            "share:",
            "share:7e57d71e",
            "share:0123456789ABCDEF",
            "share:../0123456789abc",
        ] {
            assert_eq!(Place::parse(bad), None, "{bad}");
        }
        assert_eq!(Place::parse(&format!("drive:{}", "a".repeat(65))), None);
    }

    /// Planning BT.2 ruling 11 (after the merge on T8): a share's key is never a drive's. Its
    /// word never parses as a drive or a drive's Safe Bin, `key()` (what every drive arm of T8
    /// takes) is None for it, and its stream key carries "share:", so no drive key can equal it.
    #[test]
    fn a_share_key_is_never_a_drive_key() {
        let share = Place::parse("share:0123456789abcdef").unwrap();
        assert_eq!(share, Place::Share("0123456789abcdef".into()));
        assert_eq!(share.key(), None);
        assert!(!share.on_drive());
        assert_eq!(
            share.stream_key().as_deref(),
            Some("share:0123456789abcdef")
        );
        for word in ["drive:share:0123456789abcdef", "bin:share:0123456789abcdef"] {
            assert_eq!(Place::parse(word), None, "{word}");
        }
        // The same 16 hex as a drive's key is a drive (looked up among the helper's drives,
        // never among its shares), and its keys carry no "share:".
        let drive = Place::parse("drive:0123456789abcdef").unwrap();
        assert_eq!(drive.key(), Some("0123456789abcdef"));
        assert_eq!(drive.stream_key().as_deref(), Some("0123456789abcdef"));
        assert_ne!(drive.stream_key(), share.stream_key());
    }

    #[test]
    fn orders_keep_names_together_and_reverse() {
        let o = Order::parse("size", "1").unwrap().unwrap();
        assert_eq!(o.cmp((b"a", 1, 0), (b"b", 2, 0)), Ordering::Greater);
        let o = Order::parse("name", "").unwrap().unwrap();
        assert_eq!(o.cmp((b"B", 0, 0), (b"a", 0, 0)), Ordering::Greater);
        assert_eq!(o.cmp((b"a", 0, 0), (b"B", 0, 0)), Ordering::Less);
        assert_eq!(Order::parse("", "1").unwrap(), None);
        assert!(Order::parse("owner", "").is_err());
    }
}
