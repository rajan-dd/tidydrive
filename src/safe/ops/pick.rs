//! A tick selection (10 A) as the things of a file action.

use super::Action;
use super::plan::{PICK_PART, PICK_SPREAD, PickWire, RefWire, Request};
use super::refs;
use crate::places::{self, Ctx};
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
        let paths = self.pick_paths(cx, pick)?;
        let rel = |p: &[u8]| -> Vec<u8> {
            let up = crate::shield::parent(p);
            if anchor.is_empty() {
                up.to_vec()
            } else {
                up.get(anchor.len() + 1..).unwrap_or_default().to_vec()
            }
        };
        let layout: Vec<Vec<u8>> = paths.iter().map(|p| rel(p)).collect();
        let wires = paths
            .iter()
            .map(|p| RefWire {
                place: "archive".into(),
                id: None,
                rel: Some(hex::encode(p)),
                batch: None,
                n: None,
            })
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
    /// batch). Each ticked thing goes whole where nothing inside it was unticked; a ticked
    /// folder with unticked things inside goes as the whole things around them, found on the
    /// disk one name at a time (never following a link); a thing ticked again inside an
    /// unticked one goes. What is left is an ordinary list of things for `things_body`, so every
    /// rule of a delete holds for each of them.
    pub(crate) fn delete_pick(
        &self,
        conn: &rusqlite::Connection,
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
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let out = self.pick_paths(&cx, pick)?;
        Ok(out
            .into_iter()
            .map(|p| RefWire {
                place: "archive".into(),
                id: None,
                rel: Some(hex::encode(p)),
                batch: None,
                n: None,
            })
            .collect())
    }

    /// The whole things of a tick selection, found on the disk one name at a time (planning
    /// X(2) for a delete; T1b-2 for a move or a copy that keeps the layout): each ticked thing
    /// whole where nothing inside it was unticked; a ticked folder with unticked things inside
    /// as the whole things around them; a thing ticked again inside an unticked one. Our own
    /// names are never taken. The paths, in the order found.
    pub(super) fn pick_paths(&self, cx: &Ctx, pick: &PickWire) -> Result<Vec<Vec<u8>>> {
        use std::collections::{HashMap, HashSet};
        // Every tick and untick by its path in the Archive.
        let mut marks: HashMap<Vec<u8>, bool> = HashMap::new();
        for (list, on) in [(&pick.include, true), (&pick.exclude, false)] {
            for r in list {
                let open = places::resolve(cx, &r.parse()?, places::Need::See)?;
                if open.place != places::Place::Archive {
                    return Err(refused(super::things::ON_A_DRIVE));
                }
                if open.path.is_empty() {
                    return Err(refused(refs::TOP));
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
        let root = self.root()?;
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
                    out.push(path);
                    if out.len() > refs::MOST_THINGS {
                        return Err(refused(crate::drive_copy::pick::TOO_MANY));
                    }
                }
                continue;
            }
            // Something below was ticked or unticked: what is inside goes or stays one by one.
            let found = crate::safe::verify::find(&root, &path).map_err(|e| {
                refused(&format!(
                    "{} cannot be read ({e}).",
                    crate::safe::lossy(&path)
                ))
            })?;
            if found.stat.kind != crate::safe::disk::Kind::Folder {
                return Err(refused(super::plan::PICK_PART));
            }
            let dir = found.parent.open(&found.name).map_err(|e| {
                refused(&format!(
                    "{} cannot be read ({e}).",
                    crate::safe::lossy(&path)
                ))
            })?;
            let mut names = dir.names().map_err(|e| {
                refused(&format!(
                    "{} cannot be read ({e}).",
                    crate::safe::lossy(&path)
                ))
            })?;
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
}
