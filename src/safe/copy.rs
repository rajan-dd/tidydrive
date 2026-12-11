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
//!
//! Steps, each only after the one before succeeded, written down as they go so that a stop at
//! any point goes on where it was: restore point, copy (each file checked), check, scan, and
//! for a merge: Safe Bin, tidy (empty folders left behind), rename.

use super::disk::{self, Folder, Kind, Made};
use super::verify::split;
use super::{Engine, Refusal, Who, count, lossy, refuse, size_words};
use crate::db::{self, Paths};
use crate::gate::{Gate, Stopped};
use crate::rollup::{self, Scope};
use crate::shield::Shield;
use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// A Plan is good for an hour, like a clean-up Plan.
const PLAN_LIFE: i64 = 3600;
/// Files changed this recently may still be in use.
const RECENT_NS: i64 = 10 * 60 * 1_000_000_000;
/// The Safe Bin leaves a file changed this recently where it is.
const DAY_NS: i64 = 24 * 3600 * 1_000_000_000;
/// Copying stops when less than this would be left on the disk.
const KEEP_FREE: i64 = 1 << 30;

fn below_or_at(path: &[u8], folder: &[u8]) -> bool {
    folder.is_empty()
        || path == folder
        || (path.starts_with(folder) && path.get(folder.len()) == Some(&b'/'))
}

fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    if a.is_empty() {
        return b.to_vec();
    }
    if b.is_empty() {
        return a.to_vec();
    }
    let mut out = a.to_vec();
    out.push(b'/');
    out.extend_from_slice(b);
    out
}

fn last_name(path: &[u8]) -> Vec<u8> {
    path.rsplit(|b| *b == b'/').next().unwrap_or(b"").to_vec()
}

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
    pub source_files: i64,
    pub target_files: i64,
    /// Merge: the name the folder that stays has at the end, and the Safe Bin's days.
    pub new_name: Option<String>,
    pub retention_days: i64,
    pub button: String,
    pub typed: bool,
    /// Plain sentences for the Plan.
    pub lines: Vec<String>,
    /// For the page: the two folders' names and what else could be the name.
    pub source_name: String,
    pub target_name: String,
    pub names: Vec<String>,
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

/// Who asked, kept with the job so the worker acts for the same person.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct WhoSaved {
    key: String,
    name: String,
    id: i64,
    folders: Vec<String>,
}

fn save_who(who: &Who, owner: &str) -> WhoSaved {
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

fn load_who(s: &WhoSaved) -> Who {
    if s.key.starts_with("family:") {
        Who::Family {
            id: s.id,
            name: s.name.clone(),
            folders: s
                .folders
                .iter()
                .filter_map(|f| hex::decode(f).ok())
                .collect(),
        }
    } else {
        Who::Owner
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
}

fn done_generation(conn: &Connection, root_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?)
}

/// Every file in a folder, however deep, with the set of copies it belongs to.
fn files_below(conn: &Connection, paths: &mut Paths, dir: i64, done: i64) -> Result<Vec<FileRow>> {
    let rows: Vec<(i64, i64, Vec<u8>, i64, i64, Option<Vec<u8>>, String, Option<i64>)> = conn
        .prepare(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
             SELECT f.id,f.dir_id,f.name,f.size,f.mtime_ns,f.full_hash,f.status,
                    (SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id AND g.kind='file' WHERE m.item_id=f.id)
               FROM b JOIN files f ON f.dir_id=b.id WHERE f.generation>=?2 AND f.status<>'gone' ORDER BY f.dir_id,f.name",
        )?
        .query_map(params![dir, done], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, fdir, name, size, mtime_ns, hash, status, group) in rows {
        out.push(FileRow {
            id,
            path: paths.bytes(conn, fdir, Some(&name))?,
            size,
            mtime_ns,
            hash,
            ok: status == "ok",
            group,
        });
    }
    Ok(out)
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
    let text = String::from_utf8_lossy(name).into_owned();
    let (stem, ext) = match text.rfind('.') {
        Some(i) if i > 0 => (text[..i].to_string(), text[i..].to_string()),
        _ => (text.clone(), String::new()),
    };
    let tag = if n == 0 {
        from.to_string()
    } else {
        format!("{from} {}", n + 1)
    };
    format!("{stem} (from {tag}){ext}").into_bytes()
}

/// A name for the two folders together: "Pooja phone 2021-2023" from "Pooja phone 2021" and
/// "Pooja phone 2023", when they differ only in a number at the end.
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

    fn may_change(&self, who: &Who, path: &[u8]) -> Result<()> {
        if who.may_touch(path) {
            return Ok(());
        }
        Err(self.not_yours())
    }

    /// Copies what is not in a Main folder yet, from `dir` into a new folder inside `main_dir`.
    pub fn plan_gather(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        main_dir: i64,
    ) -> Result<(i64, CopyPlan)> {
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut paths = Paths::default();
        let source = self.folder_path(conn, root_id, dir, &mut paths)?;
        let target = self.folder_path(conn, root_id, main_dir, &mut paths)?;
        self.may_change(who, &target)?;
        // Copying reads the folder it copies from: a family member only from their own and the
        // shared folders. The web route checks this too; the engine does not rely on it.
        if let rollup::Scope(Some(folders)) = rollup::scope_of(conn, who)?
            && !folders.iter().any(|f| below_or_at(&source, f))
        {
            return Err(self.not_yours());
        }
        if below_or_at(&target, &source) || below_or_at(&source, &target) {
            return refuse(
                "One folder is inside the other. Choose a Main folder outside the folder you copy from.",
            );
        }
        let mains = rollup::main_paths(conn)?;
        if !mains.iter().any(|m| below_or_at(&target, m)) {
            return refuse(format!(
                "{} is not a Main folder. Copy into a Main folder.",
                shown(&target)
            ));
        }
        if mains
            .iter()
            .any(|m| below_or_at(m, &source) || below_or_at(&source, m))
        {
            return refuse(format!(
                "{} is or holds a Main folder, so its files are kept already.",
                shown(&source)
            ));
        }
        let roll = rollup::get(conn, root_id, &mains, &Scope(None))?;
        let done = done_generation(conn, root_id)?;
        let root = self.root()?;
        let source_name = lossy(&last_name(&source));
        // The new folder: "From <name>", or "From <name> 2" when that is taken.
        let mut dest = Vec::new();
        for n in 0..100 {
            let name = if n == 0 {
                format!("From {source_name}")
            } else {
                format!("From {source_name} {}", n + 1)
            };
            let p = join(&target, name.as_bytes());
            if !on_disk(&root, &p) && db::dir_at(conn, root_id, &p)?.is_none() {
                dest = p;
                break;
            }
        }
        if dest.is_empty() {
            return refuse("There are too many folders called From … already.");
        }
        let files = files_below(conn, &mut paths, dir, done)?;
        let in_bin = super::mirror::in_bin_paths(conn)?;
        let now_ns = self.now().saturating_mul(1_000_000_000);
        let mut plan = CopyPlan {
            kind: "gather".into(),
            source: hex::encode(&source),
            target: hex::encode(&target),
            dest: hex::encode(&dest),
            source_name: source_name.clone(),
            target_name: lossy(&last_name(&target)),
            ..Default::default()
        };
        let mut unread = Vec::new();
        let mut covered: HashMap<i64, bool> = HashMap::new();
        let mut taken: HashSet<i64> = HashSet::new();
        for f in &files {
            if in_bin.contains(&f.path) {
                continue;
            }
            plan.source_files += 1;
            if f.size == 0 {
                plan.empty += 1;
                continue;
            }
            if !f.ok {
                unread.push(lossy(&f.path));
                continue;
            }
            if let Some(g) = f.group {
                let have = match covered.get(&g) {
                    Some(c) => *c,
                    None => {
                        let mut c = false;
                        for (mdir, m) in members(conn, &mut paths, g, f.id)? {
                            if below_or_at(&m, &source) || in_bin.contains(&m) {
                                continue;
                            }
                            if roll.main_index(mdir).is_some() {
                                c = true;
                                break;
                            }
                        }
                        covered.insert(g, c);
                        c
                    }
                };
                if have {
                    plan.already += 1;
                    continue;
                }
                // The same content twice in this folder: one copy is enough.
                if !taken.insert(g) {
                    plan.already += 1;
                    continue;
                }
            }
            let rel = &f.path[source.len() + 1..];
            if last_name(&f.path).starts_with(b".") {
                plan.hidden += 1;
            }
            if f.mtime_ns > now_ns - RECENT_NS {
                plan.recent.push(lossy(&f.path));
            }
            plan.bytes += f.size;
            plan.items.push(Item {
                from: hex::encode(&f.path),
                to: hex::encode(join(&dest, rel)),
                size: f.size,
                mtime_ns: f.mtime_ns,
                hash: f.hash.as_ref().map(hex::encode),
                renamed: false,
            });
        }
        if !unread.is_empty() {
            return refuse(format!(
                "{} in {} could not be read at the last scan, so they cannot be copied safely. Scan again first.",
                count(unread.len() as i64, "file", "files"),
                shown(&source)
            ));
        }
        if plan.items.is_empty() {
            return refuse(format!(
                "Every file in {} is in a Main folder already. Nothing needs copying: it can go to the Safe Bin as a whole copy.",
                shown(&source)
            ));
        }
        plan.free = disk::free_bytes(
            &root
                .open_names(&split(&join(&target, b"x")).0)
                .map_err(|e| anyhow!("cannot open {}: {e}", shown(&target)))?,
        )
        .unwrap_or(0);
        let n = plan.items.len() as i64;
        plan.button = format!(
            "Copy {} into {}",
            count(n, "file", "files"),
            plan.target_name
        );
        plan.lines = vec![
            format!(
                "{} ({}) from {} have no copy in a Main folder yet. They are copied into {}, in the same folders as now.",
                count(n, "file", "files"),
                size_words(plan.bytes),
                shown(&source),
                shown(&dest)
            ),
            format!("{} are in a Main folder already and are not copied again.", count(plan.already, "file", "files")),
            "Nothing is moved or deleted. Each copy is read back and checked against the original before the next one starts.".into(),
            "Modified dates, owner and permissions are kept. Hidden files are copied like any other.".into(),
        ];
        if plan.empty > 0 {
            plan.lines.push(format!(
                "{} where {}: {} nothing.",
                count(plan.empty, "empty file stays", "empty files stay"),
                if plan.empty == 1 { "it is" } else { "they are" },
                if plan.empty == 1 {
                    "it holds"
                } else {
                    "they hold"
                }
            ));
        }
        plan.lines.push(format!(
            "Afterwards TidyDrive scans again. Then {} is a whole copy and can go to the Safe Bin in one step, through its own Plan.",
            shown(&source)
        ));
        self.space_line(&mut plan);
        let id = self.store_copy(conn, who, &plan)?;
        Ok((id, plan))
    }

    fn space_line(&self, plan: &mut CopyPlan) {
        if plan.free < plan.bytes + KEEP_FREE {
            plan.lines.push(format!(
                "Space: {} free, {} to copy. On ZFS the copies share the disk blocks of the originals when the pool allows it; if not, the copy stops before the disk fills, and nothing is lost.",
                size_words(plan.free),
                size_words(plan.bytes)
            ));
        } else {
            plan.lines.push(format!(
                "Space: {} to copy, {} free. Where ZFS allows it the copies share the disk blocks of the originals and take almost no space.",
                size_words(plan.bytes),
                size_words(plan.free)
            ));
        }
    }

    /// Joins `other_dir` into `keep_dir`: what the folder that stays lacks is copied in, then the
    /// other folder goes to the Safe Bin, then the folder that stays may get `new_name`.
    pub fn plan_merge(
        &self,
        conn: &Connection,
        who: &Who,
        keep_dir: i64,
        other_dir: i64,
        new_name: Option<&str>,
        retention_days: i64,
    ) -> Result<(i64, CopyPlan)> {
        if !super::manifest::CHOICES.contains(&retention_days) {
            return refuse(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            );
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut paths = Paths::default();
        let keep = self.folder_path(conn, root_id, keep_dir, &mut paths)?;
        let other = self.folder_path(conn, root_id, other_dir, &mut paths)?;
        if keep_dir == other_dir {
            return refuse("Choose two different folders.");
        }
        if below_or_at(&keep, &other) || below_or_at(&other, &keep) {
            return refuse("One folder is inside the other, so they cannot be merged.");
        }
        self.may_change(who, &keep)?;
        self.may_change(who, &other)?;
        let shield = Shield::load(conn, &self.config.root)?;
        for p in [&keep, &other] {
            if shield.whole_folder(p).stays() {
                return refuse(format!(
                    "{} is protected or left alone, so it is not merged.",
                    shown(p)
                ));
            }
        }
        let protected: Vec<Vec<u8>> = conn
            .prepare("SELECT path FROM protect_marks")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if let Some(p) = protected.iter().find(|p| below_or_at(p, &other)) {
            return refuse(format!(
                "{} inside {} is protected, so that folder cannot go to the Safe Bin. Keep it as the folder that stays, or take the protection away first.",
                shown(p),
                shown(&other)
            ));
        }
        let mains = rollup::main_paths(conn)?;
        if mains
            .iter()
            .any(|m| below_or_at(m, &other) || below_or_at(&other, m))
        {
            return refuse(format!(
                "{} is or holds a Main folder. Keep it as the folder that stays.",
                shown(&other)
            ));
        }
        let keep_name = lossy(&last_name(&keep));
        let other_name = lossy(&last_name(&other));
        let final_name = new_name
            .map(str::trim)
            .filter(|n| !n.is_empty() && *n != keep_name);
        let root = self.root()?;
        if let Some(n) = final_name {
            check_new_name(n)?;
            let place = join(&parent_of(&keep), n.as_bytes());
            // The other folder's own name is free once it is in the Safe Bin.
            if place != other && on_disk(&root, &place) {
                return refuse(format!(
                    "{} is there already. Choose another name.",
                    shown(&place)
                ));
            }
        }
        let done = done_generation(conn, root_id)?;
        let in_bin = super::mirror::in_bin_paths(conn)?;
        let keep_files = files_below(conn, &mut paths, keep_dir, done)?;
        let other_files = files_below(conn, &mut paths, other_dir, done)?;
        let mut plan = CopyPlan {
            kind: "merge".into(),
            source: hex::encode(&other),
            target: hex::encode(&keep),
            dest: hex::encode(&keep),
            new_name: final_name.map(str::to_string),
            retention_days,
            source_name: other_name.clone(),
            target_name: keep_name.clone(),
            ..Default::default()
        };
        plan.names = vec![keep_name.clone(), other_name.clone()];
        if let Some(c) = combined_name(&keep_name, &other_name) {
            plan.names.push(c);
        }
        let mut unread = Vec::new();
        let mut in_keep: HashMap<i64, bool> = HashMap::new();
        let mut taken: HashSet<i64> = HashSet::new();
        let mut planned: HashSet<Vec<u8>> = HashSet::new();
        let now_ns = self.now().saturating_mul(1_000_000_000);
        for f in &keep_files {
            if !in_bin.contains(&f.path) {
                plan.target_files += 1;
                if f.mtime_ns > now_ns - RECENT_NS {
                    plan.recent.push(lossy(&f.path));
                }
            }
        }
        for f in &other_files {
            if in_bin.contains(&f.path) {
                continue;
            }
            plan.source_files += 1;
            if f.mtime_ns > now_ns - RECENT_NS {
                plan.recent.push(lossy(&f.path));
            }
            if f.mtime_ns > now_ns - DAY_NS {
                plan.fresh += 1;
            }
            if f.size > 0 && !f.ok {
                unread.push(lossy(&f.path));
                continue;
            }
            let rel = &f.path[other.len() + 1..];
            if f.size == 0 {
                // An empty file keeps its name in the folder that stays, when the name is free.
                plan.empty += 1;
                let to = join(&keep, rel);
                if !on_disk(&root, &to) && planned.insert(to.clone()) {
                    plan.items.push(Item {
                        from: hex::encode(&f.path),
                        to: hex::encode(&to),
                        size: 0,
                        mtime_ns: f.mtime_ns,
                        hash: None,
                        renamed: false,
                    });
                }
                continue;
            }
            if let Some(g) = f.group {
                let have = match in_keep.get(&g) {
                    Some(c) => *c,
                    None => {
                        let c = members(conn, &mut paths, g, f.id)?
                            .iter()
                            .any(|(_, m)| below_or_at(m, &keep) && !in_bin.contains(m));
                        in_keep.insert(g, c);
                        c
                    }
                };
                if have || !taken.insert(g) {
                    plan.already += 1;
                    plan.twins += i64::from(!have);
                    continue;
                }
            }
            let mut to = join(&keep, rel);
            let mut renamed = false;
            let mut n = 0;
            while on_disk(&root, &to) || planned.contains(&to) {
                renamed = true;
                to = join(&parent_of(&to), &other_name_for(rel, &other_name, n));
                n += 1;
                if n > 50 {
                    return refuse(format!(
                        "No free name for {} in {}.",
                        lossy(rel),
                        shown(&keep)
                    ));
                }
            }
            planned.insert(to.clone());
            if renamed {
                plan.renamed
                    .push(format!("{} → {}", lossy(&f.path), lossy(&to)));
            }
            if last_name(&f.path).starts_with(b".") {
                plan.hidden += 1;
            }
            plan.bytes += f.size;
            plan.items.push(Item {
                from: hex::encode(&f.path),
                to: hex::encode(&to),
                size: f.size,
                mtime_ns: f.mtime_ns,
                hash: f.hash.as_ref().map(hex::encode),
                renamed,
            });
        }
        if !unread.is_empty() {
            return refuse(format!(
                "{} in {} could not be read at the last scan, so the folders cannot be merged safely. Scan again first.",
                count(unread.len() as i64, "file", "files"),
                shown(&other)
            ));
        }
        if plan.source_files == 0 {
            return refuse(format!(
                "{} holds no files. There is nothing to merge.",
                shown(&other)
            ));
        }
        plan.free = disk::free_bytes(
            &root
                .open_names(&split(&join(&keep, b"x")).0)
                .map_err(|e| anyhow!("cannot open {}: {e}", shown(&keep)))?,
        )
        .unwrap_or(0);
        let copied = plan.items.iter().filter(|i| i.size > 0).count() as i64;
        let after = plan.target_files + plan.items.len() as i64;
        plan.lines.push(format!(
            "{} stays. {} it lacks ({}) are copied into it, in the same folders as in {}.",
            shown(&keep),
            count(copied, "file", "files"),
            size_words(plan.bytes),
            other_name
        ));
        if plan.already > plan.twins {
            plan.lines.push(format!(
                "{} in both already, matched by content wherever they are; one of each is kept, in {}.",
                count(plan.already - plan.twins, "file is", "files are"),
                keep_name
            ));
        }
        if plan.twins > 0 {
            plan.lines.push(format!(
                "{} the same content as another file in {other_name}, so that content is copied once.",
                count(plan.twins, "file has", "files have"),
            ));
        }
        if !plan.renamed.is_empty() {
            plan.lines.push(format!(
                "{} the same name as a different file in {}, so both are kept; the copy gets \"(from {other_name})\" in its name.",
                count(plan.renamed.len() as i64, "file has", "files have"),
                keep_name
            ));
        }
        plan.lines.push(format!(
            "Then {} goes to the Safe Bin {}, with its own folder layout: the layout of {} wins.",
            shown(&other),
            super::manifest::retention_word(retention_days),
            keep_name
        ));
        plan.lines.push(format!(
            "Before: {} {} and {} {}. After: {} {}, none missing.",
            keep_name,
            count(plan.target_files, "file", "files"),
            other_name,
            count(plan.source_files, "file", "files"),
            final_name.unwrap_or(&keep_name),
            count(after, "file", "files")
        ));
        if let Some(n) = final_name {
            plan.lines.push(format!(
                "Last, {keep_name} is renamed to {n}. Marks, protection and History follow the new name. Apps, shortcuts, sync and backup jobs that use the old name must be pointed at the new one."
            ));
        }
        plan.lines.push("Each copy is checked against the original by content. Modified dates, owner and permissions are kept. Hidden files count like any other; empty folders are not copied.".into());
        self.space_line(&mut plan);
        let shared: Vec<Vec<u8>> = rollup::shared_folders(conn)?
            .into_iter()
            .map(|s| s.trim_matches('/').as_bytes().to_vec())
            .collect();
        let earlier: i64 = conn.query_row(
            "SELECT count(*) FROM history WHERE kind IN ('moved','merged') AND who=?1",
            [who.name(self.owner())],
            |r| r.get(0),
        )?;
        plan.typed = earlier < 3
            || plan.source_files > super::folder::TYPED_FILES
            || shared
                .iter()
                .any(|s| below_or_at(&other, s) || below_or_at(&keep, s));
        plan.button = format!(
            "Merge {other_name} into {}",
            final_name.unwrap_or(&keep_name)
        );
        let id = self.store_copy(conn, who, &plan)?;
        Ok((id, plan))
    }

    fn store_copy(&self, conn: &Connection, who: &Who, plan: &CopyPlan) -> Result<i64> {
        conn.execute(
            "DELETE FROM copy_jobs WHERE state='planned' AND expires<?1",
            [self.now()],
        )?;
        conn.execute(
            "INSERT INTO copy_jobs(kind,who,state,plan,created,expires) VALUES(?1,?2,'planned',?3,?4,?5)",
            params![
                plan.kind,
                serde_json::to_string(&save_who(who, self.owner()))?,
                serde_json::to_string(plan)?,
                self.now(),
                self.now() + PLAN_LIFE
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// The person pressed the Plan's button: the job waits for the worker.
    pub fn start_copy(&self, conn: &Connection, who: &Who, id: i64, confirm: &str) -> Result<()> {
        let row: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT who,state,plan,expires FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, plan, expires)) = row else {
            return refuse("That is not a Plan TidyDrive made. Make a Plan first.");
        };
        let by: WhoSaved = serde_json::from_str(&by)?;
        if by.key != who.key() {
            return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
        }
        if state != "planned" {
            return refuse("That Plan was used already. Make a new one.");
        }
        if expires < self.now() {
            return refuse(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            );
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        if confirm != plan.button {
            return refuse(format!(
                "This must be confirmed in the Plan, with \"{}\".",
                plan.button
            ));
        }
        let busy: i64 = conn.query_row(
            "SELECT count(*) FROM copy_jobs WHERE state IN ('waiting','running')",
            [],
            |r| r.get(0),
        )?;
        if busy > 0 {
            return refuse("Another copy is still running. Wait until it is done.");
        }
        conn.execute(
            "UPDATE copy_jobs SET state='waiting', step='snapshot' WHERE id=?1 AND state='planned'",
            [id],
        )?;
        let text = if plan.kind == "merge" {
            format!(
                "{} started merging {} into {}.",
                by.name,
                shown(&plan.source_bytes()),
                shown(&plan.target_bytes())
            )
        } else {
            format!(
                "{} started copying {} from {} into {}.",
                by.name,
                count(plan.items.len() as i64, "file", "files"),
                shown(&plan.source_bytes()),
                shown(&plan.dest_bytes())
            )
        };
        self.log(Some(conn), &by.name, "copy", "", &text, json!({"job": id}))?;
        Ok(())
    }

    fn journal(&self, id: i64, line: Value) -> Result<()> {
        let dir = self.config.data_dir.join("copies");
        std::fs::create_dir_all(&dir).context("cannot make the copy journal folder")?;
        let folder =
            Folder::open_path(&dir).map_err(|e| anyhow!("cannot open the copy journal: {e}"))?;
        let mut line = line;
        line["at"] = json!(self.now());
        disk::append_line(
            &folder,
            format!("{id}.log").as_bytes(),
            &serde_json::to_vec(&line)?,
        )
        .map_err(|e| anyhow!("cannot write the copy journal: {e}"))
    }

    fn set_step(&self, conn: &Connection, id: i64, step: &str) -> Result<()> {
        self.journal(id, json!({"step": step}))?;
        conn.execute(
            "UPDATE copy_jobs SET step=?2 WHERE id=?1",
            params![id, step],
        )?;
        Ok(())
    }

    /// Runs a job to its end, or to a stop that leaves it ready to go on. Called by the worker.
    pub fn run_copy_job(&self, conn: &Connection, gate: &Gate, id: i64) -> Result<()> {
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT who,state,step,plan FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, _, plan)) = row else {
            return Ok(());
        };
        if !matches!(state.as_str(), "waiting" | "running") {
            return Ok(());
        }
        let saved: WhoSaved = serde_json::from_str(&by)?;
        let who = load_who(&saved);
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        conn.execute(
            "UPDATE copy_jobs SET state='running', started=coalesce(started,?2) WHERE id=?1",
            params![id, self.now()],
        )?;
        match self.copy_steps(conn, gate, id, &who, &saved.name, &plan) {
            Ok(()) => Ok(()),
            Err(e) if e.is::<Stopped>() => {
                self.journal(id, json!({"stopped": true})).ok();
                Err(e)
            }
            Err(e) => {
                let why = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.clone(),
                    None => format!("{e:#}"),
                };
                let binned = self
                    .result_of(conn, id)
                    .ok()
                    .and_then(|r| r.get("batch").and_then(|b| b.as_str().map(str::to_string)));
                let text = if plan.kind == "merge" {
                    match binned {
                        Some(_) => format!(
                            "The merge of {} into {} stopped after the move to the Safe Bin: {why} Nothing is lost; Undo merge or Put back still work.",
                            shown(&plan.source_bytes()),
                            shown(&plan.target_bytes())
                        ),
                        None => format!(
                            "The merge of {} into {} stopped: {why} Nothing was removed.",
                            shown(&plan.source_bytes()),
                            shown(&plan.target_bytes())
                        ),
                    }
                } else {
                    format!(
                        "The copy from {} stopped: {why} Nothing was removed; the files copied so far stay.",
                        shown(&plan.source_bytes())
                    )
                };
                self.journal(id, json!({"failed": why})).ok();
                conn.execute(
                    "UPDATE copy_jobs SET state='failed', finished=?2, message=?3 WHERE id=?1",
                    params![id, self.now(), text],
                )?;
                self.log(
                    Some(conn),
                    &saved.name,
                    "copy",
                    "",
                    &text,
                    json!({"job": id}),
                )?;
                Ok(())
            }
        }
    }

    fn copy_steps(
        &self,
        conn: &Connection,
        gate: &Gate,
        id: i64,
        who: &Who,
        name: &str,
        plan: &CopyPlan,
    ) -> Result<()> {
        loop {
            if gate.stopping() {
                return Err(Stopped.into());
            }
            let step: String =
                conn.query_row("SELECT step FROM copy_jobs WHERE id=?1", [id], |r| r.get(0))?;
            match step.as_str() {
                "snapshot" => {
                    let point = self.ensure_restore_point(conn)?;
                    let mut result = self.result_of(conn, id)?;
                    result["restorePoint"] = json!(point);
                    self.set_result(conn, id, &result)?;
                    self.set_step(conn, id, "copy")?;
                }
                "copy" => {
                    self.copy_items(conn, gate, id, plan)?;
                    self.set_step(conn, id, "check")?;
                }
                "check" => {
                    self.check_items(plan)?;
                    self.set_step(conn, id, "scan")?;
                }
                "scan" => {
                    self.scan_now(conn, gate)?;
                    self.set_step(conn, id, if plan.kind == "merge" { "bin" } else { "end" })?;
                }
                "bin" => {
                    self.merge_bin(conn, id, who, plan)?;
                    self.set_step(conn, id, "tidy")?;
                }
                "tidy" => {
                    self.merge_tidy(conn, id, plan)?;
                    self.set_step(conn, id, "rename")?;
                }
                "rename" => {
                    self.merge_rename(conn, id, name, plan)?;
                    self.set_step(conn, id, "end")?;
                }
                "end" => {
                    self.finish(conn, id, name, plan)?;
                    return Ok(());
                }
                other => return Err(anyhow!("unknown step {other}")),
            }
        }
    }

    fn result_of(&self, conn: &Connection, id: i64) -> Result<Value> {
        let r: String = conn.query_row("SELECT result FROM copy_jobs WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
        Ok(serde_json::from_str(&r).unwrap_or_else(|_| json!({})))
    }

    fn set_result(&self, conn: &Connection, id: i64, v: &Value) -> Result<()> {
        conn.execute(
            "UPDATE copy_jobs SET result=?2 WHERE id=?1",
            params![id, v.to_string()],
        )?;
        Ok(())
    }

    fn copy_items(&self, conn: &Connection, gate: &Gate, id: i64, plan: &CopyPlan) -> Result<()> {
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return refuse(format!(
                "{} is mounted read-only, so nothing can be copied.",
                self.config.root.name
            ));
        }
        let start: i64 =
            conn.query_row("SELECT done_files FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        let (mut done_bytes, mut cloned): (i64, i64) = conn.query_row(
            "SELECT done_bytes,cloned_bytes FROM copy_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // A stop in the middle of making a copy leaves a part-file of our own.
        self.clean_parts(&root, id, plan);
        for (i, item) in plan.items.iter().enumerate().skip(start.max(0) as usize) {
            if gate.stopping() {
                return Err(Stopped.into());
            }
            // "copying", not the old "making": a program from before part-files took a line
            // "making" as leave to remove what stood at the copy's name.
            self.journal(id, json!({"copying": i}))?;
            let made = self.copy_one(&root, plan, id, i, item)?;
            if made == Some(Made::Cloned) {
                cloned += item.size;
            }
            done_bytes += item.size;
            self.journal(id, json!({"n": i, "to": item.to, "made": match made { Some(Made::Cloned) => "cloned", Some(Made::Written) => "written", None => "there" }}))?;
            conn.execute(
                "UPDATE copy_jobs SET done_files=?2, done_bytes=?3, cloned_bytes=?4 WHERE id=?1",
                params![id, i as i64 + 1, done_bytes, cloned],
            )?;
        }
        Ok(())
    }

    /// Makes the folders down to `to`'s folder, each with the mode and owner of the folder it
    /// stands for in the source. Only folders below the destination are made, and the
    /// destination itself only for a gather ("From …"): a Main folder or a folder that stays
    /// that is gone (moved or renamed since the Plan) stops the job instead of being made again.
    fn folders_for(&self, root: &Folder, plan: &CopyPlan, to: &[u8]) -> Result<Folder> {
        let source = plan.source_bytes();
        let dest = plan.dest_bytes();
        let (above, _) = split(to);
        let (dest_names, _) = split(&join(&dest, b"x"));
        let first_made = if plan.kind == "gather" {
            dest_names.len().saturating_sub(1)
        } else {
            dest_names.len()
        };
        let mut at = root
            .open_self()
            .map_err(|e| anyhow!("cannot open the root: {e}"))?;
        for (k, name) in above.iter().enumerate() {
            if at
                .stat_maybe(name)
                .map_err(|e| anyhow!("cannot look at {}: {e}", lossy(name)))?
                .is_none()
            {
                if k < first_made {
                    return refuse(format!(
                        "{} is not there any more. Make a new Plan.",
                        shown(&above[..=k].join(&b'/'))
                    ));
                }
                // The folder it stands for: the source itself for the destination, then the same
                // names below it.
                let rel: Vec<Vec<u8>> = if k + 1 >= dest_names.len() {
                    above[dest_names.len()..=k].to_vec()
                } else {
                    Vec::new()
                };
                let mut src_path = source.to_vec();
                for r in &rel {
                    src_path = join(&src_path, r);
                }
                let st = super::verify::find(root, &src_path).map(|f| f.stat).ok();
                let (mode, uid, gid) =
                    st.map_or((0o755, u32::MAX, u32::MAX), |s| (s.mode, s.uid, s.gid));
                at.make_folder(name, mode | 0o700)
                    .map_err(|e| anyhow!("cannot make the folder {}: {e}", lossy(name)))?;
                if uid != u32::MAX {
                    at.set_folder_owner_mode(name, mode, uid, gid)
                        .map_err(|e| anyhow!("cannot set up the folder {}: {e}", lossy(name)))?;
                }
            }
            at = at
                .open(name)
                .map_err(|e| anyhow!("cannot open the folder {}: {e}", lossy(name)))?;
        }
        Ok(at)
    }

    /// The part-files this job wrote down as made: (item, name, device, inode).
    fn parts_made(&self, id: i64) -> Vec<(usize, Vec<u8>, i64, i64)> {
        let path = self
            .config
            .data_dir
            .join("copies")
            .join(format!("{id}.log"));
        let Ok(text) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        let own = part_prefix(id);
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| {
                let n = v.get("part")?.as_u64()? as usize;
                let name = hex::decode(v.get("name")?.as_str()?).ok()?;
                let dev = v.get("dev")?.as_i64()?;
                let ino = v.get("ino")?.as_i64()?;
                name.starts_with(&own).then_some((n, name, dev, ino))
            })
            .collect()
    }

    /// Takes away the part-files a stop left behind. A part-file goes only when its name, device
    /// and inode all match a line of this job's journal; anything else stays where it is.
    fn clean_parts(&self, root: &Folder, id: i64, plan: &CopyPlan) {
        for (n, name, dev, ino) in self.parts_made(id) {
            let Some(item) = plan.items.get(n) else {
                continue;
            };
            let (above, _) = split(&item.dest_path());
            if let Ok(dir) = root.open_names(&above) {
                let _ = disk::remove_own_part(&dir, &name, dev, ino);
            }
        }
    }

    /// Copies one file into a hidden part-file, reads both back, and only then gives the copy
    /// its name, without ever replacing anything. None: the copy was there already from an
    /// earlier try, with the same content.
    fn copy_one(
        &self,
        root: &Folder,
        plan: &CopyPlan,
        id: i64,
        n: usize,
        item: &Item,
    ) -> Result<Option<Made>> {
        let from = item.source_path();
        let to = item.dest_path();
        let fshown = lossy(&from);
        let found = super::verify::find(root, &from)
            .map_err(|e| Refusal::new(format!("{fshown} cannot be found ({e}).")))?;
        if found.stat.kind != Kind::File {
            return refuse(format!("{fshown} is not a plain file any more."));
        }
        if found.stat.size != item.size || found.stat.mtime_ns != item.mtime_ns {
            return refuse(format!(
                "{fshown} changed after the Plan was made. Make a new Plan."
            ));
        }
        let src = found
            .parent
            .open_file(&found.name)
            .map_err(|e| anyhow!("cannot open {fshown}: {e}"))?;
        if disk::open_for_writing(&src) == Some(true) {
            return refuse(format!(
                "{fshown} is open in another program. Close it and go on."
            ));
        }
        let parent = self.folders_for(root, plan, &to)?;
        let (_, name) = split(&to);
        let (want, read_st) =
            disk::hash_open(&src).map_err(|e| anyhow!("cannot read {fshown}: {e}"))?;
        if read_st.size != item.size || read_st.mtime_ns != item.mtime_ns {
            return refuse(format!(
                "{fshown} changed while it was read. Make a new Plan."
            ));
        }
        if let Some(h) = &item.hash
            && hex::encode(&want) != *h
        {
            return refuse(format!(
                "{fshown} is not what the scan saw. Scan again and make a new Plan."
            ));
        }
        // What stands at the copy's name is never taken away: the same content counts as done
        // (an earlier try named it before a stop), anything else stops the job.
        let same_there = |parent: &Folder| -> Result<Option<Option<Made>>> {
            let Some(there) = parent.stat_maybe(&name).map_err(|e| anyhow!("{e}"))? else {
                return Ok(None);
            };
            if there.kind == Kind::File && there.size == item.size {
                let fd = parent.open_file(&name).map_err(|e| anyhow!("{e}"))?;
                if disk::hash_open(&fd)
                    .map(|(h, _)| h == want)
                    .unwrap_or(false)
                {
                    return Ok(Some(None));
                }
            }
            refuse(format!(
                "{} appeared while copying. Nothing was replaced.",
                lossy(&to)
            ))
        };
        if let Some(done) = same_there(&parent)? {
            return Ok(done);
        }
        if item.size > 0 {
            let free = disk::free_bytes(&parent).unwrap_or(i64::MAX);
            if free < item.size + KEEP_FREE {
                return refuse(format!(
                    "the disk is nearly full ({} free). The files copied so far stay",
                    size_words(free)
                ));
            }
        }
        let part = free_part_name(&parent, id, n)?;
        let (out, made_st) = disk::make_part_file(&parent, &part)
            .map_err(|e| anyhow!("cannot copy {fshown} to {}: {e}", lossy(&to)))?;
        let gone = || {
            let _ = disk::remove_own_part(&parent, &part, made_st.dev, made_st.ino);
        };
        // Written down before anything goes into it: after a stop, this line is what lets the
        // part-file be taken away, and nothing without such a line ever is.
        if let Err(e) = self.journal(
            id,
            json!({"part": n, "name": hex::encode(&part), "dev": made_st.dev, "ino": made_st.ino}),
        ) {
            gone();
            return Err(e);
        }
        let made = match disk::fill_part_file(&out, &src, &parent, &found.stat) {
            Ok(m) => m,
            Err(e) => {
                gone();
                return Err(anyhow!("cannot copy {fshown} to {}: {e}", lossy(&to)));
            }
        };
        drop(out);
        // Read back what is on the disk now, and the source again.
        let got = parent
            .open_file(&part)
            .and_then(|fd| disk::hash_open(&fd))
            .map(|(h, st)| (h, st.ino));
        let again = disk::hash_open(&src);
        let good = matches!(&got, Ok((h, ino)) if *h == want && *ino == made_st.ino)
            && matches!(&again, Ok((h, st)) if *h == want && st.mtime_ns == item.mtime_ns);
        if !good {
            gone();
            if let Err(e) = again {
                return Err(anyhow!("cannot read {fshown}: {e}"));
            }
            return refuse(format!(
                "the copy of {fshown} did not match the original, so it was taken away again"
            ));
        }
        match disk::rename_new(&parent, &part, &parent, &name, "copy_rename") {
            Ok(()) => Ok(Some(made)),
            Err(rustix::io::Errno::EXIST) => {
                gone();
                Ok(same_there(&parent)?.unwrap_or(None))
            }
            Err(e) => {
                gone();
                Err(anyhow!("cannot name the copy {}: {e}", lossy(&to)))
            }
        }
    }

    fn check_items(&self, plan: &CopyPlan) -> Result<()> {
        let root = self.root()?;
        for item in &plan.items {
            let to = item.dest_path();
            let f = super::verify::find(&root, &to)
                .map_err(|e| Refusal::new(format!("the copy {} is missing ({e})", lossy(&to))))?;
            if f.stat.kind != Kind::File
                || f.stat.size != item.size
                || f.stat.mtime_ns != item.mtime_ns
            {
                return refuse(format!("the copy {} changed after it was made", lossy(&to)));
            }
        }
        Ok(())
    }

    /// A scan of the whole tree, so the index sees the copies (files read before keep their hashes).
    fn scan_now(&self, conn: &Connection, gate: &Gate) -> Result<()> {
        let run = match crate::scan::unfinished(conn)? {
            Some(r) => r,
            None => crate::scan::begin(conn, &self.config)?,
        };
        crate::scan::run(db::open(&self.config.db_path())?, &self.config, gate, run)?;
        Ok(())
    }

    fn merge_bin(&self, conn: &Connection, id: i64, who: &Who, plan: &CopyPlan) -> Result<()> {
        let mut result = self.result_of(conn, id)?;
        if result.get("batch").is_some() {
            return Ok(());
        }
        // A stop while the Plan below ran: its batch is found again by the Plan's id, so the
        // merge keeps it (and Undo merge puts it back) instead of planning an empty folder.
        if let Some(bin_plan) = result.get("binPlan").and_then(|p| p.as_str())
            && let Some(batch) = conn
                .query_row(
                    "SELECT id FROM bin_batches WHERE plan=?1",
                    [bin_plan],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
        {
            let (moved, bytes): (i64, i64) = conn.query_row(
                "SELECT coalesce(sum(files),0),coalesce(sum(bytes),0) FROM bin_items
                  WHERE batch=?1 AND state NOT IN ('planned','moving','not_moved')",
                [&batch],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let stayed: Vec<(Vec<u8>, Option<String>)> = conn
                .prepare(
                    "SELECT path,not_moved_why FROM bin_items WHERE batch=?1 AND state='not_moved' ORDER BY n",
                )?
                .query_map([&batch], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            result["batch"] = json!(batch);
            result["moved"] = json!(moved);
            result["stayed"] = json!(stayed.len());
            result["stayedWhy"] = json!(stayed.first().map(|(p, why)| format!(
                "{} stays: {}.",
                lossy(p),
                why.as_deref().unwrap_or("the clean-up stopped")
            )));
            result["movedBytes"] = json!(bytes);
            self.set_result(conn, id, &result)?;
            return Ok(());
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let other = plan.source_bytes();
        let Some(dir) = db::dir_at(conn, root_id, &other)? else {
            return refuse(format!(
                "{} is not in the index after the scan.",
                shown(&other)
            ));
        };
        let answer = match self.plan_folder_into(
            conn,
            who,
            dir,
            &plan.target_bytes(),
            plan.retention_days,
        ) {
            Ok(a) => a,
            Err(e)
                if e.downcast_ref::<Refusal>()
                    .is_some_and(|r| r.text.starts_with("There is nothing in")) =>
            {
                result["batch"] = json!(null);
                self.set_result(conn, id, &result)?;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        // Written down before anything moves, so a stop in the middle still knows its batch.
        result["binPlan"] = json!(answer.id);
        self.set_result(conn, id, &result)?;
        self.journal(id, json!({"binPlan": answer.id}))?;
        let out = self.run(conn, who, &answer.id, &answer.body.button)?;
        if let Some(why) = &out.stopped {
            return refuse(format!(
                "moving {} to the Safe Bin stopped: {why}",
                shown(&other)
            ));
        }
        result["batch"] = json!(out.batch);
        result["moved"] = json!(out.moved_files);
        result["stayed"] = json!(out.skipped.len());
        result["stayedWhy"] = json!(out.skipped.first());
        result["movedBytes"] = json!(out.bytes);
        self.set_result(conn, id, &result)?;
        Ok(())
    }

    /// Writes a rename beside the Safe Bin batches, so that their kept copies are found under
    /// the new name (on the disk before this returns).
    fn note_rename(&self, from: &[u8], to: &[u8]) -> Result<()> {
        let root = self.root()?;
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(());
        };
        let line = serde_json::to_vec(&super::manifest::Rename {
            at: self.now(),
            from: hex::encode(from),
            to: hex::encode(to),
        })?;
        disk::append_line(&bin, super::manifest::RENAMES, &line)
            .map_err(|e| anyhow!("cannot write beside the Safe Bin: {e}"))?;
        Ok(())
    }

    /// Takes away what the move left of the other folder: folders that are empty now, and empty
    /// files that have a twin in the folder that stays.
    fn merge_tidy(&self, conn: &Connection, id: i64, plan: &CopyPlan) -> Result<()> {
        let root = self.root()?;
        let other = plan.source_bytes();
        let keep = plan.target_bytes();
        let mut left = 0i64;
        if super::verify::find(&root, &other).is_ok() {
            let (above, name) = split(&other);
            let parent = root.open_names(&above).map_err(|e| anyhow!("{e}"))?;
            left = tidy(&root, &parent, &name, &keep, &[])?;
        }
        let mut result = self.result_of(conn, id)?;
        result["left"] = json!(left);
        self.set_result(conn, id, &result)?;
        Ok(())
    }

    fn merge_rename(&self, conn: &Connection, id: i64, name: &str, plan: &CopyPlan) -> Result<()> {
        let Some(new_name) = &plan.new_name else {
            return Ok(());
        };
        let keep = plan.target_bytes();
        let new_path = join(&parent_of(&keep), new_name.as_bytes());
        let root = self.root()?;
        let mut result = self.result_of(conn, id)?;
        if result.get("renamed").is_some() {
            return Ok(());
        }
        let stat_at = |path: &[u8]| super::verify::find(&root, path).ok().map(|f| f.stat);
        // A stop right after the rename: the folder written down before it is at the new name,
        // so the rename was made and only what follows it is left. A folder can stand at one
        // name only, so this holds even when someone made a new folder at the old name since.
        let made_before = result.get("renaming").is_some_and(|r| {
            let (dev, ino) = (
                r.get("dev").and_then(|v| v.as_i64()),
                r.get("ino").and_then(|v| v.as_i64()),
            );
            stat_at(&new_path).is_some_and(|st| {
                st.kind == Kind::Folder && Some(st.dev) == dev && Some(st.ino) == ino
            })
        });
        let renamed = if made_before {
            Ok(())
        } else if on_disk(&root, &new_path) {
            Err(": something has that name".to_string())
        } else {
            let (above, old) = split(&keep);
            match root
                .open_names(&above)
                .and_then(|parent| parent.stat(&old).map(|st| (parent, st)))
            {
                Err(e) => Err(format!(" ({e})")),
                Ok((parent, st)) => {
                    // Written down first, so that a stop just after the rename can finish what
                    // follows it.
                    result["renaming"] =
                        json!({"to": hex::encode(&new_path), "dev": st.dev, "ino": st.ino});
                    self.set_result(conn, id, &result)?;
                    self.journal(
                        id,
                        json!({"renaming": hex::encode(&keep), "to": hex::encode(&new_path), "dev": st.dev, "ino": st.ino}),
                    )?;
                    disk::rename_new(&parent, &old, &parent, new_name.as_bytes(), "merge_rename")
                        .map_err(|e| format!(" ({e})"))
                }
            }
        };
        let text = match renamed {
            Ok(()) => {
                // "renamed" is written only after what follows the rename, so a stop in between
                // does it again (both steps can be done twice without harm).
                self.note_rename(&keep, &new_path)?;
                let marks = rename_everywhere(conn, &self.config, &keep, &new_path);
                result["renamed"] = json!(hex::encode(&new_path));
                self.set_result(conn, id, &result)?;
                self.journal(id, json!({"renamed": hex::encode(&new_path)}))?;
                match marks {
                    Ok(()) => format!(
                        "{name} renamed {} to {new_name}. Marks and protection moved with it.",
                        shown(&keep)
                    ),
                    Err(e) => format!(
                        "{name} renamed {} to {new_name}, but the marks could not all follow ({e:#}). Check Protected and Main folders.",
                        shown(&keep)
                    ),
                }
            }
            Err(why) => {
                result["renameSkipped"] = json!(true);
                format!(
                    "{} could not be renamed to {new_name}{why}. The merge stands under the old name.",
                    shown(&keep)
                )
            }
        };
        self.set_result(conn, id, &result)?;
        self.log(Some(conn), name, "renamed", "", &text, json!({"job": id}))?;
        Ok(())
    }

    fn finish(&self, conn: &Connection, id: i64, name: &str, plan: &CopyPlan) -> Result<()> {
        let result = self.result_of(conn, id)?;
        let (files, cloned): (i64, i64) = conn.query_row(
            "SELECT done_files,cloned_bytes FROM copy_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let source = plan.source_bytes();
        let space = if cloned > 0 {
            format!(
                " {} of it shares disk blocks with the originals, so it takes almost no space.",
                size_words(cloned)
            )
        } else {
            String::new()
        };
        let text = if plan.kind == "merge" {
            let final_name = result
                .get("renamed")
                .and_then(|v| v.as_str())
                .and_then(|h| hex::decode(h).ok())
                .map(|p| shown(&p))
                .unwrap_or_else(|| shown(&plan.target_bytes()));
            let moved = result.get("moved").and_then(|v| v.as_i64()).unwrap_or(0);
            let stayed = result.get("stayed").and_then(|v| v.as_i64()).unwrap_or(0);
            let left = if stayed > 0 {
                format!(
                    " {} stayed in {}; it is a whole copy of {final_name} now, so its own Plan can move it later. The first reason: {}",
                    count(stayed, "thing", "things"),
                    plan.source_name,
                    result
                        .get("stayedWhy")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                )
            } else {
                String::new()
            };
            format!(
                "{name} merged {} into {final_name}: {} copied, then {} of {} went to the Safe Bin. None missing.{left}{space}",
                shown(&source),
                count(files, "file", "files"),
                count(moved, "file", "files"),
                plan.source_name
            )
        } else {
            format!(
                "{name} copied {} from {} into {}. {} is now a whole copy and can go to the Safe Bin in one step.{space}",
                count(files, "file", "files"),
                shown(&source),
                shown(&plan.dest_bytes()),
                plan.source_name
            )
        };
        conn.execute(
            "UPDATE copy_jobs SET state='done', finished=?2, message=?3 WHERE id=?1",
            params![id, self.now(), text],
        )?;
        let kind = if plan.kind == "merge" {
            "merged"
        } else {
            "copied"
        };
        let batch = result
            .get("batch")
            .and_then(|b| b.as_str())
            .unwrap_or("")
            .to_string();
        self.log(Some(conn), name, kind, &batch, &text, json!({"job": id}))?;
        self.journal(id, json!({"done": true}))?;
        Ok(())
    }

    /// Undo a merge: the name back first, then the other folder out of the Safe Bin.
    pub fn undo_merge(&self, conn: &Connection, who: &Who, id: i64) -> Result<String> {
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT who,state,plan,result FROM copy_jobs WHERE id=?1 AND kind='merge'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((by, state, plan, result)) = row else {
            return refuse("There is no such merge.");
        };
        let by: WhoSaved = serde_json::from_str(&by)?;
        if by.key != who.key() && !who.is_owner() {
            return Err(Refusal::not_allowed("That merge was made by someone else.").into());
        }
        let plan: CopyPlan = serde_json::from_str(&plan)?;
        let mut result: Value = serde_json::from_str(&result).unwrap_or_else(|_| json!({}));
        let moved = result.get("batch").and_then(|b| b.as_str()).is_some();
        if !(state == "done" || (state == "failed" && moved)) {
            return refuse("Only a merge that moved its folder to the Safe Bin can be undone.");
        }
        if result.get("undone").is_some() {
            return refuse("That merge was undone already.");
        }
        let keep = plan.target_bytes();
        let root = self.root()?;
        let who_name = who.name(self.owner());
        if let Some(now) = result
            .get("renamed")
            .and_then(|v| v.as_str())
            .and_then(|h| hex::decode(h).ok())
        {
            if on_disk(&root, &keep) {
                let other = plan.source_bytes();
                let way = if below_or_at(&other, &now) {
                    String::new()
                } else {
                    format!(
                        " Put back in the Safe Bin brings {} back without the old name.",
                        shown(&other)
                    )
                };
                return refuse(format!(
                    "{} is there again, so the name cannot go back. Nothing was changed.{way}",
                    shown(&keep)
                ));
            }
            let (above, cur) = split(&now);
            let (_, old) = split(&keep);
            let parent = root.open_names(&above).map_err(|e| anyhow!("{e}"))?;
            disk::rename_new(&parent, &cur, &parent, &old, "merge_undo_rename").map_err(|e| {
                Refusal::new(format!(
                    "{} could not be renamed back ({e}). Nothing was changed.",
                    shown(&now)
                ))
            })?;
            self.note_rename(&now, &keep)?;
            rename_everywhere(conn, &self.config, &now, &keep)?;
        }
        let mut text = format!(
            "{who_name} undid the merge of {} into {}.",
            shown(&plan.source_bytes()),
            shown(&keep)
        );
        let any_moved = result.get("moved").and_then(|v| v.as_i64()).unwrap_or(1) > 0;
        if let Some(batch) = result
            .get("batch")
            .and_then(|v| v.as_str())
            .filter(|_| any_moved)
        {
            let out = self.put_back(who, super::back::Target::Batch(batch))?;
            text.push(' ');
            text.push_str(&out.text);
        }
        text.push_str(&format!(
            " The {} copied into {} stay there; they are copies.",
            count(plan.items.len() as i64, "file", "files"),
            plan.target_name
        ));
        result["undone"] = json!(self.now());
        self.set_result(conn, id, &result)?;
        self.log(
            Some(conn),
            &who_name,
            "merge_undone",
            "",
            &text,
            json!({"job": id}),
        )?;
        Ok(text)
    }

    /// While Undo merge can still rename the folder back, a Put back of the merge's batch waits
    /// for it, so the two happen in order. Once the old name is taken again, Undo merge cannot,
    /// and Put back is the way back, unless the files would land in the renamed folder itself.
    pub fn merge_holding(&self, conn: &Connection, batch: &str) -> Result<Option<i64>> {
        let rows: Vec<(i64, String, String)> = conn
            .prepare(
                "SELECT id,result,plan FROM copy_jobs WHERE kind='merge' AND state IN ('done','failed')",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (id, r, plan) in rows {
            let v: Value = serde_json::from_str(&r).unwrap_or_default();
            let Some(renamed) = v
                .get("renamed")
                .and_then(|h| h.as_str())
                .and_then(|h| hex::decode(h).ok())
            else {
                continue;
            };
            if v.get("batch").and_then(|b| b.as_str()) != Some(batch) || v.get("undone").is_some() {
                continue;
            }
            let plan: CopyPlan = serde_json::from_str(&plan).unwrap_or_default();
            let into_renamed = below_or_at(&plan.source_bytes(), &renamed);
            let undo_can_rename = self
                .root()
                .map(|root| !on_disk(&root, &plan.target_bytes()))
                .unwrap_or(true);
            if into_renamed || undo_can_rename {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
}

/// The start of the names of this job's part-files. Copy and Merge have their own prefix, so no
/// other kind of job ever takes one of theirs for its own.
fn part_prefix(job: i64) -> Vec<u8> {
    [
        crate::scan::walk::PART_FILE,
        format!("copy-{job}-").as_bytes(),
    ]
    .concat()
}

/// ".tidydrive-part-copy-<job>-<n>", or with "-2", "-3" when a part-file of an earlier try that
/// could not be taken away has the name.
fn free_part_name(parent: &Folder, job: i64, n: usize) -> Result<Vec<u8>> {
    let base = [part_prefix(job), n.to_string().into_bytes()].concat();
    let mut name = base.clone();
    let mut k = 2;
    while parent
        .stat_maybe(&name)
        .map_err(|e| anyhow!("{e}"))?
        .is_some()
    {
        name = [base.as_slice(), format!("-{k}").as_bytes()].concat();
        k += 1;
    }
    Ok(name)
}

fn other_name_for(rel: &[u8], from: &str, n: usize) -> Vec<u8> {
    other_name(&last_name(rel), from, n)
}

/// Removes empty folders and twin-less-of-nothing empty files below `name`, bottom up. Returns
/// how many things stay.
fn tidy(root: &Folder, parent: &Folder, name: &[u8], keep: &[u8], rel: &[Vec<u8>]) -> Result<i64> {
    let st = parent.stat(name).map_err(|e| anyhow!("{e}"))?;
    if st.kind != Kind::Folder {
        if st.kind == Kind::File && st.size == 0 {
            let mut twin_path = keep.to_vec();
            for r in &rel[..rel.len().saturating_sub(1)] {
                twin_path = join(&twin_path, r);
            }
            if let Ok(twin) = root.open_names(&split(&join(&twin_path, b"x")).0)
                && disk::remove_empty_file_with_twin(parent, name, &twin, name).is_ok()
            {
                return Ok(0);
            }
        }
        return Ok(1);
    }
    let sub = parent.open(name).map_err(|e| anyhow!("{e}"))?;
    let mut left = 0;
    for child in sub.names().map_err(|e| anyhow!("{e}"))? {
        let mut r = rel.to_vec();
        r.push(child.clone());
        left += tidy(root, &sub, &child, keep, &r)?;
    }
    if left == 0 && disk::remove_empty_folder(parent, name).is_err() {
        left += 1;
    }
    Ok(left)
}

fn rename_path(p: &[u8], from: &[u8], to: &[u8]) -> Option<Vec<u8>> {
    if p == from {
        return Some(to.to_vec());
    }
    if p.starts_with(from) && p.get(from.len()) == Some(&b'/') {
        let mut out = to.to_vec();
        out.extend_from_slice(&p[from.len()..]);
        return Some(out);
    }
    None
}

/// After a rename: the index, Main folders, protection, leave-alone marks and people's folders
/// follow the new name.
fn rename_everywhere(
    conn: &Connection,
    config: &crate::config::Config,
    from: &[u8],
    to: &[u8],
) -> Result<()> {
    let root_id = crate::scan::root_id(conn, config)?;
    if let Some(dir) = db::dir_at(conn, root_id, from)? {
        conn.execute(
            "UPDATE dirs SET name=?2 WHERE id=?1",
            params![dir, last_name(to)],
        )?;
    }
    // The kept copies of things in the Safe Bin, as the pages show them.
    let kept: Vec<(String, i64, Vec<u8>)> = conn
        .prepare("SELECT batch,n,keeper FROM bin_items WHERE keeper IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (batch, n, k) in kept {
        if let Some(p) = rename_path(&k, from, to) {
            conn.execute(
                "UPDATE bin_items SET keeper=?3 WHERE batch=?1 AND n=?2",
                params![batch, n, p],
            )?;
        }
    }
    // Proposals are made again at the next scan; the old ones would name a folder that is gone.
    let proposals: Vec<Vec<u8>> = conn
        .prepare("SELECT path FROM label_proposals")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for p in proposals {
        if rename_path(&p, from, b"").is_some() {
            conn.execute("DELETE FROM label_proposals WHERE path=?1", [p])?;
        }
    }
    for table in ["folder_labels", "protect_marks", "leave_marks"] {
        let rows: Vec<(i64, Vec<u8>)> = conn
            .prepare(&format!("SELECT rowid,path FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (rowid, p) in rows {
            if let Some(n) = rename_path(&p, from, to) {
                conn.execute(
                    &format!("UPDATE {table} SET path=?2 WHERE rowid=?1"),
                    params![rowid, n],
                )?;
            }
        }
    }
    let text_from = String::from_utf8_lossy(from).into_owned();
    let text_to = String::from_utf8_lossy(to).into_owned();
    let move_text = |s: &str| -> String {
        rename_path(
            s.trim_matches('/').as_bytes(),
            text_from.as_bytes(),
            text_to.as_bytes(),
        )
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_else(|| s.to_string())
    };
    let people: Vec<(i64, String)> = conn
        .prepare("SELECT id,folders FROM people")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (pid, folders) in people {
        let list: Vec<String> = serde_json::from_str(&folders).unwrap_or_default();
        let new: Vec<String> = list.iter().map(|f| move_text(f)).collect();
        if new != list {
            conn.execute(
                "UPDATE people SET folders=?2 WHERE id=?1",
                params![pid, serde_json::to_string(&new)?],
            )?;
        }
    }
    let shared = rollup::shared_folders(conn)?;
    let new: Vec<String> = shared.iter().map(|f| move_text(f)).collect();
    if new != shared {
        db::set_setting(conn, "shared_folders", &serde_json::to_string(&new)?)?;
    }
    crate::homes::save_labels(conn, config)?;
    crate::marks::save_marks(conn, config)?;
    crate::leave::save_leave(conn, config)?;
    crate::marks::raise_version(conn)?;
    Ok(())
}

/// Jobs for the pages: the latest first.
pub fn jobs(conn: &Connection, who: &Who, limit: i64) -> Result<Vec<Value>> {
    let rows: Vec<(i64, String, String, String, String, String, i64, Option<i64>, Option<i64>, i64, i64, i64, String, String)> = conn
        .prepare(
            "SELECT id,kind,who,state,step,plan,created,started,finished,done_files,done_bytes,cloned_bytes,message,result
               FROM copy_jobs WHERE state<>'planned' ORDER BY id DESC LIMIT ?1",
        )?
        .query_map([limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?))
        })?
        .collect::<Result<_, _>>()?;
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
        out.push(job_json(
            id, &kind, &by.name, &state, &step, &plan, created, started, finished, done_files,
            done_bytes, cloned, &message, &result,
        ));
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
    json!({
        "id": id, "kind": kind, "by": by, "state": state, "step": step,
        "source": lossy(&source), "target": lossy(&target), "dest": lossy(&plan.dest_bytes()),
        "sourceName": plan.source_name, "targetName": plan.target_name, "newName": plan.new_name,
        "files": plan.items.len(), "bytes": plan.bytes, "doneFiles": done_files, "doneBytes": done_bytes,
        "clonedBytes": cloned, "created": created, "started": started, "finished": finished,
        "message": message, "batch": result.get("batch"), "undone": result.get("undone").is_some(),
        "renamed": result.get("renamed").and_then(|v| v.as_str()).and_then(|h| hex::decode(h).ok()).map(|p| lossy(&p)),
    })
}

/// One job, for the page that follows it.
pub fn job(conn: &Connection, who: &Who, id: i64) -> Result<Option<Value>> {
    Ok(jobs(conn, who, 200)?.into_iter().find(|j| j["id"] == id))
}

/// The plan of a job, for the page.
pub fn plan_json(id: i64, plan: &CopyPlan) -> Value {
    json!({
        "id": id, "kind": plan.kind, "source": lossy(&plan.source_bytes()), "target": lossy(&plan.target_bytes()),
        "dest": lossy(&plan.dest_bytes()), "sourceName": plan.source_name, "targetName": plan.target_name,
        "files": plan.items.iter().filter(|i| i.size > 0).count(), "bytes": plan.bytes, "free": plan.free,
        "already": plan.already, "twins": plan.twins, "empty": plan.empty, "hidden": plan.hidden,
        "renamed": plan.renamed, "recent": plan.recent.iter().take(20).collect::<Vec<_>>(), "recentCount": plan.recent.len(), "fresh": plan.fresh,
        "sourceFiles": plan.source_files, "targetFiles": plan.target_files,
        "after": plan.target_files + plan.items.len() as i64,
        "newName": plan.new_name, "names": plan.names, "retention": plan.retention_days,
        "button": plan.button, "typed": plan.typed, "lines": plan.lines,
        "sample": plan.items.iter().filter(|i| i.size > 0).take(8).map(|i| json!({"from": lossy(&i.source_path()), "to": lossy(&i.dest_path()), "size": i.size})).collect::<Vec<_>>(),
    })
}

/// On start: a job that was running goes on.
pub fn unfinished(conn: &Connection) -> Result<Vec<i64>> {
    Ok(conn
        .prepare("SELECT id FROM copy_jobs WHERE state IN ('waiting','running') ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            combined_name("Pooja phone 2021", "Pooja phone 2023").as_deref(),
            Some("Pooja phone 2021-2023")
        );
        assert_eq!(
            combined_name("Pooja phone 2023", "Pooja phone 2021").as_deref(),
            Some("Pooja phone 2021-2023")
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
}
