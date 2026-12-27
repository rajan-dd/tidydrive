//! The routes of places: the list of places, a folder of a drive or the Safe Bin read live, the
//! folders of one for a tree, and preview and download of a file. Each one checks the person on
//! what it opens (`places::resolve`); the middleware's role check (`places::query_allows`) is a
//! second wall in front of it. Nothing here changes anything.

use crate::access::seen;
use crate::places::{self, Ctx, ListAsk, Need, Order, Ref, Thing};
use crate::view::{self, Range, Shown};
use crate::web::{App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer};
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/places", get(all))
        .route("/api/place/list", get(list))
        .route("/api/place/tree", get(tree))
        .route("/api/view", get(view_file))
}

async fn all(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Result<Json<Value>, Problem> {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        crate::web_shares::write_events(conn, app);
        Ok(Json(places::all(&cx).map_err(answer)?))
    })
    .await
}

/// The parts of a request that name a thing.
#[derive(Deserialize)]
struct Named {
    place: String,
    id: Option<String>,
    rel: Option<String>,
    batch: Option<String>,
    /// A number, read by hand: a flattened query gives every value as text.
    n: Option<String>,
}

impl Named {
    fn to_ref(&self) -> Result<Ref, Problem> {
        let n = match &self.n {
            None => None,
            Some(n) => Some(n.parse::<u32>().map_err(|_| {
                problem(StatusCode::BAD_REQUEST, "There is no such Safe Bin item.")
            })?),
        };
        Ref::from_parts(
            &self.place,
            self.id.as_deref(),
            self.rel.as_deref(),
            self.batch.as_deref(),
            n,
        )
        .map_err(|r| problem(StatusCode::BAD_REQUEST, &r.text))
    }
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(flatten)]
    named: Named,
    // Numbers as text, read by hand (see `Named::n`).
    #[serde(default)]
    offset: String,
    #[serde(default)]
    limit: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    sort: String,
    #[serde(default)]
    desc: String,
}

fn number(text: &str, empty: usize) -> Result<usize, Problem> {
    if text.is_empty() {
        return Ok(empty);
    }
    text.parse()
        .map_err(|_| problem(StatusCode::BAD_REQUEST, "That is not a number."))
}

async fn list(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, Problem> {
    with_db(&app, move |conn, app| {
        let r = q.named.to_ref()?;
        let order = Order::parse(&q.sort, &q.desc)
            .map_err(|r| problem(StatusCode::BAD_REQUEST, &r.text))?;
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        let ask = ListAsk {
            offset: number(&q.offset, 0)?,
            limit: number(&q.limit, 60)?,
            name: q.name.trim().to_lowercase(),
            order,
        };
        Ok(Json(places::list(&cx, &r, &ask).map_err(answer)?))
    })
    .await
}

async fn tree(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Query(q): Query<Named>,
) -> Result<Json<Value>, Problem> {
    with_db(&app, move |conn, app| {
        let r = q.to_ref()?;
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        Ok(Json(places::tree(&cx, &r).map_err(answer)?))
    })
    .await
}

#[derive(Deserialize)]
struct ViewQuery {
    #[serde(flatten)]
    named: Named,
    /// "1": send it as an attachment, whatever it is.
    #[serde(default)]
    download: String,
    /// "1": only say what the file is and how it can be shown, as JSON.
    #[serde(default)]
    what: String,
}

/// A file found, opened and checked, ready to be sent.
/// A file let go without being streamed: a share's is closed on a plain thread of its own,
/// never on one of the server's async workers, as its close waits on the share's computer
/// (ruling BT.2.9; planning CD.1). The file's slot goes with it.
fn let_go(on_share: bool, ready: Ready) {
    if !on_share {
        drop(ready);
        return;
    }
    // If no thread can be had the file is let go here: as before, never worse.
    let _ = std::thread::Builder::new()
        .name("share-let-go".into())
        .spawn(move || drop(ready));
}

struct Ready {
    /// Declared before `slot`, so it is closed first when both are let go.
    file: crate::fsread::View,
    /// The stream's slot travels with the file: wherever the file is let go, on any path, the
    /// slot goes with it, never before it (safety and security R3-1 of 2a).
    slot: view::Slot,
    name: Vec<u8>,
    shown: Option<(Shown, &'static str)>,
}

const CHANGED: &str = "This file has changed. It shows again after the next scan.";

/// Every answer of the view route, refusals and the `what=1` JSON included, carries the file
/// headers: it can run nothing, is sandboxed, is never cached and is for this site only.
async fn view_file(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    Query(q): Query<ViewQuery>,
) -> Response {
    let mut response = match view_answer(app, caller, access, headers, q).await {
        Ok(r) => r,
        Err(p) => p.into_response(),
    };
    let h = response.headers_mut();
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, policy()),
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
        (
            header::HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
        (header::CACHE_CONTROL, "private, no-store"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn view_answer(
    app: Arc<App>,
    caller: Caller,
    access: Access,
    headers: HeaderMap,
    q: ViewQuery,
) -> Result<Response, Problem> {
    let r = q.named.to_ref()?;
    // The stream's slot is taken before anything is opened, so a file is never open without
    // being counted (an Eject waits for the count), and it goes back on every path by drop.
    let drive = r.place().stream_key();
    let on_share = matches!(r.place(), places::Place::Share(_));
    if let Some(key) = drive.as_deref()
        && app.streams.closing(key)
    {
        return Err(problem(
            StatusCode::CONFLICT,
            if on_share {
                "This share is being disconnected. Try again when it is connected."
            } else {
                "This drive is being ejected or made read-only. Try again when it is back."
            },
        ));
    }
    let session = crate::web::cookie(&headers).unwrap_or_default();
    let session = blake3::hash(session.as_bytes()).to_hex().to_string();
    let Some(slot) = app
        .streams
        .take(access == Access::Owner, &session, drive.as_deref())
    else {
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many files are being shown or downloaded at once. Try again in a moment.",
        ));
    };
    let ready = with_db(&app, move |conn, app| {
        // The slot lives in here from now on: dropped after the file on every early return
        // (locals go in reverse order), or handed out with it in `Ready`.
        let slot = slot;
        // The role check for View is the middleware's (`places::query_allows`), and `resolve`
        // checks the person again on what it opens (design review F8: a third check here
        // could never be reached).
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        let open = places::resolve(&cx, &r, Need::See).map_err(answer)?;
        let Thing::File(file) = open.thing else {
            return Err(problem(
                StatusCode::CONFLICT,
                "A folder cannot be shown or downloaded.",
            ));
        };
        if let Some((size, mtime, ino)) = open.indexed {
            let f = file.facts;
            if (f.size, f.mtime_ns, f.ino) != (size, mtime, ino) {
                return Err(problem(StatusCode::CONFLICT, CHANGED));
            }
        }
        let name = open
            .path
            .rsplit(|b| *b == b'/')
            .next()
            .unwrap_or(b"")
            .to_vec();
        let mut head = vec![0u8; 8192];
        let got = file.read_at(0, &mut head).map_err(|e| match &open.place {
            places::Place::Share(key) => answer(places::share_words(
                &crate::shares::find(conn, &app.config, key)
                    .map(|s| s.name)
                    .unwrap_or_else(|_| "The share".into()),
                anyhow::Error::new(e),
            )),
            _ => answer(anyhow::Error::new(e).context("cannot read the start of a file")),
        })?;
        head.truncate(got);
        Ok((
            Ready {
                shown: view::kind_of(&name, &head),
                file,
                slot,
                name,
            },
            q.download == "1",
            q.what == "1",
        ))
    })
    .await?;
    let (ready, download, what) = ready;
    let size = ready.file.facts.size.max(0) as u64;
    if what {
        let answer = Json(json!({
            "kind": ready.shown.map(|s| s.0.word()), "type": ready.shown.map(|s| s.1),
            "name": String::from_utf8_lossy(&ready.name), "size": size,
            "modified": ready.file.facts.mtime_ns.div_euclid(1_000_000_000),
            "note": ready.file.preview_note(),
        }))
        .into_response();
        let_go(on_share, ready);
        return Ok(answer);
    }
    if download && ready.file.refused_before() {
        let_go(on_share, ready);
        return Err(problem(
            StatusCode::CONFLICT,
            crate::online::PART_SHARE_WORDS,
        ));
    }
    if !download && ready.shown.is_none() {
        let_go(on_share, ready);
        return Err(problem(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "There is no preview for this kind of file. Download it to open it.",
        ));
    }
    let text = !download && matches!(ready.shown, Some((Shown::Text, _)));
    // A download from a share always goes whole: only then can it be told that a part of the file
    // is missing (`view::pump`), and a browser cannot put the rest behind a failed one.
    let whole = text || (download && on_share);
    let range = if whole {
        Range::Whole
    } else {
        view::parse_range(
            headers.get(header::RANGE).and_then(|v| v.to_str().ok()),
            size,
        )
    };
    let (status, from, len) = match range {
        Range::Whole if text => (StatusCode::OK, 0, size.min(view::MOST_TEXT)),
        Range::Whole => (StatusCode::OK, 0, size),
        Range::Part(a, b) => (StatusCode::PARTIAL_CONTENT, a, b - a + 1),
        Range::Unsatisfiable => {
            let_go(on_share, ready);
            let mut r = problem(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "That part of the file does not exist.",
            )
            .into_response();
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
                r.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return Ok(r);
        }
    };
    let (send, receive) = tokio::sync::mpsc::channel(2);
    let (file, slot) = (ready.file, ready.slot);
    if on_share {
        // A share's blocks are read on threads of their own within their limit; the pump that
        // waits for them is a plain thread too, never tokio's blocking pool (ruling BT.2.9).
        let _ = std::thread::Builder::new()
            .name("share-view".into())
            .spawn(move || view::pump(file, from, len, slot, send));
    } else {
        tokio::task::spawn_blocking(move || view::pump(file, from, len, slot, send));
    }
    let mut response = Response::new(Body::from_stream(Chunks(receive)));
    *response.status_mut() = status;
    let h = response.headers_mut();
    let mime = match ready.shown {
        Some((_, mime)) if !download => mime,
        _ => "application/octet-stream",
    };
    let mut set = |name: header::HeaderName, value: String| {
        if let Ok(v) = HeaderValue::from_str(&value) {
            h.insert(name, v);
        }
    };
    set(header::CONTENT_TYPE, mime.into());
    set(header::CONTENT_LENGTH, len.to_string());
    set(
        header::CONTENT_DISPOSITION,
        view::disposition(!download, &ready.name),
    );
    if !whole {
        set(header::ACCEPT_RANGES, "bytes".into());
    }
    if status == StatusCode::PARTIAL_CONTENT {
        set(
            header::CONTENT_RANGE,
            format!("bytes {from}-{}/{size}", from + len - 1),
        );
    }
    Ok(response)
}

/// The page policy of a file answer: it can run nothing, and it is sandboxed. A PDF too:
/// Chromium's PDF viewer draws it in a sandboxed frame (checked in Chromium 158, stage 2a notes),
/// so the handover's fallback of dropping `sandbox` for PDF is not needed.
fn policy() -> &'static str {
    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox"
}

/// The blocks of a file as they are read, for the answer's body.
struct Chunks(tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>);

impl futures_core::Stream for Chunks {
    type Item = Result<Vec<u8>, std::io::Error>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}
