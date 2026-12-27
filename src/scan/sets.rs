//! What a folder holds, as a set of contents, to tell which of two folders is the fuller one.
//! Only the files directly in a folder count, and a file that was not read counts as a
//! content of its own: nothing is ever taken for the same by its name or size.

use crate::keeper::Pair;
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::rc::Rc;

/// Files that systems leave in folders; they say nothing about a set.
const NOISE: [&[u8]; 3] = [b"thumbs.db", b"desktop.ini", b".ds_store"];

#[derive(Default)]
pub struct Sets {
    known: HashMap<i64, Rc<Vec<u128>>>,
    pairs: HashMap<(i64, i64), Pair>,
}

/// A key for a content: its hash, or for an unread file its own row.
pub fn content_key(hash: Option<&[u8]>, id: i64) -> u128 {
    match hash {
        Some(h) if h.len() >= 16 => u128::from_le_bytes(h[..16].try_into().unwrap()),
        // Never the start of a real hash, as far as chance goes.
        _ => (u128::from(u64::MAX) << 64) | id as u128,
    }
}

/// The key of a file by the file itself (device and inode), for a file with several names and no
/// hash: all its names have this one key.
pub fn inode_key(dev: i64, ino: i64) -> u128 {
    let mut h = blake3::Hasher::new();
    h.update(b"names of one file");
    h.update(&dev.to_le_bytes());
    h.update(&ino.to_le_bytes());
    u128::from_le_bytes(h.finalize().as_bytes()[..16].try_into().unwrap())
}

impl Sets {
    fn of(&mut self, conn: &Connection, generation: i64, dir: i64) -> Result<Rc<Vec<u128>>> {
        if let Some(set) = self.known.get(&dir) {
            return Ok(set.clone());
        }
        let mut set = Vec::new();
        let mut stmt = conn.prepare_cached(
            "SELECT id,full_hash,name FROM files WHERE dir_id=?1 AND generation=?2 AND size>0 AND status<>'gone'",
        )?;
        let mut rows = stmt.query(params![dir, generation])?;
        while let Some(r) = rows.next()? {
            let name = r.get_ref(2)?.as_blob()?;
            if !NOISE.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                set.push(content_key(r.get_ref(1)?.as_blob_or_null()?, r.get(0)?));
            }
        }
        set.sort_unstable();
        set.dedup();
        if self.known.len() > 50_000 {
            self.known.clear();
        }
        let set = Rc::new(set);
        self.known.insert(dir, set.clone());
        Ok(set)
    }

    /// The folder `a` compared with the folder `b`.
    pub fn pair(&mut self, conn: &Connection, generation: i64, a: i64, b: i64) -> Result<Pair> {
        if a == b {
            return Ok(Pair::SAME);
        }
        if let Some(pair) = self.pairs.get(&(a, b)) {
            return Ok(*pair);
        }
        let (one, two) = (self.of(conn, generation, a)?, self.of(conn, generation, b)?);
        let (mut i, mut j, mut shared) = (0, 0, 0);
        while i < one.len() && j < two.len() {
            match one[i].cmp(&two[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    shared += 1;
                    i += 1;
                    j += 1;
                }
            }
        }
        let pair = Pair {
            mine: one.len(),
            theirs: two.len(),
            shared,
        };
        if self.pairs.len() > 500_000 {
            self.pairs.clear();
        }
        self.pairs.insert((a, b), pair);
        self.pairs.insert((b, a), pair.turned());
        Ok(pair)
    }
}
