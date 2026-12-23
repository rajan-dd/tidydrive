//! The rules of paths that settings name, for renames and moves (and their Undo), asked when
//! the Plan is made and again under the lock before the first disk step.
//!
//! Planning ruling S (hidden prefixes, handover 12 section S) and T (people's and shared
//! folders, section T):
//! - S(i): a folder that is a hidden prefix, or holds one, is never renamed or moved, by anyone:
//!   the prefix is a path in the config and would no longer match (stop-gap until 3c).
//! - S(ii): taking things out of a hidden folder to where family can see them is the owner's,
//!   always through the dialog, which says family will see them.
//! - S addition 1: anyone but the owner is refused a name or destination below a hidden prefix
//!   ("That name is kept for the owner"); the owner gets the dialog, which says family will no
//!   longer see it.
//! - T stop-gap: a folder that is, or holds, a person's own folder or a shared folder is never
//!   renamed or moved (the settings name it by path).
//! - T permanent: a person's own folder or a shared folder never gets a name or a destination
//!   below a hidden prefix.

use super::Action;
use crate::db;
use crate::paths::{rename_path, within};
use crate::places::Ctx;
use crate::safe::Refusal;
use anyhow::Result;
use rusqlite::Connection;

/// S(i): the words for a folder that is, or holds, a hidden prefix.
pub const HIDDEN_HELD: &str = "This folder is hidden from family by a setting (hidden folders), or holds a folder that is. Change the hidden folders setting first; then it can be renamed or moved.";
/// S(i) and T for a delete: the setting would name a folder that is not there any more.
pub const HIDDEN_HELD_BIN: &str = "This folder is hidden from family by a setting (hidden folders), or holds a folder that is. Change the hidden folders setting first; then it can go to the Safe Bin.";
/// S addition 1.
pub const KEPT_FOR_OWNER: &str = "That name is kept for the owner.";
/// S(ii): the line of a Plan that takes things out of a hidden folder.
pub const LEAVES_HIDDEN: &str =
    "Family and viewers will see it there: it leaves a folder hidden by a setting.";
/// S addition 1, the owner: the line of a Plan that puts things into a hidden folder.
pub const ENTERS_HIDDEN: &str =
    "Family and viewers will no longer see it there: that folder is hidden by a setting.";
/// Said when the rules give another answer under the lock than at the Plan.
/// The exact sentence of planning ruling Z, the one constant for it (design review round 2, NIT D).
pub const CHANGED_SINCE: &str = "Something changed since this was asked. Nothing was changed.";
/// T permanent.
pub const SETTING_INTO_HIDDEN: &str =
    "A person's own folder or a shared folder can never be inside a folder hidden by a setting.";

/// What a rename or move means for the hidden folders: the dialog's lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Crossing {
    pub leaves_hidden: bool,
    pub enters_hidden: bool,
}

/// The paths settings name, read once for a Plan or a run.
pub struct Rules {
    hidden: Vec<Vec<String>>,
    /// People's own folders, with the person's name.
    people: Vec<(String, Vec<u8>)>,
    shared: Vec<Vec<u8>>,
}

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

impl Rules {
    pub fn load(conn: &Connection) -> Result<Rules> {
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT name,folders FROM people")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut people = Vec::new();
        for (name, folders) in rows {
            for f in serde_json::from_str::<Vec<String>>(&folders).unwrap_or_default() {
                let f = f.trim_matches('/');
                if !f.is_empty() {
                    people.push((name.clone(), f.as_bytes().to_vec()));
                }
            }
        }
        Ok(Rules {
            hidden: db::hidden_keys(conn)?,
            people,
            shared: crate::rollup::shared_list(conn)?
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
        })
    }

    /// At or below a hidden prefix, in any letter case.
    pub fn hidden(&self, path: &[u8]) -> bool {
        db::under_prefix(path, &self.hidden)
    }

    /// S(i): the folder is a hidden prefix, or one is inside it.
    pub fn holds_hidden(&self, path: &[u8]) -> bool {
        // Never the root here (it is never renamed or moved); else THE match (db::holds_prefix).
        !db::path_keys(path).is_empty() && db::holds_prefix(path, &self.hidden)
    }

    /// T: the person's own folders and the shared folders at or below `path`.
    fn settings_at_or_below<'a>(&'a self, path: &'a [u8]) -> impl Iterator<Item = &'a [u8]> + 'a {
        self.people
            .iter()
            .map(|(_, f)| f.as_slice())
            .chain(self.shared.iter().map(Vec::as_slice))
            .filter(move |f| !path.is_empty() && within(f, path))
    }

    /// T permanent: no person's own folder and no shared folder would end up below a hidden
    /// prefix if `from` became `to`.
    pub fn setting_into_hidden(&self, from: &[u8], to: &[u8]) -> bool {
        self.settings_at_or_below(from)
            .any(|f| rename_path(f, from, to).is_some_and(|now| self.hidden(&now)))
    }

    /// Every rule for a thing at `from` that would be at `to` (a rename or a move), for this
    /// person: refused in words, or what it means for the hidden folders.
    pub fn take(&self, cx: &Ctx, from: &[u8], to: &[u8]) -> Result<Crossing> {
        // For the owner the hidden folders, people's folders and shared folders follow the
        // rename or move in the same step (planning S item 4, T item 3, T1b-2:
        // `reindex::follow_path`), so the stop-gaps fall away; for anyone else they stand.
        let owner = cx.seen.who.is_owner();
        if !owner && self.holds_hidden(from) {
            return Err(refused(HIDDEN_HELD));
        }
        if self.setting_into_hidden(from, to) {
            return Err(refused(SETTING_INTO_HIDDEN));
        }
        if !owner && let Some(f) = self.settings_at_or_below(from).next() {
            return Err(self.held_by_setting(cx, f, "be renamed or moved"));
        }
        self.arrival(cx, Some(from), to, true)
    }

    /// The rules for a thing at `path` that goes to the Safe Bin (a delete, and the Undo of
    /// something made): S(i) and the T stop-gap, as for a rename or a move, since the settings
    /// would name a folder that is not there any more. The S addition 1 rule needs no word
    /// here: a delete is the owner's, and what goes from a hidden folder stays hidden in the
    /// Safe Bin by its old path (S addition 2, `Seen::sees_binned`).
    pub fn bin(&self, cx: &Ctx, path: &[u8]) -> Result<()> {
        if self.holds_hidden(path) {
            return Err(refused(HIDDEN_HELD_BIN));
        }
        if let Some(f) = self.settings_at_or_below(path).next() {
            return Err(self.held_by_setting(cx, f, "go to the Safe Bin"));
        }
        if cx.seen.hidden_for_me(path) {
            return Err(refused(KEPT_FOR_OWNER));
        }
        Ok(())
    }

    /// T: the words for a thing that is, or holds, the person's or shared folder `f`; the
    /// folder is named only to the owner (ruling T).
    fn held_by_setting(&self, cx: &Ctx, f: &[u8], then: &str) -> anyhow::Error {
        let owner = cx.seen.who.is_owner();
        let whose = self
            .people
            .iter()
            .find(|(_, p)| p.as_slice() == f)
            .map(|(n, _)| n.clone());
        let what = match (&whose, owner) {
            (Some(name), true) => format!(
                "{}, {name}'s own folder",
                crate::shield::folder_word(f).replace('/', " > ")
            ),
            (None, true) => format!(
                "the shared folder {}",
                crate::shield::folder_word(f).replace('/', " > ")
            ),
            _ => "a person's own folder or a shared folder".into(),
        };
        refused(format!(
            "This is, or holds, {what}. Change that person's folders, or the shared folders, in People first; then it can {then}."
        ))
    }

    /// The rules for where a thing arrives (`to`), from `from` (none for a new thing). A thing
    /// that is hidden, or holds a hidden prefix, and arrives where it is not, leaves hidden.
    /// An Archive thing at `from` that arrives on a drive, where family sees everything (T8;
    /// security review round 1 MUST 1). A hidden thing, or a folder that holds a hidden one,
    /// leaves hiding: said, through the dialog, the owner's only. A Move takes the original to
    /// the Archive's Safe Bin afterwards, so what may not go there is refused now, before
    /// anything is copied (`bin`).
    pub fn onto_drive(&self, cx: &Ctx, from: &[u8], moves: bool) -> Result<Crossing> {
        if moves {
            self.bin(cx, from)?;
        }
        let was = self.hidden(from) || self.holds_hidden(from);
        if was && !cx.seen.who.is_owner() {
            return Err(refused(KEPT_FOR_OWNER));
        }
        Ok(Crossing {
            leaves_hidden: was,
            enters_hidden: false,
        })
    }

    pub fn arrive(&self, cx: &Ctx, from: Option<&[u8]>, to: &[u8]) -> Result<Crossing> {
        self.arrival(cx, from, to, false)
    }

    /// `arrive`; `moves`: the thing itself is renamed or moved (not copied), so a hidden folder
    /// it is or holds goes with it when the owner does it.
    fn arrival(&self, cx: &Ctx, from: Option<&[u8]>, to: &[u8], moves: bool) -> Result<Crossing> {
        if cx.seen.hidden_for_me(to) {
            return Err(refused(KEPT_FOR_OWNER));
        }
        let Some(from) = from else {
            return Ok(Crossing::default());
        };
        // A copy of a folder that holds a hidden prefix puts what is hidden in sight too, as a
        // hidden source does (planning AE MUST 2). A rename or move of one never gets here:
        // `take` refuses it first (S(i)).
        // A hidden folder that is moved or renamed by the owner takes its setting with it
        // (S item 4): what is inside stays hidden. Only a thing hidden by a folder above it, and
        // holding none, leaves.
        let renamed_owner = moves && cx.seen.who.is_owner() && self.holds_hidden(from);
        let (was, now) = (
            !renamed_owner && (self.hidden(from) || self.holds_hidden(from)),
            self.hidden(to),
        );
        if was && !now && !cx.seen.who.is_owner() {
            return Err(refused(KEPT_FOR_OWNER));
        }
        Ok(Crossing {
            leaves_hidden: was && !now,
            enters_hidden: !was && now,
        })
    }
}

/// Whether an action changes where things are, or puts copies somewhere (the rules above
/// apply; a copy only to where its copies arrive).
pub fn applies(action: Action) -> bool {
    matches!(
        action,
        Action::Rename
            | Action::RenameMany
            | Action::Move
            | Action::NewFolder
            | Action::NewFile
            | Action::Copy
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            hidden: vec![db::prefix_keys("Owner/Private"), db::prefix_keys("Privé")],
            people: vec![("Asha".into(), b"Kids/Asha".to_vec())],
            shared: vec![b"Shared".to_vec()],
        }
    }

    #[test]
    fn a_hidden_prefix_or_a_folder_above_one_is_held_in_any_letter_case() {
        let r = rules();
        for held in [
            &b"Owner"[..],
            b"Owner/Private",
            b"owner/PRIVATE",
            b"PRIV\xc3\x89",
        ] {
            assert!(r.holds_hidden(held), "{held:?}");
        }
        for free in [&b"Owner/Private/a"[..], b"Kids", b""] {
            assert!(!r.holds_hidden(free), "{free:?}");
        }
    }

    /// Ruling T, the permanent rule: it stands on its own, also when the stop-gap that refuses
    /// any rename or move of a person's folder goes in 3c.
    #[test]
    fn a_persons_folder_or_a_shared_folder_never_goes_below_a_hidden_prefix() {
        let r = rules();
        assert!(r.setting_into_hidden(b"Kids/Asha", b"Owner/Private/Asha"));
        assert!(r.setting_into_hidden(b"Kids", b"owner/private/Kids"));
        assert!(r.setting_into_hidden(b"Shared", "Privé/Shared".as_bytes()));
        assert!(!r.setting_into_hidden(b"Kids/Asha", b"Photos/Asha"));
        assert!(!r.setting_into_hidden(b"Photos", b"Owner/Private/Photos"));
    }
}
