//! What a folder on a drive holds, for a delete Plan that takes the folder itself (rulings CK B3
//! and CQ): the Plan writes down every file at or below it. The run looks again before it reads
//! the folder, and once more just before the folder moves: anything that turned up, went or
//! changed since the Plan means the folder stays, in words. Links are never followed.

use super::held::why_words;
use crate::fsread;
use crate::places::FsKind;
use crate::safe::disk;
use rustix::io::Errno;
use std::collections::HashSet;

/// At most this many things of a folder are looked at; a bigger one stays, in words.
const MOST_LOOKED: usize = 1_000_000;
/// The names are kept, as short fingerprints, only for a folder of at most this many files:
/// they say which file turned up. That something did is always seen, by the digest.
const MOST_NAMED: usize = 5_000;

/// A folder of a delete Plan on a drive, as the Plan found it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeldOnDrive {
    /// A digest of every file below it: path, kind, size and modified time, and where the file
    /// system can be trusted with them, inode and change time. The device number is left out: a
    /// drive plugged in again gets another one. Empty when not all of it could be looked at:
    /// then the folder never goes.
    pub digest: String,
    /// None: too many to keep.
    pub names: Option<Vec<u32>>,
}

/// What one look at a folder found.
pub(super) struct Found {
    pub held: HeldOnDrive,
    pub files: i64,
    pub bytes: i64,
    pub whole: bool,
    /// Short fingerprint and path (below the folder) of each file; one more than `MOST_NAMED`
    /// means there were too many.
    paths: Vec<(u32, Vec<u8>)>,
}

/// One thing in a folder, as either reader of a drive tells it.
pub(super) struct Seen {
    kind: disk::Kind,
    size: i64,
    mtime_ns: i64,
    ctime_ns: i64,
    dev: i64,
    ino: i64,
    nlink: i64,
}

/// The Plan reads through `fsread`, the run through the drive's own folder (`safe::disk`).
pub(super) trait Dir: Sized {
    fn list(&self) -> Option<Vec<Vec<u8>>>;
    fn look(&self, name: &[u8]) -> Option<Seen>;
    fn enter(&self, name: &[u8]) -> Option<Self>;
}

impl Dir for fsread::Folder {
    fn list(&self) -> Option<Vec<Vec<u8>>> {
        self.names().ok()
    }
    fn look(&self, name: &[u8]) -> Option<Seen> {
        let f = self.stat(name).ok()?;
        Some(Seen {
            kind: match f.kind {
                fsread::Kind::File => disk::Kind::File,
                fsread::Kind::Folder => disk::Kind::Folder,
                fsread::Kind::Symlink => disk::Kind::Symlink,
                fsread::Kind::Special => disk::Kind::Special,
            },
            size: f.size,
            mtime_ns: f.mtime_ns,
            ctime_ns: f.ctime_ns,
            dev: f.dev,
            ino: f.ino,
            nlink: f.nlink,
        })
    }
    fn enter(&self, name: &[u8]) -> Option<Self> {
        self.open_folder(name).ok()
    }
}

impl Dir for disk::Folder {
    fn list(&self) -> Option<Vec<Vec<u8>>> {
        self.names().ok()
    }
    fn look(&self, name: &[u8]) -> Option<Seen> {
        let f = self.stat(name).ok()?;
        Some(Seen {
            kind: f.kind,
            size: f.size,
            mtime_ns: f.mtime_ns,
            ctime_ns: f.ctime_ns,
            dev: f.dev,
            ino: f.ino,
            nlink: f.nlink,
        })
    }
    fn enter(&self, name: &[u8]) -> Option<Self> {
        self.open(name).ok()
    }
}

struct Walk {
    dev: i64,
    fs: FsKind,
    hasher: blake3::Hasher,
    seen: usize,
    found: Found,
}

/// Looks at a whole folder of a drive of kind `fs`, on the device `dev`.
pub(super) fn look<D: Dir>(dir: &D, dev: i64, fs: FsKind) -> Found {
    let mut w = Walk {
        dev,
        fs,
        hasher: blake3::Hasher::new(),
        seen: 0,
        found: Found {
            held: HeldOnDrive::default(),
            files: 0,
            bytes: 0,
            whole: true,
            paths: Vec::new(),
        },
    };
    w.below(dir, b"");
    let mut found = w.found;
    if found.whole {
        found.held.digest = w.hasher.finalize().to_hex().to_string();
    }
    if found.paths.len() <= MOST_NAMED {
        found.held.names = Some(found.paths.iter().map(|(n, _)| *n).collect());
    }
    found
}

impl Walk {
    fn below<D: Dir>(&mut self, dir: &D, path: &[u8]) {
        let Some(mut names) = dir.list() else {
            self.found.whole = false;
            return;
        };
        // The order of a listing is the file system's and can change.
        names.sort_unstable();
        for name in names {
            self.seen += 1;
            if self.seen > MOST_LOOKED {
                self.found.whole = false;
                return;
            }
            let Some(st) = dir.look(&name) else {
                self.found.whole = false;
                continue;
            };
            let at = crate::paths::join(path, &name);
            self.note(&at, &st);
            match st.kind {
                // Another disk mounted in it is not the drive's.
                _ if st.dev != self.dev => {}
                disk::Kind::Folder => match dir.enter(&name) {
                    Some(sub) => self.below(&sub, &at),
                    None => self.found.whole = false,
                },
                kind => {
                    if kind == disk::Kind::File {
                        self.found.files += 1;
                        self.found.bytes += st.size;
                    }
                    if self.found.paths.len() <= MOST_NAMED {
                        self.found.paths.push((short(&at), at));
                    }
                }
            }
        }
    }

    fn note(&mut self, path: &[u8], st: &Seen) {
        self.hasher.update(&(path.len() as u64).to_le_bytes());
        self.hasher.update(path);
        self.hasher.update(st.kind.word().as_bytes());
        // A folder's own times and size change with what it holds, which is looked at itself.
        if st.kind == disk::Kind::Folder {
            return;
        }
        self.hasher.update(&st.size.to_le_bytes());
        // FAT keeps a time to 2 s; one still in memory is finer until the drive is mounted
        // again. Its inode numbers and change times say nothing.
        let fat = matches!(
            self.fs,
            FsKind::Windows(crate::places::WinFs::Vfat | crate::places::WinFs::Exfat)
        );
        if fat {
            self.hasher
                .update(&st.mtime_ns.div_euclid(2_000_000_000).to_le_bytes());
        } else {
            self.hasher.update(&st.mtime_ns.to_le_bytes());
            self.hasher.update(&st.ino.to_le_bytes());
            // Moving one name of a file with more names, as this very job may, changes its
            // change time under the others too.
            if st.nlink == 1 {
                self.hasher.update(&st.ctime_ns.to_le_bytes());
            }
        }
    }
}

fn short(path: &[u8]) -> u32 {
    let h = blake3::hash(path);
    u32::from_le_bytes(h.as_bytes()[..4].try_into().expect("4 bytes"))
}

/// Why the folder `name` in `parent` may not go now, or None when it is just as the Plan wrote
/// it down. `shown`: the folder in words. A read error of the drive itself comes back as one.
pub(super) fn why_it_stays(
    was: Option<&HeldOnDrive>,
    parent: &disk::Folder,
    name: &[u8],
    dev: i64,
    fs: FsKind,
    shown: &str,
) -> Result<Option<String>, Errno> {
    let now = look(&parent.open(name)?, dev, fs);
    let Some(was) = was else {
        return Ok(Some(
            "this Plan does not say what is in it; make a new Plan".into(),
        ));
    };
    if !was.digest.is_empty() && was.digest == now.held.digest {
        return Ok(None);
    }
    if was.digest.is_empty() || !now.whole {
        return Ok(Some("not all of what is in it can be looked at".into()));
    }
    let new: Vec<String> = match (&was.names, &now.held.names) {
        (Some(before), Some(_)) => {
            let before: HashSet<u32> = before.iter().copied().collect();
            now.paths
                .iter()
                .filter(|(n, _)| !before.contains(n))
                .map(|(_, p)| {
                    let below = String::from_utf8_lossy(p).replace('/', " > ");
                    format!("{shown} > {below}")
                })
                .collect()
        }
        _ => Vec::new(),
    };
    Ok(Some(why_words(&new)))
}
