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

/// Whether any copy or merge is not over.
pub fn any_live(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM copy_jobs WHERE state IN {LIVE})"),
        [],
        |r| r.get(0),
    )?)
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

/// The folders a job's scan must list again before its next step: the folder copied from, and
/// the folder that stays or the Main folder (the folder the copies land in is that one, or is
/// in it). Not the name a merge gives at the end, which is no folder yet.
pub(super) fn scanned_folders(plan: &CopyPlan) -> Vec<Vec<u8>> {
    [&plan.source, &plan.target]
        .into_iter()
        .filter_map(|h| hex::decode(h).ok())
        .filter(|p| !p.is_empty())
        .collect()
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
///
/// A later merge of a set (`set_nth` > 1) is compared the same way, with one difference: the
/// merges before it in the set copied files into the folder that stays, so a file of its own
/// may now arrive under "(from <its folder>)" where an earlier copy took the name, and fewer
/// files may be copied (their content is there now). The folder that goes must still be just
/// as it was, and nothing may be copied that was not in the Plan.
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
            // An earlier merge of the same set took the name: the copy arrives beside it.
            Some(o) if o.to != item.to && old.set_nth > 1 && item.renamed => {}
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
/// folders and files it has so far (as /api/progress counts them). `some` says it lists some
/// folders only; the counts are then of the whole index (the rows carried over count at once),
/// so the page does not show them. Which folders is not said: they can be another person's.
pub(super) fn scan_progress(conn: &Connection) -> Result<Value> {
    let run: Option<((String, i64, i64, i64, i64, i64), bool)> = conn
        .query_row(
            "SELECT phase,generation,cursor,bytes_read,bytes_total,started,scope IS NOT NULL FROM runs
              WHERE state='running' ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                Ok((
                    (
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ),
                    r.get::<_, bool>(6)?,
                ))
            },
        )
        .optional()?;
    let Some(((phase, generation, cursor, bytes, total, started), some)) = run else {
        return Ok(Value::Null);
    };
    let n = |sql: &str, v: i64| conn.query_row(sql, [v], |r| r.get::<_, i64>(0));
    Ok(json!({
        "phase": phase, "some": some,
        "folders": n("SELECT count(*) FROM dirs WHERE generation=?1", generation)?,
        "files": n("SELECT count(*) FROM files WHERE generation=?1", generation)?,
        "filesLeft": n("SELECT count(*) FROM queue WHERE seq>?1", cursor)?,
        "bytesRead": bytes, "bytesTotal": total, "started": started,
    }))
}

/// Held while a job that waits its turn begins, is skipped or is stopped: only one of these
/// happens to it, and its History line is written for that one.
static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn turn() -> std::sync::MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(|e| e.into_inner())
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
                    if !self.begin_queued(conn, gate, id)? {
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

    /// Whether a scan that began after `after` has finished and listed this job's folders
    /// again: a whole scan, or a scan of some folders that held both of them. A scan of other
    /// merges' folders says nothing of this one's.
    pub(super) fn scanned_after(
        &self,
        conn: &Connection,
        after: i64,
        plan: &CopyPlan,
    ) -> Result<bool> {
        let runs: Vec<i64> = conn
            .prepare("SELECT id FROM runs WHERE id>?1 AND state='done' ORDER BY id")?
            .query_map([after], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let folders = scanned_folders(plan);
        for run in runs {
            if crate::scan::listed(conn, run, &folders)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The folders the scan of job `id` lists: its own, and those of the merges that wait for
    /// this same scan (parked at their scan step), so that one scan does for all of them.
    pub(super) fn scan_folders(
        &self,
        conn: &Connection,
        id: i64,
        plan: &CopyPlan,
    ) -> Result<Vec<Vec<u8>>> {
        let mut out = scanned_folders(plan);
        for j in live_jobs(conn)? {
            if j.id != id && j.state == "parked" && j.step == "scan" {
                out.extend(scanned_folders(&j.plan));
            }
        }
        Ok(out)
    }

    /// Before a queued copy or merge is planned again at its turn: a scan that lists its two
    /// folders again (group 3 panel, code MUST 1). The scan inside each merge lists only that
    /// merge's own two folders (T3b), so a later merge of a set, or any job that waited, would
    /// otherwise be planned again from index rows read before its Plan, and a file added to its
    /// folder, or changed, would not be seen until after its copies. A scan cut short is
    /// finished first. When a scan of some folders cannot be begun rightly, it is a whole scan.
    /// A folder that is not on the disk any more needs no scan: `plan_again` says so.
    fn scan_before_turn(&self, conn: &Connection, gate: &Gate, id: i64) -> Result<()> {
        let plan: Option<String> = conn
            .query_row(
                "SELECT plan FROM copy_jobs WHERE id=?1 AND state='queued'",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(plan) = plan else {
            return Ok(());
        };
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        if crate::safe::failpoint::fails("scan_before_turn") {
            anyhow::bail!("is it mounted? (a test step)");
        }
        if let Some(run) = crate::scan::unfinished(conn)? {
            crate::scan::run(db::open(&self.config.db_path())?, &self.config, gate, run)?;
        }
        let root = self.root()?;
        let folders = scanned_folders(&plan);
        if folders.is_empty() || !folders.iter().all(|f| on_disk(&root, f)) {
            return Ok(());
        }
        let run = match crate::scan::begin_scoped(conn, &self.config, &folders)? {
            Ok(run) => run,
            Err(why) => {
                tracing::info!(
                    job = id,
                    ?why,
                    "a whole scan before its turn, not one of some folders"
                );
                crate::scan::begin(conn, &self.config)?
            }
        };
        crate::scan::run(db::open(&self.config.db_path())?, &self.config, gate, run)
    }

    /// Whether this job still waits its turn. Asked with the turn held (`turn`).
    fn waits_its_turn(&self, conn: &Connection, id: i64) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT state='queued' OR (state='waiting' AND step='snapshot' AND started IS NULL)
               FROM copy_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )?)
    }

    /// A queued job's turn: planned again from scratch, for the person as they are now. True
    /// when it goes on with the new Plan; false when it was skipped (or stopped just now).
    fn begin_queued(&self, conn: &Connection, gate: &Gate, id: i64) -> Result<bool> {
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
        // Stopped or skipped, and the program stopped before its row said so: it ends as its
        // line says.
        if let Some((ended, text)) = self.end_line(conn, id)? {
            conn.execute(
                "UPDATE copy_jobs SET state=?3, finished=?2, message=?4 WHERE id=?1 AND state='queued'",
                params![id, self.now(), ended, text],
            )?;
            return Ok(false);
        }
        let saved: WhoSaved = serde_json::from_str(&by)?;
        let old: CopyPlan = serde_json::from_str(&plan)?;
        // Its folders scanned again first; a scan that fails (not a stop) skips the job with
        // words, as a changed folder does: it never waits in the queue with nothing to take it
        // up (group 3 panel round 2, code SHOULD).
        let planned = match self.scan_before_turn(conn, gate, id) {
            Ok(()) => self.plan_again(conn, &saved, &old),
            Err(e) if e.is::<Stopped>() => return Err(e),
            Err(e) => Err(anyhow!("The scan of its folders failed: {e:#}")),
        };
        match planned {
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
                let _turn = turn();
                if self.waits_its_turn(conn, id)? {
                    self.journal(id, json!({"skipped": why}))?;
                    let detail = json!({"job": id});
                    let name = saved.name_now(conn);
                    self.end_job(conn, id, "skipped", &name, "copy", "", &text, detail)?;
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
        let mut new = new;
        new.set_nth = old.set_nth;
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
        // A set: "Stop the rest" (group 3 T6).
        if serde_json::from_str::<CopyPlan>(&plan).is_ok_and(|p| p.kind == "merge_many") {
            return self.stop_set(conn, who, id);
        }
        let waits = state == "queued" || (state == "waiting" && step == "snapshot");
        if !waits {
            return match state.as_str() {
                "running" | "parked" | "waiting" => Err(Refusal::begun(
                    "It has begun, so it goes on to its end. A merge can be undone afterwards.",
                )
                .into()),
                _ => refuse("It is not waiting any more."),
            };
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let name = who.name(self.owner());
        let text = format!(
            "{name} stopped {} before it began. Nothing was done.",
            what(&plan)
        );
        // Its line is written before its row says that it is over. The turn is held, so the
        // worker does not begin it between the two.
        let _turn = turn();
        if !self.waits_its_turn(conn, id)? {
            return Err(Refusal::begun("It has just begun, so it goes on to its end.").into());
        }
        let detail = json!({"job": id});
        let text = self.end_job(conn, id, "stopped", &name, "copy", "", &text, detail)?;
        self.journal(id, json!({"stopped before it began": true}))?;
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
