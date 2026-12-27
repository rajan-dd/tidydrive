//! One background worker, so only one thing ever reads the disks at a time.

use crate::config::Config;
use crate::gate::{Gate, Stopped};
use crate::safe::Engine;
use crate::{db, export, scan};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
            || crate::safe::ops::any_busy(&conn)?
            || conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM drive_copies WHERE state IN ('running','stopping'))",
                [],
                |r| r.get(0),
            )?;
        scan::owed::at_start(&conn, &config, cut)?;
        engine.marks_at_start(&conn);
        // An Archive that is not mounted: what would go on in it waits (`begin_late`).
        let there = !engine.waits_for_archive();
        if there {
            go_on(&conn, &sender)?;
        }
        // A part-file left by a copy that was cut, stopped or failed goes first (it is ours,
        // checked by name, device and inode); a copy that goes on would clean its own anyway.
        if let Err(e) = crate::drive_copy::clean_left_parts(&conn, &engine) {
            tracing::warn!("the part-files of copies were not looked at: {e}");
        }
        // A share copy cut by the restart is never resumed: it ends here with its History line,
        // and no share read is stuck in a new program (code round 1, SHOULD 5).
        crate::drive_copy::ended_at_start(&conn, &engine)?;
        if let Err(e) = crate::drive_copy::places_at_start(&conn, &engine) {
            tracing::warn!("the places of earlier copies were not looked at: {e}");
        }
        let (scans, copies) = crate::drives::unfinished(&conn)?;
        db::set_setting(&conn, "shares_stuck", "0")?;
        for id in scans {
            sender.send(Job::DriveScan(id))?;
        }
        for id in copies {
            sender.send(Job::DriveCopy(id))?;
        }
        if there {
            files_go_on(&conn, &engine, &sender)?;
        }
        let waiting = Arc::new(AtomicUsize::new(0));
        let to_do = waiting.clone();
        let later = sender.clone();
        let thread = std::thread::Builder::new()
            .name("worker".into())
            .spawn(move || {
                let over = AtomicBool::new(false);
                std::thread::scope(|s| {
                    s.spawn(|| end_uploads(&config, &gate, &engine, &over));
                    let _over = Over(&over);
                    work(&config, &gate, &engine, (&receiver, &later), &to_do);
                });
            })?;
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

/// At a start: the scan, the copies and the merges that were cut short go on.
fn go_on(conn: &rusqlite::Connection, sender: &Sender<Job>) -> Result<()> {
    if let Some(run) = scan::unfinished(conn)? {
        tracing::info!(run, "going on with the scan that was cut short");
        sender.send(Job::Scan(run))?;
    }
    for job in crate::safe::copy::unfinished(conn)? {
        tracing::info!(
            job,
            "going on with the copies and merges that were not over"
        );
        sender.send(Job::Copy(job))?;
    }
    Ok(())
}

/// At a start: the file jobs go on. Part-files one was making go first, matched by name, device
/// and inode.
fn files_go_on(conn: &rusqlite::Connection, engine: &Engine, sender: &Sender<Job>) -> Result<()> {
    for note in engine.recover_files(conn)? {
        tracing::warn!(note = %note, "file jobs at start");
    }
    for id in crate::safe::ops::unfinished(conn)? {
        // What it did could not be written down (`recover_files`): it does not go on over it.
        if engine.job_is_waiting(id) {
            continue;
        }
        tracing::info!(job = id, "going on with the file job that was cut short");
        sender.send(Job::Files(id))?;
    }
    Ok(())
}

/// How often a program that started without its Archive looks whether it is there. After a try
/// that failed for another reason, longer each time, up to LOOK_AT_MOST.
const LOOK_FOR_ARCHIVE: Duration = Duration::from_secs(5);
const LOOK_AT_MOST: Duration = Duration::from_secs(300);

/// When the worker looks for the Archive next, and the reason it wrote in the log last.
struct Late {
    looked: Instant,
    wait: Duration,
    said: String,
}

impl Late {
    fn look(&mut self, config: &Config, engine: &Engine, sender: &Sender<Job>) {
        if !engine.waits_for_archive() || self.looked.elapsed() < self.wait {
            return;
        }
        let out = begin_late(config, engine, sender);
        self.looked = Instant::now();
        let Err(e) = out else {
            (self.wait, self.said) = (LOOK_FOR_ARCHIVE, String::new());
            return;
        };
        let why = format!("{e:#}");
        let new = why != self.said;
        if !engine.could_not_begin() {
            // Its folder cannot even be opened: looked for as often as an empty one.
            self.wait = LOOK_FOR_ARCHIVE;
            if new {
                tracing::error!(problem = %why, "whether the Archive is mounted could not be seen; it is looked for again");
            }
            self.said = why;
            return;
        }
        self.wait = LOOK_AT_MOST.min(self.wait * 2);
        if new {
            tracing::error!(problem = %why, "what a stop left half done could not be finished; it is tried again, and nothing is changed in the Archive till then");
            self.said = why;
        }
    }
}

/// The Archive was not mounted at the start. Once it is, what a start does first is done now:
/// the Safe Bin's half done steps, the part-files, and the jobs that were cut.
fn begin_late(config: &Config, engine: &Engine, sender: &Sender<Job>) -> Result<()> {
    let conn = db::open(&config.db_path())?;
    // Sent only when all of it was done: a try that fails is done again from the start.
    let (hold, held) = channel();
    let began = engine.begin_late(&conn, || {
        // Test builds only: a fault that is not a missing disk.
        if crate::safe::failpoint::fails("late_start") {
            anyhow::bail!("a file could not be read");
        }
        for line in engine.recover()? {
            tracing::warn!(note = %line, "safe bin at start");
        }
        go_on(&conn, &hold)?;
        if let Err(e) = crate::drive_copy::clean_left_parts(&conn, engine) {
            tracing::warn!("the part-files of copies were not looked at: {e}");
        }
        if let Err(e) = crate::drive_copy::places_at_start(&conn, engine) {
            tracing::warn!("the places of earlier copies were not looked at: {e}");
        }
        files_go_on(&conn, engine, &hold)
    })?;
    if began {
        for job in held.try_iter() {
            sender.send(job)?;
        }
        tracing::info!("the Archive is mounted now; what waited for it goes on");
        engine.changed_now();
    }
    Ok(())
}

/// Says that the worker is over, however it ended.
struct Over<'a>(&'a AtomicBool);

impl Drop for Over<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// How often the uploads that are receiving are looked at.
const UPLOADS_LOOK: Duration = Duration::from_millis(300);

/// The uploads' own timer, on a thread of its own, as the worker can be at a scan for hours: an
/// upload that got no byte for 10 minutes ends (group 3 T5, BL.2 b), and so does one whose
/// last request was dropped or whose person may not write there any more. The engine ends each
/// once, whoever asks. It stops with the program, and the worker's thread waits for it.
fn end_uploads(config: &Config, gate: &Gate, engine: &Engine, over: &AtomicBool) {
    while !gate.stopping() && !over.load(Ordering::SeqCst) {
        if engine.uploads_receiving()
            && let Err(e) = db::open(&config.db_path()).and_then(|conn| engine.upload_idle(&conn))
        {
            tracing::warn!(problem = %format!("{e:#}"), "an idle upload could not be ended");
        }
        std::thread::sleep(UPLOADS_LOOK);
    }
}

fn work(
    config: &Config,
    gate: &Gate,
    engine: &Engine,
    (jobs, sender): (&Receiver<Job>, &Sender<Job>),
    waiting: &Arc<AtomicUsize>,
) {
    let mut follow = Follow::default();
    let mut noted = Instant::now();
    let mut late = Late {
        looked: Instant::now(),
        wait: LOOK_FOR_ARCHIVE,
        said: String::new(),
    };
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
                late.look(config, engine, sender);
                // Jobs waiting for a drive (brief 18 i): a stop asked of one, or its drive back.
                // Never holds other work: each runs only here, between other jobs (BT.1 2).
                let away = if !engine.waits_for_archive() && crate::safe::ops::drive_job::any_away()
                {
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
                crate::share_lines::write(engine, &config.safety.owner_name, || {
                    db::open(&config.db_path())
                });
                // What may not be saved and could not be written down when it was found.
                // (Not before the Archive is there: what was cut is finished first.)
                if noted.elapsed() >= LOOK && !engine.waits_for_archive() {
                    // And the History lines of actions that could not be written.
                    if crate::safe::ops::owed::any()
                        && let Err(e) = db::open(&config.db_path())
                            .and_then(|conn| engine.pay_owed_actions(&conn).map(|_| ()))
                    {
                        tracing::warn!(problem = %format!("{e:#}"), "the History lines owed were not looked at");
                    }
                    // And the ends of those whose row could not say so either.
                    if let Err(e) = engine.finish_ends(|| db::open(&config.db_path())) {
                        tracing::warn!(problem = %format!("{e:#}"), "the end of an action still waits");
                    }
                    // The same for the ends of copies and merges, and for the Safe Bin.
                    if let Err(e) = engine.pay_owed_lines() {
                        tracing::warn!(problem = %format!("{e:#}"), "the History lines owed were not written");
                    }
                    // And for the ends of copies from a drive.
                    crate::drive_copy::pay_later(|| db::open(&config.db_path()), engine);
                    // A copy or merge that is over, and whose row could not say so.
                    if crate::safe::copy::take_end_waits()
                        && let Err(e) = db::open(&config.db_path())
                            .and_then(|conn| engine.run_copy_queue(&conn, gate))
                            .inspect(|()| engine.changed_now())
                        && !e.is::<Stopped>()
                    {
                        tracing::warn!(problem = %format!("{e:#}"), "the end of a copy or merge still waits");
                    }
                    crate::safe::unsaved::write_waiting(|| db::open(&config.db_path()));
                    crate::drive_copy::look_again(|| db::open(&config.db_path()), engine);
                    noted = Instant::now();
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
            && !engine.waits_for_archive()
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
