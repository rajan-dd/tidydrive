//! The JSON for the Safe Bin, the Plan's Move button, History and Restore points. Every change
//! goes through the safety engine; nothing here touches the tree itself.

use crate::safe::back::Target;
use crate::safe::plan::Ask;
use crate::safe::{Refusal, Who, history, manifest};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Who is logged in: 0 for the owner, or a family member's id.
#[derive(Debug, Clone, Copy)]
pub struct Caller(pub i64);

/// What the person logged in may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Owner,
    Family,
    /// Looks only. `everything`: the whole tree, not only some folders.
    Viewer {
        everything: bool,
    },
}

/// What a person may do as the People list says it now; None when they are not on it any more.
pub fn access_now(conn: &Connection, caller: Caller) -> anyhow::Result<Option<Access>> {
    if caller.0 == 0 {
        return Ok(Some(Access::Owner));
    }
    Ok(
        crate::auth::person(conn, caller.0)?.map(|(_, folders, role)| match role {
            crate::auth::Role::Family => Access::Family,
            crate::auth::Role::Viewer => Access::Viewer {
                everything: folders.is_empty(),
            },
        }),
    )
}

/// The only addresses a family member may use.
pub fn family_may_use(path: &str) -> bool {
    !path.starts_with("/api/")
        || matches!(
            path,
            "/api/me"
                | "/api/logout"
                | "/api/progress"
                | "/api/safety-line"
                | "/api/safebin"
                | "/api/cleanup/plan"
                | "/api/cleanup/run"
                | "/api/safebin/put-back"
                | "/api/history"
                | "/api/main/preview"
                | "/api/main/set"
                // What is ticked, counted inside their own view (`View::selection`).
                | "/api/selection"
                // Labels by the one path of every label, under today's rule of who decides
                // (handover 12 section Y, corrected): family in their own folders.
                | "/api/homes/set"
                // The folders that share files with one: what they are shown, no more (backlog 17).
                | "/api/folders/linked"
                | "/api/copy/plan"
                | "/api/copy/run"
                | "/api/copy/jobs"
                | "/api/copy/mains"
                | "/api/copy/undo"
                | "/api/copy/stop"
                | "/api/copy/queue"
                | "/api/notes"
                | "/api/notes/answer"
                | "/api/drives"
                | "/api/drives/scan"
                | "/api/drives/stop"
                | "/api/drives/plan"
                | "/api/drives/copy"
                | "/api/drives/inside"
                | "/api/drives/eject"
                | "/api/drives/reconnect"
                // Places (12 G: family may look at drives too); the role check per place is
                // `places::query_allows`.
                | "/api/places"
                | "/api/place/list"
                | "/api/place/tree"
                | "/api/view"
                // The zip of what a person chose (group 3 T5): what they are shown, no more.
                | "/api/zip"
                // The file actions (T10, 03 section 10), one by one: in their own folders only,
                // asked of every thing by the engine (`Seen::may_change`, `may_write_into`).
                | "/api/files/plan"
                | "/api/files/upload"
                | "/api/files/run"
                | "/api/files/undo"
                | "/api/files/jobs"
                | "/api/files/jobs/stop"
        )
        || path.starts_with("/api/history/kept/")
        || path.starts_with("/api/tree/")
        || path.starts_with("/api/copy/jobs/")
        || path.starts_with("/api/drives/copy/")
        || path.starts_with("/api/zip/")
        || path.starts_with("/api/files/jobs/")
}

/// A viewer looks and changes nothing: only reading, and never a download of a list or a look
/// into a restore point. A viewer with some folders sees what a family member sees, no more.
pub fn viewer_may_use(path: &str, get: bool, everything: bool) -> bool {
    if path == "/api/logout"
        || path == "/api/main/preview"
        // What is ticked: it only counts, inside the viewer's own view.
        || path == "/api/selection"
        // Asking for a zip changes nothing: it only counts what the viewer may see (T5).
        || path == "/api/zip"
    {
        return true;
    }
    if !get {
        return false;
    }
    // The queue of copies and merges, and its Stop, are for those who may start them (16 D).
    if path == "/api/copy/queue" || path == "/api/copy/stop" {
        return false;
    }
    // The routes of places, on purpose: what a viewer may use of them (the Archive, the Safe
    // Bin's list; never a drive) is decided by `places::query_allows` for every role.
    if crate::places::ROUTES.contains(&path) {
        return true;
    }
    // The file actions change things: never a viewer's, whatever the method.
    if path.starts_with("/api/files/") {
        return false;
    }
    // Of the drives, a viewer sees the list only.
    if path.starts_with("/api/drives/") {
        return false;
    }
    if path.starts_with("/api/exports/")
        || path.contains("/browse")
        || path.starts_with("/api/people")
    {
        return false;
    }
    // The Immich list and its settings are the owner's (T15; planning's MUST on the plan):
    // without this a viewer of everything would GET the settings.
    if path.starts_with("/api/immich/") {
        return false;
    }
    // The shares are the owner's to add and connect: a route added there later that forgets to
    // ask is no viewer's either (group 4, security NIT 1).
    if path.starts_with("/api/shares/") {
        return false;
    }
    everything || family_may_use(path)
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/me", get(me))
        .route("/api/safebin", get(safebin))
        .route("/api/safety-line", get(safety_line))
        // A delete names up to 10,000 things: the body limit of /api/files/plan (04 E).
        .route(
            "/api/cleanup/plan",
            post(make_plan).layer(axum::extract::DefaultBodyLimit::max(
                crate::safe::ops::plan::MOST_BODY,
            )),
        )
        .route("/api/cleanup/run", post(run_plan))
        .route("/api/safebin/put-back", post(put_back))
        .route("/api/safebin/delete-words/{batch}/{n}", get(delete_words))
        .route("/api/safebin/delete-now", post(delete_now))
        // For a drive's Safe Bin a page must say what it showed. These have addresses of their
        // own, so that a program from before them does nothing for a newer page left open (it
        // answers "No such address"); the old address of Empty only refuses.
        .route("/api/safebin/delete-shown", post(delete_shown))
        .route("/api/safebin/empty", post(old_empty))
        // Empty names every batch the page showed: far more than one folder of a drive holds.
        .route(
            "/api/safebin/empty-shown",
            post(empty_drive_bin).layer(axum::extract::DefaultBodyLimit::max(16 << 20)),
        )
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
    match Who::family(conn, caller.0)? {
        Some(who) => Ok(who),
        None => Err(problem(StatusCode::UNAUTHORIZED, "Please log in.")),
    }
}

async fn me(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        Ok(Json(json!({
            "owner": who.is_owner(),
            "role": match access { Access::Owner => "owner", Access::Family => "family", Access::Viewer { .. } => "viewer" },
            "everything": matches!(access, Access::Owner | Access::Viewer { everything: true }),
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
    Extension(access): Extension<Access>,
    Query(q): Query<Paged>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::web_folders::seen(conn, caller, access)?;
        let who = &seen.who;
        // The safety line counts on the disk, so only the first page has it.
        let line = if q.page == 0 { Some(line_of(app, &seen)?) } else { None };
        let per = 200;
        let mut stmt = conn.prepare(
            "SELECT i.batch,i.n,i.kind,i.path,i.size,i.mtime_ns,i.files,i.bytes,i.only_copy,i.retention_days,i.state,
                    i.moved_at,i.purge_after,i.put_back_at,i.put_back_to,i.purged_at,i.held,i.changed_in_bin,i.not_moved_why,
                    b.created,b.by_who,i.keeper
               FROM bin_items i JOIN bin_batches b ON b.id=i.batch
              WHERE i.state IN ('in_bin','purging','put_back','purged') AND (?1='' OR i.state=?1)
              ORDER BY b.created DESC, i.batch, i.n",
        )?;
        // After a jump of the clock what is due stays longer: the day shown is the true one.
        let wait = crate::safe::purge::waits_until(conn, app.engine.now()).unwrap_or(0);
        let only = if q.only == "in_bin" { "in_bin" } else { "" };
        let mut rows = stmt.query([only])?;
        let mut items = Vec::new();
        let mut skipped = 0;
        let mut total = 0;
        // For "Put back all of these": how many of each batch wait that this person may put back,
        // on every page of the list, and the highest number among them (sent back as `upTo`).
        let mut waiting: std::collections::HashMap<String, (i64, i64)> = Default::default();
        while let Some(r) = rows.next()? {
            let path: Vec<u8> = r.get(3)?;
            // Ruling 2a-I: rows go by what the person may see (the rule of the line above
            // them); acting goes by `may_touch`, and viewers never act.
            if !seen.sees_binned(&path) {
                continue;
            }
            let can_act = who.may_touch(&path) && !matches!(access, Access::Viewer { .. });
            total += 1;
            if can_act && r.get_ref(10)?.as_str() == Ok("in_bin") {
                let (count, last) = waiting.entry(r.get(0)?).or_insert((0, 0));
                *count += 1;
                *last = r.get::<_, i64>(1)?.max(*last);
            }
            if skipped < q.page * per {
                skipped += 1;
                continue;
            }
            if items.len() >= per as usize {
                continue;
            }
            let to: Option<Vec<u8>> = r.get(14)?;
            let keeper: Option<Vec<u8>> = r.get(21)?;
            let held: Option<String> = r.get(16)?;
            let held = held.map(|h| seen.held_words(&h, keeper.as_deref()).to_string());
            items.push(json!({
                "batch": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?, "kind": r.get::<_, String>(2)?,
                "path": String::from_utf8_lossy(&path), "size": r.get::<_, i64>(4)?,
                "modified": r.get::<_, i64>(5)? / 1_000_000_000, "files": r.get::<_, i64>(6)?, "bytes": r.get::<_, i64>(7)?,
                "onlyCopy": r.get::<_, bool>(8)?, "retentionDays": r.get::<_, i64>(9)?, "state": r.get::<_, String>(10)?,
                "movedAt": r.get::<_, Option<i64>>(11)?, "purgeAfter": r.get::<_, Option<i64>>(12)?.map(|p| p.max(wait)),
                "putBackAt": r.get::<_, Option<i64>>(13)?, "putBackTo": to.map(|t| seen.path_words(&t)),
                "purgedAt": r.get::<_, Option<i64>>(15)?, "held": held,
                "changedInBin": r.get::<_, bool>(17)?, "batchCreated": r.get::<_, i64>(19)?, "by": r.get::<_, String>(20)?,
                "keeper": keeper.map(|k| seen.path_words(&k)),
                "canAct": can_act,
            }));
        }
        // What could not be finished and is tried again: the words name batches and files.
        let waits: Vec<String> = if who.is_owner() && q.page == 0 {
            crate::safe::recover::waiting(conn)?.into_values().collect()
        } else {
            Vec::new()
        };
        // One section per plugged-in drive that has a Safe Bin (T8, brief 18 q), read live
        // from the drive; a drive that is away has none. Viewers see no drive (12 G).
        let drives = if matches!(access, Access::Viewer { .. }) || q.page != 0 {
            Vec::new()
        } else {
            crate::drives::bin::sections(conn, &app.config, who.is_owner())
        };
        let batches: serde_json::Map<String, Value> = items
            .iter()
            .filter_map(|i| i["batch"].as_str())
            .filter_map(|b| waiting.remove_entry(b))
            .map(|(b, (count, last))| (b, json!({"waiting": count, "upTo": last})))
            .collect();
        Ok(Json(json!({"line": line, "items": items, "total": total, "page": q.page, "perPage": per, "batches": batches, "waits": waits, "drives": drives})))
    })
    .await
}

async fn safety_line(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::web_folders::seen(conn, caller, access)?;
        Ok(Json(json!(line_of(app, &seen)?)))
    })
    .await
}

/// Ruling 2a-2 and I: the safety line counts what this person may see, by the one Safe Bin
/// rule (`Seen::sees_binned`), so it always equals the rows below it. Only the owner takes the
/// whole Safe Bin at once: a viewer of everything still does not see hidden prefixes.
pub(crate) fn line_of(
    app: &App,
    seen: &crate::access::Seen,
) -> Result<crate::safe::back::SafetyLine, Problem> {
    let line = if seen.is_owner() {
        app.engine.safety_line()
    } else {
        app.engine
            .safety_line_of(Some(&|p: &[u8]| seen.sees_binned(p)))
    };
    line.map_err(answer)
}

#[derive(Deserialize)]
struct PlanForm {
    ask: Ask,
    days: Option<i64>,
}

async fn make_plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    got: Result<Json<PlanForm>, axum::extract::rejection::JsonRejection>,
) -> Answer {
    // A body too big is said in words (security NIT 2), as /api/files/plan says it.
    let Json(form) = got.map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            problem(StatusCode::BAD_REQUEST, crate::drive_copy::pick::TOO_MANY)
        } else {
            problem(StatusCode::BAD_REQUEST, &e.body_text())
        }
    })?;
    with_db(&app, move |conn, app| {
        let seen = crate::web_folders::seen(conn, caller, access)?;
        let who = &seen.who;
        let days = form
            .days
            .unwrap_or(app.config.safety.default_retention_days);
        // A delete on a drive goes to the drive's own Safe Bin (T8): its own Plan.
        if let Ask::Things {
            things,
            pick,
            listed,
        } = &form.ask
            && crate::safe::ops::drive_delete::names_a_drive(things, pick.as_ref().map(|p| &p.base))
        {
            // What a list showed is of files of the Archive, and nothing on a drive is checked
            // against it (group 4, code 1).
            if !listed.is_empty() {
                return Err(problem(
                    StatusCode::CONFLICT,
                    "This list is of files in the Archive, and something on a drive was chosen with it. Delete the things on the drive by themselves. Nothing was changed.",
                ));
            }
            let plan = app
                .engine
                .drive_delete_plan(conn, who, things, pick.as_ref(), days)
                .map_err(answer)?;
            return Ok(Json(plan));
        }
        let plan = app
            .engine
            .plan(conn, who, &form.ask, days)
            .map_err(answer)?;
        Ok(Json(plan_json(&seen, &plan)))
    })
    .await
}

/// The answer of a delete Plan to the page: its counts, words and notes, and at most the first
/// 100 of its things (`itemsCount` says how many there are), never the whole list.
pub fn plan_json(seen: &crate::access::Seen, plan: &crate::safe::plan::PlanAnswer) -> Value {
    // What has no other copy comes first: it is not left out for the copies that go with it
    // (PAGES-3).
    let (alone, others): (Vec<_>, Vec<_>) = (plan.body.groups.iter())
        .flat_map(|g| g.extras.iter().map(move |t| (g, t)))
        .partition(|(g, t)| g.group == 0 && t.role != crate::safe::plan::SECOND_NAME);
    let items: Vec<Value> = alone
        .into_iter()
        .chain(others)
        .take(100)
        .map(|(g, t)| {
            json!({
                "group": g.group, "kind": t.kind, "path": String::from_utf8_lossy(&t.path_bytes()),
                "files": t.files, "bytes": t.bytes, "confidence": g.confidence,
                "keep": g.keepers.first().map(|k| seen.path_words(&k.path_bytes())), "role": t.role,
            })
        })
        .collect();
    // What of the Plan goes as an only copy, kept until it is deleted by hand (a delete).
    // A second name (F6) is never an only copy.
    let only = plan
        .body
        .groups
        .iter()
        .filter(|g| g.group == 0)
        .flat_map(|g| g.extras.iter())
        .filter(|t| t.role != crate::safe::plan::SECOND_NAME);
    let only_files: i64 = only.clone().map(|t| t.files).sum();
    let only_bytes: i64 = only.clone().map(|t| t.bytes).sum();
    let only_copies = only
        .clone()
        .next()
        .is_some()
        .then(|| json!({"files": only_files, "bytes": only_bytes}));
    json!({
        "id": plan.id, "expires": plan.expires, "text": plan.text, "onlyCopies": only_copies,
        "files": plan.body.files, "bytes": plan.body.bytes, "folders": plan.body.folders,
        "groups": plan.body.groups.len(), "retentionDays": plan.body.retention_days,
        "onlyCopy": plan.body.only_copy, "needsDialog": plan.body.needs_dialog, "button": plan.body.button,
        "typed": plan.body.typed, "typedWhy": plan.body.typed_why, "keptIn": plan.body.kept_in, "ask": plan.body.ask, "notes": plan.body.notes,
        "secondNames": plan.body.groups.iter().flat_map(|g| g.extras.iter()).filter(|t| t.role == crate::safe::plan::SECOND_NAME).count(),
        "folder": plan.body.folder.as_deref().and_then(|h| hex::decode(h).ok()).map(|p| String::from_utf8_lossy(&p).into_owned()),
        "leftOut": plan.body.left_out.iter().take(50).collect::<Vec<_>>(), "leftOutCount": plan.body.left_out.len(),
        "items": items, "itemsCount": plan.body.groups.iter().map(|g| g.extras.len()).sum::<usize>(),
    })
}

#[derive(Deserialize)]
struct RunForm {
    plan: String,
    #[serde(default)]
    confirm: String,
    /// The word MOVE, where the Plan asks for it.
    #[serde(default)]
    typed: String,
}

async fn run_plan(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<RunForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        // A delete on a drive is always a job (T8).
        if form
            .plan
            .starts_with(crate::safe::ops::drive_delete::ID_WORD)
        {
            let (id, text) = app
                .engine
                .drive_delete_press(conn, &who, &form.plan, &form.confirm, &form.typed)
                .map_err(answer)?;
            app.worker.add(crate::worker::Job::Files(id));
            return Ok(Json(json!({"job": id, "text": text})));
        }
        if let Some((_, _, body)) = crate::safe::plan::load(conn, &form.plan)?
            && body.by == who.key()
            && body.typed
            && form.typed.trim() != "MOVE"
        {
            return Err(problem(
                StatusCode::CONFLICT,
                "Type MOVE in capital letters to confirm this Plan.",
            ));
        }
        // A Plan bigger than an instant one runs as a delete job on the worker (T1b-1,
        // planning AO): the answer names the job; Jobs shows its progress and its Stop.
        match app
            .engine
            .press_delete(conn, &who, &form.plan, &form.confirm)
            .map_err(answer)?
        {
            crate::safe::ops::delete_job::Pressed::Ran(out) => Ok(Json(json!(out))),
            crate::safe::ops::delete_job::Pressed::Job { id, text } => {
                app.worker.add(crate::worker::Job::Files(id));
                Ok(Json(json!({"job": id, "text": text})))
            }
        }
    })
    .await
}

#[derive(Deserialize)]
struct PutBackForm {
    batch: String,
    n: Option<u32>,
    /// "bin:<key>" for a drive's Safe Bin (T8); the Archive's when left out.
    #[serde(default)]
    place: Option<String>,
    /// Only what of the batch is at or below this folder (the proof of a folder on Folders).
    dir: Option<i64>,
    /// Only the batch's items up to this number: what the Safe Bin page showed of it.
    #[serde(default, rename = "upTo")]
    up_to: Option<u32>,
    /// Of a drive's Safe Bin: the section's `mark`.
    #[serde(default)]
    mark: Option<String>,
}

async fn put_back(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(form): Json<PutBackForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        if let Some(key) = drive_bin(form.place.as_deref())? {
            let n = form.n.ok_or_else(|| {
                problem(StatusCode::BAD_REQUEST, "Choose one item of the drive's Safe Bin.")
            })?;
            let back = app
                .engine
                .drive_put_back(conn, &who, &key, &form.batch, n, form.mark.as_deref())
                .map_err(answer)?;
            return Ok(Json(json!({"ok": true, "text": back.words})));
        }
        if app.engine.merge_holding(conn, &form.batch)?.is_some() {
            return Err(problem(
                StatusCode::CONFLICT,
                "This came from a merge, and the folder that stayed has its name now. Use Undo merge in History: it renames back first, then puts back.",
            ));
        }
        let folder = match form.dir {
            Some(dir) => {
                let known: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM dirs WHERE id=?1 AND root_id=?2",
                        [dir, app.root_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                // A folder this person is not shown answers as one that is not there.
                let gone = || {
                    problem(
                        StatusCode::NOT_FOUND,
                        "This folder is not in the list any more.",
                    )
                };
                if known.is_none() {
                    return Err(gone());
                }
                let path = crate::db::Paths::default().bytes(conn, dir, None)?;
                // A hidden folder's id gets the same answer as one that is not there (security
                // review of group 2, NIT 8).
                let seen = crate::access::seen(conn, caller, access)?;
                if !seen.may_see(&path) || seen.hidden_for_me(&path) {
                    return Err(gone());
                }
                Some(path)
            }
            None => None,
        };
        let target = match (form.n, &folder) {
            (Some(n), _) => Target::Item(&form.batch, n),
            (None, Some(f)) => Target::Under(&form.batch, f),
            (None, None) => match form.up_to {
                Some(last) => Target::UpTo(&form.batch, last),
                None => Target::Batch(&form.batch),
            },
        };
        Ok(Json(json!(
            app.engine.put_back(&who, target).map_err(answer)?
        )))
    })
    .await
}

#[derive(Deserialize)]
struct PlaceAsk {
    #[serde(default)]
    place: Option<String>,
}

/// The drive's key of a "bin:<key>" place; None for the Archive's Safe Bin. Anything else is
/// refused.
fn drive_bin(place: Option<&str>) -> Result<Option<String>, Problem> {
    match place.map(crate::places::Place::parse) {
        None | Some(Some(crate::places::Place::Bin)) => Ok(None),
        Some(Some(crate::places::Place::DriveBin(key))) => Ok(Some(key)),
        _ => Err(problem(StatusCode::BAD_REQUEST, "That is not a Safe Bin.")),
    }
}

async fn delete_words(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Path((batch, n)): Path<(String, u32)>,
    Query(at): Query<PlaceAsk>,
) -> Answer {
    with_db(&app, move |conn, app| {
        if let Some(key) = drive_bin(at.place.as_deref())? {
            let who = who(conn, caller)?;
            let (words, warning) = app
                .engine
                .drive_delete_words(&who, &key, &batch, n)
                .map_err(answer)?;
            return Ok(Json(json!({"words": words, "warning": warning})));
        }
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
    #[serde(default)]
    place: Option<String>,
    /// Of a drive's Safe Bin: the section's `mark`.
    #[serde(default)]
    mark: Option<String>,
    /// Of a held item there: its row's `heldMark`.
    #[serde(default)]
    held: Option<String>,
}

async fn delete_now(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<DeleteForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        if drive_bin(form.place.as_deref())?.is_some() {
            return Err(old_page(app, &who));
        }
        let text = app
            .engine
            .delete_now(&who, &form.batch, form.n, &form.typed)
            .map_err(answer)?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

/// What a page from before `empty-shown` and `delete-shown` is told; anyone but the owner is
/// refused as before.
fn old_page(app: &App, who: &Who) -> Problem {
    match app.engine.only_owner_on_drives(who) {
        Err(e) => answer(e),
        Ok(()) => problem(
            StatusCode::CONFLICT,
            crate::safe::ops::drive_delete::OLD_PAGE,
        ),
    }
}

async fn old_empty(State(app): Shared, Extension(caller): Extension<Caller>) -> Answer {
    with_db(&app, move |conn, app| {
        Err(old_page(app, &who(conn, caller)?))
    })
    .await
}

/// Delete now of one item of a drive's Safe Bin, on the drive the page showed.
async fn delete_shown(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<DeleteForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let Some(key) = drive_bin(form.place.as_deref())? else {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Only things in a drive's Safe Bin are removed here. Nothing was changed.",
            ));
        };
        let (mark, held) = (form.mark.as_deref(), form.held.as_deref());
        let text = app
            .engine
            .drive_delete_now(
                conn,
                &who,
                &key,
                &form.batch,
                form.n,
                &form.typed,
                mark,
                held,
            )
            .map_err(answer)?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct EmptyForm {
    place: String,
    #[serde(default)]
    typed: String,
    /// The section's `shown` and `mark`, as the page got them. Without them it is refused.
    #[serde(default)]
    shown: Option<Vec<crate::drives::bin::Shown>>,
    #[serde(default)]
    mark: Option<String>,
}

/// "Empty this drive's Safe Bin" (T8, brief 18 q): the owner only, with the words typed; only
/// what the page showed.
async fn empty_drive_bin(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<EmptyForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let who = who(conn, caller)?;
        let Some(key) = drive_bin(Some(&form.place))? else {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Only a drive's Safe Bin is emptied here. Nothing was changed.",
            ));
        };
        let text = app
            .engine
            .drive_empty(
                conn,
                &who,
                &key,
                &form.typed,
                form.shown.as_deref(),
                form.mark.as_deref(),
            )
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
    Extension(access): Extension<Access>,
    Query(q): Query<HistoryQuery>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = crate::access::seen(conn, caller, access)?;
        let who = &seen.who;
        let lines = history::page_of(conn, who, q.before, 100)?;
        let told = crate::safe::told::Told::new(conn, &seen)?;
        let check = if who.is_owner() { app.engine.history.read_all().map(|r| r.1.problems).unwrap_or_default() } else { Vec::new() };
        let mut out = Vec::new();
        let done = crate::safe::ops::undo::undone_map(conn)?;
        let undo = app.engine.undo_states(conn, who, &lines, &done);
        for (l, st) in lines.iter().zip(undo) {
            // A line that names what the person may not see any more says only that.
            if !told.may_read(l)? {
                out.push(json!({
                    "seq": l.seq, "at": l.at, "who": l.who, "kind": l.kind, "batch": "",
                    "text": crate::safe::told::NOT_YOURS_NOW, "detail": {}, "open": false,
                }));
                continue;
            }
            // The facts of a line are the owner's to read: the page needs only a merge's number.
            let detail = if who.is_owner() { l.detail.clone() } else { json!({"job": l.detail["job"]}) };
            let mut row = json!({
                "seq": l.seq, "at": l.at, "who": l.who, "kind": l.kind, "batch": l.batch, "text": l.text, "detail": detail,
                "open": still_open(conn, l)?,
            });
            // Undo of a file action (04 I): whether it can be pressed now, and why not.
            if let Some(st) = st {
                row["undo"] = json!({"seq": l.seq, "can": st.can, "why": st.why});
            }
            out.push(row);
        }
        Ok(Json(json!({
            "lines": out,
            "problems": check,
        })))
    })
    .await
}

/// Whether the button on a History line still has something to do: Put back while anything of
/// the batch waits in the Safe Bin, Undo merge while the merge is not undone.
fn still_open(conn: &Connection, line: &history::Line) -> Result<bool, Problem> {
    match line.kind.as_str() {
        "moved" if !line.batch.is_empty() => Ok(conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM bin_items WHERE batch=?1 AND state=?2)")?
            .query_row(
                rusqlite::params![line.batch, manifest::State::Moved.word()],
                |r| r.get(0),
            )?),
        "merged" => {
            let Some(job) = line.detail.get("job").and_then(Value::as_i64) else {
                return Ok(false);
            };
            let result: Option<String> = rusqlite::OptionalExtension::optional(
                conn.prepare_cached("SELECT result FROM copy_jobs WHERE id=?1")?
                    .query_row([job], |r| r.get(0)),
            )?;
            let result: Value = result
                .and_then(|r| serde_json::from_str(&r).ok())
                .unwrap_or_default();
            if result.get("undone").is_some() {
                return Ok(false);
            }
            // Once nothing of it waits in the Safe Bin any more, there is nothing to undo
            // (MERGE-10), unless an Undo merge brought all of it back and stopped before that was
            // written down; a merge that moved nothing there has only its name to give back.
            let Some(batch) = result.get("batch").and_then(Value::as_str) else {
                return Ok(true);
            };
            Ok(conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM bin_items WHERE batch=?1
                              AND state NOT IN ('planned','not_moved','put_back','purged'))
                         OR NOT EXISTS(SELECT 1 FROM bin_items WHERE batch=?1
                              AND state IN ('put_back','purged'))
                         OR (?2 AND NOT EXISTS(SELECT 1 FROM bin_items WHERE batch=?1
                              AND state='purged'))",
                )?
                .query_row(
                    rusqlite::params![batch, result.get("undoing").is_some()],
                    |r| r.get(0),
                )?)
        }
        _ => Ok(false),
    }
}

async fn kept_one(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path((batch, n)): Path<(String, u32)>,
) -> Answer {
    with_db(&app, move |conn, app| {
        // Ruling I: a viewer looks at Safe Bin rows and acts on none; "Show me the kept one"
        // belongs with Put back. Said as it is, not as "not in your folders", which is untrue for
        // a viewer of everything.
        if matches!(access, Access::Viewer { .. }) {
            return Err(problem(
                StatusCode::FORBIDDEN,
                &format!(
                    "Viewers look at the Safe Bin; opening the kept copy goes with putting back. Ask {}.",
                    app.engine.owner()
                ),
            ));
        }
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
