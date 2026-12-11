//! The web server: who may connect, login, the JSON for the pages, and the built-in pages.
//! It never serves anything out of the scanned tree.

use crate::config::Config;
use crate::findings::{Choice, View};
use crate::gate::Gate;
use crate::shield::MarkKind;
use crate::worker::{Job, Worker};
use crate::{auth, db, export, marks, scan};
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

pub struct App {
    pub config: Arc<Config>,
    pub gate: Arc<Gate>,
    pub worker: Worker,
    pub guard: auth::Guard,
    pub root_id: i64,
    /// Checking a password takes memory on purpose, so only one runs at a time.
    pub password_turn: tokio::sync::Semaphore,
    /// The only part that moves files.
    pub engine: Arc<crate::safe::Engine>,
}

pub type Shared = State<Arc<App>>;

#[derive(rust_embed::Embed)]
#[folder = "web/dist"]
struct Pages;

const COOKIE: &str = "tidydrive";

pub struct Problem(StatusCode, String);

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
impl From<anyhow::Error> for Problem {
    fn from(e: anyhow::Error) -> Self {
        // The details go to the log only; none of our errors holds a path of the tree.
        tracing::error!(problem = %e, "request failed");
        Problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong. The log has details.".into(),
        )
    }
}
impl From<rusqlite::Error> for Problem {
    fn from(e: rusqlite::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}

pub fn problem(code: StatusCode, text: &str) -> Problem {
    Problem(code, text.into())
}

pub type Answer = Result<Json<Value>, Problem>;

/// Runs index work off the async threads, on its own connection.
pub async fn with_db<T: Send + 'static>(
    app: &Arc<App>,
    work: impl FnOnce(&Connection, &App) -> Result<T, Problem> + Send + 'static,
) -> Result<T, Problem> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let conn = db::open(&app.config.db_path())?;
        work(&conn, &app)
    })
    .await
    .map_err(|_| problem(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong."))?
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/login", post(login))
        .route("/api/invite/name", post(invite_name))
        .route("/api/invite/use", post(invite_use))
        .route("/api/logout", post(logout))
        .route("/api/progress", get(progress))
        .route("/api/home", get(home))
        .route("/api/findings", get(findings))
        .route("/api/finding/{id}", get(finding))
        .route("/api/protected", get(protected))
        .route("/api/protect", post(protect))
        .route("/api/protect/{id}/remove", post(unprotect))
        .route("/api/protect/folders/{group}/{item}", get(protect_folders))
        .merge(crate::web_plan::routes())
        .merge(crate::web_panels::routes())
        .merge(crate::web_folders::routes())
        .merge(crate::web_people::routes())
        .merge(crate::web_copy::routes())
        .merge(crate::web_drives::routes())
        .merge(crate::web_safe::routes())
        .route("/api/spotcheck", get(spot_checks))
        .route("/api/spotcheck/new", post(new_spot_checks))
        .route("/api/spotcheck/{id}/mark", post(mark_spot_check))
        .route("/api/advanced/runs", get(runs))
        .route("/api/advanced/skipped", get(skipped))
        .route("/api/advanced/hashes/{id}", get(hashes))
        .route("/api/scan/start", post(start_scan))
        .route("/api/pause", post(pause))
        .route("/api/resume", post(resume))
        .route("/api/exports", get(exports))
        .route("/api/exports/new", post(new_export))
        .route("/api/exports/{id}/{kind}", get(download_export))
        .fallback(page)
        .layer(DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

pub fn plain_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// The names a browser may call us by. A name that merely points here from elsewhere
/// (DNS rebinding) is refused.
fn host_is_ours(config: &Config, host: &str) -> bool {
    config.bind.iter().any(|addr| {
        host == addr.to_string()
            || (addr.port() == 80 && host == addr.ip().to_string())
            || (addr.ip().is_loopback() && host == format!("localhost:{}", addr.port()))
    }) || config
        .allowed_hosts
        .iter()
        .any(|h| h.eq_ignore_ascii_case(host))
}

fn cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_string())
}

/// Every request passes here first, and every answer gets the safety headers.
async fn guard(
    State(app): Shared,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let api = request.uri().path().starts_with("/api/");
    let mut response = match checked(&app, peer, request, next).await {
        Ok(response) | Err(response) => response,
    };
    let headers = response.headers_mut();
    let mut set = |name: header::HeaderName, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; \
         form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
    );
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::X_FRAME_OPTIONS, "DENY");
    set(header::REFERRER_POLICY, "no-referrer");
    set(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    set(
        header::HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    );
    if api {
        set(header::CACHE_CONTROL, "no-store");
    } else {
        set(header::CACHE_CONTROL, "no-cache");
    }
    response
}

async fn checked(
    app: &Arc<App>,
    peer: SocketAddr,
    request: Request,
    next: Next,
) -> Result<Response, Response> {
    let refuse = |code: StatusCode, text: &str| problem(code, text).into_response();
    let ip = plain_ip(peer.ip());
    if !app.config.allowed_cidrs.iter().any(|net| net.contains(&ip)) {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "This address may not connect.",
        ));
    }
    let path = request.uri().path().to_string();
    if path == "/health" && request.method() == Method::GET {
        return Ok(next.run(request).await);
    }
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !host_is_ours(&app.config, &host) {
        return Err(refuse(
            StatusCode::MISDIRECTED_REQUEST,
            "Unknown server name.",
        ));
    }
    match *request.method() {
        Method::GET => {}
        Method::POST => {
            let origin = request
                .headers()
                .get(header::ORIGIN)
                .and_then(|o| o.to_str().ok());
            let own_origin = origin.is_some_and(|o| {
                o.strip_prefix("http://")
                    .or_else(|| o.strip_prefix("https://"))
                    == Some(host.as_str())
            });
            let own_header = request
                .headers()
                .get("x-tidydrive")
                .is_some_and(|v| v == "1");
            if !own_origin || !own_header {
                return Err(refuse(
                    StatusCode::FORBIDDEN,
                    "The request did not come from these pages.",
                ));
            }
        }
        _ => return Err(refuse(StatusCode::METHOD_NOT_ALLOWED, "Not allowed.")),
    }
    let open = matches!(
        path.as_str(),
        "/login"
            | "/login.js"
            | "/login.css"
            | "/api/login"
            | "/api/invite/name"
            | "/api/invite/use"
    );
    if open {
        return Ok(next.run(request).await);
    }
    let token = cookie(request.headers());
    let touch = path != "/api/progress";
    let who = match token {
        None => None,
        Some(token) => with_db(app, move |conn, app| {
            Ok(
                match auth::session_who(conn, &app.config.login, &token, touch)? {
                    Some(0) => Some((0, None)),
                    Some(id) => auth::person(conn, id)?
                        .map(|(_, folders, role)| (id, Some((role, folders.is_empty())))),
                    None => None,
                },
            )
        })
        .await
        .map_err(IntoResponse::into_response)?,
    };
    if let Some((who, role)) = who {
        let get = request.method() == Method::GET;
        let allowed = match role {
            None => true,
            Some((auth::Role::Family, _)) => crate::web_safe::family_may_use(&path),
            Some((auth::Role::Viewer, everything)) => {
                crate::web_safe::viewer_may_use(&path, get, everything)
            }
        };
        if !allowed {
            let owner = &app.config.safety.owner_name;
            let text = if matches!(role, Some((auth::Role::Viewer, _))) {
                format!("You can look, but not change anything. Ask {owner}.")
            } else {
                format!("This is for {owner} only. Ask {owner}.")
            };
            return Err(refuse(StatusCode::FORBIDDEN, &text));
        }
        let mut request = request;
        request
            .extensions_mut()
            .insert(crate::web_safe::Caller(who));
        request.extensions_mut().insert(match role {
            None => crate::web_safe::Access::Owner,
            Some((auth::Role::Family, _)) => crate::web_safe::Access::Family,
            Some((auth::Role::Viewer, everything)) => {
                crate::web_safe::Access::Viewer { everything }
            }
        });
        Ok(next.run(request).await)
    } else if path.starts_with("/api/") {
        Err(refuse(StatusCode::UNAUTHORIZED, "Please log in."))
    } else {
        Err(Redirect::to("/login").into_response())
    }
}

/// The built-in pages. Any path that is not a file is the app, which shows the right page.
async fn page(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return problem(StatusCode::NOT_FOUND, "No such address.").into_response();
    }
    let name = match path {
        "" => "index.html",
        "login" => "login.html",
        other => other,
    };
    let (name, file) = match Pages::get(name) {
        Some(file) => (name, Some(file)),
        None if name.contains('.') => return StatusCode::NOT_FOUND.into_response(),
        None => ("index.html", Pages::get("index.html")),
    };
    let kind = match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    };
    match file {
        Some(file) => (
            [(header::CONTENT_TYPE, kind)],
            Body::from(file.data.into_owned()),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---- Login ----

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

// ---- Pages' data ----

async fn progress(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        let run = conn
            .query_row(
                "SELECT phase,state,message,bytes_read,bytes_total,started,generation,cursor FROM runs
                  WHERE root_id=?1 ORDER BY id DESC LIMIT 1",
                [app.root_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()?;
        let mut out = json!({
            "state": "never", "phase": null, "userPaused": app.gate.user_paused(),
            "pausedUntil": app.gate.paused_until().map(|t| t.format("%H:%M").to_string()),
            "waiting": app.gate.is_waiting(), "mbPerS": app.gate.mb_per_s(),
            "limitMbPerS": app.gate.rate_now() / 1e6, "incomplete": false,
        });
        if let Some((phase, state, message, bytes, total, started, generation, cursor)) = run {
            let count = |sql: &str| conn.query_row(sql, [generation], |r| r.get::<_, i64>(0));
            let running = state == "running";
            if running {
                out["files"] = json!(count("SELECT count(*) FROM files WHERE generation=?1")?);
                out["folders"] = json!(count("SELECT count(*) FROM dirs WHERE generation=?1")?);
                let left: i64 = conn.query_row("SELECT count(*) FROM queue WHERE seq>?1", [cursor], |r| r.get(0))?;
                out["filesLeft"] = json!(left);
            }
            out["phase"] = json!(phase);
            // Only the newest scan counts: after a failed one the findings may be old.
            out["incomplete"] = json!(state != "done");
            out["state"] = json!(state);
            out["message"] = json!(message);
            out["bytesRead"] = json!(bytes);
            out["bytesTotal"] = json!(total);
            out["started"] = json!(started);
        }
        Ok(Json(out))
    })
    .await
}

async fn home(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        Ok(Json(
            View::new(conn, &app.config.root, app.root_id)?.home()?,
        ))
    })
    .await
}

#[derive(Deserialize)]
struct Filters {
    #[serde(default)]
    kind: String,
    #[serde(default = "one_mb")]
    min: i64,
    #[serde(default)]
    ext: String,
    #[serde(default)]
    prefix: String,
    /// "1" shows the findings that leave-alone rules leave nothing of.
    #[serde(default)]
    left: String,
    #[serde(default)]
    confidence: String,
    #[serde(default)]
    page: i64,
}
fn one_mb() -> i64 {
    1_000_000
}

async fn findings(State(app): Shared, Query(f): Query<Filters>) -> Answer {
    with_db(&app, move |conn, app| {
        Ok(Json(View::new(conn, &app.config.root, app.root_id)?.list(
            &Choice {
                kind: &f.kind,
                min: f.min,
                ext: &f.ext,
                prefix: &f.prefix,
                left_alone: f.left == "1",
                confidence: &f.confidence,
                page: f.page,
            },
        )?))
    })
    .await
}

fn found(value: Option<Value>) -> Answer {
    value.map(Json).ok_or_else(|| {
        problem(
            StatusCode::NOT_FOUND,
            "This finding is no longer in the list.",
        )
    })
}

async fn finding(State(app): Shared, Path(id): Path<i64>) -> Answer {
    with_db(&app, move |conn, app| {
        found(View::new(conn, &app.config.root, app.root_id)?.one(id)?)
    })
    .await
}

async fn hashes(State(app): Shared, Path(id): Path<i64>) -> Answer {
    with_db(&app, move |conn, app| {
        found(View::new(conn, &app.config.root, app.root_id)?.hashes(id)?)
    })
    .await
}

// ---- Protect ----

async fn protected(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| Ok(Json(marks::list(conn, app.root_id)?))).await
}

async fn protect_folders(State(app): Shared, Path((group, item)): Path<(i64, i64)>) -> Answer {
    with_db(&app, move |conn, app| {
        found(View::new(conn, &app.config.root, app.root_id)?.folder_choices(group, item)?)
    })
    .await
}

/// Either a copy in a finding (`group` and `item`, and `up` levels above its folder), or a
/// typed path.
#[derive(Deserialize)]
struct Protect {
    kind: String,
    group: Option<i64>,
    item: Option<i64>,
    #[serde(default)]
    up: usize,
    path: Option<String>,
}

async fn protect(State(app): Shared, Json(p): Json<Protect>) -> Answer {
    with_db(&app, move |conn, app| {
        let kind = MarkKind::from_word(&p.kind)
            .ok_or_else(|| problem(StatusCode::BAD_REQUEST, "There is no such kind of Protect."))?;
        let mut view = View::new(conn, &app.config.root, app.root_id)?;
        let mark = match (p.group, p.item, &p.path) {
            (Some(group), Some(item), None) => view.mark_for_copy(kind, group, item, p.up)?,
            (None, None, Some(path)) => view.mark_for_path(kind, path)?,
            _ => {
                return Err(problem(
                    StatusCode::BAD_REQUEST,
                    "Name a copy in a finding, or a path.",
                ));
            }
        };
        let Some(mark) = mark else {
            return Err(problem(
                StatusCode::NOT_FOUND,
                if p.path.is_some() {
                    "The last scan saw nothing at this path. Capital letters matter."
                } else {
                    "This copy is no longer in the list. Load the page again."
                },
            ));
        };
        if kind == MarkKind::Same && mark.hash.is_none() {
            return Err(problem(
                StatusCode::CONFLICT,
                "The last scan found no other file of this size, so its content was not read. Protect this copy instead.",
            ));
        }
        // There is one login, the admin, and every way here needs it.
        match marks::add(conn, &app.config, app.root_id, &mark, "admin")? {
            Some(settled) => {
                tracing::info!(kind = kind.word(), "Protect mark set");
                Ok(Json(json!({"ok": true, "settled": settled})))
            }
            None => Err(problem(
                StatusCode::CONFLICT,
                "This is already protected in the same way.",
            )),
        }
    })
    .await
}

#[derive(Deserialize)]
struct Unprotect {
    #[serde(default)]
    confirm: bool,
}

async fn unprotect(State(app): Shared, Path(id): Path<i64>, Json(u): Json<Unprotect>) -> Answer {
    with_db(&app, move |conn, app| {
        if !u.confirm {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Removing a Protect mark must be confirmed.",
            ));
        }
        match marks::remove(conn, &app.config, app.root_id, id)? {
            Some(settled) => {
                tracing::info!(id, "Protect mark removed");
                Ok(Json(json!({"ok": true, "settled": settled})))
            }
            None => Err(problem(
                StatusCode::NOT_FOUND,
                "This mark is no longer in the list.",
            )),
        }
    })
    .await
}

async fn spot_checks(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        Ok(Json(
            View::new(conn, &app.config.root, app.root_id)?.spot_checks()?,
        ))
    })
    .await
}

async fn new_spot_checks(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        if scan::unfinished(conn)?.is_some() {
            return Err(problem(
                StatusCode::CONFLICT,
                "Wait until the scan has finished.",
            ));
        }
        View::new(conn, &app.config.root, app.root_id)?.pick_spot_checks()?;
        Ok(Json(json!({"ok": true})))
    })
    .await
}

#[derive(Deserialize)]
struct Mark {
    mark: Option<String>,
}

async fn mark_spot_check(State(app): Shared, Path(id): Path<i64>, Json(m): Json<Mark>) -> Answer {
    with_db(&app, move |conn, app| {
        if !matches!(m.mark.as_deref(), None | Some("ok") | Some("wrong")) {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "The mark must be ok or wrong.",
            ));
        }
        if !View::new(conn, &app.config.root, app.root_id)?
            .mark_spot_check(id, m.mark.as_deref())?
        {
            return Err(problem(
                StatusCode::NOT_FOUND,
                "This check is no longer in the list.",
            ));
        }
        Ok(Json(json!({"ok": true})))
    })
    .await
}

async fn runs(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        Ok(Json(
            View::new(conn, &app.config.root, app.root_id)?.runs()?,
        ))
    })
    .await
}

#[derive(Deserialize)]
struct SkippedFilter {
    #[serde(default)]
    reason: String,
    #[serde(default)]
    page: i64,
}

async fn skipped(State(app): Shared, Query(f): Query<SkippedFilter>) -> Answer {
    with_db(&app, move |conn, app| {
        Ok(Json(
            View::new(conn, &app.config.root, app.root_id)?.skipped(&f.reason, f.page)?,
        ))
    })
    .await
}

// ---- Controls ----

async fn start_scan(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        if scan::unfinished(&tx)?.is_some() {
            return Err(problem(StatusCode::CONFLICT, "A scan is already running."));
        }
        let run = scan::begin(&tx, &app.config)?;
        tx.commit()?;
        app.worker.add(Job::Scan(run));
        Ok(Json(json!({"ok": true})))
    })
    .await
}

async fn set_paused(app: Arc<App>, paused: bool) -> Answer {
    app.gate.set_user_paused(paused);
    with_db(&app, move |conn, _| {
        // Kept, so that a restart does not undo "pause now".
        db::set_setting(conn, "paused", if paused { "1" } else { "0" })?;
        Ok(Json(json!({"ok": true})))
    })
    .await
}

async fn pause(State(app): Shared) -> Answer {
    set_paused(app, true).await
}

async fn resume(State(app): Shared) -> Answer {
    set_paused(app, false).await
}

// ---- Exports ----

async fn exports(State(app): Shared) -> Answer {
    with_db(&app, |conn, _| {
        let now = marks::version(conn)?;
        let rows: Vec<Value> = conn
            .prepare(
                "SELECT id,created,finished,state,done,total,dropped,groups_out,message,shield FROM export_jobs
                  ORDER BY id DESC LIMIT 10",
            )?
            .query_map([], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "created": r.get::<_, i64>(1)?,
                    "outdated": r.get::<_, i64>(9)? != now,
                    "finished": r.get::<_, Option<i64>>(2)?, "state": r.get::<_, String>(3)?,
                    "done": r.get::<_, i64>(4)?, "total": r.get::<_, i64>(5)?,
                    "dropped": r.get::<_, i64>(6)?, "groups": r.get::<_, i64>(7)?,
                    "message": r.get::<_, Option<String>>(8)?,
                }))
            })?
            .collect::<Result<_, _>>()?;
        Ok(Json(json!(rows)))
    })
    .await
}

async fn new_export(State(app): Shared) -> Answer {
    with_db(&app, |conn, app| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let busy: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM export_jobs WHERE state IN ('waiting','running'))",
            [],
            |r| r.get(0),
        )?;
        if busy {
            return Err(problem(
                StatusCode::CONFLICT,
                "An export is already running.",
            ));
        }
        if scan::unfinished(&tx)?.is_some() {
            return Err(problem(
                StatusCode::CONFLICT,
                "Wait until the scan has finished.",
            ));
        }
        tx.execute(
            "INSERT INTO export_jobs(created,state) VALUES(?1,'waiting')",
            [db::now()],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        app.worker.add(Job::Export(id));
        Ok(Json(json!({"ok": true, "id": id})))
    })
    .await
}

/// Sends one of our own export files; the names are fixed, so nothing else can be asked for.
async fn download_export(
    State(app): Shared,
    Path((id, kind)): Path<(i64, String)>,
) -> Result<Response, Problem> {
    let (csv, json) = export::paths_of(&app.config.export_dir(), id);
    let (path, content) = match kind.as_str() {
        "csv" => (csv, "text/csv; charset=utf-8"),
        "json" => (json, "application/json"),
        _ => return Err(problem(StatusCode::NOT_FOUND, "No such file.")),
    };
    let data = with_db(&app, move |conn, _| {
        let made: Option<i64> = conn
            .query_row(
                "SELECT shield FROM export_jobs WHERE id=?1 AND state='done'",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(made) = made else {
            return Err(problem(StatusCode::NOT_FOUND, "No such export."));
        };
        if made != marks::version(conn)? {
            // It may list something as extra that must stay now.
            return Err(problem(
                StatusCode::GONE,
                "Something was protected after this export. Please make a new one.",
            ));
        }
        std::fs::read(path).map_err(|_| problem(StatusCode::NOT_FOUND, "No such export."))
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, content.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"tidydrive-export-{id}.{kind}\""),
            ),
        ],
        data,
    )
        .into_response())
}
