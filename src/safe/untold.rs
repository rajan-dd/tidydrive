//! What a stop of the program kept out of History. A put back and a removal for good are done
//! on the disk first, each written down in the manifest, and get their one History line at the
//! end. The manifest says that this line names the item (`manifest::Told`). So a start that
//! finds such an item in no line writes the line then, in the same words: nothing done in a
//! Safe Bin stays out of History, and nothing is said twice.

use super::back::all_batches;
use super::history::{History, Line};
use super::manifest::{Batch, ItemState, Part, State};
use super::spot::{Place, Spot};
use super::unsaved::{self, Keep};
use super::{Engine, Who, count, lossy, size_words};
use crate::config::Config;
use crate::drives::change::PartNow;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

/// The items that lines of History name as put back, removed, or taken off the list of a drive's
/// Safe Bin: (kind, batch, number).
pub(crate) struct Said(HashSet<(String, String, i64)>);

const PUT_BACK: &str = "put_back";
const PURGED: &str = "purged";
/// Not found on its drive, and so taken off the list (its line is of the kind `purged`).
const OFF_LIST: &str = "off_list";

impl Said {
    fn read(history: &History) -> Result<Said> {
        Ok(Said::of(&history.read_all()?.0))
    }

    fn of(lines: &[Line]) -> Said {
        let mut out = HashSet::new();
        for l in lines
            .iter()
            .filter(|l| l.kind == PUT_BACK || l.kind == PURGED)
        {
            let is = |k: &str| l.detail[k].as_bool() == Some(true);
            // Of one that lost only a part, the rest can still go: that is told then.
            if let Some(n) = l.detail["n"].as_i64()
                && !is("in_part")
            {
                let kind = if is("not_found") { OFF_LIST } else { &l.kind };
                out.insert((kind.to_string(), l.batch.clone(), n));
            }
            for i in l.detail[OFF_LIST].as_array().into_iter().flatten() {
                if let (Some(batch), Some(n)) = (i["batch"].as_str(), i["n"].as_i64()) {
                    out.insert((OFF_LIST.to_string(), batch.to_string(), n));
                }
            }
            // A put back names its items; a removal of many names what went in `gone`.
            let many = ["items", "gone"]
                .into_iter()
                .filter_map(|k| l.detail[k].as_array());
            for i in many.flatten() {
                if let Some(n) = i["n"].as_i64() {
                    let batch = i["batch"].as_str().unwrap_or(&l.batch);
                    out.insert((l.kind.clone(), batch.to_string(), n));
                }
            }
        }
        Said(out)
    }
}

/// The items of a batch that no line names and one should. `said` is read when the first item
/// asks for it.
fn untold<'a>(
    history: &History,
    said: &mut Option<Said>,
    batch: &'a Batch,
) -> Result<Vec<&'a ItemState>> {
    let mut out = Vec::new();
    for s in batch.items.values().filter(|s| s.told.is_some()) {
        let kind = match s.state {
            State::PutBack => PUT_BACK,
            State::Purged if s.not_found => OFF_LIST,
            State::Purged => PURGED,
            _ => continue,
        };
        if said.is_none() {
            *said = Some(Said::read(history)?);
        }
        let key = (kind.to_string(), batch.id.clone(), s.item.n as i64);
        if said.as_ref().is_some_and(|said| !said.0.contains(&key)) {
            out.push(s);
        }
    }
    Ok(out)
}

/// Items of a batch, as a line of History names them.
fn names(batch: &Batch, items: &[&ItemState]) -> Vec<Value> {
    (items.iter())
        .map(|s| json!({"batch": batch.id, "n": s.item.n}))
        .collect()
}

/// The name of the person a manifest names by their key.
fn name_of(conn: Option<&Connection>, owner: &str, key: &str) -> String {
    match key {
        "owner" => owner.to_string(),
        "system" | "TidyDrive" => Who::System.name(owner),
        key => conn
            .and_then(|c| Who::from_key(c, key).ok().flatten())
            .map_or_else(
                || "Someone no longer on the People list".to_string(),
                |who| who.name(owner),
            ),
    }
}

/// When the last of these things was done.
fn done_at(items: &[&ItemState]) -> Option<i64> {
    let at = |s: &&ItemState| match s.state {
        State::PutBack => s.put_back_at,
        _ => s.purged_at,
    };
    items.iter().filter_map(at).max()
}

/// Whether a line of History could not be written, so that the Safe Bin or an ended copy or
/// merge may owe one (the worker asks before it looks).
static MAY_OWE: AtomicBool = AtomicBool::new(false);

pub(crate) fn later() {
    MAY_OWE.store(true, Ordering::Relaxed);
}

impl Engine {
    /// The worker's idle look, after some line could not be written: the end lines of copies and
    /// merges, and the lines of what was put back or removed for good. What cannot be written
    /// now either, or while something else has the Safe Bin, is for the next look.
    pub fn pay_owed_lines(&self) -> Result<()> {
        if !MAY_OWE.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
        let paid = self.pay_all();
        if !matches!(paid, Ok(true)) {
            later();
        }
        paid.map(|_| ())
    }

    /// False when it was not the moment, or some line was refused again.
    fn pay_all(&self) -> Result<bool> {
        let conn = crate::db::open(&self.config.db_path())?;
        let ends = self.pay_owed(&conn)?;
        let Some(_lock) = self.try_lock()? else {
            return Ok(false);
        };
        let Spot { root, .. } = self.spot(&Place::Archive)?;
        let Some(bin) = self.bin(&root, false)? else {
            return Ok(ends);
        };
        let mut said = None;
        for bd in all_batches(&bin)? {
            self.tell_untold(&mut said, &bd.batch, Some(&conn))?;
        }
        Ok(ends)
    }

    /// At a start or an idle look, with the lock held: the line of each put back and removal of this batch that
    /// a stop of the program kept out of History. Gives what it wrote.
    pub(super) fn tell_untold(
        &self,
        said: &mut Option<Said>,
        batch: &Batch,
        conn: Option<&Connection>,
    ) -> Result<Vec<String>> {
        let mut wrote = Vec::new();
        let mut back: BTreeMap<&str, Vec<&ItemState>> = BTreeMap::new();
        let mut due: Vec<&ItemState> = Vec::new();
        for s in untold(&self.history, said, batch)? {
            let Some((by, told)) = &s.told else { continue };
            if s.state == State::PutBack {
                back.entry(by).or_default().push(s);
                continue;
            }
            if by == "system" {
                due.push(s);
                continue;
            }
            let path = lossy(&s.item.path_bytes());
            let who = name_of(conn, self.owner(), by);
            let text = format!(
                "{} deleted {path} for good{}.",
                self.owner(),
                if told.last {
                    " (it was the last copy)"
                } else {
                    ""
                }
            );
            let detail =
                json!({"n": s.item.n, "path": path, "bytes": told.bytes, "last_copy": told.last});
            let at = done_at(&[s]).unwrap_or_else(|| self.now());
            self.log_at(at, conn, &who, PURGED, &batch.id, &text, detail)?;
            wrote.push(text);
        }
        if !due.is_empty() {
            let bytes: i64 = due
                .iter()
                .filter_map(|s| Some(s.told.as_ref()?.1.bytes))
                .sum();
            let text = format!(
                "Removed {} for good ({}): their time in the Safe Bin was over and their kept copies were checked.",
                count(due.len() as i64, "item", "items"),
                size_words(bytes)
            );
            let detail = json!({"gone": names(batch, &due)});
            let at = done_at(&due).unwrap_or_else(|| self.now());
            self.log_at(at, conn, "TidyDrive", PURGED, "", &text, detail)?;
            wrote.push(text);
        }
        for (by, items) in back {
            let files: i64 = items.iter().map(|s| s.item.files).sum();
            let mut text = format!(
                "{}: Put back {}.",
                name_of(conn, self.owner(), by),
                count(files, "file", "files")
            );
            // Where each one is, when that is not where it was.
            let now_at = |s: &ItemState| {
                (s.put_back_to.as_ref())
                    .filter(|to| **to != s.item.path)
                    .and_then(|to| hex::decode(to).ok())
                    .map(|to| lossy(&to))
            };
            let renamed = items.iter().filter(|s| now_at(s).is_some()).count();
            if renamed > 0 {
                text.push_str(&format!(
                    " {} came back under a new name, because something new has the old name.",
                    count(renamed as i64, "item", "items")
                ));
            }
            // Of one that is not whole that is said, as at the put back itself.
            let part = |s: &ItemState| s.told.as_ref().and_then(|t| t.1.part);
            if (items.iter()).any(|s| s.changed_in_bin && part(s).is_none()) {
                text.push_str(" Something changed while in the Safe Bin; it is marked.");
            }
            for s in &items {
                let shown = lossy(&s.item.path_bytes());
                match part(s) {
                    Some(Part::Gone) => text.push_str(&format!(
                        " Attention: only a part of {shown} is back. The rest was removed for good."
                    )),
                    Some(Part::Maybe) => text.push_str(&format!(
                        " Attention: a part of {shown} may be gone, as its removal was stopped."
                    )),
                    None => {}
                }
            }
            let unsaved = |s: &ItemState| s.told.as_ref().is_some_and(|t| t.1.unsaved);
            let paths: Vec<Vec<u8>> = (items.iter().filter(|s| unsaved(s)))
                .map(|s| now_at(s).map_or_else(|| s.item.path_bytes(), String::into_bytes))
                .collect();
            let paths: Vec<&[u8]> = paths.iter().map(Vec::as_slice).collect();
            text.push_str(&unsaved::words(&paths, &self.config.root.name, Keep::Other));
            let detail = json!({
                "items": items.iter().map(|s| json!({
                    "n": s.item.n, "path": lossy(&s.item.path_bytes()), "now_at": now_at(s),
                    "changed": s.changed_in_bin, "unsaved": unsaved(s),
                })).collect::<Vec<_>>(),
                "batch_state": super::back::batch_state(batch),
            });
            let who = name_of(conn, self.owner(), by);
            let at = done_at(&items).unwrap_or_else(|| self.now());
            self.log_at(at, conn, &who, PUT_BACK, &batch.id, &text, detail)?;
            wrote.push(text);
        }
        Ok(wrote)
    }
}

/// The same for one batch of a drive's own Safe Bin, at the first change of a new mount (the
/// drive can be away at a start).
pub(crate) fn tell_drive(
    config: &Config,
    conn: Option<&Connection>,
    part: &PartNow,
    batch: &Batch,
    said: &mut Option<Said>,
    now: i64,
) -> Result<()> {
    let history = History::new(&config.data_dir);
    let owner = &config.safety.owner_name;
    let (place, name) = (format!("bin:{}", part.key), &part.label);
    let mut went: BTreeMap<&str, Vec<&ItemState>> = BTreeMap::new();
    for s in untold(&history, said, batch)? {
        let Some((by, told)) = &s.told else { continue };
        if s.not_found {
            let who = name_of(conn, owner, by);
            let shown = lossy(&s.item.path_bytes());
            let text = crate::drives::bin::off_list_words(&shown, name, &who);
            let detail = json!({"place": place, "n": s.item.n, "bytes": 0, "not_found": true});
            let at = done_at(&[s]).unwrap_or(now);
            history.add(conn, at, &who, PURGED, &batch.id, &text, detail)?;
            continue;
        }
        if s.state != State::PutBack {
            went.entry(by).or_default().push(s);
            continue;
        }
        let who = name_of(conn, owner, by);
        let shown = lossy(&s.item.path_bytes());
        let words =
            crate::drives::bin::back_words(&shown, s.changed_in_bin, told.part, told.unsaved);
        let text = format!("{who} put back on {name}: {words}");
        let detail = json!({"place": place, "n": s.item.n});
        let at = done_at(&[s]).unwrap_or(now);
        history.add(conn, at, &who, PUT_BACK, &batch.id, &text, detail)?;
    }
    for (by, items) in went {
        let who = name_of(conn, owner, by);
        let bytes: i64 = items
            .iter()
            .filter_map(|s| Some(s.told.as_ref()?.1.bytes))
            .sum();
        let what = match items.as_slice() {
            [one] => lossy(&one.item.path_bytes()),
            many => count(many.len() as i64, "item", "items"),
        };
        let text = format!(
            "{who} removed {what} ({}) for good from the Safe Bin of {name}.",
            size_words(bytes)
        );
        let detail = json!({"place": place, "items": items.len(), "bytes": bytes,
                            "gone": names(batch, &items)});
        let at = done_at(&items).unwrap_or(now);
        history.add(conn, at, &who, PURGED, &batch.id, &text, detail)?;
    }
    Ok(())
}
