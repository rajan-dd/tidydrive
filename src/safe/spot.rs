//! A spot: one place that has a Safe Bin of its own, at the top of its root folder: the Archive,
//! and each drive that may be changed (T8), with its own bin on the drive.
//! Where a spot is and its kind of file system are the places' own types (`places/`), so the
//! program has one `Place`.

use super::Engine;
use super::disk::Folder;
pub use crate::places::{FsKind, Place};
use anyhow::{Result, anyhow};

/// One spot, open: its root folder and what the Safe Bin there needs to know of it.
pub struct Spot {
    pub place: Place,
    pub root: Folder,
    /// The device of the root folder.
    pub dev: i64,
    pub fs_kind: FsKind,
    /// Whether a restore point is made before a move (only the Archive has them).
    pub snapshots: bool,
    /// The drive's key, for a drive spot; None for the Archive.
    pub key: Option<String>,
}

impl Engine {
    /// Opens a spot. The Archive's root is the same folder as `root()`.
    pub fn spot(&self, place: &Place) -> Result<Spot> {
        match place {
            Place::Archive => {
                let root = self.root()?;
                let dev = root
                    .stat_self()
                    .map_err(|e| anyhow!("cannot look at the root folder: {e}"))?
                    .dev;
                Ok(Spot {
                    place: Place::Archive,
                    root,
                    dev,
                    fs_kind: FsKind::Unix,
                    snapshots: self.snapshots_required(),
                    key: None,
                })
            }
            // A drive (T8): only while its lock is held and its top is the drive the helper
            // names now, on a mount whose probe passed (`drives::change::held_top`).
            Place::Drive(key) => {
                let top = crate::drives::change::held_top(&self.config, key)?;
                Ok(Spot {
                    place: place.clone(),
                    dev: top.mount.dev,
                    fs_kind: top.part.fs_kind,
                    root: top.top,
                    snapshots: false,
                    key: Some(key.clone()),
                })
            }
            // No other place has a Safe Bin of its own.
            other => Err(anyhow!("{} has no Safe Bin of its own", other.word())),
        }
    }
}
