//! From an Immich item's `originalPath` to an Archive path (ROUTE-PLAN-IMMICH section 4, rows 1
//! to 8): a pure function of the items, Immich's folder for the Archive and the hidden prefixes.
//! Names are split and checked by THE rule of names (`places::split_names`), called on the bytes,
//! not copied. It only reads (scripts/check-readonly.sh).

use super::Item;
use crate::places::{MOST_PATH, NameFault, split_names};
use std::collections::HashSet;

/// Why an item is not taken, in rows 1 to 8 of section 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Trashed,
    NoPath,
    Outside,
    Leads,
    TooLong,
    Ours,
    Top,
    Hidden,
    Twice,
}

impl Why {
    pub fn words(self) -> &'static str {
        match self {
            Why::Trashed => "It is in Immich's trash.",
            Why::NoPath => "Immich did not give this item's path.",
            Why::Outside => "This file is not in the Archive (Immich keeps it elsewhere).",
            Why::Leads => "This path leads outside the Archive.",
            Why::TooLong => "A name in this path is too long.",
            Why::Ours => "That is TidyDrive's own; it is never offered for Delete.",
            Why::Top => "This is the top of the Archive.",
            // Planning ruling 1: refused for everyone, the owner too.
            Why::Hidden => {
                "This is in a folder hidden from family. Delete it from the Folders screen if you mean to."
            }
            Why::Twice => "The album lists this file twice.",
        }
    }
}

/// Rows 2 to 6 for one path: below Immich's folder, compared byte for byte with capitals as they
/// are, then split into plain names that are not TidyDrive's own. The answer is the Archive path.
pub fn archive_path(original: Option<&str>, folder: &str) -> Result<Vec<u8>, Why> {
    let original = original.ok_or(Why::NoPath)?;
    let rest = match original.strip_prefix(folder) {
        Some("") | Some("/") => return Err(Why::Top),
        Some(rest) => rest.strip_prefix('/').ok_or(Why::Outside)?,
        None => return Err(Why::Outside),
    };
    if rest.len() > MOST_PATH {
        return Err(Why::TooLong);
    }
    let names = split_names(rest.as_bytes()).map_err(|fault| match fault {
        NameFault::Nowhere => Why::Leads,
        NameFault::TooLong => Why::TooLong,
        NameFault::Ours => Why::Ours,
    })?;
    Ok(names.join(&b'/'))
}

/// Rows 1 to 8 for every item, in order: in Immich's trash, its path (rows 2 to 6), at or below a
/// hidden folder (row 7), the same Archive path twice (row 8, the second one).
pub fn map_all(items: &[Item], folder: &str, hidden: &[Vec<String>]) -> Vec<Result<Vec<u8>, Why>> {
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    items
        .iter()
        .map(|item| {
            if item.trashed {
                return Err(Why::Trashed);
            }
            let path = archive_path(item.path.as_deref(), folder)?;
            if crate::db::under_prefix(&path, hidden) {
                return Err(Why::Hidden);
            }
            if !seen.insert(path.clone()) {
                return Err(Why::Twice);
            }
            Ok(path)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: &str = "/mnt/archive";

    fn item(path: Option<&str>) -> Item {
        Item {
            id: "7e57d71e-0000-4000-8000-000000000001".into(),
            path: path.map(str::to_string),
            name: "a.jpg".into(),
            trashed: false,
            modified_ns: 0,
            size: None,
            motion: false,
        }
    }

    #[test]
    fn map_unit() {
        let at = |p: &str| archive_path(Some(p), F);
        assert_eq!(
            at("/mnt/archive/Photos/Trip 2019/a.jpg"),
            Ok(b"Photos/Trip 2019/a.jpg".to_vec())
        );
        assert_eq!(at("/photos/upload/a.jpg"), Err(Why::Outside));
        assert_eq!(at("/mnt/archivex/a.jpg"), Err(Why::Outside));
        assert_eq!(
            at("/mnt/Archive/a.jpg"),
            Err(Why::Outside),
            "capitals as they are"
        );
        assert_eq!(at("mnt/archive/a.jpg"), Err(Why::Outside));
        assert_eq!(at("/mnt/archive"), Err(Why::Top));
        assert_eq!(at("/mnt/archive/"), Err(Why::Top));
        assert_eq!(at("/mnt/archive//a.jpg"), Err(Why::Leads));
        assert_eq!(at("/mnt/archive/Photos//a.jpg"), Err(Why::Leads));
        assert_eq!(at("/mnt/archive/Photos/"), Err(Why::Leads));
        assert_eq!(at("/mnt/archive/./a.jpg"), Err(Why::Leads));
        assert_eq!(at("/mnt/archive/../a.jpg"), Err(Why::Leads));
        assert_eq!(at("/mnt/archive/Photos/../../etc/a"), Err(Why::Leads));
        assert_eq!(at("/mnt/archive/a\0.jpg"), Err(Why::Leads));
        assert_eq!(
            at(&format!("/mnt/archive/{}", "n".repeat(255))),
            Ok("n".repeat(255).into_bytes())
        );
        assert_eq!(
            at(&format!("/mnt/archive/{}", "n".repeat(256))),
            Err(Why::TooLong)
        );
        let long = format!("/mnt/archive/{}", vec!["n".repeat(200); 21].join("/"));
        assert!(long.len() - F.len() - 1 > 4096);
        assert_eq!(at(&long), Err(Why::TooLong));
        assert_eq!(at("/mnt/archive/.tidydrive-safebin/x"), Err(Why::Ours));
        assert_eq!(at("/mnt/archive/Photos/.ZFS/a.jpg"), Err(Why::Ours));
        assert_eq!(
            at("/mnt/archive/Photos/.tidydrive-part-1-1"),
            Err(Why::Ours)
        );
        assert_eq!(at("/mnt/archive/Photos/.Tidydrive-Safebin"), Err(Why::Ours));
        // A name with other capitals than the disk is still a name: the index decides (row 9).
        assert_eq!(
            at("/mnt/archive/PHOTOS/A.JPG"),
            Ok(b"PHOTOS/A.JPG".to_vec())
        );
        assert_eq!(archive_path(None, F), Err(Why::NoPath));
    }

    #[test]
    fn map_all_rows_in_order() {
        let mut trashed = item(Some("/mnt/archive/a.jpg"));
        trashed.trashed = true;
        let items = vec![
            trashed,
            item(None),
            item(Some("/mnt/archive/Owner/Private/notes.txt")),
            item(Some("/mnt/archive/owner/private/x.txt")),
            item(Some("/mnt/archive/Photos/a.jpg")),
            item(Some("/mnt/archive/Photos/a.jpg")),
        ];
        let hidden = vec![crate::db::prefix_keys("Owner/Private")];
        let out = map_all(&items, F, &hidden);
        assert_eq!(out[0], Err(Why::Trashed));
        assert_eq!(out[1], Err(Why::NoPath));
        assert_eq!(out[2], Err(Why::Hidden));
        assert_eq!(
            out[3],
            Err(Why::Hidden),
            "hidden prefixes match in any letter case"
        );
        assert_eq!(out[4], Ok(b"Photos/a.jpg".to_vec()));
        assert_eq!(out[5], Err(Why::Twice));
    }
}
