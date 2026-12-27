//! Finding a thing a person names in a place and opening it, after every check for them.

use super::*;

/// The one answer for a change anywhere but in the person's own folders.
pub const ONLY_YOURS: &str = "Only your own folders can be changed.";

/// Whether this person may do `need` with the Archive thing at `path` (03 section 10).
fn archive_access(cx: &Ctx, path: &[u8], folder: bool, need: Need) -> Result<()> {
    let seen = cx.seen;
    // A hidden folder is one of the folders that are not the person's: the one answer below,
    // which tells of none (T10).
    let ok = match need {
        // A folder may be listed when it is inside what the person sees or on the way to it;
        // a file may be shown only inside.
        Need::See if seen.hidden_for_me(path) => false,
        Need::See if folder => seen.may_see(path),
        Need::See => seen.inside(path),
        Need::Change => seen.may_change(path),
        Need::Into => seen.may_write_into(path),
    };
    if ok {
        Ok(())
    } else if need != Need::See {
        Err(not_allowed(ONLY_YOURS))
    } else {
        Err(not_allowed("That is outside your folders."))
    }
}

/// Opens one name inside a folder: a folder, or a regular file to show. A link or anything
/// odd is refused with its own words, and so is anything on another device than the place's
/// top (`dev`): a disk mounted inside the Archive or a drive is not part of it, as the scanner
/// passes it by too (planning should-fix from 2a).
/// `parts`: a drive opened read-only may be made of parts (btrfs calls them subvolumes), each with
/// a device number of its own on the one mount; a disk mounted there has another mount.
fn open_one(dir: &fsread::Folder, name: &[u8], dev: i64, parts: bool) -> Result<Thing> {
    let facts = dir.stat(name).map_err(read_refusal)?;
    if parts && facts.kind == Kind::Folder && facts.dev != dev {
        let folder = dir.open_folder(name).map_err(read_refusal)?;
        let mount = |f: &fsread::Folder| f.mount_id().map_err(read_refusal);
        if mount(&folder)? != mount(dir)? {
            return Err(refused(OTHER_DISK));
        }
        return Ok(Thing::Folder(folder));
    }
    if facts.dev != dev {
        return Err(refused(OTHER_DISK));
    }
    match facts.kind {
        Kind::Folder => {
            let folder = dir.open_folder(name).map_err(read_refusal)?;
            // Checked again on what was opened: a mount made in between is caught too.
            if dev_of(&folder)? != dev {
                return Err(refused(OTHER_DISK));
            }
            Ok(Thing::Folder(folder))
        }
        Kind::File => Ok(Thing::File(dir.open_for_view(name).map_err(read_refusal)?)),
        Kind::Symlink => Err(refused(LINK)),
        Kind::Special => Err(refused(ODD_THING)),
    }
}

/// Every chosen folder is held open while it is asked about, and the system gives us only so many.
pub const TOO_MANY_OPEN: &str =
    "That is more folders than TidyDrive can hold open at once. Choose fewer at a time.";

fn out_of_files(code: i32) -> bool {
    code == rustix::io::Errno::MFILE.raw_os_error()
        || code == rustix::io::Errno::NFILE.raw_os_error()
}

/// A read that did not work, in words.
pub(super) fn read_refusal(e: ReadError) -> anyhow::Error {
    match e {
        ReadError::Denied => refused("TidyDrive may not read this."),
        ReadError::Moved => refused(NOT_HERE),
        ReadError::Other(code) if crate::online::words_of(code).is_some() => {
            refused(crate::online::words_of(code).unwrap_or_default())
        }
        ReadError::Other(code) if out_of_files(code) => refused(TOO_MANY_OPEN),
        // A device that stopped answering: a drive pulled out, most of the time.
        ReadError::Other(code)
            if code == rustix::io::Errno::IO.raw_os_error()
                || code == rustix::io::Errno::NODEV.raw_os_error() =>
        {
            refused(UNREADABLE)
        }
        e => anyhow::Error::new(e),
    }
}

/// Walks `names` from `top`, one name at a time, never onto another device. Every name but the
/// last must be a folder; the last may be a folder or a regular file. TidyDrive's own names are refused in every letter
/// case (`ours`).
fn walk(top: fsread::Folder, names: &[Vec<u8>], parts: bool) -> Result<Thing> {
    let mut dev = dev_of(&top)?;
    let mut at = Thing::Folder(top);
    for name in names {
        if ours(name) {
            return Err(refused("That is TidyDrive's own and is not shown."));
        }
        let Thing::Folder(dir) = &at else {
            return Err(refused(NOT_HERE));
        };
        at = open_one(dir, name, dev, parts)?;
        if parts && let Thing::Folder(folder) = &at {
            dev = dev_of(folder)?;
        }
    }
    Ok(at)
}

fn dev_of(folder: &fsread::Folder) -> Result<i64> {
    Ok(folder.facts().map_err(read_refusal)?.dev)
}

/// Finds a thing named by the browser and opens it, after every check for this person.
pub fn resolve(cx: &Ctx, r: &Ref, need: Need) -> Result<Open> {
    let place = r.place();
    let act = if need != Need::See {
        Act::Change
    } else {
        Act::Look
    };
    if !role_allows(cx.seen.access, place, act) {
        return Err(not_allowed(match place {
            Place::Drive(_) | Place::DriveBin(_) if need == Need::See => VIEWERS,
            Place::Drive(_) | Place::DriveBin(_) => "Only the owner can change things on a drive.",
            Place::Share(_) if need == Need::See => crate::shares::VIEWERS,
            Place::Share(_) => crate::shares::NO_CHANGE,
            Place::Bin => "The Safe Bin only puts things back.",
            Place::Archive => "You can look, but not change anything.",
        }));
    }
    match r {
        Ref::Id { file, id, .. } => resolve_id(cx, *file, *id, need),
        Ref::Rel { names, .. } => match place {
            Place::Archive => {
                let path = names.join(&b'/');
                // The top or a folder is checked as a folder, a file as a file; which it is
                // shows only once it is opened, so both rules are met before anything is shown.
                archive_access(cx, &path, true, need)?;
                let (top, dev, writable) = archive_top(cx.config)?;
                let thing = walk(top, names, false)?;
                if matches!(thing, Thing::File(_)) {
                    archive_access(cx, &path, false, need)?;
                }
                Ok(Open {
                    place: Place::Archive,
                    shown: db::lossy(&path),
                    path,
                    names: names.clone(),
                    fs_kind: FsKind::Unix,
                    writable,
                    dev,
                    key: None,
                    thing,
                    indexed: None,
                })
            }
            Place::Drive(key) => resolve_drive(cx, key, names, need),
            Place::Bin => Err(refused("Open an item of the Safe Bin to look inside it.")),
            Place::DriveBin(_) => Err(refused(NO_DRIVE_BIN)),
            Place::Share(key) => resolve_share(cx, key, names, need),
        },
        Ref::Binned {
            batch, n, names, ..
        } => match place {
            Place::Bin => resolve_binned(cx, batch, *n, names, need),
            Place::Share(_) => Err(refused("A Windows share has no Safe Bin in TidyDrive.")),
            _ => Err(refused(NO_DRIVE_BIN)),
        },
    }
}

/// Said for a drive's Safe Bin: none is made in this version.
pub const NO_DRIVE_BIN: &str = "TidyDrive has made no Safe Bin on this drive.";

fn archive_top(config: &Config) -> Result<(fsread::Folder, i64, bool)> {
    let top = fsread::Folder::open_path(&config.root.path).map_err(|e| match e {
        ReadError::Other(code) if out_of_files(code) => refused(TOO_MANY_OPEN),
        _ => refused("The Archive cannot be opened now."),
    })?;
    let dev = dev_of(&top)?;
    let writable = !top.is_read_only().map_err(read_refusal)?;
    Ok((top, dev, writable))
}

fn resolve_id(cx: &Ctx, file: bool, id: i64, need: Need) -> Result<Open> {
    let done: i64 = cx.conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [cx.root_id],
        |r| r.get(0),
    )?;
    let mut paths = Paths::default();
    let (names, indexed) = if file {
        let row: Option<(i64, Vec<u8>, i64, i64, i64)> = cx
            .conn
            .query_row(
                "SELECT f.dir_id,f.name,f.size,f.mtime_ns,f.ino FROM files f JOIN dirs d ON d.id=f.dir_id
                  WHERE f.id=?1 AND d.root_id=?2 AND f.generation>=?3 AND f.status<>'gone'",
                params![id, cx.root_id, done],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((dir, name, size, mtime, ino)) = row else {
            return Err(refused(NOT_HERE));
        };
        let mut names = paths.names(cx.conn, dir)?;
        names.push(name);
        (names, Some((size, mtime, ino)))
    } else {
        let dir = if id == 0 {
            db::dir_at(cx.conn, cx.root_id, b"")?
        } else {
            cx.conn
                .query_row(
                    "SELECT id FROM dirs WHERE id=?1 AND root_id=?2 AND generation>=?3",
                    params![id, cx.root_id, done],
                    |r| r.get(0),
                )
                .optional()?
        };
        let Some(dir) = dir else {
            return Err(refused(NOT_HERE));
        };
        (paths.names(cx.conn, dir)?, None)
    };
    let path = names.join(&b'/');
    // The number of a thing they may not see answers as one that is not there.
    if cx.seen.hidden_for_me(&path) || !(cx.seen.inside(&path) || !file && cx.seen.may_see(&path)) {
        return Err(refused(NOT_HERE));
    }
    archive_access(cx, &path, !file, need)?;
    let (top, dev, writable) = archive_top(cx.config)?;
    let thing = walk(top, &names, false)?;
    if matches!(thing, Thing::File(_)) != file {
        return Err(refused(NOT_HERE));
    }
    Ok(Open {
        place: Place::Archive,
        shown: db::lossy(&path),
        path,
        names,
        fs_kind: FsKind::Unix,
        writable,
        dev,
        key: None,
        thing,
        indexed,
    })
}

/// The part a drive key names in the helper's list now, with its mount folder's one name.
pub struct Part {
    pub info: Value,
    pub name: String,
    pub state: String,
    pub fs_kind: FsKind,
}

/// Finds the part with this key in the helper's list (at most a second old, `drives::fresh_list`).
/// It must be mounted, and its folder must be one name inside the place for drives.
pub fn find_part(cx: &Ctx, key: &str) -> Result<Part> {
    let config = cx.config;
    let info = drives::listed_part(cx.conn, config, key)?;
    let state = info["state"].as_str().unwrap_or("").to_string();
    if state != "mounted-ro" && state != "mounted-rw" {
        let message = info["message"].as_str().unwrap_or("").trim();
        return Err(refused(if message.is_empty() || !cx.seen.is_owner() {
            "That drive is not open."
        } else {
            message
        }));
    }
    let name = drives::mount_name(config, info["path"].as_str().unwrap_or(""))?;
    let fs_kind = FsKind::of_fstype(info["fstype"].as_str().unwrap_or(""));
    Ok(Part {
        info,
        name,
        state,
        fs_kind,
    })
}

/// Opens a drive's top through the one drive opening (`drives::open_top`).
pub fn open_drive_top(config: &Config, part: &Part) -> Result<(fsread::Folder, i64)> {
    let path = config.drives.root.join(&part.name);
    let (top, facts) = drives::open_top(config, &path.to_string_lossy())?;
    Ok((top, facts.dev))
}

fn resolve_drive(cx: &Ctx, key: &str, names: &[Vec<u8>], need: Need) -> Result<Open> {
    let part = find_part(cx, key)?;
    if need != Need::See {
        if part.state != "mounted-rw" {
            return Err(refused(
                if part.info["can_allow_changes"] == Value::Bool(false) {
                    "This drive's format can only be read."
                } else {
                    "Allow changes on this drive first (More > Drives and shares)."
                },
            ));
        }
        // T8: the drive's number, state and format as a change needs them, in words; a drive
        // whose write probe failed is never changed (brief 18 a). The probe itself and every
        // other check of identity are made again by the run, under the drive's lock.
        crate::drives::change::part_now(cx.config, key, crate::drives::change::FRESH)?;
        if crate::drives::change::probe_failed(key) {
            return Err(refused(crate::drives::change::UNSAFE));
        }
    }
    let (top, dev) = open_drive_top(cx.config, &part)?;
    let writable = part.state == "mounted-rw" && !top.is_read_only().map_err(read_refusal)?;
    let parts = part.info["fstype"]
        .as_str()
        .is_some_and(|f| f.eq_ignore_ascii_case("btrfs"))
        && !writable;
    let thing = walk(top, names, parts)?;
    let dev = match &thing {
        Thing::Folder(folder) if parts => dev_of(folder)?,
        _ => dev,
    };
    let path = names.join(&b'/');
    Ok(Open {
        place: Place::Drive(key.to_string()),
        shown: db::lossy(&path),
        path,
        names: names.to_vec(),
        fs_kind: part.fs_kind,
        writable,
        dev,
        key: Some(key.to_string()),
        thing,
        indexed: None,
    })
}

/// A thing on a Windows share, to look at only: a change is refused before the helper is asked
/// or anything on the share is read (MUST a). The share's top is opened through
/// `shares::open_top` (its own mount, on the device the helper says), then the walk goes one
/// name at a time, never through a link, never onto another device, each step within the
/// share's time limit.
fn resolve_share(cx: &Ctx, key: &str, names: &[Vec<u8>], need: Need) -> Result<Open> {
    if need != Need::See {
        return Err(not_allowed(crate::shares::NO_CHANGE));
    }
    let share = crate::shares::find(cx.conn, cx.config, key)?;
    let top = crate::shares::open_top(cx.config, &share)?;
    let dev = top
        .guard()
        .map(|g| g.dev())
        .ok_or_else(|| refused(NOT_HERE))?;
    let thing = walk(top, names, false).map_err(|e| share_words(&share.name, e))?;
    let path = names.join(&b'/');
    Ok(Open {
        place: Place::Share(key.to_string()),
        shown: db::lossy(&path),
        path,
        names: names.to_vec(),
        fs_kind: FsKind::Windows(WinFs::Ntfs),
        writable: false,
        dev,
        key: None,
        thing,
        indexed: None,
    })
}

/// A read on a share that did not work, in the share's words: a time-out, a broken connection
/// or a device error says the share stopped answering (`shares::read_refusal`).
pub(crate) fn share_words(name: &str, e: anyhow::Error) -> anyhow::Error {
    if let Some(r) = e.downcast_ref::<ReadError>() {
        return crate::shares::read_refusal(name, *r);
    }
    match e.downcast_ref::<Refusal>().map(|r| r.text.as_str()) {
        Some(UNREADABLE) => refused(&crate::shares::stopped_words(name)),
        // A file whose content is not there: the words for a share.
        Some(crate::online::ONLINE_WORDS) => refused(crate::online::ONLINE_SHARE_WORDS),
        Some(crate::online::UNSURE_WORDS) => refused(crate::online::UNSURE_SHARE_WORDS),
        _ => e,
    }
}

/// An item in the Archive's Safe Bin, by batch and number, as the Safe Bin page lists it.
pub(super) struct BinItem {
    pub(super) path: Vec<u8>,
}

pub(super) fn bin_item(cx: &Ctx, batch: &str, n: u32) -> Result<BinItem> {
    let path: Option<Vec<u8>> = cx
        .conn
        .query_row(
            "SELECT path FROM bin_items WHERE batch=?1 AND n=?2 AND state='in_bin'",
            params![batch, n],
            |r| r.get(0),
        )
        .optional()?;
    let Some(path) = path else {
        return Err(refused("That is not in the Safe Bin any more."));
    };
    // The one Safe Bin rule (ruling 2a-I): what the person is shown, never a hidden prefix
    // unless they are the owner; acting on an item is a separate rule.
    if !cx.seen.sees_binned(&path) {
        return Err(not_allowed("That is outside your folders."));
    }
    Ok(BinItem { path })
}

fn resolve_binned(cx: &Ctx, batch: &str, n: u32, names: &[Vec<u8>], need: Need) -> Result<Open> {
    if need != Need::See {
        return Err(refused("The Safe Bin only puts things back."));
    }
    if fsread::plain_name(batch.as_bytes()).is_none() {
        return Err(refused("That is not in the Safe Bin any more."));
    }
    let item = bin_item(cx, batch, n)?;
    // What is inside a binned folder follows the same rule, on its own old path.
    let mut path = item.path.clone();
    for name in names {
        path = crate::paths::join(&path, name);
    }
    if !cx.seen.sees_binned(&path) {
        return Err(not_allowed("That is outside your folders."));
    }
    let (top, dev, _) = archive_top(cx.config)?;
    let inside: Vec<Vec<u8>> = vec![
        SAFE_BIN.to_vec(),
        batch.as_bytes().to_vec(),
        b"items".to_vec(),
        n.to_string().into_bytes(),
    ];
    let mut at = top;
    for name in &inside[..3] {
        at = at.open_folder(name).map_err(read_refusal)?;
    }
    let item_thing = open_one(&at, &inside[3], dev_of(&at)?, false)?;
    let thing = match item_thing {
        Thing::Folder(f) => walk(f, names, false)?,
        file if names.is_empty() => file,
        _ => return Err(refused(NOT_HERE)),
    };
    Ok(Open {
        place: Place::Bin,
        shown: db::lossy(&path),
        path,
        names: names.to_vec(),
        fs_kind: FsKind::Unix,
        writable: false,
        dev,
        key: None,
        thing,
        indexed: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Planning should-fix from 2a: a walk never steps onto another device. /proc is a mount of
    /// its own below "/", as a disk mounted inside the Archive or a drive would be; the walk is
    /// the same for both places.
    #[test]
    fn a_walk_does_not_step_onto_another_device() {
        let top = || fsread::Folder::open_path(std::path::Path::new("/")).unwrap();
        let root_dev = dev_of(&top()).unwrap();
        let proc_dev =
            dev_of(&fsread::Folder::open_path(std::path::Path::new("/proc")).unwrap()).unwrap();
        assert_ne!(root_dev, proc_dev, "the test needs /proc on its own device");
        let e = walk(top(), &[b"proc".to_vec()], false)
            .err()
            .expect("refused");
        assert!(e.to_string().contains("another disk"), "{e}");
        let e = walk(top(), &[b"proc".to_vec(), b"self".to_vec()], false)
            .err()
            .expect("refused");
        assert!(e.to_string().contains("another disk"), "{e}");
        // Nor on a drive that may be made of parts: a mount of its own is no part.
        let e = walk(top(), &[b"proc".to_vec()], true)
            .err()
            .expect("refused");
        assert!(e.to_string().contains("another disk"), "{e}");
    }
}
