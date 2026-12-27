//! Copy to Archive, the lists: copied.csv, skipped.csv and not-copied.csv in the target folder.

use super::*;

/// What the lists of one job need: where they go, and which Archive paths the person who
/// planned the copy may read in them.
pub(super) struct Lists<'a> {
    pub(super) parts: &'a Parts<'a>,
    pub(super) root: &'a Folder,
    /// The folder the copy goes into, below the root.
    pub(super) target: &'a [u8],
    pub(super) paths: ArchivePaths,
    /// For a picked folder: the lists go to this folder of the data folder instead, so nothing
    /// unexpected appears among the person's files (03 section 13).
    pub(super) data: Option<std::path::PathBuf>,
    /// Where the lists go when the copy made no folder, as nothing arrived (3a must-fix d):
    /// the same folder of the data folder, offered on the Drives page.
    pub(super) kept: std::path::PathBuf,
    /// The copy, for its second names (file 15 D and E).
    pub(super) copy: i64,
    /// Whether second names were asked for: then skipped.csv holds only what was left out,
    /// with the reason, and linked.csv lists the second names made.
    pub(super) names: bool,
    /// Folders of a share passed by or never looked at, and folders or names that could not be
    /// read, with the reason (safety round 1, MUST 2; round 2, MUST 3). A folder ends in "/".
    pub(super) left: std::cell::RefCell<Vec<(Vec<u8>, String)>>,
}

/// Where the lists of a copy into a picked folder are kept: `<data_dir>/drive-copies/<id>/`.
pub fn list_path(config: &crate::config::Config, id: i64) -> std::path::PathBuf {
    config.data_dir.join("drive-copies").join(id.to_string())
}

/// One list, into the tree or the data folder.
fn put(lists: &Lists, name: &str, text: &str) -> Result<()> {
    let in_data = |dir: &std::path::Path| -> Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(name), text)?;
        Ok(())
    };
    match &lists.data {
        Some(dir) => in_data(dir),
        None => match lists.root.open_names(&split_all(lists.target)) {
            Ok(target) => {
                // Lists kept before a restart, when the folder was not made yet, no longer hold.
                lists.parts.conn.execute(
                    "UPDATE drive_copies SET lists_kept=0 WHERE id=?1",
                    [lists.parts.job],
                )?;
                write_list(lists.parts, &target, name, text)
            }
            // No folder was made, as nothing arrived: the lists are not a reason to make one.
            Err(rustix::io::Errno::NOENT) => {
                in_data(&lists.kept)?;
                lists.parts.conn.execute(
                    "UPDATE drive_copies SET lists_kept=1 WHERE id=?1",
                    [lists.parts.job],
                )?;
                Ok(())
            }
            Err(e) => Err(anyhow!("cannot open the folder of the copy: {e}")),
        },
    }
}

/// The Archive paths the planner of a copy may see, from the key kept with the Plan.
pub(super) fn archive_paths_for(conn: &Connection, who_key: &str) -> Result<ArchivePaths> {
    match Who::from_key(conn, who_key)? {
        Some(who) => ArchivePaths::of(conn, &who),
        None => Ok(ArchivePaths::none()),
    }
}

/// copied.csv, skipped.csv and, when needed, not-copied.csv in the target folder, from the
/// job's own list. They are for the person; a list that cannot be written undoes nothing.
/// Where a file's copy is, is given only when the planner may see that place; otherwise the
/// list says "in the Archive".
/// Why a folder or a name that could not be read is in the list of what was not copied.
pub const UNREAD_WHY: &str = "could not be read; not copied";

pub(super) fn write_lists(conn: &Connection, lists: &Lists, own: i64, why: &HashMap<i64, String>) {
    let mut copied = String::from("drive path,size,blake3,copied to\n");
    let mut skipped = String::from(if lists.names {
        "drive path,size,blake3,already in the Archive at,why it was left out\n"
    } else {
        "drive path,size,blake3,already in the Archive at\n"
    });
    let mut linked = String::from("drive path,second name made,a second name of\n");
    let links: HashMap<i64, (String, Vec<u8>, Option<Vec<u8>>, Option<String>)> = conn
        .prepare("SELECT n,state,path,named,why FROM drive_copy_links WHERE copy=?1")
        .and_then(|mut stmt| {
            stmt.query_map([lists.copy], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            })?
            .collect()
        })
        .unwrap_or_default();
    let mut failed = String::from("drive path,why\n");
    let mut any_failed = false;
    let rows = conn
        .prepare(
            "SELECT n,rel,size,hash,archive,state FROM drive_files
              WHERE scan=?1 AND state IN ('copied','have','new','reserved','unread','online') ORDER BY n",
        )
        .and_then(|mut stmt| {
            stmt.query_map([own], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()
        });
    let Ok(rows) = rows else { return };
    for (n, rel, size, hash, at, state) in rows {
        let at = at.unwrap_or_default();
        // Every path by the one rule of what the planner may see (Stage 0): their folders and
        // the shared ones, never below a hidden prefix unless they are the owner. The job's own
        // folder gets no shortcut: it may hold things the planner may not see.
        let shown = if at.is_empty() || lists.paths.shows(&at) {
            lossy(&at)
        } else {
            "in the Archive".into()
        };
        let line = |out: &mut String| {
            out.push_str(&format!(
                "{},{},{},{}\n",
                csv_field(&lossy(&rel)),
                size,
                hex::encode(hash.as_deref().unwrap_or_default()),
                csv_field(&shown)
            ));
        };
        let said = |p: &[u8]| {
            if lists.paths.shows(p) {
                lossy(p)
            } else {
                "in the Archive".to_string()
            }
        };
        match state.as_str() {
            "copied" => line(&mut copied),
            "have" if lists.names => match links.get(&n) {
                Some((s, made, Some(named), _)) if s == "linked" => {
                    linked.push_str(&format!(
                        "{},{},{}\n",
                        csv_field(&lossy(&rel)),
                        csv_field(&said(made)),
                        csv_field(&said(named))
                    ));
                }
                other => {
                    let reason = other
                        .and_then(|l| l.3.clone())
                        .unwrap_or_else(|| "no second name was made".into());
                    skipped.push_str(&format!(
                        "{},{},{},{},{}\n",
                        csv_field(&lossy(&rel)),
                        size,
                        hex::encode(hash.as_deref().unwrap_or_default()),
                        csv_field(&shown),
                        csv_field(&reason)
                    ));
                }
            },
            "have" => line(&mut skipped),
            _ => {
                any_failed = true;
                let reason = if state == "reserved" {
                    "its name is kept for TidyDrive's own use"
                } else if state == crate::drives::scan::ONLINE {
                    crate::online::ONLINE
                } else if state == crate::drives::scan::UNREAD && !why.contains_key(&n) {
                    UNREAD_WHY
                } else {
                    why.get(&n)
                        .map(String::as_str)
                        .unwrap_or("could not be copied")
                };
                failed.push_str(&format!(
                    "{},{}\n",
                    csv_field(&lossy(&rel)),
                    csv_field(reason)
                ));
            }
        }
    }
    for (folder, reason) in lists.left.borrow().iter() {
        any_failed = true;
        failed.push_str(&format!(
            "{},{}\n",
            csv_field(&lossy(folder)),
            csv_field(reason)
        ));
    }
    let _ = put(lists, "copied.csv", &copied);
    let _ = put(lists, "skipped.csv", &skipped);
    if lists.names {
        let _ = put(lists, "linked.csv", &linked);
    }
    let listed = if any_failed {
        put(lists, "not-copied.csv", &failed).is_ok()
    } else {
        if let Some(dir) = &lists.data {
            // A list from before a restart that no longer holds is not offered.
            let _ = std::fs::remove_file(dir.join("not-copied.csv"));
        }
        false
    };
    // Whether there is a list of files not copied, for the page to offer it (UI review round
    // 3, R3-1): folders passed by or unread count there though no file failed.
    if let Err(e) = conn.execute(
        "UPDATE drive_copies SET not_copied=?2 WHERE id=?1",
        params![lists.parts.job, listed],
    ) {
        tracing::warn!("whether the copy has a list of files not copied was not written: {e}");
    }
}

pub(super) fn write_list(parts: &Parts, dir: &Folder, name: &str, text: &str) -> Result<()> {
    let mode = dir.stat_self().map(|s| s.mode & 0o666).unwrap_or(0o644) | 0o600;
    let tmp = memory_file(text.as_bytes())?;
    let (part, _) = parts.make(&tmp, dir, name, mode, db::now() * 1_000_000_000)?;
    let mut final_name = name.as_bytes().to_vec();
    let mut k = 2;
    while dir.stat_maybe(&final_name).ok().flatten().is_some() {
        final_name = with_number(name.as_bytes(), k);
        k += 1;
    }
    // The lists say what became of the files; no original rests on one.
    let _ = part
        .name_as(dir, dir, &final_name, "drive_list_rename")
        .map_err(|e| {
            parts.drop(dir, &part);
            anyhow!("{e}")
        })?;
    Ok(())
}

/// copy_new reads with pread, so the list is put in an unnamed file in memory first.
pub(super) fn memory_file(text: &[u8]) -> Result<OwnedFd> {
    let fd = rustix::fs::memfd_create("tidydrive-list", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(|e| anyhow!("{e}"))?;
    let mut f = std::fs::File::from(fd);
    f.write_all(text)?;
    Ok(OwnedFd::from(f))
}

/// linked.csv alone, from the record of the second names of copy `lists.copy`: for the second
/// names made later for a copy that left files out (file 15 G). The copy's other lists stay as
/// they were; a list of that name already there is never replaced (" (2)").
pub(super) fn write_linked(conn: &Connection, lists: &Lists, own: i64) -> Result<()> {
    let mut linked = String::from("drive path,second name made,a second name of\n");
    let mut stmt = conn.prepare(
        "SELECT f.rel,l.path,l.named FROM drive_copy_links l JOIN drive_files f ON f.scan=?2 AND f.n=l.n
          WHERE l.copy=?1 AND l.state='linked' ORDER BY l.n",
    )?;
    let mut rows = stmt.query(params![lists.copy, own])?;
    while let Some(r) = rows.next()? {
        let rel: Vec<u8> = r.get(0)?;
        let made: Vec<u8> = r.get(1)?;
        let named: Option<Vec<u8>> = r.get(2)?;
        let said = |p: &[u8]| {
            if lists.paths.shows(p) {
                lossy(p)
            } else {
                "in the Archive".to_string()
            }
        };
        linked.push_str(&format!(
            "{},{},{}\n",
            csv_field(&lossy(&rel)),
            csv_field(&said(&made)),
            csv_field(&said(named.as_deref().unwrap_or_default()))
        ));
    }
    put(lists, "linked.csv", &linked)
}

/// left-out.csv: the files a job of second names for an old copy left out, with the reason
/// (file 15 G, E8). Paths of the Archive are never in it, only the drive's own.
pub(super) fn write_left_out(conn: &Connection, lists: &Lists, own: i64, job: i64) -> Result<()> {
    let mut out = String::from("drive path,why it was left out\n");
    let mut stmt = conn.prepare(
        "SELECT f.rel,l.why FROM drive_copy_links l JOIN drive_files f ON f.scan=?3 AND f.n=l.n
          WHERE l.copy=?1 AND l.job=?2 AND l.state='left' ORDER BY l.n",
    )?;
    let mut rows = stmt.query(params![lists.copy, job, own])?;
    let mut any = false;
    while let Some(r) = rows.next()? {
        any = true;
        let rel: Vec<u8> = r.get(0)?;
        let why: Option<String> = r.get(1)?;
        out.push_str(&format!(
            "{},{}\n",
            csv_field(&lossy(&rel)),
            csv_field(why.as_deref().unwrap_or("no second name was made"))
        ));
    }
    if any {
        put(lists, "left-out.csv", &out)?;
    }
    Ok(())
}
