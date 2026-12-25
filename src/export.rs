//! The CSV and JSON export. Every copy is read and hashed again first; whatever is not
//! exactly as the scan saw it is dropped. It never writes a script of any kind.

use crate::config::Config;
use crate::db;
use crate::fsread::{
    Facts, HashKind, HashOutcome, Kind, ReadError, Tree, hash_file, list_folder, stat_path,
};
use crate::gate::{Gate, Stopped};
use crate::marks;
use crate::scan::plan::{Member, Plan, Role};
use crate::shield::Why;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const NOTE: &str = "Re-verify before you delete";

struct Row {
    id: i64,
    dir_id: i64,
    name: Vec<u8>,
    facts: Facts,
    status: String,
    hash: Option<Vec<u8>>,
}

struct Check<'a> {
    conn: &'a Connection,
    tree: Tree,
    gate: &'a Gate,
    job: i64,
    generation: i64,
    plan: Plan,
    /// Physical files already read in this export, with the hash they had.
    read: HashMap<(i64, i64), Option<Vec<u8>>>,
    /// Folders already checked: true when still exactly as scanned.
    folders: HashMap<i64, bool>,
    dropped: i64,
}

pub fn run(conn: Connection, config: &Config, gate: &Gate, job: i64) -> Result<()> {
    match export(&conn, config, gate, job) {
        Ok(()) => Ok(()),
        Err(e) if is_stop(&e) => Err(Stopped.into()),
        Err(e) => {
            conn.execute(
                "UPDATE export_jobs SET state='failed', finished=?2, message=?3 WHERE id=?1",
                params![job, db::now(), e.to_string()],
            )?;
            Err(e)
        }
    }
}

fn is_stop(e: &anyhow::Error) -> bool {
    e.is::<Stopped>() || e.downcast_ref::<ReadError>() == Some(&ReadError::Stopped)
}

pub fn paths_of(dir: &Path, job: i64) -> (PathBuf, PathBuf) {
    (
        dir.join(format!("export-{job}.csv")),
        dir.join(format!("export-{job}.json")),
    )
}

fn new_file(path: &Path) -> Result<BufWriter<File>> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .context("cannot write the export file")?;
    Ok(BufWriter::new(file))
}

fn export(conn: &Connection, config: &Config, gate: &Gate, job: i64) -> Result<()> {
    let root = crate::scan::root_id(conn, config)?;
    let last: Option<(i64, i64)> = conn
        .query_row(
            "SELECT generation,finished FROM runs WHERE state='done' AND root_id=?1 ORDER BY id DESC LIMIT 1",
            [root],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((generation, finished)) = last else {
        bail!("there is no finished scan to export")
    };
    // The time the lists name is that of the last whole scan: a scan of some folders only
    // (a merge's) listed nothing else again, so the rest is as old as the whole scan before it.
    let scanned: i64 = conn
        .query_row(
            "SELECT finished FROM runs WHERE state='done' AND root_id=?1 AND scope IS NULL
              ORDER BY id DESC LIMIT 1",
            [root],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(finished);
    let newer: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE generation>?1 AND phase<>'walk')",
        [generation],
        |r| r.get(0),
    )?;
    if newer {
        bail!("a later scan did not finish, so the findings are not complete; run a scan first");
    }
    gate.before_stat()?;
    let tree = Tree::open(&config.root.path)
        .map_err(|e| anyhow::anyhow!("cannot open the root folder ({e}); is it mounted?"))?;
    let total: i64 = conn.query_row(
        "SELECT coalesce(sum(unit_size*members),0) FROM shown_groups WHERE kind='file' AND hidden=0",
        [],
        |r| r.get(0),
    )?;
    // Read before the plan, so that a mark set from now on is never missed.
    let shield = marks::version(conn)?;
    conn.execute(
        "UPDATE export_jobs SET state='running', total=?2, shield=?3 WHERE id=?1",
        params![job, total, shield],
    )?;
    let mut check = Check {
        conn,
        tree,
        gate,
        job,
        generation,
        plan: Plan::new(conn, &config.root, root, generation, None, false)?,
        read: HashMap::new(),
        folders: HashMap::new(),
        dropped: 0,
    };
    let (csv_path, json_path) = paths_of(&config.export_dir(), job);
    let mut out = Out::start(&csv_path, &json_path, config, scanned)?;
    check.folder_findings(&mut out)?;
    check.file_findings(&mut out)?;
    if marks::version(conn)? != shield {
        bail!("something was protected while the export ran; please export again");
    }
    let groups = out.finish()?;
    conn.execute(
        "UPDATE export_jobs SET state='done', finished=?2, done=total, dropped=?3, groups_out=?4 WHERE id=?1",
        params![job, db::now(), check.dropped, groups],
    )?;
    Ok(())
}

const ROW: &str = "SELECT f.id,f.dir_id,f.name,f.size,f.mtime_ns,f.ctime_ns,f.dev,f.ino,f.nlink,f.status,f.full_hash FROM files f";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        dir_id: r.get(1)?,
        name: r.get(2)?,
        facts: Facts {
            size: r.get(3)?,
            mtime_ns: r.get(4)?,
            ctime_ns: r.get(5)?,
            dev: r.get(6)?,
            ino: r.get(7)?,
            nlink: r.get(8)?,
            kind: Kind::File,
        },
        status: r.get(9)?,
        hash: r.get(10)?,
    })
}

impl Check<'_> {
    /// The file as it is now, if it is still the one scanned and still has `hash`.
    fn still_same(&mut self, file: &Row, hash: &[u8]) -> Result<Option<Facts>> {
        if file.status != "ok" {
            return Ok(None);
        }
        // A restart may have given the file system a new device number since the scan.
        let want = Facts {
            dev: self.tree.dev,
            ..file.facts
        };
        let names = self.plan.paths.names(self.conn, file.dir_id)?;
        let key = (want.dev, want.ino);
        if want.size > 0 && !self.read.contains_key(&key) {
            let found = match hash_file(
                &self.tree,
                &names,
                &file.name,
                &want,
                HashKind::Full,
                self.gate,
            )? {
                HashOutcome::Hashed(found) => Some(found),
                _ => None,
            };
            self.read.insert(key, found);
            self.conn.execute(
                "UPDATE export_jobs SET done=done+?2 WHERE id=?1",
                params![self.job, want.size],
            )?;
        }
        if want.size > 0 && self.read[&key].as_deref() != Some(hash) {
            return Ok(None);
        }
        match stat_path(&self.tree, &names, &file.name, self.gate) {
            Ok(now) if now.same_file(&want) => Ok(Some(now)),
            Err(ReadError::Stopped) => Err(Stopped.into()),
            _ => Ok(None),
        }
    }

    /// True when a folder holds exactly the scanned names and every file in it checks out.
    fn folder_still_same(&mut self, dir_id: i64) -> Result<bool> {
        if let Some(known) = self.folders.get(&dir_id) {
            return Ok(*known);
        }
        let same = self.look_into(dir_id)?;
        self.folders.insert(dir_id, same);
        Ok(same)
    }

    fn look_into(&mut self, dir_id: i64) -> Result<bool> {
        let conn = self.conn;
        let names = self.plan.paths.names(conn, dir_id)?;
        let now: BTreeSet<Vec<u8>> = match list_folder(&self.tree, &names, self.gate) {
            Ok(list) => list.into_iter().collect(),
            Err(ReadError::Stopped) => return Err(Stopped.into()),
            Err(_) => return Ok(false),
        };
        let subs: Vec<(i64, Vec<u8>)> = conn
            .prepare_cached("SELECT id,name FROM dirs WHERE parent_id=?1 AND generation=?2")?
            .query_map([dir_id, self.generation], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let files: Vec<Row> = conn
            .prepare_cached(&format!("{ROW} WHERE f.dir_id=?1 AND f.generation=?2"))?
            .query_map([dir_id, self.generation], row)?
            .collect::<Result<_, _>>()?;
        let then: BTreeSet<Vec<u8>> = subs
            .iter()
            .map(|s| s.1.clone())
            .chain(files.iter().map(|f| f.name.clone()))
            .collect();
        if now != then {
            return Ok(false);
        }
        for file in files {
            let hash = match &file.hash {
                Some(hash) => hash.clone(),
                None if file.facts.size == 0 => Vec::new(),
                None => return Ok(false),
            };
            if self.still_same(&file, &hash)?.is_none() {
                return Ok(false);
            }
        }
        for (sub, _) in subs {
            if !self.folder_still_same(sub)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn folder_findings(&mut self, out: &mut Out) -> Result<()> {
        let conn = self.conn;
        let groups: Vec<(i64, Vec<u8>, i64, i64)> = conn
            .prepare(
                "SELECT id,key_hash,unit_size,file_count FROM shown_groups WHERE kind='folder' AND nested=0 AND hidden=0
                  ORDER BY unit_size DESC, file_count DESC, key_hash",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (group, print, size, files) in groups {
            let dirs: Vec<(i64, i64)> = conn
                .prepare_cached(
                    "SELECT d.id,d.mtime_ns FROM group_members m JOIN dirs d ON d.id=m.item_id
                      WHERE m.group_id=?1 ORDER BY d.id",
                )?
                .query_map([group], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let mut members = Vec::new();
            for (id, mtime_ns) in dirs {
                if self.folder_still_same(id)? {
                    members.push(self.plan.folder_member(conn, id, mtime_ns)?);
                } else {
                    self.dropped += 1;
                }
            }
            if members.len() < 2 {
                continue;
            }
            let Some(settled) = self.plan.folders(conn, &members)? else {
                continue;
            };
            let (roles, reason) = (&settled.roles, settled.reason());
            if !roles.contains(&Role::Extra) {
                continue;
            }
            guarded(&members, roles)?;
            let space = self.folder_space(&members, roles)?;
            let list = members
                .iter()
                .zip(roles)
                .map(|(m, role)| Line {
                    why: &m.why,
                    path: &m.candidate.path,
                    role: *role,
                    size,
                    files,
                    mtime_ns: m.candidate.mtime_ns,
                })
                .collect::<Vec<_>>();
            out.group("folder", &print, size, space, reason, &list)?;
        }
        Ok(())
    }

    fn folder_space(&self, members: &[Member], roles: &[Role]) -> Result<i64> {
        let mut inodes: HashMap<(i64, i64), (i64, i64, i64)> = HashMap::new();
        for (m, role) in members.iter().zip(roles) {
            if *role != Role::Extra {
                continue;
            }
            let mut stmt = self.conn.prepare_cached(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id
                   WHERE d.generation=?2) SELECT dev,ino,size,nlink FROM files
                 WHERE generation=?2 AND dir_id IN (SELECT id FROM b)",
            )?;
            let mut rows = stmt.query([m.dir_id, self.generation])?;
            while let Some(r) = rows.next()? {
                inodes
                    .entry((r.get(0)?, r.get(1)?))
                    .or_insert((0, r.get(2)?, r.get(3)?))
                    .0 += 1;
            }
        }
        Ok(inodes
            .values()
            .filter(|(names, _, nlink)| nlink <= names)
            .map(|(_, size, _)| size)
            .sum())
    }

    fn file_findings(&mut self, out: &mut Out) -> Result<()> {
        let conn = self.conn;
        let groups: Vec<(i64, Vec<u8>, i64)> = conn
            .prepare(
                "SELECT id,key_hash,unit_size FROM shown_groups WHERE kind='file' AND hidden=0
                  ORDER BY reclaimable DESC, key_hash",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (group, hash, size) in groups {
            let files: Vec<Row> = conn
                .prepare_cached(&format!(
                    "{ROW} JOIN group_members m ON m.item_id=f.id WHERE m.group_id=?1 ORDER BY f.id"
                ))?
                .query_map([group], row)?
                .collect::<Result<_, _>>()?;
            let mut members = Vec::new();
            let mut nlinks = Vec::new();
            for file in files {
                match self.still_same(&file, &hash)? {
                    Some(now) => {
                        members.push(self.plan.file_member(
                            conn,
                            file.dir_id,
                            &file.name,
                            now.mtime_ns,
                            (now.dev, now.ino),
                            &hash,
                        )?);
                        nlinks.push(now.nlink);
                    }
                    None => {
                        tracing::debug!(file = file.id, "dropped from the export");
                        self.dropped += 1;
                    }
                }
            }
            let inodes: HashSet<(i64, i64)> = members.iter().map(|m| m.candidate.inode).collect();
            if inodes.len() < 2 {
                continue;
            }
            let Some(settled) = self.plan.files(conn, &members)? else {
                continue;
            };
            let (roles, reason) = (&settled.roles, settled.reason());
            let stays = |r: &Role| {
                matches!(
                    r,
                    Role::Keep | Role::Protected | Role::Leave | Role::Check | Role::Both
                )
            };
            // Without a kept copy in the list, the copies are inside larger findings.
            if roles.iter().all(stays) || !roles.contains(&Role::Keep) {
                continue;
            }
            guarded(&members, roles)?;
            let mut space = 0;
            for inode in inodes {
                let names: Vec<usize> = (0..members.len())
                    .filter(|i| members[*i].candidate.inode == inode)
                    .collect();
                let all_go = names
                    .iter()
                    .all(|i| matches!(roles[*i], Role::Extra | Role::InExtra));
                if all_go && nlinks[names[0]] <= names.len() as i64 {
                    space += size;
                }
            }
            let list = members
                .iter()
                .zip(roles)
                .map(|(m, role)| Line {
                    why: &m.why,
                    path: &m.candidate.path,
                    role: *role,
                    size,
                    files: 1,
                    mtime_ns: m.candidate.mtime_ns,
                })
                .collect::<Vec<_>>();
            out.group("file", &hash, size, space, reason, &list)?;
        }
        Ok(())
    }
}

/// The last check before a finding is written, apart from the plan that made it.
fn guarded(members: &[Member], roles: &[Role]) -> Result<()> {
    let wrong = members
        .iter()
        .zip(roles)
        .any(|(m, role)| m.why.stays() && matches!(role, Role::Extra | Role::InExtra));
    if wrong {
        bail!("a protected copy was about to be listed as extra; nothing was written");
    }
    Ok(())
}

struct Line<'a> {
    why: &'a Why,
    path: &'a [u8],
    role: Role,
    size: i64,
    files: i64,
    mtime_ns: i64,
}

fn role_words(role: Role, why: &Why) -> String {
    let words = match role {
        Role::Keep => "keep this one",
        Role::Extra => "extra copy",
        Role::Link => "shares the same physical file with the kept one (frees nothing)",
        Role::InExtra => "already inside a folder listed as an extra copy",
        Role::InKept => "inside a folder suggested to keep, leave it",
        Role::Protected => "protected, leave it",
        Role::Check => "please check, nothing is decided",
        Role::Both => "belongs to another set too, leave it",
        Role::Leave => {
            let label = why.leave.as_ref().map_or("", |r| r.label.as_str());
            return format!("leave alone: {label}");
        }
    };
    words.into()
}

/// Spreadsheets run cells that start like a formula, so those get a mark in front.
pub fn safe_cell(text: &str) -> String {
    if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_string()
    }
}

fn when(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

struct Out {
    csv: csv::Writer<BufWriter<File>>,
    json: BufWriter<File>,
    parts: [(PathBuf, PathBuf); 2],
    root: Vec<u8>,
    count: i64,
}

impl Out {
    fn start(csv_path: &Path, json_path: &Path, config: &Config, scanned: i64) -> Result<Out> {
        let parts = [csv_path, json_path].map(|p| {
            let mut part = p.as_os_str().to_owned();
            part.push(".part");
            (PathBuf::from(part), p.to_path_buf())
        });
        let mut csv = csv::WriterBuilder::new()
            .flexible(true)
            .from_writer(new_file(&parts[0].0)?);
        csv.write_record([
            NOTE,
            &format!("Scan finished {}", when(scanned)),
            &format!("Export started {}", when(db::now())),
        ])?;
        csv.write_record([
            "finding",
            "kind",
            "what to do",
            "path",
            "size in bytes",
            "files",
            "modified",
            "could free in bytes",
            "why this one is kept",
            "hash",
        ])?;
        let mut json = new_file(&parts[1].0)?;
        use std::os::unix::ffi::OsStrExt;
        let root = config.root.path.as_os_str().as_bytes().to_vec();
        let head = json!({
            "note": NOTE, "scanFinished": when(scanned), "exportStarted": when(db::now()),
            "root": db::lossy(&root),
        })
        .to_string();
        // Groups follow one by one, so nothing large is held in memory.
        write!(json, "{},\"groups\":[", &head[..head.len() - 1])?;
        Ok(Out {
            csv,
            json,
            parts,
            root,
            count: 0,
        })
    }

    fn group(
        &mut self,
        kind: &str,
        hash: &[u8],
        size: i64,
        space: i64,
        reason: &str,
        list: &[Line],
    ) -> Result<()> {
        self.count += 1;
        let mut rows: Vec<Value> = Vec::new();
        let mut order: Vec<&Line> = list.iter().collect();
        order.sort_by_key(|l| (l.role != Role::Keep, l.path));
        for line in order {
            let mut full = self.root.clone();
            full.push(b'/');
            full.extend(line.path);
            let path = db::lossy(&full);
            let modified = when(line.mtime_ns.div_euclid(1_000_000_000));
            self.csv.write_record([
                self.count.to_string(),
                kind.to_string(),
                safe_cell(&role_words(line.role, line.why)),
                safe_cell(&path),
                line.size.to_string(),
                line.files.to_string(),
                modified.clone(),
                space.to_string(),
                safe_cell(reason),
                hex::encode(hash),
            ])?;
            rows.push(json!({
                "role": line.role.word(), "path": path, "pathHex": hex::encode(&full),
                "size": line.size, "files": line.files, "modified": modified, "mtimeNs": line.mtime_ns,
            }));
        }
        if self.count > 1 {
            self.json.write_all(b",")?;
        }
        let group = json!({
            "finding": self.count, "kind": kind, "hash": hex::encode(hash), "size": size,
            "couldFree": space, "keeperReason": reason, "members": rows,
        });
        write!(self.json, "\n{group}")?;
        Ok(())
    }

    fn finish(mut self) -> Result<i64> {
        self.json.write_all(b"\n]}\n")?;
        self.json.flush()?;
        self.csv.flush()?;
        for (part, whole) in &self.parts {
            std::fs::rename(part, whole).context("cannot finish the export file")?;
        }
        Ok(self.count)
    }
}

#[cfg(test)]
mod tests {
    use super::safe_cell;

    #[test]
    fn cells() {
        for bad in ["=1", "+1", "-1", "@a", "\ta", "\ra"] {
            assert_eq!(safe_cell(bad), format!("'{bad}"));
        }
        assert_eq!(safe_cell("/srv/=a"), "/srv/=a");
    }
}
