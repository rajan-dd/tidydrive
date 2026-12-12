//! The routes of the file actions of Stage 3a (04 E "Requests"): a Plan, its run, and Undo of a
//! History line. In this version they do new folder, new file, rename and a move inside the
//! Archive, and they are the owner's: family write access comes in its own stage (03 section
//! 10), so these routes are in neither `family_may_use` nor `viewer_may_use`, and each handler
//! checks the person itself as well. Every thing named is checked again by the engine for the
//! person (`places::resolve`, `Seen::may_change`).

use crate::access::seen;
use crate::places::Ctx;
use crate::safe::ops::Action;
use crate::safe::ops::plan::{MOST_BODY, Ran, Request};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

/// The routes of this module, for the role tests.
pub const ROUTES: [&str; 3] = ["/api/files/plan", "/api/files/run", "/api/files/undo"];

/// The actions these routes take in this version.
pub const ACTIONS: [Action; 4] = [
    Action::NewFolder,
    Action::NewFile,
    Action::Rename,
    Action::Move,
];

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route(
            "/api/files/plan",
            post(plan).layer(DefaultBodyLimit::max(MOST_BODY)),
        )
        .route("/api/files/run", post(run))
        .route("/api/files/undo", post(undo))
}

/// The owner only, in this version (the first wall is the middleware's lists).
fn owner_only(access: Access, owner: &str) -> Result<(), Problem> {
    if access == Access::Owner {
        Ok(())
    } else {
        Err(problem(
            StatusCode::FORBIDDEN,
            &format!("Changing files is for {owner} only in this version. Ask {owner}."),
        ))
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
    owner_only(access, app.engine.owner())?;
    let req = body(got, crate::drive_copy::pick::TOO_MANY)?;
    if !ACTIONS.contains(&req.action) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "This version can make a new folder or file, rename, and move inside the Archive.",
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
}

async fn run(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    got: Result<Json<RunForm>, JsonRejection>,
) -> Answer {
    owner_only(access, app.engine.owner())?;
    let form = body(got, "This request is too big.")?;
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        let ran = app
            .engine
            .run_files(conn, &cx, form.id, &form.confirm, form.typed.as_deref())
            .map_err(answer)?;
        match ran {
            Ran::Done { text, seq } => Ok(Json(json!({"ok": true, "text": text, "seq": seq}))),
            // No Plan these routes take is a job in this version: a move of more than 200
            // things is refused in its Plan (ruling U(a)).
            Ran::Job(id) => Err(anyhow::anyhow!("file action {id} became a job").into()),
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
    owner_only(access, app.engine.owner())?;
    let form = body(got, "This request is too big.")?;
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let text = app
            .engine
            .undo_action(conn, &who, form.seq)
            .map_err(answer)?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}
