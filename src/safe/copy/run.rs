//! Copy and Merge, the job: the steps the worker runs, copying each file into a part-file,
//! checking the copies, the scan, and the end.

use super::*;

impl Engine {
    /// The person pressed the Plan's button: the job waits for the worker.
    pub fn start_copy(&self, conn: &Connection, who: &Who, id: i64, confirm: &str) -> Result<()> {
        let row: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT who,state,plan,expires FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, plan, expires)) = row else {
            return refuse("That is not a Plan TidyDrive made. Make a Plan first.");
        };
        let by: WhoSaved = serde_json::from_str(&by)?;
        if by.key != who.key() {
            return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
        }
        if state != "planned" {
            return refuse("That Plan was used already. Make a new one.");
        }
        if expires < self.now() {
            return refuse(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            );
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        // Asked again at the press, by the person's view now (planning AZ).
        self.copy_allowed(conn, who, &plan)?;
        if confirm != plan.button {
            return refuse(format!(
                "This must be confirmed in the Plan, with \"{}\".",
                plan.button
            ));
        }
        let busy: i64 = conn.query_row(
            "SELECT count(*) FROM copy_jobs WHERE state IN ('waiting','running')",
            [],
            |r| r.get(0),
        )?;
        if busy > 0 {
            return refuse("Another copy is still running. Wait until it is done.");
        }
        // A delete running over its folders holds them (3b panel, safety 6).
        let held: Vec<Vec<u8>> = [&plan.source, &plan.target, &plan.dest]
            .into_iter()
            .filter_map(|h| hex::decode(h).ok())
            .collect();
        if let Some(why) = crate::safe::ops::overlap::delete_holds(conn, &held)? {
            return refuse(why);
        }
        conn.execute(
            "UPDATE copy_jobs SET state='waiting', step='snapshot' WHERE id=?1 AND state='planned'",
            [id],
        )?;
        let text = if plan.kind == "merge" {
            format!(
                "{} started merging {} into {}.",
                by.name,
                shown(&plan.source_bytes()),
                shown(&plan.target_bytes())
            )
        } else {
            format!(
                "{} started copying {} from {} into {}.",
                by.name,
                count(plan.items.len() as i64, "file", "files"),
                shown(&plan.source_bytes()),
                shown(&plan.dest_bytes())
            )
        };
        self.log(Some(conn), &by.name, "copy", "", &text, json!({"job": id}))?;
        Ok(())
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

    /// Runs a job to its end, or to a stop that leaves it ready to go on. Called by the worker.
    pub fn run_copy_job(&self, conn: &Connection, gate: &Gate, id: i64) -> Result<()> {
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT who,state,step,plan FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, _, plan)) = row else {
            return Ok(());
        };
        if !matches!(state.as_str(), "waiting" | "running") {
            return Ok(());
        }
        let saved: WhoSaved = serde_json::from_str(&by)?;
        let who = load_who(&saved);
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        conn.execute(
            "UPDATE copy_jobs SET state='running', started=coalesce(started,?2) WHERE id=?1",
            params![id, self.now()],
        )?;
        match self.copy_steps(conn, gate, id, &who, &saved.name, &plan) {
            Ok(()) => Ok(()),
            Err(e) if e.is::<Stopped>() => {
                self.journal(id, json!({"stopped": true})).ok();
                Err(e)
            }
            Err(e) => {
                let why = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.clone(),
                    None => format!("{e:#}"),
                };
                let binned = self
                    .result_of(conn, id)
                    .ok()
                    .and_then(|r| r.get("batch").and_then(|b| b.as_str().map(str::to_string)));
                let text = if plan.kind == "merge" {
                    match binned {
                        Some(_) => format!(
                            "The merge of {} into {} stopped after the move to the Safe Bin: {why} Nothing is lost; Undo merge or Put back still work.",
                            shown(&plan.source_bytes()),
                            shown(&plan.target_bytes())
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
                self.journal(id, json!({"failed": why})).ok();
                conn.execute(
                    "UPDATE copy_jobs SET state='failed', finished=?2, message=?3 WHERE id=?1",
                    params![id, self.now(), text],
                )?;
                self.log(
                    Some(conn),
                    &saved.name,
                    "copy",
                    "",
                    &text,
                    json!({"job": id}),
                )?;
                Ok(())
            }
        }
    }

    pub(super) fn copy_steps(
        &self,
        conn: &Connection,
        gate: &Gate,
        id: i64,
        who: &Who,
        name: &str,
        plan: &CopyPlan,
    ) -> Result<()> {
        loop {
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
                    self.copy_items(conn, gate, id, plan)?;
                    self.set_step(conn, id, "check")?;
                }
                "check" => {
                    self.check_items(plan)?;
                    self.set_step(conn, id, "scan")?;
                }
                "scan" => {
                    self.scan_now(conn, gate)?;
                    self.set_step(conn, id, if plan.kind == "merge" { "bin" } else { "end" })?;
                }
                "bin" => {
                    self.merge_bin(conn, id, who, plan)?;
                    self.set_step(conn, id, "tidy")?;
                }
                "tidy" => {
                    self.merge_tidy(conn, id, who, plan)?;
                    self.set_step(conn, id, "rename")?;
                }
                "rename" => {
                    self.merge_rename(conn, id, who, name, plan)?;
                    self.set_step(conn, id, "end")?;
                }
                "end" => {
                    self.finish(conn, id, name, plan)?;
                    return Ok(());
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
            let made = self.copy_one(&root, plan, id, i, item, old_half_made == Some(i as i64))?;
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
    pub(super) fn folders_for(&self, root: &Folder, plan: &CopyPlan, to: &[u8]) -> Result<Folder> {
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
            if at
                .stat_maybe(name)
                .map_err(|e| anyhow!("cannot look at {}: {e}", lossy(name)))?
                .is_none()
            {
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
    pub(super) fn copy_one(
        &self,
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
        if disk::open_for_writing(&src) == Some(true) {
            return refuse(format!(
                "{fshown} is open in another program. Close it and go on."
            ));
        }
        let parent = self.folders_for(root, plan, &to)?;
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
        let made = match disk::fill_part_file(&out, &src, &parent, &found.stat) {
            Ok(m) => m,
            Err(e) => {
                gone();
                return Err(anyhow!("cannot copy {fshown} to {}: {e}", lossy(&to)));
            }
        };
        drop(out);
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
            Ok(()) => Ok(Some(made)),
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

    /// A scan of the whole tree, so the index sees the copies (files read before keep their hashes).
    pub(super) fn scan_now(&self, conn: &Connection, gate: &Gate) -> Result<()> {
        let run = match crate::scan::unfinished(conn)? {
            Some(r) => r,
            None => crate::scan::begin(conn, &self.config)?,
        };
        crate::scan::run(db::open(&self.config.db_path())?, &self.config, gate, run)?;
        Ok(())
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
            let left = if stayed > 0 {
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
            format!(
                "{name} merged {} into {final_name}: {} copied, then {} of {} went to the Safe Bin. None missing.{empties}{left}{space}",
                shown(&source),
                count(files, "file", "files"),
                count(moved, "file", "files"),
                plan.source_name
            )
        } else {
            format!(
                "{name} copied {} from {} into {}. {} is now a whole copy and can go to the Safe Bin in one step.{space}",
                count(files, "file", "files"),
                shown(&source),
                shown(&plan.dest_bytes()),
                plan.source_name
            )
        };
        conn.execute(
            "UPDATE copy_jobs SET state='done', finished=?2, message=?3 WHERE id=?1",
            params![id, self.now(), text],
        )?;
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
        self.log(Some(conn), name, kind, &batch, &text, json!({"job": id}))?;
        self.journal(id, json!({"done": true}))?;
        Ok(())
    }
}
