//! Folder fingerprints, from the deepest folders up. A folder gets one only when every entry
//! in it is a file with a known full hash (or an empty file) or a folder with a fingerprint.

use super::{Scan, set_phase};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

pub(super) struct Outcome {
    pub(super) dir_id: i64,
    pub(super) fingerprint: Option<Vec<u8>>,
    pub(super) total_size: i64,
    pub(super) file_count: i64,
}

/// The cursor is the last finished folder in the order (deepest first, then id), kept as
/// that folder's id.
pub fn fingerprints(scan: &mut Scan, cursor: i64) -> Result<()> {
    let generation = scan.generation;
    let mut place: (i64, i64) = scan
        .conn
        .query_row("SELECT depth,id FROM dirs WHERE id=?1", [cursor], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .unwrap_or((i64::MAX, 0));
    // Children must be in the index before their parent is worked out, so results are
    // written before the next level up starts.
    let mut level = place.0;
    let mut done: Vec<Outcome> = Vec::new();
    loop {
        let todo: Vec<(i64, i64, bool)> = scan
            .conn
            .prepare_cached(
                "SELECT id,depth,listed_whole FROM dirs
                  WHERE generation=?1 AND (depth<?2 OR (depth=?2 AND id>?3))
                  ORDER BY depth DESC, id LIMIT 500",
            )?
            .query_map(params![generation, place.0, place.1], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        if todo.is_empty() {
            break;
        }
        for (dir_id, depth, whole) in todo {
            if depth != level || scan.batch_due(done.len()) {
                write(scan, &mut done)?;
                level = depth;
            }
            done.push(one(&scan.conn, generation, dir_id, whole)?);
            place = (depth, dir_id);
        }
    }
    write(scan, &mut done)?;
    let run_id = scan.run_id;
    scan.commit(|tx| set_phase(tx, run_id, "folder-groups"))
}

fn field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

pub(super) fn one(conn: &Connection, generation: i64, dir_id: i64, whole: bool) -> Result<Outcome> {
    let mut out = Outcome {
        dir_id,
        fingerprint: None,
        total_size: 0,
        file_count: 0,
    };
    let mut complete = whole;
    let mut hasher = blake3::Hasher::new();
    let mut stmt = conn.prepare_cached(
        "SELECT name,fingerprint,total_size,file_count FROM dirs
          WHERE parent_id=?1 AND generation=?2 ORDER BY name",
    )?;
    let mut rows = stmt.query(params![dir_id, generation])?;
    while let Some(row) = rows.next()? {
        out.total_size += row.get::<_, i64>(2)?;
        out.file_count += row.get::<_, i64>(3)?;
        match row.get_ref(1)?.as_blob_or_null()? {
            Some(print) => {
                field(&mut hasher, b"folder");
                field(&mut hasher, row.get_ref(0)?.as_blob()?);
                field(&mut hasher, print);
            }
            None => complete = false,
        }
    }
    let empty = blake3::hash(b"");
    let mut stmt = conn.prepare_cached(
        "SELECT name,size,status,full_hash FROM files
          WHERE dir_id=?1 AND generation=?2 AND status<>'gone' ORDER BY name",
    )?;
    let mut rows = stmt.query(params![dir_id, generation])?;
    while let Some(row) = rows.next()? {
        let size: i64 = row.get(1)?;
        out.total_size += size;
        out.file_count += 1;
        let hash = match row.get_ref(3)?.as_blob_or_null()? {
            Some(hash) => Some(hash),
            None if size == 0 => Some(empty.as_bytes().as_slice()),
            None => None,
        };
        match hash {
            Some(hash) if row.get_ref(2)?.as_str()? == "ok" => {
                field(&mut hasher, b"file");
                field(&mut hasher, row.get_ref(0)?.as_blob()?);
                field(&mut hasher, hash);
            }
            _ => complete = false,
        }
    }
    let skipped: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM skipped WHERE dir_id=?1)")?
        .query_row([dir_id], |r| r.get(0))?;
    if complete && !skipped {
        out.fingerprint = Some(hasher.finalize().as_bytes().to_vec());
    }
    Ok(out)
}

fn write(scan: &mut Scan, done: &mut Vec<Outcome>) -> Result<()> {
    if done.is_empty() {
        return Ok(());
    }
    let rows = std::mem::take(done);
    let run_id = scan.run_id;
    scan.commit(|tx| {
        let last = rows[rows.len() - 1].dir_id;
        for row in rows {
            tx.prepare_cached(
                "UPDATE dirs SET fingerprint=?2,total_size=?3,file_count=?4 WHERE id=?1",
            )?
            .execute(params![
                row.dir_id,
                row.fingerprint,
                row.total_size,
                row.file_count
            ])?;
        }
        tx.execute(
            "UPDATE runs SET cursor=?2 WHERE id=?1",
            params![run_id, last],
        )?;
        Ok(())
    })
}
