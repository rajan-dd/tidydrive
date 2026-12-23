//! The rules of names (03 section 4.8, rulings N2 and Q(e)): a path from the browser split
//! into checked names, TidyDrive's own names, a name a person types, and THE rule of a free
//! name in a folder.

use super::{FsKind, MOST_NAME, MOST_NAMES, MOST_PATH};
use crate::db;
use crate::fsread;
use crate::safe::Refusal;
use crate::scan::walk::{LEFT_OUT, PART_FILE};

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
    split_names(&bytes).map_err(|fault| {
        Refusal::new(match fault {
            NameFault::Nowhere => "That path leads nowhere TidyDrive may go.",
            NameFault::TooLong => "A name in that path is too long.",
            NameFault::Ours => "That is TidyDrive's own and is not shown.",
        })
    })
}

/// Why a path's names are refused (`split_names`); each caller says it in its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFault {
    /// An empty name, ".", ".." or NUL: the path would leave its place.
    Nowhere,
    /// A name over `MOST_NAME` bytes.
    TooLong,
    /// One of TidyDrive's own names (`ours`).
    Ours,
}

/// THE rule of a path's names, on raw bytes below a place's top (not empty): the one check of
/// `names_from_hex`, and of an Immich item's path (T15, `immich::map`).
pub fn split_names(bytes: &[u8]) -> Result<Vec<Vec<u8>>, NameFault> {
    let mut names = Vec::new();
    for name in bytes.split(|b| *b == b'/') {
        if name.is_empty() || name == b"." || name == b".." || name.contains(&0) {
            return Err(NameFault::Nowhere);
        }
        if name.len() > MOST_NAME {
            return Err(NameFault::TooLong);
        }
        if ours(name) {
            return Err(NameFault::Ours);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::WinFs;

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
}
