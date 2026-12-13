//! At start-up: what a stop left half done in the Safe Bin is finished or undone from the
//! manifests, and the index copy of the Safe Bin is made again from them.

use super::back::{BatchDir, all_batches, batch_problems, purge_date};
use super::disk::{self, Folder};
use super::manifest::{self, ItemState, Line, State};
use super::spot::{Place, Spot};
use super::verify::{self, Look};
use super::{Engine, Lock, count, lossy, mirror, size_words};
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use rustix::io::Errno;
use serde_json::json;

impl Engine {
    /// When the index copy says something the manifest does not, the manifest wins, the
    /// difference goes to History, and the item is held for the owner.
    pub(super) fn settle_records(&self, conn: &Connection, bd: &mut BatchDir) -> Result<()> {
        for (n, what) in mirror::disagreements(conn, &bd.batch)? {
            let path = lossy(&bd.batch.items[&n].item.path_bytes());
            self.log(
                Some(conn),
                "TidyDrive",
                "records",
                &bd.batch.id,
                &format!("The index and the manifest disagreed about {what} of {path}. The manifest was followed."),
                json!({"n": n}),
            )?;
            if bd.batch.items[&n].held.is_none() {
                bd.add(Line::Held {
                    n,
                    at: self.now(),
                    why: format!("the records disagreed about {what}"),
                })?;
            }
        }
        mirror::write(conn, &bd.batch)
    }

    /// Finishes or undoes what a stop left half done in one batch, from what is on the disk.
    pub(crate) fn finish_batch(
        &self,
        root: &Folder,
        bd: &mut BatchDir,
        conn: Option<&Connection>,
    ) -> Result<Vec<String>> {
        let mut said = Vec::new();
        let items = match bd.dir.open(manifest::ITEMS) {
            Ok(f) => Some(f),
            Err(Errno::NOENT) => None,
            Err(e) => return Err(anyhow!("cannot open the items of a batch: {e}")),
        };
        let open: Vec<ItemState> = bd
            .batch
            .items
            .values()
            .filter(|s| {
                matches!(
                    s.state,
                    State::Moving | State::PuttingBack | State::Purging | State::Planned
                )
            })
            .cloned()
            .collect();
        for s in open {
            let n = s.item.n;
            let key = n.to_string().into_bytes();
            let path = s.item.path_bytes();
            let shown = lossy(&path);
            let in_bin = match items.as_ref().map(|f| f.stat(&key)) {
                None | Some(Err(Errno::NOENT)) => None,
                Some(Ok(st)) => Some(st),
                Some(Err(e)) => {
                    said.push(format!("{shown} cannot be looked at in the Safe Bin now ({e}); it is left as it is until the next start."));
                    continue;
                }
            };
            match s.state {
                State::Planned => {
                    // The clean-up stopped before this one was begun (the lock is held, so
                    // no clean-up is running now).
                    bd.add(Line::NotMoved {
                        n,
                        at: self.now(),
                        why: "the clean-up stopped before it".into(),
                    })?;
                }
                State::Moving => {
                    let at_old = verify::find(root, &path).ok().map(|f| f.stat);
                    if in_bin.is_some_and(|st| st.ino == s.item.ino) {
                        let at = s.moving_at.unwrap_or(self.now());
                        bd.add(Line::Moved {
                            n,
                            at,
                            ino: s.item.ino,
                            purge_after: purge_date(at, s.item.retention_days),
                        })?;
                        said.push(format!("{shown} had been moved to the Safe Bin when the program stopped; it is recorded as moved."));
                    } else if let Some(st) = in_bin {
                        // Something else was renamed in (swapped in at the last moment): it is
                        // recorded as in the Safe Bin, held for the owner to look at.
                        let at = s.moving_at.unwrap_or(self.now());
                        bd.add(Line::Moved {
                            n,
                            at,
                            ino: st.ino,
                            purge_after: None,
                        })?;
                        let why = "after a restart something other than what was planned was found in its place in the Safe Bin";
                        bd.add(Line::Held {
                            n,
                            at: self.now(),
                            why: why.into(),
                        })?;
                        said.push(format!("{shown}: {why}. {} should look.", self.owner()));
                    } else if at_old.is_some_and(|st| st.ino == s.item.ino) {
                        bd.add(Line::NotMoved {
                            n,
                            at: self.now(),
                            why: "the program stopped before the move".into(),
                        })?;
                        said.push(format!("{shown} was about to be moved when the program stopped; it is still in its place."));
                    } else {
                        bd.add(Line::NotMoved {
                            n,
                            at: self.now(),
                            why: "not found after a restart".into(),
                        })?;
                        let why =
                            "after a restart it was found neither in its place nor in the Safe Bin";
                        bd.add(Line::Held {
                            n,
                            at: self.now(),
                            why: why.into(),
                        })?;
                        said.push(format!("{shown}: {why}. {} should look.", self.owner()));
                    }
                }
                State::PuttingBack => {
                    let to = s
                        .put_back_to
                        .as_ref()
                        .and_then(|t| hex::decode(t).ok())
                        .unwrap_or_default();
                    if in_bin.is_some_and(|st| Some(st.ino) == s.bin_ino) {
                        self.back_to_bin(bd, &s)?;
                        said.push(format!("{shown} was about to be put back when the program stopped; it is still in the Safe Bin."));
                    } else if verify::find(root, &to)
                        .ok()
                        .is_some_and(|f| Some(f.stat.ino) == s.bin_ino)
                    {
                        bd.add(Line::PutBack {
                            n,
                            at: self.now(),
                            to: hex::encode(&to),
                            by: "system".into(),
                            changed: false,
                        })?;
                        said.push(format!("{shown} had been put back when the program stopped; it is recorded as put back."));
                    } else {
                        let why = "after a restart it was found neither in the Safe Bin nor at its old place";
                        self.back_to_bin(bd, &s)?;
                        bd.add(Line::Held {
                            n,
                            at: self.now(),
                            why: why.into(),
                        })?;
                        said.push(format!("{shown}: {why}. {} should look.", self.owner()));
                    }
                }
                State::Purging => {
                    // Still whole? Then the removal had not begun: check the kept copy again
                    // before finishing it, and hold the item when that fails.
                    if let (Some(f), Some(st)) = (&items, in_bin) {
                        let look = Look {
                            now: self.now(),
                            not_recent: false,
                            not_in_use: false,
                            shield: None,
                            dev: None,
                        };
                        let read = verify::content(f, &key, &st, &look);
                        let whole = read
                            .as_ref()
                            .is_ok_and(|c| hex::encode(&c.hash) == s.item.hash);
                        // Only a folder can be part removed; a file that cannot be read, has
                        // changed, or is another one, is held rather than removed unchecked.
                        let doubtful = Some(st.ino) != s.bin_ino
                            || read.is_err()
                            || (!whole && !s.item.is_folder());
                        if doubtful {
                            self.back_to_bin(bd, &s)?;
                            let why =
                                "its removal was stopped, and it cannot be checked now".to_string();
                            bd.add(Line::Held {
                                n,
                                at: self.now(),
                                why: why.clone(),
                            })?;
                            said.push(format!("{shown} stays in the Safe Bin: {why}."));
                            continue;
                        }
                        if whole && let Err(why) = self.check_keeper(root, &s, f, &key) {
                            self.back_to_bin(bd, &s)?;
                            let why = format!("its removal was stopped, and now {why}");
                            bd.add(Line::Held {
                                n,
                                at: self.now(),
                                why: why.clone(),
                            })?;
                            said.push(format!("{shown} stays in the Safe Bin: {why}."));
                            continue;
                        }
                    }
                    if let (Some(f), Some(_)) = (&items, in_bin) {
                        disk::remove_all(f, &key)
                            .map_err(|e| anyhow!("cannot finish removing an item: {e}"))?;
                        f.sync().ok();
                    }
                    bd.add(Line::Purged {
                        n,
                        at: self.now(),
                        by: "system".into(),
                    })?;
                    said.push(format!("{shown} was being removed for good when the program stopped; that was finished."));
                }
                _ => {}
            }
        }
        for line in &said {
            self.log(
                conn,
                "TidyDrive",
                "recovered",
                &bd.batch.id,
                line,
                json!({}),
            )?;
        }
        // The run wrote its own line before the stop that kept "closed" out of the manifest:
        // never a second line for one clean-up (safety NIT 3).
        let written = !bd.batch.closed
            && self
                .history
                .read_all()
                .map(|(lines, _)| {
                    lines
                        .iter()
                        .any(|l| l.kind == "moved" && l.batch == bd.batch.id)
                })
                .unwrap_or(false);
        if written {
            bd.add(Line::Closed { at: self.now() }).ok();
        } else if !bd.batch.closed {
            // The clean-up was cut off before its own History line: say what had moved.
            let moved: Vec<&ItemState> = bd
                .batch
                .items
                .values()
                .filter(|s| s.moved_at.is_some())
                .collect();
            let files: i64 = moved.iter().map(|s| s.item.files).sum();
            let bytes: i64 = moved.iter().map(|s| s.item.bytes).sum();
            let who = if bd.batch.by == "owner" {
                self.owner().to_string()
            } else {
                bd.batch.by.clone()
            };
            // What moved, in words: files and their size, or the things when they hold no
            // file (an empty folder).
            let what = if files > 0 || moved.is_empty() {
                format!("{} ({})", count(files, "file", "files"), size_words(bytes))
            } else {
                count(moved.len() as i64, "thing", "things")
            };
            // A run that was an Undo (`ops::undo`) says so, in Undo's words (T1b-2).
            let undo = conn.and_then(|c| {
                crate::safe::plan::load(c, &bd.batch.plan)
                    .ok()
                    .flatten()
                    .and_then(|(_, _, b)| b.undo_of.map(|of| (of, b.undo_what)))
            });
            // Planning AX 5: a cut Undo that moved only a part says so, and names only that part.
            let whole = moved.len() >= bd.batch.items.len();
            let text = match (&undo, moved.is_empty()) {
                (Some((_, w)), false) if !whole => format!(
                    "{who} undid {w} in part: {what} went to the Safe Bin before the program stopped, and Put back makes it again. What stayed can be undone again from that line."
                ),
                (Some((_, w)), false) => format!(
                    "{who} undid {w}: it is in the Safe Bin, until it is deleted by hand. Put back makes it again. The program stopped during it, and the start finished it."
                ),
                (Some((_, w)), true) => format!(
                    "The Undo of {w} by {who} stopped before anything was moved; it can be undone again."
                ),
                (None, true) => format!("A clean-up by {who} stopped before anything was moved."),
                (None, false) => format!(
                    "A clean-up by {who} was cut off before its end; {what} had been moved to the Safe Bin by then, and can be put back."
                ),
            };
            let mut detail = json!({
                "items": moved.iter().take(1000).map(|s| json!({
                    "n": s.item.n,
                    "path": lossy(&s.item.path_bytes()),
                    "from": hex::encode(s.item.path_bytes()),
                    "original_date": s.item.mtime_ns / 1_000_000_000,
                    "kept": s.item.keeper_bytes().map(|k| lossy(&k)),
                })).collect::<Vec<_>>(),
                "files": files,
                "bytes": bytes,
            });
            // The line it undoes counts as undone once something moved (`undone_map`).
            if let Some((of, _)) = undo {
                detail[if whole { "undo" } else { "undo_part" }] = json!(true);
                if !moved.is_empty() {
                    detail["of"] = json!(of);
                }
            }
            self.log(conn, "TidyDrive", "moved", &bd.batch.id, &text, detail)?;
            said.push(text);
            bd.add(Line::Closed { at: self.now() }).ok();
        }
        Ok(said)
    }

    /// At start-up: finishes what a stop left half done, makes the index copy of the Safe Bin
    /// again from the manifests, and checks History. Returns plain sentences for the owner.
    pub fn recover(&self) -> Result<Vec<String>> {
        let lock = self.lock()?;
        self.recover_locked(&lock)
    }

    /// As `recover`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn recover_locked(&self, _lock: &Lock) -> Result<Vec<String>> {
        let conn = self.healthy_db();
        let mut said = Vec::new();
        if conn.is_none() {
            said.push("The index is damaged: nothing can be moved until it is made again. Put back still works.".to_string());
        }
        let check = self.history.check_and_restore(conn.as_ref())?;
        said.extend(check.problems.iter().cloned());
        if let Some(conn) = &conn {
            conn.execute(
                "UPDATE cleanup_plans SET state='stopped' WHERE state='running'",
                [],
            )?;
        }
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let writable = !root.is_read_only().unwrap_or(true);
        if let Some(bin) = self.bin(&root, false)? {
            said.extend(batch_problems(&bin));
            for mut bd in all_batches(&bin)? {
                if writable {
                    said.extend(self.finish_batch(&root, &mut bd, conn.as_ref())?);
                }
                if bd.batch.bad_lines > 0 {
                    said.push(format!(
                        "The manifest of batch {} has {} that cannot be read.",
                        bd.batch.id,
                        count(bd.batch.bad_lines as i64, "line", "lines")
                    ));
                }
                if let Some(conn) = &conn {
                    self.settle_records(conn, &mut bd)?;
                }
            }
        }
        Ok(said)
    }
}
