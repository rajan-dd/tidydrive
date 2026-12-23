//! The Immich "To delete" list (backlog 15, track T15, ROUTE-PLAN-IMMICH.md with planning's
//! rulings). TidyDrive reads one album named "To delete" from Immich 4 with a read-only key,
//! turns each item's `originalPath` into an Archive path, checks each item, and shows the list
//! to the owner; the ready ones go to the normal Delete (Plan dialog, confirm, Undo), unchanged.
//! TidyDrive never changes anything in Immich: its client can only read (`http`), and a key with
//! more than the read permissions is refused. Nothing here is a job, a table, a column, a
//! `settings` row or a config key: the address, Immich's folder and the key live in one private
//! file beside the index (`key`), read fresh at each ask.

pub mod check;
pub mod http;
pub mod key;
pub mod map;
pub mod wire;

use std::time::Duration;

/// The one album TidyDrive reads (section 9: no choice of album in this version).
pub const ALBUM: &str = "To delete";
/// Where Immich sees the Archive, unless the owner enters another folder.
pub const DEFAULT_FOLDER: &str = "/mnt/archive";
/// At most this many items in the album (half of the Delete Plan's 10,000; planning ruling 5).
pub const MOST_ITEMS: i64 = 5_000;
/// Items per search page: the most `MetadataSearchDto.size` allows in v4.0.0.
pub const PAGE: usize = 1_000;
/// Items allowed beyond the album's count (added in Immich during the walk).
pub const EXTRA_ITEMS: usize = 100;
/// One answer's body is at most this many bytes.
pub const MOST_BODY: usize = 32 << 20;
/// Connecting, one request with its whole body, the whole ask.
pub const CONNECT: Duration = Duration::from_secs(5);
pub const REQUEST: Duration = Duration::from_secs(20);
pub const WHOLE: Duration = Duration::from_secs(120);
/// Per-item checks per `with_db` call.
pub const SLICE: usize = 500;
/// Immich's `fileModifiedAt` may differ from the file's time by this much (planning ruling 6).
pub const TIME_SLACK_NS: i64 = 2_000_000_000;
/// The permissions of a read-only key: TidyDrive refuses a key holding anything else.
pub const READ_PERMISSIONS: [&str; 3] = ["album.read", "asset.read", "server.about"];

/// The words of every answer that is not the list (section 6). Fixed: Immich's own message never
/// reaches the page or the log, and neither does the address.
pub mod words {
    pub const NOT_SET_UP: &str = "Enter the Immich address and key first.";
    pub const ADDRESS: &str =
        "Enter the Immich address on your home network, like http://<address>:2283.";
    pub const NO_ANSWER: &str = "Immich did not answer at that address. Is it running?";
    pub const TOO_LONG: &str = "Immich took too long to answer. Try again later.";
    pub const KEY_401: &str =
        "Immich did not accept the key. Make a new one in Immich and enter it here.";
    pub const KEY_403: &str =
        "The key may not read albums or photos. Give it album.read and asset.read.";
    /// Planning ruling 6: an album the key's own user may not read.
    pub const ALBUM_403: &str = "The key may not read the 'To delete' album. In Immich, use the album of the key's own user, or share the album with that user.";
    pub const MORE_RIGHTS: &str = "This key can change things in Immich. Make a key with only album.read and asset.read, and enter that one.";
    pub const NO_ALBUM: &str = "Immich has no album named 'To delete'.";
    /// Planning ruling 5.
    pub const OVER_CAP: &str = "The album has more than 5,000 items. Split it into smaller albums.";
    pub const UNKNOWN: &str = "Immich answered in a way this TidyDrive does not know (it was made for Immich 4.0). Nothing was changed.";
    pub const WHOLE: &str = "Reading the album took too long. Nothing was changed.";
    pub const BUSY: &str = "TidyDrive is already asking Immich. Wait for that answer.";
    pub const KEY_FORM: &str = "That does not look like an Immich key.";
    pub const FOLDER: &str = "Enter the folder where Immich sees the Archive, like /mnt/archive.";
    pub const UNREADABLE: &str =
        "The Immich settings cannot be read. Press Forget Immich and enter them again.";
    pub const NEWER: &str = "The Immich settings were written by a newer TidyDrive. Press Forget Immich and enter them again.";
}

/// The Immich key: printed and logged only as "[key]", never serialised. `expose` is called in
/// two places: writing the settings file, and the request header.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(key: String) -> Secret {
        Secret(key)
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    /// The last 4 characters, which the page shows ("ends ...ab12"). The key is ASCII.
    pub fn end(&self) -> String {
        let n = self.0.len();
        self.0.get(n.saturating_sub(4)..).unwrap_or("").to_string()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[key]")
    }
}

impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[key]")
    }
}

/// A key as Immich makes it is at most 512 printable ASCII characters and at least 16, with no
/// space (Immich's own format is to check; the range is wide on purpose).
pub fn key_form_ok(key: &str) -> bool {
    (16..=512).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic())
}

/// Immich's folder for the Archive: absolute, no "..", "." or empty name, no trailing "/", not
/// "/" itself.
pub fn folder_ok(folder: &str) -> bool {
    folder.len() > 1
        && folder.len() <= crate::places::MOST_PATH
        && folder.starts_with('/')
        && !folder.ends_with('/')
        && folder[1..]
            .split('/')
            .all(|n| !n.is_empty() && n != "." && n != ".." && !n.contains('\0'))
}

/// Why an ask of Immich ended without a list. Each has fixed words; `kind` is all the log gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    NotSetUp,
    Address,
    NoAnswer,
    TooLong,
    /// Immich's version, major and minor.
    Version(u64, u64),
    Key401,
    Key403,
    Album403,
    MoreRights,
    NoAlbum,
    Albums(usize),
    OverCap,
    /// An answer this TidyDrive does not know; the kind word says which.
    Unknown(&'static str),
    Whole,
    Busy,
}

impl Fault {
    pub fn words(&self) -> String {
        match self {
            Fault::NotSetUp => words::NOT_SET_UP.into(),
            Fault::Address => words::ADDRESS.into(),
            Fault::NoAnswer => words::NO_ANSWER.into(),
            Fault::TooLong => words::TOO_LONG.into(),
            Fault::Version(major, minor) => format!(
                "This TidyDrive reads Immich 4. Immich says it is version {major}.{minor}, so the list is not read."
            ),
            Fault::Key401 => words::KEY_401.into(),
            Fault::Key403 => words::KEY_403.into(),
            Fault::Album403 => words::ALBUM_403.into(),
            Fault::MoreRights => words::MORE_RIGHTS.into(),
            Fault::NoAlbum => words::NO_ALBUM.into(),
            Fault::Albums(n) => {
                format!("Immich has {n} albums named 'To delete'. Rename the others in Immich.")
            }
            Fault::OverCap => words::OVER_CAP.into(),
            Fault::Unknown(_) => words::UNKNOWN.into(),
            Fault::Whole => words::WHOLE.into(),
            Fault::Busy => words::BUSY.into(),
        }
    }

    /// A word for the log: never a URL, a header, a body or Immich's own message.
    pub fn kind(&self) -> &'static str {
        match self {
            Fault::NotSetUp => "not set up",
            Fault::Address => "address",
            Fault::NoAnswer => "refused",
            Fault::TooLong => "timeout",
            Fault::Version(..) => "version",
            Fault::Key401 => "status 401",
            Fault::Key403 | Fault::Album403 => "status 403",
            Fault::MoreRights => "key rights",
            Fault::NoAlbum => "no album",
            Fault::Albums(_) => "albums",
            Fault::OverCap => "over the cap",
            Fault::Unknown(kind) => kind,
            Fault::Whole => "whole timeout",
            Fault::Busy => "busy",
        }
    }
}

/// One item of the album, as TidyDrive reads it from an `AssetResponseDto`.
#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    /// `originalPath`; None when Immich did not give it.
    pub path: Option<String>,
    pub name: String,
    pub trashed: bool,
    /// `fileModifiedAt`, in nanoseconds since 1970.
    pub modified_ns: i64,
    /// `exifInfo.fileSizeInByte`, when given.
    pub size: Option<i64>,
    /// It has a motion video (`livePhotoVideoId`), a separate file that stays.
    pub motion: bool,
}

/// The album as found: its id and how many items Immich counts in it.
#[derive(Debug, Clone)]
pub struct Album {
    pub id: String,
    pub count: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_prints_as_a_word() {
        let key = Secret::new("TESTKEY-7E57D71E-not-a-real-key".into());
        assert_eq!(format!("{key:?} {key}"), "[key] [key]");
        assert_eq!(key.end(), "-key");
    }

    #[test]
    fn key_and_folder_forms() {
        assert!(key_form_ok("TESTKEY-7E57D71E-not-a-real-key"));
        assert!(!key_form_ok("short"));
        assert!(!key_form_ok("TESTKEY 7E57D71E not a real key"));
        assert!(!key_form_ok(&"k".repeat(513)));
        assert!(key_form_ok(&"k".repeat(512)));
        assert!(folder_ok("/mnt/archive"));
        for bad in [
            "",
            "/",
            "mnt/archive",
            "/mnt/archive/",
            "/mnt//archive",
            "/mnt/../x",
            "/mnt/./x",
        ] {
            assert!(!folder_ok(bad), "{bad}");
        }
    }
}
