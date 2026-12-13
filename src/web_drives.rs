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
use std::sync::Arc;
use std::time::Duration;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/drives", get(list))
        .route("/api/drives/scan", post(scan))
        .route("/api/drives/stop", post(stop))
        .route(
            "/api/drives/plan",
            post(plan).layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
        )
        .route("/api/drives/copy/{id}/list/{kind}", get(copy_list))
        .route("/api/drives/copy", post(copy))
        .route("/api/drives/copy/{id}", get(copy_job))
        .route("/api/drives/copy/{id}/names", post(copy_names))
        .route("/api/drives/copy/{id}/names/out", post(copy_names_out))
        .route("/api/drives/inside", get(inside))
        .route("/api/drives/allow-changes", post(allow_changes))
        .route("/api/drives/read-only", post(read_only))
        .route("/api/drives/eject", post(eject))
}

/// How long Eject and Read-only wait for the previews and downloads of a drive to close.
const STREAMS_CLOSE: Duration = Duration::from_secs(2);

/// Said when a preview or download of the drive did not stop in time.
const STILL_OPEN: &str =
    "A file of this drive is still being shown or downloaded. Close it and try again.";

fn fresh_list(conn: &rusqlite::Connection, app: &App) -> anyhow::Result<Value> {
    drives::fresh_list(conn, &app.config)
}

fn forget_list() {
    drives::forget_list();
}

async fn list(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        let mut list = fresh_list(conn, app)?;
        drive_copy::for_person(conn, &app.engine, &seen, &mut list).map_err(answer)?;
        Ok(Json(list))
    })
    .await
}

#[derive(Deserialize)]
struct PartForm {
    part: String,
}

/// A Plan for Copy to Archive: the drive, and if the person chose them, the folder to copy into
/// and what to copy (04 F, 10 B). Without them it is today's Plan, unchanged.
#[derive(Deserialize)]
struct PlanForm {
    part: String,
    #[serde(default)]
    into: Option<drive_copy::Into>,
    #[serde(default)]
    pick: Option<drive_copy::Pick>,
    /// Files the Archive has already: second names (true) or left out (file 15 D).
    #[serde(default)]
    names: Option<bool>,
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
    Extension(access): Extension<Access>,
    Json(form): Json<PlanForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        let (_, part) = drives::find_part(&app.config, &form.part).map_err(answer)?;
        let ask = drive_copy::CopyAsk {
            into: form.into.as_ref(),
            pick: form.pick.as_ref(),
            seen: &seen,
            root_id: app.root_id,
            names: form.names,
        };
        Ok(Json(
            drive_copy::plan_copy(conn, &app.engine, &seen.who, &part, &ask).map_err(answer)?,
        ))
    })
    .await
}

/// The list of what a copy into a picked folder copied, or found in the Archive already: kept
/// in the data folder, not among the person's files (03 section 13). For the owner and the
/// person who ran the copy.
async fn copy_list(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path((id, kind)): Path<(i64, String)>,
) -> Result<axum::response::Response, crate::web::Problem> {
    use axum::response::IntoResponse;
    let name = match kind.as_str() {
        "copied" => "copied.csv",
        "skipped" => "skipped.csv",
        "linked" => "linked.csv",
        "left-out" => "left-out.csv",
        "not-copied" => "not-copied.csv",
        _ => return Err(problem(StatusCode::NOT_FOUND, "There is no such list.")),
    };
    let data = with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        if drives::copy_by_id(conn, &who, id)
            .map_err(answer)?
            .is_none()
        {
            return Err(problem(StatusCode::NOT_FOUND, "There is no such copy."));
        }
        std::fs::read(drive_copy::list_path(&app.config, id).join(name))
            .map_err(|_| problem(StatusCode::NOT_FOUND, "This copy has no such list."))
    })
    .await?;
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "text/csv; charset=utf-8".to_string(),
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"copy-{id}-{name}\""),
            ),
        ],
        data,
    )
        .into_response())
}

#[derive(Deserialize)]
struct CopyForm {
    id: i64,
}

async fn copy(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(form): Json<CopyForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        drive_copy::start_copy(conn, &app.engine, &seen, form.id).map_err(answer)?;
        app.worker.add(Job::DriveCopy(form.id));
        forget_list();
        Ok(Json(json!({"ok": true, "id": form.id})))
    })
    .await
}

/// File 15 G: the files a finished copy left out, shown in its folder as second names. A job
/// with progress and Stop, like the copy itself.
async fn copy_names(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        let job = drive_copy::start_old_names(conn, &app.engine, &seen, id).map_err(answer)?;
        app.worker.add(Job::DriveCopy(job));
        forget_list();
        Ok(Json(json!({"ok": true, "id": job})))
    })
    .await
}

/// File 15 F10 and G: "Take the second names out again". The second names a copy (or a later
/// job of second names) made that are still that very file, for the delete's dialog: an
/// ordinary delete of them (F6). Nothing else is named here; nothing changes until that runs.
#[derive(Deserialize, Default)]
struct OutForm {
    /// Days in the Safe Bin, as the delete dialog asks (the person's usual choice when not
    /// given).
    days: Option<i64>,
}

/// File 15 F10 and planning AM: "Take the second names out again" for a copy. The server makes
/// the list of the second names this copy made that are still that very file, and hands it to
/// the delete as an ordinary `Ask::Things`: the one delete path, owner only, every F6 check at
/// the Plan, under the lock and at each move. The answer is the delete Plan as the dialog shows
/// any (counts, notes, at most the first 100 things), with how many go and how many are not
/// that file any more and stay; never the whole list. The run is the delete's, as a job when
/// it is big.
async fn copy_names_out(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    form: Option<Json<OutForm>>,
) -> Answer {
    let form = form.map(|Json(f)| f).unwrap_or_default();
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        let (things, gone) =
            drive_copy::names_still(conn, &app.engine, &seen, id).map_err(answer)?;
        let count = things.len();
        let days = form
            .days
            .unwrap_or(app.config.safety.default_retention_days);
        let ask = crate::safe::plan::Ask::Things { things, pick: None };
        let plan = app
            .engine
            .plan(conn, &seen.who, &ask, days)
            .map_err(answer)?;
        let mut out = crate::web_safe::plan_json(&seen, &plan);
        out["count"] = json!(count);
        out["gone"] = json!(gone);
        Ok(Json(out))
    })
    .await
}

async fn copy_job(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, _| {
        let seen = crate::access::seen(conn, caller, access)?;
        let mut copy = drives::copy_by_id(conn, &seen.who, id)
            .map_err(answer)?
            .ok_or_else(|| problem(StatusCode::NOT_FOUND, "There is no such copy."))?;
        drive_copy::shown_copy(&seen, &mut copy);
        Ok(Json(copy))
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
        let keys = [drives::part_key(&part)];
        // An open preview or download of the drive is cut first (04 G). One that does not
        // close in time stops the switch: the drive is still in use.
        if op == "read_only" && !app.streams.cut(&keys, STREAMS_CLOSE) {
            app.streams.reopen(&keys);
            return Err(problem(StatusCode::CONFLICT, STILL_OPEN));
        }
        let id = part["id"].as_str().unwrap_or("").to_string();
        let asked = drives::ask(&app.config, &json!({"op": op, "part": id}));
        app.streams.reopen(&keys);
        asked.map_err(answer)?;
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
        if !app.streams.cut(&keys, STREAMS_CLOSE) {
            app.streams.reopen(&keys);
            return Err(problem(StatusCode::CONFLICT, STILL_OPEN));
        }
        let asked = drives::ask(&app.config, &json!({"op": "eject", "disk": form.disk}));
        app.streams.reopen(&keys);
        asked.map_err(answer)?;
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
