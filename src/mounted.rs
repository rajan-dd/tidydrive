//! Whether the Archive is really there. When its disk is not mounted, the folder it is mounted
//! on is often still there, and empty: whatever is written then lands on the system disk, reads
//! "in the Archive", and is hidden once the disk is back. So everything that opens the Archive
//! to change it (`Engine::root`) and every scan asks here first.
//!
//! The root folder is the Archive when one of these is so, asked in this order:
//! - It is the very folder (device and inode) last seen to be the Archive. A folder below a mount
//!   is never that one, so what was renamed, deleted or emptied since is no matter.
//! - Its inode is that one and only the device number is new (ZFS gives a new one after a
//!   restart), and one name the index knows at the top is there, or the Safe Bin is.
//! - At least half of the top folders the index knows are there. One is not enough: an older
//!   program may have made a few of them again in the empty folder ("Drives"). So where there are
//!   only one or two, those inside them are asked too, and so on down.
//!
//! An index that knows nothing at the top (a new one, an empty Archive) passes too. The way on
//! for an owner who put another disk in place is a command: `tidydrive this-is-the-archive`.

use crate::config::Config;
use crate::db;
use crate::safe::disk::Folder;
use crate::safe::verify;
use crate::safe::{Engine, Refusal};
use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};
use rustix::io::Errno;
use std::process::ExitCode;
use std::thread::ThreadId;

/// Said to whoever asked for something; it names nothing, as family members read it too.
pub const NOT_MOUNTED: &str = "The Archive does not look mounted. Check its disk, then try again.";

/// Said by a scan and in the log, with the way on. It names nothing either.
pub const NOT_MOUNTED_SCAN: &str = "The Archive does not look mounted: too little of what the index knows at its top is there. Check its disk, then scan again. If you replaced the disk or everything in it yourself, run this on the server first: tidydrive this-is-the-archive";

/// Said when a scan finds no file at all: the command does not help there.
pub const NOTHING_THERE: &str = "The Archive does not look mounted: there is nothing in it, and the index knows files. Check its disk, then scan again. If it is right that it is empty, put one file in it first.";

/// Said while the disk is back and what a stop left half done is finished first.
const NOT_YET: &str = "The Archive's disk is back, and TidyDrive finishes first what a stop left half done. Try again in a moment.";

/// Said when that failed. The reason can name files, and family members read this too, so it is in
/// the log only.
const NOT_BEGUN: &str = "The Archive is there, but TidyDrive could not finish what a stop left half done, so nothing is changed in it. It tries again by itself. The reason is in the program's log.";

/// The setting that holds the device and inode of the Archive's root folder, as last seen.
const SEEN: &str = "archive_seen";

fn words((dev, ino): (i64, i64)) -> String {
    format!("{dev} {ino}")
}

/// Writes down that the root folder `is` (device, inode) is the Archive.
pub fn seen(conn: &Connection, is: (i64, i64)) -> Result<()> {
    if db::setting(conn, SEEN)?.as_deref() != Some(&words(is)) {
        db::set_setting(conn, SEEN, &words(is))?;
    }
    Ok(())
}

/// What a look at the root folder says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Looks {
    /// It is the Archive the index knows.
    Known,
    /// The index knows nothing at the top.
    New,
    NotMounted,
}

/// With fewer top folders than this, half of them says too little.
const FEW: usize = 3;

/// A name at the top or below it: its id, its path, and whether the last whole scan or anything
/// later saw it there.
type Name = (i64, Vec<Vec<u8>>, bool);

/// The folders the index knows right in the folder `id` at `path`; the files when `files`.
fn known_in(
    conn: &Connection,
    root_id: i64,
    (id, path): (i64, &[Vec<u8>]),
    files: bool,
) -> Result<Vec<Name>> {
    let table = match files {
        false => {
            "SELECT id,name,generation>=(SELECT n FROM g) FROM dirs WHERE root_id=?1 AND parent_id=?2"
        }
        // So many say enough; the live ones first, as thousands can be gone.
        true => {
            "SELECT id,name,generation>=(SELECT n FROM g) AND status<>'gone' FROM files WHERE dir_id=?2 ORDER BY 3 DESC LIMIT 1000"
        }
    };
    let mut stmt = conn.prepare_cached(&format!(
        "WITH g(n) AS (SELECT max(coalesce(max(generation),1),1) FROM runs WHERE state='done' AND root_id=?1) {table}"
    ))?;
    let mut rows = stmt.query(params![root_id, id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let name: Vec<u8> = row.get(1)?;
        // (A row that stepped aside for another has a name no disk can hold.)
        if crate::fsread::plain_name(&name).is_some() {
            out.push((row.get(0)?, [path, &[name]].concat(), row.get(2)?));
        }
    }
    Ok(out)
}

/// Whether the root folder `is` (device, inode) is the Archive the index knows. `has` looks for
/// one path in it.
pub fn looks_mounted(
    conn: &Connection,
    root_id: i64,
    is: (i64, i64),
    has: impl Fn(&[Vec<u8>]) -> bool,
) -> Result<Looks> {
    let last = db::setting(conn, SEEN)?;
    if last.as_deref() == Some(&words(is)) {
        return Ok(Looks::Known);
    }
    let top: Option<i64> = conn
        .prepare_cached("SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0")?
        .query_row([root_id], |r| r.get(0))
        .optional()?;
    let Some(top) = top else {
        return Ok(Looks::New);
    };
    let folders = known_in(conn, root_id, (top, &[]), false)?;
    let files = known_in(conn, root_id, (top, &[]), true)?;
    if !folders.iter().chain(&files).any(|n| n.2) {
        return Ok(Looks::New);
    }
    let top_names = || folders.iter().chain(&files);
    let same_inode = last.is_some_and(|l| l.split(' ').nth(1) == Some(&is.1.to_string()));
    let bin = [crate::safe::BIN.to_vec()];
    let known = (same_inode && (has(&bin) || top_names().any(|n| has(&n.1))))
        // Also by folders that are gone in the index: an older program may have scanned the
        // empty folder.
        || (there(&folders, &has) >= FEW && half_there(&folders, &has))
        || known_down(conn, root_id, (folders, files), &has)?;
    if !known {
        return Ok(Looks::NotMounted);
    }
    // Only a help for the next time.
    let _ = seen(conn, is);
    Ok(Looks::Known)
}

/// `looks_mounted` for the open root folder.
fn looks_in(conn: &Connection, config: &Config, root: &Folder, is: (i64, i64)) -> Result<Looks> {
    let root_id = crate::scan::root_id(conn, config)?;
    let has = |path: &[Vec<u8>]| match verify::find(root, &path.join(&b'/')) {
        Err(e) => !matches!(e, Errno::NOENT | Errno::NOTDIR | Errno::LOOP),
        Ok(_) => true,
    };
    looks_mounted(conn, root_id, is, has)
}

/// Whether the Archive is there now, for who has no engine at hand and only reads.
pub fn is_there(conn: &Connection, config: &Config) -> bool {
    let look = || -> Result<Looks> {
        let root = Folder::open_path(&config.root.path).map_err(|e| anyhow!("{e}"))?;
        let st = root.stat_self().map_err(|e| anyhow!("{e}"))?;
        looks_in(conn, config, &root, (st.dev, st.ino))
    };
    look().is_ok_and(|looks| looks != Looks::NotMounted)
}

fn there(names: &[Name], has: impl Fn(&[Vec<u8>]) -> bool) -> usize {
    names.iter().filter(|n| has(&n.1)).count()
}

fn half_there(names: &[Name], has: impl Fn(&[Vec<u8>]) -> bool) -> bool {
    there(names, has) * 2 >= names.len()
}

/// Whether at least half of the live folders are there; of the files where there is no folder.
/// Where the folders are few, also at least half of those inside them, and so on down.
fn known_down(
    conn: &Connection,
    root_id: i64,
    (mut folders, mut files): (Vec<Name>, Vec<Name>),
    has: impl Fn(&[Vec<u8>]) -> bool,
) -> Result<bool> {
    loop {
        folders.retain(|n| n.2);
        files.retain(|n| n.2);
        if folders.is_empty() {
            return Ok(half_there(&files, &has));
        }
        if !half_there(&folders, &has) {
            return Ok(false);
        }
        if folders.len() >= FEW {
            return Ok(true);
        }
        let above = std::mem::take(&mut folders);
        files.clear();
        for (id, path, _) in &above {
            folders.extend(known_in(conn, root_id, (*id, path), false)?);
            files.extend(known_in(conn, root_id, (*id, path), true)?);
        }
    }
}

/// `tidydrive this-is-the-archive`, for the owner who put another disk in place: says what the
/// root folder holds and, with "yes", writes down that it is the Archive. A program that runs
/// sees it at its next look.
pub fn this_is_the_archive(config: &Config, args: &[String]) -> Result<ExitCode> {
    let yes = match args {
        [] => false,
        [word] if word == "yes" => true,
        _ => bail!("Usage: tidydrive this-is-the-archive [yes] [--config FILE]"),
    };
    let path = config.root.path.display();
    let root = Folder::open_path(&config.root.path)
        .map_err(|e| anyhow!("cannot open the root folder {path}: {e}"))?;
    let mut names = root
        .names()
        .map_err(|e| anyhow!("cannot read the root folder {path}: {e}"))?;
    names.retain(|n| n != crate::safe::BIN);
    if names.is_empty() {
        println!(
            "REFUSED: {path} is empty, as it is when its disk is not mounted. If it is right, put a file in it first."
        );
        return Ok(ExitCode::from(3));
    }
    println!(
        "{path} holds {}:",
        crate::safe::count(names.len() as i64, "thing", "things")
    );
    for name in names.iter().take(10) {
        println!("  {}", String::from_utf8_lossy(name).escape_default());
    }
    if names.len() > 10 {
        println!("  and more");
    }
    if !yes {
        println!(
            "Nothing was changed. If this is the Archive, and not the folder below a disk that is not mounted, run: tidydrive this-is-the-archive yes"
        );
        return Ok(ExitCode::SUCCESS);
    }
    let st = root
        .stat_self()
        .map_err(|e| anyhow!("cannot look at the root folder: {e}"))?;
    seen(&db::open(&config.db_path())?, (st.dev, st.ino))?;
    println!(
        "Written down: this is the Archive. Scan it now: what is not in it any more will then read as gone in the index."
    );
    Ok(ExitCode::SUCCESS)
}

/// Whether what a start does first (`Engine::recover`, the jobs that were cut) was done.
#[derive(Default)]
pub(crate) enum Begun {
    #[default]
    Yes,
    /// The Archive was not there at the start. Holds the file jobs that were cut, and whether it
    /// is there now but what a start does first failed.
    Waits(Vec<i64>, bool),
    /// It is there now and this thread does it; every other one is refused till it is done.
    /// Holds the file jobs that run now and were not cut.
    Now(ThreadId, Vec<i64>),
}

impl Engine {
    /// The Archive's root folder, only when it is the Archive (`Engine::root`).
    pub(crate) fn mounted(&self, root: Folder) -> Result<Folder> {
        match &*self.begun.lock().unwrap_or_else(|e| e.into_inner()) {
            Begun::Waits(_, false) => return Err(Refusal::new(NOT_MOUNTED).into()),
            Begun::Waits(_, true) => return Err(Refusal::new(NOT_BEGUN).into()),
            Begun::Now(by, _) if *by != std::thread::current().id() => {
                return Err(Refusal::new(NOT_YET).into());
            }
            _ => {}
        }
        match self.is_archive(&root)? {
            true => Ok(root),
            false => Err(Refusal::new(NOT_MOUNTED).into()),
        }
    }

    /// Asked very often: one look at the open folder, unless it is another one than last time.
    fn is_archive(&self, root: &Folder) -> Result<bool> {
        let st = root
            .stat_self()
            .map_err(|e| anyhow!("cannot look at the root folder: {e}"))?;
        let is = (st.dev, st.ino);
        let mut was = self.archive.lock().unwrap_or_else(|e| e.into_inner());
        if *was == Some(is) {
            return Ok(true);
        }
        let look = || -> Result<Looks> {
            let path = self.config.db_path();
            if !path.exists() {
                return Ok(Looks::New);
            }
            let conn = db::open(&path)?;
            // The caller may be in the middle of a write of its own: never waited for.
            conn.busy_timeout(std::time::Duration::ZERO)?;
            looks_in(&conn, &self.config, root, is)
        };
        let looks = look().unwrap_or_else(|e| {
            // A damaged index knows nothing: Put back works without it.
            tracing::warn!(problem = %format!("{e:#}"), "the index could not say whether the Archive is mounted");
            Looks::New
        });
        match looks {
            Looks::Known => {
                *was = Some(is);
                *self.not_archive.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Looks::New => {}
            // Said once for this folder, as it is asked every few seconds while it waits.
            Looks::NotMounted
                if *self.not_archive.lock().unwrap_or_else(|e| e.into_inner()) == Some(is) => {}
            Looks::NotMounted => {
                *self.not_archive.lock().unwrap_or_else(|e| e.into_inner()) = Some(is);
                tracing::error!("{NOT_MOUNTED_SCAN}");
            }
        }
        Ok(looks != Looks::NotMounted)
    }

    fn archive_now(&self) -> Result<bool> {
        let root = Folder::open_path(&self.config.root.path)
            .map_err(|e| anyhow!("cannot open the root folder: {e}"))?;
        self.is_archive(&root)
    }

    /// At a start, before anything else: false when the Archive is not there. What a stop left
    /// half done, and the jobs it cut, then wait until it is (`begin_late`).
    pub fn begins(&self) -> Result<bool> {
        if self.archive_now()? {
            // What a start without it wrote on the jobs is not so any more.
            if self.config.db_path().exists() {
                db::open(&self.config.db_path())?.execute(
                    "UPDATE file_jobs SET message='' WHERE message IN (?1,?2)",
                    [WAITS, NOT_BEGUN],
                )?;
            }
            return Ok(true);
        }
        let conn = db::open(&self.config.db_path())?;
        let cut = crate::safe::ops::unfinished(&conn)?;
        for id in &cut {
            conn.execute(
                "UPDATE file_jobs SET message=?2 WHERE id=?1 AND state IN ('waiting','running') AND message=''",
                params![id, WAITS],
            )?;
        }
        *self.begun.lock().unwrap_or_else(|e| e.into_inner()) = Begun::Waits(cut, false);
        Ok(false)
    }

    /// Whether the start still waits for the Archive.
    pub fn waits_for_archive(&self) -> bool {
        !matches!(
            *self.begun.lock().unwrap_or_else(|e| e.into_inner()),
            Begun::Yes
        )
    }

    /// Whether the Archive is there, and what a start does first failed (`begin_late`).
    pub fn could_not_begin(&self) -> bool {
        matches!(
            *self.begun.lock().unwrap_or_else(|e| e.into_inner()),
            Begun::Waits(_, true)
        )
    }

    /// Whether file job `id` began after a start that waited for the Archive: it was not cut.
    pub(crate) fn runs_now(&self, id: i64) -> bool {
        matches!(&*self.begun.lock().unwrap_or_else(|e| e.into_inner()),
            Begun::Now(_, live) if live.contains(&id))
    }

    /// The Archive is there after all: `first` does what a start does first, on this thread,
    /// while every other one is still refused. False when it is not there yet.
    pub(crate) fn begin_late(
        &self,
        conn: &Connection,
        first: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        let set = |to| *self.begun.lock().unwrap_or_else(|e| e.into_inner()) = to;
        let (cut, failed) = match &*self.begun.lock().unwrap_or_else(|e| e.into_inner()) {
            Begun::Waits(cut, failed) => (cut.clone(), *failed),
            _ => return Ok(false),
        };
        let jobs_say = |words: &str| -> Result<()> {
            for id in &cut {
                conn.execute(
                    "UPDATE file_jobs SET message=?2 WHERE id=?1 AND message IN (?3,?4)",
                    params![id, words, WAITS, NOT_BEGUN],
                )?;
            }
            Ok(())
        };
        if !self.archive_now()? {
            if failed {
                // Away again after a try that failed.
                set(Begun::Waits(cut.clone(), false));
                jobs_say(WAITS)?;
            }
            return Ok(false);
        }
        let mut live = crate::safe::ops::unfinished(conn)?;
        live.retain(|id| !cut.contains(id));
        set(Begun::Now(std::thread::current().id(), live));
        let out = first();
        match out {
            Ok(()) => set(Begun::Yes),
            Err(_) => set(Begun::Waits(cut.clone(), true)),
        }
        // Only words: what was done stays done, and goes on.
        if let Err(e) = jobs_say(if out.is_ok() { "" } else { NOT_BEGUN }) {
            tracing::warn!(problem = %format!("{e:#}"), "the words on the jobs that waited were not changed");
        }
        out.map(|()| true)
    }
}

/// On a job that was cut by a stop and waits for the Archive.
const WAITS: &str = "The Archive does not look mounted. This goes on by itself once it is there.";

/// The check of a scan, with the tree it holds open.
pub fn for_scan(conn: &Connection, config: &Config, tree: &crate::fsread::Tree) -> Result<()> {
    use crate::fsread::ReadError;
    let has = |path: &[Vec<u8>]| {
        let (name, above) = path.split_last().expect("a name");
        let at = tree.folder(above).and_then(|f| f.stat(name));
        at.err() != Some(ReadError::Moved)
    };
    let root_id = crate::scan::root_id(conn, config)?;
    match looks_mounted(conn, root_id, tree_is(tree)?, has)? {
        Looks::NotMounted => Err(anyhow!("{NOT_MOUNTED_SCAN}")),
        _ => Ok(()),
    }
}

/// The device and inode of the root folder a scan holds open.
pub fn tree_is(tree: &crate::fsread::Tree) -> Result<(i64, i64)> {
    let facts = tree
        .folder(&[])
        .and_then(|f| f.facts())
        .map_err(|e| anyhow!("cannot read the root folder ({e})"))?;
    Ok((facts.dev, facts.ino))
}
