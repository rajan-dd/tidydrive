//! The data of the Two panels page: one folder a slice at a time, with a quiet mark for each
//! row that says where else it is; the copies of one thing; two folders compared; names found
//! by a search; and what a selection would mean in the Plan. Read from the index only.

use crate::db;
use crate::explore::File;
use crate::findings::View;
use crate::homes::{Labels, contents_seen};
use crate::scan::plan::Away;
use crate::scan::sets::content_key;
use crate::shield::folder_word;
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// At most this many rows in one answer.
pub const MOST_ROWS: usize = 500;
/// Folders larger than this are not compared as a whole: it would take too long.
const MOST_COMPARED: i64 = 400_000;

/// What one panel asks for.
#[derive(Default)]
pub struct Ask<'a> {
    pub offset: usize,
    pub limit: usize,
    /// Only names that hold this, in small letters.
    pub name: &'a str,
    /// Only what exists only here.
    pub only: bool,
    /// The folder in the other panel, to say what is also there.
    pub vs: Option<i64>,
    /// For each folder, how many copies in it are extra or wait: slower, for By folder.
    pub counts: bool,
    /// A row to find: a folder (true) or a file, by its id. Its place comes back as `found`.
    pub find: Option<(bool, i64)>,
    /// The order asked for; by name otherwise. Folders always come first.
    pub order: Option<crate::places::Order>,
    /// Leave out what waits in the Safe Bin (the Hide Safe Bin folders switch): a folder whose
    /// mark is "binned", as the Folders page says it, and a file that waits there. Inside a
    /// folder that is itself in the Safe Bin nothing is left out. A view only.
    pub hide_bin: bool,
}

/// Where else a row is: the grey word beside its badge.
fn where_word(opposite: bool, copies: bool, status: &str, size: i64) -> &'static str {
    if status != "ok" {
        "not checked yet"
    } else if opposite {
        "also opposite"
    } else if copies {
        "elsewhere in Archive"
    } else if size == 0 {
        "empty"
    } else {
        "only here"
    }
}

/// What is directly in a folder: its contents, and the prints of the folders in it.
struct Opposite {
    contents: HashSet<u128>,
    prints: HashSet<Vec<u8>>,
}

impl View<'_> {
    fn opposite(&self, dir: i64, done: i64) -> Result<Opposite> {
        let mut out = Opposite {
            contents: HashSet::new(),
            prints: HashSet::new(),
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT id,full_hash FROM files WHERE dir_id=?1 AND generation>=?2 AND size>0 AND +status='ok'",
        )?;
        let mut rows = stmt.query(params![dir, done])?;
        while let Some(r) = rows.next()? {
            if self.others() && self.hidden_now(dir, r.get(0)?)? {
                continue;
            }
            out.contents
                .insert(content_key(r.get_ref(1)?.as_blob_or_null()?, r.get(0)?));
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT fingerprint,id FROM dirs WHERE parent_id=?1 AND generation>=?2 AND fingerprint IS NOT NULL
             UNION ALL SELECT fingerprint,id FROM dirs WHERE id=?1 AND fingerprint IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![dir, done])?;
        while let Some(r) = rows.next()? {
            if self.others() && self.hidden_now(r.get(1)?, 0)? {
                continue;
            }
            out.prints.insert(r.get(0)?);
        }
        Ok(out)
    }

    /// One folder for a panel: its facts when `offset` is 0, and a slice of what is in it.
    pub fn panel(&mut self, dir: i64, ask: &Ask) -> Result<Option<Value>> {
        let Some(mut out) = (if ask.offset == 0 {
            self.header(dir)?
        } else {
            self.open_dir(dir)?.map(|id| json!({"id": id}))
        }) else {
            return Ok(None);
        };
        let dir = out["id"].as_i64().unwrap_or(0);
        let done = self.last_done()?;
        let fits = |name: &[u8]| {
            ask.name.is_empty()
                || String::from_utf8_lossy(name)
                    .to_lowercase()
                    .contains(ask.name)
        };
        let mut folders = self.subfolders(dir, done)?;
        folders.retain(|f| fits(&f.1));
        // The copies of what is here, in one go.
        let mut in_findings: HashMap<i64, i64> = self
            .conn
            .prepare_cached(
                "SELECT f.id,g.members FROM files f CROSS JOIN group_members m ON m.item_id=f.id
                   CROSS JOIN shown_groups g ON g.id=m.group_id
                  WHERE f.dir_id=?1 AND f.generation>=?2 AND g.kind='file' AND g.hidden=0",
            )?
            .query_map([dir, done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        if self.others() {
            // A finding with a hidden copy too: this reader is told of the copies in sight only.
            let part: Vec<(i64, i64)> = self
                .conn
                .prepare_cached(
                    "SELECT f.id,g.id FROM files f CROSS JOIN group_members m ON m.item_id=f.id
                       CROSS JOIN shown_groups g ON g.id=m.group_id
                      WHERE f.dir_id=?1 AND f.generation>=?2 AND g.kind='file' AND g.hidden=1",
                )?
                .query_map([dir, done], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (file, group) in part {
                let n = self.seen_members(group)?.len() as i64;
                if n > 1 {
                    in_findings.insert(file, n);
                }
            }
        }
        let mut files = Vec::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT id,name,size,mtime_ns,status,generation,full_hash FROM shown_files
              WHERE dir_id=?1 AND generation>=?2 AND status<>'gone' ORDER BY lower(CAST(name AS TEXT)),id",
        )?;
        let mut rows = stmt.query([dir, done])?;
        while let Some(r) = rows.next()? {
            let f = File {
                id: r.get(0)?,
                name: r.get(1)?,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                status: r.get(4)?,
                generation: r.get(5)?,
            };
            let lonely = f.status == "ok" && f.size > 0 && !in_findings.contains_key(&f.id);
            if fits(&f.name) && (!ask.only || lonely) && !self.hidden_now(dir, f.id)? {
                let key = content_key(r.get_ref(6)?.as_blob_or_null()?, f.id);
                files.push((f, key));
            }
        }
        drop(rows);
        drop(stmt);
        if ask.only {
            // A folder that is a copy as a whole has nothing that is only here.
            let mut keep = Vec::new();
            for f in folders {
                let whole: bool = self
                    .conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                           WHERE m.item_id=?1 AND g.kind='folder' AND g.hidden=0)",
                    )?
                    .query_row([f.0], |r| r.get(0))?;
                if !whole {
                    keep.push(f);
                }
            }
            folders = keep;
        }
        let bin_hidden = if ask.hide_bin {
            Some(self.leave_out_binned(dir, &mut folders, &mut files)?)
        } else {
            None
        };
        if let Some(order) = ask.order {
            let mtimes: HashMap<i64, i64> = self
                .conn
                .prepare_cached("SELECT id,mtime_ns FROM dirs WHERE parent_id=?1")?
                .query_map([dir], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let when = |id: &i64| mtimes.get(id).copied().unwrap_or(0);
            folders.sort_by(|a, b| order.cmp((&a.1, a.3, when(&a.0)), (&b.1, b.3, when(&b.0))));
            files.sort_by(|(a, _), (b, _)| {
                order.cmp((&a.name, a.size, a.mtime_ns), (&b.name, b.size, b.mtime_ns))
            });
        }
        let opposite = match ask.vs {
            Some(vs) if vs != dir => self
                .open_dir(vs)?
                .map(|vs| self.opposite(vs, done))
                .transpose()?,
            _ => None,
        };
        let total = folders.len() + files.len();
        let limit = ask.limit.clamp(1, MOST_ROWS);
        let above = self.extra_above(dir)?;
        let mut rows = Vec::new();
        for i in ask.offset..(ask.offset + limit).min(total) {
            let row = if let Some((id, name, count, bytes)) = folders.get(i) {
                let mut row =
                    self.folder_row(*id, name, *count, *bytes, above.as_deref(), ask.counts)?;
                let print: Option<Vec<u8>> = self
                    .conn
                    .prepare_cached("SELECT fingerprint FROM dirs WHERE id=?1")?
                    .query_row([id], |r| r.get(0))?;
                let twin = print
                    .as_ref()
                    .is_some_and(|p| opposite.as_ref().is_some_and(|o| o.prints.contains(p)));
                let copies: Option<i64> = self
                    .conn
                    .prepare_cached(
                        "SELECT g.members FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                          WHERE m.item_id=?1 AND g.kind='folder' AND g.hidden=0",
                    )?
                    .query_row([id], |r| r.get(0))
                    .optional()?;
                row["where"] = json!(if twin {
                    "also opposite"
                } else if copies.is_some() {
                    "elsewhere in Archive"
                } else {
                    ""
                });
                row["copies"] = json!(copies.unwrap_or(0));
                row
            } else {
                let (f, key) = &files[i - folders.len()];
                let mut row = self.file_row(f, done, above.as_deref())?;
                let opposite = opposite.as_ref().is_some_and(|o| o.contents.contains(key));
                let copies = in_findings.get(&f.id).copied();
                row["where"] = json!(where_word(opposite, copies.is_some(), &f.status, f.size));
                row["copies"] = json!(copies.unwrap_or(0));
                row
            };
            rows.push(row);
        }
        if let Some((folder, id)) = ask.find {
            let at = if folder {
                folders.iter().position(|f| f.0 == id)
            } else {
                files
                    .iter()
                    .position(|f| f.0.id == id)
                    .map(|i| i + folders.len())
            };
            out["found"] = json!(at);
        }
        out["rows"] = json!(rows);
        out["offset"] = json!(ask.offset);
        out["total"] = json!(total);
        if let Some((folders, files, here)) = bin_hidden {
            out["binHidden"] = json!({"folders": folders, "files": files});
            // This folder is itself in the Safe Bin: all of it shows, and a tick made here is
            // hidden once another folder is shown.
            if here {
                out["binnedHere"] = json!(true);
            }
        }
        Ok(Some(out))
    }

    /// Hide Safe Bin folders: drops the folders whose mark is "binned" (everything that was in
    /// them waits in the Safe Bin, the Folders page's rule) and the files that wait there, and
    /// says how many of each went. Nothing is left out inside a folder that is itself binned.
    /// It only narrows what this person is shown already: it never adds a row.
    fn leave_out_binned<K>(
        &self,
        dir: i64,
        folders: &mut Vec<(i64, Vec<u8>, i64, i64)>,
        files: &mut Vec<(File, K)>,
    ) -> Result<(usize, usize, bool)> {
        use crate::rollup::{self, Mark, Scope};
        let mains = rollup::main_paths(self.conn)?;
        let roll = rollup::get(self.conn, self.root_id, &mains, &Scope(None))?;
        if roll.mark(dir) == Mark::Binned {
            return Ok((0, 0, true));
        }
        // Files by their path in the Safe Bin, as the Folders screen and every plan say it.
        let (_, bin_files) = crate::safe::mirror::in_bin_ids(self.conn, self.root_id)?;
        let before = (folders.len(), files.len());
        // Folders by the mark alone, exactly as the Folders screen hides them.
        folders.retain(|f| roll.mark(f.0) != Mark::Binned);
        files.retain(|(f, _)| !bin_files.contains(&f.id));
        Ok((before.0 - folders.len(), before.1 - files.len(), false))
    }

    /// Every copy of one file or folder, and how many are in each place.
    pub fn copies(&mut self, kind: &str, item: i64) -> Result<Option<Value>> {
        let group: Option<i64> = self
            .conn
            .query_row(
                "SELECT g.id FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                  WHERE m.item_id=?1 AND g.kind=?2 AND g.hidden=0",
                params![item, kind],
                |r| r.get(0),
            )
            .optional()?;
        let Some(group) = group else { return Ok(None) };
        let Some(mut out) = self.one_any(group, kind)? else {
            return Ok(None);
        };
        let labels = Labels::load(self.conn)?;
        let mut places: Vec<(String, Option<&str>, i64)> = Vec::new();
        for copy in out["list"].as_array().into_iter().flatten() {
            let path = copy["path"].as_str().unwrap_or("");
            let top = path.split('/').next().unwrap_or("").to_string();
            let top = if top == path && kind == "file" {
                "the top folder".to_string()
            } else {
                top
            };
            let label = labels
                .of(path.as_bytes(), kind == "folder")
                .map(|l| l.word());
            match places.iter_mut().find(|p| p.0 == top && p.1 == label) {
                Some(p) => p.2 += 1,
                None => places.push((top, label, 1)),
            }
        }
        places.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        out["places"] = places
            .into_iter()
            .map(|(place, label, count)| json!({"place": place, "label": label, "count": count}))
            .collect();
        Ok(Some(out))
    }

    /// The facts of one file, for the Details mode.
    pub fn file_facts(&mut self, file: i64) -> Result<Option<Value>> {
        let row: Option<(i64, Vec<u8>, i64, i64, i64, String, Option<Vec<u8>>, i64, i64)> = self
            .conn
            .query_row(
                "SELECT dir_id,name,size,mtime_ns,ctime_ns,status,full_hash,nlink,generation FROM shown_files WHERE id=?1",
                [file],
                |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                        r.get(6)?, r.get(7)?, r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((dir, name, size, mtime_ns, ctime_ns, status, hash, links, generation)) = row
        else {
            return Ok(None);
        };
        if self.open_dir(dir)?.is_none() || self.hidden_now(dir, file)? {
            return Ok(None);
        }
        let done = self.last_done()?;
        let f = File {
            id: file,
            name: name.clone(),
            size,
            mtime_ns,
            status,
            generation,
        };
        let above = self.extra_above(dir)?;
        let mut out = self.file_row(&f, done, above.as_deref())?;
        let path = self.paths.bytes(self.conn, dir, Some(&name))?;
        let labels = Labels::load(self.conn)?;
        let why = self.shield.file(&path, hash.as_deref());
        out["path"] = json!(db::lossy(&path));
        out["dir"] = json!(dir);
        out["changed"] = json!(ctime_ns.div_euclid(1_000_000_000));
        out["hash"] = json!(hash.map(hex::encode));
        out["links"] = json!(if self.others() {
            // How many names it has where this reader may look.
            let names: Vec<(i64, i64)> = self
                .conn
                .prepare_cached(
                    "SELECT o.id,o.dir_id FROM files f JOIN files o ON o.dev=f.dev AND o.ino=f.ino
                      WHERE f.id=?1 AND o.status<>'gone'",
                )?
                .query_map([file], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let mut n = 0;
            for (id, dir) in names {
                n += i64::from(!self.hidden_now(dir, id)?);
            }
            n
        } else {
            links
        });
        out["label"] = json!(labels.of(&path, false).map(|l| l.word()));
        out["leave"] = json!(why.leave.map(|r| r.label));
        out["mark"] = json!(why.mark.map(|r| r.label));
        Ok(Some(out))
    }

    /// Two folders compared by what is in them, at any depth.
    pub fn compare(&mut self, a: i64, b: i64) -> Result<Option<Value>> {
        let (Some(a), Some(b)) = (self.open_dir(a)?, self.open_dir(b)?) else {
            return Ok(None);
        };
        let done = self.last_done()?;
        let roll = if self.others() {
            Some(self.roll()?)
        } else {
            None
        };
        let count = |dir: i64| -> Result<i64> {
            if let Some(roll) = &roll {
                let c = roll.count(dir);
                return Ok(c.files + c.empty + c.binned);
            }
            Ok(self
                .conn
                .query_row("SELECT file_count FROM dirs WHERE id=?1", [dir], |r| {
                    r.get(0)
                })?)
        };
        let (pa, pb) = (
            self.paths.bytes(self.conn, a, None)?,
            self.paths.bytes(self.conn, b, None)?,
        );
        let mut out = json!({"a": folder_word(&pa), "b": folder_word(&pb), "same": a == b});
        if a == b || count(a)? > MOST_COMPARED || count(b)? > MOST_COMPARED {
            out["tooLarge"] = json!(a != b);
            return Ok(Some(out));
        }
        let (one, two) = (
            contents_seen(self.conn, a, done, self.not_hidden())?,
            contents_seen(self.conn, b, done, self.not_hidden())?,
        );
        let shared = one.iter().filter(|k| two.contains(k)).count();
        out["aFiles"] = json!(one.len());
        out["bFiles"] = json!(two.len());
        out["shared"] = json!(shared);
        Ok(Some(out))
    }

    /// Files and folders whose name holds the words, for the command palette.
    pub fn search(&mut self, words: &str) -> Result<Value> {
        let words = words.trim().to_lowercase();
        if words.chars().count() < 2 {
            return Ok(json!({"rows": []}));
        }
        self.load_hidden()?;
        let done = self.last_done()?;
        let like = format!(
            "%{}%",
            words
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let mut found = Vec::new();
        for (kind, sql) in [
            (
                "folder",
                "SELECT id,id,name FROM dirs WHERE generation>=?2 AND parent_id>0
                   AND lower(CAST(name AS TEXT)) LIKE ?1 ESCAPE '\\' LIMIT 60",
            ),
            (
                "file",
                "SELECT id,dir_id,name FROM files WHERE generation>=?2 AND status<>'gone'
                   AND lower(CAST(name AS TEXT)) LIKE ?1 ESCAPE '\\' LIMIT 60",
            ),
        ] {
            let rows: Vec<(i64, i64, Vec<u8>)> = self
                .conn
                .prepare_cached(sql)?
                .query_map(params![like, done], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<Result<_, _>>()?;
            for (id, dir, name) in rows {
                let file = if kind == "file" { id } else { 0 };
                if found.len() >= 40 || self.hidden_now(dir, file)? {
                    continue;
                }
                let path = self.paths.bytes(self.conn, dir, None)?;
                found.push(json!({
                    "kind": kind, "id": id, "dir": dir, "name": db::lossy(&name),
                    "in": if kind == "file" { folder_word(&path) } else { folder_word(crate::shield::parent(&path)) },
                }));
            }
        }
        Ok(json!({"rows": found}))
    }

    /// What marked files and folders would mean if they went to the Safe Bin. It only counts.
    /// What a tick selection would mean in the Plan (10 A): files and folders ticked, and
    /// files and folders unticked inside ticked folders. A file counts when its nearest rule at
    /// or above it is a tick; an untick never widens the selection.
    ///
    /// `only`: the view of a person who sees some folders (family, a viewer of some). Then
    /// only what is inside it counts, and the answer is the number of files and folders and
    /// their size: "would free", "no other copy" and "protected" could each tell of a thing
    /// outside their view. A file that waits in the Safe Bin counts for no one.
    #[allow(clippy::too_many_arguments)]
    pub fn selection(
        &mut self,
        owner: bool,
        only: Option<&crate::access::Seen>,
        away: &Away,
        files: &[i64],
        dirs: &[i64],
        ex_files: &[i64],
        ex_dirs: &[i64],
    ) -> Result<Value> {
        self.load_hidden()?;
        let done = self.last_done()?;
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS sel_dirs(id INTEGER PRIMARY KEY); DELETE FROM sel_dirs;
             CREATE TEMP TABLE IF NOT EXISTS sel(id INTEGER PRIMARY KEY); DELETE FROM sel;",
        )?;
        for dir in dirs {
            if !self.hidden_now(*dir, 0)? {
                self.conn
                    // An id that names no folder counts as nothing.
                    .prepare_cached(
                        "INSERT OR IGNORE INTO sel_dirs SELECT id FROM dirs WHERE id=?1",
                    )?
                    .execute([dir])?;
            }
        }
        self.conn.execute_batch(
            "INSERT OR IGNORE INTO sel_dirs WITH RECURSIVE b(id) AS (SELECT id FROM sel_dirs
               UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b;
             DELETE FROM sel_dirs WHERE id IN (SELECT id FROM hidden_dirs);",
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO sel SELECT f.id FROM sel_dirs s CROSS JOIN files f ON f.dir_id=s.id
              WHERE f.generation>=?1 AND f.status<>'gone'",
            [done],
        )?;
        for file in files {
            self.conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO sel SELECT id FROM files WHERE id=?1 AND generation>=?2 AND status<>'gone'",
                )?
                .execute([file, &done])?;
        }
        // Nothing at or below a hidden prefix, also a file ticked by its id inside a hidden
        // folder (3a must-fix c).
        self.conn.execute(
            "DELETE FROM sel WHERE id IN (SELECT id FROM hidden_files)
                OR id IN (SELECT f.id FROM files f JOIN hidden_dirs h ON h.id=f.dir_id)",
            [],
        )?;
        // What waits in the Safe Bin is not there to count, nor to be a kept copy: the files
        // that went one by one, and all below a folder that went whole.
        let (bin_dirs, bin_files) = crate::safe::mirror::in_bin_ids(self.conn, self.root_id)?;
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS sel_bin(id INTEGER PRIMARY KEY); DELETE FROM sel_bin;
             CREATE TEMP TABLE IF NOT EXISTS sel_bin_dirs(id INTEGER PRIMARY KEY); DELETE FROM sel_bin_dirs;",
        )?;
        for id in &bin_files {
            self.conn
                .prepare_cached("INSERT OR IGNORE INTO sel_bin VALUES(?1)")?
                .execute([id])?;
        }
        for id in &bin_dirs {
            self.conn
                .prepare_cached("INSERT OR IGNORE INTO sel_bin_dirs VALUES(?1)")?
                .execute([id])?;
        }
        self.conn.execute_batch(
            "INSERT OR IGNORE INTO sel_bin_dirs WITH RECURSIVE b(id) AS (SELECT id FROM sel_bin_dirs
               UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b;
             INSERT OR IGNORE INTO sel_bin SELECT f.id FROM sel_bin_dirs d CROSS JOIN files f ON f.dir_id=d.id;
             DELETE FROM sel WHERE id IN (SELECT id FROM sel_bin);
             DELETE FROM sel_dirs WHERE id IN (SELECT id FROM sel_bin_dirs);",
        )?;
        // The nearest rule decides: a file's own, else its folder's, else the folder above.
        let mut rule: HashMap<i64, bool> = HashMap::new();
        for d in dirs {
            rule.insert(*d, true);
        }
        for d in ex_dirs {
            rule.insert(*d, false);
        }
        let mut nearest: HashMap<i64, bool> = HashMap::new();
        let mut dir_chosen = |conn: &rusqlite::Connection, start: i64| -> Result<bool> {
            let mut chain = Vec::new();
            let mut at = start;
            let found = loop {
                if let Some(v) = nearest.get(&at) {
                    break *v;
                }
                chain.push(at);
                if let Some(v) = rule.get(&at) {
                    break *v;
                }
                let parent: Option<i64> = conn
                    .prepare_cached("SELECT parent_id FROM dirs WHERE id=?1")?
                    .query_row([at], |r| r.get(0))
                    .optional()?;
                match parent {
                    Some(p) if p != 0 => at = p,
                    _ => break false,
                }
            };
            for d in chain {
                nearest.insert(d, found);
            }
            Ok(found)
        };
        let mut rows: Vec<(i64, i64, Vec<u8>, i64, Option<Vec<u8>>, i64, i64, i64)> = self
            .conn
            .prepare(
                "SELECT f.id,f.dir_id,f.name,f.size,f.full_hash,f.dev,f.ino,f.nlink FROM sel s JOIN files f ON f.id=s.id",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?,
                    r.get(7)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        let ex_files: std::collections::HashSet<i64> = ex_files.iter().copied().collect();
        let in_files: std::collections::HashSet<i64> = files.iter().copied().collect();
        let mut kept_rows = Vec::new();
        for row in rows.drain(..) {
            let chosen = if ex_files.contains(&row.0) {
                false
            } else if in_files.contains(&row.0) {
                true
            } else {
                dir_chosen(self.conn, row.1)?
            };
            if chosen {
                kept_rows.push(row);
            }
        }
        rows = kept_rows;
        if let Some(seen) = only {
            let mut mine = Vec::new();
            for row in rows.drain(..) {
                let path = self.paths.bytes(self.conn, row.1, Some(&row.2))?;
                if seen.inside(&path) && !seen.hidden_for_me(&path) {
                    mine.push(row);
                }
            }
            rows = mine;
        }
        let sel_dirs: Vec<i64> = self
            .conn
            .prepare("SELECT id FROM sel_dirs")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut folders = 0i64;
        for d in sel_dirs {
            if !dir_chosen(self.conn, d)? {
                continue;
            }
            if let Some(seen) = only {
                let path = self.paths.bytes(self.conn, d, None)?;
                if !seen.inside(&path) || seen.hidden_for_me(&path) {
                    continue;
                }
            }
            folders += 1;
        }
        if only.is_some() {
            let bytes: i64 = rows.iter().map(|r| r.3).sum();
            return Ok(json!({"files": rows.len(), "folders": folders, "bytes": bytes}));
        }
        let (mut skipped, mut without, mut going) = (0i64, 0i64, Vec::new());
        let mut kept_for: HashMap<Vec<u8>, bool> = HashMap::new();
        for (_, dir, name, size, hash, dev, ino, nlink) in &rows {
            let path = self.paths.bytes(self.conn, *dir, Some(name))?;
            if self.shield.file(&path, hash.as_deref()).stays() {
                skipped += 1;
                continue;
            }
            if *size == 0 {
                going.push((*dev, *ino, *nlink, 0));
                continue;
            }
            let Some(hash) = hash else {
                without += 1;
                continue;
            };
            let kept = match kept_for.get(hash) {
                Some(known) => *known,
                None => {
                    let known = self.kept_elsewhere(owner, away, hash, done)?;
                    kept_for.insert(hash.clone(), known);
                    known
                }
            };
            if kept {
                going.push((*dev, *ino, *nlink, *size));
            } else {
                without += 1;
            }
        }
        // Space comes back only for a physical file whose every name goes.
        let mut names: HashMap<(i64, i64), (i64, i64, i64)> = HashMap::new();
        for (dev, ino, nlink, size) in &going {
            names.entry((*dev, *ino)).or_insert((0, *nlink, *size)).0 += 1;
        }
        let frees: i64 = names
            .values()
            .filter(|(seen, nlink, _)| nlink <= seen)
            .map(|v| v.2)
            .sum();
        Ok(json!({
            "files": rows.len(), "folders": folders, "frees": frees, "skipped": skipped,
            "without": without, "going": going.len(),
        }))
    }

    /// True when a copy of this content stays outside the selection, in a place that counts.
    /// For anyone but the owner, a copy below a hidden prefix does not count: it would tell
    /// what the hidden folder holds (3a must-fix c).
    fn kept_elsewhere(&mut self, owner: bool, away: &Away, hash: &[u8], done: i64) -> Result<bool> {
        let rows: Vec<(i64, Vec<u8>)> = self
            .conn
            .prepare_cached(
                "SELECT dir_id,name FROM files WHERE full_hash=?1 AND generation>=?2 AND +status='ok'
                   AND id NOT IN (SELECT id FROM sel) AND id NOT IN (SELECT id FROM sel_bin)
                   AND (?3 OR (dir_id NOT IN (SELECT id FROM hidden_dirs)
                               AND id NOT IN (SELECT id FROM hidden_files)))",
            )?
            .query_map(params![hash, done, owner], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (dir, name) in rows {
            let path = self.paths.bytes(self.conn, dir, Some(&name))?;
            if self.shield.file(&path, None).leave.is_none() && !away.uncounted_place(&path, false)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
