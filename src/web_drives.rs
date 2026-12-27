//! USB drives: the list, Scan, Copy to Archive, looking inside, Allow changes / Read-only and
//! Eject. The drive helper on the host does the mounting; this only asks it.

use crate::web::{Answer, App, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use crate::worker::Job;
use crate::{drive_copy, drives};
use axum::body::Bytes;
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
        .route("/api/drives/reconnect", post(reconnect))
        .route(
            "/api/drives/unlock",
            post(unlock).layer(axum::extract::DefaultBodyLimit::max(8 * 1024)),
        )
}

/// How long Eject and Read-only wait for the previews and downloads of a drive to close.
const STREAMS_CLOSE: Duration = Duration::from_secs(2);

/// Said while a Put back, Delete now or Empty runs on the drive's Safe Bin.
const BIN_BUSY: &str = "TidyDrive is putting back or deleting things in this drive's Safe Bin. Try again when it is done. Nothing was changed.";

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
        // How a passed write probe is known (planning, T8 part 1 question 3): "mount id" or
        // "each hold"; a fact of the program, for the read-only smoke check.
        if let Some(o) = list.as_object_mut() {
            o.insert(
                "mountCheck".into(),
                json!(drives::change::mount_path(&app.config.data_dir)),
            );
        }

        shares_for(conn, app, access, &mut list);
        // Plans that count what is chosen on a share now, and how far each got.
        list["counting"] = drive_copy::counting_now(&seen.who);
        Ok(Json(list))
    })
    .await
}

/// The shares of the list as this person may read them (MUST j): family and viewers the display
/// name and the state in plain words only; the owner also the computer, the share name, the
/// user and the helper's own words, from the helper's owner-only ask (ruling BT.2.5).
fn shares_for(conn: &rusqlite::Connection, app: &App, access: Access, list: &mut Value) {
    crate::web_shares::write_events(conn, app);
    let Some(shares) = list.get_mut("shares").and_then(Value::as_array_mut) else {
        return;
    };
    if access != Access::Owner {
        for s in shares.iter_mut() {
            if let Some(o) = s.as_object_mut() {
                o.remove("dev");
            }
        }
        if let Some(o) = list.as_object_mut() {
            o.remove("sharesStuck");
        }
        return;
    }
    let details = crate::shares::details(&app.config).unwrap_or_default();
    for s in shares.iter_mut() {
        let key = s["key"].as_str().unwrap_or("").to_string();
        if let Some(d) = details.get(&key) {
            s["details"] = d.clone();
        }
    }
}

/// The routes below that name a part may be given a share's key: refused in words for what has
/// no meaning on a share, before the helper is asked anything.
fn not_for_share(part: &str, words: &str) -> Result<(), crate::web::Problem> {
    if part.starts_with("share:") {
        Err(problem(StatusCode::CONFLICT, words))
    } else {
        Ok(())
    }
}

/// A share named by "share:<key>", as a part the Copy to Archive Plan reads: its key as the
/// part's id, its display name as the label, its folder below the shares folder, and the
/// device of its mount now (MUST i). Only while it is connected and answering.
fn share_part(
    conn: &rusqlite::Connection,
    app: &App,
    part: &str,
) -> Result<Value, crate::web::Problem> {
    let key = part.strip_prefix("share:").unwrap_or("");
    if !crate::shares::key_ok(key) {
        return Err(problem(
            StatusCode::CONFLICT,
            "That share is not there any more.",
        ));
    }
    let share = crate::shares::find(conn, &app.config, key).map_err(answer)?;
    if !share.open() {
        return Err(problem(
            StatusCode::CONFLICT,
            &crate::shares::not_open_words(&share),
        ));
    }
    // The mount the Plan is made on, by the kernel's own id of it (code round 1, SHOULD 3).
    let mount = crate::shares::open_top(&app.config, &share)
        .and_then(|top| {
            top.mount_id()
                .map_err(|e| crate::shares::read_refusal(&share.name, e))
        })
        .map_err(answer)?;
    Ok(json!({
        "mountId": mount,
        "id": format!("share:{}", share.key), "uuid": "", "label": share.name,
        "path": crate::shares::root().join(&share.name).to_string_lossy(),
        "devNumber": share.dev_number(), "state": "share",
    }))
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
    not_for_share(&form.part, crate::shares::NO_SCAN)?;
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
        // A Plan counting what is chosen on a share stops too (planning, round 1 question 1).
        let counted = drive_copy::stop_counting(&form.part, &who);
        let stopped = drives::stop(conn, &form.part, &who).map_err(answer)? || counted;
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
        let part = if form.part.starts_with("share:") {
            // Only the owner and family copy from a share (viewers never get here: POST).
            share_part(conn, app, &form.part)?
        } else {
            drives::find_part(&app.config, &form.part)
                .map_err(answer)?
                .1
        };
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
        let started = drive_copy::start_copy(conn, &app.engine, &seen, form.id).map_err(answer)?;
        app.worker.add(Job::DriveCopy(form.id));
        forget_list();
        // Where it goes now, and whether that is another folder than the Plan named.
        Ok(Json(json!({
            "ok": true, "id": form.id,
            "target": started.target, "otherFolder": started.other_folder,
        })))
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
        refuse_share_copy(conn, id)?;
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
        refuse_share_copy(conn, id)?;
        let (things, gone) =
            drive_copy::names_still(conn, &app.engine, &seen, id).map_err(answer)?;
        let count = things.len();
        let days = form
            .days
            .unwrap_or(app.config.safety.default_retention_days);
        let ask = crate::safe::plan::Ask::Things {
            things,
            pick: None,
            listed: Vec::new(),
        };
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

/// "Second names later" and taking them out again are not offered for a copy from a share: they
/// would go by the share copy's old fingerprints (file 12 P 9; the plan's section 5).
fn refuse_share_copy(conn: &rusqlite::Connection, id: i64) -> Result<(), crate::web::Problem> {
    let drive: Option<String> = conn
        .query_row("SELECT drive FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .ok();
    if drive.is_some_and(|d| d.starts_with("share:")) {
        return Err(problem(
            StatusCode::CONFLICT,
            "This is not offered for a copy from a share: copy from the share to the Archive again instead. Nothing was changed.",
        ));
    }
    Ok(())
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
    not_for_share(&ask.part, crate::shares::NO_SCAN)?;
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        // Two drives that cannot be told apart, or a key of the version before: refused in
        // words. A drive that is not plugged in is looked at by its last scan.
        let listed = drives::fresh_list_to_look(conn, &app.config).map_err(answer)?;
        let part = drives::the_part(&listed, &ask.part).map_err(answer)?;
        Ok(Json(
            drives::browse(conn, &who, &ask.part, part.map(|(_, p)| p), &ask.folder)
                .map_err(answer)?,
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
    // Never sent to the helper for a share: refused by rule here (MUST a).
    not_for_share(&form.part, crate::shares::NO_CHANGE)?;
    switch(app, form.part, "allow_changes").await
}

async fn read_only(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Json(form): Json<PartForm>,
) -> Answer {
    owner_only(access)?;
    not_for_share(
        &form.part,
        "A Windows share is always read-only in TidyDrive. Nothing was changed.",
    )?;
    switch(app, form.part, "read_only").await
}

async fn switch(app: Arc<App>, key: String, op: &'static str) -> Answer {
    with_db(&app, move |conn, app| {
        let (_, part) = drives::find_part(&app.config, &key).map_err(answer)?;
        let keys = [drives::part_key(&part)];
        // A format that can only be read: the helper says so, and is not asked to change it.
        if op == "allow_changes"
            && part["state"] == "mounted-ro"
            && part["can_allow_changes"] != Value::Bool(true)
        {
            return Err(problem(StatusCode::CONFLICT, drives::change::FORMAT_READ_ONLY));
        }
        // Allow changes makes a fresh mount, which would cut a scan or Copy to Archive that
        // reads the drive (planning BT.1); a job that waits for this drive to come back does
        // not stop it (BT.1 MUST 1).
        let busy = |conn: &rusqlite::Connection| -> anyhow::Result<Option<String>> {
            if op == "read_only" {
                drives::busy_on(conn, &keys)
            } else {
                drives::busy_on_now(conn, &keys)
            }
        };
        // Read-only of a drive a job waits for: refused, saying how to go on (planning, part 2
        // ruling 1): never a dead end.
        if op == "read_only"
            && let Some(what) = crate::safe::ops::waiting_for(conn, &keys)?
        {
            return Err(problem(
                StatusCode::CONFLICT,
                &format!(
                    "{what} is waiting. Let it finish or press Stop on the Jobs page, then make it read-only."
                ),
            ));
        }
        if let Some(why) = busy(conn)? {
            return Err(problem(StatusCode::CONFLICT, &why));
        }
        // The drive's lock, then the same question again under it, and no new change starts
        // until the helper has answered (route plan, the lock rule). No lock is held across
        // the helper call.
        let lock = drives::change::lock(&keys[0], drives::change::LOCK_WAIT, false)
            .map_err(answer)?;
        if let Some(why) = busy(conn)? {
            return Err(problem(StatusCode::CONFLICT, &why));
        }
        if drives::change::bin_is_busy(&keys[0]) {
            return Err(problem(StatusCode::CONFLICT, BIN_BUSY));
        }
        let closing = drives::change::closing(&lock);
        drop(lock);
        // An open preview or download of the drive is cut first (04 G). One that does not
        // close in time stops the switch: the drive is still in use.
        if op == "read_only" && !app.streams.cut(&keys, STREAMS_CLOSE) {
            app.streams.reopen(&keys);
            return Err(problem(StatusCode::CONFLICT, STILL_OPEN));
        }
        let id = part["id"].as_str().unwrap_or("").to_string();
        let asked = drives::ask(&app.config, &json!({"op": op, "part": id}));
        app.streams.reopen(&keys);
        forget_list();
        drives::change::forget_answer();
        drives::change::forget_probe(&keys[0]);
        drop(closing);
        asked.map_err(answer)?;
        let name = drives::shown_name(&part);
        if op == "allow_changes" {
            // A job waiting for this drive goes on at the worker's next look (BT.1 1).
            crate::safe::ops::drive_job::look_for_away_now();
        }
        let text = if op == "allow_changes" {
            // The write probe of the new mount, now (brief 18 a): its answer is said at once.
            match drives::change::begin(
                &app.config,
                &keys[0],
                drives::change::FRESH,
                None,
            ) {
                Ok(_) => format!("Changes were allowed on {name}."),
                Err(e) => match e.downcast_ref::<crate::safe::Refusal>() {
                    Some(r) if r.text == drives::change::UNSAFE => format!(
                        "Changes were allowed on {name}, but its format cannot be changed safely, so TidyDrive will not change it. You can still copy from it."
                    ),
                    _ => {
                        tracing::warn!(problem = %format!("{e:#}"), drive = %keys[0], "the drive could not be checked after Allow changes");
                        format!("Changes were allowed on {name}.")
                    }
                },
            }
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

/// What the owner types to open a locked drive. Never logged, echoed or kept.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnlockForm {
    part: String,
    kind: String,
    secret: drives::Secret,
}

/// Opens a locked drive, read-only, with the password or recovery key the owner typed. As the
/// password of a share (`web_shares`): the body is read here alone, so no error text repeats a
/// part of it, and the secret goes to the helper and nowhere else. A wrong password is an answer
/// (`ok` false, `error`, `text`), so the dialog can stay open and ask again.
async fn unlock(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    body: Bytes,
) -> Answer {
    if access != Access::Owner {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "Only the owner can unlock a drive.",
        ));
    }
    let form: Option<UnlockForm> = serde_json::from_slice(&body).ok();
    if let Ok(mut bytes) = body.try_into_mut() {
        bytes.fill(0);
    }
    let form = form
        .filter(|f| matches!(f.kind.as_str(), "password" | "recovery-key") && !f.secret.is_empty())
        .ok_or_else(|| {
            problem(
                StatusCode::BAD_REQUEST,
                "Type the password or the recovery key of the drive.",
            )
        })?;
    not_for_share(
        &form.part,
        "A share is not a locked drive. Nothing was changed.",
    )?;
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let part = drives::part_to_unlock(&app.config, &form.part).map_err(answer)?;
        if part["state"] != "needs-password" {
            forget_list();
            return Err(problem(
                StatusCode::CONFLICT,
                "This drive is not waiting for a password any more.",
            ));
        }
        let id = part["id"].as_str().unwrap_or("").to_string();
        let asked = drives::unlock(&app.config, &id, &form.kind, form.secret);
        forget_list();
        drives::change::forget_answer();
        let said = match asked {
            Ok(a) => a,
            Err(e) if e.is::<drives::Away>() => {
                return Err(problem(
                    StatusCode::CONFLICT,
                    "The drive helper is not running on the server.",
                ));
            }
            Err(_) => {
                return Err(problem(
                    StatusCode::CONFLICT,
                    "The server did not answer in time. Look at the list again in a minute.",
                ));
            }
        };
        if said["ok"] != Value::Bool(true) {
            let error = said["error"].as_str().unwrap_or("");
            if error == "bad-op" {
                return Err(problem(
                    StatusCode::CONFLICT,
                    "The drive helper on the server cannot unlock drives yet. It needs its update first.",
                ));
            }
            let text = said["message"]
                .as_str()
                .unwrap_or("The drive could not be unlocked.");
            if matches!(error, "wrong-password" | "too-many-tries" | "busy") {
                return Ok(Json(json!({"ok": false, "error": error, "text": text})));
            }
            return Err(problem(StatusCode::CONFLICT, text));
        }
        // A job that waits for what is inside goes on at the worker's next look.
        crate::safe::ops::drive_job::look_for_away_now();
        let name = drives::shown_name(&part);
        let text = format!("{name} was unlocked, read-only.");
        app.engine.log(
            Some(conn),
            &who.name(&app.config.safety.owner_name),
            "drive",
            "",
            &text,
            json!({"part": id}),
        )?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct ReconnectForm {
    /// One of `ejected` of the list.
    id: String,
}

/// "Connect again": an ejected drive that is still in its USB port, as if it was plugged in now.
/// It opens read-only, by the helper's next look.
async fn reconnect(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<ReconnectForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let listed = drives::list(conn, &app.config)?;
        let name = (listed["ejected"].as_array().into_iter().flatten())
            .find(|e| e["id"].as_str() == Some(form.id.as_str()))
            .and_then(|e| e["name"].as_str())
            .ok_or_else(|| {
                problem(
                    StatusCode::CONFLICT,
                    "That drive is not in its USB port any more, or it is connected already.",
                )
            })?
            .to_string();
        let asked = drives::ask(&app.config, &json!({"op": "reconnect", "disk": form.id}));
        forget_list();
        drives::change::forget_answer();
        asked.map_err(answer)?;
        // A job that waits for this drive goes on at the worker's next look.
        crate::safe::ops::drive_job::look_for_away_now();
        let text = format!("{name} is connected again.");
        app.engine.log(
            Some(conn),
            &who.name(&app.config.safety.owner_name),
            "drive",
            "",
            &text,
            json!({"disk": form.id}),
        )?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct EjectForm {
    disk: String,
    /// The owner answered the question about a job waiting for this drive (BT.1 1).
    #[serde(default)]
    anyway: bool,
}

async fn eject(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<EjectForm>,
) -> Answer {
    not_for_share(
        &form.disk,
        "A share is not a drive: use Disconnect. Nothing was changed.",
    )?;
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
        // The volumes of a set are on each of its drives, whichever one lists them.
        let on = drives::parts_on(&listed, &form.disk);
        let keys: std::collections::BTreeSet<String> =
            on.iter().copied().map(drives::part_key).collect();
        let keys: Vec<String> = keys.into_iter().collect();
        // Work that reads or writes the drive now refuses Eject. A job that waits for this
        // drive to come back does not: the owner is asked, never left where they can neither
        // go on nor eject (planning BT.1 1); the job keeps waiting.
        let busy =
            |conn: &rusqlite::Connection, keys: &[String]| -> anyhow::Result<Option<String>> {
                if form.anyway {
                    drives::busy_on_now(conn, keys)
                } else {
                    drives::busy_on(conn, keys)
                }
            };
        if let Some(why) = drives::busy_on_now(conn, &keys)? {
            return Err(problem(StatusCode::CONFLICT, &why));
        }
        if !form.anyway
            && let Some(what) = crate::safe::ops::waiting_for(conn, &keys)?
        {
            return Ok(Json(json!({"ok": false, "ask": format!(
                "{what} is waiting. Eject anyway? The job keeps waiting."
            )})));
        }
        // Each part's lock, the busy question again under it, and no new change on any part
        // until the helper has answered (route plan, the lock rule).
        let mut closing = Vec::new();
        for key in &keys {
            let lock =
                drives::change::lock(key, drives::change::LOCK_WAIT, false).map_err(answer)?;
            if let Some(why) = busy(conn, std::slice::from_ref(key))? {
                return Err(problem(StatusCode::CONFLICT, &why));
            }
            if drives::change::bin_is_busy(key) {
                return Err(problem(StatusCode::CONFLICT, BIN_BUSY));
            }
            closing.push(drives::change::closing(&lock));
        }
        if !app.streams.cut(&keys, STREAMS_CLOSE) {
            app.streams.reopen(&keys);
            return Err(problem(StatusCode::CONFLICT, STILL_OPEN));
        }
        let asked = drives::ask(&app.config, &json!({"op": "eject", "disk": form.disk}));
        app.streams.reopen(&keys);
        forget_list();
        drives::change::forget_answer();
        for key in &keys {
            drives::change::forget_probe(key);
        }
        drop(closing);
        asked.map_err(answer)?;
        let one = drive["parts"]
            .as_array()
            .and_then(|p| {
                let named = |p: &&Value| p["label"].as_str().is_some_and(|l| !l.is_empty());
                p.iter().find(named).or(p.first())
            })
            .map(drives::shown_name)
            .unwrap_or_else(|| "The drive".into());
        let name = if drives::has_volume_rows(&drive) {
            drives::drive_name(&drive)
        } else {
            one
        };
        let mut text = format!("{name} was ejected. It is safe to unplug.");
        if drive["sharesSet"] == true {
            text += " The files of the other drives of its set closed too.";
        }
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
