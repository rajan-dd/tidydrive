//! A move inside one drive as a job: what is more than an instant move takes (many things, files
//! left out where their name is taken), and a move of ticks that keeps the layout. As the move
//! job of the Archive (`move_job`), with a drive's rules (brief 18):
//!
//! - One no-replace rename each, never a copy and never onto another device. A name taken at the
//!   run follows the person's answer; an Undo puts each thing back under its old name or leaves
//!   it. Nothing is ever replaced.
//! - Every check of the Plan runs again at the start. The helper is asked with no lock held;
//!   then the drive's lock is taken for each thing alone, the drive proven the same each time
//!   (`JobDrive::file`), so Eject and small changes wait for one rename at most.
//! - Each move is written in the job's journal before (`moving_at`) and after (`moved_at`), under
//!   keys of its own, so an older program never reads a drive's path as one of the Archive. A
//!   move begun and not written as done is settled by looking at both names.
//! - A drive that goes away: the job waits for it (`went_away`) and goes on when it is back. The
//!   device number means nothing then, and on FAT and exFAT the inode neither: a file's size and
//!   modified time decide.
//! - One History line, only when something moved; its Undo moves back exactly that and takes away
//!   the folders the job made while they are empty.

use super::instant::{
    ACTION_ID, Done, after_rename, first_free_in, names_in, not_in_use, plain, quoted,
    same_place_move_allowed,
};
use super::job::StopAsked;
use super::overlap::arrival_folder;
use super::plan::{FileTaken, Plan, Thing};
use super::refs::said;
use super::{Action, FileJob, State, Step};
use crate::db::name_key;
use crate::drives::bin::{away_or, is_away, same_time};
use crate::drives::change::{DriveTop, JobDrive};
use crate::gate::{Gate, Stopped};
use crate::paths::{join, last_name};
use crate::places::{Ctx, FsKind, Place, WinFs};
use crate::safe::disk::{self, Folder, Kind, Renamed, Stat};
use crate::safe::{Engine, Refusal, Who, count, failpoint, lossy, verify};
use crate::shield::parent;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

const MOVING: &str = "moving_at";
const AT_BOTH: &str = "one like it stands at its new place too, so look on the drive";
const MOVED: &str = "moved_at";
const LEFT: &str = "left_at";

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// Whether a file job is a move inside one drive, which this job does.
pub(super) fn is_on_one_drive(job: &FileJob) -> bool {
    job.action == Action::Move
        && !job.drive_from.is_empty()
        && job.drive_from == job.drive_to
        && job.place_from == job.place_to
        && matches!(Place::parse(&job.place_from), Some(Place::Drive(_)))
}

fn hex_at(v: &Value, key: &str) -> Option<Vec<u8>> {
    hex::decode(v.get(key)?.as_str()?).ok()
}

/// The errors of a drive that end the step, for the job to wait or stop in words (`went_away`,
/// `io_error_on_drive`); any other leaves only the one thing where it is.
fn of_the_drive(e: Errno) -> bool {
    is_away(e) || e == Errno::ROFS
}

/// What the journal says so far, by each thing's number in the Plan.
#[derive(Default)]
struct Facts {
    moved: BTreeMap<usize, (Vec<u8>, Stat)>,
    /// Of a folder moved on FAT or exFAT: the mount its numbers are of (`Done::mount`).
    mounts: BTreeMap<usize, String>,
    left: BTreeMap<usize, String>,
    /// Moves begun and not written as done or left: the path each was to get.
    pending: BTreeMap<usize, Vec<u8>>,
}

fn facts(lines: &[Value]) -> Facts {
    let mut f = Facts::default();
    for l in lines {
        let at = |key: &str| {
            let v = l.get(key)?;
            Some((v.get("n")?.as_u64()? as usize, v))
        };
        if let Some((n, v)) = at(MOVING)
            && let Some(to) = hex_at(v, "to")
        {
            f.pending.insert(n, to);
        }
        if let Some((n, v)) = at(MOVED)
            && let Some(to) = hex_at(v, "to")
        {
            f.pending.remove(&n);
            let num = |k: &str| v[k].as_i64().unwrap_or(0);
            let st = Stat {
                dev: num("dev"),
                ino: num("ino"),
                size: num("size"),
                mtime_ns: num("mtime"),
                kind: if v["kind"] == "folder" {
                    Kind::Folder
                } else {
                    Kind::File
                },
                ..Default::default()
            };
            f.moved.insert(n, (to, st));
            if let Some(mount) = v["mount"].as_str() {
                f.mounts.insert(n, mount.to_string());
            }
        }
        if let Some((n, v)) = at(LEFT) {
            f.pending.remove(&n);
            f.left
                .insert(n, v["why"].as_str().unwrap_or_default().to_string());
        }
    }
    f
}

/// The folders the job made: number, path, and device and inode once each got its name.
struct Made {
    n: u64,
    path: Vec<u8>,
    part: Vec<u8>,
    ino: i64,
    named: Option<(i64, i64)>,
}

/// From the lines a copy onto a drive writes too (`making_folder`, `folder`), so a part-folder
/// left on the drive goes at its next writable mount by the same rule (`sweep_drive_parts`).
fn made(lines: &[Value]) -> Vec<Made> {
    let mut out: Vec<Made> = Vec::new();
    for l in lines {
        if let Some(m) = l.get("making_folder")
            && let (Some(n), Some(path), Some(part)) =
                (m["n"].as_u64(), hex_at(m, "to"), hex_at(m, "part"))
        {
            out.retain(|o| o.n != n);
            out.push(Made {
                n,
                path,
                part,
                ino: m["ino"].as_i64().unwrap_or(0),
                named: None,
            });
        }
        if let Some(m) = l.get("folder")
            && let Some(n) = m["n"].as_u64()
            && let Some(o) = out.iter_mut().find(|o| o.n == n)
        {
            o.named = Some((
                m["dev"].as_i64().unwrap_or(0),
                m["ino"].as_i64().unwrap_or(0),
            ));
        }
    }
    out
}

/// Whether what stands on the drive now is the thing of the Plan: its device and inode say it.
/// Once the drive went away the device is another number. FAT and exFAT keep no inode: the
/// system gives one, and another after a mount or when it forgot the thing; there a file's size
/// and modified time say it, and of a folder only that it is a folder.
struct Same {
    fs: FsKind,
    waited: bool,
}

impl Same {
    fn fat(&self) -> bool {
        matches!(self.fs, FsKind::Windows(WinFs::Vfat | WinFs::Exfat))
    }

    /// `Done::mount` of a thing in the open folder `dir`: for a folder on these formats only.
    fn mount_of(&self, dir: &Folder, st: &Stat) -> Option<String> {
        let folder = st.kind == Kind::Folder && self.fat();
        folder.then(|| super::new_number::mount_word(dir)).flatten()
    }

    /// As `thing`, by the inode alone.
    fn surely(&self, t: &Thing, st: &Stat) -> bool {
        t.folder == (st.kind == Kind::Folder)
            && matches!(st.kind, Kind::Folder | Kind::File)
            && st.ino == t.ino
            && (st.dev == t.dev || (self.waited && !self.fat()))
    }

    fn thing(&self, t: &Thing, st: &Stat) -> bool {
        if t.folder != (st.kind == Kind::Folder) || !matches!(st.kind, Kind::Folder | Kind::File) {
            return false;
        }
        if self.surely(t, st) {
            return true;
        }
        self.fat()
            && (t.folder
                || (t.size == Some(st.size)
                    && t.mtime_ns
                        .is_some_and(|m| same_time(self.fs, m, st.mtime_ns))))
    }
}

/// A folder things go into, with the keys of its names in any capitals.
struct Dest {
    dir: Folder,
    path: Vec<u8>,
    keys: HashSet<String>,
}

fn keys_of(dir: &Folder) -> Result<HashSet<String>, Errno> {
    Ok(dir.names()?.iter().map(|n| name_key(n)).collect())
}

/// Why one thing stays, or the error of the drive that ends the step.
enum Stays {
    Why(String),
    Drive(anyhow::Error),
}

impl From<Errno> for Stays {
    fn from(e: Errno) -> Stays {
        if of_the_drive(e) {
            Stays::Drive(away_or(e))
        } else {
            Stays::Why(plain(e))
        }
    }
}

impl From<anyhow::Error> for Stays {
    fn from(e: anyhow::Error) -> Stays {
        match e.downcast::<Refusal>() {
            Ok(r) => Stays::Why(r.text),
            Err(e) => Stays::Drive(e),
        }
    }
}

/// The old names an Undo gives back, by the thing's number; None for a move that is no Undo.
fn old_name(plan: &Plan, n: usize) -> Option<Vec<u8>> {
    plan.names.get(n).and_then(|h| hex::decode(h).ok())
}

impl Engine {
    fn drive_move_note(&self, id: i64, line: Value) -> Result<()> {
        self.files_journal().add(id, line, self.now())
    }

    pub(super) fn drive_move_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        let plan: Plan = serde_json::from_value(job.body.clone())
            .map_err(|e| anyhow!("the Plan of this job cannot be read: {e}"))?;
        match step {
            Step::Count => self.drive_move_checks(conn, who, job, &plan),
            Step::Copy => self.drive_move_things(conn, gate, job, &plan),
            _ => Ok(()),
        }
    }

    /// Every check of the Plan again, before the first rename: nothing moves when one says no.
    fn drive_move_checks(
        &self,
        conn: &Connection,
        who: &Who,
        job: &FileJob,
        plan: &Plan,
    ) -> Result<()> {
        if !who.is_owner() {
            return Err(refused(format!(
                "Only {} can change things on a drive. Nothing was changed.",
                self.owner()
            )));
        }
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        // The helper is asked here, with no lock of the drive held.
        let found = self.found_again(&cx, plan)?;
        self.checked_again(conn, &cx, job.id, plan)?;
        let dev = plan.things.first().map(|t| t.dev);
        let held = JobDrive::start(&self.config, &job.drive_to, dev)?;
        let _lock = held.file(&self.config)?;
        let shield = crate::shield::Shield::load(conn, &self.config.root)?;
        for (n, thing) in found.things.iter().enumerate() {
            let into = arrival_folder(plan, n).ok_or_else(|| refused(super::refs::PICK_FOLDER))?;
            same_place_move_allowed(&thing.path, &into)?;
            let tc = super::refs::open_to_change(self, thing)?;
            self.may_take(conn, &cx, &shield, thing, &tc)?;
        }
        old_names_free(&held.top.top, plan)?;
        self.drive_move_note(job.id, json!({"checked": found.things.len()}))
    }

    /// The renames, one thing at a time, each under the drive's lock taken for it alone.
    fn drive_move_things(
        &self,
        conn: &Connection,
        gate: &Gate,
        job: &FileJob,
        plan: &Plan,
    ) -> Result<()> {
        let place = Place::Drive(job.drive_to.clone());
        let to = plan
            .to
            .as_ref()
            .ok_or_else(|| refused(super::refs::PICK_FOLDER))?;
        let to_path = to.path_bytes();
        let lines = self.files_journal().lines(job.id);
        let waited = super::copy_sides::has_waited(&lines);
        let dev = if waited { None } else { Some(to.dev) };
        let held = JobDrive::start(&self.config, &job.drive_to, dev)?;
        let same = Same {
            fs: held.top.part.fs_kind,
            waited,
        };
        let mut f = facts(&lines);
        let mut folders = made(&lines);
        let mut dests: HashMap<Vec<u8>, Dest> = HashMap::new();
        {
            let _lock = held.file(&self.config)?;
            let root = &held.top.top;
            let fresh = f.moved.is_empty() && f.pending.is_empty() && f.left.is_empty();
            self.drive_move_settle(conn, job, plan, &held.top, &same, &mut f)?;
            if fresh {
                old_names_free(root, plan)?;
            }
            super::copy::into_saved(conn, &place, root, &to_path)?;
            let target = if to_path.is_empty() {
                root.open_self().map_err(away_or)?
            } else {
                match verify::find(root, &to_path) {
                    Ok(at) if same.thing(to, &at.stat) => {
                        at.parent.open(&at.name).map_err(away_or)?
                    }
                    Err(e) if of_the_drive(e) => return Err(away_or(e)),
                    _ => {
                        return Err(refused(format!(
                            "{} is not the folder of the Plan any more. Nothing more was moved.",
                            said(&to_path)
                        )));
                    }
                }
            };
            let keys = keys_of(&target).map_err(away_or)?;
            dests.insert(
                Vec::new(),
                Dest {
                    dir: target,
                    path: to_path.clone(),
                    keys,
                },
            );
        }
        for (n, t) in plan.things.iter().enumerate() {
            if f.moved.contains_key(&n) || f.left.contains_key(&n) {
                continue;
            }
            if gate.stopping() {
                return Err(Stopped.into());
            }
            if super::stop_asked(conn, job.id)? {
                return Err(StopAsked.into());
            }
            let _lock = held.file(&self.config)?;
            match self.drive_move_one(
                conn,
                job.id,
                plan,
                n,
                t,
                &held.top,
                &same,
                &mut dests,
                &mut folders,
            ) {
                Ok((at, st)) => {
                    crate::drives::note_changed(conn, &place, parent(&t.path_bytes()))?;
                    crate::drives::note_changed(conn, &place, parent(&at))?;
                    f.moved.insert(n, (at, st));
                }
                Err(Stays::Why(why)) => {
                    let why = why.trim_end_matches('.').to_string();
                    self.drive_move_note(job.id, json!({LEFT: {"n": n, "why": why}}))?;
                    f.left.insert(n, why);
                }
                Err(Stays::Drive(e)) => return Err(e),
            }
            conn.execute(
                "UPDATE file_jobs SET done_files=?2, skipped=?3 WHERE id=?1",
                params![job.id, f.moved.len() as i64, f.left.len() as i64],
            )?;
        }
        if let Some(of) = plan.undo_of {
            let _lock = held.file(&self.config)?;
            self.drive_take_away_made(conn, &held.top.top, &place, of)?;
        }
        Ok(())
    }

    /// One thing's move, with the drive's lock held. Gives where it is now and what it is.
    #[allow(clippy::too_many_arguments)]
    fn drive_move_one(
        &self,
        conn: &Connection,
        id: i64,
        plan: &Plan,
        n: usize,
        t: &Thing,
        top: &DriveTop,
        same: &Same,
        dests: &mut HashMap<Vec<u8>, Dest>,
        folders: &mut Vec<Made>,
    ) -> std::result::Result<(Vec<u8>, Stat), Stays> {
        let from = t.path_bytes();
        let found = match verify::find(&top.top, &from) {
            Ok(at) if at.stat.dev != top.dev() => {
                return Err(Stays::Why("it is on another disk".into()));
            }
            Ok(at) if same.thing(t, &at.stat) => at,
            Ok(_) => return Err(Stays::Why("it was replaced by something else".into())),
            Err(Errno::NOENT | Errno::NOTDIR) => {
                return Err(Stays::Why("it is not there any more".into()));
            }
            Err(e) => return Err(e.into()),
        };
        if let Err(e) = not_in_use(&from, &found.parent, &found.name, &found.stat) {
            // Said of a file that could not be opened too: a drive that is gone is not that.
            found.parent.stat(&found.name)?;
            return Err(e.into());
        }
        let rel = plan
            .layout
            .get(n)
            .and_then(|h| hex::decode(h).ok())
            .unwrap_or_default();
        self.drive_dest(conn, id, top, dests, folders, &rel, &from)?;
        let dest = dests.get_mut(&rel).expect("made just now");
        let folder = found.stat.kind == Kind::Folder;
        let own = last_name(&from).to_vec();
        let old = old_name(plan, n);
        let old_taken = |name: &[u8]| {
            Stays::Why(format!(
                "its old name {} is taken there now, so it cannot go back",
                quoted(name)
            ))
        };
        let leave = !folder && plan.taken.file == FileTaken::Leave;
        let mut name = old.clone().unwrap_or_else(|| {
            plan.arrive_as
                .get(n)
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_else(|| own.clone())
        });
        let mut tries = 0;
        let place = Place::Drive(top.part.key.clone());
        loop {
            if dest.keys.contains(&name_key(&name)) {
                if old.is_some() {
                    return Err(old_taken(&name));
                }
                if leave {
                    return Err(Stays::Why(
                        "its name is taken there, and you chose to leave such files out".into(),
                    ));
                }
                name = first_free_in(&dest.keys, &own, folder)?;
            }
            let at = join(&dest.path, &name);
            self.drive_move_note(id, json!({MOVING: {"n": n, "to": hex::encode(&at)}}))?;
            let how = match disk::rename_new_told(
                &found.parent,
                &found.name,
                &dest.dir,
                &name,
                "files_move",
                (found.stat.dev, found.stat.ino),
            ) {
                Ok(how) => how,
                // Taken in that instant: the folder is read again, and the next free name used
                // (never for an Undo).
                Err(Errno::EXIST) if tries < 5 => {
                    tries += 1;
                    dest.keys = keys_of(&dest.dir)?;
                    dest.keys.insert(name_key(&name));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let (dir, to) = (&found.parent, (&dest.dir, at.as_slice()));
            crate::safe::unsaved::renamed(conn, &place, how, (dir, &from), to);
            // A test build can stop the program here: renamed, not yet written as done.
            failpoint::hit("drive_move_renamed");
            failpoint::slow("drive_move");
            let (st, _) = after_rename(&dest.dir, &name, &found.stat);
            self.drive_moved_note(id, n, &at, &st, same.mount_of(&dest.dir, &st))?;
            dest.keys.insert(name_key(&name));
            return Ok((at, st));
        }
    }

    fn drive_moved_note(
        &self,
        id: i64,
        n: usize,
        at: &[u8],
        st: &Stat,
        mount: Option<String>,
    ) -> Result<()> {
        let mut line = json!({
            "n": n, "to": hex::encode(at), "kind": st.kind.word(), "dev": st.dev,
            "ino": st.ino, "size": st.size, "mtime": st.mtime_ns,
        });
        if let Some(mount) = mount {
            line["mount"] = json!(mount);
        }
        self.drive_move_note(id, json!({ MOVED: line }))
    }

    /// Moves begun and not written as done (a stop of the program, a drive pulled): done when
    /// the thing is at the new name and not at the old one any more; else not done, and still to
    /// do. Something else may have the old name by now: it is never taken for the thing.
    fn drive_move_settle(
        &self,
        conn: &Connection,
        job: &FileJob,
        plan: &Plan,
        top: &DriveTop,
        same: &Same,
        f: &mut Facts,
    ) -> Result<()> {
        for (n, at) in std::mem::take(&mut f.pending) {
            let Some(t) = plan.things.get(n) else {
                continue;
            };
            let from = t.path_bytes();
            let mut like_it = false;
            match verify::find(&top.top, &from) {
                // The thing itself, not moved yet. Where only its size and time, or that it is a
                // folder, can say so (FAT, exFAT), the new name is looked at too: it was free
                // before the move, so what fits there is the thing.
                Ok(old) if same.surely(t, &old.stat) => continue,
                Ok(old) => like_it = same.thing(t, &old.stat),
                Err(Errno::NOENT | Errno::NOTDIR) => {}
                Err(e) => return Err(away_or(e)),
            }
            match verify::find(&top.top, &at) {
                // One like it at both names, and nothing to tell which it is: neither is touched.
                Ok(now) if like_it && same.thing(t, &now.stat) && !same.surely(t, &now.stat) => {
                    self.drive_move_note(job.id, json!({LEFT: {"n": n, "why": AT_BOTH}}))?;
                    f.left.insert(n, AT_BOTH.into());
                }
                Ok(now) if same.thing(t, &now.stat) => {
                    let mount = same.mount_of(&now.parent, &now.stat);
                    self.drive_moved_note(job.id, n, &at, &now.stat, mount.clone())?;
                    f.mounts.extend(mount.map(|m| (n, m)));
                    let place = Place::Drive(job.drive_to.clone());
                    crate::drives::note_changed(conn, &place, parent(&from))?;
                    crate::drives::note_changed(conn, &place, parent(&at))?;
                    f.moved.insert(n, (at, now.stat));
                }
                Ok(_) | Err(Errno::NOENT | Errno::NOTDIR) => {}
                Err(e) => return Err(away_or(e)),
            }
        }
        Ok(())
    }

    /// The folder below the target one thing goes into (`rel`, "" for the target), found or
    /// made one name at a time. A folder is made under a part-name, written down, then named
    /// without replacing anything, and written down again.
    #[allow(clippy::too_many_arguments)]
    fn drive_dest(
        &self,
        conn: &Connection,
        id: i64,
        top: &DriveTop,
        dests: &mut HashMap<Vec<u8>, Dest>,
        folders: &mut Vec<Made>,
        rel: &[u8],
        from: &[u8],
    ) -> std::result::Result<(), Stays> {
        if dests.contains_key(rel) {
            return Ok(());
        }
        let not_made = |e: Errno| match Stays::from(e) {
            Stays::Why(why) => {
                Stays::Why(format!("the folder it goes into could not be made: {why}"))
            }
            drive => drive,
        };
        let src_up = parent(from);
        let mut at_rel: Vec<u8> = Vec::new();
        for comp in rel.split(|b| *b == b'/').filter(|c| !c.is_empty()) {
            let up_rel = at_rel.clone();
            at_rel = join(&at_rel, comp);
            if dests.contains_key(&at_rel) {
                continue;
            }
            let up = dests.get_mut(&up_rel).expect("made before");
            let path = join(&up.path, comp);
            let mut there = up.dir.stat_maybe(comp)?;
            if there.is_none() {
                // The folder of the same place at the source, for its mode (a Windows format
                // gives its own).
                let src_len = (src_up.len() + at_rel.len()).saturating_sub(rel.len());
                let mode = verify::find(&top.top, src_up.get(..src_len).unwrap_or(src_up))
                    .map(|s| s.stat.mode)
                    .unwrap_or(0o755);
                let part = format!(
                    "{}folder-{id}-{}",
                    String::from_utf8_lossy(crate::scan::walk::PART_FILE),
                    &blake3::hash(&path).to_hex()[..16]
                )
                .into_bytes();
                let pst = disk::make_part_folder(&up.dir, &part, (mode & 0o777) | 0o700)
                    .map_err(not_made)?;
                let n = folders.iter().map(|m| m.n + 1).max().unwrap_or(0);
                self.drive_move_note(
                    id,
                    json!({"making_folder": {
                        "n": n, "to": hex::encode(&path), "as": hex::encode(comp),
                        "part": hex::encode(&part), "dev": pst.dev, "ino": pst.ino,
                        "in": hex::encode(&up.path),
                    }}),
                )?;
                folders.push(Made {
                    n,
                    path: path.clone(),
                    part: part.clone(),
                    ino: pst.ino,
                    named: None,
                });
                match disk::rename_new_told(
                    &up.dir,
                    &part,
                    &up.dir,
                    comp,
                    "move_folder",
                    (pst.dev, pst.ino),
                ) {
                    Ok(Renamed::Saved) => {}
                    // Nothing is moved into a folder that may be gone after an unplug.
                    Ok(Renamed::Unsaved) => {
                        crate::safe::unsaved::folder_made(
                            conn,
                            &Place::Drive(top.part.key.clone()),
                            &up.dir,
                            &path,
                        )?;
                        return Err(Stays::Why(format!(
                            "the folder {} may not be saved on the drive",
                            said(&path)
                        )));
                    }
                    Err(e) => return Err(not_made(e)),
                }
                up.keys.insert(name_key(comp));
                there = up.dir.stat_maybe(comp)?;
            }
            let Some(st) = there else {
                return Err(Stays::Why("the folder it goes into is gone".into()));
            };
            if st.kind != Kind::Folder {
                return Err(Stays::Why(format!(
                    "something that is not a folder has the name {} there",
                    quoted(comp)
                )));
            }
            if st.dev != top.dev() {
                return Err(Stays::Why(
                    "the folder it goes into is on another disk".into(),
                ));
            }
            let dir = up.dir.open(comp)?;
            // Made by this job, now or just before a stop: its part-name is gone, and the folder
            // is that very one. (On FAT and exFAT, where an inode is given anew at a mount: an
            // empty one.) One that was there before is never written down as made.
            if let Some(m) = folders
                .iter_mut()
                .find(|m| m.path == path && m.named.is_none())
                && up.dir.stat_maybe(&m.part)?.is_none()
                && (st.ino == m.ino || dir.names()?.is_empty())
            {
                self.drive_move_note(
                    id,
                    json!({"folder": {"n": m.n, "to": hex::encode(&path), "dev": st.dev, "ino": st.ino}}),
                )?;
                m.named = Some((st.dev, st.ino));
                crate::drives::note_changed(
                    conn,
                    &Place::Drive(top.part.key.clone()),
                    parent(&path),
                )?;
            }
            let keys = keys_of(&dir)?;
            dests.insert(at_rel.clone(), Dest { dir, path, keys });
        }
        Ok(())
    }

    /// The Undo of a move that made folders: those that are empty again go, deepest first, each
    /// only while it is the very folder made (device and inode); any other stays.
    fn drive_take_away_made(
        &self,
        conn: &Connection,
        root: &Folder,
        place: &Place,
        of: i64,
    ) -> Result<()> {
        let Some(line) = crate::safe::history::one(conn, of)? else {
            return Ok(());
        };
        let mut made: Vec<(Vec<u8>, i64, i64)> = line.detail["made"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| Some((hex_at(m, "path")?, m["dev"].as_i64()?, m["ino"].as_i64()?)))
            .collect();
        made.sort_by_key(|m| std::cmp::Reverse(m.0.len()));
        for (path, dev, ino) in made {
            if let Ok(up) = root.open_names(&crate::drives::split_all(parent(&path)))
                && disk::remove_made_folder(&up, last_name(&path), dev, ino).unwrap_or(false)
            {
                crate::drives::note_changed(conn, place, parent(&path))?;
            }
        }
        Ok(())
    }

    /// The end of the job, however it ended: its one History line when something moved, with
    /// exactly the things moved as its items, and the words for its row.
    pub(super) fn drive_move_end(
        &self,
        conn: &Connection,
        job: &FileJob,
        state: State,
        message: &str,
    ) -> Result<String> {
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        // Written once, keyed by the job: a line written before a stop of the program is used
        // again at the next start.
        let written: Option<(i64, String)> = conn
            .query_row(
                "SELECT seq,text FROM history WHERE kind IN (?2,?3) AND json_extract(detail,'$.job')=?1
                  ORDER BY seq LIMIT 1",
                params![job.id, super::kinds::MOVED_TO, super::kinds::UNDONE],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((seq, text)) = written {
            conn.execute(
                "UPDATE file_jobs SET seq=?2 WHERE id=?1 AND seq IS NULL",
                params![job.id, seq],
            )?;
            return Ok(text);
        }
        let mut f = facts(&self.files_journal().lines(job.id));
        let waited = super::copy_sides::has_waited(&self.files_journal().lines(job.id));
        if (!f.pending.is_empty() || (waited && !f.moved.is_empty()))
            && let Err(e) = self.drive_move_look(conn, job, &plan, &mut f)
        {
            tracing::warn!(problem = %format!("{e:#}"), job = job.id, "a drive could not be looked at at the end of a move on it");
        }
        // Begun, and the drive could not be asked: neither moved nor stayed is known.
        let unsure: Vec<String> = f
            .pending
            .keys()
            .filter_map(|n| Some(said(&plan.things.get(*n)?.path_bytes())))
            .collect();
        let unsure = if unsure.is_empty() {
            String::new()
        } else {
            format!(
                " It is not known whether {} moved: look on the drive.",
                unsure.join(", ")
            )
        };
        let all = plan.things.len();
        let mut stays = String::new();
        for (n, why) in f.left.iter().take(20) {
            if let Some(t) = plan.things.get(*n) {
                stays.push_str(&format!(
                    " {} stayed: {why}.",
                    lossy(last_name(&t.path_bytes()))
                ));
            }
        }
        if f.moved.is_empty() {
            let first = if message.is_empty() {
                "Nothing was moved."
            } else {
                message
            };
            return Ok(format!("{first}{stays}{unsure}"));
        }
        let done: Vec<Done> = f
            .moved
            .iter()
            .filter_map(|(n, (to, st))| {
                Some(Done {
                    from: Some(plan.things.get(*n)?.path_bytes()),
                    to: to.clone(),
                    stat: *st,
                    mount: f.mounts.get(n).cloned(),
                })
            })
            .collect();
        let who = &job.who.name;
        let on = super::copy_sides::named_in(&self.files_journal().lines(job.id), &job.drive_to)
            .unwrap_or_else(|| self.drive_name(&job.drive_to));
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        // The folder everything came from: with a layout, the one that holds it all.
        let rel = plan
            .layout
            .first()
            .and_then(|h| hex::decode(h).ok())
            .unwrap_or_default();
        let first = plan.things[0].path_bytes();
        let from = parent(&first)
            .strip_suffix(rel.as_slice())
            .map(|f| f.strip_suffix(b"/").unwrap_or(f))
            .unwrap_or_default();
        let files = done.iter().filter(|d| d.stat.kind == Kind::File).count();
        let what = if files == done.len() {
            count(files as i64, "file", "files")
        } else if files == 0 {
            count(done.len() as i64, "folder", "folders")
        } else {
            count(done.len() as i64, "thing", "things")
        };
        let stayed = all - done.len() - f.pending.len();
        let mut text = match (plan.undo_of, done.len() == all) {
            (None, _) => format!(
                "{who} moved {what} from {} to {} on {on}.",
                said(from),
                said(&to)
            ),
            (Some(_), true) => format!(
                "{who} undid a move: {what} went back to {} on {on}.",
                said(&to)
            ),
            (Some(_), false) => format!(
                "{who} undid part of a move: {} of {} went back to {} on {on}.",
                done.len(),
                count(all as i64, "thing", "things"),
                said(&to)
            ),
        };
        if stayed > 0 {
            text.push_str(&format!(
                " {} stayed where {}.",
                count(stayed as i64, "thing", "things"),
                if stayed == 1 { "it was" } else { "they were" }
            ));
        }
        match state {
            State::Done => {}
            State::Stopped if message == super::job::STOPPED => {
                text.push_str(" Then it stopped: Stop was pressed.")
            }
            // Some of it moved: never "nothing was changed".
            _ => text.push_str(&format!(
                " Then it stopped: {}",
                message.replace(" Nothing was changed.", "")
            )),
        }
        if plan.undo_of.is_some() && done.len() < all {
            text.push_str(" The rest can still be undone from the line of the move.");
        }
        text.push_str(&stays);
        text.push_str(&unsure);
        let whole = state == State::Done && done.len() == all;
        let (kind, mut detail) = super::lines::line_of(&plan, &done, whole);
        detail[ACTION_ID] = json!(job.id);
        detail["job"] = json!(job.id);
        super::ended::say(&mut detail, state);
        let made: Vec<Value> = made(&self.files_journal().lines(job.id))
            .into_iter()
            .filter_map(|m| {
                let (dev, ino) = m.named?;
                Some(json!({"path": hex::encode(&m.path), "dev": dev, "ino": ino}))
            })
            .collect();
        if !made.is_empty() {
            detail["made"] = json!(made);
        }
        let line = self
            .history
            .add(Some(conn), self.now(), who, kind, "", &text, detail)?;
        failpoint::hit("drive_line_between");
        conn.execute(
            "UPDATE file_jobs SET seq=?2, done_files=?3, skipped=?4 WHERE id=?1",
            params![job.id, line.seq, done.len() as i64, stayed as i64],
        )?;
        Ok(text)
    }

    /// At the end, when the drive answers: what was begun is settled, and after the drive was
    /// away what moved gets the numbers it has now, so its Undo knows it again.
    fn drive_move_look(
        &self,
        conn: &Connection,
        job: &FileJob,
        plan: &Plan,
        f: &mut Facts,
    ) -> Result<()> {
        let waited = super::copy_sides::has_waited(&self.files_journal().lines(job.id));
        let dev = plan.things.first().map(|t| t.dev).filter(|_| !waited);
        let held = JobDrive::start(&self.config, &job.drive_to, dev)?;
        let _lock = held.file(&self.config)?;
        let same = Same {
            fs: held.top.part.fs_kind,
            waited,
        };
        self.drive_move_settle(conn, job, plan, &held.top, &same, f)?;
        for (n, (at, st)) in f.moved.iter_mut() {
            if let Some(t) = plan.things.get(*n)
                && let Ok(now) = verify::find(&held.top.top, at)
                && same.thing(t, &now.stat)
            {
                *st = now.stat;
                let mount = same.mount_of(&now.parent, &now.stat);
                f.mounts.extend(mount.map(|m| (*n, m)));
            }
        }
        Ok(())
    }
}

/// An Undo: every old name must be free where it goes back, or nothing moves, in words that name
/// it. Each folder is read once; one that is not there yet is made, so its names are free.
fn old_names_free(root: &Folder, plan: &Plan) -> Result<()> {
    if plan.names.is_empty() {
        return Ok(());
    }
    let mut read: HashMap<Vec<Vec<u8>>, HashMap<String, Vec<Vec<u8>>>> = HashMap::new();
    for (_, to, _) in super::overlap::arrivals(plan) {
        let (above, name) = verify::split(&to);
        if !read.contains_key(&above) {
            let mut by: HashMap<String, Vec<Vec<u8>>> = HashMap::new();
            match root.open_names(&above) {
                Ok(dir) => {
                    for n in names_in(&dir)? {
                        by.entry(name_key(&n)).or_default().push(n);
                    }
                }
                Err(Errno::NOENT | Errno::NOTDIR) => {}
                Err(e) => return Err(away_or(e)),
            }
            read.insert(above.clone(), by);
        }
        if let Some(there) = read[&above].get(&name_key(&name)) {
            crate::places::taken_name(there, &name, None).map_err(|r| {
                refused(format!(
                    "{} It cannot go back; nothing was changed.",
                    r.text
                ))
            })?;
        }
    }
    Ok(())
}
