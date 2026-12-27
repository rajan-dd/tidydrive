//! One scan, as steps that can stop anywhere and go on: walk, size-group, partial hash,
//! full hash, file groups, folder fingerprints, folder groups. The step and its place are in
//! the runs table and move forward in the same transaction as the results.

pub mod folders;
pub mod groups;
pub mod hash;
pub mod owed;
pub mod part;
pub mod pass;
pub mod plan;
pub mod sets;
pub mod walk;

use crate::config::{Config, RootConfig, ScanConfig};
use crate::db;
use crate::fsread::{ReadError, Tree};
use crate::gate::{Gate, Stopped};
use crate::paths::at_or_below;
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::time::{Duration, Instant};

pub const PHASES: [&str; 7] = [
    "walk",
    "size-group",
    "partial",
    "full",
    "groups",
    "folders",
    "folder-groups",
];

pub struct Scan<'a> {
    pub conn: Connection,
    pub tree: Tree,
    pub gate: &'a Gate,
    pub settings: ScanConfig,
    pub root_id: i64,
    pub run_id: i64,
    pub generation: i64,
    batches_left: Option<u64>,
    bytes_counted: u64,
    last_commit: Instant,
}

/// Ends the program after so many commits. Only for the resume test, and only in a test build.
#[cfg(feature = "testing")]
fn test_abort_after() -> Option<u64> {
    std::env::var("TIDYDRIVE_TEST_ABORT_AFTER_BATCHES")
        .ok()?
        .parse()
        .ok()
}

#[cfg(not(feature = "testing"))]
fn test_abort_after() -> Option<u64> {
    None
}

pub fn root_id(conn: &Connection, config: &Config) -> Result<i64> {
    let path = config.root.path.to_string_lossy();
    // Asked for each row of a large action: written only when it is not there as it should be.
    let known: Option<i64> = conn
        .prepare_cached("SELECT id FROM roots WHERE path=?1 AND name=?2")?
        .query_row(params![path, config.root.name], |r| r.get(0))
        .optional()?;
    if let Some(id) = known {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO roots(path,name) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET name=?2",
        params![path, config.root.name],
    )?;
    Ok(conn.query_row("SELECT id FROM roots WHERE path=?1", [path], |r| r.get(0))?)
}

/// The scan that was cut short, if there is one.
pub fn unfinished(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM runs WHERE state='running' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

/// Records a new whole scan. It does nothing until `run` is called.
pub fn begin(conn: &Connection, config: &Config) -> Result<i64> {
    begin_as(conn, config, "whole")
}

/// `begin`, with why it runs (`runs.kind`).
pub fn begin_as(conn: &Connection, config: &Config, kind: &str) -> Result<i64> {
    let root = root_id(conn, config)?;
    conn.execute(
        "INSERT INTO runs(root_id,started,phase,state,kind) VALUES(?1,?2,'walk','running',?3)",
        params![root, db::now(), kind],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute("UPDATE runs SET generation=id WHERE id=?1", [id])?;
    Ok(id)
}

/// Why a scan of some folders only was not begun; the caller then scans the whole tree.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum NotScoped {
    /// No scan of the whole tree has finished yet.
    NoScanYet,
    /// The newest scan did not finish (failed, or cut short): its rows are of two scans.
    LastScanNotDone,
    /// A folder asked for is the top folder, or is not in the index of the last scan.
    FolderNotInIndex,
    /// The caller wants a whole scan (its scan of some folders did not do).
    WholeAsked,
}

/// Whether a finished scan listed every one of `folders` again: a whole scan did, and a scan of
/// some folders did when each one is at or below a folder it listed.
pub fn listed(conn: &Connection, run_id: i64, folders: &[Vec<u8>]) -> Result<bool> {
    Ok(match scope_of(conn, run_id)? {
        None => true,
        Some(scope) => folders
            .iter()
            .all(|f| scope.iter().any(|s| at_or_below(f, s))),
    })
}

/// The folders of a scan of some folders only, as stored: none for a whole scan.
pub fn scope_of(conn: &Connection, run_id: i64) -> Result<Option<Vec<Vec<u8>>>> {
    let text: Option<String> =
        conn.query_row("SELECT scope FROM runs WHERE id=?1", [run_id], |r| r.get(0))?;
    let Some(text) = text else { return Ok(None) };
    let hexes: Vec<String> = serde_json::from_str(&text)?;
    Ok(Some(
        hexes.iter().map(hex::decode).collect::<Result<_, _>>()?,
    ))
}

/// Records a scan of some folders only (paths below the top, no slash at either end): the
/// walk lists these folders and all below them again, and every other row of the last scan is
/// carried over as it is, unread (`walk::carry`); every later step works on the whole index as
/// in any scan. For a caller that changed nothing outside these folders and needs the index
/// right inside them. It never settles a wish for a whole scan (`reindex::want_scan`).
///
/// Begun only when the index is the work of one finished scan and holds each folder; else
/// `Err(NotScoped)` says why, nothing is written, and the caller begins a whole scan.
pub fn begin_scoped(
    conn: &Connection,
    config: &Config,
    folders: &[Vec<u8>],
) -> Result<std::result::Result<i64, NotScoped>> {
    let root = root_id(conn, config)?;
    let last: Option<(i64, String)> = conn
        .query_row(
            "SELECT generation,state FROM runs WHERE root_id=?1 ORDER BY id DESC LIMIT 1",
            [root],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let done = match last {
        None => return Ok(Err(NotScoped::NoScanYet)),
        Some((generation, state)) if state == "done" => generation,
        Some(_) => return Ok(Err(NotScoped::LastScanNotDone)),
    };
    let mut scope: Vec<Vec<u8>> = Vec::new();
    for folder in folders {
        if folder.is_empty() || walk::scope_dir(conn, root, done, folder)?.is_none() {
            return Ok(Err(NotScoped::FolderNotInIndex));
        }
        // A folder below another one asked for is listed with it.
        if scope.iter().any(|s| at_or_below(folder, s)) {
            continue;
        }
        scope.retain(|s| !at_or_below(s, folder));
        scope.push(folder.clone());
    }
    if scope.is_empty() {
        return Ok(Err(NotScoped::FolderNotInIndex));
    }
    let text = serde_json::to_string(&scope.iter().map(hex::encode).collect::<Vec<_>>())?;
    conn.execute(
        "INSERT INTO runs(root_id,started,phase,state,scope,kind) VALUES(?1,?2,'walk','running',?3,'part')",
        params![root, db::now(), text],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute("UPDATE runs SET generation=id WHERE id=?1", [id])?;
    Ok(Ok(id))
}

/// Runs (or goes on with) a scan to its end. A stop leaves it ready to go on.
pub fn run(conn: Connection, config: &Config, gate: &Gate, run_id: i64) -> Result<()> {
    let (root, generation, root_dev, state): (i64, i64, i64, String) = conn.query_row(
        "SELECT root_id,generation,root_dev,state FROM runs WHERE id=?1",
        [run_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    // A scan that is over is never run again (group 3 panel, safety SHOULD 3): the start's
    // whole scan, queued behind the merges, may have been run to its end by a merge's scan
    // step first; running it again would write a finished scan down as failed.
    if state != "running" {
        return Ok(());
    }
    if scope_of(&conn, run_id)?.is_none() {
        owed::whole_begins(&conn, config, run_id)?;
        if let Err(e) = crate::safe::reindex::settle_doubts(&conn, config, false) {
            tracing::warn!("hidden places written for a rename that was not done: {e:#}");
        }
    }
    let result = prepare(&conn, config, gate, run_id, root, generation, root_dev);
    let tree = match result {
        Ok(tree) => tree,
        Err(e) if e.is::<Stopped>() => return Err(e),
        Err(e) => {
            fail(&conn, run_id, &e.to_string())?;
            return Err(e);
        }
    };
    let mut scan = Scan {
        conn,
        tree,
        gate,
        settings: config.scan.clone(),
        root_id: root,
        run_id,
        generation,
        batches_left: test_abort_after(),
        bytes_counted: gate.bytes_read.load(std::sync::atomic::Ordering::Relaxed),
        last_commit: Instant::now(),
    };
    match scan.all_phases(&config.root) {
        // A settling scan asked for before this one began is now done; never by a scan of some
        // folders only, which read nothing outside them.
        Ok(()) => {
            if scope_of(&scan.conn, run_id)?.is_some() {
                return Ok(());
            }
            crate::safe::reindex::in_one(&scan.conn, || {
                crate::safe::reindex::scan_finished(&scan.conn, run_id)?;
                pass::fresh_later(&scan.conn, generation, scan.settings.fresh_minutes)
            })?;
            crate::index_seen::keep(&scan.conn, config)
        }
        Err(e) => {
            let stopped =
                e.is::<Stopped>() || e.downcast_ref::<ReadError>() == Some(&ReadError::Stopped);
            if stopped {
                return Err(Stopped.into());
            }
            fail(&scan.conn, run_id, &e.to_string())?;
            Err(e)
        }
    }
}

fn fail(conn: &Connection, run_id: i64, message: &str) -> Result<()> {
    conn.execute(
        "UPDATE runs SET state='failed', finished=?2, message=?3 WHERE id=?1",
        params![run_id, db::now(), message],
    )?;
    Ok(())
}

fn prepare(
    conn: &Connection,
    config: &Config,
    gate: &Gate,
    run_id: i64,
    root: i64,
    generation: i64,
    root_dev: i64,
) -> Result<Tree> {
    if root != root_id(conn, config)? {
        bail!("the scan was for another root folder");
    }
    gate.before_stat()?;
    let tree = Tree::open(&config.root.path)
        .map_err(|e| anyhow::anyhow!("cannot open the root folder ({e}); is it mounted?"))?;
    if config.root.require_read_only && !tree.is_read_only()? {
        bail!("the root folder is not on a read-only mount, so the scan will not start");
    }
    crate::mounted::for_scan(conn, config, &tree)?;
    if root_dev == 0 {
        conn.execute(
            "UPDATE runs SET root_dev=?2 WHERE id=?1",
            params![run_id, tree.dev],
        )?;
    } else if root_dev != tree.dev {
        // A restart can give the same file system a new device number. We only ever stay on
        // one file system, so every row of this scan moves to the new number together.
        conn.execute(
            "UPDATE files SET dev=?2 WHERE generation=?1",
            params![generation, tree.dev],
        )?;
        conn.execute(
            "UPDATE runs SET root_dev=?2 WHERE id=?1",
            params![run_id, tree.dev],
        )?;
    }
    Ok(tree)
}

impl Scan<'_> {
    fn all_phases(&mut self, root: &RootConfig) -> Result<()> {
        loop {
            let (phase, cursor): (String, i64) = self.conn.query_row(
                "SELECT phase,cursor FROM runs WHERE id=?1",
                [self.run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            tracing::info!(run = self.run_id, phase, "scan step");
            match phase.as_str() {
                "walk" => walk::walk(self)?,
                "size-group" => hash::queue_partial(self)?,
                "partial" => hash::partial_pass(self, cursor)?,
                "full" => hash::full_pass(self, cursor)?,
                "groups" => groups::file_groups(self)?,
                "folders" => folders::fingerprints(self, cursor)?,
                "folder-groups" => {
                    groups::folder_groups(self, root)?;
                    tracing::info!(run = self.run_id, "scan finished");
                    return Ok(());
                }
                other => bail!("the index names a step this version does not know: {other}"),
            }
        }
    }

    /// True when the results in hand should be written now.
    pub fn batch_due(&self, rows: usize) -> bool {
        rows >= self.settings.batch_rows
            || (rows > 0
                && self.last_commit.elapsed()
                    >= Duration::from_secs_f64(self.settings.batch_seconds))
    }

    /// Writes results and the new place in one transaction.
    pub fn commit(&mut self, write: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
        let now_read = self
            .gate
            .bytes_read
            .load(std::sync::atomic::Ordering::Relaxed);
        let delta = now_read.saturating_sub(self.bytes_counted);
        self.bytes_counted = now_read;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        write(&tx)?;
        tx.execute(
            "UPDATE runs SET bytes_read=bytes_read+?2 WHERE id=?1",
            params![self.run_id, delta as i64],
        )?;
        tx.commit()?;
        self.last_commit = Instant::now();
        if let Some(left) = &mut self.batches_left {
            *left = left.saturating_sub(1);
            if *left == 0 {
                std::process::abort();
            }
        }
        if self.gate.stopping() {
            return Err(Stopped.into());
        }
        Ok(())
    }
}

/// Moves the run to another step, inside the caller's transaction.
pub fn set_phase(conn: &Connection, run_id: i64, phase: &str) -> Result<()> {
    conn.execute(
        "UPDATE runs SET phase=?2, cursor=0 WHERE id=?1",
        params![run_id, phase],
    )?;
    Ok(())
}
