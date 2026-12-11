//! Who sees what: everything, or a family member's own folders and the shared ones. One
//! person's view of the Archive, as the Folders screen, the Safe Bin and Copy use it.

use crate::paths::{Top, in_folders, within};
use crate::rollup::{Scope, own_folders, scope_from, shared_list};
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
    /// The hidden prefixes, as the scanner matches them (`db::hidden_keys`): the owner's only.
    pub hidden: Vec<Vec<String>>,
}

/// Said instead of a path outside what the person may see.
pub const OUTSIDE: &str = "outside your folders";

pub fn seen(conn: &Connection, caller: Caller, access: Access) -> Result<Seen, Problem> {
    let who = who(conn, caller)?;
    Ok(Seen::of(conn, who, access)?)
}

impl Seen {
    /// One person's view, for a person known by who they are and what they may do.
    pub fn of(conn: &Connection, who: Who, access: Access) -> anyhow::Result<Seen> {
        let shared = shared_list(conn)?;
        let own = own_folders(&who);
        let scope = match access {
            Access::Owner | Access::Viewer { everything: true } => Scope(None),
            _ => scope_from(&own, &shared),
        };
        let hidden = crate::db::hidden_keys(conn)?;
        Ok(Seen {
            scope,
            who,
            access,
            own,
            shared,
            hidden,
        })
    }

    /// The view of the person a stored key stands for now (a job's planner): the owner, or a
    /// family member with the folders they have now. None for a person not known any more.
    /// The role is read again from the person's row: someone made a viewer since the key was
    /// written down is no one here (security confirm R2-1).
    pub fn of_key(conn: &Connection, key: &str) -> anyhow::Result<Option<Seen>> {
        if key == "owner" {
            return Ok(Some(Seen::of(conn, Who::Owner, Access::Owner)?));
        }
        let Some(id) = key
            .strip_prefix("family:")
            .and_then(|n| n.parse::<i64>().ok())
        else {
            return Ok(None);
        };
        Ok(match crate::auth::person(conn, id)? {
            Some((name, folders, crate::auth::Role::Family)) => {
                let who = Who::Family {
                    id,
                    name,
                    folders: folders.into_iter().map(String::into_bytes).collect(),
                };
                Some(Seen::of(conn, who, Access::Family)?)
            }
            _ => None,
        })
    }

    /// At or below a hidden prefix, for anyone but the owner (03 section 10, ruling I: hidden
    /// prefixes are the owner's everywhere, the Safe Bin and drives included).
    pub fn hidden_for_me(&self, path: &[u8]) -> bool {
        !self.is_owner() && crate::db::under_prefix(path, &self.hidden)
    }

    /// THE rule for the Safe Bin: whether this person may look at an item that came from
    /// `path` (its row, its count in the line, its preview, what is inside it). Ruling 2a-I:
    /// inside what they are shown (`inside`), and never below a hidden prefix unless they are
    /// the owner. The Safe Bin page, its line, the Safe Bin place and the place picker's count
    /// all ask this one function.
    pub fn sees_binned(&self, path: &[u8]) -> bool {
        self.inside(path) && !self.hidden_for_me(path)
    }

    /// May this folder be shown: inside the scope, or on the way to it.
    pub(crate) fn may_see(&self, path: &[u8]) -> bool {
        match &self.scope.0 {
            None => true,
            Some(list) => list.iter().any(|f| within(path, f) || within(f, path)),
        }
    }
    /// The whole Archive is in scope (the owner, a viewer of everything, or a list holding
    /// the top folder).
    pub fn sees_everything(&self) -> bool {
        match &self.scope.0 {
            None => true,
            Some(list) => list.iter().any(|f| f.is_empty()),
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
        if self.inside(path) && !self.hidden_for_me(path) {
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
