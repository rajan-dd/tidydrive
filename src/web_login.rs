//! Login: the owner's password, a family member's name and password, an invitation, and
//! logout. Each sets or clears the session cookie.

use crate::auth;
use crate::web::{App, COOKIE, Problem, Shared, cookie, plain_ip, problem, with_db};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/login", post(login))
        .route("/api/invite/name", post(invite_name))
        .route("/api/invite/use", post(invite_use))
        .route("/api/logout", post(logout))
}

#[derive(Deserialize)]
struct Login {
    password: String,
    /// Empty for the owner; a family member's name otherwise.
    #[serde(default)]
    name: String,
}

async fn login(
    State(app): Shared,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(form): Json<Login>,
) -> Result<Response, Problem> {
    let ip = plain_ip(peer.ip());
    let name = form.name.clone();
    let Some(earlier) = app.guard.start_try(ip, &name) else {
        tracing::warn!(%ip, "login locked");
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            &format!(
                "Too many wrong passwords. Try again in {} minutes.",
                app.config.login.lockout_minutes
            ),
        ));
    };
    let token = {
        let _turn = app.password_turn.acquire().await;
        with_db(&app, move |conn, app| {
            if form.name.trim().is_empty() {
                if auth::password_is_right(conn, &form.password)? {
                    Ok(Some(auth::new_session(conn, &app.config.login)?))
                } else {
                    Ok(None)
                }
            } else {
                match auth::family_login(conn, &form.name, &form.password)? {
                    Some(id) => Ok(Some(auth::new_session_for(conn, &app.config.login, id)?)),
                    None => Ok(None),
                }
            }
        })
        .await?
    };
    let Some(token) = token else {
        tracing::warn!(%ip, "wrong password");
        tokio::time::sleep(auth::wrong_password_delay(earlier)).await;
        return Err(problem(StatusCode::UNAUTHORIZED, "Wrong password."));
    };
    app.guard.succeeded(ip, &name);
    tracing::info!(%ip, "logged in");
    // No Secure flag: the office network has no TLS, and the cookie would not be sent at all.
    let cookie = format!(
        "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        app.config.login.max_hours * 3600
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response())
}

#[derive(Deserialize)]
struct InviteForm {
    token: String,
    #[serde(default)]
    password: String,
}

/// Whose one-time link this is, so the page can greet them. Wrong links count like wrong passwords.
async fn invite_name(
    State(app): Shared,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(form): Json<InviteForm>,
) -> Result<Response, Problem> {
    let ip = plain_ip(peer.ip());
    let Some(earlier) = app.guard.start_try(ip, auth::INVITE) else {
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many tries. Wait a while and try again.",
        ));
    };
    let name = with_db(&app, move |conn, _| {
        Ok(auth::invite_name(conn, &form.token)?)
    })
    .await?;
    match name {
        Some(name) => Ok(Json(json!({"name": name})).into_response()),
        None => {
            tokio::time::sleep(auth::wrong_password_delay(earlier)).await;
            Err(problem(
                StatusCode::NOT_FOUND,
                "This link was used already or is more than a day old. Ask for a new one.",
            ))
        }
    }
}

/// Sets a person's own password from a one-time link and logs them in.
async fn invite_use(
    State(app): Shared,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(form): Json<InviteForm>,
) -> Result<Response, Problem> {
    let ip = plain_ip(peer.ip());
    let Some(earlier) = app.guard.start_try(ip, auth::INVITE) else {
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many tries. Wait a while and try again.",
        ));
    };
    if form.password.chars().count() < auth::MIN_PASSWORD {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            &format!(
                "Choose a password of at least {} letters.",
                auth::MIN_PASSWORD
            ),
        ));
    }
    let token = {
        let _turn = app.password_turn.acquire().await;
        with_db(&app, move |conn, app| {
            Ok(match auth::use_invite(conn, &form.token, &form.password)? {
                Some((id, name)) => {
                    app.engine.log(
                        Some(conn),
                        &name,
                        "people",
                        "",
                        &format!("{name} chose a password."),
                        json!({"id": id}),
                    )?;
                    Some(auth::new_session_for(conn, &app.config.login, id)?)
                }
                None => None,
            })
        })
        .await?
    };
    let Some(token) = token else {
        tokio::time::sleep(auth::wrong_password_delay(earlier)).await;
        return Err(problem(
            StatusCode::NOT_FOUND,
            "This link was used already or is more than a day old. Ask for a new one.",
        ));
    };
    app.guard.succeeded(ip, auth::INVITE);
    let cookie = format!(
        "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        app.config.login.max_hours * 3600
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response())
}

async fn logout(State(app): Shared, headers: HeaderMap) -> Result<Response, Problem> {
    if let Some(token) = cookie(&headers) {
        with_db(&app, move |conn, _| Ok(auth::end_session(conn, &token)?)).await?;
    }
    let cookie = format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response())
}
