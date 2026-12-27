//! A tick selection (10 A) as the things of a file action: of the Archive, or of one drive (the
//! same rules: whole things around what was unticked, found on the disk one name at a time).

use super::Action;
use super::plan::{PICK_PART, PICK_SPREAD, PickWire, RefWire, Request};
use super::refs;
use crate::places::{self, Ctx, Place};
use crate::safe::{Engine, Refusal};
use anyhow::Result;

fn refused(text: &str) -> anyhow::Error {
    Refusal::new(text).into()
}

impl Engine {
    /// The things of a tick selection (10 A) for an action that takes whole things: each
    /// ticked thing, found for the person like any Ref. A copy or a rename takes ticked things
    /// of one folder, each whole: an unticked thing inside a ticked folder, or ticks in several
    /// folders, are refused in words. A move keeps the layout (T1b-2, planning AQ 3): the whole
    /// things around what was unticked, and ticks in several folders, each go to the folder of
    /// the same place below the target, made as needed; the second list gives that folder of
    /// each thing, as hex of its path below the target ("" for the target itself), and is empty
    /// when every thing goes straight into the target.
    pub(super) fn things_of_pick(
        &self,
        cx: &Ctx,
        req: &Request,
        pick: &PickWire,
    ) -> Result<(Vec<RefWire>, Vec<String>)> {
        if !req.things.is_empty() {
            return Err(refused("Send the ticks or the things, not both."));
        }
        if pick.include.len() + pick.exclude.len() > refs::MOST_THINGS {
            return Err(refused(crate::drive_copy::pick::TOO_MANY));
        }
        if !matches!(req.action, Action::Move | Action::Rename | Action::Copy) {
            return Err(refused("This action does not take ticks in this version."));
        }
        if pick.include.is_empty() {
            return Err(refused("Nothing is ticked."));
        }
        let base = places::resolve(cx, &pick.base.parse()?, places::Need::See)?;
        if matches!(req.action, Action::Move | Action::Copy) {
            return self.move_pick(cx, &base, pick);
        }
        let mut above: Option<Vec<u8>> = None;
        let mut paths = Vec::new();
        for r in &pick.include {
            let open = places::resolve(cx, &r.parse()?, places::Need::See)?;
            if open.place != base.place || !crate::paths::within(&open.path, &base.path) {
                return Err(refused(
                    "Something ticked is outside the folder of the ticks.",
                ));
            }
            let up = crate::shield::parent(&open.path).to_vec();
            if above.as_ref().is_some_and(|a| *a != up) {
                return Err(refused(PICK_SPREAD));
            }
            above = Some(up);
            paths.push(open.path);
        }
        // A rename of one thing keeps all that is inside it: unticked things there do not count.
        for r in pick.exclude.iter().filter(|_| req.action != Action::Rename) {
            let open = places::resolve(cx, &r.parse()?, places::Need::See)?;
            if paths.iter().any(|p| crate::paths::within(&open.path, p)) {
                return Err(refused(PICK_PART));
            }
        }
        Ok((pick.include.clone(), Vec::new()))
    }

    /// A move of ticks (T1b-2): whole things, each with its folder below the target that keeps
    /// the layout under the folder that holds every ticked thing.
    fn move_pick(
        &self,
        cx: &Ctx,
        base: &places::Open,
        pick: &PickWire,
    ) -> Result<(Vec<RefWire>, Vec<String>)> {
        let mut ups: Vec<Vec<u8>> = Vec::new();
        for r in &pick.include {
            let open = places::resolve(cx, &r.parse()?, places::Need::See)?;
            if open.place != base.place || !crate::paths::within(&open.path, &base.path) {
                return Err(refused(
                    "Something ticked is outside the folder of the ticks.",
                ));
            }
            ups.push(crate::shield::parent(&open.path).to_vec());
        }
        // The folder that holds every ticked thing: the layout is kept below it.
        let mut anchor = ups[0].clone();
        for up in &ups[1..] {
            while !crate::paths::within(up, &anchor) && !anchor.is_empty() {
                anchor = crate::shield::parent(&anchor).to_vec();
            }
        }
        let paths = self.pick_paths(cx, &base.place, pick)?;
        let rel = |p: &[u8]| -> Vec<u8> {
            let up = crate::shield::parent(p);
            if anchor.is_empty() {
                up.to_vec()
            } else {
                up.get(anchor.len() + 1..).unwrap_or_default().to_vec()
            }
        };
        let layout: Vec<Vec<u8>> = paths.iter().map(|p| rel(p)).collect();
        let place = base.place.word();
        let wires = paths
            .iter()
            .map(|p| super::undo::rel_at(&place, p))
            .collect();
        if layout.iter().all(|l| l.is_empty()) {
            return Ok((wires, Vec::new()));
        }
        Ok((wires, layout.iter().map(hex::encode).collect()))
    }
}

impl Engine {
    /// Ticks on part of a folder, for a delete (planning X(2): refused in 3b, lifted with the
    /// delete job in T1b-1; a delete needs no new folders, so it is only many things in one
    /// batch), in the Archive or on one drive (`drive_delete`). Each ticked thing goes whole where nothing inside it was unticked; a ticked
    /// folder with unticked things inside goes as the whole things around them, found on the
    /// disk one name at a time (never following a link); a thing ticked again inside an
    /// unticked one goes. What is left is an ordinary list of things for `things_body`, so every
    /// rule of a delete holds for each of them.
    pub(crate) fn delete_pick(
        &self,
        conn: &rusqlite::Connection,
        who: &crate::safe::Who,
        things: &[RefWire],
        pick: &PickWire,
    ) -> Result<Vec<RefWire>> {
        if !things.is_empty() {
            return Err(refused("Send the ticks or the things, not both."));
        }
        if pick.include.len() + pick.exclude.len() > refs::MOST_THINGS {
            return Err(refused(crate::drive_copy::pick::TOO_MANY));
        }
        if pick.include.is_empty() {
            return Err(refused("Nothing is ticked."));
        }
        let (seen, root_id) = self.seen_for(conn, who)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let base = pick.base.parse()?;
        let out = self.pick_paths(&cx, base.place(), pick)?;
        let place = base.place().word();
        Ok(out.iter().map(|p| super::undo::rel_at(&place, p)).collect())
    }

    /// The whole things of a tick selection, found on the disk one name at a time (planning
    /// X(2) for a delete; T1b-2 for a move or a copy that keeps the layout): each ticked thing
    /// whole where nothing inside it was unticked; a ticked folder with unticked things inside
    /// as the whole things around them; a thing ticked again inside an unticked one. Our own
    /// names are never taken. `within`: the one place of the ticks, the Archive or a drive. The
    /// paths, in the order found.
    pub(super) fn pick_paths(
        &self,
        cx: &Ctx,
        within: &Place,
        pick: &PickWire,
    ) -> Result<Vec<Vec<u8>>> {
        use std::collections::{HashMap, HashSet};
        // Every tick and untick by its path in its place.
        let mut marks: HashMap<Vec<u8>, bool> = HashMap::new();
        let mut spelled = Spelled::default();
        for (list, on) in [(&pick.include, true), (&pick.exclude, false)] {
            for r in list {
                let r = r.parse()?;
                // A share is refused before anything is read there (MUST a).
                if matches!(r.place(), Place::Share(_)) {
                    return Err(refused(crate::shares::NO_CHANGE));
                }
                one_place(within, r.place())?;
                let open = places::resolve(cx, &r, places::Need::See)?;
                if open.path.is_empty() {
                    return Err(refused(refs::TOP));
                }
                if matches!(within, Place::Drive(_)) {
                    spelled.check(&open.names, |up| names_of(cx, within, up))?;
                }
                marks.insert(open.path, on);
            }
        }
        // A mark that says what the mark above it says already changes nothing: a thing ticked
        // inside a ticked folder goes with the folder, whole.
        let redundant: Vec<Vec<u8>> = marks
            .iter()
            .filter(|(p, on)| {
                let mut at = crate::shield::parent(p).to_vec();
                loop {
                    if let Some(above) = marks.get(&at) {
                        return above == *on;
                    }
                    if at.is_empty() {
                        return !**on;
                    }
                    at = crate::shield::parent(&at).to_vec();
                }
            })
            .map(|(p, _)| p.clone())
            .collect();
        for p in redundant {
            marks.remove(&p);
        }
        // Every folder that has a mark below it: only those are opened.
        let mut above: HashSet<Vec<u8>> = HashSet::new();
        for p in marks.keys() {
            let mut at = crate::shield::parent(p).to_vec();
            while !at.is_empty() {
                if !above.insert(at.clone()) {
                    break;
                }
                at = crate::shield::parent(&at).to_vec();
            }
        }
        let mut out: Vec<Vec<u8>> = Vec::new();
        let mut tops: Vec<(&Vec<u8>, bool)> = marks
            .iter()
            .filter(|(p, _)| {
                let mut at = crate::shield::parent(p).to_vec();
                while !at.is_empty() {
                    if marks.contains_key(&at) {
                        return false;
                    }
                    at = crate::shield::parent(&at).to_vec();
                }
                true
            })
            .map(|(p, on)| (p, *on))
            .collect();
        tops.sort();
        let mut stack: Vec<(Vec<u8>, bool)> = tops
            .into_iter()
            .map(|(p, on)| (p.clone(), on))
            .rev()
            .collect();
        while let Some((path, on)) = stack.pop() {
            if !above.contains(&path) {
                if on {
                    // What a person did not tick themselves and may not see (T10).
                    if *within == Place::Archive && cx.seen.hidden_for_me(&path) {
                        return Err(super::guard::settings_hold());
                    }
                    out.push(path);
                    if out.len() > refs::MOST_THINGS {
                        return Err(refused(crate::drive_copy::pick::TOO_MANY));
                    }
                }
                continue;
            }
            // Something below was ticked or unticked: what is inside goes or stays one by one.
            let mut names = match within {
                Place::Archive => self.names_in_archive(&path)?,
                _ => names_of(cx, within, &path)?,
            };
            names.sort();
            for name in names.into_iter().rev() {
                if places::ours(&name) {
                    continue;
                }
                let child = crate::paths::join(&path, &name);
                let sign = marks.get(&child).copied().unwrap_or(on);
                stack.push((child, sign));
            }
        }
        if out.is_empty() {
            return Err(refused(
                "Everything ticked was unticked again inside it, so nothing would go. Nothing was changed.",
            ));
        }
        Ok(out)
    }

    /// The names in a folder of the Archive, opened one name at a time, never through a link.
    fn names_in_archive(&self, path: &[u8]) -> Result<Vec<Vec<u8>>> {
        let unread = |e: rustix::io::Errno| {
            refused(&format!(
                "{} cannot be read ({e}).",
                crate::safe::lossy(path)
            ))
        };
        let found = crate::safe::verify::find(&self.root()?, path).map_err(unread)?;
        if found.stat.kind != crate::safe::disk::Kind::Folder {
            return Err(refused(PICK_PART));
        }
        let dir = found.parent.open(&found.name).map_err(unread)?;
        dir.names().map_err(unread)
    }
}

/// Every tick and untick is of one place, the Archive or one drive; else refused in words.
fn one_place(within: &Place, of: &Place) -> Result<()> {
    match (within, of) {
        (Place::DriveBin(_), _) | (_, Place::DriveBin(_)) => {
            Err(refused(super::drive_delete::IN_DRIVE_BIN))
        }
        (Place::Archive, Place::Archive) => Ok(()),
        (Place::Drive(a), Place::Drive(b)) if a == b => Ok(()),
        (Place::Drive(_), Place::Drive(_)) => Err(refused(
            "Choose things of one drive at a time. Nothing was changed.",
        )),
        (Place::Drive(_), Place::Archive) | (Place::Archive, Place::Drive(_)) => Err(refused(
            "Choose things of the Archive or of one drive, not both. Nothing was changed.",
        )),
        _ => Err(refused(
            "This works only on things in the Archive and on drives. Nothing was changed.",
        )),
    }
}

/// The names in a folder of a drive, as the drive holds it now: opened one name at a time from
/// the drive's top, never through a link and never onto another device (`places::resolve`).
fn names_of(cx: &Ctx, place: &Place, path: &[u8]) -> Result<Vec<Vec<u8>>> {
    let r = super::undo::rel_at(&place.word(), path).parse()?;
    match places::resolve(cx, &r, places::Need::See)?.thing {
        places::Thing::Folder(dir) => dir.names().map_err(|e| {
            refused(&format!(
                "{} cannot be read ({e}).",
                crate::safe::lossy(path)
            ))
        }),
        places::Thing::File(_) => Err(refused(PICK_PART)),
    }
}

/// The names of each folder on the way to a mark on a drive, read once.
///
/// A drive's format answers to a name in any capitals, but the marks are matched to the names in
/// the folders letter by letter: an untick written in other capitals would be found, then never
/// heard, and what was unticked would go. So each name of a mark must be the drive's own.
#[derive(Default)]
struct Spelled(std::collections::HashMap<Vec<u8>, std::collections::HashSet<Vec<u8>>>);

impl Spelled {
    fn check(
        &mut self,
        names: &[Vec<u8>],
        read: impl Fn(&[u8]) -> Result<Vec<Vec<u8>>>,
    ) -> Result<()> {
        let mut up: Vec<u8> = Vec::new();
        for name in names {
            if !self.0.contains_key(&up) {
                self.0.insert(up.clone(), read(&up)?.into_iter().collect());
            }
            if !self.0[&up].contains(name) {
                return Err(refused(&format!(
                    "{} is written in other letters on the drive. Open the folder again and tick it there. Nothing was changed.",
                    crate::safe::lossy(&names.join(&b'/'))
                )));
            }
            up = crate::paths::join(&up, name);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drive's format answers to a name in any capitals; a mark is taken only in the drive's
    /// own letters, in its folders too, and each folder is read once.
    #[test]
    fn a_mark_in_other_capitals_is_refused() {
        let reads = std::cell::Cell::new(0);
        let read = |up: &[u8]| -> Result<Vec<Vec<u8>>> {
            reads.set(reads.get() + 1);
            Ok(match up {
                b"" => vec![b"Work".to_vec()],
                b"Work" => vec![b"a.txt".to_vec(), b"b.txt".to_vec()],
                _ => panic!("not a folder of the test"),
            })
        };
        let names =
            |p: &str| -> Vec<Vec<u8>> { p.split('/').map(|n| n.as_bytes().to_vec()).collect() };
        let mut s = Spelled::default();
        s.check(&names("Work/a.txt"), read).unwrap();
        s.check(&names("Work/b.txt"), read).unwrap();
        assert_eq!(reads.get(), 2);
        for other in ["Work/A.TXT", "WORK/a.txt"] {
            let e = s.check(&names(other), read).unwrap_err().to_string();
            assert!(e.contains(other) && e.contains("other letters"), "{e}");
        }
    }
}
