//! The one gate every read of the scanned tree goes through: rate limits, the nightly hard
//! pause, "pause now", and stopping. One gate is shared by the scan and the export.

use crate::config::Schedule;
use chrono::{DateTime, Local, NaiveTime};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

/// The program is closing down; the work stops at this point and resumes next start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped")
    }
}
impl std::error::Error for Stopped {}

/// Most bytes read between two checks of the gate.
pub const CHUNK: usize = 1024 * 1024;

const NAP: Duration = Duration::from_millis(200);

type Clock = Box<dyn Fn() -> DateTime<Local> + Send + Sync>;

struct Pace {
    bytes_free_at: Instant,
    stats_free_at: Instant,
    meter_start: Instant,
    meter_bytes: u64,
    mb_per_s: f64,
}

thread_local! {
    static GIVE_WAY: RefCell<Option<Arc<dyn Fn() -> bool + Send + Sync>>> = const { RefCell::new(None) };
}

/// While it lives, the reads and looks of this thread end as if the program stopped as soon as
/// `ask` answers true, or while a pause is on: the pass after an own action (`scan::pass`) never
/// makes anything wait and never waits itself. Only this thread; other work goes on.
pub struct GiveWay(());

impl GiveWay {
    pub fn new(ask: Arc<dyn Fn() -> bool + Send + Sync>) -> GiveWay {
        GIVE_WAY.with(|g| *g.borrow_mut() = Some(ask));
        GiveWay(())
    }
}

impl Drop for GiveWay {
    fn drop(&mut self) {
        GIVE_WAY.with(|g| *g.borrow_mut() = None);
    }
}

/// None when this thread never gives way; else whether it has to now.
fn asked_to_give_way() -> Option<bool> {
    let ask = GIVE_WAY.with(|g| g.borrow().clone())?;
    Some(ask())
}

pub struct Gate {
    /// The pause window in it can be changed while the program runs (`set_pause`).
    schedule: RwLock<Schedule>,
    clock: Clock,
    pace: Mutex<Pace>,
    user_paused: AtomicBool,
    stopping: AtomicBool,
    waiting_in_pause: AtomicBool,
    pub bytes_read: AtomicU64,
}

impl Gate {
    pub fn new(schedule: Schedule) -> Gate {
        Gate::with_clock(schedule, Box::new(Local::now))
    }

    pub fn with_clock(schedule: Schedule, clock: Clock) -> Gate {
        let now = Instant::now();
        Gate {
            schedule: RwLock::new(schedule),
            clock,
            pace: Mutex::new(Pace {
                bytes_free_at: now,
                stats_free_at: now,
                meter_start: now,
                meter_bytes: 0,
                mb_per_s: 0.0,
            }),
            user_paused: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            waiting_in_pause: AtomicBool::new(false),
            bytes_read: AtomicU64::new(0),
        }
    }

    pub fn set_user_paused(&self, paused: bool) {
        self.user_paused.store(paused, Ordering::SeqCst);
    }
    pub fn user_paused(&self) -> bool {
        self.user_paused.load(Ordering::SeqCst)
    }
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }
    fn schedule(&self) -> RwLockReadGuard<'_, Schedule> {
        self.schedule.read().unwrap_or_else(|p| p.into_inner())
    }
    /// Another nightly pause from now on: what waits in the old one goes on when the new one is
    /// not on, and the other way round. The same time twice is no pause.
    pub fn set_pause(&self, window: (NaiveTime, NaiveTime)) {
        let mut schedule = self.schedule.write().unwrap_or_else(|p| p.into_inner());
        schedule.set_pause(window);
    }
    pub fn in_pause_window(&self) -> bool {
        self.schedule().in_pause((self.clock)())
    }
    /// When the nightly pause ends, if it is on now.
    pub fn paused_until(&self) -> Option<DateTime<Local>> {
        let now = (self.clock)();
        match self.schedule().seconds_to_pause_end(now) {
            0 => None,
            secs => Some(now + chrono::Duration::seconds(secs)),
        }
    }
    pub fn rate_now(&self) -> f64 {
        self.schedule().bytes_per_s((self.clock)())
    }

    /// The speed over the last few seconds; 0 while nothing is being read.
    pub fn mb_per_s(&self) -> f64 {
        let pace = self.pace.lock().unwrap();
        if pace.meter_start.elapsed() > Duration::from_secs(15) {
            return 0.0;
        }
        pace.mb_per_s
    }

    /// Waits until `len` bytes may be read. `len` must be at most one chunk.
    /// The pause is checked last, right before the read, so a long file stops at 00:15.
    pub fn before_read(&self, len: usize) -> Result<(), Stopped> {
        self.wait_for_pace(len)?;
        self.wait_while_paused()
    }

    /// `before_read` for the read of a job that can be stopped: while a pause holds the read up,
    /// also one that began during the wait for the pace, `ask` is called again and again, and an
    /// error from it ends the wait.
    pub fn before_read_asking(
        &self,
        len: usize,
        ask: &mut dyn FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.wait_for_pace(len)?;
        while self.user_paused() || self.in_pause_window() {
            if self.stopping() {
                return Err(Stopped.into());
            }
            self.waiting_in_pause.store(true, Ordering::SeqCst);
            if let Err(e) = ask() {
                self.waiting_in_pause.store(false, Ordering::SeqCst);
                return Err(e);
            }
            std::thread::sleep(NAP);
        }
        self.waiting_in_pause.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn wait_for_pace(&self, len: usize) -> Result<(), Stopped> {
        debug_assert!(len <= CHUNK);
        let rate = self.rate_now();
        let until = {
            let mut pace = self.pace.lock().unwrap();
            let now = Instant::now();
            let start = pace.bytes_free_at.max(now);
            pace.bytes_free_at = start + Duration::from_secs_f64(len as f64 / rate);
            start
        };
        self.sleep_until(until)
    }

    /// Counts bytes that were really read.
    pub fn after_read(&self, len: usize) {
        self.bytes_read.fetch_add(len as u64, Ordering::Relaxed);
        let mut pace = self.pace.lock().unwrap();
        let window = pace.meter_start.elapsed();
        if window > Duration::from_secs(15) {
            pace.meter_start = Instant::now();
            pace.meter_bytes = len as u64;
        } else {
            pace.meter_bytes += len as u64;
            if window > Duration::from_secs(3) {
                pace.mb_per_s = pace.meter_bytes as f64 / 1e6 / window.as_secs_f64();
                pace.meter_start = Instant::now();
                pace.meter_bytes = 0;
            }
        }
    }

    /// Waits until one more file or folder may be looked at.
    pub fn before_stat(&self) -> Result<(), Stopped> {
        let until = {
            let mut pace = self.pace.lock().unwrap();
            let now = Instant::now();
            // Up to 20 ms of looks may run together, so short sleeps do not add up.
            let start = pace
                .stats_free_at
                .max(now.checked_sub(Duration::from_millis(20)).unwrap_or(now));
            pace.stats_free_at = start + Duration::from_secs_f64(1.0 / self.schedule().stats_per_s);
            start
        };
        self.sleep_until(until)?;
        self.wait_while_paused()
    }

    fn sleep_until(&self, until: Instant) -> Result<(), Stopped> {
        loop {
            if self.stopping() || asked_to_give_way() == Some(true) {
                return Err(Stopped);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(NAP));
        }
    }

    fn wait_while_paused(&self) -> Result<(), Stopped> {
        loop {
            if self.stopping() {
                return Err(Stopped);
            }
            if !self.user_paused() && !self.in_pause_window() {
                self.waiting_in_pause.store(false, Ordering::SeqCst);
                return Ok(());
            }
            if asked_to_give_way().is_some() {
                return Err(Stopped);
            }
            self.waiting_in_pause.store(true, Ordering::SeqCst);
            std::thread::sleep(NAP);
        }
    }

    /// True while work is really held up by a pause.
    pub fn is_waiting(&self) -> bool {
        self.waiting_in_pause.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Weekday};
    use std::sync::atomic::AtomicI64;

    fn schedule(mb: f64) -> Schedule {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        Schedule {
            office_start: t(9, 0),
            office_end: t(19, 0),
            office_days: vec![Weekday::Mon],
            office_bytes_per_s: mb * 1e6,
            other_bytes_per_s: mb * 1e6,
            stats_per_s: 1000.0,
            pause_start: t(0, 15),
            pause_end: t(7, 0),
        }
    }

    fn moving_clock(start: (u32, u32, u32)) -> (Arc<AtomicI64>, Clock) {
        let base = Local
            .with_ymd_and_hms(2026, 11, 30, start.0, start.1, start.2)
            .unwrap();
        let shift = Arc::new(AtomicI64::new(0));
        let s2 = shift.clone();
        (
            shift,
            Box::new(move || base + chrono::Duration::seconds(s2.load(Ordering::SeqCst))),
        )
    }

    #[test]
    fn rate_is_kept() {
        let (_, clock) = moving_clock((12, 0, 0));
        let gate = Gate::with_clock(schedule(20.0), clock);
        let start = Instant::now();
        for _ in 0..10 {
            gate.before_read(CHUNK).unwrap();
        }
        // Nine chunks must have been paid for before the tenth starts: 9 * 1.05 MB / 20 MB/s.
        assert!(start.elapsed() >= Duration::from_millis(460));
    }

    #[test]
    fn stat_rate_is_kept() {
        let (_, clock) = moving_clock((12, 0, 0));
        let gate = Gate::with_clock(schedule(20.0), clock);
        let start = Instant::now();
        for _ in 0..500 {
            gate.before_stat().unwrap();
        }
        assert!(start.elapsed() >= Duration::from_millis(450));
    }

    #[test]
    fn a_large_file_stops_at_the_pause_and_goes_on_after_it() {
        let (shift, clock) = moving_clock((0, 14, 58));
        let gate = Arc::new(Gate::with_clock(schedule(1e6), clock));
        let reads = Arc::new(AtomicI64::new(0));
        let (g2, r2) = (gate.clone(), reads.clone());
        // Each chunk of the "file" takes one second on the test clock.
        let s2 = shift.clone();
        let worker = std::thread::spawn(move || {
            for _ in 0..10 {
                if g2.before_read(CHUNK).is_err() {
                    return;
                }
                r2.fetch_add(1, Ordering::SeqCst);
                s2.fetch_add(1, Ordering::SeqCst);
            }
        });
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(reads.load(Ordering::SeqCst), 2, "read past 00:15");
        assert!(gate.is_waiting() && gate.paused_until().is_some());
        shift.store(7 * 3600, Ordering::SeqCst);
        worker.join().unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn a_pause_switched_off_lets_what_waits_go_on() {
        let (_, clock) = moving_clock((1, 0, 0));
        let gate = Arc::new(Gate::with_clock(schedule(1e6), clock));
        let g2 = gate.clone();
        let worker = std::thread::spawn(move || g2.before_read(10));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!worker.is_finished());
        gate.set_pause((NaiveTime::MIN, NaiveTime::MIN));
        assert_eq!(worker.join().unwrap(), Ok(()));
        assert!(!gate.in_pause_window() && !gate.is_waiting());
        let t = |h| NaiveTime::from_hms_opt(h, 0, 0).unwrap();
        gate.set_pause((t(23), t(5)));
        assert!(gate.in_pause_window() && gate.paused_until().is_some());
    }

    #[test]
    fn pause_now_and_stop() {
        let (_, clock) = moving_clock((12, 0, 0));
        let gate = Arc::new(Gate::with_clock(schedule(1e6), clock));
        gate.set_user_paused(true);
        let g2 = gate.clone();
        let worker = std::thread::spawn(move || g2.before_read(10));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!worker.is_finished());
        gate.stop();
        assert_eq!(worker.join().unwrap(), Err(Stopped));
    }
}
