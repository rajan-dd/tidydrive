//! The Folders screen: the tree with one mark for each folder, what is in a folder, the proof
//! beside it, and choosing a Main folder (which moves nothing). Every count comes from the
//! roll-up; the Plan checks again on the disk before anything moves.

use crate::db::{self, Paths};
use crate::homes::{self, Change};
use crate::keeper::Label;
use crate::places::Order;
use crate::rollup::{self, Mark, Rollup};
use crate::safe::{count, mirror, size_words};
use crate::scan::owed::Asked;
use crate::shield::{Shield, folder_word};
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Rows on one page of a folder's contents.
pub const PAGE: usize = 150;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/tree/{dir}", get(tree))
        .route("/api/tree/{dir}/rows", get(rows))
        .route("/api/tree/{dir}/proof", get(proof))
        .route("/api/tree/{dir}/check", post(check))
        .route("/api/main/preview", post(main_preview))
        .route("/api/main/set", post(main_set))
}

// ---- Who sees what: in access.rs ----

pub use crate::access::{OUTSIDE, Seen, seen};
pub use crate::rollup::shared_folders;

// ---- One folder, as a row or a node ----

struct Ctx<'c> {
    conn: &'c Connection,
    app: &'c App,
    roll: Arc<Rollup>,
    paths: Paths,
    shield: Shield,
    proposals: HashMap<Vec<u8>, (String, Option<Vec<u8>>)>,
    labels: HashMap<Vec<u8>, String>,
    people: Vec<(String, Vec<Vec<u8>>)>,
    seen: Seen,
    done: i64,
}

impl<'c> Ctx<'c> {
    fn new(conn: &'c Connection, app: &'c App, seen: Seen) -> Result<Ctx<'c>, Problem> {
        let mains = rollup::main_paths(conn)?;
        let roll = rollup::get(conn, app.root_id, &mains, &seen.scope)?;
        let proposals = conn
            .prepare("SELECT path,label,twin FROM label_proposals")?
            .query_map([], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, (r.get(1)?, r.get(2)?)))
            })?
            .collect::<Result<_, _>>()?;
        let labels = conn
            .prepare("SELECT path,label FROM folder_labels")?
            .query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let people = if seen.is_owner() {
            conn.prepare("SELECT name,folders FROM people ORDER BY name")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .map(|(n, f)| {
                    let list: Vec<String> = serde_json::from_str(&f).unwrap_or_default();
                    (
                        n,
                        list.into_iter()
                            .map(|p| p.trim_matches('/').as_bytes().to_vec())
                            .collect(),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Ctx {
            conn,
            app,
            done: roll.done,
            roll,
            paths: Paths::default(),
            shield: Shield::load(conn, &app.config.root)?,
            proposals,
            labels,
            people,
            seen,
        })
    }

    fn path(&mut self, dir: i64) -> anyhow::Result<Vec<u8>> {
        self.paths.bytes(self.conn, dir, None)
    }

    /// A folder that may be shown to this person; 0 is the top folder.
    fn open(&mut self, dir: i64) -> Result<Option<(i64, Vec<u8>)>, Problem> {
        let id = if dir == 0 {
            db::dir_at(self.conn, self.app.root_id, b"")?
        } else {
            self.conn
                .query_row(
                    "SELECT id FROM dirs WHERE id=?1 AND root_id=?2 AND generation>=?3",
                    params![dir, self.app.root_id, self.done],
                    |r| r.get(0),
                )
                .optional()?
        };
        let Some(id) = id else { return Ok(None) };
        let path = self.path(id)?;
        // Below a hidden folder: never for a person shown only some folders either (planning AS
        // MUST 2); the whole-Archive views go by the roll-up's hidden marks.
        let hidden = !path.is_empty()
            && ((!self.roll.visible(id) && self.seen.scope.0.is_none())
                || self.seen.hidden_for_me(&path));
        if hidden || !self.seen.may_see(&path) {
            return Ok(None);
        }
        Ok(Some((id, path)))
    }

    /// Is a Main folder suggested here, and which folder is nearly the same.
    fn suggestion(&self, id: i64, path: &[u8]) -> (bool, Option<String>) {
        let decided = shield_upwards(path).any(|p| self.labels.contains_key(p));
        match self.proposals.get(path) {
            Some((label, twin)) => (
                !decided
                    && label == "home"
                    && self.roll.main_index(id).is_none()
                    && self.roll.mark(id) != Mark::HoldsMain,
                twin.as_ref()
                    .map(|t| db::lossy(t.rsplit(|b| *b == b'/').next().unwrap_or(t))),
            ),
            None => (false, None),
        }
    }

    /// Whether a child folder is shown to this person: the one rule of the tree's children and
    /// of a folder's open arrow (`more`).
    fn child_shown(&self, child: i64, p: &[u8]) -> bool {
        // A hidden folder is the owner's: a person shown only some folders never gets its
        // name either (planning AS MUST 2; the whole-Archive views go by the roll-up's own
        // hidden marks).
        if self.seen.scope.0.is_none() {
            self.roll.visible(child)
        } else {
            self.seen.may_see(p) && !self.seen.hidden_for_me(p)
        }
    }

    /// The roll-up's facts of a folder for this person: the Main folder a copy would go into
    /// (`chiefMainDir`) only when they may write into it and may copy from this folder, by the
    /// same functions as the server's checks, so the page never offers a copy the server
    /// refuses (UI review of the hotfix, MUST 1; of round 2, SHOULD 4).
    fn roll_json(&self, id: i64, path: &[u8]) -> Value {
        let mut roll = self.roll.json(id);
        let from = path.strip_prefix(b"/").unwrap_or(path);
        let writable = self.app.engine.may_read(&self.seen, from).is_ok()
            && self
                .roll
                .chief_main(id)
                .and_then(|(i, _)| self.roll.mains.get(i as usize))
                .is_some_and(|m| {
                    let m = m.strip_prefix(b"/").unwrap_or(m);
                    self.app.engine.may_write_into(&self.seen, m).is_ok()
                });
        if !writable {
            roll["chiefMainDir"] = Value::Null;
        }
        roll
    }

    fn node(&mut self, id: i64, name: &[u8], path: &[u8], total: i64) -> anyhow::Result<Value> {
        let held = self.shield.whole_folder(path);
        let (suggested, twin) = self.suggestion(id, path);
        // The open arrow: a child this person is shown, by the children's own rule (UI review
        // of the hotfix, SHOULD 3).
        let kids: Vec<(i64, Vec<u8>)> = self
            .conn
            .prepare_cached("SELECT id,name FROM dirs WHERE parent_id=?1 AND generation>=?2")?
            .query_map([id, self.done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let more = kids.iter().any(|(child, name)| {
            let mut p = path.to_vec();
            if !p.is_empty() {
                p.push(b'/');
            }
            p.extend(name);
            self.child_shown(*child, &p)
        });
        let person = self
            .people
            .iter()
            .find(|(_, folders)| folders.iter().any(|f| f.as_slice() == path))
            .map(|(n, _)| n.clone());
        let mut roll = self.roll_json(id, path);
        roll["size"] = json!(total);
        Ok(json!({
            "id": id, "name": db::lossy(name), "path": folder_word(path), "more": more,
            "leave": held.leave.as_ref().map(|r| r.label.clone()),
            "protected": held.mark.as_ref().map(|r| r.label.clone()),
            "suggested": suggested, "twin": twin, "own": self.labels.get(path),
            "person": person, "shared": self.seen.in_shared(path),
            "inside": self.seen.inside(path),
            "mine": self.seen.may_decide(path),
            "roll": roll,
        }))
    }

    fn children(&mut self, id: i64, path: &[u8]) -> anyhow::Result<Vec<Value>> {
        let all: Vec<(i64, Vec<u8>, i64)> = self
            .conn
            .prepare_cached(
                "SELECT id,name,total_size FROM dirs WHERE parent_id=?1 AND generation>=?2 ORDER BY lower(CAST(name AS TEXT)),id",
            )?
            .query_map([id, self.done], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (child, name, total) in all {
            let mut p = path.to_vec();
            if !p.is_empty() {
                p.push(b'/');
            }
            p.extend(&name);
            if self.child_shown(child, &p) {
                out.push(self.node(child, &name, &p, total)?);
            }
        }
        Ok(out)
    }

    /// Whether the folder on the disk is another one than the index knows: "differs", or "". By
    /// its own time only: a look at one folder, nothing below it. A folder that waits for the
    /// background check says nothing: TidyDrive's own actions put theirs there too. Said to a
    /// person who may ask for the check, about a folder they are shown whole.
    /// The second: whether it waits. No line is drawn from it; it tells a person who pressed
    /// "Check this folder" that their check is not over.
    fn differs(&self, id: i64, path: &[u8]) -> anyhow::Result<(&'static str, bool)> {
        if !self.seen.may_ask_check(path) {
            return Ok(("", false));
        }
        let (listed, waits): (i64, bool) = self.conn.query_row(
            "SELECT mtime_ns, walked=0 OR EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0 AND path=?2)
               FROM dirs WHERE id=?1",
            params![id, path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if waits {
            let mine = self.app.engine.waits_for(&self.seen.who.key(), path);
            return Ok(("", mine));
        }
        let (mut names, name) = crate::safe::verify::split(path);
        names.extend((!name.is_empty()).then_some(name));
        let now = self
            .app
            .engine
            .root()
            .ok()
            .map(|root| root.open_names(&names).and_then(|f| f.stat_self()));
        let word = match now {
            Some(Ok(st)) if listed != 0 && st.mtime_ns != listed => "differs",
            Some(Err(rustix::io::Errno::NOENT)) => "differs",
            _ => "",
        };
        Ok((word, false))
    }

    fn crumbs(&mut self, id: i64) -> anyhow::Result<Value> {
        let mut chain = self.paths.chain(self.conn, id)?;
        chain.reverse();
        let names = self.paths.names(self.conn, id)?;
        let mut out = Vec::new();
        for (i, d) in chain.into_iter().enumerate() {
            let name = if i == 0 {
                self.app.config.root.name.clone()
            } else {
                db::lossy(&names[i - 1])
            };
            out.push(json!({"id": d, "name": name, "mark": self.roll.mark(d).word()}));
        }
        Ok(json!(out))
    }

    /// The top folders: how many are done, how many wait for a decision, and which comes next.
    fn summary(&mut self) -> anyhow::Result<Value> {
        let Some(top) = db::dir_at(self.conn, self.app.root_id, b"")? else {
            return Ok(Value::Null);
        };
        let nodes = self.children(top, b"")?;
        let mut to_decide = Vec::new();
        for n in &nodes {
            if n["inside"] != json!(true) {
                continue;
            }
            let mark = n["roll"]["mark"].as_str().unwrap_or("");
            if n["suggested"] == json!(true) || mark == "copies" {
                to_decide.push((
                    n["roll"]["copyBytes"].as_i64().unwrap_or(0),
                    n["id"].clone(),
                    n["name"].clone(),
                ));
            }
        }
        to_decide.sort_by_key(|a| std::cmp::Reverse(a.0));
        let counted = nodes.iter().filter(|n| n["inside"] == json!(true)).count();
        Ok(json!({
            "total": counted, "toDecide": to_decide.len(), "done": counted - to_decide.len(),
            "next": to_decide.first().map(|(bytes, id, name)| json!({"id": id, "name": name, "bytes": bytes})),
        }))
    }
}

fn shield_upwards(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    crate::shield::upwards(path)
}

#[derive(Deserialize)]
struct TreeAsk {
    #[serde(default)]
    page: usize,
    /// "name", "size" or "modified"; "" keeps the screen's own order.
    #[serde(default)]
    sort: String,
    /// "1": the other way round.
    #[serde(default)]
    desc: String,
}

impl TreeAsk {
    fn order(&self) -> Result<Option<Order>, Problem> {
        Order::parse(&self.sort, &self.desc).map_err(|r| problem(StatusCode::BAD_REQUEST, &r.text))
    }
}

/// Sorts folder rows (tree nodes) by the order asked. A folder's size is its whole size.
/// The modified times come from one query for the whole folder (`parent`), not one per row.
fn sort_folders(
    conn: &Connection,
    parent: i64,
    rows: &mut [Value],
    order: Order,
) -> anyhow::Result<()> {
    let when: HashMap<i64, i64> = conn
        .prepare_cached("SELECT id,mtime_ns FROM dirs WHERE parent_id=?1")?
        .query_map([parent], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let key = |v: &Value| {
        (
            v["name"].as_str().unwrap_or("").as_bytes().to_vec(),
            v["roll"]["size"].as_i64().unwrap_or(0),
            when.get(&v["id"].as_i64().unwrap_or(0))
                .copied()
                .unwrap_or(0),
        )
    };
    rows.sort_by(|a, b| {
        let (a, b) = (key(a), key(b));
        order.cmp((&a.0, a.1, a.2), (&b.0, b.1, b.2))
    });
    Ok(())
}

async fn tree(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
    Query(q): Query<TreeAsk>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let order = q.order()?;
        let seen = seen(conn, caller, access)?;
        let mut c = Ctx::new(conn, app, seen)?;
        let (id, path) = c.open(dir)?.ok_or_else(no_folder)?;
        let total: i64 = conn.query_row("SELECT total_size FROM dirs WHERE id=?1", [id], |r| r.get(0))?;
        let name = path.rsplit(|b| *b == b'/').next().unwrap_or(b"").to_vec();
        let mut me = c.node(id, &name, &path, total)?;
        if path.is_empty() {
            me["name"] = json!(app.config.root.name);
        }
        let mut children = c.children(id, &path)?;
        if let Some(order) = order {
            sort_folders(conn, id, &mut children, order)?;
        }
        let top_of_copy = c.roll.top_of_copy(id);
        let top = match top_of_copy {
            Some(t) if t != id => {
                let p = c.path(t)?;
                Some(json!({"id": t, "path": folder_word(&p), "name": db::lossy(p.rsplit(|b| *b == b'/').next().unwrap_or(b""))}))
            }
            _ => None,
        };
        Ok(Json(json!({
            "folder": me, "top": path.is_empty(), "crumbs": c.crumbs(id)?, "children": children,
            "topOfCopy": top, "summary": c.summary()?, "root": app.config.root.name,
        })))
    })
    .await
}

pub(crate) fn no_folder() -> Problem {
    problem(
        StatusCode::NOT_FOUND,
        "This folder is not in the list any more.",
    )
}

/// What this person knows of the findings that are off the pages (`owed::off_known`).
type Off = HashMap<i64, Option<i64>>;

/// Where the best other copy of a file is: in a Main folder if there is one.
fn other_copy(
    c: &mut Ctx,
    file: i64,
    dev: i64,
    ino: i64,
    off: &Off,
) -> anyhow::Result<Option<(i64, bool)>> {
    let others: Vec<(i64, i64, i64, i64, bool)> = c
        .conn
        .prepare_cached(
            "SELECT f2.dir_id,f2.dev,f2.ino,f2.id,g.id IN (SELECT id FROM groups_off)
               FROM group_members m JOIN groups g ON g.id=m.group_id AND g.kind='file'
               JOIN group_members m2 ON m2.group_id=m.group_id JOIN files f2 ON f2.id=m2.item_id
              WHERE m.item_id=?1 AND m2.item_id<>?1 AND f2.status='ok' LIMIT 200",
        )?
        .query_map([file], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut best: Option<(i64, bool)> = None;
    for (dir, d, i, id, is_off) in others {
        if is_off && !off.contains_key(&id) {
            continue;
        }
        // One in the Safe Bin is no other copy any more, also before the marks say so.
        if (d, i) == (dev, ino) || !c.roll.visible(dir) || c.roll.binned(id, dir) {
            continue;
        }
        let in_main = c.roll.main_index(dir).is_some();
        if in_main {
            return Ok(Some((dir, true)));
        }
        if best.is_none() {
            best = Some((dir, false));
        }
    }
    Ok(best)
}

/// Another name of the same file (a second name), one the caller may see and not in the Safe
/// Bin: the folder it is in and its whole path. Never a copy (file 15 F3).
fn other_name(
    c: &mut Ctx,
    file: i64,
    dev: i64,
    ino: i64,
    hidden: &HashSet<i64>,
    in_bin: &HashSet<Vec<u8>>,
) -> anyhow::Result<Option<(i64, Vec<u8>)>> {
    let others: Vec<(i64, i64, Vec<u8>)> = c
        .conn
        .prepare_cached(
            "SELECT id,dir_id,name FROM files WHERE dev=?1 AND ino=?2 AND id<>?3 AND status<>'gone'
               AND generation>=?4 ORDER BY id LIMIT 50",
        )?
        .query_map(params![dev, ino, file, c.done], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    for (id, dir, name) in others {
        if hidden.contains(&id) || !c.roll.visible(dir) {
            continue;
        }
        let mut full = c.path(dir)?;
        if !full.is_empty() {
            full.push(b'/');
        }
        full.extend(&name);
        if in_bin.contains(&full) || !c.seen.inside(&full) || c.seen.hidden_for_me(&full) {
            continue;
        }
        return Ok(Some((dir, full)));
    }
    Ok(None)
}

fn said(path: &[u8]) -> String {
    if path.is_empty() {
        "the top folder".into()
    } else {
        db::lossy(path).replace('/', " › ")
    }
}

async fn rows(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
    Query(q): Query<TreeAsk>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let mut c = Ctx::new(conn, app, seen)?;
        let order = q.order()?;
        let (id, path) = c.open(dir)?.ok_or_else(no_folder)?;
        let mut folders = c.children(id, &path)?;
        if let Some(order) = order {
            sort_folders(conn, id, &mut folders, order)?;
        }
        let inside = c.seen.inside(&path);
        let in_bin = mirror::in_bin_paths(conn, &app.config.root.path)?;
        crate::findings::View::new(conn, &app.config.root, app.root_id)?.load_hidden()?;
        // What is read from here on is of one moment: a block of marks written between two reads
        // would say that something went.
        let one = conn.unchecked_transaction()?;
        // The files in this folder, the ones that exist only here first.
        type Row = (i64, Vec<u8>, i64, i64, String, i64, i64, i64, i64);
        let list: Vec<Row> = if inside {
            conn.prepare(
                "SELECT f.id,f.name,f.size,f.mtime_ns,f.status,f.generation,f.nlink,f.dev,f.ino FROM shown_files f
                  WHERE f.dir_id=?1 AND f.generation>=?2 AND f.status<>'gone'
                  ORDER BY lower(CAST(f.name AS TEXT)),f.id",
            )?
            .query_map([id, c.done], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
            })?
            .collect::<Result<_, _>>()?
        } else {
            Vec::new()
        };
        let hidden: HashSet<i64> = conn
            .prepare("SELECT id FROM hidden_files")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let off = crate::scan::owed::off_known(conn, c.done, Some(id), |f, d| {
            Ok(c.roll.visible(d) && !c.roll.binned(f, d))
        })?;
        let mut files: Vec<(u8, Value)> = Vec::new();
        for (fid, name, size, mtime, status, generation, nlink, dev, ino) in list {
            if hidden.contains(&fid) {
                continue;
            }
            let mut full = path.clone();
            if !full.is_empty() {
                full.push(b'/');
            }
            full.extend(&name);
            let (state, order, place) = if in_bin.contains(&full) {
                ("binned", 3, None)
            } else if size == 0 {
                ("empty", 4, None)
            } else if !(status == "ok" || (status == "off" && off.contains_key(&fid)))
                || generation > c.done
            {
                ("unchecked", 1, None)
            } else {
                match other_copy(&mut c, fid, dev, ino, &off)? {
                    None => ("only", 0, None),
                    Some((d, true)) => ("main", 2, Some(d)),
                    Some((d, false)) => ("copy", 2, Some(d)),
                }
            };
            let where_path = match place {
                Some(d) => Some(c.path(d)?),
                None => None,
            };
            // A second name: the same file under another name. Its own mark, never a copy;
            // the "only here" state above still says whether a different file holds it.
            let second = if nlink > 1 && state != "binned" {
                other_name(&mut c, fid, dev, ino, &hidden, &in_bin)?
            } else {
                None
            };
            files.push((
                order,
                json!({
                    "kind": "file", "id": fid, "name": db::lossy(&name), "size": size,
                    "modified": mtime.div_euclid(1_000_000_000), "state": state,
                    "where": where_path.as_deref().map(said), "whereDir": place,
                    "secondName": second.as_ref().map(|(_, p)| said(p)),
                    "secondNameDir": second.as_ref().map(|(d, _)| *d),
                }),
            ));
        }
        match order {
            // As asked: by name, size or modified time.
            Some(order) => files.sort_by(|a, b| {
                let key = |v: &Value| {
                    (
                        v["name"].as_str().unwrap_or("").as_bytes().to_vec(),
                        v["size"].as_i64().unwrap_or(0),
                        v["modified"].as_i64().unwrap_or(0),
                    )
                };
                let (a, b) = (key(&a.1), key(&b.1));
                order.cmp((&a.0, a.1, a.2), (&b.0, b.1, b.2))
            }),
            // The screen's own order: what exists only here first.
            None => files.sort_by_key(|f| f.0),
        }
        let only_here = files.iter().filter(|f| f.1["state"] == "only").count();
        let copies_here = files.iter().filter(|f| f.0 == 2).count();
        let all: Vec<Value> = folders
            .into_iter()
            .map(|mut f| {
                f["kind"] = json!("folder");
                f
            })
            .chain(files.into_iter().map(|f| f.1))
            .collect();
        let total = all.len();
        let pages = total.div_ceil(PAGE).max(1);
        let page = q.page.min(pages - 1);
        let rows: Vec<Value> = all.into_iter().skip(page * PAGE).take(PAGE).collect();
        // The look at the disk can take long: the index is not held meanwhile.
        drop(one);
        let (check, waits) = c.differs(id, &path)?;
        Ok(Json(json!({
            "rows": rows, "total": total, "page": page, "pages": pages,
            "onlyHere": only_here, "copiesHere": copies_here,
            "check": check, "waits": waits,
        })))
    })
    .await
}

/// "Check this folder" (backlog 18, Part E): one folder is listed again by the background check,
/// because something outside TidyDrive changed it. Never a whole scan: what would owe one (a
/// folder that cannot be read, a scan that runs) is said instead.
async fn check(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let mut c = Ctx::new(conn, app, seen)?;
        let (_, path) = c.open(dir)?.ok_or_else(no_folder)?;
        // A folder on the way to a person's own ones is shown for its name only.
        if !c.seen.may_ask_check(&path) {
            return Err(no_folder());
        }
        let root = app.engine.root()?;
        let (above, name) = crate::safe::verify::split(&path);
        let mut names = above;
        names.extend((!name.is_empty()).then_some(name));
        // Gone from the disk: the nearest folder above that is there says so when it is listed.
        let readable = loop {
            match root.open_names(&names) {
                Ok(f) => break f.names().is_ok(),
                Err(e) if e == rustix::io::Errno::NOENT && !names.is_empty() => {
                    names.pop();
                }
                Err(_) => break false,
            }
        };
        let place = names.join(&b'/');
        if !readable {
            // Of a folder above that is not theirs nothing is said, and nothing is asked.
            if c.seen.may_ask_check(&place) {
                return Err(problem(StatusCode::CONFLICT, CANNOT_READ));
            }
            return Ok(Json(json!({"ok": true, "check": "checking"})));
        }
        let who = c.seen.who.key();
        match app.engine.ask_check(conn, &who, &[(&place, false)])? {
            Asked::Scan => return Err(problem(StatusCode::CONFLICT, SCAN_RUNS)),
            Asked::TooOften => return Err(problem(StatusCode::TOO_MANY_REQUESTS, TOO_OFTEN)),
            Asked::Already | Asked::Now => {}
        }
        Ok(Json(json!({"ok": true, "check": "checking"})))
    })
    .await
}

const CANNOT_READ: &str = "TidyDrive cannot read this folder at the moment. Nothing was changed.";
const TOO_OFTEN: &str = "You asked for several checks just now, so this one was not started. Try again in half a minute.";
const SCAN_RUNS: &str =
    "A scan is running. It looks at the folders too. Try again when it has ended.";

// ---- The proof beside a folder ----

/// The folder in Main folders that holds the copies of what is in `dir`, as close as it can
/// be named, and how many of its files are among them.
fn counterpart(c: &mut Ctx, dir: i64) -> anyhow::Result<Option<(i64, i64)>> {
    // Both reads are of one moment, as in `rows`.
    let _one = c.conn.unchecked_transaction()?;
    let off = crate::scan::owed::off_known(c.conn, c.done, None, |f, d| {
        Ok(c.roll.visible(d) && !c.roll.binned(f, d))
    })?;
    let pairs: Vec<(i64, i64, i64, bool)> = c
        .conn
        .prepare(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
             SELECT f.id,f2.id,f2.dir_id,g.id IN (SELECT id FROM groups_off) FROM b JOIN files f ON f.dir_id=b.id
               JOIN group_members m ON m.item_id=f.id JOIN groups g ON g.id=m.group_id AND g.kind='file'
               JOIN group_members m2 ON m2.group_id=g.id JOIN files f2 ON f2.id=m2.item_id
              WHERE f.generation>=?2 AND +f.status='ok' AND f.size>0 AND f2.id<>f.id AND +f2.status='ok'
                AND NOT (f2.dev=f.dev AND f2.ino=f.ino)
              LIMIT 400000",
        )?
        .query_map([dir, c.done], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut in_main: Vec<(i64, i64)> = Vec::new();
    for (file, other, other_dir, is_off) in &pairs {
        if *is_off && !(off.contains_key(file) && off.contains_key(other)) {
            continue;
        }
        if c.roll.main_index(*other_dir).is_some() && c.roll.visible(*other_dir) {
            in_main.push((*other, *other_dir));
        }
    }
    let Some(first) = in_main.first() else {
        return Ok(None);
    };
    // The deepest folder above all of the copies.
    let mut common = c.paths.chain(c.conn, first.1)?;
    common.reverse();
    let mut seen_dirs: HashSet<i64> = HashSet::new();
    for (_, d) in &in_main {
        if !seen_dirs.insert(*d) {
            continue;
        }
        let mut chain = c.paths.chain(c.conn, *d)?;
        chain.reverse();
        let same = common
            .iter()
            .zip(chain.iter())
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(same);
    }
    let Some(target) = common.last().copied() else {
        return Ok(None);
    };
    let matched: HashSet<i64> = in_main.iter().map(|(f, _)| *f).collect();
    Ok(Some((target, matched.len() as i64)))
}

async fn proof(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Path(dir): Path<i64>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let mut c = Ctx::new(conn, app, seen)?;
        let (id, path) = c.open(dir)?.ok_or_else(no_folder)?;
        let roll = c.roll.clone();
        let count_here = roll.count(id);
        let mark = roll.mark(id);
        let scan_at: Option<i64> = conn
            .query_row(
                "SELECT finished FROM runs WHERE state='done' AND root_id=?1 AND scope IS NULL ORDER BY id DESC LIMIT 1",
                [app.root_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let held = c.shield.whole_folder(&path);
        let mut out = json!({
            "id": id, "path": folder_word(&path), "said": said(&path), "roll": c.roll_json(id, &path),
            "scanAt": scan_at, "retention": app.config.safety.default_retention_days,
            "leave": held.leave.as_ref().map(|r| r.label.clone()),
            "protected": held.mark.as_ref().map(|r| r.label.clone()),
            "own": c.labels.get(&path),
        });
        let (suggested, twin) = c.suggestion(id, &path);
        out["suggested"] = json!(suggested);
        out["twin"] = json!(twin);
        if c.proposals.contains_key(&path) {
            let reason: Option<String> = conn
                .query_row("SELECT why FROM label_proposals WHERE path=?1", [&path], |r| r.get(0))
                .optional()?;
            out["why"] = json!(reason.map(|w| w.replace("Home", "Main folder")));
        }
        if matches!(mark, Mark::Whole | Mark::Partly | Mark::Copies)
            && count_here.in_main > 0
            && let Some((target, matched)) = counterpart(&mut c, id)?
        {
            let there = roll.count(target);
            let tpath = c.path(target)?;
            out["counterpart"] = json!({
                "id": target, "path": folder_word(&tpath), "said": said(&tpath),
                "files": there.files, "bytes": there.bytes, "identical": matched,
                "onlyThere": (there.files - matched).max(0),
            });
        }
        if let Some(top) = roll.top_of_copy(id) {
            let p = c.path(top)?;
            out["topOfCopy"] = json!({"id": top, "said": said(&p), "files": roll.count(top).files, "bytes": roll.count(top).bytes});
        }
        // What of this folder waits in the Safe Bin, by batch, so it can be put back. A folder
        // moved as one item counts all of its files. Only items the person may see count, by
        // the same rule as the roll-up that shows the panel: a folder on the way to their own
        // holds other people's batches too.
        if count_here.binned > 0 {
            let mut like = path.clone();
            like.push(b'/');
            let items: Vec<(String, Vec<u8>, i64, i64, Option<i64>)> = conn
                .prepare(
                    "SELECT batch,path,files,bytes,purge_after FROM bin_items
                      WHERE state='in_bin' AND (path=?1 OR substr(path,1,length(?2))=?2) ORDER BY batch DESC",
                )?
                .query_map(params![path, like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<Result<_, _>>()?;
            let mut rows: Vec<(String, i64, i64, Option<i64>)> = Vec::new();
            for (batch, item, files, bytes, until) in items {
                // THE rule for Safe Bin items, as the comment above promises (security review of
                // group 2, NIT 9): never one from below a hidden folder for anyone but the owner.
                if !c.seen.sees_binned(&item) {
                    continue;
                }
                // A new thing at the item's path is not the binned one (planning BU): the
                // roll-up above does not count it as binned, so neither does this list.
                if !mirror::still_binned(&c.app.config.root.path, &item) {
                    continue;
                }
                match rows.last_mut() {
                    Some(last) if last.0 == batch => {
                        last.1 += files;
                        last.2 += bytes;
                        last.3 = match (last.3, until) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a, b) => a.or(b),
                        };
                    }
                    _ => rows.push((batch, files, bytes, until)),
                }
            }
            out["bin"] = json!(rows.iter().map(|(b, n, bytes, until)| json!({"batch": b, "files": n, "bytes": bytes, "purgeAfter": until})).collect::<Vec<_>>());
        }
        // What may move from here, in plain words.
        out["canMove"] = json!(mark == Mark::Whole && held.leave.is_none() && held.mark.is_none() && c.seen.inside(&path) && access != Access::Viewer { everything: true } && access != Access::Viewer { everything: false });
        out["words"] = json!(match mark {
            Mark::Whole => format!(
                "All {} here are identical to files in a Main folder, checked by content.",
                count(count_here.files, "file", "files")
            ),
            Mark::Partly => format!(
                "{} exist only here. The other {} are also kept elsewhere.",
                count(count_here.only, "file", "files"),
                count(count_here.copies, "file", "files").trim_end_matches(" files").trim_end_matches(" file")
            ),
            Mark::Only => "Nothing in this folder exists anywhere else. Clean-up never moves it.".into(),
            Mark::Copies => format!(
                "Every file here has a copy elsewhere, but not every copy is in a Main folder ({} of {}).",
                count(count_here.in_main, "file", "files"),
                count(count_here.files, "file", "files")
            ),
            Mark::Main => "This is a Main folder: what is in it is kept. It is never marked as a copy.".into(),
            Mark::InMain => "This folder is inside a Main folder: what is in it is kept.".into(),
            Mark::HoldsMain => "This folder holds a Main folder, so it is never marked as a copy.".into(),
            Mark::Unchecked => format!(
                "{} not checked yet, so nothing here is offered for a move. TidyDrive checks {} in the background.",
                count(count_here.unchecked, "file was", "files were"),
                if count_here.unchecked == 1 { "it" } else { "them" }
            ),
            Mark::Binned => format!(
                "Everything that was here waits in the Safe Bin ({}).",
                size_words(count_here.binned_bytes)
            ),
            Mark::Empty => "There are no files with content in this folder.".into(),
        });
        Ok(Json(out))
    })
    .await
}

// ---- Choosing a Main folder: nothing moves, and Undo takes it back ----

#[derive(Deserialize)]
struct MainAsk {
    dir: i64,
    /// True to make it a Main folder; false to take that back.
    main: bool,
}

/// The highest folders whose mark changes, as rows for the pages.
fn change_rows(c: &mut Ctx, before: &Rollup, after: &Rollup) -> anyhow::Result<Vec<Value>> {
    let mut out = Vec::new();
    for (d, b, a) in rollup::changes(before, after, 8) {
        let p = c.path(d)?;
        let (cb, ca) = (before.count(d), after.count(d));
        out.push(json!({
            "id": d, "said": if p.is_empty() { c.app.config.root.name.clone() } else { said(&p) },
            "name": if p.is_empty() { c.app.config.root.name.clone() } else { db::lossy(p.rsplit(|x| *x == b'/').next().unwrap_or(b"")) },
            "before": b.word(), "after": a.word(), "inMainBefore": cb.in_main, "inMainAfter": ca.in_main,
            "files": ca.files, "bytes": ca.in_main_bytes,
        }));
    }
    Ok(out)
}

fn may_decide(c: &Ctx, path: &[u8]) -> Result<(), Problem> {
    match c.seen.access {
        Access::Owner => Ok(()),
        // One rule with what the pages show as "mine" (`Seen::may_decide`).
        Access::Family if c.seen.may_decide(path) => Ok(()),
        Access::Family => Err(problem(
            StatusCode::FORBIDDEN,
            &format!(
                "Only {} decides about this folder. You can suggest a change to them.",
                c.app.config.safety.owner_name
            ),
        )),
        Access::Viewer { .. } => Err(problem(
            StatusCode::FORBIDDEN,
            "You can look, but not change anything.",
        )),
    }
}

/// A nearly same Main folder outside the person's own folders, named nowhere in the answer.
fn twin_may_change(c: &Ctx, twin: &[u8]) -> Result<(), Problem> {
    if c.seen.may_decide(twin) {
        return Ok(());
    }
    Err(problem(
        StatusCode::FORBIDDEN,
        &format!(
            "A Main folder outside your folders is nearly the same as this one, and only {} can change that.",
            c.app.config.safety.owner_name
        ),
    ))
}

/// The checks of setting or taking back a folder's label, the same for every route and for its
/// preview (handover 12 section Y): an Archive folder this person may see, not the top, not one
/// of TidyDrive's own; today's rule of who decides (`may_decide`: the owner anywhere, family in
/// their own folders, viewers never), never below a hidden prefix but for the owner; and for a
/// Main folder, none inside another Main folder and none holding one. Gives the folder and the
/// nearly same Main folder that would stop being one.
fn label_checks(
    c: &mut Ctx,
    dir: i64,
    home: bool,
) -> Result<(i64, Vec<u8>, Option<Vec<u8>>), Problem> {
    // The owner may label a folder below a hidden prefix (handover 12 section Y), which the
    // Folders tree shows nobody; everyone else only what they may see.
    let found = match c.open(dir)? {
        Some(f) => Some(f),
        None if c.seen.is_owner() && dir != 0 => {
            let id: Option<i64> = c
                .conn
                .query_row(
                    "SELECT id FROM dirs WHERE id=?1 AND root_id=?2 AND generation>=?3",
                    params![dir, c.app.root_id, c.done],
                    |r| r.get(0),
                )
                .optional()?;
            match id {
                Some(id) => Some((id, c.path(id)?)),
                None => None,
            }
        }
        None => None,
    };
    let (id, path) = found.ok_or_else(no_folder)?;
    if path.is_empty() {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Choose a folder inside the top folder.",
        ));
    }
    if path.split(|b| *b == b'/').any(crate::places::ours) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "That is TidyDrive's own folder. It cannot be a Main folder.",
        ));
    }
    may_decide(c, &path)?;
    if !c.seen.is_owner() && c.seen.hidden_for_me(&path) {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "That folder is kept for the owner.",
        ));
    }
    if !home {
        return Ok((id, path, None));
    }
    let mains = rollup::main_paths(c.conn)?;
    let name = db::lossy(path.rsplit(|b| *b == b'/').next().unwrap_or(b""));
    // True words for each reader (UI review round 3, R3-2): the other Main folder is named only
    // to a reader who may see it, and "Remove that one first, or pick it instead" only to one
    // who may change it; anyone else is told to ask the owner.
    let nested = |m: &[u8], how: &str| -> Problem {
        let owner = &c.app.config.safety.owner_name;
        let text = if c.seen.inside(m) && !c.seen.hidden_for_me(m) {
            let shown = db::lossy(m).replace('/', " > ");
            if c.seen.may_decide(m) {
                format!(
                    "{name} {how} the Main folder {shown}. Remove that one first, or pick it instead."
                )
            } else {
                format!("{name} {how} the Main folder {shown}. Ask {owner}.")
            }
        } else {
            // Planning's words: what she can act on, naming no folder.
            format!("Another Main folder is in the way. Ask {owner}.")
        };
        problem(StatusCode::CONFLICT, &text)
    };
    if let Some(m) = mains
        .iter()
        .find(|m| m.as_slice() != path && crate::paths::below(&path, m))
    {
        return Err(nested(m, "is inside"));
    }
    if let Some(m) = mains
        .iter()
        .find(|m| m.as_slice() != path && crate::paths::below(m, &path))
    {
        return Err(nested(m, "holds"));
    }
    let twin = homes::twin(c.conn, c.app.root_id, &path)?;
    if let Some(t) = &twin {
        // The twin stops being a Main folder, so it is a change there too: family may make it
        // only when the twin is in their own folders.
        twin_may_change(c, t)?;
    }
    Ok((id, path, twin))
}

async fn main_preview(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(ask): Json<MainAsk>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let mut c = Ctx::new(conn, app, seen)?;
        let (id, path, twin) = label_checks(&mut c, ask.dir, ask.main)?;
        let mut mains = rollup::main_paths(conn)?;
        if ask.main {
            mains.retain(|m| Some(m) != twin.as_ref());
            mains.push(path.clone());
        } else {
            mains.retain(|m| *m != path);
        }
        let before = c.roll.clone();
        let after = rollup::get(conn, app.root_id, &mains, &c.seen.scope)?;
        let rows = change_rows(&mut c, &before, &after)?;
        Ok(Json(json!({
            "id": id, "path": folder_word(&path), "changes": rows,
            "twin": twin.filter(|t| c.seen.inside(t)).map(|t| folder_word(&t)),
            "files": after.count(id).files,
        })))
    })
    .await
}

#[derive(Deserialize)]
struct MainSet {
    dir: i64,
    main: bool,
    /// For Undo: the label the folder had before, given back exactly.
    #[serde(default)]
    back_to: Option<String>,
}

/// What a person asks of a folder's label: a label (None: take it back to no label at all, the
/// Undo of a first label), and whether it is an Undo.
pub(crate) struct LabelAsk {
    pub dir: i64,
    pub label: Option<Label>,
    /// A Main folder that is nearly the same stops being one (else the answer says so).
    pub instead: bool,
    /// Only show what it would change.
    pub preview: bool,
    pub undo: bool,
}

/// What setting a label did.
pub(crate) struct Labelled {
    pub id: i64,
    pub path: Vec<u8>,
    pub change: Change,
    pub was: Option<String>,
    pub twin: Option<Vec<u8>>,
    pub text: String,
    /// The highest folders whose mark changed, as rows for the pages.
    pub rows: Vec<Value>,
}

/// THE one way a folder's label is set or taken back (handover 12 section Y), behind
/// /api/main/set (the Decide box, Make and Remove Main folder, Undo) and /api/homes/set (Main
/// folders, Two panels): the same checks (`label_checks`), `homes::set` or `homes::clear`, the
/// same History line (`label`) with what Undo gives back, and the marks at once without a
/// scan. Nothing moves.
pub(crate) fn label_folder(
    conn: &Connection,
    app: &App,
    seen: Seen,
    ask: LabelAsk,
) -> Result<Labelled, Problem> {
    let mut c = Ctx::new(conn, app, seen)?;
    let (id, path, twin) = label_checks(&mut c, ask.dir, ask.label == Some(Label::Home))?;
    let was = c.labels.get(&path).cloned();
    let before = c.roll.clone();
    let who_name = c.seen.who.name(app.engine.owner());
    let change = match ask.label {
        None => {
            if !homes::clear(conn, &app.config, app.root_id, &path)? {
                return Err(problem(
                    StatusCode::CONFLICT,
                    "The folder is like that already.",
                ));
            }
            Change::Done { settled: true }
        }
        Some(label) => homes::set(
            conn,
            &app.config,
            app.root_id,
            &path,
            homes::Wish {
                label,
                instead: ask.instead,
                preview: ask.preview,
            },
            &who_name,
        )?,
    };
    match &change {
        Change::Same => {
            return Err(problem(
                StatusCode::CONFLICT,
                "The folder is like that already.",
            ));
        }
        Change::Twin(_) => {
            return Err(problem(
                StatusCode::CONFLICT,
                "Another Main folder is nearly the same. Only one of them can be a Main folder.",
            ));
        }
        Change::Preview { .. } => {
            return Ok(Labelled {
                id,
                path,
                change,
                was,
                twin,
                text: String::new(),
                rows: Vec::new(),
            });
        }
        Change::Done { .. } => {}
    }
    let mains = rollup::main_paths(conn)?;
    let after = rollup::get(conn, app.root_id, &mains, &c.seen.scope)?;
    c.roll = after.clone();
    let rows = change_rows(&mut c, &before, &after)?;
    let shown = folder_word(&path);
    let text = match (ask.undo, ask.label) {
        (true, _) | (false, None) => {
            format!("{who_name} took back the change to {shown}: nothing moved.")
        }
        (false, Some(Label::Home)) => {
            format!("{who_name} made {shown} a Main folder. Nothing moved.")
        }
        (false, Some(Label::Old)) => {
            format!("{who_name} said {shown} holds old copies. Nothing moved.")
        }
        _ => format!("{who_name} said {shown} is not a Main folder. Nothing moved."),
    };
    app.engine.log(
        Some(conn),
        &who_name,
        "label",
        "",
        &text,
        json!({"path": shown, "label": ask.label.map(Label::word), "was": was, "twin": twin.as_ref().map(|t| folder_word(t))}),
    )?;
    tracing::info!(label = ask.label.map(Label::word), "folder label set");
    Ok(Labelled {
        id,
        path,
        change,
        was,
        twin,
        text,
        rows,
    })
}

async fn main_set(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    Json(ask): Json<MainSet>,
) -> Answer {
    with_db(&app, move |conn, app| {
        let seen = seen(conn, caller, access)?;
        let label = match (&ask.back_to, ask.main) {
            (Some(word), _) if word == "none" => None,
            (Some(word), _) => Some(
                Label::from_word(word)
                    .ok_or_else(|| problem(StatusCode::BAD_REQUEST, "There is no such label."))?,
            ),
            (None, true) => Some(Label::Home),
            (None, false) => Some(Label::Undecided),
        };
        let done = label_folder(
            conn,
            app,
            seen,
            LabelAsk {
                dir: ask.dir,
                label,
                instead: true,
                preview: false,
                undo: ask.back_to.is_some(),
            },
        )?;
        let name = db::lossy(done.path.rsplit(|b| *b == b'/').next().unwrap_or(b""));
        tracing::info!(main = ask.main, "main folder set");
        Ok(Json(json!({
            "ok": true, "id": done.id, "name": name, "was": done.was.unwrap_or_else(|| "none".into()),
            "changes": done.rows, "text": done.text, "twin": done.twin.map(|t| folder_word(&t)),
        })))
    })
    .await
}
