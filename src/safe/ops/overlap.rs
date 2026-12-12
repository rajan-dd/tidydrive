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
/// its place: a rename in its own folder, a move into the target (with its Undo name), a new
/// thing in the target.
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
        Action::Move => {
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
                        crate::paths::join(&to.path_bytes(), &as_name),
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
        let takes = matches!(plan.action, Action::Move | Action::Rename | Action::Delete);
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
                let theirs = t.path_bytes();
                let hit = mine.iter().any(|(place, path, holds)| {
                    *place == t.place
                        && (crate::paths::within(path, &theirs)
                            || (*holds && crate::paths::within(&theirs, path)))
                });
                if hit {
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
        let jobs: Vec<String> = conn
            .prepare("SELECT plan FROM copy_jobs WHERE state IN ('waiting','running')")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for plan in jobs {
            let Ok(p) = serde_json::from_str::<crate::safe::copy::CopyPlan>(&plan) else {
                continue;
            };
            let busy = [&p.source, &p.target, &p.dest]
                .into_iter()
                .filter_map(|h| hex::decode(h).ok())
                .any(|t| hits(&t));
            if busy {
                return Ok(Some(
                    "Wait for the copy into the Main folder, or the merge, to finish.".into(),
                ));
            }
        }
        Ok(None)
    }
}
