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
        if let Some(bin_plan) = result.get("binPlan").and_then(|p| p.as_str())
            && let Some(batch) = conn
                .query_row(
                    "SELECT id FROM bin_batches WHERE plan=?1",
                    [bin_plan],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
        {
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
                result["batch"] = json!(null);
                self.set_result(conn, id, &result)?;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        // Written down before anything moves, so a stop in the middle still knows its batch.
        result["binPlan"] = json!(answer.id);
        self.set_result(conn, id, &result)?;
        self.journal(id, json!({"binPlan": answer.id}))?;
        let out = self.run(conn, who, &answer.id, &answer.body.button)?;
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

    pub(super) fn merge_rename(
        &self,
        conn: &Connection,
        id: i64,
        saved: &WhoSaved,
        plan: &CopyPlan,
    ) -> Result<()> {
        let name = saved.name.as_str();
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
        let stat_at = |path: &[u8]| crate::safe::verify::find(&root, path).ok().map(|f| f.stat);
        // A stop right after the rename: the folder written down before it is at the new name,
        // so the rename was made and only what follows it is left. A folder can stand at one
        // name only, so this holds even when someone made a new folder at the old name since.
        let made_before = result.get("renaming").is_some_and(|r| {
            let (dev, ino) = (
                r.get("dev").and_then(|v| v.as_i64()),
                r.get("ino").and_then(|v| v.as_i64()),
            );
            stat_at(&new_path).is_some_and(|st| {
                st.kind == Kind::Folder && Some(st.dev) == dev && Some(st.ino) == ino
            })
        });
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
                self.rename_rule(conn, &seen, &keep, &new_path).map(|_| ())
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
                            disk::rename_new_known(&parent, &old, &parent, new, step, is).map_err(
                                |e| {
                                    let still = parent.holds(&old, is);
                                    crate::safe::reindex::hide_undone(conn, hidden, still);
                                    format!(" ({e})")
                                },
                            )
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

    /// Undo a merge: the name back first, then the other folder out of the Safe Bin.
    pub fn undo_merge(&self, conn: &Connection, who: &Who, id: i64) -> Result<String> {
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
            return Err(Refusal::not_allowed("That merge was made by someone else.").into());
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let mut result: Value = serde_json::from_str(&result).unwrap_or_else(|_| json!({}));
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
        let mut marks_behind: Option<String> = None;
        if let Some(now) = result
            .get("renamed")
            .and_then(|v| v.as_str())
            .and_then(|h| hex::decode(h).ok())
        {
            if on_disk(&root, &keep) {
                let other = plan.source_bytes();
                let way = if within(&other, &now) {
                    String::new()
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
            let hidden = crate::safe::reindex::hide_first(conn, &self.config, &now, &keep)?;
            let (step, is) = ("merge_undo_rename", (is.dev, is.ino));
            disk::rename_new_known(&parent, &cur, &parent, &old, step, is).map_err(|e| {
                crate::safe::reindex::hide_undone(conn, hidden, parent.holds(&cur, is));
                Refusal::new(format!(
                    "{} could not be renamed back ({e}). Nothing was changed.",
                    shown(&now)
                ))
            })?;
            self.note_rename(&now, &keep)?;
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
        }
        let mut text = format!(
            "{who_name} undid the merge of {} into {}.",
            shown(&plan.source_bytes()),
            shown(&keep)
        );
        if let Some(marks) = &marks_behind {
            text.push_str(&format!(" {marks}"));
        }
        // The counters, and the batch itself: a stop after some leftovers moved but before
        // their count was written leaves them in the batch only.
        let in_batch = |batch: &str| -> Result<bool> {
            Ok(conn.query_row(
                "SELECT count(*) FROM bin_items WHERE batch=?1 AND state='in_bin'",
                [batch],
                |r| r.get::<_, i64>(0),
            )? > 0)
        };
        let any_moved = result.get("moved").and_then(|v| v.as_i64()).unwrap_or(1) > 0
            || result
                .get("leftovers")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                > 0
            || match result.get("batch").and_then(|v| v.as_str()) {
                Some(b) => in_batch(b)?,
                None => false,
            };
        if let Some(batch) = result
            .get("batch")
            .and_then(|v| v.as_str())
            .filter(|_| any_moved)
        {
            let out = self
                .put_back(who, crate::safe::back::Target::Batch(batch))
                .map_err(|e| {
                    let Some(marks) = &marks_behind else {
                        return e;
                    };
                    // Said now: the name is back already, and a second press is refused.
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
            text.push(' ');
            text.push_str(&out.text);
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
            " The {} copied into {}{} stay there; they are copies.",
            count(plan.items.len() as i64, "file", "files"),
            plan.target_name,
            now_called
                .map(|n| format!(" (now called {n})"))
                .unwrap_or_default()
        ));
        result["undone"] = json!(self.now());
        self.set_result(conn, id, &result)?;
        self.log(
            Some(conn),
            &who_name,
            "merge_undone",
            "",
            &text,
            json!({"job": id}),
        )?;
        Ok(text)
    }

    /// At a start: an Undo merge that gave the folder its old name back and stopped before what
    /// follows the rename. The marks go with the folder now, and the name is no longer something
    /// to undo: a second press of Undo brings the other folder back.
    pub fn recover_undo_merge(&self, conn: &Connection) -> Result<Vec<String>> {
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
        let Some(now) = result["renamed"].as_str().and_then(|h| hex::decode(h).ok()) else {
            return Ok(());
        };
        let is = (
            result["renamingBack"]["dev"].as_i64(),
            result["renamingBack"]["ino"].as_i64(),
        );
        let back = crate::safe::verify::find(&self.root()?, &keep)
            .is_ok_and(|f| (Some(f.stat.dev), Some(f.stat.ino)) == is);
        if back {
            let root_id = crate::scan::root_id(conn, &self.config)?;
            self.note_rename(&now, &keep)?;
            // Not a second time for one that had followed already.
            if db::dir_at(conn, root_id, &now)?.is_some() {
                let _ = crate::safe::reindex::heard(
                    conn,
                    "merge_undo_rename",
                    &keep,
                    rename_everywhere(conn, &self.config, &now, &keep),
                );
            }
            if let Some(r) = result.as_object_mut() {
                r.remove("renamed");
            }
            notes.push(format!(
                "merge {id}: its Undo stopped after the old name was back"
            ));
        }
        if let Some(r) = result.as_object_mut() {
            r.remove("renamingBack");
        }
        self.set_result(conn, id, &result)?;
        Ok(())
    }

    /// While Undo merge can still rename the folder back, a Put back of the merge's batch waits
    /// for it, so the two happen in order. Once the old name is taken again, Undo merge cannot,
    /// and Put back is the way back, unless the files would land in the renamed folder itself.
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
