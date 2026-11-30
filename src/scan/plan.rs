//! Makes the suggestions of all findings agree with each other. Without this, one finding
//! could suggest keeping the very copy another one calls extra, and following both would
//! lose every copy. Folder findings are settled first, largest first:
//! a kept folder is never inside an extra one, and an extra one never holds a kept one.

use crate::db::Paths;
use crate::keeper::{self, Candidate};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::HashSet;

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
}

impl Role {
    pub fn word(self) -> &'static str {
        match self {
            Role::Keep => "keep",
            Role::Extra => "extra",
            Role::Link => "link",
            Role::InExtra => "in_extra",
            Role::InKept => "in_kept",
        }
    }
}

#[derive(Default)]
pub struct Plan {
    kept: HashSet<i64>,
    holds_kept: HashSet<i64>,
    extra: HashSet<i64>,
    pub paths: Paths,
}

pub struct Member {
    /// The folder itself, or the folder a file is in.
    pub dir_id: i64,
    pub candidate: Candidate,
    /// For files: the physical file.
    pub inode: (i64, i64),
}

const IN_KEPT_REASON: &str = "It is inside a folder we already suggest keeping.";

impl Plan {
    fn places(&mut self, conn: &Connection, members: &[Member]) -> Result<Vec<(bool, bool)>> {
        let mut out = Vec::with_capacity(members.len());
        for m in members {
            let chain = self.paths.chain(conn, m.dir_id)?;
            out.push((
                chain.iter().any(|id| self.extra.contains(id)),
                chain.iter().any(|id| self.kept.contains(id)),
            ));
        }
        Ok(out)
    }

    /// Picks the copy to keep: never one in an extra folder, best one in a kept folder.
    /// None when every copy is in an extra folder (their kept twins are in other findings).
    fn pick(members: &[Member], places: &[(bool, bool)]) -> Option<(usize, &'static str)> {
        let list: Vec<Candidate> = members.iter().map(|m| m.candidate.clone()).collect();
        let free: Vec<usize> = (0..members.len()).filter(|i| !places[*i].0).collect();
        let in_kept: Vec<usize> = free.iter().copied().filter(|i| places[*i].1).collect();
        if !in_kept.is_empty() && in_kept.len() < members.len() {
            return Some((keeper::choose_among(&list, &in_kept).0, IN_KEPT_REASON));
        }
        if free.is_empty() {
            return None;
        }
        Some(keeper::choose_among(&list, &free))
    }

    /// Settles one folder finding. Call for the largest findings first.
    pub fn folders(
        &mut self,
        conn: &Connection,
        generation: i64,
        members: &[Member],
    ) -> Result<Option<(Vec<Role>, &'static str)>> {
        let places = self.places(conn, members)?;
        let Some((keep, reason)) = Plan::pick(members, &places) else {
            return Ok(None);
        };
        let keep_dir = members[keep].dir_id;
        self.kept.insert(keep_dir);
        self.holds_kept
            .extend(self.paths.chain(conn, keep_dir)?.into_iter().skip(1));
        let mut roles = Vec::with_capacity(members.len());
        for (i, m) in members.iter().enumerate() {
            roles.push(if i == keep {
                Role::Keep
            } else if places[i].0 {
                Role::InExtra
            } else if places[i].1 || self.holds_kept.contains(&m.dir_id) {
                Role::InKept
            } else if share_a_file(conn, generation, keep_dir, m.dir_id)? {
                Role::Link
            } else {
                self.extra.insert(m.dir_id);
                Role::Extra
            });
        }
        Ok(Some((roles, reason)))
    }

    /// Settles one file finding. Call after every folder finding.
    pub fn files(
        &mut self,
        conn: &Connection,
        members: &[Member],
    ) -> Result<Option<(Vec<Role>, &'static str)>> {
        let places = self.places(conn, members)?;
        let Some((keep, reason)) = Plan::pick(members, &places) else {
            return Ok(None);
        };
        let inode = members[keep].inode;
        let roles = members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if i == keep {
                    Role::Keep
                } else if m.inode == inode {
                    Role::Link
                } else if places[i].0 {
                    Role::InExtra
                } else if places[i].1 {
                    Role::InKept
                } else {
                    Role::Extra
                }
            })
            .collect();
        Ok(Some((roles, reason)))
    }
}

const BELOW: &str = "a(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN a ON d.parent_id=a.id WHERE d.generation=?3),
  b(id) AS (SELECT ?2 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation=?3)";

fn share_a_file(conn: &Connection, generation: i64, one: i64, two: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(&format!(
            "WITH RECURSIVE {BELOW} SELECT EXISTS(
               SELECT dev,ino FROM files WHERE dir_id IN (SELECT id FROM a) AND generation=?3 AND size>0 AND nlink>1
               INTERSECT
               SELECT dev,ino FROM files WHERE dir_id IN (SELECT id FROM b) AND generation=?3 AND size>0 AND nlink>1)"
        ))?
        .query_row(params![one, two, generation], |r| r.get(0))?)
}

fn save(
    conn: &Connection,
    group: i64,
    items: &[i64],
    settled: Option<(Vec<Role>, &'static str)>,
) -> Result<()> {
    let (roles, reason) = settled.unwrap_or_else(|| {
        (
            vec![Role::InExtra; items.len()],
            "Every copy is inside a larger finding.",
        )
    });
    let mut update = conn.prepare_cached(
        "UPDATE group_members SET role=?3, keeper=?4 WHERE group_id=?1 AND item_id=?2",
    )?;
    for (item, role) in items.iter().zip(roles) {
        update.execute(params![group, item, role.word(), role == Role::Keep])?;
    }
    conn.prepare_cached("UPDATE groups SET keeper_reason=?2 WHERE id=?1")?
        .execute(params![group, reason])?;
    Ok(())
}

pub fn write_roles(conn: &Connection, generation: i64) -> Result<()> {
    let mut plan = Plan::default();
    let groups: Vec<i64> = conn
        .prepare("SELECT id FROM groups WHERE kind='folder' AND nested=0 ORDER BY unit_size DESC, file_count DESC, key_hash")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for group in groups {
        let rows: Vec<(i64, i64)> = conn
            .prepare_cached(
                "SELECT d.id,d.mtime_ns FROM group_members m JOIN dirs d ON d.id=m.item_id
                  WHERE m.group_id=?1 ORDER BY d.id",
            )?
            .query_map([group], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut members = Vec::new();
        for (id, mtime_ns) in &rows {
            members.push(folder_member(conn, &mut plan.paths, *id, *mtime_ns)?);
        }
        let settled = plan.folders(conn, generation, &members)?;
        save(
            conn,
            group,
            &rows.iter().map(|r| r.0).collect::<Vec<_>>(),
            settled,
        )?;
    }
    let groups: Vec<i64> = conn
        .prepare("SELECT id FROM groups WHERE kind='file' ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for group in groups {
        let mut items = Vec::new();
        let mut members = Vec::new();
        let mut stmt = conn.prepare_cached(
            "SELECT f.id,f.dir_id,f.name,f.mtime_ns,f.dev,f.ino FROM group_members m
               JOIN files f ON f.id=m.item_id WHERE m.group_id=?1 ORDER BY f.id",
        )?;
        let mut rows = stmt.query([group])?;
        while let Some(r) = rows.next()? {
            items.push(r.get(0)?);
            let name: Vec<u8> = r.get(2)?;
            members.push(Member {
                dir_id: r.get(1)?,
                candidate: Candidate {
                    path: plan.paths.bytes(conn, r.get(1)?, Some(&name))?,
                    mtime_ns: r.get(3)?,
                    is_folder: false,
                },
                inode: (r.get(4)?, r.get(5)?),
            });
        }
        let settled = plan.files(conn, &members)?;
        save(conn, group, &items, settled)?;
    }
    Ok(())
}

pub fn folder_member(
    conn: &Connection,
    paths: &mut Paths,
    id: i64,
    mtime_ns: i64,
) -> Result<Member> {
    Ok(Member {
        dir_id: id,
        candidate: Candidate {
            path: paths.bytes(conn, id, None)?,
            mtime_ns,
            is_folder: true,
        },
        inode: (0, id),
    })
}
