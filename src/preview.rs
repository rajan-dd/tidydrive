//! The Plan: what would move to the Safe Bin, and what would stay. It only counts and names;
//! nothing here, or anywhere in this version, moves a file.

use crate::config::RootConfig;
use crate::db;
use crate::findings::View;
use crate::keeper::Confidence;
use crate::scan::plan::Away;
use anyhow::Result;
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::HashMap;

pub const PAGE: usize = 50;
/// So many names are listed for one row.
const NAMES: usize = 12;

/// One row: a whole folder, or the files that go out of one folder.
struct Row {
    kind: &'static str,
    dir: i64,
    group: i64,
    files: i64,
    bytes: i64,
    confidence: String,
    reason: String,
    names: Vec<Vec<u8>>,
}

/// Files that are nowhere else, directly in folders that other files go out of.
const LONELY: &str = "f.generation>=?1 AND f.status<>'gone' AND f.size>0
    AND f.id NOT IN (SELECT id FROM doomed) AND f.id NOT IN (SELECT id FROM hidden_files)
    AND NOT EXISTS(SELECT 1 FROM group_members m JOIN shown_groups g ON g.id=m.group_id AND g.kind='file'
          WHERE m.item_id=f.id)";

impl View<'_> {
    /// `probably`: also what is only probably extra.
    pub fn plan(&mut self, root: &RootConfig, probably: bool, page: usize) -> Result<Value> {
        let generation: i64 = self.conn.query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
            [self.root_id],
            |r| r.get(0),
        )?;
        self.load_hidden()?;
        self.load_binned()?;
        let (mut rows, totals) = self.doomed(generation, probably)?;
        let other = if probably {
            Value::Null
        } else {
            // How much more there is with the less sure ones, before settling on these again.
            let (_, all) = self.doomed(generation, true)?;
            let more = json!({"files": all.0 - totals.0, "bytes": all.1 - totals.1});
            self.doomed(generation, false)?;
            more
        };
        let (without, empty) = self.without_a_kept_copy(root, generation)?;
        let skipped = self.conn.query_row(
            "SELECT count(m.mark_label),count(m.leave_label),coalesce(sum(m.role='check'),0),coalesce(sum(m.role='both'),0)
               FROM group_members m JOIN shown_groups g ON g.id=m.group_id WHERE g.kind='file' AND g.hidden=0",
            [],
            |r| {
                Ok(json!({
                    "protected": r.get::<_, i64>(0)?, "left": r.get::<_, i64>(1)?,
                    "check": r.get::<_, i64>(2)?, "both": r.get::<_, i64>(3)?,
                }))
            },
        )?;
        let folders = rows.iter().filter(|r| r.kind == "folder").count();
        // Files that are nowhere else, in folders that other files go out of.
        let (neighbours, in_folders) = self.neighbour_totals(generation)?;
        rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.dir.cmp(&b.dir)));
        let pages = rows.len().div_ceil(PAGE).max(1);
        let page = page.min(pages - 1);
        let mut list = Vec::new();
        for row in rows.iter().skip(page * PAGE).take(PAGE) {
            list.push(self.plan_row(row, generation)?);
        }
        Ok(json!({
            "scanned": generation > 0, "files": totals.0, "bytes": totals.1, "folders": folders,
            "binned": self.binned_extras(probably)?,
            // An empty Plan tells "nothing is sure yet" from "nothing else is sure" by this.
            "mains": self.conn.query_row("SELECT count(*) FROM folder_labels WHERE label='home'", [], |r| r.get::<_, i64>(0))?,
            "more": other, "skipped": skipped, "without": without, "empty": empty,
            "neighbours": neighbours, "neighbourFolders": in_folders,
            "rows": list, "total": rows.len(), "page": page, "pages": pages, "probably": probably,
        }))
    }

    /// How many extra copies of this Plan's kind wait in the Safe Bin already, so that an empty
    /// Plan can say why it is empty.
    fn binned_extras(&self, probably: bool) -> Result<i64> {
        let least = if probably {
            "('sure','probably')"
        } else {
            "('sure')"
        };
        Ok(self.conn.query_row(
            &format!(
                "SELECT count(DISTINCT b.id) FROM binned_files b JOIN group_members m ON m.item_id=b.id
                   JOIN shown_groups g ON g.id=m.group_id
                  WHERE g.kind='file' AND g.hidden=0 AND m.role IN ('extra','in_extra') AND g.confidence IN {least}"
            ),
            [],
            |r| r.get(0),
        )?)
    }

    /// Fills the temp table `doomed` with every file that would go, and gives the rows.
    fn doomed(&self, generation: i64, probably: bool) -> Result<(Vec<Row>, (i64, i64))> {
        let least = if probably {
            "('sure','probably')"
        } else {
            "('sure')"
        };
        debug_assert_eq!(Confidence::Sure.word(), "sure");
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS doomed(id INTEGER PRIMARY KEY); DELETE FROM doomed;
             CREATE TEMP TABLE IF NOT EXISTS gone_dirs(id INTEGER PRIMARY KEY); DELETE FROM gone_dirs;",
        )?;
        let rows: Vec<Row> = self
            .conn
            .prepare(&format!(
                "SELECT m.item_id,g.id,g.file_count,g.unit_size,g.confidence,g.keeper_reason FROM shown_groups g
                   JOIN group_members m ON m.group_id=g.id
                  WHERE g.kind='folder' AND g.nested=0 AND g.hidden=0 AND m.role='extra' AND g.confidence IN {least}
                    AND m.item_id NOT IN (SELECT id FROM binned_dirs)"
            ))?
            .query_map([], |r| {
                Ok(Row {
                    kind: "folder",
                    dir: r.get(0)?,
                    group: r.get(1)?,
                    files: r.get(2)?,
                    bytes: r.get(3)?,
                    confidence: r.get(4)?,
                    reason: r.get(5)?,
                    names: Vec::new(),
                })
            })?
            .collect::<Result<_, _>>()?;
        // A folder that is partly in the Safe Bin already is left out, as the engine's Plan does.
        let mut partly = self.conn.prepare_cached(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             SELECT EXISTS(SELECT 1 FROM files f JOIN binned_files x ON x.id=f.id WHERE f.dir_id IN (SELECT id FROM b))",
        )?;
        // With nothing binned no folder is partly binned, and the look per folder is skipped.
        let any_binned: bool =
            self.conn
                .query_row("SELECT EXISTS(SELECT 1 FROM binned_files)", [], |r| {
                    r.get(0)
                })?;
        let mut kept = Vec::new();
        for row in rows {
            if !any_binned || !partly.query_row([row.dir], |r| r.get::<_, bool>(0))? {
                kept.push(row);
            }
        }
        drop(partly);
        let mut rows = kept;
        for row in &rows {
            self.conn
                .prepare_cached("INSERT OR IGNORE INTO gone_dirs VALUES(?1)")?
                .execute([row.dir])?;
        }
        self.conn.execute_batch(
            "INSERT OR IGNORE INTO gone_dirs WITH RECURSIVE b(id) AS (SELECT id FROM gone_dirs
               UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b;",
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO doomed SELECT f.id FROM gone_dirs g CROSS JOIN files f ON f.dir_id=g.id
              WHERE f.generation>=?1 AND f.status<>'gone' AND f.id NOT IN (SELECT id FROM binned_files)",
            [generation],
        )?;
        self.conn.execute_batch(&format!(
            "INSERT OR IGNORE INTO doomed SELECT m.item_id FROM shown_groups g JOIN group_members m ON m.group_id=g.id
              WHERE g.kind='file' AND g.hidden=0 AND m.role='extra' AND g.confidence IN {least}
                AND m.item_id NOT IN (SELECT id FROM binned_files);"
        ))?;
        // The files that go one by one, together for each folder, rule and confidence.
        let mut singles: HashMap<(i64, String, String), Row> = HashMap::new();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT f.dir_id,g.id,f.size,g.confidence,g.keeper_reason,f.name FROM shown_groups g
               JOIN group_members m ON m.group_id=g.id JOIN files f ON f.id=m.item_id
              WHERE g.kind='file' AND g.hidden=0 AND m.role='extra' AND g.confidence IN {least}
                AND f.id NOT IN (SELECT id FROM binned_files)
              ORDER BY f.size DESC,f.id"
        ))?;
        let mut found = stmt.query([])?;
        while let Some(r) = found.next()? {
            let key: (i64, String, String) = (r.get(0)?, r.get(3)?, r.get(4)?);
            let row = match singles.entry(key) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(Row {
                    kind: "files",
                    dir: r.get(0)?,
                    group: r.get(1)?,
                    files: 0,
                    bytes: 0,
                    confidence: r.get(3)?,
                    reason: r.get(4)?,
                    names: Vec::new(),
                }),
            };
            row.files += 1;
            row.bytes += r.get::<_, i64>(2)?;
            if row.names.len() < NAMES {
                row.names.push(r.get(5)?);
            }
        }
        rows.extend(singles.into_values());
        let files: i64 = self
            .conn
            .query_row("SELECT count(*) FROM doomed", [], |r| r.get(0))?;
        // Space comes back only for a physical file whose every name goes.
        let bytes: i64 = self.conn.query_row(
            "SELECT coalesce(sum(size),0) FROM (SELECT max(f.size) AS size FROM doomed d JOIN files f ON f.id=d.id
               GROUP BY f.dev,f.ino HAVING max(f.nlink)<=count(*))",
            [],
            |r| r.get(0),
        )?;
        Ok((rows, (files, bytes)))
    }

    /// How many files would go without a copy that stays, worked out from the contents alone
    /// and not from the suggestions. And how many of the files that go are empty.
    fn without_a_kept_copy(&mut self, root: &RootConfig, generation: i64) -> Result<(i64, i64)> {
        let away = Away::new(root);
        let empty: i64 = self.conn.query_row(
            "SELECT count(*) FROM doomed d JOIN files f ON f.id=d.id WHERE f.size=0",
            [],
            |r| r.get(0),
        )?;
        let wanted: Vec<(Option<Vec<u8>>, i64)> = self
            .conn
            .prepare(
                "SELECT f.full_hash,count(*) FROM doomed d JOIN files f ON f.id=d.id
                  WHERE f.size>0 GROUP BY f.full_hash",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut without = 0;
        for (hash, files) in wanted {
            let Some(hash) = hash else {
                without += files;
                continue;
            };
            let mut kept = false;
            let mut stmt = self.conn.prepare_cached(
                "SELECT dir_id,name FROM files WHERE full_hash=?1 AND generation=?2 AND +status='ok'
                    AND id NOT IN (SELECT id FROM doomed)",
            )?;
            let mut rows = stmt.query(params![hash, generation])?;
            while let Some(r) = rows.next()? {
                let name: Vec<u8> = r.get(1)?;
                let path = self.paths.bytes(self.conn, r.get(0)?, Some(&name))?;
                // A copy that is left alone, or on a removable drive or in a Safe Bin, is none.
                if self.shield.file(&path, None).leave.is_none()
                    && !away.uncounted_place(&path, false)
                {
                    kept = true;
                    break;
                }
            }
            if !kept {
                without += files;
            }
        }
        Ok((without, empty))
    }

    fn neighbour_totals(&self, generation: i64) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT count(*),count(DISTINCT f.dir_id) FROM
                   (SELECT DISTINCT f.dir_id AS dir FROM doomed d JOIN files f ON f.id=d.id
                     WHERE f.dir_id NOT IN (SELECT id FROM gone_dirs)) w
                   CROSS JOIN files f ON f.dir_id=w.dir WHERE {}",
                LONELY
            ),
            [generation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    fn plan_row(&mut self, row: &Row, generation: i64) -> Result<Value> {
        let path = self.paths.bytes(self.conn, row.dir, None)?;
        let kind = if row.kind == "folder" {
            "folder"
        } else {
            "file"
        };
        let kept = self
            .members(row.group, kind, 200)?
            .into_iter()
            .find(|m| !matches!(m.role.as_str(), "extra" | "in_extra"))
            .map(|m| db::lossy(&m.path));
        let (mut stay, mut names) = (0, Vec::new());
        if row.kind == "files" {
            stay = self.conn.query_row(
                &format!(
                    "SELECT count(*) FROM files f WHERE f.dir_id=?2 AND {}",
                    LONELY
                ),
                params![generation, row.dir],
                |r| r.get(0),
            )?;
            names = self
                .conn
                .prepare_cached(&format!(
                    "SELECT f.name FROM files f WHERE f.dir_id=?2 AND {} ORDER BY f.name LIMIT {NAMES}",
                    LONELY
                ))?
                .query_map(params![generation, row.dir], |r| {
                    Ok(db::lossy(&r.get::<_, Vec<u8>>(0)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
        }
        Ok(json!({
            "kind": row.kind, "path": db::lossy(&path), "group": row.group, "files": row.files, "bytes": row.bytes,
            "confidence": row.confidence, "reason": row.reason, "kept": kept,
            "names": row.names.iter().map(|n| db::lossy(n)).collect::<Vec<_>>(),
            "stay": stay, "stayNames": names,
        }))
    }
}
