//! The queue of copies into a Main folder and merges (16 B.1 and B.2). One worker, so never
//! two at once: a copy or merge started while another is not over waits its turn, in the order
//! the buttons were pressed. At its turn it is planned again from scratch, and when its folders
//! changed it is skipped with a plain reason and nothing is done. A waiting one can be stopped.
//! The queue is kept in `copy_jobs`, so it survives a restart.
//!
//! Merges in a row may share one scan, where that is safe: the Safe Bin step of a merge needs a
//! scan that began after its own copies, so a merge whose copies are made waits ("parked") while
//! the merge behind it makes its copies, when the two have no folder in common; then one scan
//! serves both, and they finish in their order.

use super::*;

/// The states of a copy or merge that is not over: "waiting" and "running" (the one going on;
/// never two), "parked" (its copies are made; it waits for a scan it shares with the merge
/// behind it) and "queued" (waiting its turn).
pub const LIVE: &str = "('waiting','running','parked','queued')";

/// What came of a turn of the worker on a job.
pub(super) enum Flow {
    /// Done, failed or skipped.
    Ended,
    /// Its copies are made; it waits for a scan it shares with the merge behind it.
    Parked,
}

enum Turn {
    /// The job going on, or a parked one, goes on.
    Go(i64),
    /// A queued job's turn: it is planned again first.
    Begin(i64),
}

struct Live {
    id: i64,
    state: String,
    step: String,
    plan: CopyPlan,
}

/// The jobs that are not over, in their order (the order their buttons were pressed).
fn live_jobs(conn: &Connection) -> Result<Vec<Live>> {
    let rows: Vec<(i64, String, String, String)> = conn
        .prepare(&format!(
            "SELECT id,state,step,plan FROM copy_jobs WHERE state IN {LIVE}
              ORDER BY coalesce(json_extract(result,'$.queue'),0), id"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(id, state, step, plan)| Live {
            id,
            state,
            step,
            plan: serde_json::from_str(&plan).unwrap_or_default(),
        })
        .collect())
}

/// The ids of the jobs that are not over, in their order.
pub(super) fn order(conn: &Connection) -> Result<Vec<i64>> {
    Ok(live_jobs(conn)?.into_iter().map(|j| j.id).collect())
}

/// Every folder a job reads, writes or renames: the folder copied from, the folder that stays or
/// the Main folder, the folder the copies land in, and the name a merge gives at the end.
pub fn held(plan: &CopyPlan) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = [&plan.source, &plan.target, &plan.dest]
        .into_iter()
        .filter_map(|h| hex::decode(h).ok())
        .filter(|p| !p.is_empty())
        .collect();
    if let Some(n) = &plan.new_name {
        out.push(join(&parent_of(&plan.target_bytes()), n.as_bytes()));
    }
    out
}

/// Whether `next` may make its copies before the scan of `before` (and then share it): only
/// merges, and only when no folder of one is, holds or lies in a folder of another. A copy into
/// a Main folder never shares: its Plan counts copies in every Main folder.
fn may_share<'a>(next: &CopyPlan, mut before: impl Iterator<Item = &'a CopyPlan>) -> bool {
    let theirs = held(next);
    next.kind == "merge"
        && before.all(|b| {
            b.kind == "merge"
                && held(b)
                    .iter()
                    .all(|m| theirs.iter().all(|t| !within(m, t) && !within(t, m)))
        })
}

/// Why a Plan made again at a job's turn is not the Plan the person confirmed, in plain words;
/// None when it is. The folder the files come from must be just as it was. The folder that stays
/// (or the Main folder) may have gained files, as an earlier merge into it does; then fewer
/// files are copied. Anything else is a change: a file it lost, a file that would be copied now
/// but was not in the Plan, a copy that would arrive under another name.
fn changed(old: &CopyPlan, new: &CopyPlan) -> Option<String> {
    let source = shown(&old.source_bytes());
    let target = shown(&old.target_bytes());
    if new.source_files != old.source_files {
        return Some(format!(
            "{source} has {} now, {} at the Plan.",
            count(new.source_files, "file", "files"),
            old.source_files
        ));
    }
    if new.source_sig != old.source_sig {
        return Some(format!("Files in {source} changed since the Plan."));
    }
    if new.target_files < old.target_files {
        return Some(format!(
            "{target} has {} now, {} at the Plan.",
            count(new.target_files, "file", "files"),
            old.target_files
        ));
    }
    if new.dest != old.dest {
        return Some(format!(
            "{} is there now, so the copies would go somewhere else.",
            shown(&old.dest_bytes())
        ));
    }
    if new.typed && !old.typed {
        return Some(format!("{} Make a new Plan.", new.typed_why));
    }
    let planned: HashMap<&str, &Item> = old.items.iter().map(|i| (i.from.as_str(), i)).collect();
    for item in &new.items {
        let from = lossy(&item.source_path());
        match planned.get(item.from.as_str()) {
            None => {
                return Some(format!(
                    "{from} would be copied now, but it was not in the Plan."
                ));
            }
            Some(o) if o.to != item.to => {
                return Some(format!(
                    "{from} would arrive as {} now, not as {}.",
                    lossy(&item.dest_path()),
                    lossy(&o.dest_path())
                ));
            }
            Some(o)
                if o.size != item.size || o.mtime_ns != item.mtime_ns || o.hash != item.hash =>
            {
                return Some(format!("{from} changed since the Plan."));
            }
            Some(_) => {}
        }
    }
    None
}

/// The words of a job for its History lines: "the merge of A into B".
fn what(plan: &CopyPlan) -> String {
    if plan.kind == "merge" {
        format!(
            "the merge of {} into {}",
            shown(&plan.source_bytes()),
            shown(&plan.target_bytes())
        )
    } else {
        format!(
            "the copy from {} into {}",
            shown(&plan.source_bytes()),
            shown(&plan.dest_bytes())
        )
    }
}

fn first_up(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// The scan going on, for the Merge box while "Scan again" runs: its phase and how many
/// folders and files it has so far (as /api/progress counts them).
pub(super) fn scan_progress(conn: &Connection) -> Result<Value> {
    let run: Option<(String, i64, i64, i64, i64, i64)> = conn
        .query_row(
            "SELECT phase,generation,cursor,bytes_read,bytes_total,started FROM runs
              WHERE state='running' ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((phase, generation, cursor, bytes, total, started)) = run else {
        return Ok(Value::Null);
    };
    let n = |sql: &str, v: i64| conn.query_row(sql, [v], |r| r.get::<_, i64>(0));
    Ok(json!({
        "phase": phase,
        "folders": n("SELECT count(*) FROM dirs WHERE generation=?1", generation)?,
        "files": n("SELECT count(*) FROM files WHERE generation=?1", generation)?,
        "filesLeft": n("SELECT count(*) FROM queue WHERE seq>?1", cursor)?,
        "bytesRead": bytes, "bytesTotal": total, "started": started,
    }))
}

impl Engine {
    /// The worker's turn on copies and merges: the job going on goes on; else the next one
    /// begins. Runs until one job is over (done, failed or skipped), or nothing is left. The
    /// worker is told once for each job, so each turn ends one job.
    pub fn run_copy_queue(&self, conn: &Connection, gate: &Gate) -> Result<()> {
        // Each pass ends a job, parks one, or begins one; this is far more than enough.
        for _ in 0..10_000 {
            if gate.stopping() {
                return Err(Stopped.into());
            }
            match self.next_turn(conn)? {
                None => return Ok(()),
                Some(Turn::Go(id)) => {
                    if let Flow::Ended = self.run_copy_job(conn, gate, id)? {
                        return Ok(());
                    }
                }
                Some(Turn::Begin(id)) => {
                    if !self.begin_queued(conn, id)? {
                        return Ok(());
                    }
                }
            }
        }
        Err(anyhow!("the queue of copies went round too often"))
    }

    fn next_turn(&self, conn: &Connection) -> Result<Option<Turn>> {
        let jobs = live_jobs(conn)?;
        // Never two at once: the one going on goes on.
        if let Some(j) = jobs
            .iter()
            .find(|j| matches!(j.state.as_str(), "waiting" | "running"))
        {
            return Ok(Some(Turn::Go(j.id)));
        }
        let parked: Vec<&Live> = jobs.iter().filter(|j| j.state == "parked").collect();
        let next = jobs.iter().find(|j| j.state == "queued");
        if let Some(first) = parked.first() {
            if parked.iter().all(|p| p.step == "scan")
                && let Some(q) = next
                && may_share(&q.plan, parked.iter().map(|p| &p.plan))
            {
                return Ok(Some(Turn::Begin(q.id)));
            }
            return Ok(Some(Turn::Go(first.id)));
        }
        Ok(next.map(|q| Turn::Begin(q.id)))
    }

    /// At the scan step: whether this merge waits for a scan it shares with the merge behind
    /// it (the same rule as `next_turn`, so the two never disagree).
    pub(super) fn may_wait_for_scan(
        &self,
        conn: &Connection,
        id: i64,
        plan: &CopyPlan,
    ) -> Result<bool> {
        let jobs = live_jobs(conn)?;
        let others: Vec<&Live> = jobs
            .iter()
            .filter(|j| j.state == "parked" && j.id != id)
            .collect();
        if others.iter().any(|p| p.step != "scan") {
            return Ok(false);
        }
        let Some(next) = jobs.iter().find(|j| j.state == "queued") else {
            return Ok(false);
        };
        Ok(may_share(
            &next.plan,
            others.iter().map(|p| &p.plan).chain(std::iter::once(plan)),
        ))
    }

    pub(super) fn park(&self, conn: &Connection, id: i64) -> Result<()> {
        self.journal(id, json!({"parked": true}))?;
        conn.execute(
            "UPDATE copy_jobs SET state='parked' WHERE id=?1 AND state='running'",
            [id],
        )?;
        Ok(())
    }

    pub(super) fn others_parked(&self, conn: &Connection, id: i64) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM copy_jobs WHERE state='parked' AND id<>?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    /// The newest scan when this job's copies were made (written down at its scan step, once).
    pub(super) fn copied_at(&self, conn: &Connection, id: i64) -> Result<i64> {
        if let Some(at) = self.copied_at_if_any(conn, id)? {
            return Ok(at);
        }
        let at: i64 = conn.query_row("SELECT coalesce(max(id),0) FROM runs", [], |r| r.get(0))?;
        let mut result = self.result_of(conn, id)?;
        result["copiedAt"] = json!(at);
        self.set_result(conn, id, &result)?;
        self.journal(id, json!({"copiedAt": at}))?;
        Ok(at)
    }

    pub(super) fn copied_at_if_any(&self, conn: &Connection, id: i64) -> Result<Option<i64>> {
        Ok(self
            .result_of(conn, id)?
            .get("copiedAt")
            .and_then(|v| v.as_i64()))
    }

    /// Whether a scan that began after `after` has finished.
    pub(super) fn scanned_after(&self, conn: &Connection, after: i64) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id>?1 AND state='done')",
            [after],
            |r| r.get(0),
        )?)
    }

    /// A queued job's turn: planned again from scratch, for the person as they are now. True
    /// when it goes on with the new Plan; false when it was skipped (or stopped just now).
    fn begin_queued(&self, conn: &Connection, id: i64) -> Result<bool> {
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT who,plan FROM copy_jobs WHERE id=?1 AND state='queued'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((by, plan)) = row else {
            return Ok(false);
        };
        let saved: WhoSaved = serde_json::from_str(&by)?;
        let old: CopyPlan = serde_json::from_str(&plan)?;
        match self.plan_again(conn, &saved, &old) {
            Ok(new) => {
                let n = conn.execute(
                    "UPDATE copy_jobs SET state='waiting', step='snapshot', plan=?2 WHERE id=?1 AND state='queued'",
                    params![id, serde_json::to_string(&new)?],
                )?;
                if n > 0 {
                    self.journal(id, json!({"planned again": self.now()}))?;
                }
                Ok(n > 0)
            }
            Err(e) if e.is::<Stopped>() => Err(e),
            Err(e) => {
                let why = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.clone(),
                    None => format!("{e:#}."),
                };
                let text = format!(
                    "{} was skipped at its turn: {why} Nothing was done; make a new Plan if it is still wanted.",
                    first_up(&what(&old))
                );
                let n = conn.execute(
                    "UPDATE copy_jobs SET state='skipped', finished=?2, message=?3 WHERE id=?1 AND state='queued'",
                    params![id, self.now(), text],
                )?;
                if n > 0 {
                    self.journal(id, json!({"skipped": why}))?;
                    self.log(
                        Some(conn),
                        &saved.name,
                        "copy",
                        "",
                        &text,
                        json!({"job": id}),
                    )?;
                }
                Ok(false)
            }
        }
    }

    /// The person who asked for a job, as they are now: their role and folders read again from
    /// the People list. Refused when they are gone or may only look now. One function for a
    /// job's turn in the queue and for a job the program finds waiting or running when it
    /// starts (safety review of the hotfix, NIT 2; planning BB).
    pub(super) fn who_now(&self, conn: &Connection, saved: &WhoSaved) -> Result<Who> {
        Ok(
            match saved.key.strip_prefix("family:").map(str::parse::<i64>) {
                None => Who::Owner,
                Some(Err(_)) => return refuse("The person who asked for it is not known."),
                Some(Ok(id)) => match crate::auth::person(conn, id)? {
                    None => {
                        return refuse(format!("{} is no longer on the People list.", saved.name));
                    }
                    Some((_, _, role)) if role != crate::auth::Role::Family => {
                        return refuse(format!("{} may only look now.", saved.name));
                    }
                    Some((name, folders, _)) => Who::Family {
                        id,
                        name,
                        folders: folders.into_iter().map(String::into_bytes).collect(),
                    },
                },
            },
        )
    }

    /// The Plan made again, from the index as it is now and with every check of a new Plan,
    /// then compared with the confirmed one; the files to copy are looked at on the disk too.
    fn plan_again(&self, conn: &Connection, saved: &WhoSaved, old: &CopyPlan) -> Result<CopyPlan> {
        let who = self.who_now(conn, saved)?;
        // A running delete, or a file job that waits or runs, over its folders: they are changing.
        let held = held(old);
        if let Some(why) = crate::safe::ops::overlap::delete_holds(conn, &held)? {
            return refuse(why);
        }
        if let Some(why) = crate::safe::ops::overlap::file_job_holds(conn, &held)? {
            return refuse(crate::safe::ops::overlap::hold_words(&who, why));
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let root = self.root()?;
        let source = old.source_bytes();
        let target = old.target_bytes();
        let mut dirs = Vec::new();
        for p in [&source, &target] {
            match db::dir_at(conn, root_id, p)? {
                Some(d) if on_disk(&root, p) => dirs.push(d),
                _ => return refuse(format!("{} is not there any more.", shown(p))),
            }
        }
        let new = if old.kind == "merge" {
            self.make_merge(
                conn,
                &who,
                dirs[1],
                dirs[0],
                old.new_name.as_deref(),
                old.retention_days,
            )?
        } else {
            self.make_gather(conn, &who, dirs[0], dirs[1])?
        };
        if let Some(why) = changed(old, &new) {
            return refuse(why);
        }
        for item in &new.items {
            let from = item.source_path();
            match crate::safe::verify::find(&root, &from) {
                Ok(f)
                    if f.stat.kind == Kind::File
                        && f.stat.size == item.size
                        && f.stat.mtime_ns == item.mtime_ns => {}
                Ok(_) => return refuse(format!("{} changed since the Plan.", lossy(&from))),
                Err(_) => return refuse(format!("{} is not there any more.", lossy(&from))),
            }
        }
        Ok(new)
    }

    /// Stop for a copy or merge that waits its turn: it leaves the queue and nothing is done.
    /// The person who asked for it, or the owner. One that has begun goes on to its end.
    pub fn stop_queued(&self, conn: &Connection, who: &Who, id: i64) -> Result<String> {
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT who,state,step,plan FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, step, plan)) = row else {
            return refuse("There is no such copy or merge.");
        };
        let by: WhoSaved = serde_json::from_str(&by)?;
        if by.key != who.key() && !who.is_owner() {
            return Err(Refusal::not_allowed("Someone else asked for that one.").into());
        }
        let waits = state == "queued" || (state == "waiting" && step == "snapshot");
        if !waits {
            return refuse(match state.as_str() {
                "running" | "parked" | "waiting" => {
                    "It has begun, so it goes on to its end. A merge can be undone afterwards."
                }
                _ => "It is not waiting any more.",
            });
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let name = who.name(self.owner());
        let text = format!(
            "{name} stopped {} before it began. Nothing was done.",
            what(&plan)
        );
        let n = conn.execute(
            "UPDATE copy_jobs SET state='stopped', finished=?2, message=?3
              WHERE id=?1 AND (state='queued' OR (state='waiting' AND step='snapshot' AND started IS NULL))",
            params![id, self.now(), text],
        )?;
        if n == 0 {
            return refuse("It has just begun, so it goes on to its end.");
        }
        self.journal(id, json!({"stopped before it began": true}))?;
        self.log(Some(conn), &name, "copy", "", &text, json!({"job": id}))?;
        Ok(text)
    }
}

/// The person who pressed a job, as the press wrote them down: for a merge that must finish
/// what it began after the person left the People list (safety review of round 2, MUST 1).
pub(super) fn saved_who(s: &WhoSaved) -> Who {
    if s.key.starts_with("family:") {
        Who::Family {
            id: s.id,
            name: s.name.clone(),
            folders: s
                .folders
                .iter()
                .filter_map(|f| hex::decode(f).ok())
                .collect(),
        }
    } else {
        Who::Owner
    }
}
