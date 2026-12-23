//! A whole folder to the Safe Bin: every file in it has a checked copy in a Main folder. The
//! engine picks the files itself, from the index, and each one keeps its own copy in a Main
//! folder as the copy that stays; the run reads both again before each move, as for any Plan.

use super::plan::{Ask, PlanAnswer, PlanGroup, SECOND_NAME, Thing, stays_whole};
use super::{Engine, Who, count, lossy, mirror, refuse};
use crate::db::Paths;
use crate::paths::at_or_below;
use crate::rollup::{self, Mark};
use crate::scan::plan::Away;
use crate::shield::Shield;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

/// Above this many files the word MOVE must be typed.
pub const TYPED_FILES: i64 = 10_000;

/// Why the word MOVE must be typed, in one sentence for the page; empty when it need not be.
/// Sent with the Plan, so the page never repeats the rule or its numbers.
pub fn typed_why(first_moves: bool, many_files: bool, shared: bool) -> String {
    let mut why = Vec::new();
    if many_files {
        why.push(format!(
            "moves more than {}",
            count(TYPED_FILES, "file", "files")
        ));
    }
    if shared {
        why.push("changes a shared folder".to_string());
    }
    if first_moves {
        why.push("is one of your first three moves".to_string());
    }
    match why.split_last() {
        None => String::new(),
        Some((last, [])) => format!("It {last}."),
        Some((last, rest)) => format!("It {} and {last}.", rest.join(", ")),
    }
}

impl Engine {
    pub(super) fn plan_folder(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        retention_days: i64,
    ) -> Result<PlanAnswer> {
        self.plan_folder_kept(conn, who, dir, None, retention_days)
    }

    /// For a merge: the folder goes when every file in it has a checked copy in `keep_in`, the
    /// folder that stays, instead of in a Main folder.
    pub fn plan_folder_into(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        keep_in: &[u8],
        retention_days: i64,
    ) -> Result<PlanAnswer> {
        if !super::manifest::CHOICES.contains(&retention_days) {
            return refuse(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            );
        }
        self.plan_folder_kept(conn, who, dir, Some(keep_in), retention_days)
    }

    fn plan_folder_kept(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        keep_in: Option<&[u8]>,
        retention_days: i64,
    ) -> Result<PlanAnswer> {
        let WholeCopy {
            path,
            shown,
            groups,
            left_out,
            kept_in,
            in_shared,
        } = self.whole_copy(conn, who, dir, keep_in)?;
        let ask = Ask::Folder { dir };
        let mut body = self.finish_body(who, &ask, retention_days, false, groups, left_out);
        body.needs_dialog = true;
        body.button = format!(
            "Move {} to the Safe Bin · {}",
            shown.replace('/', " › "),
            count(body.files, "file", "files")
        );
        let earlier = self.earlier_moves(conn, who)?;
        let (first, many) = (earlier < 3, body.files > TYPED_FILES);
        body.typed = first || many || in_shared;
        body.typed_why = typed_why(first, many, in_shared);
        body.folder = Some(hex::encode(&path));
        body.kept_in = kept_in;
        self.store_plan(conn, body)
    }

    /// The person's own moves to the Safe Bin so far, for the "first three moves" part of the
    /// typed MOVE rule. The Safe Bin move of an Undo is not one of them (safety NIT 9).
    pub(crate) fn earlier_moves(&self, conn: &Connection, who: &Who) -> Result<i64> {
        Ok(conn.query_row(
            "SELECT count(*) FROM history WHERE kind='moved' AND who=?1 AND coalesce(json_extract(detail,'$.undo'),0)=0",
            [who.name(self.owner())],
            |r| r.get(0),
        )?)
    }

    /// The rules of a whole folder as a copy (today's `plan_folder`): every file in it has a
    /// checked copy in a Main folder (or in `keep_in`), and each goes as an extra of its own
    /// finding with those copies as the ones that stay. Refused in words when it is not.
    pub(crate) fn whole_copy(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        keep_in: Option<&[u8]>,
    ) -> Result<WholeCopy> {
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let row: Option<i64> = conn
            .query_row(
                "SELECT parent_id FROM dirs WHERE id=?1 AND root_id=?2",
                params![dir, root_id],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            None => return refuse("That folder is not in the index any more."),
            Some(0) => return refuse("The top folder itself cannot go to the Safe Bin."),
            Some(_) => {}
        }
        let mut paths = Paths::default();
        let path = paths.bytes(conn, dir, None)?;
        let shown = lossy(&path);
        if !who.may_touch(&path) {
            return Err(self.not_yours());
        }
        let shield = Shield::load(conn, &self.config.root)?;
        if shield.whole_folder(&path).stays() {
            return refuse(format!("{shown} is protected or left alone, so it stays."));
        }
        let away = Away::new(&self.config.root);
        if away.uncounted_place(&path, true) && !self.config.safety.removable_allow_changes {
            return refuse(format!(
                "{shown} is on a removable drive that may not be changed."
            ));
        }
        let shared: Vec<Vec<u8>> = rollup::shared_folders(conn)?
            .into_iter()
            .map(|s| s.trim_matches('/').as_bytes().to_vec())
            .collect();
        let scope = rollup::scope_of(conn, who)?;
        let real_mains = rollup::main_paths(conn)?;
        let mains = match keep_in {
            None => real_mains,
            Some(keep) => {
                if real_mains
                    .iter()
                    .any(|m| at_or_below(m, &path) || at_or_below(&path, m))
                {
                    return refuse(format!(
                        "{shown} is or holds a Main folder, so it is never moved as a copy. Keep it as the folder that stays."
                    ));
                }
                if !who.may_touch(keep) {
                    return Err(self.not_yours());
                }
                vec![keep.to_vec()]
            }
        };
        let roll = rollup::get(conn, root_id, &mains, &scope)?;
        let c = roll.count(dir);
        // Every file has a copy in a Main folder, or another name of itself in one (a second
        // name, file 15 F4 and F5): nothing is lost when the folder goes.
        let named_whole = c.files > 0 && c.unchecked == 0 && c.in_main + c.named_main == c.files;
        match roll.mark(dir) {
            Mark::Whole => {}
            Mark::Main | Mark::InMain | Mark::HoldsMain => {
                return refuse(format!(
                    "{shown} is or holds a Main folder, so it is never moved as a copy."
                ));
            }
            _ if named_whole => {}
            _ if c.unchecked > 0 => {
                return refuse(format!(
                    "{shown} is not a whole copy: {} were not checked yet.",
                    count(c.unchecked, "file", "files")
                ));
            }
            _ => {
                let place = match keep_in {
                    Some(k) => lossy(k),
                    None => "a Main folder".to_string(),
                };
                return refuse(format!(
                    "{shown} is not a whole copy: {} have no copy in {place}. Nothing was moved.",
                    count(c.files - c.in_main, "file", "files")
                ));
            }
        }
        let in_bin = mirror::in_bin_paths(conn, &self.config.root.path)?;
        let done: i64 = conn.query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
            [root_id],
            |r| r.get(0),
        )?;

        // Every file in the folder, however deep; and those with more than one name.
        type Row = (
            i64,
            i64,
            Vec<u8>,
            i64,
            i64,
            i64,
            i64,
            Option<Vec<u8>>,
            String,
        );
        let mut linked: HashSet<i64> = HashSet::new();
        let files: Vec<Row> = conn
            .prepare(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id WHERE d.generation>=?2)
                 SELECT f.id,f.dir_id,f.name,f.size,f.mtime_ns,f.dev,f.ino,f.full_hash,f.status,f.nlink FROM b JOIN files f ON f.dir_id=b.id
                  WHERE f.generation>=?2 AND f.status<>'gone' ORDER BY f.dir_id,f.name",
            )?
            .query_map(params![dir, done], |r| {
                Ok(((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?), r.get::<_, i64>(9)?))
            })?
            .collect::<Result<Vec<(Row, i64)>, _>>()?
            .into_iter()
            .map(|(row, nlink)| {
                if nlink > 1 {
                    linked.insert(row.0);
                }
                row
            })
            .collect();
        let mut groups: Vec<PlanGroup> = Vec::new();
        let mut left_out: Vec<String> = Vec::new();
        let mut empty = 0;
        let mut kept_in: HashMap<Vec<u8>, i64> = HashMap::new();
        let mut kept_names = 0i64;
        for (id, fdir, name, size, mtime_ns, dev, ino, hash, status) in files {
            let fpath = paths.bytes(conn, fdir, Some(&name))?;
            let fshown = lossy(&fpath);
            if size == 0 {
                empty += 1;
                continue;
            }
            if in_bin.contains(&fpath) {
                continue;
            }
            // Another name of this very file in a Main folder (the folder that stays, for a
            // merge): it is there already. A whole-folder Plan leaves it, as a name of a kept
            // file is never an extra (F4); a merge moves this name with the folder (F5). The
            // same file needs no fingerprint (ruling K Q1): the run proves it on the disk by
            // device and inode. Against any different file a file never read stays unchecked.
            if linked.contains(&id) && status == "ok" {
                let named = conn
                    .prepare_cached(
                        "SELECT dir_id,name,size,mtime_ns FROM files WHERE dev=?1 AND ino=?2 AND id<>?3
                           AND status='ok' ORDER BY id",
                    )?
                    .query_map(params![dev, ino, id], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                let mut keepers = Vec::new();
                for (odir, oname, osize, omtime) in named {
                    if roll.main_index(odir).is_none() || !roll.visible(odir) {
                        continue;
                    }
                    let opath = paths.bytes(conn, odir, Some(&oname))?;
                    if at_or_below(&opath, &path)
                        || in_bin.contains(&opath)
                        || away.uncounted_place(&opath, false)
                        || !who.may_touch(&opath)
                    {
                        continue;
                    }
                    keepers.push(Thing {
                        path: hex::encode(&opath),
                        kind: "file".into(),
                        size: osize,
                        mtime_ns: omtime,
                        dev,
                        ino,
                        files: 1,
                        bytes: osize,
                        role: "keep".into(),
                    });
                }
                if !keepers.is_empty() {
                    if shield.file(&fpath, hash.as_deref()).stays() {
                        left_out.push(format!("{fshown} is protected, so it stays."));
                        continue;
                    }
                    if keep_in.is_none() {
                        kept_names += 1;
                        continue;
                    }
                    let gid: i64 = conn
                        .prepare_cached(
                            "SELECT g.id FROM group_members m JOIN groups g ON g.id=m.group_id
                              WHERE m.item_id=?1 AND g.kind='file'",
                        )?
                        .query_row([id], |r| r.get(0))
                        .optional()?
                        .unwrap_or(0);
                    groups.push(PlanGroup {
                        group: gid,
                        kind: "file".into(),
                        hash: hash.as_deref().map(hex::encode).unwrap_or_default(),
                        confidence: "sure".into(),
                        extras: vec![Thing {
                            path: hex::encode(&fpath),
                            kind: "file".into(),
                            size,
                            mtime_ns,
                            dev,
                            ino,
                            files: 1,
                            bytes: size,
                            role: SECOND_NAME.into(),
                        }],
                        keepers,
                    });
                    continue;
                }
            }
            let Some(hash) = hash.filter(|_| status == "ok") else {
                return refuse(format!(
                    "{fshown} was not checked, so {shown} is not a whole copy any more. Nothing was moved."
                ));
            };
            let group: Option<(i64, Vec<u8>)> = conn
                .prepare_cached(
                    "SELECT g.id,g.key_hash FROM group_members m JOIN groups g ON g.id=m.group_id
                      WHERE m.item_id=?1 AND g.kind='file'",
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((gid, key)) = group.filter(|(_, k)| *k == hash) else {
                return refuse(format!(
                    "{fshown} has no copy any more, so {shown} is not a whole copy. Nothing was moved."
                ));
            };
            if shield.file(&fpath, Some(&hash)).stays() {
                left_out.push(format!("{fshown} is protected, so it stays."));
                continue;
            }
            // The copies that may stay: in a Main folder, outside this folder, the same content,
            // not another name of this very file.
            let others: Vec<(i64, i64, Vec<u8>, i64, i64, i64, i64, Option<Vec<u8>>, String)> = conn
                .prepare_cached(
                    "SELECT f.id,f.dir_id,f.name,f.size,f.mtime_ns,f.dev,f.ino,f.full_hash,f.status FROM group_members m
                       JOIN files f ON f.id=m.item_id WHERE m.group_id=?1 AND f.id<>?2",
                )?
                .query_map(params![gid, id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
                })?
                .collect::<Result<_, _>>()?;
            let mut keepers = Vec::new();
            for (_, odir, oname, osize, omtime, odev, oino, ohash, ostatus) in others {
                if roll.main_index(odir).is_none() || !roll.visible(odir) {
                    continue;
                }
                let opath = paths.bytes(conn, odir, Some(&oname))?;
                if at_or_below(&opath, &path)
                    || in_bin.contains(&opath)
                    || ostatus != "ok"
                    || ohash.as_deref() != Some(&key[..])
                    || (odev, oino) == (dev, ino)
                    || away.uncounted_place(&opath, false)
                {
                    continue;
                }
                keepers.push(Thing {
                    path: hex::encode(&opath),
                    kind: "file".into(),
                    size: osize,
                    mtime_ns: omtime,
                    dev: odev,
                    ino: oino,
                    files: 1,
                    bytes: osize,
                    role: "keep".into(),
                });
            }
            if keepers.is_empty() {
                return refuse(format!(
                    "{fshown} has no checked copy in a Main folder any more, so {shown} is not a whole copy. Nothing was moved."
                ));
            }
            let first = keepers[0].path_bytes();
            let main = mains
                .iter()
                .find(|m| at_or_below(&first, m))
                .cloned()
                .unwrap_or_default();
            *kept_in.entry(main).or_default() += 1;
            groups.push(PlanGroup {
                group: gid,
                kind: "file".into(),
                hash: hex::encode(&key),
                confidence: "sure".into(),
                extras: vec![Thing {
                    path: hex::encode(&fpath),
                    kind: "file".into(),
                    size,
                    mtime_ns,
                    dev,
                    ino,
                    files: 1,
                    bytes: size,
                    role: "extra".into(),
                }],
                keepers,
            });
        }
        // An extra with several names goes with all of them (here: all inside this folder, or
        // in the Safe Bin already), or stays whole (file 15 F4).
        let chosen: HashSet<String> = groups
            .iter()
            .flat_map(|g| g.extras.iter())
            .map(|t| t.path.clone())
            .collect();
        let said_before = left_out.len();
        let mut verdicts: Vec<((i64, i64), Option<String>)> = Vec::new();
        for g in &groups {
            let t = &g.extras[0];
            if t.role == SECOND_NAME || verdicts.iter().any(|v| v.0 == (t.dev, t.ino)) {
                continue;
            }
            let why = stays_whole(conn, &mut paths, who, &in_bin, &HashSet::new(), &chosen, t)?;
            verdicts.push(((t.dev, t.ino), why));
        }
        groups.retain(|g| {
            let t = &g.extras[0];
            t.role == SECOND_NAME
                || verdicts
                    .iter()
                    .all(|v| v.0 != (t.dev, t.ino) || v.1.is_none())
        });
        left_out.extend(verdicts.into_iter().filter_map(|v| v.1));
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
        if groups.is_empty() {
            return refuse(match left_out.get(said_before) {
                Some(why) => format!("There is nothing in {shown} to move: {why}"),
                None => format!("There is nothing in {shown} to move."),
            });
        }
        if empty > 0 {
            left_out.push(format!(
                "{} stay where they are: they hold nothing.",
                count(empty, "empty file", "empty files")
            ));
        }
        // Two names of one extra file are two items of the Plan: both go, and the file and its
        // space count once (finish_body). (T2, file 15 F4; was: one name dropped, left behind.)
        let in_shared = shared.iter().any(|s| at_or_below(&path, s));
        let mut kept: Vec<(Vec<u8>, i64)> = kept_in.into_iter().collect();
        kept.sort_by_key(|a| std::cmp::Reverse(a.1));
        Ok(WholeCopy {
            path,
            shown,
            groups,
            left_out,
            kept_in: kept.into_iter().map(|(m, _)| lossy(&m)).collect(),
            in_shared,
        })
    }
}

/// A folder that is a whole copy, as `Engine::whole_copy` found it.
pub(crate) struct WholeCopy {
    pub path: Vec<u8>,
    pub shown: String,
    /// One finding per file, the file as its extra, its copies in Main folders as keepers.
    pub groups: Vec<PlanGroup>,
    pub left_out: Vec<String>,
    /// The Main folders that hold the copies that stay, most first.
    pub kept_in: Vec<String>,
    /// It is at or below a shared folder.
    pub in_shared: bool,
}

#[cfg(test)]
mod tests {
    use super::typed_why;

    #[test]
    fn the_reason_for_move_names_each_part_of_the_rule() {
        assert_eq!(typed_why(false, false, false), "");
        assert_eq!(
            typed_why(true, false, false),
            "It is one of your first three moves."
        );
        assert_eq!(
            typed_why(false, true, false),
            "It moves more than 10,000 files."
        );
        assert_eq!(typed_why(false, false, true), "It changes a shared folder.");
        assert_eq!(
            typed_why(true, true, true),
            "It moves more than 10,000 files, changes a shared folder and is one of your first three moves."
        );
    }
}
