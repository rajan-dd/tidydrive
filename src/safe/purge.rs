//! Removing for good: what is due, and "Delete now" by the owner. The kept copy is read again
//! before anything goes, so this works from the manifests, without the index.

use super::back::{BatchDir, all_batches, holds_nothing};
use super::disk::{self, Folder, Kind};
use super::manifest::{ItemState, Line, State};
use super::spot::{Place, Spot};
use super::verify::{self, DAY, Look};
use super::{Engine, Lock, Refusal, Who, count, date_words, lossy, mirror, refuse, size_words};
use anyhow::{Result, anyhow};
use serde::Serialize;
use serde_json::json;

impl Engine {
    /// Removes for good what is due, after the kept copy is read again. Items due within a day
    /// are announced first in History; nothing goes before it was announced half a day earlier.
    pub fn purge_due(&self) -> Result<PurgeOutcome> {
        let lock = self.lock()?;
        self.purge_due_locked(&lock)
    }

    /// As `purge_due`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn purge_due_locked(&self, _lock: &Lock) -> Result<PurgeOutcome> {
        let conn = self.healthy_db();
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let mut out = PurgeOutcome::default();
        if root.is_read_only().unwrap_or(true) {
            return Ok(out);
        }
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(out);
        };
        let now = self.now();
        let mut announced: Vec<(String, i64, i64)> = Vec::new();
        for mut bd in all_batches(&bin)? {
            let before = bd.batch.clone();
            self.finish_batch(&root, &mut bd, conn.as_ref())?;
            let due: Vec<ItemState> = bd
                .batch
                .items
                .values()
                .filter(|s| s.state == State::Moved)
                .cloned()
                .collect();
            for s in due {
                let n = s.item.n;
                if s.item.only_copy || s.held.is_some() {
                    continue;
                }
                let Some(when) = s.purge_after else { continue };
                if now >= when - DAY && s.announced_at.is_none() {
                    bd.add(Line::Announced { n, at: now })?;
                    announced.push((lossy(&s.item.path_bytes()), s.item.bytes, when));
                    continue;
                }
                let Some(told) = s.announced_at else { continue };
                if now < when || told > now || now - told < DAY / 2 {
                    continue;
                }
                match self.remove_one(&root, &mut bd, n, &Who::System, false)? {
                    Ok(freed) => {
                        out.purged += 1;
                        out.bytes += freed;
                    }
                    Err(_) => out.held += 1,
                }
            }
            if let Some(conn) = &conn
                && bd.batch != before
            {
                mirror::write(conn, &bd.batch)?;
            }
        }
        if !announced.is_empty() {
            let bytes: i64 = announced.iter().map(|a| a.1).sum();
            let first = announced.iter().map(|a| a.2).min().unwrap_or(now);
            let text = format!(
                "{} ({}) leave the Safe Bin for good from {}, after their kept copies are checked again.",
                count(announced.len() as i64, "item", "items"),
                size_words(bytes),
                date_words(first)
            );
            self.log(
                conn.as_ref(),
                "TidyDrive",
                "announced",
                "",
                &text,
                json!({"items": announced.iter().map(|a| json!({"path": a.0, "bytes": a.1, "on": a.2})).collect::<Vec<_>>()}),
            )?;
            out.announced = announced.len() as i64;
        }
        if out.purged > 0 {
            self.log(
                conn.as_ref(),
                "TidyDrive",
                "purged",
                "",
                &format!("Removed {} for good ({}): their time in the Safe Bin was over and their kept copies were checked.", count(out.purged, "item", "items"), size_words(out.bytes)),
                json!({}),
            )?;
        }
        Ok(out)
    }

    /// Removes one item for good. Reads the item and its kept copy again first; when either is
    /// not as recorded the item is held instead (unless `last_copy_ok`, from "Delete now").
    /// Gives the bytes freed: a file that keeps another name frees nothing until its last name
    /// goes (file 15 F7).
    pub(super) fn remove_one(
        &self,
        root: &Folder,
        bd: &mut BatchDir,
        n: u32,
        who: &Who,
        last_copy_ok: bool,
    ) -> Result<Result<i64, String>> {
        let s = bd.batch.items[&n].clone();
        let items = bd.items()?;
        let key = n.to_string().into_bytes();
        let look = Look {
            now: self.now(),
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: None,
        };
        let in_bin = match items.stat(&key) {
            Ok(st) if Some(st.ino) == s.bin_ino => st,
            _ => {
                let why = "it is not in the Safe Bin any more";
                self.hold(bd, n, why)?;
                return Ok(Err(why.into()));
            }
        };
        match verify::content(&items, &key, &in_bin, &look) {
            Ok(c) if hex::encode(&c.hash) == s.item.hash => {}
            _ if last_copy_ok => {}
            _ => {
                let why = "it changed while in the Safe Bin";
                self.hold(bd, n, why)?;
                return Ok(Err(why.into()));
            }
        }
        if !last_copy_ok && let Err(why) = self.check_keeper(root, &s, &items, &key) {
            self.hold(bd, n, &why)?;
            return Ok(Err(why));
        }
        // Read just before the removal: a file with another name outside the item frees no
        // space now (file 15 F7, ruling K Q2).
        let freed = bytes_freed(&items, &key).unwrap_or(s.item.bytes);
        bd.add(Line::Purging { n, at: self.now() })?;
        super::failpoint::hit("purge_announced");
        disk::remove_all(&items, &key).map_err(|e| anyhow!("cannot remove an item: {e}"))?;
        items.sync().ok();
        bd.add(Line::Purged {
            n,
            at: self.now(),
            by: who.key(),
        })?;
        Ok(Ok(freed))
    }

    /// Reads the kept copy of an item again and compares it with the item's own hash. For an
    /// item with no kept copy that holds nothing (what a merge left), checks instead that each
    /// empty file in it still has its empty twin (`twins_at`). `items` and `key` are where the
    /// item is in the Safe Bin.
    pub fn check_keeper(
        &self,
        root: &Folder,
        s: &ItemState,
        items: &Folder,
        key: &[u8],
    ) -> Result<(), String> {
        let Some(keeper) = s.item.keeper_bytes() else {
            // An empty folder a merge left holds nothing, so no copy of it is needed. (Its own
            // content was read again and found unchanged before this is asked.) Only an item
            // with no kept copy written at all: a kept copy that cannot be read is held.
            // Ruling 2a-1: only a folder a merge left, with the place of its twins written.
            // Anything else with no kept copy is held as the only copy.
            if s.item.keeper.is_none()
                && s.item.is_folder()
                && s.item.twins_at.is_some()
                && holds_nothing(s)
            {
                return empty_twins_there(root, s, items, key);
            }
            return Err("it is the only copy".into());
        };
        let look = Look {
            now: self.now(),
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: None,
        };
        let found = verify::find(root, &keeper)
            .map_err(|_| format!("its kept copy, {}, is gone", lossy(&keeper)))?;
        let want = if s.item.is_folder() {
            Kind::Folder
        } else {
            Kind::File
        };
        if found.stat.kind != want {
            return Err(format!("its kept copy, {}, was replaced", lossy(&keeper)));
        }
        match verify::content(&found.parent, &found.name, &found.stat, &look) {
            Ok(c) if hex::encode(&c.hash) == s.item.hash => Ok(()),
            Ok(_) => Err(format!("its kept copy, {}, has changed", lossy(&keeper))),
            Err(why) => Err(format!(
                "its kept copy, {}, cannot be checked: {why}",
                lossy(&keeper)
            )),
        }
    }

    /// What "Delete now" will ask the owner to type, and the warning to show.
    pub fn delete_words(&self, batch: &str, n: u32) -> Result<(String, String)> {
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let Some(bin) = self.bin(&root, false)? else {
            return refuse("That item is not in the Safe Bin.");
        };
        let Some(bd) = BatchDir::open(&bin, batch)? else {
            return refuse("That item is not in the Safe Bin.");
        };
        let Some(s) = bd.batch.items.get(&n) else {
            return refuse("That item is not in the Safe Bin.");
        };
        if s.state != State::Moved {
            return refuse("That item is not in the Safe Bin.");
        }
        let path = lossy(&s.item.path_bytes());
        // The item itself must still be what was moved: if it changed in the Safe Bin, what it
        // holds now may be nowhere else.
        let items = bd.items()?;
        let key = n.to_string().into_bytes();
        let look = Look {
            now: self.now(),
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: None,
        };
        let now_in_bin = items.stat(&key).ok().filter(|st| Some(st.ino) == s.bin_ino);
        let item_ok = now_in_bin
            .and_then(|st| verify::content(&items, &key, &st, &look).ok())
            .is_some_and(|c| hex::encode(&c.hash) == s.item.hash);
        let named = now_in_bin.is_some_and(|st| st.kind == Kind::File && st.nlink > 1);
        let keeper = if item_ok {
            self.check_keeper(&root, s, &items, &key)
        } else {
            Err("it changed while in the Safe Bin, so what it holds now may be nowhere else".into())
        };
        Ok(match keeper {
            Ok(()) if holds_nothing(s) && s.item.keeper.is_none() => (
                "delete for good".into(),
                format!(
                    "{path} will be removed for good. This cannot be undone. It holds nothing: only empty folders and empty files."
                ),
            ),
            Ok(()) if named => (
                "delete for good".into(),
                format!(
                    "{path} will be removed for good. This cannot be undone. It is a second name: the same file stays under another name, so no space is freed."
                ),
            ),
            Ok(()) => (
                "delete for good".into(),
                format!(
                    "{path} will be removed for good. This cannot be undone. Its kept copy was checked and is fine."
                ),
            ),
            Err(why) => (
                "delete the last copy".into(),
                format!(
                    "This is the last copy: {why}. {path} will be removed for good. This cannot be undone."
                ),
            ),
        })
    }

    /// Only the owner may delete for good; anyone else is refused, and History says so.
    fn only_owner_deletes(&self, who: &Who, batch: &str, n: u32) -> Result<()> {
        if !who.is_owner() {
            let name = who.name(self.owner());
            self.log(
                self.healthy_db().as_ref(),
                &name,
                "refused",
                batch,
                &format!(
                    "{name} could not delete for good: only {} can.",
                    self.owner()
                ),
                json!({"n": n}),
            )?;
            return Err(Refusal::not_allowed(format!(
                "Only {} can delete for good. {}",
                self.owner(),
                self.ask_owner()
            ))
            .into());
        }
        Ok(())
    }

    /// "Delete now": the owner only, with the words from `delete_words` typed exactly.
    pub fn delete_now(&self, who: &Who, batch: &str, n: u32, typed: &str) -> Result<String> {
        // Someone else is refused (and it is written down) without waiting for the lock.
        self.only_owner_deletes(who, batch, n)?;
        let lock = self.lock()?;
        self.delete_now_locked(&lock, who, batch, n, typed)
    }

    /// As `delete_now`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn delete_now_locked(
        &self,
        _lock: &Lock,
        who: &Who,
        batch: &str,
        n: u32,
        typed: &str,
    ) -> Result<String> {
        self.only_owner_deletes(who, batch, n)?;
        // The words are worked out again under the lock, so a kept copy that went in the
        // meantime is noticed: then only "delete the last copy" goes on.
        let (words, warning) = self.delete_words(batch, n)?;
        if typed.trim() != words {
            return refuse(format!("{warning} To go on, type \"{words}\"."));
        }
        let conn = self.healthy_db();
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        if root.is_read_only().unwrap_or(true) {
            return refuse("The root folder is mounted read-only, so nothing can be removed now.");
        }
        let bin = self
            .bin(&root, false)?
            .ok_or_else(|| anyhow!("the Safe Bin is gone"))?;
        let mut bd = BatchDir::open(&bin, batch)?.ok_or_else(|| anyhow!("the batch is gone"))?;
        let s = bd
            .batch
            .items
            .get(&n)
            .cloned()
            .ok_or_else(|| anyhow!("the item is gone"))?;
        if s.state != State::Moved {
            return refuse("That item is not in the Safe Bin.");
        }
        let path = lossy(&s.item.path_bytes());
        let last = words == "delete the last copy";
        let freed = match self.remove_one(&root, &mut bd, n, who, last)? {
            Ok(freed) => freed,
            Err(why) => return refuse(format!("{path} stays in the Safe Bin: {why}.")),
        };
        let text = format!(
            "{} deleted {path} for good{}.",
            self.owner(),
            if last { " (it was the last copy)" } else { "" }
        );
        self.log(
            conn.as_ref(),
            &who.name(self.owner()),
            "purged",
            batch,
            &text,
            json!({"n": n, "path": path, "bytes": freed, "last_copy": last}),
        )?;
        if let Some(conn) = &conn {
            mirror::write(conn, &bd.batch)?;
        }
        Ok(text)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PurgeOutcome {
    pub announced: i64,
    pub purged: i64,
    pub held: i64,
    pub bytes: i64,
}

/// The bytes removing `name` (a file or a whole folder) frees: each file once, and only a file
/// whose every name is inside what goes. Names are counted by device and inode.
fn bytes_freed(dir: &Folder, name: &[u8]) -> Result<i64, rustix::io::Errno> {
    let st = dir.stat(name)?;
    match st.kind {
        Kind::File => return Ok(if st.nlink > 1 { 0 } else { st.size }),
        Kind::Folder => {}
        _ => return Ok(0),
    }
    // (names inside, link count, size) by (device, inode).
    let mut files: std::collections::HashMap<(i64, i64), (i64, i64, i64)> = Default::default();
    let mut todo = vec![dir.open(name)?];
    while let Some(at) = todo.pop() {
        for n in at.names()? {
            let st = at.stat(&n)?;
            match st.kind {
                Kind::File => {
                    files
                        .entry((st.dev, st.ino))
                        .or_insert((0, st.nlink, st.size))
                        .0 += 1;
                }
                Kind::Folder => todo.push(at.open(&n)?),
                _ => {}
            }
        }
    }
    Ok(files
        .values()
        .filter(|(inside, nlink, _)| nlink <= inside)
        .map(|f| f.2)
        .sum())
}

/// For a folder a merge left with empty files in it: each still has its empty twin in the
/// folder that stays (followed through renames), by the rule that chose the folder. Otherwise
/// that empty file is the last of its name, and the folder is held.
fn empty_twins_there(
    root: &Folder,
    s: &ItemState,
    items: &Folder,
    key: &[u8],
) -> Result<(), String> {
    let Some(at) = &s.item.twins_at else {
        return Err("it is the only copy".into());
    };
    let Ok(at) = hex::decode(at) else {
        return Err(
            "the place of its empty files' twins is written wrongly in the Safe Bin".into(),
        );
    };
    let mut below = Vec::new();
    match super::leftovers::leftovers(root, items, key, &s.item.path_bytes(), &at, &[], &mut below)
    {
        Ok(0) => Ok(()),
        Ok(_) => Err(format!(
            "an empty file in it has no empty twin in {} any more, so it is the last of its name",
            lossy(&at)
        )),
        Err(e) => Err(format!("its empty files cannot be checked ({e})")),
    }
}
