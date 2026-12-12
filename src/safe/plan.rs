//! Making a Plan: the only way to ask the engine to move anything. The engine picks the items
//! from the index itself, checks that every finding keeps at least one copy, stores the Plan
//! and hands out its id. A Plan id it did not make, or a list of paths, moves nothing.

use super::manifest::{self, NEVER};
use super::{Engine, Refusal, Who, count, lossy, mirror, refuse, size_words};
use crate::db::{self, Paths};
use crate::paths::below;
use crate::scan::plan::Away;
use crate::shield::Shield;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// The `ask` of a Plan the engine makes itself for the Undo of a new folder or file (it is
/// never a word a page can send): the 24-hour rule does not hold for it, as the person points
/// at the very thing they just made (03 section 6).
pub const UNDO_MADE: &str = "undo_made";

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
    /// What was asked: "sure", "probably", "groups", "members", "only_copy" or "folder".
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
    /// The Undo of a new folder or file (`UNDO_MADE`): its History line, and the words of
    /// what goes, for the line this run writes (UI review 3a U5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_of: Option<(i64, String)>,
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
}

impl Ask {
    fn word(&self) -> &'static str {
        match self {
            Ask::Sure => "sure",
            Ask::Probably => "probably",
            Ask::Groups { .. } => "groups",
            Ask::Members { .. } => "members",
            Ask::OnlyCopy { .. } => "only_copy",
            Ask::Folder { .. } => "folder",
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
        let in_bin = mirror::in_bin_paths(conn)?;
        let _ = root_id;

        // Which copies were asked for, by finding.
        let mut wanted: Vec<(i64, Option<HashSet<i64>>)> = Vec::new();
        match ask {
            Ask::Sure | Ask::Probably => {
                let sql = if matches!(ask, Ask::Sure) {
                    "SELECT id FROM groups WHERE hidden=0 AND confidence='sure' ORDER BY id"
                } else {
                    "SELECT id FROM groups WHERE hidden=0 AND confidence IN ('sure','probably') ORDER BY id"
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
            Ask::OnlyCopy { .. } | Ask::Folder { .. } => unreachable!(),
        }
        if wanted.is_empty() {
            return refuse("There is nothing to clean up in what was asked.");
        }

        let mut left_out: Vec<String> = Vec::new();
        let mut groups: Vec<(PlanGroup, Vec<Member>)> = Vec::new();
        for (g, picked) in wanted {
            let row: Option<(String, Vec<u8>, String, i64)> = conn
                .prepare_cached("SELECT kind,key_hash,confidence,hidden FROM groups WHERE id=?1")?
                .query_row([g], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            let Some((kind, key, confidence, hidden)) = row else {
                return refuse(format!(
                    "Finding {g} is not in the index any more. Look again after the next scan."
                ));
            };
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
                if family_refuses(who, &path) {
                    return Err(self.not_yours());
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
        // Two names of one file (hard links) are one copy: a name whose file stays under
        // another name is not a copy that can go.
        for (g, members) in &mut groups {
            if g.kind != "file" {
                continue;
            }
            let chosen: HashSet<String> = g.extras.iter().map(|t| t.path.clone()).collect();
            let staying: Vec<&Thing> = members
                .iter()
                .map(|m| &m.thing)
                .filter(|t| !chosen.contains(&t.path))
                .collect();
            g.extras.retain(|t| {
                match staying.iter().find(|s| s.dev == t.dev && s.ino == t.ino) {
                    Some(s) => {
                        left_out.push(format!(
                            "{} and {} are two names of the same file, not two copies, so it stays.",
                            lossy(&t.path_bytes()),
                            name_for(who, &s.path_bytes())
                        ));
                        false
                    }
                    None => true,
                }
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
        for (g, members) in &mut groups {
            let extra_inodes: HashSet<(i64, i64)> = g
                .extras
                .iter()
                .filter(|t| t.kind == "file")
                .map(|t| (t.dev, t.ino))
                .collect();
            let mut same_file = None;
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
                } else {
                    None
                };
                if why_not.is_none() {
                    g.keepers.push(m.thing.clone());
                }
            }
            if g.keepers.is_empty() {
                let first = lossy(&g.extras[0].path_bytes());
                let text = match same_file {
                    Some(other) => format!(
                        "{first} and {} are two names of the same file, not two copies",
                        name_for(who, &other)
                    ),
                    None => format!("every copy of {first} would be in the Safe Bin"),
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
        let files: i64 = things.clone().map(|t| t.files).sum();
        let bytes: i64 = things.clone().map(|t| t.bytes).sum();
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
            undo_of: None,
        }
    }

    pub(crate) fn store_plan(&self, conn: &Connection, body: PlanBody) -> Result<PlanAnswer> {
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
        let Some((t, content, ok)) = thing(conn, &mut paths, item_kind, item)? else {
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
        if mirror::in_bin_paths(conn)?.contains(&path) {
            return refuse(format!("{shown} is in the Safe Bin already."));
        }
        if Away::new(&self.config.root).uncounted_place(&path, item_kind == "folder")
            && !self.config.safety.removable_allow_changes
        {
            return refuse(format!(
                "{shown} is on a removable drive that may not be changed."
            ));
        }
        let _ = db::lossy;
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
        let body = self.finish_body(who, &ask, NEVER, true, vec![group], Vec::new());
        self.store_plan(conn, body)
    }
}

/// The path of the other name of a hard-linked file, or plain words when it lies outside what
/// the person may see: a refusal or History line must never show a family member a path there.
fn name_for(who: &Who, path: &[u8]) -> String {
    if who.may_touch(path) {
        lossy(path)
    } else {
        "another name outside your folders".to_string()
    }
}

fn family_refuses(who: &Who, path: &[u8]) -> bool {
    !who.may_touch(path)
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
