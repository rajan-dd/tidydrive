//! Paths below the root, as bytes ("Photos/2019/a.jpg"; the top folder is ""), and new names
//! made from old ones. Plain rules with no disk or index, so every part answers the same.

/// `path` is `folder` or inside it. The top folder "" holds only itself here; see `within`.
pub fn at_or_below(path: &[u8], folder: &[u8]) -> bool {
    path == folder || (path.starts_with(folder) && path.get(folder.len()) == Some(&b'/'))
}

/// `path` is inside `folder`, and not `folder` itself.
pub fn below(path: &[u8], folder: &[u8]) -> bool {
    path.len() > folder.len() && path.starts_with(folder) && path[folder.len()] == b'/'
}

/// `path` is `folder` or inside it, where the top folder "" holds everything.
pub fn within(path: &[u8], folder: &[u8]) -> bool {
    folder.is_empty() || at_or_below(path, folder)
}

/// Whether `path` is at or below one of `folders` (`at_or_below` of each), found by walking up
/// its own names, so no list is read through: a delete of 10,000 things asks it of each.
pub fn at_or_below_one_of(path: &[u8], folders: &std::collections::HashSet<Vec<u8>>) -> bool {
    let mut p = path;
    loop {
        if folders.contains(p) {
            return true;
        }
        match p.iter().rposition(|b| *b == b'/') {
            Some(cut) => p = &p[..cut],
            None => return false,
        }
    }
}

/// Whether a folder strictly above `path` is one of `folders` (`below` of each).
pub fn below_one_of(path: &[u8], folders: &std::collections::HashSet<Vec<u8>>) -> bool {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => at_or_below_one_of(&path[..cut], folders),
        None => false,
    }
}

/// What an empty name in a list of folders stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Top {
    /// The top folder, so everything. What the pages count and show with (`access::Seen`).
    Everything,
    /// Nothing. Where a slip would let someone act or find out more: moving and putting back
    /// (`Who::may_touch`), and where a drive file's copy is (`drives::ArchivePaths`).
    Nothing,
}

/// The one rule of "may this person see or touch this path": `path` is at or below one of
/// `folders`. An empty folder name counts as `top` says.
pub fn in_folders<'a>(folders: impl IntoIterator<Item = &'a [u8]>, path: &[u8], top: Top) -> bool {
    folders.into_iter().any(|f| {
        if f.is_empty() {
            top == Top::Everything
        } else {
            at_or_below(path, f)
        }
    })
}

/// `a` and `b` joined with one slash; an empty side gives the other.
pub fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    if a.is_empty() {
        return b.to_vec();
    }
    if b.is_empty() {
        return a.to_vec();
    }
    let mut out = a.to_vec();
    out.push(b'/');
    out.extend_from_slice(b);
    out
}

/// `path` with the folder `from` (or `path` itself) replaced by `to`; None when `path` is not
/// at or below `from`.
pub fn rename_path(path: &[u8], from: &[u8], to: &[u8]) -> Option<Vec<u8>> {
    if path == from {
        return Some(to.to_vec());
    }
    if path.starts_with(from) && path.get(from.len()) == Some(&b'/') {
        let mut out = to.to_vec();
        out.extend_from_slice(&path[from.len()..]);
        return Some(out);
    }
    None
}

/// "photo (tag).jpg": the tag in brackets before the extension. A folder, and a name with no
/// dot after its first letter (".bashrc", "notes"), get it at the end.
pub fn with_tag(name: &[u8], tag: &str, folder: bool) -> Vec<u8> {
    let cut = if folder {
        None
    } else {
        name.iter().rposition(|b| *b == b'.').filter(|at| *at > 0)
    };
    let (stem, ext) = match cut {
        Some(at) => (&name[..at], &name[at..]),
        None => (name, &b""[..]),
    };
    [stem, b" (", tag.as_bytes(), b")", ext].concat()
}

/// The last name of a path: the whole path when it has one name only (code review of group 2,
/// NIT 9; group 3 T7: one helper in place of six).
pub fn last_name(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => &path[cut + 1..],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stage 1 panel (security 2): one rule serves every caller, so the two meanings of an
    /// empty folder name are pinned here, path by path.
    #[test]
    fn in_folders_table() {
        let paths: [&[u8]; 7] = [
            b"",
            b"Kids",
            b"Kids/Asha",
            b"Kids/Asha/x",
            b"Kids/Ashaa",
            b"Shared/x",
            b"Owner/x",
        ];
        let asha: [&[u8]; 1] = [b"Kids/Asha"];
        let with_top: [&[u8]; 2] = [b"", b"Kids/Asha"];
        for p in paths {
            let mine = p == b"Kids/Asha" || p == b"Kids/Asha/x";
            assert_eq!(in_folders(asha, p, Top::Everything), mine, "{p:?}");
            assert_eq!(in_folders(asha, p, Top::Nothing), mine, "{p:?}");
            // "" holds everything only where the pages count and show.
            assert!(in_folders(with_top, p, Top::Everything), "{p:?}");
            assert_eq!(in_folders(with_top, p, Top::Nothing), mine, "{p:?}");
        }
    }
}
