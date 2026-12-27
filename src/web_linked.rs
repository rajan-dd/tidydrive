//! GET /api/folders/linked?dir=<id>: the folders that share files with one folder, for the side
//! panel of the Folders page (`linked.rs` counts them). It only reads.

use crate::linked;
use crate::rollup::Mark;
use crate::safe::Refusal;
use crate::web::{Answer, App, Shared, with_db};
use crate::web_folders::{Ctx, label_rules, no_folder, said, seen};
use crate::web_safe::{Access, Caller};
use axum::extract::{Extension, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/api/folders/linked", get(linked_folders))
}

#[derive(Deserialize)]
struct LinkedAsk {
    dir: i64,
}

async fn linked_folders(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Query(q): Query<LinkedAsk>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let mut c = Ctx::new(conn, app, seen)?;
        let (id, path) = c.open(q.dir)?.ok_or_else(no_folder)?;
        crate::findings::View::new(conn, &app.config.root, app.root_id)?.load_hidden()?;
        let found = {
            // The findings and the rows are of one moment.
            let _one = conn.unchecked_transaction()?;
            let hidden: HashSet<i64> = conn
                .prepare("SELECT id FROM hidden_files")?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            linked::find(conn, &c.roll, id, &hidden, linked::MOST_ROWS)?
        };
        let mut lines = Vec::new();
        for l in &found.list {
            let there = c.path(l.dir)?;
            let total: i64 =
                conn.query_row("SELECT total_size FROM dirs WHERE id=?1", [l.dir], |r| {
                    r.get(0)
                })?;
            let name = there.rsplit(|b| *b == b'/').next().unwrap_or(b"").to_vec();
            let merge = may_merge(conn, &c, (id, &path), (l.dir, &there))?;
            let main = may_be_main(&mut c, l.dir)?;
            lines.push(json!({
                // The folder as the tree gives it: Merge and Make Main folder work on that.
                "folder": c.node(l.dir, &name, &there, total)?, "said": said(&there),
                "shared": l.shared(), "names": l.names, "copies": l.copies,
                "merge": merge, "main": main,
            }));
        }
        Ok(Json(json!({
            "id": id, "files": c.roll.count(id).files, "partial": found.partial, "folders": lines,
        })))
    })
    .await
}

/// Whether this person may do it, and else why not; null where there is nothing to offer.
fn may(why: Option<String>) -> Value {
    json!({"ok": why.is_none(), "why": why.unwrap_or_default()})
}

/// Whether the two may be merged one way or the other, by the rules of the merge Plan about
/// folders (`merge_allowed`, protected and left alone, never a Main folder that goes). The Plan
/// checks these again, and the files.
fn may_merge(
    conn: &Connection,
    c: &Ctx,
    one: (i64, &[u8]),
    two: (i64, &[u8]),
) -> anyhow::Result<Value> {
    if matches!(c.seen.access, Access::Viewer { .. }) {
        return Ok(Value::Null);
    }
    for (dir, path) in [one, two] {
        if c.shield.whole_folder(path).stays() {
            return Ok(may(Some(format!(
                "{} is protected or left alone, so it is not merged.",
                said(path)
            ))));
        }
        if c.mark(dir) == Mark::Binned {
            return Ok(Value::Null);
        }
    }
    let mut why = None;
    for (keep, other) in [(one, two), (two, one)] {
        if matches!(c.mark(other.0), Mark::Main | Mark::InMain | Mark::HoldsMain) {
            why.get_or_insert(
                "Both folders are, hold or are inside a Main folder, so neither can go.".into(),
            );
            continue;
        }
        match c
            .app
            .engine
            .merge_allowed(conn, &c.seen, keep.1, other.1, None)
        {
            Ok(()) => return Ok(may(None)),
            Err(e) => why = Some(e.downcast::<Refusal>()?.text),
        }
    }
    Ok(may(why))
}

/// Whether this person may make it a Main folder, by the checks of every label but the one that
/// compares it with each Main folder, which the preview of Make Main folder does.
fn may_be_main(c: &mut Ctx, dir: i64) -> anyhow::Result<Value> {
    if matches!(c.seen.access, Access::Viewer { .. })
        || matches!(c.mark(dir), Mark::Main | Mark::Binned)
    {
        return Ok(Value::Null);
    }
    Ok(may(label_rules(c, dir, true).err().map(|p| p.words())))
}
