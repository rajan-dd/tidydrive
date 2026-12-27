//! The JSON for leaving folders alone, Homes, the folder view, the Plan and the trust test.
//! None of it can move, rename or delete a file.

use crate::findings::View;
use crate::homes::{self, Change};
use crate::keeper::Label;
use crate::shield::folder_word;
use crate::trust::{self, Begin, Question};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller};
use crate::{db, leave, scan};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/folders/{dir}", get(folder))
        .route("/api/by-folder/{dir}", get(by_folder))
        .route("/api/leave-alone", get(left_alone).post(leave_alone))
        .route("/api/leave-alone/{id}/remove", post(stop_leaving))
        .route("/api/homes", get(homes_page))
        .route("/api/homes/set", post(set_label))
        .route("/api/plan", get(plan))
        .route("/api/trust", get(trust_page))
        .route("/api/trust/start", post(start_trust))
        .route("/api/trust/{test}", get(trust_question))
        .route("/api/trust/{test}/pick", post(trust_pick))
}

fn view<'c>(conn: &'c Connection, app: &App) -> Result<View<'c>, Problem> {
    Ok(View::new(conn, &app.config.root, app.root_id)?)
}

fn no_folder() -> Problem {
    problem(
        StatusCode::NOT_FOUND,
        "This folder is not in the list any more.",
    )
}

#[derive(Deserialize)]
struct Paged {
    #[serde(default)]
    page: usize,
    /// "1": the Plan also takes what is only probably extra.
    #[serde(default)]
    probably: String,
}

async fn folder(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, app| {
        view(conn, app)?
            .for_reader(access)?
            .folder(dir)?
            .map(Json)
            .ok_or_else(no_folder)
    })
    .await
}

async fn by_folder(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
    Query(q): Query<Paged>,
) -> Answer {
    with_db(&app, move |conn, app| {
        view(conn, app)?
            .for_reader(access)?
            .by_folder(dir, q.page)?
            .map(Json)
            .ok_or_else(no_folder)
    })
    .await
}

// ---- Leave alone ----

async fn left_alone(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, app| {
        let view = view(conn, app)?.for_reader(access)?;
        Ok(Json(leave::list(&view, &app.config)?))
    })
    .await
}

#[derive(Deserialize)]
struct Leave {
    dir: i64,
    label: String,
}

/// The path of a folder that was chosen in the tree; not the top folder.
fn chosen(conn: &Connection, app: &App, dir: i64) -> Result<Vec<u8>, Problem> {
    let path = view(conn, app)?.chosen_path(dir)?.ok_or_else(no_folder)?;
    if path.is_empty() {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Choose a folder inside the top folder.",
        ));
    }
    Ok(path)
}

async fn leave_alone(State(app): Shared, Json(l): Json<Leave>) -> Answer {
    with_db(&app, move |conn, app| {
        if leave::check_label(&l.label).is_err() {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Give it a label of 1 to 40 letters, for example \"program data\".",
            ));
        }
        let path = chosen(conn, app, l.dir)?;
        match leave::add(conn, &app.config, app.root_id, &path, &l.label, "admin")? {
            Some(settled) => {
                tracing::info!("a folder is left alone");
                Ok(Json(json!({"ok": true, "settled": settled})))
            }
            None => Err(problem(
                StatusCode::CONFLICT,
                "This folder is already left alone.",
            )),
        }
    })
    .await
}

#[derive(Deserialize)]
struct Sure {
    #[serde(default)]
    confirm: bool,
}

async fn stop_leaving(State(app): Shared, Path(id): Path<i64>, Json(s): Json<Sure>) -> Answer {
    with_db(&app, move |conn, app| {
        if !s.confirm {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Removing a leave-alone mark must be confirmed.",
            ));
        }
        match leave::remove(conn, &app.config, app.root_id, id)? {
            Some(settled) => {
                tracing::info!(id, "a folder is no longer left alone");
                Ok(Json(json!({"ok": true, "settled": settled})))
            }
            None => Err(no_folder()),
        }
    })
    .await
}

// ---- Homes ----

async fn homes_page(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, app| {
        let view = view(conn, app)?.for_reader(access)?;
        view.load_hidden()?;
        let hidden = |path: &[u8]| -> anyhow::Result<bool> {
            match db::dir_at(conn, app.root_id, path)? {
                Some(dir) => view.hidden_now(dir, 0),
                None => Ok(false),
            }
        };
        Ok(Json(homes::list(&view, hidden)?))
    })
    .await
}

#[derive(Deserialize)]
struct SetLabel {
    dir: i64,
    label: String,
    /// Only show what it would change.
    #[serde(default)]
    preview: bool,
    /// A Home that is nearly the same stops being one.
    #[serde(default)]
    instead: bool,
}

/// The labels of More > Main folders and Two panels, by the one path of every label
/// (`web_folders::label_folder`, handover 12 section Y): the same checks, History line and Undo
/// as Decide on Folders.
async fn set_label(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(s): Json<SetLabel>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let label = Label::from_word(&s.label)
            .ok_or_else(|| problem(StatusCode::BAD_REQUEST, "There is no such label."))?;
        let seen = crate::access::seen(conn, caller, access)?;
        let done = crate::web_folders::label_folder(
            conn,
            app,
            seen,
            crate::web_folders::LabelAsk {
                dir: s.dir,
                label: Some(label),
                instead: s.instead,
                preview: s.preview,
                undo: false,
            },
        )?;
        match done.change {
            Change::Preview {
                before,
                after,
                ready,
            } => {
                let mut out = json!({
                    "path": folder_word(&done.path), "ready": ready,
                    "twin": done.twin.map(|t| folder_word(&t)),
                });
                // The figures are of the whole Archive: the owner's to know.
                if access == Access::Owner {
                    out["before"] = before.json();
                    out["after"] = after.json();
                }
                Ok(Json(out))
            }
            Change::Done { settled } => Ok(Json(
                json!({"ok": true, "settled": settled, "text": done.text}),
            )),
            Change::Twin(_) | Change::Same => unreachable!("refused by label_folder"),
        }
    })
    .await
}

// ---- The Plan ----

async fn plan(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Query(q): Query<Paged>,
) -> Answer {
    with_db(&app, move |conn, app| {
        Ok(Json(view(conn, app)?.for_reader(access)?.plan(
            &app.config.root,
            q.probably == "1",
            q.page,
        )?))
    })
    .await
}

// ---- The trust test ----

async fn trust_page(State(app): Shared) -> Answer {
    with_db(&app, |conn, _| {
        let mut out = trust::list(conn)?;
        out["from"] = crate::web::rests_on(conn)?;
        Ok(Json(out))
    })
    .await
}

#[derive(Deserialize)]
struct Start {
    rule: String,
    confidence: String,
}

async fn start_trust(State(app): Shared, Json(s): Json<Start>) -> Answer {
    with_db(&app, move |conn, app| {
        no_scan(conn)?;
        match trust::begin(conn, &mut view(conn, app)?, &s.rule, &s.confidence)? {
            Begin::Test(id) => Ok(Json(json!({"ok": true, "test": id}))),
            Begin::Trusted => Err(problem(
                StatusCode::CONFLICT,
                "This rule is trusted already. It is asked again only when something about it changes.",
            )),
            Begin::TooFew => Err(problem(
                StatusCode::CONFLICT,
                "There are fewer than 20 findings to ask about.",
            )),
            Begin::NoSuchRule => Err(problem(StatusCode::BAD_REQUEST, "There is no such rule.")),
        }
    })
    .await
}

fn test_over() -> Problem {
    problem(StatusCode::NOT_FOUND, "This test is over.")
}

/// While a scan runs, the findings behind a test are not settled; the test goes on after it.
fn no_scan(conn: &Connection) -> Result<(), Problem> {
    match scan::unfinished(conn)? {
        Some(_) => Err(problem(
            StatusCode::CONFLICT,
            "Wait until the scan has finished.",
        )),
        None => Ok(()),
    }
}

async fn trust_question(State(app): Shared, Path(test): Path<i64>) -> Answer {
    with_db(&app, move |conn, app| {
        no_scan(conn)?;
        match trust::question(conn, &mut view(conn, app)?, test)? {
            Question::Ask(value) => Ok(Json(value)),
            Question::Changed => Err(problem(
                StatusCode::GONE,
                "The findings changed since the test began. Please start it again.",
            )),
            Question::Over => Err(test_over()),
        }
    })
    .await
}

#[derive(Deserialize)]
struct Pick {
    place: i64,
    /// The copy that should stay; none means "not sure", which counts as a miss.
    item: Option<i64>,
}

async fn trust_pick(State(app): Shared, Path(test): Path<i64>, Json(p): Json<Pick>) -> Answer {
    with_db(&app, move |conn, app| {
        no_scan(conn)?;
        let answer: Option<Value> = trust::pick(
            conn,
            &app.config,
            &mut view(conn, app)?,
            test,
            p.place,
            p.item,
        )?;
        answer.map(Json).ok_or_else(test_over)
    })
    .await
}
