//! At start-up: what a stop left half done in the Safe Bin is finished or undone from the
//! manifests, and the index copy of the Safe Bin is made again from them.

use super::back::{BatchDir, batch_problems, batches_and_unread, purge_date};
use super::disk::Folder;
use super::manifest::{self, ItemState, Line, State};
use super::spot::{Place, Spot};
use super::verify::{self, Look};
use super::{Engine, Lock, Who, count, lossy, mirror, size_words};
use crate::db;
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use rustix::io::Errno;
use serde_json::json;
use std::collections::BTreeMap;

/// Said when a folder's removal was stopped and what is left of it cannot be read.
pub(crate) const NOT_CHECKED: &str =
    "its removal was stopped, so a part of it may be gone, and it cannot be checked now";
/// Why an item is held that is not what was moved there.
pub(crate) const CHANGED: &str = "it changed while in the Safe Bin";
/// Before the reason why the rest of a folder stays, for the owner to look at.
pub(crate) const PART_GONE: &str = "a part of it may be gone: its removal was stopped, and now ";

/// Why an item stays whose removal was begun before the clock jumped (`purge::clock_waits`).
pub(crate) const CLOCK_WAITS: &str =
    "the clock of the server jumped, so nothing goes for good for some days";

/// The setting that names what could not be finished, for the Safe Bin page and the doctor: a
/// batch, a file job ("job <id>") or the whole Safe Bin (""), and the words.
const WAITS: &str = "bin_waits";

/// What could not be finished and is tried again later (`Engine::waits`).
pub fn waiting(conn: &Connection) -> Result<BTreeMap<String, String>> {
    Ok(crate::db::setting(conn, WAITS)?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

/// Writes down that `what` waits, with the words, or (None) that it does not wait any more. One
/// statement: the round and the start write here at the same time, and neither loses the
/// other's.
pub(super) fn note_waits(conn: &Connection, what: &str, words: Option<&str>) -> Result<()> {
    if waiting(conn)?.get(what).map(String::as_str) == words {
        return Ok(());
    }
    // A key with null is taken out by json_patch.
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,json_patch('{}',json_object(?2,?3)))
         ON CONFLICT(key) DO UPDATE SET
           value=json_patch(CASE WHEN json_valid(value) THEN value ELSE '{}' END,json_object(?2,?3))",
        rusqlite::params![WAITS, what, words],
    )?;
    Ok(())
}

/// Before all of them are gone through again: takes out what waits of the file jobs and merges
/// (`jobs`), or of the Safe Bin and its batches.
pub(super) fn forget_waits(conn: &Connection, jobs: bool) -> Result<()> {
    for what in waiting(conn)?.into_keys() {
        if (what.starts_with("job ") || what.starts_with("merge ")) == jobs {
            note_waits(conn, &what, None)?;
        }
    }
    Ok(())
}

/// In the log of a start when History took no line.
const NOT_WRITTEN: &str =
    "A line of History about the Safe Bin could not be written; it is tried again later";

/// The setting with the ids (a JSON list) of the batches that cannot be read and whose things were
/// written down as not saved (`doubt_unread`).
const UNREAD_NOTED: &str = "unread_batches_noted";

/// Whether a put back in this batch was begun and is not settled.
pub(super) fn putting_back(bd: &BatchDir) -> bool {
    let mut items = bd.batch.items.values();
    items.any(|s| s.state == State::PuttingBack)
}

/// The batches `unread` cannot be read, so nobody can finish a put back that was left open in
/// one. The index knows what they held: a thing that it has in the Safe Bin still, and that stands
/// at its place all the same, was put back, and nobody knows whether its name was saved. It is
/// written down as not saved, so it is no kept copy. Without the index nothing goes in any case.
/// This is done once for a batch (`UNREAD_NOTED`): nothing is put back from one that cannot be
/// read, so noted anew at each start the doubt would never end (`unsaved` ends it when the machine
/// started again).
fn doubt_unread(root: &Folder, conn: Option<&Connection>, unread: &[String]) -> Result<()> {
    let Some(conn) = conn else {
        return Ok(());
    };
    let was: Vec<String> = db::setting(conn, UNREAD_NOTED)?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // One that can be read again is forgotten here.
    let mut noted: Vec<&String> = unread.iter().filter(|id| was.contains(id)).collect();
    for id in unread.iter().filter(|id| !was.contains(id)) {
        if doubt_batch(root, conn, id)? {
            noted.push(id);
        }
    }
    if noted.len() != was.len() || noted.iter().any(|id| !was.contains(id)) {
        let text = serde_json::to_string(&noted)?;
        if let Err(e) = db::set_setting(conn, UNREAD_NOTED, &text) {
            tracing::warn!(problem = %format!("{e:#}"), "the batches that cannot be read are looked at again");
        }
    }
    Ok(())
}

/// Notes the things of the batch `id` that stand at their places. False when one could not be
/// looked at or not be written down: then the batch is looked at again.
fn doubt_batch(root: &Folder, conn: &Connection, id: &str) -> Result<bool> {
    let things: Vec<(Vec<u8>, Option<Vec<u8>>, i64)> = conn
        .prepare(&format!(
            "SELECT path,put_back_to,ino FROM bin_items WHERE batch=?1 AND state IN ('{}','{}')",
            State::Moved.word(),
            State::PuttingBack.word()
        ))?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut all = true;
    for (path, to, ino) in things {
        for at in std::iter::once(path).chain(to) {
            let f = match verify::find(root, &at) {
                Ok(f) => f,
                Err(e) => {
                    all &= matches!(e, Errno::NOENT | Errno::NOTDIR | Errno::LOOP);
                    continue;
                }
            };
            let archive = Place::Archive;
            let known = super::unsaved::is(conn, &archive, &f.parent, &at, &f.stat);
            if f.stat.ino == ino
                && !matches!(known, Ok(true))
                && let Err(e) = super::unsaved::note_unsure(conn, &archive, &f.parent, &at, &f.stat)
            {
                // It waits in memory, and nothing goes until it is written.
                all = false;
                tracing::warn!(problem = %format!("{e:#}"), "a thing of a batch that cannot be read could not be written down");
            }
        }
    }
    Ok(all)
}

impl Engine {
    /// When the index copy says something the manifest does not, the manifest wins, the
    /// difference goes to History, and the item is held for the owner.
    pub(super) fn settle_records(&self, conn: &Connection, bd: &mut BatchDir) -> Result<()> {
        for (n, what) in mirror::disagreements(conn, &bd.batch)? {
            let path = lossy(&bd.batch.items[&n].item.path_bytes());
            // The item is held in any case: that says it too.
            let said = self.log(
                Some(conn),
                "TidyDrive",
                "records",
                &bd.batch.id,
                &format!("The index and the manifest disagreed about {what} of {path}. The manifest was followed."),
                json!({"n": n}),
            );
            if let Err(e) = said {
                tracing::error!(batch = bd.batch.id, problem = %format!("{e:#}"), "a line of History was not written");
            }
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

    /// Finishes every put back that was left open, before anything goes because of a kept copy:
    /// that copy can be the very thing put back, not saved on the disk, and only the program that
    /// put it back knew (the command line has a memory of its own). After this it is saved,
    /// written down as not saved, or known to this program as such (`unsaved`).
    pub(super) fn settle_put_backs(
        &self,
        root: &Folder,
        bin: &Folder,
        conn: Option<&Connection>,
    ) -> Result<()> {
        let (all, unread) = batches_and_unread(bin)?;
        doubt_unread(root, conn, &unread)?;
        for mut bd in all {
            if !putting_back(&bd) {
                continue;
            }
            let mut done = self.finish_batch(root, &mut bd, conn).map(|said| {
                for line in said {
                    tracing::warn!(batch = bd.batch.id, "{line}");
                }
            });
            let doubted = match done {
                Err(_) => self.puts_in_doubt(root, &bd, conn),
                Ok(()) => Ok(()),
            };
            if let Some(conn) = conn {
                done = done.and(mirror::write(conn, &bd.batch));
            }
            self.batch_waits(conn, &mut bd, done);
            // Nobody can say what stands there: nothing goes now because of a kept copy.
            doubted?;
        }
        Ok(())
    }

    /// The put backs of a batch that could not be finished: what stands at their places may not
    /// be saved on the disk, so it is no kept copy that lets another thing go.
    /// Err when such a place cannot be read now, so that it could not be doubted.
    fn puts_in_doubt(&self, root: &Folder, bd: &BatchDir, conn: Option<&Connection>) -> Result<()> {
        let mut out = Ok(());
        use super::unsaved;
        let open = bd.batch.items.values();
        for s in open.filter(|s| s.state == State::PuttingBack) {
            let to = s.put_back_to.as_ref().and_then(|t| hex::decode(t).ok());
            for to in s.putting_to.iter().chain(&to) {
                let f = match verify::find(root, to) {
                    Ok(f) => f,
                    // Not there, or a place that no path can lead to any more.
                    Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::INVAL) => continue,
                    Err(e) => {
                        out = Err(anyhow!(
                            "{} was being put back and cannot be read now ({e})",
                            lossy(to)
                        ));
                        continue;
                    }
                };
                let known = conn.is_some_and(|c| {
                    unsaved::is(c, &Place::Archive, &f.parent, to, &f.stat).unwrap_or(false)
                });
                if !known {
                    unsaved::note_later(&Place::Archive, &f.parent, to, &f.stat);
                }
            }
        }
        out
    }

    /// As `waits` for one batch that was gone through. One that waited since before has its index
    /// copy settled and written again first: only then it does not wait any more.
    pub(super) fn batch_waits(
        &self,
        conn: Option<&Connection>,
        bd: &mut BatchDir,
        mut done: Result<()>,
    ) {
        if let Some(conn) = conn
            && done.is_ok()
        {
            done = waiting(conn).and_then(|all| match all.contains_key(&bd.batch.id) {
                true => self.settle_records(conn, bd),
                false => Ok(()),
            });
        }
        self.waits(conn, &bd.batch.id, done.as_ref().err());
        if done.is_ok() {
            self.batch_done(&bd.batch.id);
        }
    }

    /// One batch was gone through to its end: what waits for that may go on.
    fn batch_done(&self, batch: &str) {
        let mut all = self.batches_done.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(batch.to_string());
    }

    /// Something of the Safe Bin could not be finished (`e`), or was (None): said in the log, on
    /// the Safe Bin page and by the doctor. `what`: a batch, or "" for the whole Safe Bin. Its
    /// things stay where they are, and it is tried again later. Gives the words.
    pub(super) fn waits(
        &self,
        conn: Option<&Connection>,
        what: &str,
        e: Option<&anyhow::Error>,
    ) -> Option<String> {
        let words = e.map(|e| {
            let name = match what {
                "" => "The Safe Bin".to_string(),
                id => format!("Batch {id} of the Safe Bin"),
            };
            format!("{name} cannot be finished now: {e:#}. Its things stay where they are, and it is tried again later.")
        });
        if let Some(words) = &words {
            tracing::error!(batch = what, "{words}");
        }
        if let Some(conn) = conn
            && let Err(e) = note_waits(conn, what, words.as_deref())
        {
            tracing::error!(batch = what, problem = %format!("{e:#}"), "it was not written down that a batch waits");
        }
        words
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
        let mut open: Vec<ItemState> = bd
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
        // What was being put back first: it can be the kept copy of a removal that was cut.
        open.sort_by_key(|s| s.state != State::PuttingBack);
        for s in open {
            let n = s.item.n;
            let key = n.to_string().into_bytes();
            let path = s.item.path_bytes();
            let shown = lossy(&path);
            let in_bin = match items.as_ref().map(|f| f.stat(&key)) {
                None | Some(Err(Errno::NOENT)) => None,
                Some(Ok(st)) => Some(st),
                Some(Err(e)) => {
                    // Nobody can say where it is: what stands at its place is no kept copy.
                    if s.state == State::PuttingBack
                        && let Some(to) = s.put_back_to.as_ref().and_then(|t| hex::decode(t).ok())
                        && let Ok(f) = verify::find(root, &to)
                    {
                        super::unsaved::note_found_later(
                            &Place::Archive,
                            &f.parent,
                            &to,
                            &f.stat,
                            false,
                        );
                    }
                    said.push(format!("{shown} cannot be looked at in the Safe Bin now ({e}); it is left as it is, and looked at again later."));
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
                            ctime: None,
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
                            ctime: None,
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
                        continue;
                    }
                    let mut there = None;
                    let mut unread = None;
                    let moved = s.putting_to.clone().filter(|m| *m != to);
                    for at in moved.into_iter().chain([to]) {
                        match verify::find(root, &at) {
                            Ok(f) if Some(f.stat.ino) == s.bin_ino => {
                                there = Some((at, f));
                                break;
                            }
                            // Not there, or a place that no path can lead to any more.
                            Ok(_)
                            | Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::INVAL) => {}
                            Err(e) => unread = Some(e),
                        }
                    }
                    if let (None, Some(e)) = (&there, unread) {
                        // Nobody can say where it is: it stays open, and is asked again.
                        said.push(format!("{shown} was being put back when the program stopped, and its place cannot be read now ({e}). It is looked at again later."));
                        continue;
                    }
                    if let Some((to, f)) = there {
                        use super::unsaved::Out;
                        let is = (f.stat.dev, f.stat.ino);
                        // Another content than the books say is not moved about at the start.
                        let same = s.item.is_folder()
                            || (f.stat.size, f.stat.mtime_ns) == (s.item.size, s.item.mtime_ns);
                        let (out, failed) = match &items {
                            Some(bin) if same => {
                                super::unsaved::out_again(bin, &key, &f.parent, &f.name, is)
                            }
                            _ => (Out::Unsaved, false),
                        };
                        if failed && out != Out::Unsaved {
                            let up = crate::shield::parent(&to);
                            super::unsaved::note_near_later(&Place::Archive, &f.parent, up);
                        }
                        if out == Out::InBin {
                            self.back_to_bin(bd, &s)?;
                            said.push(format!("{shown} was about to be put back when the program stopped; it is still in the Safe Bin."));
                            continue;
                        }
                        let saved = out == Out::Saved;
                        // Written down first. When that cannot be done, or the disk does not say
                        // where it is, it is asked again later.
                        let known = saved
                            || match conn.filter(|_| out == Out::Unsaved) {
                                Some(conn) => super::unsaved::note_found_back(
                                    conn,
                                    &Place::Archive,
                                    &f.parent,
                                    &to,
                                    &f.stat,
                                    failed,
                                )
                                .is_ok(),
                                None => {
                                    super::unsaved::note_found_later(
                                        &Place::Archive,
                                        &f.parent,
                                        &to,
                                        &f.stat,
                                        failed,
                                    );
                                    false
                                }
                            };
                        if !known {
                            said.push(format!("{shown} was put back when the program stopped, but it may not be saved on the disk. It is looked at again later. Check the disk, and keep any other copy of it."));
                            continue;
                        }
                        bd.add(Line::PutBack {
                            n,
                            at: self.now(),
                            to: hex::encode(&to),
                            by: "system".into(),
                            changed: false,
                            told: None,
                        })?;
                        let part = match s.lost_part() {
                            Some(manifest::Part::Gone) => {
                                " Only a part of it is back: its removal was begun before, and what was removed then is gone for good."
                            }
                            Some(manifest::Part::Maybe) => {
                                " Its removal was begun before, so a part of it may be gone for good."
                            }
                            None => "",
                        };
                        said.push(format!("{shown} had been put back when the program stopped; it is recorded as put back.{part}{}", if saved { "" } else { " But it may not be saved on the disk. Check the disk, and keep any other copy of it." }));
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
                    // Whether the removal had begun or not (a folder that is not whole any more),
                    // the kept copy is checked again before it is finished, and the item is held
                    // when that fails: what is left of a folder can be the last copy of it.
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
                        if Some(st.ino) == s.bin_ino && read.is_err() {
                            // That says nothing about what it holds: it is read again in a day.
                            self.back_to_bin(bd, &s)?;
                            let why = self.hold_stuck(bd, &s, false, NOT_CHECKED)?;
                            said.push(format!("{shown} stays in the Safe Bin: {why}."));
                            continue;
                        }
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
                        // Nothing goes in the wait after the clock jumped, also what was begun
                        // before it. It is in the books again, so that it can be put back
                        // meanwhile; the first round after the wait takes it.
                        if super::purge::clock_waits(conn, self.now()) {
                            self.back_to_bin(bd, &s)?;
                            let why = if whole {
                                format!("its removal was stopped, and {CLOCK_WAITS}")
                            } else {
                                let fewer = read.as_ref().is_ok_and(|c| c.files < s.item.files);
                                self.hold_stuck(bd, &s, fewer, CLOCK_WAITS)?
                            };
                            said.push(format!("{shown} stays in the Safe Bin: {why}."));
                            continue;
                        }
                        let kept = self.check_keeper(conn, root, &s, f, &key).and_then(|k| {
                            super::purge::keeper_as_read(root, k.as_ref())?;
                            Ok(k)
                        });
                        if let Err(why) = &kept {
                            if why.later && !whole {
                                // It stays a removal that was begun, and is finished later.
                                said.push(format!("{shown}: its removal was stopped, and now {why}. What is left of it stays in the Safe Bin, and it is tried again later."));
                                continue;
                            }
                            self.back_to_bin(bd, &s)?;
                            if why.later {
                                // That says nothing about the item: the next round takes it.
                                said.push(format!("{shown} stays in the Safe Bin: its removal was stopped, and now {why}. It is tried again later."));
                                continue;
                            }
                            let why = if whole {
                                format!("its removal was stopped, and now {why}")
                            } else {
                                format!("{PART_GONE}{why}")
                            };
                            bd.add(Line::Held {
                                n,
                                at: self.now(),
                                why: why.clone(),
                            })?;
                            said.push(format!("{shown} stays in the Safe Bin: {why}."));
                            continue;
                        }
                        let kept = kept.ok().flatten();
                        // What was added or changed since may be nowhere else.
                        if !whole {
                            let why = match self.is_part(root, f, &key, kept.as_ref()) {
                                Ok(true) => None,
                                Ok(false) => {
                                    self.back_to_bin(bd, &s)?;
                                    bd.add(Line::Held {
                                        n,
                                        at: self.now(),
                                        why: CHANGED.into(),
                                    })?;
                                    Some(CHANGED.to_string())
                                }
                                Err(why) => {
                                    self.back_to_bin(bd, &s)?;
                                    Some(self.hold_stuck(bd, &s, false, &why)?)
                                }
                            };
                            if let Some(why) = why {
                                said.push(format!("{shown} stays in the Safe Bin: {why}."));
                                continue;
                            }
                            // The last look before the removal: comparing the two can have taken hours.
                            if let Err(why) = super::purge::keeper_as_read(root, kept.as_ref()) {
                                said.push(format!("{shown}: its removal was stopped, and now {why}. What is left of it stays in the Safe Bin, and it is tried again later."));
                                continue;
                            }
                        }
                        if let Err(why) = self.take_out(bd, f, n, (&Who::System, None), !whole)? {
                            said.push(format!(
                                "{shown} stays in the Safe Bin: {why}. It is tried again in a day."
                            ));
                            continue;
                        }
                    } else {
                        bd.add(Line::Purged {
                            n,
                            at: self.now(),
                            by: "system".into(),
                            not_found: false,
                            told: None,
                        })?;
                    }
                    said.push(format!("{shown} was being removed for good when the program stopped; that was finished."));
                }
                _ => {}
            }
        }
        for line in &said {
            // What was finished is finished: a History that takes no line stops nothing here.
            let id = &bd.batch.id;
            if let Err(e) = self.log(conn, "TidyDrive", "recovered", id, line, json!({})) {
                tracing::error!(batch = id, line, problem = %format!("{e:#}"), "a line of History was not written");
            }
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
            match self.log(conn, "TidyDrive", "moved", &bd.batch.id, &text, detail) {
                Ok(()) => {
                    said.push(text);
                    bd.add(Line::Closed { at: self.now() }).ok();
                }
                // Not closed, so the next look at this batch writes the line.
                Err(e) => said.push(format!("{NOT_WRITTEN}: {e:#}")),
            }
        }
        Ok(said)
    }

    /// At start-up: finishes what a stop left half done, makes the index copy of the Safe Bin
    /// again from the manifests, and checks History. Returns plain sentences for the owner.
    pub fn recover(&self) -> Result<Vec<String>> {
        let lock = self.lock()?;
        let mut said = Vec::new();
        // First, so that nothing is held for a doubt that is over.
        if let Some(conn) = self.healthy_db()
            && let Err(e) = super::unsaved::at_start(&conn)
        {
            said.push(format!(
                "What may not be saved on the disk stays noted, it could not be looked at: {e:#}"
            ));
        }
        let conn = self.healthy_db();
        if let Some(conn) = &conn
            && let Err(e) = forget_waits(conn, false)
        {
            said.push(format!("What waits could not be written down: {e:#}"));
        }
        let done = self.recover_locked(&lock);
        self.waits(conn.as_ref(), "", done.as_ref().err());
        said.extend(done?);
        Ok(said)
    }

    /// As `recover`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn recover_locked(&self, _lock: &Lock) -> Result<Vec<String>> {
        let conn = self.healthy_db();
        let mut said = Vec::new();
        if conn.is_none() {
            said.push("The index is damaged: nothing can be moved until it is made again. Put back still works.".to_string());
        }
        match self.history.check_and_restore(conn.as_ref()) {
            Ok(check) => said.extend(check.problems),
            Err(e) => said.push(format!("History could not be checked: {e:#}")),
        }
        if let Some(conn) = &conn {
            conn.execute(
                "UPDATE cleanup_plans SET state='stopped' WHERE state='running'",
                [],
            )?;
        }
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let writable = !root.is_read_only().unwrap_or(true);
        if let Some(bin) = self.bin(&root, false)? {
            for (id, words) in batch_problems(&bin) {
                if let Some(conn) = &conn {
                    note_waits(conn, &id, Some(&words))?;
                }
                said.push(words);
            }
            let (mut all, unread) = batches_and_unread(&bin)?;
            // Each removal asks for this again first (`settle_put_backs`), so nothing goes when it
            // could not be noted now, and the other batches are gone through all the same.
            if let Err(e) = doubt_unread(&root, conn.as_ref(), &unread) {
                said.push(format!(
                    "What cannot be read in the Safe Bin could not be noted: {e:#}"
                ));
            }
            // First what was being put back: it can be the kept copy of a removal that was cut.
            all.sort_by_key(|bd| !putting_back(bd));
            // The lines of History, read once and only when an item asks for them.
            let mut lines = None;
            for mut bd in all {
                // One batch that cannot be finished never stops the others, or the program.
                let mut done = Ok(());
                if writable {
                    match self.finish_batch(&root, &mut bd, conn.as_ref()) {
                        Ok(lines) => said.extend(lines),
                        Err(e) => {
                            // Each round and Delete now ask again (`settle_put_backs`).
                            if let Err(e) = self.puts_in_doubt(&root, &bd, conn.as_ref()) {
                                said.push(format!("{e:#}."));
                            }
                            done = Err(e);
                        }
                    }
                }
                if bd.batch.bad_lines > 0 {
                    said.push(format!(
                        "The manifest of batch {} has {} that cannot be read.",
                        bd.batch.id,
                        count(bd.batch.bad_lines as i64, "line", "lines")
                    ));
                }
                // The manifest keeps what it owes: the next look or start tells it.
                match self.tell_untold(&mut lines, &bd.batch, conn.as_ref()) {
                    Ok(told) => said.extend(told),
                    Err(e) => said.push(format!("{NOT_WRITTEN}: {e:#}")),
                }
                if let Some(conn) = &conn {
                    // The pages, and what counts the copies, still get the batch as it is.
                    let kept = self
                        .settle_records(conn, &mut bd)
                        .or_else(|e| mirror::write(conn, &bd.batch).and(Err(e)));
                    done = done.and(kept);
                }
                said.extend(self.waits(conn.as_ref(), &bd.batch.id, done.as_ref().err()));
                if writable && done.is_ok() {
                    self.batch_done(&bd.batch.id);
                }
            }
        }
        if writable {
            // What cannot be settled now is only a part-file: never a reason not to start.
            match self.settle_copies_back(&root, conn.as_ref()) {
                Ok(lines) => said.extend(lines),
                Err(e) => said.push(format!(
                    "What a cut copy back from a restore point left is looked at again later: {e:#}"
                )),
            }
        }
        Ok(said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The round and the start write at the same time: neither loses what the other wrote.
    #[test]
    fn two_writers_keep_each_others_notes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let conn = crate::db::create(&path).unwrap();
        std::thread::scope(|s| {
            for who in ["job", "batch"] {
                let path = &path;
                s.spawn(move || {
                    let conn = crate::db::open(path).unwrap();
                    for n in 0..300 {
                        note_waits(&conn, &format!("{who} {n}"), Some("it \"waits\"")).unwrap();
                    }
                });
            }
        });
        let all = waiting(&conn).unwrap();
        assert_eq!(all.len(), 600);
        assert_eq!(all["job 7"], "it \"waits\"");
        note_waits(&conn, "", Some("all")).unwrap();
        forget_waits(&conn, false).unwrap();
        assert_eq!(waiting(&conn).unwrap().len(), 300, "the jobs stay");
        forget_waits(&conn, true).unwrap();
        assert!(waiting(&conn).unwrap().is_empty());
    }
}
