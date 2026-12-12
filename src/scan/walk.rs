//! Lists every folder under the root. A folder is marked walked in the same transaction as its
//! last entries, so after a cut the walk goes on with the folders that are not marked.

use super::{Scan, set_phase};
use crate::db::{self, Paths};
use crate::fsread::{Facts, Kind, ReadError};
use anyhow::{Result, bail};
use rusqlite::{Connection, params};

/// Never entered, wherever they are.
pub const SAFE_BIN: &[u8] = b".tidydrive-safebin";
pub const LEFT_OUT: [&[u8]; 2] = [b".zfs", SAFE_BIN];
/// The start of the name of a file TidyDrive is in the middle of making (Copy to Archive). It
/// is not a real file yet, so it is never listed.
pub const PART_FILE: &[u8] = b".tidydrive-part-";

enum Found {
    Folder {
        dir_id: i64,
        depth: i64,
        name: Vec<u8>,
        facts: Facts,
    },
    File {
        dir_id: i64,
        name: Vec<u8>,
        facts: Facts,
    },
    Skipped {
        dir_id: i64,
        name: Vec<u8>,
        reason: &'static str,
    },
    Walked {
        dir_id: i64,
        mtime_ns: i64,
        whole: bool,
    },
}

pub fn walk(scan: &mut Scan) -> Result<()> {
    let root_dir = add_root(scan)?;
    let mut found: Vec<Found> = Vec::new();
    let mut paths = Paths::default();
    loop {
        let todo: Vec<(i64, i64, i64, Vec<u8>)> = scan
            .conn
            .prepare_cached(
                "SELECT id,depth,parent_id,name FROM dirs WHERE generation=?1 AND walked=0 ORDER BY id LIMIT 200",
            )?
            .query_map([scan.generation], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        if todo.is_empty() {
            break;
        }
        for (dir_id, depth, parent_id, name) in todo {
            let names = paths.names(&scan.conn, dir_id)?;
            let outcome = read_folder(scan, &names, dir_id, depth, &mut found);
            let problem = match outcome {
                Ok(()) => None,
                Err(e) => match e.downcast_ref::<ReadError>() {
                    Some(ReadError::Stopped) | None => return Err(e),
                    Some(problem) => Some(*problem),
                },
            };
            match problem {
                None => {}
                Some(e) if dir_id == root_dir => bail!("cannot read the root folder ({e})"),
                Some(e) => {
                    let reason = if e == ReadError::Denied {
                        "no_permission"
                    } else {
                        "error"
                    };
                    found.push(Found::Skipped {
                        dir_id: parent_id,
                        name,
                        reason,
                    });
                    found.push(Found::Walked {
                        dir_id,
                        mtime_ns: 0,
                        whole: false,
                    });
                }
            }
            if scan.batch_due(found.len()) {
                write(scan, &mut found)?;
            }
        }
        write(scan, &mut found)?;
    }
    finish(scan)
}

fn add_root(scan: &mut Scan) -> Result<i64> {
    let (root_id, generation) = (scan.root_id, scan.generation);
    scan.conn.execute(
        "INSERT INTO dirs(root_id,parent_id,depth,name,generation) VALUES(?1,0,0,x'',?2)
         ON CONFLICT(root_id,parent_id,name) DO UPDATE SET
           walked=CASE WHEN generation=?2 THEN walked ELSE 0 END, generation=?2",
        params![root_id, generation],
    )?;
    Ok(scan.conn.query_row(
        "SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0",
        [root_id],
        |r| r.get(0),
    )?)
}

/// Entries of a huge folder are written part by part; only `Walked` closes the folder.
fn read_folder(
    scan: &mut Scan,
    folder_names: &[Vec<u8>],
    dir_id: i64,
    depth: i64,
    found: &mut Vec<Found>,
) -> Result<()> {
    scan.gate.before_stat()?;
    let folder = scan.tree.folder(folder_names)?;
    let before = folder.facts()?;
    if before.dev != scan.tree.dev {
        // Another file system is mounted here; its files are not ours to list.
        return Err(ReadError::Other(0).into());
    }
    let names = folder.names()?;
    for name in names {
        if name.starts_with(PART_FILE) {
            continue;
        }
        if LEFT_OUT.contains(&name.as_slice()) {
            found.push(Found::Skipped {
                dir_id,
                name,
                reason: "left_out",
            });
            continue;
        }
        scan.gate.before_stat()?;
        let facts = match folder.stat(&name) {
            Ok(facts) => facts,
            Err(ReadError::Stopped) => return Err(ReadError::Stopped.into()),
            Err(ReadError::Denied) => {
                found.push(Found::Skipped {
                    dir_id,
                    name,
                    reason: "no_permission",
                });
                continue;
            }
            Err(_) => {
                found.push(Found::Skipped {
                    dir_id,
                    name,
                    reason: "error",
                });
                continue;
            }
        };
        found.push(match facts.kind {
            Kind::Folder if facts.dev != scan.tree.dev => Found::Skipped {
                dir_id,
                name,
                reason: "other_file_system",
            },
            Kind::Folder => Found::Folder {
                dir_id,
                depth: depth + 1,
                name,
                facts,
            },
            Kind::File => Found::File {
                dir_id,
                name,
                facts,
            },
            Kind::Symlink => Found::Skipped {
                dir_id,
                name,
                reason: "symlink",
            },
            Kind::Special => Found::Skipped {
                dir_id,
                name,
                reason: "special",
            },
        });
        if scan.batch_due(found.len()) {
            write(scan, found)?;
        }
    }
    let after = folder.facts()?;
    let whole = after.mtime_ns == before.mtime_ns && after.ctime_ns == before.ctime_ns;
    found.push(Found::Walked {
        dir_id,
        mtime_ns: after.mtime_ns,
        whole,
    });
    Ok(())
}

pub(crate) fn extension(name: &[u8]) -> String {
    let text = String::from_utf8_lossy(name);
    match text.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 12 => ext.to_lowercase(),
        _ => String::new(),
    }
}

fn write(scan: &mut Scan, found: &mut Vec<Found>) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let rows = std::mem::take(found);
    let (root_id, generation) = (scan.root_id, scan.generation);
    let fresh_ns = scan.settings.fresh_minutes as i64 * 60_000_000_000;
    let now_ns = chrono::Local::now().timestamp_nanos_opt().unwrap_or(0);
    scan.commit(|tx| {
        for row in rows {
            write_one(tx, root_id, generation, fresh_ns, now_ns, row)?;
        }
        Ok(())
    })
}

fn write_one(
    tx: &Connection,
    root_id: i64,
    generation: i64,
    fresh_ns: i64,
    now_ns: i64,
    row: Found,
) -> Result<()> {
    match row {
        Found::Folder {
            dir_id,
            depth,
            name,
            facts,
        } => {
            tx.prepare_cached(
                "INSERT INTO dirs(root_id,parent_id,depth,name,mtime_ns,generation)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(root_id,parent_id,name) DO UPDATE SET depth=?3, mtime_ns=?5,
                   walked=CASE WHEN generation=?6 THEN walked ELSE 0 END, generation=?6",
            )?
            .execute(params![
                root_id,
                dir_id,
                depth,
                name,
                facts.mtime_ns,
                generation
            ])?;
        }
        Found::File {
            dir_id,
            name,
            facts,
        } => {
            // A clock-skewed future date is not "fresh"; only a near one is.
            let fresh = (now_ns - facts.mtime_ns).abs() < fresh_ns;
            let status = if fresh { "fresh" } else { "ok" };
            tx.prepare_cached(
                "INSERT INTO files(dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,generation,status)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                 ON CONFLICT(dir_id,name) DO UPDATE SET
                   partial_hash=CASE WHEN size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND ino=?8 THEN partial_hash END,
                   full_hash=CASE WHEN size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND ino=?8 THEN full_hash END,
                   hashed_at=CASE WHEN size=?4 AND mtime_ns=?5 AND ctime_ns=?6 AND ino=?8 THEN hashed_at END,
                   size=?4, mtime_ns=?5, ctime_ns=?6, dev=?7, ino=?8, nlink=?9, generation=?10, status=?11",
            )?
            .execute(params![
                dir_id, name, extension(&name), facts.size, facts.mtime_ns, facts.ctime_ns,
                facts.dev, facts.ino, facts.nlink, generation, status
            ])?;
        }
        Found::Skipped {
            dir_id,
            name,
            reason,
        } => {
            tx.prepare_cached(
                "INSERT INTO skipped(dir_id,name,reason,generation) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(dir_id,name) DO UPDATE SET reason=?3, generation=?4",
            )?
            .execute(params![dir_id, name, reason, generation])?;
        }
        Found::Walked {
            dir_id,
            mtime_ns,
            whole,
        } => {
            tx.prepare_cached(
                "UPDATE dirs SET walked=1, mtime_ns=?2, listed_whole=?3 WHERE id=?1",
            )?
            .execute(params![dir_id, mtime_ns, whole])?;
        }
    }
    Ok(())
}

fn finish(scan: &mut Scan) -> Result<()> {
    let (run_id, generation, root_id) = (scan.run_id, scan.generation, scan.root_id);
    let now_files: i64 = scan.conn.query_row(
        "SELECT count(*) FROM files WHERE generation=?1",
        [generation],
        |r| r.get(0),
    )?;
    let had_files: bool = scan.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM files f JOIN dirs d ON d.id=f.dir_id
           WHERE d.root_id=?1 AND f.generation<>?2 AND f.status<>'gone')",
        params![root_id, generation],
        |r| r.get(0),
    )?;
    if now_files == 0 && had_files {
        bail!("the root folder looks empty but had files before; is it mounted?");
    }
    scan.commit(|tx| {
        // "Gone" folders stay as rows, so a returning folder keeps its id.
        tx.execute(
            "UPDATE files SET status='gone' WHERE generation<>?1 AND status<>'gone'",
            [generation],
        )?;
        tx.execute("DELETE FROM skipped WHERE generation<>?1", [generation])?;
        tx.execute(
            "UPDATE dirs SET fingerprint=NULL WHERE fingerprint IS NOT NULL",
            [],
        )?;
        tx.execute(
            "UPDATE runs SET files_seen=?2,
               dirs_seen=(SELECT count(*) FROM dirs WHERE generation=?3) WHERE id=?1",
            params![run_id, now_files, generation],
        )?;
        set_phase(tx, run_id, "size-group")
    })?;
    tracing::info!(
        run = run_id,
        files = now_files,
        at = db::now(),
        "walk finished"
    );
    Ok(())
}
