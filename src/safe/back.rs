//! Putting back, finishing what a crash left half done, removing for good what is due, and
//! "Delete now". Everything here reads the manifests, so it works without the index.

use super::disk::{self, Folder, Kind};
use super::manifest::{self, Batch, ItemState, Line, State};
use super::verify::{self, DAY, Look};
use super::{Engine, Refusal, Who, count, date_words, lossy, mirror, refuse, size_words};
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use rustix::io::Errno;
use serde::Serialize;
use serde_json::json;

/// One batch folder of the Safe Bin, open, with its manifest read.
pub struct BatchDir {
    pub dir: Folder,
    pub batch: Batch,
}

impl BatchDir {
    pub fn open(bin: &Folder, id: &str) -> Result<Option<BatchDir>> {
        if !manifest::valid_batch_name(id.as_bytes()) {
            return Ok(None);
        }
        let dir = match bin.open(id.as_bytes()) {
            Ok(d) => d,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(anyhow!("cannot open a batch of the Safe Bin: {e}")),
        };
        let text = match disk::read_small(&dir, manifest::NAME) {
            Ok(t) => t,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(anyhow!("cannot read a manifest of the Safe Bin: {e}")),
        };
        let renames = match disk::read_small(bin, manifest::RENAMES) {
            Ok(t) => manifest::read_renames(&t),
            Err(_) => Vec::new(),
        };
        Ok(Batch::read(&text).map(|mut batch| {
            batch.follow_renames(&renames);
            BatchDir { dir, batch }
        }))
    }

    /// Adds a line to the manifest (on the disk before this returns) and to what we know.
    pub fn add(&mut self, line: Line) -> Result<()> {
        disk::append_line(&self.dir, manifest::NAME, &manifest::encode(&line))
            .map_err(|e| anyhow!("cannot write to the manifest: {e}"))?;
        self.batch.apply(&line);
        Ok(())
    }

    pub fn items(&self) -> Result<Folder> {
        self.dir
            .open(manifest::ITEMS)
            .map_err(|e| anyhow!("cannot open the items of a batch: {e}"))
    }
}

/// Every batch in the Safe Bin, oldest first.
pub fn all_batches(bin: &Folder) -> Result<Vec<BatchDir>> {
    let mut out = Vec::new();
    for name in bin
        .names()
        .map_err(|e| anyhow!("cannot read the Safe Bin: {e}"))?
    {
        let Ok(id) = std::str::from_utf8(&name) else {
            continue;
        };
        match BatchDir::open(bin, id) {
            Ok(Some(b)) => out.push(b),
            Ok(None) => {}
            // One batch that cannot be read must not stop the others; `batch_problems` says so.
            Err(e) => {
                tracing::error!(batch = id, problem = %e, "a batch of the Safe Bin cannot be read")
            }
        }
    }
    Ok(out)
}

/// Batches of the Safe Bin that cannot be read, in plain sentences.
pub fn batch_problems(bin: &Folder) -> Vec<String> {
    let mut out = Vec::new();
    for name in bin.names().unwrap_or_default() {
        let Ok(id) = std::str::from_utf8(&name) else {
            continue;
        };
        if let Err(e) = BatchDir::open(bin, id) {
            out.push(format!(
                "Batch {id} of the Safe Bin cannot be read: {e}. Its items stay where they are."
            ));
        }
    }
    out
}

pub fn purge_date(moved_at: i64, days: i64) -> Option<i64> {
    (days != manifest::NEVER).then(|| moved_at + days * DAY)
}

/// "photo (restored).jpg", then "photo (restored 2).jpg".
pub fn restored_name(name: &[u8], k: u32, folder: bool) -> Vec<u8> {
    if k == 0 {
        return name.to_vec();
    }
    let tag = if k == 1 {
        " (restored)".to_string()
    } else {
        format!(" (restored {k})")
    };
    let cut = if folder {
        None
    } else {
        name.iter().rposition(|b| *b == b'.').filter(|at| *at > 0)
    };
    let (stem, ext) = match cut {
        Some(at) => (&name[..at], &name[at..]),
        None => (name, &b""[..]),
    };
    let mut out = stem.to_vec();
    out.extend_from_slice(tag.as_bytes());
    out.extend_from_slice(ext);
    out
}

#[derive(Debug, Clone, Copy)]
pub enum Target<'a> {
    Batch(&'a str),
    Item(&'a str, u32),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Returned {
    pub n: u32,
    pub path: String,
    /// Where it is now, when its old name was taken.
    pub now_at: Option<String>,
    pub changed_in_bin: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PutBackOutcome {
    pub back: Vec<Returned>,
    pub files: i64,
    /// Plain sentences about items that did not come back.
    pub not_back: Vec<String>,
    pub text: String,
    /// "put back", "partly put back" or "in the Safe Bin".
    pub batch_state: String,
}

impl Engine {
    /// Puts back a whole batch or one item. Never replaces anything: when the old name is
    /// taken, the item comes back as "name (restored).ext".
    pub fn put_back(&self, who: &Who, target: Target) -> Result<PutBackOutcome> {
        let _lock = self.lock()?;
        let conn = self.healthy_db();
        let root = self.root()?;
        if root.is_read_only().unwrap_or(true) {
            return refuse("The root folder is mounted read-only, so nothing can be put back now.");
        }
        let Some(bin) = self.bin(&root, false)? else {
            return refuse("There is nothing in the Safe Bin.");
        };
        let id = match target {
            Target::Batch(id) | Target::Item(id, _) => id,
        };
        let Some(mut bd) = BatchDir::open(&bin, id)? else {
            return refuse("That batch is not in the Safe Bin.");
        };
        self.finish_batch(&root, &mut bd, conn.as_ref())?;
        if let Some(conn) = &conn {
            self.settle_records(conn, &mut bd)?;
        }
        let wanted: Vec<u32> = match target {
            Target::Batch(_) => bd.batch.items.keys().copied().collect(),
            Target::Item(_, n) => {
                if !bd.batch.items.contains_key(&n) {
                    return refuse("That item is not in this batch.");
                }
                vec![n]
            }
        };
        let who_name = who.name(self.owner());
        let mut out = PutBackOutcome::default();
        // Items of a batch outside the person's folders are counted, never named.
        let mut not_theirs: Vec<u32> = Vec::new();
        for n in wanted {
            let s = bd.batch.items[&n].clone();
            let path = s.item.path_bytes();
            let shown = lossy(&path);
            if !who.may_touch(&path) {
                not_theirs.push(n);
                continue;
            }
            match s.state {
                State::Purged => {
                    let msg = format!(
                        "{shown} was removed for good on {}; History has the line.",
                        date_words(s.purged_at.unwrap_or(0))
                    );
                    if matches!(target, Target::Item(..)) {
                        return refuse(msg);
                    }
                    out.not_back.push(msg);
                    continue;
                }
                State::PutBack => {
                    out.not_back.push(format!(
                        "{shown} was put back on {} already; nothing to do.",
                        date_words(s.put_back_at.unwrap_or(0))
                    ));
                    continue;
                }
                State::Moved => {}
                _ => {
                    out.not_back.push(format!("{shown} was never moved."));
                    continue;
                }
            }
            if let Some(why) = &s.held
                && !who.is_owner()
            {
                out.not_back.push(format!(
                    "{shown} is held for {} to look at: {why}. {}",
                    self.owner(),
                    self.ask_owner()
                ));
                continue;
            }
            match self.put_back_one(&root, &mut bd, n, who)? {
                Ok(r) => {
                    out.files += s.item.files;
                    out.back.push(r);
                }
                Err(why) => out
                    .not_back
                    .push(format!("{shown} stays in the Safe Bin: {why}.")),
            }
        }
        if !not_theirs.is_empty() {
            let items = count(not_theirs.len() as i64, "item", "items");
            self.log(
                conn.as_ref(),
                &who_name,
                "refused",
                &bd.batch.id,
                &format!("{who_name} could not put back {items}: not in their folders."),
                json!({"n": not_theirs}),
            )?;
            if matches!(target, Target::Item(..)) {
                return Err(self.not_yours());
            }
            let stay = if not_theirs.len() == 1 {
                "stays"
            } else {
                "stay"
            };
            out.not_back.push(format!(
                "{items} outside your folders {stay} in the Safe Bin. {}",
                self.ask_owner()
            ));
        }
        out.batch_state = batch_state(&bd.batch);
        let renamed = out.back.iter().filter(|r| r.now_at.is_some()).count();
        out.text = if out.back.is_empty() {
            out.not_back
                .first()
                .cloned()
                .unwrap_or_else(|| "Nothing to put back.".into())
        } else {
            let mut t = format!("Put back {}.", count(out.files, "file", "files"));
            if renamed > 0 {
                t.push_str(&format!(
                    " {} came back under a new name, because something new has the old name.",
                    count(renamed as i64, "item", "items")
                ));
            }
            if out.back.iter().any(|r| r.changed_in_bin) {
                t.push_str(" Something changed while in the Safe Bin; it is marked.");
            }
            t
        };
        if !out.back.is_empty() {
            let detail = json!({
                "items": out.back.iter().map(|r| json!({"n": r.n, "path": r.path, "now_at": r.now_at, "changed": r.changed_in_bin})).collect::<Vec<_>>(),
                "batch_state": out.batch_state,
            });
            self.log(
                conn.as_ref(),
                &who_name,
                "put_back",
                &bd.batch.id,
                &format!("{who_name}: {}", out.text),
                detail,
            )?;
        }
        if let Some(conn) = &conn {
            mirror::write(conn, &bd.batch)?;
        }
        Ok(out)
    }

    /// One item back to its old place. Err holds why it could not, and it stays in the bin.
    fn put_back_one(
        &self,
        root: &Folder,
        bd: &mut BatchDir,
        n: u32,
        who: &Who,
    ) -> Result<Result<Returned, String>> {
        let s = bd.batch.items[&n].clone();
        let item = &s.item;
        let items = bd.items()?;
        let key = n.to_string().into_bytes();
        let in_bin = match items.stat(&key) {
            Ok(st) if Some(st.ino) == s.bin_ino => st,
            Ok(_) | Err(Errno::NOENT) => {
                let why = "it is not in the Safe Bin any more".to_string();
                self.hold(bd, n, &why)?;
                return Ok(Err(why));
            }
            Err(e) => return Ok(Err(format!("the Safe Bin could not be read ({e})"))),
        };
        // Changed while it was in the bin? It still comes back, but never silently.
        let changed = if item.is_folder() {
            let look = Look {
                now: self.now(),
                not_recent: false,
                not_in_use: false,
                shield: None,
                dev: None,
            };
            match verify::content(&items, &key, &in_bin, &look) {
                Ok(c) => hex::encode(&c.hash) != item.hash,
                Err(_) => true,
            }
        } else {
            in_bin.size != item.size || in_bin.mtime_ns != item.mtime_ns
        };
        let path = item.path_bytes();
        let (above, name) = verify::split(&path);
        // The folders it was in, made again with their old mode and owner where gone.
        let mut at = root
            .open_self()
            .map_err(|e| anyhow!("cannot open the root: {e}"))?;
        for (i, part) in above.iter().enumerate() {
            match at.open(part) {
                Ok(next) => at = next,
                Err(Errno::NOENT) => {
                    let p = item.parents.get(i).copied().unwrap_or(manifest::Parent {
                        mode: 0o755,
                        uid: 0,
                        gid: 0,
                    });
                    if let Err(e) = at.make_folder(part, p.mode) {
                        return Ok(Err(format!("its folder could not be made again ({e})")));
                    }
                    at.set_folder_owner_mode(part, p.mode, p.uid, p.gid).ok();
                    at.sync().ok();
                    at = match at.open(part) {
                        Ok(next) => next,
                        Err(e) => return Ok(Err(format!("its folder could not be opened ({e})"))),
                    };
                }
                Err(_) => {
                    let why = format!(
                        "the folder it was in, {}, is now a file or a link",
                        lossy(&above[..=i].join(&b'/'))
                    );
                    self.hold(bd, n, &why)?;
                    return Ok(Err(why));
                }
            }
        }
        let mut k = 0;
        loop {
            let target = restored_name(&name, k, item.is_folder());
            match at.stat_maybe(&target) {
                Ok(Some(_)) => {
                    k += 1;
                    if k > 999 {
                        return Ok(Err("every free name is taken".into()));
                    }
                    continue;
                }
                Ok(None) => {}
                Err(e) => return Ok(Err(format!("its old place could not be read ({e})"))),
            }
            let mut to_path = above.join(&b'/');
            if !to_path.is_empty() {
                to_path.push(b'/');
            }
            to_path.extend_from_slice(&target);
            bd.add(Line::PuttingBack {
                n,
                at: self.now(),
                to: hex::encode(&to_path),
            })?;
            match disk::rename_new(&items, &key, &at, &target, "put_back_rename") {
                Ok(()) => {
                    super::failpoint::hit("after_put_back_rename");
                    bd.add(Line::PutBack {
                        n,
                        at: self.now(),
                        to: hex::encode(&to_path),
                        by: who.key(),
                        changed,
                    })?;
                    return Ok(Ok(Returned {
                        n,
                        path: lossy(&path),
                        now_at: (k > 0).then(|| lossy(&to_path)),
                        changed_in_bin: changed,
                    }));
                }
                Err(Errno::EXIST) => {
                    // Taken between the look and the rename: back in the bin's books, try the next name.
                    self.back_to_bin(bd, &s)?;
                    k += 1;
                }
                Err(e) => {
                    self.back_to_bin(bd, &s)?;
                    return Ok(Err(format!("the rename failed ({e})")));
                }
            }
        }
    }

    fn back_to_bin(&self, bd: &mut BatchDir, s: &ItemState) -> Result<()> {
        bd.add(Line::Moved {
            n: s.item.n,
            at: s.moved_at.unwrap_or(self.now()),
            ino: s.bin_ino.unwrap_or(s.item.ino),
            purge_after: s.purge_after,
        })
    }

    pub(crate) fn hold(&self, bd: &mut BatchDir, n: u32, why: &str) -> Result<()> {
        bd.add(Line::Held {
            n,
            at: self.now(),
            why: why.into(),
        })?;
        let path = lossy(&bd.batch.items[&n].item.path_bytes());
        self.log(
            self.healthy_db().as_ref(),
            "TidyDrive",
            "held",
            &bd.batch.id,
            &format!(
                "{path} is held in the Safe Bin for {} to look at: {why}.",
                self.owner()
            ),
            json!({"n": n, "why": why}),
        )
    }

    /// When the index copy says something the manifest does not, the manifest wins, the
    /// difference goes to History, and the item is held for the owner.
    fn settle_records(&self, conn: &Connection, bd: &mut BatchDir) -> Result<()> {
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
                        if whole && let Err(why) = self.check_keeper(root, &s) {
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
        if !bd.batch.closed {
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
            let text = if moved.is_empty() {
                format!("A clean-up by {who} stopped before anything was moved.")
            } else {
                format!(
                    "A clean-up by {who} was cut off before its end; {} ({}) had been moved to the Safe Bin by then, and can be put back.",
                    count(files, "file", "files"),
                    size_words(bytes)
                )
            };
            let detail = json!({
                "items": moved.iter().take(1000).map(|s| json!({
                    "n": s.item.n,
                    "path": lossy(&s.item.path_bytes()),
                    "original_date": s.item.mtime_ns / 1_000_000_000,
                    "kept": s.item.keeper_bytes().map(|k| lossy(&k)),
                })).collect::<Vec<_>>(),
                "files": files,
                "bytes": bytes,
            });
            self.log(conn, "TidyDrive", "moved", &bd.batch.id, &text, detail)?;
            said.push(text);
            bd.add(Line::Closed { at: self.now() }).ok();
        }
        Ok(said)
    }

    /// At start-up: finishes what a stop left half done, makes the index copy of the Safe Bin
    /// again from the manifests, and checks History. Returns plain sentences for the owner.
    pub fn recover(&self) -> Result<Vec<String>> {
        let _lock = self.lock()?;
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
        let root = self.root()?;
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

    /// Removes for good what is due, after the kept copy is read again. Items due within a day
    /// are announced first in History; nothing goes before it was announced half a day earlier.
    pub fn purge_due(&self) -> Result<PurgeOutcome> {
        let _lock = self.lock()?;
        let conn = self.healthy_db();
        let root = self.root()?;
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
                    Ok(()) => {
                        out.purged += 1;
                        out.bytes += s.item.bytes;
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
    fn remove_one(
        &self,
        root: &Folder,
        bd: &mut BatchDir,
        n: u32,
        who: &Who,
        last_copy_ok: bool,
    ) -> Result<Result<(), String>> {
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
        if !last_copy_ok && let Err(why) = self.check_keeper(root, &s) {
            self.hold(bd, n, &why)?;
            return Ok(Err(why));
        }
        bd.add(Line::Purging { n, at: self.now() })?;
        super::failpoint::hit("purge_announced");
        disk::remove_all(&items, &key).map_err(|e| anyhow!("cannot remove an item: {e}"))?;
        items.sync().ok();
        bd.add(Line::Purged {
            n,
            at: self.now(),
            by: who.key(),
        })?;
        Ok(Ok(()))
    }

    /// Reads the kept copy of an item again and compares it with the item's own hash.
    pub fn check_keeper(&self, root: &Folder, s: &ItemState) -> Result<(), String> {
        let Some(keeper) = s.item.keeper_bytes() else {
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
        let root = self.root()?;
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
        let item_ok = items
            .stat(&key)
            .ok()
            .filter(|st| Some(st.ino) == s.bin_ino)
            .and_then(|st| verify::content(&items, &key, &st, &look).ok())
            .is_some_and(|c| hex::encode(&c.hash) == s.item.hash);
        let keeper = if item_ok {
            self.check_keeper(&root, s)
        } else {
            Err("it changed while in the Safe Bin, so what it holds now may be nowhere else".into())
        };
        Ok(match keeper {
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

    /// "Delete now": the owner only, with the words from `delete_words` typed exactly.
    pub fn delete_now(&self, who: &Who, batch: &str, n: u32, typed: &str) -> Result<String> {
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
        // The words are worked out again under the lock, so a kept copy that went in the
        // meantime is noticed: then only "delete the last copy" goes on.
        let _lock = self.lock()?;
        let (words, warning) = self.delete_words(batch, n)?;
        if typed.trim() != words {
            return refuse(format!("{warning} To go on, type \"{words}\"."));
        }
        let conn = self.healthy_db();
        let root = self.root()?;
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
        match self.remove_one(&root, &mut bd, n, who, last)? {
            Ok(()) => {}
            Err(why) => return refuse(format!("{path} stays in the Safe Bin: {why}.")),
        }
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
            json!({"n": n, "path": path, "bytes": s.item.bytes, "last_copy": last}),
        )?;
        if let Some(conn) = &conn {
            mirror::write(conn, &bd.batch)?;
        }
        Ok(text)
    }

    /// The safety line, from a direct count of the Safe Bin on the disk and the manifests.
    pub fn safety_line(&self) -> Result<SafetyLine> {
        let root = self.root()?;
        let mut line = SafetyLine::default();
        let Some(bin) = self.bin(&root, false)? else {
            line.text = "Nothing is in the Safe Bin.".into();
            return Ok(line);
        };
        for bd in all_batches(&bin)? {
            if let Ok(items) = bd.dir.open(manifest::ITEMS) {
                for name in items.names().unwrap_or_default() {
                    line.on_disk_items += 1;
                    line.on_disk_files += count_files(&items, &name);
                }
            }
            for s in bd.batch.items.values() {
                if s.state != State::Moved {
                    continue;
                }
                line.items += 1;
                line.files += s.item.files;
                line.bytes += s.item.bytes;
                if s.item.only_copy {
                    line.only_copies += 1;
                }
                if s.held.is_some() {
                    line.held += 1;
                }
                if let Some(p) = s.purge_after
                    && !s.item.only_copy
                {
                    line.next_purge = Some(line.next_purge.map_or(p, |q: i64| q.min(p)));
                }
                if let Some(k) = s.item.keeper_bytes()
                    && verify::find(&root, &k).is_err()
                {
                    line.keepers_missing += 1;
                }
            }
        }
        let first = if line.keepers_missing > 0 {
            format!(
                "{} in the Safe Bin lost the copy that was kept",
                count(line.keepers_missing, "item", "items")
            )
        } else {
            "Every file still has a verified copy".to_string()
        };
        let when = match line.next_purge {
            Some(p) => format!("nothing goes for good before {}", date_words(p)),
            None => "nothing is due to go for good".into(),
        };
        line.text = format!(
            "{first} · {} in the Bin · {when}",
            count(line.only_copies, "only-copy", "only-copies")
        );
        Ok(line)
    }
}

fn count_files(dir: &Folder, name: &[u8]) -> i64 {
    match dir.stat(name) {
        Ok(st) if st.kind == Kind::Folder => match dir.open(name) {
            Ok(sub) => sub
                .names()
                .unwrap_or_default()
                .iter()
                .map(|c| count_files(&sub, c))
                .sum(),
            Err(_) => 0,
        },
        Ok(st) if st.kind == Kind::File => 1,
        _ => 0,
    }
}

pub fn batch_state(b: &Batch) -> String {
    let moved = b.items.values().filter(|s| s.state == State::Moved).count();
    let back = b
        .items
        .values()
        .filter(|s| s.state == State::PutBack)
        .count();
    match (moved, back) {
        (0, 0) => "done".into(),
        (0, _) => "put back".into(),
        (_, 0) => "in the Safe Bin".into(),
        _ => "partly put back".into(),
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PurgeOutcome {
    pub announced: i64,
    pub purged: i64,
    pub held: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SafetyLine {
    pub text: String,
    pub items: i64,
    pub files: i64,
    pub bytes: i64,
    pub only_copies: i64,
    pub held: i64,
    pub keepers_missing: i64,
    pub next_purge: Option<i64>,
    /// Counted on the disk, not from the records.
    pub on_disk_items: i64,
    pub on_disk_files: i64,
}

/// Where the kept copy of an item is now: "here" (unchanged place), "moved" (found by its
/// content elsewhere in the index) or "gone".
#[derive(Debug, Clone, Serialize)]
pub struct KeptOne {
    pub state: String,
    pub path: Option<String>,
    pub text: String,
}

impl Engine {
    pub fn kept_one(&self, conn: &Connection, who: &Who, batch: &str, n: u32) -> Result<KeptOne> {
        let root = self.root()?;
        let Some(bin) = self.bin(&root, false)? else {
            return refuse("That item is not in the Safe Bin.");
        };
        let Some(bd) = BatchDir::open(&bin, batch)? else {
            return refuse("That batch is not in the Safe Bin.");
        };
        let Some(s) = bd.batch.items.get(&n) else {
            return refuse("That item is not in this batch.");
        };
        if !who.may_touch(&s.item.path_bytes()) {
            return Err(self.not_yours());
        }
        let Some(keeper) = s.item.keeper_bytes() else {
            return Ok(KeptOne {
                state: "only".into(),
                path: None,
                text: "This was the only copy; no other copy was kept.".into(),
            });
        };
        let want = if s.item.is_folder() {
            Kind::Folder
        } else {
            Kind::File
        };
        if verify::find(&root, &keeper).is_ok_and(|f| f.stat.kind == want) {
            return Ok(KeptOne {
                state: "here".into(),
                path: Some(lossy(&keeper)),
                text: format!("The kept copy is at {}.", lossy(&keeper)),
            });
        }
        if !s.item.is_folder()
            && let Ok(hash) = hex::decode(&s.item.hash)
        {
            let mut paths = crate::db::Paths::default();
            // The same file under a new name (its inode), or a file with the same content.
            let mut stmt = conn.prepare(
                "SELECT dir_id,name FROM files WHERE status='ok' AND ((ino=?2 AND dev=?3) OR full_hash=?1) ORDER BY ino<>?2 LIMIT 20",
            )?;
            let rows: Vec<(i64, Vec<u8>)> = stmt
                .query_map(
                    rusqlite::params![hash, s.item.keeper_ino.unwrap_or(-1), s.item.dev],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?
                .collect::<Result<_, _>>()?;
            for (dir, name) in rows {
                let p = paths.bytes(conn, dir, Some(&name))?;
                if p != s.item.path_bytes() && verify::find(&root, &p).is_ok() {
                    return Ok(KeptOne {
                        state: "moved".into(),
                        path: Some(lossy(&p)),
                        text: format!(
                            "The kept copy moved; a copy with the same content is at {}.",
                            lossy(&p)
                        ),
                    });
                }
            }
        }
        Ok(KeptOne {
            state: "gone".into(),
            path: None,
            text: format!(
                "The kept copy, {}, is gone. This item may now be the last copy.",
                lossy(&keeper)
            ),
        })
    }
}
