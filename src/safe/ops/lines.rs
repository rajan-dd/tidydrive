//! The History line of an instant action (03 section 9): its kind and the detail Undo reads,
//! and the words of an action that stopped part-way.

use super::Action;
use super::instant::{Done, quoted};
use super::kinds::{Detail, UNDONE};
use super::plan::Plan;
use super::refs::said;
use crate::paths::last_name;
use crate::safe::count;
use crate::safe::disk::Kind;
use crate::shield::parent;
use serde_json::{Value, json};

/// The History kind and detail of what an instant action did: its own kind, or `undone` for
/// an Undo, with every thing done (`items`) so Undo can read it.
pub(super) fn line_of(plan: &Plan, done: &[Done], whole: bool) -> (&'static str, Value) {
    match plan.undo_of {
        Some(of) => (
            UNDONE,
            json!({
                "of": of, "action": plan.action, "whole": whole,
                "items": done.iter().map(Done::json).collect::<Vec<_>>(),
            }),
        ),
        None => {
            let from: Vec<Vec<u8>> = done.iter().filter_map(|d| d.from.clone()).collect();
            let to = plan
                .to
                .as_ref()
                .map(|t| t.path_bytes())
                .or_else(|| done.first().map(|d| d.to.clone()));
            let place = plan
                .things
                .first()
                .or(plan.to.as_ref())
                .map_or("archive", |t| t.place.as_str());
            let mut out = detail(plan.action, place, &from, to.as_deref(), done);
            if !whole {
                out["partly"] = json!(true);
            }
            (plan.action.history_kind(), out)
        }
    }
}

/// The words of an action that stopped part-way: what was done, why it stopped, and what can
/// be undone, in true words for each kind (safety review 3a R2-4): an `undone` line has no Undo
/// of its own (the rest is undone from the action's line); a rename or a new thing is one step,
/// done whole.
pub(super) fn part_way(plan: &Plan, who_name: &str, done: &[Done], why: &str) -> (String, String) {
    let n = plan.things.len().max(1);
    let k = done.len();
    let names: Vec<String> = done.iter().map(|d| said(&d.to)).take(5).collect();
    let names = names.join(", ");
    let first = done.first();
    match (plan.undo_of.is_some(), plan.action) {
        (true, action) => {
            let of = if matches!(action, Action::Rename | Action::RenameMany) {
                "rename"
            } else {
                "move"
            };
            if k < n {
                let did = format!("{k} of {} went back", count(n as i64, "thing", "things"));
                (
                    format!(
                        "{who_name} undid part of a {of}: {did} ({names}); then it stopped: {why}. The rest can still be undone from the line of the {of}."
                    ),
                    format!(
                        "{}; then it stopped: {why}. The rest can still be undone from History.",
                        capital(&did)
                    ),
                )
            } else {
                (
                    format!("{who_name} undid a {of}: {names} went back; then it stopped: {why}."),
                    format!("It went back; then it stopped: {why}."),
                )
            }
        }
        (false, Action::Move) => {
            let did = format!("{k} of {} moved", count(n as i64, "thing", "things"));
            (
                format!(
                    "{who_name} moved part of it: {did} ({names}); then it stopped: {why}. What was done can be undone."
                ),
                format!(
                    "{}; then it stopped: {why}. What was done can be undone from History.",
                    capital(&did)
                ),
            )
        }
        (false, Action::RenameMany) => {
            let did = format!("{k} of {} renamed", count(n as i64, "thing", "things"));
            (
                format!(
                    "{who_name} renamed part of them: {did} ({names}); then it stopped: {why}. What was done can be undone."
                ),
                format!(
                    "{}; then it stopped: {why}. What was done can be undone from History.",
                    capital(&did)
                ),
            )
        }
        (false, Action::Rename) => {
            let (old, new, above) = match first {
                Some(d) => (
                    d.from
                        .as_deref()
                        .map(last_name)
                        .unwrap_or_default()
                        .to_vec(),
                    last_name(&d.to).to_vec(),
                    parent(&d.to).to_vec(),
                ),
                None => (Vec::new(), Vec::new(), Vec::new()),
            };
            (
                format!(
                    "{who_name} renamed {} to {} in {}; then it stopped: {why}. It can be undone.",
                    quoted(&old),
                    quoted(&new),
                    said(&above)
                ),
                format!(
                    "Renamed to {}; then it stopped: {why}. It can be undone from History.",
                    quoted(&new)
                ),
            )
        }
        (false, _) => {
            let (what, name, above) = match first {
                Some(d) => (
                    if d.stat.kind == Kind::Folder {
                        "folder"
                    } else {
                        "file"
                    },
                    last_name(&d.to).to_vec(),
                    parent(&d.to).to_vec(),
                ),
                None => ("thing", Vec::new(), Vec::new()),
            };
            (
                format!(
                    "{who_name} made the {what} {} in {}; then it stopped: {why}. It can be undone.",
                    quoted(&name),
                    said(&above)
                ),
                format!(
                    "Made the {what} {}; then it stopped: {why}. It can be undone from History.",
                    quoted(&name)
                ),
            )
        }
    }
}

fn capital(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The detail of an instant action's History line (03 section 9) with what Undo needs: each
/// thing's old and new path, and what it was when the action left it.
fn detail(
    action: Action,
    place: &str,
    from: &[Vec<u8>],
    to: Option<&[u8]>,
    done: &[Done],
) -> Value {
    let files = done.iter().filter(|d| d.stat.kind == Kind::File).count() as i64;
    let bytes = done
        .iter()
        .filter(|d| d.stat.kind == Kind::File)
        .map(|d| d.stat.size)
        .sum();
    let mut out = Detail {
        action,
        job: None,
        place,
        from,
        to,
        files,
        bytes,
    }
    .json();
    out["items"] = Value::Array(done.iter().map(Done::json).collect());
    out
}
