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

fn keys(path: &[u8]) -> Vec<String> {
    path.split(|b| *b == b'/')
        .filter(|n| !n.is_empty())
        .map(db::name_key)
        .collect()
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
        let k = keys(path);
        !k.is_empty()
            && self
                .hidden
                .iter()
                .any(|h| h.len() >= k.len() && h[..k.len()] == k[..])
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
        if self.holds_hidden(from) {
            return Err(refused(HIDDEN_HELD));
        }
        if self.setting_into_hidden(from, to) {
            return Err(refused(SETTING_INTO_HIDDEN));
        }
        if let Some(f) = self.settings_at_or_below(from).next() {
            return Err(self.held_by_setting(cx, f, "be renamed or moved"));
        }
        self.arrive(cx, Some(from), to)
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

    /// The rules for where a thing arrives (`to`), from `from` (none for a new thing).
    pub fn arrive(&self, cx: &Ctx, from: Option<&[u8]>, to: &[u8]) -> Result<Crossing> {
        if cx.seen.hidden_for_me(to) {
            return Err(refused(KEPT_FOR_OWNER));
        }
        let Some(from) = from else {
            return Ok(Crossing::default());
        };
        let (was, now) = (self.hidden(from), self.hidden(to));
        if was && !now && !cx.seen.who.is_owner() {
            return Err(refused(KEPT_FOR_OWNER));
        }
        Ok(Crossing {
            leaves_hidden: was && !now,
            enters_hidden: !was && now,
        })
    }
}

/// Whether an action changes where things are (the rules above apply).
pub fn applies(action: Action) -> bool {
    matches!(
        action,
        Action::Rename | Action::Move | Action::NewFolder | Action::NewFile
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
