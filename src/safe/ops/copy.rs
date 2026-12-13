//! Copy inside the Archive as a job (03 sections 4, 7 and 8; 04 E "copy"; 11 A).
//!
//! The steps, each on the worker, each journaled before it runs (`job.rs`):
//! - `count`: every chosen thing is found again on the disk (the very thing of the Plan), the
//!   folders are walked live; links and special files are left out and listed; the names of
//!   folders that arrive are settled (numbered, or inside a folder that is there, 11 A); the
//!   files and bytes are counted and the free space is checked (bytes + 1 GiB) before anything
//!   is written. The work list is one `counted` line of the journal.
//! - `snapshot`: a restore point of the Archive, as every job that changes it.
//! - `copy`: folders made with `make_new_folder`; each file written into a hidden part-file
//!   through disk.rs (`transfer::copy_across`), fingerprinted as it is written, read back and
//!   compared, then named without replacing anything. The journal gets `making` (the part-file's
//!   name, device and inode, before a byte goes in) and `made` (after it has its name). A name
//!   taken there is settled by the file answer of 11 A; the same content at that name is
//!   always already there. A restart goes on with the first file not done; a part-file left by
//!   the stop was taken away at the start (`recover_files`, by name, device and inode), and a
//!   copy that was named just before the stop is known by its device and inode.
//! - `check`: every copy made is there, the very file, with the size and time it was made with.
//! - `index`: the index learns of every folder and file made (`reindex::added_*`), in one
//!   transaction, so the pages are right at once; they read "not checked yet" until the
//!   settling scan.
//! - `end`: nothing of its own; the job's one History line is written when it ends, however
//!   it ends (done, stopped, failed), in `copy_history`.

use super::copy_list::{Counted, FolderDone, LeftOut, Replay, Work};
use super::plan::{FileTaken, FolderTaken, Plan, Taken};
use super::refs::said;
use super::{FileJob, Step};
use crate::gate::{Gate, Stopped};
use crate::paths::join;
use crate::places::Ctx;
use crate::safe::disk::{self, Folder, Kind, Stat};
use crate::safe::transfer::{self, Filled, Part};
use crate::safe::{Engine, Refusal, reindex, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashMap;

/// At most this many files in one copy job: the work list is one line of the journal.
pub const MOST_FILES: i64 = 200_000;
/// The counters of a running job are written at most this often (milliseconds).
const TICK_MS: u128 = 500;

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

fn names_of(path: &[u8]) -> Vec<Vec<u8>> {
    crate::drives::split_all(path)
}

fn last(path: &[u8]) -> Vec<u8> {
    path.rsplit(|b| *b == b'/').next().unwrap_or(&[]).to_vec()
}

/// Our own names never go into a copy: a part-file, the Safe Bin, `.zfs`.
fn ours(name: &[u8]) -> bool {
    name.starts_with(crate::scan::walk::PART_FILE)
        || name == crate::scan::walk::SAFE_BIN
        || name == b".zfs"
}

/// What a file of the work list does at its name in the folder it goes into.
enum Decided {
    /// It is copied, under this name.
    Go(Vec<u8>),
    /// The same content is at the name already.
    There(Vec<u8>),
    /// It is left out, with the words.
    Left(String),
}

/// The open folders of one job, by path, so each file does not open its way again; and the
/// names in the open folder by their key in any capitals (`db::name_key`), read once per
/// folder, so a big folder is not listed again for each file (planning AE MUST 3).
struct Dirs {
    root: Folder,
    open: Option<(Vec<u8>, Folder)>,
    keys: Option<HashMap<String, Vec<u8>>>,
}

impl Dirs {
    fn at(&mut self, path: &[u8]) -> Result<&Folder> {
        if self.open.as_ref().is_none_or(|(p, _)| p != path) {
            let dir = self
                .root
                .open_names(&names_of(path))
                .map_err(|e| anyhow!("cannot open the folder {}: {e}", said(path)))?;
            self.open = Some((path.to_vec(), dir));
            self.keys = None;
        }
        Ok(&self.open.as_ref().expect("opened above").1)
    }

    /// The name in the folder at `path` that is `name` in any capitals, if one is there.
    fn taken_as(&mut self, path: &[u8], name: &[u8]) -> Result<Option<Vec<u8>>> {
        self.at(path)?;
        if self.keys.is_none() {
            let dir = &self.open.as_ref().expect("opened above").1;
            self.keys = Some(name_keys(dir)?);
        }
        let keys = self.keys.as_ref().expect("read above");
        Ok(keys.get(&crate::db::name_key(name)).cloned())
    }

    /// A name given in the open folder now, so the names read once stay true.
    fn named(&mut self, name: &[u8]) {
        if let Some(keys) = self.keys.as_mut() {
            keys.insert(crate::db::name_key(name), name.to_vec());
        }
    }

    /// The names read once are not true any more (a folder was made, or may have been).
    fn forget(&mut self) {
        self.keys = None;
    }
}

/// The names of `dir` by their key in any capitals.
fn name_keys(dir: &Folder) -> Result<HashMap<String, Vec<u8>>> {
    Ok(dir
        .names()
        .map_err(|e| anyhow!("{e}"))?
        .into_iter()
        .map(|n| (crate::db::name_key(&n), n))
        .collect())
}

impl Engine {
    /// A copy asked to stop, cut by a stop of the program (planning AV 1): a file it was making
    /// and had named just before the stop is its own when the name holds the very file of the
    /// `making` line (device and inode); it gets its `made` line now, so the History line, its
    /// Undo and the row count it. Nothing is changed on the disk.
    pub(super) fn settle_named_copies(&self, job: &FileJob) -> Result<()> {
        let lines = self.files_journal().lines(job.id);
        let r = Replay::of(&lines);
        let root = self.root()?;
        for line in &lines {
            let Some(m) = line.get("making") else {
                continue;
            };
            let Some(n) = m.get("n").and_then(Value::as_u64).map(|n| n as usize) else {
                continue;
            };
            if r.done.contains(&n) {
                continue;
            }
            let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default();
            let (Ok(dir), Ok(name), Ok(part)) = (
                hex::decode(text("dir")),
                hex::decode(text("as")),
                hex::decode(text("part")),
            ) else {
                continue;
            };
            let (Some(dev), Some(ino)) = (
                m.get("dev").and_then(Value::as_i64),
                m.get("ino").and_then(Value::as_i64),
            ) else {
                continue;
            };
            let Ok(folder) = root.open_names(&names_of(&dir)) else {
                continue;
            };
            let Ok(Some(st)) = folder.stat_maybe(&name) else {
                continue;
            };
            if st.kind != Kind::File || (st.dev, st.ino) != (dev, ino) {
                continue;
            }
            let Ok(fd) = folder.open_file(&name) else {
                continue;
            };
            let Ok((hash, _)) = disk::hash_open(&fd) else {
                continue;
            };
            self.copy_note(
                job.id,
                json!({"made": {
                    "part": hex::encode(&part), "n": n, "to": hex::encode(join(&dir, &name)),
                    "dev": st.dev, "ino": st.ino, "size": st.size, "mtime": st.mtime_ns,
                    "hash": hex::encode(hash),
                }}),
            )?;
        }
        Ok(())
    }

    fn copy_note(&self, id: i64, line: Value) -> Result<()> {
        self.files_journal().add(id, line, self.now())
    }

    /// The work of one step of a copy job.
    pub(super) fn copy_job_step(
        &self,
        conn: &Connection,
        gate: &Gate,
        who: &crate::safe::Who,
        job: &FileJob,
        step: Step,
    ) -> Result<()> {
        let plan: Plan = serde_json::from_value(job.body.clone())
            .map_err(|e| anyhow!("the Plan of this job cannot be read: {e}"))?;
        match step {
            Step::Count => {
                if !who.is_owner() {
                    return Err(refused(format!(
                        "Changing files is for {} only in this version. Nothing was copied.",
                        self.owner()
                    )));
                }
                self.copy_count(conn, job, &plan)
            }
            Step::Snapshot => {
                let point = self.ensure_restore_point(conn)?;
                self.copy_note(job.id, json!({"restorePoint": point}))
            }
            Step::Copy => self.copy_files(conn, gate, job, &plan),
            Step::Check => self.copy_check(job),
            Step::Index => self.copy_index(conn, job),
            Step::End | Step::Bin => Ok(()),
        }
    }

    /// The count step: the work list, from the disk as it is now.
    fn copy_count(&self, conn: &Connection, job: &FileJob, plan: &Plan) -> Result<()> {
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return Err(refused(format!(
                "{} is mounted read-only, so nothing can be copied.",
                self.config.root.name
            )));
        }
        let to = plan
            .to
            .as_ref()
            .ok_or_else(|| refused(super::refs::PICK_FOLDER))?;
        let to_path = to.path_bytes();
        let target = root.open_names(&names_of(&to_path)).map_err(|_| {
            refused(format!(
                "{} is not there any more. Nothing was copied.",
                said(&to_path)
            ))
        })?;
        let tst = target.stat_self().map_err(|e| anyhow!("{e}"))?;
        if (tst.dev, tst.ino) != (to.dev, to.ino) {
            return Err(refused(format!(
                "{} changed since the Plan was made. Nothing was copied; make a new Plan.",
                said(&to_path)
            )));
        }
        // Planning AE MUST 1: the Plan waited for the worker (it lives an hour), so before
        // anything is written the rules are asked again, as `checked_again` does for an instant
        // action: nothing goes into a folder left alone, and the hidden-folder answer must still
        // be what the Plan said.
        let shield = crate::shield::Shield::load(conn, &self.config.root)?;
        super::instant::writes_into(&shield, &to_path)?;
        // With a layout, the folders below the target too (planning AS MUST 1).
        for f in super::overlap::arrival_folders(plan) {
            super::instant::writes_into(&shield, &f)?;
        }
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let now = self.path_rules(&cx, plan)?;
        if now.leaves_hidden != plan.leaves_hidden || now.enters_hidden != plan.enters_hidden {
            return Err(refused(super::guard::CHANGED_SINCE));
        }
        let mut c = Counted::default();
        let mut decided: Vec<Vec<u8>> = target.names().map_err(|e| anyhow!("{e}"))?;
        // A copy that keeps the layout (T1b-2): the folders below the target each thing goes
        // into, as folders of the work list made as needed (or gone inside when there), each
        // with its source folder's mode and time; by their path below the target.
        let mut shells: std::collections::HashMap<Vec<u8>, usize> = Default::default();
        for (i, t) in plan.things.iter().enumerate() {
            let path = t.path_bytes();
            let found = crate::safe::verify::find(&root, &path).map_err(|_| {
                refused(format!(
                    "{} is not there any more. Nothing was copied.",
                    said(&path)
                ))
            })?;
            if (found.stat.dev, found.stat.ino) != (t.dev, t.ino)
                || found.stat.kind != if t.folder { Kind::Folder } else { Kind::File }
            {
                return Err(refused(format!(
                    "{} changed since the Plan was made. Nothing was copied; make a new Plan.",
                    said(&path)
                )));
            }
            let own = last(&path);
            let rel = plan
                .layout
                .get(i)
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_default();
            if !rel.is_empty() {
                let up = self.shell_works(&root, &path, &rel, &mut shells, &mut c)?;
                self.walk(
                    &found.parent,
                    &own,
                    &path,
                    Some(up),
                    &own,
                    None,
                    plan,
                    &mut c,
                    &join(&join(&to_path, &rel), &own),
                    &shield,
                )?;
                if c.files > MOST_FILES {
                    return Err(refused(format!(
                        "This copy holds more than {MOST_FILES} files. Copy them in parts. Nothing was copied."
                    )));
                }
                continue;
            }
            // The name it arrives under at the top, settled on the disk as it is now.
            let (name, inside) = if t.folder {
                self.folder_arrival(&target, &decided, &own, plan)?
            } else {
                (own.clone(), None)
            };
            decided.push(name.clone());
            // Planning AX 4: a name other than the Plan's (taken there since) is asked of the
            // hidden-folder rules again; a different answer refuses the job, nothing written.
            let planned = plan.arrive_as.get(i).and_then(|h| hex::decode(h).ok());
            if let Some(planned) = planned
                && planned != name
            {
                let rules = super::guard::Rules::load(conn)?;
                let was = rules.take(&cx, &path, &join(&to_path, &planned));
                let now = rules.take(&cx, &path, &join(&to_path, &name));
                if !matches!((was, now), (Ok(a), Ok(b)) if a == b) {
                    return Err(refused(super::guard::CHANGED_SINCE));
                }
            }
            self.walk(
                &found.parent,
                &own,
                &path,
                None,
                &name,
                inside,
                plan,
                &mut c,
                &join(&to_path, &name),
                &shield,
            )?;
            if c.files > MOST_FILES {
                return Err(refused(format!(
                    "This copy holds more than {MOST_FILES} files. Copy them in parts. Nothing was copied."
                )));
            }
        }
        let free = crate::drives::free_space(&target)?;
        if !super::plan::enough(free, c.bytes) {
            return Err(refused(format!(
                "There is not enough free space: {} is needed, and 1 GiB is always kept free; {} is free. Nothing was copied.",
                size_words(c.bytes),
                size_words(free)
            )));
        }
        conn.execute(
            "UPDATE file_jobs SET files=?2, bytes=?3, skipped=?4, done_files=0, done_bytes=0
              WHERE id=?1",
            params![job.id, c.files, c.bytes, c.left.len() as i64],
        )?;
        self.copy_note(job.id, json!({"counted": c}))
    }

    /// The name a chosen or inner folder arrives under in `dir` (which holds `taken_names`),
    /// and the folder there it goes inside when the answer is "inside" and a folder has the
    /// name (in any capitals).
    fn folder_arrival(
        &self,
        dir: &Folder,
        taken_names: &[Vec<u8>],
        own: &[u8],
        plan: &Plan,
    ) -> Result<(Vec<u8>, Option<Folder>)> {
        let key = crate::db::name_key(own);
        let same = taken_names
            .iter()
            .find(|n| crate::db::name_key(n) == key)
            .cloned();
        if let Some(there) = same {
            // Inside: when that answer was chosen, or when the folder there is one the stopped
            // copy this one finishes made itself ("Copy the rest").
            let st = dir.stat(&there).ok().filter(|s| s.kind == Kind::Folder);
            if let Some(st) = st
                && (plan.taken.folder == FolderTaken::Inside
                    || plan.own.iter().any(|o| (o.dev, o.ino) == (st.dev, st.ino)))
            {
                let inner = dir.open(&there).map_err(|e| anyhow!("{e}"))?;
                return Ok((there, Some(inner)));
            }
            return Ok((
                super::instant::first_free_name(taken_names, own, true)?,
                None,
            ));
        }
        Ok((own.to_vec(), None))
    }

    /// The folders of a copy that keeps the layout (T1b-2): for a thing at `path` that goes into
    /// `rel` below the target, a folder work for each part of `rel` not yet listed, with the
    /// mode and time of the same folder at the source; gives the work of the last. Each goes
    /// inside a folder of its name there (never numbered), or is made.
    fn shell_works(
        &self,
        root: &Folder,
        path: &[u8],
        rel: &[u8],
        shells: &mut std::collections::HashMap<Vec<u8>, usize>,
        c: &mut Counted,
    ) -> Result<usize> {
        let up = match path.iter().rposition(|b| *b == b'/') {
            Some(cut) => &path[..cut],
            None => &b""[..],
        };
        let anchor = &up[..up.len().saturating_sub(rel.len())];
        let anchor = anchor.strip_suffix(b"/").unwrap_or(anchor);
        let mut at: Vec<u8> = Vec::new();
        let mut parent: Option<usize> = None;
        for comp in rel.split(|b| *b == b'/').filter(|p| !p.is_empty()) {
            at = join(&at, comp);
            if let Some(&n) = shells.get(&at) {
                parent = Some(n);
                continue;
            }
            let src = join(anchor, &at);
            let st = crate::safe::verify::find(root, &src)
                .map(|f| f.stat)
                .map_err(|e| anyhow!("cannot look at {}: {e}", said(&src)))?;
            let n = c.work.len();
            c.work.push(Work {
                n,
                up: parent,
                from: hex::encode(&src),
                name: hex::encode(comp),
                folder: true,
                inside: true,
                size: 0,
                mtime: st.mtime_ns,
                dev: st.dev,
                ino: st.ino,
                mode: st.mode,
            });
            shells.insert(at.clone(), n);
            parent = Some(n);
        }
        parent.ok_or_else(|| anyhow!("a layout with no folder"))
    }

    /// Walks one thing of the source live (never through a link), adding to the work list.
    /// `inside`: the folder there it goes into, when it goes inside one.
    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        parent_dir: &Folder,
        own: &[u8],
        from: &[u8],
        up: Option<usize>,
        name: &[u8],
        inside: Option<Folder>,
        plan: &Plan,
        c: &mut Counted,
        at: &[u8],
        shield: &crate::shield::Shield,
    ) -> Result<()> {
        let st = parent_dir
            .stat(own)
            .map_err(|e| anyhow!("cannot look at {}: {e}", said(from)))?;
        let n = c.work.len();
        let mut work = Work {
            n,
            up,
            from: hex::encode(from),
            name: hex::encode(name),
            folder: false,
            inside: false,
            size: st.size,
            mtime: st.mtime_ns,
            dev: st.dev,
            ino: st.ino,
            mode: st.mode,
        };
        match st.kind {
            Kind::File => {
                c.files += 1;
                c.bytes += st.size;
                c.work.push(work);
                Ok(())
            }
            Kind::Symlink | Kind::Special => {
                c.left.push(LeftOut {
                    from: hex::encode(from),
                    why: "it is a link or a special file, which is never copied".into(),
                });
                Ok(())
            }
            Kind::Folder => {
                // Planning AX 6: a folder there that this one goes inside ("Inside") is written
                // into: one left alone refuses the whole job, before anything is written.
                if inside.is_some() {
                    super::instant::writes_into(shield, at)?;
                }
                work.folder = true;
                work.inside = inside.is_some();
                work.size = 0;
                c.work.push(work);
                let dir = parent_dir
                    .open(own)
                    .map_err(|e| anyhow!("cannot open {}: {e}", said(from)))?;
                let mut names = dir
                    .names()
                    .map_err(|e| anyhow!("cannot read {}: {e}", said(from)))?;
                names.sort();
                let mut there: Vec<Vec<u8>> = match &inside {
                    Some(d) => d.names().map_err(|e| anyhow!("{e}"))?,
                    None => Vec::new(),
                };
                for child in names.iter().filter(|c| !ours(c)) {
                    let child_from = join(from, child);
                    let kind = dir.stat(child).map(|s| s.kind).unwrap_or(Kind::Special);
                    let (child_name, child_inside) = match (&inside, kind) {
                        (Some(d), Kind::Folder) => {
                            let (nm, ins) = self.folder_arrival(d, &there, child, plan)?;
                            there.push(nm.clone());
                            (nm, ins)
                        }
                        _ => (child.clone(), None),
                    };
                    self.walk(
                        &dir,
                        child,
                        &child_from,
                        Some(n),
                        &child_name,
                        child_inside,
                        plan,
                        c,
                        &join(at, &child_name),
                        shield,
                    )?;
                }
                Ok(())
            }
        }
    }

    /// The copy step: every folder and file of the work list not done yet.
    fn copy_files(&self, conn: &Connection, gate: &Gate, job: &FileJob, plan: &Plan) -> Result<()> {
        let id = job.id;
        let mut r = Replay::of(&self.files_journal().lines(id));
        let counted = r
            .counted
            .clone()
            .ok_or_else(|| anyhow!("the journal of job {id} has no work list"))?;
        let to_path = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return Err(refused(format!(
                "{} is mounted read-only, so nothing more can be copied. What was copied stays.",
                self.config.root.name
            )));
        }
        // Asked for before the first change on the disk (03 section 8).
        reindex::want_scan(conn)?;
        let (mut done_files, mut done_bytes, mut skipped) = r.done_counts();
        let mut dirs = Dirs {
            root: root.open_self().map_err(|e| anyhow!("{e}"))?,
            open: None,
            keys: None,
        };
        let mut tick = std::time::Instant::now();
        let save = |f: i64, b: i64, s: i64| -> Result<()> {
            conn.execute(
                "UPDATE file_jobs SET done_files=?2, done_bytes=?3, skipped=?4 WHERE id=?1",
                params![id, f, b, s],
            )?;
            Ok(())
        };
        save(done_files, done_bytes, skipped)?;
        // Planning AX 4: the folder each thing goes into is asked again at the copy step
        // (whether it is left alone), by the marks as they are then (read again when their
        // version changes), also after a restart. A folder refused there stays out, and so does
        // everything inside it.
        let mut shield_at = crate::marks::version(conn)?;
        let mut shield = crate::shield::Shield::load(conn, &self.config.root)?;
        let left_n: std::collections::HashSet<usize> = r.left.iter().map(|(n, _)| *n).collect();
        let mut out_folders: std::collections::HashSet<usize> = counted
            .work
            .iter()
            .filter(|w| w.folder && left_n.contains(&w.n))
            .map(|w| w.n)
            .collect();
        for w in &counted.work {
            if r.done.contains(&w.n) {
                continue;
            }
            if gate.stopping() {
                save(done_files, done_bytes, skipped)?;
                return Err(Stopped.into());
            }
            if super::stop_asked(conn, id)? {
                save(done_files, done_bytes, skipped)?;
                return Err(super::job::StopAsked.into());
            }
            let leave_out = |why: String| -> Result<()> {
                self.copy_note(id, json!({"left": {"n": w.n, "why": why}}))
            };
            if let Some(u) = w.up
                && out_folders.contains(&u)
            {
                leave_out("the folder it goes into was left out".into())?;
                if w.folder {
                    out_folders.insert(w.n);
                } else {
                    skipped += 1;
                    done_files += 1;
                    done_bytes += w.size;
                }
                r.done.insert(w.n);
                continue;
            }
            let into = match w.up {
                None => to_path.clone(),
                Some(u) => match r.folders.get(&u) {
                    Some(f) => f.to.clone(),
                    None => return Err(anyhow!("the folder of item {} was not made", w.n)),
                },
            };
            let now = crate::marks::version(conn)?;
            if now != shield_at {
                shield = crate::shield::Shield::load(conn, &self.config.root)?;
                shield_at = now;
            }
            let name = hex::decode(&w.name)?;
            // A folder it goes inside is written into too (AX 6).
            let refusal = super::instant::writes_into(&shield, &into)
                .err()
                .or_else(|| {
                    (w.folder && (w.inside || plan.taken.folder == FolderTaken::Inside))
                        .then(|| super::instant::writes_into(&shield, &join(&into, &name)).err())
                        .flatten()
                });
            if let Some(e) = refusal {
                let why = match e.downcast::<crate::safe::Refusal>() {
                    Ok(r) => r.text,
                    Err(e) => return Err(e),
                };
                leave_out(why)?;
                if w.folder {
                    out_folders.insert(w.n);
                } else {
                    skipped += 1;
                    done_files += 1;
                    done_bytes += w.size;
                }
                r.done.insert(w.n);
                continue;
            }
            if w.folder {
                let f = self.place_folder(id, &mut dirs, &r, w, &into, plan.taken)?;
                r.folders.insert(w.n, f);
                r.done.insert(w.n);
                continue;
            }
            let outcome = self.place_file(id, &mut dirs, &r, w, &into, plan.taken)?;
            match outcome {
                Some(Decided::There(_)) | Some(Decided::Left(_)) => skipped += 1,
                _ => {}
            }
            r.done.insert(w.n);
            done_files += 1;
            done_bytes += w.size;
            if tick.elapsed().as_millis() >= TICK_MS {
                save(done_files, done_bytes, skipped)?;
                tick = std::time::Instant::now();
            }
        }
        save(done_files, done_bytes, skipped)?;
        self.folder_times(&root, &counted, &r);
        Ok(())
    }

    /// 11 A test 37 (T1b-2): each folder the copy made gets its source folder's modified time,
    /// deepest first, once everything inside it arrived. Only folders it made (not one it went
    /// inside), each found again by device and inode; a time that cannot be set is only a time.
    fn folder_times(&self, root: &Folder, counted: &Counted, r: &Replay) {
        let mut made: Vec<(&Work, &FolderDone)> = counted
            .work
            .iter()
            .filter(|w| w.folder)
            .filter_map(|w| r.folders.get(&w.n).filter(|f| f.made).map(|f| (w, f)))
            .collect();
        made.sort_by_key(|(_, f)| std::cmp::Reverse(f.to.len()));
        for (w, f) in made {
            let names: Vec<Vec<u8>> =
                f.to.split(|b| *b == b'/')
                    .filter(|n| !n.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect();
            let Ok(dir) = root.open_names(&names) else {
                continue;
            };
            let same = dir
                .stat_self()
                .is_ok_and(|st| (st.dev, st.ino) == (f.dev, f.ino));
            if same && let Err(e) = disk::set_folder_mtime(&dir, w.mtime) {
                tracing::warn!(problem = %e, "a copied folder's time could not be set");
            }
        }
    }

    /// Makes one folder of the work list (or goes inside the one there), never over anything.
    fn place_folder(
        &self,
        id: i64,
        dirs: &mut Dirs,
        r: &Replay,
        w: &Work,
        into: &[u8],
        taken: Taken,
    ) -> Result<FolderDone> {
        dirs.forget();
        let dir = dirs.at(into)?;
        let name = hex::decode(&w.name)?;
        let done = |to: Vec<u8>, st: Stat, made: bool| -> Result<FolderDone> {
            self.copy_note(
                id,
                json!({"folder": {"n": w.n, "to": hex::encode(&to), "dev": st.dev, "ino": st.ino, "made": made}}),
            )?;
            Ok(FolderDone {
                to,
                dev: st.dev,
                ino: st.ino,
                made,
            })
        };
        // A restart (planning AE SHOULD 6, closed in T1b-2): the folder this job was making is
        // its own only by the device and inode written down before it got its name: at that
        // name it was made; still at its part-name, it gets its name now. A journal of an older
        // version holds no device and inode: there an empty folder at that name is taken, as
        // before.
        let mut part_made: Option<(Vec<u8>, Stat)> = None;
        if let Some(m) = r.making_folder.get(&w.n) {
            match (m.dev, m.ino) {
                (Some(dev), Some(ino)) => {
                    if let Ok(Some(st)) = dir.stat_maybe(&m.name)
                        && st.kind == Kind::Folder
                        && (st.dev, st.ino) == (dev, ino)
                    {
                        return done(join(into, &m.name), st, true);
                    }
                    if let Some(part) = &m.part
                        && let Ok(Some(st)) = dir.stat_maybe(part)
                        && st.kind == Kind::Folder
                        && (st.dev, st.ino) == (dev, ino)
                    {
                        part_made = Some((part.clone(), st));
                    }
                }
                _ => {
                    if let Ok(Some(st)) = dir.stat_maybe(&m.name)
                        && st.kind == Kind::Folder
                        && dir
                            .open(&m.name)
                            .and_then(|d| d.names())
                            .is_ok_and(|n| n.is_empty())
                    {
                        return done(join(into, &m.name), st, true);
                    }
                }
            }
        }
        let mut names = dir.names().map_err(|e| anyhow!("{e}"))?;
        if w.inside || taken.folder == FolderTaken::Inside {
            let key = crate::db::name_key(&name);
            if let Some(there) = names.iter().find(|n| crate::db::name_key(n) == key)
                && let Ok(st) = dir.stat(there)
                && st.kind == Kind::Folder
            {
                return done(join(into, there), st, false);
            }
        }
        let mode = (w.mode & 0o777) | 0o700;
        // Made under a part-name first, written down with its device and inode, then named.
        let (part, part_st) = match part_made {
            Some(p) => p,
            None => {
                let part = format!(
                    "{}folder-{id}-{}",
                    String::from_utf8_lossy(crate::scan::walk::PART_FILE),
                    w.n
                )
                .into_bytes();
                let st = disk::make_part_folder(dir, &part, mode).map_err(|e| {
                    refused(format!(
                        "The folder {} could not be made: {}. What was copied stays.",
                        super::instant::quoted(&name),
                        super::instant::plain(e)
                    ))
                })?;
                (part, st)
            }
        };
        for _ in 0..5 {
            let free = super::instant::first_free_name(&names, &name, true)?;
            self.copy_note(
                id,
                json!({"making_folder": {"n": w.n, "as": hex::encode(&free), "part": hex::encode(&part), "dev": part_st.dev, "ino": part_st.ino}}),
            )?;
            match disk::rename_new(dir, &part, dir, &free, "copy_folder") {
                Ok(()) => {
                    let st = dir.stat(&free).map_err(|e| anyhow!("{e}"))?;
                    return done(join(into, &free), st, true);
                }
                // Made by someone else in this instant: the next free name.
                Err(rustix::io::Errno::EXIST) => {
                    names = dir.names().map_err(|e| anyhow!("{e}"))?;
                }
                Err(e) => {
                    return Err(refused(format!(
                        "The folder {} could not be made: {}. What was copied stays.",
                        super::instant::quoted(&free),
                        super::instant::plain(e)
                    )));
                }
            }
        }
        Err(refused(format!(
            "The folder {} could not be made: its name kept being taken. What was copied stays.",
            super::instant::quoted(&name)
        )))
    }

    /// What a file does at `name` in `dir`: copied under it, or under the next free name, or
    /// already there (the same content), or left out (11 A). Nothing there is ever replaced.
    /// `there_as`: the name in `dir` that is `name` in any capitals, if one is (planning AE
    /// MUST 3: a name taken in any capitals is taken, as for folders and moves).
    fn decide(
        &self,
        dir: &Folder,
        name: &[u8],
        there_as: Option<Vec<u8>>,
        w: &Work,
        src: &std::os::fd::OwnedFd,
        taken: Taken,
    ) -> Result<Decided> {
        let Some(there_name) = there_as else {
            return Ok(Decided::Go(name.to_vec()));
        };
        let Some(there) = dir.stat_maybe(&there_name).map_err(|e| anyhow!("{e}"))? else {
            // Gone since the folder was read: the name is free again; taken in the next
            // instant, the naming refuses and this is asked again.
            return Ok(Decided::Go(name.to_vec()));
        };
        if there.kind == Kind::File && there.size == w.size {
            let fd = dir.open_file(&there_name).map_err(|e| anyhow!("{e}"))?;
            let theirs = disk::hash_open(&fd).map(|(h, _)| h);
            let ours = disk::hash_open(src).map(|(h, _)| h);
            if let (Ok(a), Ok(b)) = (theirs, ours)
                && a == b
            {
                return Ok(Decided::There(there_name));
            }
        }
        match taken.file {
            FileTaken::Leave => Ok(Decided::Left(format!(
                "{} is taken there by another {}",
                super::instant::quoted(&there_name),
                if there.kind == Kind::Folder {
                    "folder"
                } else {
                    "file"
                }
            ))),
            FileTaken::Number => {
                let names = dir.names().map_err(|e| anyhow!("{e}"))?;
                Ok(Decided::Go(super::instant::first_free_name(
                    &names, name, false,
                )?))
            }
        }
    }

    /// Copies one file of the work list into the folder at `into`. None: copied; else what
    /// became of it instead (already there, or left out), as written in the journal.
    fn place_file(
        &self,
        id: i64,
        dirs: &mut Dirs,
        r: &Replay,
        w: &Work,
        into: &[u8],
        taken: Taken,
    ) -> Result<Option<Decided>> {
        let from = hex::decode(&w.from)?;
        let left = |why: String| -> Result<Option<Decided>> {
            self.copy_note(id, json!({"left": {"n": w.n, "why": why}}))?;
            Ok(Some(Decided::Left(why)))
        };
        let found = match crate::safe::verify::find(&dirs.root, &from) {
            Ok(f) => f,
            Err(_) => return left("it is not there any more".into()),
        };
        if found.stat.kind != Kind::File
            || (
                found.stat.size,
                found.stat.mtime_ns,
                found.stat.dev,
                found.stat.ino,
            ) != (w.size, w.mtime, w.dev, w.ino)
        {
            return left("it changed after it was counted".into());
        }
        let src = match found.parent.open_file(&found.name) {
            Ok(fd) => fd,
            Err(e) => return left(format!("it cannot be read: {}", super::instant::plain(e))),
        };
        if disk::open_for_writing(&src) == Some(true) {
            return left("it is open in another program".into());
        }
        let name = hex::decode(&w.name)?;
        let there_as = dirs.taken_as(into, &name)?;
        let dir = dirs.at(into)?;
        let made_line = |to_name: &[u8], st: &Stat, hash: &[u8], part: &[u8]| -> Result<()> {
            self.copy_note(
                id,
                json!({"made": {
                    "part": hex::encode(part), "n": w.n, "to": hex::encode(join(into, to_name)),
                    "dev": st.dev, "ino": st.ino, "size": st.size, "mtime": st.mtime_ns,
                    "hash": hex::encode(hash),
                }}),
            )
        };
        // A restart: the copy was named just before the stop. It was read back before it was
        // named; it is known by its device and inode at the name it was to get.
        if let Some(m) = r.making.get(&w.n)
            && let Ok(Some(st)) = dir.stat_maybe(&m.to_name)
            && st.kind == Kind::File
            && (st.dev, st.ino) == (m.dev, m.ino)
            && (st.size, st.mtime_ns) == (w.size, w.mtime)
        {
            let fd = dir.open_file(&m.to_name).map_err(|e| anyhow!("{e}"))?;
            let (hash, _) = disk::hash_open(&fd).map_err(|e| anyhow!("{e}"))?;
            made_line(&m.to_name, &st, &hash, &m.part)?;
            dirs.named(&m.to_name);
            return Ok(None);
        }
        let mut to_name = match self.decide(dir, &name, there_as, w, &src, taken)? {
            Decided::Go(n) => n,
            Decided::There(n) => {
                self.copy_note(
                    id,
                    json!({"there": {"n": w.n, "to": hex::encode(join(into, &n))}}),
                )?;
                return Ok(Some(Decided::There(n)));
            }
            Decided::Left(why) => return left(why),
        };
        let free = crate::drives::free_space(dir)?;
        if free < w.size.saturating_add(crate::drives::KEEP_FREE) {
            return Err(refused(format!(
                "the disk is nearly full ({} free)",
                size_words(free)
            )));
        }
        let base = [transfer::prefix("files", id), w.n.to_string().into_bytes()].concat();
        let part_name =
            transfer::free_name(dir, &base, "-", "no free name for a part-file of the copy")?;
        let filled = transfer::copy_across(&src, &found.stat, dir, part_name, |p: &Part| {
            let mut line = super::recover::making(&crate::places::Place::Archive, into, p);
            line["making"]["n"] = json!(w.n);
            line["making"]["as"] = json!(hex::encode(&to_name));
            self.copy_note(id, line)?;
            crate::safe::failpoint::hit("files_making");
            Ok(())
        })?;
        let (part, hash) = match filled {
            Filled::Whole { part, hash } => (part, hash),
            Filled::Bad { part, removed, why } => {
                self.copy_note(
                    id,
                    json!({"dropped": {"part": hex::encode(&part.name), "removed": removed}}),
                )?;
                return left(why);
            }
        };
        let drop_part = |why: Option<String>| -> Result<()> {
            let removed = part.remove(dir).unwrap_or(false);
            self.copy_note(
                id,
                json!({"dropped": {"part": hex::encode(&part.name), "removed": removed}}),
            )?;
            if let Some(why) = why {
                self.copy_note(id, json!({"left": {"n": w.n, "why": why}}))?;
            }
            Ok(())
        };
        let mut tries = 0;
        loop {
            match part.name_as(dir, dir, &to_name, "files_copy_name") {
                Ok(()) => break,
                Err(rustix::io::Errno::EXIST) if tries < 5 => {
                    tries += 1;
                    // Taken in this instant: settled again, as before the copy, from the
                    // folder as it is now.
                    let there_as = name_keys(dir)?.remove(&crate::db::name_key(&name));
                    match self.decide(dir, &name, there_as, w, &src, taken)? {
                        Decided::Go(n) => {
                            to_name = n;
                            self.copy_note(
                                id,
                                json!({"renaming": {"n": w.n, "as": hex::encode(&to_name)}}),
                            )?;
                        }
                        Decided::There(n) => {
                            drop_part(None)?;
                            self.copy_note(
                                id,
                                json!({"there": {"n": w.n, "to": hex::encode(join(into, &n))}}),
                            )?;
                            return Ok(Some(Decided::There(n)));
                        }
                        Decided::Left(why) => {
                            drop_part(Some(why.clone()))?;
                            return Ok(Some(Decided::Left(why)));
                        }
                    }
                }
                Err(e) => {
                    drop_part(None)?;
                    return Err(refused(format!(
                        "The copy of {} could not be named: {}. What was copied so far stays",
                        said(&from),
                        super::instant::plain(e)
                    )));
                }
            }
        }
        crate::safe::failpoint::hit("files_named");
        let st = dir.stat(&to_name).unwrap_or(Stat {
            kind: Kind::File,
            size: w.size,
            mtime_ns: w.mtime,
            dev: part.dev,
            ino: part.ino,
            ..Stat::default()
        });
        // A test build can play the `made` line failing to be written after the naming.
        if crate::safe::failpoint::fails("files_made_write") {
            return Err(anyhow::anyhow!(
                "the journal could not be written: a test made it fail"
            ));
        }
        made_line(&to_name, &st, &hash, &part.name)?;
        dirs.named(&to_name);
        Ok(None)
    }
}
