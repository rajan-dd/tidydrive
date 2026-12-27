//! Copy and Merge, the job: the steps the worker runs, copying each file into a part-file,
//! checking the copies, the scan, and the end.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// In the end words of a copy that left attributes behind (`left_details`), around the name of a
/// file.
const IT_IS: &str = " It is: ";
const FIRST_IS: &str = " The first: ";
const STILL_THERE: &str = ". The originals still have them";

/// The end words of a copy for a person who sees only what `sees` says: without the name of the
/// file that lost attributes, when its folder is out of their sight now.
pub fn words_seen(words: &str, sees: impl Fn(&[u8]) -> bool) -> Option<String> {
    let (at, until) = ([IT_IS, FIRST_IS].iter())
        .filter_map(|m| words.find(m).map(|at| (at, at + m.len())))
        .min()?;
    let end = until + words[until..].rfind(STILL_THERE)?;
    (!sees(&words.as_bytes()[until..end])).then(|| format!("{}{}", &words[..at], &words[end + 1..]))
}

impl Engine {
    /// The person pressed the Plan's button: the job waits for the worker.
    /// True when it waits its turn behind another copy or merge.
    pub fn start_copy(&self, conn: &Connection, who: &Who, id: i64, confirm: &str) -> Result<bool> {
        let row: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT who,state,plan,expires FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, plan, expires)) = row else {
            return refuse(super::NO_PLAN);
        };
        let by: WhoSaved = serde_json::from_str(&by)?;
        if by.key != who.key() {
            // The same answer as for a number that is no Plan: trying numbers tells nothing.
            return refuse(super::NO_PLAN);
        }
        if state != "planned" {
            return refuse(used_words(&state));
        }
        if expires < self.now() {
            return refuse(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            );
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        // A set is pressed by `start_merge_many`, never as one job (group 3 T6).
        if plan.kind == "merge_many" {
            return refuse("That is the Plan of a set of merges. Press its own button.");
        }
        // Asked again at the press, by the person's view now (planning AZ).
        self.copy_allowed(conn, who, &plan)?;
        if confirm != plan.button {
            return refuse(format!(
                "This must be confirmed in the Plan, with \"{}\".",
                plan.button
            ));
        }
        // A delete running over its folders holds them (3b panel, safety 6): every folder it
        // reads, writes or renames, the name a merge gives at the end too, as at its turn.
        let held = super::queue::held(&plan);
        if let Some(why) = crate::safe::ops::overlap::delete_holds(conn, &held)? {
            return refuse(why);
        }
        // A file job that waits or runs over them holds them too (04 E, both ways).
        if let Some(why) = crate::safe::ops::overlap::file_job_holds(conn, &held)? {
            return refuse(crate::safe::ops::overlap::hold_words(who, why));
        }
        // Test builds only: hold here, so a test can press twice at the same moment (safety
        // review of the hotfix, NIT 1).
        crate::safe::failpoint::slow("copy_press");
        // While another copy or merge is not over, this one waits its turn in the queue (16 B.1);
        // else it goes at once. One statement, so two presses at the same moment cannot both go.
        let changed = conn.execute(
            &format!(
                "UPDATE copy_jobs SET
                   state=CASE WHEN EXISTS(SELECT 1 FROM copy_jobs WHERE state IN {LIVE}) THEN 'queued' ELSE 'waiting' END,
                   step='snapshot',
                   result=json_set(result,'$.queue',
                     (SELECT coalesce(max(json_extract(result,'$.queue')),0)+1 FROM copy_jobs))
                 WHERE id=?1 AND state='planned'"
            ),
            [id],
        )?;
        if changed == 0 {
            // Another press of this same Plan took it a moment ago. The words say what that job
            // is doing now (planning BL.1 point 1): going on, or ended.
            let now: Option<String> = conn
                .query_row("SELECT state FROM copy_jobs WHERE id=?1", [id], |r| {
                    r.get(0)
                })
                .optional()?;
            return refuse(used_words(now.as_deref().unwrap_or("done")));
        }
        let queued: bool = conn.query_row(
            "SELECT state='queued' FROM copy_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        let text = match (plan.kind == "merge", queued) {
            (true, false) => format!(
                "{} started merging {} into {}.",
                by.name,
                shown(&plan.source_bytes()),
                shown(&plan.target_bytes())
            ),
            (true, true) => format!(
                "{} asked to merge {} into {}. It waits its turn and is checked again when it starts.",
                by.name,
                shown(&plan.source_bytes()),
                shown(&plan.target_bytes())
            ),
            (false, false) => format!(
                "{} started copying {} from {} into {}.",
                by.name,
                count(plan.items.len() as i64, "file", "files"),
                shown(&plan.source_bytes()),
                shown(&plan.dest_bytes())
            ),
            (false, true) => format!(
                "{} asked to copy {} from {} into {}. It waits its turn and is checked again when it starts.",
                by.name,
                count(plan.items.len() as i64, "file", "files"),
                shown(&plan.source_bytes()),
                shown(&plan.dest_bytes())
            ),
        };
        self.log(Some(conn), &by.name, "copy", "", &text, json!({"job": id}))?;
        Ok(queued)
    }

    pub(super) fn journal(&self, id: i64, line: Value) -> Result<()> {
        Journal::copies(&self.config.data_dir).add(id, line, self.now())
    }

    pub(super) fn set_step(&self, conn: &Connection, id: i64, step: &str) -> Result<()> {
        self.journal(id, json!({"step": step}))?;
        conn.execute(
            "UPDATE copy_jobs SET step=?2 WHERE id=?1",
            params![id, step],
        )?;
        Ok(())
    }

    /// Runs a job to its end, or to a stop that leaves it ready to go on, or until it waits for
    /// a scan it shares with the merge behind it (`Flow::Parked`). Called by `run_copy_queue`.
    pub(super) fn run_copy_job(&self, conn: &Connection, gate: &Gate, id: i64) -> Result<Flow> {
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT who,state,step,plan FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, _, plan)) = row else {
            return Ok(Flow::Ended);
        };
        if !matches!(state.as_str(), "waiting" | "running" | "parked") {
            return Ok(Flow::Ended);
        }
        // Its end line was written before a stop of the program (planning P5-2): the job ended
        // then; the row follows its line, and nothing runs or is written again.
        if self.follow_end_line(conn, id)? {
            return Ok(Flow::Ended);
        }
        let saved: WhoSaved = serde_json::from_str(&by)?;
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let step: String =
            conn.query_row("SELECT step FROM copy_jobs WHERE id=?1", [id], |r| r.get(0))?;
        let begun_bin = self.result_of(conn, id)?.get("binPlan").is_some();
        // Only from one of these states: a Stop of a waiting job in between wins.
        let turn = super::queue::turn();
        let n = conn.execute(
            "UPDATE copy_jobs SET state='running', started=coalesce(started,?2)
              WHERE id=?1 AND state IN ('waiting','running','parked')",
            params![id, self.now()],
        )?;
        drop(turn);
        if n == 0 {
            return Ok(Flow::Ended);
        }
        // Asked again each time the worker takes it up, a job found waiting or running when the
        // program starts too: for the person as they are now, by the same rule as the press
        // (safety review of the hotfix, NIT 2; planning BB with AX 4, ruling B Q3). A refusal
        // ends it below, in words that say what was and was not done.
        // Only while stopping leaves true records: before the Safe Bin move begins. A merge in
        // the middle of its Safe Bin move, or past it, finishes what it began (the rename step
        // asks its own rule), so its batch and rename are written down and Undo merge works
        // (safety review of round 2, MUST 1).
        let may_stop = matches!(step.as_str(), "snapshot" | "copy" | "check" | "scan")
            || (step == "bin" && !begun_bin);
        let asked = if may_stop {
            // First what the cut step already did, from the disk against the journal (planning
            // BH): a copy named at its place but not yet counted is counted.
            let settled = if step == "copy" {
                self.settle_named(conn, id, &plan)
            } else {
                Ok(())
            };
            // Any other error (the index or the journal could not be read) is not a refusal: it
            // ends the job "failed" below with its words, as before the ask was added, rather
            // than leaving it "running" and holding the queue (safety review of 848f94d, NIT;
            // code NIT N2; group 3 T7).
            match settled.and_then(|()| {
                self.who_now(conn, &saved)
                    .and_then(|who| self.job_allowed(conn, &who, &plan).map(|()| who))
            }) {
                Ok(who) => Ok(who),
                Err(e) => match e.downcast_ref::<Refusal>() {
                    Some(r) => {
                        let why = r.text.clone();
                        self.end_refused(conn, id, &saved.name_now(conn), &plan, &why)?;
                        return Ok(Flow::Ended);
                    }
                    None => Err(e),
                },
            }
        } else {
            // Past that point it finishes as the person is now, or, if they are gone, as the
            // person who pressed it.
            Ok(self
                .who_now(conn, &saved)
                .unwrap_or_else(|_| super::queue::saved_who(&saved)))
        };

        match asked.and_then(|who| self.copy_steps(conn, gate, id, &who, &saved, &plan)) {
            Ok(flow) => Ok(flow),
            Err(e) if e.is::<Stopped>() => {
                self.journal(id, json!({"stopped": true})).ok();
                Err(e)
            }
            // It is over and only its row could not say so: it stays as it is for the next turn,
            // the next look or the next start, which end it as it ended.
            Err(e) if e.is::<EndWaits>() => Err(e),
            // What failed came after its line: the job ended as the line says.
            Err(_) if self.follow_end_line(conn, id)? => Ok(Flow::Ended),
            Err(e) => {
                let why = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.clone(),
                    None => format!("{e:#}"),
                };

                let result = self.result_of(conn, id).unwrap_or_default();
                let binned = result.get("batch").and_then(|b| b.as_str());
                let text = if plan.kind == "merge" {
                    match binned {
                        // Part of the folder went before the move ended (MERGE-5).
                        Some(_) if result.get("binCut").is_some() => format!(
                            "The merge of {} into {} stopped part-way: {}. {} of {} went there before that, and the rest is where it was. Nothing is lost; {}",
                            shown(&plan.source_bytes()),
                            shown(&plan.target_bytes()),
                            why.trim_end_matches('.'),
                            count(result["moved"].as_i64().unwrap_or(0), "file", "files"),
                            plan.source_name,
                            self.undo_words(conn, id, &saved, &plan)
                        ),
                        Some(_) => format!(
                            "The merge of {} into {} stopped after the move to the Safe Bin: {why} Nothing is lost; {}",
                            shown(&plan.source_bytes()),
                            shown(&plan.target_bytes()),
                            self.undo_words(conn, id, &saved, &plan)
                        ),
                        None => format!(
                            "The merge of {} into {} stopped: {why} Nothing was removed.",
                            shown(&plan.source_bytes()),
                            shown(&plan.target_bytes())
                        ),
                    }
                } else {
                    format!(
                        "The copy from {} stopped: {why} Nothing was removed; the files copied so far stay.",
                        shown(&plan.source_bytes())
                    )
                };
                let (details, detail) = self.left_details(conn, id, &plan);
                self.journal(id, json!({"failed": why})).ok();
                self.end_job(
                    conn,
                    id,
                    "failed",
                    &saved.name_now(conn),
                    "copy",
                    "",
                    &format!("{text}{details}"),
                    detail,
                )?;
                Ok(Flow::Ended)
            }
        }
    }

    /// Who can still undo a merge that failed after its Safe Bin move: the person, or, when
    /// the folder is or holds a hidden one now (or they are gone), only the owner (safety review
    /// of round 2, NIT 4; group 3 T7).
    fn undo_words(&self, conn: &Connection, id: i64, saved: &WhoSaved, plan: &CopyPlan) -> String {
        let theirs = self.who_now(conn, saved).and_then(|who| {
            let result = self.result_of(conn, id)?;
            Ok(!self.only_owner_undoes(conn, &who, &plan.target_bytes(), &result)?)
        });
        if matches!(theirs, Ok(true)) {
            "Undo merge or Put back still work.".to_string()
        } else {
            format!("{} can undo it with Undo merge or Put back.", self.owner())
        }
    }

    pub(super) fn copy_steps(
        &self,
        conn: &Connection,
        gate: &Gate,
        id: i64,
        who: &Who,
        saved: &WhoSaved,
        plan: &CopyPlan,
    ) -> Result<Flow> {
        loop {
            let name = saved.name_now(conn);
            let name = name.as_str();
            if gate.stopping() {
                return Err(Stopped.into());
            }
            let step: String =
                conn.query_row("SELECT step FROM copy_jobs WHERE id=?1", [id], |r| r.get(0))?;
            match step.as_str() {
                "snapshot" => {
                    let point = self.ensure_restore_point(conn)?;
                    let mut result = self.result_of(conn, id)?;
                    result["restorePoint"] = json!(point);
                    self.set_result(conn, id, &result)?;
                    self.set_step(conn, id, "copy")?;
                }
                "copy" => {
                    // Written down before the first file (`scan::owed`).
                    let folders = super::queue::scanned_folders(plan);
                    let folders: Vec<(&[u8], bool)> =
                        folders.iter().map(|f| (f.as_slice(), true)).collect();
                    crate::safe::reindex::want(conn, &folders)?;
                    self.copy_items(conn, gate, id, plan)?;
                    self.set_step(conn, id, "check")?;
                }
                "check" => {
                    self.check_items(plan)?;
                    // Only the Safe Bin step of a merge rests on a listing of its folders; a
                    // copy leaves that to the pass that follows it.
                    let next = if plan.kind == "merge" { "scan" } else { "end" };
                    self.set_step(conn, id, next)?;
                }
                "scan" => {
                    // Only a scan that began after this job's own copies counts (16 B.2). One
                    // may be shared with the merges behind it: this job then waits for it.
                    let after = self.copied_at(conn, id)?;
                    let mut scanned = false;
                    if !self.scanned_after(conn, after, plan)? {
                        if self.may_wait_for_scan(conn, id, plan)? {
                            self.park(conn, id)?;
                            return Ok(Flow::Parked);
                        }
                        self.scan_after(conn, gate, id, after, plan)?;
                        scanned = true;
                    }
                    self.set_step(conn, id, if plan.kind == "merge" { "bin" } else { "end" })?;
                    // The merges that waited for this scan go on first, in their order.
                    if scanned && self.others_parked(conn, id)? {
                        self.park(conn, id)?;
                        return Ok(Flow::Parked);
                    }
                }
                "bin" => {
                    // Never without a scan that began after the copies (a job from before
                    // that rule has no mark and did its scan already).
                    let after = self.copied_at_if_any(conn, id)?;
                    if let Some(after) = after
                        && !self.scanned_after(conn, after, plan)?
                    {
                        self.set_step(conn, id, "scan")?;
                        continue;
                    }
                    self.merge_bin(conn, id, who, plan)?;
                    self.set_step(conn, id, "tidy")?;
                }
                "tidy" => {
                    self.merge_tidy(conn, id, who, plan)?;
                    self.set_step(conn, id, "rename")?;
                }
                "rename" => {
                    self.merge_rename(conn, id, saved, plan)?;
                    self.set_step(conn, id, "end")?;
                }
                "end" => {
                    self.finish(conn, id, name, plan)?;
                    return Ok(Flow::Ended);
                }
                other => return Err(anyhow!("unknown step {other}")),
            }
        }
    }

    pub(super) fn result_of(&self, conn: &Connection, id: i64) -> Result<Value> {
        let r: String = conn.query_row("SELECT result FROM copy_jobs WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
        Ok(serde_json::from_str(&r).unwrap_or_else(|_| json!({})))
    }

    pub(super) fn set_result(&self, conn: &Connection, id: i64, v: &Value) -> Result<()> {
        conn.execute(
            "UPDATE copy_jobs SET result=?2 WHERE id=?1",
            params![id, v.to_string()],
        )?;
        Ok(())
    }

    pub(super) fn copy_items(
        &self,
        conn: &Connection,
        gate: &Gate,
        id: i64,
        plan: &CopyPlan,
    ) -> Result<()> {
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return refuse(format!(
                "{} is mounted read-only, so nothing can be copied.",
                self.config.root.name
            ));
        }
        let start: i64 =
            conn.query_row("SELECT done_files FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        let (mut done_bytes, mut cloned): (i64, i64) = conn.query_row(
            "SELECT done_bytes,cloned_bytes FROM copy_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // A program from before part-files wrote "making" and then the copy at its own name:
        // when it stopped there, what stands at that name may be its half-made copy.
        let old_half_made = self
            .journal_last(id)
            .and_then(|v| v.get("making")?.as_i64());
        // A stop in the middle of making a copy leaves a part-file of our own.
        self.clean_parts(&root, id, plan);
        for (i, item) in plan.items.iter().enumerate().skip(start.max(0) as usize) {
            if gate.stopping() {
                return Err(Stopped.into());
            }
            // "copying", not the old "making": a program from before part-files took a line
            // "making" as leave to remove what stood at the copy's name.
            self.journal(id, json!({"copying": i}))?;
            let made = self.copy_one(
                conn,
                &root,
                plan,
                id,
                i,
                item,
                old_half_made == Some(i as i64),
            )?;
            if made == Some(Made::Cloned) {
                cloned += item.size;
            }
            done_bytes += item.size;
            self.journal(id, json!({"n": i, "to": item.to, "made": match made { Some(Made::Cloned) => "cloned", Some(Made::Written) => "written", None => "there" }}))?;
            conn.execute(
                "UPDATE copy_jobs SET done_files=?2, done_bytes=?3, cloned_bytes=?4 WHERE id=?1",
                params![id, i as i64 + 1, done_bytes, cloned],
            )?;
        }
        Ok(())
    }

    /// Makes the folders down to `to`'s folder, each with the mode and owner of the folder it
    /// stands for in the source. Only folders below the destination are made, and the
    /// destination itself only for a gather ("From …"): a Main folder or a folder that stays
    /// that is gone (moved or renamed since the Plan) stops the job instead of being made again.
    pub(super) fn folders_for(
        &self,
        conn: &Connection,
        root: &Folder,
        plan: &CopyPlan,
        to: &[u8],
    ) -> Result<Folder> {
        let source = plan.source_bytes();
        let dest = plan.dest_bytes();
        let (above, _) = split(to);
        let (dest_names, _) = split(&join(&dest, b"x"));
        let first_made = if plan.kind == "gather" {
            dest_names.len().saturating_sub(1)
        } else {
            dest_names.len()
        };
        let mut at = root
            .open_self()
            .map_err(|e| anyhow!("cannot open the root: {e}"))?;
        for (k, name) in above.iter().enumerate() {
            let path = above[..=k].join(&b'/');
            let may_be_gone = || {
                refuse(format!(
                    "the folder {} may not be saved on the disk. Check the disk.",
                    shown(&path)
                ))
            };
            let there = at
                .stat_maybe(name)
                .map_err(|e| anyhow!("cannot look at {}: {e}", lossy(name)))?;
            if let Some(st) = &there {
                if unsaved::is(conn, &Place::Archive, &at, &path, st)? {
                    return may_be_gone();
                }
            } else {
                if k < first_made {
                    return refuse(format!(
                        "{} is not there any more. Make a new Plan.",
                        shown(&above[..=k].join(&b'/'))
                    ));
                }
                // The folder it stands for: the source itself for the destination, then the same
                // names below it.
                let rel: Vec<Vec<u8>> = if k + 1 >= dest_names.len() {
                    above[dest_names.len()..=k].to_vec()
                } else {
                    Vec::new()
                };
                let mut src_path = source.to_vec();
                for r in &rel {
                    src_path = join(&src_path, r);
                }
                let st = crate::safe::verify::find(root, &src_path)
                    .map(|f| f.stat)
                    .ok();
                let (mode, uid, gid) =
                    st.map_or((0o755, u32::MAX, u32::MAX), |s| (s.mode, s.uid, s.gid));
                at.make_folder(name, mode | 0o700)
                    .map_err(|e| anyhow!("cannot make the folder {}: {e}", lossy(name)))?;
                if uid != u32::MAX {
                    at.set_folder_owner_mode(name, mode, uid, gid)
                        .map_err(|e| anyhow!("cannot set up the folder {}: {e}", lossy(name)))?;
                }
                // What goes into it is no copy to rely on before its own name is saved.
                if crate::safe::failpoint::fails("merge_folder_sync") || at.sync().is_err() {
                    unsaved::folder_made(conn, &Place::Archive, &at, &path)?;
                    return may_be_gone();
                }
                if let Ok(st) = at.stat(name) {
                    unsaved::named(conn, &Place::Archive, &at, &path, &st, true);
                }
            }
            at = at
                .open(name)
                .map_err(|e| anyhow!("cannot open the folder {}: {e}", lossy(name)))?;
        }
        Ok(at)
    }

    /// The last line of this job's journal.
    pub(super) fn journal_last(&self, id: i64) -> Option<Value> {
        Journal::copies(&self.config.data_dir).last(id)
    }

    /// The copies a cut copy step had named at their places but not yet counted: each next
    /// item whose place now holds this job's own part-file (its device and inode, from the
    /// journal) is counted, in order (planning BH).
    fn settle_named(&self, conn: &Connection, id: i64, plan: &CopyPlan) -> Result<()> {
        let root = self.root()?;
        let parts: std::collections::HashMap<usize, (i64, i64, Vec<u8>)> = self
            .parts_made(id)
            .into_iter()
            .map(|(n, name, dev, ino)| (n, (dev, ino, name)))
            .collect();
        let clones = clones_of(&Journal::copies(&self.config.data_dir).lines(id));
        let (mut done, mut bytes, mut cloned): (i64, i64, i64) = conn.query_row(
            "SELECT done_files,done_bytes,cloned_bytes FROM copy_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        while let Some(item) = plan.items.get(done.max(0) as usize) {
            let Some(&(dev, ino, _)) = parts.get(&(done as usize)) else {
                break;
            };
            let at = crate::safe::verify::find(&root, &item.dest_path()).ok();
            let Some(f) =
                at.filter(|f| f.stat.kind == Kind::File && (f.stat.dev, f.stat.ino) == (dev, ino))
            else {
                break;
            };
            // Nobody knows whether its name was saved: it is named once more, or made again.
            let (path, part) = (item.dest_path(), &parts[&(done as usize)].2);
            if !matches!(
                unsaved::name_again(
                    conn,
                    &Place::Archive,
                    &f.parent,
                    &path,
                    part,
                    &f.stat,
                    (item.size, item.mtime_ns)
                )?,
                Again::Saved
            ) {
                break;
            }
            let was_cloned = clones.contains(&(done as usize));
            self.journal(
                id,
                json!({"n": done, "to": item.to, "made": if was_cloned { "cloned" } else { "written" }}),
            )?;
            done += 1;
            bytes += item.size;
            if was_cloned {
                cloned += item.size;
            }
            conn.execute(
                "UPDATE copy_jobs SET done_files=?2, done_bytes=?3, cloned_bytes=?4 WHERE id=?1",
                params![id, done, bytes, cloned],
            )?;
        }
        Ok(())
    }

    /// A job refused when the worker takes it up again (a restart, its turn after a park): it
    /// ends "stopped", with true words and a History line for what it did. It is refused only
    /// before its Safe Bin move begins, so what it did is copies that stay; its own part-files
    /// go (by name, device and inode). Planning BH; safety review of round 2, MUST 1, SHOULD 2.
    fn end_refused(
        &self,
        conn: &Connection,
        id: i64,
        name: &str,
        plan: &CopyPlan,
        why: &str,
    ) -> Result<()> {
        if let Ok(root) = self.root() {
            self.clean_parts(&root, id, plan);
        }
        let files: i64 =
            conn.query_row("SELECT done_files FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        let made = if files > 0 {
            format!(
                "{} had been copied into {} by then; they stay there, as copies of what is in {}.",
                count(files, "file", "files"),
                shown(&plan.dest_bytes()),
                plan.source_name
            )
        } else {
            "Nothing had been copied yet.".to_string()
        };
        let text = if plan.kind == "merge" {
            format!(
                "{name}'s merge of {} into {} was stopped when TidyDrive took it up again: {why} {made} Nothing went to the Safe Bin and nothing was renamed.",
                shown(&plan.source_bytes()),
                shown(&plan.target_bytes())
            )
        } else {
            format!(
                "{name}'s copy from {} into {} was stopped when TidyDrive took it up again: {why} {made} Nothing was removed.",
                shown(&plan.source_bytes()),
                shown(&plan.dest_bytes())
            )
        };
        let (details, mut detail) = self.left_details(conn, id, plan);
        detail["files"] = json!(files);
        self.journal(id, json!({"stopped": true, "refused": why}))
            .ok();
        self.end_job(
            conn,
            id,
            "stopped",
            name,
            "copy",
            "",
            &format!("{text}{details}"),
            detail,
        )?;
        Ok(())
    }

    /// The part-files this job wrote down as made: (item, name, device, inode).
    pub(super) fn parts_made(&self, id: i64) -> Vec<(usize, Vec<u8>, i64, i64)> {
        let own = part_prefix(id);
        Journal::copies(&self.config.data_dir)
            .lines(id)
            .into_iter()
            .filter_map(|v| {
                let n = v.get("part")?.as_u64()? as usize;
                let name = hex::decode(v.get("name")?.as_str()?).ok()?;
                let dev = v.get("dev")?.as_i64()?;
                let ino = v.get("ino")?.as_i64()?;
                name.starts_with(&own).then_some((n, name, dev, ino))
            })
            .collect()
    }

    /// Takes away the part-files a stop left behind. A part-file goes only when its name, device
    /// and inode all match a line of this job's journal; anything else stays where it is.
    pub(super) fn clean_parts(&self, root: &Folder, id: i64, plan: &CopyPlan) {
        for (n, name, dev, ino) in self.parts_made(id) {
            let Some(item) = plan.items.get(n) else {
                continue;
            };
            let (above, _) = split(&item.dest_path());
            if let Ok(dir) = root.open_names(&above) {
                let _ = Part { name, dev, ino }.remove(&dir);
            }
        }
    }

    /// Copies one file into a hidden part-file, reads both back, and only then gives the copy
    /// its name, without ever replacing anything. None: the copy was there already from an
    /// earlier try, with the same content. `old_half_made`: an older program was making this
    /// copy at its own name when it stopped.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn copy_one(
        &self,
        conn: &Connection,
        root: &Folder,
        plan: &CopyPlan,
        id: i64,
        n: usize,
        item: &Item,
        old_half_made: bool,
    ) -> Result<Option<Made>> {
        let from = item.source_path();
        let to = item.dest_path();
        let fshown = lossy(&from);
        let found = crate::safe::verify::find(root, &from)
            .map_err(|e| Refusal::new(format!("{fshown} cannot be found ({e}).")))?;
        if found.stat.kind != Kind::File {
            return refuse(format!("{fshown} is not a plain file any more."));
        }
        if found.stat.size != item.size || found.stat.mtime_ns != item.mtime_ns {
            return refuse(format!(
                "{fshown} changed after the Plan was made. Make a new Plan."
            ));
        }
        let src = found
            .parent
            .open_file(&found.name)
            .map_err(|e| anyhow!("cannot open {fshown}: {e}"))?;
        if disk::open_for_writing(&src) == disk::Writer::Somebody {
            return refuse(format!(
                "{fshown} is open in another program. Close it and go on."
            ));
        }
        let parent = self.folders_for(conn, root, plan, &to)?;
        let (_, name) = split(&to);
        let (want, read_st) =
            disk::hash_open(&src).map_err(|e| anyhow!("cannot read {fshown}: {e}"))?;
        if read_st.size != item.size || read_st.mtime_ns != item.mtime_ns {
            return refuse(format!(
                "{fshown} changed while it was read. Make a new Plan."
            ));
        }
        if let Some(h) = &item.hash
            && hex::encode(&want) != *h
        {
            return refuse(format!(
                "{fshown} is not what the scan saw. Scan again and make a new Plan."
            ));
        }
        // What stands at the copy's name is never taken away: the same content counts as done
        // (an earlier try named it before a stop), anything else stops the job.
        let same_there = |parent: &Folder| -> Result<Option<Option<Made>>> {
            let Some(there) = parent.stat_maybe(&name).map_err(|e| anyhow!("{e}"))? else {
                return Ok(None);
            };
            if unsaved::is(conn, &Place::Archive, parent, &to, &there)? {
                return refuse(format!(
                    "the copy {} may not be saved on the disk. Check the disk, then take that copy away.",
                    lossy(&to)
                ));
            }
            if there.kind == Kind::File && there.size == item.size {
                let fd = parent.open_file(&name).map_err(|e| anyhow!("{e}"))?;
                if disk::hash_open(&fd)
                    .map(|(h, _)| h == want)
                    .unwrap_or(false)
                {
                    return Ok(Some(None));
                }
            }
            if old_half_made {
                return refuse(format!(
                    "{} may be a half-made copy from before the update: it was being copied when TidyDrive stopped. Check it, and delete it yourself if it is not whole, then make a new Plan.",
                    lossy(&to)
                ));
            }
            refuse(format!(
                "{} appeared while copying. Nothing was replaced.",
                lossy(&to)
            ))
        };
        if let Some(done) = same_there(&parent)? {
            return Ok(done);
        }
        if item.size > 0 {
            let free = disk::free_bytes(&parent).unwrap_or(i64::MAX);
            if free < item.size + KEEP_FREE {
                return refuse(format!(
                    "the disk is nearly full ({} free). The files copied so far stay",
                    size_words(free)
                ));
            }
        }
        let part_name = free_part_name(&parent, id, n)?;
        let (out, made_st) = disk::make_part_file(&parent, &part_name)
            .map_err(|e| anyhow!("cannot copy {fshown} to {}: {e}", lossy(&to)))?;
        let part = Part::made(part_name, &made_st);
        let gone = || {
            let _ = part.remove(&parent);
        };
        // Written down before anything goes into it: after a stop, this line is what lets the
        // part-file be taken away, and nothing without such a line ever is.
        if let Err(e) = self.journal(
            id,
            json!({"part": n, "name": hex::encode(&part.name), "dev": part.dev, "ino": part.ino}),
        ) {
            gone();
            return Err(e);
        }
        let (made, whole) = match disk::fill_part_file(&out, &src, &parent, &found.stat) {
            Ok(m) => m,
            Err(e) => {
                gone();
                return Err(anyhow!("cannot copy {fshown} to {}: {e}", lossy(&to)));
            }
        };
        drop(out);
        // A clone shares disk blocks: written down before the copy gets its name, so a copy
        // counted at a restart (`settle_named`) says so too (safety review of 848f94d, NIT;
        // group 3 T7). Nothing is written for a plain copy.
        if made == Made::Cloned
            && let Err(e) = self.journal(id, json!({"cloned": n}))
        {
            gone();
            return Err(e);
        }
        // So is an attribute that could not go along: said at the job's end (`left_details`).
        if !whole && let Err(e) = self.journal(id, json!({"detailsLeft": n})) {
            gone();
            return Err(e);
        }
        // Read back what is on the disk now, and the source again.
        let got = part.open(&parent).and_then(|fd| disk::hash_open(&fd));
        let again = disk::hash_open(&src);
        let good = matches!(&got, Ok((h, st)) if part.read_back_as(h, Some(st.ino), &want))
            && matches!(&again, Ok((h, st)) if *h == want && st.mtime_ns == item.mtime_ns);
        if !good {
            gone();
            if let Err(e) = again {
                return Err(anyhow!("cannot read {fshown}: {e}"));
            }
            return refuse(format!(
                "the copy of {fshown} did not match the original, so it was taken away again"
            ));
        }
        match part.name_as(&parent, &parent, &name, "copy_rename") {
            Ok(disk::Renamed::Unsaved) => {
                let st = parent.stat(&name).map_err(|e| anyhow!("{e}"))?;
                unsaved::note(conn, &Place::Archive, &parent, &to, &st)?;
                refuse(format!(
                    "the copy {} may not be saved on the disk. Check the disk.",
                    lossy(&to)
                ))
            }
            Ok(disk::Renamed::Saved) => {
                if let Ok(st) = parent.stat(&name) {
                    unsaved::named(conn, &Place::Archive, &parent, &to, &st, true);
                }
                // Test builds only: a stop right after the copy is named, before it is counted.
                crate::safe::failpoint::hit("copy_named");
                Ok(Some(made))
            }
            Err(rustix::io::Errno::EXIST) => {
                gone();
                Ok(same_there(&parent)?.unwrap_or(None))
            }
            Err(e) => {
                gone();
                Err(anyhow!("cannot name the copy {}: {e}", lossy(&to)))
            }
        }
    }

    /// The files this job copied without some of the attributes that programs keep beside them,
    /// from its journal: words for its end, and the detail of its History line, which names them.
    /// Never an error: their content is whole.
    fn left_details(&self, conn: &Connection, id: i64, plan: &CopyPlan) -> (String, Value) {
        let done: i64 = conn
            .query_row("SELECT done_files FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap_or(i64::MAX);
        let mut left = std::collections::BTreeSet::new();
        for line in Journal::copies(&self.config.data_dir).lines(id) {
            // A copy begun again starts anew.
            if let Some(n) = line.get("part").and_then(Value::as_i64) {
                left.remove(&n);
            }
            left.extend(line.get("detailsLeft").and_then(Value::as_i64));
        }
        let files: Vec<String> = (left.into_iter().filter(|n| *n < done))
            .filter_map(|n| plan.items.get(n as usize))
            .map(|item| lossy(&item.source_path()))
            .collect();
        let Some(first) = files.first() else {
            return (String::new(), json!({"job": id}));
        };
        let words = format!(
            " {} copied without some of the extra attributes that programs keep beside a file (for example the Hidden mark of Windows); what is in the files is whole.{}{first}{STILL_THERE}{}.",
            count(files.len() as i64, "file was", "files were"),
            if files.len() == 1 { IT_IS } else { FIRST_IS },
            if plan.kind == "merge" {
                ", until they leave the Safe Bin for good"
            } else {
                ""
            }
        );
        let some: Vec<&String> = files.iter().take(1000).collect();
        (words, json!({"job": id, "without_attributes": some}))
    }

    pub(super) fn check_items(&self, plan: &CopyPlan) -> Result<()> {
        let root = self.root()?;
        for item in &plan.items {
            let to = item.dest_path();
            let f = crate::safe::verify::find(&root, &to)
                .map_err(|e| Refusal::new(format!("the copy {} is missing ({e})", lossy(&to))))?;
            if f.stat.kind != Kind::File
                || f.stat.size != item.size
                || f.stat.mtime_ns != item.mtime_ns
            {
                return refuse(format!("the copy {} changed after it was made", lossy(&to)));
            }
        }
        Ok(())
    }

    /// A scan that began after `after` (the newest scan when the copies were done) and lists
    /// this job's folders, so the index sees the copies (files read before keep their hashes).
    ///
    /// It lists only the folders of this job and of the merges that wait for this same scan
    /// (`scan::begin_scoped`): a job changes nothing outside its folders, and the step that
    /// follows trusts the index inside them alone (`plan_folder_into` counts only copies in the
    /// folder that stays, and its run reads each file and the copy that stays on the disk
    /// again). The folders were written down before the copies (`scan::owed`), so what a stop
    /// leaves undone here is done by the pass. Whenever a scan of some folders cannot be begun rightly
    /// (`scan::NotScoped`) or becomes a whole scan on its way, it is a whole scan. A scan cut
    /// short is finished first; when that one does not count for this job (it began earlier,
    /// or listed other folders), one more is made, and the one after that is a whole scan.
    pub(super) fn scan_after(
        &self,
        conn: &Connection,
        gate: &Gate,
        id: i64,
        after: i64,
        plan: &CopyPlan,
    ) -> Result<()> {
        let mut made = 0;
        for _ in 0..4 {
            let run = match crate::scan::unfinished(conn)? {
                Some(r) => r,
                None => {
                    made += 1;
                    let folders = self.scan_folders(conn, id, plan)?;
                    let some = match made {
                        1 => crate::scan::begin_scoped(conn, &self.config, &folders)?,
                        _ => Err(crate::scan::NotScoped::WholeAsked),
                    };
                    match some {
                        Ok(run) => run,
                        Err(why) => {
                            tracing::info!(job = id, ?why, "a whole scan, not one of some folders");
                            crate::scan::begin(conn, &self.config)?
                        }
                    }
                }
            };
            crate::scan::run(db::open(&self.config.db_path())?, &self.config, gate, run)?;
            if self.scanned_after(conn, after, plan)? {
                // Which scan let the Safe Bin step go on, in the job's own journal before that
                // step's lines (group 3 panel, code SHOULD 3).
                self.journal(id, json!({"scanned": run}))?;
                return Ok(());
            }
        }
        Err(anyhow!("no scan listed the folders of this job"))
    }

    pub(super) fn finish(
        &self,
        conn: &Connection,
        id: i64,
        name: &str,
        plan: &CopyPlan,
    ) -> Result<()> {
        let result = self.result_of(conn, id)?;
        let (files, cloned): (i64, i64) = conn.query_row(
            "SELECT done_files,cloned_bytes FROM copy_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let source = plan.source_bytes();
        let space = if cloned > 0 {
            format!(
                " {} of it shares disk blocks with the originals, so it takes almost no space.",
                size_words(cloned)
            )
        } else {
            String::new()
        };
        let text = if plan.kind == "merge" {
            let final_name = result
                .get("renamed")
                .and_then(|v| v.as_str())
                .and_then(|h| hex::decode(h).ok())
                .map(|p| shown(&p))
                .unwrap_or_else(|| shown(&plan.target_bytes()));
            let moved = result.get("moved").and_then(|v| v.as_i64()).unwrap_or(0);
            let stayed = result.get("stayed").and_then(|v| v.as_i64()).unwrap_or(0);
            // What is there still, as the tidy step found it on the disk: more than the run
            // itself left when the Safe Bin's own rules left something out (MERGE-6).
            let still = result.get("left").and_then(|v| v.as_i64()).unwrap_or(0);
            let left = if still > stayed {
                let text = |key: &str| result.get(key).and_then(|v| v.as_str());
                format!(
                    " {} stayed in {}, which is still there. The first reason: {}",
                    count(still, "thing", "things"),
                    plan.source_name,
                    text("stayedWhy").or(text("leftWhy")).unwrap_or(
                        "it is new there since the scan, is no plain file, or holds only empty folders."
                    )
                )
            } else if stayed > 0 {
                format!(
                    " {} stayed in {}; it is a whole copy of {final_name} now, so its own Plan can move it later. The first reason: {}",
                    count(stayed, "thing", "things"),
                    plan.source_name,
                    result
                        .get("stayedWhy")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                )
            } else {
                String::new()
            };
            let empties = if result
                .get("leftovers")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                > 0
            {
                " The empty folders and empty files it left went to the Safe Bin too."
            } else {
                ""
            };
            // A rename skipped at its step is said, with why (UI review of round 2, MUST 2).
            let skipped = result
                .get("renameSkippedWhy")
                .and_then(|v| v.as_str())
                .map(|w| format!(" {w}"))
                .unwrap_or_default();
            let went = if moved == 0 && stayed > 0 {
                "but no file".to_string()
            } else {
                format!("then {}", count(moved, "file", "files"))
            };
            format!(
                "{name} merged {} into {final_name}: {} copied, {went} of {} went to the Safe Bin. None missing.{empties}{left}{skipped}{space}",
                shown(&source),
                count(files, "file", "files"),
                plan.source_name
            )
        } else {
            // The same test as the Plan's words (ruling S(ii)): a folder that is or holds a hidden
            // one does not go to the Safe Bin in one step, and family will see the copies
            // (UI review of round 2, MUST 1; planning BH).
            let after = if super::copy_out_of_hidden(conn, &source, &plan.dest_bytes())? {
                format!(
                    "Family and viewers will see the copies there: they left a folder hidden by a setting. {} itself stays where it is.",
                    plan.source_name
                )
            } else {
                format!(
                    "{} is now a whole copy and can go to the Safe Bin in one step.",
                    plan.source_name
                )
            };
            format!(
                "{name} copied {} from {} into {}. {after}{space}",
                count(files, "file", "files"),
                shown(&source),
                shown(&plan.dest_bytes()),
            )
        };
        let kind = if plan.kind == "merge" {
            "merged"
        } else {
            "copied"
        };
        let batch = result
            .get("batch")
            .and_then(|b| b.as_str())
            .unwrap_or("")
            .to_string();
        let (details, detail) = self.left_details(conn, id, plan);
        self.end_job(
            conn,
            id,
            "done",
            name,
            kind,
            &batch,
            &format!("{text}{details}"),
            detail,
        )?;
        // The row and History say it already.
        self.journal(id, json!({"done": true})).ok();
        Ok(())
    }

    /// When this job's end line is written already, its row follows it: nothing runs and nothing
    /// is written in History again. False when there is no such line.
    fn follow_end_line(&self, conn: &Connection, id: i64) -> Result<bool> {
        let Some((ended, text)) = self.end_line(conn, id)? else {
            return Ok(false);
        };
        let row = conn.execute(
            "UPDATE copy_jobs SET state=?3, finished=coalesce(finished,?2), message=?4 WHERE id=?1",
            params![id, self.now(), ended, text],
        );
        row.map_err(|e| end_waits(e.into()))?;
        if ended == "done" {
            self.journal(id, json!({"done": true})).ok();
        }
        Ok(true)
    }

    /// The end line this job wrote already, if any: (how it ended, words). An index made anew
    /// counts its jobs from 1 again, so a line from before the job was made is another job's.
    /// The index copy of a line can have failed, so the file is asked too when it is ahead.
    pub(super) fn end_line(&self, conn: &Connection, id: i64) -> Result<Option<(String, String)>> {
        let in_index = self.end_line_in_index(conn, id)?;
        if in_index.is_some() {
            return Ok(in_index);
        }
        let newest: i64 =
            conn.query_row("SELECT coalesce(max(seq),0) FROM history", [], |r| r.get(0))?;
        // A file that cannot be read takes no line either: what is written next is owed.
        if self.history.last_seq().unwrap_or(0) <= newest {
            return Ok(None);
        }
        let created: Option<i64> = conn
            .query_row("SELECT created FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(created) = created else {
            return Ok(None);
        };
        let (lines, _) = self.history.read_all()?;
        if let Err(e) = self.history.check_and_restore(Some(conn)) {
            tracing::warn!(problem = %format!("{e:#}"), "the index does not have all of History");
        }
        Ok(lines.into_iter().find_map(|l| {
            let of_it = matches!(l.kind.as_str(), "copied" | "merged" | "copy")
                && l.detail["job"].as_i64() == Some(id)
                && l.at >= created;
            let ended = l.detail["end"].as_str().filter(|_| of_it)?;
            Some((ended.to_string(), l.text.clone()))
        }))
    }

    fn end_line_in_index(&self, conn: &Connection, id: i64) -> Result<Option<(String, String)>> {
        Ok(conn
            .query_row(
                "SELECT json_extract(detail,'$.end'),text FROM history
                  WHERE kind IN ('copied','merged','copy') AND json_extract(detail,'$.job')=?1
                    AND json_extract(detail,'$.end') IS NOT NULL
                    AND at>=(SELECT created FROM copy_jobs WHERE id=?1)
                  ORDER BY seq LIMIT 1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Ends a job in two steps, its one History line first, then its row (planning P5-2, T8
    /// part 6). The line is keyed by the job's id and how it ended (`detail.end`): a line
    /// already written for the job before a stop of the program is used again, never written
    /// twice, and a stop between the two steps leaves a job that `run_copy_job` ends as its
    /// line says. A line that the disk refused does not hold the job back: it is kept with the
    /// row's end, in one step, and written at the next idle look or start (`pay_owed`). Gives the words the
    /// row and the line both hold.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn end_job(
        &self,
        conn: &Connection,
        id: i64,
        state: &str,
        who: &str,
        kind: &str,
        batch: &str,
        text: &str,
        mut detail: Value,
    ) -> Result<String> {
        let mut owed = None;
        let (state, text) = match self.end_line(conn, id)? {
            Some(written) => written,
            None => {
                crate::safe::failpoint::hit("copy_end_first");
                detail["end"] = json!(state);
                let written = if crate::safe::failpoint::fails("job_end_line") {
                    Err(anyhow!("the History line was not written"))
                } else {
                    self.log(Some(conn), who, kind, batch, text, detail.clone())
                };
                if let Err(e) = written {
                    tracing::error!(job = id, problem = %format!("{e:#}"), "the History line of a job's end");
                    crate::safe::untold::later();
                    owed = Some(
                        json!({"at": self.now(), "who": who, "kind": kind, "batch": batch, "text": text,
                                       "detail": detail}),
                    );
                }
                (state.to_string(), text.to_string())
            }
        };
        crate::safe::failpoint::hit("copy_end_between");
        self.end_row(conn, id, &state, &text, owed)
            .map_err(end_waits)?;
        Ok(text)
    }

    /// The second step of a job's end: its row, with the line that is owed for it.
    fn end_row(
        &self,
        conn: &Connection,
        id: i64,
        state: &str,
        text: &str,
        owed: Option<Value>,
    ) -> Result<()> {
        if crate::safe::failpoint::fails("copy_end_row") {
            return Err(anyhow!("a test made it fail"));
        }
        let tx = db::begin_write(conn)?;
        if let Some(line) = owed {
            let mut all = owed_lines(&tx)?;
            all.push(line);
            db::set_setting(&tx, OWED, &Value::Array(all).to_string())?;
        }
        tx.execute(
            "UPDATE copy_jobs SET state=?3, finished=?2, message=?4 WHERE id=?1",
            params![id, self.now(), state, text],
        )?;
        Ok(tx.commit()?)
    }

    /// At a start and at the worker's idle look: writes the end lines that the disk refused, with
    /// the time of the end. One it refuses again stays owed. True when none is left.
    pub(crate) fn pay_owed(&self, conn: &Connection) -> Result<bool> {
        let mut none_left = true;
        for l in owed_lines(conn)? {
            let text = |k: &str| l[k].as_str().unwrap_or("");
            // Written by a program that stopped before it could say so.
            let written = match l["detail"]["job"].as_i64() {
                Some(job) => self.end_line(conn, job)?.is_some(),
                None => false,
            };
            if !written
                && let Err(e) = self.log_at(
                    l["at"].as_i64().unwrap_or_else(|| self.now()),
                    Some(conn),
                    text("who"),
                    text("kind"),
                    text("batch"),
                    text("text"),
                    l["detail"].clone(),
                )
            {
                tracing::error!("a History line still owed: {e:#}");
                none_left = false;
                continue;
            }
            // Read again: another job can have ended meanwhile.
            let tx = db::begin_write(conn)?;
            let mut left = owed_lines(&tx)?;
            left.retain(|o| *o != l);
            db::set_setting(&tx, OWED, &Value::Array(left).to_string())?;
            tx.commit()?;
        }
        Ok(none_left)
    }
}

/// A job is over, and its row could not say so. Never a reason to end it another way.
#[derive(Debug)]
struct EndWaits;

impl std::fmt::Display for EndWaits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the end of a copy or merge could not be written down")
    }
}

/// Whether some job is over and its row does not say so (`take_end_waits`).
static END_WAITS: AtomicBool = AtomicBool::new(false);

fn end_waits(e: anyhow::Error) -> anyhow::Error {
    END_WAITS.store(true, Ordering::Relaxed);
    e.context(EndWaits)
}

/// Whether the queue of copies and merges is to be looked at once more, for a job that is over and
/// whose row could not be written (the worker asks when it has nothing else to do).
pub fn take_end_waits() -> bool {
    END_WAITS.swap(false, Ordering::Relaxed)
}

/// End lines of copies and merges that could not be written (a full disk), for the next look or start.
const OWED: &str = "job_history_owed";

fn owed_lines(conn: &Connection) -> Result<Vec<Value>> {
    Ok(db::setting(conn, OWED)?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

/// The words for a press of a Plan that is no longer `planned` (UI review of round 2, NIT 8;
/// planning BL.1 point 1): while its job waits, is queued, parked, runs or stops, it is going
/// on and needs no second press; once it has ended, the Plan is spent and a new one is made.
fn used_words(state: &str) -> &'static str {
    match state {
        "waiting" | "queued" | "parked" | "running" | "stopping" => {
            "That Plan was used already: it was just started, and it is going on. There is no need to press again."
        }
        _ => "That Plan was used already. Make a new one.",
    }
}

/// The items whose copy shares the disk blocks of its original, by the journal's lines: the
/// latest part-file of an item decides, as a clone that failed its check may have been made again
/// as a written copy (planning BL.1 4).
fn clones_of(lines: &[Value]) -> std::collections::HashSet<usize> {
    let n_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).map(|n| n as usize);
    let mut clones = std::collections::HashSet::new();
    for line in lines {
        if let Some(n) = n_of(line, "part") {
            clones.remove(&n);
        }
        if let Some(n) = n_of(line, "cloned") {
            clones.insert(n);
        }
    }
    clones
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BL.1 4: a clone taken away again after a failed check, and made again as a written copy,
    /// is not counted as a clone at a restart; the latest part-file of the item decides.
    #[test]
    fn a_copy_made_again_as_a_written_one_is_not_a_clone() {
        let lines = [
            json!({"part": 0, "name": "70", "dev": 1, "ino": 10}),
            json!({"cloned": 0}),
            json!({"part": 1, "name": "71", "dev": 1, "ino": 11}),
            json!({"cloned": 1}),
            json!({"part": 1, "name": "72", "dev": 1, "ino": 12}),
            json!({"part": 2, "name": "73", "dev": 1, "ino": 13}),
            json!({"part": 2, "name": "74", "dev": 1, "ino": 14}),
            json!({"cloned": 2}),
        ];
        assert_eq!(clones_of(&lines), [0, 2].into_iter().collect());
    }
}
