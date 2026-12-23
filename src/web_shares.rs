//! Windows shares, the owner's routes (group 4 T9): add a share, forget it, connect it, and
//! disconnect it. Each is asked of the helper on the host; TidyDrive keeps nothing of a share
//! but what the helper lists. Family and viewers never reach these routes (they are not in the
//! family list, and viewers may not POST), and each handler asks for the owner itself too.
//!
//! The password is typed once by the owner, read from the request body by this route alone,
//! sent over the helper's socket, and dropped: it is never written to the database, History,
//! the log, a job row or an error text (MUST d). The body is not parsed by the framework, so
//! no error text ever repeats a part of it.

use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const ROUTES: [&str; 4] = [
    "/api/shares/add",
    "/api/shares/forget",
    "/api/shares/connect",
    "/api/shares/disconnect",
];

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/shares/add", post(add))
        .route("/api/shares/forget", post(forget))
        .route("/api/shares/connect", post(connect))
        .route("/api/shares/disconnect", post(disconnect))
}

/// How long the helper's answer to adding or connecting a share is waited for: its mount has
/// a limit of 40 s, a name lookup 5 s.
const MOUNT_WAIT: Duration = Duration::from_secs(90);
/// How long the open previews and downloads of a share are given to close before Disconnect.
const STREAMS_CLOSE: Duration = Duration::from_secs(2);

fn owner_only(access: Access) -> Result<(), Problem> {
    if access == Access::Owner {
        Ok(())
    } else {
        Err(problem(
            StatusCode::FORBIDDEN,
            "Only the owner can add, connect or forget a share. Nothing was changed.",
        ))
    }
}

/// What the owner types to add a share. No field is ever logged or echoed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddForm {
    name: String,
    host: String,
    share: String,
    user: String,
    password: String,
}

#[derive(Deserialize)]
struct ShareForm {
    share: String,
}

/// The helper's refusal, for the owner: its own words, which never hold the password (the
/// helper scrubs the user name and password out of every error before anything else sees
/// it), and only ever shown to the owner.
fn refused(answer: &Value, fallback: &str) -> Problem {
    // A helper without share support (the host step not done yet) knows no share request.
    if matches!(answer["error"].as_str(), Some("bad-op" | "unknown-op")) {
        return helper_away();
    }
    let text = answer["message"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(fallback);
    let end = if text.ends_with(['.', '?', '!']) {
        ""
    } else {
        "."
    };
    problem(
        StatusCode::CONFLICT,
        &format!("{text}{end} Nothing was changed."),
    )
}

fn helper_away() -> Problem {
    problem(
        StatusCode::CONFLICT,
        "Windows shares are not set up on the server yet. Nothing was changed.",
    )
}

/// Writes the History lines a share's own threads left (`shares::io::take_events`): a share that
/// stopped answering and was closed.
pub fn write_events(conn: &rusqlite::Connection, app: &App) {
    // The count of stuck share reads, for doctor (file 12 P 3), when it changed.
    let stuck = crate::shares::io::stuck().to_string();
    if crate::db::setting(conn, "shares_stuck")
        .ok()
        .flatten()
        .as_deref()
        != Some(stuck.as_str())
        && let Err(e) = crate::db::set_setting(conn, "shares_stuck", &stuck)
    {
        tracing::warn!("the count of stuck share reads was not written: {e}");
    }
    for text in crate::shares::io::take_events() {
        if let Err(e) = app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "share",
            "",
            &text,
            json!({}),
        ) {
            tracing::warn!("a share line of History was not written: {e}");
        }
    }
}

async fn add(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    body: Bytes,
) -> Answer {
    owner_only(access)?;
    // Fixed words for a body that cannot be read: never the parser's text, which could quote it.
    let form: AddForm = serde_json::from_slice(&body).map_err(|_| {
        problem(
            StatusCode::BAD_REQUEST,
            "Fill in the display name, the computer, the share, the user and the password. Nothing was changed.",
        )
    })?;
    drop(body);
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let name = form.name.trim().to_string();
        let mut request = json!({
            "op": "add_share", "name": form.name, "host": form.host, "share": form.share,
            "user": form.user, "password": form.password,
        });
        drop(form);
        let asked = crate::drives::call(&app.config.drives.socket, &request, MOUNT_WAIT);
        // The request held the password: gone before anything else happens.
        request = Value::Null;
        drop(request);
        let answer = match asked {
            Ok(a) => a,
            Err(e) if e.is::<crate::drives::Away>() => return Err(helper_away()),
            Err(_) => {
                return Err(problem(
                    StatusCode::CONFLICT,
                    "The server did not answer in time. The share may still be added; look at the list again in a minute.",
                ));
            }
        };
        if answer["ok"] != Value::Bool(true) {
            return Err(refused(&answer, "The share could not be added"));
        }
        crate::drives::forget_list();
        let key = crate::shares::key_of(&name);
        crate::shares::io::connected_again(&key);
        let text = format!("The share {name} was added and connected, read-only.");
        app.engine.log(
            Some(conn),
            &who.name(&app.config.safety.owner_name),
            "share",
            "",
            &text,
            json!({"share": key}),
        )?;
        Ok(Json(json!({"ok": true, "text": text, "id": format!("share:{key}")})))
    })
    .await
}

/// The share a form names, found in the helper's list now: its key and display name.
fn named(
    conn: &rusqlite::Connection,
    app: &App,
    form: &ShareForm,
) -> Result<crate::shares::Share, Problem> {
    let key = form.share.strip_prefix("share:").unwrap_or(&form.share);
    if !crate::shares::key_ok(key) {
        return Err(problem(
            StatusCode::CONFLICT,
            "That share is not there any more. Nothing was changed.",
        ));
    }
    crate::shares::find(conn, &app.config, key).map_err(answer)
}

/// Asks the helper `op` for one share, after the work on it has stopped: a copy from it, and
/// its previews and downloads (cut first, as for Eject).
fn ask_for(
    conn: &rusqlite::Connection,
    app: &App,
    share: &crate::shares::Share,
    op: &str,
    wait: Duration,
) -> Result<(), Problem> {
    let key = format!("share:{}", share.key);
    if op != "connect" {
        if crate::drives::busy_on(conn, std::slice::from_ref(&key))?.is_some() {
            return Err(problem(
                StatusCode::CONFLICT,
                "Stop Copy to Archive from this share first. Nothing was changed.",
            ));
        }
        let keys = [key.clone()];
        if !app.streams.cut(&keys, STREAMS_CLOSE) {
            app.streams.reopen(&keys);
            return Err(problem(
                StatusCode::CONFLICT,
                "A file of this share is still being shown or downloaded. Close it and try again. Nothing was changed.",
            ));
        }
        let asked = crate::drives::call(
            &app.config.drives.socket,
            &json!({"op": op, "name": share.name}),
            wait,
        );
        app.streams.reopen(&keys);
        return check(asked);
    }
    check(crate::drives::call(
        &app.config.drives.socket,
        &json!({"op": op, "name": share.name}),
        wait,
    ))
}

fn check(asked: anyhow::Result<Value>) -> Result<(), Problem> {
    match asked {
        Ok(a) if a["ok"] == Value::Bool(true) => Ok(()),
        Ok(a) => Err(refused(&a, "The server said no")),
        Err(e) if e.is::<crate::drives::Away>() => Err(helper_away()),
        Err(_) => Err(problem(
            StatusCode::CONFLICT,
            "The server did not answer in time. Look at the list again in a minute.",
        )),
    }
}

async fn change(app: Arc<App>, caller: Caller, form: ShareForm, op: &'static str) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let share = named(conn, app, &form)?;
        let wait = if op == "connect" {
            MOUNT_WAIT
        } else {
            crate::shares::io::DISCONNECT_WAIT
        };
        ask_for(conn, app, &share, op, wait)?;
        crate::drives::forget_list();
        if op == "connect" {
            // The owner connected it again: a fresh mount, so new work may start on it.
            crate::shares::io::connected_again(&share.key);
        }
        let text = match op {
            "connect" => format!("The share {} was connected, read-only.", share.name),
            "disconnect" => format!("The share {} was disconnected.", share.name),
            _ => format!(
                "The share {} was forgotten: its password was deleted on the server.",
                share.name
            ),
        };
        app.engine.log(
            Some(conn),
            &who.name(&app.config.safety.owner_name),
            "share",
            "",
            &text,
            json!({"share": share.key}),
        )?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

async fn forget(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(form): Json<ShareForm>,
) -> Answer {
    owner_only(access)?;
    change(app, caller, form, "forget").await
}

async fn connect(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(form): Json<ShareForm>,
) -> Answer {
    owner_only(access)?;
    change(app, caller, form, "connect").await
}

async fn disconnect(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(form): Json<ShareForm>,
) -> Answer {
    owner_only(access)?;
    change(app, caller, form, "disconnect").await
}
