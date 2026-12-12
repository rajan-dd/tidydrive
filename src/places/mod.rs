//! Places: the Archive, each plugged-in drive and the Safe Bin, and how the browser names a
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
use crate::scan::walk::{LEFT_OUT, PART_FILE, SAFE_BIN};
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
}

fn key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Place {
    /// "archive", "bin", "drive:<key>" or "bin:<key>".
    pub fn parse(word: &str) -> Option<Place> {
        match word {
            "archive" => Some(Place::Archive),
            "bin" => Some(Place::Bin),
            _ => {
                if let Some(key) = word.strip_prefix("drive:") {
                    key_ok(key).then(|| Place::Drive(key.to_string()))
                } else if let Some(key) = word.strip_prefix("bin:") {
                    key_ok(key).then(|| Place::DriveBin(key.to_string()))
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
        }
    }

    /// On a drive, or in a drive's Safe Bin.
    pub fn on_drive(&self) -> bool {
        matches!(self, Place::Drive(_) | Place::DriveBin(_))
    }

    pub fn key(&self) -> Option<&str> {
        match self {
            Place::Drive(key) | Place::DriveBin(key) => Some(key),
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

/// A path from the browser, as hex of its raw bytes, split into names. "" is the top. Each name
/// must be a plain one ("", ".", ".." and NUL are refused, so the path cannot leave the place or
/// start from "/"), at most 255 bytes, and never one of TidyDrive's own: the Safe Bin, `.zfs`
/// or a part-file.
pub fn names_from_hex(hex: &str) -> Result<Vec<Vec<u8>>, Refusal> {
    if hex.is_empty() {
        return Ok(Vec::new());
    }
    if !hex.len().is_multiple_of(2) || hex.len() > MOST_PATH * 2 {
        return Err(Refusal::new("That path is not one TidyDrive can read."));
    }
    let bytes =
        hex::decode(hex).map_err(|_| Refusal::new("That path is not one TidyDrive can read."))?;
    let mut names = Vec::new();
    for name in bytes.split(|b| *b == b'/') {
        if name.is_empty() || name == b"." || name == b".." || name.contains(&0) {
            return Err(Refusal::new("That path leads nowhere TidyDrive may go."));
        }
        if name.len() > MOST_NAME {
            return Err(Refusal::new("A name in that path is too long."));
        }
        if ours(name) {
            return Err(Refusal::new("That is TidyDrive's own and is not shown."));
        }
        names.push(name.to_vec());
    }
    Ok(names)
}

/// One of TidyDrive's own names: the Safe Bin folder, `.zfs`, a part-file. Matched in every
/// letter case, on every place, and through Unicode case folding too (an exFAT volume brings its
/// own table, where `ſ` or `ı` can stand for S or I): a name that could be one of ours on some
/// file system is treated as one of ours everywhere.
pub fn ours(name: &[u8]) -> bool {
    let text = String::from_utf8_lossy(name);
    [text.to_lowercase(), text.to_uppercase().to_lowercase()]
        .iter()
        .any(|low| {
            let low = low.as_bytes();
            LEFT_OUT.contains(&low) || low.starts_with(PART_FILE)
        })
}

const WINDOWS_SIGNS: &[u8] = b"\\:*?\"<>|";
const WINDOWS_RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

/// Marks that turn the direction of writing, so a name can look like another (ruling N2).
fn direction_mark(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Whether a new name typed by a person may be given on a file system of this kind (03
/// section 4.8, rulings N2 and Q(e)). Names that are copied keep what they are; this is for
/// typed names only.
pub fn check_name(name: &[u8], fs: FsKind) -> Result<(), Refusal> {
    let no = |text: &str| Err(Refusal::new(text));
    if name.is_empty() || name.len() > MOST_NAME {
        return no("A name must be 1 to 255 bytes long.");
    }
    if name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return no("A name cannot be . or .., or contain / .");
    }
    if ours(name) {
        return no("That name is kept for TidyDrive itself.");
    }
    if name.first() == Some(&b' ') || name.last() == Some(&b' ') {
        return no("A name cannot start or end with a space.");
    }
    if name.iter().any(|b| *b < 0x20 || *b == 0x7f) {
        return no("A name cannot hold control characters.");
    }
    // Every typed name, on every kind of file system (ruling Q(e)): plain text, no control
    // character, no mark that turns the direction of writing.
    {
        let Ok(text) = std::str::from_utf8(name) else {
            return no("A name must be plain text; this one cannot be read as letters.");
        };
        if text.chars().any(|c| c.is_control()) {
            return no("A name cannot hold control characters.");
        }
        if text.chars().any(direction_mark) {
            return no("A name cannot hold marks that change the direction of writing.");
        }
    }
    if fs.windows_names() {
        if name.iter().any(|b| WINDOWS_SIGNS.contains(b)) || name.last() == Some(&b'.') {
            return no(if fs == FsKind::Archive {
                "A name in the Archive cannot contain \\ : * ? \" < > | or end with a dot, as Windows cannot open it."
            } else {
                "A name on this drive cannot contain : ? * and similar signs."
            });
        }
        let base = name.split(|b| *b == b'.').next().unwrap_or(name);
        let base = String::from_utf8_lossy(base).to_ascii_uppercase();
        let numbered = |word: &str| {
            base.strip_prefix(word)
                .is_some_and(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && d != "0")
        };
        if WINDOWS_RESERVED.contains(&base.as_str()) || numbered("COM") || numbered("LPT") {
            return no(if fs == FsKind::Archive {
                "That name is kept for Windows itself, so Windows could not open it."
            } else {
                "That name is kept for Windows itself on this drive."
            });
        }
    }
    Ok(())
}

/// THE rule of a free name (ruling N2; design review 3a #3): which name in `names` takes
/// `name`, the same name or one that differs only in capitals (Windows sees those as one).
/// `except` is the thing's own name (a rename of capitals only). None when it is free.
pub fn taken_by<'a>(names: &'a [Vec<u8>], name: &[u8], except: Option<&[u8]>) -> Option<&'a [u8]> {
    let key = db::name_key(name);
    names
        .iter()
        .filter(|there| Some(there.as_slice()) != except)
        .find(|there| there.as_slice() == name || db::name_key(there) == key)
        .map(Vec::as_slice)
}

/// A name for a rename or a move must be free in its folder, in any capitals; the words quote
/// the name that is there.
pub fn taken_name(names: &[Vec<u8>], name: &[u8], except: Option<&[u8]>) -> Result<(), Refusal> {
    match taken_by(names, name, except) {
        None => Ok(()),
        Some(there) if there == name => Err(Refusal::new(format!(
            "'{}' is there already.",
            db::lossy(there)
        ))),
        Some(there) => Err(Refusal::new(format!(
            "'{}' is there already. Names that differ only in capitals cannot be told apart by Windows.",
            db::lossy(there)
        ))),
    }
}

/// Whether a new name may be made in `dir`: not when something there has that name, nor a
/// name that differs only in capitals (ruling N2; Windows sees those as one name).
pub fn name_is_free(dir: &fsread::Folder, name: &[u8]) -> Result<(), Refusal> {
    let names = dir
        .names_up_to(MOST_NAMES)
        .map_err(|_| Refusal::new("The folder cannot be read now."))?
        .ok_or_else(|| Refusal::new("The folder holds too many names to check the new one."))?;
    let list: Vec<Vec<u8>> = names.iter().map(|(n, _)| n.clone()).collect();
    let Some(there) = taken_by(&list, name, None) else {
        return Ok(());
    };
    let kind = names
        .iter()
        .find(|(n, _)| n.as_slice() == there)
        .and_then(|(_, k)| *k);
    Err(Refusal::new(if there == name {
        match kind {
            Some(fsread::Kind::Folder) => format!(
                "{} is there already. Open it instead of making it as a new folder.",
                db::lossy(name)
            ),
            _ => format!("There is already a file named {} there.", db::lossy(name)),
        }
    } else {
        format!(
            "{} is there already. Names that differ only in capitals cannot be told apart by Windows.",
            db::lossy(there)
        )
    }))
}

/// What a person needs to do there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    See,
    /// Change the thing itself: rename, move or delete it.
    Change,
    /// Write into the folder: a target of a copy or a move, a new folder or file, an upload.
    Into,
}

/// What a route does in a place, for the one role check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// The list of places.
    Places,
    /// A folder's contents or its tree.
    Look,
    /// A file's bytes: preview or download. Since ruling 2a-I it is allowed exactly where Look
    /// is, for every role and place (a unit test pins that); it stays its own word so the
    /// view route's second wall says what it guards, and so a later split is one line.
    View,
    /// Anything that changes the place.
    Change,
}

/// The one role check for places (03 section 10, ruling 12 G). The owner may do everything.
/// Family may look at, preview and download anything in every place, inside what their folders
/// allow; changes on drives stay the owner's. Viewers look at and preview the Archive and its
/// Safe Bin (ruling 2a-I: Safe Bin items are looked at by what the person may see), never
/// change anything; drives are not theirs to look into at all.
pub fn role_allows(access: Access, place: &Place, act: Act) -> bool {
    if act == Act::Places {
        return true;
    }
    match access {
        Access::Owner => true,
        Access::Family => match place {
            Place::Archive => true,
            Place::Drive(_) | Place::Bin | Place::DriveBin(_) => act != Act::Change,
        },
        Access::Viewer { .. } => match place {
            Place::Archive => act != Act::Change,
            Place::Bin => act != Act::Change,
            Place::Drive(_) | Place::DriveBin(_) => false,
        },
    }
}

/// The second wall, in front of the handlers: a route of this module asked for a place the
/// person's role may not use there is refused before it runs. The place comes from the query.
pub fn query_allows(access: Access, path: &str, query: Option<&str>) -> bool {
    let act = match path {
        "/api/place/list" | "/api/place/tree" => Act::Look,
        "/api/view" => Act::View,
        _ => return true,
    };
    // Keys are read as the extractor reads them, %-escapes undone (`pl%61ce` is `place`); a
    // key that cannot be read at all makes the whole query unreadable.
    let mut broken = false;
    let mut places = Vec::new();
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match unescape(k) {
            Some(k) if k == "place" => places.push(unescape(v)),
            Some(_) => {}
            None => broken = true,
        }
    }
    let place = match places.as_slice() {
        [Some(word)] if !broken => Place::parse(word),
        _ => None,
    };
    match place {
        Some(place) => role_allows(access, &place, act),
        // A query the handler would refuse anyway: only the owner gets as far as its words.
        None => access == Access::Owner,
    }
}

/// Undoes the %-escapes of a query value; None when one is broken or not text.
fn unescape(v: &str) -> Option<String> {
    let mut out = Vec::new();
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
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

pub(crate) fn refused(text: &str) -> anyhow::Error {
    Refusal::new(text).into()
}

pub(crate) fn not_allowed(text: &str) -> anyhow::Error {
    Refusal::not_allowed(text).into()
}

mod list;
mod resolve;
pub use list::*;
pub use resolve::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_words_both_ways() {
        for word in ["archive", "bin", "drive:7e57d71e", "bin:7e57d71e"] {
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
        ] {
            assert_eq!(Place::parse(bad), None, "{bad}");
        }
        assert_eq!(Place::parse(&format!("drive:{}", "a".repeat(65))), None);
    }

    #[test]
    fn hostile_paths_are_refused() {
        let hex = |s: &[u8]| hex::encode(s);
        assert_eq!(names_from_hex("").unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(
            names_from_hex(&hex(b"Photos/a.jpg")).unwrap(),
            vec![b"Photos".to_vec(), b"a.jpg".to_vec()]
        );
        // Names are bytes: what is not UTF-8 is fine.
        assert_eq!(names_from_hex("ff").unwrap(), vec![vec![0xff]]);
        for bad in [
            &b".."[..],
            b"Photos/../Other",
            b".",
            b"/etc",
            b"Photos//a",
            b"Photos/",
            b"a\0b",
            b".tidydrive-safebin/x",
            b"Photos/.zfs",
            b".tidydrive-part-f1-2",
        ] {
            assert!(names_from_hex(&hex(bad)).is_err(), "{bad:?}");
        }
        assert!(names_from_hex("abc").is_err(), "odd length");
        assert!(names_from_hex("zz").is_err(), "not hex");
        assert!(
            names_from_hex(&hex(&[b'a'; 256])).is_err(),
            "a name over 255 bytes"
        );
        let long = vec![b"a".repeat(200); 21].join(&b'/');
        assert!(long.len() > MOST_PATH);
        assert!(
            names_from_hex(&hex(&long)).is_err(),
            "a path over 4096 bytes"
        );
    }

    #[test]
    fn new_names_follow_the_rules_of_the_file_system() {
        let unix = FsKind::Unix;
        let win = FsKind::Windows(WinFs::Exfat);
        // Ruling Q(e) (changed in the 2b fix round): a typed name that is not plain text is
        // refused on every file system; [0xff, 0xfe] moved from the names allowed on Unix.
        for ok in [&b"a.jpg"[..], b"Trip 2019", b"CON", b"a:b", b"x."] {
            assert!(check_name(ok, unix).is_ok(), "{ok:?}");
        }
        for fs in [unix, win] {
            assert!(check_name(&[0xff, 0xfe], fs).is_err());
            assert!(check_name("a\u{202E}b".as_bytes(), fs).is_err());
            assert!(check_name("a\u{85}b".as_bytes(), fs).is_err());
        }
        for bad in [
            &b""[..],
            b".",
            b"..",
            b"a/b",
            b"a\0b",
            b" a",
            b"a ",
            b"a\nb",
            b"a\x7fb",
            b".tidydrive-safebin",
            b".zfs",
            b".tidydrive-part-x",
        ] {
            assert!(check_name(bad, unix).is_err(), "{bad:?}");
        }
        assert!(check_name(&[b'a'; 256], unix).is_err());
        for bad in [
            &b"a:b"[..],
            b"a?",
            b"a*",
            b"a\\b",
            b"a|b",
            b"a<b",
            b"\"",
            b"x.",
            b"con",
            b"CON.txt",
            b"Lpt1",
            b"com9.jpg",
            b".TIDYDRIVE-SAFEBIN",
            b".ZFS",
        ] {
            assert!(check_name(bad, win).is_err(), "{bad:?}");
        }
        for ok in [&b"COM0"[..], b"COM10", b"Console", b"a.jpg"] {
            assert!(check_name(ok, win).is_ok(), "{ok:?}");
        }
    }

    /// Ruling N2: a name typed for the Archive follows the Windows rules too, is plain text,
    /// and holds no control character and no mark that turns the direction of writing.
    #[test]
    fn typed_archive_names_follow_the_windows_rules_and_are_plain_text() {
        let archive = FsKind::Archive;
        for ok in [
            &b"a.jpg"[..],
            "Trip 2019".as_bytes(),
            "Ma\u{f1}ana".as_bytes(),
            b"COM0",
        ] {
            assert!(check_name(ok, archive).is_ok(), "{ok:?}");
        }
        for (bad, words) in [
            (&b"con"[..], "kept for Windows"),
            (b"Aux.txt", "kept for Windows"),
            (b"a:b", "Windows cannot open it"),
            (b"a\\b", "Windows cannot open it"),
            (b"x.", "Windows cannot open it"),
            (&[0xff, 0xfe], "plain text"),
            ("a\u{85}b".as_bytes(), "control characters"),
            (b"a\tb", "control characters"),
            ("a\u{61C}b".as_bytes(), "direction of writing"),
            ("a\u{200E}b".as_bytes(), "direction of writing"),
            ("a\u{200F}b".as_bytes(), "direction of writing"),
            ("a\u{202A}b".as_bytes(), "direction of writing"),
            ("a\u{202E}b".as_bytes(), "direction of writing"),
            ("a\u{2066}b".as_bytes(), "direction of writing"),
            ("a\u{2069}b".as_bytes(), "direction of writing"),
            (b".TidyDrive-SafeBin", "kept for TidyDrive"),
        ] {
            let e = check_name(bad, archive).expect_err(&format!("{bad:?}"));
            assert!(e.text.contains(words), "{bad:?}: {}", e.text);
        }
    }

    #[test]
    fn the_role_table() {
        let owner = Access::Owner;
        let family = Access::Family;
        let all = Access::Viewer { everything: true };
        let some = Access::Viewer { everything: false };
        let drive = Place::Drive("7e57d71e".into());
        let drive_bin = Place::DriveBin("7e57d71e".into());
        for p in [&Place::Archive, &drive, &Place::Bin, &drive_bin] {
            for a in [Act::Places, Act::Look, Act::View, Act::Change] {
                assert!(role_allows(owner, p, a));
            }
        }
        for (p, look, view, change) in [
            (&Place::Archive, true, true, true),
            (&drive, true, true, false),
            (&Place::Bin, true, true, false),
            (&drive_bin, true, true, false),
        ] {
            assert_eq!(role_allows(family, p, Act::Look), look);
            assert_eq!(role_allows(family, p, Act::View), view);
            assert_eq!(role_allows(family, p, Act::Change), change);
        }
        for v in [all, some] {
            assert!(role_allows(v, &Place::Archive, Act::Look));
            assert!(role_allows(v, &Place::Archive, Act::View));
            assert!(role_allows(v, &Place::Bin, Act::Look));
            // Ruling 2a-I: a viewer may preview a Safe Bin item it may see, never change one.
            assert!(role_allows(v, &Place::Bin, Act::View));
            assert!(!role_allows(v, &Place::Bin, Act::Change));
            for p in [&drive, &drive_bin] {
                for a in [Act::Look, Act::View, Act::Change] {
                    assert!(!role_allows(v, p, a));
                }
            }
            for p in [&Place::Archive, &Place::Bin] {
                assert!(!role_allows(v, p, Act::Change));
            }
            assert!(role_allows(v, &drive, Act::Places));
        }
    }

    #[test]
    fn view_is_allowed_exactly_where_look_is() {
        let places = [
            Place::Archive,
            Place::Bin,
            Place::Drive("7e57d71e".into()),
            Place::DriveBin("7e57d71e".into()),
        ];
        for a in [
            Access::Owner,
            Access::Family,
            Access::Viewer { everything: true },
            Access::Viewer { everything: false },
        ] {
            for p in &places {
                assert_eq!(role_allows(a, p, Act::View), role_allows(a, p, Act::Look));
            }
        }
    }

    #[test]
    fn the_second_wall_reads_the_place_from_the_query() {
        let viewer = Access::Viewer { everything: true };
        let q = |s: &str| Some(s.to_string());
        let allows = |a, p: &str, s: Option<String>| query_allows(a, p, s.as_deref());
        assert!(allows(viewer, "/api/place/list", q("place=bin")));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("place=drive:7e57d71e")
        ));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("place=drive%3A7e57d71e&rel=")
        ));
        assert!(!allows(
            viewer,
            "/api/place/tree",
            q("rel=&place=drive%3a7e57d71e")
        ));
        assert!(!allows(
            viewer,
            "/api/view",
            q("place=drive:7e57d71e&rel=61")
        ));
        assert!(allows(viewer, "/api/view", q("place=archive&id=f1")));
        assert!(allows(viewer, "/api/view", q("place=bin&batch=b&n=1")));
        // Two places, a broken escape or none at all: only the owner gets to the handler.
        assert!(!allows(
            viewer,
            "/api/view",
            q("place=archive&place=drive:7e57d71e")
        ));
        assert!(!allows(viewer, "/api/view", q("place=%zz")));
        assert!(!allows(viewer, "/api/view", None));
        assert!(!allows(Access::Family, "/api/view", None));
        assert!(allows(Access::Owner, "/api/view", None));
        assert!(allows(
            Access::Family,
            "/api/view",
            q("place=drive:7e57d71e&rel=61")
        ));
        // Keys are %-decoded as the extractor decodes them.
        assert!(!allows(
            viewer,
            "/api/view",
            q("pl%61ce=drive%3A7e57d71e&rel=61")
        ));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("pl%61ce=drive:7e57d71e&place=archive")
        ));
        assert!(!allows(viewer, "/api/view", q("place=archive&%zz=1")));
        assert!(allows(viewer, "/api/view", q("pl%61ce=archive&id=f1")));
        assert!(allows(viewer, "/api/places", None));
        assert!(allows(viewer, "/api/tree/0", None));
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
