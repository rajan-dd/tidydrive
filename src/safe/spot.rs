//! A spot: one place that has a Safe Bin of its own, at the top of its root folder. For now the
//! Archive is the only spot; drives become spots later, each with its own bin on the drive.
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
            // No other place has a Safe Bin of its own in this version.
            other => Err(anyhow!("{} has no Safe Bin of its own", other.word())),
        }
    }
}
