//! Copying files into another folder, and merging two folders into one. Nothing here moves or
//! removes a file of the person's: it only makes new files, each checked by content against
//! its source. The one step that takes something away is the normal Plan into the Safe Bin,
//! made and checked by the engine like any other, and only after a fresh scan has seen the
//! copies.
//!
//! Two kinds of job:
//! - "gather": the files of a folder that have no copy in a Main folder yet are copied into a
//!   new folder "From <name>" inside a Main folder, with their layout. The folder then is a
//!   whole copy and can go to the Safe Bin in one step.
//! - "merge": the files of one folder that the other lacks (by content, wherever they are in
//!   it) are copied into the folder that stays, at the same place; the emptied folder goes to
//!   the Safe Bin; the folder that stays may then take a new name in the same parent folder.
//! - "merge_many" (group 3 T6): several folders merged into one by one press. It is only a Plan
//!   and a record: the press turns it into one "merge" job per folder, in order, each with its
//!   own Plan, checks, Safe Bin step and Undo. The worker never runs a "merge_many" row.
//!
//! Steps, each only after the one before succeeded, written down as they go so that a stop at
//! any point goes on where it was: restore point, copy (each file checked), check, scan, and
//! for a merge: Safe Bin, tidy (what the other folder left that holds nothing goes into the
//! same Safe Bin batch), rename.

use super::disk::{self, Folder, Kind, Made};
use super::journal::Journal;
use super::transfer::{self, Part};
use super::unsaved::{self, Again};
use super::verify::split;
use super::{Engine, Refusal, Who, count, lossy, refuse, size_words};
use crate::access::Seen;
use crate::db::{self, Paths};
use crate::gate::{Gate, Stopped};
#[cfg(test)]
use crate::paths::rename_path;
use crate::paths::{join, with_tag, within};
use crate::places::Place;
use crate::rollup::{self, Scope};
use crate::shield::Shield;
use crate::web_safe::Access;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

mod merge;
mod plan;
mod queue;
mod run;
mod set;

use queue::Flow;
pub use queue::{LIVE, any_live, held};
pub use run::take_end_waits;
pub use run::words_seen;
pub use set::{MOST_IN_SET, SetCount, set_count};

use crate::paths::last_name;
use crate::safe::leftovers::leftovers;

/// A Plan is good for an hour, like a clean-up Plan.
const PLAN_LIFE: i64 = 3600;
/// Files changed this recently may still be in use.
const RECENT_NS: i64 = 10 * 60 * 1_000_000_000;
/// The Safe Bin leaves a file changed this recently where it is.
const DAY_NS: i64 = 24 * 3600 * 1_000_000_000;
/// Copying stops when less than this would be left on the disk.
const KEEP_FREE: i64 = 1 << 30;

fn parent_of(path: &[u8]) -> Vec<u8> {
    match path.iter().rposition(|b| *b == b'/') {
        Some(i) => path[..i].to_vec(),
        None => Vec::new(),
    }
}

/// "Photos › 2019" for sentences.
fn shown(path: &[u8]) -> String {
    lossy(path).replace('/', " › ")
}

/// One file to copy. Paths are below the root, as hex.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub from: String,
    pub to: String,
    pub size: i64,
    pub mtime_ns: i64,
    /// The full hash from the scan, when the scan read the file whole.
    pub hash: Option<String>,
    /// The file came in under another name, because the place had a different file.
    pub renamed: bool,
}

impl Item {
    fn source_path(&self) -> Vec<u8> {
        hex::decode(&self.from).unwrap_or_default()
    }
    fn dest_path(&self) -> Vec<u8> {
        hex::decode(&self.to).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CopyPlan {
    /// "gather" or "merge".
    pub kind: String,
    /// The folder the files come from (for a merge: the one that goes to the Safe Bin).
    pub source: String,
    /// Gather: the Main folder. Merge: the folder that stays.
    pub target: String,
    /// The folder the files land in: "From …" inside the Main folder, or the folder that stays.
    pub dest: String,
    pub items: Vec<Item>,
    pub bytes: i64,
    pub free: i64,
    /// Files whose content is in the target already.
    pub already: i64,
    /// Of `already`, those whose content is only twice in the folder that goes (merge).
    #[serde(default)]
    pub twins: i64,
    /// Empty files: copied (merge, when the name is free) or left (gather).
    pub empty: i64,
    pub hidden: i64,
    pub renamed: Vec<String>,
    pub recent: Vec<String>,
    /// Merge: files of the other folder changed in the last day. The Safe Bin leaves them.
    #[serde(default)]
    pub fresh: i64,
    /// Merge: files of the other folder that stay where they are, as another name of the same
    /// file is elsewhere or they are protected; their content is copied all the same.
    #[serde(default)]
    pub stay: i64,
    pub source_files: i64,
    pub target_files: i64,
    /// Merge: the name the folder that stays has at the end, and the Safe Bin's days.
    pub new_name: Option<String>,
    pub retention_days: i64,
    pub button: String,
    pub typed: bool,
    /// Why MOVE must be typed, in one sentence for the page.
    #[serde(default)]
    pub typed_why: String,
    /// Plain sentences for the Plan.
    pub lines: Vec<String>,
    /// For the page: the two folders' names and what else could be the name.
    pub source_name: String,
    pub target_name: String,
    pub names: Vec<String>,
    /// The files of the folder copied from (path, size, modified time), as one hash: a queued
    /// copy or merge is skipped at its turn when they changed (16 B.1).
    #[serde(default)]
    pub source_sig: String,
    /// A merge of a set (group 3 T6): its place in the set, 1 for the first; 0 for a merge on its
    /// own. A later merge of a set may find copies an earlier one made (`queue::changed`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub set_nth: u32,
    /// "merge_many": the merges of the set, in their order, each a merge Plan. Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pairs: Vec<CopyPlan>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl CopyPlan {
    fn source_bytes(&self) -> Vec<u8> {
        hex::decode(&self.source).unwrap_or_default()
    }
    fn target_bytes(&self) -> Vec<u8> {
        hex::decode(&self.target).unwrap_or_default()
    }
    fn dest_bytes(&self) -> Vec<u8> {
        hex::decode(&self.dest).unwrap_or_default()
    }
}

/// Said of a number that is no Plan, and of another person's Plan: one answer, before any other
/// question about it.
pub const NO_PLAN: &str = "That is not a Plan TidyDrive made. Make a Plan first.";

/// Who asked, kept with the job. The worker reads the person again from the People list each
/// time it takes the job up (queue::who_now); `id` and `folders` are kept for a merge that must
/// finish after the person left the list (queue::saved_who) and for the older program the undo
/// returns to, which reads them (code review of round 2, NIT 8).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoSaved {
    pub key: String,
    pub name: String,
    id: i64,
    folders: Vec<String>,
}

/// Ruling S(ii): copies out of a folder that is or holds a hidden one, into a place that is not
/// hidden, are in sight of family and viewers where they arrive. One test for the Plan's words
/// and the job's end words (code review of 848f94d, N3; group 3 T7).
pub(super) fn copy_out_of_hidden(conn: &Connection, source: &[u8], dest: &[u8]) -> Result<bool> {
    let keys = db::hidden_keys(conn)?;
    Ok(db::touches_prefix(source, &keys) && !db::under_prefix(dest, &keys))
}

impl WhoSaved {
    /// The name the person has now, for a line written at the end of a job: they can get another
    /// while it runs, and lines are theirs by name (`history::is_theirs`). The saved one when
    /// the list cannot be read. Of someone removed it says so: the bare name can be another
    /// person's by now.
    pub(crate) fn name_now(&self, conn: &Connection) -> String {
        let id = self
            .key
            .strip_prefix("family:")
            .and_then(|n| n.parse::<i64>().ok());
        let Some(id) = id else {
            return self.name.clone();
        };
        let now = conn
            .query_row("SELECT name FROM people WHERE id=?1", [id], |r| r.get(0))
            .optional();
        match now {
            Ok(Some(name)) => name,
            Ok(None) => format!("{} (removed)", self.name),
            Err(_) => self.name.clone(),
        }
    }
}

pub(crate) fn save_who(who: &Who, owner: &str) -> WhoSaved {
    match who {
        Who::Family { id, name, folders } => WhoSaved {
            key: who.key(),
            name: name.clone(),
            id: *id,
            folders: folders.iter().map(hex::encode).collect(),
        },
        _ => WhoSaved {
            key: who.key(),
            name: who.name(owner),
            id: 0,
            folders: Vec::new(),
        },
    }
}

struct FileRow {
    id: i64,
    path: Vec<u8>,
    size: i64,
    mtime_ns: i64,
    hash: Option<Vec<u8>>,
    ok: bool,
    group: Option<i64>,
    dev: i64,
    ino: i64,
    nlink: i64,
}

fn done_generation(conn: &Connection, root_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?)
}

/// Every file in a folder, however deep, with the set of copies it belongs to.
fn files_below(
    conn: &Connection,
    paths: &mut Paths,
    dir: i64,
    done: i64,
    seen: &crate::access::Seen,
) -> Result<Vec<FileRow>> {
    let off = crate::scan::owed::off_known(conn, done, None, |_, d| {
        let path = paths.bytes(conn, d, None)?;
        Ok(seen.inside(&path) && !seen.hidden_for_me(&path))
    })?;
    type Row = (
        i64,
        i64,
        Vec<u8>,
        i64,
        i64,
        Option<Vec<u8>>,
        String,
        Option<i64>,
    );
    let rows: Vec<(Row, (i64, i64, i64))> = conn
        .prepare(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
             SELECT f.id,f.dir_id,f.name,f.size,f.mtime_ns,f.full_hash,f.status,
                    (SELECT m.group_id FROM group_members m JOIN shown_groups g ON g.id=m.group_id AND g.kind='file' WHERE m.item_id=f.id),
                    f.dev,f.ino,f.nlink
               FROM b JOIN shown_files f ON f.dir_id=b.id WHERE f.generation>=?2 AND f.status<>'gone' ORDER BY f.dir_id,f.name",
        )?
        .query_map(params![dir, done], |r| {
            Ok((
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?),
                (r.get(8)?, r.get(9)?, r.get(10)?),
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for ((id, fdir, name, size, mtime_ns, hash, status, group), (dev, ino, nlink)) in rows {
        out.push(FileRow {
            id,
            path: paths.bytes(conn, fdir, Some(&name))?,
            size,
            mtime_ns,
            hash,
            ok: status == "ok" || (status == "off" && off.contains_key(&id)),
            group: group.or_else(|| off.get(&id).copied().flatten()),
            dev,
            ino,
            nlink,
        });
    }
    Ok(out)
}

/// One hash of the files of a folder as the index has them (path, size, modified time), leaving
/// out what is in the Safe Bin.
fn signature(files: &[FileRow], in_bin: &HashSet<Vec<u8>>) -> String {
    let mut h = blake3::Hasher::new();
    for f in files.iter().filter(|f| !in_bin.contains(&f.path)) {
        h.update(&(f.path.len() as u64).to_le_bytes());
        h.update(&f.path);
        h.update(&f.size.to_le_bytes());
        h.update(&f.mtime_ns.to_le_bytes());
    }
    h.finalize().to_hex().to_string()
}

/// The other files with the same content: their paths, when the scan read them well.
fn members(
    conn: &Connection,
    paths: &mut Paths,
    group: i64,
    not: i64,
) -> Result<Vec<(i64, Vec<u8>)>> {
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare_cached(
            // CROSS JOIN keeps SQLite from walking every file with status 'ok' first.
            "SELECT f.dir_id,f.name FROM group_members m CROSS JOIN files f ON f.id=m.item_id
              WHERE m.group_id=?1 AND f.id<>?2 AND f.status='ok'",
        )?
        .query_map(params![group, not], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (d, n) in rows {
        out.push((d, paths.bytes(conn, d, Some(&n))?));
    }
    Ok(out)
}

/// Whether something has that path on the disk now.
fn on_disk(root: &Folder, path: &[u8]) -> bool {
    let (above, name) = split(path);
    if name.is_empty() {
        return true;
    }
    match root.open_names(&above) {
        Ok(dir) => !matches!(dir.stat_maybe(&name), Ok(None)),
        Err(rustix::io::Errno::NOENT) | Err(rustix::io::Errno::NOTDIR) => false,
        Err(_) => true,
    }
}

/// "photo.jpg" becomes "photo (from Old phone).jpg", then "photo (from Old phone 2).jpg".
fn other_name(name: &[u8], from: &str, n: usize) -> Vec<u8> {
    // The name as text first: a name that is not UTF-8 reads with U+FFFD, as it always has here.
    let text = String::from_utf8_lossy(name);
    let tag = if n == 0 {
        from.to_string()
    } else {
        format!("{from} {}", n + 1)
    };
    with_tag(text.as_bytes(), &format!("from {tag}"), false)
}

/// A name for the two folders together: "Mira phone 2021-2023" from "Mira phone 2021" and
/// "Mira phone 2023", when they differ only in a number at the end.
pub fn combined_name(a: &str, b: &str) -> Option<String> {
    let split_num = |s: &str| {
        let digits = s.chars().rev().take_while(|c| c.is_ascii_digit()).count();
        let (head, tail) = s.split_at(s.len() - digits);
        (head.to_string(), tail.to_string())
    };
    let (ha, na) = split_num(a.trim());
    let (hb, nb) = split_num(b.trim());
    if na.is_empty() || nb.is_empty() || ha != hb || na == nb {
        return None;
    }
    let (lo, hi) = if na.parse::<u64>().ok()? <= nb.parse::<u64>().ok()? {
        (na, nb)
    } else {
        (nb, na)
    };
    Some(format!("{ha}{lo}-{hi}"))
}

fn check_new_name(name: &str) -> Result<()> {
    let n = name.trim();
    if n.is_empty()
        || n.len() > 200
        || n == "."
        || n == ".."
        || n.contains('/')
        || n.contains('\0')
        || n.starts_with('.')
    {
        return refuse(
            "A folder name of 1 to 200 letters, without \"/\" and not starting with a dot.",
        );
    }
    Ok(())
}

impl Engine {
    fn folder_path(
        &self,
        conn: &Connection,
        root_id: i64,
        dir: i64,
        paths: &mut Paths,
    ) -> Result<Vec<u8>> {
        let row: Option<i64> = conn
            .query_row(
                "SELECT parent_id FROM dirs WHERE id=?1 AND root_id=?2",
                params![dir, root_id],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            None => refuse("That folder is not in the index any more. Scan again."),
            Some(0) => refuse("Choose a folder inside the top folder."),
            Some(_) => Ok(paths.bytes(conn, dir, None)?),
        }
    }

    /// The person's own view (security review of group 2, MUST 1; planning AZ): Copy and
    /// Merge ask the rules of `Seen` that every other action asks, never `Who::may_touch`
    /// alone, which knows nothing of hidden folders, shared folders or the top of a person's
    /// own folders.
    pub(crate) fn seen_of(&self, conn: &Connection, who: &Who) -> Result<Seen> {
        let access = match who {
            Who::Family { .. } => Access::Family,
            Who::Owner | Who::System => Access::Owner,
        };
        Seen::of(conn, who.clone(), access)
    }

    /// A folder a copy writes into (a Main folder, the folder a merge keeps): `may_write_into`,
    /// and for anyone but the owner nothing hidden below it either.
    pub(crate) fn may_write_into(&self, seen: &Seen, path: &[u8]) -> Result<()> {
        if seen.may_write_into(path) && !holds_hidden(seen, path) {
            return Ok(());
        }
        Err(self.owner_changes())
    }

    /// The words of every `may_change` and `may_write_into` refusal of Copy and Merge (planning
    /// BD): true for a person's own folders too, and with no reason, so they never tell of a
    /// hidden folder.
    fn owner_changes(&self) -> anyhow::Error {
        Refusal::not_allowed(format!("Only {} can change that folder.", self.owner())).into()
    }

    /// A folder a merge sends to the Safe Bin, or renames: `may_change` (never the top of the
    /// person's own folders, never a shared or hidden folder), and nothing hidden below it.
    pub(crate) fn may_change(&self, seen: &Seen, path: &[u8]) -> Result<()> {
        if seen.may_change(path) && !holds_hidden(seen, path) {
            return Ok(());
        }
        Err(self.owner_changes())
    }

    /// A folder a copy reads from: inside what the person is shown, not hidden, and nothing
    /// hidden below it (its files would be copied into sight).
    pub(crate) fn may_read(&self, seen: &Seen, path: &[u8]) -> Result<()> {
        if seen.inside(path) && !seen.hidden_for_me(path) && !holds_hidden(seen, path) {
            return Ok(());
        }
        // True words: from the web, a folder outside the person's view or hidden is already a
        // 404, so what is left is their own folder that holds a hidden one (code review of the
        // hotfix, A; planning BF).
        Err(
            Refusal::not_allowed(format!("Only {} can copy from that folder.", self.owner()))
                .into(),
        )
    }

    /// THE rule of a merge, at the Plan and at the press alike: the folder that stays is
    /// written into, and changed too when it is renamed; the other goes to the Safe Bin, so it
    /// must be one the person may change.
    pub(crate) fn merge_allowed(
        &self,
        conn: &Connection,
        seen: &Seen,
        keep: &[u8],
        other: &[u8],
        renamed: Option<&str>,
    ) -> Result<()> {
        self.merge_crossing(conn, seen, keep, other, renamed)
            .map(|_| ())
    }

    /// `merge_allowed`, with what the new name does to the folder's sight: for the owner a new
    /// name into or out of a hidden folder is allowed, and the merge Plan says so as a plain
    /// rename's does (code review of the hotfix, NIT B; group 3 T7).
    pub(crate) fn merge_crossing(
        &self,
        conn: &Connection,
        seen: &Seen,
        keep: &[u8],
        other: &[u8],
        renamed: Option<&str>,
    ) -> Result<crate::safe::ops::guard::Crossing> {
        self.may_write_into(seen, keep)?;
        let mut crossing = crate::safe::ops::guard::Crossing::default();
        if let Some(name) = renamed {
            self.may_change(seen, keep)?;
            crossing =
                self.rename_rule(conn, seen, keep, &join(&parent_of(keep), name.as_bytes()))?;
        }
        self.may_change(seen, other)?;
        Ok(crossing)
    }

    /// The new name of the folder a merge keeps is a new place: it is asked the rule of a plain
    /// rename (`Rules::take`, ruling S addition 1): the same rule, the same words and the same
    /// answer per role ("... cannot be used as a name here." for family, in any capitals, whether
    /// a folder is there or not). Asked before anything says whether that name is taken
    /// (security review of the hotfix, MUST 1; planning BC).
    pub(crate) fn rename_rule(
        &self,
        conn: &Connection,
        seen: &Seen,
        keep: &[u8],
        place: &[u8],
    ) -> Result<crate::safe::ops::guard::Crossing> {
        let rules = crate::safe::ops::guard::Rules::load(conn)?;
        let cx = crate::places::Ctx {
            conn,
            config: &self.config,
            root_id: crate::scan::root_id(conn, &self.config)?,
            seen,
        };
        rules.take(&cx, keep, place)
    }

    /// A job asked again when the worker takes it up (a restart included): the rule of the
    /// press, except a merge's new name, which its own step asks and, if refused, skips with the
    /// merge standing under the old name (planning BC). So a name hidden since then costs the
    /// rename only, never the merge.
    pub(crate) fn job_allowed(&self, conn: &Connection, who: &Who, plan: &CopyPlan) -> Result<()> {
        if plan.kind == "merge" {
            let seen = self.seen_of(conn, who)?;
            return self.merge_allowed(
                conn,
                &seen,
                &plan.target_bytes(),
                &plan.source_bytes(),
                None,
            );
        }
        self.copy_allowed(conn, who, plan)
    }

    /// A Plan asked again at the press, for the person who presses it, by their view now.
    pub(crate) fn copy_allowed(&self, conn: &Connection, who: &Who, plan: &CopyPlan) -> Result<()> {
        let seen = self.seen_of(conn, who)?;
        if plan.kind == "merge" {
            // The Plan kept `new_name` only when it renames (`renamed_to`).
            self.merge_allowed(
                conn,
                &seen,
                &plan.target_bytes(),
                &plan.source_bytes(),
                plan.new_name.as_deref(),
            )
        } else {
            self.may_read(&seen, &plan.source_bytes())?;
            self.may_write_into(&seen, &plan.target_bytes())
        }
    }
}

/// The name a merge gives the folder that stays: the typed name, unless it is empty or the
/// folder's own name (then nothing is renamed). One function for the Plan and the press.
pub(crate) fn renamed_to<'a>(new_name: Option<&'a str>, keep_name: &str) -> Option<&'a str> {
    new_name
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != keep_name)
}

/// For anyone but the owner: this folder is hidden, lies below a hidden folder, or holds one
/// (its files would be copied into sight, or it would go to the Safe Bin with it).
fn holds_hidden(seen: &Seen, path: &[u8]) -> bool {
    if seen.is_owner() {
        return false;
    }
    db::touches_prefix(path, &seen.hidden)
}

/// The start of the names of this job's part-files. Copy and Merge have their own prefix, so no
/// other kind of job ever takes one of theirs for its own.
fn part_prefix(job: i64) -> Vec<u8> {
    transfer::prefix("copy", job)
}

/// ".tidydrive-part-copy-<job>-<n>", or with "-2", "-3" when a part-file of an earlier try that
/// could not be taken away has the name; up to 100 names.
fn free_part_name(parent: &Folder, job: i64, n: usize) -> Result<Vec<u8>> {
    let base = [part_prefix(job), n.to_string().into_bytes()].concat();
    transfer::free_name(
        parent,
        &base,
        "-",
        "no free name for a part-file of the copy",
    )
}

fn other_name_for(rel: &[u8], from: &str, n: usize) -> Vec<u8> {
    other_name(last_name(rel), from, n)
}

/// Jobs for the pages: the latest first.
pub fn jobs(conn: &Connection, who: &Who, limit: i64) -> Result<Vec<Value>> {
    jobs_of(conn, who, limit, None)
}

/// `jobs`, or the one with the number `only`: the person's own ones are counted, not everybody's.
fn jobs_of(conn: &Connection, who: &Who, limit: i64, only: Option<i64>) -> Result<Vec<Value>> {
    let mine = (!who.is_owner()).then(|| who.key());
    let rows: Vec<(i64, String, String, String, String, String, i64, Option<i64>, Option<i64>, i64, i64, i64, String, String)> = conn
        .prepare(
            "SELECT id,kind,who,state,step,plan,created,started,finished,done_files,done_bytes,cloned_bytes,message,result
               FROM copy_jobs WHERE state<>'planned' AND (?2 IS NULL OR json_extract(who,'$.key')=?2)
                AND (?3 IS NULL OR id=?3) ORDER BY id DESC LIMIT ?1",
        )?
        .query_map(params![limit, mine, only], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?))
        })?
        .collect::<Result<_, _>>()?;
    let order = queue::order(conn)?;
    let mut out = Vec::new();
    for (
        id,
        kind,
        by,
        state,
        step,
        plan,
        created,
        started,
        finished,
        done_files,
        done_bytes,
        cloned,
        message,
        result,
    ) in rows
    {
        let by: WhoSaved = serde_json::from_str(&by)?;
        if !who.is_owner() && by.key != who.key() {
            continue;
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let result: Value = serde_json::from_str(&result).unwrap_or_default();
        let mut j = job_json(
            id, &kind, &by.name, &state, &step, &plan, created, started, finished, done_files,
            done_bytes, cloned, &message, &result,
        );
        // A set of merges: the card of its merges (group 3 T6); a merge of a set: which set.
        if kind == "merge_many" {
            j["set"] = set::set_card(conn, &plan, &result)?;
        } else if let Some(set) = result.get("set") {
            j["inSet"] = json!({"id": set, "nth": result.get("nth"), "of": result.get("of")});
        }
        // Its place in the queue: 1 is the one going on (16 B.1). The number counts everyone's
        // jobs, so only the owner is given it; family see "waiting" only.
        if let Some(at) = order.iter().position(|o| *o == id) {
            j["live"] = json!(true);
            if who.is_owner() {
                j["place"] = json!(at + 1);
            }
        }
        // The scan it waits for, while "Scan again" runs (16 B.2).
        if step == "scan" && state == "running" {
            j["scan"] = queue::scan_progress(conn)?;
        }
        out.push(j);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn job_json(
    id: i64,
    kind: &str,
    by: &str,
    state: &str,
    step: &str,
    plan: &CopyPlan,
    created: i64,
    started: Option<i64>,
    finished: Option<i64>,
    done_files: i64,
    done_bytes: i64,
    cloned: i64,
    message: &str,
    result: &Value,
) -> Value {
    let source = plan.source_bytes();
    let target = plan.target_bytes();
    // A rename skipped at its step leaves the folder its old name: the job card must not head
    // "Merging b into <the new name>" then (safety review of the hotfix, note for the UI lens;
    // planning BF).
    // Nor, once the job ended without its rename (it failed or was stopped before that step),
    // may it name a name the folder never got (safety review of round 2, NIT 3; group 3 T7).
    let skipped = result.get("renameSkipped").is_some();
    let ended = matches!(state, "done" | "failed" | "stopped" | "skipped");
    let new_name = if skipped || (ended && result.get("renamed").is_none()) {
        None
    } else {
        plan.new_name.as_deref()
    };
    json!({
        "id": id, "kind": kind, "by": by, "state": state, "step": step,
        "source": lossy(&source), "target": lossy(&target), "dest": lossy(&plan.dest_bytes()),
        "sourceName": plan.source_name, "targetName": plan.target_name, "newName": new_name, "renameSkipped": skipped, "renameSkippedTo": result.get("renameSkippedTo"),
        "files": plan.items.len(), "bytes": plan.bytes, "doneFiles": done_files, "doneBytes": done_bytes,
        "clonedBytes": cloned, "created": created, "started": started, "finished": finished,
        "message": message, "batch": result.get("batch"), "undone": result.get("undone").is_some(),
        "renamed": result.get("renamed").and_then(|v| v.as_str()).and_then(|h| hex::decode(h).ok()).map(|p| lossy(&p)),
    })
}

/// The copies and merges that are not over, in their order ("place" 1 is the one going on,
/// given to the owner only). The person's own only, unless the owner asks.
pub fn in_line(conn: &Connection, who: &Who) -> Result<Vec<Value>> {
    let order = queue::order(conn)?;
    let mut out: Vec<Value> = jobs(conn, who, 1000)?
        .into_iter()
        .filter(|j| j.get("live").is_some())
        .collect();
    out.sort_by_key(|j| order.iter().position(|o| j["id"] == *o));
    Ok(out)
}

/// One job, for the page that follows it.
pub fn job(conn: &Connection, who: &Who, id: i64) -> Result<Option<Value>> {
    Ok(jobs_of(conn, who, 1, Some(id))?.pop())
}

/// The plan of a job, for the page.
pub fn plan_json(id: i64, plan: &CopyPlan) -> Value {
    if plan.kind == "merge_many" {
        // A set (group 3 T6): the set's numbers (`set_count`) and one line per merge.
        let c = set_count(&plan.pairs);
        let mut v = plan_json_one(id, plan);
        v["files"] = json!(c.files);
        v["after"] = json!(plan.target_files + c.files + c.empty);
        v["pairs"] = json!(
            plan.pairs
                .iter()
                .map(|p| json!({
                    "sourceName": p.source_name, "source": lossy(&p.source_bytes()),
                    "files": p.items.iter().filter(|i| i.size > 0).count(), "bytes": p.bytes,
                    "sourceFiles": p.source_files, "already": p.already, "twins": p.twins,
                    "renamed": p.renamed.len(), "fresh": p.fresh,
                }))
                .collect::<Vec<_>>()
        );
        return v;
    }
    plan_json_one(id, plan)
}

fn plan_json_one(id: i64, plan: &CopyPlan) -> Value {
    json!({
        "id": id, "kind": plan.kind, "source": lossy(&plan.source_bytes()), "target": lossy(&plan.target_bytes()),
        "dest": lossy(&plan.dest_bytes()), "sourceName": plan.source_name, "targetName": plan.target_name,
        "files": plan.items.iter().filter(|i| i.size > 0).count(), "bytes": plan.bytes, "free": plan.free,
        "already": plan.already, "twins": plan.twins, "empty": plan.empty, "hidden": plan.hidden,
        "renamed": plan.renamed, "recent": plan.recent.iter().take(20).collect::<Vec<_>>(), "recentCount": plan.recent.len(), "fresh": plan.fresh,
        "sourceFiles": plan.source_files, "targetFiles": plan.target_files,
        "after": plan.target_files + plan.items.len() as i64,
        "newName": plan.new_name, "names": plan.names, "retention": plan.retention_days,
        "button": plan.button, "typed": plan.typed, "typedWhy": plan.typed_why, "lines": plan.lines,
        "sample": plan.items.iter().filter(|i| i.size > 0).take(8).map(|i| json!({"from": lossy(&i.source_path()), "to": lossy(&i.dest_path()), "size": i.size})).collect::<Vec<_>>(),
    })
}

/// On start: a job that was running goes on, and the queue behind it waits on, in its order.
/// The worker is told once for each; which job goes is decided by `run_copy_queue`.
pub fn unfinished(conn: &Connection) -> Result<Vec<i64>> {
    queue::order(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            combined_name("Mira phone 2021", "Mira phone 2023").as_deref(),
            Some("Mira phone 2021-2023")
        );
        assert_eq!(
            combined_name("Mira phone 2023", "Mira phone 2021").as_deref(),
            Some("Mira phone 2021-2023")
        );
        assert_eq!(combined_name("A", "B"), None);
        assert_eq!(other_name(b"photo.jpg", "Old", 0), b"photo (from Old).jpg");
        assert_eq!(other_name(b"notes", "Old", 1), b"notes (from Old 2)");
        assert_eq!(other_name(b".bashrc", "Old", 0), b".bashrc (from Old)");
        assert_eq!(
            rename_path(b"A/B/c", b"A/B", b"A/X"),
            Some(b"A/X/c".to_vec())
        );
        assert_eq!(rename_path(b"A/BC", b"A/B", b"A/X"), None);
    }

    /// Stage 0 NIT: part-file names of a copy stop at a limit, as those of Copy to Archive do,
    /// instead of looking for ever.
    #[test]
    fn part_file_names_stop_at_a_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Folder::open_path(tmp.path()).unwrap();
        assert_eq!(
            free_part_name(&dir, 7, 3).unwrap(),
            b".tidydrive-part-copy-7-3"
        );
        std::fs::write(tmp.path().join(".tidydrive-part-copy-7-3"), b"").unwrap();
        for k in 2..=99 {
            std::fs::write(
                tmp.path().join(format!(".tidydrive-part-copy-7-3-{k}")),
                b"",
            )
            .unwrap();
        }
        assert_eq!(
            free_part_name(&dir, 7, 3).unwrap(),
            b".tidydrive-part-copy-7-3-100"
        );
        std::fs::write(tmp.path().join(".tidydrive-part-copy-7-3-100"), b"").unwrap();
        let e = free_part_name(&dir, 7, 3).unwrap_err();
        assert!(e.to_string().contains("no free name"), "{e}");
    }
}
