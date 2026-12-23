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
        leftover_parts(config, &conn, &mut r);
        // Reads on Windows shares left behind after their time limit (file 12 P 3): the
        // running program writes the count; they hold nothing, and end when the computer
        // answers again or TidyDrive restarts.
        match db::setting(&conn, "shares_stuck") {
            Ok(Some(v)) if v != "0" => r.note(&format!(
                "reads on Windows shares stuck after their time limit: {v} (at most {}; they end when the computer answers or TidyDrive restarts)",
                crate::shares::io::MOST_RUNNING
            )),
            _ => r.note("no read on a Windows share is stuck"),
        }
        // The places hidden folders were renamed or moved to (planning AY: doctor shows it).
        match db::hidden_taken(&conn) {
            Ok(t) if t.is_empty() => r.note("no hidden folder was renamed or moved"),
            Ok(t) => r.line(
                true,
                &format!(
                    "hidden folders renamed or moved: {}",
                    t.iter()
                        .map(|(k, v)| format!("{k} -> {}", v.join(", ")))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            ),
            Err(e) => r.line(false, &e.to_string()),
        }
    }
    // T15: the Immich settings file, by its mode and owner only (no address, no key).
    match crate::immich::key::doctor_line(config) {
        None => r.note("Immich is not set up"),
        Some((ok, text)) => r.line(ok, &text),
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

/// Part-files of copies that stopped, which the copy could not prove its own and so left where
/// they are (ruling M2). They are hidden from every page, so they are counted here with their
/// folders: every folder the scans have seen is looked into. Nothing is removed.
fn leftover_parts(config: &Config, conn: &rusqlite::Connection, r: &mut Report) {
    use crate::scan::walk::PART_FILE;
    let Ok(tree) = Tree::open(&config.root.path) else {
        return;
    };
    let dirs: Vec<i64> = match conn
        .prepare(
            "SELECT d.id FROM dirs d JOIN roots r ON r.id=d.root_id WHERE r.path=?1 ORDER BY d.id",
        )
        .and_then(|mut q| {
            q.query_map([config.root.path.to_string_lossy()], |row| row.get(0))?
                .collect::<Result<Vec<i64>, _>>()
        }) {
        Ok(d) => d,
        Err(e) => {
            r.note(&format!("leftover part-files could not be looked for: {e}"));
            return;
        }
    };
    let mut paths = db::Paths::default();
    let (mut files, mut bytes) = (0i64, 0i64);
    let mut folders: Vec<String> = Vec::new();
    for dir in dirs {
        let Ok(names) = paths.names(conn, dir) else {
            continue;
        };
        // A folder gone since the scan is simply not looked into.
        let Ok(folder) = tree.folder(&names) else {
            continue;
        };
        let mut here = 0;
        for name in folder.names().unwrap_or_default() {
            if name.starts_with(PART_FILE)
                && let Ok(f) = folder.stat(&name)
                && f.kind == crate::fsread::Kind::File
            {
                files += 1;
                bytes += f.size;
                here += 1;
            }
        }
        if here > 0 {
            // Control bytes in a name could rewrite the operator's terminal: shown as '?'.
            let path: String = crate::safe::lossy(&names.join(&b'/'))
                .chars()
                .map(|ch| {
                    // Control bytes, and marks that turn the direction of the text around.
                    let turns = matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
                    if ch.is_control() || turns { '?' } else { ch }
                })
                .collect();
            folders.push(if path.is_empty() {
                "the top folder".into()
            } else {
                path
            });
        }
    }
    if files == 0 {
        r.line(
            true,
            "no part-files left by stopped copies in the folders the last scan saw",
        );
        return;
    }
    let mut at = folders
        .iter()
        .take(10)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if folders.len() > 10 {
        let more = folders.len() - 10;
        at.push_str(&format!(
            " and {more} more {}",
            if more == 1 { "folder" } else { "folders" }
        ));
    }
    let one = files == 1;
    let them = if one { "it" } else { "them" };
    let open = if one { "Open it" } else { "Open each one" };
    r.note(&format!(
        "{files} leftover {} ({}), most likely from copies that stopped, in {at}, among the folders the last scan saw. TidyDrive leaves {them}, as it cannot prove {them} its own. {open} and check it before removing it, and only when no copy is running.",
        if one { "part-file" } else { "part-files" },
        crate::safe::size_words(bytes),
    ));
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
