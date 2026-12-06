//! The JSON for the Safe Bin, the Plan's Move button, History and Restore points. Every change
//! goes through the safety engine; nothing here touches the tree itself.

use crate::auth;
use crate::safe::back::Target;
use crate::safe::plan::Ask;
use crate::safe::{Refusal, Who, history, manifest};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Who is logged in: 0 for the owner, or a family member's id.
#[derive(Debug, Clone, Copy)]
pub struct Caller(pub i64);

/// The only addresses a family member may use.
pub fn family_may_use(path: &str) -> bool {
    !path.starts_with("/api/")
        || matches!(
            path,
            "/api/me"
                | "/api/logout"
                | "/api/progress"
                | "/api/safebin"
                | "/api/cleanup/plan"
                | "/api/cleanup/run"
                | "/api/safebin/put-back"
                | "/api/history"
        )
        || path.starts_with("/api/history/kept/")
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/me", get(me))
        .route("/api/safebin", get(safebin))
        .route("/api/safety-line", get(safety_line))
        .route("/api/cleanup/plan", post(make_plan))
        .route("/api/cleanup/run", post(run_plan))
        .route("/api/safebin/put-back", post(put_back))
        .route("/api/safebin/delete-words/{batch}/{n}", get(delete_words))
        .route("/api/safebin/delete-now", post(delete_now))
        .route("/api/history", get(history_page))
        .route("/api/history/kept/{batch}/{n}", get(kept_one))
        .route("/api/restore-points", get(restore_points))
        .route("/api/restore-points/{name}/keep", post(keep_point))
        .route("/api/restore-points/{name}/remove", post(remove_point))
        .route("/api/restore-points/{name}/browse", get(browse_point))
        .route("/api/restore-points/{name}/copy-back", post(copy_back))
}

/// A refusal is a plain answer for the person; anything else is a fault for the log.
pub fn answer(e: anyhow::Error) -> Problem {
    match e.downcast::<Refusal>() {
        Ok(r) if r.not_allowed => problem(StatusCode::FORBIDDEN, &r.text),
        Ok(r) => problem(StatusCode::CONFLICT, &r.text),
        Err(e) => e.into(),
    }
}

pub fn who(conn: &Connection, caller: Caller) -> Result<Who, Problem> {
    if caller.0 == 0 {
        return Ok(Who::Owner);
    }
    match auth::family(conn, caller.0)? {
        Some((name, folders)) => Ok(Who::Family {
            id: caller.0,
            name,
            folders: folders.into_iter().map(String::into_bytes).collect(),
        }),
        None => Err(problem(StatusCode::UNAUTHORIZED, "Please log in.")),
    }
}

async fn me(State(app): Shared, Extension(caller): Extension<Caller>) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        Ok(Json(json!({
            "owner": who.is_owner(),
            "name": who.name(app.engine.owner()),
            "ownerName": app.engine.owner(),
            "folders": match &who { Who::Family { folders, .. } => folders.iter().map(|f| String::from_utf8_lossy(f).into_owned()).collect(), _ => Vec::<String>::new() },
            "snapshots": app.engine.snapshots_required(),
            "retention": manifest::CHOICES,
            "defaultRetention": app.config.safety.default_retention_days,
        })))
    })
    .await
}

#[derive(Deserialize)]
struct Paged {
    #[serde(default)]
    page: i64,
    /// "in_bin": only what is in the Safe Bin now, not what was put back or removed.
    #[serde(default)]
    only: String,
}

async fn safebin(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Paged>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        // The safety line counts on the disk, so only the first page has it.
        let line = if q.page == 0 { Some(app.engine.safety_line().map_err(answer)?) } else { None };
        let per = 200;
        let mut stmt = conn.prepare(
            "SELECT i.batch,i.n,i.kind,i.path,i.size,i.mtime_ns,i.files,i.bytes,i.only_copy,i.retention_days,i.state,
                    i.moved_at,i.purge_after,i.put_back_at,i.put_back_to,i.purged_at,i.held,i.changed_in_bin,i.not_moved_why,
                    b.created,b.by_who,i.keeper
               FROM bin_items i JOIN bin_batches b ON b.id=i.batch
              WHERE i.state IN ('in_bin','put_back','purged') AND (?1='' OR i.state=?1)
              ORDER BY b.created DESC, i.batch, i.n",
        )?;
        let only = if q.only == "in_bin" { "in_bin" } else { "" };
        let mut rows = stmt.query([only])?;
        let mut items = Vec::new();
        let mut skipped = 0;
        let mut total = 0;
        while let Some(r) = rows.next()? {
            let path: Vec<u8> = r.get(3)?;
            if !who.may_touch(&path) {
                continue;
            }
            total += 1;
            if skipped < q.page * per {
                skipped += 1;
                continue;
            }
            if items.len() >= per as usize {
                continue;
            }
            let to: Option<Vec<u8>> = r.get(14)?;
            let keeper: Option<Vec<u8>> = r.get(21)?;
            items.push(json!({
                "batch": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?, "kind": r.get::<_, String>(2)?,
                "path": String::from_utf8_lossy(&path), "size": r.get::<_, i64>(4)?,
                "modified": r.get::<_, i64>(5)? / 1_000_000_000, "files": r.get::<_, i64>(6)?, "bytes": r.get::<_, i64>(7)?,
                "onlyCopy": r.get::<_, bool>(8)?, "retentionDays": r.get::<_, i64>(9)?, "state": r.get::<_, String>(10)?,
                "movedAt": r.get::<_, Option<i64>>(11)?, "purgeAfter": r.get::<_, Option<i64>>(12)?,
                "putBackAt": r.get::<_, Option<i64>>(13)?, "putBackTo": to.map(|t| String::from_utf8_lossy(&t).into_owned()),
                "purgedAt": r.get::<_, Option<i64>>(15)?, "held": r.get::<_, Option<String>>(16)?,
                "changedInBin": r.get::<_, bool>(17)?, "batchCreated": r.get::<_, i64>(19)?, "by": r.get::<_, String>(20)?,
                "keeper": keeper.map(|k| String::from_utf8_lossy(&k).into_owned()),
            }));
        }
        Ok(Json(json!({"line": line, "items": items, "total": total, "page": q.page, "perPage": per})))
    })
    .await
}

async fn safety_line(State(app): Shared) -> Answer {
    with_db(&app, |_, app| {
        Ok(Json(json!(app.engine.safety_line().map_err(answer)?)))
    })
    .await
}

#[derive(Deserialize)]
struct PlanForm {
    ask: Ask,
    days: Option<i64>,
}

async fn make_plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<PlanForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let days = form.days.unwrap_or(app.config.safety.default_retention_days);
        let plan = app.engine.plan(conn, &who, &form.ask, days).map_err(answer)?;
        let items: Vec<Value> = plan
            .body
            .groups
            .iter()
            .flat_map(|g| g.extras.iter().map(move |t| (g, t)))
            .take(100)
            .map(|(g, t)| {
                json!({
                    "group": g.group, "kind": t.kind, "path": String::from_utf8_lossy(&t.path_bytes()),
                    "files": t.files, "bytes": t.bytes, "confidence": g.confidence,
                    "keep": g.keepers.first().map(|k| String::from_utf8_lossy(&k.path_bytes()).into_owned()),
                })
            })
            .collect();
        Ok(Json(json!({
            "id": plan.id, "expires": plan.expires, "text": plan.text,
            "files": plan.body.files, "bytes": plan.body.bytes, "folders": plan.body.folders,
            "groups": plan.body.groups.len(), "retentionDays": plan.body.retention_days,
            "onlyCopy": plan.body.only_copy, "needsDialog": plan.body.needs_dialog, "button": plan.body.button,
            "leftOut": plan.body.left_out.iter().take(50).collect::<Vec<_>>(), "leftOutCount": plan.body.left_out.len(),
            "items": items,
        })))
    })
    .await
}

#[derive(Deserialize)]
struct RunForm {
    plan: String,
    #[serde(default)]
    confirm: String,
}

async fn run_plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<RunForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let out = app
            .engine
            .run(conn, &who, &form.plan, &form.confirm)
            .map_err(answer)?;
        Ok(Json(json!(out)))
    })
    .await
}

#[derive(Deserialize)]
struct PutBackForm {
    batch: String,
    n: Option<u32>,
}

async fn put_back(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<PutBackForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let target = match form.n {
            Some(n) => Target::Item(&form.batch, n),
            None => Target::Batch(&form.batch),
        };
        Ok(Json(json!(
            app.engine.put_back(&who, target).map_err(answer)?
        )))
    })
    .await
}

async fn delete_words(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path((batch, n)): Path<(String, u32)>,
) -> Answer {
    with_db(&app, move |conn, app| {
        if !who(conn, caller)?.is_owner() {
            return Err(problem(
                StatusCode::FORBIDDEN,
                &format!(
                    "Only {} can delete for good. {}",
                    app.engine.owner(),
                    app.engine.ask_owner()
                ),
            ));
        }
        let (words, warning) = app.engine.delete_words(&batch, n).map_err(answer)?;
        Ok(Json(json!({"words": words, "warning": warning})))
    })
    .await
}

#[derive(Deserialize)]
struct DeleteForm {
    batch: String,
    n: u32,
    typed: String,
}

async fn delete_now(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<DeleteForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let text = app
            .engine
            .delete_now(&who, &form.batch, form.n, &form.typed)
            .map_err(answer)?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct HistoryQuery {
    before: Option<i64>,
}

async fn history_page(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Query(q): Query<HistoryQuery>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let name = who.name(app.engine.owner());
        let mut lines = history::page(conn, q.before, 500)?;
        if !who.is_owner() {
            lines.retain(|l| l.who == name);
        }
        lines.truncate(100);
        let check = if who.is_owner() { app.engine.history.read_all().map(|r| r.1.problems).unwrap_or_default() } else { Vec::new() };
        Ok(Json(json!({
            "lines": lines.iter().map(|l| json!({
                "seq": l.seq, "at": l.at, "who": l.who, "kind": l.kind, "batch": l.batch, "text": l.text, "detail": l.detail,
            })).collect::<Vec<_>>(),
            "problems": check,
        })))
    })
    .await
}

async fn kept_one(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path((batch, n)): Path<(String, u32)>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        Ok(Json(json!(
            app.engine.kept_one(conn, &who, &batch, n).map_err(answer)?
        )))
    })
    .await
}

async fn restore_points(State(app): Shared, Extension(caller): Extension<Caller>) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let points = app.engine.restore_points(conn, &who).map_err(answer)?;
        Ok(Json(json!({"on": app.engine.snapshots_required(), "points": points, "keepDays": crate::safe::snap::KEEP_DAYS})))
    })
    .await
}

#[derive(Deserialize)]
struct KeepForm {
    keep: bool,
}

async fn keep_point(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    Json(form): Json<KeepForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        Ok(Json(json!({"ok": true, "text": app.engine.keep_point(conn, &who, &name, form.keep).map_err(answer)?})))
    })
    .await
}

#[derive(Deserialize)]
struct TypedForm {
    typed: String,
}

async fn remove_point(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    Json(form): Json<TypedForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        Ok(Json(json!({"ok": true, "text": app.engine.remove_point(conn, &who, &name, &form.typed).map_err(answer)?})))
    })
    .await
}

#[derive(Deserialize)]
struct BrowseQuery {
    /// Hex of the path's bytes below the restore point; empty for its top.
    #[serde(default)]
    p: String,
}

async fn browse_point(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    Query(q): Query<BrowseQuery>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let rel = hex::decode(&q.p)
            .map_err(|_| problem(StatusCode::BAD_REQUEST, "That is not a path."))?;
        let entries = app.engine.browse_point(&who, &name, &rel).map_err(answer)?;
        Ok(Json(json!({"entries": entries})))
    })
    .await
}

#[derive(Deserialize)]
struct CopyForm {
    /// Hex of the file's path below the restore point.
    p: String,
}

async fn copy_back(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    Json(form): Json<CopyForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let rel = hex::decode(&form.p).map_err(|_| problem(StatusCode::BAD_REQUEST, "That is not a path."))?;
        Ok(Json(json!({"ok": true, "text": app.engine.copy_back(conn, &who, &name, &rel).map_err(answer)?})))
    })
    .await
}
