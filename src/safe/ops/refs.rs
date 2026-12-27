//! Naming things for an action (03 section 3, 04 E "Common first steps"): every Ref the browser
//! sent is found and checked for this person by `places::resolve`, with the need the action has
//! on it, and then opened again for writing through disk.rs, where it must still be the very
//! thing that was found. Nothing here decides access itself: the Archive's rule for changes is
//! `Seen::may_change`, reached through `resolve` with `Need::Change`.

use super::Action;
use crate::places::{self, Ctx, MOST_NAME, Need, Open, Place, Ref, Thing};
use crate::safe::disk::{Folder, Kind, Stat};
use crate::safe::{Engine, Refusal};
use anyhow::Result;

/// At most this many things in one Plan (04 E).
pub const MOST_THINGS: usize = 10_000;

pub const TOP: &str = "The top of a place cannot be renamed, moved or deleted.";
pub const PICK_FOLDER: &str = "Pick a folder to put it in.";
pub const TWICE: &str = "The same thing is chosen twice.";
pub const CHANGED: &str =
    "This changed while TidyDrive looked at it. Nothing was done; please try again.";
pub const NOT_THIS_VERSION: &str = "Only the Archive and drives can be changed in this version.";

/// What an action needs of each chosen thing and of its target (04 E): a change for the things
/// a move, rename or delete takes away; only a look for what a copy reads; a write into every
/// target.
pub fn needs(action: Action) -> (Option<Need>, Option<Need>) {
    match action {
        Action::Copy => (Some(Need::See), Some(Need::Into)),
        Action::Move => (Some(Need::Change), Some(Need::Into)),
        Action::Delete | Action::Rename | Action::RenameMany => (Some(Need::Change), None),
        Action::NewFolder | Action::NewFile | Action::Upload => (None, Some(Need::Into)),
    }
}

/// Everything an action names, found and checked.
pub struct Found {
    pub things: Vec<Open>,
    pub to: Option<Open>,
}

/// Finds the things and the target of an action for the person in `cx`, each with the need the
/// action has (`needs`), and refuses what no action may do: too many or too few things, a
/// target missing or not a folder, the same thing twice, and the top of a place as a thing to
/// rename, move or delete (03 section 4 rule 9; TidyDrive's own names are refused by `resolve`).
pub fn resolve_for(cx: &Ctx, action: Action, things: &[Ref], to: Option<&Ref>) -> Result<Found> {
    resolve_with(cx, needs(action), action, things, to)
}

/// `resolve_for`, for an Undo (`back`) that puts things back below a folder that holds them all
/// (`layout`, the folder of each below it): nothing goes into that folder itself, so it may be one
/// the person only sees, and the folder of each thing is asked instead (T10).
pub fn resolve_back(
    cx: &Ctx,
    action: Action,
    things: &[Ref],
    to: Option<&Ref>,
    back: bool,
    layout: &[Vec<u8>],
) -> Result<Found> {
    if !back || action != Action::Move || layout.is_empty() || cx.seen.is_owner() {
        return resolve_for(cx, action, things, to);
    }
    let (thing_need, _) = needs(action);
    let found = resolve_with(cx, (thing_need, Some(Need::See)), action, things, to)?;
    if let Some(to) = &found.to
        && !(to.place == Place::Archive
            && (layout.iter())
                .all(|rel| cx.seen.may_write_into(&crate::paths::join(&to.path, rel))))
    {
        return Err(Refusal::not_allowed(places::ONLY_YOURS).into());
    }
    Ok(found)
}

fn resolve_with(
    cx: &Ctx,
    (thing_need, to_need): (Option<Need>, Option<Need>),
    action: Action,
    things: &[Ref],
    to: Option<&Ref>,
) -> Result<Found> {
    match (thing_need, things.len()) {
        (None, 0) => {}
        (None, _) => return Err(refused("This action takes no chosen things.")),
        (Some(_), 0) => return Err(refused("Choose something first.")),
        (Some(_), n) if n > MOST_THINGS => {
            return Err(refused(&format!(
                "At most {} can be chosen at once.",
                crate::safe::count(MOST_THINGS as i64, "thing", "things")
            )));
        }
        (Some(_), n) if action == Action::Rename && n != 1 => {
            return Err(refused("Rename one thing at a time."));
        }
        _ => {}
    }
    let to = match (to_need, to) {
        (Some(need), Some(r)) => {
            let open = places::resolve(cx, r, need)?;
            if !matches!(open.thing, Thing::Folder(_)) {
                return Err(refused(PICK_FOLDER));
            }
            Some(open)
        }
        (Some(_), None) => return Err(refused(PICK_FOLDER)),
        (None, Some(_)) => return Err(refused("This action has no target folder.")),
        (None, None) => None,
    };
    let mut found: Vec<Open> = Vec::with_capacity(things.len());
    if let Some(need) = thing_need {
        // By place, the paths chosen so far: each check below reads a set, not the list.
        let mut seen: Vec<(Place, std::collections::HashSet<Vec<u8>>)> = Vec::new();
        for r in things {
            let mut open = places::resolve(cx, r, need)?;
            // Of a chosen file only the facts are asked from here on.
            if let Thing::File(file) = &mut open.thing {
                file.close();
            }
            if need == Need::Change && open.names.is_empty() {
                return Err(refused(TOP));
            }
            let at = match seen.iter().position(|(p, _)| *p == open.place) {
                Some(i) => i,
                None => {
                    seen.push((open.place.clone(), Default::default()));
                    seen.len() - 1
                }
            };
            if !seen[at].1.insert(open.path.clone()) {
                return Err(refused(TWICE));
            }
            found.push(open);
        }
    }
    // A thing inside another chosen thing (safety review 3a SHOULD 4): the outer one would
    // take it along, and the inner one would then be pulled out of it. Found by walking up each
    // path's own names against the chosen ones of its place (a set, no pairs).
    let mut by_place: Vec<(Place, std::collections::HashSet<Vec<u8>>)> = Vec::new();
    for f in &found {
        match by_place.iter_mut().find(|(p, _)| *p == f.place) {
            Some((_, set)) => {
                set.insert(f.path.clone());
            }
            None => by_place.push((f.place.clone(), [f.path.clone()].into_iter().collect())),
        }
    }
    for a in &found {
        if a.names.is_empty() {
            continue;
        }
        let Some((_, set)) = by_place.iter().find(|(p, _)| *p == a.place) else {
            continue;
        };
        // The top of a place ("") is never the outer one, as before.
        if crate::paths::below_one_of(&a.path, set) {
            let mut p: &[u8] = &a.path;
            let outer = loop {
                match p.iter().rposition(|b| *b == b'/') {
                    Some(cut) => {
                        p = &p[..cut];
                        if set.contains(p) {
                            break p.to_vec();
                        }
                    }
                    None => break Vec::new(),
                }
            };
            return Err(refused(&format!(
                "{} is inside {}, which is chosen too. Choose one of them.",
                said(&a.path),
                said(&outer)
            )));
        }
    }
    // A file that is online only is refused by `resolve`; a folder that holds one is refused
    // here, as it would go with it (drive safety update). A copy leaves such files out by name.
    if matches!(action, Action::Move | Action::Delete) {
        for f in found.iter().filter(|f| matches!(f.place, Place::Drive(_))) {
            let Thing::Folder(dir) = &f.thing else {
                continue;
            };
            if let Some((here, path)) = crate::online::first_in(dir, f.dev) {
                let at = crate::paths::join(&f.path, &path);
                return Err(refused(&if here == crate::online::Here::No {
                    format!(
                        "{} is online only, not on this drive, so {} cannot be moved or deleted as a whole. Nothing was changed.",
                        said(&at),
                        said(&f.path)
                    )
                } else {
                    format!(
                        "TidyDrive cannot tell whether what is in {} is on this drive, so {} cannot be moved or deleted as a whole. Nothing was changed.",
                        said(&at),
                        said(&f.path)
                    )
                }));
            }
        }
    }
    Ok(Found { things: found, to })
}

/// A thing to change, opened through disk.rs: the folder it is in and its name there, or, for
/// the top of a place (a target only), the top itself.
pub struct ToChange {
    /// The folder the thing is in; for the top of a place, the top.
    pub parent: Folder,
    /// The thing's name in `parent`; empty for the top.
    pub name: Vec<u8>,
    pub stat: Stat,
}

impl ToChange {
    /// The thing itself, as a folder to write into (a target).
    pub fn folder(&self) -> Result<Folder> {
        if self.name.is_empty() {
            return self.parent.open_self().map_err(changed);
        }
        self.parent.open(&self.name).map_err(changed)
    }
}

/// Opens a thing `resolve` found, again, through disk.rs, one name at a time from the place's
/// own top and never through a link. It must be the very thing that was found (same device
/// and inode, and still a folder or a file as it was), or nothing is done.
pub fn open_to_change(engine: &Engine, open: &Open) -> Result<ToChange> {
    // The Archive, and a drive whose lock the caller holds (T8). Never a Safe Bin.
    if !matches!(open.place, Place::Archive | Place::Drive(_)) {
        return Err(refused(NOT_THIS_VERSION));
    }
    let spot = engine.spot(&open.place)?;
    if spot.dev != open.dev {
        return Err(refused(CHANGED));
    }
    let (want_kind, want) = match &open.thing {
        Thing::Folder(f) => (Kind::Folder, f.facts().map_err(|_| refused(CHANGED))?),
        Thing::File(v) => (Kind::File, v.facts),
    };
    let (parent, name, stat) = match open.names.split_last() {
        None => {
            let stat = spot.root.stat_self().map_err(changed)?;
            (spot.root, Vec::new(), stat)
        }
        Some((last, above)) => {
            if last.len() > MOST_NAME {
                return Err(refused(CHANGED));
            }
            let parent = spot.root.open_names(above).map_err(changed)?;
            let stat = parent.stat(last).map_err(changed)?;
            (parent, last.clone(), stat)
        }
    };
    if stat.kind != want_kind || stat.dev != want.dev || stat.ino != want.ino {
        return Err(refused(CHANGED));
    }
    Ok(ToChange { parent, name, stat })
}

/// A path as the words show it: "Photos > Trip 2019".
pub fn said(path: &[u8]) -> String {
    crate::shield::folder_word(path).replace('/', " > ")
}

fn changed(_: rustix::io::Errno) -> anyhow::Error {
    refused(CHANGED)
}

fn refused(text: &str) -> anyhow::Error {
    Refusal::new(text).into()
}
