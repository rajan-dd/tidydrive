//! Protect marks: kept in the index and, as a small file beside it, outside it. A mark goes
//! away only when the admin removes it; no scan, restart, export or new index clears one.

use crate::config::Config;
use crate::findings::View;
use crate::paths::within;
use crate::scan::groups::{self, Scope, Touched};
use crate::shield::{MarkKind, folder_word, parent};
use crate::{beside, db, homes, leave, trust};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const NOTE: &str =
    "What TidyDrive must never suggest for removal. TidyDrive writes this file; do not edit it.";

/// One mark in the file beside the index. `pathHex` counts; `path` is for a person to read.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    key: String,
    kind: String,
    path: String,
    path_hex: String,
    hash: Option<String>,
    size: Option<i64>,
    mtime_ns: Option<i64>,
    files_then: i64,
    set_by: String,
    set: i64,
}

#[derive(Serialize, Deserialize)]
struct SavedFile {
    note: String,
    version: u32,
    marks: Vec<Saved>,
}

/// A new mark, already looked up in the index.
pub struct NewMark {
    pub kind: MarkKind,
    pub path: Vec<u8>,
    pub hash: Option<Vec<u8>>,
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
}

// ---- The version: a number that goes up whenever something more must stay ----

pub fn version(conn: &Connection) -> Result<i64> {
    Ok(db::setting(conn, "shield_version")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0))
}

pub fn raise_version(conn: &Connection) -> Result<()> {
    db::set_setting(conn, "shield_version", &(version(conn)? + 1).to_string())
}

// ---- Start ----

/// Called at every start: takes back marks from the file, writes the file again, and settles
/// the findings when the marks or the rules changed.
pub fn start(conn: &mut Connection, config: &Config, root_id: i64) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let have: i64 = tx.query_row("SELECT count(*) FROM protect_marks", [], |r| r.get(0))?;
    let path = config.marks_path();
    let saved = beside::take(&path, read_file(&path), have > 0)?;
    let mut back = 0;
    for mark in saved {
        back += take_back(&tx, &mark)?;
    }
    let left_back = leave::start(&tx, config)?;
    let labels_back = homes::start(&tx, config)?;
    trust::start(&tx, config)?;
    let rules = format!("{:?}", config.root.leave_rules());
    let rules_changed = db::setting(&tx, "leave_rules")?.as_deref() != Some(&rules);
    if rules_changed {
        db::set_setting(&tx, "leave_rules", &rules)?;
    }
    if back > 0 || left_back || labels_back || rules_changed {
        raise_version(&tx)?;
    }
    if groups::settle_if_ready(&tx, &config.root, root_id, Scope::All)? {
        homes::propose_once(&tx, &config.root, root_id)?;
    }
    write_file(&tx, &config.marks_path())?;
    tx.commit()?;
    if back > 0 {
        tracing::info!(marks = back, "Protect marks taken back from the file");
    }
    Ok(())
}

fn take_back(tx: &Connection, mark: &Saved) -> Result<usize> {
    let hash = mark.hash.as_deref().map(hex::decode).transpose()?;
    let path = hex::decode(&mark.path_hex)?;
    if mark.kind == MarkKind::Same.word() && hash.is_none() {
        bail!("a Protect mark in the file has no content hash");
    }
    let generation: i64 =
        tx.query_row("SELECT coalesce(max(generation),0) FROM runs", [], |r| {
            r.get(0)
        })?;
    Ok(tx.execute(
        "INSERT INTO protect_marks(mark_key,kind,path,hash,size,mtime_ns,files_then,generation,set_by,created)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(mark_key) DO NOTHING",
        params![
            mark.key, mark.kind, path, hash, mark.size, mark.mtime_ns, mark.files_then, generation,
            mark.set_by, mark.set
        ],
    )?)
}

/// The marks in the file; none when there is no file yet.
fn read_file(path: &Path) -> Result<Vec<Saved>> {
    let Some(text) = beside::read_text(path)? else {
        return Ok(Vec::new());
    };
    let file: SavedFile = serde_json::from_slice(&text)?;
    if file.version != 1 {
        bail!("it was written by a newer TidyDrive");
    }
    for mark in &file.marks {
        // Asked here, not where a mark is taken back: `beside::take` then decides about the file.
        let hash = mark.hash.as_deref().map(hex::decode);
        let bad_hash =
            matches!(hash, Some(Err(_))) || (hash.is_none() && mark.kind == MarkKind::Same.word());
        if MarkKind::from_word(&mark.kind).is_none()
            || hex::decode(&mark.path_hex).is_err()
            || bad_hash
        {
            bail!("it holds a mark that this TidyDrive does not know");
        }
    }
    Ok(file.marks)
}

pub fn count_in_file(path: &Path) -> Result<usize> {
    Ok(read_file(path)?.len())
}

/// Writes the protection file again from the index, after paths changed.
pub fn save_marks(conn: &Connection, config: &Config) -> Result<()> {
    write_file(conn, &config.marks_path())
}

fn write_file(conn: &Connection, path: &Path) -> Result<()> {
    let marks: Vec<Saved> = conn
        .prepare(
            "SELECT mark_key,kind,path,hash,size,mtime_ns,files_then,set_by,created FROM protect_marks ORDER BY id",
        )?
        .query_map([], |r| {
            let path: Vec<u8> = r.get(2)?;
            let hash: Option<Vec<u8>> = r.get(3)?;
            Ok(Saved {
                key: r.get(0)?,
                kind: r.get(1)?,
                path: db::lossy(&path),
                path_hex: hex::encode(&path),
                hash: hash.map(hex::encode),
                size: r.get(4)?,
                mtime_ns: r.get(5)?,
                files_then: r.get(6)?,
                set_by: r.get(7)?,
                set: r.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    beside::write_json(
        path,
        &SavedFile {
            note: NOTE.into(),
            version: 1,
            marks,
        },
    )
}

/// A name of its own for something the admin set.
pub fn new_key() -> String {
    let mut secret = [0u8; 16];
    rand::fill(&mut secret);
    hex::encode(secret)
}

// ---- Changes ----

/// What came of a change: false when the figures wait for the end of a scan.
pub type Settled = bool;

/// Sets a mark. None when the same mark is already there.
pub fn add(
    conn: &Connection,
    config: &Config,
    root_id: i64,
    mark: &NewMark,
    set_by: &str,
) -> Result<Option<Settled>> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let current = groups::is_settled(&tx, &config.root)?;
    let same_kind = mark.kind == MarkKind::Same;
    let there: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM protect_marks WHERE kind=?1 AND CASE WHEN ?4 THEN hash=?3 ELSE path=?2 END)",
        params![mark.kind.word(), mark.path, mark.hash, same_kind],
        |r| r.get(0),
    )?;
    if there {
        return Ok(None);
    }
    let generation: i64 =
        tx.query_row("SELECT coalesce(max(generation),0) FROM runs", [], |r| {
            r.get(0)
        })?;
    tx.execute(
        "INSERT INTO protect_marks(mark_key,kind,path,hash,size,mtime_ns,generation,set_by,created)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            new_key(),
            mark.kind.word(),
            mark.path,
            mark.hash,
            mark.size,
            mark.mtime_ns,
            generation,
            set_by,
            db::now()
        ],
    )?;
    let id = tx.last_insert_rowid();
    let now = files_now(
        &tx,
        root_id,
        mark.kind,
        &mark.path,
        mark.hash.as_deref(),
        "",
    )?;
    tx.execute(
        "UPDATE protect_marks SET files_then=?2 WHERE id=?1",
        params![id, now.files],
    )?;
    raise_version(&tx)?;
    let scope = scope(
        &tx,
        root_id,
        current,
        mark.kind,
        &mark.path,
        mark.hash.as_deref(),
    )?;
    finish(tx, config, root_id, scope).map(Some)
}

/// Removes a mark. None when there is no such mark.
pub fn remove(
    conn: &Connection,
    config: &Config,
    root_id: i64,
    id: i64,
) -> Result<Option<Settled>> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let current = groups::is_settled(&tx, &config.root)?;
    let row: Option<(String, Vec<u8>, Option<Vec<u8>>)> = tx
        .query_row(
            "SELECT kind,path,hash FROM protect_marks WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((word, path, hash)) = row else {
        return Ok(None);
    };
    tx.execute("DELETE FROM protect_marks WHERE id=?1", [id])?;
    let kind = MarkKind::from_word(&word).unwrap_or(MarkKind::Tree);
    let scope = scope(&tx, root_id, current, kind, &path, hash.as_deref())?;
    finish(tx, config, root_id, scope).map(Some)
}

/// The findings a mark can have an effect on.
fn scope(
    tx: &Connection,
    root_id: i64,
    current: bool,
    kind: MarkKind,
    path: &[u8],
    hash: Option<&[u8]>,
) -> Result<Scope> {
    if !current {
        return Ok(Scope::All);
    }
    let mut touched = Touched::default();
    match kind {
        MarkKind::Folder | MarkKind::Tree => touched.trees.push(path.to_vec()),
        MarkKind::Same => touched.hashes.extend(hash.map(<[u8]>::to_vec)),
        MarkKind::Copy => {
            // The content it has now; the one it had when it was marked may be another.
            let (dir, name) = split(path);
            if let Some(dir) = db::dir_at(tx, root_id, dir)? {
                let now: Option<Option<Vec<u8>>> = tx
                    .query_row(
                        "SELECT full_hash FROM files WHERE dir_id=?1 AND name=?2",
                        params![dir, name],
                        |r| r.get(0),
                    )
                    .optional()?;
                touched.hashes.extend(now.flatten());
            }
        }
    }
    Ok(Scope::Touched(touched))
}

fn finish(tx: Transaction, config: &Config, root_id: i64, scope: Scope) -> Result<Settled> {
    let settled = groups::settle_if_ready(&tx, &config.root, root_id, scope)?;
    write_file(&tx, &config.marks_path())?;
    tx.commit()?;
    Ok(settled)
}

// ---- What the Protected page shows ----

#[derive(Default)]
struct Now {
    /// The marked file or folder itself is there.
    there: bool,
    changed: bool,
    files: i64,
    bytes: i64,
    /// For folders: files that disappeared, and files new or changed, since the mark.
    gone: i64,
    newer: i64,
}

/// The newest finished scan; files from it that are not gone count as present.
fn last_done(conn: &Connection, root_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?)
}

fn split(path: &[u8]) -> (&[u8], &[u8]) {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => (&path[..cut], &path[cut + 1..]),
        None => (b"", path),
    }
}

fn files_now(
    conn: &Connection,
    root_id: i64,
    kind: MarkKind,
    path: &[u8],
    hash: Option<&[u8]>,
    only: &str,
) -> Result<Now> {
    let done = last_done(conn, root_id)?;
    let mut now = Now::default();
    match kind {
        MarkKind::Copy => {
            let (dir, name) = split(path);
            if let Some(dir) = db::dir_at(conn, root_id, dir)? {
                let row: Option<i64> = conn
                    .query_row(
                        "SELECT size FROM files WHERE dir_id=?1 AND name=?2 AND status<>'gone' AND generation>=?3",
                        params![dir, name, done],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(size) = row {
                    (now.there, now.files, now.bytes) = (true, 1, size);
                }
            }
        }
        MarkKind::Same => {
            (now.files, now.bytes) = conn.query_row(
                &format!(
                    "SELECT count(*),coalesce(sum(size),0) FROM files
                      WHERE full_hash=?1 AND status<>'gone' AND generation>=?2{only}"
                ),
                params![hash, done],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            now.there = now.files > 0;
        }
        MarkKind::Folder | MarkKind::Tree => {
            if let Some(dir) = db::dir_at(conn, root_id, path)? {
                now.there = conn.query_row(
                    "SELECT generation>=?2 FROM dirs WHERE id=?1",
                    params![dir, done],
                    |r| r.get(0),
                )?;
                (now.files, now.bytes) = conn.query_row(
                    &format!(
                        "{} SELECT count(*),coalesce(sum(size),0) FROM files
                          WHERE dir_id IN (SELECT id FROM b) AND status<>'gone' AND generation>=?2{only}",
                        below(kind)
                    ),
                    params![dir, done],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
            }
        }
    }
    Ok(now)
}

/// Whether a folder is there, and the files and bytes in it and below.
/// (for a reader who is not the owner, without what is hidden; after `View::load_hidden`).
pub fn there(view: &View, path: &[u8]) -> Result<(bool, i64, i64)> {
    let now = files_now(
        view.conn,
        view.root_id,
        MarkKind::Tree,
        path,
        None,
        view.not_hidden(),
    )?;
    Ok((now.there, now.files, now.bytes))
}

fn below(kind: MarkKind) -> &'static str {
    if kind == MarkKind::Tree {
        "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)"
    } else {
        "WITH b(id) AS (SELECT ?1)"
    }
}

/// Every mark, and whether what it protects is still as it was. To a reader who is not the owner
/// a mark on a hidden thing is not told, and the figures of the others leave hidden things out.
pub fn list(view: &View) -> Result<Value> {
    Ok(json!({"rows": rows(view, true, |_, _, _| Ok(true))?}))
}

/// The marks on one file, or on one folder and on what is inside it (`inside`), so that a mark
/// can be removed where it shows. By the bytes of the paths and the content, as the shield
/// decides, never by words. The narrowest mark comes first. `figures`: with how what each covers
/// is now, which counts every file below it; without, only which marks there are.
/// None when the thing is not in the index.
pub fn on(view: &mut View, folder: bool, id: i64, figures: bool) -> Result<Option<Value>> {
    let conn = view.conn;
    let found: Option<(i64, Option<Vec<u8>>, Option<Vec<u8>>)> = conn
        .query_row(
            if folder {
                "SELECT id,NULL,NULL FROM dirs WHERE id=?1 AND root_id=?2"
            } else {
                "SELECT f.dir_id,f.name,f.full_hash FROM files f JOIN dirs d ON d.id=f.dir_id
                  WHERE f.id=?1 AND d.root_id=?2"
            },
            [id, view.root_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((dir, name, content)) = found else {
        return Ok(None);
    };
    let path = view.paths.bytes(conn, dir, name.as_deref())?;
    let whole = |kind: MarkKind, mark: &[u8], hash: Option<&[u8]>| match kind {
        MarkKind::Tree => within(&path, mark),
        _ if folder => false,
        MarkKind::Copy => path == mark,
        MarkKind::Same => hash.is_some() && hash == content.as_deref(),
        MarkKind::Folder => parent(&path) == mark,
    };
    let done = last_done(conn, view.root_id)?;
    let inside = |kind: MarkKind, mark: &[u8], hash: Option<&[u8]>| -> Result<bool> {
        Ok(match kind {
            _ if !folder => false,
            MarkKind::Tree | MarkKind::Folder => within(mark, &path),
            MarkKind::Copy => within(parent(mark), &path),
            MarkKind::Same => conn
                .prepare_cached(
                    "WITH RECURSIVE up(id) AS (
                       SELECT dir_id FROM files WHERE full_hash=?1 AND status<>'gone' AND generation>=?3
                       UNION SELECT d.parent_id FROM dirs d JOIN up ON d.id=up.id)
                     SELECT EXISTS(SELECT 1 FROM up WHERE id=?2)",
                )?
                .query_row(params![hash, id, done], |r| r.get(0))?,
        })
    };
    let mut covering = rows(view, figures, |k, p, h| Ok(whole(k, p, h)))?;
    let mut below = rows(view, figures, |k, p, h| {
        Ok(!whole(k, p, h) && inside(k, p, h)?)
    })?;
    for list in [&mut covering, &mut below] {
        list.sort_by_key(|m| {
            let rank = ["copy", "same", "folder", "tree"]
                .iter()
                .position(|k| m["kind"] == *k);
            let path = m["path"].as_str().unwrap_or_default();
            // The top folder is told in words, and it is the widest of all.
            let deep = if path == folder_word(b"") {
                0
            } else {
                path.split('/').count()
            };
            (rank, std::cmp::Reverse(deep))
        });
    }
    Ok(Some(json!({"rows": covering, "inside": below})))
}

/// The marks that `take` says yes to, the newest first.
fn rows(
    view: &View,
    figures: bool,
    take: impl Fn(MarkKind, &[u8], Option<&[u8]>) -> Result<bool>,
) -> Result<Vec<Value>> {
    let (conn, root_id) = (view.conn, view.root_id);
    view.load_hidden()?;
    let only = view.not_hidden();
    type Row = (
        i64,
        String,
        Vec<u8>,
        Option<Vec<u8>>,
        Option<i64>,
        Option<i64>,
        i64,
        i64,
        String,
        i64,
    );
    let marks: Vec<Row> = conn
        .prepare(
            "SELECT id,kind,path,hash,size,mtime_ns,files_then,generation,set_by,created FROM protect_marks
              ORDER BY created DESC,id DESC",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?,
                r.get(7)?, r.get(8)?, r.get(9)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (id, word, path, hash, size, mtime_ns, then, generation, set_by, created) in marks {
        if view.hides(&path) {
            continue;
        }
        let kind = MarkKind::from_word(&word).unwrap_or(MarkKind::Tree);
        if !take(kind, &path, hash.as_deref())? {
            continue;
        }
        if !figures {
            out.push(json!({"id": id, "kind": word, "path": folder_word(&path)}));
            continue;
        }
        let mut now = files_now(conn, root_id, kind, &path, hash.as_deref(), only)?;
        // How many there were, less those out of sight now: so nothing tells of these, and what
        // is said to be fewer is fewer by true ones only.
        let then = if view.others() {
            let all = files_now(conn, root_id, kind, &path, hash.as_deref(), "")?;
            (then - (all.files - now.files)).max(0)
        } else {
            then
        };
        match kind {
            MarkKind::Copy if now.there => {
                let (dir, name) = split(&path);
                let dir = db::dir_at(conn, root_id, dir)?;
                now.changed = conn.query_row(
                    "SELECT coalesce((size<>?3 OR mtime_ns<>?4)
                        AND (full_hash IS NULL OR ?5 IS NULL OR full_hash<>?5),0)
                       FROM files WHERE dir_id=?1 AND name=?2",
                    params![dir, name, size, mtime_ns, hash],
                    |r| r.get(0),
                )?;
            }
            MarkKind::Folder | MarkKind::Tree => {
                if let Some(dir) = db::dir_at(conn, root_id, &path)? {
                    (now.gone, now.newer) = conn.query_row(
                        &format!(
                            "{} SELECT coalesce(sum(status='gone' AND generation>=?2),0),
                                    coalesce(sum(status<>'gone' AND ctime_ns>=?3),0)
                               FROM files WHERE dir_id IN (SELECT id FROM b){only}",
                            below(kind)
                        ),
                        params![dir, generation, created.saturating_mul(1_000_000_000)],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?;
                }
            }
            _ => {}
        }
        let state = if !now.there {
            "gone"
        } else if now.changed {
            "changed"
        } else if now.gone > 0 || (kind == MarkKind::Same && now.files < then) {
            "fewer"
        } else {
            "ok"
        };
        out.push(json!({
            "id": id, "kind": word, "path": folder_word(&path), "state": state,
            "files": now.files, "bytes": now.bytes, "filesThen": then,
            "gone": now.gone, "newer": now.newer, "setBy": set_by, "created": created,
        }));
    }
    Ok(out)
}
