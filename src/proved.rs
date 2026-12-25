//! What an Archive file really holds (ruling CK, B1): "the Archive has it" is said, and Copy to
//! Archive leaves a file out, only after the Archive's file was read, now or before with a mark
//! that still holds. A stored fingerprint only says which files are worth reading.
//!
//! A mark (`proved`) is the file's five facts (device, inode, size, both times) with the
//! fingerprint of a whole read, taken from the OPEN file before and after that read, never from
//! a look at a path. It holds while the five facts are the same. A mark is never a reason to
//! remove a file: clean-ups, purges, merges and moves read files again themselves.

use crate::db;
use crate::drives::open_rel;
use crate::gate::{CHUNK, Gate, Stopped};
use crate::safe::disk::{self, Folder, Kind, Stat};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::cell::{Cell, RefCell};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

/// A file changed less than this before its read gets no mark: a second change in the same tick
/// of the file system's clock would leave the change time as it was.
const SETTLED_NS: i64 = 2_000_000_000;
/// How often a job is told how far its reads of the Archive are, and asked for its Stop.
const BEAT: Duration = Duration::from_millis(700);

/// The files of the Archive that a job reads to be sure: counts the bytes for its card, and
/// asks for its Stop between blocks.
pub struct Watch<'a> {
    /// Told the bytes read so far and, while the reads wait for a pause to end, the words for
    /// that; answers true when the job's Stop was pressed.
    beat: &'a dyn Fn(i64, &str) -> Result<bool>,
    read: Cell<i64>,
    last: Cell<Instant>,
    said: RefCell<String>,
}

impl<'a> Watch<'a> {
    pub fn new(beat: &'a dyn Fn(i64, &str) -> Result<bool>, read: i64) -> Watch<'a> {
        Watch {
            beat,
            read: Cell::new(read),
            last: Cell::new(Instant::now()),
            said: RefCell::default(),
        }
    }

    fn ask(&self, words: &str) -> Result<()> {
        if self.last.get().elapsed() < BEAT && *self.said.borrow() == words {
            return Ok(());
        }
        self.last.set(Instant::now());
        *self.said.borrow_mut() = words.to_string();
        if (self.beat)(self.read.get(), words)? {
            return Err(crate::drive_copy::StopAsked.into());
        }
        Ok(())
    }

    pub fn bytes(&self) -> i64 {
        self.read.get()
    }

    /// Writes down the bytes read so far; at the end of the job's work.
    pub fn flush(&self) {
        if let Err(e) = (self.beat)(self.read.get(), "")
            && !e.is::<Stopped>()
        {
            tracing::warn!(problem = %e, "how much of the Archive was read is not written down");
        }
    }
}

/// An Archive file's content, by a read or a mark that holds.
pub struct Proof {
    pub stat: Stat,
    pub hash: Vec<u8>,
}

fn now_ns() -> i64 {
    chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
}

/// Whether a file with this change time may get a mark from a read that begins now.
pub fn settled(ctime_ns: i64) -> bool {
    ctime_ns.saturating_add(SETTLED_NS) <= now_ns()
}

/// The fingerprint of the mark that holds for these facts, if there is one.
pub fn mark(conn: &Connection, st: &Stat) -> Result<Option<Vec<u8>>> {
    // A copy that may not be on the disk is no proof (ruling CY 2).
    if crate::safe::unsaved::in_archive(conn, st)? {
        return Ok(None);
    }
    Ok(conn
        .prepare_cached(
            "SELECT hash FROM proved WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4 AND ctime_ns=?5",
        )?
        .query_row(
            params![st.dev, st.ino, st.size, st.mtime_ns, st.ctime_ns],
            |r| r.get(0),
        )
        .optional()?)
}

/// Sets the mark of a file. The caller read the whole file through its open handle, and that
/// handle had the facts `st` before and after the read; `settled` was true before it.
pub fn set_mark(conn: &Connection, st: (i64, i64, i64, i64, i64), hash: &[u8]) -> Result<()> {
    let (dev, ino, size, mtime_ns, ctime_ns) = st;
    conn.prepare_cached(
        "INSERT OR REPLACE INTO proved(dev,ino,size,mtime_ns,ctime_ns,hash,at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
    )?
    .execute(params![dev, ino, size, mtime_ns, ctime_ns, hash, db::now()])?;
    Ok(())
}

/// Lets go of a file's mark: it changed, was renamed, or got a second name.
pub fn drop_mark(conn: &Connection, dev: i64, ino: i64) -> Result<()> {
    conn.prepare_cached("DELETE FROM proved WHERE dev=?1 AND ino=?2")?
        .execute([dev, ino])?;
    Ok(())
}

/// Lets go of the marks of files the index does not hold as they were then; after a whole scan.
pub fn prune(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM proved WHERE NOT EXISTS(SELECT 1 FROM files f WHERE f.dev=proved.dev
            AND f.ino=proved.ino AND f.size=proved.size AND f.mtime_ns=proved.mtime_ns
            AND f.ctime_ns=proved.ctime_ns)",
        [],
    )?;
    Ok(())
}

/// Reads a whole file of the Archive at the scan's pace, waiting while reading is paused as the
/// scan does; the job's Stop is asked for all the while. None when it cannot be read, or is not
/// `size` long.
fn read(fd: &OwnedFd, size: i64, gate: &Gate, watch: Option<&Watch>) -> Result<Option<Vec<u8>>> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut done: i64 = 0;
    loop {
        // One byte past the end is asked for too, so a file that grew is seen.
        let step = ((size - done).max(0) + 1).min(CHUNK as i64) as usize;
        match watch {
            Some(w) => {
                w.ask("")?;
                gate.before_read_asking(step, &mut || {
                    w.ask(&match gate.paused_until().filter(|_| !gate.user_paused()) {
                        Some(t) => format!(
                            "Waiting: TidyDrive does not read the Archive until {}.",
                            t.format("%H:%M")
                        ),
                        None => "Waiting: reading the Archive is paused.".to_string(),
                    })
                })?;
            }
            None => gate.before_read(step)?,
        }
        crate::safe::failpoint::slow("proof_block");
        let got = match rustix::io::pread(fd, &mut buf[..step], done as u64) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return Ok(None),
            Ok(n) => n,
        };
        if got == 0 {
            break;
        }
        gate.after_read(got);
        hasher.update(&buf[..got]);
        done += got as i64;
        if let Some(w) = watch {
            w.read.set(w.read.get() + got as i64);
        }
        if done > size {
            return Ok(None);
        }
    }
    Ok((done == size).then(|| hasher.finalize().as_bytes().to_vec()))
}

/// What the Archive's file at `at` holds: by its mark when that holds, else by reading it whole
/// now. None when it is not there, cannot be read, changed meanwhile, or is not at that path as
/// that very file any more. Right before the answer the path is looked at again, so the answer
/// is about the file that is there now. A stored fingerprint that turns out wrong is put right.
pub fn prove(
    conn: &Connection,
    root: &Folder,
    at: &[u8],
    gate: &Gate,
    watch: Option<&Watch>,
) -> Result<Option<Proof>> {
    let Ok(fd) = open_rel(root, at).and_then(|(dir, name)| dir.open_file(&name)) else {
        return Ok(None);
    };
    let Ok(was) = disk::stat_fd(&fd) else {
        return Ok(None);
    };
    if was.kind != Kind::File {
        return Ok(None);
    }
    if crate::safe::unsaved::in_archive(conn, &was)? {
        return Ok(None);
    }
    // Nor is one in a folder that may not be.
    let up = crate::shield::parent(at);
    let archive = crate::places::Place::Archive;
    if !matches!(
        crate::safe::unsaved::on_the_way(conn, &archive, root, up),
        Ok(None)
    ) {
        return Ok(None);
    }
    let may_mark = settled(was.ctime_ns);
    let hash = match mark(conn, &was)? {
        Some(h) => h,
        None => {
            let Some(hash) = read(&fd, was.size, gate, watch)? else {
                return Ok(None);
            };
            crate::safe::failpoint::slow("proof_read");
            if !disk::stat_fd(&fd).is_ok_and(|is| is.five_facts() == was.five_facts()) {
                drop_mark(conn, was.dev, was.ino)?;
                return Ok(None);
            }
            if may_mark && !root.times_untrusted().unwrap_or(true) {
                set_mark(conn, was.five_facts(), &hash)?;
            }
            hash
        }
    };
    put_right(conn, &fd, &was, &hash)?;
    crate::safe::failpoint::slow("proof_claim");
    let still = open_rel(root, at)
        .and_then(|(dir, name)| dir.stat(&name))
        .is_ok_and(|is| is.kind == Kind::File && is.five_facts() == was.five_facts());
    Ok(still.then_some(Proof { stat: was, hash }))
}

/// A stored fingerprint of this very file (the same five facts) that is not what was read is
/// put right, it leaves the findings that rest on it, and a pass and a whole scan are owed.
fn put_right(conn: &Connection, fd: &OwnedFd, st: &Stat, hash: &[u8]) -> Result<()> {
    let wrong: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM files WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4
                AND ctime_ns=?5 AND full_hash IS NOT NULL AND full_hash<>?6)",
        )?
        .query_row(
            params![st.dev, st.ino, st.size, st.mtime_ns, st.ctime_ns, hash],
            |r| r.get(0),
        )?;
    if !wrong {
        return Ok(());
    }
    let quick = crate::drive_match::quick_print(fd, st.size).ok().flatten();
    crate::safe::reindex::in_one(conn, || {
        let rows: Vec<(i64, i64)> = conn
            .prepare_cached(
                "SELECT id,dir_id FROM files WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4
                    AND ctime_ns=?5 AND status<>'gone'",
            )?
            .query_map(
                params![st.dev, st.ino, st.size, st.mtime_ns, st.ctime_ns],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        conn.execute(
            "UPDATE files SET full_hash=?6, partial_hash=?7, hashed_at=?8,
                    status=CASE status WHEN 'ok' THEN 'added' ELSE status END
              WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4 AND ctime_ns=?5",
            params![
                st.dev,
                st.ino,
                st.size,
                st.mtime_ns,
                st.ctime_ns,
                hash,
                quick,
                db::now()
            ],
        )?;
        // The findings that said it is a copy, its folders' too, go now; the pass over its
        // folder works out what is true.
        crate::safe::reindex::not_as_thought(conn, &rows)?;
        tracing::warn!(
            "a stored fingerprint was not what its file holds; put right, its findings went"
        );
        crate::safe::reindex::want_scan(conn)
    })
}
