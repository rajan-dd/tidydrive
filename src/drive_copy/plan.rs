//! Copy to Archive, the Plan: where the copy goes and whether the Archive has room, and the
//! press of the button.

use super::*;

/// The day in the owner's clock, for the folder name: "2026-12-10".
pub(super) fn day(engine: &Engine, at: i64) -> String {
    let off = engine.config.safety.day_offset().unwrap_or(0) as i64;
    chrono::DateTime::from_timestamp(at + off, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// What the drive holds, as its helper says: the used space, or size less free.
pub(super) fn used_on(part: &Value) -> Option<i64> {
    part["used"].as_i64().or_else(|| {
        let size = part["size"].as_i64()?;
        let free = part["free"].as_i64()?;
        Some((size - free).max(0))
    })
}

/// A Plan for Copy to Archive. Nothing is copied yet. With a finished scan it says how much is
/// new; without one, the Archive must have room for everything the drive holds.
pub fn plan_copy(conn: &Connection, engine: &Engine, who: &Who, part: &Value) -> Result<Value> {
    let key = part_key(part);
    let config = &engine.config;
    if busy_on(conn, std::slice::from_ref(&key))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    let path = part["path"].as_str().unwrap_or("").to_string();
    if path.is_empty() {
        return refuse("This drive is not open, so nothing can be copied from it.");
    }
    // The last scan counts only when it finished; a copy that finished is as good as one.
    let scan: Option<(i64, i64, i64, i64, i64, i64, i64)> = conn
        .query_row(
            "SELECT id,new_files,new_bytes,have_files,have_bytes,empty_files,unread
               FROM drive_scans WHERE drive=?1 ORDER BY id DESC LIMIT 1",
            [&key],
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
    let done: Option<String> = conn
        .query_row(
            "SELECT state FROM drive_scans WHERE drive=?1 ORDER BY id DESC LIMIT 1",
            [&key],
            |r| r.get(0),
        )
        .optional()?;
    let scan = scan.filter(|_| done.as_deref() == Some("done"));
    let scanned = scan.is_some();
    let (scan_id, new_files, new_bytes, have_files, have_bytes, empty, unread) =
        scan.unwrap_or((0, 0, 0, 0, 0, 0, 0));
    let used = used_on(part);
    // The most the Archive may have to take: what is new, or without a scan the whole drive.
    let need = if scanned {
        new_bytes
    } else {
        used.unwrap_or(0)
    };
    let label = shown_name(part);
    let now = engine.now();
    let base = format!(
        "{}/{}/{}",
        config.drives.folder,
        folder_name(&label),
        day(engine, now)
    );
    let root = engine.root()?;
    let mut target = base.clone();
    let mut k = 2;
    while on_disk(&root, target.as_bytes()) {
        target = format!("{base} ({k})");
        k += 1;
    }
    let free = free_space(&root).unwrap_or(i64::MAX);
    conn.execute(
        "DELETE FROM drive_copies WHERE drive=?1 AND state='planned'",
        [&key],
    )?;
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'planned',?8,?9,?10,?11)",
        params![
            scan_id,
            key,
            part["id"].as_str().unwrap_or(""),
            label,
            path,
            who.name(&config.safety.owner_name),
            who.key(),
            target.as_bytes(),
            now,
            new_files,
            need
        ],
    )?;
    let id = conn.last_insert_rowid();
    let enough = free >= need.saturating_add(KEEP_FREE);
    let lines = if scanned {
        let mut lines = vec![
            format!(
                "{} new · {} · will be copied",
                count(new_files, "file", "files"),
                size_words(new_bytes)
            ),
            format!(
                "{} already in the Archive · skipped",
                count(have_files, "file", "files")
            ),
        ];
        if empty > 0 {
            lines.push(format!(
                "{} empty · skipped, as they hold nothing",
                count(empty, "file", "files")
            ));
        }
        if unread > 0 {
            lines.push(format!(
                "{} could not be read on the drive · left out",
                count(unread, "file or folder", "files or folders")
            ));
        }
        lines
    } else {
        vec![
            "Each file is read once: new ones are copied, ones the Archive has are skipped".into(),
            format!(
                "The drive holds {}; the Archive has {} free",
                size_words(need),
                size_words(free)
            ),
        ]
    };
    let problem = if !enough && scanned {
        Some(format!(
            "The Archive has {} free; this needs {} and 1 GB to spare.",
            size_words(free),
            size_words(new_bytes)
        ))
    } else if !enough {
        Some(format!(
            "The Archive has {} free, and this drive holds {}. Scan it first to see how much of it is new.",
            size_words(free),
            size_words(need)
        ))
    } else if scanned && new_files == 0 {
        Some("Every file on this drive is in the Archive already. Nothing to copy.".to_string())
    } else {
        None
    };
    Ok(json!({
        "id": id, "target": target, "scanned": scanned, "files": new_files, "bytes": new_bytes,
        "have": have_files, "haveBytes": have_bytes, "empty": empty, "unread": unread,
        "used": used, "need": need, "free": free, "enough": enough, "lines": lines,
        "problem": problem,
    }))
}

pub(super) fn on_disk(root: &Folder, path: &[u8]) -> bool {
    let (above, name) = split(path);
    root.open_names(&above)
        .ok()
        .and_then(|f| f.stat_maybe(&name).ok().flatten())
        .is_some()
}

/// The press of Copy to Archive on a Plan, by the person who made the Plan and no one else
/// (ruling M11), so History names who really pressed it.
pub fn start_copy(conn: &Connection, who: &Who, id: i64) -> Result<()> {
    let (state, drive, expires, by): (String, String, i64, String) = conn
        .query_row(
            "SELECT state,drive,created,who_key FROM drive_copies WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| Refusal::new("That Plan is gone. Make a new one."))?;
    if by != who.key() {
        return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
    }
    if state != "planned" {
        return refuse("That Plan was used already.");
    }
    if db::now() - expires > 3600 {
        return refuse("That Plan is more than an hour old. Make a new one.");
    }
    if busy_on(conn, std::slice::from_ref(&drive))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])?;
    Ok(())
}
