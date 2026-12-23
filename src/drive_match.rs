//! Matching a drive file with the Archive's files by content, as cheaply as it can be told:
//! by size alone (no Archive file has that size), by a quick fingerprint of a few parts of the
//! file (the same one the index keeps), and only then by a full fingerprint. Used by both the
//! drive scan and Copy to Archive.

use crate::db::Paths;
use crate::drives::{hash_fd, open_rel};
use crate::gate::{Gate, Stopped};
use crate::safe::disk::{Folder, Kind};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;
use std::os::fd::OwnedFd;

/// Files up to this size have no quick fingerprint; it would read most of them anyway.
pub const SMALL: i64 = crate::fsread::SMALL;
const PART: usize = 64 * 1024;
const MIDDLE_FROM: i64 = 64 * 1024 * 1024;

/// How a drive file was told apart from the Archive's files, or found among them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decided {
    /// No Archive file has its size: new, without reading it to compare.
    Size,
    /// Its quick fingerprint matched no Archive file of its size: new.
    Quick,
    /// Its full fingerprint, read now or by an earlier scan.
    Full,
}

/// How many files were decided each way.
#[derive(Default, Clone, Copy)]
pub struct HowDecided {
    pub size: i64,
    pub quick: i64,
    pub full: i64,
}

impl HowDecided {
    pub fn add(&mut self, d: Decided) {
        match d {
            Decided::Size => self.size += 1,
            Decided::Quick => self.quick += 1,
            Decided::Full => self.full += 1,
        }
    }
}

/// The quick fingerprint of an open file, made just as the index makes it (fsread.rs): xxh3 of
/// the first and last 64 KB, and the middle 64 KB of a file over 64 MB. None for a small file.
pub fn quick_print(fd: &OwnedFd, size: i64) -> Result<Option<Vec<u8>>> {
    quick_print_with(size, &mut |buf, at| loop {
        match rustix::io::pread(fd, &mut *buf, at) {
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(anyhow!("cannot read: {e}")),
            Ok(n) => return Ok(n),
        }
    })
}

/// `quick_print`, reading through `read` (a block at an offset): a share's file is read within
/// the share's time limits.
pub fn quick_print_with(
    size: i64,
    read: &mut dyn FnMut(&mut [u8], u64) -> Result<usize>,
) -> Result<Option<Vec<u8>>> {
    if size <= SMALL {
        return Ok(None);
    }
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; PART];
    let size_u = size as u64;
    let mut spots = vec![0, size_u - PART as u64];
    if size > MIDDLE_FROM {
        spots.push(size_u / 2 - PART as u64 / 2);
    }
    for at in spots {
        let mut done = 0;
        while done < PART {
            match read(&mut buf[done..], at + done as u64)? {
                0 => return Err(anyhow!("the file got shorter while it was read")),
                n => done += n,
            }
        }
        hasher.update(&buf);
    }
    Ok(Some(hasher.digest128().to_be_bytes().to_vec()))
}

/// A file this job copied into the Archive.
struct JobFile {
    full: Vec<u8>,
    path: Vec<u8>,
    quick: Option<Option<Vec<u8>>>,
}

/// Archive files that may hold a drive file's content: ids from the index, and places in the
/// list of files this job copied in.
#[derive(Default)]
pub struct Among {
    ids: Vec<i64>,
    job: Vec<usize>,
}

impl Among {
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.job.is_empty()
    }
}

/// The Archive's files by content: the index, plus what this job copied in already. The sizes
/// are read once, so most files are decided without asking the index anything.
pub struct Archive<'a> {
    conn: &'a Connection,
    root: Option<&'a Folder>,
    paths: Paths,
    sizes: HashMap<i64, Vec<i64>>,
    quick: HashMap<i64, Option<Vec<u8>>>,
    full: HashMap<i64, Option<Vec<u8>>>,
    this_job: HashMap<i64, Vec<JobFile>>,
}

struct Row {
    dir: i64,
    name: Vec<u8>,
    quick: Option<Vec<u8>>,
    full: Option<Vec<u8>>,
    mtime_ns: i64,
    ctime_ns: i64,
    ino: i64,
}

impl<'a> Archive<'a> {
    pub fn new(conn: &'a Connection, root: Option<&'a Folder>) -> Result<Archive<'a>> {
        let done_gen: i64 = conn.query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done'",
            [],
            |r| r.get(0),
        )?;
        let mut sizes: HashMap<i64, Vec<i64>> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id,size FROM files WHERE +status='ok' AND generation>=?1 AND size>0",
            )?;
            let mut rows = stmt.query([done_gen])?;
            while let Some(r) = rows.next()? {
                sizes.entry(r.get(1)?).or_default().push(r.get(0)?);
            }
        }
        Ok(Archive {
            conn,
            root,
            paths: Paths::default(),
            sizes,
            quick: HashMap::new(),
            full: HashMap::new(),
            this_job: HashMap::new(),
        })
    }

    /// Notes a file this job copied in, so a second copy of it on the drive is found.
    pub fn add(&mut self, size: i64, full: Vec<u8>, path: Vec<u8>) {
        self.this_job.entry(size).or_default().push(JobFile {
            full,
            path,
            quick: None,
        });
    }

    /// Whether any Archive file has this size.
    pub fn has_size(&self, size: i64) -> bool {
        self.sizes.contains_key(&size) || self.this_job.contains_key(&size)
    }

    fn row(&self, id: i64) -> Result<Option<Row>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT dir_id,name,partial_hash,full_hash,mtime_ns,ctime_ns,ino FROM files
                  WHERE id=?1 AND status='ok'",
            )?
            .query_row([id], |r| {
                Ok(Row {
                    dir: r.get(0)?,
                    name: r.get(1)?,
                    quick: r.get(2)?,
                    full: r.get(3)?,
                    mtime_ns: r.get(4)?,
                    ctime_ns: r.get(5)?,
                    ino: r.get(6)?,
                })
            })
            .optional()?)
    }

    fn open(&self, at: &[u8]) -> Option<OwnedFd> {
        let root = self.root?;
        open_rel(root, at).and_then(|(f, n)| f.open_file(&n)).ok()
    }

    /// Whether the Archive file is as the index saw it, so its fingerprints still hold: the
    /// same facts the scan itself trusts (size, modified and change time, inode). A program
    /// may change content and put size and modified time back; the change time shows it.
    fn unchanged(&self, at: &[u8], row: &Row, size: i64) -> bool {
        let Some(root) = self.root else { return false };
        open_rel(root, at)
            .and_then(|(f, name)| f.stat(&name))
            .is_ok_and(|st| {
                st.kind == Kind::File
                    && st.size == size
                    && st.mtime_ns == row.mtime_ns
                    && st.ctime_ns == row.ctime_ns
                    && st.ino == row.ino
            })
    }

    /// The Archive files of this size whose quick fingerprint is `quick`. A fingerprint the
    /// index lacks is made now from a few parts of the Archive file, and kept for next time.
    pub fn quick_matches(&mut self, size: i64, quick: &[u8]) -> Result<Among> {
        let mut among = Among::default();
        for id in self.sizes.get(&size).cloned().unwrap_or_default() {
            if !self.quick.contains_key(&id) {
                let made = match self.row(id)? {
                    None => None,
                    Some(row) => {
                        let at = self.paths.bytes(self.conn, row.dir, Some(&row.name))?;
                        match &row.quick {
                            Some(q) if self.unchanged(&at, &row, size) => Some(q.clone()),
                            _ => self
                                .open(&at)
                                .and_then(|fd| quick_print(&fd, size).ok().flatten()),
                        }
                    }
                };
                self.quick.insert(id, made);
            }
            if self.quick[&id].as_deref() == Some(quick) {
                among.ids.push(id);
            }
        }
        let root = self.root;
        if let Some(list) = self.this_job.get_mut(&size) {
            for (k, f) in list.iter_mut().enumerate() {
                if f.quick.is_none() {
                    let fd = root
                        .and_then(|r| open_rel(r, &f.path).and_then(|(d, n)| d.open_file(&n)).ok());
                    f.quick = Some(fd.and_then(|fd| quick_print(&fd, size).ok().flatten()));
                }
                if f.quick.as_ref().and_then(|q| q.as_deref()) == Some(quick) {
                    among.job.push(k);
                }
            }
        }
        Ok(among)
    }

    /// Where the Archive has a file with this full fingerprint, if it has one. `among` limits
    /// the look to the files a quick fingerprint left; None looks at every file of the size.
    pub fn find(
        &mut self,
        size: i64,
        full: &[u8],
        among: Option<&Among>,
        gate: &Gate,
    ) -> Result<Option<Vec<u8>>> {
        if let Some(list) = self.this_job.get(&size) {
            for (k, f) in list.iter().enumerate() {
                if among.is_none_or(|a| a.job.contains(&k)) && f.full == full {
                    return Ok(Some(f.path.clone()));
                }
            }
        }
        let ids: Vec<i64> = match among {
            Some(a) => a.ids.clone(),
            None => self.sizes.get(&size).cloned().unwrap_or_default(),
        };
        for id in ids {
            let Some(row) = self.row(id)? else { continue };
            let Ok(at) = self.paths.bytes(self.conn, row.dir, Some(&row.name)) else {
                continue;
            };
            let same = match &row.full {
                // The index's fingerprint holds while the file is as the index saw it.
                Some(h) if self.unchanged(&at, &row, size) => h == full,
                _ => {
                    if !self.full.contains_key(&id) {
                        let made = match self.open(&at) {
                            Some(fd) => match hash_fd(&fd, gate) {
                                Ok(h) => Some(h),
                                Err(e) if e.is::<Stopped>() => return Err(e),
                                Err(_) => None,
                            },
                            None => None,
                        };
                        self.full.insert(id, made);
                    }
                    self.full[&id].as_deref() == Some(full)
                }
            };
            if same {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }
}

/// Words for the person: "Decided by: size alone 4,154 · quick check 120 · full fingerprint 49."
pub fn words(how: &HowDecided) -> String {
    let n = |k: i64| crate::safe::count(k, "", "").trim_end().to_string();
    format!(
        "Decided by: size alone {} · quick check {} · full fingerprint {}.",
        n(how.size),
        n(how.quick),
        n(how.full),
    )
}
