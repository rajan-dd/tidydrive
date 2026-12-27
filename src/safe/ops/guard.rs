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
//!   (`name_allowed`); the owner gets the dialog, which says family will no
//!   longer see it.
//! - T stop-gap: a folder that is, or holds, a person's own folder or a shared folder is never
//!   renamed or moved (the settings name it by path).
//! - T permanent: a person's own folder or a shared folder never gets a name or a destination
//!   below a hidden prefix.

use super::Action;
use super::instant::first_free_in;
use super::refs::said;
use crate::db;
use crate::paths::{join, rename_path, within};
use crate::places::Ctx;
use crate::safe::Refusal;
use crate::safe::disk::{Folder, Kind};
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use std::collections::HashSet;

/// S(i) and T for a delete: the setting would name a folder that is not there any more.
pub const HIDDEN_HELD_BIN: &str = "This folder is hidden from family by a setting (hidden folders), or holds a folder that is. Change the hidden folders setting first; then it can go to the Safe Bin.";
/// The one sentence for anyone but the owner, whatever setting it is (T10): a hidden folder, a
/// person's own folder, a shared folder, a Main folder or one left alone, the thing itself or
/// something in it. Which of them it is, is the owner's to know.
pub const SETTINGS_HOLD: &str = "TidyDrive's settings name this folder, or something inside it, so only the owner can copy, rename, move or delete it.";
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

/// S addition 1: nobody but the owner puts a thing at, or below, a hidden folder. The words are
/// the same whether such a folder is there or not, and do not say why; so they are said before
/// any about a name that is taken.
pub(super) fn name_allowed(seen: &crate::access::Seen, path: &[u8]) -> Result<()> {
    if seen.hidden_for_me(path) {
        return Err(refused(format!(
            "{} cannot be used as a name here. Choose another name.",
            super::instant::quoted(crate::paths::last_name(path))
        )));
    }
    Ok(())
}

/// `name_allowed` for a thing at `from` that would be at `to`, and for everything in it: a
/// folder that would bring something to a hidden place is refused in the words of that name.
pub(super) fn may_land(cx: &Ctx, from: &[u8], to: &[u8]) -> Result<()> {
    name_allowed(cx.seen, to)?;
    if cx.seen.is_owner() || !db::holds_prefix(to, &cx.seen.hidden) {
        return Ok(());
    }
    let root = Folder::open_path(&cx.config.root.path)
        .map_err(|e| anyhow!("cannot open the root folder: {e}"))?;
    // A thing not there any more is said by the check that finds it again.
    let Some(dir) = crate::safe::verify::find(&root, from)
        .ok()
        .filter(|f| f.stat.kind == Kind::Folder)
        .and_then(|f| f.parent.open(&f.name).ok())
    else {
        return Ok(());
    };
    let depth = db::path_keys(to).len();
    for hidden in cx.seen.hidden.iter().filter(|h| h.len() > depth) {
        if db::holds_prefix(to, std::slice::from_ref(hidden))
            && let Some(at) = below_as(&dir, to, &hidden[depth..])?
        {
            name_allowed(cx.seen, &at)?;
        }
    }
    Ok(())
}

/// The first thing below `dir` with these names, one in another (`db::name_key`), as a path
/// below `path`. No link is followed.
fn below_as(dir: &Folder, path: &[u8], names: &[String]) -> Result<Option<Vec<u8>>> {
    let Some((first, rest)) = names.split_first() else {
        return Ok(Some(path.to_vec()));
    };
    let unread = |e| anyhow!("cannot read what would go to {}: {e}", said(path));
    for name in dir.names().map_err(unread)? {
        if db::name_key(&name) != *first {
            continue;
        }
        let at = join(path, &name);
        if rest.is_empty() {
            return Ok(Some(at));
        }
        if dir.stat(&name).map_err(unread)?.kind == Kind::Folder {
            let found = below_as(&dir.open(&name).map_err(unread)?, &at, rest)?;
            if found.is_some() {
                return Ok(found);
            }
        }
    }
    Ok(None)
}

/// The next free name for a thing of a move or a copy (`instant::first_free_in`) that `may` be
/// used there: a number whose name is refused is passed over like one that is taken, there or
/// not, so neither the Plan nor what arrives tells of it.
pub(super) fn free_name(
    taken: &HashSet<String>,
    name: &[u8],
    folder: bool,
    may: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>> {
    let mut free = first_free_in(taken, name, folder)?;
    if free == name || may(&free) {
        return Ok(free);
    }
    let mut taken = taken.clone();
    while !may(&free) {
        taken.insert(db::name_key(&free));
        free = first_free_in(&taken, name, folder)?;
    }
    Ok(free)
}

/// `SETTINGS_HOLD`, as every rule and every action gives it.
pub(super) fn settings_hold() -> anyhow::Error {
    Refusal::not_allowed(SETTINGS_HOLD).into()
}

/// For anyone but the owner: whether a setting names the folder at `path` or something in it, so
/// it does not go to the Safe Bin (`Rules::bin`), by whatever road it was asked.
pub(crate) fn holds_a_setting(
    conn: &Connection,
    who: &crate::safe::Who,
    path: &[u8],
) -> Result<bool> {
    Ok(matches!(who, crate::safe::Who::Family { .. }) && Rules::load(conn)?.settings_hold(path))
}

/// `SETTINGS_HOLD` as the reason that one thing stays.
pub(crate) fn settings_hold_why() -> String {
    SETTINGS_HOLD.trim_end_matches('.').into()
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
        if !owner && self.settings_hold(from) {
            return Err(settings_hold());
        }
        if self.setting_into_hidden(from, to) {
            return Err(refused(SETTING_INTO_HIDDEN));
        }
        self.arrival(cx, Some(from), to, true)
    }

    /// The rules for a thing at `path` that goes to the Safe Bin (a delete, and the Undo of
    /// something made): S(i) and the T stop-gap, as for a rename or a move, since the settings
    /// would name a folder that is not there any more. What goes from a hidden
    /// folder (the owner's only) stays hidden in the Safe Bin by its old path (S addition 2,
    /// `Seen::sees_binned`).
    pub fn bin(&self, cx: &Ctx, path: &[u8]) -> Result<()> {
        if !cx.seen.who.is_owner() && self.settings_hold(path) {
            return Err(settings_hold());
        }
        if self.holds_hidden(path) {
            return Err(refused(HIDDEN_HELD_BIN));
        }
        if let Some(f) = self.settings_at_or_below(path).next() {
            return Err(self.held_by_setting(f));
        }
        // Never reached for a person, whose rights were asked first (`Seen::may_change`).
        if cx.seen.hidden_for_me(path) {
            return Err(settings_hold());
        }
        Ok(())
    }

    /// A setting names the folder, or something in it: a hidden folder, a person's or a shared
    /// one. Asked for anyone but the owner, who gets one answer for all of them.
    fn settings_hold(&self, path: &[u8]) -> bool {
        self.holds_hidden(path) || self.settings_at_or_below(path).next().is_some()
    }

    /// T: the owner's words for a delete of a thing that is, or holds, the person's or shared
    /// folder `f`, which they name. Anyone else gets `SETTINGS_HOLD`.
    fn held_by_setting(&self, f: &[u8]) -> anyhow::Error {
        let whose = self
            .people
            .iter()
            .find(|(_, p)| p.as_slice() == f)
            .map(|(n, _)| n.clone());
        let what = match &whose {
            Some(name) => format!(
                "{}, {name}'s own folder",
                crate::shield::folder_word(f).replace('/', " > ")
            ),
            None => format!(
                "the shared folder {}",
                crate::shield::folder_word(f).replace('/', " > ")
            ),
        };
        refused(format!(
            "This is, or holds, {what}. Change that person's folders, or the shared folders, in People first; then it can go to the Safe Bin."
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
            return Err(settings_hold());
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
        name_allowed(cx.seen, to)?;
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
            return Err(settings_hold());
        }
        may_land(cx, from, to)?;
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
