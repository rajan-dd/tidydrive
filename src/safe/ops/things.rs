//! Delete (03 section 6, 04 E "delete"): the Plan request `Ask::Things`, "these files and
//! folders, whatever copies exist", the one way a chosen thing goes to the Safe Bin. The Undo
//! of a new folder or file is this same Plan and run (`undo.rs`, ruling U(c)).
//!
//! The engine sorts the chosen things into three kinds, in one Plan and one Safe Bin batch:
//! - a file that is an extra of a finding whose other copy is not chosen: it goes as that
//!   finding's extra, with the person's days, and the copy that stays is read again on the disk
//!   just before the move (run.rs, as for every clean-up);
//! - a folder that is a whole copy of what Main folders hold (today's `plan_folder` rules):
//!   each file goes as an extra with its copy in a Main folder, and then the folder itself,
//!   holding nothing any more, goes as an only copy, only when every file in it went;
//! - everything else as an only copy (finding 0, `only_copy`, kept until it is deleted by hand).
//!
//! A file with more than one name goes by file 15 F6 (`names.rs`, which replaced ruling W(a)):
//! a name whose file keeps another name outside this delete and outside the Safe Bin is a second
//! name, an ordinary item that frees no space; a file whose every name goes is one file.
//!
//! The owner's anywhere; family's in their own folders since T10, and never of an only copy
//! (`family_delete.rs`). Every check of an action holds: the person may change it
//! (`places::resolve`), the overlap rule, rulings S and T (`guard::Rules::bin`), protect and
//! leave-alone marks also of anything inside a folder, a file open for writing, the Archive
//! writable. The 24-hour rule does not hold (the person points at these very things, and can
//! put them back).

use super::Action;
use super::guard::Rules;
use super::plan::RefWire;
use super::refs::{NOT_THIS_VERSION, open_to_change, resolve_for};
use crate::access::Seen;
use crate::db::{self, Paths};
use crate::paths::at_or_below;
use crate::places::{self, Ctx, Place, Ref};
use crate::safe::folder::{TYPED_FILES, WholeCopy};
use crate::safe::manifest;
use crate::safe::plan::{Ask, PlanBody, PlanGroup, SECOND_NAME, TOAST_FILES, Thing};
use crate::safe::{Engine, Refusal, Who, count, lossy, mirror};
use crate::scan::plan::Away;
use crate::shield::Shield;
use crate::web_safe::Access;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

pub use super::things_facts::*;
use super::things_facts::{file_row, folder_fact, folder_thing, lines_now};

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// What a list showed of one file (T15, the Immich list; planning MUST 7). On the wire the
/// file is named by its index id (`id`, "f12"); in the Plan by its path (`path`, hex).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Listed {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub size: i64,
    /// Nanoseconds and inode numbers are past what a page's numbers hold exactly (2^53), so
    /// they go to the page and back as text; a number is taken too.
    #[serde(deserialize_with = "i64_or_text")]
    pub mtime_ns: i64,
    #[serde(deserialize_with = "i64_or_text")]
    pub ino: i64,
    /// The scan's content hash (hex), when the scan had one.
    #[serde(default)]
    pub hash: Option<String>,
}

fn i64_or_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Either {
        Number(i64),
        Text(String),
    }
    match <Either as serde::Deserialize>::deserialize(d)? {
        Either::Number(n) => Ok(n),
        Either::Text(t) => t.parse().map_err(serde::de::Error::custom),
    }
}

/// A listed file that is not as the list showed it: named, and nothing moved.
fn changed_since_listed(path: &[u8]) -> anyhow::Error {
    refused(format!(
        "{} changed since it was listed. Nothing was moved. Read the album again.",
        super::refs::said(path)
    ))
}

/// Drives and Safe Bins are refused first, in their own words (planning ruling W(c)).
fn thing_place(r: &Ref) -> Result<()> {
    match r.place() {
        Place::Archive => Ok(()),
        Place::Bin => Err(refused(IN_THE_BIN)),
        Place::Drive(_) | Place::DriveBin(_) => Err(refused(ON_A_DRIVE)),
        // Nothing on a share is ever changed (MUST a), before anything is read there.
        Place::Share(_) => Err(refused(crate::shares::NO_CHANGE)),
    }
}

/// The generation of the last finished scan of the root.
fn last_done(conn: &Connection, root_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?)
}

/// Why MOVE must be typed for a delete, in one sentence; empty when it need not be. The rule of
/// every Safe Bin Plan (`folder::typed_why`), and an only copy that holds more than one file.
pub fn things_typed_why(first: bool, many: bool, shared: bool, only_many: bool) -> String {
    let mut why = Vec::new();
    if many {
        why.push(format!(
            "moves more than {}",
            count(TYPED_FILES, "file", "files")
        ));
    }
    if shared {
        why.push("changes a shared folder".to_string());
    }
    if only_many {
        why.push("moves an only copy that holds more than one file".to_string());
    }
    if first {
        why.push("is one of your first three moves".to_string());
    }
    match why.split_last() {
        None => String::new(),
        Some((last, [])) => format!("It {last}."),
        Some((last, rest)) => format!("It {} and {last}.", rest.join(", ")),
    }
}

impl Engine {
    /// The owner's view, to find and check things for the owner (`places::resolve`).
    pub(super) fn owner_seen(&self, conn: &Connection) -> Result<(Seen, i64)> {
        Ok((
            Seen::of(conn, Who::Owner, Access::Owner)?,
            crate::scan::root_id(conn, &self.config)?,
        ))
    }

    /// The view of the person an action or a job is for, as they are now (T10): the owner's, or a
    /// family member's own folders of this moment. Someone made a viewer, gone, or left without
    /// folders since a Plan was made or a job began gets no more than they may do today.
    pub(crate) fn seen_for(&self, conn: &Connection, who: &Who) -> Result<(Seen, i64)> {
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let seen = match who {
            Who::Family { .. } => Seen::of_key(conn, &who.key())?
                .ok_or_else(|| Refusal::not_allowed(super::job::GONE))?,
            Who::Owner | Who::System => Seen::of(conn, Who::Owner, Access::Owner)?,
        };
        Ok((seen, root_id))
    }

    /// The Plan of a delete (`Ask::Things`), made and checked, not kept.
    pub(crate) fn things_body(
        &self,
        conn: &Connection,
        who: &Who,
        wires: &[RefWire],
        retention_days: i64,
    ) -> Result<PlanBody> {
        self.things_body_for(conn, who, wires, retention_days, None, false)
    }

    /// As `things_body`, of what the person made themselves (the Undo of a new folder or file, a
    /// copy or an upload, already checked to be as it was made): a family member may take it back
    /// also when it is an only copy (T10).
    pub(crate) fn things_body_made(
        &self,
        conn: &Connection,
        who: &Who,
        wires: &[RefWire],
        retention_days: i64,
    ) -> Result<PlanBody> {
        self.things_body_for(conn, who, wires, retention_days, None, true)
    }

    /// As `things_body`; `except`: a job whose own hold on these things does not count (the
    /// bin step of a move between a drive and the Archive runs this Plan inside its job); `made`:
    /// `things_body_made`.
    pub(crate) fn things_body_for(
        &self,
        conn: &Connection,
        who: &Who,
        wires: &[RefWire],
        retention_days: i64,
        except: Option<i64>,
        made: bool,
    ) -> Result<PlanBody> {
        if !manifest::CHOICES.contains(&retention_days) {
            return Err(refused(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            ));
        }
        let (seen, root_id) = self.seen_for(conn, who)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let refs: Vec<Ref> = wires.iter().map(RefWire::parse).collect::<Result<_, _>>()?;
        // Drives and Safe Bins first, in their own words (planning ruling W(c)).
        for r in &refs {
            thing_place(r)?;
        }
        // Too many or none, the top of a place, the same thing twice, one inside another.
        let found = resolve_for(&cx, Action::Delete, &refs, None)?;
        for open in &found.things {
            self.thing_writable(open)?;
        }
        let chosen: Vec<Vec<u8>> = found.things.iter().map(|o| o.path.clone()).collect();
        self.things_rules(conn, &cx, &chosen, except)?;
        // F6: every file with more than one name at or below what is chosen, on the disk.
        let root = self.root()?;
        let in_bin = mirror::in_bin_paths(conn, &self.config.root.path)?;
        let names = super::names::names_at_plan(conn, &root, &chosen, &in_bin, &seen)?;
        let by_inode: HashMap<(i64, i64), &super::names::NamesFact> =
            names.iter().map(|f| ((f.dev, f.ino), f)).collect();
        let fact_of = |dev: i64, ino: i64| by_inode.get(&(dev, ino)).copied();
        let shield = Shield::load(conn, &self.config.root)?;
        let away = Away::new(&self.config.root);
        let done = last_done(conn, root_id)?;
        for open in &found.things {
            self.thing_open(conn, &cx, &shield, &away, done, open)?;
        }

        let chosen_set: std::collections::HashSet<Vec<u8>> = chosen.iter().cloned().collect();
        let is_chosen = |p: &[u8]| crate::paths::at_or_below_one_of(p, &chosen_set);
        let mut second_names = 0i64;
        let mut names_items = 0usize;
        let mut paths = Paths::default();
        let mut extras: Vec<PlanGroup> = Vec::new();
        let mut by_group: HashMap<i64, usize> = HashMap::new();
        let mut only_files: Vec<Thing> = Vec::new();
        let mut only_folders: Vec<Thing> = Vec::new();
        let mut kept_in: Vec<String> = Vec::new();
        let mut in_shared = false;
        let mut notes: Vec<String> = Vec::new();
        let mains = crate::rollup::main_paths(conn)?;
        // Section Z: each chosen thing as it is on the disk now, counted there, for the lines
        // of the Plan and for the run, which finds each again and counts it again.
        let mut facts: Vec<ChosenFact> = Vec::new();
        for open in &found.things {
            let path = &open.path;
            match &open.thing {
                places::Thing::File(v) => {
                    let f = v.facts;
                    let named = (f.nlink > 1).then(|| fact_of(f.dev, f.ino)).flatten();
                    // F6: a name whose file keeps another name outside this delete and outside
                    // the Safe Bin goes as an ordinary item, a second name: never an only copy,
                    // and it frees no space. Its other names are found again at the run.
                    if let Some(nf) = named.filter(|nf| nf.keeps()) {
                        second_names += 1;
                        names_items += 1;
                        let keepers = nf
                            .outside
                            .iter()
                            .map(|o| Thing {
                                path: o.clone(),
                                kind: "file".into(),
                                size: f.size,
                                mtime_ns: f.mtime_ns,
                                dev: f.dev,
                                ino: f.ino,
                                files: 1,
                                bytes: f.size,
                                role: "keep".into(),
                            })
                            .collect();
                        extras.push(PlanGroup {
                            group: 0,
                            kind: "file".into(),
                            hash: String::new(),
                            confidence: "chosen".into(),
                            extras: vec![Thing {
                                path: hex::encode(path),
                                kind: "file".into(),
                                size: f.size,
                                mtime_ns: f.mtime_ns,
                                dev: f.dev,
                                ino: f.ino,
                                files: 1,
                                bytes: f.size,
                                role: SECOND_NAME.into(),
                            }],
                            keepers,
                        });
                        facts.push(ChosenFact {
                            path: hex::encode(path),
                            folder: false,
                            dev: f.dev,
                            ino: f.ino,
                            size: Some(f.size),
                            mtime_ns: Some(f.mtime_ns),
                            ctime_ns: Some(f.ctime_ns),
                            role: SECOND_NAME.into(),
                            extras: 0,
                        });
                        continue;
                    }
                    // F6: when the delete takes every name of a file it is one file. A further name
                    // of it counts nothing when the first name, which stands for the file, goes
                    // inside a chosen folder (a chosen file is counted once by its inode).
                    let again = named.is_some_and(|nf| {
                        let first = nf.first();
                        first != *path && !chosen.contains(&first)
                    });
                    let here = Thing {
                        path: hex::encode(path),
                        kind: "file".into(),
                        size: f.size,
                        mtime_ns: f.mtime_ns,
                        dev: f.dev,
                        ino: f.ino,
                        files: if again { 0 } else { 1 },
                        bytes: if again { 0 } else { f.size },
                        role: "only".into(),
                    };
                    // F6: the only-copy rule is asked of the file's content, by any of its names the
                    // delete takes that is in a finding; every name of it then goes alike.
                    let asked: Vec<Vec<u8>> = match named {
                        Some(nf) => nf.inside_paths(),
                        None => vec![path.clone()],
                    };
                    let mut extra = None;
                    for p in &asked {
                        extra = match file_row(conn, root_id, p)? {
                            Some(row)
                                if row.size > 0
                                    && (row.size, row.mtime_ns, row.ino)
                                        == (f.size, f.mtime_ns, f.ino) =>
                            {
                                self.as_extra(
                                    conn, &seen, &mut paths, &row, p, &is_chosen, &in_bin, &away,
                                )?
                            }
                            // Not checked yet, changed since the scan, empty: an only copy.
                            _ => None,
                        };
                        if extra.is_some() {
                            break;
                        }
                    }
                    facts.push(ChosenFact {
                        path: hex::encode(path),
                        folder: false,
                        dev: f.dev,
                        ino: f.ino,
                        size: Some(f.size),
                        mtime_ns: Some(f.mtime_ns),
                        ctime_ns: Some(f.ctime_ns),
                        role: if extra.is_some() { "extra" } else { "only" }.into(),
                        extras: 0,
                    });
                    match extra {
                        Some((gid, hash, keepers)) => {
                            let thing = Thing {
                                role: "extra".into(),
                                ..here
                            };
                            match by_group.get(&gid) {
                                Some(&i) => extras[i].extras.push(thing),
                                None => {
                                    by_group.insert(gid, extras.len());
                                    extras.push(PlanGroup {
                                        group: gid,
                                        kind: "file".into(),
                                        hash: hex::encode(hash),
                                        confidence: "chosen".into(),
                                        extras: vec![thing],
                                        keepers,
                                    });
                                }
                            }
                        }
                        None => only_files.push(here),
                    }
                }
                places::Thing::Folder(_) => {
                    let whole = match db::dir_at(conn, root_id, path)? {
                        Some(dir) => match self.whole_copy(conn, who, dir, None, false) {
                            Ok(w) => Some(w),
                            // Not a whole copy, in the words of the folder rules: an only copy.
                            Err(e) if e.downcast_ref::<Refusal>().is_some() => None,
                            Err(e) => return Err(e),
                        },
                        None => None,
                    };
                    // A copy that stays must not be chosen too, nor inside what is chosen.
                    let whole = whole.and_then(|mut w: WholeCopy| {
                        for g in &mut w.groups {
                            g.keepers.retain(|k| !is_chosen(&k.path_bytes()));
                        }
                        w.groups.iter().all(|g| !g.keepers.is_empty()).then_some(w)
                    });
                    // F1 (section Z): counted on the disk, never from the index alone. F6: a second
                    // name in it frees nothing, and a file whose every name goes counts once.
                    let mut disk = count_on_disk(&root, path);
                    let (seconds, again, again_bytes) = super::names::in_folder(&names, path);
                    second_names += seconds;
                    disk.files = (disk.files - seconds - again).max(0);
                    disk.bytes = (disk.bytes - again_bytes).max(0);
                    let mut fact = folder_fact(open, path)?;
                    match whole {
                        Some(w) => {
                            in_shared |= w.in_shared;
                            for k in w.kept_in {
                                if !kept_in.contains(&k) {
                                    kept_in.push(k);
                                }
                            }
                            let gone: i64 = w.groups.iter().map(|g| g.extras.len() as i64).sum();
                            let gone_bytes: i64 = w
                                .groups
                                .iter()
                                .flat_map(|g| g.extras.iter())
                                .map(|t| t.bytes)
                                .sum();
                            extras.extend(w.groups);
                            // Then the folder, with what is left in it by then (empty files,
                            // and files new since the scan).
                            fact.role = "whole".into();
                            fact.extras = gone;
                            only_folders.push(folder_thing(
                                open,
                                path,
                                (disk.files - gone).max(0),
                                (disk.bytes - gone_bytes).max(0),
                                "folder",
                            )?);
                        }
                        None => {
                            // Ruling W(2): a Main folder is never a copy of anything; the Plan
                            // says so in one line.
                            if mains.iter().any(|m| at_or_below(m, path)) {
                                notes.push(format!(
                                    "{} is or holds a Main folder, so it goes as an only copy: it stays in the Safe Bin until you delete it.",
                                    super::refs::said(path)
                                ));
                            }
                            only_folders
                                .push(folder_thing(open, path, disk.files, disk.bytes, "only")?)
                        }
                    }
                    facts.push(fact);
                }
            }
        }
        let shared: Vec<Vec<u8>> = crate::rollup::shared_folders(conn)?
            .into_iter()
            .map(|s| s.trim_matches('/').as_bytes().to_vec())
            .collect();
        in_shared |= chosen
            .iter()
            .any(|c| shared.iter().any(|s| at_or_below(c, s)));
        let lines = lines_now(&root, &facts);
        let only_many = lines.only_many;
        let any_only = only_files
            .iter()
            .chain(&only_folders)
            .any(|t| t.role == "only");
        // Ruling CK, B3: what each folder holds, and every file in it the index does not know,
        // named in the Plan. Its files that go as extras of their own are looked at by themselves.
        let apart: std::collections::HashSet<Vec<u8>> = extras
            .iter()
            .flat_map(|g| g.extras.iter().map(Thing::path_bytes))
            .collect();
        let mut held = Vec::new();
        let own = Default::default();
        for fact in facts.iter().filter(|f| f.folder) {
            let path = hex::decode(&fact.path).unwrap_or_default();
            held.push(super::held::look(
                conn, root_id, &root, &path, &apart, &own,
            )?);
        }
        crate::safe::failpoint::slow("things_held");
        // After what each folder holds was written down: a file that lands in between is met here,
        // and one that lands later changes what is held, which refuses the run.
        if !who.is_owner() && !made {
            self.never_an_only_copy(&root, &extras, &only_files, &only_folders, &names)?;
        }
        // The Plan a job makes for what it moved to another disk is seen by nobody: the job looks
        // through each folder itself for what it did not copy (`across_archive_bin`).
        if except.is_none() {
            notes.extend(super::held::lines(&held)?);
        }
        let mut groups = extras;
        for (kind, things) in [("file", only_files), ("folder", only_folders)] {
            if !things.is_empty() {
                groups.push(PlanGroup {
                    group: 0,
                    kind: kind.into(),
                    hash: String::new(),
                    confidence: "only".into(),
                    extras: things,
                    keepers: Vec::new(),
                });
            }
        }
        // A second name is never an only copy (F6): its groups are not asked.
        let not_names: Vec<&PlanGroup> = groups
            .iter()
            .filter(|g| !g.extras.iter().all(|t| t.role == SECOND_NAME))
            .collect();
        let all_only = !not_names.is_empty() && not_names.iter().all(|g| g.group == 0);
        let ask = Ask::Things {
            things: wires.to_vec(),
            pick: None,
            listed: Vec::new(),
        };
        let mut body = self.finish_body(who, &ask, retention_days, all_only, groups, Vec::new());
        let earlier = self.earlier_moves(conn, who)?;
        let (first, many) = (earlier < 3, lines.many);
        // One rule gives both: MOVE is typed exactly when there is a reason to say (design NIT
        // 2, mutation M4).
        body.typed_why = things_typed_why(first, many, in_shared, only_many);
        body.typed = !body.typed_why.is_empty();
        // One extra copy, 20 files or fewer, no only copy, the usual days: no dialog (03 6).
        body.needs_dialog = body.typed
            || any_only
            || found.things.len() != 1
            || body.folders > 0
            || body.files > TOAST_FILES
            || second_names > 0
            || retention_days != self.config.safety.default_retention_days;
        let folders_only = found
            .things
            .iter()
            .all(|o| matches!(o.thing, places::Thing::Folder(_)));
        body.button = if names_items == found.things.len() {
            format!(
                "Move {} to the Safe Bin",
                count(names_items as i64, "second name", "second names")
            )
        } else if body.files == 0 && folders_only {
            format!(
                "Move {} to the Safe Bin",
                count(found.things.len() as i64, "folder", "folders")
            )
        } else {
            format!(
                "Move {} to the Safe Bin",
                count(body.files, "file", "files")
            )
        };
        body.kept_in = kept_in;
        body.chosen = chosen.iter().map(hex::encode).collect();
        // Ruling W(b): a big delete runs in the request in this version; it says so.
        if lines.big {
            notes.push(BIG.to_string());
        }
        // F6: the dialog says how many are second names, and that they free no space.
        if second_names > 0 {
            notes.push(super::names::words(second_names));
        }
        body.notes = notes;
        body.facts = facts;
        body.lines = lines;
        body.names = names;
        body.held = held;
        Ok(body)
    }

    /// A thing of a delete must be in the Archive, and the Archive writable. One rule for the
    /// Plan (`things_body`) and for one thing at a time (`things_each`).
    fn thing_writable(&self, open: &places::Open) -> Result<()> {
        if open.place != Place::Archive {
            return Err(refused(NOT_THIS_VERSION));
        }
        if !open.writable {
            return Err(refused(format!(
                "{} is mounted read-only, so nothing can be changed.",
                self.config.root.name
            )));
        }
        Ok(())
    }

    /// The checks of one found thing on the disk and against the settings: opened again to
    /// change, protected or left alone (also inside a folder), a setting's folder, open for
    /// writing, a protected thing inside a chosen folder, on a removable drive. One rule for the
    /// Plan (`things_body`) and for one thing at a time (`things_each`).
    fn thing_open(
        &self,
        conn: &Connection,
        cx: &Ctx,
        shield: &Shield,
        away: &Away,
        done: i64,
        open: &places::Open,
    ) -> Result<()> {
        let tc = open_to_change(self, open)?;
        // Protected or left alone, a setting's folder for family, open for writing.
        self.may_take(conn, cx, shield, open, &tc)?;
        match &open.thing {
            places::Thing::Folder(_) => {
                self.nothing_held_inside(conn, cx.root_id, done, shield, &open.path)?;
            }
            places::Thing::File(_) => {}
        }
        if away.uncounted_place(&open.path, matches!(open.thing, places::Thing::Folder(_)))
            && !self.config.safety.removable_allow_changes
        {
            return Err(refused(format!(
                "{} is on a removable drive that may not be changed.",
                lossy(&open.path)
            )));
        }
        Ok(())
    }

    /// The per-thing checks of a delete's Plan, for one thing at a time (T15, the Immich list,
    /// ROUTE-PLAN-IMMICH section 4 row 14): for each Ref, as the owner, exactly what
    /// `things_body` asks of a thing, from the same functions and in the same order (the place,
    /// `resolve_for`, `thing_writable`, `things_rules`, the F6 names, `thing_open`); the
    /// answer of each is its own. What depends on the whole set (the same thing twice, one inside
    /// another, the Main folder rules, F6's counting, typed MOVE) stays with the Plan, which the
    /// page makes of the things that passed. Nothing is kept and no History line is written.
    pub fn things_each(
        &self,
        conn: &Connection,
        wires: &[RefWire],
    ) -> Result<Vec<Result<(), Refusal>>> {
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let root = self.root()?;
        let in_bin = mirror::in_bin_paths(conn, &self.config.root.path)?;
        let shield = Shield::load(conn, &self.config.root)?;
        let away = Away::new(&self.config.root);
        let done = last_done(conn, root_id)?;
        wires
            .iter()
            .map(|wire| {
                let one = || -> Result<()> {
                    let r = wire.parse()?;
                    thing_place(&r)?;
                    let found = resolve_for(&cx, Action::Delete, std::slice::from_ref(&r), None)?;
                    let open = &found.things[0];
                    self.thing_writable(open)?;
                    let chosen = std::slice::from_ref(&open.path);
                    self.things_rules(conn, &cx, chosen, None)?;
                    super::names::names_at_plan(conn, &root, chosen, &in_bin, &seen)?;
                    self.thing_open(conn, &cx, &shield, &away, done, open)
                };
                match one() {
                    Ok(()) => Ok(Ok(())),
                    Err(e) => e.downcast::<Refusal>().map(Err),
                }
            })
            .collect()
    }

    /// A delete from a list (T15; planning MUST 7): each listed file must be the chosen thing
    /// as the list showed it (size, modified time, inode), or the Plan is refused naming it;
    /// the listed facts go into the Plan, by path, for the run (`things_again`).
    pub(crate) fn things_listed(
        &self,
        body: &mut PlanBody,
        wires: &[RefWire],
        listed: &[Listed],
    ) -> Result<()> {
        if body.facts.len() != wires.len() {
            return Err(refused(CHANGED_SINCE));
        }
        let mut out = Vec::with_capacity(listed.len());
        for l in listed {
            let Some(i) = wires
                .iter()
                .position(|w| w.id.as_deref() == Some(l.id.as_str()))
            else {
                return Err(refused(
                    "The list and the delete do not match. Read the album again.",
                ));
            };
            let fact = &body.facts[i];
            let path = hex::decode(&fact.path).unwrap_or_default();
            if fact.folder
                || fact.size != Some(l.size)
                || fact.mtime_ns != Some(l.mtime_ns)
                || fact.ino != l.ino
            {
                return Err(changed_since_listed(&path));
            }
            out.push(Listed {
                id: String::new(),
                path: fact.path.clone(),
                ..l.clone()
            });
        }
        body.listed = out;
        Ok(())
    }

    /// The listed files again, under the lock just before the moves: still as listed, and the
    /// content read again where the scan had a hash.
    fn listed_again(&self, root: &crate::safe::disk::Folder, listed: &[Listed]) -> Result<()> {
        for l in listed {
            let path = hex::decode(&l.path).unwrap_or_default();
            let Ok(found) = crate::safe::verify::find(root, &path) else {
                return Err(changed_since_listed(&path));
            };
            let st = &found.stat;
            if st.kind != crate::safe::disk::Kind::File
                || st.size != l.size
                || st.mtime_ns != l.mtime_ns
                || st.ino != l.ino
            {
                return Err(changed_since_listed(&path));
            }
            if let Some(want) = &l.hash {
                let same = found
                    .parent
                    .open_file(&found.name)
                    .ok()
                    .and_then(|fd| crate::safe::disk::hash_open(&fd).ok())
                    .is_some_and(|(hash, now)| hex::encode(hash) == *want && now.same_thing(st));
                if !same {
                    return Err(changed_since_listed(&path));
                }
            }
        }
        Ok(())
    }

    /// The rules of a delete that settings and busy jobs make, for each chosen thing: rulings S
    /// and T (`Rules::bin`) and the overlap rule. Asked at the Plan and again at the run.
    /// `except`: the delete's own job, which holds these very things while it waits and runs.
    fn things_rules(
        &self,
        conn: &Connection,
        cx: &Ctx,
        chosen: &[Vec<u8>],
        except: Option<i64>,
    ) -> Result<()> {
        let rules = Rules::load(conn)?;
        for path in chosen {
            rules.bin(cx, path)?;
        }
        if let Some(why) = self.overlap_of(conn, &delete_plan(cx, chosen), except)? {
            return Err(refused(why));
        }
        Ok(())
    }

    /// At the run of a delete, under the lock (run.rs), and at the press of a delete that runs
    /// as a job: the person's rights as they are now, and `things_rules` again. `except`: the delete's own job.
    pub(crate) fn things_again(
        &self,
        conn: &Connection,
        who: &Who,
        body: &PlanBody,
        except: Option<i64>,
    ) -> Result<()> {
        let (seen, root_id) = self.seen_for(conn, who)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let chosen: Vec<Vec<u8>> = body
            .chosen
            .iter()
            .map(|h| hex::decode(h).unwrap_or_default())
            .collect();
        if chosen.is_empty() || chosen.iter().any(|c| c.is_empty()) {
            return Err(refused(
                "This Plan does not say what was chosen. Make a new one.",
            ));
        }
        // The person as they are now: each thing still theirs to change, each copy that stays still
        // in their sight (T10).
        if chosen.iter().any(|c| !seen.may_change(c)) {
            return Err(Refusal::not_allowed(places::ONLY_YOURS).into());
        }
        let kept_in_sight = |g: &PlanGroup| g.keepers.iter().all(|k| seen.sees(&k.path_bytes()));
        let names_in_sight = |c: &Vec<u8>| super::names::kept_in_sight(&body.names, c, &seen);
        if !body.groups.iter().all(kept_in_sight) || !chosen.iter().all(names_in_sight) {
            return Err(refused(CHANGED_SINCE));
        }
        self.things_rules(conn, &cx, &chosen, except)?;
        // F6, under the lock: every file with more than one name is as the Plan found it.
        super::names::names_as_planned(conn, &self.root()?, &chosen, &body.names, &seen)?;
        // Section Z (security 1): every chosen thing is the very thing of the Plan.
        let root = self.root()?;
        if body.facts.len() != chosen.len() {
            return Err(refused(CHANGED_SINCE));
        }
        for fact in &body.facts {
            let path = hex::decode(&fact.path).unwrap_or_default();
            // The one rule of "the very thing" (`Stat::same_thing`): kind, device and inode, and
            // a file's size and modified time (design review round 2, NIT C).
            let want = crate::safe::disk::Stat {
                kind: if fact.folder {
                    crate::safe::disk::Kind::Folder
                } else {
                    crate::safe::disk::Kind::File
                },
                dev: fact.dev,
                ino: fact.ino,
                size: fact.size.unwrap_or(-1),
                mtime_ns: fact.mtime_ns.unwrap_or(-1),
                ..Default::default()
            };
            let same =
                crate::safe::verify::find(&root, &path).is_ok_and(|f| f.stat.same_thing(&want));
            if !same {
                return Err(refused(CHANGED_SINCE));
            }
        }
        // T15: a delete from a list, its files as the list showed them (planning MUST 7).
        self.listed_again(&root, &body.listed)?;
        // Section Z again: none crosses a line the Plan did not (typed MOVE, a big delete, an
        // only copy).
        let now = lines_now(&root, &body.facts);
        let was = body.lines;
        let crossed =
            (now.many && !was.many) || (now.only_many && !was.only_many) || (now.big && !was.big);
        // Ruling CK, B3: every chosen folder holds what the Plan wrote down, nothing else.
        let apart: std::collections::HashSet<Vec<u8>> = body
            .groups
            .iter()
            .flat_map(|g| g.extras.iter())
            .filter(|t| t.kind == "file")
            .map(Thing::path_bytes)
            .collect();
        let own = Default::default();
        for fact in body.facts.iter().filter(|f| f.folder) {
            let path = hex::decode(&fact.path).unwrap_or_default();
            let was = body.held.iter().find(|h| h.path == fact.path);
            let now = super::held::look(conn, root_id, &root, &path, &apart, &own)?;
            if let Some(why) = super::held::why_it_stays(was, &now) {
                let folder = super::refs::said(&path);
                // Also when a line is crossed: the folder that changed is named (ruling CQ 6).
                return Err(refused(if crossed {
                    format!("{CHANGED_SINCE} {folder} stays, as {why}.")
                } else {
                    format!("Nothing was moved: {folder} stays, as {why}.")
                }));
            }
        }
        if crossed {
            return Err(refused(CHANGED_SINCE));
        }
        Ok(())
    }

    /// A file of a finding whose other copies are not chosen: the finding, its content, and the
    /// copies that may stay, best first (the same rules as every clean-up: checked, the same
    /// content, not another name of this file, not in the Safe Bin, not on a removable drive).
    #[allow(clippy::too_many_arguments)]
    fn as_extra(
        &self,
        conn: &Connection,
        seen: &Seen,
        paths: &mut Paths,
        row: &Row,
        path: &[u8],
        is_chosen: &dyn Fn(&[u8]) -> bool,
        in_bin: &std::collections::HashSet<Vec<u8>>,
        away: &Away,
    ) -> Result<Option<(i64, Vec<u8>, Vec<Thing>)>> {
        let group: Option<(i64, Vec<u8>)> = conn
            .prepare_cached(
                "SELECT g.id,g.key_hash FROM group_members m JOIN groups g ON g.id=m.group_id
                  WHERE m.item_id=?1 AND g.kind='file'",
            )?
            .query_row([row.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((gid, key)) = group.filter(|(_, k)| *k == row.hash) else {
            return Ok(None);
        };
        type Other = (
            i64,
            Vec<u8>,
            i64,
            i64,
            i64,
            i64,
            Option<Vec<u8>>,
            String,
            String,
        );
        let others: Vec<Other> = conn
            .prepare_cached(
                "SELECT f.dir_id,f.name,f.size,f.mtime_ns,f.dev,f.ino,f.full_hash,f.status,m.role
                   FROM group_members m JOIN files f ON f.id=m.item_id
                  WHERE m.group_id=?1 AND f.id<>?2 ORDER BY m.role<>'keep', f.id",
            )?
            .query_map(params![gid, row.id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut keepers = Vec::new();
        for (dir, name, size, mtime_ns, dev, ino, hash, status, role) in others {
            let other = paths.bytes(conn, dir, Some(&name))?;
            if other == path
                || is_chosen(&other)
                || in_bin.contains(&other)
                // A copy out of the person's sight keeps nothing for them (T10).
                || !seen.sees(&other)
                || status != "ok"
                || hash.as_deref() != Some(&key[..])
                || (dev, ino) == (row.dev, row.ino)
                || away.uncounted_place(&other, false)
            {
                continue;
            }
            keepers.push(Thing {
                path: hex::encode(&other),
                kind: "file".into(),
                size,
                mtime_ns,
                dev,
                ino,
                files: 1,
                bytes: size,
                role,
            });
        }
        Ok((!keepers.is_empty()).then_some((gid, key, keepers)))
    }

    /// Nothing inside a folder that goes whole is protected or left alone (03 section 4 rule
    /// 7; ruling W(3): the words name the first few and say how many more). A file in it with
    /// more than one name goes by F6 (`names`), as the disk has it.
    fn nothing_held_inside(
        &self,
        conn: &Connection,
        root_id: i64,
        done: i64,
        shield: &Shield,
        path: &[u8],
    ) -> Result<()> {
        let Some(dir) = db::dir_at(conn, root_id, path)? else {
            return Ok(());
        };
        let mut paths = Paths::default();
        let dirs: Vec<i64> = conn
            .prepare(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
                 SELECT id FROM b",
            )?
            .query_map(params![dir, done], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut held: Vec<Vec<u8>> = Vec::new();
        for d in dirs {
            let dp = paths.bytes(conn, d, None)?;
            if shield.whole_folder(&dp).stays() {
                held.push(dp.clone());
            }
            type Row = (Vec<u8>, Option<Vec<u8>>);
            let files: Vec<Row> = conn
                .prepare_cached(
                    "SELECT name,full_hash FROM files WHERE dir_id=?1 AND generation>=?2 AND status<>'gone' ORDER BY name",
                )?
                .query_map(params![d, done], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (name, hash) in files {
                let fp = crate::paths::join(&dp, &name);
                if shield.file(&fp, hash.as_deref()).stays() {
                    held.push(fp);
                }
            }
        }
        if held.is_empty() {
            return Ok(());
        }
        let first: Vec<String> = held.iter().take(3).map(|p| super::refs::said(p)).collect();
        let more = if held.len() > 3 {
            format!(" and {} more", held.len() - 3)
        } else {
            String::new()
        };
        Err(refused(format!(
            "Nothing was moved: {} holds what is protected or left alone ({}{more}). Remove the protection or the Leave alone first, or choose what is not protected.",
            super::refs::said(path),
            first.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::things_typed_why;

    #[test]
    fn the_reason_for_move_of_a_delete_names_each_part_of_the_rule() {
        assert_eq!(things_typed_why(false, false, false, false), "");
        assert_eq!(
            things_typed_why(false, true, false, false),
            "It moves more than 10,000 files."
        );
        assert_eq!(
            things_typed_why(false, false, false, true),
            "It moves an only copy that holds more than one file."
        );
        assert_eq!(
            things_typed_why(true, true, true, true),
            "It moves more than 10,000 files, changes a shared folder, moves an only copy that holds more than one file and is one of your first three moves."
        );
    }
}
