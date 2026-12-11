//! Copy to Archive, the lists: copied.csv, skipped.csv and not-copied.csv in the target folder.

use super::*;

/// What the lists of one job need: where they go, and which Archive paths the person who
/// planned the copy may read in them.
pub(super) struct Lists<'a> {
    pub(super) parts: &'a Parts<'a>,
    pub(super) target: &'a Folder,
    pub(super) paths: ArchivePaths,
    /// For a picked folder: the lists go to this folder of the data folder instead, so nothing
    /// unexpected appears among the person's files (03 section 13).
    pub(super) data: Option<std::path::PathBuf>,
}

/// Where the lists of a copy into a picked folder are kept: `<data_dir>/drive-copies/<id>/`.
pub fn list_path(config: &crate::config::Config, id: i64) -> std::path::PathBuf {
    config.data_dir.join("drive-copies").join(id.to_string())
}

/// One list, into the tree or the data folder.
fn put(lists: &Lists, name: &str, text: &str) -> Result<()> {
    match &lists.data {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            std::fs::write(dir.join(name), text)?;
            Ok(())
        }
        None => write_list(lists.parts, lists.target, name, text),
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
pub(super) fn write_lists(conn: &Connection, lists: &Lists, own: i64, why: &HashMap<i64, String>) {
    let mut copied = String::from("drive path,size,blake3,copied to\n");
    let mut skipped = String::from("drive path,size,blake3,already in the Archive at\n");
    let mut failed = String::from("drive path,why\n");
    let mut any_failed = false;
    let rows = conn
        .prepare(
            "SELECT n,rel,size,hash,archive,state FROM drive_files
              WHERE scan=?1 AND state IN ('copied','have','new','reserved') ORDER BY n",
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
        match state.as_str() {
            "copied" => line(&mut copied),
            "have" => line(&mut skipped),
            _ => {
                any_failed = true;
                let reason = if state == "reserved" {
                    "its name is kept for TidyDrive's own use"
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
    let _ = put(lists, "copied.csv", &copied);
    let _ = put(lists, "skipped.csv", &skipped);
    if any_failed {
        let _ = put(lists, "not-copied.csv", &failed);
    } else if let Some(dir) = &lists.data {
        // A list from before a restart that no longer holds is not offered.
        let _ = std::fs::remove_file(dir.join("not-copied.csv"));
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
    part.name_as(dir, dir, &final_name, "drive_list_rename")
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
