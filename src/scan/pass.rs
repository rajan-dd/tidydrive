//! The pass after TidyDrive's own actions (backlog 18): it lists again the folders the actions
//! changed (`owed`), reads the new files that could be copies, and works out the findings, all
//! in place on the last finished scan. It writes no row in `runs`, so no page waits for it: the
//! findings change in short writes, the ones that lost a copy first (`put_findings`).
//!
//! It never makes anything wait (ruling CO d). It holds the index only for the write of one
//! folder, or of a batch of hashes; the findings are worked out on a connection that can only
//! read, in temporary tables that stand in for the real ones, and only what is different is
//! written, block by block. It ends at once when an action or a job comes, or a pause begins: what
//! is listed and read stays, and the next pass goes on from there.
//!
//! No action can be in the middle of its disk step while a folder is written: every action
//! writes its folders down first (`owed::changed`), and each write here looks for one that is
//! newer than the pass, in its own transaction, and then writes nothing.

use super::walk::{self, Found};
use super::{folders, groups, owed, part};
use crate::config::Config;
use crate::db::{self, Paths};
use crate::fsread::{Facts, HashKind, HashOutcome, Kind, ReadError, Tree, hash_file};
use crate::gate::{Gate, GiveWay};
use crate::homes;
use crate::safe::reindex::{self, in_one};
use anyhow::{Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// More changed folders than this part of all of them, and a whole scan is owed at night too.
const MANY_PART: i64 = 5;
/// Fewer than this are never "many".
const MANY_LEAST: i64 = 1000;
/// Rows written at a time where more than one write would do as well.
const BATCH: usize = 2000;
/// So many files that are gone are taken out of the index in one write.
const EMPTIED: usize = 10_000;

/// The question whether to give way.
pub type Ask = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Ended {
    /// Everything that was due is done.
    Done,
    /// The changed folders are listed; reading and findings are still due.
    Listed,
    /// Something else came; the rest is still written down.
    GaveWay,
    /// There is no finished scan to work on, or a scan is going on.
    NotNow,
}

/// The pass has to end now (an action, a job, a pause or the program's stop).
#[derive(Debug)]
struct Give;
impl std::fmt::Display for Give {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the pass gives way")
    }
}
impl std::error::Error for Give {}

struct Pass<'a> {
    conn: &'a Connection,
    config: &'a Config,
    gate: &'a Gate,
    tree: Tree,
    root_id: i64,
    /// The last finished scan: the pass works on its rows.
    done: i64,
    /// The newest folder written down when the pass began.
    upto: i64,
    ask: Ask,
    paths: Paths,
    /// This pass only looks at files again that were too new to be read, and no row that the
    /// findings rest on is another one so far: then they need not be worked out again.
    same: bool,
    /// The folders another name of a file sent this pass to: each only once, as two folders
    /// with a file that is being written would else send it to and fro for ever.
    sent: std::cell::RefCell<std::collections::HashSet<i64>>,
    took: std::cell::Cell<Took>,
}

/// Where a long pass spent its time, for the log: figures only.
#[derive(Default, Clone, Copy)]
struct Took {
    /// Everything was worked out, not only what changed.
    all: bool,
    /// The marks of an own action, before its folders were listed.
    first: Duration,
    list: Duration,
    read: Duration,
    work_out: Duration,
    put: Duration,
    /// The longest time another writer had to wait for it.
    longest_write: Duration,
}

/// A pass shorter than this leaves no line in the log.
const LONG: Duration = Duration::from_secs(2);

/// Runs one pass. `busy`: a job waits for the worker or an action has begun.
pub fn run(conn: &Connection, config: &Config, gate: &Gate, upto: i64, busy: Ask) -> Result<Ended> {
    go(conn, config, gate, upto, busy, false)
}

/// Only the first part of a pass: the changed folders are listed, so the names of files that a
/// drive copy brought are in the index at once. No file is read, and the rest stays due.
pub fn list_only(
    conn: &Connection,
    config: &Config,
    gate: &Gate,
    upto: i64,
    busy: Ask,
) -> Result<Ended> {
    go(conn, config, gate, upto, busy, true)
}

fn go(
    conn: &Connection,
    config: &Config,
    gate: &Gate,
    upto: i64,
    busy: Ask,
    only_list: bool,
) -> Result<Ended> {
    let last: Option<(i64, i64, String, i64)> = conn
        .query_row(
            "SELECT root_id,generation,state,root_dev FROM runs ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((root_id, done, state, dev)) = last else {
        return Ok(Ended::NotNow);
    };
    if state != "done" || root_id != super::root_id(conn, config)? {
        return Ok(Ended::NotNow);
    }
    if gate.user_paused() || gate.in_pause_window() {
        return Ok(Ended::GaveWay);
    }
    let ask = newer_or_busy(config, upto, busy)?;
    let _way = GiveWay::new(ask.clone());
    let tree = Tree::open(&config.root.path)
        .map_err(|e| anyhow::anyhow!("cannot open the root folder ({e}); is it mounted?"))?;
    if tree.dev != dev {
        owed::owe(conn, owed::NEW_DISK, true)?;
        return Ok(Ended::NotNow);
    }
    crate::mounted::for_scan(conn, config, &tree)?;
    let mut pass = Pass {
        conn,
        config,
        gate,
        tree,
        root_id,
        done,
        upto,
        ask,
        paths: Paths::default(),
        same: false,
        sent: Default::default(),
        took: Default::default(),
    };
    let ended = if only_list {
        let began = db::now();
        pass.take_list()
            .and_then(|()| pass.list(began))
            .map(|()| Ended::Listed)
    } else {
        pass.all().map(|()| Ended::Done)
    };
    match ended {
        Ok(how) => Ok(how),
        Err(e) if gives_way(&e) => Ok(Ended::GaveWay),
        Err(e) => Err(e),
    }
}

fn gives_way(e: &anyhow::Error) -> bool {
    e.is::<Give>()
        || e.is::<crate::gate::Stopped>()
        || e.downcast_ref::<ReadError>() == Some(&ReadError::Stopped)
        || matches!(
            e.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(f, _))
                if f.code == rusqlite::ErrorCode::OperationInterrupted
        )
}

/// Whether to give way, asked very often: `busy` each time, the index for a folder written down
/// since the pass began a few times a second. Once true it stays true.
fn newer_or_busy(config: &Config, upto: i64, busy: Ask) -> Result<Ask> {
    struct Look {
        conn: Connection,
        at: Instant,
        gave: bool,
    }
    let look = Mutex::new(Look {
        conn: db::open(&config.db_path())?,
        at: Instant::now(),
        gave: false,
    });
    Ok(Arc::new(move || {
        let mut l = look.lock().unwrap_or_else(|e| e.into_inner());
        if l.gave || busy() {
            l.gave = true;
        } else if l.at.elapsed() > Duration::from_millis(300) {
            l.at = Instant::now();
            l.gave = owed::newest(&l.conn).is_ok_and(|n| n > upto);
        }
        l.gave
    }))
}

impl Pass<'_> {
    fn all(&mut self) -> Result<()> {
        let began = db::now();
        let start = Instant::now();
        if owed::rows_first(self.conn)? && groups::is_settled(self.conn, &self.config.root)? {
            // An own action of many files left its rows as the disk is: its marks need not wait
            // until its folders are listed, which goes at an easy pace.
            self.read()?;
            self.findings(false)?;
            self.took(|t| t.first = start.elapsed());
        }
        let at = Instant::now();
        self.take_list()?;
        self.list(began)?;
        self.took(|t| t.list = at.elapsed());
        if self.same || self.nothing_new()? {
            // A file that is written all the time would else start all of this for ever.
            return self.write(|| owed::findings_done(self.conn));
        }
        let at = Instant::now();
        self.read()?;
        self.took(|t| t.read = at.elapsed());
        self.findings(true)?;
        let (t, all) = (self.took.get(), start.elapsed());
        if all > LONG {
            tracing::info!(
                seconds = all.as_secs_f32(),
                first = t.first.as_secs_f32(),
                list = t.list.as_secs_f32(),
                read = t.read.as_secs_f32(),
                work_out = t.work_out.as_secs_f32(),
                put = t.put.as_secs_f32(),
                longest_write = t.longest_write.as_secs_f32(),
                all = t.all,
                "a long pass"
            );
        }
        Ok(())
    }

    fn took(&self, note: impl FnOnce(&mut Took)) {
        let mut t = self.took.get();
        note(&mut t);
        self.took.set(t);
    }

    /// Between two steps.
    fn check(&self) -> Result<()> {
        if (self.ask)() || self.gate.stopping() || self.gate.user_paused() {
            return Err(Give.into());
        }
        Ok(())
    }

    /// One short write, unless an action has begun since: what was seen on the disk may then
    /// already be old.
    fn write<T>(&self, edit: impl FnOnce() -> Result<T>) -> Result<T> {
        self.check()?;
        let mut held = Instant::now();
        let out = in_one(self.conn, || {
            // Asked again now that nobody else can write: an action can have begun while this
            // waited for its turn.
            held = Instant::now();
            self.check()?;
            if owed::newest(self.conn)? > self.upto {
                return Err(Give.into());
            }
            edit()
        });
        self.took(|t| t.longest_write = t.longest_write.max(held.elapsed()));
        out
    }

    // ---- Which folders ----

    /// The folders written down become folders of the index that are not listed yet, so the
    /// index itself says what is left when the pass has to end.
    fn take_list(&mut self) -> Result<()> {
        self.same = self.write(|| {
            let same = owed::only_later(self.conn)?;
            // The top too, each time: TidyDrive makes folders of its own there (the Safe Bin).
            self.conn
                .prepare_cached(
                    "UPDATE dirs SET walked=0 WHERE root_id=?1 AND parent_id=0 AND generation=?2",
                )?
                .execute([self.root_id, self.done])?;
            let now = db::now();
            for e in owed::due(self.conn, self.upto, now)? {
                let Some((dir, deep)) = self.place(&e)? else {
                    continue;
                };
                let sql = if deep {
                    "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d
                       JOIN b ON d.parent_id=b.id)
                     UPDATE dirs SET walked=0 WHERE id IN (SELECT id FROM b) AND generation=?2"
                } else {
                    "UPDATE dirs SET walked=0 WHERE id=?1 AND generation=?2"
                };
                self.conn.prepare_cached(sql)?.execute([dir, self.done])?;
            }
            owed::taken(self.conn, self.upto, now)?;
            let (some, all): (i64, i64) = self.conn.query_row(
                "SELECT (SELECT count(*) FROM dirs WHERE generation=?1 AND walked=0),
                        (SELECT count(*) FROM dirs WHERE generation=?1)",
                [self.done],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if some > MANY_LEAST && some > all / MANY_PART {
                owed::owe(self.conn, owed::MANY, false)?;
            }
            Ok(same)
        })?;
        Ok(())
    }

    fn live(&self, dir: i64) -> Result<bool> {
        let mut at = dir;
        for _ in 0..10_000 {
            let up: Option<i64> = self
                .conn
                .prepare_cached("SELECT parent_id FROM dirs WHERE id=?1 AND generation=?2")?
                .query_row([at, self.done], |r| r.get(0))
                .optional()?;
            match up {
                None => return Ok(false),
                Some(0) => return Ok(true),
                Some(up) => at = up,
            }
        }
        Ok(false)
    }

    /// The folder of the index an entry means: the folder itself wherever it is now, what is at
    /// its path, or the nearest folder above that the index has (which then finds the rest).
    fn place(&self, e: &owed::Entry) -> Result<Option<(i64, bool)>> {
        if let Some(dir) = e.dir
            && self.live(dir)?
        {
            return Ok(Some((dir, e.deep)));
        }
        let mut path: &[u8] = &e.path;
        loop {
            if let Some(dir) = db::dir_at(self.conn, self.root_id, path)?
                && self.live(dir)?
            {
                return Ok(Some((dir, e.deep && path == e.path)));
            }
            if path.is_empty() {
                return Ok(None);
            }
            path = path
                .iter()
                .rposition(|b| *b == b'/')
                .map_or(&b""[..], |cut| &path[..cut]);
        }
    }

    // ---- Listing ----

    fn list(&mut self, began: i64) -> Result<()> {
        loop {
            let todo: Vec<(i64, i64)> = self
                .conn
                .prepare_cached(
                    "SELECT id,depth FROM dirs WHERE generation=?1 AND walked=0 ORDER BY id LIMIT 200",
                )?
                .query_map([self.done], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            if todo.is_empty() {
                return self.write(|| {
                    owed::rows_listed(self.conn)?;
                    owed::listed_at(self.conn, began)
                });
            }
            for (dir, depth) in todo {
                self.check()?;
                // Its folder above was listed meanwhile and it was not there any more.
                if self.live(dir)? {
                    self.list_one(dir, depth)?;
                } else {
                    self.same = false;
                    self.empty(dir)?;
                    self.write(|| {
                        self.missing(dir)?;
                        self.folder_gone(dir)
                    })?;
                }
            }
        }
    }

    fn list_one(&mut self, dir: i64, depth: i64) -> Result<()> {
        self.paths = Paths::default();
        let names = self.paths.names(self.conn, dir)?;
        crate::safe::failpoint::slow("pass_folder");
        let seen = match self.look(&names, dir, depth) {
            Ok(seen) => seen,
            Err(ReadError::Stopped) => return Err(Give.into()),
            Err(e) if names.is_empty() => bail!("cannot read the root folder ({e})"),
            // Not there, or not to be read: the folder above says which when it is listed.
            Err(e) => {
                self.same &= self.not_listed(dir, &names, e)?;
                return Ok(());
            }
        };
        let (found, whole, mtime_ns) = seen;
        if names.is_empty() && found.is_empty() && self.holds_something(dir)? {
            bail!("{}", crate::mounted::NOTHING_THERE);
        }
        for gone in self.not_among(dir, &found)? {
            self.empty(gone)?;
        }
        let path = names.join(&b'/');
        let same = self.write(|| self.put(dir, &path, found, whole, mtime_ns))?;
        self.same &= same;
        crate::safe::failpoint::hit("pass_listed");
        Ok(())
    }

    /// One folder as it is on the disk now.
    fn look(
        &self,
        names: &[Vec<u8>],
        dir: i64,
        depth: i64,
    ) -> std::result::Result<(Vec<Found>, bool, i64), ReadError> {
        self.gate.before_stat()?;
        let folder = self.tree.folder(names)?;
        let before = folder.facts()?;
        if before.dev != self.tree.dev {
            return Err(ReadError::Other(0));
        }
        let mut found = Vec::new();
        for name in folder.names()? {
            if let Some(e) = walk::entry(&folder, self.gate, self.tree.dev, dir, depth, name)? {
                found.push(e);
            }
        }
        let after = folder.facts()?;
        let whole = after.mtime_ns == before.mtime_ns && after.ctime_ns == before.ctime_ns;
        Ok((found, whole, after.mtime_ns))
    }

    fn holds_something(&self, dir: i64) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE dir_id=?1 AND generation=?2 AND status<>'gone')
                 OR EXISTS(SELECT 1 FROM dirs WHERE parent_id=?1 AND generation=?2)",
            [dir, self.done],
            |r| r.get(0),
        )?)
    }

    /// A folder that could not be read: gone with all below it, or skipped as a scan skips it
    /// (what the index held below it is then not gone, but not read).
    /// True when it could not be read before either.
    fn not_listed(&self, dir: i64, names: &[Vec<u8>], e: ReadError) -> Result<bool> {
        let there = self.tree.folder(&names[..names.len() - 1]).and_then(|f| {
            f.stat(&names[names.len() - 1])
                .map(|facts| facts.kind == Kind::Folder)
        });
        let unread = match there {
            Ok(folder) => folder,
            Err(why) => why != ReadError::Moved,
        };
        if !unread {
            self.empty(dir)?;
        }
        self.write(|| {
            let up: i64 =
                self.conn
                    .query_row("SELECT parent_id FROM dirs WHERE id=?1", [dir], |r| {
                        r.get(0)
                    })?;
            if !unread {
                self.missing(dir)?;
                self.folder_gone(dir)?;
                self.conn
                    .execute("UPDATE dirs SET walked=0 WHERE id=?1", [up])?;
                return Ok(false);
            }
            let before: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM skipped WHERE dir_id=?1 AND name=?2)",
                params![up, names[names.len() - 1]],
                |r| r.get(0),
            )?;
            let reason = if e == ReadError::Denied {
                "no_permission"
            } else {
                "error"
            };
            self.not_read_inside(dir, reason)?;
            self.conn.execute(
                "INSERT INTO skipped(dir_id,name,reason,generation) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(dir_id,name) DO UPDATE SET reason=?3, generation=?4",
                params![up, names[names.len() - 1], reason, self.done],
            )?;
            self.conn.execute(
                "UPDATE dirs SET walked=1, listed_whole=0 WHERE id=?1",
                [dir],
            )?;
            owed::row_changed(self.conn, up)?;
            if !before {
                owed::owe(self.conn, owed::NOT_LISTED, false)?;
            }
            Ok(before)
        })
    }

    /// The rows of one folder become what was seen: files and folders that are not there are
    /// gone, new folders are listed next, and a file that is new or changed reads "not checked
    /// yet" until the findings know it. True when nothing changed that the findings rest on.
    fn put(
        &self,
        dir: i64,
        path: &[u8],
        found: Vec<Found>,
        whole: bool,
        mtime_ns: i64,
    ) -> Result<bool> {
        let mut as_before = true;
        let (conn, done) = (self.conn, self.done);
        let fresh_s = self.config.scan.fresh_minutes as i64 * 60;
        let now_ns = chrono::Local::now().timestamp_nanos_opt().unwrap_or(0);
        // With its hash, a file is known as it is, however new.
        let known: std::collections::HashSet<i64> = conn
            .prepare_cached(
                "SELECT id FROM files WHERE dir_id=?1 AND generation=?2 AND full_hash IS NOT NULL
                    AND status IN ('ok','added')",
            )?
            .query_map([dir, done], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut had: std::collections::HashMap<Vec<u8>, (i64, String, Facts)> = conn
            .prepare_cached(
                "SELECT name,id,status,size,mtime_ns,ctime_ns,dev,ino,nlink FROM files
                  WHERE dir_id=?1 AND generation=?2 AND status<>'gone'",
            )?
            .query_map([dir, done], |r| {
                Ok((
                    r.get(0)?,
                    (
                        r.get(1)?,
                        r.get(2)?,
                        Facts {
                            size: r.get(3)?,
                            mtime_ns: r.get(4)?,
                            ctime_ns: r.get(5)?,
                            dev: r.get(6)?,
                            ino: r.get(7)?,
                            nlink: r.get(8)?,
                            kind: Kind::File,
                        },
                    ),
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut had_dirs: std::collections::HashMap<Vec<u8>, i64> = conn
            .prepare_cached("SELECT name,id FROM dirs WHERE parent_id=?1 AND generation=?2")?
            .query_map([dir, done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let not_read: std::collections::HashSet<Vec<u8>> = conn
            .prepare_cached(
                "SELECT name FROM skipped WHERE dir_id=?1 AND reason IN ('no_permission','error')",
            )?
            .query_map([dir], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let left_out = || -> Result<std::collections::BTreeSet<Vec<u8>>> {
            Ok(conn
                .prepare_cached("SELECT name FROM skipped WHERE dir_id=?1")?
                .query_map([dir], |r| r.get(0))?
                .collect::<Result<_, _>>()?)
        };
        // Both decide whether this folder can be a whole copy of another one.
        let had_left_out = left_out()?;
        let was_whole: bool = conn
            .prepare_cached("SELECT listed_whole FROM dirs WHERE id=?1")?
            .query_row([dir], |r| r.get(0))?;
        as_before &= was_whole == whole;
        conn.prepare_cached("DELETE FROM skipped WHERE dir_id=?1")?
            .execute([dir])?;
        // This folder can be read now.
        let readable_now = conn
            .prepare_cached(
                "DELETE FROM skipped WHERE (dir_id,name)=(SELECT parent_id,name FROM dirs WHERE id=?1)",
            )?
            .execute([dir])?
            > 0;
        if readable_now {
            conn.prepare_cached(
                "INSERT INTO changed_rows(dir) SELECT parent_id FROM dirs WHERE id=?1
                 ON CONFLICT(dir) DO NOTHING",
            )?
            .execute([dir])?;
            // While it could not be read, nobody looked at the folders below it either.
            conn.prepare_cached(
                "WITH RECURSIVE b(id) AS (SELECT id FROM dirs WHERE parent_id=?1
                   UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
                 UPDATE dirs SET walked=0 WHERE generation=?2 AND id IN (SELECT id FROM b)",
            )?
            .execute([dir, done])?;
        }
        as_before &= !readable_now;
        let mut later: Option<i64> = None;
        for entry in found {
            match &entry {
                Found::Folder { name, .. } => {
                    if had_dirs.remove(name).is_none() {
                        // Its row may be one of an older scan, with folders below that are of
                        // the last one only when they really are there.
                        walk::write_one(conn, self.root_id, done, 0, now_ns, entry)?;
                        as_before = false;
                        continue;
                    }
                    let name = name.clone();
                    walk::write_one(conn, self.root_id, done, 0, now_ns, entry)?;
                    if not_read.contains(&name) {
                        // It could not be read before: it stays written down so, and is tried
                        // once more.
                        conn.prepare_cached(
                            "INSERT OR IGNORE INTO skipped(dir_id,name,reason,generation)
                             VALUES(?1,?2,'error',?3)",
                        )?
                        .execute(params![dir, name, done])?;
                        conn.prepare_cached(
                            "UPDATE dirs SET walked=0 WHERE parent_id=?1 AND name=?2 AND generation=?3",
                        )?
                        .execute(params![dir, name, done])?;
                    }
                }
                Found::File { name, facts, .. } => {
                    let (name, facts) = (name.clone(), *facts);
                    let was = had.remove(&name);
                    let same = was.as_ref().is_some_and(|(_, status, f)| {
                        status == "ok"
                            && f.same_file(&facts)
                            && f.ino == facts.ino
                            && f.nlink == facts.nlink
                    });
                    walk::write_one(
                        conn,
                        self.root_id,
                        done,
                        fresh_s * 1_000_000_000,
                        now_ns,
                        entry,
                    )?;
                    let as_known = was.as_ref().is_some_and(|(id, _, f)| {
                        known.contains(id)
                            && f.same_file(&facts)
                            && (f.dev, f.ino) == (facts.dev, facts.ino)
                    });
                    let fresh =
                        !as_known && (now_ns - facts.mtime_ns).abs() < fresh_s * 1_000_000_000;
                    let was_fresh = was.as_ref().is_some_and(|(_, status, _)| status == "fresh");
                    as_before &= if fresh { was_fresh } else { same };
                    if fresh {
                        let when = facts.mtime_ns / 1_000_000_000 + fresh_s + 1;
                        later = Some(later.map_or(when, |l: i64| l.max(when)));
                    } else if !same {
                        conn.prepare_cached(
                            "UPDATE files SET status=?3 WHERE dir_id=?1 AND name=?2",
                        )?
                        .execute(params![dir, name, reindex::ADDED])?;
                    }
                    if facts.nlink > 1 || was.as_ref().is_some_and(|w| w.2.nlink > 1) {
                        self.other_names(dir, &facts)?;
                    }
                }
                Found::Skipped { .. } | Found::Walked { .. } => {
                    walk::write_one(conn, self.root_id, done, 0, now_ns, entry)?;
                }
            }
        }
        let left_out_same = left_out()? == had_left_out;
        if !left_out_same {
            owed::row_changed(conn, dir)?;
        }
        as_before &= had.is_empty() && had_dirs.is_empty() && left_out_same;
        for (_, (id, _, facts)) in had {
            conn.prepare_cached("UPDATE files SET status='gone' WHERE id=?1")?
                .execute([id])?;
            if facts.nlink > 1 {
                conn.prepare_cached(
                    "UPDATE dirs SET walked=0 WHERE generation=?3 AND id<>?4 AND id IN
                       (SELECT dir_id FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone')",
                )?
                .execute(params![facts.dev, facts.ino, done, dir])?;
            }
        }
        for (_, id) in had_dirs {
            self.folder_gone(id)?;
        }
        if let Some(when) = later {
            owed::look_later(conn, dir, path, when)?;
        }
        if !whole {
            // Something was changing it: it is listed once more in a while, and at night.
            owed::owe(conn, owed::NOT_LISTED, false)?;
            owed::look_later(conn, dir, path, db::now() + 60)?;
        }
        conn.prepare_cached("UPDATE dirs SET walked=1, mtime_ns=?2, listed_whole=?3 WHERE id=?1")?
            .execute(params![dir, mtime_ns, whole])?;
        // The pages' kept counts follow at once.
        crate::marks::raise_version(conn)?;
        Ok(as_before)
    }

    /// Another name of this file, in a folder that is not listed, whose row does not say what is
    /// true of the file now: its folder is listed too.
    fn other_names(&self, dir: i64, f: &Facts) -> Result<()> {
        let others: Vec<i64> = self
            .conn
            .prepare_cached(
                "SELECT id FROM dirs WHERE generation=?3 AND id<>?4 AND walked=1 AND id IN
                   (SELECT dir_id FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone'
                      AND generation=?3 AND (nlink<>?5 OR ctime_ns<>?6 OR mtime_ns<>?7 OR size<>?8))",
            )?
            .query_map(
                params![
                    f.dev, f.ino, self.done, dir, f.nlink, f.ctime_ns, f.mtime_ns, f.size
                ],
                |r| r.get(0),
            )?
            .collect::<Result<_, _>>()?;
        for id in others {
            if self.sent.borrow_mut().insert(id) {
                self.conn
                    .prepare_cached("UPDATE dirs SET walked=0 WHERE id=?1")?
                    .execute([id])?;
            } else {
                // The file is being written: its other folder is looked at in a while.
                let path = Paths::default().names(self.conn, id)?.join(&b'/');
                let wait = (self.config.scan.fresh_minutes as i64 * 60).max(60);
                owed::look_later(self.conn, id, &path, db::now() + wait)?;
            }
        }
        Ok(())
    }

    /// The folders the index has in `dir` that are not among what was seen there.
    fn not_among(&self, dir: i64, found: &[Found]) -> Result<Vec<i64>> {
        let there: HashSet<&[u8]> = found
            .iter()
            .filter_map(|f| match f {
                Found::Folder { name, .. } => Some(name.as_slice()),
                _ => None,
            })
            .collect();
        let had: Vec<(i64, Vec<u8>)> = self
            .conn
            .prepare_cached("SELECT id,name FROM dirs WHERE parent_id=?1 AND generation=?2")?
            .query_map([dir, self.done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(had
            .into_iter()
            .filter(|(_, name)| !there.contains(name.as_slice()))
            .map(|(id, _)| id)
            .collect())
    }

    /// The files below a folder that is gone read "gone" in small writes, when they are many:
    /// the one write that takes the folder itself out is then short (ruling CY 3). When the pass
    /// has to end in between, the folder above is still on the list, and what came back
    /// meanwhile is listed again with everything below (`reindex::came_back`).
    fn empty(&self, dir: i64) -> Result<()> {
        let below: Vec<i64> = self
            .conn
            .prepare_cached(
                "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
                 SELECT id FROM b",
            )?
            .query_map([dir], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut files: Vec<(i64, i64, i64, i64)> = Vec::new();
        for (i, d) in below.iter().enumerate() {
            if i % 64 == 0 {
                self.check()?;
            }
            let some = self
                .conn
                .prepare_cached(
                    "SELECT id,nlink,dev,ino FROM files WHERE dir_id=?1 AND status<>'gone'",
                )?
                .query_map([d], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            files.extend(some);
        }
        let most = crate::safe::failpoint::block(EMPTIED);
        if files.len() <= most {
            return Ok(());
        }
        let below: HashSet<i64> = below.into_iter().collect();
        for some in files.chunks(most) {
            self.write(|| {
                for (id, nlink, dev, ino) in some {
                    if *nlink > 1 {
                        self.look_at_names(*dev, *ino, &below)?;
                    }
                    self.conn
                        .prepare_cached("UPDATE files SET status='gone' WHERE id=?1")?
                        .execute([id])?;
                }
                crate::marks::raise_version(self.conn)
            })?;
            crate::safe::failpoint::hit("pass_emptied");
            crate::safe::failpoint::slow("pass_emptied");
        }
        Ok(())
    }

    /// The other names of a file that is gone are looked at: their link count is another one.
    fn look_at_names(&self, dev: i64, ino: i64, but: &HashSet<i64>) -> Result<()> {
        let dirs: Vec<i64> = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT dir_id FROM files WHERE dev=?1 AND ino=?2 AND status<>'gone'",
            )?
            .query_map([dev, ino], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for d in dirs.iter().filter(|d| !but.contains(d)) {
            self.conn
                .prepare_cached("UPDATE dirs SET walked=0 WHERE id=?1 AND generation=?2")?
                .execute([*d, self.done])?;
        }
        Ok(())
    }

    /// The files at and below a folder that cannot be read stay, as files that were not read:
    /// nothing takes them for copies, and nothing says that they are gone.
    fn not_read_inside(&self, dir: i64, why: &str) -> Result<()> {
        self.conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             UPDATE files SET status=?2, partial_hash=NULL, full_hash=NULL, hashed_at=NULL
              WHERE status NOT IN ('gone',?2) AND generation=?3 AND dir_id IN (SELECT id FROM b)",
            params![dir, why, self.done],
        )?;
        self.conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             UPDATE dirs SET listed_whole=0, fingerprint=NULL WHERE generation=?2 AND id IN (SELECT id FROM b)",
            [dir, self.done],
        )?;
        Ok(())
    }

    fn gone_inside(&self, dir: i64) -> Result<()> {
        // Other names of its files are looked at: their link count is another one now.
        self.conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             UPDATE dirs SET walked=0 WHERE generation=?2 AND id NOT IN (SELECT id FROM b) AND id IN
               (SELECT o.dir_id FROM b CROSS JOIN files f ON f.dir_id=b.id AND f.nlink>1
                  CROSS JOIN files o ON o.dev=f.dev AND o.ino=f.ino
                 WHERE f.status<>'gone' AND o.status<>'gone')",
            [dir, self.done],
        )?;
        self.conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             UPDATE files SET status='gone' WHERE status<>'gone' AND dir_id IN (SELECT id FROM b)",
            [dir],
        )?;
        self.conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             DELETE FROM skipped WHERE dir_id IN (SELECT id FROM b)",
            [dir],
        )?;
        self.conn.execute(
            "WITH RECURSIVE b(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dirs d JOIN b ON d.parent_id=b.id)
             UPDATE dirs SET generation=0, fingerprint=NULL WHERE id<>?1 AND generation<>0
               AND id IN (SELECT id FROM b)",
            [dir],
        )?;
        Ok(())
    }

    /// A folder that was to be listed is not there: unless TidyDrive itself took it, or a folder
    /// it was in, to the Safe Bin, somebody else did something here, and a whole scan is owed.
    fn missing(&self, dir: i64) -> Result<()> {
        let names = Paths::default().names(self.conn, dir)?;
        for n in 1..=names.len() {
            let ours: bool = self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM bin_items WHERE path=?1
                        AND state NOT IN ('planned','not_moved','put_back'))",
                )?
                .query_row([names[..n].join(&b'/')], |r| r.get(0))?;
            if ours {
                return Ok(());
            }
        }
        owed::owe(self.conn, owed::NOT_LISTED, false)
    }

    fn folder_gone(&self, dir: i64) -> Result<()> {
        self.gone_inside(dir)?;
        self.conn.execute(
            "UPDATE dirs SET generation=0, fingerprint=NULL WHERE id=?1",
            [dir],
        )?;
        Ok(())
    }

    // ---- Reading ----

    /// Reads what a scan would read: the files without a hash that share their size, and then
    /// their quick hash, with another one. All others have theirs since the last scan.
    fn read(&mut self) -> Result<()> {
        self.share_names()?;
        for (full, kind) in [(false, HashKind::Partial), (true, HashKind::Full)] {
            // Nothing outside the changed folders can need it, unless that is not known.
            let among = if owed::all_owed(self.conn)? {
                ""
            } else {
                part::sizes(self.conn)?;
                part::SIZES
            };
            self.read_all(&part::to_read(full, among), kind)?;
        }
        Ok(())
    }

    /// A new name of a file that has a hash under another name gets that one (`hash.rs`).
    fn share_names(&self) -> Result<()> {
        let rows: Vec<(i64, i64)> = self
            .conn
            .prepare(
                "SELECT f.id,(SELECT o.id FROM files o WHERE o.dev=f.dev AND o.ino=f.ino
                     AND o.generation=f.generation AND o.status IN ('ok','added') AND o.size=f.size
                     AND o.mtime_ns=f.mtime_ns AND o.ctime_ns=f.ctime_ns AND o.id<>f.id
                     AND o.full_hash IS NOT NULL ORDER BY o.id LIMIT 1) AS other
                   FROM files f WHERE f.generation=?1 AND f.nlink>1 AND f.full_hash IS NULL
                    AND f.status IN ('ok','added') AND other IS NOT NULL",
            )?
            .query_map([self.done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for some in rows.chunks(BATCH) {
            self.write(|| {
                for (id, other) in some {
                    self.conn
                        .prepare_cached(
                            "UPDATE files SET (partial_hash,full_hash,hashed_at)=
                               (SELECT partial_hash,full_hash,hashed_at FROM files WHERE id=?2) WHERE id=?1",
                        )?
                        .execute([id, other])?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn read_all(&mut self, which: &str, kind: HashKind) -> Result<()> {
        let ids: Vec<i64> = self
            .conn
            .prepare(which)?
            .query_map([self.done], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let marks = kind == HashKind::Full && !self.tree.times_untrusted();
        for id in ids {
            self.check()?;
            let (dir, name, facts): (i64, Vec<u8>, Facts) = self.conn.query_row(
                "SELECT dir_id,name,size,mtime_ns,ctime_ns,dev,ino,nlink FROM files WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        Facts {
                            size: r.get(2)?,
                            mtime_ns: r.get(3)?,
                            ctime_ns: r.get(4)?,
                            dev: r.get(5)?,
                            ino: r.get(6)?,
                            nlink: r.get(7)?,
                            kind: Kind::File,
                        },
                    ))
                },
            )?;
            let names = self.paths.names(self.conn, dir)?;
            let mark = marks && crate::proved::settled(facts.ctime_ns);
            let outcome = hash_file(&self.tree, &names, &name, &facts, kind, self.gate)?;
            self.write(|| self.put_hash(dir, &names, kind, &facts, outcome, mark))?;
        }
        Ok(())
    }

    /// The result goes to every name of the file.
    fn put_hash(
        &self,
        dir: i64,
        names: &[Vec<u8>],
        kind: HashKind,
        f: &Facts,
        outcome: HashOutcome,
        mark: bool,
    ) -> Result<()> {
        const THESE: &str = "dev=?1 AND ino=?2 AND generation=?3 AND size=?4 AND mtime_ns=?5
            AND ctime_ns=?6 AND status IN ('ok','added')";
        let status = match outcome {
            HashOutcome::Hashed(hash) => {
                let set = match kind {
                    HashKind::Partial => "partial_hash=?7",
                    HashKind::Full => "full_hash=?7, hashed_at=strftime('%s','now')",
                };
                self.conn
                    .prepare_cached(&format!("UPDATE files SET {set} WHERE {THESE}"))?
                    .execute(params![
                        f.dev, f.ino, self.done, f.size, f.mtime_ns, f.ctime_ns, hash
                    ])?;
                if mark {
                    crate::proved::set_mark(
                        self.conn,
                        (f.dev, f.ino, f.size, f.mtime_ns, f.ctime_ns),
                        &hash,
                    )?;
                }
                return Ok(());
            }
            HashOutcome::Changed => "changed",
            HashOutcome::Denied => "no_permission",
            HashOutcome::Failed(_) => "error",
        };
        self.conn
            .prepare_cached(&format!(
                "UPDATE files SET status=?7, partial_hash=NULL, full_hash=NULL, hashed_at=NULL WHERE {THESE}"
            ))?
            .execute(params![
                f.dev, f.ino, self.done, f.size, f.mtime_ns, f.ctime_ns, status
            ])?;
        if status == "changed" {
            owed::look_later(self.conn, dir, &names.join(&b'/'), db::now() + 60)?;
        }
        Ok(())
    }

    // ---- The findings ----

    /// Whether the listing found all as the findings have it already.
    fn nothing_new(&self) -> Result<bool> {
        Ok(!owed::marks_late(self.conn)?
            && groups::is_settled(self.conn, &self.config.root)?
            && !self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM files WHERE status='added' AND generation=?1)",
                [self.done],
                |r| r.get(0),
            )?)
    }

    /// `last`: the folders are listed too, so nothing is owed any more afterwards.
    fn findings(&self, last: bool) -> Result<()> {
        // A person's mark can come in the middle: the findings are then worked out once more.
        for _ in 0..5 {
            self.check()?;
            // Only what changed, unless that is not all: an older program was here, or a mark,
            // a label or a rule is another one.
            let all =
                owed::all_owed(self.conn)? || !groups::is_settled(self.conn, &self.config.root)?;
            // A change of a large part of the Archive is worked out sooner as a whole.
            let all = all || part::large(self.conn, self.done)?;
            let at = Instant::now();
            let new = self.work_out(all)?;
            self.took(|t| {
                t.work_out += at.elapsed();
                t.all = all;
            });
            crate::safe::failpoint::hit("pass_worked_out");
            let at = Instant::now();
            let put = self.put_findings(&new)?;
            self.took(|t| t.put += at.elapsed());
            if put {
                crate::safe::failpoint::hit("pass_put");
                return self.not_added_any_more(last);
            }
        }
        Err(Give.into())
    }

    /// Works the findings out on a connection that can only read the index, so nothing ever
    /// waits for this, and hands back what is different.
    fn work_out(&self, all: bool) -> Result<Different> {
        let mut read = Connection::open_with_flags(
            self.config.db_path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        read.busy_timeout(Duration::from_secs(30))?;
        read.set_prepared_statement_cache_capacity(64);
        read.pragma_update(None, "cache_size", -32_000)?;
        read.pragma_update(None, "temp_store", "FILE")?;
        // All that is worked out goes to the temporary tables, whose own cache is 2 MB else.
        read.execute_batch("PRAGMA temp.cache_size=-32000")?;
        let ask = self.ask.clone();
        read.progress_handler(20_000, Some(move || ask()))?;
        // One moment for all of it; this connection can only read, so there is no lock to take.
        read.execute_batch("BEGIN")?;
        let state = State::of(&read)?;
        crate::safe::failpoint::slow("pass_findings");
        stand_in(&read, all)?;
        let (root, done) = (&self.config.root, self.done);
        let (hidden, problem) = db::hidden_or_kept(&read, &root.hidden_prefixes)?;
        if let Some(words) = problem {
            tracing::error!(problem = words, "hidden folders at the pass");
        }
        if !all {
            part::refresh(
                &read,
                self.config,
                (self.root_id, done),
                &hidden,
                None,
                &|| self.check(),
            )?;
            return Different::of(&read, state, hidden, false);
        }
        self.prints(&read)?;
        groups::find_files(&read, done)?;
        groups::find_folders(&read, done)?;
        self.check()?;
        groups::settle(&read, root, self.root_id, done, groups::Scope::All)?;
        groups::apply_hidden(&read, self.root_id, &hidden)?;
        homes::propose(&read, root, self.root_id, done)?;
        self.check()?;
        Different::of(&read, state, hidden, true)
    }

    /// Every folder's fingerprint and totals, deepest first.
    fn prints(&self, read: &Connection) -> Result<()> {
        read.execute("UPDATE dirs SET fingerprint=NULL", [])?;
        let all: Vec<(i64, bool)> = read
            .prepare(
                "SELECT id,listed_whole FROM dirs WHERE generation=?1 ORDER BY depth DESC, id",
            )?
            .query_map([self.done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (i, (dir, whole)) in all.into_iter().enumerate() {
            if i % 64 == 0 {
                self.check()?;
            }
            let o = folders::one(read, self.done, dir, whole)?;
            read.prepare_cached(
                "UPDATE dirs SET fingerprint=?2,total_size=?3,file_count=?4 WHERE id=?1",
            )?
            .execute(params![o.dir_id, o.fingerprint, o.total_size, o.file_count])?;
        }
        Ok(())
    }

    /// The writes that bring the findings up to date, in blocks of whole findings, so that no
    /// action waits long for one. What says that a copy is there and is not any more goes first;
    /// when that is more than one block, one short write before it takes those findings off every
    /// page: their files read as "not checked yet" until their block comes (ruling CY 3). False when the index, the marks or the rules are not as they were when they were worked
    /// out, asked again at every block: then the rest is not written, the findings stay owed, and
    /// they are worked out again from the rows as they are.
    fn put_findings(&self, new: &Different) -> Result<bool> {
        let mut state = new.state.clone();
        let (off, blocks) = new.blocks();
        let first = usize::from(!off.is_empty());
        let last = blocks.len() + first;
        for i in 0..last {
            let put = self.write(|| {
                if State::of(self.conn)? != state {
                    return Ok(false);
                }
                if i == 0 {
                    new.put_folders(self.conn)?;
                }
                if i < first {
                    owed::groups_off(self.conn, &off)?;
                } else if blocks.len() > MANY_BLOCKS {
                    // Each block touches so many folders that the next roll-up counts everything.
                    owed::not_one_by_one(self.conn, || {
                        new.put(self.conn, &blocks[i - first], first > 0)
                    })?;
                } else {
                    new.put(self.conn, &blocks[i - first], first > 0)?;
                }
                if i + 1 == last {
                    new.put_last(self.conn, self.root_id)?;
                }
                crate::safe::failpoint::hit("pass_putting");
                crate::marks::raise_version(self.conn)?;
                state = State::of(self.conn)?;
                Ok(true)
            })?;
            if !put {
                return Ok(false);
            }
            crate::safe::failpoint::hit("pass_block");
            crate::safe::failpoint::slow("pass_block");
        }
        Ok(true)
    }

    /// The findings know the new files now. In small writes; the last one says all is done.
    fn not_added_any_more(&self, last: bool) -> Result<()> {
        loop {
            let n = self.write(|| {
                Ok(self.conn.execute(
                    "UPDATE files SET status='ok' WHERE id IN
                       (SELECT id FROM files WHERE status='added' AND generation=?1
                          AND dir_id NOT IN (SELECT dir FROM changed_rows) LIMIT ?2)",
                    params![self.done, BATCH as i64],
                )?)
            })?;
            if n < BATCH {
                break;
            }
        }
        crate::safe::failpoint::hit("pass_ending");
        self.write(|| {
            crate::marks::raise_version(self.conn)?;
            if last {
                owed::findings_done(self.conn)
            } else {
                owed::findings_as_rows(self.conn)
            }
        })?;
        crate::index_seen::keep(self.conn, self.config)
    }
}

/// What the findings rest on: the rows, and the marks and rules.
#[derive(PartialEq, Eq, Debug, Clone)]
struct State {
    rows: (i64, Vec<u8>),
    settled: Option<String>,
}

impl State {
    fn of(conn: &Connection) -> Result<State> {
        Ok(State {
            rows: db::index_changes(conn)?,
            settled: db::setting(conn, "settled")?,
        })
    }
}

/// Temporary tables with the names of the real ones; SQLite takes them first, so all that
/// works out findings works on them as it is. A new file counts as listed here; one that is gone
/// still has its row of the last scan, and is left out (a scan gives it no row of its own).
/// Unless `all` is worked out again, the findings are the ones of the index to begin with.
fn stand_in(read: &Connection, all: bool) -> Result<()> {
    for table in [
        "dirs",
        "groups",
        "group_members",
        "plan_dirs",
        "held_names",
        "settings",
        "label_proposals",
    ] {
        let sql: String = read.query_row(
            "SELECT sql FROM main.sqlite_master WHERE type='table' AND name=?1",
            [table],
            |r| r.get(0),
        )?;
        let at = sql
            .find('(')
            .ok_or_else(|| anyhow::anyhow!("the index has no table {table}"))?;
        read.execute_batch(&format!("CREATE TEMP TABLE {table}{}", &sql[at..]))?;
    }
    if !all {
        read.execute_batch(
            "INSERT INTO temp.groups SELECT * FROM main.groups;
             INSERT INTO temp.group_members SELECT * FROM main.group_members;
             INSERT INTO temp.label_proposals SELECT * FROM main.label_proposals;",
        )?;
    }
    read.execute_batch(
        "INSERT INTO temp.dirs SELECT * FROM main.dirs;
         INSERT INTO temp.plan_dirs SELECT * FROM main.plan_dirs;
         INSERT INTO temp.held_names SELECT * FROM main.held_names;
         INSERT INTO temp.settings SELECT * FROM main.settings;
         CREATE INDEX temp.t_parent ON dirs(parent_id);
         CREATE INDEX temp.t_depth ON dirs(generation,depth,id);
         CREATE INDEX temp.t_print ON dirs(fingerprint) WHERE fingerprint IS NOT NULL;
         CREATE INDEX temp.t_item ON group_members(item_id);
         CREATE INDEX temp.t_key ON groups(key_hash);
         CREATE TEMP VIEW files AS SELECT id,dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,
           partial_hash,full_hash,hashed_at,generation,
           CASE status WHEN 'added' THEN 'ok' ELSE status END AS status FROM main.files
           WHERE status<>'gone';",
    )?;
    Ok(())
}

type Row = Vec<rusqlite::types::Value>;

/// The findings that are not as the index has them.
struct Different {
    /// Everything was worked out again, the Main folder suggestions too.
    all: bool,
    state: State,
    settled: Option<String>,
    hidden: Vec<String>,
    /// The findings that are none any more, by their number.
    gone: Vec<i64>,
    /// New findings: kind, key and the columns of `GROUP`.
    new: Vec<(i64, Row)>,
    /// Findings with other columns: their number and the columns.
    changed: Vec<(i64, Row)>,
    /// Copies to put in or put right: the finding's number (below zero: a new one) and columns.
    copies: Vec<Row>,
    copies_gone: Vec<(i64, i64)>,
    dirs: Vec<Row>,
    /// table, rows to delete, rows to insert.
    small: Vec<(&'static str, Vec<Row>, Vec<Row>)>,
}

const GROUP: [&str; 11] = [
    "members",
    "unit_size",
    "file_count",
    "reclaimable",
    "keeper_reason",
    "nested",
    "hidden",
    "guard",
    "rule",
    "confidence",
    "waiting",
];
const COPY: [&str; 5] = ["keeper", "role", "leave_label", "mark_label", "inside"];

fn rows(conn: &Connection, sql: &str) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare(sql)?;
    let n = stmt.column_count();
    let out = stmt
        .query_map([], |r| (0..n).map(|i| r.get(i)).collect::<Result<Row, _>>())?
        .collect::<Result<_, _>>()?;
    Ok(out)
}

fn number(v: &rusqlite::types::Value) -> i64 {
    match v {
        rusqlite::types::Value::Integer(n) => *n,
        _ => 0,
    }
}

fn numbered(rows: Vec<Row>) -> Vec<(i64, Row)> {
    rows.into_iter()
        .map(|mut r| (number(&r.remove(0)), r))
        .collect()
}

impl Different {
    fn of(read: &Connection, state: State, hidden: Vec<String>, all: bool) -> Result<Different> {
        // A finding is the same one when it is of the same kind and content: it keeps its number.
        // Not all: then the ones that were there have their numbers, and only `touched` ones
        // can be other ones.
        let old = if all {
            "coalesce((SELECT max(m.id) FROM main.groups m
                 WHERE m.key_hash=t.key_hash AND m.kind=t.kind), -t.id)"
        } else {
            "CASE WHEN EXISTS(SELECT 1 FROM main.groups m WHERE m.id=t.id AND m.key_hash=t.key_hash
                 AND m.kind=t.kind) THEN t.id ELSE -t.id END"
        };
        read.execute_batch(&format!(
            "CREATE TEMP TABLE pair(new INTEGER PRIMARY KEY, old INTEGER NOT NULL);
             INSERT INTO pair SELECT t.id, {old} FROM temp.groups t{};
             CREATE UNIQUE INDEX temp.pair_old ON pair(old);",
            if all {
                ""
            } else {
                " WHERE t.id IN (SELECT id FROM temp.touched)"
            }
        ))?;
        let not_same = |cols: &[&str], a: &str, b: &str| {
            cols.iter()
                .map(|c| format!("{a}.{c} IS NOT {b}.{c}"))
                .collect::<Vec<_>>()
                .join(" OR ")
        };
        let list = |cols: &[&str], t: &str| {
            cols.iter()
                .map(|c| format!("{t}.{c}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let g = list(&GROUP, "t");
        let c = list(&COPY, "t");
        let pairs = |sql: &str| -> Result<Vec<(i64, i64)>> {
            Ok(read
                .prepare(sql)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?)
        };
        let gone = read
            .prepare(if all {
                "SELECT id FROM main.groups WHERE id NOT IN (SELECT old FROM pair)"
            } else {
                "SELECT m.id FROM main.groups m LEFT JOIN temp.groups t ON t.id=m.id
                  WHERE t.id IS NULL OR t.key_hash<>m.key_hash OR t.kind<>m.kind"
            })?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let small = ["plan_dirs", "held_names", "label_proposals"]
            .into_iter()
            .map(|t| {
                Ok((
                    t,
                    rows(
                        read,
                        &format!("SELECT * FROM main.{t} EXCEPT SELECT * FROM temp.{t}"),
                    )?,
                    rows(
                        read,
                        &format!("SELECT * FROM temp.{t} EXCEPT SELECT * FROM main.{t}"),
                    )?,
                ))
            })
            .collect::<Result<_>>()?;
        Ok(Different {
            all,
            state,
            settled: db::setting(read, "settled")?,
            hidden,
            gone,
            new: numbered(rows(
                read,
                &format!(
                    "SELECT p.old,t.kind,t.key_hash,{g} FROM temp.groups t JOIN pair p ON p.new=t.id
                      WHERE p.old<0 ORDER BY t.id"
                ),
            )?),
            changed: numbered(rows(
                read,
                &format!(
                    "SELECT p.old,{g} FROM temp.groups t JOIN pair p ON p.new=t.id
                       JOIN main.groups m ON m.id=p.old WHERE {}",
                    not_same(&GROUP, "t", "m")
                ),
            )?),
            copies: rows(
                read,
                &format!(
                    "SELECT p.old,t.item_id,{c} FROM temp.group_members t JOIN pair p ON p.new=t.group_id
                       LEFT JOIN main.group_members m ON m.group_id=p.old AND m.item_id=t.item_id
                      WHERE m.item_id IS NULL OR {}",
                    not_same(&COPY, "t", "m")
                ),
            )?,
            copies_gone: pairs(
                "SELECT m.group_id,m.item_id FROM main.group_members m JOIN pair p ON p.old=m.group_id
                  WHERE NOT EXISTS(SELECT 1 FROM temp.group_members t
                    WHERE t.group_id=p.new AND t.item_id=m.item_id)",
            )?,
            dirs: rows(
                read,
                "SELECT t.id,t.fingerprint,t.total_size,t.file_count FROM temp.dirs t
                   JOIN main.dirs m ON m.id=t.id WHERE t.fingerprint IS NOT m.fingerprint
                     OR t.total_size<>m.total_size OR t.file_count<>m.file_count",
            )?,
            small,
        })
    }

    /// What to write, in blocks of whole findings: first every finding that is none any more or
    /// loses a copy. When those are more than one block, their numbers are given too: they go
    /// off the pages before the first block, so that no page goes on saying there is another
    /// copy only because its block comes later.
    fn blocks(&self) -> (Vec<i64>, Vec<Block>) {
        let mut one: std::collections::BTreeMap<i64, Piece> = Default::default();
        for id in &self.gone {
            one.entry(*id).or_default().gone = true;
        }
        for (i, (id, _)) in self.copies_gone.iter().enumerate() {
            one.entry(*id).or_default().copies_gone.push(i);
        }
        for (i, (id, _)) in self.new.iter().enumerate() {
            one.entry(*id).or_default().new = Some(i);
        }
        for (i, (id, _)) in self.changed.iter().enumerate() {
            one.entry(*id).or_default().changed = Some(i);
        }
        for (i, row) in self.copies.iter().enumerate() {
            one.entry(number(&row[0])).or_default().copies.push(i);
        }
        let mut pieces: Vec<(i64, Piece)> = one.into_iter().collect();
        let loses = |p: &Piece| p.gone || !p.copies_gone.is_empty();
        pieces.sort_by_key(|(id, p)| (!loses(p), *id));
        let most = crate::safe::failpoint::block(BLOCK);
        let mut off: Vec<i64> = pieces.iter().filter(|p| loses(&p.1)).map(|p| p.0).collect();
        if off.len() <= most {
            off.clear();
        }
        let mut out: Vec<Block> = vec![Block::default()];
        // One that is off the pages and none any more is taken out with many others at once,
        // which is quick: it counts for a quarter.
        let (mut size, mut rows) = (0, 0);
        for (id, piece) in pieces {
            let whole = off.is_empty() && loses(&piece);
            if !whole && (size >= 4 * most || rows >= 4 * most) {
                out.push(Block::default());
                (size, rows) = (0, 0);
            }
            size += if piece.gone && !off.is_empty() { 1 } else { 4 };
            rows += piece.copies.len() + piece.copies_gone.len();
            out.last_mut().unwrap().push((id, piece));
        }
        (off, out)
    }

    /// One block. New findings get their numbers here. `off`: some findings are off the pages.
    fn put(&self, conn: &Connection, block: &Block, off: bool) -> Result<()> {
        let set = GROUP
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c}=?{}", i + 1))
            .collect::<Vec<_>>()
            .join(",");
        if off {
            let gone: Vec<i64> = block.iter().filter(|p| p.1.gone).map(|p| p.0).collect();
            if !gone.is_empty() {
                owed::groups_gone(conn, &gone)?;
            }
        }
        for (id, piece) in block {
            if off && piece.gone {
                continue;
            }
            if off && *id > 0 {
                owed::group_on(conn, *id)?;
            }
            if piece.gone {
                conn.prepare_cached("DELETE FROM group_members WHERE group_id=?1")?
                    .execute([id])?;
                conn.prepare_cached("DELETE FROM groups WHERE id=?1")?
                    .execute([id])?;
                continue;
            }
            for i in &piece.copies_gone {
                let (group, item) = self.copies_gone[*i];
                conn.prepare_cached("DELETE FROM group_members WHERE group_id=?1 AND item_id=?2")?
                    .execute([group, item])?;
            }
            let mut group = *id;
            if let Some(i) = piece.new {
                conn.prepare_cached(&format!(
                    "INSERT INTO groups(kind,key_hash,{}) VALUES({})",
                    GROUP.join(","),
                    marks(GROUP.len() + 2)
                ))?
                .execute(rusqlite::params_from_iter(&self.new[i].1))?;
                group = conn.last_insert_rowid();
            }
            if let Some(i) = piece.changed {
                let mut row = self.changed[i].1.clone();
                row.push(group.into());
                conn.prepare_cached(&format!(
                    "UPDATE groups SET {set} WHERE id=?{}",
                    GROUP.len() + 1
                ))?
                .execute(rusqlite::params_from_iter(row))?;
            }
            for i in &piece.copies {
                let mut row = self.copies[*i].clone();
                row[0] = group.into();
                conn.prepare_cached(&format!(
                    "INSERT INTO group_members(group_id,item_id,{}) VALUES({})
                       ON CONFLICT(group_id,item_id) DO UPDATE SET {}",
                    COPY.join(","),
                    marks(COPY.len() + 2),
                    COPY.map(|c| format!("{c}=excluded.{c}")).join(",")
                ))?
                .execute(rusqlite::params_from_iter(row))?;
            }
        }
        Ok(())
    }

    /// What each folder holds, with the first block: two folders are never said to be the same
    /// when one of them lost something.
    fn put_folders(&self, conn: &Connection) -> Result<()> {
        for row in &self.dirs {
            conn.prepare_cached(
                "UPDATE dirs SET fingerprint=?2,total_size=?3,file_count=?4 WHERE id=?1",
            )?
            .execute(rusqlite::params_from_iter(row))?;
        }
        Ok(())
    }

    /// What goes with the last block: what was settled, and from here on the findings know the
    /// rows as they are.
    fn put_last(&self, conn: &Connection, root_id: i64) -> Result<()> {
        for (table, old, new) in &self.small {
            let key = if *table == "label_proposals" {
                "path"
            } else {
                "dir_id"
            };
            for row in old {
                conn.prepare_cached(&format!("DELETE FROM {table} WHERE {key}=?1"))?
                    .execute([&row[0]])?;
            }
            for row in new {
                conn.prepare_cached(&format!(
                    "INSERT OR REPLACE INTO {table} VALUES({})",
                    marks(row.len())
                ))?
                .execute(rusqlite::params_from_iter(row))?;
            }
        }
        conn.execute(
            "UPDATE roots SET hidden_prefixes=?2 WHERE id=?1",
            params![root_id, serde_json::to_string(&self.hidden)?],
        )?;
        if let Some(stamp) = &self.settled {
            db::set_setting(conn, "settled", stamp)?;
        }
        if self.all {
            db::set_setting(conn, "proposed", "1")?;
        }
        owed::rows_known(conn)
    }
}

/// So many findings are written in one go: a write that long is hardly felt.
const BLOCK: usize = 5000;
/// More blocks than this, and what they touch is not noted one by one for the roll-up.
const MANY_BLOCKS: usize = 4;
/// What is written of one finding, as places in the lists of `Different`.
#[derive(Default)]
struct Piece {
    gone: bool,
    new: Option<usize>,
    changed: Option<usize>,
    copies: Vec<usize>,
    copies_gone: Vec<usize>,
}

type Block = Vec<(i64, Piece)>;

/// "?1,?2,…"
fn marks(n: usize) -> String {
    (1..=n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// After a whole scan: the folders of files that were too new to be read are looked at again
/// when those are old enough.
pub fn fresh_later(conn: &Connection, generation: i64, fresh_minutes: u64) -> Result<()> {
    let rows: Vec<(i64, i64)> = conn
        .prepare(
            "SELECT dir_id,max(mtime_ns) FROM files WHERE status='fresh' AND generation=?1 GROUP BY dir_id",
        )?
        .query_map([generation], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut paths = Paths::default();
    let mut seen: HashSet<i64> = HashSet::new();
    in_one(conn, || {
        for (dir, mtime_ns) in rows {
            if seen.insert(dir) {
                let path = paths.names(conn, dir)?.join(&b'/');
                let when = mtime_ns / 1_000_000_000 + fresh_minutes as i64 * 60 + 1;
                owed::look_later(conn, dir, &path, when)?;
            }
        }
        Ok(())
    })
}
