//! The pass after TidyDrive's own actions (backlog 18): it lists again the folders the actions
//! changed (`owed`), reads the new files that could be copies, and works out the findings, all
//! in place on the last finished scan. It writes no row in `runs`, so no page waits for it: the
//! findings stay the ones of the last finished scan or pass until its last short write.
//!
//! It never makes anything wait (ruling CO d). It holds the index only for the write of one
//! folder, or of a batch of hashes; the findings are worked out on a connection that can only
//! read, in temporary tables that stand in for the real ones, and only what is different is
//! written at the end. It ends at once when an action or a job comes, or a pause begins: what
//! is listed and read stays, and the next pass goes on from there.
//!
//! No action can be in the middle of its disk step while a folder is written: every action
//! writes its folders down first (`owed::changed`), and each write here looks for one that is
//! newer than the pass, in its own transaction, and then writes nothing.

use super::walk::{self, Found};
use super::{folders, groups, owed};
use crate::config::Config;
use crate::db::{self, Paths};
use crate::fsread::{Facts, HashKind, HashOutcome, Kind, ReadError, SMALL, Tree, hash_file};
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
}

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
        self.take_list()?;
        self.list(began)?;
        if self.same {
            // A file that is written all the time would else start all of this for ever.
            return self.write(|| owed::findings_done(self.conn));
        }
        self.read()?;
        self.findings()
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
        in_one(self.conn, || {
            // Asked again now that nobody else can write: an action can have begun while this
            // waited for its turn.
            self.check()?;
            if owed::newest(self.conn)? > self.upto {
                return Err(Give.into());
            }
            edit()
        })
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
                return self.write(|| owed::listed_at(self.conn, began));
            }
            for (dir, depth) in todo {
                self.check()?;
                // Its folder above was listed meanwhile and it was not there any more.
                if self.live(dir)? {
                    self.list_one(dir, depth)?;
                } else {
                    self.same = false;
                    self.write(|| self.folder_gone(dir))?;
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
            bail!("the root folder looks empty but had files before; is it mounted?");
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

    /// A folder that could not be read: gone with all below it, or skipped as a scan skips it.
    /// True when it could not be read before either.
    fn not_listed(&self, dir: i64, names: &[Vec<u8>], e: ReadError) -> Result<bool> {
        let there = self.tree.folder(&names[..names.len() - 1]).and_then(|f| {
            f.stat(&names[names.len() - 1])
                .map(|facts| facts.kind == Kind::Folder)
        });
        self.write(|| {
            let up: i64 =
                self.conn
                    .query_row("SELECT parent_id FROM dirs WHERE id=?1", [dir], |r| {
                        r.get(0)
                    })?;
            if !matches!(there, Ok(true)) {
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
            self.gone_inside(dir)?;
            let reason = if e == ReadError::Denied {
                "no_permission"
            } else {
                "error"
            };
            self.conn.execute(
                "INSERT INTO skipped(dir_id,name,reason,generation) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(dir_id,name) DO UPDATE SET reason=?3, generation=?4",
                params![up, names[names.len() - 1], reason, self.done],
            )?;
            self.conn.execute(
                "UPDATE dirs SET walked=1, listed_whole=0 WHERE id=?1",
                [dir],
            )?;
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
        as_before &= conn
            .prepare_cached(
                "DELETE FROM skipped WHERE (dir_id,name)=(SELECT parent_id,name FROM dirs WHERE id=?1)",
            )?
            .execute([dir])?
            == 0;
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
                    let fresh = (now_ns - facts.mtime_ns).abs() < fresh_s * 1_000_000_000;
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
        as_before &= had.is_empty() && had_dirs.is_empty() && left_out()? == had_left_out;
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
            // Something was changing it: it is listed once more in a while.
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
        let shared = "SELECT size FROM (SELECT DISTINCT size,dev,ino FROM files
             WHERE generation=?1 AND status IN ('ok','added') AND size>0) GROUP BY size HAVING count(*)>1";
        self.share_names()?;
        self.read_all(
            &format!(
                "SELECT min(id) FROM files WHERE generation=?1 AND status IN ('ok','added') AND size>{SMALL}
                    AND partial_hash IS NULL AND full_hash IS NULL AND size IN ({shared})
                  GROUP BY dev,ino ORDER BY ino"
            ),
            HashKind::Partial,
        )?;
        self.read_all(
            &format!(
                "SELECT min(f.id) FROM files f WHERE f.generation=?1 AND f.status IN ('ok','added')
                    AND f.full_hash IS NULL AND f.size IN ({shared})
                    AND (f.size<={SMALL}
                      OR (f.size,f.partial_hash) IN (SELECT size,partial_hash FROM
                           (SELECT DISTINCT size,partial_hash,dev,ino FROM files
                             WHERE generation=?1 AND status IN ('ok','added') AND partial_hash IS NOT NULL)
                           GROUP BY size,partial_hash HAVING count(*)>1)
                      OR f.size IN (SELECT size FROM files WHERE generation=?1 AND status IN ('ok','added')
                           AND size>{SMALL} AND full_hash IS NOT NULL AND partial_hash IS NULL))
                  GROUP BY f.dev,f.ino ORDER BY f.ino"
            ),
            HashKind::Full,
        )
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

    fn findings(&self) -> Result<()> {
        // A person's mark can come in the middle: the findings are then worked out once more.
        for _ in 0..5 {
            self.check()?;
            let new = self.work_out()?;
            crate::safe::failpoint::hit("pass_worked_out");
            if self.put_findings(&new)? {
                crate::safe::failpoint::hit("pass_put");
                return self.not_added_any_more();
            }
        }
        Err(Give.into())
    }

    /// Works the findings out on a connection that can only read the index, so nothing ever
    /// waits for this, and hands back what is different.
    fn work_out(&self) -> Result<Different> {
        let mut read = Connection::open_with_flags(
            self.config.db_path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        read.busy_timeout(Duration::from_secs(30))?;
        read.set_prepared_statement_cache_capacity(64);
        read.pragma_update(None, "cache_size", -32_000)?;
        read.pragma_update(None, "temp_store", "FILE")?;
        let ask = self.ask.clone();
        read.progress_handler(20_000, Some(move || ask()))?;
        read.execute_batch("BEGIN")?;
        let state = State::of(&read)?;
        crate::safe::failpoint::slow("pass_findings");
        stand_in(&read)?;
        let (root, done) = (&self.config.root, self.done);
        self.prints(&read)?;
        groups::find_files(&read, done)?;
        groups::find_folders(&read, done)?;
        self.check()?;
        let (hidden, problem) = db::hidden_or_kept(&read, &root.hidden_prefixes)?;
        if let Some(words) = problem {
            tracing::error!(problem = words, "hidden folders at the pass");
        }
        groups::settle(&read, root, self.root_id, done, groups::Scope::All)?;
        groups::apply_hidden(&read, self.root_id, &hidden)?;
        homes::propose(&read, root, self.root_id, done)?;
        self.check()?;
        Different::of(&read, state, hidden)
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

    /// The one write that brings the findings up to date. False when the index, the marks or the
    /// rules are not as they were when they were worked out.
    fn put_findings(&self, new: &Different) -> Result<bool> {
        self.write(|| {
            if State::of(self.conn)? != new.state {
                return Ok(false);
            }
            new.put(self.conn, self.root_id)?;
            crate::safe::failpoint::hit("pass_putting");
            crate::marks::raise_version(self.conn)?;
            Ok(true)
        })
    }

    /// The findings know the new files now. In small writes; the last one says all is done.
    fn not_added_any_more(&self) -> Result<()> {
        loop {
            let n = self.write(|| {
                Ok(self.conn.execute(
                    "UPDATE files SET status='ok' WHERE id IN
                       (SELECT id FROM files WHERE status='added' AND generation=?1 LIMIT ?2)",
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
            owed::findings_done(self.conn)
        })?;
        crate::index_seen::keep(self.conn, self.config)
    }
}

/// What the findings rest on: the rows, and the marks and rules.
#[derive(PartialEq, Eq, Debug)]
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
fn stand_in(read: &Connection) -> Result<()> {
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
    fn of(read: &Connection, state: State, hidden: Vec<String>) -> Result<Different> {
        // A finding is the same one when it is of the same kind and content: it keeps its number.
        read.execute_batch(
            "CREATE TEMP TABLE pair(new INTEGER PRIMARY KEY, old INTEGER NOT NULL);
             INSERT INTO pair SELECT t.id, coalesce((SELECT max(m.id) FROM main.groups m
                 WHERE m.key_hash=t.key_hash AND m.kind=t.kind), -t.id) FROM temp.groups t;
             CREATE UNIQUE INDEX temp.pair_old ON pair(old);",
        )?;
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
            .prepare("SELECT id FROM main.groups WHERE id NOT IN (SELECT old FROM pair)")?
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

    fn put(&self, conn: &Connection, root_id: i64) -> Result<()> {
        for id in &self.gone {
            conn.prepare_cached("DELETE FROM group_members WHERE group_id=?1")?
                .execute([id])?;
            conn.prepare_cached("DELETE FROM groups WHERE id=?1")?
                .execute([id])?;
        }
        for (group, item) in &self.copies_gone {
            conn.prepare_cached("DELETE FROM group_members WHERE group_id=?1 AND item_id=?2")?
                .execute([group, item])?;
        }
        let marks = |n: usize| {
            (1..=n)
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let mut made: std::collections::HashMap<i64, i64> = Default::default();
        for (old, row) in &self.new {
            conn.prepare_cached(&format!(
                "INSERT INTO groups(kind,key_hash,{}) VALUES({})",
                GROUP.join(","),
                marks(GROUP.len() + 2)
            ))?
            .execute(rusqlite::params_from_iter(row))?;
            made.insert(*old, conn.last_insert_rowid());
        }
        let set = GROUP
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c}=?{}", i + 1))
            .collect::<Vec<_>>()
            .join(",");
        for (id, row) in &self.changed {
            let mut row = row.clone();
            row.push((*id).into());
            conn.prepare_cached(&format!(
                "UPDATE groups SET {set} WHERE id=?{}",
                GROUP.len() + 1
            ))?
            .execute(rusqlite::params_from_iter(row))?;
        }
        for row in &self.copies {
            let mut row = row.clone();
            let group = number(&row[0]);
            row[0] = made.get(&group).copied().unwrap_or(group).into();
            conn.prepare_cached(&format!(
                "INSERT OR REPLACE INTO group_members(group_id,item_id,{}) VALUES({})",
                COPY.join(","),
                marks(COPY.len() + 2)
            ))?
            .execute(rusqlite::params_from_iter(row))?;
        }
        for row in &self.dirs {
            conn.prepare_cached(
                "UPDATE dirs SET fingerprint=?2,total_size=?3,file_count=?4 WHERE id=?1",
            )?
            .execute(rusqlite::params_from_iter(row))?;
        }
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
        db::set_setting(conn, "proposed", "1")
    }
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
