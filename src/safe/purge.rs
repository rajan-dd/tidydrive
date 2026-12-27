//! Removing for good: what is due, and "Delete now" by the owner. The kept copy is read again
//! before anything goes, so this works from the manifests; the index is asked only whether the
//! kept copy may not be saved (`unsaved`), and when it cannot be asked nothing goes.

use super::back::{BatchDir, all_batches, holds_nothing};
use super::disk::{self, Folder, Kind};
use super::manifest::{CANNOT_GO, ItemState, Line, REST_STAYS, State, Told};
use super::recover::{CHANGED, NOT_CHECKED, PART_GONE};
use super::spot::{Place, Spot};
use super::unsaved::NotKept;
use super::verify::{self, Content, DAY, Look};
use super::{Engine, Lock, Refusal, Who, count, date_words, lossy, mirror, refuse, size_words};
use crate::db;
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};

/// The clock went this much forward between two rounds, which come every hour: it was wrong
/// before, is wrong now, or the program was off that long. What looks due then may not be.
const JUMP: i64 = 2 * DAY;
/// So long nothing goes for good after that, for a person to see it.
const WAIT: i64 = 7 * DAY;
/// Settings: when the last round was, and the seconds left of the wait after a jump.
const ROUND_AT: &str = "purge_round_at";
const WAIT_LEFT: &str = "purge_wait_left";

/// Until when nothing goes for good because the clock jumped, and whether that wait begins just
/// now. It counts down by the time that passed since the round before, and never begins again
/// while it runs: a server that is off for days each week comes to its end too. Another jump in
/// it counts for one day, as nobody knows how long it really was; a clock that goes back for none.
fn clock_wait(conn: &Connection, now: i64) -> Result<(i64, bool)> {
    let read = |key| -> Result<Option<i64>> {
        Ok(db::setting(conn, key)?.and_then(|v| v.parse::<i64>().ok()))
    };
    let passed = now - read(ROUND_AT)?.unwrap_or(now);
    let jumped = passed > JUMP;
    let was = read(WAIT_LEFT)?.unwrap_or(0).clamp(0, WAIT);
    let begins = jumped && was == 0;
    let left = if begins {
        WAIT
    } else {
        let passed = if jumped { DAY } else { passed.max(0) };
        (was - passed).max(0)
    };
    // Both or none: a jump is seen again, and no time counts twice.
    let both = db::begin_write(conn)?;
    if left != was {
        db::set_setting(conn, WAIT_LEFT, &left.to_string())?;
    }
    db::set_setting(conn, ROUND_AT, &now.to_string())?;
    both.commit()?;
    Ok((now + left, begins))
}

/// The day before which nothing goes for good after a jump of the clock, for the pages; None when
/// no such wait runs.
pub fn waits_until(conn: &Connection, now: i64) -> Option<i64> {
    let read = |key| db::setting(conn, key).ok()??.parse::<i64>().ok();
    let until = read(ROUND_AT)?.min(now) + read(WAIT_LEFT)?;
    (until > now).then_some(until)
}

/// What one round of removals goes by.
struct Round {
    /// The index can be asked: without it nothing goes.
    can_ask: bool,
    /// Until when nothing goes after a jump of the clock, and whether that wait begins now.
    wait: i64,
    wait_begins: bool,
}

/// Whether nothing goes for good now because the clock jumped: that wait runs, or begins with the
/// next round, as the last one is too long ago (a start comes before its first round). True also
/// when the index cannot say it. Without an index nothing goes anyway (`unsaved::can_ask`).
pub(super) fn clock_waits(conn: Option<&Connection>, now: i64) -> bool {
    let Some(conn) = conn else { return false };
    let read = |key| -> Result<i64> {
        let word = db::setting(conn, key)?;
        Ok(word.and_then(|v| v.parse().ok()).unwrap_or(0))
    };
    let (Ok(last), Ok(left)) = (read(ROUND_AT), read(WAIT_LEFT)) else {
        return true;
    };
    last != 0 && (now - last > JUMP || last.min(now) + left > now)
}

impl Engine {
    /// Removes for good what is due, after the kept copy is read again. Items due within a day
    /// are announced first in History; nothing goes before it was announced half a day earlier,
    /// nor in the wait after the clock jumped forward (`clock_wait`).
    pub fn purge_due(&self) -> Result<PurgeOutcome> {
        let lock = self.lock()?;
        let out = self.purge_due_locked(&lock);
        // A round that did not come to the batches takes back no warning of the start.
        if !out.as_ref().is_ok_and(|o| !o.looked) {
            self.waits(self.healthy_db().as_ref(), "", out.as_ref().err());
        }
        out
    }

    /// As `purge_due`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn purge_due_locked(&self, _lock: &Lock) -> Result<PurgeOutcome> {
        let conn = self.healthy_db();
        let now = self.now();
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        // In each round, also one that finds nothing to do: the next one counts from it. Not in
        // one without the Archive: a wait that begins is announced in the same round.
        let clock = conn.as_ref().map(|c| clock_wait(c, now)).transpose();
        let mut out = PurgeOutcome::default();
        if root.is_read_only().unwrap_or(true) {
            return Ok(out);
        }
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(out);
        };
        let mut announced: Vec<(String, i64, i64)> = Vec::new();
        // What went, for its History line.
        let mut gone: Vec<Value> = Vec::new();
        // All of them are settled before anything is removed: what one batch was putting back can
        // be the kept copy of an item in another.
        self.settle_put_backs(&root, &bin, conn.as_ref())?;
        // Nothing goes for good without the index being asked. That says nothing about an item, so
        // none is held for it: the next round asks again.
        let mut can_ask = super::unsaved::can_ask(conn.as_ref());
        let (wait, wait_begins) = clock.map(Option::unwrap_or_default).unwrap_or_else(|e| {
            tracing::warn!(problem = %e, "the time of this round could not be written down");
            can_ask = false;
            (0, false)
        });
        let round = Round {
            can_ask,
            wait,
            wait_begins,
        };
        let all = all_batches(&bin)?;
        out.looked = true;
        for mut bd in all {
            let before = bd.batch.clone();
            let mut done = self.purge_batch(
                conn.as_ref(),
                &root,
                &mut bd,
                &round,
                &mut out,
                (&mut announced, &mut gone),
            );
            if let Some(conn) = &conn
                && bd.batch != before
            {
                done = done.and(mirror::write(conn, &bd.batch));
            }
            // One batch that cannot be finished never stops the others.
            self.batch_waits(conn.as_ref(), &mut bd, done);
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
            super::failpoint::hit("purge_line");
            self.log(
                conn.as_ref(),
                "TidyDrive",
                "purged",
                "",
                &format!("Removed {} for good ({}): their time in the Safe Bin was over and their kept copies were checked.", count(out.purged, "item", "items"), size_words(out.bytes)),
                json!({"gone": gone}),
            )?;
        }
        if out.later > 0 {
            tracing::warn!(
                items = out.later,
                "the index cannot be asked, or a kept copy changed while it was read: what is due in the Safe Bin waits for the next round"
            );
        }
        Ok(out)
    }

    /// The round of one batch: announces, and removes what is due.
    fn purge_batch(
        &self,
        conn: Option<&rusqlite::Connection>,
        root: &Folder,
        bd: &mut BatchDir,
        round: &Round,
        out: &mut PurgeOutcome,
        (announced, gone): (&mut Vec<(String, i64, i64)>, &mut Vec<Value>),
    ) -> Result<()> {
        let now = self.now();
        self.finish_batch(root, bd, conn)?;
        let due: Vec<ItemState> = bd
            .batch
            .items
            .values()
            .filter(|s| s.state == State::Moved)
            .cloned()
            .collect();
        for s in due {
            let n = s.item.n;
            // What could not be removed is tried again a day after the last try.
            let again = s.tries_again() && s.held_at.is_none_or(|at| at > now || now - at >= DAY);
            if s.item.only_copy || (s.held.is_some() && !again) {
                continue;
            }
            // Nothing goes in the wait after the clock jumped, also what was begun before it.
            if again && s.removal_begun && now < round.wait {
                continue;
            }
            // One whose removal was begun was due already, or the owner asked for it.
            if !(again && s.removal_begun) {
                let Some(when) = s.purge_after else { continue };
                // Told in the future: the clock was ahead then, and the day it said is wrong.
                let tell = round.wait_begins || s.announced_at.is_none_or(|told| told > now);
                if now >= when - DAY && tell {
                    bd.add(Line::Announced { n, at: now })?;
                    let on = when.max(round.wait);
                    announced.push((lossy(&s.item.path_bytes()), s.item.bytes, on));
                    continue;
                }
                let Some(told) = s.announced_at else { continue };
                if now < when.max(round.wait) || told > now || now - told < DAY / 2 {
                    continue;
                }
            }
            if !round.can_ask {
                out.later += 1;
                continue;
            }
            match self.remove_one(conn, root, bd, n, &Who::System, false)? {
                Ok(freed) => {
                    gone.push(json!({"batch": bd.batch.id, "n": n}));
                    out.purged += 1;
                    out.bytes += freed;
                }
                Err(why) if why.later => out.later += 1,
                Err(_) => out.held += 1,
            }
        }
        Ok(())
    }

    /// Removes one item for good. Reads the item and its kept copy again first; when either is
    /// not as recorded the item is held instead (unless `last_copy_ok`, from "Delete now"). When
    /// nobody could be asked it only stays (`NotKept::later`).
    /// Gives the bytes freed: a file that keeps another name frees nothing until its last name
    /// goes (file 15 F7).
    pub(super) fn remove_one(
        &self,
        conn: Option<&rusqlite::Connection>,
        root: &Folder,
        bd: &mut BatchDir,
        n: u32,
        who: &Who,
        last_copy_ok: bool,
    ) -> Result<Result<i64, NotKept>> {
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
            Err(e) if e != rustix::io::Errno::NOENT => {
                let why = format!("it could not be read ({e})");
                return Ok(Err(self.hold_stuck(bd, &s, false, &why)?.into()));
            }
            _ => {
                let why = "it is not in the Safe Bin any more";
                self.hold(bd, n, why)?;
                return Ok(Err(why.to_string().into()));
            }
        };
        // Before it and its kept copy are read whole: what cannot go now is not read each day.
        if let Err(why) = disk::can_go(&items, &key) {
            let part = (s.held.as_deref()).is_some_and(|h| h.starts_with(REST_STAYS));
            return Ok(Err(self.hold_stuck(bd, &s, part, &why)?.into()));
        }
        // A folder whose removal was cut: what is left of it goes when its kept copy is whole and
        // has all of that.
        let cut = s.removal_begun && s.item.is_folder();
        let mut part = false;
        match verify::content(&items, &key, &in_bin, &look) {
            Ok(c) if hex::encode(&c.hash) == s.item.hash => {}
            read if last_copy_ok => part = cut && read.is_ok_and(|c| c.files < s.item.files),
            Ok(_) if cut => part = true,
            Ok(_) => {
                self.hold(bd, n, CHANGED)?;
                return Ok(Err(CHANGED.to_string().into()));
            }
            // That says nothing about what it holds: it is read again a day later.
            Err(why) => {
                let why = if cut { NOT_CHECKED } else { &why };
                return Ok(Err(self.hold_stuck(bd, &s, false, why)?.into()));
            }
        }
        let mut kept = None;
        if !last_copy_ok {
            kept = match self.check_keeper(conn, root, &s, &items, &key) {
                Ok(kept) => kept,
                Err(mut why) => {
                    if !why.later {
                        if part {
                            why.why = format!("{PART_GONE}{why}");
                        }
                        self.hold(bd, n, &why.why)?;
                    }
                    return Ok(Err(why));
                }
            };
        }
        if part && !last_copy_ok {
            match self.is_part(root, &items, &key, kept.as_ref()) {
                Ok(true) => {}
                Ok(false) => {
                    self.hold(bd, n, CHANGED)?;
                    return Ok(Err(CHANGED.to_string().into()));
                }
                Err(why) => return Ok(Err(self.hold_stuck(bd, &s, false, &why)?.into())),
            }
        }
        // Read just before the removal: a file with another name outside the item frees no
        // space now (file 15 F7, ruling K Q2).
        let freed = bytes_freed(&items, &key).unwrap_or(s.item.bytes);
        // The last look before the removal: reading the kept copy can have taken hours.
        if let Err(why) = keeper_as_read(root, kept.as_ref()) {
            return Ok(Err(why));
        }
        let told = Told {
            bytes: freed,
            last: last_copy_ok,
            ..Default::default()
        };
        Ok(
            match self.take_out(bd, &items, n, (who, Some(told)), part)? {
                Ok(()) => Ok(freed),
                Err(why) => Err(why.into()),
            },
        )
    }

    /// The last step of a removal, once the kept copy was proved: looks whether all of the item
    /// can go before the first thing of it goes, and removes it. When it cannot go, or not all
    /// of it went, it is in the Safe Bin's books again, held with the reason (Err), and tried
    /// again a day later. `part`: a part of it is gone already. With `who`: what its line of
    /// History says besides, None when the caller writes that line by itself.
    pub(super) fn take_out(
        &self,
        bd: &mut BatchDir,
        items: &Folder,
        n: u32,
        (who, told): (&Who, Option<Told>),
        mut part: bool,
    ) -> Result<Result<(), String>> {
        let s = bd.batch.items[&n].clone();
        let key = n.to_string().into_bytes();
        let why = match disk::open_up(items, &key) {
            Err(why) => why,
            Ok(opened) => {
                if s.state != State::Purging {
                    let mut lines = Vec::new();
                    if s.tries_again() {
                        lines.push(Line::Held {
                            n,
                            at: self.now(),
                            why: "released".into(),
                        });
                    }
                    lines.push(Line::Purging { n, at: self.now() });
                    if let Err(e) = lines.into_iter().try_for_each(|l| bd.add(l)) {
                        opened.as_before(items, &key);
                        return Err(e);
                    }
                    super::failpoint::hit("purge_announced");
                }
                let mut gone = false;
                match disk::remove_all(items, &key, &mut gone) {
                    Ok(()) => {
                        items.sync().ok();
                        bd.add(Line::Purged {
                            n,
                            at: self.now(),
                            by: who.key(),
                            not_found: false,
                            told,
                        })?;
                        return Ok(Ok(()));
                    }
                    Err(e) => {
                        part |= gone;
                        if !gone {
                            opened.as_before(items, &key);
                        }
                        disk::not_removed(e)
                    }
                }
            }
        };
        if bd.batch.items[&n].state == State::Purging {
            self.back_to_bin(bd, &s)?;
        }
        Ok(Err(self.hold_stuck(bd, &s, part, &why)?))
    }

    /// Whether what is left of a folder whose removal was begun is only a part of its kept copy:
    /// each thing in it is there too, at the same path, with the same kind, size and content.
    /// Anything else was added or changed since, and may be nowhere else. Asked once the kept
    /// copy was proved whole: `kept`, where `check_keeper` read it. Err: it cannot be read now.
    pub(super) fn is_part(
        &self,
        root: &Folder,
        items: &Folder,
        key: &[u8],
        kept: Option<&KeptRead>,
    ) -> Result<bool, String> {
        let error = |e| format!("it cannot be compared with its kept copy ({e})");
        let left = items.open(key).map_err(error)?;
        let Some((keeper, _)) = kept else {
            // What a merge left held nothing, and `check_keeper` looked at each empty file.
            return holds_nothing_now(&left).map_err(error);
        };
        let kept = verify::find(root, keeper).map_err(error)?;
        let kept = kept.parent.open(&kept.name).map_err(error)?;
        verify::part_of(&left, &kept)
    }

    /// Holds an item (`s`: as it was before the try) that cannot be removed now, to be tried
    /// again a day later. Gives the reason as it is written down.
    pub(super) fn hold_stuck(
        &self,
        bd: &mut BatchDir,
        s: &ItemState,
        part: bool,
        why: &str,
    ) -> Result<String> {
        let n = s.item.n;
        let why = format!("{}{why}", if part { REST_STAYS } else { CANNOT_GO });
        if s.held.as_ref() == Some(&why) {
            // Said in History already: only the day of this try is written down.
            bd.add(Line::Held {
                n,
                at: self.now(),
                why: why.clone(),
            })?;
        } else if s.held.is_none() || s.tries_again() || part {
            self.hold(bd, n, &why)?;
        }
        // Another reason for the owner to look at it stays: such an item is not tried again.
        Ok(why)
    }

    /// Reads the kept copy of an item again and compares it with the item's own hash. For an
    /// item with no kept copy that holds nothing (what a merge left), checks instead that each
    /// empty file in it still has its empty twin (`twins_at`). `items` and `key` are where the
    /// item is in the Safe Bin. Gives where the kept copy was read and what, for `keeper_as_read`.
    pub fn check_keeper(
        &self,
        conn: Option<&rusqlite::Connection>,
        root: &Folder,
        s: &ItemState,
        items: &Folder,
        key: &[u8],
    ) -> Result<Option<KeptRead>, NotKept> {
        if s.item.keeper_bytes().is_none() {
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
                return one_of(root, s.twin_places(), |at| {
                    empty_twins_there(root, s, items, key, at)?;
                    let inside = twins_of(root, items, key, at)?;
                    // No empty file is in it, and no folder stands where the twins would be: it
                    // hangs on nothing there. The index is asked all the same, as for all that goes.
                    if inside.files == 0 && no_folder_at(root, at) {
                        return match super::unsaved::can_ask(conn) {
                            true => Ok(()),
                            false => Err(NotKept {
                                why: "cannot be checked now".into(),
                                later: true,
                            }),
                        };
                    }
                    super::unsaved::may_keep(conn, root, at, true, &inside).map_err(|e| NotKept {
                        why: format!("the folder with its empty files, {}, {e}", lossy(at)),
                        later: e.later,
                    })
                })
                .unwrap_or_else(|| {
                    let why =
                        "the place of its empty files' twins is written wrongly in the Safe Bin";
                    Err(why.to_string().into())
                })
                .map(|()| None);
            }
            return Err("it is the only copy".to_string().into());
        }
        // Each place it can be at is read as if it were the only one: the item goes only when
        // what stands there reads equal.
        one_of(root, s.kept_places(), |at| {
            let content = self.read_keeper(conn, root, s, at)?;
            Ok(Some((at.to_vec(), content)))
        })
        .unwrap_or_else(|| Err("it is the only copy".to_string().into()))
    }

    /// The kept copy of an item, read at `keeper` and compared with the item's own hash.
    fn read_keeper(
        &self,
        conn: Option<&rusqlite::Connection>,
        root: &Folder,
        s: &ItemState,
        keeper: &[u8],
    ) -> Result<verify::Content, NotKept> {
        let look = Look {
            now: self.now(),
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: None,
        };
        let found = verify::find(root, keeper)
            .map_err(|_| format!("its kept copy, {}, is gone", lossy(keeper)))?;
        let want = if s.item.is_folder() {
            Kind::Folder
        } else {
            Kind::File
        };
        if found.stat.kind != want {
            return Err(format!("its kept copy, {}, was replaced", lossy(keeper)).into());
        }
        match verify::content(&found.parent, &found.name, &found.stat, &look) {
            Ok(c) if hex::encode(&c.hash) == s.item.hash => {
                let folder = want == Kind::Folder;
                super::unsaved::may_keep(conn, root, keeper, folder, &c)
                    .map(|()| c)
                    .map_err(|e| NotKept {
                        why: format!("its kept copy, {}, {e}", lossy(keeper)),
                        later: e.later,
                    })
            }
            Ok(_) => Err(format!("its kept copy, {}, has changed", lossy(keeper)).into()),
            Err(why) => {
                Err(format!("its kept copy, {}, cannot be checked: {why}", lossy(keeper)).into())
            }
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
        if s.state == State::Purging {
            return refuse(
                "Its removal for good was begun before, and is finished later by itself.",
            );
        }
        if s.state != State::Moved {
            return refuse("That item is not in the Safe Bin.");
        }
        let mut path = lossy(&s.item.path_bytes());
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
        let read = now_in_bin.and_then(|st| verify::content(&items, &key, &st, &look).ok());
        let whole = (read.as_ref()).is_some_and(|c| hex::encode(&c.hash) == s.item.hash);
        // What is left of a folder whose removal was cut (`remove_one`).
        let part = !whole && s.removal_begun && s.item.is_folder() && read.is_some();
        let item_ok = whole || part;
        let fewer = read.as_ref().is_some_and(|c| c.files < s.item.files);
        let named = now_in_bin.is_some_and(|st| st.kind == Kind::File && st.nlink > 1);
        if part && fewer {
            path = format!("What is left of {path} (a part of it is gone already)");
        }
        let changed = || {
            let why = format!("{CHANGED}, so what it holds now may be nowhere else");
            Err(why.into())
        };
        let keeper = if item_ok {
            self.check_keeper(self.healthy_db().as_ref(), &root, s, &items, &key)
                .and_then(|kept| {
                    if part
                        && !self
                            .is_part(&root, &items, &key, kept.as_ref())
                            .unwrap_or(false)
                    {
                        return changed();
                    }
                    Ok(())
                })
        } else {
            changed()
        };
        Ok(match keeper {
            Ok(_) if holds_nothing(s) && s.item.keeper.is_none() => (
                "delete for good".into(),
                format!(
                    "{path} will be removed for good. This cannot be undone. It holds nothing: only empty folders and empty files."
                ),
            ),
            Ok(_) if named => (
                "delete for good".into(),
                format!(
                    "{path} will be removed for good. This cannot be undone. It is a second name: the same file stays under another name, so no space is freed."
                ),
            ),
            Ok(_) => (
                "delete for good".into(),
                format!(
                    "{path} will be removed for good. This cannot be undone. Its kept copy was checked and is fine."
                ),
            ),
            // Nobody could be asked: nobody can say that it is the last copy.
            Err(why) if why.later => {
                return refuse(format!(
                    "{path} stays in the Safe Bin: {why}. Try again later."
                ));
            }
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
        let conn = self.healthy_db();
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let read_only = root.is_read_only().unwrap_or(true);
        if !read_only && let Some(bin) = self.bin(&root, false)? {
            self.settle_put_backs(&root, &bin, conn.as_ref())?;
        }
        // The words are worked out again under the lock, so a kept copy that went in the
        // meantime is noticed: then only "delete the last copy" goes on.
        let (words, warning) = self.delete_words(batch, n)?;
        if typed.trim() != words {
            return refuse(format!("{warning} To go on, type \"{words}\"."));
        }
        if read_only {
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
        let freed = match self.remove_one(conn.as_ref(), &root, &mut bd, n, who, last)? {
            Ok(freed) => freed,
            Err(why) => {
                let again = if why.later { " Try again later." } else { "" };
                return refuse(format!("{path} stays in the Safe Bin: {why}.{again}"));
            }
        };
        super::failpoint::hit("delete_now_line");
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
    /// Due, but the index could not be asked, or the kept copy changed while it was read: they
    /// wait for the next round.
    pub later: i64,
    pub bytes: i64,
    /// The round came to the batches: not when the disk is read-only or there is no Safe Bin.
    #[serde(skip)]
    pub looked: bool,
}

/// Whether a folder holds only folders and empty files.
fn holds_nothing_now(dir: &Folder) -> Result<bool, rustix::io::Errno> {
    for name in dir.names()? {
        let st = dir.stat(&name)?;
        let nothing = match st.kind {
            Kind::Folder => holds_nothing_now(&dir.open(&name)?)?,
            Kind::File => st.size == 0,
            _ => false,
        };
        if !nothing {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Where a kept copy was read, and what was read there.
pub(super) type KeptRead = (Vec<u8>, verify::Content);

/// The first of `places` that `check` finds good. When none is, its first reason, of a place where
/// something stands before one where nothing does; but "ask again later" when that is the answer
/// for any of them, as nobody can say then that the kept copy is gone. None for no places.
fn one_of<T>(
    root: &Folder,
    mut places: Vec<Vec<u8>>,
    check: impl Fn(&[u8]) -> Result<T, NotKept>,
) -> Option<Result<T, NotKept>> {
    if places.len() > 1 {
        places.sort_by_key(|at| verify::find(root, at).is_err());
    }
    let mut said: Option<NotKept> = None;
    for at in &places {
        match check(at) {
            Ok(good) => return Some(Ok(good)),
            Err(why) if said.as_ref().is_none_or(|s| why.later && !s.later) => said = Some(why),
            Err(_) => {}
        }
    }
    said.map(Err)
}

/// Whether the kept copy still stands as `check_keeper` read it, at the place where it did: a file
/// of a big folder can go or change while the rest of it is read, and nothing else would show
/// that. Asked just before a removal. A difference says only that it must be read again, so
/// nothing is held for it.
pub(super) fn keeper_as_read(root: &Folder, read: Option<&KeptRead>) -> Result<(), NotKept> {
    let Some((keeper, read)) = read else {
        return Ok(());
    };
    match verify::find(root, keeper) {
        Ok(f) if verify::as_read(&f.parent, &f.name, read) => Ok(()),
        _ => Err(NotKept {
            why: format!(
                "its kept copy, {}, changed while it was read",
                lossy(keeper)
            ),
            later: true,
        }),
    }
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
    let mut todo = crate::below::Below::default();
    let mut next = Some(dir.open(name)?);
    while let Some(at) = next {
        let mut below = Vec::new();
        for n in at.names()? {
            let st = at.stat(&n)?;
            match st.kind {
                Kind::File => {
                    files
                        .entry((st.dev, st.ino))
                        .or_insert((0, st.nlink, st.size))
                        .0 += 1;
                }
                Kind::Folder => below.push(n),
                _ => {}
            }
        }
        todo.add(at, below);
        next = match todo.pop() {
            Some((up, n)) => Some(up.open(&n)?),
            None => None,
        };
    }
    Ok(files
        .values()
        .filter(|(inside, nlink, _)| nlink <= inside)
        .map(|f| f.2)
        .sum())
}

/// For a folder a merge left with empty files in it: each still has its empty twin at `at` in the
/// folder that stays (followed through renames), by the rule that chose the folder. Otherwise
/// that empty file is the last of its name, and the folder is held.
fn empty_twins_there(
    root: &Folder,
    s: &ItemState,
    items: &Folder,
    key: &[u8],
    at: &[u8],
) -> Result<(), String> {
    let mut below = Vec::new();
    match super::leftovers::leftovers(root, items, key, &s.item.path_bytes(), at, &[], &mut below) {
        Ok(0) => Ok(()),
        Ok(_) => Err(format!(
            "an empty file in it has no empty twin in {} any more, so it is the last of its name",
            lossy(at)
        )),
        Err(e) => Err(format!("its empty files cannot be checked ({e})")),
    }
}

/// The empty twins in the folder `at` of all empty files below `key` of `items` (which
/// `empty_twins_there` found there), by device and inode: whether one of them may not be saved is
/// asked of each.
fn twins_of(root: &Folder, items: &Folder, key: &[u8], at: &[u8]) -> Result<Content, String> {
    let cannot = |e: rustix::io::Errno| format!("its empty files cannot be checked ({e})");
    let mut out = Content::default();
    let mut todo = crate::below::Below::default();
    let mut next = Some((items.open(key).map_err(cannot)?, at.to_vec()));
    while let Some((dir, at)) = next {
        let mut below = Vec::new();
        for name in dir.names().map_err(cannot)? {
            let there = crate::paths::join(&at, &name);
            match dir.stat(&name).map_err(cannot)?.kind {
                Kind::Folder => below.push((name, there)),
                _ => {
                    let twin = verify::find(root, &there).map_err(cannot)?.stat;
                    out.files += 1;
                    out.inodes.insert((twin.dev, twin.ino));
                }
            }
        }
        todo.add(dir, below);
        next = match todo.pop() {
            Some((up, (name, at))) => Some((up.open(&name).map_err(cannot)?, at)),
            None => None,
        };
    }
    Ok(out)
}

/// Whether surely no folder stands at `path`: nothing, a file or a link, there or on the way.
fn no_folder_at(root: &Folder, path: &[u8]) -> bool {
    use rustix::io::Errno;
    match verify::find(root, path) {
        Ok(f) => f.stat.kind != Kind::Folder,
        Err(e) => matches!(e, Errno::NOENT | Errno::NOTDIR | Errno::LOOP),
    }
}
