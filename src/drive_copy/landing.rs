//! Copy to Archive, where files may land: one rule for the target and for every file that
//! arrives below it, asked when the Plan is made, again when Copy is pressed, again when the
//! job starts, and for each file as it arrives (08 "must refuse outright", ruling N1). It
//! follows the person who planned the copy as they are at that moment, so a folder protected,
//! left alone, hidden or taken away in between is caught.
//!
//! Ruling Q(a): a backup must be whole. The rule guards only what is in the Archive already:
//! nothing arrives inside an existing protected or left-alone folder, nor below a hidden prefix
//! the person may not use. Folders the copy makes itself take their files, also when a
//! leave-alone *name* rule would match them (a drive's .git). Which folders those are is
//! written down with the copy as it makes them (path, device, inode; ruling Q(f) term 2), so it
//! holds after a restart too; any other folder found in the Archive, also inside the default
//! target, counts as there before (ruling Q(g)). What is kept out is named in not-copied.csv
//! with the reason.

use super::*;
use crate::shield::{Shield, folder_word, upwards};
use std::cell::RefCell;

/// The rules of one copy, loaded once.
pub(super) struct Landing<'a> {
    seen: &'a Seen,
    shield: Shield,
    /// The place for drives ("Drives"), where the dated folder is made.
    drives: Vec<u8>,
    root: Folder,
    /// The folders this copy made, written down with it (path, device, inode): they are its
    /// own, also after a restart (3a must-fix a, ruling Q(f) term 2 and Q(g)). Any other
    /// folder found in the Archive counts as there before the copy.
    made: HashMap<Vec<u8>, (i64, i64)>,
    /// The folder the person picked, for the words of ruling Q(f).
    picked: Option<Vec<u8>>,
    /// Whether a folder was in the Archive before the copy came to it: answered from the disk
    /// the first time a path is asked about, before the copy makes anything there, and kept.
    existed: RefCell<HashMap<Vec<u8>, bool>>,
}

/// The words for a folder a person cannot copy into.
fn not_there(text: impl std::convert::Into<String>) -> anyhow::Error {
    Refusal::not_allowed(text).into()
}

impl<'a> Landing<'a> {
    pub(super) fn load(conn: &Connection, engine: &Engine, seen: &'a Seen) -> Result<Landing<'a>> {
        Ok(Landing {
            seen,
            shield: Shield::load(conn, &engine.config.root)?,
            drives: engine
                .config
                .drives
                .folder
                .trim_matches('/')
                .as_bytes()
                .to_vec(),
            root: engine.root()?,
            made: HashMap::new(),
            picked: None,
            existed: RefCell::new(HashMap::new()),
        })
    }

    /// The copy goes into this folder the person picked.
    pub(super) fn picked(mut self, target: &[u8]) -> Self {
        self.picked = Some(target.to_vec());
        self
    }

    /// The folders copy `id` made before, from its record (`Maker`). Only one written down
    /// with its device and inode counts: a folder whose making was cut before that is not
    /// known to be the copy's own, so it counts as there before (the safer way).
    pub(super) fn made_by(mut self, conn: &Connection, id: i64) -> Result<Self> {
        let rows: Vec<(Vec<u8>, i64, i64)> = conn
            .prepare(
                "SELECT path,dev,ino FROM drive_copy_folders
                  WHERE copy=?1 AND dev IS NOT NULL AND ino IS NOT NULL",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        self.made = rows.into_iter().map(|(p, d, i)| (p, (d, i))).collect();
        Ok(self)
    }

    /// Whether a folder was in the Archive before the copy came to it. A folder this copy
    /// made, still the very one (same device and inode), was not; any other folder found on
    /// the disk was. Asked of the disk the first time a path is asked about, and kept.
    fn existed(&self, path: &[u8]) -> bool {
        if path.is_empty() {
            return true;
        }
        if let Some(&(dev, ino)) = self.made.get(path) {
            let ours = self
                .root
                .open_names(&split_all(path))
                .and_then(|f| f.stat_self())
                .is_ok_and(|st| (st.dev, st.ino) == (dev, ino));
            if ours {
                return false;
            }
        }
        *self
            .existed
            .borrow_mut()
            .entry(path.to_vec())
            .or_insert_with(|| self.root.open_names(&split_all(path)).is_ok())
    }

    /// The deepest folder at or above `path` that was in the Archive before the copy.
    fn deepest_existing<'p>(&self, path: &'p [u8]) -> &'p [u8] {
        upwards(path).find(|p| self.existed(p)).unwrap_or(b"")
    }

    /// Why something may not arrive in `folder`: a protect or leave-alone mark at or above it,
    /// "files in" on the folder of the Archive it lands in, or a leave-alone rule matching that
    /// existing folder. None when it may.
    fn guarded(&self, folder: &[u8]) -> Option<Guard> {
        let there = self.deepest_existing(folder);
        let protected = self
            .shield
            .all_of(folder)
            .or_else(|| self.shield.files_in(there));
        if let Some(label) = protected {
            return Some(Guard::Protected(label));
        }
        if let Some(label) = self.shield.left_mark(folder) {
            return Some(Guard::Left(label));
        }
        let label = self.shield.left_by_rule(there)?;
        // Ruling Q(f): below the picked folder, a folder left alone by its name may be one this
        // very copy made before a restart; nothing here can tell (that is 3a's record).
        let below_pick = self
            .picked
            .as_deref()
            .is_some_and(|p| crate::paths::within(there, p));
        Some(if below_pick {
            Guard::ByName(label)
        } else {
            Guard::Left(label)
        })
    }

    /// Whether the copy may go into `path`. The owner anywhere; family at or below their own
    /// folders, and in the dated folder below Drives only when they have no folder of their
    /// own (ruling N1: `dated` is that default, never a folder they picked); never below a
    /// hidden prefix for anyone but the owner; never inside a protected or left-alone folder.
    pub(super) fn target(&self, path: &[u8], dated: bool) -> Result<()> {
        let seen = self.seen;
        let family_dated = dated
            && seen.access == crate::web_safe::Access::Family
            && seen.own.is_empty()
            && crate::paths::within(path, &self.drives);
        if !seen.may_decide(path) && !family_dated {
            return Err(not_there(
                "Copy to Archive can only go into your own folders.",
            ));
        }
        if seen.hidden_for_me(path) {
            return Err(not_there("That folder is kept for the owner."));
        }
        if let Some(g) = self.guarded(path) {
            return refuse(format!(
                "{} is protected or left alone ({}). Pick another folder.",
                folder_word(path),
                g.label()
            ));
        }
        Ok(())
    }

    /// Why a file may not arrive at `path` (the target and the file's place on the drive
    /// below it), in plain words for the list of files not copied; None when it may. The flag
    /// is true when it was kept out of a folder below the picked one that is left alone by its
    /// name (ruling Q(f)): a new folder brings it.
    pub(super) fn file(&self, path: &[u8]) -> Option<(String, bool)> {
        if self.seen.hidden_for_me(path) {
            return Some(("it would go into a folder kept for the owner".into(), false));
        }
        let folder = crate::shield::parent(path);
        let guard = self.guarded(folder)?;
        let there = folder_word(self.deepest_existing(folder));
        Some(match guard {
            Guard::Protected(label) => (
                format!("it would go into {there}, which is protected ({label})"),
                false,
            ),
            Guard::Left(label) => (
                format!("it would go into {there}, which is left alone ({label})"),
                false,
            ),
            Guard::ByName(label) => (
                format!(
                    "it would go into {there}, which is left alone because of its name ({label}); a copy into a new folder brings it"
                ),
                true,
            ),
        })
    }
}

/// What keeps a file out of a folder.
enum Guard {
    Protected(String),
    Left(String),
    /// A leave-alone name rule on a folder below the picked one (ruling Q(f)).
    ByName(String),
}

impl Guard {
    fn label(&self) -> &str {
        match self {
            Guard::Protected(l) | Guard::Left(l) | Guard::ByName(l) => l,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_safe::Access;

    fn family(own: &[&str]) -> Seen {
        let own: Vec<Vec<u8>> = own.iter().map(|o| o.as_bytes().to_vec()).collect();
        Seen {
            scope: crate::rollup::scope_from(&own, &[]),
            who: Who::Family {
                id: 7,
                name: "Asha".into(),
                folders: own.clone(),
            },
            access: Access::Family,
            own,
            shared: Vec::new(),
            hidden: vec![vec!["kids".into(), "asha".into(), "private".into()]],
        }
    }

    fn landing(seen: &Seen) -> Landing<'_> {
        Landing {
            seen,
            shield: Shield::default(),
            drives: b"Drives".to_vec(),
            root: Folder::open_path(std::path::Path::new("/")).unwrap(),
            made: HashMap::new(),
            picked: None,
            existed: RefCell::new(HashMap::new()),
        }
    }

    /// Ruling N1: the fixed Drives folder is a family member's only when they have no folder
    /// of their own, and only as the default, never picked.
    #[test]
    fn the_drives_folder_is_family_s_only_without_a_folder_of_their_own() {
        let none = family(&[]);
        let l = landing(&none);
        assert!(l.target(b"Drives/Cam/2026-12-11", true).is_ok());
        assert!(l.target(b"Drives/Cam/2026-12-11", false).is_err());
        assert!(l.target(b"Photos", true).is_err());
        let one = family(&["Kids/Asha"]);
        let l = landing(&one);
        assert!(l.target(b"Drives/Cam/2026-12-11", true).is_err());
        assert!(l.target(b"Kids/Asha/From Cam 2026-12-11", true).is_ok());
        assert!(l.target(b"Kids/Asha", false).is_ok());
        assert!(l.target(b"Kids", false).is_err());
        assert!(l.target(b"", false).is_err());
    }

    #[test]
    fn a_file_below_a_hidden_prefix_is_kept_out_in_any_letter_case() {
        let one = family(&["Kids/Asha"]);
        let l = landing(&one);
        assert!(l.file(b"Kids/Asha/PRIVATE/a.jpg").is_some());
        assert!(l.file(b"Kids/Asha/Private").is_some());
        assert!(l.file(b"Kids/Asha/Privately/a.jpg").is_none());
        assert!(l.file(b"Kids/Asha/a.jpg").is_none());
    }
}
