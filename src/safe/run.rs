//! Running a Plan: the one call that moves files into the Safe Bin.

use super::back::{BatchDir, purge_date};
use super::disk::{self, Folder, Kind};
/// The copy that stays, as read: `pub` for `other_name_of` (T2, ruling K Q1), which tests call.
pub use super::kept::Kept;
use super::manifest::{self, Item, Line, Parent};
use super::plan::{self, PlanGroup, Thing};
use super::spot::{Place, Spot};
use super::verify::{self, Content, Look};
use super::{Engine, Lock, Refusal, Who, count, lossy, mirror, refuse, size_words};
use crate::scan::plan::Away;
use crate::shield::Shield;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use rustix::io::Errno;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;

pub use super::leftovers::{Leftover, LeftoversOutcome};

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunOutcome {
    pub batch: Option<String>,
    pub moved_items: i64,
    /// Their paths (hex), also of one whose line the manifest did not take.
    #[serde(skip)]
    pub moved_paths: Vec<String>,
    /// Files, not names: the names of one file count once (file 15 F2).
    pub moved_files: i64,
    pub bytes: i64,
    /// Second names of files that stay under another name (a merge's): moved, but no file
    /// and no space (file 15 F5).
    pub second_names: i64,
    /// Plain sentences about what stayed in its place, and why.
    pub skipped: Vec<String>,
    /// Why the clean-up stopped before the end, when it did.
    pub stopped: Option<String>,
    /// The things of the Plan left where they were because it stopped (a Stop of its job).
    pub not_moved: i64,
    pub restore_point: Option<String>,
    pub text: String,
}

/// The state of a delete Plan pressed to run as a job (T1b, planning AO 1), until its job
/// starts it: confirmed at the press, in its hour; only that job may run it.
pub const PRESSED: &str = "pressed";

/// A listed file (T15) that is not as the list showed it at its own Safe Bin move (planning's
/// words for safety S1, round 2).
pub const LEFT_CHANGED: &str = "changed since it was listed, left in place";

/// An only copy (B2) or a folder (B3) that is not as its Plan found it, at its own move.
pub const PLAN_CHANGED: &str = "changed since the Plan was made, left in place";

/// At most this many files changed since the list are named one by one in the end words.
const MOST_NAMED: usize = 20;

/// What a delete job's run looks at between things: the person's Stop, and the counts the Jobs
/// view shows (at most twice a second).
struct Watch {
    job: i64,
    last: Option<std::time::Instant>,
}

impl Watch {
    fn new(job: i64) -> Watch {
        Watch { job, last: None }
    }

    /// The words of a Stop, when one was asked for this job.
    fn stop_asked(&mut self, conn: &Connection, out: &RunOutcome) -> Result<Option<String>> {
        let state: Option<String> = conn
            .query_row("SELECT state FROM file_jobs WHERE id=?1", [self.job], |r| {
                r.get(0)
            })
            .ok();
        if state.as_deref() == Some("stopping") {
            self.progress(conn, out, true)?;
            return Ok(Some("Stop was pressed".into()));
        }
        Ok(None)
    }

    fn progress(&mut self, conn: &Connection, out: &RunOutcome, now: bool) -> Result<()> {
        let due = self
            .last
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500));
        if now || due {
            conn.execute(
                "UPDATE file_jobs SET done_files=?2, done_bytes=?3, skipped=?4 WHERE id=?1",
                params![
                    self.job,
                    out.moved_files,
                    out.bytes,
                    out.skipped.len() as i64 + out.not_moved
                ],
            )?;
            self.last = Some(std::time::Instant::now());
        }
        Ok(())
    }
}

/// The mode and owner of every folder above a path, from the top down.
pub(super) fn parents_of(root: &Folder, above: &[Vec<u8>]) -> Result<Vec<Parent>, Errno> {
    let mut out = Vec::new();
    let mut at = root.open_self()?;
    for name in above {
        let st = at.stat(name)?;
        out.push(Parent {
            mode: st.mode,
            uid: st.uid,
            gid: st.gid,
        });
        at = at.open(name)?;
    }
    Ok(out)
}

/// One answer for a Plan that is not there and for one another person made.
pub const NO_PLAN: &str =
    "That is not a Plan TidyDrive made. Make a Plan first; only a Plan can move files.";

impl Engine {
    /// Runs a Plan the engine made. `confirm` is the text of the Plan's button, which a Plan
    /// that needs the dialog must be confirmed with.
    pub fn run(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, None, || {
            let lock = self.lock()?;
            self.released_on_error(&lock, conn, plan_id, || {
                self.run_inner(&lock, conn, who, plan_id, confirm, None, None)
            })
        })
    }

    /// The run of a delete pressed as a job (`ops::delete_job`), on the worker: the same run as
    /// `run`, one delete path, with every check of the run under the lock (things_again with
    /// the job's own hold left out), the person's Stop between things and the job's counts.
    pub(crate) fn run_job(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
        job: i64,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, Some(job), || {
            let lock = self.lock()?;
            self.released_on_error(&lock, conn, plan_id, || {
                self.run_inner(&lock, conn, who, plan_id, confirm, None, Some(job))
            })
        })
    }

    /// As `run`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn run_locked(
        &self,
        lock: &Lock,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, None, || {
            self.released_on_error(lock, conn, plan_id, || {
                self.run_inner(lock, conn, who, plan_id, confirm, None, None)
            })
        })
    }

    /// As `run_locked`, for the Undo of a new folder or file (`ops::undo`), which made the
    /// delete Plan itself from the History line `of`: the run's History line says it is that
    /// Undo, so it is not one of the person's own moves and the line is undone. Only the engine
    /// calls this; nothing a page sends reaches it.
    pub(crate) fn run_undo_locked(
        &self,
        lock: &Lock,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
        of: &UndoOf,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, None, || {
            self.released_on_error(lock, conn, plan_id, || {
                self.run_inner(lock, conn, who, plan_id, confirm, Some(of), None)
            })
        })
    }

    /// A run that ends with an error while its Plan is `running` (a delete holds its folders
    /// then, `overlap::delete_holds`) is finished at once from its manifest, as a start does
    /// (`recover_locked`): the hold is let go and what moved is in the Safe Bin's books, not only
    /// after the next start (T1b, carried from T1a). The run's own error is what is said.
    fn released_on_error(
        &self,
        lock: &Lock,
        conn: &Connection,
        plan_id: &str,
        run: impl FnOnce() -> Result<RunOutcome>,
    ) -> Result<RunOutcome> {
        let out = run();
        if out.is_err() {
            let running: bool = conn
                .query_row(
                    "SELECT state='running' FROM cleanup_plans WHERE id=?1",
                    [plan_id],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if running && let Err(e) = self.recover_locked(lock) {
                tracing::error!(problem = %format!("{e:#}"), plan = plan_id, "a clean-up that stopped with an error could not be finished from its manifest; the next start does it");
            }
        }
        out
    }

    /// A refused clean-up gets its History line, after the lock is let go. The line of one that
    /// ran as a job names the job and holds the reason (`delete_job_step` reads it back).
    pub(crate) fn refusal_logged(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        job: Option<i64>,
        run: impl FnOnce() -> Result<RunOutcome>,
    ) -> Result<RunOutcome> {
        let who_name = who.name(self.owner());
        let out = run();
        if let Err(e) = &out
            && let Some(r) = e.downcast_ref::<Refusal>()
        {
            let mut detail = json!({"plan": plan_id});
            if let Some(job) = job {
                detail["job"] = json!(job);
                detail["why"] = json!(r.text);
            }
            self.log(
                Some(conn),
                &who_name,
                "refused",
                "",
                &format!("A clean-up by {who_name} was refused: {}", r.text),
                detail,
            )?;
            super::failpoint::hit("refused_line");
        }
        out
    }

    /// The checks of a run before anything moves, also asked at the press of a delete that
    /// runs as a job: the Plan is waiting (`want`), in its hour (`expires`, when asked), the
    /// person's, made on today's Main folders, and confirmed with its button.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn may_run(
        &self,
        conn: &Connection,
        who: &Who,
        state: &str,
        want: &str,
        expires: Option<i64>,
        body: &plan::PlanBody,
        confirm: &str,
    ) -> Result<()> {
        // Whose it is before anything of how it is; another person's answers as a missing one (T10).
        if body.by != who.key() {
            return refuse(NO_PLAN);
        }
        if state != want {
            return refuse("That Plan was used already. Make a new one.");
        }
        if expires.is_some_and(|e| e < self.now()) {
            return refuse(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            );
        }
        // A Main folder set or taken back since the Plan was made changes what it keeps and
        // what it calls a copy: never run on old facts (handover 12 section Y rule 7).
        if body.labels.as_deref() != Some(plan::labels_stamp(conn)?.as_str()) {
            return refuse("The Main folders changed since this Plan was made. Make a new Plan.");
        }
        if body.needs_dialog && confirm != body.button {
            return refuse(format!(
                "This clean-up must be confirmed in the Plan, with \"{}\".",
                body.button
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_inner(
        &self,
        _lock: &Lock,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
        undo: Option<&UndoOf>,
        job: Option<i64>,
    ) -> Result<RunOutcome> {
        let Some((state, expires, body)) = plan::load(conn, plan_id)? else {
            return refuse(NO_PLAN);
        };
        // A delete that runs as a job (T1b, planning AO) was pressed in its hour and confirmed
        // then; its Plan waits as `pressed` for the job, and nothing else may run it.
        let (want, hour) = if job.is_some() {
            (PRESSED, None)
        } else {
            ("open", Some(expires))
        };
        self.may_run(conn, who, &state, want, hour, &body, confirm)?;
        // A delete: the owner's, and the rules of the paths settings name and of busy jobs
        // asked again now, under the lock.
        if body.ask == plan::THINGS {
            self.things_again(conn, who, &body, job)?;
        }
        let quick: String = conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .unwrap_or_else(|_| "damaged".into());
        if quick != "ok" {
            return refuse("The index is damaged, so nothing can be moved. Put back still works.");
        }
        let Spot {
            root,
            dev: root_dev,
            ..
        } = self.spot(&Place::Archive)?;
        if root.is_read_only().unwrap_or(true) {
            return refuse(format!(
                "{} is mounted read-only, so nothing can be moved. Changes have to be allowed on the server first.",
                self.config.root.name
            ));
        }
        conn.execute(
            "UPDATE cleanup_plans SET state='running' WHERE id=?1 AND state IN ('open','pressed')",
            [plan_id],
        )?;
        let paths: Vec<Vec<u8>> = body
            .groups
            .iter()
            .flat_map(|g| g.extras.iter().map(|t| t.path_bytes()))
            .collect();
        super::reindex::want_parents(conn, paths.iter().map(Vec::as_slice))?;
        self.changed_now();
        let restore_point = match self.ensure_restore_point(conn) {
            Ok(p) => p,
            Err(e) => {
                conn.execute(
                    "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                    [plan_id],
                )?;
                return Err(e);
            }
        };
        // Making the Safe Bin and the batch: when that fails (a full disk), nothing has moved.
        let not_begun = |e: anyhow::Error| -> Result<RunOutcome> {
            conn.execute(
                "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                [plan_id],
            )?;
            refuse(format!(
                "The clean-up could not begin ({e:#}), so nothing was moved."
            ))
        };
        let bin = match self.bin(&root, true) {
            Ok(Some(b)) => b,
            Ok(None) => return not_begun(anyhow!("the Safe Bin cannot be made")),
            Err(e) => return not_begun(e),
        };
        if bin.stat_self().map_err(|e| anyhow!("{e}"))?.dev != root_dev {
            conn.execute(
                "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                [plan_id],
            )?;
            return refuse(
                "The Safe Bin is on another file system than the root, so nothing can be moved.",
            );
        }

        // A delete asks for no kept copy; a clean-up does.
        if body.ask != plan::THINGS
            && let Err(e) = self.settle_put_backs(&root, &bin, Some(conn))
        {
            return not_begun(e);
        }

        // The batch and its manifest, on the disk before the first rename.
        let id = manifest::batch_name(self.now());
        let made = bin
            .make_folder(id.as_bytes(), 0o700)
            .map_err(|e| anyhow!("cannot make a batch in the Safe Bin: {e}"))
            .and_then(|_| {
                bin.open(id.as_bytes())
                    .map_err(|e| anyhow!("cannot open the new batch: {e}"))
            })
            .and_then(|dir| {
                dir.make_folder(manifest::ITEMS, 0o700)
                    .map_err(|e| anyhow!("cannot make the batch's items folder: {e}"))
                    .map(|_| dir)
            });
        let dir = match made {
            Ok(d) => d,
            Err(e) => return not_begun(e),
        };
        bin.sync().ok();
        // Where the renames file ends now: the renames after this are the batch's to follow.
        let renames_at = match bin.stat(manifest::RENAMES) {
            Ok(st) => Some(st.size as u64),
            Err(rustix::io::Errno::NOENT) => Some(0),
            Err(_) => None,
        };
        let mut bd = BatchDir {
            dir,
            batch: manifest::Batch {
                id: id.clone(),
                created: self.now(),
                by: who.key(),
                plan: plan_id.to_string(),
                root_dev,
                items: Default::default(),
                bad_lines: 0,
                closed: false,
                renames_at,
            },
        };
        // The whole Plan goes into the manifest before anything moves. When that cannot be
        // written (a full disk), nothing has moved: a plain refusal.
        let written: Result<Vec<(usize, usize, u32)>> = (|| {
            bd.add(Line::Batch {
                batch: id.clone(),
                version: manifest::VERSION,
                created: self.now(),
                by: who.key(),
                plan: plan_id.into(),
                root_dev,
                renames_at,
                fs_kind: None,
                place: None,
            })?;
            let mut n: u32 = 0;
            let mut numbered = Vec::new();
            for (gi, g) in body.groups.iter().enumerate() {
                for (ti, t) in g.extras.iter().enumerate() {
                    bd.add(Line::Item(planned_item(n, g, t, body.retention_days)))?;
                    numbered.push((gi, ti, n));
                    n += 1;
                }
            }
            Ok(numbered)
        })();
        let numbered = match written {
            Ok(n) => n,
            Err(e) => {
                conn.execute(
                    "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                    [plan_id],
                )?;
                return refuse(format!(
                    "The Plan could not be written down before the first move ({e:#}), so nothing was moved."
                ));
            }
        };
        mirror::write(conn, &bd.batch)?;
        let items = bd.items()?;
        // The job knows its batch: a restart in the middle says what this batch moved.
        if let Some(j) = job {
            conn.execute(
                "UPDATE file_jobs SET result=json_set(coalesce(nullif(result,''),'{}'),'$.batch',?2) WHERE id=?1",
                params![j, id],
            )?;
        }
        let mut watch = job.map(Watch::new);

        let shield = Shield::load(conn, &self.config.root)?;
        let away = Away::new(&self.config.root);
        let in_bin = mirror::in_bin_paths(conn, &self.config.root.path)?;
        let mut out = RunOutcome {
            batch: Some(id.clone()),
            restore_point,
            ..Default::default()
        };
        let mut keeper_cache: HashMap<Vec<u8>, Result<(Content, disk::Stat), String>> =
            HashMap::new();
        let mut moved_detail = Vec::new();
        let mut since_write = 0;
        // The names of each file in this batch, and whether each file may go whole: an extra
        // with several names goes with all of them or stays whole (file 15 F4), checked again
        // here against the link count on the disk now.
        let mut batch_names: HashMap<(i64, i64), i64> = HashMap::new();
        for g in &body.groups {
            for t in g
                .extras
                .iter()
                .filter(|t| t.kind == "file" && t.role != plan::SECOND_NAME)
            {
                *batch_names.entry((t.dev, t.ino)).or_default() += 1;
            }
        }
        // Not for only-copy Plans, nor for the Undo of something made (3b: `undo`).
        // A delete of chosen things looked at every name already, under this lock
        // (`still_as_planned`), with the words for them.
        let whole_rule = !body.only_copy && undo.is_none() && body.ask != plan::THINGS;
        // Everything this run takes: a second name's keeper must lie outside all of it.
        let taken: std::collections::HashSet<Vec<u8>> = body
            .groups
            .iter()
            .flat_map(|g| g.extras.iter().map(Thing::path_bytes))
            .collect();
        // A delete's record of names by device and inode (F6), read at each move.
        let names_by_inode = super::ops::names::by_inode(&body.names);
        // B2 (ruling CK): the change time of each chosen file as its Plan saw it, and the change
        // times this run's own moves make under a file's other names.
        let ctimes: HashMap<&str, i64> = body
            .facts
            .iter()
            .filter_map(|f| Some((f.path.as_str(), f.ctime_ns?)))
            .collect();
        let mut own = super::ops::held::OwnMoves::default();
        // T15, a delete from a list (safety S1, round 2): each listed file by its path, looked
        // at again at its own Safe Bin move; one changed since the list stays, by name.
        let listed_by_path: HashMap<Vec<u8>, &super::ops::things::Listed> = body
            .listed
            .iter()
            .map(|l| (hex::decode(&l.path).unwrap_or_default(), l))
            .collect();
        let mut changed_since_listed: Vec<String> = Vec::new();
        let mut changed_since_plan: Vec<String> = Vec::new();
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut whole: HashMap<(i64, i64), Option<String>> = HashMap::new();
        let mut moved_inodes: std::collections::HashSet<(i64, i64)> = Default::default();
        for (gi, g) in body.groups.iter().enumerate() {
            let ns: Vec<(usize, u32)> = numbered
                .iter()
                .filter(|x| x.0 == gi)
                .map(|x| (x.1, x.2))
                .collect();
            if out.stopped.is_some() {
                for (_, n) in &ns {
                    bd.add(Line::NotMoved {
                        n: *n,
                        at: self.now(),
                        why: "the clean-up stopped".into(),
                    })
                    .ok();
                    out.not_moved += 1;
                }
                continue;
            }
            // The copy that stays, read again now. An only copy (finding 0) has none. For a
            // second name: the other name of the same file, proved on the disk by device and
            // inode (ruling K Q1).
            let names_group =
                !g.extras.is_empty() && g.extras.iter().all(|t| t.role == plan::SECOND_NAME);
            // Before any word of the copy that stays: it may be out of their sight since the Plan.
            if matches!(who, Who::Family { .. }) && !g.keepers.is_empty() {
                let seen = crate::access::Seen::of_key(conn, &who.key())?;
                if !seen.is_some_and(|s| g.keepers.iter().any(|k| s.sees(&k.path_bytes()))) {
                    let first = lossy(&g.extras[0].path_bytes());
                    let why = "it is not in your folders";
                    out.skipped.push(format!("{first} stays: {why}."));
                    for (_, n) in &ns {
                        bd.add(Line::NotMoved {
                            n: *n,
                            at: self.now(),
                            why: why.into(),
                        })
                        .ok();
                    }
                    continue;
                }
            }
            let keeper = if body.only_copy || (g.group == 0 && !names_group) {
                None
            } else if names_group {
                match other_name_in(Some(conn), &root, g, &taken, &in_bin) {
                    Ok(k) => Some(k),
                    Err(why) => {
                        let first = lossy(&g.extras[0].path_bytes());
                        out.skipped.push(format!("{first} stays: {why}."));
                        for (_, n) in &ns {
                            bd.add(Line::NotMoved {
                                n: *n,
                                at: self.now(),
                                why: why.clone(),
                            })
                            .ok();
                        }
                        continue;
                    }
                }
            } else {
                match self.check_keepers(conn, &root, g, &mut keeper_cache) {
                    Ok(k) => Some(k),
                    Err(why) => {
                        let first = lossy(&g.extras[0].path_bytes());
                        out.skipped.push(format!("{first} stays: {why}."));
                        for (_, n) in &ns {
                            bd.add(Line::NotMoved {
                                n: *n,
                                at: self.now(),
                                why: why.clone(),
                            })
                            .ok();
                        }
                        continue;
                    }
                }
            };
            for (ti, n) in ns {
                // A delete job: the person's Stop is looked at before each thing, and what is
                // left stays where it is (planning AO 4).
                if out.stopped.is_none()
                    && let Some(w) = watch.as_mut()
                    && let Some(why) = w.stop_asked(conn, &out)?
                {
                    out.stopped = Some(why);
                }
                if out.stopped.is_some() {
                    bd.add(Line::NotMoved {
                        n,
                        at: self.now(),
                        why: "the clean-up stopped".into(),
                    })
                    .ok();
                    out.not_moved += 1;
                    continue;
                }
                let t = &g.extras[ti];
                let path = t.path_bytes();
                let shown = lossy(&path);
                let skip = |bd: &mut BatchDir, out: &mut RunOutcome, why: String| -> Result<()> {
                    out.skipped.push(format!("{shown} stays: {why}."));
                    // Best effort: an item left without a line is recorded as not moved later.
                    bd.add(Line::NotMoved {
                        n,
                        at: self.now(),
                        why,
                    })
                    .ok();
                    Ok(())
                };
                // As they are now, also in what they see, by whatever road it was asked: a folder
                // hidden or shared since, or the copy or the other name that stays out of their
                // sight.
                let mut may = who.may_touch(&path) && who.may_touch_now(conn, &path)?;
                if may && matches!(who, Who::Family { .. }) {
                    may = crate::access::Seen::of_key(conn, &who.key())?.is_some_and(|seen| {
                        seen.may_change(&path)
                            && keeper.as_ref().is_none_or(|k| seen.sees(&k.path))
                            && super::ops::names::kept_in_sight(&body.names, &path, &seen)
                    });
                }
                if !may {
                    skip(&mut bd, &mut out, "it is not in your folders".into())?;
                    continue;
                }
                // Nor a folder that is, or holds, one a setting names: hidden, a person's or shared.
                if t.kind == "folder" && super::ops::guard::holds_a_setting(conn, who, &path)? {
                    skip(&mut bd, &mut out, super::ops::guard::settings_hold_why())?;
                    continue;
                }
                if in_bin.contains(&path) {
                    skip(&mut bd, &mut out, "it is in the Safe Bin already".into())?;
                    continue;
                }
                if away.uncounted_place(&path, t.kind == "folder")
                    && !self.config.safety.removable_allow_changes
                {
                    skip(
                        &mut bd,
                        &mut out,
                        "it is on a removable drive that may not be changed".into(),
                    )?;
                    continue;
                }
                let found = match verify::find(&root, &path) {
                    Ok(f) => f,
                    Err(Errno::NOENT) => {
                        skip(&mut bd, &mut out, "it is not there any more".into())?;
                        continue;
                    }
                    Err(Errno::LOOP) | Err(Errno::NOTDIR) => {
                        skip(
                            &mut bd,
                            &mut out,
                            "a folder on its way is now a link".into(),
                        )?;
                        continue;
                    }
                    Err(e) => {
                        skip(&mut bd, &mut out, format!("it cannot be found ({e})"))?;
                        continue;
                    }
                };
                let want = if t.kind == "folder" {
                    Kind::Folder
                } else {
                    Kind::File
                };
                if found.stat.kind == Kind::Symlink {
                    skip(
                        &mut bd,
                        &mut out,
                        "it is a link, which is never followed or moved".into(),
                    )?;
                    continue;
                }
                if found.stat.kind != want {
                    skip(
                        &mut bd,
                        &mut out,
                        "it was replaced by something else".into(),
                    )?;
                    continue;
                }
                if found.stat.dev != root_dev {
                    skip(
                        &mut bd,
                        &mut out,
                        "it is on another file system than the Safe Bin".into(),
                    )?;
                    continue;
                }
                // A folder that goes whole after things of this batch inside it (a whole copy
                // after its files): only when each of those went, so nothing that stayed for
                // a reason is taken along with it.
                if t.kind == "folder"
                    && bd.batch.items.values().any(|s| {
                        s.item.n != n
                            && crate::paths::below(&s.item.path_bytes(), &path)
                            && s.state != manifest::State::Moved
                    })
                {
                    skip(
                        &mut bd,
                        &mut out,
                        "something in it stayed, so the folder stays too".into(),
                    )?;
                    continue;
                }
                // A delete: the names of its files, looked at again at the move itself, narrowing
                // the window after the check under the lock (safety NIT 2): each file with more
                // than one name is as the Plan found it, and its other names are still that very
                // file (F6).
                if body.ask == plan::THINGS
                    && let Some(why) = super::ops::names::still_as_planned(
                        &root,
                        &found.parent,
                        &found.name,
                        &found.stat,
                        &path,
                        &names_by_inode,
                    )
                {
                    skip(&mut bd, &mut out, why)?;
                    continue;
                }
                let second_name = t.role == plan::SECOND_NAME;
                if whole_rule && !second_name && t.kind == "file" && found.stat.nlink > 1 {
                    let inode = (found.stat.dev, found.stat.ino);
                    if let std::collections::hash_map::Entry::Vacant(e) = whole.entry(inode) {
                        e.insert(self.names_outside(conn, &id, &found.stat, &batch_names)?);
                    }
                    if let Some(why) = whole[&inode].clone() {
                        skip(&mut bd, &mut out, why)?;
                        continue;
                    }
                }
                let look = Look {
                    now: self.now(),
                    // A delete names these very things and can be put back: the 24-hour rule
                    // is for clean-ups by rules and findings (03 section 6).
                    not_recent: body.ask != plan::THINGS,
                    not_in_use: true,
                    shield: Some((&shield, path.clone())),
                    dev: Some(root_dev),
                };
                let content = match verify::content(&found.parent, &found.name, &found.stat, &look)
                {
                    Ok(c) => c,
                    Err(why) => {
                        skip(&mut bd, &mut out, why)?;
                        continue;
                    }
                };
                // A listed file as the list showed it, at its own move: size, modified time and
                // inode, and the content where the scan had its hash. A sync app may have written
                // it since the run began; then it is left where it is, not moved.
                if let Some(l) = listed_by_path.get(&path) {
                    let st = &found.stat;
                    let changed = st.size != l.size
                        || st.mtime_ns != l.mtime_ns
                        || st.ino != l.ino
                        || l.hash
                            .as_ref()
                            .is_some_and(|h| *h != hex::encode(&content.hash));
                    if changed {
                        changed_since_listed.push(shown.clone());
                        skip(&mut bd, &mut out, format!("it {LEFT_CHANGED}"))?;
                        continue;
                    }
                }
                // An only copy is the very thing of the Plan, at its own move (ruling CK, B2): by
                // device, inode, size and time, and by its content where the Plan read it; a
                // Plan of chosen things reads none, so there the change time tells of a write. A
                // folder holds what the Plan wrote down (B3). Else it is left, by name.
                if g.group == 0 && !second_name {
                    // Looked at again after the read, which can take long for a big file.
                    let after = found.parent.stat(&found.name).unwrap_or_default();
                    let st = &after;
                    let same = (st.dev, st.ino) == (t.dev, t.ino)
                        && (t.kind == "folder" || (st.size, st.mtime_ns) == (t.size, t.mtime_ns))
                        && body
                            .only
                            .as_ref()
                            .map_or(body.ask != plan::ONLY, |o| o.is_still(st, &content.hash))
                        && (t.kind == "folder"
                            || body.ask != plan::THINGS
                            || ctimes.get(t.path.as_str()) == Some(&own.ctime(st)));
                    if !same {
                        changed_since_plan.push(shown.clone());
                        skip(&mut bd, &mut out, format!("it {PLAN_CHANGED}"))?;
                        continue;
                    }
                    if t.kind == "folder" {
                        super::failpoint::slow("bin_folder_look");
                        let was = body.held.iter().find(|h| h.path == t.path);
                        let none = Default::default();
                        let now = super::ops::held::look(conn, root_id, &root, &path, &none, &own)?;
                        if let Some(why) = super::ops::held::why_it_stays(was, &now) {
                            changed_since_plan.push(shown.clone());
                            skip(&mut bd, &mut out, why)?;
                            continue;
                        }
                    }
                }
                if let Some(k) = &keeper {
                    // The copy that stays, looked at again just before this move: the same
                    // file, not changed or gone while the copies before were moved.
                    let still =
                        verify::find(&root, &k.path).is_ok_and(|f| f.stat.same_thing(&k.stat));
                    if !still {
                        keeper_cache.remove(&k.path);
                        skip(
                            &mut bd,
                            &mut out,
                            "the copy that stays changed during the clean-up".into(),
                        )?;
                        continue;
                    }
                    if !second_name && content.hash != k.hash {
                        skip(
                            &mut bd,
                            &mut out,
                            "it is not the same as the copy that stays any more".into(),
                        )?;
                        continue;
                    }
                    if second_name {
                        // A second name goes only while the file stays under its other name.
                        if content.inodes.is_disjoint(&k.inodes) {
                            skip(
                                &mut bd,
                                &mut out,
                                "its other name is not the same file any more".into(),
                            )?;
                            continue;
                        }
                    } else if !content.inodes.is_disjoint(&k.inodes) {
                        skip(&mut bd, &mut out, "it and the copy that stays are two names of the same file, not two copies".into())?;
                        continue;
                    }
                }
                let (above, _) = verify::split(&path);
                let parents = match parents_of(&root, &above) {
                    Ok(p) => p,
                    Err(e) => {
                        skip(
                            &mut bd,
                            &mut out,
                            format!("its folder cannot be read ({e})"),
                        )?;
                        continue;
                    }
                };
                let mut item = planned_item(n, g, t, body.retention_days);
                item.parents = parents;
                item.size = found.stat.size;
                item.mtime_ns = found.stat.mtime_ns;
                item.mode = found.stat.mode;
                item.uid = found.stat.uid;
                item.gid = found.stat.gid;
                item.dev = found.stat.dev;
                item.ino = found.stat.ino;
                item.hash = hex::encode(&content.hash);
                item.files = content.files;
                item.bytes = content.bytes;
                item.keeper = keeper.as_ref().map(|k| hex::encode(&k.path));
                item.keeper_ino = keeper
                    .as_ref()
                    .filter(|_| t.kind == "file")
                    .and_then(|k| k.inodes.iter().next().map(|i| i.1));
                super::failpoint::slow("bin_move");
                // A test build can make the n-th thing stay, as a file opened in another
                // program in that instant does (TIDYDRIVE_FAILSTEP=bin_stays:n).
                if super::failpoint::fails("bin_stays") {
                    out.skipped
                        .push(format!("{shown} stays: it is open in another program."));
                    continue;
                }
                let moved = self.move_in(&mut bd, &items, &found, &item, body.retention_days)?;
                match moved {
                    // It is in the Safe Bin, so it counts as the others do; nothing comes after it.
                    MoveIn::MovedLast(why) => out.stopped = Some(why),
                    MoveIn::Moved => {
                        if t.kind == "file"
                            && found.stat.nlink > 1
                            && let Ok(now) = items.stat(n.to_string().as_bytes())
                        {
                            own.moved(&found.stat, now.ctime_ns);
                        }
                    }
                    MoveIn::Stays(why) => {
                        out.skipped.push(format!("{shown} stays: {why}."));
                        continue;
                    }
                    MoveIn::Stopped(why) => {
                        // It stayed, and so does all that is left.
                        out.not_moved += 1;
                        out.stopped = Some(why);
                        continue;
                    }
                }
                out.moved_items += 1;
                out.moved_paths.push(item.path.clone());
                // A test build can play an error part-way (TIDYDRIVE_FAILSTEP=delete_run_error:n).
                if super::failpoint::fails("delete_run_error") {
                    return Err(anyhow!("a test made the run fail part-way"));
                }
                if second_name {
                    out.second_names += 1;
                } else if t.kind != "file" || moved_inodes.insert((item.dev, item.ino)) {
                    out.moved_files += item.files;
                    out.bytes += item.bytes;
                }
                // A delete's folder (F6): its second names went with it and freed nothing, and a
                // file whose every name went counts once.
                if t.kind == "folder" && !body.names.is_empty() {
                    let (seconds, again, bytes) =
                        super::ops::names::in_folder(&body.names, &t.path_bytes());
                    out.second_names += seconds;
                    out.moved_files = (out.moved_files - seconds - again).max(0);
                    out.bytes = (out.bytes - bytes).max(0);
                }
                if moved_detail.len() < 1000 {
                    moved_detail.push(json!({
                        "n": n,
                        "path": shown,
                        // What went, by its path, so a part of an Undo counts as that part
                        // (`undone_map`; planning AX 5).
                        "from": hex::encode(&path),
                        "original_date": item.mtime_ns / 1_000_000_000,
                        "kept": keeper.as_ref().map(|k| lossy(&k.path)),
                    }));
                }
                if let Some(w) = watch.as_mut() {
                    w.progress(conn, &out, false)?;
                }
                since_write += 1;
                if since_write >= 200 {
                    mirror::write(conn, &bd.batch)?;
                    super::failpoint::hit("db_commit");
                    since_write = 0;
                }
            }
        }
        mirror::write(conn, &bd.batch)?;
        super::failpoint::hit("db_commit");
        self.went_to_bin(conn, root_id, &root, &bd.batch);
        if let Some(w) = watch.as_mut() {
            w.progress(conn, &out, true)?;
        }
        conn.execute(
            "UPDATE cleanup_plans SET state='ran' WHERE id=?1",
            [plan_id],
        )?;
        // As they are called now: they can get another name while a long run goes on.
        let who_name = Who::from_key(conn, &who.key())?
            .unwrap_or_else(|| who.clone())
            .name(self.owner());
        // A run that moved nothing never reads as one that worked.
        let nothing = out.moved_items == 0;
        let mut text = if nothing {
            format!(
                "Nothing was moved to the Safe Bin. All that {who_name} asked for stayed where it was."
            )
        } else {
            format!(
                "{who_name} moved {} ({}) to the Safe Bin, kept {}.",
                count(out.moved_files, "file", "files"),
                size_words(out.bytes),
                manifest::retention_word(body.retention_days)
            )
        };
        if out.second_names > 0 {
            text.push_str(&format!(
                " {} of files that stay went too: they freed no space.",
                count(out.second_names, "second name", "second names")
            ));
        }
        if nothing
            && changed_since_listed.is_empty()
            && changed_since_plan.is_empty()
            && let Some(why) = out.skipped.first()
        {
            text.push_str(&format!(" The first reason: {why}"));
        } else if !nothing && !out.skipped.is_empty() {
            text.push(' ');
            text.push_str(&stayed_words(out.skipped.len() as i64));
        }
        // Each listed file that changed is named, in the end words and so in History.
        for shown in changed_since_listed.iter().take(MOST_NAMED) {
            text.push_str(&format!(" {shown} {LEFT_CHANGED}."));
        }
        // Ruling CE: the rest are counted in one sentence that reads well.
        let more = changed_since_listed.len().saturating_sub(MOST_NAMED);
        if more == 1 {
            text.push_str(" 1 more file changed since it was listed and was left in place.");
        } else if more > 1 {
            text.push_str(&format!(
                " {more} more files changed since they were listed and were left in place."
            ));
        }
        // The same for only copies and folders that changed since their Plan (CK, B2 and B3).
        for shown in changed_since_plan.iter().take(MOST_NAMED) {
            text.push_str(&format!(" {shown} {PLAN_CHANGED}."));
        }
        match changed_since_plan.len().saturating_sub(MOST_NAMED) {
            0 => {}
            1 => text.push_str(" 1 more thing changed since the Plan and was left in place."),
            more => text.push_str(&format!(
                " {more} more things changed since the Plan and were left in place."
            )),
        }
        if let Some(why) = &out.stopped {
            if nothing {
                text.push_str(&format!(" The clean-up stopped early: {why}."));
            } else if out.not_moved > 0 {
                text.push_str(&format!(
                    " The clean-up stopped early: {why}. {} stayed where {}. Everything moved so far can be put back.",
                    count(out.not_moved, "thing", "things"),
                    if out.not_moved == 1 { "it was" } else { "they were" }
                ));
            } else {
                text.push_str(&format!(
                    " The clean-up stopped early: {why}. Everything moved so far can be put back."
                ));
            }
        }
        if body.only_copy {
            // Only of what moved: nothing is said when nothing did (group 4 panel, safety S3).
            match out.moved_items {
                0 => {}
                1 => {
                    text.push_str(" It was the only copy, so it stays until it is deleted by hand.")
                }
                _ => text.push_str(
                    " They were the only copies, so they stay until they are deleted by hand.",
                ),
            }
        } else if out.moved_items > 0
            && body.retention_days != manifest::NEVER
            && let Some(words) = only_copies_words(&body)
        {
            text.push(' ');
            text.push_str(words);
        }
        // The Undo's own words only when something moved (design MUST 1); otherwise the run's
        // sentence says what stayed.
        // Only copies stay until deleted by hand; an Undo of a copy can move extras too (T1a),
        // which are kept like any extra, so the words say which.
        // Planning AX 5: an Undo that moved only a part says so in the run's own words (what
        // went and what stayed), and its line names only what went, so the rest can be undone
        // again from the line it undoes.
        // (A run can stop at its very last thing, after that one moved.)
        let whole_undo = out.skipped.is_empty()
            && (out.stopped.is_none() || out.moved_items == numbered.len() as i64)
            && !undo.is_some_and(|u| u.part);
        if let Some(u) = undo.filter(|_| out.moved_items > 0 && !whole_undo) {
            text.push_str(&format!(
                " This was the Undo of {}, in part: what stayed can be undone again from that line.",
                u.what
            ));
        }
        if let Some(u) = undo.filter(|_| out.moved_items > 0 && whole_undo) {
            let by_hand = body.only_copy
                || body.retention_days == manifest::NEVER
                || body.groups.iter().all(|g| g.group == 0);
            text = if by_hand {
                format!(
                    "{who_name} undid {}: it is in the Safe Bin, until it is deleted by hand. Put back makes it again.",
                    u.what
                )
            } else {
                let mut t = format!(
                    "{who_name} undid {}: it is in the Safe Bin, kept {}. Put back makes it again.",
                    u.what,
                    manifest::retention_word(body.retention_days)
                );
                if let Some(words) = only_copies_words(&body) {
                    t.push(' ');
                    t.push_str(words);
                }
                t
            };
            if let Some(why) = &out.stopped {
                text.push_str(&format!(" But {why}."));
            }
        }
        out.text = text.clone();
        let mut detail = json!({
            "items": moved_detail,
            "skipped": out.skipped.iter().take(1000).collect::<Vec<_>>(),
            "files": out.moved_files,
            "bytes": out.bytes,
            "retention_days": body.retention_days,
            "restore_point": out.restore_point,
        });
        if let Some(u) = undo {
            // The Undo of something made: not one of the person's moves (safety NIT 9), and,
            // when it moved what was made, that History line is undone (`ops::undo`).
            // All of it went: the whole line is undone. Only a part: `items` (with `from`)
            // say which, and the rest can be undone again (planning AX 5).
            if whole_undo {
                detail["undo"] = json!(true);
            } else {
                detail["undo_part"] = json!(true);
            }
            if out.moved_items > 0 {
                detail["of"] = json!(u.seq);
            }
        }
        self.log(Some(conn), &who_name, "moved", &id, &text, detail)?;
        // After the History line: a stop between the two gives the line twice, never not at all.
        bd.add(Line::Closed { at: self.now() }).ok();
        Ok(out)
    }

    /// What a run moved is out of the index at once, and the marks of what stays are right: a
    /// person's own delete needs no pass for that. More files than one write takes are left to
    /// the pass, which takes them out in small writes. A failure changes nothing: the folders
    /// are on the pass's list since before the first move.
    fn went_to_bin(&self, conn: &Connection, root_id: i64, root: &Folder, batch: &manifest::Batch) {
        let moved: Vec<&Item> = (batch.items.values())
            .filter(|s| s.state == manifest::State::Moved)
            .map(|s| &s.item)
            .collect();
        if moved.is_empty() {
            return;
        }
        let files: i64 = moved.iter().map(|i| i.files.max(1)).sum();
        let at_once = super::failpoint::block(crate::scan::part::AT_ONCE as usize) as i64;
        if files <= at_once {
            let went: Vec<super::reindex::Went> = (batch.items.values())
                .filter(|s| s.state == manifest::State::Moved)
                .map(|s| super::reindex::Went {
                    path: s.item.path_bytes(),
                    hash: hex::decode(&s.item.hash).unwrap_or_default(),
                    ctime: s.bin_ctime,
                })
                // Something new can have the name already; the pass sees what it is.
                .filter(|w| matches!(verify::find(root, &w.path), Err(Errno::NOENT)))
                .collect();
            let done = if super::failpoint::fails("bin_rows") {
                Err(anyhow::anyhow!("a test made it fail"))
            } else {
                super::reindex::went(conn, &self.config, root_id, &went)
            };
            if let Err(e) = done {
                // The rows stay, and the pages say "in the Safe Bin" on them, until the pass.
                tracing::warn!(problem = %format!("{e:#}"), "what went to the Safe Bin is taken out of the index by the pass");
                self.changed_now();
                return;
            }
        } else {
            self.changed_now();
            self.settle_soon();
            return;
        }
        self.marks_now(conn);
    }

    /// Announce, move, record: the one way a thing goes into the Safe Bin, after every check
    /// on it was made. A stop between any two steps is finished at the next start.
    pub(super) fn move_in(
        &self,
        bd: &mut BatchDir,
        items: &Folder,
        found: &verify::Found,
        item: &Item,
        retention_days: i64,
    ) -> Result<MoveIn> {
        let n = item.n;
        let announced = bd
            .add(Line::Item(item.clone()))
            .and_then(|_| bd.add(Line::Moving { n, at: self.now() }));
        if let Err(e) = announced {
            if let Some(s) = bd.batch.items.get_mut(&n) {
                s.state = manifest::State::Planned;
            }
            return Ok(MoveIn::Stopped(format!(
                "the manifest could not be written ({e})"
            )));
        }
        super::failpoint::hit("journal_write");
        let key = n.to_string().into_bytes();
        // Looked at before its fingerprint was read, and again now: still the same five facts.
        let as_read = found.stat.kind == Kind::File
            && (found.parent.stat(&found.name))
                .is_ok_and(|st| st.five_facts() == found.stat.five_facts());
        if let Err(e) = disk::rename_new(&found.parent, &found.name, items, &key, "rename") {
            let why = match e {
                Errno::NOSPC | Errno::DQUOT => "the disk is full".to_string(),
                Errno::XDEV => "it is on another file system".to_string(),
                Errno::INVAL => {
                    "this file system cannot rename without the risk of replacing something"
                        .to_string()
                }
                other => format!("the rename failed ({other})"),
            };
            // Was it moved after all (the error came after the rename)? Then it is never said to
            // have stayed.
            if items.stat(&key).is_ok_and(|st| st.ino == found.stat.ino) {
                let path = item.path_bytes();
                let up = crate::shield::parent(&path);
                super::unsaved::note_near_later(&Place::Archive, &found.parent, up);
                if let Err(e) = self.record_moved(bd, n, found.stat.ino, None, retention_days) {
                    return Ok(MoveIn::MovedLast(NOT_WRITTEN.replace("{}", &e.to_string())));
                }
                return Ok(MoveIn::MovedLast(format!(
                    "the last one moved may not be saved on the disk ({e})"
                )));
            }
            bd.add(Line::NotMoved {
                n,
                at: self.now(),
                why: why.clone(),
            })
            .ok();
            return Ok(MoveIn::Stopped(why));
        }
        super::failpoint::hit("after_rename");
        let now_in_bin = items.stat(&key);
        let ctime = (now_in_bin.as_ref().ok())
            .filter(|st| as_read && st.same_thing(&found.stat))
            .map(|st| st.ctime_ns);
        if !now_in_bin.is_ok_and(|st| st.ino == found.stat.ino) {
            // Something was swapped in at the last moment: it goes straight back.
            match disk::rename_new(items, &key, &found.parent, &found.name, "rename") {
                Ok(()) => bd.add(Line::NotMoved {
                    n,
                    at: self.now(),
                    why: "it was replaced at the last moment".into(),
                })?,
                Err(_) => {
                    self.record_moved(
                        bd,
                        n,
                        now_in_bin.map(|s| s.ino).unwrap_or(0),
                        None,
                        retention_days,
                    )?;
                    self.hold(
                        bd,
                        n,
                        "it was replaced at the last moment and could not go back",
                    )?;
                }
            }
            return Ok(MoveIn::Stays("it was replaced at the last moment".into()));
        }
        if let Err(e) = self.record_moved(bd, n, found.stat.ino, ctime, retention_days) {
            // On the disk it is in the bin; the next start records it from the disk.
            return Ok(MoveIn::MovedLast(NOT_WRITTEN.replace("{}", &e.to_string())));
        }
        super::failpoint::hit("manifest");
        Ok(MoveIn::Moved)
    }

    fn record_moved(
        &self,
        bd: &mut BatchDir,
        n: u32,
        ino: i64,
        ctime: Option<i64>,
        retention_days: i64,
    ) -> Result<()> {
        // A test build can play a manifest that takes no more lines after the rename
        // (TIDYDRIVE_FAILSTEP=bin_moved_line:n).
        if super::failpoint::fails("bin_moved_line") {
            return Err(anyhow!("a test made it fail"));
        }
        let at = self.now();
        let days = if bd.batch.items.get(&n).is_some_and(|s| s.item.only_copy) {
            manifest::NEVER
        } else {
            retention_days
        };
        // Test builds only: a full disk just after the rename.
        if super::failpoint::fails("moved_line") {
            return Err(anyhow!("no space left"));
        }
        bd.add(Line::Moved {
            n,
            at,
            ino,
            purge_after: purge_date(at, days),
            ctime,
        })
    }
    /// Why a file with more than one name may not go: one of its names is neither in this
    /// batch nor in the Safe Bin already, so moving the others would free nothing (file 15
    /// F4). The link count is the disk's own, read just now. A Safe Bin item counts only when it
    /// is this very file, by device and inode (AG SHOULD 7).
    fn names_outside(
        &self,
        conn: &Connection,
        batch: &str,
        stat: &disk::Stat,
        batch_names: &HashMap<(i64, i64), i64>,
    ) -> Result<Option<String>> {
        let here = batch_names.get(&(stat.dev, stat.ino)).copied().unwrap_or(0);
        let binned: i64 = conn.query_row(
            "SELECT count(*) FROM bin_items WHERE kind='file' AND dev=?1 AND ino=?2 AND batch<>?3
               AND state IN ('in_bin','moving','putting_back')",
            params![stat.dev, stat.ino, batch],
            |r| r.get(0),
        )?;
        Ok((stat.nlink > here + binned).then(|| {
            "it has another name outside this clean-up, so moving it would free nothing (all its names stay)".to_string()
        }))
    }
}

/// The Undo a run is, when the engine runs the delete of something made for its Undo: the
/// History line of the making, and the words of what was made.
#[derive(Debug, Clone)]
pub(crate) struct UndoOf {
    pub seq: i64,
    /// What was undone, after "undid": "making the folder 'X'", "the copy of the file 'Y'".
    pub what: String,
    /// It takes only some of what that line made: the rest can still be undone.
    pub part: bool,
}

/// The keeper of a second name: another name of the very same file, found now on the disk one
/// name at a time from the top with no link followed, a plain file, outside everything this
/// run takes and outside the Safe Bin (ruling K Q1). No fingerprint is needed: the run then
/// checks that the name that goes is the same device and inode.
pub fn other_name_of(
    root: &Folder,
    g: &PlanGroup,
    taken: &[Vec<u8>],
    in_bin: &std::collections::HashSet<Vec<u8>>,
) -> Result<Kept, String> {
    let taken: std::collections::HashSet<Vec<u8>> = taken.iter().cloned().collect();
    other_name_in(None, root, g, &taken, in_bin)
}

/// `other_name_of`, with what the run takes as a set (each keeper is one walk up its names), and
/// the index of a run (`conn`), which knows the names that may not be saved.
pub(crate) fn other_name_in(
    conn: Option<&Connection>,
    root: &Folder,
    g: &PlanGroup,
    taken: &std::collections::HashSet<Vec<u8>>,
    in_bin: &std::collections::HashSet<Vec<u8>>,
) -> Result<Kept, String> {
    let mut last = "its other name was not found".to_string();
    let want = (g.extras[0].dev, g.extras[0].ino);
    for k in &g.keepers {
        let path = k.path_bytes();
        if crate::paths::at_or_below_one_of(&path, taken)
            || in_bin.contains(&path)
            || path
                .split(|b| *b == b'/')
                .any(|n| n == crate::scan::walk::SAFE_BIN)
        {
            last = "its other name goes too, or is in the Safe Bin".into();
            continue;
        }
        let found = match verify::find(root, &path) {
            Ok(f) => f,
            Err(_) => {
                last = "its other name is not there any more".into();
                continue;
            }
        };
        if found.stat.kind != Kind::File || (found.stat.dev, found.stat.ino) != want {
            last = "its other name is not the same file any more".into();
            continue;
        }
        let this = verify::Content {
            inodes: [want].into(),
            ..Default::default()
        };
        if conn.is_some()
            && let Err(why) = super::unsaved::may_keep(conn, root, &path, false, &this)
        {
            last = format!("its other name {why}");
            continue;
        }
        return Ok(Kept {
            path,
            hash: Vec::new(),
            inodes: [(found.stat.dev, found.stat.ino)].into_iter().collect(),
            stat: found.stat,
        });
    }
    Err(last)
}

/// How one move into the Safe Bin ended.
pub(super) enum MoveIn {
    Moved,
    /// It stays in its place, for this plain reason.
    Stays(String),
    /// Nothing more can be moved now, for this plain reason.
    Stopped(String),
    /// It is in the Safe Bin, and nothing more can be moved now, for this plain reason.
    MovedLast(String),
}

/// Said when a thing is in the Safe Bin and the manifest does not say so yet.
const NOT_WRITTEN: &str = "the manifest could not be written ({})";

fn planned_item(n: u32, g: &PlanGroup, t: &Thing, retention_days: i64) -> Item {
    Item {
        n,
        kind: t.kind.clone(),
        path: t.path.clone(),
        parents: Vec::new(),
        size: t.size,
        mtime_ns: t.mtime_ns,
        mode: 0,
        uid: 0,
        gid: 0,
        dev: t.dev,
        ino: t.ino,
        hash: g.hash.clone(),
        files: t.files,
        bytes: t.bytes,
        group: g.group,
        keeper: None,
        keeper_ino: None,
        // A second name of a file that stays is never an only copy (file 15 F7).
        only_copy: g.group == 0 && t.role != plan::SECOND_NAME,
        retention_days: if g.group == 0 && t.role != plan::SECOND_NAME {
            manifest::NEVER
        } else {
            retention_days
        },
        twins_at: None,
    }
}

/// Lets go of open Plans past their hour; used by the daily round.
pub fn expire_plans(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE cleanup_plans SET state='expired' WHERE state='open' AND expires<?1",
        params![now],
    )?;
    Ok(())
}

/// The sentence about the only copies of a run that also moved extras (planning, file 12 AD),
/// one for a clean-up and for an Undo: "The only copies among them…" only when an only copy
/// holds a file; when the only copies are folders left empty (a whole copy's folder after its
/// files went as extras), it says so, so nobody reads that a file with no other copy went.
pub(crate) fn only_copies_words(body: &plan::PlanBody) -> Option<&'static str> {
    // A second name (T2) is in finding 0 too, but it is not an only copy: the file keeps its
    // other name, so it is never said to stay until deleted by hand (merge note, planning AD).
    let only: Vec<&Thing> = body
        .groups
        .iter()
        .filter(|g| g.group == 0)
        .flat_map(|g| g.extras.iter())
        .filter(|t| t.role != plan::SECOND_NAME)
        .collect();
    if only.is_empty() {
        None
    } else if only.iter().any(|t| t.kind != "folder" || t.files > 0) {
        Some("The only copies among them stay until they are deleted by hand.")
    } else if only.len() == 1 {
        Some("The empty folder stays in the Safe Bin until it is deleted by hand.")
    } else {
        Some("The empty folders stay in the Safe Bin until they are deleted by hand.")
    }
}

/// "1 thing stayed where it was.", "3 things stayed where they were."
fn stayed_words(n: i64) -> String {
    format!(
        "{} stayed where {}.",
        count(n, "thing", "things"),
        if n == 1 { "it was" } else { "they were" }
    )
}

#[cfg(test)]
mod tests {
    use super::stayed_words;

    #[test]
    fn one_thing_stayed_where_it_was() {
        assert_eq!(stayed_words(1), "1 thing stayed where it was.");
        assert_eq!(stayed_words(3), "3 things stayed where they were.");
    }
}
