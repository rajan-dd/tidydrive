//! The overlap rule of file actions (04 E, design review of the handover #15): where the
//! things of a Plan arrive, and whether a busy job holds any of it. Asked when the Plan is made
//! and again under the lock.

use super::plan::{Plan, said};
use super::{Action, BUSY};
use crate::safe::Engine;
use crate::shield::parent;
use anyhow::Result;
use rusqlite::{Connection, params};

/// Where each thing of a Plan would be after it, with where it was (none for a new thing) and
/// its place: a rename in its own folder, a move or a copy into the target (with its Undo name,
/// or the name a taken one arrives under), a new thing in the target.
pub(super) fn arrivals(plan: &Plan) -> Vec<(Option<Vec<u8>>, Vec<u8>, String)> {
    let name = plan.name.as_deref().and_then(|h| hex::decode(h).ok());
    match plan.action {
        Action::Rename => plan
            .things
            .iter()
            .filter_map(|t| {
                let from = t.path_bytes();
                let to = crate::paths::join(parent(&from), name.as_deref()?);
                Some((Some(from), to, t.place.clone()))
            })
            .collect(),
        // Rename many: each thing in its own folder, under its own new name.
        Action::RenameMany => plan
            .things
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let from = t.path_bytes();
                let n = hex::decode(plan.names.get(i)?).ok()?;
                let to = crate::paths::join(parent(&from), &n);
                Some((Some(from), to, t.place.clone()))
            })
            .collect(),
        Action::Move | Action::Copy => {
            let Some(to) = &plan.to else {
                return Vec::new();
            };
            plan.things
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let from = t.path_bytes();
                    let own = from.rsplit(|b| *b == b'/').next().unwrap_or(&[]).to_vec();
                    let as_name = plan
                        .names
                        .get(i)
                        .or_else(|| plan.arrive_as.get(i))
                        .and_then(|h| hex::decode(h).ok())
                        .unwrap_or(own);
                    (
                        Some(from),
                        crate::paths::join(&arrival_folder(plan, i).unwrap_or_default(), &as_name),
                        to.place.clone(),
                    )
                })
                .collect()
        }
        Action::NewFolder | Action::NewFile => match (&plan.to, name) {
            (Some(to), Some(n)) => vec![(
                None,
                crate::paths::join(&to.path_bytes(), &n),
                to.place.clone(),
            )],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The folder thing `i` of a move or a copy really arrives in: the target, or with a layout
/// the folder below it the layout names (planning AS MUST 1). None without a target.
pub(super) fn arrival_folder(plan: &Plan, i: usize) -> Option<Vec<u8>> {
    let to = plan.to.as_ref()?.path_bytes();
    let rel = plan
        .layout
        .get(i)
        .and_then(|h| hex::decode(h).ok())
        .unwrap_or_default();
    Some(if rel.is_empty() {
        to
    } else {
        crate::paths::join(&to, &rel)
    })
}

/// Every folder the things of a move or a copy arrive in (the target first), each once: where
/// the landing rules are asked (planning AS MUST 1).
pub(super) fn arrival_folders(plan: &Plan) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = plan.to.iter().map(|t| t.path_bytes()).collect();
    for i in 0..plan.things.len() {
        if let Some(f) = arrival_folder(plan, i)
            && !out.contains(&f)
        {
            out.push(f);
        }
    }
    out
}

/// Said while a delete holds a folder.
pub const WAIT_FOR_DELETE: &str = "Wait for the move to the Safe Bin to finish.";

/// Whether a delete that is running now holds a path `hits` (given each of its chosen paths)
/// says is in the way: its words, or None.
pub fn running_delete_over(
    conn: &Connection,
    hits: &dyn Fn(&[u8]) -> bool,
) -> Result<Option<String>> {
    let bodies: Vec<String> = conn
        .prepare("SELECT body FROM cleanup_plans WHERE state='running'")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for body in bodies {
        let Ok(b) = serde_json::from_str::<crate::safe::plan::PlanBody>(&body) else {
            continue;
        };
        if b.ask != crate::safe::plan::THINGS {
            continue;
        }
        if b.chosen
            .iter()
            .filter_map(|h| hex::decode(h).ok())
            .any(|p| hits(&p))
        {
            return Ok(Some(WAIT_FOR_DELETE.into()));
        }
    }
    Ok(None)
}

/// The words of a file job's hold, as the person may read them: the owner's job and where it
/// goes are named to the owner only; anyone else is told to wait (security review of group 2,
/// NIT 7; planning AZ), so an owner's job into a hidden folder is never named to family.
pub fn hold_words(who: &crate::safe::Who, why: String) -> String {
    if who.is_owner() {
        why
    } else {
        "Wait for another job to finish.".into()
    }
}

/// Whether a file job that waits or runs (not `except`) has a thing or its target that `hits`
/// (given the place and the path) says is in the way: its words, or None.
fn file_job_over(
    conn: &Connection,
    except: Option<i64>,
    hits: &dyn Fn(&str, &[u8]) -> bool,
) -> Result<Option<String>> {
    let busy: Vec<(i64, String)> = conn
        .prepare(&format!(
            "SELECT id,body FROM file_jobs WHERE state IN {BUSY} AND id<>?1 ORDER BY id"
        ))?
        .query_map(params![except.unwrap_or(0)], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (_, body) in busy {
        let Ok(other) = serde_json::from_str::<Plan>(&body) else {
            continue;
        };
        for t in other.things.iter().chain(other.to.iter()) {
            if hits(&t.place, &t.path_bytes()) {
                let what = match other.action {
                    Action::Copy => "the copy",
                    Action::Move => "the move",
                    Action::Delete => "the move to the Safe Bin",
                    Action::Upload => "the upload",
                    _ => "the change",
                };
                let into = other
                    .to
                    .as_ref()
                    .map(|to| format!(" into {}", said(to)))
                    .unwrap_or_default();
                return Ok(Some(format!("Wait for {what}{into} to finish.")));
            }
        }
    }
    Ok(None)
}

/// For a copy into a Main folder or a merge (04 E, both ways, 16 B.1): a file job that waits or
/// runs holds its things and its target, at, inside or above the merge's folders. Merges and file
/// jobs share the one worker, so a merge pressed behind one over its folders would run on a Plan
/// it changes. Its words, or None.
pub fn file_job_holds(conn: &Connection, paths: &[Vec<u8>]) -> Result<Option<String>> {
    file_job_over(conn, None, &|place: &str, theirs: &[u8]| {
        place == "archive"
            && paths.iter().any(|p| {
                !p.is_empty()
                    && (crate::paths::within(p, theirs) || crate::paths::within(theirs, p))
            })
    })
}

/// For the jobs that write into the Archive and are not file actions (a Copy to Archive, a copy
/// into a Main folder, a merge): a running delete holds these paths, at, inside or above them.
pub fn delete_holds(conn: &Connection, paths: &[Vec<u8>]) -> Result<Option<String>> {
    running_delete_over(conn, &|theirs: &[u8]| {
        paths.iter().any(|p| {
            !p.is_empty() && (crate::paths::within(p, theirs) || crate::paths::within(theirs, p))
        })
    })
}

impl Engine {
    /// The overlap rule (04 E): an action or a new job is refused when one of its things or its
    /// target lies inside the things or the target of a busy job; and when a thing it moves,
    /// renames or deletes holds one of them (a folder renamed above a copy would pull the copy's
    /// folders away). Things elsewhere in the same place are not held. Words name the job; None
    /// when nothing overlaps.
    pub fn overlap_of(
        &self,
        conn: &Connection,
        plan: &Plan,
        except: Option<i64>,
    ) -> Result<Option<String>> {
        let takes = matches!(
            plan.action,
            Action::Move | Action::Rename | Action::RenameMany | Action::Delete
        );
        let mine: Vec<(String, Vec<u8>, bool)> = plan
            .things
            .iter()
            .map(|t| (t.place.clone(), t.path_bytes(), takes))
            .chain(
                plan.to
                    .iter()
                    .map(|t| (t.place.clone(), t.path_bytes(), false)),
            )
            // Where things arrive, as if they were there: nothing is made at, or above, what a
            // running copy is about to make (safety review 3a SHOULD 6).
            .chain(
                arrivals(plan)
                    .into_iter()
                    .map(|(_, to, place)| (place, to, true)),
            )
            .collect();
        let in_file_job = file_job_over(conn, except, &|place: &str, theirs: &[u8]| {
            mine.iter().any(|(p, path, holds)| {
                p == place
                    && (crate::paths::within(path, theirs)
                        || (*holds && crate::paths::within(theirs, path)))
            })
        })?;
        if in_file_job.is_some() {
            return Ok(in_file_job);
        }
        // The other jobs that write into the Archive while they run (design review of the
        // handover #15): a Copy to Archive into its folder, a copy into a Main folder or a
        // merge. A Copy to Archive still waiting finds its picked folder again by its id when it
        // starts (3a must-fix b), so only a running one holds its folder.
        let hits = |theirs: &[u8]| {
            mine.iter().any(|(place, path, holds)| {
                place == "archive"
                    && (crate::paths::within(path, theirs)
                        || (*holds && crate::paths::within(theirs, path)))
            })
        };
        // A delete running inside its request (3b; the job of 3c takes this over): what it
        // holds is held (safety 6, section Z).
        if let Some(why) = running_delete_over(conn, &hits)? {
            return Ok(Some(why));
        }
        let copies: Vec<Vec<u8>> = conn
            .prepare("SELECT target FROM drive_copies WHERE state IN ('running','stopping')")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if copies.iter().any(|t| hits(t)) {
            return Ok(Some(
                "Wait for Copy to Archive to finish: it is copying into this folder.".into(),
            ));
        }
        // Those that wait their turn in the queue hold their folders too (16 B.1), and a merge
        // also the name it gives at the end.
        let jobs: Vec<String> = conn
            .prepare(&format!(
                "SELECT plan FROM copy_jobs WHERE state IN {}",
                crate::safe::copy::LIVE
            ))?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for plan in jobs {
            let Ok(p) = serde_json::from_str::<crate::safe::copy::CopyPlan>(&plan) else {
                continue;
            };
            let busy = crate::safe::copy::held(&p).iter().any(|t| hits(t));
            if busy {
                return Ok(Some(
                    "Wait for the copy into the Main folder, or the merge, to finish.".into(),
                ));
            }
        }
        Ok(None)
    }
}
