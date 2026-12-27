//! Copying into a Main folder, and merging two folders: a Plan, a press, then the worker does
//! it step by step while the page follows.

use crate::access::{OUTSIDE, Seen};
use crate::safe::copy;
use crate::web::{Answer, App, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use crate::worker::Job;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/copy/plan", post(plan))
        .route("/api/copy/run", post(run))
        .route("/api/copy/mains", get(mains))
        .route("/api/copy/jobs", get(jobs))
        .route("/api/copy/jobs/{id}", get(job))
        .route("/api/copy/undo", post(undo))
        .route("/api/copy/stop", post(stop))
        .route("/api/copy/queue", get(queue))
}

#[derive(Deserialize)]
struct PlanForm {
    /// "gather" or "merge".
    kind: String,
    /// Gather: the folder to copy from. Merge: the folder that stays.
    dir: i64,
    /// Gather: the Main folder. Merge: the folder that goes to the Safe Bin. Not sent for a
    /// set ("merge_many" sends `others`).
    #[serde(default)]
    other: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    days: Option<i64>,
    /// "merge_many" (group 3 T6): the folders that go, in order; `dir` is the folder that stays.
    #[serde(default)]
    others: Vec<i64>,
}

async fn plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(form): Json<PlanForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        // A folder that is not there, one below a hidden folder, and one outside what the person
        // is shown get ONE answer, in the Folders screen's words, before any words that could
        // name it: so trying ids tells nothing (security review of group 2, MUST 1; of the
        // hotfix, NIT 2; planning AZ, BC).
        let seen = crate::web_folders::seen(conn, caller, access)?;
        if form.kind == "merge_many" && form.others.len() > copy::MOST_IN_SET {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                &format!(
                    "At most {} folders can be merged into one at once.",
                    copy::MOST_IN_SET
                ),
            ));
        }
        let asked: Vec<i64> = if form.kind == "merge_many" {
            std::iter::once(form.dir)
                .chain(form.others.iter().copied())
                .collect()
        } else {
            vec![form.dir, form.other]
        };
        for dir in asked {
            let exists: bool = conn.query_row(
                "SELECT count(*) FROM dirs WHERE id=?1 AND root_id=?2",
                [dir, app.root_id],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(crate::web_folders::no_folder());
            }
            let path = crate::db::Paths::default().bytes(conn, dir, None)?;
            if seen.hidden_for_me(&path) || !seen.inside(&path) {
                return Err(crate::web_folders::no_folder());
            }
        }
        let (id, plan) = match form.kind.as_str() {
            // The folder it copies from was asked above (one 404) and is asked again by the
            // engine (`may_read`); a second check here could not be reached (code review of the
            // hotfix, NIT D).
            "gather" => app.engine.plan_gather(conn, &who, form.dir, form.other),
            "merge" => {
                let days = form
                    .days
                    .unwrap_or(app.config.safety.default_retention_days);
                app.engine
                    .plan_merge(conn, &who, form.dir, form.other, form.name.as_deref(), days)
            }
            "merge_many" => {
                let days = form
                    .days
                    .unwrap_or(app.config.safety.default_retention_days);
                app.engine.plan_merge_many(
                    conn,
                    &who,
                    form.dir,
                    &form.others,
                    form.name.as_deref(),
                    days,
                )
            }
            _ => return Err(problem(StatusCode::BAD_REQUEST, "Copy or merge, please.")),
        }
        .map_err(answer)?;
        Ok(Json(copy::plan_json(id, &plan)))
    })
    .await
}

#[derive(Deserialize)]
struct RunForm {
    id: i64,
    confirm: String,
    #[serde(default)]
    typed: String,
}

async fn run(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<RunForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        // Whose Plan it is comes first: a number that is no Plan and another person's Plan get one
        // answer, before the typed word or anything else is asked.
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT who,plan FROM copy_jobs WHERE id=?1",
                [form.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let own = row.filter(|(by, _)| {
            serde_json::from_str::<copy::WhoSaved>(by).is_ok_and(|by| by.key == who.key())
        });
        let Some((_, plan)) = own else {
            return Err(problem(StatusCode::CONFLICT, copy::NO_PLAN));
        };
        let typed = serde_json::from_str::<copy::CopyPlan>(&plan).is_ok_and(|p| p.typed);
        if typed && form.typed.trim() != "MOVE" {
            return Err(problem(
                StatusCode::CONFLICT,
                "Type MOVE in capital letters to confirm this Plan.",
            ));
        }
        let set: bool = conn
            .query_row(
                "SELECT kind='merge_many' FROM copy_jobs WHERE id=?1",
                [form.id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if set {
            // A set: one merge job each, in the queue in order (group 3 T6).
            let ids = app
                .engine
                .start_merge_many(conn, &who, form.id, &form.confirm)
                .map_err(answer)?;
            for id in &ids {
                app.worker.add(Job::Copy(*id));
            }
            return Ok(Json(json!({"ok": true, "id": form.id, "jobs": ids})));
        }
        let queued = app
            .engine
            .start_copy(conn, &who, form.id, &form.confirm)
            .map_err(answer)?;
        app.worker.add(Job::Copy(form.id));
        Ok(Json(json!({"ok": true, "id": form.id, "queued": queued})))
    })
    .await
}

/// A copy or merge as this person may read it now: their folders, or the hidden ones, can be
/// others than when they planned it, and no answer names a place its reader may not see. The
/// scan it waits for counts the whole index, so its figures are the owner's.
fn shown_job(seen: &Seen, job: &mut Value) {
    if seen.is_owner() {
        return;
    }
    if job.get("scan").is_some() {
        job["scan"] = Value::Null;
    }
    let mut unseen = false;
    for (path, name) in [
        ("source", Some("sourceName")),
        ("target", Some("targetName")),
        ("dest", None),
        ("renamed", Some("newName")),
        ("renameSkippedTo", None),
    ] {
        // A set of merges has no one folder it comes from: its merges say theirs, below.
        let Some(at) = job[path].as_str().filter(|at| !at.is_empty()) else {
            continue;
        };
        if seen.sees_binned(at.as_bytes()) {
            continue;
        }
        unseen = true;
        job[path] = json!(OUTSIDE);
        if let Some(name) = name {
            job[name] = json!(UNSEEN_FOLDER);
        }
    }
    for merge in job["set"]["merges"].as_array().into_iter().flatten() {
        let at = merge["source"].as_str().unwrap_or("");
        unseen |= !seen.sees_binned(at.as_bytes());
    }
    if !unseen {
        // Nor a file in it whose folder is out of their sight.
        let less = |v: &mut Value| {
            let words = v["message"].as_str().unwrap_or("");
            if let Some(less) = crate::safe::copy::words_seen(words, |p| seen.sees_binned(p)) {
                v["message"] = json!(less);
            }
        };
        less(job);
        for merge in job["set"]["merges"].as_array_mut().into_iter().flatten() {
            less(merge);
        }
        return;
    }
    // Every sentence of it names its folders.
    let text = |v: &mut Value| {
        if v["message"].as_str().is_some_and(|m| !m.is_empty()) {
            v["message"] = json!(UNSEEN_JOB);
        }
    };
    text(job);
    // Nor how much the job holds or has done.
    for figure in ["files", "bytes", "doneFiles", "doneBytes", "clonedBytes"] {
        job[figure] = json!(0);
    }
    if job.get("set").is_some_and(Value::is_object) {
        // What became of the name says a folder's name.
        job["set"]["nameWords"] = Value::Null;
        job["sourceName"] = json!(UNSEEN_FOLDER);
        job["set"]["words"] = json!(UNSEEN_JOB);
        for merge in job["set"]["merges"].as_array_mut().into_iter().flatten() {
            merge["source"] = json!(OUTSIDE);
            merge["sourceName"] = json!(UNSEEN_FOLDER);
            // Nor how much is in them.
            merge["files"] = json!(0);
            merge["doneFiles"] = json!(0);
            text(merge);
        }
    }
}

const UNSEEN_FOLDER: &str = "a folder outside your folders";
const UNSEEN_JOB: &str = "Its folders are not all in your folders any more.";

async fn jobs(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let seen = crate::access::seen(conn, caller, access)?;
        let mut list = copy::jobs(conn, &seen.who, 20)?;
        list.iter_mut().for_each(|j| shown_job(&seen, j));
        Ok(Json(json!(list)))
    })
    .await
}

async fn job(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let seen = crate::access::seen(conn, caller, access)?;
        copy::job(conn, &seen.who, id)?
            .map(|mut j| {
                shown_job(&seen, &mut j);
                Json(j)
            })
            .ok_or_else(|| problem(StatusCode::NOT_FOUND, "There is no such copy."))
    })
    .await
}

/// The copies and merges that are not over, in their order: the one going on first, then those
/// waiting their turn. Family see only their own, as with every job list.
async fn queue(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let seen = crate::access::seen(conn, caller, access)?;
        let mut list = copy::in_line(conn, &seen.who)?;
        list.iter_mut().for_each(|j| shown_job(&seen, j));
        Ok(Json(json!(list)))
    })
    .await
}

#[derive(Deserialize)]
struct StopForm {
    id: i64,
}

/// Stop for a copy or merge that waits its turn: it leaves the queue, nothing is done.
async fn stop(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<StopForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let text = app
            .engine
            .stop_queued(conn, &who, form.id)
            .map_err(answer)?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct UndoForm {
    id: i64,
}

async fn undo(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<UndoForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let text = app.engine.undo_merge(conn, &who, form.id).map_err(answer)?;
        // The Undo wrote its folders down first; the pass lists them again.
        app.engine.changed_now();
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

/// The Main folders this person may copy into, for the choice in the Plan: those they may
/// write into (`Seen::may_write_into`): never a hidden or shared one for family, none for a
/// viewer (planning AZ).
async fn mains(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::web_folders::seen(conn, caller, access)?;
        let mut out = Vec::new();
        for path in crate::rollup::main_paths(conn)? {
            let path = path.as_slice();
            let path = path.strip_prefix(b"/").unwrap_or(path);
            if app.engine.may_write_into(&seen, path).is_err() {
                continue;
            }
            if let Some(id) = crate::db::dir_at(conn, app.root_id, path)? {
                let text = String::from_utf8_lossy(path).into_owned();
                let name = text.rsplit('/').next().unwrap_or(&text).to_string();
                out.push(json!({"id": id, "path": text, "name": name}));
            }
        }
        Ok(Json(json!(out)))
    })
    .await
}
