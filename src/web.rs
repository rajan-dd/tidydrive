//! The web server: who may connect, login, the JSON for the pages, and the built-in pages.
//! Only one route serves anything out of a place: preview and download (`web_files.rs`,
//! `view.rs`), with its own strict headers.

use crate::config::Config;
use crate::findings::{Choice, View};
use crate::gate::Gate;
use crate::shield::MarkKind;
use crate::web_safe::Access;
use crate::worker::{Job, Worker};
use crate::{auth, db, export, marks, scan};
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, Path, Query, Request, State};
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
    /// The file streams of preview and download that are open now.
    pub streams: Arc<crate::view::Streams>,
    /// The zip downloads asked for and not fetched yet (group 3 T5).
    pub zips: crate::web_zip::Tickets,
}

pub type Shared = State<Arc<App>>;

#[derive(rust_embed::Embed)]
#[folder = "web/dist"]
struct Pages;

pub(crate) const COOKIE: &str = "tidydrive";

pub struct Problem(StatusCode, String);

impl Problem {
    /// What it says to the person.
    pub(crate) fn words(self) -> String {
        self.1
    }
}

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
        if app.engine.marks_behind(&conn)? {
            scan::owed::off_here(&conn)?;
        }
        work(&conn, &app)
    })
    .await
    .map_err(|_| problem(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong."))?
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(crate::web_login::routes())
        .route("/api/progress", get(progress))
        .route("/api/home", get(home))
        .route("/api/findings", get(findings))
        .route("/api/finding/{id}", get(finding))
        .route("/api/protected", get(protected))
        .route("/api/protect", post(protect))
        .route("/api/protect/{id}/remove", post(unprotect))
        .route("/api/protect/folders/{group}/{item}", get(protect_folders))
        .route("/api/protect/on/{kind}/{id}", get(protect_on))
        .merge(crate::web_plan::routes())
        .merge(crate::web_panels::routes())
        .merge(crate::web_folders::routes())
        .merge(crate::web_immich::routes())
        .merge(crate::web_linked::routes())
        .merge(crate::web_people::routes())
        .merge(crate::web_copy::routes())
        .merge(crate::web_drives::routes())
        .merge(crate::web_earlier::routes())
        .merge(crate::web_shares::routes())
        .merge(crate::web_files::routes())
        .merge(crate::web_ops::routes())
        .merge(crate::web_upload::routes())
        .merge(crate::web_zip::routes())
        .merge(crate::web_safe::routes())
        .route("/api/spotcheck", get(spot_checks))
        .route("/api/spotcheck/new", post(new_spot_checks))
        .route("/api/spotcheck/{id}/mark", post(mark_spot_check))
        .route("/api/advanced/runs", get(runs))
        .route("/api/advanced/skipped", get(skipped))
        .route("/api/advanced/hashes/{id}", get(hashes))
        .route("/api/scan/start", post(start_scan))
        .route("/api/scan/nightly", post(set_nightly))
        .route("/api/scan/quiet", post(set_quiet))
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

pub(crate) fn cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_string())
}

/// The policy of the pages themselves. Media and frames may come only from this server: the
/// preview of a file (`/api/view`).
pub const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
     media-src 'self'; frame-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; \
     frame-ancestors 'none'";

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
    // A header the handler set itself stays (the view route sends a file with its own); every
    // other answer gets the strict ones.
    let mut set = |name: header::HeaderName, value: &'static str| {
        headers
            .entry(name)
            .or_insert_with(|| HeaderValue::from_static(value));
    };
    set(header::CONTENT_SECURITY_POLICY, PAGE_POLICY);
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
        let access = match role {
            None => crate::web_safe::Access::Owner,
            Some((auth::Role::Family, _)) => crate::web_safe::Access::Family,
            Some((auth::Role::Viewer, everything)) => {
                crate::web_safe::Access::Viewer { everything }
            }
        };
        let allowed = match role {
            None => true,
            Some((auth::Role::Family, _)) => crate::web_safe::family_may_use(&path),
            Some((auth::Role::Viewer, everything)) => {
                crate::web_safe::viewer_may_use(&path, get, everything)
            }
        } && crate::places::query_allows(access, &path, request.uri().query());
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
        request.extensions_mut().insert(access);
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

// ---- Pages' data ----

async fn progress(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, app| {
        let run = conn
            .query_row(
                "SELECT phase,state,message,bytes_read,bytes_total,started,generation,cursor,scope IS NOT NULL FROM runs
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
                        r.get::<_, bool>(8)?,
                    ))
                },
            )
            .optional()?;
        let window = |(from, to): crate::quiet::Window| json!({"from": from.format("%H:%M").to_string(), "to": to.format("%H:%M").to_string()});
        let mut out = json!({
            "state": "never", "phase": null, "userPaused": app.gate.user_paused(),
            "pausedUntil": app.gate.paused_until().map(|t| t.format("%H:%M").to_string()),
            "waiting": app.gate.is_waiting(), "mbPerS": app.gate.mb_per_s(),
            "limitMbPerS": app.gate.rate_now() / 1e6, "incomplete": false,
            "late": scan::owed::marks_late(conn)?,
            "checking": app.engine.checking.load(std::sync::atomic::Ordering::SeqCst),
            "nightly": scan::owed::nightly(conn)?.map(|t| t.format("%H:%M").to_string()),
            "nightlyKept": scan::owed::nightly_kept(conn)?.format("%H:%M").to_string(),
            "quiet": crate::quiet::window(conn, &app.config)?.map(window),
            "quietKept": window(crate::quiet::kept(conn, &app.config)?),
            "from": rests_on(conn)?,
        });
        if let Some((phase, state, message, bytes, total, started, generation, cursor, some)) = run
        {
            // A scan of some folders only (a merge's): the counts below are then of the whole
            // index at once, so the page does not show them.
            out["some"] = json!(some);
            let count = |sql: &str| conn.query_row(sql, [generation], |r| r.get::<_, i64>(0));
            let running = state == "running";
            // The figures are of the whole Archive, so they are the owner's; anyone else is told
            // only that a scan runs and in which step it is.
            let owner = access == Access::Owner;
            if running && owner {
                out["files"] = json!(count("SELECT count(*) FROM files WHERE generation=?1")?);
                out["folders"] = json!(count("SELECT count(*) FROM dirs WHERE generation=?1")?);
                let left: i64 = conn.query_row("SELECT count(*) FROM queue WHERE seq>?1", [cursor], |r| r.get(0))?;
                out["filesLeft"] = json!(left);
            }
            out["phase"] = json!(phase);
            // Only the newest scan counts: after a failed one the findings may be old.
            // While a scan runs they are the ones of the scan before it.
            out["incomplete"] = json!(match state.as_str() {
                "done" => false,
                "running" => !conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE state='done')",
                    [],
                    |r| r.get::<_, bool>(0),
                )?,
                _ => true,
            });
            out["state"] = json!(state);
            out["message"] = Value::Null;
            if owner {
                out["message"] = json!(message);
                out["bytesRead"] = json!(bytes);
                out["bytesTotal"] = json!(total);
            }
            out["started"] = json!(started);
        }
        Ok(Json(out))
    })
    .await
}

/// What the findings rest on, for the pages: when, and by a scan or by a pass.
pub(crate) fn rests_on(conn: &rusqlite::Connection) -> anyhow::Result<Value> {
    Ok(match scan::owed::findings_from(conn)? {
        Some((at, by)) => json!({"at": at, "by": by}),
        None => Value::Null,
    })
}

async fn home(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, app| {
        Ok(Json(
            View::new(conn, &app.config.root, app.root_id)?
                .for_reader(access)?
                .home()?,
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

async fn protected(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, app| {
        let view = View::new(conn, &app.config.root, app.root_id)?.for_reader(access)?;
        Ok(Json(marks::list(&view)?))
    })
    .await
}

async fn protect_folders(State(app): Shared, Path((group, item)): Path<(i64, i64)>) -> Answer {
    with_db(&app, move |conn, app| {
        found(View::new(conn, &app.config.root, app.root_id)?.folder_choices(group, item)?)
    })
    .await
}

#[derive(Deserialize)]
struct OnAsk {
    /// "1": also how what each mark covers is now.
    #[serde(default)]
    figures: String,
}

/// The marks on one file or folder, for "Remove protect" where the mark shows.
async fn protect_on(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Path((kind, id)): Path<(String, i64)>,
    Query(ask): Query<OnAsk>,
) -> Answer {
    if access != Access::Owner {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "Only the owner can remove a Protect mark.",
        ));
    }
    with_db(&app, move |conn, app| {
        let folder = match kind.as_str() {
            "folder" => true,
            "file" => false,
            _ => return Err(problem(StatusCode::NOT_FOUND, "No such address.")),
        };
        let mut view = View::new(conn, &app.config.root, app.root_id)?;
        found(marks::on(&mut view, folder, id, ask.figures == "1")?)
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
        let mut out = View::new(conn, &app.config.root, app.root_id)?.spot_checks()?;
        out["from"] = rests_on(conn)?;
        Ok(Json(out))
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

async fn runs(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, app| {
        // Every figure and message of a scan is of the whole Archive, hidden folders too.
        if access != Access::Owner {
            return Err(problem(
                StatusCode::FORBIDDEN,
                &format!(
                    "Only {} sees the list of scans.",
                    app.config.safety.owner_name
                ),
            ));
        }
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

async fn skipped(
    State(app): Shared,
    Extension(access): Extension<Access>,
    Query(f): Query<SkippedFilter>,
) -> Answer {
    with_db(&app, move |conn, app| {
        Ok(Json(
            View::new(conn, &app.config.root, app.root_id)?
                .for_reader(access)?
                .skipped(&f.reason, f.page)?,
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

#[derive(Deserialize)]
struct Nightly {
    /// "HH:MM"; none: off.
    at: Option<String>,
}

/// The owner sets the time of the nightly whole scan, or switches it off.
async fn set_nightly(State(app): Shared, Json(n): Json<Nightly>) -> Answer {
    with_db(&app, move |conn, app| {
        let at = match n.at.as_deref() {
            None => None,
            Some(text) => Some(
                chrono::NaiveTime::parse_from_str(text, "%H:%M")
                    .map_err(|_| problem(StatusCode::BAD_REQUEST, "Give a time like 03:00."))?,
            ),
        };
        scan::owed::set_nightly(conn, at)?;
        let text = match at {
            Some(t) => format!("The nightly scan runs at {}.", t.format("%H:%M")),
            None => "The nightly scan is switched off.".into(),
        };
        app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "setting",
            "",
            &text,
            json!({"nightly": n.at}),
        )?;
        Ok(Json(json!({"ok": true})))
    })
    .await
}

#[derive(Deserialize)]
struct Quiet {
    /// From when to when no scan reads, both "HH:MM"; neither: no pause at night.
    from: Option<String>,
    to: Option<String>,
}

/// The owner sets the nightly pause, or switches it off. It holds at once: a scan that waits in
/// the old one goes on.
async fn set_quiet(State(app): Shared, Json(q): Json<Quiet>) -> Answer {
    with_db(&app, move |conn, app| {
        let bad = |words: &str| problem(StatusCode::BAD_REQUEST, words);
        let time = |text: &str| {
            chrono::NaiveTime::parse_from_str(text, "%H:%M")
                .map_err(|_| bad("Give two times like 00:15 and 07:00."))
        };
        let window = match (q.from.as_deref(), q.to.as_deref()) {
            (None, None) => None,
            (Some(from), Some(to)) => Some((time(from)?, time(to)?)),
            _ => return Err(bad("Give two times like 00:15 and 07:00.")),
        };
        if window.is_some_and(|(from, to)| from == to) {
            return Err(bad(
                "The pause must end at another time than it begins. To have none, switch it off.",
            ));
        }
        // One press at a time: what is kept is what the gate was given last.
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        crate::quiet::set(conn, &app.config, window)?;
        crate::quiet::follow(conn, &app.config, &app.gate)?;
        let text = match window {
            Some((from, to)) => format!(
                "No scan reads at night from {} to {}.",
                from.format("%H:%M"),
                to.format("%H:%M")
            ),
            None => "The nightly pause is switched off.".into(),
        };
        app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "setting",
            "",
            &text,
            json!({"quiet": q.from.zip(q.to)}),
        )?;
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

async fn exports(State(app): Shared, Extension(access): Extension<Access>) -> Answer {
    with_db(&app, move |conn, _| {
        // Their counts are of every finding, hidden ones too, and only the owner may open one.
        if access != Access::Owner {
            return Ok(Json(json!([])));
        }
        let now = marks::version(conn)?;
        let rows: Vec<Value> = conn
            .prepare(
                "SELECT id,created,finished,state,done,total,dropped,groups_out,message,shield,rests_on FROM export_jobs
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
                    "from": serde_json::from_str::<Value>(&r.get::<_, String>(10)?).unwrap_or_default(),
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
            "INSERT INTO export_jobs(created,state,rests_on) VALUES(?1,'waiting',?2)",
            rusqlite::params![db::now(), rests_on(&tx)?.to_string()],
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
