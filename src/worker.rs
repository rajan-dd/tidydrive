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
    /// A copy into a Main folder, or a merge: see safe::copy.
    Copy(i64),
    /// A scan of a USB drive against the Archive: see drives.
    DriveScan(i64),
    /// Copy to Archive from a USB drive.
    DriveCopy(i64),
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
            tracing::info!(job, "going on with the copy that was cut short");
            sender.send(Job::Copy(job))?;
        }
        // A part-file left by a copy that was cut, stopped or failed goes first (it is ours,
        // checked by name, device and inode); a copy that goes on would clean its own anyway.
        if let Err(e) = crate::drive_copy::clean_left_parts(&conn, &engine) {
            tracing::warn!("the part-files of copies were not looked at: {e}");
        }
        let (scans, copies) = crate::drives::unfinished(&conn)?;
        for id in scans {
            sender.send(Job::DriveScan(id))?;
        }
        for id in copies {
            sender.send(Job::DriveCopy(id))?;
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
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !gate.stopping() => continue,
            Err(_) => return,
        };
        let result = db::open(&config.db_path()).and_then(|conn| match job {
            Job::Scan(run) => scan::run(conn, config, gate, run),
            Job::Export(id) => export::run(conn, config, gate, id),
            Job::Copy(id) => engine.run_copy_job(&conn, gate, id),
            Job::DriveScan(id) => crate::drives::run_scan(&conn, config, gate, id),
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
