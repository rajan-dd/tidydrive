//! `tidydrive doctor`: checks that the set-up is safe, in plain words.

use crate::config::Config;
use crate::fsread::Tree;
use crate::gate::Gate;
use crate::{auth, db, marks};
use anyhow::Result;
use std::ffi::OsStr;
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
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

/// The root may be writable only when the config allows changes; then the user that runs
/// TidyDrive must own the files, or clean-ups are refused (Linux gives the lease that the
/// check before each move needs only to a file's owner, or to root).
fn root_mount(config: &Config, tree: &Tree, read_only: bool, r: &mut Report) {
    match (read_only, config.root.require_read_only) {
        (true, true) => r.line(true, "the root folder is on a read-only mount"),
        (true, false) => r.note(
            "the root folder is on a read-only mount, though the config allows changes: nothing can be cleaned up",
        ),
        (false, true) => r.line(
            false,
            "the root folder is on a mount that can be written, but require_read_only = true",
        ),
        (false, false) => {
            r.line(true, "the root folder can be written, as clean-ups need");
            owner(config, tree, r);
        }
    }
}

/// Whether this user can write in the root folder, and owns what is directly in it (not the
/// whole tree). The root folder itself may belong to someone else.
fn owner(config: &Config, tree: &Tree, r: &mut Report) {
    let me = rustix::process::geteuid().as_raw();
    if me == 0 {
        r.note("run as root, so file ownership was not checked: run doctor as the user the service runs as (under the shipped service file, root too must own the files)");
        return;
    }
    let can_write = rustix::fs::accessat(
        rustix::fs::CWD,
        &config.root.path,
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .is_ok();
    r.line(
        can_write,
        &format!("user {me} can write in the root folder (the Safe Bin is made there)"),
    );
    let names = match tree.folder(&[]).and_then(|f| f.names()) {
        Ok(n) => n,
        Err(e) => return r.line(false, &format!("the root folder cannot be listed: {e}")),
    };
    let (mut mine, mut others) = (0, 0);
    for name in &names {
        if [b".zfs".as_slice(), b".tidydrive-safebin", b"lost+found"].contains(&name.as_slice()) {
            continue;
        }
        match std::fs::symlink_metadata(config.root.path.join(OsStr::from_bytes(name))) {
            Ok(m) if m.uid() == me => mine += 1,
            Ok(_) => others += 1,
            Err(_) => {}
        }
    }
    if others > 0 && mine == 0 {
        r.line(
            false,
            &format!("everything directly in the root folder belongs to another user than {me}: clean-ups are refused for files this user does not own"),
        );
    } else if others > 0 {
        r.note(&format!(
            "things directly in the root folder that another user owns: {others}. Clean-ups are refused for files this user does not own"
        ));
    } else {
        r.note(
            "what is directly in the root folder is this user's; deeper files were not looked at",
        );
    }
}

/// Prints every check; the answer is how many failed.
pub fn run(config: &Config, config_path: &Path) -> Result<u32> {
    let mut r = Report { bad: 0 };
    match Tree::open(&config.root.path) {
        Err(e) => r.line(false, &format!("the root folder cannot be opened: {e}")),
        Ok(tree) => match tree.is_read_only() {
            Ok(read_only) => root_mount(config, &tree, read_only, &mut r),
            Err(e) => r.line(false, &format!("the root mount cannot be checked: {e}")),
        },
    }
    if let Ok(tree) = Tree::open(&config.root.path)
        && config.db_path().exists()
        && let Ok(conn) = crate::db::open(&config.db_path())
        && let Err(e) = crate::mounted::for_scan(&conn, config, &tree)
    {
        r.line(false, &e.to_string());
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
        bin_waits(&conn, &mut r);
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
    // As the owner set it on the page; without an index the config file's counts.
    let window = match config.db_path().exists() {
        true => {
            crate::db::open(&config.db_path()).and_then(|conn| crate::quiet::window(&conn, config))
        }
        false => Err(anyhow::anyhow!("no index yet")),
    }
    .or_else(|_| crate::quiet::of_config(config))?;
    gate.set_pause(window.unwrap_or(crate::quiet::NONE));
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
        None => r.note(&match window {
            Some((from, to)) => format!(
                "the nightly pause is off now; it runs {} to {}",
                from.format("%H:%M"),
                to.format("%H:%M")
            ),
            None => "there is no nightly pause".into(),
        }),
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

/// The words of the command that takes restore points, as far as they can be looked at without
/// running it: the program and the files it names are here. The helper may be a file here, or run
/// on another computer through ssh, when the command ends in that computer's address. No address
/// is said. Err: what is wrong.
fn helper_command(words: &[String]) -> Result<String, String> {
    use std::path::Path;
    let program = words.first().map(String::as_str).unwrap_or("");
    if !can_be_run(program) {
        // Never a whole command line in one word, which may hold the address.
        let plain = Path::new(program).is_absolute() && !program.contains([' ', '@']);
        return Err(format!(
            "the snapshot helper's program{} is not here, or cannot be run",
            if plain {
                format!(", {program},")
            } else {
                String::new()
            }
        ));
    }
    if Path::new(program).file_name().is_none_or(|n| n != "ssh") {
        let helper = Path::new(words.last().map(String::as_str).unwrap_or(""));
        return if helper.is_absolute() && helper.exists() {
            Ok(format!("the snapshot helper is {}", helper.display()))
        } else {
            Err(
                if helper.is_absolute() && !helper.to_string_lossy().contains([' ', '@']) {
                    format!("the snapshot helper {} is not here", helper.display())
                } else {
                    "the snapshot helper's command does not end in a file that is here".into()
                },
            )
        };
    }
    // ssh's options that take a value, in the same word or the next one.
    const WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
    let mut files: Vec<String> = Vec::new();
    let mut server = None;
    let mut rest = words[1..].iter();
    while let Some(word) = rest.next() {
        let Some(flags) = word.strip_prefix('-') else {
            server = Some(word.as_str());
            break;
        };
        let Some(at) = flags.find(|c| WITH_VALUE.contains(c)) else {
            continue;
        };
        let value = match &flags[at + 1..] {
            "" => rest.next().cloned().unwrap_or_default(),
            joined => joined.to_string(),
        };
        match &flags[at..at + 1] {
            "i" | "F" => files.push(value),
            "o" => {
                let (name, file) = value.split_once(['=', ' ']).unwrap_or((&value, ""));
                if ["identityfile", "userknownhostsfile"]
                    .contains(&name.trim().to_ascii_lowercase().as_str())
                {
                    files.push(file.trim().to_string());
                }
            }
            _ => {}
        }
    }
    if server.is_none_or(|s| s.is_empty() || s.contains('/')) {
        return Err("the snapshot helper goes through ssh, but its command names no server".into());
    }
    // A file this user may not look for is not said to be gone.
    if let Some(gone) = files
        .iter()
        .find(|f| Path::new(f).is_absolute() && matches!(Path::new(f).try_exists(), Ok(false)))
    {
        return Err(format!(
            "the snapshot helper goes through ssh, but its file {gone} is not here"
        ));
    }
    Ok("the snapshot helper runs on another computer through ssh, and the files its command names are here".into())
}

/// Whether a program of this name can be started here: by its path, or found on PATH.
fn can_be_run(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |p: &std::path::Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return runs(std::path::Path::new(program));
    }
    !program.is_empty()
        && std::env::var_os("PATH")
            .is_some_and(|all| std::env::split_paths(&all).any(|dir| runs(&dir.join(program))))
}

/// What of the Safe Bin could not be finished: whole batches and jobs, and items that cannot be
/// removed. Everything else goes on.
fn bin_waits(conn: &rusqlite::Connection, r: &mut Report) {
    use crate::safe::manifest::{CANNOT_GO, REST_STAYS};
    let looked = (|| -> Result<(Vec<String>, i64, Option<String>)> {
        let waits = crate::safe::recover::waiting(conn)?.into_values().collect();
        let (items, first) = conn.query_row(
            "SELECT count(*),min(CAST(path AS TEXT)||': '||coalesce(held,'its removal is not finished')) FROM bin_items
              WHERE state='purging' OR (state='in_bin' AND (substr(held,1,length(?1))=?1 OR substr(held,1,length(?2))=?2))",
            [CANNOT_GO, REST_STAYS],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((waits, items, first))
    })();
    match looked {
        Ok((waits, items, first)) => {
            for words in &waits {
                r.line(false, words);
            }
            if let Some(first) = first {
                r.line(
                    false,
                    &format!(
                        "{} in the Safe Bin cannot be removed now, and the rest goes on. {first}",
                        crate::safe::count(items, "item", "items")
                    ),
                );
            } else if waits.is_empty() {
                r.line(true, "nothing in the Safe Bin waits to be finished");
            }
        }
        Err(e) => r.line(
            false,
            &format!("what waits in the Safe Bin cannot be read: {e}"),
        ),
    }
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
        match helper_command(&s.snapshot_helper) {
            Ok(text) => r.line(
                true,
                &format!(
                    "{text}. Whether it answers and restore points can be taken was not checked"
                ),
            ),
            Err(text) => r.line(false, &text),
        }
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
