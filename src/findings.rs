//! What the pages show, read from the index. Hidden findings never leave this module.

use crate::db::{self, Paths};
use crate::scan::groups::find_hidden;
use anyhow::Result;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};

pub const PAGE: i64 = 50;
const SHOWN: &str = "g.hidden=0 AND g.nested=0 AND g.reclaimable>0";

pub struct View<'a> {
    pub conn: &'a Connection,
    pub root_id: i64,
    pub root_path: String,
    pub paths: Paths,
}

struct Member {
    path: Vec<u8>,
    size: i64,
    mtime_ns: i64,
    files: i64,
    status: String,
    role: String,
    inode: i64,
    hash: Option<Vec<u8>>,
}

fn seconds(ns: i64) -> i64 {
    ns.div_euclid(1_000_000_000)
}

impl<'a> View<'a> {
    pub fn new(conn: &'a Connection, root_id: i64) -> Result<View<'a>> {
        let root_path = conn.query_row("SELECT path FROM roots WHERE id=?1", [root_id], |r| {
            r.get(0)
        })?;
        Ok(View {
            conn,
            root_id,
            root_path,
            paths: Paths::default(),
        })
    }

    fn members(&mut self, group: i64, kind: &str, limit: i64) -> Result<Vec<Member>> {
        let sql = if kind == "file" {
            "SELECT f.dir_id,f.name,f.size,f.mtime_ns,1,f.status,m.role,f.ino,f.full_hash
               FROM group_members m JOIN files f ON f.id=m.item_id WHERE m.group_id=?1
               ORDER BY m.role<>'keep', m.role='link', m.item_id LIMIT ?2"
        } else {
            "SELECT m.item_id,NULL,d.total_size,d.mtime_ns,d.file_count,
                    CASE WHEN d.generation=(SELECT max(generation) FROM dirs) THEN 'ok' ELSE 'gone' END,
                    m.role,0,d.fingerprint
               FROM group_members m JOIN dirs d ON d.id=m.item_id WHERE m.group_id=?1
               ORDER BY m.role<>'keep', m.role='link', m.item_id LIMIT ?2"
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![group, limit])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let name: Option<Vec<u8>> = r.get(1)?;
            out.push(Member {
                path: self.paths.bytes(self.conn, r.get(0)?, name.as_deref())?,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                files: r.get(4)?,
                status: r.get(5)?,
                role: r.get(6)?,
                inode: r.get(7)?,
                hash: r.get(8)?,
            });
        }
        Ok(out)
    }

    fn summary(&mut self, id: i64, kind: &str) -> Result<Value> {
        let (members, size, files, space, reason): (i64, i64, i64, i64, String) = self.conn.query_row(
            "SELECT members,unit_size,file_count,reclaimable,keeper_reason FROM groups WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        let first = self.members(id, kind, 2)?;
        Ok(json!({
            "id": id, "kind": kind, "members": members, "size": size, "files": files,
            "reclaimable": space, "reason": reason,
            "keep": first.first().map(|m| db::lossy(&m.path)),
            "other": first.get(1).map(|m| db::lossy(&m.path)),
        }))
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
        let space: i64 = self.conn.query_row(
            "SELECT coalesce(sum(reclaimable),0) FROM groups WHERE kind='file' AND hidden=0",
            [],
            |r| r.get(0),
        )?;
        let count = |kind: &str| -> Result<i64> {
            Ok(self.conn.query_row(
                &format!("SELECT count(*) FROM groups g WHERE {SHOWN} AND kind=?1"),
                [kind],
                |r| r.get(0),
            )?)
        };
        let (folders, files) = (count("folder")?, count("file")?);
        let hidden: i64 =
            self.conn
                .query_row("SELECT count(*) FROM groups WHERE hidden=1", [], |r| {
                    r.get(0)
                })?;
        let top = self.summaries(
            &format!("SELECT g.id,g.kind FROM groups g WHERE {SHOWN} ORDER BY g.reclaimable DESC,g.id LIMIT 5"),
            vec![],
        )?;
        Ok(json!({
            "space": space, "folders": folders, "files": files, "hidden": hidden, "top": top,
            "lastScan": self.last_scan()?,
        }))
    }

    pub fn last_scan(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT max(finished) FROM runs WHERE state='done' AND root_id=?1",
            [self.root_id],
            |r| r.get(0),
        )?)
    }

    /// The folder a typed prefix means, or None when there is no such folder.
    fn dir_named(&self, prefix: &str) -> Result<Option<i64>> {
        let below = prefix
            .strip_prefix(self.root_path.as_str())
            .unwrap_or(prefix);
        let mut at: i64 = match self
            .conn
            .query_row(
                "SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0",
                [self.root_id],
                |r| r.get(0),
            )
            .optional()?
        {
            Some(id) => id,
            None => return Ok(None),
        };
        for name in below.split('/').filter(|n| !n.is_empty()) {
            let next: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM dirs WHERE root_id=?1 AND parent_id=?2 AND name=?3",
                    params![self.root_id, at, name.as_bytes()],
                    |r| r.get(0),
                )
                .optional()?;
            match next {
                Some(id) => at = id,
                None => return Ok(None),
            }
        }
        Ok(Some(at))
    }

    pub fn list(
        &mut self,
        kind: &str,
        min: i64,
        ext: &str,
        prefix: &str,
        page: i64,
    ) -> Result<Value> {
        let mut filter = format!("{SHOWN} AND g.unit_size>=?");
        let mut values: Vec<Sql> = vec![min.into()];
        if kind == "file" || kind == "folder" {
            filter.push_str(" AND g.kind=?");
            values.push(kind.to_string().into());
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
                    json!({"rows": [], "total": 0, "space": 0, "page": 0, "pages": 0, "noSuchFolder": true}),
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
        let (total, space): (i64, i64) = self.conn.query_row(
            &format!("SELECT count(*),coalesce(sum(reclaimable),0) FROM groups g WHERE {filter}"),
            params_from_iter(values.clone()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let pages = (total + PAGE - 1) / PAGE;
        let page = page.clamp(0, (pages - 1).max(0));
        let rows = self.summaries(
            &format!(
                "SELECT g.id,g.kind FROM groups g WHERE {filter}
                  ORDER BY g.kind DESC, g.reclaimable DESC, g.id LIMIT {PAGE} OFFSET {}",
                page * PAGE
            ),
            values,
        )?;
        Ok(json!({"rows": rows, "total": total, "space": space, "page": page, "pages": pages}))
    }

    fn full_path(&self, m: &Member) -> Vec<u8> {
        let mut full = self.root_path.as_bytes().to_vec();
        full.push(b'/');
        full.extend(&m.path);
        full
    }

    fn member_json(&self, m: &Member, with_hash: bool) -> Value {
        let full = self.full_path(m);
        let mut out = json!({
            "path": db::lossy(&m.path), "fullPath": db::lossy(&full),
            "oddName": std::str::from_utf8(&m.path).is_err(),
            "size": m.size, "modified": seconds(m.mtime_ns), "files": m.files,
            "status": m.status, "role": m.role,
        });
        if with_hash {
            out["hash"] = json!(m.hash.as_ref().map(hex::encode));
            out["inode"] = json!(m.inode);
        }
        out
    }

    pub fn one(&mut self, id: i64) -> Result<Option<Value>> {
        let kind: Option<String> = self
            .conn
            .query_row(
                "SELECT kind FROM groups g WHERE id=?1 AND hidden=0 AND (kind='file' OR nested=0)",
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

    // ---- Spot-check ----

    pub fn pick_spot_checks(&self) -> Result<()> {
        let now = db::now();
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            self.conn.execute("DELETE FROM spot_checks", [])?;
            for (kind, count, nested) in [("file", 50, 1), ("folder", 10, 0)] {
                self.conn.execute(
                    "INSERT INTO spot_checks(kind,key_hash,picked) SELECT kind,key_hash,?2 FROM groups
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
                    "SELECT id,unit_size,file_count FROM groups WHERE kind=?1 AND key_hash=?2 AND hidden=0",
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
                "SELECT id,started,finished,phase,state,message,bytes_read,files_seen,dirs_seen FROM runs
                  WHERE root_id=?1 ORDER BY id DESC LIMIT 20",
            )?
            .query_map([self.root_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "started": r.get::<_, i64>(1)?,
                    "finished": r.get::<_, Option<i64>>(2)?, "phase": r.get::<_, String>(3)?,
                    "state": r.get::<_, String>(4)?, "message": r.get::<_, Option<String>>(5)?,
                    "bytes": r.get::<_, i64>(6)?, "files": r.get::<_, i64>(7)?, "dirs": r.get::<_, i64>(8)?,
                }))
            })?
            .collect::<Result<_, _>>()?;
        Ok(json!(rows))
    }

    /// Everything a scan could not use, with the reason, without the hidden folders.
    pub fn skipped(&mut self, reason: &str, page: i64) -> Result<Value> {
        let hidden: String = self.conn.query_row(
            "SELECT hidden_prefixes FROM roots WHERE id=?1",
            [self.root_id],
            |r| r.get(0),
        )?;
        find_hidden(
            self.conn,
            self.root_id,
            &serde_json::from_str::<Vec<String>>(&hidden)?,
        )?;
        let all = "(SELECT dir_id,name,reason,NULL AS id FROM skipped
             UNION ALL SELECT dir_id,name,status,id FROM files WHERE status NOT IN ('ok','gone'))";
        let open = "dir_id NOT IN (SELECT id FROM hidden_dirs) AND (id IS NULL OR id NOT IN (SELECT id FROM hidden_files))";
        let mut counts = serde_json::Map::new();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT reason,count(*) FROM {all} WHERE {open} GROUP BY reason ORDER BY reason"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            counts.insert(r.get(0)?, json!(r.get::<_, i64>(1)?));
        }
        let hidden_count: i64 = self.conn.query_row(
            &format!("SELECT count(*) FROM {all} WHERE NOT ({open})"),
            [],
            |r| r.get(0),
        )?;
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
                "SELECT kind,key_hash FROM groups WHERE id=?1 AND hidden=0",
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
