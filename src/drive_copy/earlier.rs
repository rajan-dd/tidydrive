//! "Earlier copies" (backlog 19 item 3): every finished Copy to Archive this person may see, so
//! that one before the newest, or one from a drive that is not plugged in, still gives its
//! folder, its lists and its left-out files as second names. It only reads.

use super::*;

/// At most this many copies in one answer, the newest first.
const MOST: usize = 200;

/// The lists a copy may have in TidyDrive's data folder.
const LISTS: [&str; 5] = ["copied", "skipped", "linked", "left-out", "not-copied"];

/// The finished copies, the newest first: the owner everyone's, family their own (the rule of
/// the Drives page). Each is as `/api/drives/copy/{id}` gives it, and besides:
/// - `drive`, `label`: the drive's (or share's) key and name, also when it is not plugged in;
/// - `newest`: it is the one the drive's own card shows for this person;
/// - `leftOut`: how many files it left out that have no second name;
/// - `mayShow`: these can be asked for (never of a copy from a share, file 12 P 9);
/// - `lists`: which lists TidyDrive keeps of it; the others are in the copy's folder;
/// - `madeBy`: who made it, for the owner;
/// - `folderGone`: its folder is not at its place any more, or another one stands there (not
///   told where its place may not be named);
/// - `job`: its job of second names that waits or runs now, if any.
pub fn earlier_copies(conn: &Connection, engine: &Engine, seen: &Seen) -> Result<Value> {
    let me = if seen.is_owner() {
        None
    } else {
        Some(seen.who.key())
    };
    let rows: Vec<(i64, String, String, String, bool)> = conn
        .prepare(
            "SELECT c.id,c.drive,c.label,c.who,
                    c.id=(SELECT max(n.id) FROM drive_copies n WHERE n.drive=c.drive AND n.state<>'planned'
                            AND n.names_of IS NULL AND (?1 IS NULL OR n.who_key=?1))
               FROM drive_copies c
              WHERE c.names_of IS NULL AND c.state IN ('done','stopped','failed')
                AND (?1 IS NULL OR c.who_key=?1)
              ORDER BY c.id DESC LIMIT ?2",
        )?
        .query_map(params![me, MOST as i64 + 1], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    let more = rows.len() > MOST;
    let root = engine.root().ok();
    let mut copies = Vec::new();
    for (id, drive, label, by, newest) in rows.into_iter().take(MOST) {
        let Some(mut copy) = crate::drives::copy_by_id(conn, &seen.who, id)? else {
            continue;
        };
        let left =
            (copy["skipped"].as_i64().unwrap_or(0) - copy["linked"].as_i64().unwrap_or(0)).max(0);
        let kept = list_path(&engine.config, id);
        let lists: Vec<&str> = LISTS
            .into_iter()
            .filter(|l| kept.join(format!("{l}.csv")).is_file())
            .collect();
        let job: Option<Value> = conn
            .query_row(
                "SELECT id,state,done_files,files FROM drive_copies
                  WHERE names_of=?1 AND state IN ('waiting','running','stopping') ORDER BY id DESC LIMIT 1",
                [id],
                |r| {
                    Ok(json!({"id": r.get::<_, i64>(0)?, "state": r.get::<_, String>(1)?,
                        "doneFiles": r.get::<_, i64>(2)?, "files": r.get::<_, i64>(3)?}))
                },
            )
            .optional()?;
        copy["mayShow"] =
            json!(left > 0 && copy["listGone"] != json!(true) && !drive.starts_with("share:"));
        copy["leftOut"] = json!(left);
        copy["drive"] = json!(drive);
        copy["label"] = json!(label);
        copy["newest"] = json!(newest);
        copy["lists"] = json!(lists);
        copy["job"] = json!(job);
        if seen.is_owner() {
            copy["madeBy"] = json!(by);
        }
        shown_copy(seen, &mut copy);
        if copy["target"] != json!(crate::access::OUTSIDE)
            && let Some(root) = &root
        {
            copy["folderGone"] = json!(here::gone(conn, engine, root, id)?);
        }
        copies.push(copy);
    }
    Ok(json!({"copies": copies, "more": more}))
}
