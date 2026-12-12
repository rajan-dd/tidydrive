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
//! The owner's only in this version. Every check of an action holds: the person may change it
//! (`places::resolve`), the overlap rule, rulings S and T (`guard::Rules::bin`), protect and
//! leave-alone marks also of anything inside a folder, a file open for writing, the Archive
//! writable. The 24-hour rule does not hold (the person points at these very things, and can
//! put them back).

use super::Action;
use super::guard::Rules;
use super::plan::{Plan as OpsPlan, RefWire};
use super::refs::{NOT_THIS_VERSION, open_to_change, resolve_for};
use crate::access::Seen;
use crate::db::{self, Paths};
use crate::paths::at_or_below;
use crate::places::{self, Ctx, Place, Ref};
use crate::safe::folder::{TYPED_FILES, WholeCopy};
use crate::safe::manifest;
use crate::safe::plan::{Ask, PlanBody, PlanGroup, TOAST_FILES, Thing};
use crate::safe::{Engine, Refusal, Who, count, lossy, mirror};
use crate::scan::plan::Away;
use crate::shield::{Shield, parent};
use crate::web_safe::Access;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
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

/// A file's index row, when it is the same file as on the disk now.
struct Row {
    id: i64,
    size: i64,
    mtime_ns: i64,
    dev: i64,
    ino: i64,
    hash: Vec<u8>,
}

impl Engine {
    /// The owner's view, to find and check things for the owner (`places::resolve`).
    pub(super) fn owner_seen(&self, conn: &Connection) -> Result<(Seen, i64)> {
        Ok((
            Seen::of(conn, Who::Owner, Access::Owner)?,
            crate::scan::root_id(conn, &self.config)?,
        ))
    }

    /// The Plan of a delete (`Ask::Things`), made and checked, not kept.
    pub(crate) fn things_body(
        &self,
        conn: &Connection,
        who: &Who,
        wires: &[RefWire],
        retention_days: i64,
    ) -> Result<PlanBody> {
        if !who.is_owner() {
            return Err(self.owner_only());
        }
        if !manifest::CHOICES.contains(&retention_days) {
            return Err(refused(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            ));
        }
        let (seen, root_id) = self.owner_seen(conn)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let refs: Vec<Ref> = wires.iter().map(RefWire::parse).collect::<Result<_, _>>()?;
        // Drives and Safe Bins first, in their own words (planning ruling W(c)).
        for r in &refs {
            match r.place() {
                Place::Archive => {}
                Place::Bin => return Err(refused(IN_THE_BIN)),
                Place::Drive(_) | Place::DriveBin(_) => return Err(refused(ON_A_DRIVE)),
            }
        }
        // Too many or none, the top of a place, the same thing twice, one inside another.
        let found = resolve_for(&cx, Action::Delete, &refs, None)?;
        for open in &found.things {
            if open.place != Place::Archive {
                return Err(refused(NOT_THIS_VERSION));
            }
            if !open.writable {
                return Err(refused(format!(
                    "{} is mounted read-only, so nothing can be changed.",
                    self.config.root.name
                )));
            }
        }
        let chosen: Vec<Vec<u8>> = found.things.iter().map(|o| o.path.clone()).collect();
        self.things_rules(conn, &cx, &chosen)?;
        let shield = Shield::load(conn, &self.config.root)?;
        let away = Away::new(&self.config.root);
        let done: i64 = conn.query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
            [root_id],
            |r| r.get(0),
        )?;
        for open in &found.things {
            let tc = open_to_change(self, open)?;
            // Protected or left alone, a setting's folder for family, open for writing.
            self.may_take(conn, &cx, &shield, open, &tc)?;
            match &open.thing {
                places::Thing::Folder(_) => {
                    self.nothing_held_inside(conn, root_id, done, &shield, &open.path)?;
                }
                // 03 section 4.11: two names of one file are one copy; one name is not deleted.
                places::Thing::File(v) if v.facts.nlink > 1 => {
                    let other = other_name(
                        conn,
                        &mut Paths::default(),
                        v.facts.dev,
                        v.facts.ino,
                        &open.path,
                    )?;
                    return Err(refused(hard_link_words(&open.path, other.as_deref())));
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
        }

        let in_bin = mirror::in_bin_paths(conn)?;
        let is_chosen = |p: &[u8]| chosen.iter().any(|c| at_or_below(p, c));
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
        let root = self.root()?;
        let mut facts: Vec<ChosenFact> = Vec::new();
        for open in &found.things {
            let path = &open.path;
            match &open.thing {
                places::Thing::File(v) => {
                    let f = v.facts;
                    let here = Thing {
                        path: hex::encode(path),
                        kind: "file".into(),
                        size: f.size,
                        mtime_ns: f.mtime_ns,
                        dev: f.dev,
                        ino: f.ino,
                        files: 1,
                        bytes: f.size,
                        role: "only".into(),
                    };
                    let extra = match file_row(conn, root_id, path)? {
                        Some(row)
                            if row.size > 0
                                && (row.size, row.mtime_ns, row.ino)
                                    == (f.size, f.mtime_ns, f.ino) =>
                        {
                            self.as_extra(conn, &mut paths, &row, path, &is_chosen, &in_bin, &away)?
                        }
                        // Not checked yet, changed since the scan, empty: an only copy.
                        _ => None,
                    };
                    facts.push(ChosenFact {
                        path: hex::encode(path),
                        folder: false,
                        dev: f.dev,
                        ino: f.ino,
                        size: Some(f.size),
                        mtime_ns: Some(f.mtime_ns),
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
                        Some(dir) => match self.whole_copy(conn, who, dir, None) {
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
                    // F1 (section Z): counted on the disk, never from the index alone.
                    let disk = count_on_disk(&root, path);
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
        let all_only = groups.iter().all(|g| g.group == 0);
        let ask = Ask::Things {
            things: wires.to_vec(),
            pick: None,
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
            || retention_days != self.config.safety.default_retention_days;
        let folders_only = found
            .things
            .iter()
            .all(|o| matches!(o.thing, places::Thing::Folder(_)));
        body.button = if body.files == 0 && folders_only {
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
        body.notes = notes;
        body.facts = facts;
        body.lines = lines;
        Ok(body)
    }

    /// The rules of a delete that settings and busy jobs make, for each chosen thing: rulings S
    /// and T (`Rules::bin`) and the overlap rule. Asked at the Plan and again at the run.
    fn things_rules(&self, conn: &Connection, cx: &Ctx, chosen: &[Vec<u8>]) -> Result<()> {
        let rules = Rules::load(conn)?;
        for path in chosen {
            rules.bin(cx, path)?;
        }
        if let Some(why) = self.overlap_of(conn, &delete_plan(cx, chosen), None)? {
            return Err(refused(why));
        }
        Ok(())
    }

    /// At the run of a delete, under the lock (run.rs): the owner's, and `things_rules` again.
    pub(crate) fn things_again(&self, conn: &Connection, who: &Who, body: &PlanBody) -> Result<()> {
        if !who.is_owner() {
            return Err(self.owner_only());
        }
        let (seen, root_id) = self.owner_seen(conn)?;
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
        self.things_rules(conn, &cx, &chosen)?;
        self.no_second_name_now(conn, &chosen)?;
        // Section Z (security 1): every chosen thing is the very thing of the Plan, and none
        // crosses a line the Plan did not (typed MOVE, a big delete, an only copy).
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
        let now = lines_now(&root, &body.facts);
        let was = body.lines;
        if (now.many && !was.many) || (now.only_many && !was.only_many) || (now.big && !was.big) {
            return Err(refused(CHANGED_SINCE));
        }
        Ok(())
    }

    /// The owner's words for anyone else, the same at the Plan and at the run (design NIT 10).
    fn owner_only(&self) -> anyhow::Error {
        Refusal::not_allowed(format!(
            "Only {} can move chosen files and folders to the Safe Bin in this version. {}",
            self.owner(),
            self.ask_owner()
        ))
        .into()
    }

    /// Planning ruling X(1): two names of one file are found again on the disk, under the lock
    /// and before the first move, for each chosen file and every file inside a chosen folder (a
    /// second name may have been made since the Plan). The whole run is refused, with the
    /// other name when the index knows it, else "another name of it".
    fn no_second_name_now(&self, conn: &Connection, chosen: &[Vec<u8>]) -> Result<()> {
        let root = self.root()?;
        for path in chosen {
            // A thing not there any more is the run's to say, item by item.
            let Ok(found) = crate::safe::verify::find(&root, path) else {
                continue;
            };
            if let Some((linked, dev, ino)) =
                second_name(&found.parent, &found.name, &found.stat, path)
            {
                let other = other_name(conn, &mut Paths::default(), dev, ino, &linked)?;
                return Err(refused(hard_link_words(&linked, other.as_deref())));
            }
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
    /// 7; ruling W(3): the words name the first few and say how many more), and no file in it
    /// has a second name (03 section 4.11), by the index; the run reads every file of it again
    /// on the disk.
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
            type Row = (Vec<u8>, Option<Vec<u8>>, i64, i64, i64);
            let files: Vec<Row> = conn
                .prepare_cached(
                    "SELECT name,full_hash,nlink,dev,ino FROM files WHERE dir_id=?1 AND generation>=?2 AND status<>'gone' ORDER BY name",
                )?
                .query_map(params![d, done], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<Result<_, _>>()?;
            for (name, hash, nlink, dev, ino) in files {
                let fp = crate::paths::join(&dp, &name);
                if nlink > 1 {
                    let other = other_name(conn, &mut paths, dev, ino, &fp)?;
                    return Err(refused(hard_link_words(&fp, other.as_deref())));
                }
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

/// Section Z: said when a chosen thing is not the very thing of the Plan any more, or a folder
/// now crosses a line the Plan did not. One sentence for every "it changed under the lock"
/// (design review round 2, NIT D): `guard::CHANGED_SINCE`.
pub use super::guard::CHANGED_SINCE;

/// A chosen thing as the Plan found it on the disk, to find it again at the run.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChosenFact {
    /// Hex of the path.
    pub path: String,
    pub folder: bool,
    pub dev: i64,
    pub ino: i64,
    /// A file's size and modified time.
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    /// "extra", "only", or "whole" (a folder that is a whole copy).
    pub role: String,
    /// A whole copy: how many of its files go as extras of their findings.
    pub extras: i64,
}

/// The lines of a delete that ask for more: MOVE typed for more than 10,000 files (or a folder
/// too big to count), MOVE typed for an only copy of more than one file, and the big-delete
/// line for more than 200 files or 1 GiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Lines {
    pub many: bool,
    pub only_many: bool,
    pub big: bool,
}

/// What a folder holds on the disk, counted without following a link. Counting stops past
/// 10,000 files (`capped`): that many already asks for MOVE.
#[derive(Debug, Clone, Copy, Default)]
pub struct Counted {
    pub files: i64,
    pub bytes: i64,
    pub empty: i64,
    pub capped: bool,
}

/// Counts what is at `path` on the disk (a file is one). Something that cannot be read is
/// counted as too big to count, which asks for MOVE.
pub fn count_on_disk(root: &crate::safe::disk::Folder, path: &[u8]) -> Counted {
    let mut c = Counted::default();
    match crate::safe::verify::find(root, path) {
        Ok(f) => count_below(&f.parent, &f.name, &f.stat, &mut c),
        Err(_) => c.capped = true,
    }
    c
}

fn count_below(
    parent: &crate::safe::disk::Folder,
    name: &[u8],
    stat: &crate::safe::disk::Stat,
    c: &mut Counted,
) {
    use crate::safe::disk::Kind;
    if c.capped {
        return;
    }
    if c.files > TYPED_FILES {
        c.capped = true;
        return;
    }
    match stat.kind {
        Kind::File => {
            c.files += 1;
            c.bytes += stat.size;
            if stat.size == 0 {
                c.empty += 1;
            }
        }
        Kind::Folder => match parent.open(name).and_then(|d| d.names().map(|n| (d, n))) {
            Ok((dir, names)) => {
                for n in names {
                    match dir.stat(&n) {
                        Ok(st) => count_below(&dir, &n, &st, c),
                        Err(_) => c.capped = true,
                    }
                }
            }
            Err(_) => c.capped = true,
        },
        // Links are never followed, and nothing else is a file.
        _ => {}
    }
}

/// The lines the chosen things cross, counted on the disk now.
fn lines_now(root: &crate::safe::disk::Folder, facts: &[ChosenFact]) -> Lines {
    let (mut files, mut bytes, mut capped, mut only_many) = (0i64, 0i64, false, false);
    for fact in facts {
        let path = hex::decode(&fact.path).unwrap_or_default();
        let c = count_on_disk(root, &path);
        files += c.files;
        bytes += c.bytes;
        capped |= c.capped;
        let left = match fact.role.as_str() {
            "only" => c.files,
            // A whole copy's files go as extras; what else it holds goes with the folder.
            "whole" => c.files - c.empty - fact.extras,
            _ => 0,
        };
        only_many |= left > 1 || (fact.role != "extra" && c.capped);
    }
    let many = capped || files > TYPED_FILES;
    Lines {
        many,
        only_many,
        big: many || files > super::plan::INSTANT_FILES || bytes > super::plan::INSTANT_BYTES,
    }
}

/// Said for a thing in the Archive's own Safe Bin.
pub const IN_THE_BIN: &str =
    "This is in the Safe Bin already. To remove it for good, use Delete now on the Safe Bin page.";
/// Said for a thing on a drive or in a drive's Safe Bin (planning ruling W(c)).
pub const ON_A_DRIVE: &str = "Delete works in the Archive in this version. Things on a drive, or in a drive's Safe Bin, cannot be deleted yet.";
/// The line of a delete of more than 200 files or 1 GiB (planning ruling W(b)).
pub const BIG: &str = "This is a big delete: it can take a while, as every file is read once more before it moves. It goes on if you close the page; History shows it when it is done.";

/// Today's sentence for two names of one file (03 section 4.11, as a clean-up says it), in a
/// refusal of the whole Plan.
fn hard_link_words(path: &[u8], other: Option<&[u8]>) -> String {
    let other = match other {
        Some(o) => lossy(o),
        None => "another name of it".to_string(),
    };
    format!(
        "Nothing was moved: {} and {other} are two names of the same file, not two copies, so it stays.",
        lossy(path)
    )
}

/// The first file at or below `name` (at `path`) that has more than one name on the disk now,
/// with its device and inode. Links are never followed; what cannot be read is the run's to
/// say, item by item.
pub(crate) fn second_name(
    parent: &crate::safe::disk::Folder,
    name: &[u8],
    stat: &crate::safe::disk::Stat,
    path: &[u8],
) -> Option<(Vec<u8>, i64, i64)> {
    use crate::safe::disk::Kind;
    match stat.kind {
        Kind::File => (stat.nlink > 1).then(|| (path.to_vec(), stat.dev, stat.ino)),
        Kind::Folder => {
            let dir = parent.open(name).ok()?;
            let mut names = dir.names().ok()?;
            names.sort();
            names.into_iter().find_map(|child| {
                let st = dir.stat(&child).ok()?;
                second_name(&dir, &child, &st, &crate::paths::join(path, &child))
            })
        }
        _ => None,
    }
}

/// The things of a tick selection for a delete: only whole things. A folder ticked with things
/// inside it unticked is refused in 3b (planning ruling X(2)); the job-based delete of 3c lifts
/// it.
pub fn from_pick(things: &[RefWire], pick: &super::plan::PickWire) -> Result<Vec<RefWire>> {
    if !pick.exclude.is_empty() || !things.is_empty() {
        return Err(refused(PARTLY));
    }
    Ok(pick.include.clone())
}

/// Said for ticks on part of a folder (planning ruling X(2)), as the page says it.
pub const PARTLY: &str = "Tick whole folders and try again: a delete takes whole files and folders. Nothing was changed.";

/// Another name of the file (device, inode) in the index, when it knows one.
fn other_name(
    conn: &Connection,
    paths: &mut Paths,
    dev: i64,
    ino: i64,
    path: &[u8],
) -> Result<Option<Vec<u8>>> {
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT dir_id,name FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone' ORDER BY id",
        )?
        .query_map(params![dev, ino], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (dir, name) in rows {
        let p = paths.bytes(conn, dir, Some(&name))?;
        if p != path {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// The index row of a file at `path`, when it is checked (`ok`, with its full hash).
fn file_row(conn: &Connection, root_id: i64, path: &[u8]) -> Result<Option<Row>> {
    let name = path.rsplit(|b| *b == b'/').next().unwrap_or(&[]);
    let Some(dir) = db::dir_at(conn, root_id, parent(path))? else {
        return Ok(None);
    };
    let row: Option<(i64, i64, i64, i64, i64, Option<Vec<u8>>, String)> = conn
        .query_row(
            "SELECT id,size,mtime_ns,dev,ino,full_hash,status FROM files
              WHERE dir_id=?1 AND name=?2 AND status<>'gone' ORDER BY generation DESC LIMIT 1",
            params![dir, name],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    Ok(
        row.and_then(|(id, size, mtime_ns, dev, ino, hash, status)| {
            let hash = hash.filter(|_| status == "ok")?;
            Some(Row {
                id,
                size,
                mtime_ns,
                dev,
                ino,
                hash,
            })
        }),
    )
}

fn folder_fact(open: &places::Open, path: &[u8]) -> Result<ChosenFact> {
    let places::Thing::Folder(f) = &open.thing else {
        return Err(refused(super::refs::CHANGED));
    };
    let facts = f.facts().map_err(|_| refused(super::refs::CHANGED))?;
    Ok(ChosenFact {
        path: hex::encode(path),
        folder: true,
        dev: facts.dev,
        ino: facts.ino,
        size: None,
        mtime_ns: None,
        role: "only".into(),
        extras: 0,
    })
}

fn folder_thing(
    open: &places::Open,
    path: &[u8],
    files: i64,
    bytes: i64,
    role: &str,
) -> Result<Thing> {
    let places::Thing::Folder(f) = &open.thing else {
        return Err(refused(super::refs::CHANGED));
    };
    let facts = f.facts().map_err(|_| refused(super::refs::CHANGED))?;
    Ok(Thing {
        path: hex::encode(path),
        kind: "folder".into(),
        size: bytes,
        mtime_ns: facts.mtime_ns,
        dev: facts.dev,
        ino: facts.ino,
        files,
        bytes,
        role: role.into(),
    })
}

/// A delete as a file action's Plan, for the overlap rule only.
fn delete_plan(cx: &Ctx, chosen: &[Vec<u8>]) -> OpsPlan {
    let things = chosen
        .iter()
        .map(|p| super::plan::Thing {
            r: RefWire {
                place: "archive".into(),
                id: None,
                rel: Some(hex::encode(p)),
                batch: None,
                n: None,
            },
            place: "archive".into(),
            path: hex::encode(p),
            shown: lossy(p),
            folder: false,
            dev: 0,
            ino: 0,
            size: None,
            mtime_ns: None,
        })
        .collect();
    OpsPlan {
        by: cx.seen.who.key(),
        action: Action::Delete,
        things,
        to: None,
        name: None,
        days: None,
        instant: true,
        needs_dialog: true,
        typed: false,
        button: String::new(),
        lines: Vec::new(),
        files: 0,
        bytes: 0,
        counting: false,
        problem: String::new(),
        left_out: Vec::new(),
        undo_of: None,
        names: Vec::new(),
        leaves_hidden: false,
        enters_hidden: false,
        arrive_as: Vec::new(),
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
