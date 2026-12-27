//! File jobs as the pages see them (04 E: `GET /api/files/jobs`, `GET /api/files/jobs/{id}`):
//! where a job is, its counts, its end words, the History line it wrote and whether that can
//! be undone, and, when asked, the list of every file and what became of it (11 A).

use super::plan::Plan;
use super::refs::said;
use super::{FileJob, State, load};
use crate::safe::history;
use crate::safe::{Engine, Who};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

/// The jobs a person is shown: their own (the owner: everyone's), started ones, newest first,
/// this many to a page.
pub const LAST_JOBS: i64 = 20;
/// The lists of a job come this many lines to a page when no `limit` is given, and never more
/// than `MOST_LINES` to a page.
pub const LIST_LINES: usize = 1000;
pub const MOST_LINES: usize = 5000;

/// Which page of a job's lists to give: `offset` and `limit` count lines of each list
/// (copied, skipped) on its own.
#[derive(Debug, Clone, Copy)]
pub struct ListPage {
    pub offset: usize,
    pub limit: usize,
}

impl Engine {
    /// The last started file jobs of this person (the owner: of everyone), newest first; with
    /// `before`, the page of those older than that job.
    pub fn files_jobs(
        &self,
        conn: &Connection,
        who: &Who,
        before: Option<i64>,
    ) -> Result<Vec<Value>> {
        let ids: Vec<i64> = conn
            .prepare(&format!(
                "SELECT id FROM file_jobs
                      WHERE (state<>'planned' OR {}) AND (?1 OR json_extract(who,'$.key')=?2)
                        AND json_extract(body,'$.instant')=0 AND id<?4
                      ORDER BY id DESC LIMIT ?3",
                super::AWAY_ROW
            ))?
            .query_map(
                rusqlite::params![
                    who.is_owner(),
                    who.key(),
                    LAST_JOBS,
                    before.unwrap_or(i64::MAX)
                ],
                |r| r.get(0),
            )?
            .collect::<Result<_, _>>()?;
        // What was undone already, read once for the list, not once per job (code review of
        // group 2, SHOULD 4; planning AY 4).
        let done = super::undo::undone_map(conn)?;
        let mut out = Vec::new();
        for id in ids {
            if let Some(job) = load(conn, id)? {
                out.push(self.job_json(conn, who, &job, None, &done)?);
            }
        }
        Ok(out)
    }

    /// One file job, for the owner or the person who started it; None when there is no such
    /// job, or it is not theirs to see.
    pub fn files_job(
        &self,
        conn: &Connection,
        who: &Who,
        id: i64,
        lists: Option<ListPage>,
    ) -> Result<Option<Value>> {
        let Some(job) = load(conn, id)? else {
            return Ok(None);
        };
        if job.state == State::Planned || (!who.is_owner() && job.who.key != who.key()) {
            return Ok(None);
        }
        // Read only for a job that has a History line to undo (code review of round 2, NIT 4).
        let done = if job.seq.is_some() {
            super::undo::undone_map(conn)?
        } else {
            Default::default()
        };
        Ok(Some(self.job_json(conn, who, &job, lists, &done)?))
    }

    fn job_json(
        &self,
        conn: &Connection,
        who: &Who,
        job: &FileJob,
        lists: Option<ListPage>,
        done: &super::undo::Undone,
    ) -> Result<Value> {
        let plan: Option<Plan> = serde_json::from_value(job.body.clone()).ok();
        // A family member's job that names a folder they have lost since says only that (T10).
        let told = !matches!(who, Who::Family { .. })
            || plan.as_ref().is_some_and(|p| {
                self.seen_for(conn, who).is_ok_and(|(seen, _)| {
                    let below = super::overlap::arrivals(p);
                    (p.things.iter().chain(&p.to)).all(|t| seen.sees(&t.path_bytes()))
                        && (p.things.iter().map(|t| (&t.place, t.path_bytes())))
                            .chain(below.iter().map(|(_, to, place)| (place, to.clone())))
                            .all(|(place, path)| place != "archive" || seen.sees_whole(&path))
                })
            });
        let plan = plan.filter(|_| told);
        let from: Vec<String> = plan
            .as_ref()
            .map(|p| p.things.iter().map(|t| said(&t.path_bytes())).collect())
            .unwrap_or_default();
        let folders = plan
            .as_ref()
            .map_or(0, |p| p.things.iter().filter(|t| t.folder).count());
        let to = plan
            .as_ref()
            .and_then(|p| p.to.as_ref())
            .map(|t| said(&t.path_bytes()))
            .unwrap_or_default();
        let (can, why) = match job.seq {
            Some(_) if !told => (false, crate::safe::told::NOT_YOURS_NOW.to_string()),
            Some(seq) => match history::one(conn, seq)? {
                Some(line) => {
                    let st = self.undo_state(conn, who, &line, done);
                    (st.can, st.why)
                }
                None => (false, "Its History line cannot be read.".to_string()),
            },
            None => (false, String::new()),
        };
        let mut out = json!({
            "id": job.id, "action": job.action, "by": job.who.name, "state": job.state.word(),
            "step": job.step, "from": from, "folders": folders, "to": to, "files": job.files, "bytes": job.bytes,
            "doneFiles": job.done_files, "doneBytes": job.done_bytes, "skipped": job.skipped,
            "message": job.message, "seq": job.seq, "canUndo": can, "undoWhy": why,
            "started": job.started, "finished": job.finished,
            // The History line this job undoes, when it is an Undo that runs as a job (UI review
            // of group 2, SHOULD 5).
            "undoOf": job.body.get("undo_of").and_then(serde_json::Value::as_i64),
        });
        if !told {
            out["message"] = json!(crate::safe::told::NOT_YOURS_NOW);
            if let Some(page) = lists {
                out["lists"] = json!({
                    "offset": page.offset, "limit": page.limit, "copied": [], "skipped": [],
                    "total": {"copied": 0, "skipped": 0},
                });
            }
            return Ok(out);
        }
        if let Some(n) = job.result.get("unsaved").and_then(Value::as_i64) {
            out["unsaved"] = json!(n);
        }
        // A job waiting for its drive says so in its message; it waits for no scan or job
        // (code review round 1 NIT 1).
        let away = job.result.get("away").is_some_and(|a| !a.is_null());
        if job.state == State::Waiting
            && !away
            // What else runs may be another person's (T10).
            && who.is_owner()
            && let Some(what) = self.waiting_for(conn, job.id)?
        {
            out["waitingFor"] = json!(what);
        }
        if let Some(page) = lists {
            out["lists"] = self.job_lists(job, page);
        }
        Ok(out)
    }

    /// What a waiting job waits for: the one worker does one thing at a time.
    fn waiting_for(&self, conn: &Connection, id: i64) -> Result<Option<String>> {
        if crate::scan::unfinished(conn)?.is_some() {
            return Ok(Some("the scan".into()));
        }
        let busy = |sql: &str| -> Result<bool> {
            Ok(conn
                .query_row(sql, [id], |r| r.get::<_, i64>(0))
                .optional()?
                .is_some())
        };
        if busy("SELECT 1 FROM file_jobs WHERE state IN ('running','stopping') AND id<>?1")? {
            return Ok(Some("another job".into()));
        }
        if busy("SELECT 1 FROM copy_jobs WHERE state='running' AND ?1=?1")? {
            return Ok(Some("the copy into a Main folder, or the merge".into()));
        }
        if busy("SELECT 1 FROM drive_copies WHERE state IN ('running','stopping') AND ?1=?1")? {
            return Ok(Some("Copy to Archive".into()));
        }
        Ok(None)
    }

    /// Every file of a copy and what became of it: copied (with its fingerprint), already
    /// there, or left out with the words why; one page, the journal read as a stream with
    /// bounded memory (planning AS MUST 3, `job_lists`).
    fn job_lists(&self, job: &FileJob, page: ListPage) -> Value {
        let journal = self.files_journal();
        let id = job.id;
        super::job_lists::page(
            &|| {
                journal
                    .reader(id)
                    .map(|f| Box::new(f) as Box<dyn std::io::Read>)
            },
            page,
        )
    }
}
