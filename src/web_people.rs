//! People: who else may log in, what each one sees, the folders everyone shares, and the copies
//! that sit in two people's folders. Only the owner reaches these routes.

use crate::auth::{self, Role};
use crate::db::{self, Paths};
use crate::paths::at_or_below;
use crate::rollup::shared_folders;
use crate::safe::size_words;
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller};
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/people", get(list))
        .route("/api/people/save", post(save))
        .route("/api/people/invite", post(invite))
        .route("/api/people/remove", post(remove))
        .route("/api/people/shared", post(set_shared))
        .route("/api/people/tell", post(tell))
        .route("/api/notes", get(notes))
        .route("/api/notes/answer", post(answer_note))
}

fn owner_only(caller: Caller) -> Result<(), Problem> {
    if caller.0 == 0 {
        Ok(())
    } else {
        Err(problem(
            StatusCode::FORBIDDEN,
            "This is for the owner only.",
        ))
    }
}

/// A folder as a person types it: a path below the root, no "..", no leading "/".
fn clean_folder(f: &str) -> Result<String, Problem> {
    let f = f.trim().trim_matches('/').to_string();
    if f.is_empty() || f.split('/').any(|p| p == ".." || p == "." || p.is_empty()) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Each folder is a path below the top folder, like Kids/Asha.",
        ));
    }
    Ok(f)
}

/// Pairs of people whose folders hold the same files, for the owner only. A copy in two people's
/// folders is never a copy for either of them: each keeps their own.
fn cross_copies(
    conn: &Connection,
    people: &[(i64, String, Vec<String>)],
) -> anyhow::Result<Vec<Value>> {
    let owners: Vec<(usize, Vec<u8>)> = people
        .iter()
        .enumerate()
        .flat_map(|(i, (_, _, folders))| {
            folders
                .iter()
                .map(move |f| (i, f.trim_matches('/').as_bytes().to_vec()))
        })
        .collect();
    if owners.is_empty() {
        return Ok(Vec::new());
    }
    let done: i64 = conn.query_row(
        "SELECT COALESCE(max(generation),0) FROM runs WHERE state='done'",
        [],
        |r| r.get(0),
    )?;
    let rows: Vec<(i64, i64, i64)> = conn
        .prepare(
            "SELECT m.group_id,f.dir_id,f.size FROM group_members m JOIN shown_groups g ON g.id=m.group_id AND g.kind='file'
               JOIN files f ON f.id=m.item_id WHERE +f.status='ok' AND f.generation>=?1 AND f.size>0",
        )?
        .query_map([done], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut paths = Paths::default();
    // Each folder maps to the person and the folder of theirs it is in.
    let mut person_of: HashMap<i64, Option<(usize, Vec<u8>)>> = HashMap::new();
    // (a, b) -> (files, bytes, a's folder, b's folder)
    let mut pairs: HashMap<
        (usize, usize),
        (i64, i64, HashMap<Vec<u8>, i64>, HashMap<Vec<u8>, i64>),
    > = HashMap::new();
    let mut by_group: HashMap<i64, Vec<(usize, i64, Vec<u8>)>> = HashMap::new();
    for (group, dir, size) in rows {
        if let std::collections::hash_map::Entry::Vacant(e) = person_of.entry(dir) {
            let p = paths.bytes(conn, dir, None)?;
            e.insert(
                owners
                    .iter()
                    .find(|(_, f)| at_or_below(&p, f))
                    .map(|(i, f)| (*i, f.clone())),
            );
        }
        if let Some(Some((w, folder))) = person_of.get(&dir) {
            by_group
                .entry(group)
                .or_default()
                .push((*w, size, folder.clone()));
        }
    }
    // One count per set of identical files and pair of people, however many copies each has.
    for (_, members) in by_group {
        let mut seen: Vec<(usize, i64, &Vec<u8>)> = Vec::new();
        for (who, size, path) in &members {
            if !seen.iter().any(|(w, _, _)| w == who) {
                seen.push((*who, *size, path));
            }
        }
        for x in 0..seen.len() {
            for y in 0..seen.len() {
                let (a, size, pa) = seen[x];
                let (b, _, pb) = seen[y];
                if a < b {
                    let e = pairs.entry((a, b)).or_default();
                    e.0 += 1;
                    e.1 += size;
                    *e.2.entry(pa.clone()).or_default() += 1;
                    *e.3.entry(pb.clone()).or_default() += 1;
                }
            }
        }
    }
    let top = |m: &HashMap<Vec<u8>, i64>| {
        m.iter()
            .max_by_key(|(_, n)| **n)
            .map(|(p, _)| db::lossy(p).to_string())
            .unwrap_or_default()
    };
    let mut out: Vec<Value> = pairs
        .into_iter()
        .map(|((a, b), (files, bytes, fa, fb))| {
            json!({"a": people[a].0, "aName": people[a].1, "b": people[b].0, "bName": people[b].1,
                   "files": files, "bytes": bytes, "aFolder": top(&fa), "bFolder": top(&fb)})
        })
        .collect();
    out.sort_by_key(|v| std::cmp::Reverse(v["bytes"].as_i64().unwrap_or(0)));
    Ok(out)
}

fn people(
    conn: &Connection,
) -> anyhow::Result<Vec<(i64, String, Vec<String>, Role, bool, bool, i64)>> {
    let now = db::now();
    Ok(conn
        .prepare("SELECT id,name,folders,role,password<>'',invite,created FROM people ORDER BY lower(name)")?
        .query_map([], |r| {
            let folders: String = r.get(2)?;
            let invite: Option<Vec<u8>> = r.get(5)?;
            let open = invite
                .filter(|s| s.len() == 40)
                .map(|s| i64::from_le_bytes(s[32..].try_into().unwrap()) >= now)
                .unwrap_or(false);
            Ok((
                r.get(0)?,
                r.get(1)?,
                serde_json::from_str(&folders).unwrap_or_default(),
                Role::from_word(&r.get::<_, String>(3)?).unwrap_or(Role::Viewer),
                r.get(4)?,
                open,
                r.get(6)?,
            ))
        })?
        .collect::<Result<_, _>>()?)
}

async fn list(State(app): Shared, Extension(caller): Extension<Caller>) -> Answer {
    with_db(&app, move |conn, _| {
        owner_only(caller)?;
        let all = people(conn)?;
        let mut rows = Vec::new();
        for (id, name, folders, role, password, invite, created) in &all {
            let seen: Option<i64> = conn
                .query_row(
                    "SELECT max(last_seen) FROM sessions WHERE who=?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            rows.push(json!({
                "id": id, "name": name, "folders": folders, "role": role.word(),
                "hasPassword": password, "invite": invite, "created": created, "lastSeen": seen,
            }));
        }
        let family: Vec<(i64, String, Vec<String>)> = all
            .iter()
            .filter(|p| p.3 == Role::Family)
            .map(|p| (p.0, p.1.clone(), p.2.clone()))
            .collect();
        let pairs = cross_copies(conn, &family)?;
        Ok(Json(
            json!({"people": rows, "shared": shared_folders(conn)?, "pairs": pairs}),
        ))
    })
    .await
}

#[derive(Deserialize)]
struct SaveForm {
    #[serde(default)]
    id: Option<i64>,
    name: String,
    role: String,
    #[serde(default)]
    folders: Vec<String>,
    /// A viewer with no folder of their own sees everything: only when it is said outright.
    #[serde(default)]
    everything: bool,
}

async fn save(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<SaveForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        owner_only(caller)?;
        let name = form.name.trim().to_string();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "A name of 1 to 40 letters, please.",
            ));
        }
        if name.eq_ignore_ascii_case(&app.config.safety.owner_name) {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "That is the owner's name. Choose another.",
            ));
        }
        // History names TidyDrive for what the program did itself.
        if name.eq_ignore_ascii_case(&crate::safe::Who::System.name("")) {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "That is the program's own name. Choose another.",
            ));
        }
        let role = Role::from_word(&form.role)
            .ok_or_else(|| problem(StatusCode::BAD_REQUEST, "Family or Viewer, please."))?;
        let folders = form
            .folders
            .iter()
            .map(|f| clean_folder(f))
            .collect::<Result<Vec<_>, _>>()?;
        if role == Role::Family && folders.is_empty() {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "A family member needs at least one folder of their own.",
            ));
        }
        if role == Role::Viewer && folders.is_empty() && !form.everything {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Choose at least one folder for this viewer, or tick that they may see everything.",
            ));
        }
        let taken: Option<i64> = conn
            .query_row(
                "SELECT id FROM people WHERE name=?1 COLLATE NOCASE",
                [&name],
                |r| r.get(0),
            )
            .optional()?;
        if taken.is_some() && taken != form.id {
            return Err(problem(
                StatusCode::CONFLICT,
                "Someone already has that name.",
            ));
        }
        let id = match form.id {
            Some(id) => {
                crate::safe::history::named_now(conn, id, &name)?;
                let n = conn.execute(
                    "UPDATE people SET name=?2, role=?3, folders=?4 WHERE id=?1",
                    params![
                        id,
                        name,
                        role.word(),
                        serde_json::to_string(&folders).map_err(anyhow::Error::from)?
                    ],
                )?;
                if n == 0 {
                    return Err(problem(StatusCode::NOT_FOUND, "No such person."));
                }
                // What they may see changed: they log in again.
                conn.execute("DELETE FROM sessions WHERE who=?1", [id])?;
                id
            }
            None => auth::set_person(conn, &name, role, &folders, None)?,
        };
        let what = if folders.is_empty() {
            "everything".to_string()
        } else {
            folders.join(", ")
        };
        let text = match (form.id.is_some(), role) {
            (false, Role::Family) => format!("{name} was added as family, for {what}."),
            (false, Role::Viewer) => format!("{name} was added as a viewer of {what}."),
            (true, Role::Family) => format!("{name} is family now, for {what}."),
            (true, Role::Viewer) => format!("{name} is a viewer now, of {what}."),
        };
        app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "people",
            "",
            &text,
            json!({"id": id, "role": role.word(), "folders": folders}),
        )?;
        Ok(Json(json!({"ok": true, "id": id, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct IdForm {
    id: i64,
}

async fn invite(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<IdForm>,
) -> Answer {
    with_db(&app, move |conn, _| {
        owner_only(caller)?;
        let name: Option<String> = conn.query_row("SELECT name FROM people WHERE id=?1", [form.id], |r| r.get(0)).optional()?;
        let Some(name) = name else {
            return Err(problem(StatusCode::NOT_FOUND, "No such person."));
        };
        let token = auth::new_invite(conn, form.id)?;
        Ok(Json(json!({"ok": true, "link": format!("/login?invite={token}"), "until": db::now() + 86_400,
            "text": format!("A link for {name} to choose a password. It works once, for one day.")})))
    })
    .await
}

async fn remove(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<IdForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        owner_only(caller)?;
        let name: Option<String> = conn
            .query_row("SELECT name FROM people WHERE id=?1", [form.id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(name) = name else {
            return Err(problem(StatusCode::NOT_FOUND, "No such person."));
        };
        auth::remove_person(conn, form.id)?;
        conn.execute("DELETE FROM people_notes WHERE person=?1", [form.id])?;
        let text = format!("{name} can no longer log in. What {name} moved stays in the Safe Bin.");
        app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "people",
            "",
            &text,
            json!({"id": form.id}),
        )?;
        Ok(Json(json!({"ok": true, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct SharedForm {
    folders: Vec<String>,
}

async fn set_shared(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<SharedForm>,
) -> Answer {
    with_db(&app, move |conn, app| {
        owner_only(caller)?;
        let mut folders = form
            .folders
            .iter()
            .map(|f| clean_folder(f))
            .collect::<Result<Vec<_>, _>>()?;
        folders.sort();
        folders.dedup();
        db::set_setting(
            conn,
            "shared_folders",
            &serde_json::to_string(&folders).map_err(anyhow::Error::from)?,
        )?;
        let text = if folders.is_empty() {
            "No folder is shared now.".to_string()
        } else {
            format!("Shared with everyone: {}.", folders.join(", "))
        };
        app.engine.log(
            Some(conn),
            &app.config.safety.owner_name,
            "people",
            "",
            &text,
            json!({"shared": folders}),
        )?;
        Ok(Json(json!({"ok": true, "shared": folders, "text": text})))
    })
    .await
}

#[derive(Deserialize)]
struct TellForm {
    /// The person told.
    id: i64,
    /// Their folder with the copies, and where else the same files are.
    path: String,
    other: String,
    files: i64,
    bytes: i64,
}

/// The owner points a person at copies in their folders. The person may say no, and the owner
/// is never told which: nothing is pressed on anyone.
async fn tell(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<TellForm>,
) -> Answer {
    with_db(&app, move |conn, _| {
        owner_only(caller)?;
        let name: Option<String> = conn.query_row("SELECT name FROM people WHERE id=?1", [form.id], |r| r.get(0)).optional()?;
        let Some(name) = name else {
            return Err(problem(StatusCode::NOT_FOUND, "No such person."));
        };
        conn.execute("DELETE FROM people_notes WHERE person=?1 AND path=?2 AND other=?3", params![form.id, form.path, form.other])?;
        conn.execute(
            "INSERT INTO people_notes(person,path,other,files,bytes,created,state) VALUES(?1,?2,?3,?4,?5,?6,'open')",
            params![form.id, form.path, form.other, form.files, form.bytes, db::now()],
        )?;
        Ok(Json(json!({"ok": true, "text": format!("{name} will see a note the next time they open Folders.")})))
    })
    .await
}

async fn notes(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
) -> Answer {
    with_db(&app, move |conn, app| {
        // By what they may see now: their folders or the hidden ones can be others than when the
        // note was written. A note about a place they do not see is not shown.
        let seen = crate::access::seen(conn, caller, access)?;
        let rows: Vec<(i64, String, String, i64, i64)> = conn
            .prepare("SELECT id,path,other,files,bytes FROM people_notes WHERE person=?1 AND state='open' ORDER BY id")?
            .query_map([caller.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        let owner = &app.config.safety.owner_name;
        let shown = rows.into_iter().filter(|r| seen.sees_binned(r.1.as_bytes()));
        Ok(Json(json!(shown.map(|(id, path, other, files, bytes)| json!({
            "id": id, "path": path, "other": seen.path_words(other.as_bytes()), "files": files, "bytes": bytes,
            "text": format!("{owner} noticed that {files} files in {path} ({}) are also {}. Only if you want: you can look at them.", size_words(bytes),
                if seen.sees_binned(other.as_bytes()) { format!("in {other}") } else { crate::access::OUTSIDE.to_string() }),
        })).collect::<Vec<_>>())))
    })
    .await
}

#[derive(Deserialize)]
struct AnswerForm {
    id: i64,
}

async fn answer_note(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Json(form): Json<AnswerForm>,
) -> Answer {
    with_db(&app, move |conn, _| {
        // Seen or declined, it is gone for the person; the owner learns nothing from it.
        conn.execute(
            "DELETE FROM people_notes WHERE id=?1 AND person=?2",
            params![form.id, caller.0],
        )?;
        Ok(Json(json!({"ok": true})))
    })
    .await
}
