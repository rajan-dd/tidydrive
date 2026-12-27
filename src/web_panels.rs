//! The JSON for the Two panels page. Nothing here can move, rename or delete a file.

use crate::findings::View;
use crate::panels::Ask;
use crate::scan::plan::Away;
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::Access;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

/// So many ticks and unticks at most in one question, as for a drive's choice (10 A).
const MOST_MARKED: usize = crate::drive_copy::pick::MOST_RULES;
/// The body of one question at most (10 A): 256 KiB.
const MOST_BODY: usize = 256 * 1024;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/panel/{dir}", get(panel))
        .route("/api/copies/{kind}/{item}", get(copies))
        .route("/api/file/{id}", get(file))
        .route("/api/compare/{a}/{b}", get(compare))
        .route("/api/search", get(search))
        .route(
            "/api/selection",
            post(selection).layer(DefaultBodyLimit::max(MOST_BODY)),
        )
}

fn view<'c>(conn: &'c Connection, app: &App, access: Access) -> Result<View<'c>, Problem> {
    Ok(View::new(conn, &app.config.root, app.root_id)?.for_reader(access)?)
}

fn gone(what: &str) -> Problem {
    problem(
        StatusCode::NOT_FOUND,
        &format!("This {what} is not in the list any more."),
    )
}

fn found(value: Option<Value>, what: &'static str) -> Answer {
    value.map(Json).ok_or_else(|| gone(what))
}

#[derive(Deserialize)]
struct PanelAsk {
    #[serde(default)]
    offset: usize,
    #[serde(default = "sixty")]
    limit: usize,
    #[serde(default)]
    name: String,
    /// "1": only what exists only here.
    #[serde(default)]
    only: String,
    vs: Option<i64>,
    #[serde(default)]
    counts: String,
    /// "d12" for a folder, "f34" for a file.
    #[serde(default)]
    find: String,
    /// "name", "size" or "modified"; "" keeps the order by name.
    #[serde(default)]
    sort: String,
    /// "1": the other way round.
    #[serde(default)]
    desc: String,
    /// "1": leave out what waits in the Safe Bin (Hide Safe Bin folders).
    #[serde(default, rename = "hideBin")]
    hide_bin: String,
}
fn sixty() -> usize {
    60
}

async fn panel(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
    Query(q): Query<PanelAsk>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let name = q.name.trim().to_lowercase();
        let order = crate::places::Order::parse(&q.sort, &q.desc)
            .map_err(|r| problem(StatusCode::BAD_REQUEST, &r.text))?;
        let ask = Ask {
            order,
            offset: q.offset,
            limit: q.limit,
            name: &name,
            only: q.only == "1",
            vs: q.vs,
            counts: q.counts == "1",
            hide_bin: q.hide_bin == "1",
            find: match q.find.split_at_checked(1) {
                Some(("d", id)) => id.parse().ok().map(|id| (true, id)),
                Some(("f", id)) => id.parse().ok().map(|id| (false, id)),
                _ => None,
            },
        };
        found(view(conn, app, access)?.panel(dir, &ask)?, "folder")
    })
    .await
}

async fn copies(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path((kind, item)): Path<(String, i64)>,
) -> Answer {
    with_db(&app, move |conn, app| {
        if kind != "file" && kind != "folder" {
            return Err(gone("copy"));
        }
        found(view(conn, app, access)?.copies(&kind, item)?, "copy")
    })
    .await
}

async fn file(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, app| {
        found(view(conn, app, access)?.file_facts(id)?, "file")
    })
    .await
}

async fn compare(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path((a, b)): Path<(i64, i64)>,
) -> Answer {
    with_db(&app, move |conn, app| {
        found(view(conn, app, access)?.compare(a, b)?, "folder")
    })
    .await
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
}

async fn search(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Query(s): Query<Search>,
) -> Answer {
    with_db(&app, move |conn, app| {
        Ok(Json(view(conn, app, access)?.search(&s.q)?))
    })
    .await
}

#[derive(Deserialize)]
struct Marked {
    #[serde(default)]
    files: Vec<i64>,
    #[serde(default)]
    dirs: Vec<i64>,
    /// Unticked inside ticked folders (10 A).
    #[serde(default, rename = "exFiles")]
    ex_files: Vec<i64>,
    #[serde(default, rename = "exDirs")]
    ex_dirs: Vec<i64>,
}

/// What a tick selection would mean in the Plan. Below a hidden prefix nothing counts for anyone
/// but the owner (3a must-fix c). Family and a viewer of some folders get the count and size of
/// what is inside their own view, and nothing else (`View::selection`).
async fn selection(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Extension(caller): Extension<crate::web_safe::Caller>,
    m: Result<Json<Marked>, axum::extract::rejection::JsonRejection>,
) -> Answer {
    // A body over the limit is too many ticks too, in the same words (design review 2b #7).
    let Json(m) = m.map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            problem(StatusCode::BAD_REQUEST, crate::drive_copy::pick::TOO_MANY)
        } else {
            problem(e.status(), &e.body_text())
        }
    })?;
    with_db(&app, move |conn, app| {
        if m.files.len() + m.dirs.len() + m.ex_files.len() + m.ex_dirs.len() > MOST_MARKED {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                crate::drive_copy::pick::TOO_MANY,
            ));
        }
        let away = Away::new(&app.config.root);
        let seen = crate::access::seen(conn, caller, access)?;
        let only = (!seen.sees_everything()).then_some(&seen);
        Ok(Json(view(conn, app, access)?.selection(
            access == Access::Owner,
            only,
            &away,
            &m.files,
            &m.dirs,
            &m.ex_files,
            &m.ex_dirs,
        )?))
    })
    .await
}
