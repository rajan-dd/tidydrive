//! What a merge left of the other folder that holds nothing (empty folders, and empty files
//! with an empty twin in the folder that stays) goes into the merge's own Safe Bin batch.

use super::back::BatchDir;
use super::disk::{Folder, Kind};
use super::manifest::Item;
use super::run::{MoveIn, parents_of};
use super::spot::{Place, Spot};
use super::verify::{self, Content, Look};
use super::{Engine, Lock, Who, lossy, mirror, refuse};
use crate::paths::join;
use crate::shield::Shield;
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use rustix::io::Errno;

impl Engine {
    /// Adds to the batch `batch` what a merge left of the other folder that holds nothing:
    /// empty folders, and empty files that have an empty twin in the folder that stays. They
    /// go the same way as everything else in the Safe Bin, so Put back brings them back. Each
    /// is looked at again first; one that holds something now, or cannot be checked, stays.
    pub fn bin_leftovers(
        &self,
        conn: &Connection,
        who: &Who,
        batch: &str,
        retention_days: i64,
        things: &[Leftover],
    ) -> Result<LeftoversOutcome> {
        let lock = self.lock()?;
        self.bin_leftovers_locked(&lock, conn, who, batch, retention_days, things)
    }

    /// As `bin_leftovers`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn bin_leftovers_locked(
        &self,
        _lock: &Lock,
        conn: &Connection,
        who: &Who,
        batch: &str,
        retention_days: i64,
        things: &[Leftover],
    ) -> Result<LeftoversOutcome> {
        let Spot {
            root,
            dev: root_dev,
            ..
        } = self.spot(&Place::Archive)?;
        if root.is_read_only().unwrap_or(true) {
            return refuse(format!(
                "{} is mounted read-only, so nothing can be moved.",
                self.config.root.name
            ));
        }
        let bin = self
            .bin(&root, false)?
            .ok_or_else(|| anyhow!("the Safe Bin is gone"))?;
        self.settle_put_backs(&root, &bin, Some(conn))?;
        let mut bd =
            BatchDir::open(&bin, batch)?.ok_or_else(|| anyhow!("batch {batch} is gone"))?;
        if bd.batch.root_dev != root_dev {
            return refuse(
                "The Safe Bin is on another file system than the root, so nothing can be moved.",
            );
        }
        // A stop in the middle of an earlier try: finished first, as at a start.
        self.finish_batch(&root, &mut bd, Some(conn))?;
        let items = bd.items()?;
        let shield = Shield::load(conn, &self.config.root)?;
        let mut out = LeftoversOutcome::default();
        let mut n = bd.batch.items.keys().max().map_or(0, |k| k + 1);
        for t in things {
            let shown = lossy(&t.path);
            let found = match self.leftover_checked(&root, root_dev, who, &shield, t) {
                Ok(f) => f,
                Err(why) => {
                    out.stayed.push(format!("{shown} stays: {why}."));
                    continue;
                }
            };
            let Looked {
                found,
                content,
                twin,
            } = found;
            let (above, _) = verify::split(&t.path);
            let parents = match parents_of(&root, &above) {
                Ok(p) => p,
                Err(e) => {
                    out.stayed
                        .push(format!("{shown} stays: its folder cannot be read ({e})."));
                    continue;
                }
            };
            let item = Item {
                n,
                kind: if t.folder { "folder" } else { "file" }.into(),
                path: hex::encode(&t.path),
                parents,
                size: found.stat.size,
                mtime_ns: found.stat.mtime_ns,
                mode: found.stat.mode,
                uid: found.stat.uid,
                gid: found.stat.gid,
                dev: found.stat.dev,
                ino: found.stat.ino,
                hash: hex::encode(&content.hash),
                files: content.files,
                bytes: content.bytes,
                group: 0,
                keeper: twin.as_ref().map(|(p, _)| hex::encode(p)),
                keeper_ino: twin.as_ref().map(|(_, ino)| *ino),
                only_copy: false,
                retention_days,
                twins_at: if t.folder {
                    t.keep.as_ref().map(hex::encode)
                } else {
                    None
                },
            };
            n += 1;
            match self.move_in(&mut bd, &items, &found, &item, retention_days)? {
                MoveIn::Moved => out.moved += 1,
                MoveIn::Stays(why) => out.stayed.push(format!("{shown} stays: {why}.")),
                MoveIn::MovedLast(why) => {
                    out.moved += 1;
                    out.stopped = Some(why);
                    break;
                }
                MoveIn::Stopped(why) => {
                    out.stopped = Some(why);
                    break;
                }
            }
        }
        mirror::write(conn, &bd.batch)?;
        Ok(out)
    }

    /// A thing a merge left, looked at again just before it moves: still there, still what it
    /// was, holding nothing, and for an empty file its empty twin still there.
    fn leftover_checked(
        &self,
        root: &Folder,
        root_dev: i64,
        who: &Who,
        shield: &Shield,
        t: &Leftover,
    ) -> Result<Looked, String> {
        if !who.may_touch(&t.path) {
            return Err("it is not in your folders".into());
        }
        let found = match verify::find(root, &t.path) {
            Ok(f) => f,
            Err(Errno::NOENT) => return Err("it is not there any more".into()),
            Err(e) => return Err(format!("it cannot be found ({e})")),
        };
        let want = if t.folder { Kind::Folder } else { Kind::File };
        if found.stat.kind != want {
            return Err("it was replaced by something else".into());
        }
        if found.stat.dev != root_dev {
            return Err("it is on another file system than the Safe Bin".into());
        }
        // Not "changed in the last 24 hours": a folder the merge just emptied has a new date.
        let look = Look {
            now: self.now(),
            not_recent: false,
            not_in_use: true,
            shield: Some((shield, t.path.clone())),
            dev: Some(root_dev),
        };
        let content = verify::content(&found.parent, &found.name, &found.stat, &look)?;
        if content.bytes != 0 {
            return Err("it is not empty any more".into());
        }
        // The rule that chose a folder, again under the lock: every empty file below it still
        // has an empty twin at the same place in the folder that stays. An empty file made
        // since (a flag file, say) exists nowhere else, so the folder stays.
        if t.folder {
            let Some(keep) = &t.keep else {
                return Err("the folder that stays is not known".into());
            };
            let mut below = Vec::new();
            match leftovers(
                root,
                &found.parent,
                &found.name,
                &t.path,
                keep,
                &[],
                &mut below,
            ) {
                Ok(0) => {}
                Ok(_) => {
                    return Err(format!(
                        "something in it has no empty twin in {} any more",
                        lossy(keep)
                    ));
                }
                Err(e) => return Err(format!("it cannot be looked through ({e})")),
            }
        }
        let twin = match &t.twin {
            None => None,
            Some(p) => match verify::find(root, p) {
                Ok(f) if f.stat.kind == Kind::File && f.stat.size == 0 => {
                    Some((p.clone(), f.stat.ino))
                }
                _ => return Err(format!("its empty twin {} is not there any more", lossy(p))),
            },
        };
        Ok(Looked {
            found,
            content,
            twin,
        })
    }
}

/// Something a merge left that holds nothing: an empty folder (with nothing below it but
/// empty folders and empty files that have twins), or one empty file with its empty twin.
#[derive(Debug, Clone)]
pub struct Leftover {
    pub path: Vec<u8>,
    pub folder: bool,
    /// For an empty file: the empty file of the same name in the folder that stays.
    pub twin: Option<Vec<u8>>,
    /// For a folder: the same place in the folder that stays. Every empty file below the
    /// folder must still have its empty twin there when the folder moves.
    pub keep: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
pub struct LeftoversOutcome {
    pub moved: i64,
    /// Plain sentences about what stayed in its place, and why.
    pub stayed: Vec<String>,
    pub stopped: Option<String>,
}

/// A leftover as found just before it moves: where it is, what it holds, and for an empty
/// file its empty twin (path and inode).
pub(super) struct Looked {
    found: verify::Found,
    content: Content,
    twin: Option<(Vec<u8>, i64)>,
}

/// Looks below `name` (at `path`) for what holds nothing: empty folders, and empty files with
/// an empty file of the same name at the same place in `keep`. Returns how many other things
/// stay; 0 means all of `name` holds nothing, and the caller takes it whole. Otherwise the
/// topmost things that hold nothing are added to `out`.
pub(in crate::safe) fn leftovers(
    root: &Folder,
    parent: &Folder,
    name: &[u8],
    path: &[u8],
    keep: &[u8],
    rel: &[Vec<u8>],
    out: &mut Vec<Leftover>,
) -> Result<i64> {
    let st = parent.stat(name).map_err(|e| anyhow!("{e}"))?;
    if st.kind != Kind::Folder {
        if st.kind == Kind::File && st.size == 0 {
            let twin = rel.iter().fold(keep.to_vec(), |p, r| join(&p, r));
            if verify::find(root, &twin)
                .is_ok_and(|f| f.stat.kind == Kind::File && f.stat.size == 0)
            {
                return Ok(0);
            }
        }
        return Ok(1);
    }
    let sub = parent.open(name).map_err(|e| anyhow!("{e}"))?;
    let mut left = 0;
    let mut empty = Vec::new();
    for child in sub.names().map_err(|e| anyhow!("{e}"))? {
        let mut r = rel.to_vec();
        r.push(child.clone());
        let child_path = join(path, &child);
        let here = leftovers(root, &sub, &child, &child_path, keep, &r, out)?;
        if here == 0 {
            let folder = sub.stat(&child).is_ok_and(|c| c.kind == Kind::Folder);
            let same_place = r.iter().fold(keep.to_vec(), |p, x| join(&p, x));
            let (twin, keep_at) = if folder {
                (None, Some(same_place))
            } else {
                (Some(same_place), None)
            };
            empty.push(Leftover {
                path: child_path,
                folder,
                twin,
                keep: keep_at,
            });
        }
        left += here;
    }
    if left > 0 {
        out.extend(empty);
    }
    Ok(left)
}
