//! The time the Safe Bin goes by. A test build can set it, so that 30 days or 10 years pass
//! in a second; a release build only has the real clock.

use std::sync::Arc;

pub trait Clock: Send + Sync {
    /// Seconds since 1970, UTC.
    fn now(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        chrono::Utc::now().timestamp()
    }
}

/// A clock a test moves by hand.
#[cfg(feature = "testing")]
pub struct FakeClock(std::sync::atomic::AtomicI64);

#[cfg(feature = "testing")]
impl FakeClock {
    pub fn at(now: i64) -> Arc<FakeClock> {
        Arc::new(FakeClock(std::sync::atomic::AtomicI64::new(now)))
    }
    pub fn set(&self, now: i64) {
        self.0.store(now, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn advance_days(&self, days: i64) {
        self.0
            .fetch_add(days * 86_400, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(feature = "testing")]
impl Clock for FakeClock {
    fn now(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A clock that reads the time from a file each time it is asked, so a test can move the time
/// of a running server or of a separate program.
#[cfg(feature = "testing")]
struct FileClock(std::path::PathBuf);

#[cfg(feature = "testing")]
impl Clock for FileClock {
    fn now(&self) -> i64 {
        std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or_else(|| SystemClock.now())
    }
}

/// The real clock, or in a test build the file named in TIDYDRIVE_FAKE_NOW_FILE.
pub fn from_env() -> Arc<dyn Clock> {
    #[cfg(feature = "testing")]
    if let Some(path) = std::env::var_os("TIDYDRIVE_FAKE_NOW_FILE") {
        return Arc::new(FileClock(path.into()));
    }
    Arc::new(SystemClock)
}

/// True in a build that has the fake clock and the failpoints.
pub const TEST_BUILD: bool = cfg!(feature = "testing");
