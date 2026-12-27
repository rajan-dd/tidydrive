//! Making a Plan: the only way to ask the engine to move anything. The engine picks the items
//! from the index itself, checks that every finding keeps at least one copy, stores the Plan
//! and hands out its id. A Plan id it did not make, or a list of paths, moves nothing.

use super::manifest::{self, NEVER};
use super::{Engine, Refusal, Who, count, lossy, mirror, refuse, size_words};
use crate::access::Seen;
use crate::db::Paths;
use crate::paths::below;
use crate::scan::plan::Away;
use crate::shield::Shield;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// The `ask` of a delete (`Ask::Things`): the 24-hour rule does not hold for it, as the person
/// points at the very things and can put them back (03 section 6).
pub const THINGS: &str = "things";
/// The `ask` of an only-copy Plan (`Ask::OnlyCopy`).
pub const ONLY: &str = "only_copy";

/// The role of a Plan item that is another name of the very file that stays (a merge's second
/// name, file 15 F5): it goes as an ordinary item, frees nothing, and its kept copy is that
/// same file under its other name.
pub const SECOND_NAME: &str = "second_name";

/// How long a Plan can be used after it was made.
pub const PLAN_SECONDS: i64 = 3600;
/// Up to this many files, with nothing else unusual, a short notice is enough to confirm.
pub const TOAST_FILES: i64 = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thing {
    /// Hex of the path's bytes.
    pub path: String,
    pub kind: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub dev: i64,
    pub ino: i64,
    pub files: i64,
    pub bytes: i64,
    pub role: String,
}

impl Thing {
    pub fn path_bytes(&self) -> Vec<u8> {
        hex::decode(&self.path).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanGroup {
    /// 0 for an only copy.
    pub group: i64,
    pub kind: String,
    /// Hex of the content hash the finding is about (empty for an only copy).
    pub hash: String,
    pub confidence: String,
    pub extras: Vec<Thing>,
    /// Copies that may stay, best first. At least one is checked on the disk at the move.
    pub keepers: Vec<Thing>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanBody {
    pub by: String,
    pub only_copy: bool,
    pub retention_days: i64,
    /// True when the Plan dialog must be shown and its button pressed.
    pub needs_dialog: bool,
    pub button: String,
    pub groups: Vec<PlanGroup>,
    pub files: i64,
    pub bytes: i64,
    pub folders: i64,
    /// Plain sentences about what was asked for but left out.
    pub left_out: Vec<String>,
    /// What was asked: "sure", "probably", "groups", "members", "only_copy", "folder" or
    /// "things".
    pub ask: String,
    /// The word MOVE must be typed as well: a person's first three moves, very large Plans,
    /// and anything in a shared folder.
    #[serde(default)]
    pub typed: bool,
    /// Why MOVE must be typed, in one sentence for the page.
    #[serde(default)]
    pub typed_why: String,
    /// For a whole folder: its path (hex) and what stays in its place.
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub kept_in: Vec<String>,
    /// A delete (`Ask::Things`): the paths (hex) of the things as they were chosen, for the
    /// rules asked again at the run (rulings S and T, the overlap rule).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<String>,
    /// A delete: lines the dialog shows as they are (a Main folder that goes as an only copy,
    /// a big delete that takes a while).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The folder labels (Main folders, old copies) the Plan was made with (`labels_stamp`):
    /// a Plan made before a label changed is refused at its run, never run on old facts
    /// (handover 12 section Y rule 7).
    #[serde(default)]
    pub labels: Option<String>,
    /// A delete: each chosen thing as the Plan found it on the disk, and the lines it crossed
    /// (section Z), for the run to check again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<crate::safe::ops::things::ChosenFact>,
    #[serde(default)]
    pub lines: crate::safe::ops::things::Lines,
    /// A delete (file 15 F6): every file with more than one name at or below what is chosen, as
    /// the Plan found it, for the run to check again under the lock.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<crate::safe::ops::names::NamesFact>,
    /// The Undo this run is (`ops::undo`): the History line it undoes and its words, so a start
    /// after a crash inside it says it was that Undo (T1b-2; safety 3b item 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_of: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub undo_what: String,
    /// A delete from a list (T15): each listed file as the list showed it, checked again at the
    /// run, its content too where the scan had a hash (planning MUST 7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listed: Vec<crate::safe::ops::things::Listed>,
    /// Every folder that goes as a folder: what it holds, as the Plan found it (ruling CK, B3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<crate::safe::ops::held::Held>,
    /// `Ask::OnlyCopy`: the thing as it was read for the Plan (ruling CK, B2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<OnlyFact>,
}

/// The one thing of an only-copy Plan, read when the Plan was made: at its move it must be this
/// very thing with this very content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlyFact {
    pub dev: i64,
    pub ino: i64,
    pub size: i64,
    pub mtime_ns: i64,
    /// Hex of its BLAKE3; for a folder the digest of all it holds (`verify::content`).
    pub hash: String,
}

impl OnlyFact {
    /// Whether what is there now, read now, is what the Plan read.
    pub fn is_still(&self, now: &super::disk::Stat, hash: &[u8]) -> bool {
        (self.dev, self.ino) == (now.dev, now.ino)
            && (now.kind == super::disk::Kind::Folder
                || (self.size, self.mtime_ns) == (now.size, now.mtime_ns))
            && self.hash == hex::encode(hash)
    }
}

/// What a person asks the engine to plan.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    /// Every extra copy the rules are sure about.
    Sure,
    /// Also the ones the rules are probably right about.
    Probably,
    /// The extra copies of these findings.
    Groups { groups: Vec<i64> },
    /// These copies, each named by its finding and its item id there.
    Members { members: Vec<(i64, i64)> },
    /// One file or folder that has no other copy ("file" or "folder", and its id).
    OnlyCopy { item_kind: String, item: i64 },
    /// Everything in a folder that is a whole copy of what is kept in Main folders.
    Folder { dir: i64 },
    /// These files and folders, whatever copies exist (a delete, 03 section 6): an extra of a
    /// finding whose copy that stays is not chosen goes as that extra; a folder that is a whole
    /// copy goes by the folder rules; everything else goes as an only copy.
    Things {
        #[serde(default)]
        things: Vec<crate::safe::ops::plan::RefWire>,
        /// A tick selection instead of `things` (10 A). A folder ticked with things inside it
        /// unticked goes as the whole things around them (planning X(2), lifted in T1b-1:
        /// `Engine::delete_pick`).
        #[serde(default)]
        pick: Option<crate::safe::ops::plan::PickWire>,
        /// What a list showed of some of these files (T15, the Immich list; planning MUST 7):
        /// the Plan is refused when one is not as listed, and the run checks them again.
        #[serde(default)]
        listed: Vec<crate::safe::ops::things::Listed>,
    },
}

impl Ask {
    pub fn word(&self) -> &'static str {
        match self {
            Ask::Sure => "sure",
            Ask::Probably => "probably",
            Ask::Groups { .. } => "groups",
            Ask::Members { .. } => "members",
            Ask::OnlyCopy { .. } => ONLY,
            Ask::Folder { .. } => "folder",
            Ask::Things { .. } => THINGS,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanAnswer {
    pub id: String,
    pub expires: i64,
    pub body: PlanBody,
    pub text: String,
}

struct Member {
    item: i64,
    role: String,
    thing: Thing,
    /// Full hash of a file, fingerprint of a folder.
    content: Option<Vec<u8>>,
    ok_status: bool,
}

fn file_thing(
    conn: &Connection,
    paths: &mut Paths,
    id: i64,
) -> Result<Option<(Thing, Option<Vec<u8>>, bool)>> {
    let row: Option<(i64, Vec<u8>, i64, i64, i64, i64, Option<Vec<u8>>, String)> = conn
        .prepare_cached(
            "SELECT dir_id,name,size,mtime_ns,dev,ino,full_hash,status FROM files WHERE id=?1",
        )?
        .query_row([id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .optional()?;
    let Some((dir, name, size, mtime_ns, dev, ino, hash, status)) = row else {
        return Ok(None);
    };
    let path = paths.bytes(conn, dir, Some(&name))?;
    Ok(Some((
        Thing {
            path: hex::encode(&path),
            kind: "file".into(),
            size,
            mtime_ns,
            dev,
            ino,
            files: 1,
            bytes: size,
            role: String::new(),
        },
        hash,
        status == "ok",
    )))
}

fn folder_thing(
    conn: &Connection,
    paths: &mut Paths,
    id: i64,
) -> Result<Option<(Thing, Option<Vec<u8>>, bool)>> {
    let row: Option<(Option<Vec<u8>>, i64, i64, i64, i64)> = conn
        .prepare_cached(
            "SELECT fingerprint,total_size,file_count,mtime_ns,parent_id FROM dirs WHERE id=?1",
        )?
        .query_row([id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    let Some((fp, size, files, mtime_ns, parent)) = row else {
        return Ok(None);
    };
    if parent == 0 {
        return Ok(None);
    }
    let path = paths.bytes(conn, id, None)?;
    Ok(Some((
        Thing {
            path: hex::encode(&path),
            kind: "folder".into(),
            size,
            mtime_ns,
            dev: 0,
            ino: 0,
            files,
            bytes: size,
            role: String::new(),
        },
        fp,
        true,
    )))
}

fn thing(
    conn: &Connection,
    paths: &mut Paths,
    kind: &str,
    id: i64,
) -> Result<Option<(Thing, Option<Vec<u8>>, bool)>> {
    if kind == "folder" {
        folder_thing(conn, paths, id)
    } else {
        file_thing(conn, paths, id)
    }
}

impl Engine {
    /// Makes a Plan. Refused as a whole when any finding in it would keep no copy; things that
    /// may not go (protected, left alone, on a removable drive) are left out and named.
    pub fn plan(
        &self,
        conn: &Connection,
        who: &Who,
        ask: &Ask,
        retention_days: i64,
    ) -> Result<PlanAnswer> {
        let who_name = who.name(self.owner());
        let answer = self.plan_inner(conn, who, ask, retention_days);
        if let Err(e) = &answer
            && let Some(r) = e.downcast_ref::<Refusal>()
        {
            self.log(
                Some(conn),
                &who_name,
                "refused",
                "",
                &format!("A Plan by {who_name} was refused: {}", r.text),
                serde_json::json!({"groups": r.groups}),
            )?;
        }
        answer
    }

    fn plan_inner(
        &self,
        conn: &Connection,
        who: &Who,
        ask: &Ask,
        retention_days: i64,
    ) -> Result<PlanAnswer> {
        if !manifest::CHOICES.contains(&retention_days) {
            return refuse(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            );
        }
        let family = !who.is_owner();
        if let Ask::Things {
            things,
            pick,
            listed,
        } = ask
        {
            let picked;
            let things = match pick {
                None => things,
                Some(p) => {
                    picked = self.delete_pick(conn, who, things, p)?;
                    &picked
                }
            };
            let mut body = self.things_body(conn, who, things, retention_days)?;
            if !listed.is_empty() {
                if pick.is_some() {
                    return refuse("A list of files cannot be ticked in part. Read it again.");
                }
                self.things_listed(&mut body, things, listed)?;
            }
            return self.store_plan(conn, body);
        }
        if let Ask::Folder { dir } = ask {
            return self.plan_folder(conn, who, *dir, retention_days);
        }
        if family && !matches!(ask, Ask::Members { .. } | Ask::OnlyCopy { .. }) {
            return Err(Refusal::not_allowed(format!(
                "Only {} can clean up by rules. Pick copies in your own folders. {}",
                self.owner(),
                self.ask_owner()
            ))
            .into());
        }
        if let Ask::OnlyCopy { item_kind, item } = ask {
            if family {
                return Err(Refusal::not_allowed(format!(
                    "Only {} can move a file that has no other copy. {}",
                    self.owner(),
                    self.ask_owner()
                ))
                .into());
            }
            return self.plan_only_copy(conn, who, item_kind, *item);
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut paths = Paths::default();
        let shield = Shield::load(conn, &self.config.root)?;
        let away = Away::new(&self.config.root);
        let in_bin = mirror::in_bin_paths(conn, &self.config.root.path)?;
        let _ = root_id;
        let seen = self.seen_of(conn, who)?;
        // To a family member one answer for a finding that is not there, one with a hidden copy and
        // one that is all in other people's folders: trying numbers tells nothing.
        let gone = |g: i64| {
            if family {
                return self.not_yours();
            }
            Refusal::new(format!(
                "Finding {g} is not in the list any more. Open the list again."
            ))
            .into()
        };

        // Which copies were asked for, by finding.
        let mut wanted: Vec<(i64, Option<HashSet<i64>>)> = Vec::new();
        match ask {
            Ask::Sure | Ask::Probably => {
                let sql = if matches!(ask, Ask::Sure) {
                    "SELECT id FROM shown_groups WHERE hidden=0 AND confidence='sure' ORDER BY id"
                } else {
                    "SELECT id FROM shown_groups WHERE hidden=0 AND confidence IN ('sure','probably') ORDER BY id"
                };
                let ids: Vec<i64> = conn
                    .prepare(sql)?
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                wanted.extend(ids.into_iter().map(|g| (g, None)));
            }
            Ask::Groups { groups } => wanted.extend(groups.iter().map(|g| (*g, None))),
            Ask::Members { members } => {
                let mut by: HashMap<i64, HashSet<i64>> = HashMap::new();
                for (g, i) in members {
                    by.entry(*g).or_default().insert(*i);
                }
                let mut keys: Vec<i64> = by.keys().copied().collect();
                keys.sort();
                wanted.extend(keys.into_iter().map(|g| (g, by.remove(&g))));
            }
            Ask::OnlyCopy { .. } | Ask::Folder { .. } | Ask::Things { .. } => unreachable!(),
        }
        if wanted.is_empty() {
            return refuse("There is nothing to clean up in what was asked.");
        }

        let mut left_out: Vec<String> = Vec::new();
        let mut groups: Vec<(PlanGroup, Vec<Member>)> = Vec::new();
        for (g, picked) in wanted {
            let row: Option<(String, Vec<u8>, String, i64)> = conn
                .prepare_cached(
                    "SELECT kind,key_hash,confidence,hidden FROM shown_groups WHERE id=?1",
                )?
                .query_row([g], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            let Some((kind, key, confidence, hidden)) = row else {
                return Err(gone(g));
            };
            if hidden != 0 && family {
                return Err(gone(g));
            }
            if hidden != 0 {
                left_out.push(format!("Finding {g} is in a hidden folder."));
                continue;
            }
            let rows: Vec<(i64, String)> = conn
                .prepare_cached("SELECT item_id,role FROM group_members WHERE group_id=?1 ORDER BY role<>'keep', item_id")?
                .query_map([g], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let mut members = Vec::new();
            for (item, role) in rows {
                if let Some((mut t, content, ok)) = thing(conn, &mut paths, &kind, item)? {
                    t.role = role.clone();
                    members.push(Member {
                        item,
                        role,
                        thing: t,
                        content,
                        ok_status: ok,
                    });
                }
            }
            if !members
                .iter()
                .any(|m| seen.sees_binned(&m.thing.path_bytes()))
                && family
            {
                return Err(gone(g));
            }
            let mut extras = Vec::new();
            for m in &members {
                let chosen = match &picked {
                    Some(set) => set.contains(&m.item),
                    None => m.role == "extra",
                };
                if !chosen {
                    continue;
                }
                let path = m.thing.path_bytes();
                let shown = lossy(&path);
                if let Some(set) = &picked
                    && !set.contains(&m.item)
                {
                    continue;
                }
                if family_refuses(&seen, &path) {
                    return Err(self.not_yours());
                }
                if kind == "folder" && super::ops::guard::holds_a_setting(conn, who, &path)? {
                    return Err(Refusal::not_allowed(super::ops::guard::SETTINGS_HOLD).into());
                }
                if in_bin.contains(&path) {
                    left_out.push(format!("{shown} is in the Safe Bin already."));
                    continue;
                }
                if kind == "folder" && in_bin.iter().any(|b| below(b, &path)) {
                    left_out.push(format!("Part of {shown} is in the Safe Bin already."));
                    continue;
                }
                let held = if kind == "folder" {
                    shield.whole_folder(&path)
                } else {
                    shield.file(&path, m.content.as_deref())
                };
                if held.stays() || matches!(m.role.as_str(), "protected" | "leave") {
                    left_out.push(format!("{shown} is protected or left alone, so it stays."));
                    continue;
                }
                if away.uncounted_place(&path, kind == "folder")
                    && !self.config.safety.removable_allow_changes
                {
                    left_out.push(format!(
                        "{shown} is on a removable drive that may not be changed."
                    ));
                    continue;
                }
                if !m.ok_status || m.content.is_none() {
                    left_out.push(format!(
                        "{shown} has no checked content, so it counts as an only copy."
                    ));
                    continue;
                }
                if m.content.as_deref() != Some(&key[..]) {
                    left_out.push(format!(
                        "{shown} is not the same as the rest of its finding any more."
                    ));
                    continue;
                }
                extras.push(m.thing.clone());
            }
            if extras.is_empty() {
                continue;
            }
            groups.push((
                PlanGroup {
                    group: g,
                    kind: kind.clone(),
                    hash: hex::encode(&key),
                    confidence: if matches!(ask, Ask::Members { .. }) && confidence != "sure" {
                        "chosen".into()
                    } else {
                        confidence
                    },
                    extras,
                    keepers: Vec::new(),
                },
                members,
            ));
        }

        // A thing inside a folder that goes with the Plan goes with that folder.
        let folders_going: Vec<Vec<u8>> = groups
            .iter()
            .flat_map(|(g, _)| g.extras.iter())
            .filter(|t| t.kind == "folder")
            .map(Thing::path_bytes)
            .collect();
        for (g, _) in &mut groups {
            g.extras.retain(|t| {
                let p = t.path_bytes();
                !folders_going.iter().any(|f| below(&p, f))
            });
        }
        // Two names of one file (hard links) are one copy (file 15 F4). An extra copy with
        // several names goes with every one of them in this batch, or stays whole: a name that
        // is the kept file, is protected or left alone, lies outside the person's folders, or
        // was not seen by the scan keeps the file, and moving the others would free nothing.
        for (g, members) in &mut groups {
            if g.kind != "file" {
                continue;
            }
            let chosen: HashSet<String> = g.extras.iter().map(|t| t.path.clone()).collect();
            // Names that stay by a mark or a leave-alone rule, as the rules are now.
            let held: HashSet<i64> = members
                .iter()
                .filter(|m| {
                    matches!(m.role.as_str(), "protected" | "leave")
                        || shield
                            .file(&m.thing.path_bytes(), m.content.as_deref())
                            .stays()
                })
                .map(|m| m.item)
                .collect();
            let mut verdicts: Vec<((i64, i64), Option<String>)> = Vec::new();
            for t in &g.extras {
                if verdicts.iter().any(|v| v.0 == (t.dev, t.ino)) {
                    continue;
                }
                let why = stays_whole(conn, &mut paths, &seen, &in_bin, &held, &chosen, t)?;
                verdicts.push(((t.dev, t.ino), why));
            }
            g.extras.retain(|t| {
                verdicts
                    .iter()
                    .all(|v| v.0 != (t.dev, t.ino) || v.1.is_none())
            });
            left_out.extend(verdicts.into_iter().filter_map(|v| v.1));
        }
        // The names of the kept files: never an extra, and said once (file 15 F4).
        let kept_names: i64 = groups
            .iter()
            .filter(|(g, _)| g.kind == "file")
            .map(|(_, members)| {
                let known = |m: &&Member| seen.sees_binned(&m.thing.path_bytes());
                members
                    .iter()
                    .filter(|m| m.role == "link")
                    .filter(known)
                    .count() as i64
            })
            .sum();
        if kept_names > 0 {
            left_out.push(if kept_names == 1 {
                "1 is a second name of a kept file. It uses no space and stays.".to_string()
            } else {
                format!(
                    "{} are second names of kept files. They use no space and stay.",
                    count(kept_names, "", "").trim_end()
                )
            });
        }
        groups.retain(|(g, _)| !g.extras.is_empty());
        let going: Vec<Vec<u8>> = groups
            .iter()
            .flat_map(|(g, _)| g.extras.iter().map(Thing::path_bytes))
            .collect();
        let going_set: HashSet<&Vec<u8>> = going.iter().collect();

        // Keep at least one copy of everything.
        let mut no_copy: Vec<(i64, String)> = Vec::new();
        let in_doubt = super::unsaved::folders(conn)?;
        for (g, members) in &mut groups {
            let extra_inodes: HashSet<(i64, i64)> = g
                .extras
                .iter()
                .filter(|t| t.kind == "file")
                .map(|t| (t.dev, t.ino))
                .collect();
            let mut same_file = None;
            let mut not_saved = None;
            for m in members.iter() {
                let p = m.thing.path_bytes();
                if going_set.contains(&p) {
                    continue;
                }
                let why_not = if going.iter().any(|x| below(&p, x)) {
                    Some("inside something that goes")
                } else if going.iter().any(|x| below(x, &p)) {
                    Some("holds something that goes")
                } else if away.uncounted_place(&p, g.kind == "folder") {
                    Some("in the Safe Bin or on a removable drive")
                } else if in_bin.contains(&p) {
                    Some("in the Safe Bin")
                } else if !m.ok_status
                    || m.content.as_deref() != hex::decode(&g.hash).ok().as_deref()
                {
                    Some("not the same any more")
                } else if g.kind == "file" && extra_inodes.contains(&(m.thing.dev, m.thing.ino)) {
                    same_file = Some(p.clone());
                    Some("the same file")
                } else if !seen.sees(&p) {
                    // A copy out of the person's sight keeps nothing for them, as for a delete.
                    Some("out of sight")
                } else if super::unsaved::touches(&in_doubt, &p, g.kind == "folder") {
                    not_saved = Some(p.clone());
                    Some("it may not be saved on the disk")
                } else {
                    None
                };
                if why_not.is_none() {
                    g.keepers.push(m.thing.clone());
                }
            }
            if g.keepers.is_empty() {
                // To a family member the words of an only copy, whether a copy is out of their
                // sight or not.
                if family && same_file.is_none() && not_saved.is_none() {
                    return Err(self.only_copy_words(&g.extras[0].path_bytes(), None));
                }
                let first = lossy(&g.extras[0].path_bytes());
                let text = match (same_file, not_saved) {
                    (_, Some(other)) => format!(
                        "{} may not be saved on the disk, so {first} stays",
                        if seen.sees_binned(&other) {
                            lossy(&other)
                        } else {
                            "the copy that stays".to_string()
                        }
                    ),
                    (Some(other), None) => format!(
                        "{first} and {} are two names of the same file, not two copies",
                        name_for(&seen, &other)
                    ),
                    (None, None) => format!("every copy of {first} would be in the Safe Bin"),
                };
                no_copy.push((g.group, text));
            }
        }
        if !no_copy.is_empty() {
            let list: Vec<String> = no_copy
                .iter()
                .take(5)
                .map(|(g, t)| format!("finding {g}: {t}"))
                .collect();
            let mut r = Refusal::new(format!(
                "Nothing was moved: {} would keep no copy ({}{}).",
                count(no_copy.len() as i64, "finding", "findings"),
                list.join("; "),
                if no_copy.len() > 5 { "; and more" } else { "" }
            ));
            r.groups = no_copy;
            return Err(r.into());
        }
        if groups.is_empty() {
            return refuse(match left_out.first() {
                Some(why) => format!("Nothing can be moved: {why}"),
                None => "There is nothing to clean up in what was asked.".into(),
            });
        }
        let body = self.finish_body(
            who,
            ask,
            retention_days,
            false,
            groups.into_iter().map(|g| g.0).collect(),
            left_out,
        );
        self.store_plan(conn, body)
    }

    pub(super) fn finish_body(
        &self,
        who: &Who,
        ask: &Ask,
        retention_days: i64,
        only_copy: bool,
        groups: Vec<PlanGroup>,
        left_out: Vec<String>,
    ) -> PlanBody {
        let things = groups.iter().flat_map(|g| g.extras.iter());
        // Files, not names (file 15 F2): the names of one file count once, and a second name
        // of the file that stays (a merge's) is no file that goes and frees nothing.
        let mut seen: HashSet<(i64, i64)> = HashSet::new();
        let (mut files, mut bytes) = (0i64, 0i64);
        for t in things.clone() {
            if t.role == SECOND_NAME
                || (t.kind == "file" && t.ino != 0 && !seen.insert((t.dev, t.ino)))
            {
                continue;
            }
            files += t.files;
            bytes += t.bytes;
        }
        let folders = things.filter(|t| t.kind == "folder").count() as i64;
        let all_sure = groups.iter().all(|g| g.confidence == "sure");
        let needs_dialog = only_copy
            || folders > 0
            || files > TOAST_FILES
            || !all_sure
            || matches!(ask, Ask::Probably)
            || retention_days != self.config.safety.default_retention_days;
        PlanBody {
            by: who.key(),
            only_copy,
            retention_days: if only_copy { NEVER } else { retention_days },
            needs_dialog,
            button: format!("Move {} to the Safe Bin", count(files, "file", "files")),
            groups,
            files,
            bytes,
            folders,
            left_out,
            ask: ask.word().into(),
            typed: false,
            typed_why: String::new(),
            folder: None,
            kept_in: Vec::new(),
            chosen: Vec::new(),
            notes: Vec::new(),
            labels: None,
            facts: Vec::new(),
            lines: Default::default(),
            names: Vec::new(),
            undo_of: None,
            undo_what: String::new(),
            listed: Vec::new(),
            held: Vec::new(),
            only: None,
        }
    }

    pub(crate) fn store_plan(&self, conn: &Connection, mut body: PlanBody) -> Result<PlanAnswer> {
        body.labels = Some(labels_stamp(conn)?);
        let id = hex::encode(rand::random::<[u8; 16]>());
        let now = self.now();
        let expires = now + PLAN_SECONDS;
        conn.execute(
            "INSERT INTO cleanup_plans(id,by_who,created,expires,state,body) VALUES(?1,?2,?3,?4,'open',?5)",
            params![id, body.by, now, expires, serde_json::to_string(&body)?],
        )?;
        let mut text = format!(
            "{} ({}) can go to the Safe Bin, kept {}.",
            count(body.files, "file", "files"),
            size_words(body.bytes),
            manifest::retention_word(body.retention_days)
        );
        let names = body
            .groups
            .iter()
            .flat_map(|g| g.extras.iter())
            .filter(|t| t.role == SECOND_NAME)
            .count() as i64;
        if names > 0 {
            // Said as what they are (ruling K Q1): second names, not copies.
            text.push_str(&format!(
                " {} of files that stay {} too: the same files under another name, not copies, so they free no space.",
                count(names, "second name", "second names"),
                if names == 1 { "goes" } else { "go" }
            ));
        }
        if !body.left_out.is_empty() {
            text.push_str(&format!(
                " {} left out.",
                count(body.left_out.len() as i64, "thing is", "things are")
            ));
        }
        Ok(PlanAnswer {
            id,
            expires,
            body,
            text,
        })
    }

    /// A file or folder that has no other copy: the owner only, alone in its Plan, never
    /// removed by time.
    fn plan_only_copy(
        &self,
        conn: &Connection,
        who: &Who,
        item_kind: &str,
        item: i64,
    ) -> Result<PlanAnswer> {
        if !matches!(item_kind, "file" | "folder") {
            return refuse("Name a file or a folder.");
        }
        let open: i64 = conn.query_row(
            "SELECT count(*) FROM cleanup_plans WHERE state IN ('open','running') AND expires>?1 AND body LIKE '%\"only_copy\":true%'",
            [self.now()],
            |r| r.get(0),
        )?;
        if open > 0 {
            return refuse(
                "Another Plan for a file without copies is waiting. Use or let go of that one first.",
            );
        }
        let mut paths = Paths::default();
        let Some((mut t, content, ok)) = thing(conn, &mut paths, item_kind, item)? else {
            return refuse("That is not in the index any more.");
        };
        let path = t.path_bytes();
        let shown = lossy(&path);
        let shield = Shield::load(conn, &self.config.root)?;
        let held = if item_kind == "folder" {
            shield.whole_folder(&path)
        } else {
            shield.file(&path, content.as_deref())
        };
        if held.stays() {
            return refuse(format!("{shown} is protected or left alone, so it stays."));
        }
        if !ok {
            return refuse(format!("{shown} was not found at the last scan."));
        }
        if mirror::in_bin_paths(conn, &self.config.root.path)?.contains(&path) {
            return refuse(format!("{shown} is in the Safe Bin already."));
        }
        if Away::new(&self.config.root).uncounted_place(&path, item_kind == "folder")
            && !self.config.safety.removable_allow_changes
        {
            return refuse(format!(
                "{shown} is on a removable drive that may not be changed."
            ));
        }
        // Read now: the run moves only this very thing with this very content (ruling CK, B2).
        let root = self.root()?;
        let found = match super::verify::find(&root, &path) {
            Ok(f) if (f.stat.kind == super::disk::Kind::Folder) == (item_kind == "folder") => f,
            _ => return refuse(format!("{shown} is not there any more. Scan again.")),
        };
        let look = super::verify::Look {
            now: self.now(),
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: None,
        };
        let read = match super::verify::content(&found.parent, &found.name, &found.stat, &look) {
            Ok(c) => c,
            Err(why) => return refuse(format!("{shown} cannot be planned: {why}.")),
        };
        (t.dev, t.ino, t.mtime_ns) = (found.stat.dev, found.stat.ino, found.stat.mtime_ns);
        (t.size, t.files, t.bytes) = (read.bytes, read.files, read.bytes);
        let only = OnlyFact {
            dev: found.stat.dev,
            ino: found.stat.ino,
            size: found.stat.size,
            mtime_ns: found.stat.mtime_ns,
            hash: hex::encode(&read.hash),
        };
        let mut held = Vec::new();
        if item_kind == "folder" {
            let root_id = crate::scan::root_id(conn, &self.config)?;
            let (apart, own) = (HashSet::new(), Default::default());
            held.push(super::ops::held::look(
                conn, root_id, &root, &path, &apart, &own,
            )?);
        }
        let group = PlanGroup {
            group: 0,
            kind: item_kind.into(),
            hash: String::new(),
            confidence: "only".into(),
            extras: vec![t],
            keepers: Vec::new(),
        };
        let ask = Ask::OnlyCopy {
            item_kind: item_kind.into(),
            item,
        };
        let mut body = self.finish_body(who, &ask, NEVER, true, vec![group], Vec::new());
        body.notes = super::ops::held::lines(&held)?;
        (body.held, body.only) = (held, Some(only));
        self.store_plan(conn, body)
    }
}

/// Why an extra file with more than one name must stay whole, or None when every name of it
/// goes in this Plan or waits in the Safe Bin already (file 15 F4).
/// `held`: the item ids of names that stay by a mark or a leave-alone rule.
pub(super) fn stays_whole(
    conn: &Connection,
    paths: &mut Paths,
    seen: &Seen,
    in_bin: &HashSet<Vec<u8>>,
    held: &HashSet<i64>,
    chosen: &HashSet<String>,
    t: &Thing,
) -> Result<Option<String>> {
    let names: Vec<(i64, i64, Vec<u8>, i64)> = conn
        .prepare_cached(
            "SELECT id,dir_id,name,nlink FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone' ORDER BY id",
        )?
        .query_map(params![t.dev, t.ino], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let most = names.iter().map(|n| n.3).max().unwrap_or(1);
    if most <= 1 {
        return Ok(None);
    }
    let shown = lossy(&t.path_bytes());
    let mut outside_bin = 0i64;
    for (id, dir, name, _) in &names {
        let p = paths.bytes(conn, *dir, Some(name))?;
        if in_bin.contains(&p) {
            continue;
        }
        outside_bin += 1;
        if chosen.contains(&hex::encode(&p)) {
            continue;
        }
        let other = name_for(seen, &p);
        return Ok(Some(if held.contains(id) && theirs(seen, &p) {
            format!(
                "{shown} and {other} are two names of the same file, not two copies, so it stays: {other} is protected or left alone."
            )
        } else {
            format!(
                "{shown} and {other} are two names of the same file, not two copies, so it stays."
            )
        }));
    }
    // Names the index does not hold: in the Safe Bin already, or somewhere the scan did not see.
    // A Safe Bin item counts only when it is this very file, by device and inode (AG SHOULD 7).
    let binned: i64 = conn.query_row(
        "SELECT count(*) FROM bin_items WHERE kind='file' AND dev=?1 AND ino=?2 AND state IN ('in_bin','moving','putting_back')",
        params![t.dev, t.ino],
        |r| r.get(0),
    )?;
    if most > outside_bin + binned {
        return Ok(Some(format!(
            "{shown} has another name the scan did not see, so moving it would free nothing; it stays."
        )));
    }
    Ok(None)
}

/// The path of the other name of a hard-linked file, or plain words when it lies outside what
/// the person may see: a refusal or History line must never show a family member a path there.
fn name_for(seen: &Seen, path: &[u8]) -> String {
    if theirs(seen, path) {
        lossy(path)
    } else {
        "another name outside your folders".to_string()
    }
}

/// In the person's own folders, and nothing hidden from them there.
fn theirs(seen: &Seen, path: &[u8]) -> bool {
    seen.who.may_touch(path) && !seen.hidden_for_me(path)
}

fn family_refuses(seen: &Seen, path: &[u8]) -> bool {
    !seen.may_change(path)
}

/// The folder labels as they are now, in one word: what a Plan was made with.
pub fn labels_stamp(conn: &Connection) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    let mut stmt = conn.prepare("SELECT path,label FROM folder_labels ORDER BY path")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let path: Vec<u8> = r.get(0)?;
        let label: String = r.get(1)?;
        hasher.update(&(path.len() as u64).to_le_bytes());
        hasher.update(&path);
        hasher.update(label.as_bytes());
        hasher.update(b"\0");
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// A stored Plan, if it is one the engine made, still open and not too old.
pub fn load(conn: &Connection, id: &str) -> Result<Option<(String, i64, PlanBody)>> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let row: Option<(String, i64, String)> = conn
        .query_row(
            "SELECT state,expires,body FROM cleanup_plans WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((state, expires, body)) => Some((state, expires, serde_json::from_str(&body)?)),
        None => None,
    })
}
