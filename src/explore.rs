//! The tree of folders, and what each thing in one folder is, with one badge for each row.
//! Read from the index only; hidden folders never leave this module.

use crate::db;
use crate::findings::View;
use crate::homes::Labels;
use crate::keeper::Label;
use crate::shield::folder_word;
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

pub const PAGE: usize = 100;

/// The words on the badge. Never more than one for a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    Keep,
    Extra,
    Only,
    Check,
    Both,
}

impl Badge {
    pub fn word(self) -> &'static str {
        match self {
            Badge::Keep => "keep",
            Badge::Extra => "extra",
            Badge::Only => "only",
            Badge::Check => "check",
            Badge::Both => "both",
        }
    }
    pub fn of_role(role: &str) -> Badge {
        match role {
            "extra" | "in_extra" => Badge::Extra,
            "check" => Badge::Check,
            "both" => Badge::Both,
            _ => Badge::Keep,
        }
    }
}

/// Why a file was not read, in words.
fn status_words(status: &str) -> &'static str {
    match status {
        "fresh" => "it changed minutes before the scan",
        "added" => "it was added after the last scan",
        "off" => "TidyDrive looks at its copies now",
        "changed" => "it changed while it was read",
        "unsaved" => "it may not be saved on the disk: check the disk",
        "no_permission" => "no permission to read it",
        "gone" => "the last scan did not find it any more",
        _ => "it could not be read",
    }
}

fn label_word(label: Option<Label>) -> Option<&'static str> {
    label.map(Label::word)
}

/// A path as a person says it: Photos > 2019 > Goa.
fn said(path: &[u8]) -> String {
    db::lossy(path).replace('/', " > ")
}

/// A copy in sight: the file, its path, its device and inode.
type SeenMember = (i64, Vec<u8>, (i64, i64));

/// Said of a file with no copy.
const ONLY: &str = "No copy of it was found";

fn more_places(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => " and 1 more place".into(),
        n => format!(" and {n} more places"),
    }
}

pub(crate) struct File {
    pub(crate) id: i64,
    pub(crate) name: Vec<u8>,
    pub(crate) size: i64,
    pub(crate) mtime_ns: i64,
    pub(crate) status: String,
    pub(crate) generation: i64,
}

impl View<'_> {
    pub(crate) fn last_done(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
            [self.root_id],
            |r| r.get(0),
        )?)
    }

    /// The row of a folder that may be shown; 0 means the root.
    pub fn open_dir(&self, dir: i64) -> Result<Option<i64>> {
        let id = if dir == 0 {
            db::dir_at(self.conn, self.root_id, b"")?
        } else {
            self.conn
                .query_row(
                    "SELECT id FROM dirs WHERE id=?1 AND root_id=?2",
                    [dir, self.root_id],
                    |r| r.get(0),
                )
                .optional()?
        };
        self.load_hidden()?;
        match id {
            Some(id) if !self.hidden_now(id, 0)? => Ok(Some(id)),
            _ => Ok(None),
        }
    }

    pub(crate) fn subfolders(&self, dir: i64, done: i64) -> Result<Vec<(i64, Vec<u8>, i64, i64)>> {
        let all: Vec<(i64, Vec<u8>, i64, i64)> = self
            .conn
            .prepare_cached(
                "SELECT id,name,file_count,total_size FROM dirs WHERE parent_id=?1 AND generation>=?2 ORDER BY lower(CAST(name AS TEXT)),id",
            )?
            .query_map([dir, done], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        // What the scan added up holds what is hidden below too: the owner's to know.
        let roll = if self.others() {
            Some(self.roll()?)
        } else {
            None
        };
        // The roll-up fills the tables of hidden things afresh, from the same prefixes.
        let mut out = Vec::new();
        for mut row in all {
            if self.hidden_now(row.0, 0)? {
                continue;
            }
            if let Some(roll) = &roll {
                let c = roll.count(row.0);
                (row.2, row.3) = (c.files + c.empty + c.binned, c.bytes + c.binned_bytes);
            }
            out.push(row);
        }
        Ok(out)
    }

    /// True when a folder holds files and every one of them, however deep, is an only copy:
    /// checked, and in no finding. Empty files say nothing either way. It stops at the first
    /// file that is not, so only a folder that earns the mark is read to its end.
    pub(crate) fn all_only(&self, dir: i64, done: i64) -> Result<bool> {
        if self.others() {
            // Whether it is copied in a hidden folder, or holds one, is the owner's to know. The
            // roll-up knows it at once, but for a folder with files that wait in the Safe Bin.
            let c = self.roll()?.count(dir);
            if c.binned == 0 {
                return Ok(c.files > 0 && c.only == c.files && c.unchecked == 0);
            }
            return self.all_only_seen(dir, done);
        }
        Ok(self
            .conn
            .prepare_cached(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL
               SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
             SELECT EXISTS(SELECT 1 FROM b CROSS JOIN files f ON f.dir_id=b.id
                            WHERE f.generation>=?2 AND f.status<>'gone' AND f.size>0)
                AND NOT EXISTS(SELECT 1 FROM b CROSS JOIN shown_files f ON f.dir_id=b.id
                            WHERE f.generation>=?2 AND f.status<>'gone' AND f.size>0
                              AND (f.status<>'ok' OR f.generation>?2 OR EXISTS(
                                SELECT 1 FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                                 WHERE m.item_id=f.id AND g.kind='file')))",
            )?
            .query_row([dir, done], |r| r.get(0))?)
    }

    /// `all_only` of the files in sight and their copies in sight.
    fn all_only_seen(&self, dir: i64, done: i64) -> Result<bool> {
        let seen = |f: &str| {
            format!(
                "{f}.dir_id NOT IN (SELECT id FROM temp.hidden_dirs) AND {f}.id NOT IN (SELECT id FROM temp.hidden_files)"
            )
        };
        let files = format!(
            "b CROSS JOIN files f ON f.dir_id=b.id WHERE f.generation>=?2 AND f.status<>'gone' AND f.size>0 AND {}",
            seen("f")
        );
        Ok(self
            .conn
            .prepare_cached(&format!(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL
                   SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
                 SELECT EXISTS(SELECT 1 FROM {files})
                    AND NOT EXISTS(SELECT 1 FROM {files} AND (f.status<>'ok' OR f.generation>?2 OR EXISTS(
                      SELECT 1 FROM group_members m JOIN shown_groups g ON g.id=m.group_id AND g.kind='file'
                        JOIN group_members n ON n.group_id=g.id JOIN files o ON o.id=n.item_id
                       WHERE m.item_id=f.id AND o.status<>'gone' AND NOT (o.dev=f.dev AND o.ino=f.ino) AND {})))",
                seen("o")
            ))?
            .query_row([dir, done], |r| r.get(0))?)
    }

    fn crumbs(&mut self, dir: i64) -> Result<Value> {
        let mut chain = self.paths.chain(self.conn, dir)?;
        chain.reverse();
        let names = self.paths.names(self.conn, dir)?;
        Ok(chain
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                let name = if i == 0 {
                    "the top folder".into()
                } else {
                    db::lossy(&names[i - 1])
                };
                json!({"id": id, "name": name})
            })
            .collect())
    }

    /// One folder without what is in it: where it is and what was said about it.
    pub fn header(&mut self, dir: i64) -> Result<Option<Value>> {
        let Some(dir) = self.open_dir(dir)? else {
            return Ok(None);
        };
        let labels = Labels::load(self.conn)?;
        let path = self.paths.bytes(self.conn, dir, None)?;
        Ok(Some(json!({
            "id": dir, "path": folder_word(&path), "top": path.is_empty(), "crumbs": self.crumbs(dir)?,
            "label": label_word(labels.of(&path, false)), "own": label_word(labels.own(&path)),
            "leave": self.shield.whole_folder(&path).leave.map(|r| r.label),
        })))
    }

    /// One folder and the folders directly in it, for the tree and the folder picker.
    pub fn folder(&mut self, dir: i64) -> Result<Option<Value>> {
        let Some(dir) = self.open_dir(dir)? else {
            return Ok(None);
        };
        let done = self.last_done()?;
        let labels = Labels::load(self.conn)?;
        let path = self.paths.bytes(self.conn, dir, None)?;
        let mut children = Vec::new();
        for (id, name, files, bytes) in self.subfolders(dir, done)? {
            let mut below = path.clone();
            if !below.is_empty() {
                below.push(b'/');
            }
            below.extend(&name);
            let more = self
                .conn
                .prepare_cached("SELECT id FROM dirs WHERE parent_id=?1 AND generation>=?2")?
                .query_map([id, done], |r| r.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            // A hidden folder below is not told of, not even by the arrow that would open to none.
            let mut open = !self.others() && !more.is_empty();
            for d in more.iter().filter(|_| self.others()) {
                open |= !self.hidden_now(*d, 0)?;
            }
            children.push(json!({
                "id": id, "name": db::lossy(&name), "files": files, "bytes": bytes,
                "label": label_word(labels.of(&below, false)),
                "leave": self.shield.whole_folder(&below).leave.map(|r| r.label),
                "only": self.all_only(id, done)?,
                "more": open,
            }));
        }
        Ok(Some(json!({
            "id": dir, "path": folder_word(&path), "top": path.is_empty(), "crumbs": self.crumbs(dir)?,
            "label": label_word(labels.of(&path, false)), "own": label_word(labels.own(&path)),
            "leave": self.shield.whole_folder(&path).leave.map(|r| r.label), "children": children,
        })))
    }

    /// Everything directly in a folder, each with one badge and a quiet line about its copies.
    pub fn by_folder(&mut self, dir: i64, page: usize) -> Result<Option<Value>> {
        let Some(mut out) = self.folder(dir)? else {
            return Ok(None);
        };
        let dir = out["id"].as_i64().unwrap_or(0);
        let done = self.last_done()?;
        let folders = self.subfolders(dir, done)?;
        let files: Vec<File> = self
            .conn
            .prepare(
                "SELECT id,name,size,mtime_ns,status,generation FROM shown_files
                  WHERE dir_id=?1 AND generation>=?2 AND status<>'gone' ORDER BY lower(CAST(name AS TEXT)),id",
            )?
            .query_map([dir, done], |r| {
                Ok(File {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    size: r.get(2)?,
                    mtime_ns: r.get(3)?,
                    status: r.get(4)?,
                    generation: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let mut open = Vec::new();
        for f in files {
            if !self.hidden_now(dir, f.id)? {
                open.push(f);
            }
        }
        let total = folders.len() + open.len();
        let pages = total.div_ceil(PAGE).max(1);
        let page = page.min(pages - 1);
        let above = self.extra_above(dir)?;
        let mut rows = Vec::new();
        for i in (page * PAGE)..((page + 1) * PAGE).min(total) {
            rows.push(if let Some((id, name, files, bytes)) = folders.get(i) {
                self.folder_row(*id, name, *files, *bytes, above.as_deref(), true)?
            } else {
                self.file_row(&open[i - folders.len()], done, above.as_deref())?
            });
        }
        out["rows"] = json!(rows);
        out["total"] = json!(total);
        out["page"] = json!(page);
        out["pages"] = json!(pages);
        Ok(Some(out))
    }

    /// When a folder is in one that is called extra: how sure that is.
    pub(crate) fn extra_above(&mut self, dir: i64) -> Result<Option<String>> {
        for id in self.paths.chain(self.conn, dir)? {
            let found: Option<String> = self
                .conn
                .prepare_cached(
                    "SELECT g.confidence FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                      WHERE m.item_id=?1 AND g.kind='folder' AND g.nested=0 AND m.role='extra'
                        AND (g.hidden=0 OR NOT ?2)",
                )?
                .query_row(params![id, self.others()], |r| r.get(0))
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// The badge and the quiet line for one copy in a finding.
    fn copy_words(
        &mut self,
        group: i64,
        kind: &str,
        item: i64,
        above: Option<&str>,
    ) -> Result<(Badge, bool, String)> {
        let (reason, confidence): (String, String) = self.conn.query_row(
            "SELECT keeper_reason,confidence FROM shown_groups WHERE id=?1",
            [group],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let list = self.members(group, kind, 200)?;
        let Some(mine) = list.iter().find(|m| m.item == item) else {
            return Ok((
                Badge::Check,
                false,
                "It is in a finding with very many copies.".into(),
            ));
        };
        let others = list.len() - 1;
        let first = |roles: &[&str]| {
            list.iter()
                .find(|m| m.item != item && roles.contains(&m.role.as_str()))
                .map(|m| said(&m.path))
        };
        let any = list.iter().find(|m| m.item != item).map(|m| said(&m.path));
        let kept = first(&["keep", "in_kept", "protected", "both", "check"]).or(any.clone());
        let place = |p: Option<String>| p.unwrap_or_else(|| "another place".into());
        let more = more_places(others.saturating_sub(1));
        let probably = confidence == "probably";
        // The rule by its name; its whole sentence is on the page of the finding.
        let rule = reason.split(':').next().unwrap_or("");
        Ok(match mine.role.as_str() {
            // What stays by a rule or a mark says so before anything else.
            _ if mine.why.leave.is_some() => {
                let label = mine.why.leave.as_ref().map_or("", |r| r.label.as_str());
                (
                    Badge::Keep,
                    false,
                    format!("Left alone: {label}. Also in {}{more}", place(any)),
                )
            }
            _ if mine.why.mark.is_some() => {
                let label = mine.why.mark.as_ref().map_or("", |r| r.label.as_str());
                (
                    Badge::Keep,
                    false,
                    format!("Protected: {label}. Also in {}{more}", place(any)),
                )
            }
            "extra" => (
                Badge::Extra,
                probably,
                format!("Kept copy: {} ({rule})", place(kept)),
            ),
            "in_extra" => (
                Badge::Extra,
                above == Some("probably"),
                format!("Goes with its folder. Kept copy: {}", place(kept)),
            ),
            "check" => (
                Badge::Check,
                false,
                format!("Same as {}{more}. {reason}", place(any)),
            ),
            "both" => (
                Badge::Both,
                false,
                format!("Also in {}{more}. Both stay", place(any)),
            ),
            "keep" if first(&["both"]).is_some() => (
                Badge::Both,
                false,
                format!("Also in {}{more}. Both stay", place(any)),
            ),
            // The reason is this row's, the one that is kept: said of it, before the place of
            // the copy, so "Work copy (Main folder)" never names the copy as the Main folder.
            "keep" => (
                Badge::Keep,
                probably && first(&["extra", "in_extra"]).is_some(),
                if others > 1 {
                    format!("Kept here ({rule}). Copies are in {}{more}", place(any))
                } else {
                    format!("Kept here ({rule}). The copy is in {}", place(any))
                },
            ),
            "link" => (
                Badge::Keep,
                false,
                format!(
                    "The same physical file as {}",
                    place(first(&["keep"]).or(any))
                ),
            ),
            _ => (
                Badge::Keep,
                false,
                format!("Its folder stays. Also in {}{more}", place(any)),
            ),
        })
    }

    /// The copies of a finding that this reader may see: the file, its path, and which file on
    /// the disk it is. None when they are all names of one file, as a name is no copy.
    pub(crate) fn seen_members(&mut self, group: i64) -> Result<Vec<SeenMember>> {
        type Row = (i64, i64, Vec<u8>, (i64, i64));
        let rows: Vec<Row> = self
            .conn
            .prepare_cached(
                "SELECT f.id,f.dir_id,f.name,f.dev,f.ino FROM group_members m JOIN files f ON f.id=m.item_id
                  WHERE m.group_id=?1 AND f.status<>'gone' ORDER BY f.id LIMIT 2000",
            )?
            .query_map([group], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, (r.get(3)?, r.get(4)?)))
            })?
            .collect::<Result<_, _>>()?;
        let mut out: Vec<SeenMember> = Vec::new();
        for (id, dir, name, disk) in rows {
            if !self.hidden_now(dir, id)? {
                let path = self.paths.bytes(self.conn, dir, Some(&name))?;
                out.push((id, path, disk));
            }
        }
        if out.iter().all(|m| m.2 == out[0].2) {
            out.clear();
        }
        Ok(out)
    }

    pub(crate) fn folder_row(
        &mut self,
        id: i64,
        name: &[u8],
        files: i64,
        bytes: i64,
        above: Option<&str>,
        counts: bool,
    ) -> Result<Value> {
        let group: Option<(i64, bool)> = self
            .conn
            .prepare_cached(
                "SELECT g.id,g.hidden FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                  WHERE m.item_id=?1 AND g.kind='folder' AND g.nested=0 AND g.rule<>'by-file'",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let done = self.last_done()?;
        let mut out = json!({
            "kind": "folder", "id": id, "name": db::lossy(name), "files": files, "size": bytes,
            "badge": null, "hollow": false, "text": "", "group": null, "only": self.all_only(id, done)?,
        });
        match group {
            Some((group, false)) => {
                let (badge, hollow, text) = self.copy_words(group, "folder", id, above)?;
                out["badge"] = json!(badge.word());
                out["hollow"] = json!(hollow);
                out["text"] = json!(text);
                out["group"] = json!(group);
            }
            _ if above.is_some() => {
                out["badge"] = json!(Badge::Extra.word());
                out["hollow"] = json!(above == Some("probably"));
                out["text"] = json!("Goes with the folder it is in");
            }
            _ if !counts => {}
            _ => {
                let (extra, check): (i64, i64) = self.conn.query_row(
                    "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
                     SELECT coalesce(sum(m.role IN ('extra','in_extra')),0),coalesce(sum(m.role='check'),0)
                       FROM b CROSS JOIN files f ON f.dir_id=b.id CROSS JOIN group_members m ON m.item_id=f.id
                       CROSS JOIN shown_groups g ON g.id=m.group_id WHERE g.kind='file' AND g.hidden=0",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let mut words = Vec::new();
                if extra > 0 {
                    words.push(format!("{extra} extra"));
                }
                if check > 0 {
                    words.push(format!("{check} to check"));
                }
                out["text"] = json!(words.join(", "));
            }
        }
        Ok(out)
    }

    pub(crate) fn file_row(&mut self, f: &File, done: i64, above: Option<&str>) -> Result<Value> {
        let group: Option<(i64, bool)> = self
            .conn
            .prepare_cached(
                "SELECT g.id,g.hidden FROM group_members m JOIN shown_groups g ON g.id=m.group_id
                  WHERE m.item_id=?1 AND g.kind='file'",
            )?
            .query_row([f.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (badge, hollow, text) = if f.status != "ok" {
            (
                Badge::Check,
                false,
                format!("Not checked yet: {}", status_words(&f.status)),
            )
        } else {
            match group {
                Some((group, false)) => self.copy_words(group, "file", f.id, above)?,
                // The finding holds a hidden copy: not even that is told. What is said is of the
                // copies in sight, as if there were no other.
                Some((group, true)) if self.others() => {
                    let list = self.seen_members(group)?;
                    let me = list.iter().find(|m| m.0 == f.id).map(|m| m.2);
                    let mut others = list.iter().filter(|m| Some(m.2) != me);
                    match (others.next(), others.count()) {
                        (None, _) => (Badge::Only, false, ONLY.into()),
                        (Some(o), more) => (
                            Badge::Keep,
                            false,
                            format!("Also in {}{}", said(&o.1), more_places(more)),
                        ),
                    }
                }
                Some(_) => (
                    Badge::Keep,
                    false,
                    "Its copies are in a folder that is not shown".into(),
                ),
                None if f.size == 0 => (Badge::Keep, false, "Empty file, frees nothing".into()),
                None if f.generation > done => (
                    Badge::Check,
                    false,
                    "Not checked yet: the scan is still running".into(),
                ),
                None => (Badge::Only, false, ONLY.into()),
            }
        };
        Ok(json!({
            "kind": "file", "id": f.id, "name": db::lossy(&f.name), "files": 1, "size": f.size,
            "modified": f.mtime_ns.div_euclid(1_000_000_000), "badge": badge.word(), "hollow": hollow,
            "text": text, "group": group.filter(|g| !g.1).map(|g| g.0),
        }))
    }

    /// True when the folder can be chosen: it is there and it may be shown.
    pub fn chosen_path(&mut self, dir: i64) -> Result<Option<Vec<u8>>> {
        match self.open_dir(dir)? {
            Some(id) => Ok(Some(self.paths.bytes(self.conn, id, None)?)),
            None => Ok(None),
        }
    }
}
