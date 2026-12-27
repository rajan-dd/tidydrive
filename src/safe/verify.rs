//! Looks at things on the disk just before they are moved, put back or removed: finds them
//! one name at a time without following a symlink, and reads their content again.

use super::disk::{self, Folder, Kind, Stat, Writer};
use crate::shield::Shield;
use rustix::io::Errno;
use std::collections::HashSet;

pub const DAY: i64 = 86_400;

/// Why a file that another user owns stays: only its owner is told whether it is open for writing.
pub const NOT_OWNER: &str = "another user owns it, so TidyDrive's user cannot tell whether another program is writing to it";

/// The folder names above a path and its last name.
pub fn split(path: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut names: Vec<Vec<u8>> = path
        .split(|b| *b == b'/')
        .filter(|n| !n.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    let last = names.pop().unwrap_or_default();
    (names, last)
}

/// Something found by its path: the open folder it is in, its name and what it is.
pub struct Found {
    pub parent: Folder,
    pub name: Vec<u8>,
    pub stat: Stat,
}

/// Finds `path` below `root`. A symlink on the way is never followed (it is an error).
pub fn find(root: &Folder, path: &[u8]) -> Result<Found, Errno> {
    let (above, name) = split(path);
    if name.is_empty() {
        return Err(Errno::INVAL);
    }
    let parent = root.open_names(&above)?;
    let stat = parent.stat(&name)?;
    Ok(Found { parent, name, stat })
}

/// What to look out for while reading something's content.
pub struct Look<'a> {
    pub now: i64,
    /// Refuse anything changed in the last 24 hours.
    pub not_recent: bool,
    /// Refuse a file that is open for writing.
    pub not_in_use: bool,
    /// Refuse anything protected or left alone; with the path of the thing looked at.
    pub shield: Option<(&'a Shield, Vec<u8>)>,
    /// Refuse anything on another file system than this one.
    pub dev: Option<i64>,
}

/// The content of a file or a whole folder, read now.
#[derive(Debug, Clone, Default)]
pub struct Content {
    /// BLAKE3 of a file; for a folder a digest of every name, kind, size and file hash below it.
    pub hash: Vec<u8>,
    pub files: i64,
    pub bytes: i64,
    /// Every (device, inode) of the files read, to find two names of one file.
    pub inodes: HashSet<(i64, i64)>,
    /// The same of every folder read, the one asked for too.
    pub folders: HashSet<(i64, i64)>,
    /// The name and the five facts of everything read, in the order it was read, to see later
    /// that nothing of it went or changed since (`as_read`).
    pub(super) facts: blake3::Hasher,
}

fn note_facts(facts: &mut blake3::Hasher, name: &[u8], stat: &Stat) {
    let (dev, ino, size, mtime, ctime) = stat.five_facts();
    facts.update(&(name.len() as u64).to_le_bytes());
    facts.update(name);
    facts.update(stat.kind.word().as_bytes());
    for n in [dev, ino, size, mtime, ctime] {
        facts.update(&n.to_le_bytes());
    }
}

/// Whether everything `content` read there still stands as it was then, by its facts alone. No
/// file is read, so this takes moments where the reading took hours.
pub fn as_read(parent: &Folder, name: &[u8], read: &Content) -> bool {
    fn look(parent: &Folder, name: &[u8], facts: &mut blake3::Hasher) -> Result<(), Errno> {
        let stat = parent.stat(name)?;
        note_facts(facts, name, &stat);
        if stat.kind == Kind::Folder {
            let dir = parent.open(name)?;
            for child in dir.names()? {
                look(&dir, &child, facts)?;
            }
        }
        Ok(())
    }
    let mut now = blake3::Hasher::new();
    look(parent, name, &mut now).is_ok() && now.finalize() == read.facts.finalize()
}

/// The digest of a folder: every name in it, in order, with its kind, a file's size, and the
/// hash of the file or the digest of the folder.
pub struct FolderDigest(blake3::Hasher);

impl FolderDigest {
    #[allow(clippy::new_without_default)]
    pub fn new() -> FolderDigest {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"folder");
        FolderDigest(hasher)
    }

    pub fn add(&mut self, name: &[u8], kind: Kind, size: i64, hash: &[u8]) {
        self.0.update(&(name.len() as u64).to_le_bytes());
        self.0.update(name);
        self.0.update(kind.word().as_bytes());
        if kind == Kind::File {
            self.0.update(&size.to_le_bytes());
        }
        self.0.update(hash);
    }

    pub fn end(self) -> Vec<u8> {
        self.0.finalize().as_bytes().to_vec()
    }
}

/// Reads a file or folder found in `parent`. Err holds a plain reason it cannot be trusted.
pub fn content(parent: &Folder, name: &[u8], stat: &Stat, look: &Look) -> Result<Content, String> {
    let mut out = Content::default();
    let hash = one(
        parent,
        name,
        stat,
        look,
        look.shield.as_ref().map(|s| s.1.clone()),
        &mut out,
    )?;
    out.hash = hash;
    Ok(out)
}

/// Whether everything in the folder `left` is in the folder `kept` too, at the same path, with the
/// same kind, size and content. `kept` may hold more. Err holds why it cannot be told.
pub fn part_of(left: &Folder, kept: &Folder) -> Result<bool, String> {
    for name in left.names().map_err(why)? {
        let st = left.stat(&name).map_err(why)?;
        let other = match kept.stat(&name) {
            Ok(o) => o,
            Err(Errno::NOENT) => return Ok(false),
            Err(e) => return Err(why(e)),
        };
        if st.kind != other.kind {
            return Ok(false);
        }
        let same = match st.kind {
            Kind::Folder => part_of(
                &left.open(&name).map_err(why)?,
                &kept.open(&name).map_err(why)?,
            )?,
            Kind::File if st.size != other.size => false,
            Kind::File => {
                let mut read = Content::default();
                let look = Look {
                    now: 0,
                    not_recent: false,
                    not_in_use: false,
                    shield: None,
                    dev: None,
                };
                one(left, &name, &st, &look, None, &mut read)?
                    == one(kept, &name, &other, &look, None, &mut read)?
            }
            _ => false,
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

fn why(e: Errno) -> String {
    match e {
        Errno::NOENT => "it is not there any more".into(),
        Errno::ACCESS | Errno::PERM => "no permission to read it".into(),
        Errno::LOOP | Errno::NOTDIR => "it was replaced by a link".into(),
        Errno::AGAIN => "it changed while it was read".into(),
        crate::online::E_ONLINE => format!("it is {}", crate::online::ONLINE),
        crate::online::E_UNSURE => format!("it {}", crate::online::UNSURE),
        crate::online::E_PACKED => format!("it is {}", crate::online::PACKED_MAC),
        other => format!("it could not be read ({other})"),
    }
}

fn one(
    parent: &Folder,
    name: &[u8],
    stat: &Stat,
    look: &Look,
    path: Option<Vec<u8>>,
    out: &mut Content,
) -> Result<Vec<u8>, String> {
    note_facts(&mut out.facts, name, stat);
    if look.dev.is_some_and(|d| d != stat.dev) {
        return Err("part of it is on another file system".into());
    }
    if look.not_recent && stat.mtime_ns / 1_000_000_000 > look.now - DAY {
        return Err("it changed in the last 24 hours".into());
    }
    if let (Some((shield, _)), Some(path)) = (&look.shield, &path) {
        let held = match stat.kind {
            Kind::Folder => shield.whole_folder(path),
            _ => shield.file(path, None),
        };
        if held.stays() {
            return Err(match (held.mark, held.leave) {
                (Some(m), _) => format!("it is protected ({})", m.label),
                (_, Some(l)) => format!("it is left alone ({})", l.label),
                _ => unreachable!(),
            });
        }
    }
    match stat.kind {
        Kind::Symlink => Err("it is a link, which is never followed or moved".into()),
        Kind::Special => Err("it is not an ordinary file".into()),
        Kind::File => {
            let fd = parent.open_file(name).map_err(why)?;
            let (hash, after) = disk::hash_open(&fd).map_err(why)?;
            if !after.same_thing(stat) {
                return Err("it changed while it was read".into());
            }
            if look.not_in_use {
                match disk::open_for_writing(&fd) {
                    Writer::Nobody => {}
                    Writer::Somebody => {
                        return Err("it is open for writing in another program".into());
                    }
                    Writer::NotOwner => return Err(NOT_OWNER.into()),
                    Writer::Unknown => {
                        return Err("cannot tell whether another program is writing to it".into());
                    }
                }
            }
            if let Some((shield, _)) = &look.shield
                && let Some(path) = &path
                && shield.file(path, Some(&hash)).stays()
            {
                return Err("it is protected (all copies of this file)".into());
            }
            out.files += 1;
            out.bytes += stat.size;
            out.inodes.insert((stat.dev, stat.ino));
            Ok(hash)
        }
        Kind::Folder => {
            let dir = parent.open(name).map_err(why)?;
            if !dir.stat_self().map_err(why)?.same_thing(stat) {
                return Err("it was replaced while it was read".into());
            }
            out.folders.insert((stat.dev, stat.ino));
            let mut digest = FolderDigest::new();
            for child in dir.names().map_err(why)? {
                let st = dir.stat(&child).map_err(why)?;
                let child_path = path.as_ref().map(|p| {
                    let mut c = p.clone();
                    c.push(b'/');
                    c.extend_from_slice(&child);
                    c
                });
                let h = one(&dir, &child, &st, look, child_path, out)?;
                digest.add(&child, st.kind, st.size, &h);
            }
            Ok(digest.end())
        }
    }
}
