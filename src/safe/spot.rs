//! A spot: one place that has a Safe Bin of its own, at the top of its root folder. For now the
//! Archive is the only spot; drives become spots later, each with its own bin on the drive.

use super::Engine;
use super::disk::Folder;
use anyhow::{Result, anyhow};

/// Where a spot is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Archive,
}

/// The kind of file system a spot is on. The Archive is a Unix file system, where device and
/// inode numbers say which file is which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsKind {
    Unix,
}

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
        }
    }
}
