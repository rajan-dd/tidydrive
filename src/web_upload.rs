//! The upload route (group 3 T5, file 12 BL.2): one request for each file of an upload's Plan.
//!
//! `POST /api/files/upload?job=<id>&n=<index>&size=<bytes>&mtime=<ms>`, the raw file as the
//! body. The file's name and folder come from the stored Plan's entry `n`; the request never
//! names a path. The owner uploads anywhere, family into their own folders (T10), a viewer never:
//! the route is in `family_may_use` and not in `viewer_may_use`, the handler checks the role
//! itself too, and the engine asks the rules for each file, as the person is then.
//! `Content-Length` must be the size the Plan holds for the entry. A body that stands still
//! for 60 seconds is cut and its part-file goes (BL.2 b). An upload request takes one of the
//! view route's stream slots, so the LAN link is not swamped (two per login, four in all).

use crate::safe::ops::upload::{BadRequest, ENDED_MEANWHILE, MOST_FILE, NotThere};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller, answer, who};
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Extension, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub fn routes() -> Router<Arc<App>> {
    Router::new().route(
        "/api/files/upload",
        // The size is the Plan's, checked against Content-Length and on every block.
        post(upload).layer(DefaultBodyLimit::disable()),
    )
}

/// A body that brings nothing for this long is cut (BL.2 b). Test builds may make it short.
fn stall() -> Duration {
    #[cfg(feature = "testing")]
    if let Some(ms) = std::env::var("TIDYDRIVE_UPLOAD_STALL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(60)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadQuery {
    job: i64,
    n: usize,
    size: i64,
    /// The file's modified time in milliseconds (`File.lastModified`), when the page knows it.
    #[serde(default)]
    mtime: Option<i64>,
}

/// The upload's own answers: "not there" (404), a request that does not fit (400); the rest
/// as every action.
fn upload_answer(e: anyhow::Error) -> Problem {
    if let Some(n) = e.downcast_ref::<NotThere>() {
        return problem(StatusCode::NOT_FOUND, &n.0);
    }
    if let Some(b) = e.downcast_ref::<BadRequest>() {
        return problem(StatusCode::BAD_REQUEST, &b.0);
    }
    answer(e)
}

enum Block {
    Bytes(axum::body::Bytes),
    End,
}

async fn upload(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> Answer {
    crate::web_ops::may_act(access, app.engine.owner())?;
    if q.size < 0 || q.size > MOST_FILE {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "A file of an upload may be at most 64 GB.",
        ));
    }
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok());
    if length != Some(q.size) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "The length sent is not the size of the file.",
        ));
    }
    let session = crate::web::cookie(&headers).unwrap_or_default();
    let session = blake3::hash(session.as_bytes()).to_hex().to_string();
    let Some(slot) = app.streams.take(access == Access::Owner, &session, None) else {
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many files are being sent or downloaded at once. The page sends this one again in a moment.",
        ));
    };
    let job = q.job;
    let rec = with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        app.engine
            .upload_begin(conn, &who, q.job, q.n, q.size, q.mtime)
            .map_err(upload_answer)
    })
    .await?;
    // Test builds only: wait here, so a test can end the request between its start and its
    // writer (round 1, MUST 3).
    #[cfg(feature = "testing")]
    if let Some(ms) = std::env::var("TIDYDRIVE_SLOW").ok().and_then(|v| {
        v.strip_prefix("upload_begun:")
            .and_then(|m| m.parse::<u64>().ok())
    }) {
        tokio::time::sleep(Duration::from_millis(ms.min(10_000))).await;
    }
    // Test builds only: the request ends here, as when the browser goes away before the writer
    // starts; what was begun is dropped (round 1, MUST 3).
    #[cfg(feature = "testing")]
    if std::env::var("TIDYDRIVE_SLOW").is_ok_and(|v| v == "upload_abort:1") {
        drop(rec);
        return Err(problem(StatusCode::BAD_REQUEST, "The request ended."));
    }
    // The bytes go to a writer off the async threads, a few blocks in flight at a time.
    let (send, mut take) = tokio::sync::mpsc::channel::<Block>(4);
    let stalled = Arc::new(AtomicBool::new(false));
    let writer = {
        let app = app.clone();
        let stalled = stalled.clone();
        tokio::task::spawn_blocking(move || -> Result<serde_json::Value, Problem> {
            let _slot = slot;
            let conn = crate::db::open(&app.config.db_path())?;
            let mut rec = rec;
            loop {
                match take.blocking_recv() {
                    Some(Block::Bytes(b)) => {
                        if let Err(e) = rec.write(&b) {
                            // The plain words; the disk's own error decides ruling B.
                            let words = e.to_string();
                            let io = e.chain().any(|c| {
                                c.downcast_ref::<rustix::io::Errno>().is_some_and(|x| {
                                    matches!(*x, rustix::io::Errno::IO | rustix::io::Errno::ROFS)
                                })
                            });
                            app.engine.upload_cut_io(&conn, rec, &words, io);
                            return Err(problem(
                                StatusCode::CONFLICT,
                                &format!("The file was not kept: {words}."),
                            ));
                        }
                    }
                    Some(Block::End) => {
                        let name = app
                            .engine
                            .upload_finish_file(&conn, rec)
                            .map_err(upload_answer)?;
                        let ended =
                            crate::safe::ops::load(&conn, job)?.is_some_and(|j| j.state.ended());
                        return Ok(json!({"ok": true, "name": hex::encode(name), "ended": ended}));
                    }
                    None => {
                        let words = if stalled.load(Ordering::SeqCst) {
                            "nothing came for 60 seconds"
                        } else if app.engine.uploads.ending(job) {
                            // Stop, or a right that is gone: not the browser's doing.
                            ENDED_MEANWHILE
                        } else {
                            "the browser stopped sending it"
                        };
                        app.engine.upload_cut(&conn, rec, words);
                        return Err(problem(
                            StatusCode::BAD_REQUEST,
                            &format!("The file was not kept: {words}."),
                        ));
                    }
                }
            }
        })
    };
    let mut stream = body.into_data_stream();
    let stall = stall();
    loop {
        if app.engine.uploads.ending(job) {
            break;
        }
        let next = std::future::poll_fn(|cx| {
            futures_core::Stream::poll_next(std::pin::Pin::new(&mut stream), cx)
        });
        match tokio::time::timeout(stall, next).await {
            Err(_) => {
                stalled.store(true, Ordering::SeqCst);
                break;
            }
            Ok(None) => {
                let _ = send.send(Block::End).await;
                break;
            }
            Ok(Some(Ok(bytes))) => {
                app.engine.upload_seen(job);
                if send.send(Block::Bytes(bytes)).await.is_err() {
                    break;
                }
            }
            Ok(Some(Err(_))) => break,
        }
    }
    drop(send);
    match writer.await {
        Ok(Ok(answer)) => Ok(Json(answer)),
        Ok(Err(p)) => Err(p),
        Err(e) => Err(anyhow::anyhow!("the upload's writer stopped: {e}").into()),
    }
}
