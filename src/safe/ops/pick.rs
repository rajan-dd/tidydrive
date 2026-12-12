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
    /// ticked thing, found for the person like any Ref. In this version a move or a rename
    /// takes ticked things of one folder, each whole: an unticked thing inside a ticked folder,
    /// or ticks in several folders (which would need new folders made), are refused in words.
    pub(super) fn things_of_pick(
        &self,
        cx: &Ctx,
        req: &Request,
        pick: &PickWire,
    ) -> Result<Vec<RefWire>> {
        if !req.things.is_empty() {
            return Err(refused("Send the ticks or the things, not both."));
        }
        if pick.include.len() + pick.exclude.len() > refs::MOST_THINGS {
            return Err(refused(crate::drive_copy::pick::TOO_MANY));
        }
        if !matches!(req.action, Action::Move | Action::Rename) {
            return Err(refused("This action does not take ticks in this version."));
        }
        if pick.include.is_empty() {
            return Err(refused("Nothing is ticked."));
        }
        let base = places::resolve(cx, &pick.base.parse()?, places::Need::See)?;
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
        Ok(pick.include.clone())
    }
}
