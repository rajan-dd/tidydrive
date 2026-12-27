//! Merging several folders into one by one press (group 3 T6, route plan T6, planning BL.3).
//!
//! A set adds no shortcut. Its Plan is the Plan of each merge, made by `make_merge` with every
//! check a merge has, kept in order inside one "merge_many" row. The press claims that row and
//! puts one ordinary "merge" job per folder in the queue, in one transaction. From then on each
//! merge is a merge like any other: at its turn it is planned again (`plan_again`, after
//! `who_now`), asked `job_allowed` when the worker takes it up, makes its own copies, waits for
//! a scan that began after them (`scanned_after`), has its own Safe Bin batch, History line and
//! Undo merge. Only the last one gives the new name. The worker never runs the "merge_many" row:
//! it is never in `LIVE`, and `run_copy_job` takes only waiting, running and parked rows.

use super::*;

/// At most this many folders go into one folder by one press.
pub const MOST_IN_SET: usize = 20;

/// What the set's numbers are: the files copied counted by content, so a file two of the
/// folders hold is counted (and copied) once; the files that go to the Safe Bin counted one by
/// one, as each merge moves its own.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SetCount {
    pub files: i64,
    pub bytes: i64,
    pub empty: i64,
    pub source_files: i64,
    pub already: i64,
}

/// The set's numbers from the merges' Plans (`SetCount`).
pub fn set_count(pairs: &[CopyPlan]) -> SetCount {
    let mut seen: HashSet<String> = HashSet::new();
    let mut c = SetCount::default();
    for p in pairs {
        c.source_files += p.source_files;
        c.already += p.already;
        for i in &p.items {
            if i.size == 0 {
                c.empty += 1;
                continue;
            }
            // The content: its full hash when the scan read it (always so for a file with a
            // copy anywhere); a file without one has no copy, so it is its own.
            let key = match &i.hash {
                Some(h) => format!("{h}:{}", i.size),
                None => format!("path:{}", i.from),
            };
            if seen.insert(key) {
                c.files += 1;
                c.bytes += i.size;
            }
        }
    }
    c
}

impl Engine {
    /// The Plan of a set: `others` merged one after another into `keep_dir`, the new name given
    /// by the last merge. Refused as a whole, in the words of the merge that is refused, when any
    /// one would be.
    pub fn plan_merge_many(
        &self,
        conn: &Connection,
        who: &Who,
        keep_dir: i64,
        others: &[i64],
        new_name: Option<&str>,
        retention_days: i64,
    ) -> Result<(i64, CopyPlan)> {
        let plan = self.make_merge_many(conn, who, keep_dir, others, new_name, retention_days)?;
        let id = self.store_copy(conn, who, &plan)?;
        Ok((id, plan))
    }

    pub(super) fn make_merge_many(
        &self,
        conn: &Connection,
        who: &Who,
        keep_dir: i64,
        others: &[i64],
        new_name: Option<&str>,
        retention_days: i64,
    ) -> Result<CopyPlan> {
        if others.is_empty() {
            return refuse("Choose the folders that go into the one that stays.");
        }
        if others.len() > MOST_IN_SET {
            return refuse(format!(
                "At most {MOST_IN_SET} folders can be merged into one at once."
            ));
        }
        let mut ids: HashSet<i64> = HashSet::new();
        if others.iter().any(|o| *o == keep_dir || !ids.insert(*o)) {
            return refuse("Choose each folder once, and not the folder that stays.");
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut paths = Paths::default();
        let keep = self.folder_path(conn, root_id, keep_dir, &mut paths)?;
        let mut other_paths = Vec::new();
        for o in others {
            other_paths.push(self.folder_path(conn, root_id, *o, &mut paths)?);
        }
        // The person's own view first, for every folder, before any words that name one
        // (planning AZ): the same rule each merge asks again below.
        let seen = self.seen_of(conn, who)?;
        let keep_name = lossy(last_name(&keep));
        let final_name = renamed_to(new_name, &keep_name).map(str::to_string);
        for (k, other) in other_paths.iter().enumerate() {
            let last = k + 1 == other_paths.len();
            self.merge_crossing(
                conn,
                &seen,
                &keep,
                other,
                final_name.as_deref().filter(|_| last),
            )?;
        }
        for (a, pa) in other_paths.iter().enumerate() {
            for pb in other_paths.iter().skip(a + 1) {
                if within(pa, pb) || within(pb, pa) {
                    return refuse("One folder is inside another, so they cannot be merged.");
                }
            }
        }
        let mut pairs = Vec::new();
        for (k, (o, other)) in others.iter().zip(&other_paths).enumerate() {
            let last = k + 1 == others.len();
            let name = final_name.as_deref().filter(|_| last);
            let mut pair = self
                .make_merge(conn, who, keep_dir, *o, name, retention_days)
                .map_err(|e| match e.downcast::<Refusal>() {
                    // The words of the merge that is refused, with the folder it is about.
                    Ok(mut r) => {
                        r.text = format!("{}: {}", lossy(last_name(other)), r.text);
                        anyhow::Error::from(r)
                    }
                    Err(e) => e,
                })?;
            pair.set_nth = k as u32 + 1;
            pairs.push(pair);
        }
        let c = set_count(&pairs);
        let first = &pairs[0];
        let n = pairs.len() as i64;
        let names: Vec<String> = pairs.iter().map(|p| p.source_name.clone()).collect();
        let shown_to = final_name.clone().unwrap_or_else(|| keep_name.clone());
        let mut plan = CopyPlan {
            kind: "merge_many".into(),
            source: String::new(),
            target: hex::encode(&keep),
            dest: hex::encode(&keep),
            new_name: final_name.clone(),
            retention_days,
            target_name: keep_name.clone(),
            source_name: names.join(", "),
            target_files: first.target_files,
            source_files: c.source_files,
            already: c.already,
            empty: c.empty,
            bytes: c.bytes,
            free: first.free,
            ..Default::default()
        };
        let lone = n == 1;
        plan.lines.push(format!(
            "{} stays. {} into it{}: {}.",
            shown(&keep),
            count(n, "folder goes", "folders go"),
            if lone {
                ""
            } else {
                ", one merge after another, in this order"
            },
            names.join(", ")
        ));
        plan.lines.push(format!(
            "{} {} that {keep_name} lacks ({}) {} copied into it, {} as where it was.{}",
            count(c.files, "file", "files"),
            if lone { "it holds" } else { "they hold" },
            size_words(c.bytes),
            if c.files == 1 { "is" } else { "are" },
            if c.files == 1 {
                "in the same folder"
            } else {
                "each in the same folders"
            },
            if lone {
                ""
            } else {
                " A file that two of them hold is copied once."
            }
        ));
        if c.already > 0 {
            plan.lines.push(format!(
                "{} in {keep_name} already, matched by content wherever {}; nothing is copied for {}.",
                count(c.already, "file is", "files are"),
                if c.already == 1 { "it is" } else { "they are" },
                if c.already == 1 { "it" } else { "them" }
            ));
        }
        let renamed: usize = pairs.iter().map(|p| p.renamed.len()).sum();
        if renamed > 0 {
            plan.lines.push(format!(
                "{} the same name as a different file in {keep_name}, so both are kept; the copy gets \"(from <the folder it came from>)\" in its name.",
                count(renamed as i64, "file has", "files have"),
            ));
        }
        plan.lines.push(format!(
            "Then {} folder goes to the Safe Bin {}, with its own folder layout, after its own copies are checked: {} in all.",
            if lone { "the" } else { "each" },
            crate::safe::manifest::retention_word(retention_days),
            count(c.source_files, "file", "files"),
        ));
        plan.stay = pairs.iter().map(|p| p.stay).sum();
        if plan.stay > 0 {
            plan.lines.push(format!(
                "{} where {}, as another name of the same file is elsewhere or it is protected; the content is in {shown_to} too.",
                count(plan.stay, "file stays", "files stay"),
                if plan.stay == 1 { "it is" } else { "they are" },
            ));
        }
        plan.lines.push(
            if lone {
                "The merge is checked again when its turn comes, as one merge on its own is: if its folder changed, it is skipped. It has its own line in History and its own Undo merge."
            } else {
                "Each merge is checked again when its turn comes, as one merge on its own is: if its folder changed, that merge is skipped and the others still run. Each has its own line in History and its own Undo merge."
            }
            .into(),
        );
        plan.lines.push(format!(
            "Before: {keep_name} {}. After: {shown_to} about {}, none missing.",
            count(first.target_files, "file", "files"),
            count(first.target_files + c.files + c.empty, "file", "files"),
        ));
        if let Some(name) = &final_name {
            plan.lines.push(format!(
                "Last, with the last merge, {keep_name} is renamed to {name}. If that merge is skipped or stops, {keep_name} keeps its name. Apps, shortcuts, sync and backup jobs that use the old name must be pointed at the new one."
            ));
            let last = pairs.last().expect("one merge at least");
            for l in [
                crate::safe::ops::guard::LEAVES_HIDDEN,
                crate::safe::ops::guard::ENTERS_HIDDEN,
            ] {
                if last.lines.iter().any(|x| x == l) {
                    plan.lines.push(l.into());
                }
            }
        }
        plan.lines.push("Each copy is checked against the original by content. Modified dates, owner and permissions are kept.".into());
        self.space_line(&mut plan);
        // The typed MOVE rule of one merge, on the set's numbers: the files that go to the Safe
        // Bin, all of them; a first move or merge of this person's; a shared folder in any merge.
        let earlier: i64 = conn.query_row(
            "SELECT count(*) FROM history WHERE kind IN ('moved','merged') AND who=?1 AND coalesce(json_extract(detail,'$.undo'),0)=0",
            [who.name(self.owner())],
            |r| r.get(0),
        )?;
        let shared: Vec<Vec<u8>> = rollup::shared_folders(conn)?
            .into_iter()
            .map(|s| s.trim_matches('/').as_bytes().to_vec())
            .collect();
        let in_shared = std::iter::once(&keep)
            .chain(other_paths.iter())
            .any(|p| shared.iter().any(|s| within(p, s)));
        let (first_moves, many) = (
            earlier < 3,
            c.source_files > crate::safe::folder::TYPED_FILES,
        );
        plan.typed = first_moves || many || in_shared;
        plan.typed_why = crate::safe::folder::typed_why(first_moves, many, in_shared);
        plan.button = format!("Merge {} into {shown_to}", count(n, "folder", "folders"));
        plan.names = vec![keep_name];
        plan.pairs = pairs;
        Ok(plan)
    }

    /// The press of a set: the "merge_many" row is claimed and every merge of it put in the
    /// queue, in one transaction, so a second press, or a crash in between, leaves either all of
    /// them or none. Gives the ids of the merges, in their order.
    pub fn start_merge_many(
        &self,
        conn: &Connection,
        who: &Who,
        id: i64,
        confirm: &str,
    ) -> Result<Vec<i64>> {
        let row: Option<(String, String, String, String, i64)> = conn
            .query_row(
                "SELECT kind,who,state,plan,expires FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((kind, by, state, plan, expires)) = row else {
            return refuse(super::NO_PLAN);
        };
        let saved: WhoSaved = serde_json::from_str(&by)?;
        if saved.key != who.key() {
            // The same answer as for a number that is no Plan: trying numbers tells nothing.
            return refuse(super::NO_PLAN);
        }
        if kind != "merge_many" {
            return refuse("That is not the Plan of a set of merges.");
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
        // Each merge asked again at the press, by the person's view now (planning AZ), and held
        // against a delete or a file job over its folders, as one merge's press is.
        for pair in &plan.pairs {
            self.copy_allowed(conn, who, pair)?;
            let held = super::queue::held(pair);
            if let Some(why) = crate::safe::ops::overlap::delete_holds(conn, &held)? {
                return refuse(why);
            }
            if let Some(why) = crate::safe::ops::overlap::file_job_holds(conn, &held)? {
                return refuse(crate::safe::ops::overlap::hold_words(who, why));
            }
        }
        if confirm != plan.button {
            return refuse(format!(
                "This must be confirmed in the Plan, with \"{}\".",
                plan.button
            ));
        }
        crate::safe::failpoint::slow("copy_press");
        let tx = crate::db::begin_write(conn)?;
        let claimed = tx.execute(
            "UPDATE copy_jobs SET state='done', step='', started=?2, finished=?2 WHERE id=?1 AND state='planned'",
            params![id, self.now()],
        )?;
        if claimed == 0 {
            return refuse(
                "That Plan was used already: it was just started, and it is going on. There is no need to press again.",
            );
        }
        let mut ids = Vec::new();
        let n = plan.pairs.len();
        for (k, pair) in plan.pairs.iter().enumerate() {
            tx.execute(
                &format!(
                    "INSERT INTO copy_jobs(kind,who,state,step,plan,created,expires,result)
                     VALUES('merge',?1,
                       CASE WHEN EXISTS(SELECT 1 FROM copy_jobs WHERE state IN {LIVE}) THEN 'queued' ELSE 'waiting' END,
                       'snapshot',?2,?3,?4,
                       json_object('queue',(SELECT coalesce(max(json_extract(result,'$.queue')),0)+1 FROM copy_jobs),
                                   'set',?5,'nth',?6,'of',?7))"
                ),
                params![
                    by,
                    serde_json::to_string(pair)?,
                    self.now(),
                    self.now() + PLAN_LIFE,
                    id,
                    k as i64 + 1,
                    n as i64
                ],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        tx.execute(
            "UPDATE copy_jobs SET result=json_set(result,'$.jobs',json(?2)) WHERE id=?1",
            params![id, serde_json::to_string(&ids)?],
        )?;
        tx.commit()?;
        let text = format!(
            "{} set {} going: {} into {}. Each one waits its turn and is checked again when it starts.",
            saved.name_now(conn),
            count(n as i64, "merge", "merges"),
            plan.pairs
                .iter()
                .map(|p| p.source_name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            shown(&plan.target_bytes())
        );
        self.log(
            Some(conn),
            &saved.name_now(conn),
            "copy",
            "",
            &text,
            json!({"job": id, "jobs": ids}),
        )?;
        Ok(ids)
    }

    /// "Stop the rest": every merge of the set that still waits its turn leaves the queue; one
    /// that has begun goes on to its end, as Stop of one merge says.
    pub(super) fn stop_set(&self, conn: &Connection, who: &Who, id: i64) -> Result<String> {
        let result = self.result_of(conn, id)?;
        let jobs: Vec<i64> = result
            .get("jobs")
            .and_then(|j| serde_json::from_value(j.clone()).ok())
            .unwrap_or_default();
        let (mut stopped, mut going) = (0, 0);
        for j in jobs {
            match self.stop_queued(conn, who, j) {
                Ok(_) => stopped += 1,
                Err(e) => match e.downcast_ref::<Refusal>() {
                    Some(r) if r.not_allowed => return Err(e),
                    Some(r) if r.begun => going += 1,
                    _ => {}
                },
            }
        }
        if stopped == 0 {
            return refuse(if going > 0 {
                "None of its merges waits any more: the one going on goes on to its end. A merge can be undone afterwards."
            } else {
                "None of its merges waits any more."
            });
        }
        let mut text = format!(
            "{} stopped {} of the set before {} began. Nothing was done in {}.",
            who.name(self.owner()),
            count(stopped, "merge", "merges"),
            if stopped == 1 { "it" } else { "they" },
            if stopped == 1 { "it" } else { "them" },
        );
        if going > 0 {
            text.push_str(&format!(
                " {} begun, so {} on to {} end.",
                count(going, "merge has", "merges have"),
                if going == 1 { "it goes" } else { "they go" },
                if going == 1 { "its" } else { "their" }
            ));
        }
        Ok(text)
    }
}

/// The card of a set (route plan T6): its merges' states in words, each merge with its own
/// line, and what became of the name.
pub(super) fn set_card(conn: &Connection, plan: &CopyPlan, result: &Value) -> Result<Value> {
    let jobs: Vec<i64> = result
        .get("jobs")
        .and_then(|j| serde_json::from_value(j.clone()).ok())
        .unwrap_or_default();
    let mut merges = Vec::new();
    let (mut done, mut going, mut waits, mut other) = (0, 0, 0, 0);
    let mut last: Option<(String, Value)> = None;
    for (k, j) in jobs.iter().enumerate() {
        let row: Option<(String, String, String, Option<i64>, i64)> = conn
            .query_row(
                "SELECT state,message,result,started,done_files FROM copy_jobs WHERE id=?1",
                [j],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((state, message, r, started, done_files)) = row else {
            continue;
        };
        let r: Value = serde_json::from_str(&r).unwrap_or_default();
        match state.as_str() {
            "done" => done += 1,
            "waiting" | "running" | "parked" => going += 1,
            "queued" => waits += 1,
            _ => other += 1,
        }
        let pair = plan.pairs.get(k);
        let (name, source) = pair
            .map(|p| (p.source_name.clone(), lossy(&p.source_bytes())))
            .unwrap_or_default();
        merges.push(json!({
            "id": j, "state": state, "sourceName": name, "source": source, "message": message,
            "batch": r.get("batch"), "undone": r.get("undone").is_some(),
            "begun": started.is_some() || done_files > 0,
            "files": pair.map_or(0, |p| p.items.len()), "doneFiles": done_files,
        }));
        if k + 1 == jobs.len() {
            last = Some((state, r));
        }
    }
    let to = plan.new_name.as_deref().unwrap_or(&plan.target_name);
    // Once no merge is live the heading says so: nothing is going on any more.
    let folders = count(jobs.len() as i64, "folder", "folders");
    let mut words = if going + waits > 0 {
        format!("Merging {folders} into {to}:")
    } else if other == 0 {
        format!("Merged {folders} into {to}:")
    } else {
        format!("The merge of {folders} into {to} is over:")
    };
    let mut parts = Vec::new();
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if going > 0 {
        parts.push(format!("{going} going"));
    }
    if waits > 0 {
        parts.push(format!(
            "{waits} {}",
            if waits == 1 { "waits" } else { "wait" }
        ));
    }
    if other > 0 {
        parts.push(format!(
            "{other} skipped, stopped or failed (see {})",
            if other == 1 {
                "its line"
            } else {
                "their lines"
            }
        ));
    }
    words.push(' ');
    words.push_str(&parts.join(", "));
    words.push('.');
    // The name comes with the last merge; when that merge did not give it, the card says the
    // folder kept its name (planning BL.3 e).
    let name_words = match (&plan.new_name, last) {
        (None, _) => Value::Null,
        (Some(n), Some((state, r))) if r.get("renamed").is_some() => {
            let _ = state;
            json!(format!("{} is now called {n}.", plan.target_name))
        }
        (Some(_), Some((_, r))) if r.get("nameBack").is_some() => {
            json!(format!("{} has its old name again.", plan.target_name))
        }
        (Some(n), Some((state, r)))
            if matches!(state.as_str(), "done" | "failed" | "stopped" | "skipped") =>
        {
            let why = if r.get("renameSkipped").is_some() {
                "the last merge could not give the new name"
            } else {
                match state.as_str() {
                    "skipped" => "the last merge, which gives the new name, was skipped",
                    "stopped" => "the last merge, which gives the new name, was stopped",
                    _ => "the last merge, which gives the new name, did not finish",
                }
            };
            json!(format!(
                "{} kept its name: {why}. It was not renamed to {n}.",
                plan.target_name
            ))
        }
        (Some(n), _) => json!(format!(
            "{} is renamed to {n} by the last merge.",
            plan.target_name
        )),
    };
    Ok(json!({"merges": merges, "words": words, "nameWords": name_words}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(from: &str, size: i64, hash: Option<&str>) -> Item {
        Item {
            from: from.into(),
            to: from.into(),
            size,
            mtime_ns: 0,
            hash: hash.map(str::to_string),
            renamed: false,
        }
    }

    #[test]
    fn a_file_two_folders_hold_is_counted_once_and_each_binned_file_is_counted() {
        let a = CopyPlan {
            source_files: 3,
            already: 1,
            items: vec![
                item("a1", 10, Some("x")),
                item("a2", 20, None),
                item("a3", 0, None),
            ],
            ..Default::default()
        };
        let b = CopyPlan {
            source_files: 2,
            items: vec![item("b1", 10, Some("x")), item("b2", 30, Some("y"))],
            ..Default::default()
        };
        assert_eq!(
            set_count(&[a, b]),
            SetCount {
                files: 3,
                bytes: 60,
                empty: 1,
                source_files: 5,
                already: 1
            }
        );
    }
}
