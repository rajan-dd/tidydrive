//! USB drives, through the helper on the host: the list, Allow changes / Read-only / Eject, and
//! a scan of one drive against the Archive's index. Copy to Archive is in drive_copy.rs. Nothing
//! here writes to a drive, and a scan writes nothing to the Archive either.

use crate::config::Config;
use crate::db;
use crate::drive_match::{Archive, Decided, HowDecided, quick_print};
use crate::gate::{Gate, Stopped};
use crate::proved::Watch;
use crate::safe::disk::{self, Folder, Kind, Stat};
use crate::safe::verify::split;
use crate::safe::{Refusal, Who, lossy, refuse};
use crate::scan::walk::SAFE_BIN;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub mod bin;
mod browse;
pub mod change;
mod helper;
mod ident;
pub(crate) mod scan;

pub(crate) use browse::ArchivePaths;
pub use browse::browse;
pub use helper::{
    Away, ask, busy_on, busy_on_now, call, copy_by_id, drive_name, find_part, forget_list,
    forget_now, fresh_list, fresh_list_to_look, has_volume_rows, last_copy, last_copy_by, list,
    listed_part, shown_name,
};
pub(crate) use helper::{HIDDEN_FILES, folder_name};
pub use helper::{Secret, part_to_unlock, unlock};
pub(crate) use ident::{
    Kept, may_miss, miss_at_end, missed, number_in, open_now, other_parts, others_words, parts_on,
    past_words, plan_words, the_part,
};
pub use ident::{TWINS, WHICH_DRIVE, number_alone, part_key, rekey};
pub(crate) mod mark;
pub use mark::NOT_SURE;
pub(crate) use scan::{list_into, list_share_into};
pub use scan::{new_scan, run_scan, stop, unfinished};

/// Space the Archive keeps free, as for any other copy.
pub(crate) const KEEP_FREE: i64 = 1 << 30;
/// How long finished scans and copies of a drive that is gone are kept.
const KEEP_DAYS: i64 = 30;
/// Folders that Windows and Mac keep for themselves at the top of a drive.
const SYSTEM: [&[u8]; 8] = [
    b"System Volume Information",
    b"$RECYCLE.BIN",
    b"$Recycle.Bin",
    b".Trashes",
    b".Spotlight-V100",
    b".fseventsd",
    b".TemporaryItems",
    b"lost+found",
];
/// Our own files in the middle of being made; Archive scans pass them by.
pub(crate) const PART: &[u8] = crate::scan::walk::PART_FILE;

/// Whether a walk of a drive passes this name by: the system folders at the drive's top. One
/// rule for the list a scan or copy makes and the count of a choice (design review 2b #4).
pub(crate) fn passed_by(rel: &[u8], name: &[u8]) -> bool {
    // The drive's own Safe Bin at its top too (T8, brief 18 c): what waits there is not on the
    // drive for a scan, a copy or a count.
    share_passed_by(rel, name) || (rel.is_empty() && name == SAFE_BIN)
}

/// `passed_by` for a Windows share: the system folders only. A Safe Bin at a share's top is not
/// TidyDrive's to pass by there: its files are listed as kept names and named in the list of
/// what was not copied, never left out in silence (group 4 panel, safety S1).
pub(crate) fn share_passed_by(rel: &[u8], name: &[u8]) -> bool {
    rel.is_empty() && SYSTEM.contains(&name)
}

/// Whether a drive path holds a name the Archive keeps for TidyDrive itself: a part-file, the
/// Safe Bin or `.zfs`. Such a file is never copied in: Archive scans would pass it by, and a
/// part-file's name could be taken for one of our own. In any letter case, as the places match
/// them (`places::ours`, ruling I): on a share that ignores case ".TidyDrive-SafeBin" is the
/// Safe Bin itself (safety review 2b #4).
pub(crate) fn reserved(rel: &[u8]) -> bool {
    rel.split(|b| *b == b'/')
        .any(|n| n.starts_with(PART) || crate::places::ours(n))
}

pub const TABLES: &str = "
CREATE TABLE IF NOT EXISTS drive_scans(
  id INTEGER PRIMARY KEY AUTOINCREMENT, drive TEXT NOT NULL, part TEXT NOT NULL, label TEXT NOT NULL,
  path TEXT NOT NULL, who TEXT NOT NULL, state TEXT NOT NULL, step TEXT NOT NULL DEFAULT '',
  created INTEGER NOT NULL, finished INTEGER,
  files INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0,
  done_files INTEGER NOT NULL DEFAULT 0, done_bytes INTEGER NOT NULL DEFAULT 0,
  new_files INTEGER NOT NULL DEFAULT 0, new_bytes INTEGER NOT NULL DEFAULT 0,
  have_files INTEGER NOT NULL DEFAULT 0, have_bytes INTEGER NOT NULL DEFAULT 0,
  empty_files INTEGER NOT NULL DEFAULT 0, unread INTEGER NOT NULL DEFAULT 0,
  message TEXT NOT NULL DEFAULT '', by_size INTEGER NOT NULL DEFAULT 0,
  by_quick INTEGER NOT NULL DEFAULT 0, by_full INTEGER NOT NULL DEFAULT 0,
  who_key TEXT NOT NULL DEFAULT '');
-- incomplete (added in db.rs): why files may not have shown; NULL: a version that did not ask.
CREATE INDEX IF NOT EXISTS drive_scans_drive ON drive_scans(drive, id);
CREATE TABLE IF NOT EXISTS drive_files(
  scan INTEGER NOT NULL, n INTEGER NOT NULL, rel BLOB NOT NULL, size INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL, hash BLOB, archive BLOB, state TEXT NOT NULL,
  ctime_ns INTEGER, ino INTEGER,
  PRIMARY KEY(scan, n)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS drive_copies(
  id INTEGER PRIMARY KEY AUTOINCREMENT, scan INTEGER NOT NULL, drive TEXT NOT NULL, part TEXT NOT NULL,
  label TEXT NOT NULL, path TEXT NOT NULL, who TEXT NOT NULL, state TEXT NOT NULL,
  target BLOB NOT NULL, created INTEGER NOT NULL, started INTEGER, finished INTEGER,
  files INTEGER NOT NULL, bytes INTEGER NOT NULL, done_files INTEGER NOT NULL DEFAULT 0,
  done_bytes INTEGER NOT NULL DEFAULT 0, copied INTEGER NOT NULL DEFAULT 0,
  skipped INTEGER NOT NULL DEFAULT 0, failed INTEGER NOT NULL DEFAULT 0,
  message TEXT NOT NULL DEFAULT '', step TEXT NOT NULL DEFAULT '',
  copied_bytes INTEGER NOT NULL DEFAULT 0, own_scan INTEGER, by_size INTEGER NOT NULL DEFAULT 0,
  by_quick INTEGER NOT NULL DEFAULT 0, by_full INTEGER NOT NULL DEFAULT 0,
  part_name BLOB, part_dev INTEGER, part_ino INTEGER, who_key TEXT NOT NULL DEFAULT '',
  picked INTEGER NOT NULL DEFAULT 0, pick TEXT, target_dir INTEGER, target_new TEXT,
  part_dir BLOB, lists_kept INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS drive_copy_folders(
  copy INTEGER NOT NULL, path BLOB NOT NULL, dev INTEGER, ino INTEGER,
  PRIMARY KEY(copy, path)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS drive_copy_links(
  copy INTEGER NOT NULL, n INTEGER NOT NULL, path BLOB NOT NULL, named BLOB, dev INTEGER, ino INTEGER,
  state TEXT NOT NULL, why TEXT, at INTEGER NOT NULL, job INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(copy, n)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS drive_changed(
  drive TEXT NOT NULL, dir BLOB NOT NULL, at INTEGER NOT NULL,
  PRIMARY KEY(drive, dir)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS drive_copy_made(
  copy INTEGER NOT NULL, n INTEGER NOT NULL, path BLOB NOT NULL, dev INTEGER NOT NULL,
  ino INTEGER NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL, ctime_ns INTEGER NOT NULL,
  hash BLOB NOT NULL, PRIMARY KEY(copy, n)) WITHOUT ROWID;
";

/// Said by the places, Scan and Copy to Archive alike when a drive's mount folder is a link:
/// it is not followed (the words of `places::LINK`; ruling Q(d), design review 2b #9).
pub const MOUNT_LINK: &str =
    "The drive's folder is a shortcut (link). TidyDrive does not follow links.";

pub(crate) fn under(root: &Path, path: &str) -> bool {
    let p = Path::new(path);
    p.is_absolute()
        && p.starts_with(root)
        && p != root
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn state_of(conn: &Connection, table: &str, id: i64) -> Result<String> {
    Ok(conn.query_row(
        &format!("SELECT state FROM {table} WHERE id=?1"),
        [id],
        |r| r.get(0),
    )?)
}

pub(crate) fn stopping(conn: &Connection, table: &str, id: i64, gate: &Gate) -> Result<bool> {
    if gate.stopping() {
        return Err(Stopped.into());
    }
    Ok(state_of(conn, table, id)? == "stopping")
}

/// A drive's path is not one name inside the place for drives.
pub const NOT_IN_PLACE: &str = "That drive is not open in TidyDrive's place for drives.";
/// The drive's folder cannot be opened.
pub const DRIVE_GONE: &str = "The drive cannot be opened. Was it unplugged?";
/// The drive's folder is an empty mount folder: on the device of the place for drives.
pub const NOTHING_MOUNTED: &str =
    "The drive's folder holds no drive: nothing is mounted there. Was it unplugged?";
/// The drive's folder is on the Archive's device.
pub const ON_ARCHIVE_DISK: &str = "The drive's folder is on the Archive's own disk.";

/// The one name of a drive's mount folder inside the place for drives, from the helper's path:
/// exactly one plain name below `drives.root`, nothing deeper, no `..`.
pub fn mount_name(config: &Config, path: &str) -> Result<String> {
    if !under(&config.drives.root, path) {
        return refuse(NOT_IN_PLACE);
    }
    let rest = Path::new(path)
        .strip_prefix(&config.drives.root)
        .map_err(|_| Refusal::new(NOT_IN_PLACE))?;
    let mut parts = rest.components();
    match (parts.next(), parts.next()) {
        (Some(std::path::Component::Normal(name)), None) => Ok(name.to_string_lossy().into_owned()),
        _ => refuse(NOT_IN_PLACE),
    }
}

/// THE opening of a drive's top, for the places, Scan and Copy to Archive alike (design review
/// F3). The place for drives is opened once, then the drive's one folder name without following
/// a link; it must be a mount of its own: not on the device of the place for drives (an empty
/// mount folder means the drive is gone, and reading it would call the drive "all in the
/// Archive", 06-tests rule 5) and not on the Archive's device. A mount folder that is a link
/// is refused with `MOUNT_LINK`.
pub fn open_top(
    config: &Config,
    path: &str,
) -> Result<(crate::fsread::Folder, crate::fsread::Facts)> {
    use crate::fsread;
    let name = mount_name(config, path)?;
    let gone = || anyhow::Error::new(Refusal::new(DRIVE_GONE));
    let drives_top = fsread::Folder::open_path(&config.drives.root).map_err(|_| gone())?;
    match drives_top.stat(name.as_bytes()) {
        Ok(f) if f.kind == fsread::Kind::Symlink => return refuse(MOUNT_LINK),
        Ok(f) if f.kind == fsread::Kind::Folder => {}
        _ => return Err(gone()),
    }
    let top = drives_top
        .open_folder(name.as_bytes())
        .map_err(|_| gone())?;
    let facts = top.facts().map_err(|_| gone())?;
    let fake = fake_mount(&config.drives.root.join(&name).to_string_lossy());
    if !fake && facts.dev == drives_top.facts().map_err(|_| gone())?.dev {
        return refuse(NOTHING_MOUNTED);
    }
    let archive = fsread::Folder::open_path(&config.root.path)
        .and_then(|f| f.facts())
        .map(|f| f.dev)
        .ok();
    if !fake && archive == Some(facts.dev) {
        return refuse(ON_ARCHIVE_DISK);
    }
    Ok((top, facts))
}

/// A drive's top as a folder Scan and Copy to Archive read files with: the checks of
/// `open_top`, then the same one name opened again (never through a link), which must be the
/// very folder the checks saw.
pub(crate) fn open_drive(config: &Config, path: &str) -> Result<Folder> {
    let (_, seen) = open_top(config, path)?;
    let gone = || anyhow::Error::new(Refusal::new(DRIVE_GONE));
    let name = mount_name(config, path)?;
    let top = Folder::open_path(&config.drives.root).map_err(|_| gone())?;
    let at = top.open(name.as_bytes()).map_err(|_| gone())?;
    let st = at.stat_self().map_err(|_| gone())?;
    if (st.dev, st.ino) != (seen.dev, seen.ino) {
        return Err(gone());
    }
    Ok(at)
}

/// A test build may be told that folders are mounts of their own (TIDYDRIVE_FAKE_MOUNT, several
/// separated by "|"), as the test drives and shares are plain folders on the same disk as the
/// place for drives.
pub(crate) fn fake_mount(path: &str) -> bool {
    #[cfg(feature = "testing")]
    if std::env::var("TIDYDRIVE_FAKE_MOUNT").is_ok_and(|p| p.split('|').any(|p| p == path)) {
        return true;
    }
    let _ = path;
    false
}

/// BLAKE3 of an open file, checking for a stop every few megabytes.
pub(crate) fn hash_fd(fd: &OwnedFd, gate: &Gate) -> Result<Vec<u8>> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut at: u64 = 0;
    loop {
        if gate.stopping() {
            return Err(Stopped.into());
        }
        let got = match rustix::io::pread(fd, &mut buf, at) {
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(anyhow!("cannot read: {e}")),
        };
        if got == 0 {
            break;
        }
        hasher.update(&buf[..got]);
        at += got as u64;
    }
    Ok(hasher.finalize().as_bytes().to_vec())
}

pub(crate) fn open_rel(base: &Folder, rel: &[u8]) -> Result<(Folder, Vec<u8>), rustix::io::Errno> {
    let (above, name) = split(rel);
    Ok((base.open_names(&above)?, name))
}

pub(crate) fn split_all(rel: &[u8]) -> Vec<Vec<u8>> {
    rel.split(|b| *b == b'/')
        .filter(|n| !n.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

/// The space TidyDrive may still write in the Archive. A test build may pretend it is less
/// (TIDYDRIVE_FAKE_FREE, in bytes), to try a nearly full Archive.
pub(crate) fn free_space(dir: &Folder) -> Result<i64> {
    #[cfg(feature = "testing")]
    if let Some(n) = std::env::var("TIDYDRIVE_FAKE_FREE")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
    {
        return Ok(n);
    }
    disk::free_bytes(dir).map_err(|e| anyhow!("cannot see the free space: {e}"))
}

/// Whether TidyDrive changed anything on the drive since a scan of it began: that scan then says
/// nothing of the drive as a whole any more (ruling CL 3; the pages ask for a new scan).
pub(crate) fn changed_since(conn: &Connection, key: &str, created: i64) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM drive_changed WHERE drive=?1 AND at>=?2)")?
        .query_row(params![key, created], |r| r.get(0))
}

/// A TidyDrive change on a drive wrote into or took from the folder `dir` (brief 18 m): the
/// words "in the Archive" and "new" of the drive's last scan are no longer given at or below it
/// until a scan of the drive that starts after now has finished (`places::list`).
pub fn note_changed(conn: &Connection, place: &crate::places::Place, dir: &[u8]) -> Result<()> {
    let Some(key) = place.key() else {
        return Ok(());
    };
    conn.execute(
        "INSERT INTO drive_changed(drive,dir,at) VALUES(?1,?2,?3)
         ON CONFLICT(drive,dir) DO UPDATE SET at=max(at,?3)",
        params![key, dir, db::now()],
    )?;
    Ok(())
}
