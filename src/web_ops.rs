//! The routes of the file actions (04 E "Requests"): a Plan, its run, Undo of a History line,
//! and the file jobs (list, one job, Stop). They do new folder, new file, rename and Rename
//! many, a move inside the Archive (at once, or as a move job when it is big or keeps the
//! layout), a copy inside the Archive and a delete to the Safe Bin as jobs. They are the
//! owner's and, since T10, family's in their own folders (03 section 10); never a viewer's:
//! each handler checks the person itself, beside `family_may_use` and `viewer_may_use`. Every
//! thing named is checked again by the engine for the person (`places::resolve`,
//! `Seen::may_change`), and a family member sees and stops their own jobs only.

use crate::access::seen;
use crate::places::Ctx;
use crate::safe::ops::Action;
use crate::safe::ops::plan::{MOST_PLAN_BODY, Ran, Request};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

/// The routes of this module, for the role tests.
pub const ROUTES: [&str; 7] = [
    "/api/files/plan",
    "/api/files/upload",
    "/api/files/run",
    "/api/files/undo",
    "/api/files/jobs",
    "/api/files/jobs/{id}",
    "/api/files/jobs/stop",
];

/// The actions these routes take in this version.
pub const ACTIONS: [Action; 7] = [
    Action::NewFolder,
    Action::NewFile,
    Action::Rename,
    Action::RenameMany,
    Action::Move,
    Action::Copy,
    Action::Upload,
];

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route(
            "/api/files/plan",
            post(plan).layer(DefaultBodyLimit::max(MOST_PLAN_BODY)),
        )
        .route("/api/files/run", post(run))
        .route("/api/files/undo", post(undo))
        .route("/api/files/jobs", get(jobs))
        .route("/api/files/jobs/stop", post(stop))
        .route("/api/files/jobs/{id}", get(one_job))
}

/// The owner, and family in their own folders (T10); a viewer changes nothing (the first wall
/// is the middleware's lists). Which things and which folders is asked of each thing by the
/// engine for the person (`Seen::may_change`, `Seen::may_write_into`).
pub(crate) fn may_act(access: Access, owner: &str) -> Result<(), Problem> {
    match access {
        Access::Owner | Access::Family => Ok(()),
        Access::Viewer { .. } => Err(problem(
            StatusCode::FORBIDDEN,
            &format!("A viewer looks and changes nothing. Ask {owner}."),
        )),
    }
}

/// The body of a request; one too big is said in the words of what it is: too many ticks for a
/// Plan, a request too big for a run or an Undo (security review 3a NIT 5).
fn body<T>(got: Result<Json<T>, JsonRejection>, too_big: &str) -> Result<T, Problem> {
    got.map(|Json(t)| t).map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            problem(StatusCode::BAD_REQUEST, too_big)
        } else {
            problem(StatusCode::BAD_REQUEST, &e.body_text())
        }
    })
}

async fn plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    got: Result<Json<Request>, JsonRejection>,
) -> Answer {
    may_act(access, app.engine.owner())?;
    let req = body(
        got,
        "Too much for one Plan: tick whole folders instead, or upload fewer files at once.",
    )?;
    if !ACTIONS.contains(&req.action) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "This version can make a new folder or file, rename (one thing or many), move and copy inside the Archive, and upload into it.",
        ));
    }
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        let (id, plan) = app.engine.plan_files(conn, &cx, &req).map_err(answer)?;
        Ok(Json(app.engine.files_plan_answer(conn, id, &plan)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunForm {
    id: i64,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    typed: Option<String>,
    /// The page showed the Plan's lines before this press. A Plan whose dialog says a thing
    /// enters or leaves a hidden folder is refused without it, whatever the page does (UI review
    /// of group 2, MUST 1; planning BA).
    #[serde(default)]
    shown: bool,
}

/// Said to a press of a Plan that needs its dialog, when the page did not show its lines.
pub const SHOW_FIRST: &str = "This Plan has lines to read first: open it in its dialog, then press its button. Nothing was changed.";

async fn run(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    got: Result<Json<RunForm>, JsonRejection>,
) -> Answer {
    may_act(access, app.engine.owner())?;
    let form = body(got, "This request is too big.")?;
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        if !form.shown
            && crate::safe::ops::load(conn, form.id)?.is_some_and(|j| {
                // The dialog's answer is the hidden-folder line it shows (S, ruling S addition 1).
                let flag =
                    |k: &str| j.body.get(k).and_then(serde_json::Value::as_bool) == Some(true);
                j.who.key == seen.who.key() && (flag("leaves_hidden") || flag("enters_hidden"))
            })
        {
            return Err(problem(StatusCode::CONFLICT, SHOW_FIRST));
        }
        let ran = app
            .engine
            .run_files(conn, &cx, form.id, &form.confirm, form.typed.as_deref())
            .map_err(answer)?;
        match ran {
            Ran::Done { text, seq } => Ok(Json(json!({"ok": true, "text": text, "seq": seq}))),
            // A job (a copy, a delete, a move of more than 200 things or one that keeps the
            // layout): it waits for the one worker.
            Ran::Job(id) => {
                // An upload takes the browser's files from now on, one request each
                // (`/api/files/upload`); it never waits for the worker.
                if crate::safe::ops::load(conn, id)?
                    .is_some_and(|j| j.state == crate::safe::ops::State::Receiving)
                {
                    return Ok(Json(json!({"ok": true, "job": id, "receiving": true})));
                }
                app.worker.add(crate::worker::Job::Files(id));
                Ok(Json(json!({"ok": true, "job": id})))
            }
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoForm {
    seq: i64,
}

async fn undo(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    got: Result<Json<UndoForm>, JsonRejection>,
) -> Answer {
    may_act(access, app.engine.owner())?;
    let form = body(got, "This request is too big.")?;
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let (text, job) = app
            .engine
            .undo_or_job(conn, &who, form.seq)
            .map_err(answer)?;
        // The Undo of a big move is a move job (T1b-2): it waits for the worker.
        if let Some(id) = job {
            app.worker.add(crate::worker::Job::Files(id));
            return Ok(Json(json!({"ok": true, "text": text, "job": id})));
        }
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct JobsQuery {
    /// A job id: the page of jobs older than it (numbers as text, read by hand).
    #[serde(default)]
    before: String,
}

/// A number from a query, or none when it is not given.
fn number(text: &str) -> Result<Option<i64>, Problem> {
    if text.is_empty() {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|_| problem(StatusCode::BAD_REQUEST, "That is not a number."))
}

/// `GET /api/files/jobs[?before=<id>]`: the last started file jobs, a page at a time.
async fn jobs(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Query(q): Query<JobsQuery>,
) -> Answer {
    may_act(access, app.engine.owner())?;
    let before = number(&q.before)?;
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let jobs = app.engine.files_jobs(conn, &who, before).map_err(answer)?;
        Ok(Json(json!({"jobs": jobs})))
    })
    .await
}

#[derive(Deserialize)]
struct JobQuery {
    /// "1": with the list of every file and what became of it, a page at a time.
    #[serde(default)]
    lists: String,
    #[serde(default)]
    offset: String,
    #[serde(default)]
    limit: String,
}

/// `GET /api/files/jobs/{id}`: one file job, with its lists when asked.
async fn one_job(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    Query(q): Query<JobQuery>,
) -> Answer {
    may_act(access, app.engine.owner())?;
    let page = (q.lists == "1").then_some(());
    let offset = number(&q.offset)?.unwrap_or(0).max(0) as usize;
    let limit = number(&q.limit)?.map_or(crate::safe::ops::view::LIST_LINES, |l| l.max(1) as usize);
    let page = page.map(|()| crate::safe::ops::view::ListPage { offset, limit });
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        match app.engine.files_job(conn, &who, id, page).map_err(answer)? {
            Some(job) => Ok(Json(job)),
            None => Err(problem(StatusCode::NOT_FOUND, "There is no such job.")),
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopForm {
    id: i64,
}

/// `POST /api/files/jobs/stop`: a waiting job stops at once, a running one after its file.
async fn stop(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    got: Result<Json<StopForm>, JsonRejection>,
) -> Answer {
    may_act(access, app.engine.owner())?;
    let form = body(got, "This request is too big.")?;
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        app.engine
            .stop_files_job(conn, &who, form.id)
            .map_err(answer)?;
        let state = crate::safe::ops::load(conn, form.id)?
            .map(|j| j.state.word())
            .unwrap_or("stopped");
        Ok(Json(json!({"ok": true, "state": state})))
    })
    .await
}
