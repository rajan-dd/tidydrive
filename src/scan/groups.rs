//! Turns equal hashes and equal fingerprints into findings. Each step rebuilds its findings in
//! one transaction, so a cut in the middle leaves the earlier findings as they were.

use super::plan::Plan;
use super::{Scan, set_phase};
use crate::config::RootConfig;
use crate::keeper::Rule;
use crate::{db, homes};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

pub fn file_groups(scan: &mut Scan) -> Result<()> {
    let (run_id, generation, root_id) = (scan.run_id, scan.generation, scan.root_id);
    let hidden = stored_hidden(&scan.conn, root_id)?;
    scan.commit(|tx| {
        // What an action changes from here on is noted again, and a pass works it out.
        super::owed::rows_known(tx)?;
        super::owed::all_marks(tx, || find_files(tx, generation))?;
        apply_hidden(tx, root_id, &hidden)?;
        set_phase(tx, run_id, "folders")
    })
}

/// The file findings of this generation, made again from the hashes.
pub(super) fn find_files(tx: &Connection, generation: i64) -> Result<()> {
    clear(tx, "file")?;
    let mut stmt = tx.prepare(
        "SELECT full_hash,id,size FROM files
          WHERE generation=?1 AND status='ok' AND size>0 AND full_hash IN
            (SELECT full_hash FROM (SELECT DISTINCT full_hash,dev,ino FROM files
               WHERE generation=?1 AND status='ok' AND size>0 AND full_hash IS NOT NULL)
             GROUP BY full_hash HAVING count(*)>1)
          ORDER BY full_hash,id",
    )?;
    let mut rows = stmt.query([generation])?;
    let mut hash: Vec<u8> = Vec::new();
    let (mut members, mut size): (Vec<i64>, i64) = (Vec::new(), 0);
    while let Some(r) = rows.next()? {
        let this: Vec<u8> = r.get(0)?;
        if this != hash {
            add_group(tx, "file", &hash, &members, size, 1)?;
            members.clear();
            hash = this;
        }
        members.push(r.get(1)?);
        size = r.get(2)?;
    }
    add_group(tx, "file", &hash, &members, size, 1)?;
    Ok(())
}

fn clear(tx: &Connection, kind: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM group_members WHERE group_id IN (SELECT id FROM groups WHERE kind=?1)",
        [kind],
    )?;
    tx.execute("DELETE FROM groups WHERE kind=?1", [kind])?;
    Ok(())
}

/// A new finding. Nothing about its copies is settled before the end of the scan.
pub(super) fn add_group(
    tx: &Connection,
    kind: &str,
    key: &[u8],
    members: &[i64],
    size: i64,
    files: i64,
) -> Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    tx.prepare_cached(
        "INSERT INTO groups(kind,key_hash,members,unit_size,file_count,reclaimable,keeper_reason,rule,confidence,guard)
         VALUES(?1,?2,?3,?4,?5,0,?6,?7,'check','check')",
    )?
    .execute(params![
        kind,
        key,
        members.len() as i64,
        size,
        files,
        Rule::NotDone.reason(),
        Rule::NotDone.word()
    ])?;
    let group = tx.last_insert_rowid();
    let mut add = tx
        .prepare_cached("INSERT INTO group_members(group_id,item_id,role) VALUES(?1,?2,'check')")?;
    for id in members {
        add.execute([group, *id])?;
    }
    Ok(())
}

pub fn folder_groups(scan: &mut Scan, root: &RootConfig) -> Result<()> {
    let (run_id, generation, root_id) = (scan.run_id, scan.generation, scan.root_id);
    scan.commit(|tx| {
        // After a whole scan no row is left under a name of before it began.
        if super::scope_of(tx, run_id)?.is_none() {
            crate::db::hidden_left_settled(tx, run_id)?;
        }
        // The settings file's hidden folders, where renames took them (T1b-2).
        let (hidden, problem) = crate::db::hidden_or_kept(tx, &root.hidden_prefixes)?;
        if let Some(words) = problem {
            tracing::error!(problem = words, "hidden folders at the scan");
        }
        let hidden = &hidden;
        find_folders(tx, generation)?;
        settle(tx, root, root_id, generation, Scope::All)?;
        tx.execute(
            "UPDATE roots SET hidden_prefixes=?2 WHERE id=?1",
            params![root_id, serde_json::to_string(hidden)?],
        )?;
        apply_hidden(tx, root_id, hidden)?;
        homes::propose(tx, root, root_id, generation)?;
        tx.execute(
            "UPDATE runs SET phase='done', cursor=0, state='done', finished=?2 WHERE id=?1",
            params![run_id, db::now()],
        )?;
        Ok(())
    })
    .or_else(|e| {
        // The last commit is the end of the scan; a stop arriving with it changes nothing.
        if e.is::<crate::gate::Stopped>() {
            Ok(())
        } else {
            Err(e)
        }
    })
}

/// The folder findings of this generation, made again from the fingerprints.
pub(super) fn find_folders(tx: &Connection, generation: i64) -> Result<()> {
    clear(tx, "folder")?;
    let mut stmt = tx.prepare(
        "SELECT fingerprint,id,total_size,file_count FROM dirs
          WHERE generation=?1 AND fingerprint IN (SELECT fingerprint FROM dirs
            WHERE generation=?1 AND fingerprint IS NOT NULL AND total_size>0
            GROUP BY fingerprint HAVING count(*)>1)
          ORDER BY fingerprint,id",
    )?;
    let mut rows = stmt.query([generation])?;
    let mut print: Vec<u8> = Vec::new();
    let (mut members, mut size, mut files): (Vec<i64>, i64, i64) = (Vec::new(), 0, 0);
    while let Some(r) = rows.next()? {
        let this: Vec<u8> = r.get(0)?;
        if this != print {
            add_group(tx, "folder", &print, &members, size, files)?;
            members.clear();
            print = this;
        }
        members.push(r.get(1)?);
        (size, files) = (r.get(2)?, r.get(3)?);
    }
    add_group(tx, "folder", &print, &members, size, files)?;
    Ok(())
}

/// Which findings to work out again.
pub enum Scope {
    All,
    Touched(Touched),
    /// What `part::refresh` put in its temporary tables. With a number: `TooMuch` when the folder
    /// findings that changed settle more files than that.
    Part(Option<i64>),
}

/// One small change can set very many findings free: a file renamed in a whole copy of a big
/// folder makes a finding of each folder in it, and all their files say something else.
#[derive(Debug)]
pub struct TooMuch;

impl std::fmt::Display for TooMuch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("more findings change than a person waits for")
    }
}

impl std::error::Error for TooMuch {}

/// What changed: everything at and below some paths, and every file with some contents.
#[derive(Default)]
pub struct Touched {
    pub trees: Vec<Vec<u8>>,
    pub hashes: Vec<Vec<u8>>,
}

/// Works out which findings are shown, what each copy is, and the space, from the groups.
/// Runs at the end of a scan, and again whenever what must stay changes.
///
/// Folder findings lean on each other, so they are always worked out together. What a file
/// finding says depends only on its own copies, the marks and labels on them, and on what the
/// folder findings settled for the folders above them. So with `Touched`, only the file
/// findings with a copy at a changed place or below a changed folder are worked out again.
pub fn settle(
    tx: &Connection,
    root: &RootConfig,
    root_id: i64,
    generation: i64,
    scope: Scope,
) -> Result<()> {
    let (all, part) = (matches!(scope, Scope::All), matches!(scope, Scope::Part(_)));
    let mut plan = if all {
        let shield = crate::shield::Shield::load(tx, root)?;
        let named = shield.named_holders(tx, root_id, generation)?;
        tx.execute("DELETE FROM held_names", [])?;
        let mut add = tx.prepare("INSERT INTO held_names(dir_id,label) VALUES(?1,?2)")?;
        for (dir, label) in &named {
            add.execute(params![dir, label])?;
        }
        Plan::new(tx, root, root_id, generation, Some(&named), false)?
    } else {
        let named: Vec<(i64, String)> = tx
            .prepare("SELECT dir_id,label FROM held_names ORDER BY dir_id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Plan::new(tx, root, root_id, generation, Some(&named), part)?
    };
    let mut open = plan.shield.held_open(tx, &mut plan.paths)?;
    open.extend(plan.by_file());
    find_dup_dirs(tx, &open)?;
    let mut folders: HashSet<i64> = mark_nested_folders(tx)?;
    folders.extend(super::plan::write_folder_roles(tx, &mut plan)?);
    if part {
        // The space of a folder finding counts what is below its copies.
        for sql in [
            "SELECT m.group_id FROM temp.part_up p CROSS JOIN group_members m ON m.item_id=p.id
               CROSS JOIN groups g ON g.id=m.group_id WHERE g.kind='folder'",
            "SELECT g.id FROM temp.part_keys k CROSS JOIN groups g ON g.key_hash=k.key WHERE g.kind='folder'",
        ] {
            let mut stmt = tx.prepare(sql)?;
            for id in stmt.query_map([], |r| r.get::<_, i64>(0))? {
                folders.insert(id?);
            }
        }
    }
    let moved = changed_places(tx, &mut plan, &open)?;
    fill_moved(tx, root_id, &scope, &moved)?;
    if let Scope::Part(Some(most)) = scope {
        let files: i64 = tx.query_row(
            "SELECT count(*) FROM (SELECT 1 FROM temp.moved CROSS JOIN files f ON f.dir_id=moved.id LIMIT ?1)",
            [most + 1],
            |r| r.get(0),
        )?;
        if files > most {
            return Err(TooMuch.into());
        }
    }
    let most = match scope {
        Scope::Part(most) => most,
        _ => None,
    };
    add_folder_space(tx, &mut plan, (!all).then_some(&folders), most)?;
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS touched(id INTEGER PRIMARY KEY); DELETE FROM touched;",
    )?;
    match scope {
        Scope::All => {
            tx.execute(
                "INSERT INTO touched SELECT id FROM groups WHERE kind='file'",
                [],
            )?;
        }
        Scope::Touched(touched) => find_touched(tx, &touched)?,
        Scope::Part(_) => {
            find_touched(tx, &Touched::default())?;
            // What a file finding says also rests on the paths of its copies, and on what else
            // is in their folders (`sets`).
            tx.execute_batch(
                "INSERT OR IGNORE INTO touched SELECT g.id FROM temp.part_keys k
                   CROSS JOIN groups g ON g.key_hash=k.key WHERE g.kind='file';
                 INSERT OR IGNORE INTO touched SELECT g.id FROM
                   (WITH RECURSIVE b(id) AS (SELECT id FROM temp.part_dirs WHERE moved=1
                      UNION SELECT d.id FROM b CROSS JOIN dirs d ON d.parent_id=b.id) SELECT id FROM b) t
                   CROSS JOIN files f ON f.dir_id=t.id CROSS JOIN group_members m ON m.item_id=f.id
                   CROSS JOIN groups g ON g.id=m.group_id WHERE g.kind='file';",
            )?;
        }
    }
    tx.execute_batch(
        "UPDATE groups SET nested=NOT nested WHERE kind='file' AND id IN (SELECT id FROM touched)
           AND nested<>(NOT EXISTS(SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id
             WHERE m.group_id=groups.id AND f.dir_id NOT IN (SELECT id FROM temp.dup_dirs)));
         DROP TABLE temp.dup_dirs;",
    )?;
    super::plan::write_file_roles(tx, &mut plan)?;
    add_file_space(tx)?;
    tx.execute(
        "INSERT OR IGNORE INTO touched SELECT id FROM groups WHERE kind='folder'",
        [],
    )?;
    mark_guarded(tx)?;
    db::set_setting(tx, "settled", &settle_stamp(tx, root)?)
}

const OPEN: i64 = 8;
/// The folder is a finding and not open: a finding whose copies are all in such folders only
/// repeats them (`find_dup_dirs`).
const REPEATS: i64 = 128;

/// What a file finding goes by of the folders above a copy, from the bits of each of them, the
/// top one last: the nearest folder that goes, and whether any stays or waits (`plan::Place`).
fn seen_from_inside(states: impl DoubleEndedIterator<Item = i64>) -> i64 {
    let mut seen = 0;
    for state in states.rev() {
        if state & 1 != 0 {
            seen = (seen & !17) | (state & 17);
        }
        seen |= state & 6;
    }
    seen
}

/// Writes down what the folder findings settled and gives the folders whose own files can say
/// something else now than the last time. A change far above often changes nothing for a file:
/// a big folder that is no whole copy any more has findings of its own in it, and most files go
/// or stay as they did. So each folder is compared by what its files see, not by what changed
/// above it: reading the folders is quick, and working out their files is not.
fn changed_places(tx: &Connection, plan: &mut Plan, open: &HashSet<i64>) -> Result<Vec<i64>> {
    let mut now = plan.states();
    for id in open {
        *now.entry(*id).or_insert(0) |= OPEN;
    }
    let repeats: Vec<i64> = tx
        .prepare("SELECT id FROM temp.dup_dirs")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in repeats {
        *now.entry(id).or_insert(0) |= REPEATS;
    }
    let before: HashMap<i64, i64> = tx
        .prepare("SELECT dir_id,state FROM plan_dirs")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let of = |states: &HashMap<i64, i64>, id: &i64| states.get(id).copied().unwrap_or(0);
    let mut put = tx.prepare(
        "INSERT INTO plan_dirs(dir_id,state) VALUES(?1,?2) ON CONFLICT(dir_id) DO UPDATE SET state=?2",
    )?;
    let mut drop = tx.prepare("DELETE FROM plan_dirs WHERE dir_id=?1")?;
    let (mut moved, mut look) = (Vec::new(), Vec::new());
    for id in now
        .keys()
        .chain(before.keys().filter(|id| !now.contains_key(id)))
    {
        let (was, is) = (of(&before, id), of(&now, id));
        if was == is {
            continue;
        }
        if now.contains_key(id) {
            put.execute([*id, is])?;
        } else {
            drop.execute([id])?;
        }
        if (was ^ is) & (OPEN | REPEATS) != 0 {
            moved.push(*id);
        }
        if (was ^ is) & (1 | 2 | 4 | 16) != 0 {
            look.push(*id);
        }
    }
    // Down from each folder that changed, as far as the files see a change.
    let mut looked: HashSet<i64> = HashSet::new();
    let mut inside = tx.prepare("SELECT id FROM dirs WHERE parent_id=?1")?;
    let mut there = tx.prepare("SELECT 1 FROM dirs WHERE id=?1")?;
    while let Some(id) = look.pop() {
        // A folder of the last time can have no row any more.
        if !looked.insert(id) || !there.exists([id])? {
            continue;
        }
        let above = plan.paths.chain(tx, id)?;
        let seen = |states| seen_from_inside(above.iter().map(|id| of(states, id)));
        if seen(&before) != seen(&now) {
            moved.push(id);
            for below in inside.query_map([id], |r| r.get(0))? {
                look.push(below?);
            }
        }
    }
    Ok(moved)
}

/// Fills `moved` with the folders whose files can say something else now.
fn fill_moved(tx: &Connection, root_id: i64, scope: &Scope, moved: &[i64]) -> Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS moved(id INTEGER PRIMARY KEY); DELETE FROM moved;",
    )?;
    let mut add = tx.prepare("INSERT OR IGNORE INTO temp.moved VALUES(?1)")?;
    if let Scope::Touched(touched) = scope {
        for path in &touched.trees {
            if let Some(id) = db::dir_at(tx, root_id, path)? {
                add.execute([id])?;
            }
        }
        tx.execute_batch(
            "INSERT OR IGNORE INTO moved WITH RECURSIVE b(id) AS (SELECT id FROM moved
               UNION SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b;",
        )?;
    }
    for id in moved {
        add.execute([id])?;
    }
    Ok(())
}

/// Fills `touched` with the file findings that can have changed: of the folders of `moved`, and
/// of the contents given.
fn find_touched(tx: &Connection, touched: &Touched) -> Result<()> {
    tx.execute_batch(
        "INSERT OR IGNORE INTO touched SELECT g.id FROM moved CROSS JOIN files f ON f.dir_id=moved.id
           CROSS JOIN group_members m ON m.item_id=f.id CROSS JOIN groups g ON g.id=m.group_id WHERE g.kind='file';",
    )?;
    for hash in &touched.hashes {
        tx.execute(
            "INSERT OR IGNORE INTO touched SELECT id FROM groups WHERE key_hash=?1 AND kind='file'",
            [hash],
        )?;
    }
    Ok(())
}

/// True when the findings agree with the marks, the rules and the labels as they are now.
pub fn is_settled(tx: &Connection, root: &RootConfig) -> Result<bool> {
    Ok(db::setting(tx, "settled")?.as_deref() == Some(&settle_stamp(tx, root)?))
}

/// Settles again when the marks, the rules or the program changed since the last time.
/// False when it has to wait for the end of a scan.
pub fn settle_if_ready(
    tx: &Connection,
    root: &RootConfig,
    root_id: i64,
    scope: Scope,
) -> Result<bool> {
    let last: Option<(i64, String)> = tx
        .query_row(
            "SELECT generation,state FROM runs WHERE root_id=?1 ORDER BY id DESC LIMIT 1",
            [root_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match last {
        Some((generation, state)) if state == "done" => {
            if !is_settled(tx, root)? {
                settle(tx, root, root_id, generation, scope)?;
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Changes when the result of `settle` could change without a scan.
fn settle_stamp(tx: &Connection, root: &RootConfig) -> Result<String> {
    let list = |sql: &str| -> Result<String> { Ok(tx.query_row(sql, [], |r| r.get(0))?) };
    let text = format!(
        "{SETTLE_VERSION} {:?} {} {:?} {} {} {}",
        root.leave_rules(),
        root.removable,
        root.removable_prefixes,
        list(
            "SELECT coalesce(group_concat(mark_key,' '),'') FROM (SELECT mark_key FROM protect_marks ORDER BY mark_key)"
        )?,
        list(
            "SELECT coalesce(group_concat(mark_key,' '),'') FROM (SELECT mark_key FROM leave_marks ORDER BY mark_key)"
        )?,
        list(
            "SELECT coalesce(group_concat(hex(path)||label,' '),'') FROM (SELECT path,label FROM folder_labels ORDER BY path)"
        )?,
    );
    Ok(blake3::hash(text.as_bytes()).to_hex().to_string())
}

/// Raise it when `settle` itself changes, so that the next start settles old findings again.
const SETTLE_VERSION: u32 = 3;

/// The folders that are findings. A finding inside them would only repeat them. A folder in
/// `open` cannot go as a whole, so it does not hide what is in it.
fn find_dup_dirs(tx: &Connection, open: &HashSet<i64>) -> Result<()> {
    tx.execute_batch(
        "DROP TABLE IF EXISTS temp.dup_dirs;
         CREATE TEMP TABLE dup_dirs(id INTEGER PRIMARY KEY);
         INSERT OR IGNORE INTO dup_dirs SELECT m.item_id FROM groups g
           CROSS JOIN group_members m ON m.group_id=g.id WHERE g.kind='folder';",
    )?;
    let mut drop = tx.prepare("DELETE FROM temp.dup_dirs WHERE id=?1")?;
    for id in open {
        drop.execute([id])?;
    }
    Ok(())
}

/// Gives the folder findings whose place changed. One inside another says nothing of its own any
/// more: it reads as one that was never settled.
fn mark_nested_folders(tx: &Connection) -> Result<HashSet<i64>> {
    let moved: HashSet<i64> = tx
        .prepare(
            "UPDATE groups SET nested=NOT nested WHERE kind='folder'
               AND nested<>(NOT EXISTS(SELECT 1 FROM group_members m JOIN dirs d ON d.id=m.item_id
                 WHERE m.group_id=groups.id AND d.parent_id NOT IN (SELECT id FROM temp.dup_dirs)))
             RETURNING id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in &moved {
        let inside = tx
            .prepare_cached(
                "UPDATE groups SET reclaimable=0,waiting=0,keeper_reason=?2,rule=?3,confidence='check'
                  WHERE id=?1 AND nested=1",
            )?
            .execute(params![id, Rule::NotDone.reason(), Rule::NotDone.word()])?;
        if inside > 0 {
            tx.prepare_cached(
                "UPDATE group_members SET role='check',keeper=0,leave_label=NULL,mark_label=NULL,inside=0
                  WHERE group_id=?1",
            )?
            .execute([id])?;
        }
    }
    Ok(moved)
}

/// The space a file finding could free: each physical file whose every name can go. And the
/// space that waits for a decision: what a decision could free; one copy stays.
///
/// A file finding's number of copies counts files, not names: the names of one file are one
/// copy (file 15 F2).
fn add_file_space(tx: &Connection) -> Result<()> {
    tx.execute_batch(
        "UPDATE groups SET members=(SELECT count(DISTINCT f.dev||' '||f.ino) FROM group_members m
             JOIN files f ON f.id=m.item_id WHERE m.group_id=groups.id)
           WHERE kind='file' AND id IN (SELECT id FROM touched);
         UPDATE groups SET reclaimable=unit_size*max(0,(SELECT count(*) FROM
             (SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id WHERE m.group_id=groups.id
               GROUP BY f.dev,f.ino
               HAVING min(m.role IN ('extra','in_extra'))=1 AND max(f.nlink)<=count(*)))
           -NOT EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=groups.id
               AND m.role NOT IN ('extra','in_extra'))),
           waiting=unit_size*(SELECT max(0,count(DISTINCT f.dev||' '||f.ino)-
               NOT EXISTS(SELECT 1 FROM group_members k WHERE k.group_id=groups.id AND k.role IN ('keep','in_kept','protected','both')))
             FROM group_members m JOIN files f ON f.id=m.item_id WHERE m.group_id=groups.id AND m.role='check')
         WHERE kind='file' AND id IN (SELECT id FROM touched);",
    )?;
    Ok(())
}

/// Marks the findings with nothing left to remove: every copy is protected, or everything but
/// the kept copy is left alone or protected, or a person has to look, or both copies stay.
fn mark_guarded(tx: &Connection) -> Result<()> {
    tx.execute_batch(
        "WITH now(id,guard) AS (SELECT m.group_id, CASE
             WHEN count(*)=count(m.mark_label) THEN 'protected'
             WHEN sum(m.role='leave')>0 AND sum(m.role IN ('extra','in_extra','in_kept','check','both'))=0 THEN 'leave'
             WHEN sum(m.role='check')>0 AND sum(m.role IN ('extra','in_extra'))=0 THEN 'check'
             WHEN sum(m.role='both')>0 AND sum(m.role IN ('extra','in_extra'))=0 THEN 'both'
             ELSE '' END FROM group_members m WHERE m.group_id IN (SELECT id FROM touched) GROUP BY m.group_id)
         UPDATE groups SET guard=now.guard FROM now WHERE now.id=groups.id AND groups.guard<>now.guard;",
    )?;
    Ok(())
}

const BELOW_EXTRAS: &str = "WITH RECURSIVE below(id) AS (
   SELECT item_id FROM group_members WHERE group_id=?1 AND role IN ('extra','link')
   UNION ALL SELECT d.id FROM dirs d JOIN below b ON d.parent_id=b.id WHERE d.generation=?2)";

/// The space a folder finding could free: each physical file once, never one the kept folder
/// also uses, and never one that has a name outside the extra folders. `only`: these findings.
/// `most`: `TooMuch` when more files than that have to be read for one of them.
fn add_folder_space(
    tx: &Connection,
    plan: &mut Plan,
    only: Option<&HashSet<i64>>,
    most: Option<i64>,
) -> Result<()> {
    let groups: Vec<i64> = tx
        .prepare("SELECT id FROM groups WHERE kind='folder' AND nested=0")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut space = tx.prepare(&format!(
        "{BELOW_EXTRAS} SELECT coalesce(sum(size),0) FROM (
           SELECT max(size) AS size FROM files WHERE generation=?2 AND +status<>'gone' AND dir_id IN (SELECT id FROM below)
            GROUP BY dev,ino HAVING max(nlink)<=count(*))"
    ))?;
    let mut extras = tx.prepare(
        "SELECT d.id,d.total_size,d.file_count FROM group_members m CROSS JOIN dirs d ON d.id=m.item_id
          WHERE m.group_id=?1 AND m.role IN ('extra','link')",
    )?;
    let mut read = 0;
    // A file the keeper shares has a name outside the extras, so its link count already
    // keeps it out.
    for group in groups {
        if only.is_some_and(|only| !only.contains(&group)) {
            continue;
        }
        let (mut linked, mut bytes, mut files) = (false, 0, 0);
        for row in extras.query_map([group], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
            let (dir, size, count): (i64, i64, i64) = row?;
            linked |= plan.holds_linked(tx, dir)?;
            bytes += size;
            files += count;
        }
        // Without second names, all that the folders hold can go; only else the files are read.
        if linked {
            read += files;
            if most.is_some_and(|most| read > most) {
                return Err(TooMuch.into());
            }
            bytes = space.query_row(params![group, plan.generation()], |r| r.get(0))?;
        }
        tx.execute(
            "UPDATE groups SET reclaimable=?2, waiting=unit_size*max(0,
               (SELECT count(*) FROM group_members m WHERE m.group_id=?1 AND m.role='check')
               -NOT EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=?1 AND m.role IN ('keep','in_kept','protected','both'))) WHERE id=?1",
            params![group, bytes],
        )?;
    }
    Ok(())
}

fn stored_hidden(conn: &Connection, root_id: i64) -> Result<Vec<String>> {
    let text: Option<String> = conn
        .query_row(
            "SELECT hidden_prefixes FROM roots WHERE id=?1",
            [root_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(serde_json::from_str(&text.unwrap_or_else(|| "[]".into()))?)
}

/// Saves the hidden folders from the config and marks every finding that touches them.
/// Called at start, before any page is served.
pub fn refresh_hidden(conn: &mut Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    let tx = db::begin_write(conn)?;
    tx.execute(
        "UPDATE roots SET hidden_prefixes=?2 WHERE id=?1",
        params![root_id, serde_json::to_string(hidden)?],
    )?;
    apply_hidden(&tx, root_id, hidden)?;
    tx.commit()?;
    Ok(())
}

/// Fills temp tables hidden_dirs, hidden_files and hidden_parents from the prefixes.
/// Capital letters do not matter, to be on the safe side.
pub fn find_hidden(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS hidden_dirs(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS hidden_files(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS hidden_parents(id INTEGER PRIMARY KEY);
         DELETE FROM hidden_dirs; DELETE FROM hidden_files; DELETE FROM hidden_parents;",
    )?;
    for prefix in hidden {
        let wanted = db::prefix_keys(prefix);
        if wanted.is_empty() {
            continue;
        }
        let mut level: Vec<i64> = conn
            .prepare("SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0")?
            .query_map([root_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for (i, want) in wanted.iter().enumerate() {
            let mut next = Vec::new();
            for dir in &level {
                conn.execute("INSERT OR IGNORE INTO hidden_parents VALUES(?1)", [dir])?;
                next.extend(db::named(
                    conn,
                    "SELECT id,name FROM dirs WHERE parent_id=?1",
                    *dir,
                    want,
                )?);
                if i + 1 == wanted.len() {
                    for file in db::named(
                        conn,
                        "SELECT id,name FROM files WHERE dir_id=?1",
                        *dir,
                        want,
                    )? {
                        conn.execute("INSERT OR IGNORE INTO hidden_files VALUES(?1)", [file])?;
                    }
                }
            }
            level = next;
        }
        for dir in level {
            conn.execute(
                "INSERT OR IGNORE INTO hidden_dirs WITH RECURSIVE b(id) AS (SELECT ?1
                   UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id) SELECT id FROM b",
                [dir],
            )?;
        }
    }
    Ok(())
}

/// The things of the temporary tables `left_files` and `left_dirs` are gone for good: they leave
/// their findings. A finding with one copy left is no finding and goes; the others count their
/// copies and space again. What the folder findings settled is worked out again by the next
/// pass. Inside a transaction the caller holds.
pub fn leave(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS touched(id INTEGER PRIMARY KEY); DELETE FROM touched;
         INSERT OR IGNORE INTO touched SELECT m.group_id FROM left_files l
           CROSS JOIN group_members m ON m.item_id=l.id CROSS JOIN groups g ON g.id=m.group_id
           WHERE g.kind='file';
         INSERT OR IGNORE INTO touched SELECT m.group_id FROM left_dirs l
           CROSS JOIN group_members m ON m.item_id=l.id CROSS JOIN groups g ON g.id=m.group_id
           WHERE g.kind='folder';",
    )?;
    // Most things are in no finding, and this runs once for each file that comes back.
    if !conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM touched)")?
        .query_row([], |r| r.get::<_, bool>(0))?
    {
        return Ok(());
    }
    // CROSS JOIN: from the few touched findings, never through all findings.
    conn.execute_batch(
        "DELETE FROM group_members WHERE item_id IN (SELECT id FROM left_files)
           AND group_id IN (SELECT t.id FROM touched t CROSS JOIN groups g ON g.id=t.id WHERE g.kind='file');
         DELETE FROM group_members WHERE item_id IN (SELECT id FROM left_dirs)
           AND group_id IN (SELECT t.id FROM touched t CROSS JOIN groups g ON g.id=t.id WHERE g.kind='folder');",
    )?;
    add_file_space(conn)?;
    conn.execute_batch(
        "UPDATE groups SET members=(SELECT count(*) FROM group_members m WHERE m.group_id=groups.id)
           WHERE kind='folder' AND id IN (SELECT id FROM touched);
         UPDATE groups SET reclaimable=min(reclaimable,unit_size*max(0,members-1)),
           waiting=min(waiting,unit_size*max(0,members-1))
           WHERE kind='folder' AND id IN (SELECT id FROM touched);
         DELETE FROM group_members WHERE group_id IN
           (SELECT t.id FROM touched t CROSS JOIN groups g ON g.id=t.id WHERE g.members<2);
         DELETE FROM groups WHERE members<2 AND id IN (SELECT id FROM touched);
         DELETE FROM touched WHERE id NOT IN (SELECT id FROM groups);",
    )?;
    mark_guarded(conn)
}

/// The hidden folders now, kept and marked inside a transaction the caller holds (a rename or a
/// move that took a hidden folder with it, T1b-2).
pub fn hidden_moved(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    keep_hidden(conn, root_id, hidden)?;
    apply_hidden(conn, root_id, hidden)
}

/// Writes down the hidden folders the findings are marked by.
pub(super) fn keep_hidden(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    conn.prepare_cached("UPDATE roots SET hidden_prefixes=?2 WHERE id=?1 AND hidden_prefixes<>?2")?
        .execute(params![root_id, serde_json::to_string(hidden)?])?;
    Ok(())
}

/// The same for the findings `settle` touched, and for all folder findings, when the hidden
/// folders are the ones the findings were marked by. Which ones those are the caller keeps
/// (`keep_hidden`): a pass works this out where it cannot write.
pub(super) fn hidden_in_part(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    if stored_hidden(conn, root_id)? != hidden {
        // Every finding can be another one by this, so all are compared and written.
        conn.execute_batch("INSERT OR IGNORE INTO touched SELECT id FROM groups;")?;
        return apply_hidden(conn, root_id, hidden);
    }
    find_hidden(conn, root_id, hidden)?;
    for (kind, now) in HIDDEN {
        conn.execute(
            &format!(
                "UPDATE groups SET hidden=NOT hidden WHERE id IN (SELECT id FROM touched)
                    AND kind='{kind}' AND hidden<>{now}"
            ),
            [],
        )?;
    }
    Ok(())
}

/// Whether a finding of each kind touches a hidden folder, by the tables of `find_hidden`.
const HIDDEN: [(&str, &str); 2] = [
    (
        "file",
        "EXISTS(SELECT 1 FROM group_members m JOIN files f ON f.id=m.item_id
             WHERE m.group_id=groups.id AND (f.dir_id IN (SELECT id FROM hidden_dirs)
               OR f.id IN (SELECT id FROM hidden_files)))",
    ),
    (
        "folder",
        "EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=groups.id
             AND (m.item_id IN (SELECT id FROM hidden_dirs) OR m.item_id IN (SELECT id FROM hidden_parents)))",
    ),
];

pub(super) fn apply_hidden(conn: &Connection, root_id: i64, hidden: &[String]) -> Result<()> {
    find_hidden(conn, root_id, hidden)?;
    for (kind, now) in HIDDEN {
        conn.execute(
            &format!("UPDATE groups SET hidden={now} WHERE kind='{kind}'"),
            [],
        )?;
    }
    Ok(())
}
