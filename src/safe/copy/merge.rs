//! Merge: the other folder to the Safe Bin, what it left that holds nothing, the new name,
//! and Undo merge.

use super::*;

impl Engine {
    pub(super) fn merge_bin(
        &self,
        conn: &Connection,
        id: i64,
        who: &Who,
        plan: &CopyPlan,
    ) -> Result<()> {
        let mut result = self.result_of(conn, id)?;
        if result.get("batch").is_some() {
            return Ok(());
        }
        // A stop while the Plan below ran: its batch is found again by the Plan's id, so the
        // merge keeps it (and Undo merge puts it back) instead of planning an empty folder.
        if self.batch_of_plan(conn, &mut result)? {
            self.set_result(conn, id, &result)?;
            return Ok(());
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let other = plan.source_bytes();
        let Some(dir) = db::dir_at(conn, root_id, &other)? else {
            return refuse(format!(
                "{} is not in the index after the scan.",
                shown(&other)
            ));
        };
        let answer = match self.plan_folder_into(
            conn,
            who,
            dir,
            &plan.target_bytes(),
            plan.retention_days,
        ) {
            Ok(a) => a,
            Err(e)
                if e.downcast_ref::<Refusal>()
                    .is_some_and(|r| r.text.starts_with("There is nothing in")) =>
            {
                // Every file stays: why, for the end's words (MERGE-6).
                let text = &e.downcast_ref::<Refusal>().expect("asked above").text;
                if let Some((_, why)) = text.split_once(" to move: ") {
                    result["leftWhy"] = json!(why);
                }
                result["batch"] = json!(null);
                self.set_result(conn, id, &result)?;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        // What the Plan leaves out stays: the first reason, for the end's words (MERGE-6). Empty
        // files are left to the tidy step.
        if let Some(why) = (answer.body.left_out.iter()).find(|w| !w.contains("they hold nothing"))
        {
            result["leftWhy"] = json!(why);
        }
        // Written down before anything moves, so a stop in the middle still knows its batch.
        result["binPlan"] = json!(answer.id);
        self.set_result(conn, id, &result)?;
        self.journal(id, json!({"binPlan": answer.id}))?;
        let ran = self.run(conn, who, &answer.id, &answer.body.button);
        if !matches!(&ran, Ok(out) if out.stopped.is_none())
            && self.cut_batch(conn, &mut result).unwrap_or(false)
        {
            self.set_result(conn, id, &result)?;
        }
        let out = ran?;
        if let Some(why) = &out.stopped {
            return refuse(format!(
                "moving {} to the Safe Bin stopped: {why}",
                shown(&other)
            ));
        }
        result["batch"] = json!(out.batch);
        result["moved"] = json!(out.moved_files);
        result["stayed"] = json!(out.skipped.len());
        result["stayedWhy"] = json!(out.skipped.first());
        result["movedBytes"] = json!(out.bytes);
        self.set_result(conn, id, &result)?;
        Ok(())
    }

    /// The batch of the Safe Bin Plan the merge wrote down (`binPlan`), with what moved and what
    /// stayed, into its record. False when there is none.
    fn batch_of_plan(&self, conn: &Connection, result: &mut Value) -> Result<bool> {
        let Some(bin_plan) = result.get("binPlan").and_then(|p| p.as_str()) else {
            return Ok(false);
        };
        let Some(batch) = conn
            .query_row(
                "SELECT id FROM bin_batches WHERE plan=?1",
                [bin_plan],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        let (moved, bytes): (i64, i64) = conn.query_row(
            "SELECT coalesce(sum(files),0),coalesce(sum(bytes),0) FROM bin_items
              WHERE batch=?1 AND state NOT IN ('planned','moving','not_moved')",
            [&batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let stayed: Vec<(Vec<u8>, Option<String>)> = conn
            .prepare(
                "SELECT path,not_moved_why FROM bin_items WHERE batch=?1 AND state='not_moved' ORDER BY n",
            )?
            .query_map([&batch], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        result["batch"] = json!(batch);
        result["moved"] = json!(moved);
        result["stayed"] = json!(stayed.len());
        result["stayedWhy"] = json!(stayed.first().map(|(p, why)| format!(
            "{} stays: {}.",
            lossy(p),
            why.as_deref().unwrap_or("the clean-up stopped")
        )));
        result["movedBytes"] = json!(bytes);
        Ok(true)
    }

    /// The Safe Bin move of a merge that ended part-way: when something of the folder went, its
    /// batch is in the merge's record, so the words say so and Undo merge brings it back.
    fn cut_batch(&self, conn: &Connection, result: &mut Value) -> Result<bool> {
        let mut found = result.clone();
        if !self.batch_of_plan(conn, &mut found)? {
            return Ok(false);
        }
        let batch = found["batch"].as_str().unwrap_or("").to_string();
        let mut went: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bin_items WHERE batch=?1 AND state NOT IN ('planned','moving','not_moved'))",
            [&batch],
            |r| r.get(0),
        )?;
        // One whose rename was made and could not be written down any more (a full disk) is known
        // by the disk only. Undo merge writes it down first.
        let (things, files, bytes) = self.moved_unwritten(conn, &batch)?;
        if things > 0 {
            went = true;
            found["moved"] = json!(found["moved"].as_i64().unwrap_or(0) + files);
            found["movedBytes"] = json!(found["movedBytes"].as_i64().unwrap_or(0) + bytes);
        }
        if went {
            found["binCut"] = json!(true);
            *result = found;
        }
        Ok(went)
    }

    /// What of a batch is written down as on its way and is in the Safe Bin on the disk: how many
    /// things, their files and bytes. One that cannot be looked at counts as gone there: nothing
    /// may be said to be in its place then.
    fn moved_unwritten(&self, conn: &Connection, batch: &str) -> Result<(i64, i64, i64)> {
        let open: Vec<(i64, i64, i64)> = conn
            .prepare("SELECT n,files,bytes FROM bin_items WHERE batch=?1 AND state='moving'")?
            .query_map([batch], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        if open.is_empty() {
            return Ok((0, 0, 0));
        }
        let names = [
            batch.as_bytes().to_vec(),
            crate::safe::manifest::ITEMS.to_vec(),
        ];
        let items = (self.root()?.open(crate::safe::BIN)).and_then(|bin| bin.open_names(&names));
        let mut out = (0, 0, 0);
        for (n, files, bytes) in open {
            let there = match &items {
                Ok(items) => !matches!(items.stat_maybe(n.to_string().as_bytes()), Ok(None)),
                Err(_) => true,
            };
            if there {
                out = (out.0 + 1, out.1 + files, out.2 + bytes);
            }
        }
        Ok(out)
    }

    /// Writes a rename beside the Safe Bin batches, so that their kept copies are found under
    /// the new name (on the disk before this returns).
    pub(crate) fn note_rename(&self, from: &[u8], to: &[u8]) -> Result<()> {
        let root = self.root()?;
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(());
        };
        let line = serde_json::to_vec(&crate::safe::manifest::Rename {
            at: self.now(),
            from: hex::encode(from),
            to: hex::encode(to),
            pos: 0,
        })?;
        disk::append_line(&bin, crate::safe::manifest::RENAMES, &line)
            .map_err(|e| anyhow!("cannot write beside the Safe Bin: {e}"))?;
        Ok(())
    }

    /// What the move left of the other folder that holds nothing (folders that are empty now,
    /// and empty files that have an empty twin in the folder that stays) goes into the merge's
    /// own Safe Bin batch, never removed outside it, so Undo merge and Put back bring it back.
    pub(super) fn merge_tidy(
        &self,
        conn: &Connection,
        id: i64,
        who: &Who,
        plan: &CopyPlan,
    ) -> Result<()> {
        let root = self.root()?;
        // Test builds only: a failure after the Safe Bin move.
        if crate::safe::failpoint::fails("merge_tidy") {
            return Err(anyhow!("the disk did not answer"));
        }
        let other = plan.source_bytes();
        let keep = plan.target_bytes();
        let mut left = 0i64;
        let mut found = Vec::new();
        if crate::safe::verify::find(&root, &other).is_ok() {
            let (above, name) = split(&other);
            let parent = root.open_names(&above).map_err(|e| anyhow!("{e}"))?;
            left = leftovers(&root, &parent, &name, &other, &keep, &[], &mut found)?;
            if left == 0 {
                found.push(crate::safe::run::Leftover {
                    path: other.clone(),
                    folder: true,
                    twin: None,
                    keep: Some(keep.clone()),
                });
            }
        }
        let mut result = self.result_of(conn, id)?;
        let batch = result
            .get("batch")
            .and_then(|b| b.as_str())
            .map(str::to_string);
        match batch {
            // The merge moved nothing to the Safe Bin, so there is no batch to add them to:
            // they stay where they are.
            None => left += found.len() as i64,
            Some(batch) if !found.is_empty() => {
                let out = self.bin_leftovers(conn, who, &batch, plan.retention_days, &found)?;
                left += out.stayed.len() as i64;
                let before = result
                    .get("leftovers")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                result["leftovers"] = json!(before + out.moved);
                self.set_result(conn, id, &result)?;
                if let Some(why) = out.stopped {
                    return refuse(format!(
                        "moving the empty folders left in {} to the Safe Bin stopped: {why}",
                        shown(&other)
                    ));
                }
            }
            Some(_) => {}
        }
        result["left"] = json!(left);
        self.set_result(conn, id, &result)?;
        Ok(())
    }

    /// The new name of a merge must not be a place that a person's folders, the shared folders,
    /// or (for the other folder's own name) labels and marks name already: those entries would
    /// be of the merged folder then, and Undo merge could not tell them from the ones that came
    /// with it (MERGE-1). A label or mark at a name where nothing is any more is let go by the
    /// rename (`reindex::follow_path`), so it bars nothing.
    pub(super) fn name_not_in_settings(
        &self,
        conn: &Connection,
        who: &Who,
        place: &[u8],
        other: &[u8],
    ) -> Result<()> {
        let mut whose = folders_named(conn, place)?;
        if place == other {
            for (table, what) in [
                ("folder_labels", "a folder label"),
                ("protect_marks", "a Protect mark"),
                ("leave_marks", "a Leave alone mark"),
            ] {
                let paths: Vec<Vec<u8>> = conn
                    .prepare(&format!("SELECT path FROM {table}"))?
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                if paths.iter().any(|p| within(p, place)) {
                    whose.push(what.to_string());
                }
            }
        }
        if whose.is_empty() {
            return Ok(());
        }
        // Only the owner is told which setting.
        let what = if who.is_owner() {
            whose.join(" and ")
        } else {
            "a setting".to_string()
        };
        refuse(format!(
            "The name {} is used by {what}, which would then be of the merged folder. Choose another name.",
            lossy(last_name(place))
        ))
    }

    pub(super) fn merge_rename(
        &self,
        conn: &Connection,
        id: i64,
        saved: &WhoSaved,
        plan: &CopyPlan,
    ) -> Result<()> {
        let name = &saved.name_now(conn);
        let Some(new_name) = &plan.new_name else {
            return Ok(());
        };
        let keep = plan.target_bytes();
        let new_path = join(&parent_of(&keep), new_name.as_bytes());
        let root = self.root()?;
        let mut result = self.result_of(conn, id)?;
        if result.get("renamed").is_some() {
            return Ok(());
        }
        // A stop right after the rename: the folder written down before it is at the new name,
        // so the rename was made and only what follows it is left. A folder can stand at one
        // name only, so this holds even when someone made a new folder at the old name since.
        let made_before = (result.get("renaming").and_then(|r| r["ino"].as_i64()))
            .is_some_and(|ino| matches!(folder_there(&root, &new_path, Some(ino)), Ok(true)));
        // Under the engine lock, the new place is asked the rule of a plain rename again, for
        // the person whose job it is (security review of the hotfix, MUST 1; planning BC), and
        // the rename is a new write: the person as they are now must still be allowed to change
        // the folder that stays. One who left the People list, or may only look now, gets no
        // rename; the merge stands (safety review of 848f94d, SHOULD; group 3 T7).
        let _lock = if made_before {
            None
        } else {
            Some(self.lock()?)
        };
        let rule = if made_before {
            Ok(())
        } else {
            self.who_now(conn, saved).and_then(|who| {
                let seen = self.seen_of(conn, &who)?;
                self.may_change(&seen, &keep)?;
                self.rename_rule(conn, &seen, &keep, &new_path)?;
                // Asked again: it can have been given since the Plan.
                self.name_not_in_settings(conn, &who, &new_path, &plan.source_bytes())
            })
        };
        let renamed = if made_before {
            Ok(())
        } else if let Err(e) = rule {
            Err(format!(
                ": {}",
                e.downcast_ref::<Refusal>()
                    .map_or_else(|| format!("{e:#}"), |r| r.text.clone())
            ))
        } else if on_disk(&root, &new_path) {
            Err(": something has that name".to_string())
        } else {
            let (above, old) = split(&keep);
            match root
                .open_names(&above)
                .and_then(|parent| parent.stat(&old).map(|st| (parent, st)))
            {
                Err(e) => Err(format!(" ({e})")),
                Ok((parent, st)) => {
                    // Written down first, so that a stop just after the rename can finish what
                    // follows it.
                    result["renaming"] =
                        json!({"to": hex::encode(&new_path), "dev": st.dev, "ino": st.ino});
                    self.set_result(conn, id, &result)?;
                    self.journal(
                        id,
                        json!({"renaming": hex::encode(&keep), "to": hex::encode(&new_path), "dev": st.dev, "ino": st.ino}),
                    )?;
                    crate::safe::reindex::want(conn, &[(&above.join(&b'/'), false)])?;
                    match crate::safe::reindex::hide_first(conn, &self.config, &keep, &new_path) {
                        Err(e) => Err(format!(": {e}")),
                        Ok(hidden) => {
                            let new = new_name.as_bytes();
                            // A rename done whose folder sync failed is done: its hidden places
                            // stay written down, and the marks follow.
                            let is = (st.dev, st.ino);
                            let step = "merge_rename";
                            disk::rename_new_told(&parent, &old, &parent, new, step, is)
                                .map(|how| renamed_here(conn, how, &parent, &keep, &new_path))
                                .map_err(|e| {
                                    let still = parent.holds(&old, is);
                                    crate::safe::reindex::hide_undone(conn, hidden, still);
                                    format!(" ({e})")
                                })
                        }
                    }
                }
            }
        };
        let text = match renamed {
            Ok(()) => {
                // Test builds only: a stop right after the rename, before what follows it.
                crate::safe::failpoint::hit("merge_renamed");
                // "renamed" is written only after what follows the rename, so a stop in between
                // does it again (both steps can be done twice without harm).
                self.note_rename(&keep, &new_path)?;
                let marks = crate::safe::reindex::heard(
                    conn,
                    "merge_rename",
                    &new_path,
                    rename_everywhere(conn, &self.config, &keep, &new_path),
                );
                result["renamed"] = json!(hex::encode(&new_path));
                // No person's or shared folder had this name before (`name_not_in_settings`): an
                // Undo needs no word about them. A merge of a program before this one lacks it.
                result["nameWasFree"] = json!(true);
                self.set_result(conn, id, &result)?;
                self.journal(id, json!({"renamed": hex::encode(&new_path)}))?;
                match marks {
                    Ok(_) => format!(
                        "{name} renamed {} to {new_name}. Marks and protection moved with it.",
                        shown(&keep)
                    ),
                    Err(e) => format!(
                        "{name} renamed {} to {new_name}, but the marks could not all follow ({e:#}). {}",
                        shown(&keep),
                        check_marks(saved.key == Who::Owner.key(), self.owner(), &keep)
                    ),
                }
            }
            Err(why) => {
                let text = format!(
                    "{} could not be renamed to {new_name}{}. The merge stands under the old name.",
                    shown(&keep),
                    why.trim_end_matches('.')
                );
                // For the job's end words and its card (UI review of round 2, MUST 2).
                result["renameSkipped"] = json!(true);
                result["renameSkippedTo"] = json!(new_name);
                result["renameSkippedWhy"] = json!(text);
                text
            }
        };
        self.set_result(conn, id, &result)?;
        // A skipped rename is said once, at the end of the merged line (UI review of 848f94d,
        // NIT; group 3 T7); a rename made has its own line.
        if result.get("renamed").is_some() {
            self.log(Some(conn), name, "renamed", "", &text, json!({"job": id}))?;
        }
        Ok(())
    }

    /// Whether this merge's Undo is the owner's alone now, for `who`: the folder it kept (by its
    /// old name or the new one) is at or below a hidden folder, or holds one, so family's Undo
    /// would bring what is kept there into sight (security review of the hotfix, MUST 1).
    pub(super) fn only_owner_undoes(
        &self,
        conn: &Connection,
        who: &Who,
        keep: &[u8],
        result: &Value,
    ) -> Result<bool> {
        if who.is_owner() {
            return Ok(false);
        }
        let seen = self.seen_of(conn, who)?;
        let now = result
            .get("renamed")
            .and_then(|v| v.as_str())
            .and_then(|h| hex::decode(h).ok());
        Ok([Some(keep.to_vec()), now]
            .into_iter()
            .flatten()
            // holds_hidden covers hidden and below-hidden too (code review of the hotfix, NIT E).
            .any(|p| holds_hidden(&seen, &p)))
    }

    /// The rename of an Undo merge is a rename of today: the person as they are now must still be
    /// allowed to make it, as `merge_rename` asks for the way there (MERGE-7). The owner always is.
    fn may_rename_back(
        &self,
        conn: &Connection,
        who: &Who,
        now: &[u8],
        keep: &[u8],
        other: &[u8],
    ) -> Result<()> {
        if who.is_owner() {
            return Ok(());
        }
        let seen = self.seen_of(conn, who)?;
        let theirs = self
            .may_change(&seen, now)
            .and_then(|()| self.may_change(&seen, other));
        theirs.map_err(|e| {
            if e.is::<Refusal>() {
                self.owner_undoes()
            } else {
                e
            }
        })?;
        // The rule of a plain rename has its own reason, in the words a plain rename has.
        self.rename_rule(conn, &seen, now, keep)
            .map(|_| ())
            .map_err(|e| match e.downcast::<Refusal>() {
                Ok(r) => Refusal::not_allowed(format!(
                    "{} cannot have the name {} again: {} Only {} can undo this merge now. Nothing was changed.",
                    shown(now),
                    lossy(last_name(keep)),
                    r.text,
                    self.owner()
                ))
                .into(),
                Err(e) => e,
            })
    }

    fn owner_undoes(&self) -> anyhow::Error {
        Refusal::not_allowed(format!(
            "This merge is not all in folders you may change now, so only {} can undo it. Nothing was changed.",
            self.owner()
        ))
        .into()
    }

    /// Whether the folder a merge renamed is still at the name it gave (`now`): by its inode,
    /// written down just before the rename. The device number is not asked, as it can be another
    /// one after a restart. A merge that wrote no inode down is asked only whether anything is
    /// there, as before. An error is one of reading: nobody can say.
    fn merged_there(&self, result: &Value, now: &[u8]) -> Result<bool, rustix::io::Errno> {
        let root = self.root().map_err(|_| rustix::io::Errno::IO)?;
        let ino = result.get("renaming").and_then(|r| r["ino"].as_i64());
        folder_there(&root, now, ino)
    }

    /// Undo a merge: the name back first, then the other folder out of the Safe Bin. A folder
    /// that has another name since, or is not there any more, keeps what it has: only the other
    /// folder comes back then.
    pub fn undo_merge(&self, conn: &Connection, who: &Who, id: i64) -> Result<String> {
        // Once for all of it (ruling M1), before the record is read: two presses at the same
        // moment go one after the other.
        let lock = self.lock()?;
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT who,state,plan,result FROM copy_jobs WHERE id=?1 AND kind='merge'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, plan, result)) = row else {
            return refuse("There is no such merge.");
        };
        let by: WhoSaved = serde_json::from_str(&by)?;
        if by.key != who.key() && !who.is_owner() {
            // The same answer as for a number that is no merge: trying numbers tells nothing.
            return refuse("There is no such merge.");
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let mut result: Value = serde_json::from_str(&result).unwrap_or_else(|_| json!({}));
        // One that a program before this one ended in the middle of its Safe Bin move, without a
        // word of the batch in its record.
        if state == "failed" && result.get("batch").is_none() {
            self.cut_batch(conn, &mut result)?;
        }
        let moved = result.get("batch").and_then(|b| b.as_str()).is_some();
        if !(state == "done" || (state == "failed" && moved)) {
            return refuse("Only a merge that moved its folder to the Safe Bin can be undone.");
        }
        if result.get("undone").is_some() {
            return refuse("That merge was undone already.");
        }
        let keep = plan.target_bytes();
        let root = self.root()?;
        let who_name = who.name(self.owner());
        // A folder the merge renamed that is now at or below a hidden folder, or holds one, is
        // the owner's: family's Undo would bring what is kept there into sight (security review
        // of the hotfix, MUST 1).
        if self.only_owner_undoes(conn, who, &keep, &result)? {
            return Err(Refusal::not_allowed(format!(
                "This folder is hidden from family by a setting now, so only {} can undo this merge. Nothing was changed.",
                self.owner()
            ))
            .into());
        }
        // Asked before the name goes back: with nothing left to bring back there is nothing to
        // undo, whether it went for good or came back by Put back (MERGE-10).
        let batch = result
            .get("batch")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let mut all_back = false;
        if let Some(b) = &batch {
            let now = BinNow::of(conn, b)?;
            // An Undo cut at its very end: all is back and there is no name to give back, so only
            // the record of it is missing. It is written now.
            let to_rename = (result.get("renamed").and_then(|v| v.as_str()))
                .and_then(|h| hex::decode(h).ok())
                .is_some_and(|name| !matches!(self.merged_there(&result, &name), Ok(false)));
            all_back = now.waits == 0 && now.back > 0 && now.gone == 0 && !to_rename;
            if now.waits == 0 && now.gone > 0 {
                return refuse(format!(
                    "This merge cannot be undone any more: {} of {} left the Safe Bin for good when their time there was over, and nothing of it waits there now. The copies in {} stay. Nothing was changed.",
                    now.gone_words(),
                    shown(&plan.source_bytes()),
                    shown(&keep)
                ));
            }
            if now.waits == 0 && now.back > 0 && !all_back {
                return refuse(format!(
                    "What this merge took from {} was put back already. Nothing was changed.",
                    shown(&plan.source_bytes())
                ));
            }
        }
        let mut marks_behind: Option<String> = None;
        let mut left_as_is = String::new();
        let (mut whole, mut name_given_back) = (true, false);
        // Whose folders named the other folder's name when a merge of an earlier program is
        // undone: nobody can say whether they had it before the merge.
        let mut whose: Vec<String> = Vec::new();
        // An Undo that gave the old name back and stopped there is ended first.
        if self.end_rename_back(conn, id, &keep, &mut result)? {
            tracing::info!(job = id, "an Undo merge that had stopped goes on");
        }
        let renamed =
            (result.get("renamed").and_then(|v| v.as_str())).and_then(|h| hex::decode(h).ok());
        if let Some(now) = &renamed
            && !self.merged_there(&result, now).map_err(|e| {
                Refusal::new(format!(
                    "{} could not be looked at ({e}). Nothing was changed.",
                    shown(now)
                ))
            })?
        {
            left_as_is = format!(
                " The merged folder is not at {} any more, so it keeps the name it has now.",
                shown(now)
            );
        } else if let Some(now) = renamed {
            if on_disk(&root, &keep) {
                let other = plan.source_bytes();
                let way = if within(&other, &now) {
                    format!(
                        " Give one of the two folders, {} or {}, another name first; then Undo merge works.",
                        shown(&keep),
                        shown(&now)
                    )
                } else {
                    format!(
                        " Put back in the Safe Bin brings {} back without the old name.",
                        shown(&other)
                    )
                };
                return refuse(format!(
                    "{} is there again, so the name cannot go back. Nothing was changed.{way}",
                    shown(&keep)
                ));
            }
            self.may_rename_back(conn, who, &now, &keep, &plan.source_bytes())?;
            let (above, cur) = split(&now);
            let (_, old) = split(&keep);
            let parent = root.open_names(&above).map_err(|e| anyhow!("{e}"))?;
            let is = parent.stat(&cur).map_err(|e| {
                Refusal::new(format!(
                    "{} could not be renamed back ({e}). Nothing was changed.",
                    shown(&now)
                ))
            })?;
            // Written down first, for a stop right after the rename (`recover_undo_merge`); the
            // note of the changed folder puts both on the disk.
            result["renamingBack"] = json!({"dev": is.dev, "ino": is.ino});
            self.set_result(conn, id, &result)?;
            crate::safe::reindex::want(conn, &[(&above.join(&b'/'), false)])?;
            if result.get("nameWasFree").is_none() && now == plan.source_bytes() {
                whose = folders_named(conn, &now)?;
            }
            let hidden = crate::safe::reindex::hide_first(conn, &self.config, &now, &keep)?;
            let (step, is) = ("merge_undo_rename", (is.dev, is.ino));
            let how =
                disk::rename_new_told(&parent, &cur, &parent, &old, step, is).map_err(|e| {
                    crate::safe::reindex::hide_undone(conn, hidden, parent.holds(&cur, is));
                    Refusal::new(format!(
                        "{} could not be renamed back ({e}). Nothing was changed.",
                        shown(&now)
                    ))
                })?;
            renamed_here(conn, how, &parent, &now, &keep);
            self.note_rename(&now, &keep)?;
            crate::safe::failpoint::hit("merge_undo_noted");
            // The folder has its old name on the disk now: whatever the index says, the other
            // folder still comes back. What did not follow is written down (`heard`) and said.
            let followed = crate::safe::reindex::heard(
                conn,
                "merge_undo_rename",
                &keep,
                rename_everywhere(conn, &self.config, &now, &keep),
            );
            if followed.is_err() {
                marks_behind = Some(check_marks(who.is_owner(), self.owner(), &now));
            }
            crate::safe::failpoint::hit("merge_undo_followed");
            // The name is back and everything followed: from here on Put back is free, and a
            // second press only brings the files back.
            name_is_back(&mut result);
            name_given_back = true;
            self.set_result(conn, id, &result)?;
        }
        let mut text = format!(
            "{who_name} undid the merge of {} into {}.",
            shown(&plan.source_bytes()),
            shown(&keep)
        );
        text.push_str(&left_as_is);
        if !whose.is_empty() {
            text.push_str(&if who.is_owner() {
                format!(
                    " Look at People: {} name {} now. If that was {} before the merge, change it back.",
                    whose.join(" and "),
                    shown(&keep),
                    shown(&plan.source_bytes())
                )
            } else {
                format!(
                    " Ask {} to look at People: some folders there name {} now.",
                    self.owner(),
                    shown(&keep)
                )
            });
        }
        if let Some(marks) = &marks_behind {
            text.push_str(&format!(" {marks}"));
        }
        let mut now = BinNow::default();
        // What the batch says now, not the counters of the merge: a stop after some leftovers
        // moved but before their count was written leaves them in the batch only.
        if let Some(b) = &batch {
            now = BinNow::of(conn, b)?;
        }
        if all_back {
            text.push_str(" What went to the Safe Bin was put back already.");
        } else if let Some(batch) = batch.as_deref().filter(|_| any_moved(&result, &now)) {
            // For a stop when all is back and the History line is not written: its Undo merge
            // still has that to do (`still_open` in web_safe.rs).
            result["undoing"] = json!(true);
            self.set_result(conn, id, &result)?;
            let out = self
                .put_back_locked(&lock, who, crate::safe::back::Target::Batch(batch))
                .map_err(|e| {
                    let Some(marks) = &marks_behind else {
                        return e;
                    };
                    // Said now: a second press does not come here again.
                    let more = format!(" {} has its old name again. {marks}", shown(&keep));
                    match e.downcast::<Refusal>() {
                        Ok(mut r) => {
                            r.text.push_str(&more);
                            r.into()
                        }
                        Err(e) => {
                            tracing::error!(problem = %format!("{e:#}"), "Undo merge could not put its files back");
                            Refusal::new(format!("The files could not be put back.{more}")).into()
                        }
                    }
                })?;
            // Things outside the person's folders wait for the owner's press, so the merge is
            // not undone yet; when nothing else was done, nothing is said to be (MERGE-7).
            whole = out.not_theirs == 0;
            if !whole && out.back.is_empty() && !name_given_back {
                return Err(self.owner_undoes());
            }
            now = BinNow::of(conn, batch)?;
            if out.back.is_empty() && now.waits > 0 {
                // Nothing came back: it can be pressed again, and is not said to be undone.
                whole = false;
                if !name_given_back {
                    return refuse(format!("{} Nothing was changed.", out.text));
                }
                text = format!("{who_name} gave {} its old name back.", shown(&keep));
                text.extend(marks_behind.iter().map(|m| format!(" {m}")));
            }
            text.push(' ');
            text.push_str(&out.text);
            if now.gone > 0 {
                text.push_str(&format!(
                    " {} of {} cannot come back: {} removed for good when the time in the Safe Bin was over.",
                    now.gone_words(),
                    plan.source_name,
                    if now.gone_words().starts_with("1 ") { "it was" } else { "they were" }
                ));
            }
            if !out.back.is_empty()
                && let Some(why) = out.stay.first()
            {
                text.push_str(&format!(
                    " {} still in the Safe Bin. The first reason: {why}",
                    count(now.waits, "thing is", "things are")
                ));
            }
            if out.not_theirs > 0 {
                text.push_str(&format!(
                    " {} can bring back the rest with Undo merge.",
                    self.owner()
                ));
            }
        }
        // A later merge of the same set may have renamed the folder that stays: the copies are
        // there, under its name now (group 3 T6).
        let now_called: Option<String> = match result.get("set").and_then(|v| v.as_i64()) {
            Some(set) => conn
                .query_row(
                    "SELECT json_extract(result,'$.renamed') FROM copy_jobs
                      WHERE kind='merge' AND json_extract(result,'$.set')=?1 AND id<>?2
                        AND json_extract(result,'$.renamed') IS NOT NULL
                        AND json_extract(result,'$.undone') IS NULL",
                    params![set, id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|h| hex::decode(h).ok())
                .map(|p| lossy(last_name(&p))),
            None => None,
        };
        text.push_str(&format!(
            " The {} copied into {}{} stay there; {}.",
            count(plan.items.len() as i64, "file", "files"),
            plan.target_name,
            now_called
                .map(|n| format!(" (now called {n})"))
                .unwrap_or_default(),
            if now.gone == 0 && now.waits == 0 {
                "they are copies"
            } else {
                "keep them, as they may be the only ones of what did not come back"
            }
        ));
        crate::safe::failpoint::hit("merge_undo_back");
        // The line first: a stop between the two is mended from it (`recover_undo_merge`).
        let mut detail = json!({"job": id});
        if !whole {
            detail["partly"] = json!(true);
        }
        self.log(Some(conn), &who_name, "merge_undone", "", &text, detail)?;
        crate::safe::failpoint::hit("merge_undone_between");
        if whole {
            result["undone"] = json!(self.now());
            self.set_result(conn, id, &result)?;
        }
        Ok(text)
    }

    /// At a start: an Undo merge that gave the folder its old name back and stopped before what
    /// follows the rename. The marks go with the folder now, and the name is no longer something
    /// to undo: a second press of Undo brings the other folder back.
    /// One whose History line was written, and not yet its row, was undone then, unless the line
    /// says that only a part came back. (A line from
    /// before the merge was made is of an older index, and another merge's.)
    pub fn recover_undo_merge(&self, conn: &Connection) -> Result<Vec<String>> {
        let mended = conn.execute(
            "UPDATE copy_jobs SET result=json_set(result,'$.undone',l.at)
               FROM (SELECT json_extract(detail,'$.job') AS job, max(at) AS at
                       FROM history WHERE kind='merge_undone'
                        AND json_extract(detail,'$.partly') IS NULL GROUP BY 1) AS l
              WHERE copy_jobs.kind='merge' AND copy_jobs.id=l.job AND l.at>=copy_jobs.created
                AND json_extract(copy_jobs.result,'$.undone') IS NULL",
            [],
        );
        let rows: Vec<(i64, String, String)> = conn
            .prepare(
                "SELECT id,plan,result FROM copy_jobs WHERE kind='merge'
                    AND json_extract(result,'$.renamingBack') IS NOT NULL
                    AND json_extract(result,'$.renamed') IS NOT NULL
                    AND json_extract(result,'$.undone') IS NULL ORDER BY id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut notes = Vec::new();
        // Nor does a record that cannot be read here stop the program.
        if let Err(e) = mended {
            let words = format!(
                "Whether a merge was undone just before TidyDrive stopped cannot be read from History now: {e:#}. It is tried again at the next start of TidyDrive."
            );
            crate::safe::recover::note_waits(conn, "merge lines", Some(&words))?;
            notes.push(words);
        }
        for (id, plan, result) in rows {
            // One merge that cannot be settled never stops the others, or the program.
            if let Err(e) = self.recover_undo_merge_one(conn, id, &plan, &result, &mut notes) {
                let words = format!(
                    "The Undo of merge {id} cannot be finished now: {e:#}. It is left as it is, and tried again at the next start of TidyDrive."
                );
                crate::safe::recover::note_waits(conn, &format!("merge {id}"), Some(&words))?;
                notes.push(words);
            }
        }
        Ok(notes)
    }

    fn recover_undo_merge_one(
        &self,
        conn: &Connection,
        id: i64,
        plan: &str,
        result: &str,
        notes: &mut Vec<String>,
    ) -> Result<()> {
        let keep = serde_json::from_str::<CopyPlan>(plan)?.target_bytes();
        let mut result: Value = serde_json::from_str(result)?;
        if self.end_rename_back(conn, id, &keep, &mut result)? {
            notes.push(format!(
                "merge {id}: its Undo stopped after the old name was back"
            ));
        } else if result.get("renamingBack").is_some() {
            // Still written: nobody can say now, so it waits, and that is said.
            return Err(anyhow!(
                "whether {} has its old name back cannot be read now",
                shown(&keep)
            ));
        }
        Ok(())
    }

    /// Ends the rename of an Undo merge that was cut (`renamingBack` is still written): what
    /// follows a rename is done when the folder has its old name back, and nothing when it has
    /// not. True for the first. When nobody can say, it stays written for the next time.
    fn end_rename_back(
        &self,
        conn: &Connection,
        id: i64,
        keep: &[u8],
        result: &mut Value,
    ) -> Result<bool> {
        let Some(ino) = result.get("renamingBack").map(|r| r["ino"].as_i64()) else {
            return Ok(false);
        };
        let Some(now) = result["renamed"].as_str().and_then(|h| hex::decode(h).ok()) else {
            return Ok(false);
        };
        let back = match folder_there(&self.root()?, keep, ino) {
            Ok(back) => back && ino.is_some(),
            Err(e) => {
                tracing::warn!(job = id, problem = %e, "whether an Undo merge gave the old name back cannot be read now");
                return Ok(false);
            }
        };
        if back {
            let root_id = crate::scan::root_id(conn, &self.config)?;
            // Perhaps a second time: the same rename again counts once (`follow_renames`).
            self.note_rename(&now, keep)?;
            // Not a second time for one that had followed already.
            if db::dir_at(conn, root_id, &now)?.is_some() {
                let _ = crate::safe::reindex::heard(
                    conn,
                    "merge_undo_rename",
                    keep,
                    rename_everywhere(conn, &self.config, &now, keep),
                );
            }
            name_is_back(result);
        } else if let Some(r) = result.as_object_mut() {
            r.remove("renamingBack");
        }
        self.set_result(conn, id, result)?;
        Ok(back)
    }

    /// While Undo merge can still rename the folder back, a Put back of the merge's batch waits
    /// for it, so the two happen in order. Once the old name is taken again, Undo merge cannot,
    /// and Put back is the way back, unless the files would land in the renamed folder itself.
    /// Once the renamed folder is not at that name any more, nothing is left to wait for.
    pub fn merge_holding(&self, conn: &Connection, batch: &str) -> Result<Option<i64>> {
        let rows: Vec<(i64, String, String)> = conn
            .prepare(
                "SELECT id,result,plan FROM copy_jobs WHERE kind='merge' AND state IN ('done','failed')",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (id, r, plan) in rows {
            let v: Value = serde_json::from_str(&r).unwrap_or_default();
            let Some(renamed) = v
                .get("renamed")
                .and_then(|h| h.as_str())
                .and_then(|h| hex::decode(h).ok())
            else {
                continue;
            };
            if v.get("batch").and_then(|b| b.as_str()) != Some(batch) || v.get("undone").is_some() {
                continue;
            }
            if matches!(self.merged_there(&v, &renamed), Ok(false)) {
                continue;
            }
            let plan: CopyPlan = serde_json::from_str(&plan).unwrap_or_default();
            let into_renamed = within(&plan.source_bytes(), &renamed);
            let undo_can_rename = self
                .root()
                .map(|root| !on_disk(&root, &plan.target_bytes()))
                .unwrap_or(true);
            if into_renamed || undo_can_rename {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
}

/// What of a merge's batch is where now, by the index copy of its manifest.
#[derive(Default)]
struct BinNow {
    /// Things in the Safe Bin, or on their way to or from it.
    waits: i64,
    /// Things and files removed for good.
    gone: i64,
    gone_files: i64,
    /// Things put back.
    back: i64,
}

impl BinNow {
    fn of(conn: &Connection, batch: &str) -> Result<BinNow> {
        Ok(conn.query_row(
            "SELECT coalesce(sum(state NOT IN ('planned','not_moved','put_back','purged')),0),
                    coalesce(sum(state='purged'),0), coalesce(sum(files*(state='purged')),0),
                    coalesce(sum(state='put_back'),0)
               FROM bin_items WHERE batch=?1",
            [batch],
            |r| {
                Ok(BinNow {
                    waits: r.get(0)?,
                    gone: r.get(1)?,
                    gone_files: r.get(2)?,
                    back: r.get(3)?,
                })
            },
        )?)
    }

    /// The files that went for good; the things, when they held no file.
    fn gone_words(&self) -> String {
        match self.gone_files {
            0 => count(self.gone, "empty thing", "empty things"),
            n => count(n, "file", "files"),
        }
    }
}

/// Whether the merge's batch holds anything to put back, by the merge's counters or the batch.
fn any_moved(result: &Value, now: &BinNow) -> bool {
    let counted = |key: &str, none: i64| result.get(key).and_then(|v| v.as_i64()).unwrap_or(none);
    counted("moved", 1) > 0 || counted("leftovers", 0) > 0 || now.waits > 0
}

/// Whose folders, and whether the shared folders, name `place` or something in it: a few words
/// for each, for the owner.
fn folders_named(conn: &Connection, place: &[u8]) -> Result<Vec<String>> {
    let names_it = |f: &str| within(f.trim_matches('/').as_bytes(), place);
    let people: Vec<(String, String)> = conn
        .prepare("SELECT name,folders FROM people ORDER BY name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut out: Vec<String> = (people.into_iter())
        .filter(|(_, folders)| {
            let list: Vec<String> = serde_json::from_str(folders).unwrap_or_default();
            list.iter().any(|f| names_it(f))
        })
        .map(|(name, _)| format!("the folders of {name}"))
        .collect();
    if (rollup::shared_folders(conn)?.iter()).any(|f| names_it(f)) {
        out.push("the shared folders".into());
    }
    Ok(out)
}

/// Whether the folder with that inode is at `path` now; with none known, whether anything is.
fn folder_there(root: &Folder, path: &[u8], ino: Option<i64>) -> Result<bool, rustix::io::Errno> {
    use rustix::io::Errno;
    match crate::safe::verify::find(root, path) {
        Ok(f) => Ok(ino.is_none_or(|i| f.stat.kind == Kind::Folder && f.stat.ino == i)),
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The merge's new name is undone: nothing to rename back is left in its record. A program
/// before this one reads such a record as it reads one its own start made.
fn name_is_back(result: &mut Value) {
    if let Some(r) = result.as_object_mut() {
        r.remove("renamed");
        r.remove("renamingBack");
        r.insert("nameBack".into(), json!(true));
    }
}

/// What to look at when the records kept by path did not follow a merge's rename from `old`.
/// The pages are the owner's, so anyone else is told whom to ask, and nothing of hidden folders.
fn check_marks(is_owner: bool, owner: &str, old: &[u8]) -> String {
    let some = format!("Some marks may still be set on the name {}.", shown(old));
    if is_owner {
        format!(
            "{some} Check Protected, Main folders, Leave alone and People. Check the hidden folders in the settings file too."
        )
    } else {
        format!("{some} Ask {owner} to check Protected, Main folders, Leave alone and People.")
    }
}

/// After a rename: the index, Main folders, protection, leave-alone marks and people's folders
/// follow the new name, in one transaction. False when the index has no row of the folder to
/// rename, or a row of the new name already (a scan that began before the rename listed it):
/// the marks follow all the same, and the whole scan that is then owed settles the rows.
pub(super) fn rename_everywhere(
    conn: &Connection,
    config: &crate::config::Config,
    from: &[u8],
    to: &[u8],
) -> Result<bool> {
    let root_id = crate::scan::root_id(conn, config)?;
    // On the disk before the merge writes its rename down as done (ruling CV 2).
    crate::scan::owed::on_disk(conn, || {
        let row = db::dir_at(conn, root_id, from)?;
        let followed = match row {
            Some(dir) => crate::safe::reindex::rename_dir_row(conn, root_id, dir, last_name(to))?,
            None => false,
        };
        // Everything kept by path follows (the same as after any rename or move of the Archive).
        crate::safe::reindex::follow_path(conn, config, from, to, followed)?;
        Ok(followed)
    })
}

/// A folder of the Archive was renamed in the folder `dir` (`unsaved::renamed`).
fn renamed_here(conn: &Connection, how: disk::Renamed, dir: &disk::Folder, was: &[u8], now: &[u8]) {
    unsaved::renamed(conn, &Place::Archive, how, (dir, was), (dir, now));
}
