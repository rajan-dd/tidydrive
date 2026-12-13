//! The instant actions of the Archive (03 section 4, 04 E): a new folder, a new file, a
//! rename, and a move inside the Archive of at most 200 things, and the Undo of a rename or a
//! move, which is the reverse action with every check of an action. Each runs in the request
//! under the engine lock, taken once (ruling M1): every thing is opened again through disk.rs
//! as the very thing that was checked; the shield and "open in another program" are checked;
//! the settling scan is asked for before the disk step.
//!
//! Every disk step is journaled before and after it (`jobs/<id>.log`, 04 E "each move
//! journaled"): a failure part-way writes the History line of what was done, so it can be
//! undone; a stop of the program part-way is turned into that line at the next start
//! (`Engine::recover_instant`).

use super::Action;
use super::lines::{line_of, part_way};
use super::plan::{Plan, Ran};
use super::refs::{self, CHANGED, Found, ToChange, said};
use crate::db;
use crate::paths::join;
use crate::places::{self, Ctx, FsKind, Open};
use crate::safe::disk::{self, Folder, Kind, Stat};
use crate::safe::{Engine, Refusal, count, lossy, reindex};
use crate::shield::{Shield, parent};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Said when a thing is protected (03 section 4 rule 7).
pub const PROTECTED: &str = "It is protected. Remove the protection first.";
/// Said when a thing is left alone, or inside a folder left alone.
pub const LEFT_ALONE: &str =
    "It is left alone, so TidyDrive changes nothing about it. Stop leaving it alone first.";
/// Said for a thing a family member may not rename or move: a folder a setting names.
pub const SETTING_NAMES: &str = "That folder is named in a setting (a Main folder, or a folder left alone), so only the owner can rename or move it.";
/// Said when a file is open for writing in another program.
pub const IN_USE: &str = "It is open in another program. Close it there first.";
/// At most this many numbered names are tried for one thing that arrives.
const MOST_NUMBERS: usize = 1000;

/// One thing an instant action made or moved, as Undo needs it: where it was (none for a new
/// thing), where it is, and what it is there.
pub struct Done {
    pub from: Option<Vec<u8>>,
    pub to: Vec<u8>,
    pub stat: Stat,
}

impl Done {
    pub fn json(&self) -> Value {
        let mut out = json!({
            "to": hex::encode(&self.to), "kind": self.stat.kind.word(),
            "dev": self.stat.dev, "ino": self.stat.ino,
        });
        if let Some(from) = &self.from {
            out["from"] = json!(hex::encode(from));
        }
        if self.stat.kind == Kind::File {
            out["size"] = json!(self.stat.size);
            out["mtime"] = json!(self.stat.mtime_ns);
        }
        out
    }
}

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// `'Tax 2024'`: a name as the sentences quote it.
pub fn quoted(name: &[u8]) -> String {
    format!("'{}'", lossy(name))
}

/// A disk refusal in plain words for the person (design review 3a #8): no error codes.
pub fn plain(e: rustix::io::Errno) -> String {
    use rustix::io::Errno;
    match e {
        Errno::ACCESS | Errno::PERM => "TidyDrive may not change it".into(),
        Errno::NOSPC | Errno::DQUOT => "the disk is full".into(),
        Errno::ROFS => "the Archive is read-only".into(),
        Errno::XDEV => "it is on another disk".into(),
        Errno::EXIST => "that name is taken".into(),
        Errno::NOENT => "it is not there any more".into(),
        e => {
            tracing::warn!(problem = %e, "a disk step was refused");
            "the disk refused it".into()
        }
    }
}

/// The names in `dir`.
pub fn names_in(dir: &Folder) -> Result<Vec<Vec<u8>>> {
    dir.names()
        .map_err(|e| refused(format!("The folder cannot be read: {}.", plain(e))))
}

/// The first name of `name`, `name (2)`, `name (3)`... that the folder does not hold in any
/// capitals (03 section 4 rule 1; a folder gets the number at the end).
pub fn first_free_name(names: &[Vec<u8>], name: &[u8], folder: bool) -> Result<Vec<u8>> {
    let taken: HashSet<String> = names.iter().map(|n| db::name_key(n)).collect();
    first_free_in(&taken, name, folder)
}

/// `first_free_name` for a folder whose names are kept as keys (`db::name_key`) by the caller,
/// who adds each name it gives: one set per folder, never one per thing (code review of group
/// 2, SHOULD 3; planning AY 3).
pub fn first_free_in(taken: &HashSet<String>, name: &[u8], folder: bool) -> Result<Vec<u8>> {
    if !taken.contains(&db::name_key(name)) {
        return Ok(name.to_vec());
    }
    for k in 2..MOST_NUMBERS + 2 {
        let next = crate::paths::with_tag(name, &k.to_string(), folder);
        if next.len() <= places::MOST_NAME && !taken.contains(&db::name_key(&next)) {
            return Ok(next);
        }
    }
    Err(refused(format!(
        "Every name like {} is taken there.",
        quoted(name)
    )))
}

/// The key in the `detail` of an instant action's History line that names its `file_jobs` row.
pub const ACTION_ID: &str = "action_id";

/// The last name of a path.
fn last_name(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => &path[cut + 1..],
        None => path,
    }
}

/// The record of one instant action as it goes: every disk step is written to the job's
/// journal before it is done (`doing`) and after (`did`), and what was done is kept for the
/// History line.
pub(super) struct Rec<'a> {
    engine: &'a Engine,
    id: i64,
    pub(super) done: Vec<Done>,
}

impl Rec<'_> {
    fn doing(&self, step: Value) -> Result<()> {
        self.engine
            .files_journal()
            .add(self.id, json!({"doing": step}), self.engine.now())
    }

    /// Written down as done; it counts as done also when the journal cannot be written. The
    /// caller makes the records follow before it hands on a failure to write (`follows`).
    fn did(&mut self, d: Done) -> Result<()> {
        let line = json!({"did": d.json()});
        self.done.push(d);
        crate::safe::failpoint::hit("files_did");
        if crate::safe::failpoint::fails("files_did_write") {
            anyhow::bail!("cannot write the copy journal: a test made it fail");
        }
        self.engine
            .files_journal()
            .add(self.id, line, self.engine.now())
    }
}

impl Engine {
    /// An instant action, under the engine lock, with its Plan claimed (`running`).
    pub(super) fn run_instant(
        &self,
        conn: &Connection,
        cx: &Ctx,
        id: i64,
        plan: &Plan,
        found: Found,
    ) -> Result<Ran> {
        for open in found.things.iter().chain(found.to.iter()) {
            if !open.writable {
                return Err(refused(format!(
                    "{} is mounted read-only, so nothing can be changed.",
                    self.config.root.name
                )));
            }
        }
        let shield = Shield::load(conn, &self.config.root)?;
        let who_name = cx.seen.who.name(self.owner());
        let mut rec = Rec {
            engine: self,
            id,
            done: Vec::new(),
        };
        let out = match plan.action {
            Action::NewFolder | Action::NewFile => {
                self.make_new(conn, plan, &found, &who_name, &shield, &mut rec)
            }
            Action::Rename => self.rename_one(conn, cx, plan, &found, &who_name, &shield, &mut rec),
            Action::RenameMany => {
                self.rename_many(conn, cx, plan, &found, &who_name, &shield, &mut rec)
            }
            Action::Move => self.move_into(conn, cx, plan, &found, &who_name, &shield, &mut rec),
            Action::Copy | Action::Delete | Action::Upload => {
                return Err(refused(super::job::NOT_YET));
            }
        };
        match out {
            Ok((text, said)) => {
                let seq =
                    self.end_instant(conn, id, plan, &who_name, &text, &said, &rec.done, true)?;
                Ok(Ran::Done {
                    text: said,
                    seq: Some(seq),
                })
            }
            Err(e) if rec.done.is_empty() => Err(e),
            Err(e) => {
                let why = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.trim_end_matches('.').to_string(),
                    None => {
                        tracing::error!(problem = %format!("{e:#}"), job = id, "an action stopped part-way");
                        "it could not go on".to_string()
                    }
                };
                let (text, said) = part_way(plan, &who_name, &rec.done, &why);
                self.end_instant(conn, id, plan, &who_name, &text, &said, &rec.done, false)?;
                Err(refused(said))
            }
        }
    }

    /// The History line of what an instant action did (all of it, or part of it), and the end
    /// of its job. Gives the line's number.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn end_instant(
        &self,
        conn: &Connection,
        id: i64,
        plan: &Plan,
        who_name: &str,
        text: &str,
        said: &str,
        done: &[Done],
        whole: bool,
    ) -> Result<i64> {
        let (kind, mut detail) = line_of(plan, done, whole);
        // The line names its action's row, so a start after a stop never writes it twice
        // (`recover_instant`).
        detail[ACTION_ID] = json!(id);
        let line = self
            .history
            .add(Some(conn), self.now(), who_name, kind, "", text, detail)?;
        crate::safe::failpoint::hit("files_ended");
        conn.execute(
            "UPDATE file_jobs SET state=?2, step='end', finished=?3, seq=?4, message=?5
              WHERE id=?1",
            params![
                id,
                if whole { "done" } else { "failed" },
                self.now(),
                line.seq,
                said
            ],
        )?;
        // The line and the row say it ended; the journal's own `ended` line is the last word,
        // and one that cannot be written changes nothing of that.
        let ended = if crate::safe::failpoint::fails("files_ended_write") {
            Err(anyhow::anyhow!("a test made it fail"))
        } else {
            self.files_journal()
                .add(id, json!({"ended": line.seq}), self.now())
        };
        if let Err(e) = ended {
            tracing::warn!(problem = %format!("{e:#}"), job = id, "the end of an action could not be written in its journal");
        }
        self.changed_now();
        Ok(line.seq)
    }

    /// A new folder or a new empty file, under the name the person typed: never replacing
    /// anything, and refused when the name is there in any capitals (ruling N2).
    fn make_new(
        &self,
        conn: &Connection,
        plan: &Plan,
        found: &Found,
        who_name: &str,
        shield: &Shield,
        rec: &mut Rec,
    ) -> Result<(String, String)> {
        let to = found
            .to
            .as_ref()
            .ok_or_else(|| refused(refs::PICK_FOLDER))?;
        let name = plan_name(plan)?;
        places::check_name(&name, FsKind::Archive)?;
        let target = refs::open_to_change(self, to)?;
        let dir = target.folder()?;
        writes_into(shield, &to.path)?;
        places::taken_name(&names_in(&dir)?, &name, None)?;
        let up = dir.stat_self().map_err(|_| refused(CHANGED))?;
        let folder = plan.action == Action::NewFolder;
        let path = join(&to.path, &name);
        reindex::want_scan(conn)?;
        rec.doing(
            json!({"to": hex::encode(&path), "kind": if folder { "folder" } else { "file" }}),
        )?;
        let made = if folder {
            disk::make_new_folder(&dir, &name, (up.mode & 0o777) | 0o700)
        } else {
            disk::make_empty_file(&dir, &name, (up.mode & 0o666) | 0o600)
        };
        made.map_err(|e| match e {
            rustix::io::Errno::EXIST => refused(format!("{} is there already.", quoted(&name))),
            e => refused(format!(
                "{} could not be made: {}.",
                quoted(&name),
                plain(e)
            )),
        })?;
        let st = dir
            .stat(&name)
            .map_err(|e| refused(format!("What was made cannot be looked at: {}.", plain(e))))?;
        rec.did(Done {
            from: None,
            to: path.clone(),
            stat: st,
        })?;
        if folder {
            reindex::added_folder(conn, &self.config, &to.path, &name, &st)?;
        } else if st.size == 0 {
            reindex::added_empty_file(conn, &self.config, &to.path, &name, &st)?;
        }
        let what = if folder { "folder" } else { "file" };
        Ok((
            format!(
                "{who_name} made the {what} {} in {}.",
                quoted(&name),
                said(&to.path)
            ),
            format!("Made the {what} {}.", quoted(&name)),
        ))
    }

    /// One thing gets a new name in its own folder, never replacing anything. A change of
    /// capitals only is a rename like any other here (the Archive tells them apart). An Undo
    /// gives a thing back its old name.
    #[allow(clippy::too_many_arguments)]
    fn rename_one(
        &self,
        conn: &Connection,
        cx: &Ctx,
        plan: &Plan,
        found: &Found,
        who_name: &str,
        shield: &Shield,
        rec: &mut Rec,
    ) -> Result<(String, String)> {
        let [thing] = found.things.as_slice() else {
            return Err(refused("Rename one thing at a time."));
        };
        let new = plan_name(plan)?;
        if plan.undo_of.is_none() {
            places::check_name(&new, FsKind::Archive)?;
        }
        let tc = refs::open_to_change(self, thing)?;
        if new == tc.name {
            return Err(refused(format!("It is named {} already.", quoted(&new))));
        }
        self.may_take(conn, cx, shield, thing, &tc)?;
        places::taken_name(&names_in(&tc.parent)?, &new, Some(&tc.name))?;
        let above = parent(&thing.path).to_vec();
        let to = join(&above, &new);
        reindex::want_scan(conn)?;
        rec.doing(step_of(&thing.path, &to, &tc.stat))?;
        disk::rename_new_known(
            &tc.parent,
            &tc.name,
            &tc.parent,
            &new,
            "files_rename",
            (tc.stat.dev, tc.stat.ino),
        )
        .map_err(|e| {
            refused(format!(
                "{} could not be renamed: {}.",
                quoted(&tc.name),
                plain(e)
            ))
        })?;
        let (st, ctime) = after_rename(&tc.parent, &new, &tc.stat);
        // The rename is done: the records follow it even when its journal line cannot be
        // written, and only then is that failure handed on.
        let written = rec.did(Done {
            from: Some(thing.path.clone()),
            to: to.clone(),
            stat: st,
        });
        self.follows(conn, &thing.path, &to, ctime)?;
        written?;
        Ok(match plan.undo_of {
            None => (
                format!(
                    "{who_name} renamed {} to {} in {}.",
                    quoted(&tc.name),
                    quoted(&new),
                    said(&above)
                ),
                format!("Renamed to {}.", quoted(&new)),
            ),
            Some(_) => (
                format!(
                    "{who_name} undid a rename: {} is {} again.",
                    quoted(&tc.name),
                    quoted(&new)
                ),
                format!("{} is {} again.", quoted(&tc.name), quoted(&new)),
            ),
        })
    }

    /// Rename many (file 17 section 7): things of one folder, each to its new name, as one
    /// action. Everything is checked again whole under the lock before the first rename
    /// (`many::check`): each thing as the person may change it, every new name free but for
    /// the names of things in the list, a ring refused. Then each is renamed in an order that
    /// never needs a name still taken, never replacing (`disk::rename_new`), no temporary name.
    /// A failure in the middle stops there; what was renamed is written down (`Rec`), so it can
    /// be undone.
    #[allow(clippy::too_many_arguments)]
    fn rename_many(
        &self,
        conn: &Connection,
        cx: &Ctx,
        plan: &Plan,
        found: &Found,
        who_name: &str,
        shield: &Shield,
        rec: &mut Rec,
    ) -> Result<(String, String)> {
        if plan.names.len() != found.things.len() || found.things.is_empty() {
            return Err(refused("Each thing needs one name."));
        }
        let news: Vec<Vec<u8>> = plan
            .names
            .iter()
            .map(|h| hex::decode(h).map_err(|_| refused("That name cannot be read.")))
            .collect::<Result<_>>()?;
        let mut checked: Vec<(&Open, ToChange)> = Vec::new();
        for thing in &found.things {
            let tc = refs::open_to_change(self, thing)?;
            self.may_take(conn, cx, shield, thing, &tc)?;
            checked.push((thing, tc));
        }
        let above = parent(&found.things[0].path).to_vec();
        if found
            .things
            .iter()
            .any(|t| parent(&t.path) != above.as_slice())
        {
            return Err(refused(super::plan::MANY_ONE_FOLDER));
        }
        let olds: Vec<Vec<u8>> = checked.iter().map(|(_, tc)| tc.name.clone()).collect();
        let there = names_in(&checked[0].1.parent)?;
        let order = match super::many::check(&there, &olds, &news)? {
            super::many::Order::Go(order) => order,
            super::many::Order::Ring(words) => return Err(refused(words)),
        };
        reindex::want_scan(conn)?;
        let mut stopped: Option<String> = None;
        for &i in &order {
            let (thing, tc) = &checked[i];
            let new = &news[i];
            let to = join(&above, new);
            // A test build can play this rename failing (TIDYDRIVE_FAILSTEP=files_rename_many:n).
            if crate::safe::failpoint::fails("files_rename_many") {
                stopped = Some(format!(
                    "{} could not be renamed: a test made it fail",
                    quoted(&tc.name)
                ));
                break;
            }
            rec.doing(step_of(&thing.path, &to, &tc.stat))?;
            if let Err(e) = disk::rename_new_known(
                &tc.parent,
                &tc.name,
                &tc.parent,
                new,
                "files_rename_many",
                (tc.stat.dev, tc.stat.ino),
            ) {
                stopped = Some(format!(
                    "{} could not be renamed: {}",
                    quoted(&tc.name),
                    plain(e)
                ));
                break;
            }
            let (st, ctime) = after_rename(&tc.parent, new, &tc.stat);
            // As for a rename: the records follow each one done, then a journal failure is
            // handed on.
            let written = rec.did(Done {
                from: Some(thing.path.clone()),
                to: to.clone(),
                stat: st,
            });
            self.follows(conn, &thing.path, &to, ctime)?;
            written?;
        }
        if let Some(why) = stopped {
            return Err(refused(why));
        }
        let n = rec.done.len() as i64;
        let pairs: Vec<String> = rec
            .done
            .iter()
            .take(5)
            .map(|d| {
                format!(
                    "{} → {}",
                    quoted(d.from.as_deref().map(last_name).unwrap_or_default()),
                    quoted(last_name(&d.to))
                )
            })
            .collect();
        let more = if n > 5 {
            format!(" and {} more", n - 5)
        } else {
            String::new()
        };
        Ok(match plan.undo_of {
            None => (
                format!(
                    "{who_name} renamed {} in {}: {}{more}.",
                    count(n, "thing", "things"),
                    said(&above),
                    pairs.join(", ")
                ),
                format!("Renamed {}.", count(n, "thing", "things")),
            ),
            Some(_) => (
                format!(
                    "{who_name} undid a rename of {} in {}: {}{more}.",
                    count(n, "thing", "things"),
                    said(&above),
                    pairs.join(", ")
                ),
                format!("{} have their names again.", count(n, "thing", "things")),
            ),
        })
    }

    /// Things moved into another folder of the Archive, one rename each, never replacing: a
    /// name taken there arrives as "name (2)" (an Undo: the old name, or nothing moves).
    /// Everything is checked before the first rename; a failure in the middle stops, and what
    /// moved is written down (`Rec`) so it can be undone.
    #[allow(clippy::too_many_arguments)]
    fn move_into(
        &self,
        conn: &Connection,
        cx: &Ctx,
        plan: &Plan,
        found: &Found,
        who_name: &str,
        shield: &Shield,
        rec: &mut Rec,
    ) -> Result<(String, String)> {
        let to = found
            .to
            .as_ref()
            .ok_or_else(|| refused(refs::PICK_FOLDER))?;
        let target_tc = refs::open_to_change(self, to)?;
        let target = target_tc.folder()?;
        writes_into(shield, &to.path)?;
        let mut checked: Vec<(&Open, ToChange)> = Vec::new();
        for thing in &found.things {
            same_place_move_allowed(&thing.path, &to.path)?;
            let tc = refs::open_to_change(self, thing)?;
            self.may_take(conn, cx, shield, thing, &tc)?;
            checked.push((thing, tc));
        }
        let mut names = names_in(&target)?;
        // An Undo: each goes back under its old name, which must be free, or nothing moves.
        let given: Vec<Vec<u8>> = plan
            .names
            .iter()
            .map(|h| hex::decode(h).map_err(|_| refused("That name cannot be read.")))
            .collect::<Result<_>>()?;
        for name in &given {
            places::taken_name(&names, name, None).map_err(|r| {
                refused(format!(
                    "{} It cannot go back; nothing was changed.",
                    r.text
                ))
            })?;
        }
        // The name each thing really takes, decided before the first rename. Where it is not
        // the name the Plan said (a name taken there since), the rules of hidden folders are
        // asked again on the real one: a different answer moves nothing (security review 3a
        // R2-1).
        let mut chosen: Vec<Vec<u8>> = Vec::new();
        let mut rules = None;
        for (i, (thing, tc)) in checked.iter().enumerate() {
            let folder = tc.stat.kind == Kind::Folder;
            let name = match given.get(i) {
                Some(n) => n.clone(),
                None => first_free_name(&names, &tc.name, folder)?,
            };
            let planned = plan
                .arrive_as
                .get(i)
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_else(|| tc.name.clone());
            if given.is_empty() && name != planned {
                let rules = match &mut rules {
                    Some(r) => r,
                    None => rules.insert(super::guard::Rules::load(conn)?),
                };
                let was = rules.take(cx, &thing.path, &join(&to.path, &planned))?;
                let now = rules.take(cx, &thing.path, &join(&to.path, &name))?;
                if was != now {
                    return Err(refused(super::guard::CHANGED_SINCE));
                }
            }
            names.push(name.clone());
            chosen.push(name);
        }
        reindex::want_scan(conn)?;
        let mut numbered: Vec<String> = Vec::new();
        let mut stopped: Option<String> = None;
        for (i, (thing, tc)) in checked.iter().enumerate() {
            let name = chosen[i].clone();
            let at = join(&to.path, &name);
            rec.doing(step_of(&thing.path, &at, &tc.stat))?;
            if let Err(e) = disk::rename_new_known(
                &tc.parent,
                &tc.name,
                &target,
                &name,
                "files_move",
                (tc.stat.dev, tc.stat.ino),
            ) {
                stopped = Some(format!(
                    "{} could not be moved: {}",
                    said(&thing.path),
                    plain(e)
                ));
                break;
            }
            let (st, ctime) = after_rename(&target, &name, &tc.stat);
            // As for a rename: the records follow every thing moved, then a journal failure
            // is handed on.
            let written = rec.did(Done {
                from: Some(thing.path.clone()),
                to: at.clone(),
                stat: st,
            });
            self.follows(conn, &thing.path, &at, ctime)?;
            written?;
            if name != tc.name {
                numbered.push(format!("{} arrived as {}", quoted(&tc.name), quoted(&name)));
            }
        }
        if let Some(why) = stopped {
            return Err(refused(why));
        }
        let done = &rec.done;
        let files = done.iter().filter(|d| d.stat.kind == Kind::File).count() as i64;
        let what = if files as usize == done.len() {
            count(files, "file", "files")
        } else if files == 0 {
            count(done.len() as i64, "folder", "folders")
        } else {
            count(done.len() as i64, "thing", "things")
        };
        let from_folder = parent(&checked[0].0.path).to_vec();
        let into = if to.path.is_empty() {
            self.config.root.name.clone()
        } else {
            lossy(last_name(&to.path))
        };
        if plan.undo_of.is_some() {
            return Ok((
                format!(
                    "{who_name} undid a move: {what} went back to {}.",
                    said(&to.path)
                ),
                format!("Undone: {what} went back to {into}."),
            ));
        }
        let mut text = format!(
            "{who_name} moved {what} from {} to {}.",
            said(&from_folder),
            said(&to.path)
        );
        let mut words = format!("Moved {what} to {into}.");
        if !numbered.is_empty() {
            let more = format!(" {}.", numbered.join("; "));
            text.push_str(&more);
            words.push_str(&more);
        }
        Ok((text, words))
    }

    /// After a rename or a move of `from` to `to`: the index row keeps its id and every record
    /// kept by path follows (`reindex::renamed`), and the rename is written beside the Safe Bin
    /// so kept copies, and things in the Safe Bin, are found under the new name.
    pub(super) fn follows(
        &self,
        conn: &Connection,
        from: &[u8],
        to: &[u8],
        ctime_ns: Option<i64>,
    ) -> Result<()> {
        reindex::renamed(conn, &self.config, from, to, ctime_ns)?;
        self.note_rename(from, to).map_err(|e| {
            tracing::error!(problem = %format!("{e:#}"), "a rename could not be written beside the Safe Bin");
            refused("the rename could not be written beside the Safe Bin")
        })
    }

    /// Whether this thing may be renamed or moved (03 section 4 rules 7 and 9, 04 E): not
    /// protected or left alone, nor inside a left-alone folder; for family not a folder a
    /// setting names; a file not open for writing in another program.
    pub(super) fn may_take(
        &self,
        conn: &Connection,
        cx: &Ctx,
        shield: &Shield,
        thing: &Open,
        tc: &ToChange,
    ) -> Result<()> {
        self.may_take_at(
            conn,
            cx,
            shield,
            &thing.path,
            &tc.parent,
            &tc.name,
            &tc.stat,
        )
    }

    /// `may_take` for the thing at `path`, found as `name` in `parent` (a move job asks it of
    /// each thing at its move, planning AS SHOULD 5).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn may_take_at(
        &self,
        conn: &Connection,
        cx: &Ctx,
        shield: &Shield,
        path: &[u8],
        parent: &Folder,
        name: &[u8],
        stat: &Stat,
    ) -> Result<()> {
        let held = if stat.kind == Kind::Folder {
            shield.whole_folder(path)
        } else {
            let root_id = crate::scan::root_id(conn, &self.config)?;
            let hash = indexed_hash(conn, root_id, path)?;
            shield.file(path, hash.as_deref())
        };
        if let Some(r) = held.mark {
            return Err(refused(format!(
                "{} is protected ({}). {PROTECTED}",
                said(path),
                r.label
            )));
        }
        if let Some(r) = held.leave {
            return Err(refused(format!(
                "{} is left alone ({}). {LEFT_ALONE}",
                said(path),
                r.label
            )));
        }
        if !cx.seen.who.is_owner() && named_by_a_setting(conn, path)? {
            return Err(Refusal::not_allowed(SETTING_NAMES).into());
        }
        if stat.kind == Kind::File {
            let fd = parent.open_file(name).map_err(|_| refused(CHANGED))?;
            if disk::open_for_writing(&fd) == Some(true) {
                return Err(refused(format!("{}: {IN_USE}", said(path))));
            }
        }
        Ok(())
    }
}

/// The thing as it is after its rename, with its change time for the index row. When it cannot
/// be looked at in that instant (taken away over the share), the rename was still done: it is
/// the very thing it was before (device and inode do not change through a rename), so it is
/// written down from that, and the index row keeps its change time (safety review 3a R2-2,
/// design R2-4).
pub(super) fn after_rename(dir: &Folder, name: &[u8], before: &Stat) -> (Stat, Option<i64>) {
    let looked = if crate::safe::failpoint::fails("files_stat") {
        Err(rustix::io::Errno::NOENT)
    } else {
        dir.stat(name)
    };
    match looked {
        Ok(st) => (st, Some(st.ctime_ns)),
        Err(e) => {
            tracing::warn!(problem = %e, "a thing renamed could not be looked at; written down as it was");
            (*before, None)
        }
    }
}

/// The journal line before a rename or a move: where from, where to, and which thing (its
/// device and inode stay the same through a rename).
fn step_of(from: &[u8], to: &[u8], st: &Stat) -> Value {
    let mut out = json!({
        "from": hex::encode(from), "to": hex::encode(to), "kind": st.kind.word(),
        "dev": st.dev, "ino": st.ino,
    });
    if st.kind == Kind::File {
        out["size"] = json!(st.size);
        out["mtime"] = json!(st.mtime_ns);
    }
    out
}

/// The name of a rename, a new folder or a new file, from the Plan.
fn plan_name(plan: &Plan) -> Result<Vec<u8>> {
    let hex = plan
        .name
        .as_deref()
        .ok_or_else(|| refused("Give it a name."))?;
    hex::decode(hex).map_err(|_| refused("That name cannot be read."))
}

/// Nothing is put into a folder that is left alone: TidyDrive changes nothing there.
pub fn writes_into(shield: &Shield, folder: &[u8]) -> Result<()> {
    if let Some(label) = shield
        .left_mark(folder)
        .or_else(|| shield.left_by_rule(folder))
    {
        return Err(refused(format!(
            "{} is left alone ({label}), so TidyDrive puts nothing into it.",
            said(folder)
        )));
    }
    Ok(())
}

/// A move inside the Archive may go anywhere but into the thing itself or below it, and not to
/// the folder it is in already (03 section 4 rule 10).
pub fn same_place_move_allowed(thing: &[u8], into: &[u8]) -> Result<()> {
    if crate::paths::within(into, thing) {
        return Err(refused(
            "A folder cannot be moved into itself or into a folder inside it.",
        ));
    }
    if parent(thing) == into {
        return Err(refused(format!(
            "{} is in that folder already.",
            quoted(last_name(thing))
        )));
    }
    Ok(())
}

/// The full hash the index has for the file at `path`, for a protect mark on "all copies".
fn indexed_hash(conn: &Connection, root_id: i64, path: &[u8]) -> Result<Option<Vec<u8>>> {
    let above = parent(path);
    let name = last_name(path);
    let Some(dir) = db::dir_at(conn, root_id, above)? else {
        return Ok(None);
    };
    Ok(conn
        .query_row(
            "SELECT full_hash FROM files WHERE dir_id=?1 AND name=?2 AND status<>'gone'
              ORDER BY generation DESC LIMIT 1",
            params![dir, name],
            |r| r.get::<_, Option<Vec<u8>>>(0),
        )
        .unwrap_or(None))
}

/// A folder a setting names by its path that is not a person's or a shared folder (those are
/// ruled for everyone, `guard`): a Main folder label, a folder left alone. Only the owner
/// renames or moves those (03 section 10).
pub fn named_by_a_setting(conn: &Connection, path: &[u8]) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM leave_marks WHERE path=?1)
             OR EXISTS(SELECT 1 FROM folder_labels WHERE path=?1)",
        [path],
        |r| r.get(0),
    )?)
}
