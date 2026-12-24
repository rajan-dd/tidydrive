//! What a folder holds, for a Plan that takes the folder itself (ruling CK, B3): the Plan writes
//! down every file at or below it as it is on the disk, and names each one the index does not
//! know. The run looks again, under the lock and once more just before the folder moves:
//! anything that turned up, went or changed since the Plan means the folder stays, in words.
//! Links are never followed; every name is found one at a time from the top.

use crate::db;
use crate::safe::Refusal;
use crate::safe::count;
use crate::safe::disk::{Folder, Kind, Stat};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

/// At most this many things the index does not know are named in one Plan; more, and a scan has
/// to come first.
pub const MOST_UNKNOWN: usize = 50;

/// One folder of a Plan, as the Plan found it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Held {
    /// Hex of its path.
    pub path: String,
    /// A digest of every file below it that goes with the folder: path, kind, device, inode,
    /// size, modified time and change time (the change time tells of a file written in place
    /// with its size and modified time put back). Empty when not all of it could be looked at: then it never goes.
    pub digest: String,
    /// What the index does not know, each named in the Plan.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<Unknown>,
}

/// A file the index does not know, or a whole folder it does not know with files in it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Unknown {
    /// Hex of its path.
    pub path: String,
    pub folder: bool,
    pub files: i64,
}

impl Unknown {
    fn said(&self) -> String {
        let path = super::refs::said(&hex::decode(&self.path).unwrap_or_default());
        if self.folder {
            format!("the folder {path} ({})", count(self.files, "file", "files"))
        } else {
            path
        }
    }
}

/// The change times this run itself made: taking one name of a file with more names moves the
/// change time of the file under its other names too. Such a file still counts as the Plan saw it.
#[derive(Default)]
pub(crate) struct OwnMoves(HashMap<(i64, i64), (i64, i64)>);

impl OwnMoves {
    /// The change time to compare with the Plan: the one before this run's own moves, when
    /// nothing else changed the file since.
    pub(crate) fn ctime(&self, st: &Stat) -> i64 {
        match self.0.get(&(st.dev, st.ino)) {
            Some((was, left)) if *left == st.ctime_ns => *was,
            _ => st.ctime_ns,
        }
    }

    /// This run took one name of the file `before`, which left it with the change time `now`.
    pub(crate) fn moved(&mut self, before: &Stat, now: i64) {
        let was = self.ctime(before);
        self.0.insert((before.dev, before.ino), (was, now));
    }
}

/// The index as far as it says what a folder holds.
struct Known<'a> {
    conn: &'a Connection,
    done: i64,
    /// Folders that went to the Safe Bin since the last whole scan began: what stands at such a
    /// path now is another folder, whatever the index's row there says.
    binned: HashSet<Vec<u8>>,
    own: &'a OwnMoves,
}

struct Look<'a> {
    known: Known<'a>,
    /// Files that go as items of their own before the folder.
    apart: &'a HashSet<Vec<u8>>,
    hasher: blake3::Hasher,
    unknown: Vec<Unknown>,
}

/// Looks at the folder `path`. `apart`: files of it that are items of their own; `own`: what
/// this run moved already (none at the Plan).
pub(crate) fn look(
    conn: &Connection,
    root_id: i64,
    root: &Folder,
    path: &[u8],
    apart: &HashSet<Vec<u8>>,
    own: &OwnMoves,
) -> Result<Held> {
    let done: i64 = conn.query_row(
        "SELECT coalesce(max(generation),0) FROM runs WHERE state='done' AND root_id=?1",
        [root_id],
        |r| r.get(0),
    )?;
    let mut look = Look {
        known: Known {
            conn,
            done,
            binned: crate::safe::mirror::folders_binned_since_scan(conn, root_id)?,
            own,
        },
        apart,
        hasher: blake3::Hasher::new(),
        unknown: Vec::new(),
    };
    let id = match db::dir_at(conn, root_id, path)? {
        Some(id) if look.known.dir_now(id)? && !look.known.binned.contains(path) => Some(id),
        _ => None,
    };
    let whole = match crate::safe::verify::find(root, path) {
        Ok(f) if f.stat.kind == Kind::Folder => match f.parent.open(&f.name) {
            Ok(dir) => {
                let files = look.below(&dir, path, id)?;
                // The chosen folder itself came after the last scan: one unknown thing.
                if let (None, Some(files @ 1..)) = (id, files) {
                    look.unknown.push(Unknown {
                        path: hex::encode(path),
                        folder: true,
                        files,
                    });
                }
                files.is_some()
            }
            Err(_) => false,
        },
        _ => false,
    };
    Ok(Held {
        path: hex::encode(path),
        digest: if whole {
            look.hasher.finalize().to_hex().to_string()
        } else {
            String::new()
        },
        unknown: look.unknown,
    })
}

impl Known<'_> {
    fn dir_now(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM dirs WHERE id=?1 AND generation>=?2)")?
            .query_row(params![id, self.done], |r| r.get(0))?)
    }

    /// The files of a folder by name, each with its inode: another file at a known name (a new
    /// one where a binned or replaced one was) is not the file the index knows. The device is
    /// not asked: it can be another number after the server starts again.
    fn files(&self, dir: i64) -> Result<HashMap<Vec<u8>, i64>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT name,ino FROM files WHERE dir_id=?1 AND generation>=?2 AND status<>'gone'",
            )?
            .query_map(params![dir, self.done], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    fn dir(&self, up: i64, name: &[u8]) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .prepare_cached(
                "SELECT id FROM dirs WHERE parent_id=?1 AND name=?2 AND generation>=?3",
            )?
            .query_row(params![up, name, self.done], |r| r.get(0))
            .optional()?)
    }
}

impl Look<'_> {
    fn note(&mut self, path: &[u8], st: &Stat) {
        self.hasher.update(&(path.len() as u64).to_le_bytes());
        self.hasher.update(path);
        self.hasher.update(st.kind.word().as_bytes());
        for n in [
            st.dev,
            st.ino,
            st.size,
            st.mtime_ns,
            self.known.own.ctime(st),
        ] {
            self.hasher.update(&n.to_le_bytes());
        }
    }

    /// Everything below `dir` (at `path`, row `id`): how many files, or None when a part of it
    /// could not be looked at. A folder the index does not know is one unknown thing.
    fn below(&mut self, dir: &Folder, path: &[u8], id: Option<i64>) -> Result<Option<i64>> {
        let known = match id {
            Some(id) => self.known.files(id)?,
            None => HashMap::new(),
        };
        let Ok(names) = dir.names() else {
            return Ok(None);
        };
        let mut files = 0;
        for name in names {
            let at = crate::paths::join(path, &name);
            let Ok(st) = dir.stat(&name) else {
                return Ok(None);
            };
            if st.kind == Kind::Folder {
                let Ok(open) = dir.open(&name) else {
                    return Ok(None);
                };
                let sub = match id {
                    Some(up) if !self.known.binned.contains(&at) => self.known.dir(up, &name)?,
                    _ => None,
                };
                let Some(n) = self.below(&open, &at, sub)? else {
                    return Ok(None);
                };
                files += n;
                if n > 0 && sub.is_none() && id.is_some() {
                    self.unknown.push(Unknown {
                        path: hex::encode(&at),
                        folder: true,
                        files: n,
                    });
                }
                continue;
            }
            files += 1;
            if self.apart.contains(&at) {
                continue;
            }
            self.note(&at, &st);
            if id.is_some() && known.get(&name) != Some(&st.ino) {
                self.unknown.push(Unknown {
                    path: hex::encode(&at),
                    folder: false,
                    files: 1,
                });
            }
        }
        Ok(Some(files))
    }
}

/// The Plan's lines about what the index does not know, each named; refused when there is too
/// much to name.
pub(crate) fn lines(held: &[Held]) -> Result<Vec<String>> {
    let all: Vec<&Unknown> = held.iter().flat_map(|h| &h.unknown).collect();
    if all.len() > MOST_UNKNOWN {
        return Err(Refusal::new(format!(
            "Nothing was moved: {} in what you chose came after the last scan, too many to name here. Scan the Archive first, then make a new Plan.",
            count(all.len() as i64, "thing", "things")
        ))
        .into());
    }
    Ok(all
        .iter()
        .map(|u| {
            format!(
                "The last scan did not see {}. It goes too, and stays in the Safe Bin until you delete it.",
                u.said()
            )
        })
        .collect())
}

/// Why a folder may not go now, or None when it is just as the Plan wrote it down.
pub(crate) fn why_it_stays(was: Option<&Held>, now: &Held) -> Option<String> {
    let Some(was) = was else {
        return Some("this Plan does not say what is in it; make a new Plan".into());
    };
    if !was.digest.is_empty() && was.digest == now.digest {
        return None;
    }
    if was.digest.is_empty() || now.digest.is_empty() {
        return Some("not all of what is in it can be looked at".into());
    }
    let new: Vec<String> = now
        .unknown
        .iter()
        .filter(|u| !was.unknown.contains(u))
        .map(Unknown::said)
        .collect();
    Some(why_words(&new))
}

/// The words for a folder that is not as its Plan showed it; `new`: what turned up in it.
pub(super) fn why_words(new: &[String]) -> String {
    match new {
        [] => "what is in it changed since the Plan was made; make a new Plan".into(),
        _ => format!(
            "{} turned up in it, or changed, since the Plan was made{}; make a new Plan",
            new.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
            if new.len() > 3 {
                format!(" (and {} more)", new.len() - 3)
            } else {
                String::new()
            }
        ),
    }
}
