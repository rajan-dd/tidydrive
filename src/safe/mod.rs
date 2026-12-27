//! The safety engine: the only part of TidyDrive that moves files. It moves to the Safe Bin,
//! puts back, and removes for good when the time an item was given is over.
//!
//! The rules it keeps, whatever the pages send:
//! - It moves only what is in a Plan it made itself and handed out by id; never a list of paths.
//! - At least one copy of everything stays, checked again on the disk just before each move.
//!   Two names of one file (hard links) are one copy, not two.
//! - A move is a rename on the same file system, which never replaces anything.
//! - The manifest beside the moved files is written and on the disk before each step, so a
//!   Put back works even without the index, and a crash at any point is finished or undone at
//!   the next start.

pub mod back;
pub mod clock;
pub mod console;
pub mod copy;
pub mod disk;
pub mod failpoint;
pub mod folder;
pub mod history;
pub mod journal;
mod kept;
pub mod leftovers;
pub mod manifest;
pub mod mirror;
pub mod ops;
pub mod plan;
pub mod purge;
pub mod recover;
pub mod reindex;
pub mod run;
pub mod snap;
pub mod spot;
pub mod told;
pub mod transfer;
pub mod unsaved;
mod unsaved_near;
mod unsaved_wait;
pub(crate) mod untold;
pub mod verify;

use crate::config::Config;
use anyhow::{Context, Result};
use clock::Clock;
use disk::Folder;
use history::History;
use rusqlite::Connection;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

/// The hidden folder at the top of the root that holds the Safe Bin.
pub const BIN: &[u8] = crate::scan::walk::SAFE_BIN;

/// Who asks. Only the owner may move an only copy, empty the Safe Bin or use restore points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Owner,
    /// A family member, with the folders (paths below the root) they were given.
    Family {
        id: i64,
        name: String,
        folders: Vec<Vec<u8>>,
    },
    /// The program itself, for the daily removal of what is due.
    System,
}

impl Who {
    pub fn key(&self) -> String {
        match self {
            Who::Owner => "owner".into(),
            Who::Family { id, .. } => format!("family:{id}"),
            Who::System => "system".into(),
        }
    }

    pub fn name(&self, owner: &str) -> String {
        match self {
            Who::Owner => owner.to_string(),
            Who::Family { name, .. } => name.clone(),
            Who::System => "TidyDrive".into(),
        }
    }

    pub fn is_owner(&self) -> bool {
        matches!(self, Who::Owner)
    }

    /// Whether this person may move or put back something at `path`. A folder given as "" or
    /// "/" counts as none here, never as the top folder (`Top::Nothing`).
    pub fn may_touch(&self, path: &[u8]) -> bool {
        match self {
            Who::Owner | Who::System => true,
            Who::Family { folders, .. } => crate::paths::in_folders(
                folders.iter().map(|f| trim_slashes(f)),
                path,
                crate::paths::Top::Nothing,
            ),
        }
    }

    /// `may_touch` by the folders the person has at this moment: they can lose one while a long
    /// run goes on.
    pub fn may_touch_now(&self, conn: &Connection, path: &[u8]) -> Result<bool> {
        Ok(match self {
            Who::Owner | Who::System => true,
            Who::Family { id, .. } => {
                Who::family(conn, *id)?.is_some_and(|now| now.may_touch(path))
            }
        })
    }

    /// A family member as the index knows them now, by id; None when they are gone.
    pub fn family(conn: &Connection, id: i64) -> Result<Option<Who>> {
        Ok(
            crate::auth::family(conn, id)?.map(|(name, folders)| Who::Family {
                id,
                name,
                folders: folders.into_iter().map(String::into_bytes).collect(),
            }),
        )
    }

    /// The person a stored key (`key()`) stands for now: "owner", or "family:<id>" while that
    /// person is still known. None for anything else.
    pub fn from_key(conn: &Connection, key: &str) -> Result<Option<Who>> {
        match key {
            "owner" => Ok(Some(Who::Owner)),
            key => match key
                .strip_prefix("family:")
                .and_then(|n| n.parse::<i64>().ok())
            {
                Some(id) => Who::family(conn, id),
                None => Ok(None),
            },
        }
    }
}

/// How often one person can have folders checked again: so many times in this time.
const ASKS: usize = 4;
const ASKS_IN: std::time::Duration = std::time::Duration::from_secs(20);
/// So many folders whose check somebody waits for are kept.
const WAITING: usize = 500;

pub(crate) fn trim_slashes(p: &[u8]) -> &[u8] {
    let start = p.iter().position(|b| *b != b'/').unwrap_or(p.len());
    let end = p.iter().rposition(|b| *b != b'/').map_or(start, |e| e + 1);
    &p[start..end.max(start)]
}

/// A plain answer of "no", for the person who asked. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub text: String,
    /// The findings (groups) it is about, with a few words each.
    pub groups: Vec<(i64, String)>,
    /// True when the person may not do this at all (a family member), rather than "not now".
    pub not_allowed: bool,
    /// A Stop came too late: what it was for has begun and goes on to its end (planning BQ 4).
    pub begun: bool,
}

impl Refusal {
    pub fn new(text: impl Into<String>) -> Refusal {
        Refusal {
            text: text.into(),
            groups: Vec::new(),
            not_allowed: false,
            begun: false,
        }
    }
    /// The answer to a Stop of something that has begun and goes on to its end.
    pub fn begun(text: impl Into<String>) -> Refusal {
        Refusal {
            begun: true,
            ..Refusal::new(text)
        }
    }
    pub fn not_allowed(text: impl Into<String>) -> Refusal {
        Refusal {
            text: text.into(),
            groups: Vec::new(),
            not_allowed: true,
            begun: false,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
impl std::error::Error for Refusal {}

/// A refusal as an error, to return with `?`.
pub fn refuse<T>(text: impl Into<String>) -> Result<T> {
    Err(Refusal::new(text).into())
}

pub struct Engine {
    pub config: Config,
    pub clock: Arc<dyn Clock>,
    pub history: History,
    /// When the pass after the last actions is due, and when the first of them was (ruling
    /// CO a), in the engine's clock; zeros when none is due.
    settle_at: std::sync::Mutex<(i64, i64)>,
    /// The pass runs now (the Overview says so).
    pub checking: std::sync::atomic::AtomicBool,
    /// Counts the actions, so that a pass sees at once that one came.
    acts: Arc<std::sync::atomic::AtomicU64>,
    /// What holds the lock in this program now, for the words of a refusal (security review
    /// 3a NIT 5): "the change", "the Undo"; none for a Safe Bin run.
    holder: std::sync::Mutex<Option<&'static str>>,
    /// The uploads receiving files in this program (group 3 T5).
    pub(crate) uploads: std::sync::Arc<ops::upload::Uploads>,
    /// The file jobs the start could not finish: the worker does not go on with them. With the
    /// batch, for one that waits only for that (`jobs_freed`).
    pub(crate) jobs_wait: std::sync::Mutex<std::collections::HashMap<i64, Option<String>>>,
    /// The batches this program went through to their end since its start.
    pub(crate) batches_done: std::sync::Mutex<std::collections::HashSet<String>>,
    /// The instant actions that are done on the disk and whose end could not be written yet
    /// (`ops::recover`, `finish_ends`).
    pub(crate) ends_wait: std::sync::Mutex<std::collections::BTreeSet<i64>>,
    /// The next pass does not wait `SETTLE_AFTER`: the marks of an action are behind.
    soon: std::sync::atomic::AtomicBool,
    /// The findings an action touched could not even be taken off the pages in the index: the
    /// number of that action, 0 for none. Until they are right, each request takes them off for
    /// itself (`marks_behind`).
    behind: std::sync::atomic::AtomicU64,
    /// Who asked for a check of folders, and when (`ask_check`).
    asks: std::sync::Mutex<Vec<(String, std::time::Instant)>>,
    /// Who waits for the end of which check (`waits_for`).
    waiting: std::sync::Mutex<Vec<(String, Vec<u8>, std::time::Instant)>>,
    /// The root folder (device, inode) that was seen to be the Archive, and whether the start
    /// waits for it (`crate::mounted`).
    pub(crate) archive: std::sync::Mutex<Option<(i64, i64)>>,
    /// The folder the log said last is not the Archive.
    pub(crate) not_archive: std::sync::Mutex<Option<(i64, i64)>>,
    pub(crate) begun: std::sync::Mutex<crate::mounted::Begun>,
}

/// While it lives, the lock's holder is named (`Engine::holding`).
pub struct Holding<'a>(&'a Engine);

impl Drop for Holding<'_> {
    fn drop(&mut self) {
        *self.0.holder.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// The pass follows the last change of the Archive after this many seconds.
pub const SETTLE_AFTER: i64 = 10;
/// More changes move it on, but never further than this many seconds after the first of them.
pub const SETTLE_LATEST: i64 = 60;

/// Held while anything in the Safe Bin changes, by this program or another on the same index.
pub struct Lock {
    _file: std::fs::File,
}

fn lock_file(config: &Config) -> Result<std::fs::File> {
    let path: PathBuf = config.data_dir.join("safebin.lock");
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .context("cannot open the Safe Bin lock")
}

/// Whether an action holds the Safe Bin lock at this moment.
pub fn action_at_work(config: &Config) -> Result<bool> {
    let file = lock_file(config)?;
    match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(false),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(true),
        Err(e) => Err(e.into()),
    }
}

impl Engine {
    pub fn new(config: &Config, clock: Arc<dyn Clock>) -> Engine {
        unsaved::belongs_in(&config.data_dir);
        Engine {
            history: History::new(&config.data_dir),
            config: config.clone(),
            clock,
            settle_at: std::sync::Mutex::new((0, 0)),
            checking: std::sync::atomic::AtomicBool::new(false),
            acts: Default::default(),
            holder: std::sync::Mutex::new(None),
            uploads: Default::default(),
            jobs_wait: Default::default(),
            batches_done: Default::default(),
            ends_wait: Default::default(),
            soon: Default::default(),
            behind: Default::default(),
            waiting: std::sync::Mutex::default(),
            asks: Default::default(),
            archive: Default::default(),
            not_archive: Default::default(),
            begun: Default::default(),
        }
    }

    /// Names what holds the lock now, until the guard is let go.
    pub fn holding(&self, what: &'static str) -> Holding<'_> {
        *self.holder.lock().unwrap_or_else(|e| e.into_inner()) = Some(what);
        Holding(self)
    }

    /// The words when the lock is held by something else.
    pub fn busy_words(&self) -> String {
        match *self.holder.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(what) => {
                format!("Wait for {what} TidyDrive is making now to finish, then try again.")
            }
            None => "Wait for the move to the Safe Bin to finish, then try again.".into(),
        }
    }

    /// An action changes the Archive: the pass is due `SETTLE_AFTER` seconds from now, and
    /// later when more actions come, but at most `SETTLE_LATEST` after the first.
    pub fn changed_now(&self) {
        self.acts.fetch_add(1, SeqCst);
        let now = self.now();
        let mut at = self.settle_at.lock().unwrap_or_else(|e| e.into_inner());
        if at.1 == 0 {
            at.1 = now;
        }
        at.0 = (now + SETTLE_AFTER).min(at.1 + SETTLE_LATEST);
    }

    /// At the end of an own action: the findings that its row edits touch are right before the
    /// person sees the answer (backlog 18, deploy 2). Each row edit wrote down with itself that
    /// they are owed, so a failure or a stop here only leaves them to the pass, which then
    /// comes at once.
    pub fn marks_now(&self, conn: &rusqlite::Connection) {
        use crate::scan::part::{self, Now};
        // What this request alone took off the pages is over: the lists of the index count now.
        let now = crate::scan::owed::off_here_ends(conn)
            .and_then(|_| crate::scan::owed::marks_late(conn))
            .and_then(|late| match late {
                false => Ok(Now::Right),
                true => reindex::in_one(conn, || part::now(conn, &self.config)),
            });
        // What this wrote is of all that is owed, that of an earlier action too.
        if now.is_ok() {
            self.behind.store(0, SeqCst);
        }
        match now {
            Ok(Now::Right) => {}
            Ok(Now::Reading | Now::Later) => {
                self.changed_now();
                self.settle_soon();
            }
            Err(e) => {
                tracing::warn!(problem = %format!("{e:#}"), "the marks of an action are left to the pass");
                self.changed_now();
                self.settle_soon();
                self.behind.store(self.acts(), SeqCst);
            }
        }
    }

    /// Whether findings that lost a copy are still in the index as if they had not, because that
    /// could not be written (`marks_now`): then nobody reads them from it as they are.
    pub fn marks_behind(&self, conn: &rusqlite::Connection) -> Result<bool> {
        let behind = self.behind.load(SeqCst);
        if behind == 0 {
            return Ok(false);
        }
        let late = crate::scan::owed::marks_late(conn)?;
        if !late {
            // The pass made them right; never over an action that failed meanwhile.
            let _ = (self.behind).compare_exchange(behind, 0, SeqCst, SeqCst);
        }
        Ok(late)
    }

    /// At a start: a stop can have come between the edit of an action and its marks.
    pub fn marks_at_start(&self, conn: &rusqlite::Connection) {
        use crate::scan::owed::{lost_off, marks_late};
        let off = marks_late(conn).and_then(|late| match late {
            false => Ok(()),
            true if failpoint::fails("lost_off") => Err(anyhow::anyhow!("a test made it fail")),
            true => reindex::in_one(conn, || lost_off(conn)),
        });
        if let Err(e) = off {
            tracing::warn!(problem = %format!("{e:#}"), "the findings that lost a copy could not be taken off the pages");
            self.changed_now();
            self.behind.store(self.acts(), SeqCst);
        }
    }

    /// A person (`who`, their key) asked to look at these folders again. A few times in a short
    /// while and no more: each new ask makes the pass that runs begin again.
    pub fn ask_check(
        &self,
        conn: &rusqlite::Connection,
        who: &str,
        folders: &[(&[u8], bool)],
    ) -> Result<crate::scan::owed::Asked> {
        use crate::scan::owed::{Asked, check};
        let asked = check(conn, folders, || self.may_ask_again(who))?;
        if matches!(asked, Asked::Now | Asked::Already) {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            for (path, _) in folders {
                waiting.retain(|(w, p, _)| w != who || p != path);
                waiting.push((who.to_string(), path.to_vec(), std::time::Instant::now()));
            }
            // The oldest go first: a page that lost its question only hears of the end sooner.
            let over = waiting.len().saturating_sub(WAITING);
            waiting.drain(..over);
        }
        if asked == Asked::Now {
            self.changed_now();
            self.settle_soon();
        }
        Ok(asked)
    }

    /// Whether this person asked for a check of this folder in the last hour. Only they are told
    /// that it still waits: to anybody else that would say that something was done there which
    /// they are not shown.
    pub(crate) fn waits_for(&self, who: &str, path: &[u8]) -> bool {
        let waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        (waiting.iter()).any(|(w, p, at)| w == who && p == path && at.elapsed().as_secs() < 3600)
    }

    /// Whether this person asked fewer than `ASKS` times in the last `ASKS_IN`; counts this one.
    fn may_ask_again(&self, who: &str) -> bool {
        let mut asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        asks.retain(|(_, at)| at.elapsed() < ASKS_IN);
        let few = asks.iter().filter(|(w, _)| w == who).count() < ASKS;
        if few {
            asks.push((who.to_string(), std::time::Instant::now()));
        }
        few
    }

    /// The marks of an action are still behind: its pass does not wait for more actions.
    pub fn settle_soon(&self) {
        self.soon.store(true, SeqCst);
    }

    /// Whether the pass is due now; it is then no longer due (the caller runs it). A later
    /// action makes it due again.
    pub fn settle_due(&self) -> bool {
        let mut at = self.settle_at.lock().unwrap_or_else(|e| e.into_inner());
        let soon = self.soon.load(SeqCst);
        let due = at.0 > 0 && (soon || self.now() >= at.0);
        if due {
            self.soon.store(false, SeqCst);
            *at = (0, 0);
        }
        due
    }

    /// Whether actions wait for their pass.
    pub fn settle_waits(&self) -> bool {
        self.settle_at.lock().unwrap_or_else(|e| e.into_inner()).0 > 0
    }

    pub fn acts_counter(&self) -> Arc<std::sync::atomic::AtomicU64> {
        self.acts.clone()
    }

    pub fn acts(&self) -> u64 {
        self.acts.load(SeqCst)
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    pub fn owner(&self) -> &str {
        &self.config.safety.owner_name
    }

    pub fn ask_owner(&self) -> String {
        format!("Ask {}.", self.owner())
    }

    /// The answer when something is outside a family member's folders. It never names the
    /// thing, so trying ids one by one tells nothing about what the Archive holds.
    pub fn not_yours(&self) -> anyhow::Error {
        Refusal::not_allowed(format!("That is not in your folders. {}", self.ask_owner())).into()
    }

    fn lock_file(&self) -> Result<std::fs::File> {
        lock_file(&self.config)
    }

    pub fn lock(&self) -> Result<Lock> {
        let file = self.lock_file()?;
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)?;
        Ok(Lock { _file: file })
    }

    /// The lock, when nothing else holds it now; None when something does (design review of
    /// the handover #15: an instant action never waits behind a long Safe Bin run).
    pub fn try_lock(&self) -> Result<Option<Lock>> {
        let file = self.lock_file()?;
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Lock { _file: file })),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The index, when it opens and reads; None when it is damaged. A lost index is made
    /// again, empty; the Safe Bin part is filled from the manifests at `recover`. (This is a
    /// light look, as it runs often; a clean-up also runs SQLite's full quick check first.)
    pub fn healthy_db(&self) -> Option<Connection> {
        let conn = crate::db::create(&self.config.db_path()).ok()?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .ok()?;
        Some(conn)
    }

    /// The Archive's root folder; refused when it does not look mounted (`crate::mounted`), so
    /// no action, job, purge or start works in the empty folder below its mount.
    pub fn root(&self) -> Result<Folder> {
        let root = Folder::open_path(&self.config.root.path)
            .map_err(|e| anyhow::anyhow!("cannot open the root folder: {e}"))?;
        self.mounted(root)
    }

    /// The Safe Bin folder, made (0700) when `make` is set and it is not there.
    pub fn bin(&self, root: &Folder, make: bool) -> Result<Option<Folder>> {
        match root.open(BIN) {
            Ok(f) => Ok(Some(f)),
            Err(rustix::io::Errno::NOENT) if make => {
                root.make_folder(BIN, 0o700)
                    .map_err(|e| anyhow::anyhow!("cannot make the Safe Bin: {e}"))?;
                root.sync().ok();
                Ok(Some(root.open(BIN).map_err(|e| {
                    anyhow::anyhow!("cannot open the Safe Bin: {e}")
                })?))
            }
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(e) => Err(anyhow::anyhow!("cannot open the Safe Bin: {e}")),
        }
    }

    /// Adds a History line; a History that cannot be written stops the step that wanted it.
    pub fn log(
        &self,
        conn: Option<&Connection>,
        who: &str,
        kind: &str,
        batch: &str,
        text: &str,
        detail: Value,
    ) -> Result<()> {
        self.log_at(self.now(), conn, who, kind, batch, text, detail)
    }

    /// `log` for something done at another time: a line that comes late says when it was done.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn log_at(
        &self,
        at: i64,
        conn: Option<&Connection>,
        who: &str,
        kind: &str,
        batch: &str,
        text: &str,
        detail: Value,
    ) -> Result<()> {
        let written = self.history.add(conn, at, who, kind, batch, text, detail);
        if written.is_err() {
            untold::later();
        }
        written.map(|_| ())
    }
}

/// "1 file", "2,314 files".
pub fn count(n: i64, one: &str, many: &str) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        out.insert(0, '-');
    }
    format!("{out} {}", if n == 1 { one } else { many })
}

/// "1.50 MB", for sentences: the same words as the pages' `size` (words.ts), so that one
/// figure never reads two ways on one screen.
pub fn size_words(bytes: i64) -> String {
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut n = bytes as f64;
    let mut unit = "bytes";
    for next in ["KB", "MB", "GB", "TB"] {
        if n < 1000.0 && unit != "bytes" {
            break;
        }
        n /= 1000.0;
        unit = next;
    }
    let digits = if n >= 100.0 {
        0
    } else if n >= 10.0 {
        1
    } else {
        2
    };
    format!("{n:.digits$} {unit}")
}

/// A date for sentences, in UTC.
pub fn date_words(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|d| d.format("%-d %b %Y").to_string())
        .unwrap_or_default()
}

/// A moment in words: "23 Dec 2026, 07:40".
pub fn when_words(secs: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|t| t.format("%-d %b %Y, %H:%M").to_string())
        .unwrap_or_default()
}

pub fn lossy(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

/// Once an hour: remove from the Safe Bin what is due (announced a day before), let go of old
/// Plans, and once a day let old restore points go.
pub fn start_daily(engine: Arc<Engine>) {
    std::thread::Builder::new()
        .name("safe-bin-daily".into())
        .spawn(move || {
            let mut last_day = String::new();
            loop {
                if let Err(e) = engine.purge_due() {
                    tracing::error!(problem = %e, "safe bin round failed");
                }
                if let Some(conn) = engine.healthy_db() {
                    let _ = run::expire_plans(&conn, engine.now());
                    let today = engine.day_of(engine.now());
                    if today != last_day {
                        if let Err(e) = engine.expire_points(Some(&conn)) {
                            tracing::error!(problem = %e, "restore point round failed");
                        }
                        last_day = today;
                    }
                }
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        })
        .expect("a thread can start");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_folders() {
        let who = Who::Family {
            id: 1,
            name: "A".into(),
            folders: vec![b"Kids/Asha/".to_vec()],
        };
        assert!(who.may_touch(b"Kids/Asha/x.jpg"));
        assert!(who.may_touch(b"Kids/Asha"));
        assert!(!who.may_touch(b"Kids/Ashaa/x.jpg"));
        assert!(!who.may_touch(b"Kids/x.jpg"));
        assert!(Who::Owner.may_touch(b"anything"));
    }

    /// Stage 1 panel (security 2): a folder given as "" or "/" lets a family member move nothing.
    #[test]
    fn family_with_an_empty_folder_may_touch_nothing() {
        let who = Who::Family {
            id: 1,
            name: "A".into(),
            folders: vec![b"".to_vec(), b"/".to_vec()],
        };
        for p in [&b""[..], b"Kids", b"Kids/Asha/x.jpg", b"Owner/x"] {
            assert!(!who.may_touch(p), "{p:?}");
        }
    }

    #[test]
    fn words() {
        assert_eq!(count(2314, "file", "files"), "2,314 files");
        assert_eq!(count(1, "file", "files"), "1 file");
        assert_eq!(count(500, "file", "files"), "500 files");
    }

    /// Hunt-ui 20: sizes in sentences read as the pages write them (words.ts `size`).
    #[test]
    fn sizes_as_the_pages_write_them() {
        assert_eq!(size_words(999), "999 bytes");
        assert_eq!(size_words(3_000), "3.00 KB");
        assert_eq!(size_words(215_000), "215 KB");
        assert_eq!(size_words(4_190_000), "4.19 MB");
        assert_eq!(size_words(12_800_000_000), "12.8 GB");
        assert_eq!(size_words(2_500_000_000_000), "2.50 TB");
    }
}
