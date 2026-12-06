//! `tidydrive doctor`: checks that the set-up is safe, in plain words.

use crate::config::Config;
use crate::fsread::Tree;
use crate::gate::Gate;
use crate::{auth, db, marks};
use anyhow::Result;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Below this the index and the exports may not fit.
const LOW_SPACE: u64 = 2_000_000_000;

struct Report {
    bad: u32,
}

impl Report {
    fn line(&mut self, ok: bool, text: &str) {
        println!("{} {text}", if ok { "[ok]     " } else { "[PROBLEM]" });
        if !ok {
            self.bad += 1;
        }
    }
    fn note(&self, text: &str) {
        println!("[note]    {text}");
    }
}

fn mode_of(path: &Path) -> Option<u32> {
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

/// Prints every check; the answer is how many failed.
pub fn run(config: &Config, config_path: &Path) -> Result<u32> {
    let mut r = Report { bad: 0 };
    match Tree::open(&config.root.path) {
        Err(e) => r.line(false, &format!("the root folder cannot be opened: {e}")),
        Ok(tree) => match tree.is_read_only() {
            Ok(true) => r.line(true, "the root folder is on a read-only mount"),
            Ok(false) => r.line(false, "the root folder is on a mount that can be written"),
            Err(e) => r.line(false, &format!("the root mount cannot be checked: {e}")),
        },
    }
    if rustix::process::geteuid().is_root() {
        r.note("running as root; use a normal user unless it cannot read the files");
    }
    for addr in &config.bind {
        match TcpListener::bind(addr) {
            Ok(_) => r.line(true, &format!("{addr} can be used")),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => r.line(
                true,
                &format!("{addr} is in use (by TidyDrive, if it is running)"),
            ),
            Err(e) => r.line(false, &format!("{addr} cannot be used: {e}")),
        }
        let in_range = config.allowed_cidrs.iter().any(|c| c.contains(&addr.ip()));
        r.line(in_range, &format!("{addr} is inside an allowed network"));
    }
    for (path, want, what) in [
        (config.data_dir.clone(), 0o700, "the data folder"),
        (config.export_dir(), 0o700, "the exports folder"),
        (config.db_path(), 0o600, "the index"),
        (config_path.to_path_buf(), 0o600, "the config file"),
    ] {
        match mode_of(&path) {
            Some(mode) => r.line(
                mode & !want == 0,
                &format!("{what} has mode {mode:04o} (at most {want:04o})"),
            ),
            None => r.line(false, &format!("{what} is missing")),
        }
    }
    if config.db_path().exists() {
        let conn = db::open(&config.db_path())?;
        let state: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        r.line(state == "ok", &format!("the index checks out: {state}"));
        let set = auth::has_password(&conn).unwrap_or(false);
        r.line(
            set,
            if set {
                "a password is set"
            } else {
                "no password is set (tidydrive set-password)"
            },
        );
    }
    if config.marks_path().exists() {
        let path = config.marks_path();
        match marks::count_in_file(&path) {
            Ok(n) => r.line(
                mode_of(&path).is_some_and(|m| m & !0o600 == 0),
                &format!("the Protect marks file is private and holds {n} marks"),
            ),
            Err(e) => r.line(
                false,
                &format!("the Protect marks file cannot be read: {e}"),
            ),
        }
    } else {
        r.note("there is no Protect marks file yet; the program writes it at its first start");
    }
    if let Ok(st) = rustix::fs::statvfs(&config.data_dir) {
        let free = st.f_bavail.saturating_mul(st.f_frsize);
        r.line(
            free >= LOW_SPACE,
            &format!("{:.1} GB free for the index and exports", free as f64 / 1e9),
        );
    }
    let gate = Gate::new(config.schedule()?);
    match config.check_clock_zone() {
        Ok(()) => r.line(
            true,
            &format!(
                "the clock says {}",
                chrono::Local::now().format("%a %H:%M, UTC%:z")
            ),
        ),
        Err(e) => r.line(false, &e.to_string()),
    }
    match gate.paused_until() {
        Some(until) => r.note(&format!(
            "the nightly pause is on until {}",
            until.format("%H:%M")
        )),
        None => r.note(&format!(
            "the nightly pause is off now; it runs {} to {}",
            config.pause.start, config.pause.end
        )),
    }
    r.note(&format!(
        "reading speed right now: at most {:.0} MB/s",
        gate.rate_now() / 1e6
    ));
    safety(config, &mut r);
    Ok(r.bad)
}

/// The Safe Bin: whether anything can be moved, and why not.
fn safety(config: &Config, r: &mut Report) {
    let s = &config.safety;
    match crate::safe::disk::Folder::open_path(&config.root.path).and_then(|f| f.is_read_only()) {
        Ok(true) => r.note("the root is read-only: nothing can be moved to the Safe Bin (Put back too waits for changes to be allowed)"),
        Ok(false) => r.note("the root can be changed: clean-ups to the Safe Bin are possible"),
        Err(_) => {}
    }
    if s.snapshots == "off" {
        r.note("restore points are off (safety.snapshots = \"off\")");
    } else if s.snapshot_helper.is_empty() {
        r.note("no snapshot helper is set up (safety.snapshot_helper): every clean-up is refused until there is one");
    } else {
        let helper =
            std::path::Path::new(s.snapshot_helper.last().map(String::as_str).unwrap_or(""));
        r.line(
            helper.is_absolute() && helper.exists(),
            &format!("the snapshot helper is {}", helper.display()),
        );
    }
    let history = config.data_dir.join(crate::safe::history::FILE);
    if history.exists() {
        match crate::safe::history::History::new(&config.data_dir).read_all() {
            Ok((lines, check)) if check.problems.is_empty() => r.line(
                true,
                &format!("History has {} lines and none was changed", lines.len()),
            ),
            Ok((_, check)) => r.line(false, &format!("History: {}", check.problems.join(" "))),
            Err(e) => r.line(false, &format!("History cannot be read: {e}")),
        }
    }
    if crate::safe::clock::TEST_BUILD {
        r.note("THIS IS A TEST BUILD, with a test clock and failpoints: never use it for real");
    }
}
