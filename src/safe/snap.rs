//! Restore points: one ZFS snapshot before the first clean-up of each day, kept 14 days
//! unless the owner keeps it. A small helper on the host takes and removes them; TidyDrive only
//! ever passes it a fixed word and a checked name. Owner only.

use super::back::restored_name;
use super::disk::{self, Folder, Kind};
use super::verify;
use super::{Engine, Lock, Refusal, Who, count, date_words, lossy, refuse, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const KEEP_DAYS: i64 = 14;

/// tidydrive-YYYYMMDD-HHMMSS, and nothing else.
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 25
        && name.starts_with("tidydrive-")
        && b[18] == b'-'
        && b[10..18].iter().all(u8::is_ascii_digit)
        && b[19..].iter().all(u8::is_ascii_digit)
}

#[derive(Debug, Clone, Serialize)]
pub struct Point {
    pub name: String,
    pub created: i64,
    /// Space only this restore point holds, when the helper says.
    pub used: Option<i64>,
    pub kept: bool,
    /// When it goes on its own; None when kept.
    pub expires: Option<i64>,
    /// What the clean-ups of that day did.
    pub batches: i64,
    pub files: i64,
    pub bytes: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub name: String,
    pub kind: String,
    pub size: i64,
    pub modified: i64,
}

impl Engine {
    pub fn snapshots_required(&self) -> bool {
        self.config.safety.snapshots == "required"
    }

    fn only_owner(&self, who: &Who) -> Result<()> {
        if who.is_owner() {
            Ok(())
        } else {
            Err(Refusal::not_allowed(format!(
                "Restore points are for {} only. {}",
                self.owner(),
                self.ask_owner()
            ))
            .into())
        }
    }

    /// Runs the helper with one fixed word and maybe one checked name. Err holds what it said.
    fn helper(&self, verb: &str, name: Option<&str>) -> Result<String, String> {
        let words = &self.config.safety.snapshot_helper;
        let Some((program, first)) = words.split_first() else {
            return Err("no snapshot helper is set up (safety.snapshot_helper)".into());
        };
        if let Some(n) = name
            && !valid_name(n)
        {
            return Err("that is not a restore point name".into());
        }
        let mut cmd = Command::new(program);
        cmd.args(first).arg(verb);
        if let Some(n) = name {
            cmd.arg(n);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("the snapshot helper could not start ({e})"))?;
        // Both outputs are read while it runs, so a talkative helper never waits on a full pipe.
        let read = |pipe: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut buf);
                }
                buf
            })
        };
        let stdout = read(
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        );
        let stderr = read(
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        );
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() > Duration::from_secs(300) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the snapshot helper took too long".into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(format!("the snapshot helper failed ({e})")),
            }
        };
        let out_bytes = stdout.join().unwrap_or_default();
        let err_bytes = stderr.join().unwrap_or_default();
        if !status.success() {
            let said = String::from_utf8_lossy(&err_bytes)
                .trim()
                .chars()
                .take(200)
                .collect::<String>();
            return Err(if said.is_empty() {
                "the snapshot helper said no".into()
            } else {
                format!("the snapshot helper said: {said}")
            });
        }
        Ok(String::from_utf8_lossy(&out_bytes).into_owned())
    }

    /// The owner's date for a moment, like 2026-12-06.
    pub fn day_of(&self, at: i64) -> String {
        let offset = self.config.safety.day_offset().unwrap_or(0) as i64;
        chrono::DateTime::from_timestamp(at + offset, 0)
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    }

    fn listed(&self) -> Result<Vec<(String, i64, Option<i64>)>, String> {
        let text = self.helper("list", None)?;
        let mut out = Vec::new();
        for line in text.lines() {
            let mut parts = line.split('\t');
            let full = parts.next().unwrap_or("");
            let name = full.rsplit('@').next().unwrap_or("");
            if !valid_name(name) {
                continue;
            }
            let created = parts
                .next()
                .and_then(|c| c.trim().parse().ok())
                .unwrap_or(0);
            let used = parts.next().and_then(|u| u.trim().parse().ok());
            out.push((name.to_string(), created, used));
        }
        Ok(out)
    }

    /// Before the first clean-up of the day: a restore point, or a refusal. Later the same day
    /// the one already taken is used. None when restore points are switched off.
    pub fn ensure_restore_point(&self, conn: &Connection) -> Result<Option<String>> {
        if !self.snapshots_required() {
            return Ok(None);
        }
        let today = self.day_of(self.now());
        let have: Option<String> = conn
            .query_row("SELECT name FROM restore_points WHERE day=?1 AND removed IS NULL ORDER BY taken DESC LIMIT 1", [&today], |r| r.get(0))
            .optional()?;
        let listed = match self.listed() {
            Ok(l) => l,
            Err(why) => return self.no_restore_point(conn, &why),
        };
        if let Some(name) = have
            && listed.iter().any(|l| l.0 == name)
        {
            return Ok(Some(name));
        }
        let name = match self.helper("take", None) {
            Ok(out) => out.trim().to_string(),
            Err(why) => return self.no_restore_point(conn, &why),
        };
        if !valid_name(&name) {
            return self.no_restore_point(conn, "the snapshot helper gave an odd name");
        }
        conn.execute(
            "INSERT INTO restore_points(name,day,taken) VALUES(?1,?2,?3) ON CONFLICT(name) DO UPDATE SET day=?2, removed=NULL",
            params![name, today, self.now()],
        )?;
        self.log(
            Some(conn),
            "TidyDrive",
            "restore_point",
            "",
            &format!("Took restore point {name} before the first clean-up of {today}."),
            json!({"name": name}),
        )?;
        Ok(Some(name))
    }

    fn no_restore_point(&self, conn: &Connection, why: &str) -> Result<Option<String>> {
        let text =
            format!("Today's restore point could not be made ({why}), so nothing was moved.");
        self.log(Some(conn), "TidyDrive", "refused", "", &text, json!({}))?;
        refuse(text)
    }

    pub fn restore_points(&self, conn: &Connection, who: &Who) -> Result<Vec<Point>> {
        self.only_owner(who)?;
        if !self.snapshots_required() {
            return Ok(Vec::new());
        }
        let listed = self
            .listed()
            .map_err(|why| Refusal::new(format!("The restore points cannot be listed: {why}.")))?;
        let offset = self.config.safety.day_offset().unwrap_or(0) as i64;
        let mut out = Vec::new();
        for (name, created, used) in listed {
            let row: Option<(String, i64)> = conn
                .query_row(
                    "SELECT day,kept FROM restore_points WHERE name=?1",
                    [&name],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let kept = row.as_ref().is_some_and(|r| r.1 != 0);
            let day = row.map(|r| r.0).unwrap_or_else(|| self.day_of(created));
            let start = chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|d| d.and_utc().timestamp() - offset)
                .unwrap_or(created);
            let (batches, files, bytes): (i64, i64, i64) = conn.query_row(
                "SELECT count(DISTINCT b.id), coalesce(sum(i.files),0), coalesce(sum(i.bytes),0)
                   FROM bin_batches b LEFT JOIN bin_items i ON i.batch=b.id AND i.moved_at IS NOT NULL
                  WHERE b.created>=?1 AND b.created<?2",
                params![start, start + 86_400],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let text = if batches == 0 {
                "No clean-up that day.".to_string()
            } else {
                format!(
                    "{} moved {} ({}) to the Safe Bin.",
                    count(batches, "clean-up", "clean-ups"),
                    count(files, "file", "files"),
                    size_words(bytes)
                )
            };
            out.push(Point {
                name,
                created,
                used,
                kept,
                expires: (!kept).then_some(created + KEEP_DAYS * 86_400),
                batches,
                files,
                bytes,
                text,
            });
        }
        out.sort_by_key(|p| std::cmp::Reverse(p.created));
        Ok(out)
    }

    /// Keep: no expiry until let go. Logged.
    pub fn keep_point(
        &self,
        conn: &Connection,
        who: &Who,
        name: &str,
        keep: bool,
    ) -> Result<String> {
        self.only_owner(who)?;
        if !valid_name(name) {
            return refuse("That is not a restore point.");
        }
        self.helper(if keep { "keep" } else { "unkeep" }, Some(name))
            .map_err(|why| Refusal::new(format!("It did not work: {why}.")))?;
        conn.execute(
            "INSERT INTO restore_points(name,day,taken,kept) VALUES(?1,'',?2,?3) ON CONFLICT(name) DO UPDATE SET kept=?3",
            params![name, self.now(), keep],
        )?;
        let text = if keep {
            format!("Restore point {name} is kept until you let it go.")
        } else {
            format!(
                "Restore point {name} goes {} days after it was taken, like the others.",
                KEEP_DAYS
            )
        };
        self.log(
            Some(conn),
            &who.name(self.owner()),
            "restore_point",
            "",
            &text,
            json!({"name": name, "kept": keep}),
        )?;
        Ok(text)
    }

    pub const REMOVE_WORDS: &'static str = "remove restore point";

    /// Remove now, with the words typed. Logged.
    pub fn remove_point(
        &self,
        conn: &Connection,
        who: &Who,
        name: &str,
        typed: &str,
    ) -> Result<String> {
        self.only_owner(who)?;
        if !valid_name(name) {
            return refuse("That is not a restore point.");
        }
        if typed.trim() != Self::REMOVE_WORDS {
            return refuse(format!(
                "Removing restore point {name} cannot be undone. To go on, type \"{}\".",
                Self::REMOVE_WORDS
            ));
        }
        self.helper("remove", Some(name))
            .map_err(|why| Refusal::new(format!("It was not removed: {why}.")))?;
        conn.execute(
            "UPDATE restore_points SET removed=?2 WHERE name=?1",
            params![name, self.now()],
        )?;
        let text = format!("Removed restore point {name}.");
        self.log(
            Some(conn),
            &who.name(self.owner()),
            "restore_point",
            "",
            &text,
            json!({"name": name}),
        )?;
        Ok(text)
    }

    /// Lets the helper remove restore points older than 14 days that are not kept.
    pub fn expire_points(&self, conn: Option<&Connection>) -> Result<()> {
        if !self.snapshots_required() || self.config.safety.snapshot_helper.is_empty() {
            return Ok(());
        }
        let before = self.listed().unwrap_or_default();
        if let Err(why) = self.helper("expire", None) {
            return self.log(
                conn,
                "TidyDrive",
                "restore_point",
                "",
                &format!("Old restore points could not be removed: {why}."),
                json!({}),
            );
        }
        let after = self.listed().unwrap_or_default();
        let gone: Vec<&String> = before
            .iter()
            .map(|b| &b.0)
            .filter(|n| !after.iter().any(|a| &a.0 == *n))
            .collect();
        if !gone.is_empty() {
            self.log(
                conn,
                "TidyDrive",
                "restore_point",
                "",
                &format!(
                    "{} older than {KEEP_DAYS} days went: {}.",
                    count(gone.len() as i64, "restore point", "restore points"),
                    gone.iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                json!({}),
            )?;
        }
        Ok(())
    }

    fn point_folder(&self, name: &str) -> Result<Folder> {
        if !valid_name(name) {
            return refuse("That is not a restore point.");
        }
        let path = self
            .config
            .root
            .path
            .join(&self.config.safety.snapshot_dir)
            .join(name);
        Folder::open_path(&path).map_err(|e| {
            Refusal::new(format!("Restore point {name} cannot be opened ({e}).")).into()
        })
    }

    fn rel_names(rel: &[u8]) -> Result<Vec<Vec<u8>>> {
        let names: Vec<Vec<u8>> = rel
            .split(|b| *b == b'/')
            .filter(|n| !n.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        if names.iter().any(|n| n == b"." || n == b"..") {
            return refuse("That is not a path in the restore point.");
        }
        Ok(names)
    }

    /// One folder of a restore point, read-only.
    pub fn browse_point(&self, who: &Who, name: &str, rel: &[u8]) -> Result<Vec<Entry>> {
        self.only_owner(who)?;
        let top = self.point_folder(name)?;
        let dir = top
            .open_names(&Self::rel_names(rel)?)
            .map_err(|e| Refusal::new(format!("That folder cannot be opened ({e}).")))?;
        let mut out = Vec::new();
        for n in dir
            .names()
            .map_err(|e| anyhow!("cannot read the folder: {e}"))?
        {
            if let Ok(st) = dir.stat(&n) {
                out.push(Entry {
                    name: lossy(&n),
                    kind: st.kind.word().into(),
                    size: st.size,
                    modified: st.mtime_ns / 1_000_000_000,
                });
            }
        }
        Ok(out)
    }

    /// Copies one file from a restore point back to its place, never over anything: a taken
    /// name gets "(restored)". The copy is read again and must match. Logged.
    pub fn copy_back(
        &self,
        conn: &Connection,
        who: &Who,
        name: &str,
        rel: &[u8],
    ) -> Result<String> {
        self.only_owner(who)?;
        let lock = self.lock()?;
        self.copy_back_locked(&lock, conn, who, name, rel)
    }

    /// As `copy_back`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn copy_back_locked(
        &self,
        _lock: &Lock,
        conn: &Connection,
        who: &Who,
        name: &str,
        rel: &[u8],
    ) -> Result<String> {
        self.only_owner(who)?;
        let names = Self::rel_names(rel)?;
        let Some((file, above)) = names.split_last() else {
            return refuse("Name a file.");
        };
        let top = self.point_folder(name)?;
        let src_dir = top.open_names(above).map_err(|e| {
            Refusal::new(format!(
                "That file cannot be found in the restore point ({e})."
            ))
        })?;
        let st = src_dir.stat(file).map_err(|e| {
            Refusal::new(format!(
                "That file cannot be found in the restore point ({e})."
            ))
        })?;
        if st.kind != Kind::File {
            return refuse("Only a file can be copied back, one at a time.");
        }
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return refuse(
                "The root folder is mounted read-only, so nothing can be copied back now.",
            );
        }
        super::reindex::want(conn, &[(&above.join(&b'/'), false)])?;
        self.changed_now();
        // The folders on the way, made again like they are in the restore point.
        let mut at = root
            .open_self()
            .map_err(|e| anyhow!("cannot open the root: {e}"))?;
        let mut snap_at = top
            .open_self()
            .map_err(|e| anyhow!("cannot open the restore point: {e}"))?;
        for part in above {
            if part.as_slice() == super::BIN {
                return refuse("The Safe Bin is not copied back this way.");
            }
            let snap_st = snap_at
                .stat(part)
                .map_err(|e| anyhow!("cannot read the restore point: {e}"))?;
            snap_at = snap_at
                .open(part)
                .map_err(|e| anyhow!("cannot read the restore point: {e}"))?;
            match at.open(part) {
                Ok(next) => at = next,
                Err(rustix::io::Errno::NOENT) => {
                    at.make_folder(part, snap_st.mode)
                        .map_err(|e| anyhow!("cannot make a folder: {e}"))?;
                    at.set_folder_owner_mode(part, snap_st.mode, snap_st.uid, snap_st.gid)
                        .ok();
                    at = at
                        .open(part)
                        .map_err(|e| anyhow!("cannot open a folder: {e}"))?;
                }
                Err(e) => {
                    return refuse(format!(
                        "The way back is blocked: {} is not a folder ({e}).",
                        lossy(part)
                    ));
                }
            }
        }
        let src = src_dir
            .open_file(file)
            .map_err(|e| anyhow!("cannot read the file: {e}"))?;
        let mut k = 0;
        let (target, hash) = loop {
            let target = restored_name(file, k, false);
            match disk::copy_new(&src, &at, &target, st.mode, st.mtime_ns) {
                Ok(h) => break (target, h),
                Err(rustix::io::Errno::EXIST) if k < 999 => k += 1,
                Err(e) => return refuse(format!("The file could not be copied back ({e}).")),
            }
        };
        let (src_hash, _) =
            disk::hash_open(&src).map_err(|e| anyhow!("cannot read the file again: {e}"))?;
        let written = at
            .open_file(&target)
            .map_err(|e| anyhow!("cannot read the copy: {e}"))?;
        let (copy_hash, _) =
            disk::hash_open(&written).map_err(|e| anyhow!("cannot read the copy: {e}"))?;
        let mut to = above.join(&b'/');
        if !to.is_empty() {
            to.push(b'/');
        }
        to.extend_from_slice(&target);
        if copy_hash != src_hash || hash != src_hash {
            let text = format!(
                "The copy of {} from restore point {name} does not match it; it is at {} and should be looked at.",
                lossy(rel),
                lossy(&to)
            );
            self.log(
                Some(conn),
                &who.name(self.owner()),
                "copied_back",
                "",
                &text,
                json!({}),
            )?;
            return refuse(text);
        }
        let text = if k == 0 {
            format!("Copied {} back from restore point {name}.", lossy(rel))
        } else {
            format!(
                "Copied {} back from restore point {name} as {}, because something new has the old name.",
                lossy(rel),
                lossy(&to)
            )
        };
        self.log(Some(conn), &who.name(self.owner()), "copied_back", "", &text, json!({"from": name, "path": lossy(rel), "to": lossy(&to), "date": date_words(st.mtime_ns / 1_000_000_000)}))?;
        let got = super::reindex::came_back(conn, &self.config, &root, &to, None);
        let _heard = super::reindex::heard(conn, "copy back", &to, got);
        self.marks_now(conn);
        let _ = verify::DAY;
        Ok(text)
    }
}
