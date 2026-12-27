//! The overlap rule of file actions (04 E, design review of the handover #15): where the
//! things of a Plan arrive, and whether a busy job holds any of it. Asked when the Plan is made
//! and again under the lock.

use super::Action;
use super::plan::{Plan, said};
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

/// Whether a file job that waits or runs (not `except`) has a thing or its target (an instant
/// action: the new path of a thing too) that `hits` (given the place and the path) says is in the way: its words, or None.
fn file_job_over(
    conn: &Connection,
    except: Option<i64>,
    hits: &dyn Fn(&str, &[u8]) -> bool,
) -> Result<Option<String>> {
    let busy: Vec<(i64, String)> = conn
        .prepare(&format!(
            "SELECT id,body FROM file_jobs WHERE {} AND id<>?1 ORDER BY id",
            super::busy_or_away()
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
        // An instant action whose end still waits (`recover::finish_ends`): what it did stands at
        // the new path, while its marks and its History line do not say so yet.
        if other.instant && arrivals(&other).iter().any(|(_, to, at)| hits(at, to)) {
            return Ok(Some("Wait for the change to finish.".into()));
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
    /// folders away). Things elsewhere in the same place are not held. Words name the job, for
    /// the owner's Plan only (`hold_words`); None when nothing overlaps.
    pub fn overlap_of(
        &self,
        conn: &Connection,
        plan: &Plan,
        except: Option<i64>,
    ) -> Result<Option<String>> {
        let why = self.overlap_words(conn, plan, except)?;
        let who = crate::safe::Who::from_key(conn, &plan.by)?;
        Ok(why.map(|why| hold_words(&who.unwrap_or(crate::safe::Who::System), why)))
    }

    fn overlap_words(
        &self,
        conn: &Connection,
        plan: &Plan,
        except: Option<i64>,
    ) -> Result<Option<String>> {
        let takes = matches!(
            plan.action,
            Action::Move | Action::Rename | Action::RenameMany | Action::Delete
        );
        let mut mine = Mine::default();
        for t in &plan.things {
            mine.add(&t.place, t.path_bytes(), takes);
        }
        if let Some(t) = &plan.to {
            mine.add(&t.place, t.path_bytes(), false);
        }
        // Where things arrive, as if they were there: nothing is made at, or above, what a
        // running copy is about to make (safety review 3a SHOULD 6).
        for (_, to, place) in arrivals(plan) {
            mine.add(&place, to, true);
        }
        let mine = mine.sorted();
        let in_file_job = file_job_over(conn, except, &|place: &str, theirs: &[u8]| {
            mine.hits(place, theirs)
        })?;
        if in_file_job.is_some() {
            return Ok(in_file_job);
        }
        // The other jobs that write into the Archive while they run (design review of the
        // handover #15): a Copy to Archive into its folder, a copy into a Main folder or a
        // merge. A Copy to Archive still waiting finds its picked folder again by its id when it
        // starts (3a must-fix b), so only a running one holds its folder.
        let hits = |theirs: &[u8]| mine.hits("archive", theirs);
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

/// A Plan's paths, for the overlap rule (code review of group 2, NIT 14; group 3 T7): asked of
/// each path a busy job holds, without going through every pair. `theirs` is hit when one of
/// mine is at or below it (a sorted list: the paths below it are together), or when one of mine
/// that takes things away (a move, rename or delete, or where things arrive) is at or above it
/// (each of its own folders up to the top, looked up in a set).
#[derive(Default)]
struct Mine {
    all: Vec<(String, Vec<u8>)>,
    holds: std::collections::HashSet<(String, Vec<u8>)>,
}

impl Mine {
    fn add(&mut self, place: &str, path: Vec<u8>, holds: bool) {
        if holds {
            self.holds.insert((place.to_string(), path.clone()));
        }
        self.all.push((place.to_string(), path));
    }

    fn sorted(mut self) -> Self {
        self.all.sort();
        self.all.dedup();
        self
    }

    /// `crate::paths::within(path, theirs) || (holds && within(theirs, path))` for some
    /// (place, path, holds) of mine, with `place` the same.
    fn hits(&self, place: &str, theirs: &[u8]) -> bool {
        let at = |path: &[u8]| {
            self.all
                .partition_point(|(p, q)| (p.as_str(), q.as_slice()) < (place, path))
        };
        // One of mine at theirs, or below it: the paths that start with "theirs/" sort together.
        // The top folder "" holds everything in its place.
        let i = at(theirs);
        if self
            .all
            .get(i)
            .is_some_and(|(p, q)| p == place && (q.as_slice() == theirs || (theirs.is_empty())))
        {
            return true;
        }
        if !theirs.is_empty() {
            let slash = [theirs, b"/"].concat();
            if self
                .all
                .get(at(&slash))
                .is_some_and(|(p, q)| p == place && q.starts_with(&slash))
            {
                return true;
            }
        }
        // One of mine that takes things away, at or above theirs (the top "" included).
        if self.holds.is_empty() {
            return false;
        }
        let mut up: &[u8] = theirs;
        loop {
            if self.holds.contains(&(place.to_string(), up.to_vec())) {
                return true;
            }
            match up.iter().rposition(|b| *b == b'/') {
                Some(i) => up = &up[..i],
                None => break,
            }
        }
        self.holds.contains(&(place.to_string(), Vec::new()))
    }
}

#[cfg(test)]
mod mine_tests {
    use super::Mine;

    fn naive(mine: &[(&str, &str, bool)], place: &str, theirs: &str) -> bool {
        mine.iter().any(|(p, path, holds)| {
            *p == place
                && (crate::paths::within(path.as_bytes(), theirs.as_bytes())
                    || (*holds && crate::paths::within(theirs.as_bytes(), path.as_bytes())))
        })
    }

    #[test]
    fn the_index_answers_as_every_pair_does() {
        let mine = [
            ("archive", "Photos/Trip", true),
            ("archive", "Photos/Trip 2", false),
            ("archive", "Photos/Trip-x/a.jpg", false),
            ("archive", "Docs", false),
            ("drive", "Cam/DCIM", true),
            ("archive", "Old/sub/deep/f.txt", true),
        ];
        let mut m = Mine::default();
        for (p, path, holds) in mine {
            m.add(p, path.as_bytes().to_vec(), holds);
        }
        let m = m.sorted();
        for place in ["archive", "drive"] {
            for theirs in [
                "",
                "Photos",
                "Photos/Trip",
                "Photos/Trip/x",
                "Photos/Trip 2",
                "Photos/Trip 2/y",
                "Photos/Tri",
                "Photos/Trip-x",
                "Docs",
                "Docs/a",
                "Doc",
                "Cam",
                "Cam/DCIM/1.jpg",
                "Old",
                "Old/sub",
                "Old/sub/deep/f.txt",
                "Old/sub/deep/f.txt/no",
                "Other",
            ] {
                assert_eq!(
                    m.hits(place, theirs.as_bytes()),
                    naive(&mine, place, theirs),
                    "{place} {theirs}"
                );
            }
        }
        let mut top = Mine::default();
        top.add("archive", Vec::new(), true);
        let top = top.sorted();
        assert!(top.hits("archive", b"Anything/at/all"));
        assert!(!top.hits("drive", b"Anything"));
    }
}
