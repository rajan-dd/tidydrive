//! One background worker, so only one thing ever reads the disks at a time.

use crate::config::Config;
use crate::gate::{Gate, Stopped};
use crate::safe::Engine;
use crate::{db, export, scan};
use anyhow::Result;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

pub enum Job {
    Scan(i64),
    Export(i64),
    /// A copy into a Main folder, or a merge: see safe::copy. Its turn goes to the next one
    /// in the queue of copies and merges.
    Copy(i64),
    /// A scan of a USB drive against the Archive: see drives.
    DriveScan(i64),
    /// Copy to Archive from a USB drive.
    DriveCopy(i64),
    /// A file job: copy, a move between places, a big delete or move, upload (safe::ops).
    Files(i64),
}

pub struct Worker {
    sender: Mutex<Sender<Job>>,
}

impl Worker {
    /// Starts the worker and goes on with a scan that was cut short.
    pub fn start(
        config: Arc<Config>,
        gate: Arc<Gate>,
        engine: Arc<Engine>,
    ) -> Result<(Worker, std::thread::JoinHandle<()>)> {
        let conn = db::open(&config.db_path())?;
        conn.execute(
            "UPDATE export_jobs SET state='failed', finished=?1,
               message='The program restarted. Please export again.' WHERE state IN ('waiting','running')",
            [db::now()],
        )?;
        let (sender, receiver) = channel();
        if let Some(run) = scan::unfinished(&conn)? {
            tracing::info!(run, "going on with the scan that was cut short");
            sender.send(Job::Scan(run))?;
        }
        for job in crate::safe::copy::unfinished(&conn)? {
            tracing::info!(
                job,
                "going on with the copies and merges that were not over"
            );
            sender.send(Job::Copy(job))?;
        }
        // A part-file left by a copy that was cut, stopped or failed goes first (it is ours,
        // checked by name, device and inode); a copy that goes on would clean its own anyway.
        if let Err(e) = crate::drive_copy::clean_left_parts(&conn, &engine) {
            tracing::warn!("the part-files of copies were not looked at: {e}");
        }
        let ((scans, copies), ended) = crate::drives::unfinished_and_shares(&conn)?;
        // A share copy cut by the restart is never resumed: its History line ends here, and
        // no share read is stuck in a new program (code round 1, SHOULD 5).
        for (id, who) in ended {
            // The line names its share, as the program-stop line does (code round 2, NIT R2-1).
            let detail = match conn
                .query_row("SELECT drive FROM drive_copies WHERE id=?1", [id], |r| {
                    r.get::<_, String>(0)
                })
                .ok()
                .as_deref()
                .and_then(|d| d.strip_prefix("share:"))
            {
                Some(key) => serde_json::json!({"copy": id, "share": key}),
                None => serde_json::json!({"copy": id}),
            };
            let _ = engine.log(
                Some(&conn),
                &who,
                "drive",
                "",
                "Copy to Archive stopped: TidyDrive restarted. The files copied and checked so far stay in the Archive.",
                detail,
            );
        }
        db::set_setting(&conn, "shares_stuck", "0")?;
        for id in scans {
            sender.send(Job::DriveScan(id))?;
        }
        for id in copies {
            sender.send(Job::DriveCopy(id))?;
        }
        // Part-files a file job was making go first, matched by name, device and inode.
        for note in engine.recover_files(&conn)? {
            tracing::warn!(note = %note, "file jobs at start");
        }
        for id in crate::safe::ops::unfinished(&conn)? {
            tracing::info!(job = id, "going on with the file job that was cut short");
            sender.send(Job::Files(id))?;
        }
        // The program stopped between an action and its settling scan.
        if scan::unfinished(&conn)?.is_none() && crate::safe::reindex::scan_wanted(&conn)? {
            sender.send(Job::Scan(scan::begin(&conn, &config)?))?;
        }
        let thread = std::thread::Builder::new()
            .name("worker".into())
            .spawn(move || work(&config, &gate, &engine, &receiver))?;
        Ok((
            Worker {
                sender: Mutex::new(sender),
            },
            thread,
        ))
    }

    pub fn add(&self, job: Job) {
        // The worker only ends when the program does.
        let _ = self.sender.lock().unwrap().send(job);
    }
}

fn work(config: &Config, gate: &Gate, engine: &Engine, jobs: &Receiver<Job>) {
    loop {
        let job = match jobs.recv_timeout(std::time::Duration::from_millis(300)) {
            Ok(job) => job,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !gate.stopping() => {
                // An upload that got no byte for 10 minutes ends (group 3 T5, BL.2 b).
                if engine.uploads_receiving()
                    && let Err(e) =
                        db::open(&config.db_path()).and_then(|conn| engine.upload_idle(&conn))
                {
                    tracing::warn!(problem = %e, "an idle upload could not be ended");
                }
                // Jobs waiting for a drive (brief 18 i): a stop asked of one, or its drive back.
                // Never holds other work: each runs only here, between other jobs (BT.1 2).
                let away = if crate::safe::ops::drive_job::any_away() {
                    db::open(&config.db_path()).and_then(|conn| {
                    let due = engine.away_due(&conn)?;
                    let ran = !due.is_empty();
                    for id in due {
                        if let Err(e) = engine.run_files_job(&conn, gate, id) {
                            if e.is::<Stopped>() {
                                return Err(e);
                            }
                            tracing::error!(problem = %e, job = id, "a job waiting for its drive");
                        }
                    }
                    // The settling scan a job that went on asked for, as after any file job
                    // (code review round 1 SHOULD 4).
                    if ran {
                        settle(&conn, config, gate)?;
                    }
                    Ok(())
                })
                } else {
                    Ok(())
                };
                match away {
                    Err(e) if e.is::<Stopped>() => return,
                    Err(e) => {
                        tracing::warn!(problem = %e, "jobs waiting for a drive were not looked at")
                    }
                    Ok(()) => {}
                }
                // History lines of shares that stopped answering, written even when no page
                // asks (code round 1, SHOULD 5).
                let events = crate::shares::io::take_events();
                if !events.is_empty()
                    && let Ok(conn) = db::open(&config.db_path())
                {
                    for text in events {
                        let _ = engine.log(
                            Some(&conn),
                            &config.safety.owner_name,
                            "share",
                            "",
                            &text,
                            serde_json::json!({}),
                        );
                    }
                    let _ = db::set_setting(
                        &conn,
                        "shares_stuck",
                        &crate::shares::io::stuck().to_string(),
                    );
                }
                // The settling scan, 60 seconds after the last instant change of the Archive.
                if engine.settle_due()
                    && let Err(e) =
                        db::open(&config.db_path()).and_then(|conn| settle(&conn, config, gate))
                    && !e.is::<Stopped>()
                {
                    tracing::error!(problem = %e, "the settling scan failed");
                }
                continue;
            }
            Err(_) => return,
        };
        let result = db::open(&config.db_path()).and_then(|conn| match job {
            Job::Scan(run) => {
                scan::run(conn, config, gate, run).and_then(|()| {
                    // An action during the scan asks for one more.
                    settle(&db::open(&config.db_path())?, config, gate)
                })
            }
            Job::Export(id) => export::run(conn, config, gate, id),
            // The queue of copies and merges decides which one goes: never two at once, in
            // their order (16 B.1). The worker is told once for each.
            // Then, once no copy or merge is left, the whole scan they asked for: each one
            // scanned its own folders only (`scan_after`).
            Job::Copy(_) => engine.run_copy_queue(&conn, gate).and_then(|()| {
                if crate::safe::copy::any_live(&conn)? {
                    return Ok(());
                }
                settle(&conn, config, gate)
            }),
            // A stored fingerprint the scan found wrong asks for a whole scan (`proved.rs`).
            Job::DriveScan(id) => crate::drives::run_scan(&conn, config, gate, id)
                .and_then(|()| settle(&conn, config, gate)),
            Job::DriveCopy(id) => {
                crate::drive_copy::run_copy(&conn, engine, gate, id).and_then(|copied| {
                    // The index learns of the new files in the Archive.
                    if copied && scan::unfinished(&conn)?.is_none() {
                        let run = scan::begin(&conn, config)?;
                        scan::run(db::open(&config.db_path())?, config, gate, run)?;
                    }
                    Ok(())
                })
            }
            Job::Files(id) => engine
                .run_files_job(&conn, gate, id)
                .and_then(|()| settle(&conn, config, gate)),
        });
        match result {
            Ok(()) => {}
            Err(e) if e.is::<Stopped>() => {
                tracing::info!("stopped; the work goes on at the next start")
            }
            Err(e) => tracing::error!(problem = %e, "work failed"),
        }
        if gate.stopping() {
            return;
        }
    }
}

/// The settling scan (03 section 8, 04 E): an action that changed the Archive asked for one
/// (`reindex::want_scan`); it runs when a file job or a scan ends, or 60 seconds after the last
/// instant action (`Engine::settle_due`), and no scan is unfinished.
fn settle(conn: &rusqlite::Connection, config: &Config, gate: &Gate) -> Result<()> {
    if crate::safe::reindex::scan_wanted(conn)? && scan::unfinished(conn)?.is_none() {
        let run = scan::begin(conn, config)?;
        scan::run(db::open(&config.db_path())?, config, gate, run)?;
    }
    Ok(())
}
