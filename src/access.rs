//! Who sees what: everything, or a family member's own folders and the shared ones. One
//! person's view of the Archive, as the Folders screen, the Safe Bin and Copy use it.

use crate::paths::{Top, in_folders, within};
use crate::rollup::{Scope, shared_folders};
use crate::safe::Who;
use crate::web::Problem;
use crate::web_safe::{Access, Caller, who};
use rusqlite::Connection;

/// What one person may see and count: everything, or their folders and the shared ones.
pub struct Seen {
    pub scope: Scope,
    pub who: Who,
    pub access: Access,
    pub own: Vec<Vec<u8>>,
    pub shared: Vec<Vec<u8>>,
}

/// Said instead of a path outside what the person may see.
pub const OUTSIDE: &str = "outside your folders";

pub fn seen(conn: &Connection, caller: Caller, access: Access) -> Result<Seen, Problem> {
    let who = who(conn, caller)?;
    let shared: Vec<Vec<u8>> = shared_folders(conn)?
        .into_iter()
        .map(|s| s.trim_matches('/').as_bytes().to_vec())
        .collect();
    let own: Vec<Vec<u8>> = match &who {
        Who::Family { folders, .. } => folders
            .iter()
            .map(|f| {
                String::from_utf8_lossy(f)
                    .trim_matches('/')
                    .as_bytes()
                    .to_vec()
            })
            .collect(),
        _ => Vec::new(),
    };
    let scope = match access {
        Access::Owner | Access::Viewer { everything: true } => Scope(None),
        _ => {
            let mut all = own.clone();
            all.extend(shared.iter().cloned());
            all.sort();
            all.dedup();
            Scope(Some(all))
        }
    };
    Ok(Seen {
        scope,
        who,
        access,
        own,
        shared,
    })
}

impl Seen {
    /// May this folder be shown: inside the scope, or on the way to it.
    pub(crate) fn may_see(&self, path: &[u8]) -> bool {
        match &self.scope.0 {
            None => true,
            Some(list) => list.iter().any(|f| within(path, f) || within(f, path)),
        }
    }
    /// Inside the scope itself, not only on the way to it.
    /// Here an empty folder name is the top folder, so everything (see `paths::Top`).
    pub fn inside(&self, path: &[u8]) -> bool {
        self.scope.holds(path, Top::Everything)
    }
    pub(crate) fn in_shared(&self, path: &[u8]) -> bool {
        in_folders(self.shared.iter().map(Vec::as_slice), path, Top::Everything)
    }
    pub(crate) fn is_owner(&self) -> bool {
        self.access == Access::Owner
    }
    /// A path as the person may see it: the path inside their scope, otherwise only where it is.
    pub fn path_words(&self, path: &[u8]) -> String {
        if self.inside(path) {
            String::from_utf8_lossy(path).into_owned()
        } else {
            OUTSIDE.into()
        }
    }
    /// The person may decide about this folder: the owner anywhere, family in their own folders.
    pub(crate) fn may_decide(&self, path: &[u8]) -> bool {
        match self.access {
            Access::Owner => true,
            Access::Family => {
                !path.is_empty()
                    && in_folders(self.own.iter().map(Vec::as_slice), path, Top::Everything)
            }
            Access::Viewer { .. } => false,
        }
    }
}
