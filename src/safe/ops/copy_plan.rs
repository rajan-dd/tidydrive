//! The Plan of a copy (11 A, 03 section 4 rules 1 and 5): where each chosen thing arrives,
//! the names taken there and what the answers chosen do with them, the sizes the index knows,
//! and the free space of the target.

use super::copy_list::Replay;
use super::plan::{Clash, FileTaken, FolderTaken, NO_REST, OwnFolder, Plan, Request};
use crate::places;
use crate::places::Ctx;
use crate::safe::{Engine, Refusal, count, size_words};
use anyhow::Result;
use rusqlite::Connection;

fn changed() -> anyhow::Error {
    Refusal::new(super::refs::CHANGED).into()
}

/// The name each chosen thing of a copy arrives under in the target folder, with the names
/// taken there (as the Plan finds the folder; the job decides again on the disk) and a line
/// for each (11 A): a taken file name arrives numbered or is left out; a taken folder name
/// arrives numbered or goes inside the folder that is there. None when the folder cannot be
/// read.
pub(super) fn copy_arrivals(
    cx: &Ctx,
    dir: &crate::fsread::Folder,
    plan: &Plan,
) -> Option<(Vec<Vec<u8>>, Vec<Clash>, Vec<String>)> {
    let (things, taken) = (&plan.things, plan.taken);
    let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
    let Ok(Some(there)) = dir.names_up_to(places::MOST_NAMES) else {
        return None;
    };
    let kinds: std::collections::HashMap<String, Option<crate::fsread::Kind>> = there
        .iter()
        .map(|(n, k)| (crate::db::name_key(n), *k))
        .collect();
    let mut names: std::collections::HashSet<String> = kinds.keys().cloned().collect();
    let (mut arrive, mut clashes, mut lines) = (Vec::new(), Vec::new(), Vec::new());
    for t in things {
        let path = t.path_bytes();
        let name = path.rsplit(|b| *b == b'/').next().unwrap_or(&[]).to_vec();
        let key = crate::db::name_key(&name);
        let Some(kind) = kinds.get(&key) else {
            names.insert(key);
            arrive.push(name);
            continue;
        };
        let q = super::instant::quoted(&name);
        let there_folder = *kind == Some(crate::fsread::Kind::Folder);
        let (arrives_as, inside) = match (t.folder, there_folder) {
            (true, true)
                if taken.folder == FolderTaken::Inside
                    || plan.own.iter().any(|o| {
                        hex::decode(&o.path).is_ok_and(|p| {
                            crate::db::name_key(&p)
                                == crate::db::name_key(&crate::paths::join(&to, &name))
                        })
                    }) =>
            {
                lines.push(format!(
                    "{q} is there already: what is in it goes inside that folder. Nothing there is replaced."
                ));
                (None, true)
            }
            (false, _) if taken.file == FileTaken::Leave => {
                lines.push(format!(
                    "{q} is taken there, so it is left out (unless it is the same file: then it is there already)."
                ));
                (None, false)
            }
            _ => {
                let may = |n: &[u8]| {
                    super::guard::may_land(cx, &path, &crate::paths::join(&to, n)).is_ok()
                };
                let free = super::guard::free_name(&names, &name, t.folder, may).ok()?;
                lines.push(format!(
                    "{q} is taken there: it arrives as {}.",
                    super::instant::quoted(&free)
                ));
                names.insert(crate::db::name_key(&free));
                (Some(free), false)
            }
        };
        clashes.push(Clash {
            name: crate::safe::lossy(&name),
            folder: t.folder,
            arrives_as: arrives_as.as_deref().map(crate::safe::lossy),
            inside,
        });
        arrive.push(arrives_as.unwrap_or(name));
    }
    if !clashes.is_empty() {
        lines.push("Nothing is replaced.".to_string());
    }
    Some((arrive, clashes, lines))
}

impl Engine {
    /// "Copy the rest" of job `id` (planning ruling on T1a, 1): the request of a new copy of
    /// that job's things into its target, by the same person, and the folders that job made.
    pub(super) fn rest_request(
        &self,
        conn: &Connection,
        cx: &Ctx,
        req: &Request,
        id: i64,
    ) -> Result<(Request, Vec<OwnFolder>)> {
        if req.action != super::Action::Copy
            || !req.things.is_empty()
            || req.to.is_some()
            || req.pick.is_some()
        {
            return Err(Refusal::new(
                "\"Copy the rest\" is a copy, and takes the things and the folder of the copy it finishes.",
            )
            .into());
        }
        let job = super::load(conn, id)?
            .filter(|j| cx.seen.who.is_owner() || j.who.key == cx.seen.who.key())
            .ok_or_else(|| Refusal::new("There is no such job."))?;
        let old: Plan =
            serde_json::from_value(job.body.clone()).map_err(|_| Refusal::new(NO_REST))?;
        if job.action != super::Action::Copy
            || !matches!(job.state, super::State::Stopped | super::State::Failed)
            || old.to.is_none()
        {
            return Err(Refusal::new(NO_REST).into());
        }
        let r = Replay::of(&self.files_journal().lines(id));
        // By the number the Archive has now, when the folder is the same one (`new_number`).
        let spot = self.spot(&crate::places::Place::Archive)?;
        let dev_now = |f: &super::copy_list::FolderDone| {
            crate::safe::verify::find(&spot.root, &f.to)
                .ok()
                .filter(|_| job.place_to == "archive")
                .filter(|a| a.stat.kind == crate::safe::disk::Kind::Folder)
                .filter(|a| super::new_number::same_numbers(f.dev, f.ino, &a.stat, spot.dev))
                .map_or(f.dev, |a| a.stat.dev)
        };
        let own = r
            .folders
            .values()
            .filter(|f| f.made)
            .map(|f| OwnFolder {
                path: hex::encode(&f.to),
                dev: dev_now(f),
                ino: f.ino,
            })
            .collect();
        let new = Request {
            things: old.things.iter().map(|t| t.r.clone()).collect(),
            to: old.to.as_ref().map(|t| t.r.clone()),
            taken: Some(req.taken.unwrap_or(old.taken)),
            ..req.clone()
        };
        Ok((new, own))
    }

    /// A copy's sizes where the index knows them (a chosen folder's totals of the last scan)
    /// and the free space of the target's file system.
    pub(super) fn copy_sizes(
        &self,
        conn: &Connection,
        root_id: i64,
        plan: &mut Plan,
    ) -> Result<()> {
        let mut known = true;
        // Only the Archive has an index: a drive's folders are counted by the count step.
        for t in plan.things.iter().filter(|t| t.folder) {
            if t.place != "archive" {
                known = false;
                continue;
            }
            let row = match crate::db::dir_at(conn, root_id, &t.path_bytes())? {
                Some(dir) => conn
                    .query_row(
                        "SELECT total_size,file_count FROM dirs WHERE id=?1",
                        [dir],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                    )
                    .ok(),
                None => None,
            };
            match row {
                Some((bytes, files)) => {
                    plan.bytes += bytes;
                    plan.files += files;
                }
                None => known = false,
            }
        }
        if plan.counting && plan.bytes > 0 {
            plan.lines.push(format!(
                "About {} in {}, as the last scan found {}; the copy counts again first.",
                size_words(plan.bytes),
                count(plan.files, "file", "files"),
                if known { "them" } else { "the ones it knows" }
            ));
        }
        if let Some(to) = plan.to.as_ref().filter(|t| t.place == "archive") {
            let names: Vec<Vec<u8>> = crate::drives::split_all(&to.path_bytes());
            let dir = self.root()?.open_names(&names).map_err(|_| changed())?;
            plan.free = Some(crate::drives::free_space(&dir)?);
        } else if let Some(key) = plan
            .to
            .as_ref()
            .and_then(|t| t.place.strip_prefix("drive:"))
        {
            // A drive's real free space, less what is always kept free on it (BT.1 6), read
            // now for the Plan's words; the count step asks again under the drive's checks (UI
            // review round 1 MUST 2). Left out when it cannot be read.
            if let Ok(part) =
                crate::drives::change::part_now(&self.config, key, crate::drives::change::FRESH)
                && let Ok(top) = crate::drives::open_drive(&self.config, &part.path)
                && let Ok(free) = crate::drives::free_space(&top)
            {
                let keep = super::copy_sides::drive_keep(&top);
                plan.free = Some((free - keep).max(0));
                plan.free_on_drive = true;
            }
        }
        Ok(())
    }
}
