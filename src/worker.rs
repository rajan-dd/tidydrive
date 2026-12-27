//! One background worker, so only one thing ever reads the disks at a time.

use crate::config::Config;
use crate::gate::{Gate, Stopped};
use crate::safe::Engine;
use crate::{db, export, scan};
use anyhow::Result;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// Jobs sent and not begun: a pass gives way to them.
    waiting: Arc<AtomicUsize>,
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
        let cut = scan::unfinished(&conn)?.is_some()
            || !crate::safe::copy::unfinished(&conn)?.is_empty()
            || !crate::safe::ops::unfinished(&conn)?.is_empty()
            || conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM drive_copies WHERE state IN ('running','stopping'))",
                [],
                |r| r.get(0),
            )?;
        scan::owed::at_start(&conn, &config, cut)?;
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
        // A share copy cut by the restart is never resumed: it ends here with its History line,
        // and no share read is stuck in a new program (code round 1, SHOULD 5).
        crate::drive_copy::ended_at_start(&conn, &engine)?;
        let (scans, copies) = crate::drives::unfinished(&conn)?;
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
            // What it did could not be written down (`recover_files`): it does not go on over it.
            if engine.job_is_waiting(id) {
                continue;
            }
            tracing::info!(job = id, "going on with the file job that was cut short");
            sender.send(Job::Files(id))?;
        }
        let waiting = Arc::new(AtomicUsize::new(0));
        let to_do = waiting.clone();
        let thread = std::thread::Builder::new()
            .name("worker".into())
            .spawn(move || work(&config, &gate, &engine, &receiver, &to_do))?;
        Ok((
            Worker {
                sender: Mutex::new(sender),
                waiting,
            },
            thread,
        ))
    }

    pub fn add(&self, job: Job) {
        // The worker only ends when the program does.
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let _ = self.sender.lock().unwrap().send(job);
    }
}

fn work(
    config: &Config,
    gate: &Gate,
    engine: &Engine,
    jobs: &Receiver<Job>,
    waiting: &Arc<AtomicUsize>,
) {
    let mut follow = Follow::default();
    loop {
        let job = match jobs.recv_timeout(Duration::from_millis(300)) {
            Ok(job) => {
                // Jobs of the start are sent before anything counts them.
                let _ = waiting.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                    Some(n.saturating_sub(1))
                });
                job
            }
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
                    for id in engine.away_due(&conn)? {
                        if let Err(e) = engine.run_files_job(&conn, gate, id) {
                            if e.is::<Stopped>() {
                                return Err(e);
                            }
                            tracing::error!(problem = %e, job = id, "a job waiting for its drive");
                        }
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
                // Jobs that waited for their batch of the Safe Bin, which is finished since.
                if engine.any_job_freed()
                    && let Err(e) = db::open(&config.db_path()).and_then(|conn| {
                        for id in engine.jobs_freed(&conn)? {
                            match engine.run_files_job(&conn, gate, id) {
                                Err(e) if e.is::<Stopped>() => return Err(e),
                                Err(e) => tracing::error!(problem = %format!("{e:#}"), job = id, "a job that waited for its batch"),
                                Ok(()) => {}
                            }
                        }
                        Ok(())
                    })
                {
                    if e.is::<Stopped>() {
                        return;
                    }
                    tracing::error!(problem = %format!("{e:#}"), "a job that waited for its batch");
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
                if let Err(e) = follow.tick(config, gate, engine, waiting)
                    && !e.is::<Stopped>()
                {
                    tracing::error!(problem = %format!("{e:#}"), "the pass or scan failed");
                }
                continue;
            }
            Err(_) => return,
        };
        let result = db::open(&config.db_path()).and_then(|conn| match job {
            Job::Scan(run) => scan::run(conn, config, gate, run),
            Job::Export(id) => export::run(conn, config, gate, id),
            // The queue of copies and merges decides which one goes: never two at once, in
            // their order (16 B.1). The worker is told once for each.
            Job::Copy(_) => {
                let ran = engine.run_copy_queue(&conn, gate);
                engine.changed_now();
                ran
            }
            // A drive is compared with the files of the index: those of the last actions too.
            Job::DriveScan(id) => {
                list_now(&conn, config, gate, engine);
                crate::drives::run_scan(&conn, config, gate, id)
            }
            Job::DriveCopy(id) => {
                // Not for a copy cut by a stop: the files it brought before would read as files
                // the Archive had already.
                let new: bool = conn.query_row(
                    "SELECT state='waiting' FROM drive_copies WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )?;
                if new {
                    list_now(&conn, config, gate, engine);
                }
                let ran = crate::drive_copy::run_copy(&conn, engine, gate, id);
                // What it brought is in the lists at once; the pass checks it for copies later.
                list_now(&conn, config, gate, engine);
                engine.changed_now();
                ran.map(|_copied| ())
            }
            Job::Files(id) => engine.run_files_job(&conn, gate, id),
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

/// How often the worker, with nothing to do, looks in the index for what is owed.
const LOOK: Duration = Duration::from_secs(10);
/// How long a pass that failed waits before it is tried again.
const AFTER_FAILURE: Duration = Duration::from_secs(300);

/// What follows the actions, while no job waits: the pass over the changed folders
/// (`scan::pass`), and the whole scans that are owed or due at night (`scan::owed`).
#[derive(Default)]
struct Follow {
    looked: Option<Instant>,
    /// After a pass that failed (the root folder is not there), the next try.
    again: Option<Instant>,
}

impl Follow {
    fn tick(
        &mut self,
        config: &Config,
        gate: &Gate,
        engine: &Engine,
        waiting: &Arc<AtomicUsize>,
    ) -> Result<()> {
        // Files still arrive by an upload: their pass comes after the last one.
        if engine.uploads_receiving() {
            return Ok(());
        }
        let due = engine.settle_due();
        if !due && self.looked.is_some_and(|at| at.elapsed() < LOOK) {
            return Ok(());
        }
        self.looked = Some(Instant::now());
        let conn = db::open(&config.db_path())?;
        if scan::unfinished(&conn)?.is_some() {
            return Ok(());
        }
        // Not while actions are still being made, unless their pass is due.
        if (due || !engine.settle_waits())
            && self.again.is_none_or(|at| at <= Instant::now())
            && scan::owed::pass_due(&conn)?
        {
            let went = pass(&conn, config, gate, engine, waiting)?;
            self.again = (!went).then(|| Instant::now() + AFTER_FAILURE);
        }
        if waiting.load(Ordering::SeqCst) > 0 || engine.settle_waits() {
            return Ok(());
        }
        // A pause holds a scan back; it begins when the pause ends.
        if gate.user_paused() || gate.in_pause_window() {
            return Ok(());
        }
        if let Some(kind) = scan::owed::whole_now(&conn, chrono::Local::now())? {
            let run = {
                let tx = rusqlite::Transaction::new_unchecked(
                    &conn,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                if scan::unfinished(&tx)?.is_some() {
                    return Ok(());
                }
                let run = scan::begin_as(&tx, config, kind)?;
                tx.commit()?;
                run
            };
            tracing::info!(run, kind, "a whole scan begins");
            scan::run(conn, config, gate, run)?;
        }
        Ok(())
    }
}

/// Lists the changed folders now, without the rest of the pass. When it cannot (an action is at
/// work, a pause, a scan that is not over), the pass does it later, and the job goes on: a file
/// that is not in the index yet is only not known as a copy.
fn list_now(conn: &rusqlite::Connection, config: &Config, gate: &Gate, engine: &Engine) {
    let listed = || -> Result<()> {
        if gate.stopping()
            || engine.uploads_receiving()
            || scan::unfinished(conn)?.is_some()
            || !scan::owed::pass_due(conn)?
        {
            return Ok(());
        }
        let upto = {
            let Some(_lock) = engine.try_lock()? else {
                return Ok(());
            };
            scan::owed::newest(conn)?
        };
        let (acts, now) = (engine.acts_counter(), engine.acts());
        let busy = Arc::new(move || acts.load(Ordering::SeqCst) != now);
        let how = scan::pass::list_only(conn, config, gate, upto, busy)?;
        tracing::info!(?how, "the changed folders are listed");
        Ok(())
    };
    if let Err(e) = listed() {
        tracing::warn!(problem = %format!("{e:#}"), "the changed folders were not listed yet");
    }
}

/// One pass. It begins only when no action is in the middle of its work: an action holds the
/// lock from before its folders are written down until the index followed it. False when it
/// failed.
fn pass(
    conn: &rusqlite::Connection,
    config: &Config,
    gate: &Gate,
    engine: &Engine,
    waiting: &Arc<AtomicUsize>,
) -> Result<bool> {
    let upto = {
        let Some(_lock) = engine.try_lock()? else {
            engine.changed_now();
            return Ok(true);
        };
        scan::owed::newest(conn)?
    };
    let (acts, now) = (engine.acts_counter(), engine.acts());
    let waiting = waiting.clone();
    engine.checking.store(true, Ordering::SeqCst);
    let ended = scan::pass::run(
        conn,
        config,
        gate,
        upto,
        Arc::new(move || waiting.load(Ordering::SeqCst) > 0 || acts.load(Ordering::SeqCst) != now),
    );
    engine.checking.store(false, Ordering::SeqCst);
    match &ended {
        Ok(how) => tracing::info!(?how, "the pass over the changed folders"),
        // What it could not do is left to a whole scan.
        Err(e) => {
            tracing::error!(problem = %format!("{e:#}"), "the pass failed");
            scan::owed::owe(conn, scan::owed::NOT_LISTED, false)?;
        }
    }
    Ok(ended.is_ok())
}
