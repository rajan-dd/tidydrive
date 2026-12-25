//! The copy that stays, read again at the run just before the copies of a finding go to the
//! Safe Bin (run.rs): the first of the Plan's keepers that is still there and still the same.

use super::Engine;
use super::disk::{self, Folder, Kind};
use super::plan::PlanGroup;
use super::verify::{self, Content, Look};
use std::collections::HashMap;

impl Engine {
    /// Reads the copies that may stay, best first, until one matches the finding.
    pub(super) fn check_keepers(
        &self,
        conn: &rusqlite::Connection,
        root: &Folder,
        g: &PlanGroup,
        cache: &mut HashMap<Vec<u8>, Result<(Content, disk::Stat), String>>,
    ) -> Result<Kept, String> {
        let mut last = "no copy that stays was found".to_string();
        for k in &g.keepers {
            let path = k.path_bytes();
            let result = cache.entry(path.clone()).or_insert_with(|| {
                let found = verify::find(root, &path)
                    .map_err(|_| "the copy that stays is not there any more".to_string())?;
                let want = if g.kind == "folder" {
                    Kind::Folder
                } else {
                    Kind::File
                };
                if found.stat.kind != want {
                    return Err("the copy that stays was replaced".into());
                }
                let look = Look {
                    now: self.now(),
                    not_recent: false,
                    not_in_use: true,
                    shield: None,
                    dev: None,
                };
                let c = verify::content(&found.parent, &found.name, &found.stat, &look)
                    .map_err(|why| format!("the copy that stays cannot be trusted: {why}"))?;
                super::unsaved::may_keep(Some(conn), root, &path, want == Kind::Folder, &c)
                    .map_err(|why| format!("the copy that stays {why}"))?;
                Ok((c, found.stat))
            });
            match result {
                Ok((c, st)) if g.kind == "folder" || hex::encode(&c.hash) == g.hash => {
                    return Ok(Kept {
                        path,
                        hash: c.hash.clone(),
                        inodes: c.inodes.clone(),
                        stat: *st,
                    });
                }
                Ok(_) => last = "the copy that stays has changed since the scan".into(),
                Err(why) => last = why.clone(),
            }
        }
        Err(last)
    }
}

/// The copy that stays, as it was read.
pub struct Kept {
    pub(super) path: Vec<u8>,
    pub(super) hash: Vec<u8>,
    pub(super) inodes: std::collections::HashSet<(i64, i64)>,
    /// What the file system said of it when it was read, to see before each move that it is
    /// still the same one.
    pub(super) stat: disk::Stat,
}
