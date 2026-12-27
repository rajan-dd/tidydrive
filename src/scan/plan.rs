//! Makes the suggestions of all findings agree with each other. Without this, one finding
//! could suggest keeping the very copy another one calls extra, and following both would
//! lose every copy. Folder findings are settled first, largest first:
//! a kept folder is never inside an extra one, and an extra one never holds a kept one.
//! Which copy stays is decided in `keeper`; here its answer is fitted to what is settled already.
//! Protected copies and copies under a leave-alone rule are never extra, and neither is a
//! folder that holds one.

use super::sets::{Sets, content_key};
use crate::config::RootConfig;
use crate::db::Paths;
use crate::homes::Labels;
use crate::keeper::{self, Candidate, Confidence, Decision, Label, Pair, Rule};
use crate::shield::{Reason, Shield, Why};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Keep,
    Extra,
    /// The same physical file as the kept one, or a folder that shares some with it.
    Link,
    /// Inside a folder already listed as an extra copy.
    InExtra,
    /// Inside a folder we suggest keeping, or holding one.
    InKept,
    /// The admin protected it, or something in it.
    Protected,
    /// A leave-alone rule covers it, or something in it.
    Leave,
    /// Nothing is decided; a person has to look.
    Check,
    /// It stays beside the kept copy, as part of another set or of a Home.
    Both,
}

impl Role {
    pub fn word(self) -> &'static str {
        match self {
            Role::Keep => "keep",
            Role::Extra => "extra",
            Role::Link => "link",
            Role::InExtra => "in_extra",
            Role::InKept => "in_kept",
            Role::Protected => "protected",
            Role::Leave => "leave",
            Role::Check => "check",
            Role::Both => "both",
        }
    }
}

/// Places that never hold a kept copy: removable drives.
pub struct Away {
    whole: bool,
    prefixes: Vec<String>,
}

impl Away {
    pub fn new(root: &RootConfig) -> Away {
        Away {
            whole: root.removable,
            prefixes: root
                .removable_prefixes
                .iter()
                .map(|p| format!("{}/", p.trim_matches('/').to_lowercase()))
                .collect(),
        }
    }
    /// On a removable drive or in a Safe Bin, where a copy never counts as kept.
    pub fn uncounted_place(&self, path: &[u8], is_folder: bool) -> bool {
        self.covers(path, is_folder) || in_safe_bin(path)
    }

    /// Also true for a folder that holds such a place.
    fn covers(&self, path: &[u8], is_folder: bool) -> bool {
        if self.whole {
            return true;
        }
        if self.prefixes.is_empty() {
            return false;
        }
        let path = format!("{}/", String::from_utf8_lossy(path).to_lowercase());
        self.prefixes
            .iter()
            .any(|p| path.starts_with(p) || (is_folder && p.starts_with(&path)))
    }
}

fn in_safe_bin(path: &[u8]) -> bool {
    path.split(|b| *b == b'/')
        .any(|n| n == super::walk::SAFE_BIN)
}

pub struct Plan {
    kept: HashSet<i64>,
    holds_kept: HashSet<i64>,
    /// Folders that go, and how sure that is.
    extra: HashMap<i64, Confidence>,
    /// Folders that wait for a person's decision.
    undecided: HashSet<i64>,
    /// Folders in findings without a Home, whose every file has a copy in a Home. Keeping one
    /// of them as the kept folder would hold back what the Home has; their files are decided
    /// one by one instead.
    by_file: HashSet<i64>,
    /// Of each folder in a finding, whether every file in it has a copy in a Home; empty when
    /// no folder is a Home.
    in_homes: HashMap<i64, bool>,
    /// Folders with a file below them that has more than one name.
    linked: Option<HashSet<i64>>,
    generation: i64,
    sets: Sets,
    labels: Labels,
    away: Away,
    pub paths: Paths,
    pub shield: Shield,
}

pub struct Member {
    /// The folder itself, or the folder a file is in.
    pub dir_id: i64,
    pub candidate: Candidate,
    pub why: Why,
}

/// Bits of `plan_dirs`: the Homes hold every file of this folder, or not every one.
pub(super) const IN_HOMES: i64 = 32;
pub(super) const NOT_IN_HOMES: i64 = 64;

/// So many files are looked up one by one; more are faster read all at once.
const MOST_LOOKS: usize = 20_000;

/// Looks up what the Homes hold, each content and each folder once.
#[derive(Default)]
struct HomeLook {
    left: usize,
    files: HashMap<Vec<u8>, bool>,
    folders: HashMap<i64, bool>,
}

impl HomeLook {
    /// Whether a Home holds this content. None when there were too many looks.
    fn holds(&mut self, plan: &mut Plan, conn: &Connection, hash: &[u8]) -> Result<Option<bool>> {
        if let Some(held) = self.files.get(hash) {
            return Ok(Some(*held));
        }
        let mut stmt = conn.prepare_cached(
            "SELECT dir_id,name FROM files WHERE full_hash=?1 AND generation=?2 AND +status='ok'",
        )?;
        let mut rows = stmt.query(params![hash, plan.generation])?;
        let mut held = false;
        while let Some(r) = rows.next()? {
            if self.left == 0 {
                return Ok(None);
            }
            self.left -= 1;
            let name: Vec<u8> = r.get(1)?;
            let path = plan.paths.bytes(conn, r.get(0)?, Some(&name))?;
            if plan.counts_in_home(&path) {
                held = true;
                break;
            }
        }
        self.files.insert(hash.to_vec(), held);
        Ok(Some(held))
    }

    /// Whether the Homes hold every file in a folder, at any depth.
    fn folder(&mut self, plan: &mut Plan, conn: &Connection, dir: i64) -> Result<Option<bool>> {
        if let Some(all) = self.folders.get(&dir) {
            return Ok(Some(*all));
        }
        let hashes: Vec<Option<Vec<u8>>> = conn
            .prepare_cached(
                "SELECT full_hash FROM files WHERE dir_id=?1 AND generation=?2 AND size>0 AND status<>'gone'",
            )?
            .query_map([dir, plan.generation], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut all = true;
        for hash in hashes {
            // A file that was not read is held by none.
            let held = match hash {
                Some(hash) => self.holds(plan, conn, &hash)?,
                None => Some(false),
            };
            let Some(held) = held else { return Ok(None) };
            all = held;
            if !all {
                break;
            }
        }
        if all {
            let below: Vec<i64> = conn
                .prepare_cached("SELECT id FROM dirs WHERE parent_id=?1 AND generation=?2")?
                .query_map([dir, plan.generation], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for id in below {
                let Some(held) = self.folder(plan, conn, id)? else {
                    return Ok(None);
                };
                all = held;
                if !all {
                    break;
                }
            }
        }
        self.folders.insert(dir, all);
        Ok(Some(all))
    }
}

/// Where a copy is, next to what is already settled.
struct Place {
    extra: Option<Confidence>,
    kept: bool,
    undecided: bool,
}

/// What is settled for one finding.
pub struct Settled {
    pub roles: Vec<Role>,
    pub rule: Rule,
    pub confidence: Confidence,
}

impl Settled {
    pub fn reason(&self) -> &'static str {
        self.rule.reason()
    }
}

/// The role of a member that stays by rule or by mark. A leave-alone rule is the stronger one.
fn staying(why: &Why) -> Option<Role> {
    if why.leave.is_some() {
        Some(Role::Leave)
    } else if why.mark.is_some() {
        Some(Role::Protected)
    } else {
        None
    }
}

impl Plan {
    /// Settles the shield too: `find_holders` runs here, so a plan never goes without it.
    /// `named`: the folders that hold something left alone by name, when they are known.
    /// `part`: only what `part::refresh` noted has changed since the last time.
    pub fn new(
        conn: &Connection,
        root: &RootConfig,
        root_id: i64,
        generation: i64,
        named: Option<&[(i64, String)]>,
        part: bool,
    ) -> Result<Plan> {
        let mut paths = Paths::default();
        let mut shield = Shield::load(conn, root)?;
        let found;
        let named = match named {
            Some(named) => named,
            None => {
                found = shield.named_holders(conn, root_id, generation)?;
                &found
            }
        };
        shield.find_holders(conn, root_id, generation, &mut paths, named)?;
        let mut plan = Plan {
            kept: HashSet::new(),
            holds_kept: HashSet::new(),
            extra: HashMap::new(),
            undecided: HashSet::new(),
            by_file: HashSet::new(),
            in_homes: HashMap::new(),
            linked: None,
            generation,
            sets: Sets::default(),
            labels: Labels::load(conn)?,
            away: Away::new(root),
            paths,
            shield,
        };
        plan.find_by_file(conn, root_id, part)?;
        Ok(plan)
    }

    pub fn by_file(&self) -> &HashSet<i64> {
        &self.by_file
    }

    fn find_by_file(&mut self, conn: &Connection, root_id: i64, part: bool) -> Result<()> {
        if self.labels.homes().next().is_none() {
            return Ok(());
        }
        let rows: Vec<(i64, i64)> = conn
            .prepare(
                "SELECT m.group_id,m.item_id FROM groups g CROSS JOIN group_members m ON m.group_id=g.id
                  WHERE g.kind='folder' ORDER BY m.group_id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        if !(part && self.in_homes_again(conn, &rows)?) {
            self.in_homes = self.all_in_homes(conn, root_id, &rows)?;
        }
        for members in rows.chunk_by(|a, b| a.0 == b.0) {
            let mut all = true;
            for (_, id) in members {
                all = all && self.in_homes.get(id) == Some(&true);
                if !all {
                    break;
                }
                let path = self.paths.bytes(conn, *id, None)?;
                all = self.labels.of(&path, true) != Some(Label::Home)
                    && !self.shield.folder(*id, &path).stays();
            }
            if all {
                self.by_file.extend(members.iter().map(|m| m.1));
            }
        }
        Ok(())
    }

    /// Whether a file at `path` with some content is that content's copy in a Home, in a place
    /// that counts.
    fn counts_in_home(&self, path: &[u8]) -> bool {
        self.labels.of(path, false) == Some(Label::Home)
            && !self.away.uncounted_place(path, false)
            && self.shield.file(path, None).leave.is_none()
    }

    /// Of each folder of `rows`, whether the Homes hold all of it: reads the rows of all files.
    fn all_in_homes(
        &mut self,
        conn: &Connection,
        root_id: i64,
        rows: &[(i64, i64)],
    ) -> Result<HashMap<i64, bool>> {
        // The contents that a Home holds in a place that counts.
        let mut held: HashSet<u128> = HashSet::new();
        let homes: Vec<Vec<u8>> = self.labels.homes().map(<[u8]>::to_vec).collect();
        for home in homes {
            let Some(dir) = crate::db::dir_at(conn, root_id, &home)? else {
                continue;
            };
            let mut stmt = conn.prepare_cached(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
                 SELECT f.id,f.full_hash,f.dir_id,f.name FROM b CROSS JOIN files f ON f.dir_id=b.id
                  WHERE f.generation=?2 AND +f.status='ok' AND f.full_hash IS NOT NULL",
            )?;
            let mut rows = stmt.query(params![dir, self.generation])?;
            while let Some(r) = rows.next()? {
                let name: Vec<u8> = r.get(3)?;
                let path = self.paths.bytes(conn, r.get(2)?, Some(&name))?;
                if self.counts_in_home(&path) {
                    held.insert(content_key(r.get_ref(1)?.as_blob_or_null()?, r.get(0)?));
                }
            }
        }
        // Folders with something, at any depth, that no Home holds.
        let mut lacking: HashSet<i64> = HashSet::new();
        if !held.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT id,full_hash,dir_id FROM files WHERE generation=?1 AND size>0 AND status<>'gone'",
            )?;
            let mut rows = stmt.query([self.generation])?;
            while let Some(r) = rows.next()? {
                let dir: i64 = r.get(2)?;
                if !lacking.contains(&dir)
                    && !held.contains(&content_key(r.get_ref(1)?.as_blob_or_null()?, r.get(0)?))
                {
                    for id in self.paths.chain(conn, dir)? {
                        if !lacking.insert(id) {
                            break;
                        }
                    }
                }
            }
        }
        // A folder in a finding holds at least one file with something in it.
        Ok(rows
            .iter()
            .map(|(_, id)| (*id, !held.is_empty() && !lacking.contains(id)))
            .collect())
    }

    /// The same from what was known the last time (`plan_dirs`) and what `part::refresh` noted.
    /// False when that would be more work than `all_in_homes`.
    fn in_homes_again(&mut self, conn: &Connection, rows: &[(i64, i64)]) -> Result<bool> {
        let ids = |sql: &str| -> Result<HashSet<i64>> {
            Ok(conn
                .prepare(sql)?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?)
        };
        let mut known: HashMap<i64, bool> = conn
            .prepare("SELECT dir_id,state FROM plan_dirs WHERE state&?1<>0")?
            .query_map([IN_HOMES | NOT_IN_HOMES], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? & IN_HOMES != 0))
            })?
            .collect::<Result<_, _>>()?;
        for id in ids("SELECT id FROM temp.part_up")? {
            known.remove(&id);
        }
        // Contents that may have come into a Home or gone from one: each is looked up once.
        let mut look = HomeLook {
            left: MOST_LOOKS,
            ..HomeLook::default()
        };
        let mut stmt = conn.prepare(
            "SELECT key FROM temp.part_keys
             UNION SELECT f.full_hash FROM
               (WITH RECURSIVE b(id) AS (SELECT id FROM temp.part_dirs WHERE moved=1
                  UNION SELECT d.id FROM b CROSS JOIN dirs d ON d.parent_id=b.id) SELECT id FROM b) t
               CROSS JOIN files f ON f.dir_id=t.id WHERE f.full_hash IS NOT NULL",
        )?;
        let mut hashes = stmt.query([])?;
        while let Some(r) = hashes.next()? {
            let hash: Vec<u8> = r.get(0)?;
            let Some(held) = look.holds(self, conn, &hash)? else {
                return Ok(false);
            };
            let dirs: Vec<i64> = conn
                .prepare_cached(
                    "SELECT DISTINCT dir_id FROM files
                      WHERE full_hash=?1 AND generation=?2 AND size>0 AND status<>'gone'",
                )?
                .query_map(params![hash, self.generation], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for dir in dirs {
                for id in self.paths.chain(conn, dir)? {
                    if held {
                        // It may have been the only one missing there.
                        if known.get(&id) == Some(&false) {
                            known.remove(&id);
                        }
                    } else {
                        known.insert(id, false);
                    }
                }
            }
        }
        for (_, id) in rows {
            let all = match known.get(id) {
                Some(all) => *all,
                None => match look.folder(self, conn, *id)? {
                    Some(all) => all,
                    None => return Ok(false),
                },
            };
            self.in_homes.insert(*id, all);
        }
        Ok(true)
    }

    /// What the folder findings settled, as bits for each folder: 1 extra, 2 kept,
    /// 4 undecided, 16 extra but not for sure. And what `in_homes` knows.
    pub fn states(&self) -> HashMap<i64, i64> {
        let mut out = HashMap::new();
        for (id, confidence) in &self.extra {
            let sure = *confidence == Confidence::Sure;
            out.insert(*id, if sure { 1 } else { 17 });
        }
        for (set, bit) in [(&self.kept, 2), (&self.undecided, 4)] {
            for id in set {
                *out.entry(*id).or_insert(0) |= bit;
            }
        }
        for (id, all) in &self.in_homes {
            *out.entry(*id).or_insert(0) |= if *all { IN_HOMES } else { NOT_IN_HOMES };
        }
        out
    }

    fn member(
        &self,
        dir_id: i64,
        path: Vec<u8>,
        mtime_ns: i64,
        is_folder: bool,
        inode: (i64, i64),
        why: Why,
    ) -> Member {
        Member {
            dir_id,
            candidate: Candidate {
                label: self.labels.of(&path, is_folder),
                home: self.labels.home_of(&path, is_folder),
                // A Home under a removable drive is still not a safe place.
                can_keep: why.leave.is_none() && !self.away.uncounted_place(&path, is_folder),
                can_go: !why.stays() && !in_safe_bin(&path),
                protected: match &why.leave {
                    Some(_) => None,
                    None => why.mark.as_ref().map(|r| r.inside),
                },
                in_kept: false,
                path,
                mtime_ns,
                is_folder,
                inode,
            },
            why,
        }
    }

    pub fn folder_member(&mut self, conn: &Connection, id: i64, mtime_ns: i64) -> Result<Member> {
        let path = self.paths.bytes(conn, id, None)?;
        let why = self.shield.folder(id, &path);
        Ok(self.member(id, path, mtime_ns, true, (0, id), why))
    }

    pub fn file_member(
        &mut self,
        conn: &Connection,
        dir_id: i64,
        name: &[u8],
        mtime_ns: i64,
        inode: (i64, i64),
        hash: &[u8],
    ) -> Result<Member> {
        let path = self.paths.bytes(conn, dir_id, Some(name))?;
        let why = self.shield.file(&path, Some(hash));
        Ok(self.member(dir_id, path, mtime_ns, false, inode, why))
    }

    fn places(&mut self, conn: &Connection, members: &[Member]) -> Result<Vec<Place>> {
        let mut out = Vec::with_capacity(members.len());
        for m in members {
            let chain = self.paths.chain(conn, m.dir_id)?;
            let on = |set: &HashSet<i64>| chain.iter().any(|id| set.contains(id));
            out.push(Place {
                extra: chain.iter().find_map(|id| self.extra.get(id).copied()),
                kept: on(&self.kept),
                undecided: on(&self.undecided),
            });
        }
        Ok(out)
    }

    /// Decides which copy stays. None when every copy is in an extra folder (their kept twins
    /// are in other findings).
    fn pick(
        &mut self,
        conn: &Connection,
        members: &[Member],
        places: &[Place],
        folders: bool,
    ) -> Result<Option<Decision>> {
        if places.iter().all(|p| p.extra.is_some()) {
            return Ok(None);
        }
        let list: Vec<Candidate> = members
            .iter()
            .zip(places)
            .map(|(m, p)| {
                let mut c = m.candidate.clone();
                c.in_kept = p.kept;
                c.can_keep &= p.extra.is_none() && !p.undecided;
                let held = folders && self.holds_kept.contains(&m.dir_id);
                c.can_go &= !(p.extra.is_some() || p.undecided || p.kept || held);
                c
            })
            .collect();
        if !list.iter().any(|c| c.can_keep) {
            let free = |i: &usize| places[*i].extra.is_none();
            let ordinary = |i: &usize| free(i) && members[*i].why.leave.is_none();
            let all: Vec<usize> = (0..list.len()).collect();
            if all.iter().any(|i| ordinary(i) && places[*i].undecided) {
                return Ok(Some(Decision::look(Rule::FolderFirst)));
            }
            if all.iter().any(ordinary) {
                return Ok(Some(Decision::look(Rule::Away)));
            }
            // Only copies under a leave-alone rule are left, and nothing leans on them.
            let free: Vec<usize> = all.into_iter().filter(|i| free(i)).collect();
            return Ok(Some(Decision {
                keep: Some(keeper::best_among(&list, &free)),
                both: Vec::new(),
                check: false,
                rule: Rule::Only,
                confidence: Confidence::Sure,
            }));
        }
        let (sets, generation) = (&mut self.sets, self.generation);
        let mut pair = |i: usize, j: usize| -> Result<Pair> {
            if folders {
                return Ok(Pair::SAME);
            }
            sets.pair(conn, generation, members[i].dir_id, members[j].dir_id)
        };
        keeper::decide(&list, &mut pair).map(Some)
    }

    /// Settles one folder finding. Call for the largest findings first.
    pub fn folders(&mut self, conn: &Connection, members: &[Member]) -> Result<Option<Settled>> {
        if members.iter().all(|m| self.by_file.contains(&m.dir_id)) {
            return Ok(Some(Settled {
                roles: vec![Role::InKept; members.len()],
                rule: Rule::ByFile,
                confidence: Confidence::Check,
            }));
        }
        let places = self.places(conn, members)?;
        let Some(decision) = self.pick(conn, members, &places, true)? else {
            return Ok(None);
        };
        // When every copy stays by a mark, none of them leans on this one, so it is no reason
        // to keep the ordinary things inside it twice.
        if !members.iter().all(|m| m.why.mark.is_some()) {
            for k in decision.keep.iter().chain(&decision.both) {
                let dir = members[*k].dir_id;
                self.kept.insert(dir);
                self.holds_kept
                    .extend(self.paths.chain(conn, dir)?.into_iter().skip(1));
            }
        }
        let mut roles = Vec::with_capacity(members.len());
        for (i, m) in members.iter().enumerate() {
            roles.push(if Some(i) == decision.keep {
                Role::Keep
            } else if let Some(role) = staying(&m.why) {
                role
            } else if places[i].extra.is_some() {
                Role::InExtra
            } else if places[i].kept || self.holds_kept.contains(&m.dir_id) {
                Role::InKept
            } else if decision.both.contains(&i) {
                Role::Both
            } else if decision.check || places[i].undecided || !m.candidate.can_go {
                self.undecided.insert(m.dir_id);
                Role::Check
            } else if self.share_a_file(conn, decision.keep, members, m.dir_id)? {
                Role::Link
            } else {
                self.extra.insert(m.dir_id, decision.confidence);
                Role::Extra
            });
        }
        Ok(Some(Settled {
            roles,
            rule: decision.rule,
            confidence: decision.confidence,
        }))
    }

    /// Settles one file finding. Call after every folder finding.
    pub fn files(&mut self, conn: &Connection, members: &[Member]) -> Result<Option<Settled>> {
        let places = self.places(conn, members)?;
        let Some(decision) = self.pick(conn, members, &places, false)? else {
            return Ok(Some(Settled {
                roles: vec![Role::InExtra; members.len()],
                rule: Rule::Inside,
                confidence: places
                    .iter()
                    .filter_map(|p| p.extra)
                    .min()
                    .unwrap_or(Confidence::Check),
            }));
        };
        let inode = decision.keep.map(|k| members[k].candidate.inode);
        let roles: Vec<Role> = members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if Some(i) == decision.keep {
                    Role::Keep
                } else if let Some(role) = staying(&m.why) {
                    role
                } else if Some(m.candidate.inode) == inode {
                    Role::Link
                } else if places[i].extra.is_some() {
                    Role::InExtra
                } else if places[i].kept {
                    Role::InKept
                } else if decision.both.contains(&i) {
                    Role::Both
                } else if decision.check || places[i].undecided || !m.candidate.can_go {
                    Role::Check
                } else {
                    Role::Extra
                }
            })
            .collect();
        let mut settled = Settled {
            rule: decision.rule,
            confidence: decision.confidence,
            roles,
        };
        // A copy inside a folder that goes is as sure to go as that folder is.
        let with_folder = (0..members.len())
            .filter(|i| settled.roles[*i] == Role::InExtra)
            .filter_map(|i| places[i].extra)
            .min();
        if let Some(sure) = with_folder {
            if settled.roles.contains(&Role::Extra) {
                settled.confidence = settled.confidence.min(sure);
            } else if !decision.check {
                settled.rule = Rule::Inside;
                settled.confidence = sure;
            }
        }
        Ok(Some(settled))
    }

    fn share_a_file(
        &mut self,
        conn: &Connection,
        keep: Option<usize>,
        members: &[Member],
        dir: i64,
    ) -> Result<bool> {
        let Some(keep) = keep.map(|k| members[k].dir_id) else {
            return Ok(false);
        };
        if !self.holds_linked(conn, keep)? || !self.holds_linked(conn, dir)? {
            return Ok(false);
        }
        share_a_file(conn, self.generation, keep, dir)
    }

    /// Whether a file at or below this folder has more than one name.
    pub(super) fn holds_linked(&mut self, conn: &Connection, dir: i64) -> Result<bool> {
        if self.linked.is_none() {
            let dirs: Vec<i64> = conn
                .prepare(
                    "SELECT DISTINCT dir_id FROM files WHERE nlink>1 AND size>0 AND generation=?1 AND +status<>'gone'",
                )?
                .query_map([self.generation], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut linked = HashSet::new();
            for dir in dirs {
                linked.extend(self.paths.chain(conn, dir)?);
            }
            self.linked = Some(linked);
        }
        Ok(self.linked.as_ref().is_some_and(|l| l.contains(&dir)))
    }

    pub(super) fn generation(&self) -> i64 {
        self.generation
    }
}

const BELOW: &str = "a(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN a ON d.parent_id=a.id WHERE d.generation=?3),
  b(id) AS (SELECT ?2 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation=?3)";

fn share_a_file(conn: &Connection, generation: i64, one: i64, two: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(&format!(
            "WITH RECURSIVE {BELOW} SELECT EXISTS(
               SELECT dev,ino FROM files WHERE dir_id IN (SELECT id FROM a) AND generation=?3 AND size>0 AND nlink>1 AND +status<>'gone'
               INTERSECT
               SELECT dev,ino FROM files WHERE dir_id IN (SELECT id FROM b) AND generation=?3 AND size>0 AND nlink>1 AND +status<>'gone')"
        ))?
        .query_row(params![one, two, generation], |r| r.get(0))?)
}

/// One copy as it is in the index, to write only what changed.
#[derive(PartialEq)]
struct Stored {
    role: String,
    leave: Option<String>,
    mark: Option<String>,
    inside: i64,
}

/// True when something was written.
fn save(
    conn: &Connection,
    group: i64,
    items: &[i64],
    stored: &[Stored],
    members: &[Member],
    settled: Option<Settled>,
) -> Result<bool> {
    let settled = settled.unwrap_or_else(|| Settled {
        roles: vec![Role::InExtra; items.len()],
        rule: Rule::Inside,
        confidence: Confidence::Sure,
    });
    let mut changed = false;
    for (i, (item, member)) in items.iter().zip(members).enumerate() {
        let (leave, mark) = (&member.why.leave, &member.why.mark);
        let inside = |r: &Option<Reason>| r.as_ref().is_some_and(|r| r.inside) as i64;
        let label = |r: &Option<Reason>| r.as_ref().map(|r| r.label.clone());
        let new = Stored {
            role: settled.roles[i].word().into(),
            leave: label(leave),
            mark: label(mark),
            inside: inside(leave) + 2 * inside(mark),
        };
        if new != stored[i] {
            changed = true;
            conn.prepare_cached(
                "UPDATE group_members SET role=?3, keeper=?4, leave_label=?5, mark_label=?6, inside=?7
                  WHERE group_id=?1 AND item_id=?2",
            )?
            .execute(params![
                group,
                item,
                new.role,
                settled.roles[i] == Role::Keep,
                new.leave,
                new.mark,
                new.inside,
            ])?;
        }
    }
    conn.prepare_cached(
        "UPDATE groups SET keeper_reason=?2, rule=?3, confidence=?4
          WHERE id=?1 AND (keeper_reason<>?2 OR rule<>?3 OR confidence<>?4)",
    )?
    .execute(params![
        group,
        settled.reason(),
        settled.rule.word(),
        settled.confidence.word()
    ])?;
    Ok(changed)
}

/// Settles every folder finding; gives those that changed.
pub fn write_folder_roles(conn: &Connection, plan: &mut Plan) -> Result<Vec<i64>> {
    let groups: Vec<i64> = conn
        .prepare("SELECT id FROM groups WHERE kind='folder' AND nested=0 ORDER BY unit_size DESC, file_count DESC, key_hash")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut changed = Vec::new();
    for group in groups {
        let (mut items, mut stored, mut members) = (Vec::new(), Vec::new(), Vec::new());
        let mut stmt = conn.prepare_cached(
            "SELECT d.id,d.mtime_ns,m.role,m.leave_label,m.mark_label,m.inside
               FROM group_members m JOIN dirs d ON d.id=m.item_id WHERE m.group_id=?1 ORDER BY m.item_id",
        )?;
        let mut rows = stmt.query([group])?;
        while let Some(r) = rows.next()? {
            items.push(r.get(0)?);
            stored.push(Stored {
                role: r.get(2)?,
                leave: r.get(3)?,
                mark: r.get(4)?,
                inside: r.get(5)?,
            });
            members.push(plan.folder_member(conn, r.get(0)?, r.get(1)?)?);
        }
        let settled = plan.folders(conn, &members)?;
        if save(conn, group, &items, &stored, &members, settled)? {
            changed.push(group);
        }
    }
    Ok(changed)
}

struct FileRow {
    item: i64,
    dir_id: i64,
    name: Vec<u8>,
    mtime_ns: i64,
    inode: (i64, i64),
    stored: Stored,
}

/// So many findings are read at a time; one query for each would take far longer.
const BLOCK: i64 = 2000;

/// Settles the file findings in the temp table `touched`.
pub fn write_file_roles(conn: &Connection, plan: &mut Plan) -> Result<()> {
    let mut last = 0;
    loop {
        let end: Option<i64> = conn.query_row(
            "SELECT max(id) FROM (SELECT id FROM touched WHERE id>?1 ORDER BY id LIMIT ?2)",
            [last, BLOCK],
            |r| r.get(0),
        )?;
        let Some(end) = end else { return Ok(()) };
        let mut groups: Vec<(i64, Vec<u8>, Vec<FileRow>)> = Vec::new();
        let mut stmt = conn.prepare_cached(
            "SELECT g.id,g.key_hash,f.id,f.dir_id,f.name,f.mtime_ns,f.dev,f.ino,m.role,m.leave_label,m.mark_label,m.inside
               FROM touched t CROSS JOIN groups g ON g.id=t.id CROSS JOIN group_members m ON m.group_id=t.id
               CROSS JOIN files f ON f.id=m.item_id
              WHERE t.id>?1 AND t.id<=?2 AND g.kind='file' ORDER BY t.id,m.item_id",
        )?;
        let mut rows = stmt.query([last, end])?;
        while let Some(r) = rows.next()? {
            let group: i64 = r.get(0)?;
            if groups.last().is_none_or(|g| g.0 != group) {
                groups.push((group, r.get(1)?, Vec::new()));
            }
            groups.last_mut().unwrap().2.push(FileRow {
                item: r.get(2)?,
                dir_id: r.get(3)?,
                name: r.get(4)?,
                mtime_ns: r.get(5)?,
                inode: (r.get(6)?, r.get(7)?),
                stored: Stored {
                    role: r.get(8)?,
                    leave: r.get(9)?,
                    mark: r.get(10)?,
                    inside: r.get(11)?,
                },
            });
        }
        for (group, hash, rows) in groups {
            let (mut items, mut stored, mut members) = (Vec::new(), Vec::new(), Vec::new());
            for row in rows {
                members.push(plan.file_member(
                    conn,
                    row.dir_id,
                    &row.name,
                    row.mtime_ns,
                    row.inode,
                    &hash,
                )?);
                items.push(row.item);
                stored.push(row.stored);
            }
            let settled = plan.files(conn, &members)?;
            save(conn, group, &items, &stored, &members, settled)?;
        }
        last = end;
    }
}
