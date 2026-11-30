//! One background worker, so only one thing ever reads the disks at a time.

use crate::config::Config;
use crate::gate::{Gate, Stopped};
use crate::{db, export, scan};
use anyhow::Result;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

pub enum Job {
    Scan(i64),
    Export(i64),
}

pub struct Worker {
    sender: Mutex<Sender<Job>>,
}

impl Worker {
    /// Starts the worker and goes on with a scan that was cut short.
    pub fn start(
        config: Arc<Config>,
        gate: Arc<Gate>,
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
        let thread = std::thread::Builder::new()
            .name("worker".into())
            .spawn(move || work(&config, &gate, &receiver))?;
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

fn work(config: &Config, gate: &Gate, jobs: &Receiver<Job>) {
    loop {
        let job = match jobs.recv_timeout(std::time::Duration::from_millis(300)) {
            Ok(job) => job,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !gate.stopping() => continue,
            Err(_) => return,
        };
        let result = db::open(&config.db_path()).and_then(|conn| match job {
            Job::Scan(run) => scan::run(conn, config, gate, run),
            Job::Export(id) => export::run(conn, config, gate, id),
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
