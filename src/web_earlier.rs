//! The earlier copies of drives and shares (backlog 19). Below `/api/drives/copy/`, so the one
//! rule of that path holds: the owner and family, never a viewer.

use crate::drive_copy;
use crate::web::{Answer, App, Shared, with_db};
use crate::web_safe::{Access, Caller, answer};
use axum::extract::{Extension, Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/drives/copy/earlier", get(earlier))
        .route("/api/drives/copy/{id}/here", post(here))
}

async fn earlier(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        Ok(Json(
            drive_copy::earlier_copies(conn, &app.engine, &seen).map_err(answer)?,
        ))
    })
    .await
}

#[derive(Deserialize)]
struct HereForm {
    /// The index id of the folder the owner picked.
    dir: i64,
}

/// "This copy's folder is now here": the owner's word, taken only with the folder's own proof.
async fn here(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    Json(form): Json<HereForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        let target =
            drive_copy::here_now(conn, &app.engine, &seen, id, form.dir).map_err(answer)?;
        Ok(Json(json!({"ok": true, "target": target})))
    })
    .await
}
