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
    pub(super) fn note_rename(&self, from: &[u8], to: &[u8]) -> Result<()> {
        let root = self.root()?;
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(());
        };
        let line = serde_json::to_vec(&crate::safe::manifest::Rename {
            at: self.now(),
            from: hex::encode(from),
            to: hex::encode(to),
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
        name: &str,
        plan: &CopyPlan,
    ) -> Result<()> {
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
        let renamed = if made_before {
            Ok(())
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
                    disk::rename_new(&parent, &old, &parent, new_name.as_bytes(), "merge_rename")
                        .map_err(|e| format!(" ({e})"))
                }
            }
        };
        let text = match renamed {
            Ok(()) => {
                // "renamed" is written only after what follows the rename, so a stop in between
                // does it again (both steps can be done twice without harm).
                self.note_rename(&keep, &new_path)?;
                let marks = rename_everywhere(conn, &self.config, &keep, &new_path);
                result["renamed"] = json!(hex::encode(&new_path));
                self.set_result(conn, id, &result)?;
                self.journal(id, json!({"renamed": hex::encode(&new_path)}))?;
                match marks {
                    Ok(()) => format!(
                        "{name} renamed {} to {new_name}. Marks and protection moved with it.",
                        shown(&keep)
                    ),
                    Err(e) => format!(
                        "{name} renamed {} to {new_name}, but the marks could not all follow ({e:#}). Check Protected and Main folders.",
                        shown(&keep)
                    ),
                }
            }
            Err(why) => {
                result["renameSkipped"] = json!(true);
                format!(
                    "{} could not be renamed to {new_name}{why}. The merge stands under the old name.",
                    shown(&keep)
                )
            }
        };
        self.set_result(conn, id, &result)?;
        self.log(Some(conn), name, "renamed", "", &text, json!({"job": id}))?;
        Ok(())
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
            disk::rename_new(&parent, &cur, &parent, &old, "merge_undo_rename").map_err(|e| {
                Refusal::new(format!(
                    "{} could not be renamed back ({e}). Nothing was changed.",
                    shown(&now)
                ))
            })?;
            self.note_rename(&now, &keep)?;
            rename_everywhere(conn, &self.config, &now, &keep)?;
        }
        let mut text = format!(
            "{who_name} undid the merge of {} into {}.",
            shown(&plan.source_bytes()),
            shown(&keep)
        );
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
            let out = self.put_back(who, crate::safe::back::Target::Batch(batch))?;
            text.push(' ');
            text.push_str(&out.text);
        }
        text.push_str(&format!(
            " The {} copied into {} stay there; they are copies.",
            count(plan.items.len() as i64, "file", "files"),
            plan.target_name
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

/// Looks below `name` (at `path`) for what holds nothing: empty folders, and empty files with
/// an empty file of the same name at the same place in `keep`. Returns how many other things
/// stay; 0 means all of `name` holds nothing, and the caller takes it whole. Otherwise the
/// topmost things that hold nothing are added to `out`.
pub(in crate::safe) fn leftovers(
    root: &Folder,
    parent: &Folder,
    name: &[u8],
    path: &[u8],
    keep: &[u8],
    rel: &[Vec<u8>],
    out: &mut Vec<crate::safe::run::Leftover>,
) -> Result<i64> {
    let st = parent.stat(name).map_err(|e| anyhow!("{e}"))?;
    if st.kind != Kind::Folder {
        if st.kind == Kind::File && st.size == 0 {
            let twin = rel.iter().fold(keep.to_vec(), |p, r| join(&p, r));
            if crate::safe::verify::find(root, &twin)
                .is_ok_and(|f| f.stat.kind == Kind::File && f.stat.size == 0)
            {
                return Ok(0);
            }
        }
        return Ok(1);
    }
    let sub = parent.open(name).map_err(|e| anyhow!("{e}"))?;
    let mut left = 0;
    let mut empty = Vec::new();
    for child in sub.names().map_err(|e| anyhow!("{e}"))? {
        let mut r = rel.to_vec();
        r.push(child.clone());
        let child_path = join(path, &child);
        let here = leftovers(root, &sub, &child, &child_path, keep, &r, out)?;
        if here == 0 {
            let folder = sub.stat(&child).is_ok_and(|c| c.kind == Kind::Folder);
            let same_place = r.iter().fold(keep.to_vec(), |p, x| join(&p, x));
            let (twin, keep_at) = if folder {
                (None, Some(same_place))
            } else {
                (Some(same_place), None)
            };
            empty.push(crate::safe::run::Leftover {
                path: child_path,
                folder,
                twin,
                keep: keep_at,
            });
        }
        left += here;
    }
    if left > 0 {
        out.extend(empty);
    }
    Ok(left)
}

/// After a rename: the index, Main folders, protection, leave-alone marks and people's folders
/// follow the new name.
pub(super) fn rename_everywhere(
    conn: &Connection,
    config: &crate::config::Config,
    from: &[u8],
    to: &[u8],
) -> Result<()> {
    let root_id = crate::scan::root_id(conn, config)?;
    if let Some(dir) = db::dir_at(conn, root_id, from)? {
        conn.execute(
            "UPDATE dirs SET name=?2 WHERE id=?1",
            params![dir, last_name(to)],
        )?;
        crate::safe::mirror::index_renamed();
    }
    // The kept copies of things in the Safe Bin, as the pages show them.
    let kept: Vec<(String, i64, Vec<u8>)> = conn
        .prepare("SELECT batch,n,keeper FROM bin_items WHERE keeper IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (batch, n, k) in kept {
        if let Some(p) = rename_path(&k, from, to) {
            conn.execute(
                "UPDATE bin_items SET keeper=?3 WHERE batch=?1 AND n=?2",
                params![batch, n, p],
            )?;
        }
    }
    // Proposals are made again at the next scan; the old ones would name a folder that is gone.
    let proposals: Vec<Vec<u8>> = conn
        .prepare("SELECT path FROM label_proposals")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for p in proposals {
        if rename_path(&p, from, b"").is_some() {
            conn.execute("DELETE FROM label_proposals WHERE path=?1", [p])?;
        }
    }
    for table in ["folder_labels", "protect_marks", "leave_marks"] {
        let rows: Vec<(i64, Vec<u8>)> = conn
            .prepare(&format!("SELECT rowid,path FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (rowid, p) in rows {
            if let Some(n) = rename_path(&p, from, to) {
                conn.execute(
                    &format!("UPDATE {table} SET path=?2 WHERE rowid=?1"),
                    params![rowid, n],
                )?;
            }
        }
    }
    let text_from = String::from_utf8_lossy(from).into_owned();
    let text_to = String::from_utf8_lossy(to).into_owned();
    let move_text = |s: &str| -> String {
        rename_path(
            s.trim_matches('/').as_bytes(),
            text_from.as_bytes(),
            text_to.as_bytes(),
        )
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_else(|| s.to_string())
    };
    let people: Vec<(i64, String)> = conn
        .prepare("SELECT id,folders FROM people")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (pid, folders) in people {
        let list: Vec<String> = serde_json::from_str(&folders).unwrap_or_default();
        let new: Vec<String> = list.iter().map(|f| move_text(f)).collect();
        if new != list {
            conn.execute(
                "UPDATE people SET folders=?2 WHERE id=?1",
                params![pid, serde_json::to_string(&new)?],
            )?;
        }
    }
    let shared = rollup::shared_folders(conn)?;
    let new: Vec<String> = shared.iter().map(|f| move_text(f)).collect();
    if new != shared {
        db::set_setting(conn, "shared_folders", &serde_json::to_string(&new)?)?;
    }
    crate::homes::save_labels(conn, config)?;
    crate::marks::save_marks(conn, config)?;
    crate::leave::save_leave(conn, config)?;
    crate::marks::raise_version(conn)?;
    Ok(())
}
