//! Finds files that may be equal: same size, then same partial hash, then same full hash.
//! Only the full hash counts as proof. Each physical file is read once, however many names
//! (hard links) it has.

use super::{Scan, set_phase};
use crate::db::{self, Paths};
use crate::fsread::{Facts, HashKind, HashOutcome, Kind, ReadError, SMALL, hash_file};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::HashSet;

/// Sizes that two or more different physical files share. Empty files never count.
const SHARED_SIZES: &str = "SELECT size FROM (SELECT DISTINCT size,dev,ino FROM files
   WHERE generation=?1 AND status='ok' AND size>0) GROUP BY size HAVING count(*)>1";

fn fill_queue(tx: &Connection, sql: &str, generation: i64) -> Result<()> {
    tx.execute("DELETE FROM queue", [])?;
    tx.execute(sql, [generation])?;
    Ok(())
}

/// A name of a file that another name of it already has a hash for gets that hash: the same
/// device, inode, size and times are the same file, so it is never read again (a folder
/// renamed or a second name made since the last scan). Second names only (file 15 F1).
fn share_among_names(tx: &Connection, generation: i64) -> Result<()> {
    const SAME: &str = "o.dev=files.dev AND o.ino=files.ino AND o.generation=files.generation
        AND o.status='ok' AND o.size=files.size AND o.mtime_ns=files.mtime_ns
        AND o.ctime_ns=files.ctime_ns AND o.id<>files.id";
    tx.execute(
        &format!(
            "UPDATE files SET (partial_hash,full_hash,hashed_at)=(SELECT o.partial_hash,o.full_hash,o.hashed_at
                FROM files o WHERE {SAME} AND o.full_hash IS NOT NULL ORDER BY o.id LIMIT 1)
              WHERE generation=?1 AND status='ok' AND nlink>1 AND full_hash IS NULL
                AND EXISTS(SELECT 1 FROM files o WHERE {SAME} AND o.full_hash IS NOT NULL)"
        ),
        [generation],
    )?;
    tx.execute(
        &format!(
            "UPDATE files SET partial_hash=(SELECT o.partial_hash FROM files o
                WHERE {SAME} AND o.partial_hash IS NOT NULL ORDER BY o.id LIMIT 1)
              WHERE generation=?1 AND status='ok' AND nlink>1 AND partial_hash IS NULL AND full_hash IS NULL
                AND EXISTS(SELECT 1 FROM files o WHERE {SAME} AND o.partial_hash IS NOT NULL)"
        ),
        [generation],
    )?;
    Ok(())
}

pub fn queue_partial(scan: &mut Scan) -> Result<()> {
    let (run_id, generation) = (scan.run_id, scan.generation);
    scan.commit(|tx| {
        share_among_names(tx, generation)?;
        let sql = format!(
            "INSERT INTO queue(file_id) SELECT min(id) FROM files
              WHERE generation=?1 AND status='ok' AND size>{SMALL} AND partial_hash IS NULL
                AND full_hash IS NULL AND size IN ({SHARED_SIZES})
              GROUP BY dev,ino ORDER BY ino"
        );
        fill_queue(tx, &sql, generation)?;
        set_phase(tx, run_id, "partial")
    })
}

/// Files whose full hash is needed: small ones that share a size, and larger ones that also
/// share a partial hash. A file hashed in an earlier scan joins in with that hash.
fn queue_full(tx: &Connection, generation: i64) -> Result<()> {
    // A big file that has a full hash but no partial one would not be matched by partial
    // hash, so its whole size class is read in full instead.
    let sql = format!(
        "INSERT INTO queue(file_id) SELECT min(f.id) FROM files f
          WHERE f.generation=?1 AND f.status='ok' AND f.full_hash IS NULL AND f.size IN ({SHARED_SIZES})
            AND (f.size<={SMALL}
              OR (f.size,f.partial_hash) IN (SELECT size,partial_hash FROM
                   (SELECT DISTINCT size,partial_hash,dev,ino FROM files
                     WHERE generation=?1 AND status='ok' AND partial_hash IS NOT NULL)
                   GROUP BY size,partial_hash HAVING count(*)>1)
              OR f.size IN (SELECT size FROM files WHERE generation=?1 AND status='ok'
                   AND size>{SMALL} AND full_hash IS NOT NULL AND partial_hash IS NULL))
          GROUP BY f.dev,f.ino ORDER BY f.ino"
    );
    fill_queue(tx, &sql, generation)
}

pub fn partial_pass(scan: &mut Scan, cursor: i64) -> Result<()> {
    pass(scan, cursor, HashKind::Partial)?;
    let (run_id, generation) = (scan.run_id, scan.generation);
    scan.commit(|tx| {
        queue_full(tx, generation)?;
        tx.execute(
            "UPDATE runs SET bytes_total=bytes_read+(SELECT coalesce(sum(size),0) FROM queue q JOIN files f ON f.id=q.file_id)
              WHERE id=?1",
            [run_id],
        )?;
        set_phase(tx, run_id, "full")
    })
}

pub fn full_pass(scan: &mut Scan, cursor: i64) -> Result<()> {
    pass(scan, cursor, HashKind::Full)?;
    super::walk::changed_since(scan)?;
    let run_id = scan.run_id;
    scan.commit(|tx| {
        tx.execute("DELETE FROM queue", [])?;
        set_phase(tx, run_id, "groups")
    })
}

struct Job {
    seq: i64,
    dir_id: i64,
    name: Vec<u8>,
    facts: Facts,
}

fn next_jobs(conn: &Connection, after: i64, most: i64) -> Result<Vec<Job>> {
    let mut stmt = conn.prepare_cached(
        "SELECT q.seq,f.dir_id,f.name,f.size,f.mtime_ns,f.ctime_ns,f.dev,f.ino,f.nlink
           FROM queue q JOIN files f ON f.id=q.file_id WHERE q.seq>?1 ORDER BY q.seq LIMIT ?2",
    )?;
    let rows = stmt.query_map([after, most], |r| {
        Ok(Job {
            seq: r.get(0)?,
            dir_id: r.get(1)?,
            name: r.get(2)?,
            facts: Facts {
                size: r.get(3)?,
                mtime_ns: r.get(4)?,
                ctime_ns: r.get(5)?,
                dev: r.get(6)?,
                ino: r.get(7)?,
                nlink: r.get(8)?,
                kind: Kind::File,
            },
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The next file as its row has it now, and its place: a rename or move by TidyDrive since the
/// row was read gives both another one.
fn now_at(scan: &Scan, seq: i64) -> Result<Option<(Job, Vec<Vec<u8>>)>> {
    let job = next_jobs(&scan.conn, seq - 1, 1)?
        .pop()
        .filter(|j| j.seq == seq);
    Ok(match job {
        Some(job) => {
            let names = Paths::default().names(&scan.conn, job.dir_id)?;
            Some((job, names))
        }
        None => None,
    })
}

fn pass(scan: &mut Scan, cursor: i64, kind: HashKind) -> Result<()> {
    let mut at = cursor;
    let mut noted = HashSet::new();
    let mut results: Vec<(Facts, HashOutcome, bool)> = Vec::new();
    // A whole read of a file is a proof of what it holds (`proved.rs`): the scan's reads leave
    // their marks too. `hash_file` looked at the open file before and after the read.
    let marks = kind == HashKind::Full && !scan.tree.times_untrusted();
    loop {
        let jobs = next_jobs(&scan.conn, at, 500)?;
        if jobs.is_empty() {
            return Ok(());
        }
        for mut job in jobs {
            let mut names = Paths::default().names(&scan.conn, job.dir_id)?;
            let mut outcome =
                hash_file(&scan.tree, &names, &job.name, &job.facts, kind, scan.gate)?;
            // Renamed or moved just now: once more, where it is by now.
            if !matches!(outcome, HashOutcome::Hashed(_))
                && let Some((now, place)) = now_at(scan, job.seq)?
                && (&place, &now.name, &now.facts) != (&names, &job.name, &job.facts)
            {
                (job, names) = (now, place);
                outcome = hash_file(&scan.tree, &names, &job.name, &job.facts, kind, scan.gate)?;
            }
            if outcome == HashOutcome::Changed
                && scan.tree.folder(&names).err() == Some(ReadError::Moved)
            {
                super::walk::not_at_its_place(scan, job.dir_id, &names, &mut noted)?;
            }
            let mark = marks && crate::proved::settled(job.facts.ctime_ns);
            results.push((job.facts, outcome, mark));
            at = job.seq;
            if scan.batch_due(results.len()) {
                write(scan, &mut results, kind, at)?;
            }
        }
        write(scan, &mut results, kind, at)?;
    }
}

fn write(
    scan: &mut Scan,
    results: &mut Vec<(Facts, HashOutcome, bool)>,
    kind: HashKind,
    at: i64,
) -> Result<()> {
    let rows = std::mem::take(results);
    let (run_id, generation) = (scan.run_id, scan.generation);
    scan.commit(|tx| {
        for (facts, outcome, mark) in rows {
            if let (true, HashOutcome::Hashed(hash)) = (mark, &outcome) {
                let f = &facts;
                crate::proved::set_mark(tx, (f.dev, f.ino, f.size, f.mtime_ns, f.ctime_ns), hash)?;
            }
            write_one(tx, generation, kind, &facts, outcome)?;
        }
        tx.execute("UPDATE runs SET cursor=?2 WHERE id=?1", params![run_id, at])?;
        Ok(())
    })
}

/// The result goes to every name of the physical file.
fn write_one(
    tx: &Connection,
    generation: i64,
    kind: HashKind,
    facts: &Facts,
    outcome: HashOutcome,
) -> Result<()> {
    let status = match outcome {
        HashOutcome::Hashed(hash) => {
            let sql = match kind {
                HashKind::Partial => {
                    "UPDATE files SET partial_hash=?1 WHERE dev=?2 AND ino=?3 AND generation=?4
                       AND size=?5 AND mtime_ns=?6 AND ctime_ns=?7 AND status='ok' AND ?8 IS NOT NULL"
                }
                HashKind::Full => {
                    "UPDATE files SET full_hash=?1, hashed_at=?8 WHERE dev=?2 AND ino=?3 AND generation=?4
                       AND size=?5 AND mtime_ns=?6 AND ctime_ns=?7 AND status='ok'"
                }
            };
            tx.prepare_cached(sql)?.execute(params![
                hash,
                facts.dev,
                facts.ino,
                generation,
                facts.size,
                facts.mtime_ns,
                facts.ctime_ns,
                db::now()
            ])?;
            return Ok(());
        }
        HashOutcome::Changed => "changed",
        HashOutcome::Denied => "no_permission",
        HashOutcome::Failed(_) => "error",
    };
    tx.prepare_cached(
        "UPDATE files SET status=?1, partial_hash=NULL, full_hash=NULL, hashed_at=NULL
          WHERE dev=?2 AND ino=?3 AND generation=?4",
    )?
    .execute(params![status, facts.dev, facts.ino, generation])?;
    Ok(())
}
