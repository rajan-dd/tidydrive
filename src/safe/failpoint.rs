//! Failpoints, for the crash tests only. In a test build, TIDYDRIVE_FAILPOINT=<step>:<n> stops
//! the program dead (as kill -9 would) the n-th time it reaches that step. A release build has
//! no failpoints at all: `hit` is empty there.

#[cfg(feature = "testing")]
pub fn hit(step: &str) {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
    let Ok(want) = std::env::var("TIDYDRIVE_FAILPOINT") else {
        return;
    };
    let Some((name, n)) = want.split_once(':') else {
        return;
    };
    let any = name == "*";
    if !any && name != step {
        return;
    }
    let Ok(n) = n.parse::<u64>() else { return };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let count = seen
        .get_or_insert_with(HashMap::new)
        .entry(if any { "*".into() } else { step.into() })
        .or_insert(0);
    *count += 1;
    if *count == n {
        eprintln!("failpoint {step} reached");
        std::process::abort();
    }
}

#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn hit(_step: &str) {}

/// In a test build, TIDYDRIVE_FAILSTEP=<step>:<n> makes the n-th look at that step fail, as if
/// the thing were taken away in that instant (a crash test cannot reach it otherwise). Always
/// false in a release build.
#[cfg(feature = "testing")]
pub fn fails(step: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
    let Ok(want) = std::env::var("TIDYDRIVE_FAILSTEP") else {
        return false;
    };
    // Several steps, or looks at one, comma-separated; "<step>:<n>+" fails the n-th look and every later one.
    let looks: Vec<(u64, bool)> = (want.split(','))
        .filter_map(|one| {
            let (name, n) = one.split_once(':')?;
            let (n, from_on) = match n.strip_suffix('+') {
                Some(n) => (n, true),
                None => (n, false),
            };
            (name == step).then(|| n.parse().ok().map(|n| (n, from_on)))?
        })
        .collect();
    if looks.is_empty() {
        return false;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let count = seen
        .get_or_insert_with(HashMap::new)
        .entry(step.into())
        .or_insert(0);
    *count += 1;
    looks
        .iter()
        .any(|(n, from_on)| if *from_on { *count >= *n } else { *count == *n })
}

#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn fails(_step: &str) -> bool {
    false
}

/// In a test build, a thing of one of these names plays one that cannot be removed, which only
/// root can make for real: a folder of another user, a locked file, something mounted there, or
/// one whose removal is refused although it looked possible. While others may write to it (its
/// mode's last write bit) it can be removed after all. Never in a release build.
#[cfg(feature = "testing")]
pub fn stuck(name: &[u8], mode: u32) -> Option<&'static str> {
    let is = match name {
        b"test-stuck-other-user" => "other user",
        b"test-stuck-locked" => "locked",
        b"test-stuck-mount" => "mount",
        b"test-stuck-late" => "late",
        _ => return None,
    };
    (mode & 0o002 == 0).then_some(is)
}

#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn stuck(_name: &[u8], _mode: u32) -> Option<&'static str> {
    None
}

/// In a test build, TIDYDRIVE_SLOW=<step>:<ms> makes every pass through that step wait that
/// long, so a test can act while a run is part-way (a client that goes away). Nothing in a
/// release build.
#[cfg(feature = "testing")]
pub fn slow(step: &str) {
    let Ok(want) = std::env::var("TIDYDRIVE_SLOW") else {
        return;
    };
    // Several steps, comma-separated.
    for one in want.split(',') {
        let Some((name, ms)) = one.split_once(':') else {
            continue;
        };
        if name == step
            && let Ok(ms) = ms.parse::<u64>()
        {
            std::thread::sleep(std::time::Duration::from_millis(ms.min(10_000)));
        }
    }
}

#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn slow(_step: &str) {}

/// In a test build, TIDYDRIVE_BLOCK=<n> is how many findings a pass writes in one go, so a test
/// can meet it between two writes. Always `usual` in a release build.
#[cfg(feature = "testing")]
pub fn block(usual: usize) -> usize {
    std::env::var("TIDYDRIVE_BLOCK")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(usual)
}

#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn block(usual: usize) -> usize {
    usual
}

/// In a test build, TIDYDRIVE_MUCH=<bytes> is how much is too much to read while a page waits
/// for its answer. Always `usual` in a release build.
#[cfg(feature = "testing")]
pub fn much(usual: i64) -> i64 {
    std::env::var("TIDYDRIVE_MUCH")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(usual)
}

#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn much(usual: i64) -> i64 {
    usual
}

/// In a test build, TIDYDRIVE_POWER_COPY=<folder> keeps there what of the index is on the disk
/// for sure after a synced commit: all that a power cut leaves of it. Nothing in a release build.
#[cfg(feature = "testing")]
pub fn on_disk_now(conn: &rusqlite::Connection) {
    let (Ok(dir), Some(db)) = (std::env::var("TIDYDRIVE_POWER_COPY"), conn.path()) else {
        return;
    };
    for end in ["", "-wal"] {
        let _ = std::fs::copy(format!("{db}{end}"), format!("{dir}/index{end}"));
    }
}
#[cfg(not(feature = "testing"))]
#[inline(always)]
pub fn on_disk_now(_conn: &rusqlite::Connection) {}
