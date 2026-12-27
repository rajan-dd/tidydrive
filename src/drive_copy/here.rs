//! Where a finished copy's folder is after a rename or a move (backlog 19 item 4). By TidyDrive
//! itself: `safe::reindex::follow_path` tells every one. Outside TidyDrive: the owner shows the
//! folder ("This copy's folder is now here"), and it is taken only with its own proof, never by
//! its name.

use super::old::{copied_files, copy_folder, holds_a_copied_file, made_top};
use super::*;

/// The folder of finished copy `id` was at `from` and is at `to` now. Its end line names the
/// folder and follows, so `shown_copy` still finds the name there that a reader may not see.
pub fn target_is_now(conn: &Connection, id: i64, from: &[u8], to: &[u8]) -> Result<()> {
    let message: String =
        conn.query_row("SELECT message FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    // The folder is said last: a drive's own name can hold the same words before it.
    let into = |p: &[u8]| format!(" into {}", folder_words(p));
    let message = match message.rfind(&into(from)) {
        Some(at) => {
            let end = at + into(from).len();
            format!("{}{}{}", &message[..at], into(to), &message[end..])
        }
        None => message,
    };
    conn.execute(
        "UPDATE drive_copies SET target=?2, message=?3 WHERE id=?1",
        params![id, to, message],
    )?;
    Ok(())
}

/// At a start: the place of each finished copy whose own folder TidyDrive renamed or moved
/// before it wrote that down (before backlog 19 item 4). Its records of folders followed then,
/// its place did not, so nothing is on record at that place; the folder with the record is it,
/// if it is on the disk with the device and inode written down.
pub fn places_at_start(conn: &Connection, engine: &Engine) -> Result<()> {
    let copies: Vec<(i64, i64, Vec<u8>)> = conn
        .prepare(
            "SELECT c.id,c.own_scan,c.target FROM drive_copies c
              WHERE c.names_of IS NULL AND c.state IN ('done','stopped','failed') AND c.own_scan IS NOT NULL
                AND EXISTS(SELECT 1 FROM drive_copy_folders f WHERE f.copy=c.id)
                AND NOT EXISTS(SELECT 1 FROM drive_copy_folders f WHERE f.copy=c.id AND f.path=c.target)",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if copies.is_empty() {
        return Ok(());
    }
    let root = engine.root()?;
    for (id, own, target) in copies {
        let Some((path, dev, ino)) = top_on_record(conn, id, own, &target)? else {
            continue;
        };
        let there = root
            .open_names(&split_all(&path))
            .is_ok_and(|f| f.stat_self().is_ok_and(|st| (st.dev, st.ino) == (dev, ino)));
        if there {
            target_is_now(conn, id, &target, &path)?;
        }
    }
    Ok(())
}

/// The folder a copy made at its top, among the folders it wrote down, when none of them is at
/// its place `target`: the one that holds the others as the copy's files lie on the drive; with
/// every file directly in it, the only one that is not above the old place. None when it is not
/// plain which.
fn top_on_record(
    conn: &Connection,
    id: i64,
    own: i64,
    target: &[u8],
) -> Result<Option<(Vec<u8>, i64, i64)>> {
    let made: Vec<(Vec<u8>, Option<i64>, Option<i64>)> = conn
        .prepare("SELECT path,dev,ino FROM drive_copy_folders WHERE copy=?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let had = super::old::folders_had(conn, id, own)?;
    let on_record = |p: &[u8]| made.iter().any(|m| m.0 == p);
    let mut tops = made.iter().filter(|(p, _, _)| {
        if had.is_empty() {
            !crate::paths::at_or_below(target, p)
        } else {
            had.iter().all(|rel| on_record(&crate::paths::join(p, rel)))
        }
    });
    Ok(match (tops.next(), tops.next()) {
        (Some((p, Some(dev), Some(ino))), None) => Some((p.clone(), *dev, *ino)),
        _ => None,
    })
}

/// Whether the folder at `path` is one that another copy made as its own.
fn of_another_copy(conn: &Connection, id: i64, path: &[u8], dev: i64, ino: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM drive_copy_folders WHERE copy<>?1 AND dev=?3 AND ino=?4)
             OR EXISTS(SELECT 1 FROM drive_copies WHERE id<>?1 AND names_of IS NULL AND picked=0 AND target=?2
                          AND state NOT IN ('planned','refused') AND copied>0)",
        params![id, path, dev, ino],
        |r| r.get(0),
    )?)
}

/// Whether the folder of finished copy `id` is not at its place, or another one stands there.
/// Quick, for a list: only a folder with a record or a picked one is known by more than its
/// place, and `copy_folder` asks everything again before anything is made.
pub(super) fn gone(conn: &Connection, engine: &Engine, root: &Folder, id: i64) -> Result<bool> {
    let (target, picked, brought): (Vec<u8>, bool, bool) = conn.query_row(
        "SELECT target,picked,copied>0 OR EXISTS(SELECT 1 FROM drive_copy_links WHERE copy=?1 AND state='linked')
           FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if !brought {
        // It made no folder, so none can be gone.
        return Ok(false);
    }
    let there = match (
        made_top(conn, id, &target)?,
        root.open_names(&split_all(&target)),
    ) {
        (_, Err(_)) => false,
        (Some((Some(dev), Some(ino))), Ok(f)) => {
            f.stat_self().is_ok_and(|st| (st.dev, st.ino) == (dev, ino))
        }
        (_, Ok(_)) => true,
    };
    // Renamed by a version that did not write the new place down: the pick's id knows it.
    Ok(!(there
        || picked
            && super::plan::refind_target(conn, engine, id)
                .is_ok_and(|p| p != target && root.open_names(&split_all(&p)).is_ok())))
}

/// Said when the folder shown is not the one the copy made (its device and inode).
const NOT_IT: &str = "That is not the folder this copy made, so nothing was changed. Pick the folder itself, not one above or inside it. If its files were put into another folder, that folder is not this copy's.";

/// Said when nothing the copy copied is in the folder shown.
const NOT_PROVED: &str = "That folder holds none of the files this copy copied at their places, so it is not known to be this copy's folder. Nothing was changed.";

/// Said when the folder shown is another copy's.
const ANOTHER_S: &str =
    "That folder was made by another copy, so it is not this copy's folder. Nothing was changed.";

/// "This copy's folder is now here": the owner shows the folder `dir` (its index id). Taken only
/// when the copy's folder is not at its place any more, and the folder shown is proved to be it:
/// by the device and inode the copy wrote down, or, with no record, by a file it copied (the
/// rule of planning AH MUST 1). Gives its path in words.
pub fn here_now(
    conn: &Connection,
    engine: &Engine,
    seen: &Seen,
    id: i64,
    dir: i64,
) -> Result<String> {
    if !seen.is_owner() {
        return Err(Refusal::not_allowed(
            "Only the owner can say where the folder of a copy is now.",
        )
        .into());
    }
    type Row = (String, String, Vec<u8>, String, Option<i64>, bool, i64);
    let row: Option<Row> = conn
        .query_row(
            "SELECT drive,label,target,state,names_of,picked,created FROM drive_copies WHERE id=?1",
            [id],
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
    let Some((drive, label, was, state, names_of, picked, created)) = row else {
        return refuse("That copy is not known any more.");
    };
    if names_of.is_some() || !matches!(state.as_str(), "done" | "stopped" | "failed") {
        return refuse("That copy is not a finished Copy to Archive.");
    }
    if busy_on(conn, std::slice::from_ref(&drive))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    let root = engine.root()?;
    match copy_folder(conn, engine, &root, id) {
        Ok((at, Some(_))) => {
            return refuse(format!(
                "The folder of this copy is still at its place: {}.",
                folder_words(&at)
            ));
        }
        Ok((_, None)) => {
            return refuse("Nothing came with this copy, so it made no folder.");
        }
        Err(e) if e.is::<Refusal>() => {}
        Err(e) => return Err(e),
    }
    let cx = crate::places::Ctx {
        conn,
        config: &engine.config,
        root_id: crate::scan::root_id(conn, &engine.config)?,
        seen,
    };
    let to = crate::places::resolve(
        &cx,
        &crate::places::Ref::Id {
            place: Place::Archive,
            file: false,
            id: dir,
        },
        crate::places::Need::See,
    )?
    .path;
    if to.is_empty() {
        return refuse("The top folder of the Archive cannot be the folder of a copy.");
    }
    if split_all(&to).iter().any(|n| crate::places::ours(n))
        || crate::safe::mirror::in_bin_paths(conn, &engine.config.root.path)?.contains(&to)
    {
        return refuse("That folder is in the Safe Bin or is TidyDrive's own.");
    }
    let Ok(folder) = root.open_names(&split_all(&to)) else {
        return refuse("That folder is not there any more.");
    };
    match made_top(conn, id, &was)? {
        Some((Some(dev), Some(ino))) => {
            let st = folder.stat_self().map_err(|e| anyhow!("{e}"))?;
            if (st.dev, st.ino) != (dev, ino) {
                return refuse(NOT_IT);
            }
        }
        // Its making was cut before it was written down whole: nothing can prove it.
        Some(_) => return refuse(NOT_IT),
        None => {
            // Its own folder went to the Safe Bin, by a delete or by a merge into another: the
            // folder that holds its files now is that other one.
            if binned_since(conn, &was, created)? {
                return refuse(
                    "The folder of this copy went to the Safe Bin (deleted, or merged into another folder), so no other folder is this copy's. Put it back from the Safe Bin to use it.",
                );
            }
            // A later copy of the same drive holds the same files at the same places.
            let st = folder.stat_self().map_err(|e| anyhow!("{e}"))?;
            if of_another_copy(conn, id, &to, st.dev, st.ino)? {
                return refuse(ANOTHER_S);
            }
            if !holds_a_copied_file(conn, engine, &folder, &to, &copied_files(conn, id)?)? {
                return refuse(NOT_PROVED);
            }
        }
    }
    // In one step, on the disk before the answer: the place, and what the copy wrote down by path
    // below it, each only where the very thing (device and inode) is at the new path. The records
    // of other copies are their own.
    let is_there = |path: &[u8], dev: Option<i64>, ino: Option<i64>| {
        let (above, name) = split(path);
        root.open_names(&above).is_ok_and(
            |f| matches!(f.stat(&name), Ok(st) if (Some(st.dev), Some(st.ino)) == (dev, ino)),
        )
    };
    crate::scan::owed::on_disk(conn, || {
        for table in ["drive_copy_folders", "drive_copy_links", "drive_copy_made"] {
            type OnRecord = (Vec<u8>, Option<i64>, Option<i64>);
            let paths: Vec<OnRecord> = conn
                .prepare(&format!("SELECT path,dev,ino FROM {table} WHERE copy=?1"))?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<_, _>>()?;
            for (p, dev, ino) in paths {
                if let Some(n) = crate::paths::rename_path(&p, &was, &to)
                    && is_there(&n, dev, ino)
                {
                    conn.execute(
                        &format!("UPDATE {table} SET path=?3 WHERE copy=?1 AND path=?2"),
                        params![id, p, n],
                    )?;
                }
            }
        }
        // A second name of a file of this same copy says where that file is.
        let named: Vec<(i64, Vec<u8>, Option<i64>, Option<i64>)> = conn
            .prepare(
                "SELECT n,named,dev,ino FROM drive_copy_links WHERE copy=?1 AND named IS NOT NULL",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (n, p, dev, ino) in named {
            if let Some(new) = crate::paths::rename_path(&p, &was, &to)
                && is_there(&new, dev, ino)
            {
                conn.execute(
                    "UPDATE drive_copy_links SET named=?3 WHERE copy=?1 AND n=?2",
                    params![id, n, new],
                )?;
            }
        }
        if picked {
            conn.execute(
                "UPDATE drive_copies SET target_dir=?2, target_new='[]' WHERE id=?1",
                params![id, dir],
            )?;
        }
        target_is_now(conn, id, &was, &to)
    })?;
    let words = lossy(&to);
    engine.log(
        Some(conn),
        &seen.who.name(&engine.config.safety.owner_name),
        "drive",
        "",
        &format!(
            "The folder of the copy from {label} is now {words} (it was {}). No file was changed.",
            lossy(&was)
        ),
        json!({"copy": id}),
    )?;
    Ok(words)
}

/// Whether the folder at `path`, or one above it, went to the Safe Bin after `since` and was not
/// put back.
fn binned_since(conn: &Connection, path: &[u8], since: i64) -> Result<bool> {
    let mut at = path;
    while !at.is_empty() {
        let binned: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bin_items WHERE path=?1 AND kind='folder'
                AND state IN ('in_bin','moving','purging','purged') AND coalesce(moved_at,?2)>=?2)",
            params![at, since],
            |r| r.get(0),
        )?;
        if binned {
            return Ok(true);
        }
        at = crate::shield::parent(at);
    }
    Ok(false)
}
