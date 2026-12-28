//! Delete on a drive (T8; brief 18 e, f; route plan section 1): the chosen things go to the
//! drive's own Safe Bin, as only copies kept until they are deleted by hand. The owner's only.
//!
//! Every delete on a drive runs as the delete job (`file_jobs` action `delete`, `drive_from`
//! set), whatever its size, so the busy checks of Eject, Read-only, deploy and undo see it.
//! Its Plan is the `file_jobs` row itself (state `planned`); it is never a `cleanup_plans` row,
//! so the older program (after an undo of the deploy) can never press it as an Archive delete:
//! its own run refuses every change on a drive.

use super::plan::{Plan, RefWire, Thing};
use super::refs::resolve_for;
use super::{Action, NewJob, State, held_drive, load, undo_copy};
use crate::drives::bin::{self, MovedIn};
use crate::drives::change;
use crate::places::{self, Ctx, Place, Ref};
use crate::safe::manifest;
use crate::safe::{Engine, Refusal, Who, count, size_words};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The plan id the page gets for a delete on a drive: "drive-<file job id>".
pub const ID_WORD: &str = "drive-";
/// The words of a delete Plan on a drive (brief 18 e, f).
pub const NO_RESTORE: &str =
    "This drive has no restore points. The Safe Bin on the drive is the way back.";
pub const STAYS: &str = "It stays in this drive's Safe Bin until you delete it.";
pub const IN_DRIVE_BIN: &str = "This is in the drive's Safe Bin already. To remove it for good, use Delete now on the Safe Bin page. Nothing was changed.";
/// At most this many names are counted for a Plan's words; past it the count says "at least".
const MOST_COUNTED: usize = 200_000;

/// Why a thing stays at the Undo of a copy whose journal does not name it any more.
const NOT_KNOWN: &str = "TidyDrive's own list of what the copy made cannot be read now";

/// Said in History when an Undo on a drive moved only a part.
pub(super) const UNDO_PART: &str =
    " This was an Undo, in part: what stayed can be undone again from the line it undoes.";

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// Whether a delete names things on a drive (or in a drive's Safe Bin).
pub fn names_a_drive(things: &[RefWire], pick_base: Option<&RefWire>) -> bool {
    things
        .iter()
        .chain(pick_base)
        .any(|w| w.place.starts_with("drive:") || w.place.starts_with("bin:"))
}

/// Files and bytes below a folder as the drive holds it now; `true` when all were counted.
pub(super) fn count_below(
    dir: &crate::fsread::Folder,
    dev: i64,
    seen: &mut usize,
) -> (i64, i64, bool) {
    let mut files = 0;
    let mut bytes = 0;
    let Ok(names) = dir.names() else {
        return (0, 0, false);
    };
    let mut whole = true;
    for name in names {
        *seen += 1;
        if *seen > MOST_COUNTED {
            return (files, bytes, false);
        }
        let Ok(f) = dir.stat(&name) else {
            whole = false;
            continue;
        };
        if f.dev != dev {
            continue;
        }
        match f.kind {
            crate::fsread::Kind::File => {
                files += 1;
                bytes += f.size;
            }
            crate::fsread::Kind::Folder => {
                if let Ok(sub) = dir.open_folder(&name) {
                    let (a, b, w) = count_below(&sub, dev, seen);
                    files += a;
                    bytes += b;
                    whole &= w;
                } else {
                    whole = false;
                }
            }
            _ => {}
        }
    }
    (files, bytes, whole)
}

impl Engine {
    /// The Plan of a delete on a drive, kept as a `planned` file job, in the words and shape of
    /// a Safe Bin Plan (`web_safe::plan_json`).
    pub fn drive_delete_plan(
        &self,
        conn: &Connection,
        who: &Who,
        wires: &[RefWire],
        pick: Option<&super::plan::PickWire>,
        days: i64,
    ) -> Result<Value> {
        if !who.is_owner() {
            return Err(Refusal::not_allowed(format!(
                "Only {} can change things on a drive. Nothing was changed.",
                self.owner()
            ))
            .into());
        }
        // Ticks: the whole things around what was unticked (`delete_pick`, as in the Archive).
        let picked = pick
            .map(|p| self.delete_pick(conn, who, wires, p))
            .transpose()?;
        let wires = picked.as_deref().unwrap_or(wires);
        if !manifest::CHOICES.contains(&days) {
            return Err(refused(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            ));
        }
        let refs: Vec<Ref> = wires.iter().map(RefWire::parse).collect::<Result<_, _>>()?;
        let mut key: Option<String> = None;
        for r in &refs {
            match r.place() {
                Place::Drive(k) => match &key {
                    None => key = Some(k.clone()),
                    Some(other) if other != k => {
                        return Err(refused(
                            "Choose things of one drive at a time. Nothing was changed.",
                        ));
                    }
                    _ => {}
                },
                Place::DriveBin(_) => return Err(refused(IN_DRIVE_BIN)),
                Place::Bin => return Err(refused(super::things::IN_THE_BIN)),
                // A share's thing with a drive's (after the merge of T9, ruling BT.2.11): its
                // key is never a drive's, and nothing on a share is ever changed (MUST a).
                Place::Share(_) => return Err(refused(crate::shares::NO_CHANGE)),
                Place::Archive => {
                    return Err(refused(
                        "Choose things of the Archive or of one drive, not both. Nothing was changed.",
                    ));
                }
            }
        }
        let Some(key) = key else {
            return Err(refused("Choose something first."));
        };
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let found = resolve_for(&cx, Action::Delete, &refs, None)?;
        let mut things = Vec::new();
        let (mut files, mut bytes, mut folders) = (0i64, 0i64, 0i64);
        let mut items = Vec::new();
        for (w, open) in wires.iter().zip(&found.things) {
            if !open.writable {
                return Err(refused(change::ALLOW_FIRST));
            }
            let mut t = Thing::of(w, open)?;
            let (f, b) = match &open.thing {
                places::Thing::File(v) => (1, v.facts.size),
                places::Thing::Folder(dir) => {
                    folders += 1;
                    // The run takes the folder only while it holds just this (ruling CQ 3).
                    let found = held_drive::look(dir, open.dev, open.fs_kind);
                    if !found.whole {
                        return Err(refused(format!(
                            "Not all of what is in {} can be looked at, so it cannot go to the Safe Bin as a whole. Nothing was changed.",
                            open.shown
                        )));
                    }
                    t.held = Some(found.held);
                    (found.files, found.bytes)
                }
            };
            files += f;
            bytes += b;
            items.push(json!({
                "group": 0, "kind": if t.folder { "folder" } else { "file" }, "path": open.shown,
                "files": f, "bytes": b, "confidence": "only", "keep": null, "role": "only",
            }));
            things.push(t);
        }
        let first = self.earlier_moves(conn, who)? < 3;
        let typed_why = super::things::things_typed_why(
            first,
            files > crate::safe::folder::TYPED_FILES,
            false,
            files > 1,
        );
        let what = if things.iter().all(|t| !t.folder) {
            count(things.len() as i64, "file", "files")
        } else if things.iter().all(|t| t.folder) {
            count(things.len() as i64, "folder", "folders")
        } else {
            count(things.len() as i64, "thing", "things")
        };
        let text = format!(
            "{what} ({}, {}) can go to this drive's Safe Bin, kept until you delete it.",
            count(files, "file", "files"),
            size_words(bytes)
        );
        let notes = vec![
            STAYS.to_string(),
            NO_RESTORE.to_string(),
            format!(
                "The space ({}) is freed on the drive only when you delete them from its Safe Bin.",
                size_words(bytes)
            ),
        ];
        let button = format!("Move {what} to the drive's Safe Bin");
        let plan = Plan {
            by: who.key(),
            action: Action::Delete,
            things,
            to: None,
            name: None,
            days: Some(manifest::NEVER),
            instant: false,
            needs_dialog: true,
            typed: !typed_why.is_empty(),
            button: button.clone(),
            lines: notes.clone(),
            files,
            bytes,
            counting: false,
            problem: String::new(),
            left_out: Vec::new(),
            undo_of: None,
            undo_part: false,
            names: Vec::new(),
            leaves_hidden: false,
            enters_hidden: false,
            arrive_as: Vec::new(),
            taken: Default::default(),
            clashes: Vec::new(),
            free: None,
            free_on_drive: false,
            rest_of: None,
            own: Vec::new(),
            layout: Vec::new(),
            upload: None,
        };
        let body = serde_json::to_value(&plan)?;
        let place = format!("drive:{key}");
        let id = self.store_files_plan(
            conn,
            who,
            &NewJob {
                action: Action::Delete,
                body: &body,
                place_from: &place,
                place_to: &place,
                drive_from: &key,
                drive_to: &key,
                files,
                bytes,
            },
        )?;
        let expires: i64 =
            conn.query_row("SELECT expires FROM file_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        let n_items = items.len();
        items.truncate(100);
        Ok(json!({
            "id": format!("{ID_WORD}{id}"), "expires": expires, "text": text,
            "onlyCopies": {"files": files, "bytes": bytes},
            "files": files, "bytes": bytes, "folders": folders, "groups": 1,
            "retentionDays": manifest::NEVER, "onlyCopy": true, "needsDialog": true,
            "button": button, "typed": plan.typed, "typedWhy": typed_why, "keptIn": [],
            "ask": "things", "notes": notes, "folder": null, "leftOut": [], "leftOutCount": 0,
            "items": items, "itemsCount": n_items, "place": place,
        }))
    }

    /// The press of a delete Plan on a drive: the same person, not expired, not used, the
    /// button and the typed word. The job then waits for the worker. Gives its id and words.
    pub fn drive_delete_press(
        &self,
        conn: &Connection,
        who: &Who,
        word: &str,
        confirm: &str,
        typed: &str,
    ) -> Result<(i64, String)> {
        let id: i64 = word
            .strip_prefix(ID_WORD)
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| refused("That is not a Plan TidyDrive made. Make a Plan first."))?;
        let Some(job) = load(conn, id)? else {
            return Err(refused(
                "That is not a Plan TidyDrive made. Make a Plan first.",
            ));
        };
        if job.action != Action::Delete || job.drive_from.is_empty() {
            return Err(refused(
                "That is not a Plan TidyDrive made. Make a Plan first.",
            ));
        }
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        if plan.by != who.key() || !who.is_owner() {
            // As for one that is not there.
            return Err(refused(
                "That is not a Plan TidyDrive made. Make a Plan first.",
            ));
        }
        if job.state != State::Planned {
            return Err(refused("That Plan was used already. Make a new one."));
        }
        if job.expires < self.now() {
            return Err(refused(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            ));
        }
        if confirm != plan.button {
            return Err(refused(format!(
                "This must be confirmed in the Plan, with \"{}\".",
                plan.button
            )));
        }
        if plan.typed && typed.trim() != super::plan::TYPED {
            return Err(refused(
                "Type MOVE in capital letters to confirm this Plan.",
            ));
        }
        // Every thing found again for the owner, as it is now, each the very thing of the Plan.
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        self.found_again(&cx, &plan)?;
        if let Some(why) = self.overlap_of(conn, &plan, Some(id))? {
            return Err(refused(why));
        }
        let started = conn.execute(
            "UPDATE file_jobs SET state='waiting', step='' WHERE id=?1 AND state='planned'",
            [id],
        )?;
        if started == 0 {
            return Err(refused("That Plan was used already. Make a new one."));
        }
        Ok((
            id,
            format!(
                "Moving {} to the drive's Safe Bin. Jobs shows how far it is.",
                count(plan.things.len() as i64, "thing", "things")
            ),
        ))
    }

    /// Writes down which things of a delete on a drive the journal has as in its batch `id`, and
    /// that never came there (`JobBatch::never_came`).
    pub(super) fn note_never_came(
        &self,
        job: &super::FileJob,
        plan: &Plan,
        (batch, id): (&bin::JobBatch, &str),
        lines: &[Value],
    ) -> Result<Vec<usize>> {
        let begun = |l: &Value| l.get("bin_batch").and_then(Value::as_str) == Some(id);
        let at = lines.iter().position(begun).unwrap_or(lines.len());
        let went = (done_of(&lines[at..]).into_iter()).filter(|(_, went)| *went);
        let paths = went.filter_map(|(i, _)| Some((i, plan.things.get(i)?.path_bytes())));
        let out = batch.never_came(&self.history, id, paths.collect())?;
        for i in &out {
            self.files_journal()
                .add(job.id, json!({ NEVER_CAME: i }), self.now())?;
        }
        Ok(out)
    }

    /// The Safe Bin step of a delete on a drive: each thing in turn, under the drive's lock
    /// taken for that thing only, with the drive proven the same before each (brief 18 b, g).
    pub(super) fn drive_delete_step(
        &self,
        conn: &Connection,
        gate: &crate::gate::Gate,
        job: &super::FileJob,
    ) -> Result<()> {
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        let key = job.drive_from.clone();
        // What a step cut by a stop of the program did already (by the journal).
        let lines = self.files_journal().lines(job.id);
        // The device of the Plan, until the job has waited for its drive: a stick plugged in
        // again gets a new device number; its UUID, the helper's word and the probe decide.
        let dev = (!super::copy_sides::has_waited(&lines))
            .then(|| plan.things.first().map(|t| t.dev))
            .flatten();
        let mut done = done_of(&lines);
        let batch_id = lines.iter().rev().find_map(|l| {
            l.get("bin_batch")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let who_name = job.who.name.clone();
        let made = match plan.undo_of {
            Some(of) => self.made_now(conn, of)?,
            None => Default::default(),
        };
        // The drive held for the step: identity and probe once at its start (planning BT.1
        // 10), each thing then under the drive's lock with the drive checked again.
        let held = change::JobDrive::start(&self.config, &key, dev)?;
        let mut batch: Option<bin::NewBatch> = None;
        if let Some(id) = &batch_id {
            // The batch of a step cut short goes on: its manifest already holds what moved.
            let _l = held.file(&self.config)?;
            let b = bin::JobBatch::open(&held.top, id)?;
            // What was said to be in the bin, and is not, is asked for again.
            let again = self.note_never_came(job, &plan, (&b, id), &lines)?;
            batch = b.there();
            if !again.is_empty() {
                done.retain(|i, _| !again.contains(i));
                let (files, bytes) = batch.as_ref().map_or((0, 0), |b| b.held());
                conn.execute(
                    "UPDATE file_jobs SET done_files=?2, done_bytes=?3 WHERE id=?1",
                    params![job.id, files, bytes],
                )?;
            }
        }
        let (mut moved_files, mut moved_bytes, mut stays) = (0i64, 0i64, Vec::new());
        for l in &lines {
            if let Some(why) = l.get("bin_stayed").and_then(Value::as_str) {
                stays.push(why.to_string());
            }
        }
        // The Undo of a move to this drive can have waited long: each copy goes only while its
        // original still stands, asked just before it goes, not only at the press.
        let across = self.undo_of_across(conn, &plan)?;
        for (i, t) in plan.things.iter().enumerate() {
            if done.contains_key(&i) {
                continue;
            }
            if gate.stopping() {
                return Err(crate::gate::Stopped.into());
            }
            if super::stop_asked(conn, job.id)? {
                return Err(super::job::StopAsked.into());
            }
            let path = t.path_bytes();
            // It went before the step was cut, and only the journal does not say so yet.
            let went = batch.as_ref().and_then(|b| b.has(&path));
            let asked = match &across {
                Some(a) if went.is_none() => Some(self.copy_goes(conn, a, &path)?),
                _ => None,
            };
            crate::safe::failpoint::slow("undo_copy_asked");
            let _lock = held.file(&self.config)?;
            let top = &held.top;
            let stays_now = match asked {
                Some((None, seen)) => self.still_as_seen(&path, &seen)?,
                Some((why, _)) => why,
                None => None,
            };
            if let Some(why) = stays_now {
                let line = json!({"bin_stayed": why, "bin_done": i});
                self.files_journal().add(job.id, line, self.now())?;
                stays.push(why);
                continue;
            }
            // A file that is not as the Plan showed it (changed on another computer while the
            // drive was away, say) stays where it is (safety review round 1 SHOULD 3).
            let why = match went {
                None if made.does_not_know(&path) => Some(NOT_KNOWN.to_string()),
                None => changed_since_plan(top, t, &path)?,
                Some(_) => None,
            };
            if let Some(why) = why {
                let why = format!("{} stays: {why}.", t.shown);
                self.files_journal().add(
                    job.id,
                    json!({"bin_stayed": why, "bin_done": i}),
                    self.now(),
                )?;
                stays.push(why);
                continue;
            }
            let nb = match &mut batch {
                Some(b) => b,
                None => {
                    let bin = top.bin(true)?.ok_or_else(|| refused(change::BIN_ODD))?;
                    let b = bin::new_batch(
                        top,
                        &bin,
                        self.now(),
                        &job.who.key,
                        &format!("{}{}", ID_WORD, job.id),
                    )?;
                    self.files_journal()
                        .add(job.id, json!({"bin_batch": b.b.id}), self.now())?;
                    batch.insert(b)
                }
            };
            let mut line = json!({"bin_done": i});
            // A folder goes only as the Plan showed it: looked at before it is read and once more
            // just before it moves (ruling CQ 3).
            let as_planned = |parent: &crate::safe::disk::Folder, name: &[u8]| {
                held_drive::why_it_stays(
                    t.held.as_ref(),
                    parent,
                    name,
                    top.dev(),
                    top.part.fs_kind,
                    &t.shown,
                )
            };
            let check: Option<&bin::FolderCheck> = if t.folder { Some(&as_planned) } else { None };
            // The Undo of a copy or an upload takes only what that made, by content: a file, and
            // each file in a folder. A folder with anything else in it reads as no digest.
            let expect = if went.is_some() {
                None
            } else if t.folder && made.of_a_copy() {
                let dir = (top.top.open_names(&crate::drives::split_all(&path))).ok();
                let digest = dir.and_then(|d| undo_copy::digest_as_made(&d, &path, &made.hashes));
                Some(digest.map(hex::encode).unwrap_or_default())
            } else {
                made.hashes.get(&path).cloned()
            };
            let did = match went {
                Some(went) => went,
                None => nb.move_in(top, &path, self.now(), expect.as_deref(), check)?,
            };
            match did {
                MovedIn::Moved { files, bytes } => {
                    moved_files += files;
                    moved_bytes += bytes;
                }
                MovedIn::Stays(why) => {
                    let why = format!("{} stays: {why}.", t.shown);
                    line["bin_stayed"] = json!(why);
                    stays.push(why);
                }
            }
            crate::drives::note_changed(
                conn,
                &Place::Drive(key.clone()),
                crate::shield::parent(&path),
            )?;
            self.files_journal().add(job.id, line, self.now())?;
            conn.execute(
                "UPDATE file_jobs SET done_files=done_files+?2, done_bytes=done_bytes+?3 WHERE id=?1",
                params![job.id, moved_files, moved_bytes],
            )?;
            (moved_files, moved_bytes) = (0, 0);
        }
        drop(held);
        let Some(nb) = batch else {
            return Ok(());
        };
        let b = nb.close(self.now())?;
        let moved: Vec<&manifest::ItemState> = b
            .batch
            .items
            .values()
            // Also what was put back or deleted for good while this ran: it went.
            .filter(|s| s.moved_at.is_some())
            .collect();
        let files: i64 = moved.iter().map(|s| s.item.files).sum();
        let bytes: i64 = moved.iter().map(|s| s.item.bytes).sum();
        let name =
            super::copy_sides::named_in(&lines, &key).unwrap_or_else(|| self.drive_name(&key));
        let mut text = if moved.is_empty() {
            format!(
                "Nothing was moved to the drive's Safe Bin. All that {who_name} chose on {name} stayed where it was."
            )
        } else {
            format!(
                "{who_name} moved {} ({}) on {name} to the drive's Safe Bin, kept until it is deleted by hand.",
                count(files, "file", "files"),
                size_words(bytes)
            )
        };
        if !stays.is_empty() {
            text.push_str(&format!(
                " {} stayed: {}",
                count(stays.len() as i64, "thing", "things"),
                stays.iter().take(3).cloned().collect::<Vec<_>>().join(" ")
            ));
            if stays.len() > 3 {
                text.push_str(&format!(" And {} more.", stays.len() - 3));
            }
        }
        // An Undo that left something: only what went is undone, as in the Archive.
        let went: Vec<Vec<u8>> = moved.iter().map(|s| s.item.path_bytes()).collect();
        let mut detail = json!({"place": format!("bin:{key}"), "files": files, "bytes": bytes,
                                "job": job.id, "stayed": stays});
        text.push_str(say_undo(&mut detail, &plan, &went));
        // Written once, keyed by the job (planning P5-2; code review round 1 MUST 4): a line
        // written before a stop of the program is used again at the next start.
        let written: Option<String> = conn
            .query_row(
                "SELECT text FROM history WHERE kind='moved' AND json_extract(detail,'$.job')=?1
                   AND json_extract(detail,'$.partly') IS NULL AND at>=?2 ORDER BY seq LIMIT 1",
                [job.id, job.created],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(written) = written {
            self.files_journal().add(
                job.id,
                json!({"bin_words": written, "bin_files": files, "bin_bytes": bytes}),
                self.now(),
            )?;
            return Ok(());
        }
        let at = self.now();
        (self.history).add(Some(conn), at, &who_name, "moved", &b.id, &text, detail)?;
        crate::safe::failpoint::hit("drive_line_between");
        self.files_journal().add(
            job.id,
            json!({"bin_words": text, "bin_files": files, "bin_bytes": bytes}),
            self.now(),
        )?;
        Ok(())
    }

    /// A delete Plan on a drive made by an Undo of something made there: its History line will
    /// name the line it undoes (`undone_map` reads it).
    /// `part`: it takes only some of what that line made.
    pub(super) fn mark_drive_undo(
        &self,
        conn: &Connection,
        word: &str,
        of: i64,
        part: bool,
    ) -> Result<()> {
        let id: i64 = word
            .strip_prefix(ID_WORD)
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| refused("That is not a Plan TidyDrive made."))?;
        let Some(job) = load(conn, id)? else {
            return Err(refused("That is not a Plan TidyDrive made."));
        };
        let mut plan: Plan = serde_json::from_value(job.body)?;
        plan.undo_of = Some(of);
        plan.undo_part = part;
        plan.typed = false;
        conn.execute(
            &format!(
                "UPDATE file_jobs SET body=?2 WHERE id=?1 AND state='planned' AND NOT {}",
                super::AWAY_ROW
            ),
            params![id, serde_json::to_string(&plan)?],
        )?;
        Ok(())
    }

    /// The name of a place's disk, for the words of what may not be saved on it.
    pub(crate) fn disk_name(&self, place: &str) -> String {
        match crate::places::Place::parse(place) {
            Some(crate::places::Place::Drive(key)) => self.drive_name(&key),
            _ => self.config.root.name.clone(),
        }
    }

    /// A drive's name as the helper says it, for words. When it is away: the name it was last
    /// listed with, else the one its last scan kept; "the drive" only when none is known
    /// (code review round 1 MUST 3). Never called with a drive's lock held.
    pub(crate) fn drive_name(&self, key: &str) -> String {
        if let Ok(p) = change::part_now(&self.config, key, change::FRESH_JOB) {
            return p.label;
        }
        if let Some(name) = change::name_known(key) {
            return name;
        }
        crate::db::open(&self.config.db_path())
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT label FROM drive_scans WHERE drive=?1 AND label<>'' ORDER BY id DESC LIMIT 1",
                    [key],
                    |r| r.get::<_, String>(0),
                )
                .ok()
            })
            .unwrap_or_else(|| "the drive".into())
    }
}

/// Said before anything is removed from a drive's Safe Bin for good.
pub const NOT_CHECKED: &str = "TidyDrive did not check whether another copy of it is anywhere, in the Archive or elsewhere: this may be the only one.";
/// The words typed for Delete now and Empty of a drive's Safe Bin.
pub const DELETE_WORDS: &str = "delete for good";
/// Said when something was done in a drive's Safe Bin and its line of History was refused. (The
/// batch stays, and its line is written at a later change of the drive.)
const NOT_WRITTEN: &str = " This could not be written to History now.";
/// The History kind of the line before an Empty of a drive's Safe Bin; its end is a `purged` one.
pub const EMPTYING: &str = "emptying";
/// Said to a page from before Empty and Delete now named what they showed.
pub const OLD_PAGE: &str = "This page is old and does not say what it showed. Load the page again and press once more. Nothing was removed.";

impl Engine {
    /// The owner only, for every change on a drive.
    pub fn only_owner_on_drives(&self, who: &Who) -> Result<()> {
        if who.is_owner() {
            return Ok(());
        }
        Err(Refusal::not_allowed(format!(
            "Only {} can change things on a drive. Nothing was changed.",
            self.owner()
        ))
        .into())
    }

    /// Before anything else is done for a page of a drive's Safe Bin: the drive is the one it
    /// showed. Asked again under the drive's lock (`bin::as_shown`).
    fn drive_as_shown(&self, key: &str, mark: &str) -> Result<()> {
        let part = change::part_now(&self.config, key, change::FRESH)?;
        if crate::drives::mark::same_here(mark, &part) {
            Ok(())
        } else {
            Err(refused(crate::drives::mark::OTHER_PLUG))
        }
    }

    /// The end line of a removal, and what is said when it cannot be written: the things are
    /// gone all the same, so the count is never lost. Whether it is written.
    fn removal_told(
        &self,
        conn: &Connection,
        who: &Who,
        batch: &str,
        text: &mut String,
        d: Value,
    ) -> bool {
        let name = who.name(self.owner());
        let at = self.now();
        let wrote = (self.history).add(Some(conn), at, &name, "purged", batch, text, d);
        if let Err(e) = &wrote {
            tracing::error!(problem = %format!("{e:#}"), said = %text, "a removal on a drive was not written to History");
            text.push_str(NOT_WRITTEN);
        }
        wrote.is_ok()
    }

    /// One run on a drive's Safe Bin in the request (Put back, Delete now, Empty): the owner
    /// only, the helper asked first with no lock held, the bin marked busy for Eject and
    /// Read-only, the drive's lock and identity per item (BT.1 9: it runs to its end when the
    /// page goes away, as the request's own thread goes on). `mark`: of the drive the page showed,
    /// compared before anything is changed.
    fn on_drive_bin<T>(
        &self,
        conn: &Connection,
        who: &Who,
        key: &str,
        mark: Option<&str>,
        f: impl FnOnce(&crate::drives::change::DriveTop) -> Result<T>,
    ) -> Result<T> {
        self.only_owner_on_drives(who)?;
        match mark {
            Some(mark) => self.drive_as_shown(key, mark)?,
            None => change::part_now(&self.config, key, change::FRESH).map(|_| ())?,
        }
        let _busy = change::bin_busy(key);
        let (_lock, mut top) = change::begin(&self.config, key, change::FRESH, None)?;
        if let Some(mark) = mark {
            bin::as_shown(&top, mark)?;
        }
        let settled = change::settle_removals(&self.config, key, &top);
        top.just_held.extend(settled.held);
        let out = f(&top);
        // Not after a failure: a History line that was not written is made from the batch.
        if out.is_ok() {
            bin::tidy(&self.config, Some(conn), &top, self.now(), false);
        }
        out
    }

    /// Put back of one item of a drive's Safe Bin, with its History line. `mark`: of the drive the
    /// page showed.
    pub fn drive_put_back(
        &self,
        conn: &Connection,
        who: &Who,
        key: &str,
        batch: &str,
        n: u32,
        mark: Option<&str>,
    ) -> Result<bin::CameBack> {
        let by = who.key();
        let back = self.on_drive_bin(conn, who, key, mark, |top| {
            let mut back = bin::put_back(conn, top, key, batch, n, &by, self.now())?;
            let who_name = who.name(self.owner());
            let text = format!("{who_name} put back on {}: {}", top.part.label, back.words);
            let detail = json!({"place": format!("bin:{key}"), "n": n});
            let at = self.now();
            // It is back all the same. The batch knows of the line, and gives it later.
            if let Err(e) =
                (self.history).add(Some(conn), at, &who_name, "put_back", batch, &text, detail)
            {
                tracing::error!(problem = %format!("{e:#}"), said = %text, "a put back on a drive was not written to History");
                back.words.push_str(NOT_WRITTEN);
            }
            Ok(back)
        })?;
        crate::drives::note_changed(conn, &Place::Drive(key.to_string()), b"")?;
        Ok(back)
    }

    /// The words to type for Delete now of an item of a drive's Safe Bin, and the warning. Only
    /// reads the Safe Bin: a removal that was cut off is not finished for a question.
    pub fn drive_delete_words(
        &self,
        who: &Who,
        key: &str,
        batch: &str,
        n: u32,
    ) -> Result<(String, String)> {
        self.only_owner_on_drives(who)?;
        let (_lock, top) = change::begin(&self.config, key, change::FRESH, None)?;
        let bin = (top.bin(false)?).ok_or_else(|| refused(bin::NOT_IN_BIN))?;
        let (rows, _) = bin::rows(&bin)?;
        let row = (rows.iter())
            .find(|r| r.batch == batch && r.n == n && !r.purging)
            .ok_or_else(|| refused(bin::NOT_IN_BIN))?;
        let path = crate::safe::lossy(&row.path);
        // The page is from before that, and did not show why it stays.
        if top.just_held.iter().any(|(b, i)| b == batch && *i == n) {
            return Err(refused(bin::held_just_now(&path, row.held.as_deref())));
        }
        Ok((
            DELETE_WORDS.to_string(),
            format!(
                "{path} will be removed from the drive for good. This cannot be undone. {NOT_CHECKED}"
            ),
        ))
    }

    /// Delete now of one item of a drive's Safe Bin, with its History line. `held`: the mark of the
    /// reason to stay that the page showed, if any.
    #[allow(clippy::too_many_arguments)]
    pub fn drive_delete_now(
        &self,
        conn: &Connection,
        who: &Who,
        key: &str,
        batch: &str,
        n: u32,
        typed: &str,
        mark: Option<&str>,
        held: Option<&str>,
    ) -> Result<String> {
        self.only_owner_on_drives(who)?;
        let mark = mark.ok_or_else(|| refused(OLD_PAGE))?;
        self.drive_as_shown(key, mark)?;
        let (words, warning) = self.drive_delete_words(who, key, batch, n)?;
        if typed.trim() != words {
            return Err(refused(format!("{warning} To go on, type \"{words}\".")));
        }
        let by = who.key();
        self.on_drive_bin(conn, who, key, Some(mark), |top| {
            let gone = bin::delete_now(top, batch, n, held, &by, self.now())?;
            let name = &top.part.label;
            let (path, by) = (&gone.path, who.name(self.owner()));
            let mut detail = json!({"place": format!("bin:{key}"), "n": n});
            let mut text = match &gone.rest {
                None if gone.not_found => {
                    detail["bytes"] = json!(0);
                    detail["not_found"] = json!(true);
                    bin::off_list_words(path, name, &by)
                }
                None => {
                    detail["bytes"] = json!(gone.bytes);
                    let size = size_words(gone.bytes);
                    format!("{by} removed {path} ({size}) for good from the Safe Bin of {name}.")
                }
                Some(why) => {
                    detail["in_part"] = json!(true);
                    format!(
                        "{by} removed a part of {path} for good from the Safe Bin of {name}. The rest stays there and cannot be removed now: {why}."
                    )
                }
            };
            self.removal_told(conn, who, batch, &mut text, detail);
            if gone.rest.is_some() {
                return Err(refused(text));
            }
            Ok(text)
        })
    }

    /// "Empty this drive's Safe Bin" (brief 18 q): every item TidyDrive moved there that the page
    /// showed (`shown`, and the `mark` of the drive; a page that does not say is refused), for good, with the words typed. What
    /// was deleted since and what is not TidyDrive's stays, and the answer says how much.
    pub fn drive_empty(
        &self,
        conn: &Connection,
        who: &Who,
        key: &str,
        typed: &str,
        shown: Option<&[bin::Shown]>,
        mark: Option<&str>,
    ) -> Result<String> {
        self.only_owner_on_drives(who)?;
        let (Some(shown), Some(mark)) = (shown, mark) else {
            return Err(refused(OLD_PAGE));
        };
        if typed.trim() != DELETE_WORDS {
            return Err(refused(format!(
                "Everything the page showed in this drive's Safe Bin will be removed for good. This cannot be undone. {NOT_CHECKED} To go on, type \"{DELETE_WORDS}\"."
            )));
        }
        self.drive_as_shown(key, mark)?;
        let _busy = change::bin_busy(key);
        let name = self.drive_name(key);
        let press = bin::Press {
            by: &who.key(),
            now: self.now(),
            most: super::refs::MOST_THINGS,
            shown,
            mark,
        };
        // A line first: what a stop of the program cuts off is then still told, as the batches
        // that were emptied leave nothing on the drive.
        let begun = std::cell::Cell::new(false);
        let mut begin = |items: usize, bytes: i64| {
            begun.set(true);
            let text = format!(
                "{} began to empty the Safe Bin of {name}: {} ({}) to remove for good.",
                who.name(self.owner()),
                count(items as i64, "item", "items"),
                size_words(bytes)
            );
            let detail = json!({"place": format!("bin:{key}"), "items": items, "bytes": bytes});
            let who = who.name(self.owner());
            (self.history)
                .add(Some(conn), self.now(), &who, EMPTYING, "", &text, detail)
                .map(|_| ())
                .map_err(|e| {
                    tracing::error!(problem = %format!("{e:#}"), "Empty of a drive's Safe Bin did not begin: no History line");
                    refused("History cannot be written now, so nothing was removed. Look whether the server's disk is full.")
                })
        };
        let (mut text, mut stopped) = (String::new(), false);
        bin::empty(&self.config, conn, key, &press, &mut begin, &mut |out| {
            text = self.emptied_words(who, &name, out);
            if !begun.get() {
                return true;
            }
            stopped = out.stopped.is_some();
            let gone: Vec<Value> = (out.gone.iter())
                .map(|(batch, n)| json!({"batch": batch, "n": n}))
                .collect();
            let detail = json!({"place": format!("bin:{key}"), "items": out.items, "bytes": out.bytes, "left": out.left, "later": out.later, "stuck": out.stuck, "parts": out.parts, "before": out.before, "untold": out.untold, "foreign": out.foreign,
                       "stopped": stopped, "in_part": out.in_part, "missing": out.missing, "gone": gone});
            self.removal_told(conn, who, "", &mut text, detail)
        })?;
        if stopped {
            return Err(refused(text));
        }
        Ok(text)
    }

    /// What Empty says it did.
    fn emptied_words(&self, who: &Who, name: &str, out: &bin::Emptied) -> String {
        let (cut_gone, cut_missing) = (out.cut.removed.len(), out.cut.not_found.len());
        let mut text = if out.items == 0 && out.in_part {
            format!("Emptying the Safe Bin of {name} did not end.")
        } else if out.items == 0 && out.parts > 0 {
            format!("No whole item was removed from the Safe Bin of {name}.")
        } else if out.items == 0 && cut_gone > 0 {
            format!("A removal begun before was finished in the Safe Bin of {name}.")
        } else if out.items == 0
            && (out.stuck > 0
                || out.missing > 0
                || out.before > 0
                || out.untold > 0
                || cut_missing > 0
                || out.stopped.is_some())
        {
            format!("Nothing was removed from the Safe Bin of {name}.")
        } else if out.items == 0 {
            format!(
                "Nothing was removed: what this page showed is not in the Safe Bin of {name} any more."
            )
        } else {
            format!(
                "{} removed {} ({}) for good from the Safe Bin of {name}.",
                who.name(self.owner()),
                count(out.items as i64, "item", "items"),
                size_words(out.bytes)
            )
        };
        if let Some(e) = &out.stopped {
            tracing::warn!(problem = %format!("{e:#}"), "Empty of a drive's Safe Bin stopped part-way");
            text.push_str(&format!(" Then it stopped: {}", why_stopped(e)));
            if out.in_part {
                text.push_str(" 1 more item may be removed in part.");
            }
        }
        if let Some((path, why)) = &out.first_part {
            text.push_str(&if out.parts == 1 {
                format!(" 1 item was removed in part, the rest stays: {path}: {why}.")
            } else {
                format!(
                    " {} items were removed in part, the rest of each stays; the reason is with each. The first is {path}: {why}.",
                    out.parts
                )
            });
        }
        if cut_gone > 0 {
            text.push_str(&format!(
                " {} ({}) of a removal begun before went for good.",
                count(cut_gone as i64, "item", "items"),
                size_words(out.cut.bytes)
            ));
        }
        if cut_missing > 0 {
            text.push_str(&format!(
                " {} whose removal was begun before {} not found on the drive and taken off the list.",
                count(cut_missing as i64, "item", "items"),
                if cut_missing == 1 { "was" } else { "were" }
            ));
        }
        if out.untold > 0 {
            text.push_str(&format!(
                " {} stayed, as this page did not show why {} held: load the page again and look at {} first.",
                count(out.untold as i64, "item", "items"),
                if out.untold == 1 { "it is" } else { "they are" },
                if out.untold == 1 { "it" } else { "them" }
            ));
        }
        if out.before > 0 {
            text.push_str(&format!(
                " {} whose removal was begun before {} not taken now and stayed; the reason is with each.",
                count(out.before as i64, "item", "items"),
                if out.before == 1 { "was" } else { "were" }
            ));
        }
        if out.left > 0 {
            text.push_str(&format!(
                " {} {} left; press Empty again{}.",
                count(out.left as i64, "item", "items"),
                if out.left == 1 { "is" } else { "are" },
                if out.stopped.is_some() {
                    " when the drive can be changed"
                } else {
                    ""
                }
            ));
        }
        if out.later > 0 {
            text.push(' ');
            text.push_str(&crate::safe::back::later_words(out.later));
        }
        if out.missing > 0 {
            text.push_str(&format!(
                " {} that this page showed {} not found on the drive: check the drive. If they are gone, Delete now takes each off the list.",
                count(out.missing as i64, "thing", "things"),
                if out.missing == 1 { "was" } else { "were" }
            ));
        }
        if out.stuck > 0 {
            text.push_str(&format!(
                " {} cannot be removed now and stayed; the reason is with each.",
                count(out.stuck as i64, "item", "items")
            ));
        }
        if out.foreign > 0 {
            text.push_str(&format!(
                " {} in the folder {} not TidyDrive's and stayed as {}.",
                count(out.foreign as i64, "thing", "things"),
                if out.foreign == 1 { "is" } else { "are" },
                if out.foreign == 1 {
                    "it is"
                } else {
                    "they are"
                }
            ));
        }
        text
    }
}

/// A journal line of a thing (by its place in the Plan) that an earlier `bin_done` said was in the
/// drive's Safe Bin, and that never came there. A program from before it passes it by.
const NEVER_CAME: &str = "bin_never_came";

/// The things of a delete on a drive that the journal says are done, by their place in the Plan,
/// and whether each went to the Safe Bin (else it stayed). The last line of a thing counts.
pub(super) fn done_of(lines: &[Value]) -> BTreeMap<usize, bool> {
    let mut out = BTreeMap::new();
    for l in lines {
        let n = |key: &str| l.get(key).and_then(Value::as_u64).map(|n| n as usize);
        if let Some(i) = n("bin_done") {
            out.insert(i, l.get("bin_stayed").is_none());
        }
        if let Some(i) = n(NEVER_CAME) {
            out.remove(&i);
        }
    }
    out
}

/// Writes into the line of a delete on a drive which line it undoes (`undone_map` reads it): all
/// of that line, or the things of `went` (their paths) only, when something of it stayed. The rest
/// can then be undone again, as in the Archive. Nothing when it is no Undo, or nothing went. Gives
/// what the line says of that.
pub(super) fn say_undo(detail: &mut Value, plan: &Plan, went: &[Vec<u8>]) -> &'static str {
    let Some(of) = plan.undo_of.filter(|_| !went.is_empty()) else {
        return "";
    };
    let gone: std::collections::HashSet<&[u8]> = went.iter().map(Vec::as_slice).collect();
    let whole = (plan.things.iter()).all(|t| gone.contains(t.path_bytes().as_slice()));
    detail["of"] = json!(of);
    if whole && !plan.undo_part {
        detail["undo"] = json!(true);
    } else {
        detail["undo_part"] = json!(true);
        detail["items"] = (went.iter())
            .map(|p| json!({"from": hex::encode(p)}))
            .collect();
    }
    if whole { "" } else { UNDO_PART }
}

/// Why a run on a drive's Safe Bin stopped, for words said after some of it was done.
fn why_stopped(e: &anyhow::Error) -> String {
    if let Some(r) = e.downcast_ref::<Refusal>() {
        return r.text.replace(" Nothing was changed.", "");
    }
    if e.downcast_ref::<bin::Gone>().is_some() {
        return "The drive is gone, or it gave an error.".into();
    }
    "The drive refused it.".into()
}

/// Why a thing of a delete on a drive is not as its Plan showed it: a file whose size or
/// modified time differ (the drive's own time grain), or a file where a folder was, or the
/// other way. None when it is as shown, or not there (the Safe Bin step says so).
fn changed_since_plan(top: &change::DriveTop, t: &Thing, path: &[u8]) -> Result<Option<String>> {
    let names = crate::drives::split_all(path);
    let Some((name, above)) = names.split_last() else {
        return Ok(None);
    };
    let st = match top.top.open_names(above).and_then(|p| p.stat(name)) {
        Ok(st) => st,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return Ok(None),
        Err(e) => return Err(bin::away_or(e)),
    };
    let folder = st.kind == crate::safe::disk::Kind::Folder;
    if folder != t.folder {
        return Ok(Some("it is not what the Plan showed any more".into()));
    }
    if !folder
        && (t.size.is_some_and(|n| n != st.size)
            || t.mtime_ns
                .is_some_and(|m| !bin::same_time(top.part.fs_kind, m, st.mtime_ns)))
    {
        return Ok(Some("it changed since the Plan was made".into()));
    }
    Ok(None)
}
