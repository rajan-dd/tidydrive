//! Copy to Archive, one file: skipped, or copied into a part-file and then named or taken
//! away again.

use super::run::{Item, Known, Outcome};
use super::*;

/// One drive file: skipped unread when a fingerprint says the Archive has it, otherwise copied
/// once into a part-file while it is fingerprinted, then kept or taken away.
#[allow(clippy::too_many_arguments)]
pub(super) fn one_file(
    drive: &Folder,
    root: &Folder,
    target: &Folder,
    target_path: &[u8],
    parts: &Parts,
    it: &Item,
    known: Option<&Known>,
    archive: &mut Archive,
    gate: &Gate,
    picked: bool,
) -> Result<Outcome> {
    if it.size == 0 {
        return Ok(Outcome {
            n: it.n,
            state: "empty",
            hash: None,
            archive: None,
            how: None,
        });
    }
    let shown = lossy(&it.rel);
    let (above, name) = split(&it.rel);
    let from_dir = drive
        .open_names(&above)
        .map_err(|e| Refusal::new(format!("{shown}: cannot open its folder ({e})")))?;
    let st = from_dir
        .stat(&name)
        .map_err(|e| Refusal::new(format!("{shown}: cannot be found ({e})")))?;
    if st.kind != Kind::File {
        return refuse(format!("{shown} is not a plain file any more"));
    }
    // A fingerprint from before counts while the file is just as it was then.
    let known =
        known.filter(|k| k.holds_for(st.size, st.mtime_ns, Some(st.ctime_ns), Some(st.ino)));
    if let Some(k) = known
        && let Some(at) = archive.find(st.size, &k.hash, None, gate)?
    {
        return Ok(Outcome {
            n: it.n,
            state: "have",
            hash: Some(k.hash.clone()),
            archive: Some(at),
            how: Some(Decided::Full),
        });
    }
    let src = from_dir
        .open_file(&name)
        .map_err(|e| Refusal::new(format!("{shown}: cannot be opened ({e})")))?;
    // How it will be told apart. `compare` is Some when the copy must be compared after it is
    // made (with the files a quick fingerprint left, or with every file of its size).
    let (how, mut compare): (Decided, Option<Option<Among>>) = if known.is_some() {
        (Decided::Full, None)
    } else if !archive.has_size(st.size) {
        (Decided::Size, None)
    } else {
        match quick_print(&src, st.size) {
            Ok(Some(q)) => {
                let among = archive.quick_matches(st.size, &q)?;
                if among.is_empty() {
                    (Decided::Quick, None)
                } else {
                    (Decided::Full, Some(Some(among)))
                }
            }
            Ok(None) => (Decided::Full, Some(None)),
            Err(e) => return refuse(format!("{shown}: cannot be read ({e})")),
        }
    };
    let free = free_space(target).unwrap_or(i64::MAX);
    if free < st.size.saturating_add(KEEP_FREE) {
        return Err(Refusal::not_allowed(format!(
            "the Archive is nearly full ({} free)",
            size_words(free)
        ))
        .into());
    }
    let file_mode = target.stat_self().map(|s| s.mode & 0o666).unwrap_or(0o644) | 0o600;
    // The part-file sits at the top of the job's folder; folders are made only for a keeper.
    let (part, written) = match parts.make(&src, target, &it.n.to_string(), file_mode, st.mtime_ns)
    {
        Ok(made) => made,
        Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOSPC) => {
            return Err(Refusal::not_allowed("the Archive is full").into());
        }
        Err(e) => return Err(anyhow!("{shown}: cannot be copied ({e})")),
    };
    let gone = |why: String| -> Result<Outcome> {
        parts.drop(target, &part);
        refuse(why)
    };
    let after = from_dir.stat(&name).ok();
    if !after.is_some_and(|a| {
        a.size == st.size
            && a.mtime_ns == st.mtime_ns
            && a.ctime_ns == st.ctime_ns
            && a.ino == st.ino
    }) {
        return gone(format!(
            "{shown}: it changed on the drive while it was copied, so the copy was taken away"
        ));
    }
    // A file that changed since its fingerprint was made (same time, other content) is
    // compared as if nothing were known.
    if known.is_some_and(|k| k.hash != written) {
        compare = Some(None);
    }
    // A copy whose content the Archive has: taken away again, nothing kept.
    if let Some(among) = compare {
        let found = match archive.find(st.size, &written, among.as_ref(), gate) {
            Ok(f) => f,
            Err(e) => {
                parts.drop(target, &part);
                return Err(e);
            }
        };
        if let Some(at) = found {
            parts.drop(target, &part);
            return Ok(Outcome {
                n: it.n,
                state: "have",
                hash: Some(written),
                archive: Some(at),
                how: Some(how),
            });
        }
    }
    // New: the copy is read back from the Archive and compared before it gets its name.
    let back = match part.open(target) {
        Ok(fd) => fd,
        Err(e) => return gone(format!("{shown}: cannot read the copy back ({e})")),
    };
    let got = match hash_fd(&back, gate) {
        Ok(h) => h,
        Err(e) => {
            parts.drop(target, &part);
            return Err(e);
        }
    };
    if !part.read_back_as(&got, None, &written) {
        return gone(format!(
            "{shown}: the copy did not match the drive, so it was taken away"
        ));
    }
    let dir_rel = above.join(&b'/');
    let dir = match make_folders(root, &dir_rel, Some(target)) {
        Ok(d) => d,
        Err(e) => {
            parts.drop(target, &part);
            return Err(e);
        }
    };
    // Its name: the same as on the drive, or " (2)" when another file has it. The same name
    // with the same content is this file, copied before a restart.
    let mut final_name = name.clone();
    let mut k = 2;
    loop {
        match dir.stat_maybe(&final_name).map_err(|e| anyhow!("{e}"))? {
            None => break,
            Some(there) => {
                if there.kind == Kind::File && there.size == st.size {
                    let same = dir
                        .open_file(&final_name)
                        .ok()
                        .and_then(|fd| hash_fd(&fd, gate).ok())
                        .is_some_and(|h| h == written);
                    if same {
                        parts.drop(target, &part);
                        // In the job's own new folder it is this file, copied before a
                        // restart. In a folder the person picked it may be theirs: it is
                        // counted as there already, not as copied (safety review 2b NIT 5).
                        return Ok(Outcome {
                            n: it.n,
                            state: if picked { "have" } else { "copied" },
                            hash: Some(written),
                            archive: Some(
                                [
                                    target_path,
                                    b"/",
                                    rel_with(&dir_rel, &final_name).as_slice(),
                                ]
                                .concat(),
                            ),
                            how: Some(how),
                        });
                    }
                }
                final_name = with_number(&name, k);
                k += 1;
            }
        }
    }
    if let Err(e) = part.name_as(target, &dir, &final_name, "drive_copy_rename") {
        parts.drop(target, &part);
        return Err(anyhow!("{shown}: cannot be named ({e})"));
    }
    Ok(Outcome {
        n: it.n,
        state: "copied",
        hash: Some(written),
        archive: Some(
            [
                target_path,
                b"/",
                rel_with(&dir_rel, &final_name).as_slice(),
            ]
            .concat(),
        ),
        how: Some(how),
    })
}

/// Takes away this job's part-file left by a cut: only the one written down with the job, at
/// the top of its folder, and only while its name, device and inode all match. The note is
/// let go only once the part-file is gone or is known not to be ours; when the folder cannot
/// be opened or the file system refuses, the note stays and this is an error, so the next
/// start tries again (safety review 2b #3).
pub(super) fn clean_parts(conn: &Connection, root: &Folder, id: i64, target: &[u8]) -> Result<()> {
    let (name, dev, ino): (Option<Vec<u8>>, Option<i64>, Option<i64>) = conn.query_row(
        "SELECT part_name,part_dev,part_ino FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if let (Some(name), Some(dev), Some(ino)) = (name, dev, ino) {
        let dir = root.open_names(&split_all(target)).map_err(|e| {
            anyhow!(
                "the folder {} cannot be opened ({e}), and a part-file of TidyDrive may still be in it",
                lossy(target)
            )
        })?;
        Part { name, dev, ino }
            .remove(&dir)
            .map_err(|e| anyhow!("a part-file of TidyDrive could not be taken away ({e})"))?;
    }
    conn.execute(
        "UPDATE drive_copies SET part_name=NULL, part_dev=NULL, part_ino=NULL WHERE id=?1",
        [id],
    )?;
    Ok(())
}

/// At start: every part-file still written down with a copy is taken away, whatever became of
/// the copy (stopped while stopping, failed, or a clean-up that did not work last time).
pub fn clean_left_parts(conn: &Connection, engine: &Engine) -> Result<()> {
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare("SELECT id,target FROM drive_copies WHERE part_name IS NOT NULL ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let root = engine.root()?;
    for (id, target) in rows {
        if let Err(e) = clean_parts(conn, &root, id, &target) {
            tracing::warn!(
                copy = id,
                "a part-file is not taken away yet, tried again at the next start: {e}"
            );
        }
    }
    Ok(())
}

/// Makes the folders of `path` below the root that are missing, each like the folder above it.
pub(super) fn make_folders(root: &Folder, path: &[u8], start: Option<&Folder>) -> Result<Folder> {
    let names = split_all(path);
    let mut at = match start {
        Some(f) => f.open_self(),
        None => root.open_self(),
    }
    .map_err(|e| anyhow!("cannot open the Archive: {e}"))?;
    for name in names {
        if at.stat_maybe(&name).map_err(|e| anyhow!("{e}"))?.is_none() {
            let st = at.stat_self().map_err(|e| anyhow!("{e}"))?;
            at.make_folder(&name, st.mode | 0o700)
                .map_err(|e| anyhow!("cannot make the folder {}: {e}", lossy(&name)))?;
            let _ = at.set_folder_owner_mode(&name, st.mode & 0o7777, st.uid, st.gid);
        }
        at = at
            .open(&name)
            .map_err(|e| anyhow!("cannot open the folder {}: {e}", lossy(&name)))?;
    }
    Ok(at)
}
