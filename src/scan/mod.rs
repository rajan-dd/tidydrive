//! One scan, as steps that can stop anywhere and go on: walk, size-group, partial hash,
//! full hash, file groups, folder fingerprints, folder groups. The step and its place are in
//! the runs table and move forward in the same transaction as the results.

pub mod folders;
pub mod groups;
pub mod hash;
pub mod plan;
pub mod sets;
pub mod walk;

use crate::config::{Config, RootConfig, ScanConfig};
use crate::db;
use crate::fsread::{ReadError, Tree};
use crate::gate::{Gate, Stopped};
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

/// Records a new scan. It does nothing until `run` is called.
pub fn begin(conn: &Connection, config: &Config) -> Result<i64> {
    let root = root_id(conn, config)?;
    conn.execute(
        "INSERT INTO runs(root_id,started,phase,state) VALUES(?1,?2,'walk','running')",
        params![root, db::now()],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute("UPDATE runs SET generation=id WHERE id=?1", [id])?;
    Ok(id)
}

/// Runs (or goes on with) a scan to its end. A stop leaves it ready to go on.
pub fn run(conn: Connection, config: &Config, gate: &Gate, run_id: i64) -> Result<()> {
    let (root, generation, root_dev): (i64, i64, i64) = conn.query_row(
        "SELECT root_id,generation,root_dev FROM runs WHERE id=?1",
        [run_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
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
        // A settling scan asked for before this one began is now done.
        Ok(()) => crate::safe::reindex::scan_finished(&scan.conn, run_id),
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
