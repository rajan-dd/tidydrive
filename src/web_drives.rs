//! USB drives: the list, Scan, Copy to Archive, looking inside, Allow changes / Read-only and
//! Eject. The drive helper on the host does the mounting; this only asks it.

use crate::web::{Answer, App, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use crate::worker::Job;
use crate::{drive_copy, drives};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/drives", get(list))
        .route("/api/drives/scan", post(scan))
        .route("/api/drives/stop", post(stop))
        .route("/api/drives/plan", post(plan))
        .route("/api/drives/copy", post(copy))
        .route("/api/drives/copy/{id}", get(copy_job))
        .route("/api/drives/inside", get(inside))
        .route("/api/drives/allow-changes", post(allow_changes))
        .route("/api/drives/read-only", post(read_only))
        .route("/api/drives/eject", post(eject))
}

/// The helper's list is asked at most once a second, however many pages look.
static LAST: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

fn fresh_list(conn: &rusqlite::Connection, app: &App) -> anyhow::Result<Value> {
    {
        let last = LAST.lock().unwrap();
        if let Some((at, v)) = last.as_ref()
            && at.elapsed() < Duration::from_secs(1)
        {
            return Ok(v.clone());
        }
    }
    let v = drives::list(conn, &app.config)?;
    *LAST.lock().unwrap() = Some((Instant::now(), v.clone()));
    Ok(v)
}

fn forget_list() {
    *LAST.lock().unwrap() = None;
}

async fn list(State(app): Shared) -> Answer {
    with_db(&app, move |conn, app| Ok(Json(fresh_list(conn, app)?))).await
}

#[derive(Deserialize)]
struct PartForm {
    part: String,
}

async fn scan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<PartForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let (_, part) = drives::find_part(&app.config, &form.part).map_err(answer)?;
        let name = who.name(&app.config.safety.owner_name);
        let id = drives::new_scan(conn, &name, &who.key(), &part).map_err(answer)?;
        app.worker.add(Job::DriveScan(id));
        forget_list();
        Ok(Json(json!({"ok": true, "id": id})))
    })
    .await
}

async fn stop(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<PartForm>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let who = who(conn, caller)?;
        let stopped = drives::stop(conn, &form.part, &who).map_err(answer)?;
        forget_list();
        Ok(Json(json!({"ok": true, "stopped": stopped})))
    })
    .await
}

async fn plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<PartForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let (_, part) = drives::find_part(&app.config, &form.part).map_err(answer)?;
        Ok(Json(
            drive_copy::plan_copy(conn, &app.engine, &who, &part).map_err(answer)?,
        ))
    })
    .await
}

#[derive(Deserialize)]
struct CopyForm {
    id: i64,
}

async fn copy(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<CopyForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        drive_copy::start_copy(conn, &who, form.id).map_err(answer)?;
        app.worker.add(Job::DriveCopy(form.id));
        forget_list();
        Ok(Json(json!({"ok": true, "id": form.id})))
    })
    .await
}

async fn copy_job(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let who = who(conn, caller)?;
        drives::copy_by_id(conn, &who, id)
            .map_err(answer)?
            .map(Json)
            .ok_or_else(|| problem(StatusCode::NOT_FOUND, "There is no such copy."))
    })
    .await
}

#[derive(Deserialize)]
struct InsideAsk {
    part: String,
    #[serde(default)]
    folder: String,
}

async fn inside(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Query(ask): Query<InsideAsk>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let who = who(conn, caller)?;
        Ok(Json(
            drives::browse(conn, &who, &ask.part, &ask.folder).map_err(answer)?,
        ))
    })
    .await
}

fn owner_only(access: Access) -> Result<(), crate::web::Problem> {
    if access == Access::Owner {
        Ok(())
    } else {
        Err(problem(
            StatusCode::FORBIDDEN,
            "Only the owner can allow changes on a drive.",
        ))
    }
}

async fn allow_changes(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Json(form): Json<PartForm>,
) -> Answer {
    owner_only(access)?;
    switch(app, form.part, "allow_changes").await
}

async fn read_only(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Json(form): Json<PartForm>,
) -> Answer {
    owner_only(access)?;
    switch(app, form.part, "read_only").await
}

async fn switch(app: Arc<App>, key: String, op: &'static str) -> Answer {
    with_db(&app, move |conn, app| {
        let (_, part) = drives::find_part(&app.config, &key).map_err(answer)?;
        if op == "read_only"
            && let Some(why) =
                drives::busy_on(conn, std::slice::from_ref(&drives::part_key(&part)))?
        {
            return Err(problem(StatusCode::CONFLICT, &why));
        }
        let id = part["id"].as_str().unwrap_or("").to_string();
        drives::ask(&app.config, &json!({"op": op, "part": id})).map_err(answer)?;
        forget_list();
        let name = drives::shown_name(&part);
        let text = if op == "allow_changes" {
            format!("Changes were allowed on {name}.")
        } else {
            format!("{name} is read-only again.")
        };
        app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "drive",
            "",
            &text,
            json!({"part": key}),
        )?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct EjectForm {
    disk: String,
}

async fn eject(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<EjectForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let listed = drives::list(conn, &app.config)?;
        let drive = listed["drives"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["id"].as_str() == Some(form.disk.as_str()))
            .cloned()
            .ok_or_else(|| {
                problem(
                    StatusCode::CONFLICT,
                    "That drive is not connected any more.",
                )
            })?;
        let keys: Vec<String> = drive["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(drives::part_key)
            .collect();
        if let Some(why) = drives::busy_on(conn, &keys)? {
            return Err(problem(StatusCode::CONFLICT, &why));
        }
        drives::ask(&app.config, &json!({"op": "eject", "disk": form.disk})).map_err(answer)?;
        forget_list();
        let name = drive["parts"]
            .as_array()
            .and_then(|p| p.first())
            .map(drives::shown_name)
            .unwrap_or_else(|| "The drive".into());
        let text = format!("{name} was ejected. It is safe to unplug.");
        app.engine.log(
            Some(conn),
            &who.name(&app.config.safety.owner_name),
            "drive",
            "",
            &text,
            json!({"disk": form.disk}),
        )?;
        Ok(Json(json!({"ok": true, "text": text, "name": name})))
    })
    .await
}
