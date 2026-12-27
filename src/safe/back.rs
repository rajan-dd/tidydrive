//! Putting back, the batches of the Safe Bin and the safety line. Everything here reads the
//! manifests, so it works without the index. What a crash left half done is finished in
//! recover.rs; removing for good and "Delete now" are in purge.rs.

use super::disk::{self, Folder, Kind};
use super::manifest::{self, Batch, ItemState, Line, State};
use super::spot::{Place, Spot};
use super::unsaved;
use super::verify::{self, DAY, Look};
use super::{Engine, Lock, Who, count, date_words, lossy, mirror, refuse};
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use rustix::io::Errno;
use serde::Serialize;
use serde_json::json;

pub use super::purge::PurgeOutcome;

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
    Ok(batches_and_unread(bin)?.0)
}

/// As `all_batches`, and the names of the batches whose manifest is not there, cannot be read or
/// is no manifest: nobody knows from it what they were doing.
pub(super) fn batches_and_unread(bin: &Folder) -> Result<(Vec<BatchDir>, Vec<String>)> {
    let mut out = Vec::new();
    let mut unread = Vec::new();
    for name in bin
        .names()
        .map_err(|e| anyhow!("cannot read the Safe Bin: {e}"))?
    {
        let Ok(id) = std::str::from_utf8(&name) else {
            continue;
        };
        match BatchDir::open(bin, id) {
            Ok(Some(b)) => out.push(b),
            Ok(None) if !manifest::valid_batch_name(&name) => {}
            Ok(None) => unread.push(id.to_string()),
            // One batch that cannot be read must not stop the others; `batch_problems` says so.
            Err(e) => {
                tracing::error!(batch = id, problem = %e, "a batch of the Safe Bin cannot be read");
                unread.push(id.to_string());
            }
        }
    }
    Ok((out, unread))
}

/// Batches of the Safe Bin that cannot be read, each with a plain sentence.
pub fn batch_problems(bin: &Folder) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for name in bin.names().unwrap_or_default() {
        let Ok(id) = std::str::from_utf8(&name) else {
            continue;
        };
        if let Err(e) = BatchDir::open(bin, id) {
            let words = format!(
                "Batch {id} of the Safe Bin cannot be read: {e}. Its items stay where they are."
            );
            out.push((id.to_string(), words));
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
        "restored".to_string()
    } else {
        format!("restored {k}")
    };
    crate::paths::with_tag(name, &tag, folder)
}

/// What a button for "all" left, as the page that was pressed never showed it.
pub(crate) fn later_words(n: usize) -> String {
    format!(
        "{} deleted since this page was loaded {} in the Safe Bin.",
        count(n as i64, "thing", "things"),
        if n == 1 { "stays" } else { "stay" }
    )
}

#[derive(Debug, Clone, Copy)]
pub enum Target<'a> {
    Batch(&'a str),
    Item(&'a str, u32),
    /// What of the batch a page showed: its items up to this number. A batch that is still being
    /// filled gets higher ones.
    UpTo(&'a str, u32),
    /// What of the batch is at or below one folder ("" is the top folder, so all of it): what
    /// the proof of that folder counts.
    Under(&'a str, &'a [u8]),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Returned {
    pub n: u32,
    pub path: String,
    /// Where it is now, when its old name was taken.
    pub now_at: Option<String>,
    pub changed_in_bin: bool,
    /// A part of it is gone: its removal was cut half way. The words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost: Option<String>,
    /// It has its name again, but its folder could not be saved on the disk.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unsaved: bool,
    /// A file that is as it was when its fingerprint was read, by all five facts (ruling CX 7).
    #[serde(skip)]
    pub kept: Option<super::reindex::Kept>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PutBackOutcome {
    pub back: Vec<Returned>,
    pub files: i64,
    /// Plain sentences about items that did not come back.
    pub not_back: Vec<String>,
    /// How many items stayed because they are outside the person's folders.
    #[serde(skip)]
    pub not_theirs: usize,
    /// Plain sentences about items that still wait in the Safe Bin after it, and why.
    #[serde(skip)]
    pub stay: Vec<String>,
    pub text: String,
    /// "put back", "partly put back" or "in the Safe Bin".
    pub batch_state: String,
}

impl Engine {
    /// Puts back a whole batch or one item. Never replaces anything: when the old name is
    /// taken, the item comes back as "name (restored).ext".
    pub fn put_back(&self, who: &Who, target: Target) -> Result<PutBackOutcome> {
        let lock = self.lock()?;
        self.put_back_locked(&lock, who, target)
    }

    /// As `put_back`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn put_back_locked(
        &self,
        _lock: &Lock,
        who: &Who,
        target: Target,
    ) -> Result<PutBackOutcome> {
        let conn = self.healthy_db();
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        if root.is_read_only().unwrap_or(true) {
            return refuse("The root folder is mounted read-only, so nothing can be put back now.");
        }
        let Some(bin) = self.bin(&root, false)? else {
            return refuse("There is nothing in the Safe Bin.");
        };
        let id = match target {
            Target::Batch(id)
            | Target::Item(id, _)
            | Target::UpTo(id, _)
            | Target::Under(id, _) => id,
        };
        // A removal that was cut in this batch is finished below: first what can be its kept copy.
        // Only then: a put back needs nothing from another batch.
        let cut = BatchDir::open(&bin, id)?.is_some_and(|bd| {
            let mut items = bd.batch.items.values();
            items.any(|s| s.state == State::Purging)
        });
        if cut {
            self.settle_put_backs(&root, &bin, conn.as_ref())?;
        }
        let Some(mut bd) = BatchDir::open(&bin, id)? else {
            return refuse("That batch is not in the Safe Bin.");
        };
        self.finish_batch(&root, &mut bd, conn.as_ref())?;
        if let Some(conn) = &conn {
            self.settle_records(conn, &mut bd)?;
        }
        // Hidden prefixes are the owner's when acting too (ruling I, J), and nothing tells a person
        // that a folder of theirs holds one: an item from there counts as any other outside their
        // folders, in the same words. Without the index the prefixes are those of the settings.
        let hidden = if who.is_owner() {
            Vec::new()
        } else {
            let mut keys = match &conn {
                Some(conn) => crate::db::hidden_keys(conn)?,
                None => Vec::new(),
            };
            keys.extend(
                self.config
                    .root
                    .hidden_prefixes
                    .iter()
                    .map(|p| crate::db::prefix_keys(p))
                    .filter(|k| !k.is_empty()),
            );
            keys
        };
        let wanted: Vec<u32> = match target {
            Target::Batch(_) => put_back_order(&bd.batch),
            Target::UpTo(_, last) => {
                let mut all = put_back_order(&bd.batch);
                all.retain(|n| *n <= last);
                all
            }
            Target::Item(_, n) => {
                if !bd.batch.items.contains_key(&n) {
                    return refuse("That item is not in this batch.");
                }
                vec![n]
            }
            Target::Under(_, folder) => {
                let some: Vec<u32> = put_back_order(&bd.batch)
                    .into_iter()
                    .filter(|n| {
                        // Nor a word of a hidden one: the folder that was asked for is in sight,
                        // so any word would tell that it held one.
                        let path = bd.batch.items[n].item.path_bytes();
                        crate::paths::within(&path, folder)
                            && !crate::db::under_prefix(&path, &hidden)
                    })
                    .collect();
                if some.is_empty() {
                    return refuse("Nothing of that folder is in this batch.");
                }
                some
            }
        };
        let who_name = who.name(self.owner());
        let mut out = PutBackOutcome::default();
        // Items of a batch outside the person's folders are counted, never named.
        let mut not_theirs: Vec<u32> = Vec::new();
        let theirs = |path: &[u8]| who.may_touch(path) && !crate::db::under_prefix(path, &hidden);
        // The folders are written down once for all things, as each note is synced to the disk.
        // The way back never waits for the index: a note that cannot be written is logged (S-4),
        // and the follow below hears it.
        let paths: Vec<Vec<u8>> = wanted
            .iter()
            .map(|n| &bd.batch.items[n])
            .filter(|s| s.state == State::Moved)
            .map(|s| s.item.path_bytes())
            .filter(|path| theirs(path))
            .collect();
        if let Some(conn) = &conn
            && !paths.is_empty()
            && let Err(e) = super::reindex::want_parents(conn, paths.iter().map(Vec::as_slice))
        {
            tracing::error!(problem = %format!("{e:#}"), "the folders to list again were not written down before a put back");
        }
        for n in wanted {
            let s = bd.batch.items[&n].clone();
            let path = s.item.path_bytes();
            let shown = lossy(&path);
            if !theirs(&path) {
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
                State::Purging => {
                    out.not_back.push(format!("{shown} is not put back: its removal was stopped, so a part of it may be gone. It is looked at again later."));
                    continue;
                }
                _ => {
                    out.not_back.push(format!("{shown} was never moved."));
                    continue;
                }
            }
            if let Some(why) = &s.held
                && !who.is_owner()
            {
                let keeper = s.item.keeper_bytes();
                let seen = conn.as_ref().map(|c| self.seen_of(c, who)).transpose()?;
                let why = match (&seen, &keeper) {
                    (Some(seen), _) => seen.held_words(why, keeper.as_deref()),
                    (None, None) => why,
                    (None, Some(_)) => crate::access::HELD_UNSEEN,
                };
                out.not_back.push(format!(
                    "{shown} is held for {} to look at: {why}. {}",
                    self.owner(),
                    self.ask_owner()
                ));
                out.stay.extend(out.not_back.last().cloned());
                continue;
            }
            self.changed_now();
            match self.put_back_one(conn.as_ref(), &root, &mut bd, n, who)? {
                Ok(r) => {
                    out.files += s.item.files;
                    out.back.push(r);
                }
                Err(why) => {
                    let why = format!("{shown} stays in the Safe Bin: {why}.");
                    out.not_back.push(why.clone());
                    out.stay.push(why);
                }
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
            out.not_theirs = not_theirs.len();
            out.not_back.push(format!(
                "{items} outside your folders {stay} in the Safe Bin. {}",
                self.ask_owner()
            ));
        }
        if let Target::UpTo(_, last) = target {
            let later = (bd.batch.items.values())
                .filter(|s| s.item.n > last && s.state == State::Moved)
                .filter(|s| theirs(&s.item.path_bytes()))
                .count();
            if later > 0 {
                out.not_back.push(later_words(later));
            }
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
            if out
                .back
                .iter()
                .any(|r| r.changed_in_bin && r.lost.is_none())
            {
                t.push_str(" Something changed while in the Safe Bin; it is marked.");
            }
            for lost in out.back.iter().filter_map(|r| r.lost.as_ref()) {
                t.push_str(&format!(" Attention: {lost}."));
            }
            let unsaved: Vec<&[u8]> = (out.back.iter().filter(|r| r.unsaved))
                .map(|r| r.now_at.as_ref().unwrap_or(&r.path).as_bytes())
                .collect();
            t.push_str(&unsaved::words(
                &unsaved,
                &self.config.root.name,
                unsaved::Keep::Other,
            ));
            t
        };
        if !out.back.is_empty() {
            super::failpoint::hit("put_back_line");
            let detail = json!({
                "items": out.back.iter().map(|r| json!({"n": r.n, "path": r.path, "now_at": r.now_at, "changed": r.changed_in_bin, "unsaved": r.unsaved})).collect::<Vec<_>>(),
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
            for r in &out.back {
                let Some(to) = bd.batch.items[&r.n]
                    .put_back_to
                    .as_ref()
                    .and_then(|t| hex::decode(t).ok())
                else {
                    continue;
                };
                // The thing is back whatever the index says; what did not follow is written
                // down there (A5).
                let got =
                    super::reindex::came_back(conn, &self.config, &root, &to, r.kept.as_ref());
                let _heard = super::reindex::heard(conn, "put back", &to, got);
            }
            self.marks_now(conn);
        }
        Ok(out)
    }

    /// One item back to its old place. Err holds why it could not, and it stays in the bin.
    fn put_back_one(
        &self,
        conn: Option<&Connection>,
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
        let mut lost = None;
        let mut part = None;
        let changed = if item.is_folder() {
            let look = Look {
                now: self.now(),
                not_recent: false,
                not_in_use: false,
                shield: None,
                dev: None,
            };
            match verify::content(&items, &key, &in_bin, &look) {
                Ok(c) if hex::encode(&c.hash) == item.hash => false,
                read => {
                    if s.removal_begun {
                        // Never offered as whole: while the kept copy has all of it, that one is
                        // to be used; else what is left comes back, and it is said.
                        match self.check_keeper(conn, root, &s, &items, &key) {
                            // Something in it was added or changed since: that comes back too.
                            Ok(kept)
                                if !self
                                    .is_part(root, &items, &key, kept.as_ref())
                                    .unwrap_or(false) => {}
                            Ok(kept) => {
                                // Said with the place where the kept copy was read just now.
                                let where_it_is = match &kept {
                                    Some((at, _)) => {
                                        format!("Its kept copy, {}, has all of it", lossy(at))
                                    }
                                    None => {
                                        "It held only empty folders and empty files".to_string()
                                    }
                                };
                                return Ok(Err(format!(
                                    "a part of it is gone, as its removal was stopped. {where_it_is}"
                                )));
                            }
                            Err(why) if why.later => {
                                return Ok(Err(format!(
                                    "a part of it is gone, as its removal was stopped, and now {why}"
                                )));
                            }
                            Err(_) => {}
                        }
                        let fewer = read.as_ref().is_ok_and(|c| c.files < item.files);
                        part = Some(if fewer {
                            manifest::Part::Gone
                        } else {
                            manifest::Part::Maybe
                        });
                        lost = Some(match read {
                            Ok(c) if c.files < item.files => format!(
                                "only a part of {} is back: {} of its {}. The rest was removed for good",
                                lossy(&item.path_bytes()),
                                c.files,
                                count(item.files, "file", "files")
                            ),
                            _ => format!(
                                "a part of {} may be gone, as its removal was stopped",
                                lossy(&item.path_bytes())
                            ),
                        });
                    }
                    true
                }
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
            let folder = above[..=i].join(&b'/');
            let may_be_gone = || {
                Ok(Err(format!(
                    "its folder {} may not be saved on the disk",
                    lossy(&folder)
                )))
            };
            if let Some(conn) = conn
                && let Ok(Some(st)) = at.stat_maybe(part)
                && unsaved::is(conn, &Place::Archive, &at, &folder, &st)?
            {
                return may_be_gone();
            }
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
                    if super::failpoint::fails("put_back_folder_sync") || at.sync().is_err() {
                        if let Some(conn) = conn {
                            unsaved::folder_made(conn, &Place::Archive, &at, &folder)?;
                        }
                        return may_be_gone();
                    }
                    if let (Some(conn), Ok(st)) = (conn, at.stat(part)) {
                        unsaved::named(conn, &Place::Archive, &at, &folder, &st, true);
                    }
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
            let (step, is) = ("put_back_rename", (in_bin.dev, in_bin.ino));
            match disk::rename_new_told(&items, &key, &at, &target, step, is) {
                Ok(how) => {
                    super::failpoint::hit("after_put_back_rename");
                    // The checks of a rename: the same five facts until just before it, and the
                    // same thing just after it, whose change time is the new one.
                    let kept = (at.stat(&target).ok())
                        .filter(|now| now.kind == Kind::File && now.same_thing(&in_bin))
                        .map(|now| super::reindex::Kept { in_bin, now });
                    let unsaved = how == disk::Renamed::Unsaved;
                    // That it may not be saved is written down first. When that cannot be done,
                    // the books do not say "put back": the next start finds it as it is after a
                    // stop here, and names it again (`recover`).
                    let known = !unsaved
                        || match conn {
                            Some(conn) => unsaved::note_put_back(conn, &Place::Archive, &at, &to_path, &in_bin)
                                .inspect_err(|e| {
                                    tracing::warn!(problem = %format!("{e:#}"), "a thing put back that may not be saved could not be written down");
                                })
                                .is_ok(),
                            None => {
                                unsaved::note_later(&Place::Archive, &at, &to_path, &in_bin);
                                false
                            }
                        };
                    if let (false, Some(conn), Ok(st)) = (unsaved, conn, at.stat(&target)) {
                        unsaved::named(conn, &Place::Archive, &at, &to_path, &st, false);
                    }
                    super::failpoint::hit("put_back_noted");
                    if known {
                        bd.add(Line::PutBack {
                            n,
                            at: self.now(),
                            to: hex::encode(&to_path),
                            by: who.key(),
                            changed,
                            told: Some(manifest::Told {
                                unsaved,
                                part,
                                ..Default::default()
                            }),
                        })?;
                    }
                    return Ok(Ok(Returned {
                        kept: kept.filter(|_| !unsaved),
                        unsaved,
                        n,
                        path: lossy(&path),
                        now_at: (k > 0).then(|| lossy(&to_path)),
                        changed_in_bin: changed,
                        lost,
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

    pub(super) fn back_to_bin(&self, bd: &mut BatchDir, s: &ItemState) -> Result<()> {
        bd.add(Line::Moved {
            n: s.item.n,
            at: s.moved_at.unwrap_or(self.now()),
            ino: s.bin_ino.unwrap_or(s.item.ino),
            purge_after: s.purge_after,
            ctime: s.bin_ctime,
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

    /// The safety line, from a direct count of the Safe Bin on the disk and the manifests.
    pub fn safety_line(&self) -> Result<SafetyLine> {
        self.safety_line_of(None)
    }

    /// The safety line of what one person may see (ruling 2a-2): with `sees`, only items whose
    /// path it keeps are counted, on the disk too; None counts the whole Safe Bin.
    pub fn safety_line_of(&self, sees: Option<&dyn Fn(&[u8]) -> bool>) -> Result<SafetyLine> {
        let sees_path = |p: &[u8]| sees.is_none_or(|f| f(p));
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let mut line = SafetyLine::default();
        let Some(bin) = self.bin(&root, false)? else {
            line.text = "Nothing is in the Archive's Safe Bin.".into();
            return Ok(line);
        };
        for bd in all_batches(&bin)? {
            if let Ok(items) = bd.dir.open(manifest::ITEMS) {
                for name in items.names().unwrap_or_default() {
                    // An item on the disk counts for this person when its record shows a path
                    // they may see; one with no record only in the whole line.
                    let shown = std::str::from_utf8(&name)
                        .ok()
                        .and_then(|n| n.parse::<u32>().ok())
                        .and_then(|n| bd.batch.items.get(&n))
                        .map(|s| sees_path(&s.item.path_bytes()));
                    if !shown.unwrap_or(sees.is_none()) {
                        continue;
                    }
                    line.on_disk_items += 1;
                    line.on_disk_files += count_files(&items, &name);
                }
            }
            for s in bd.batch.items.values() {
                if s.state != State::Moved || !sees_path(&s.item.path_bytes()) {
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
                let kept = s.kept_places();
                if !kept.is_empty() && kept.iter().all(|k| verify::find(&root, k).is_err()) {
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
        let wait = self
            .healthy_db()
            .and_then(|conn| super::purge::waits_until(&conn, self.now()))
            .filter(|until| line.next_purge.is_some_and(|p| p < *until));
        line.next_purge = wait.or(line.next_purge);
        let when = match line.next_purge {
            Some(p) if wait.is_some() => format!(
                "nothing goes for good before {}, as the clock jumped or TidyDrive was off for days",
                date_words(p)
            ),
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

/// Something that held nothing when it was moved (empty folders and empty files that a merge
/// left), and is not an only copy.
pub(super) fn holds_nothing(s: &ItemState) -> bool {
    s.item.bytes == 0 && !s.item.only_copy
}

/// The order a whole batch goes back in: a folder that holds the place of other items of the
/// batch first (the empty folders a merge left hold the place of the files it moved), so they
/// go back into it instead of making it again; everything else in the order it was moved.
fn put_back_order(batch: &Batch) -> Vec<u32> {
    let folders: std::collections::HashMap<Vec<u8>, u32> = batch
        .items
        .values()
        .filter(|s| s.item.is_folder() && s.state == State::Moved)
        .map(|s| (s.item.path_bytes(), s.item.n))
        .collect();
    let mut first: Vec<(usize, u32)> = Vec::new();
    for s in batch.items.values() {
        let path = s.item.path_bytes();
        for (at, b) in path.iter().enumerate() {
            if *b == b'/'
                && let Some(n) = folders.get(&path[..at])
                && !first.iter().any(|f| f.1 == *n)
            {
                first.push((path[..at].iter().filter(|c| **c == b'/').count(), *n));
            }
        }
    }
    first.sort();
    let early: std::collections::HashSet<u32> = first.iter().map(|f| f.1).collect();
    first
        .iter()
        .map(|f| f.1)
        .chain(batch.items.keys().copied().filter(|n| !early.contains(n)))
        .collect()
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
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let Some(bin) = self.bin(&root, false)? else {
            return refuse("That item is not in the Safe Bin.");
        };
        let Some(bd) = BatchDir::open(&bin, batch)? else {
            return refuse("That batch is not in the Safe Bin.");
        };
        let Some(s) = bd.batch.items.get(&n) else {
            return refuse("That item is not in this batch.");
        };
        // The person's own view (security review of group 2, SHOULD 5; planning AZ): an item
        // from below a hidden folder is the owner's; every path is said only as they may see it
        // (`Seen::path_words`), as the Safe Bin page says it.
        let seen = self.seen_of(conn, who)?;
        if !who.may_touch(&s.item.path_bytes()) || seen.hidden_for_me(&s.item.path_bytes()) {
            return Err(self.not_yours());
        }
        let said = |p: &[u8]| -> (Option<String>, String) {
            let words = seen.path_words(p);
            if words == crate::access::OUTSIDE {
                (None, words)
            } else {
                (Some(lossy(p)), lossy(p))
            }
        };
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
        let standing = (s.kept_places().into_iter()).find_map(|at| {
            let there = verify::find(&root, &at).ok()?;
            (there.stat.kind == want).then_some((at, there))
        });
        if let Some((keeper, there)) = standing {
            // "Is" only by a mark that holds, as below: the page reads no file (ruling CL 6, Q4).
            let proved = match hex::decode(&s.item.hash) {
                Ok(hash) if want == Kind::File => {
                    crate::proved::mark(conn, &there.stat)?.as_ref() == Some(&hash)
                }
                _ => false,
            };
            let (path, words) = said(&keeper);
            let at = if path.is_some() { "at " } else { "" };
            return Ok(KeptOne {
                state: "here".into(),
                text: if proved {
                    format!("The kept copy is {at}{words}.")
                } else {
                    // Where the records say it is now, which can be newer than any scan.
                    format!("The kept copy should be {at}{words}. {}", not_read(want))
                },
                path,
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
                if p == s.item.path_bytes() {
                    continue;
                }
                let Ok(there) = verify::find(&root, &p) else {
                    continue;
                };
                // "Is" only by a mark that holds (`proved.rs`): the page reads no file, and a
                // stored fingerprint may be wrong (ruling CL 6, Q4).
                let proved = crate::proved::mark(conn, &there.stat)?.as_ref() == Some(&hash);
                if !proved {
                    let (path, words) = said(&p);
                    return Ok(KeptOne {
                        state: "moved".into(),
                        text: if path.is_some() {
                            format!("A copy should be at {words}. {}", not_read(Kind::File))
                        } else {
                            format!("A copy should be {words}. {}", not_read(Kind::File))
                        },
                        path,
                    });
                } else {
                    let (path, words) = said(&p);
                    return Ok(KeptOne {
                        state: "moved".into(),
                        text: if path.is_some() {
                            format!(
                                "The kept copy moved; a copy with the same content is at {words}."
                            )
                        } else {
                            format!("The kept copy moved; a copy with the same content is {words}.")
                        },
                        path,
                    });
                }
            }
        }
        Ok(KeptOne {
            state: "gone".into(),
            path: None,
            text: match said(&keeper) {
                (Some(_), words) => {
                    format!("The kept copy, {words}, is gone. This item may now be the last copy.")
                }
                (None, _) => "The kept copy is gone. This item may now be the last copy.".into(),
            },
        })
    }
}

/// What the page did see of a copy it did not read (ruling CQ 4): no scan is named, as the place
/// can be newer than the last one.
fn not_read(kind: Kind) -> &'static str {
    if kind == Kind::Folder {
        "A folder is there; what is in it was not read for this page."
    } else {
        "A file is there; its content was not read for this page."
    }
}
