//! What the pages show, read from the index. Hidden findings never leave this module.

use crate::config::RootConfig;
use crate::db::{self, Paths};
use crate::homes::Totals;
use crate::marks::NewMark;
use crate::rollup::{self, Rollup, Scope};
use crate::scan::groups::find_hidden;
use crate::shield::{MarkKind, Reason, Shield, Why, folder_word};
use crate::web_safe::Access;
use anyhow::Result;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::sync::Arc;

pub const PAGE: i64 = 50;
/// With something to remove, or with everything protected or left alone, or waiting.
const SHOWN: &str = "g.hidden=0 AND g.nested=0 AND (g.reclaimable>0 OR g.guard<>'')";

/// Added to a query over `files` for a reader who is not the owner; after `load_hidden`.
pub(crate) const NOT_HIDDEN: &str = " AND dir_id NOT IN (SELECT id FROM temp.hidden_dirs) AND id NOT IN (SELECT id FROM temp.hidden_files)";

pub struct View<'a> {
    pub conn: &'a Connection,
    pub root_id: i64,
    pub root_path: String,
    pub paths: Paths,
    pub shield: Shield,
    /// The hidden prefixes, when the reader is not the owner (`for_reader`): what is at or below
    /// one is then in no name, no number and no word. None: the owner reads.
    pub(crate) hidden: Option<Vec<Vec<String>>>,
    rolled: OnceCell<Arc<Rollup>>,
}

/// The choices on the Findings page.
#[derive(Default)]
pub struct Choice<'c> {
    pub kind: &'c str,
    pub min: i64,
    pub ext: &'c str,
    pub prefix: &'c str,
    /// Also show findings where nothing can go because of leave-alone rules.
    pub left_alone: bool,
    /// "sure", "probably", "check" or "both"; empty for all.
    pub confidence: &'c str,
    pub page: i64,
}

pub struct Member {
    pub item: i64,
    /// The folder itself, or the folder a file is in.
    pub dir: i64,
    pub why: Why,
    pub path: Vec<u8>,
    pub size: i64,
    pub mtime_ns: i64,
    pub files: i64,
    status: String,
    pub role: String,
    inode: i64,
    hash: Option<Vec<u8>>,
}

fn reason_json(reason: &Option<Reason>) -> Value {
    match reason {
        Some(r) => json!({"label": r.label, "inside": r.inside}),
        None => Value::Null,
    }
}

fn seconds(ns: i64) -> i64 {
    ns.div_euclid(1_000_000_000)
}

impl<'a> View<'a> {
    pub fn new(conn: &'a Connection, root: &RootConfig, root_id: i64) -> Result<View<'a>> {
        let root_path = conn.query_row("SELECT path FROM roots WHERE id=?1", [root_id], |r| {
            r.get(0)
        })?;
        Ok(View {
            conn,
            root_id,
            root_path,
            paths: Paths::default(),
            shield: Shield::load(conn, root)?,
            hidden: None,
            rolled: OnceCell::new(),
        })
    }

    /// The same view for the person who asks. Only the owner and a viewer of everything reach
    /// these pages; hidden folders are the owner's, so the viewer's answers are those of an
    /// Archive without them.
    pub fn for_reader(mut self, access: Access) -> Result<View<'a>> {
        self.hidden = match access {
            Access::Owner => None,
            _ => Some(db::hidden_keys(self.conn)?),
        };
        Ok(self)
    }

    /// The reader is not the owner.
    pub(crate) fn others(&self) -> bool {
        self.hidden.is_some()
    }

    /// What a query over `files` adds for this reader; after `load_hidden`.
    pub(crate) fn not_hidden(&self) -> &'static str {
        if self.others() { NOT_HIDDEN } else { "" }
    }

    /// At or below a hidden prefix, for a reader who is not the owner.
    pub(crate) fn hides(&self, path: &[u8]) -> bool {
        self.hidden
            .as_ref()
            .is_some_and(|h| db::under_prefix(path, h))
    }

    /// The counts of the whole Archive without its hidden folders, the same for one answer.
    pub(crate) fn roll(&self) -> Result<Arc<Rollup>> {
        if let Some(roll) = self.rolled.get() {
            return Ok(roll.clone());
        }
        let mains = rollup::main_paths(self.conn)?;
        let roll = rollup::get(self.conn, self.root_id, &mains, &Scope(None))?;
        Ok(self.rolled.get_or_init(|| roll).clone())
    }

    pub fn members(&mut self, group: i64, kind: &str, limit: i64) -> Result<Vec<Member>> {
        let sql = if kind == "file" {
            "SELECT f.dir_id,f.name,f.size,f.mtime_ns,1,f.status,m.role,f.ino,f.full_hash,
                    m.item_id,m.leave_label,m.mark_label,m.inside
               FROM group_members m JOIN files f ON f.id=m.item_id WHERE m.group_id=?1
               ORDER BY m.role<>'keep', m.role IN ('link','protected','leave'), m.item_id LIMIT ?2"
        } else {
            "SELECT m.item_id,NULL,d.total_size,d.mtime_ns,d.file_count,
                    CASE WHEN d.generation=(SELECT max(generation) FROM dirs) THEN 'ok' ELSE 'gone' END,
                    m.role,0,d.fingerprint,m.item_id,m.leave_label,m.mark_label,m.inside
               FROM group_members m JOIN dirs d ON d.id=m.item_id WHERE m.group_id=?1
               ORDER BY m.role<>'keep', m.role IN ('link','protected','leave'), m.item_id LIMIT ?2"
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![group, limit])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let name: Option<Vec<u8>> = r.get(1)?;
            let path = self.paths.bytes(self.conn, r.get(0)?, name.as_deref())?;
            let hash: Option<Vec<u8>> = r.get(8)?;
            // Straight from the rules and marks, so that a mark set during a scan shows at
            // once; what a folder holds inside comes from the last time it was worked out.
            let mut why = match name {
                Some(_) => self.shield.file(&path, hash.as_deref()),
                None => self.shield.whole_folder(&path),
            };
            let inside: i64 = r.get(12)?;
            let held = |label: Option<String>, bit: i64| {
                label.filter(|_| inside & bit != 0).map(|label| Reason {
                    label,
                    inside: true,
                })
            };
            why.leave = why.leave.or(held(r.get(10)?, 1));
            why.mark = why.mark.or(held(r.get(11)?, 2));
            out.push(Member {
                item: r.get(9)?,
                dir: r.get(0)?,
                why,
                path,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                files: r.get(4)?,
                status: r.get(5)?,
                role: r.get(6)?,
                inode: r.get(7)?,
                hash,
            });
        }
        Ok(out)
    }

    fn summary(&mut self, id: i64, kind: &str) -> Result<Value> {
        let mut out = self.conn.query_row(
            "SELECT members,unit_size,file_count,reclaimable,keeper_reason,guard,rule,confidence,waiting
               FROM shown_groups WHERE id=?1",
            [id],
            |r| {
                Ok(json!({
                    "id": id, "kind": kind, "members": r.get::<_, i64>(0)?, "size": r.get::<_, i64>(1)?,
                    "files": r.get::<_, i64>(2)?, "reclaimable": r.get::<_, i64>(3)?,
                    "reason": r.get::<_, String>(4)?, "guard": r.get::<_, String>(5)?,
                    "rule": r.get::<_, String>(6)?, "confidence": r.get::<_, String>(7)?,
                    "waiting": r.get::<_, i64>(8)?,
                }))
            },
        )?;
        let first = self.members(id, kind, 2)?;
        let (extra, marked, left): (i64, i64, i64) = self.conn.query_row(
            // The same copies as the space counts: a folder inside an extra folder is counted there.
            "SELECT coalesce(sum(role='extra' OR (role='in_extra' AND ?2='file')),0),
                    count(mark_label),count(leave_label)
               FROM group_members WHERE group_id=?1",
            params![id, kind],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        // Files, not names (file 15 F2): the names of one extra file are one extra copy, and
        // the names of the kept file are no copy at all.
        let (extra, names, kept_names): (i64, i64, i64) = if kind == "file" {
            self.conn.query_row(
                "SELECT count(DISTINCT CASE WHEN m.role IN ('extra','in_extra') THEN f.dev||' '||f.ino END),
                        count(*), coalesce(sum(m.role='link'),0)
                   FROM group_members m JOIN files f ON f.id=m.item_id WHERE m.group_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
        } else {
            (extra, 0, 0)
        };
        out["extra"] = json!(extra);
        out["names"] = json!(names);
        out["keptNames"] = json!(kept_names);
        out["protected"] = json!(marked);
        out["left"] = json!(left);
        out["keep"] = json!(first.first().map(|m| db::lossy(&m.path)));
        out["other"] = json!(first.get(1).map(|m| db::lossy(&m.path)));
        Ok(out)
    }

    fn summaries(&mut self, sql: &str, values: Vec<Sql>) -> Result<Vec<Value>> {
        let rows: Vec<(i64, String)> = self
            .conn
            .prepare(sql)?
            .query_map(params_from_iter(values), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|(id, kind)| self.summary(id, &kind))
            .collect()
    }

    pub fn home(&mut self) -> Result<Value> {
        let totals = Totals::read(self.conn)?;
        // What is in the Safe Bin already cannot be freed again.
        self.load_binned()?;
        let (sure_binned, probably_binned): (i64, i64) = self.conn.query_row(
            "SELECT coalesce(sum(CASE WHEN confidence='sure' THEN binned END),0),
                    coalesce(sum(CASE WHEN confidence<>'sure' THEN binned END),0)
               FROM (SELECT g.confidence, min(g.reclaimable, g.unit_size*count(DISTINCT f.dev||' '||f.ino)) AS binned
                       FROM binned_files b JOIN files f ON f.id=b.id
                       JOIN group_members m ON m.item_id=f.id AND m.role IN ('extra','in_extra')
                       JOIN shown_groups g ON g.id=m.group_id AND g.kind='file' AND g.hidden=0
                      GROUP BY g.id)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let probably = totals.probably - probably_binned;
        let (space, waiting) = (totals.sure - sure_binned + probably, totals.waiting);
        let check: i64 = self.conn.query_row(
            &format!("SELECT count(*) FROM shown_groups g WHERE {SHOWN} AND g.guard='check'"),
            [],
            |r| r.get(0),
        )?;
        let count = |kind: &str| -> Result<i64> {
            Ok(self.conn.query_row(
                &format!(
                    "SELECT count(*) FROM shown_groups g WHERE {SHOWN} AND g.reclaimable>0 AND kind=?1"
                ),
                [kind],
                |r| r.get(0),
            )?)
        };
        let (folders, files) = (count("folder")?, count("file")?);
        // How many are in hidden folders is the owner's to know.
        let hidden: i64 = if self.others() {
            0
        } else {
            self.conn.query_row(
                "SELECT count(*) FROM shown_groups WHERE hidden=1",
                [],
                |r| r.get(0),
            )?
        };
        let top = self.summaries(
            &format!("SELECT g.id,g.kind FROM shown_groups g WHERE {SHOWN} AND g.reclaimable>0 ORDER BY g.reclaimable DESC,g.id LIMIT 5"),
            vec![],
        )?;
        let (protected, left): (i64, i64) = self.conn.query_row(
            &format!("SELECT coalesce(sum(g.guard='protected'),0),coalesce(sum(g.guard='leave'),0) FROM shown_groups g WHERE {SHOWN}"),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let marks = self
            .conn
            .prepare("SELECT path FROM protect_marks")?
            .query_map([], |r| r.get::<_, Vec<u8>>(0))?
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .filter(|p| !self.hides(p))
            .count();
        self.load_hidden()?;
        let (seen_files, seen_bytes): (i64, i64) = self.conn.query_row(
            &format!(
                "SELECT count(*),coalesce(sum(size),0) FROM files WHERE status<>'gone'{}",
                self.not_hidden()
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(json!({
            "marks": marks, "allProtected": protected, "leftAlone": left,
            "seenFiles": seen_files, "seenBytes": seen_bytes,
            "waiting": waiting, "probably": probably, "check": check,
            "space": space, "folders": folders, "files": files, "hidden": hidden, "top": top,
            "lastScan": self.last_scan()?,
        }))
    }

    pub fn last_scan(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT max(finished) FROM runs WHERE state='done' AND root_id=?1 AND scope IS NULL",
            [self.root_id],
            |r| r.get(0),
        )?)
    }

    /// The folder a typed prefix means, or None when there is no such folder.
    pub fn dir_named(&self, prefix: &str) -> Result<Option<i64>> {
        let below = prefix
            .strip_prefix(self.root_path.as_str())
            .unwrap_or(prefix);
        db::dir_at(self.conn, self.root_id, below.as_bytes())
    }

    pub fn list(&mut self, choice: &Choice) -> Result<Value> {
        let Choice {
            kind,
            min,
            ext,
            prefix,
            left_alone,
            confidence,
            page,
        } = *choice;
        let mut filter = format!("{SHOWN} AND g.unit_size>=?");
        let mut values: Vec<Sql> = vec![min.into()];
        if kind == "file" || kind == "folder" {
            filter.push_str(" AND g.kind=?");
            values.push(kind.to_string().into());
        }
        match confidence {
            "sure" | "probably" => {
                filter.push_str(" AND g.confidence=? AND g.reclaimable>0");
                values.push(confidence.to_string().into());
            }
            "check" | "both" => {
                filter.push_str(" AND g.guard=?");
                values.push(confidence.to_string().into());
            }
            _ => {}
        }
        if !ext.is_empty() {
            // A file type can only describe files.
            filter.push_str(
                " AND g.kind='file' AND EXISTS(SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id
                   WHERE m.group_id=g.id AND f.ext=?)",
            );
            values.push(ext.trim_start_matches('.').to_lowercase().into());
        }
        if !prefix.trim_matches('/').is_empty() {
            let Some(dir) = self.dir_named(prefix)? else {
                return Ok(
                    json!({"rows": [], "total": 0, "space": 0, "page": 0, "pages": 0, "leftAlone": 0, "noSuchFolder": true}),
                );
            };
            self.conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS wanted(id INTEGER PRIMARY KEY); DELETE FROM wanted;",
            )?;
            self.conn.execute(
                "INSERT INTO wanted WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL
                   SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b",
                [dir],
            )?;
            filter.push_str(
                " AND ((g.kind='folder' AND EXISTS(SELECT 1 FROM group_members m
                     WHERE m.group_id=g.id AND m.item_id IN (SELECT id FROM wanted)))
                   OR (g.kind='file' AND EXISTS(SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id
                     WHERE m.group_id=g.id AND f.dir_id IN (SELECT id FROM wanted))))",
            );
        }
        let left: i64 = self.conn.query_row(
            &format!("SELECT count(*) FROM shown_groups g WHERE {filter} AND g.guard='leave'"),
            params_from_iter(values.clone()),
            |r| r.get(0),
        )?;
        if !left_alone {
            filter.push_str(" AND g.guard<>'leave'");
        }
        let (total, space): (i64, i64) = self.conn.query_row(
            &format!(
                "SELECT count(*),coalesce(sum(reclaimable),0) FROM shown_groups g WHERE {filter}"
            ),
            params_from_iter(values.clone()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let pages = (total + PAGE - 1) / PAGE;
        let page = page.clamp(0, (pages - 1).max(0));
        let rows = self.summaries(
            &format!(
                "SELECT g.id,g.kind FROM shown_groups g WHERE {filter}
                  ORDER BY g.reclaimable=0, g.kind DESC, g.reclaimable DESC, g.waiting DESC, g.id LIMIT {PAGE} OFFSET {}",
                page * PAGE
            ),
            values,
        )?;
        Ok(json!({
            "rows": rows, "total": total, "space": space, "page": page, "pages": pages, "leftAlone": left,
        }))
    }

    fn full_path(&self, m: &Member) -> Vec<u8> {
        let mut full = self.root_path.as_bytes().to_vec();
        full.push(b'/');
        full.extend(&m.path);
        full
    }

    /// Where a copy is when it, or a folder above it, waits in the Safe Bin: the index still
    /// lists it until the next scan, and the pages must not show it as if it were in its place.
    fn in_bin(&self, path: &[u8]) -> Option<Value> {
        let mut under = path.to_vec();
        under.push(b'/');
        // A path counts as binned only while nothing stands at it on the disk (planning BU):
        // the nearest bin row whose path is still empty on the disk.
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT batch,n,purge_after,only_copy,path FROM bin_items
                  WHERE state='in_bin' AND (path=?1 OR substr(?2,1,length(path)+1)=CAST(path||'/' AS BLOB))
                  ORDER BY length(path)",
            )
            .ok()?;
        let rows = stmt
            .query_map(params![path, under], |r| {
                Ok((
                    json!({
                        "batch": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?,
                        "purgeAfter": r.get::<_, Option<i64>>(2)?, "onlyCopy": r.get::<_, i64>(3)? != 0,
                    }),
                    r.get::<_, Vec<u8>>(4)?,
                ))
            })
            .ok()?;
        let root = std::path::Path::new(&self.root_path);
        rows.flatten()
            .find(|(_, at)| crate::safe::mirror::still_binned(root, at))
            .map(|(v, _)| v)
    }

    fn member_json(&self, m: &Member, with_hash: bool) -> Value {
        let full = self.full_path(m);
        let mut out = json!({
            "path": db::lossy(&m.path), "fullPath": db::lossy(&full),
            "oddName": std::str::from_utf8(&m.path).is_err(),
            "size": m.size, "modified": seconds(m.mtime_ns), "files": m.files,
            "status": m.status, "role": m.role, "item": m.item, "dir": m.dir,
            "leave": reason_json(&m.why.leave), "mark": reason_json(&m.why.mark),
        });
        if let Some(bin) = self.in_bin(&m.path) {
            out["bin"] = bin;
        }
        if with_hash {
            out["hash"] = json!(m.hash.as_ref().map(hex::encode));
            out["inode"] = json!(m.inode);
        }
        out
    }

    /// A finding by its row, nested or not; for the copies of a thing.
    pub fn one_any(&mut self, id: i64, kind: &str) -> Result<Option<Value>> {
        let there: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM shown_groups WHERE id=?1 AND kind=?2 AND hidden=0)",
            params![id, kind],
            |r| r.get(0),
        )?;
        if !there {
            return Ok(None);
        }
        let mut out = self.summary(id, kind)?;
        let members = self.members(id, kind, 2000)?;
        out["list"] = members.iter().map(|m| self.member_json(m, false)).collect();
        Ok(Some(out))
    }

    pub fn one(&mut self, id: i64) -> Result<Option<Value>> {
        let kind: Option<String> = self
            .conn
            .query_row(
                "SELECT kind FROM shown_groups g WHERE id=?1 AND hidden=0 AND (kind='file' OR nested=0)",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(kind) = kind else { return Ok(None) };
        let mut out = self.summary(id, &kind)?;
        let members = self.members(id, &kind, 2000)?;
        out["list"] = members.iter().map(|m| self.member_json(m, false)).collect();
        Ok(Some(out))
    }

    // ---- Protect ----

    /// Looks up what a Protect request means. None when it is not in the index or not to be seen.
    pub fn mark_for_copy(
        &mut self,
        kind: MarkKind,
        group: i64,
        item: i64,
        up: usize,
    ) -> Result<Option<NewMark>> {
        let found: Option<(String, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT g.kind,g.key_hash FROM shown_groups g JOIN group_members m ON m.group_id=g.id
                  WHERE g.id=?1 AND m.item_id=?2 AND g.hidden=0",
                [group, item],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((group_kind, hash)) = found else {
            return Ok(None);
        };
        let file: Option<(i64, Vec<u8>, i64, i64)> = if group_kind == "file" {
            self.conn
                .query_row(
                    "SELECT dir_id,name,size,mtime_ns FROM files WHERE id=?1",
                    [item],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?
        } else {
            None
        };
        match (kind, file) {
            (MarkKind::Copy | MarkKind::Same, Some((dir, name, size, mtime_ns))) => {
                let path = self.paths.bytes(self.conn, dir, Some(&name))?;
                Ok(Some(NewMark {
                    kind,
                    path,
                    hash: Some(hash),
                    size: Some(size),
                    mtime_ns: Some(mtime_ns),
                }))
            }
            (MarkKind::Copy | MarkKind::Same, None) => Ok(None),
            (MarkKind::Folder | MarkKind::Tree, file) => {
                let mut names = self.paths.names(self.conn, file.map_or(item, |f| f.0))?;
                if up > names.len() {
                    return Ok(None);
                }
                names.truncate(names.len() - up);
                self.mark_for_folder(kind, names.join(&b'/'))
            }
        }
    }

    fn mark_for_folder(&self, kind: MarkKind, path: Vec<u8>) -> Result<Option<NewMark>> {
        let Some(dir) = db::dir_at(self.conn, self.root_id, &path)? else {
            return Ok(None);
        };
        let closed = self.is_hidden(dir, 0)?;
        Ok((!closed).then_some(NewMark {
            kind,
            path,
            hash: None,
            size: None,
            mtime_ns: None,
        }))
    }

    /// The same for a path that was typed: a folder, or a file for the two file kinds.
    pub fn mark_for_path(&mut self, kind: MarkKind, typed: &str) -> Result<Option<NewMark>> {
        if matches!(kind, MarkKind::Folder | MarkKind::Tree) {
            let Some(dir) = self.dir_named(typed)? else {
                return Ok(None);
            };
            let path = self.paths.bytes(self.conn, dir, None)?;
            return self.mark_for_folder(kind, path);
        }
        let typed = typed.trim_end_matches('/');
        let (above, name) = typed.rsplit_once('/').unwrap_or(("", typed));
        let Some(dir) = self.dir_named(above)? else {
            return Ok(None);
        };
        let file: Option<(i64, i64, i64, Option<Vec<u8>>)> = self
            .conn
            .query_row(
                "SELECT id,size,mtime_ns,full_hash FROM files WHERE dir_id=?1 AND name=?2 AND status<>'gone'",
                params![dir, name.as_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((id, size, mtime_ns, hash)) = file else {
            return Ok(None);
        };
        if self.is_hidden(dir, id)? {
            return Ok(None);
        }
        Ok(Some(NewMark {
            kind,
            path: self.paths.bytes(self.conn, dir, Some(name.as_bytes()))?,
            hash,
            size: Some(size),
            mtime_ns: Some(mtime_ns),
        }))
    }

    /// True for a folder, or a file in it, that is never shown.
    pub fn is_hidden(&self, dir: i64, file: i64) -> Result<bool> {
        self.load_hidden()?;
        self.hidden_now(dir, file)
    }

    /// Finds what is never shown; `hidden_now` then answers quickly.
    pub fn load_hidden(&self) -> Result<()> {
        let hidden: String = self.conn.query_row(
            "SELECT hidden_prefixes FROM roots WHERE id=?1",
            [self.root_id],
            |r| r.get(0),
        )?;
        find_hidden(
            self.conn,
            self.root_id,
            &serde_json::from_str::<Vec<String>>(&hidden)?,
        )
    }

    /// Fills the temp tables `binned_dirs` and `binned_files` with what waits in the Safe Bin,
    /// folders below a binned folder and the files in them too. The index still lists them
    /// until the next scan ends, but nothing can move them a second time.
    pub fn load_binned(&self) -> Result<()> {
        let (dirs, files) = crate::safe::mirror::in_bin_ids(self.conn, self.root_id)?;
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS binned_dirs(id INTEGER PRIMARY KEY); DELETE FROM binned_dirs;
             CREATE TEMP TABLE IF NOT EXISTS binned_files(id INTEGER PRIMARY KEY); DELETE FROM binned_files;",
        )?;
        for d in dirs {
            self.conn
                .prepare_cached("INSERT OR IGNORE INTO binned_dirs VALUES(?1)")?
                .execute([d])?;
        }
        for f in files {
            self.conn
                .prepare_cached("INSERT OR IGNORE INTO binned_files VALUES(?1)")?
                .execute([f])?;
        }
        self.conn.execute_batch(
            "INSERT OR IGNORE INTO binned_dirs WITH RECURSIVE b(id) AS (SELECT id FROM binned_dirs
               UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b;
             INSERT OR IGNORE INTO binned_files SELECT f.id FROM binned_dirs b CROSS JOIN files f ON f.dir_id=b.id;",
        )?;
        Ok(())
    }

    pub fn hidden_now(&self, dir: i64, file: i64) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM hidden_dirs WHERE id=?1)
                     OR EXISTS(SELECT 1 FROM hidden_files WHERE id=?2)",
            )?
            .query_row([dir, file], |r| r.get(0))?)
    }

    /// The folders a mark on this copy can be set on: its own, and each one above it.
    pub fn folder_choices(&mut self, group: i64, item: i64) -> Result<Option<Value>> {
        let kind: Option<String> = self
            .conn
            .query_row(
                "SELECT g.kind FROM shown_groups g JOIN group_members m ON m.group_id=g.id
                  WHERE g.id=?1 AND m.item_id=?2 AND g.hidden=0",
                [group, item],
                |r| r.get(0),
            )
            .optional()?;
        let Some(kind) = kind else { return Ok(None) };
        let dir = if kind == "file" {
            self.conn
                .query_row("SELECT dir_id FROM files WHERE id=?1", [item], |r| r.get(0))?
        } else {
            item
        };
        let names = self.paths.names(self.conn, dir)?;
        let list: Vec<Value> = (0..=names.len())
            .map(|up| {
                let path = names[..names.len() - up].join(&b'/');
                json!({"up": up, "path": folder_word(&path)})
            })
            .collect();
        Ok(Some(json!({"kind": kind, "folders": list})))
    }

    // ---- Spot-check ----

    pub fn pick_spot_checks(&self) -> Result<()> {
        let now = db::now();
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            self.conn.execute("DELETE FROM spot_checks", [])?;
            for (kind, count, nested) in [("file", 50, 1), ("folder", 10, 0)] {
                self.conn.execute(
                    "INSERT INTO spot_checks(kind,key_hash,picked) SELECT kind,key_hash,?2 FROM shown_groups
                      WHERE kind=?1 AND hidden=0 AND nested<=?4 ORDER BY random() LIMIT ?3",
                    params![kind, now, count, nested],
                )?;
            }
            Ok(())
        })();
        self.conn
            .execute_batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
        result
    }

    pub fn spot_checks(&mut self) -> Result<Value> {
        let rows: Vec<(i64, String, Vec<u8>, Option<String>, i64)> = self
            .conn
            .prepare("SELECT id,kind,key_hash,mark,picked FROM spot_checks ORDER BY kind,id")?
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (id, kind, hash, mark, picked) in rows {
            let group: Option<(i64, i64, i64)> = self
                .conn
                .query_row(
                    "SELECT id,unit_size,file_count FROM shown_groups WHERE kind=?1 AND key_hash=?2 AND hidden=0",
                    params![kind, hash],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let mut item = json!({"id": id, "kind": kind, "mark": mark, "picked": picked, "hash": hex::encode(&hash)});
            if let Some((group, size, files)) = group {
                // Every copy of a folder is shown and compared; -1 is "no limit".
                let limit = if kind == "folder" { -1 } else { 20 };
                let members = self.members(group, &kind, limit)?;
                let full: Vec<Vec<u8>> = members.iter().map(|m| self.full_path(m)).collect();
                item["size"] = json!(size);
                item["files"] = json!(files);
                item["command"] = json!(spot_command(&kind, &full));
                item["list"] = members.iter().map(|m| self.member_json(m, true)).collect();
            }
            out.push(item);
        }
        Ok(json!({"rows": out}))
    }

    pub fn mark_spot_check(&self, id: i64, mark: Option<&str>) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE spot_checks SET mark=?2, marked=?3 WHERE id=?1",
            params![id, mark, db::now()],
        )? > 0)
    }

    // ---- Advanced ----

    pub fn runs(&self) -> Result<Value> {
        let rows: Vec<Value> = self
            .conn
            .prepare(
                "SELECT id,started,finished,phase,state,message,bytes_read,files_seen,dirs_seen,scope IS NOT NULL FROM runs
                  WHERE root_id=?1 ORDER BY id DESC LIMIT 20",
            )?
            .query_map([self.root_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "started": r.get::<_, i64>(1)?,
                    "finished": r.get::<_, Option<i64>>(2)?, "phase": r.get::<_, String>(3)?,
                    "state": r.get::<_, String>(4)?, "message": r.get::<_, Option<String>>(5)?,
                    "bytes": r.get::<_, i64>(6)?, "files": r.get::<_, i64>(7)?, "dirs": r.get::<_, i64>(8)?,
                    "some": r.get::<_, bool>(9)?,
                }))
            })?
            .collect::<Result<_, _>>()?;
        Ok(json!(rows))
    }

    /// Everything a scan could not use, with the reason, without the hidden folders.
    pub fn skipped(&mut self, reason: &str, page: i64) -> Result<Value> {
        self.load_hidden()?;
        let all = "(SELECT dir_id,name,reason,NULL AS id FROM skipped
             UNION ALL SELECT dir_id,name,status,id FROM files WHERE status NOT IN ('ok','gone'))";
        // A folder that could not be read has no row of its own, only its name in the one above:
        // a hidden one is found by its path.
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS hidden_skipped(dir_id INTEGER, name BLOB); DELETE FROM hidden_skipped;",
        )?;
        if self.others() {
            let rows: Vec<(i64, Vec<u8>)> = self
                .conn
                .prepare("SELECT dir_id,name FROM skipped WHERE dir_id IN (SELECT id FROM hidden_parents)")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (dir, name) in rows {
                let path = self.paths.bytes(self.conn, dir, Some(&name))?;
                if self.hides(&path) {
                    self.conn.execute(
                        "INSERT INTO hidden_skipped VALUES(?1,?2)",
                        params![dir, name],
                    )?;
                }
            }
        }
        let open = "dir_id NOT IN (SELECT id FROM hidden_dirs) AND (id IS NULL OR id NOT IN (SELECT id FROM hidden_files))
             AND (dir_id,CAST(name AS BLOB)) NOT IN (SELECT dir_id,CAST(name AS BLOB) FROM hidden_skipped)";
        let mut counts = serde_json::Map::new();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT reason,count(*) FROM {all} WHERE {open} GROUP BY reason ORDER BY reason"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            counts.insert(r.get(0)?, json!(r.get::<_, i64>(1)?));
        }
        let hidden_count: i64 = if self.others() {
            0
        } else {
            self.conn.query_row(
                &format!("SELECT count(*) FROM {all} WHERE NOT ({open})"),
                [],
                |r| r.get(0),
            )?
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT dir_id,name,reason FROM {all} WHERE {open} AND (?1='' OR reason=?1)
              ORDER BY reason,dir_id,name LIMIT {PAGE} OFFSET ?2"
        ))?;
        let mut rows = stmt.query(params![reason, page.max(0) * PAGE])?;
        let mut list = Vec::new();
        while let Some(r) = rows.next()? {
            let name: Vec<u8> = r.get(1)?;
            let path = self.paths.bytes(self.conn, r.get(0)?, Some(&name))?;
            list.push(json!({"path": db::lossy(&path), "reason": r.get::<_, String>(2)?}));
        }
        Ok(
            json!({"counts": counts, "hidden": hidden_count, "rows": list, "page": page.max(0), "pageSize": PAGE}),
        )
    }

    /// The full hashes behind one finding.
    pub fn hashes(&mut self, id: i64) -> Result<Option<Value>> {
        let found: Option<(String, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT kind,key_hash FROM shown_groups WHERE id=?1 AND hidden=0",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((kind, hash)) = found else {
            return Ok(None);
        };
        let members = self.members(id, &kind, 200)?;
        Ok(Some(json!({
            "kind": kind, "hash": hex::encode(hash),
            "list": members.iter().map(|m| self.member_json(m, true)).collect::<Vec<_>>(),
        })))
    }
}

/// A command to check one finding with; it only reads. None when a name is not safe to paste.
/// Folders: the first is compared with every other one, so a copy that differs cannot hide.
pub fn spot_command(kind: &str, paths: &[Vec<u8>]) -> Option<String> {
    let quoted: Vec<String> = paths
        .iter()
        .map(|p| shell_quote(p))
        .collect::<Option<_>>()?;
    if kind == "file" {
        return Some(format!("b3sum -- {}", quoted.join(" ")));
    }
    let (first, others) = quoted.split_first()?;
    if others.is_empty() {
        return None;
    }
    let mut steps: Vec<String> = others
        .iter()
        .map(|other| format!("diff -r -- {first} {other}"))
        .collect();
    steps.push("echo same".into());
    Some(steps.join(" && "))
}

/// A path in POSIX single quotes, safe to paste after `--` in a terminal. None for a name with
/// control or text-direction characters, or bytes that are not text: those are checked by hand.
pub fn shell_quote(path: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(path).ok()?;
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    if text.chars().any(odd) {
        return None;
    }
    Some(format!("'{}'", text.replace('\'', r"'\''")))
}
