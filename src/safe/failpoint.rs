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
