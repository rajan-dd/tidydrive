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

/// Said instead of why an item is held, when its kept copy is outside what the person may see.
pub const HELD_UNSEEN: &str = "it or its kept copy is not as TidyDrive wrote it down";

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
        self.sees(path)
    }

    /// Whether a path may be told of to this person, or count for them: inside what they are
    /// shown and not hidden from them.
    pub fn sees(&self, path: &[u8]) -> bool {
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
    /// "Check this folder": a folder they are shown whole, not only on the way to one. A viewer
    /// looks and starts nothing.
    pub(crate) fn may_ask_check(&self, path: &[u8]) -> bool {
        self.inside(path)
            && !self.hidden_for_me(path)
            && !matches!(self.access, Access::Viewer { .. })
    }
    pub(crate) fn in_shared(&self, path: &[u8]) -> bool {
        in_folders(self.shared.iter().map(Vec::as_slice), path, Top::Everything)
    }
    pub(crate) fn is_owner(&self) -> bool {
        self.access == Access::Owner
    }
    /// A path as the person may see it: the path inside their scope, otherwise only where it is.
    pub fn path_words(&self, path: &[u8]) -> String {
        if self.sees(path) {
            String::from_utf8_lossy(path).into_owned()
        } else {
            OUTSIDE.into()
        }
    }
    /// Why an item of the Safe Bin is held, as this person may read it. The stored words can name
    /// a place: that of the kept copy, a second one it was looked for at, or the folder that
    /// stayed after a merge. So only words that name nothing, or the item's own folder, or a kept
    /// copy that the person may see, are shown to anyone but the owner. Of an item that could not
    /// be removed, that and whether a part of it is gone are always told; the reason after it can
    /// name something inside it, which may be hidden, so it is told only when it names nothing.
    pub fn held_words<'a>(&self, why: &'a str, keeper: Option<&[u8]>) -> &'a str {
        use crate::safe::manifest::{CANNOT_GO, REST_STAYS};
        use crate::safe::recover::{CHANGED, CLOCK_WAITS, NOT_CHECKED, PART_GONE};
        for (before, alone) in [
            (CANNOT_GO, "it cannot be removed now"),
            (
                REST_STAYS,
                "a part of it is gone, and the rest cannot be removed now",
            ),
            (PART_GONE, "a part of it may be gone"),
        ] {
            if let Some(reason) = why.strip_prefix(before) {
                let told = self.held_words(reason, keeper) != HELD_UNSEEN;
                return if told { why } else { alone };
            }
        }
        let names_nothing = [
            // Why it cannot be removed, or be looked at.
            NOT_CHECKED,
            CLOCK_WAITS,
            "its removal was stopped, and it cannot be checked now",
            "it changed while it was looked at",
            "it belongs to another user",
            "it is locked against changes",
            "something is mounted on it",
            "something is mounted in it",
            "the disk is read-only",
            "TidyDrive has no permission to remove all of it",
            "it is not in the Safe Bin any more",
            CHANGED,
            "it is the only copy",
            "it was replaced at the last moment and could not go back",
        ];
        let theirs = keeper.filter(|k| self.sees_binned(k)).is_some_and(|k| {
            why.starts_with(&format!("its kept copy, {}, ", String::from_utf8_lossy(k)))
        });
        let own = why.starts_with("the folder it was in, ");
        if self.is_owner() || names_nothing.contains(&why) || own || theirs {
            why
        } else {
            HELD_UNSEEN
        }
    }
    /// `sees`, and nothing hidden for them lies inside: the names in it may be told.
    pub fn sees_whole(&self, path: &[u8]) -> bool {
        self.sees(path) && (self.is_owner() || !crate::db::holds_prefix(path, &self.hidden))
    }

    /// THE rule for changing a thing in the Archive (03 section 10, 04 B; design review F9): the
    /// owner anywhere; family at or below one of their own folders (`Who::may_touch`, where a
    /// folder given as the top counts as none), never one of those folders itself (the top of
    /// their own list), never in a shared folder, never below a hidden prefix; viewers never.
    /// Every action asks this one function, through `places::resolve` with `Need::Change` (or
    /// `may_write_into`, its part for targets, with `Need::Into`).
    pub fn may_change(&self, path: &[u8]) -> bool {
        match (self.access, &self.who) {
            (Access::Owner, _) => true,
            (Access::Family, Who::Family { folders, .. }) => {
                self.may_write_into(path)
                    && !folders.iter().any(|f| crate::safe::trim_slashes(f) == path)
            }
            _ => false,
        }
    }

    /// The rule for writing into a folder of the Archive (the target of a copy or a move, a new
    /// folder or file, an upload): `may_change` without its last part, as family may write into
    /// the top of one of their own folders, though not rename, move or delete it.
    pub fn may_write_into(&self, path: &[u8]) -> bool {
        match (self.access, &self.who) {
            (Access::Owner, _) => true,
            (Access::Family, Who::Family { .. }) => {
                self.who.may_touch(path) && !self.in_shared(path) && !self.hidden_for_me(path)
            }
            _ => false,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(access: Access, folders: &[&[u8]], shared: &[&[u8]]) -> Seen {
        let who = match access {
            Access::Owner => Who::Owner,
            _ => Who::Family {
                id: 7,
                name: "Asha".into(),
                folders: folders.iter().map(|f| f.to_vec()).collect(),
            },
        };
        let own = own_folders(&who);
        let shared: Vec<Vec<u8>> = shared.iter().map(|f| f.to_vec()).collect();
        let scope = match access {
            Access::Owner | Access::Viewer { everything: true } => Scope(None),
            _ => scope_from(&own, &shared),
        };
        Seen {
            scope,
            who,
            access,
            own,
            shared,
            hidden: vec![crate::db::prefix_keys("Owner/Private")],
        }
    }

    /// Why an item could not be removed can name a thing in it: that name is the owner's alone.
    #[test]
    fn a_reason_that_names_a_thing_inside_is_cut_short_for_family() {
        let owner = seen(Access::Owner, &[], &[]);
        let asha = seen(Access::Family, &[b"Kids/Asha"], &[]);
        let cut = "a part of it is gone, and the rest cannot be removed now";
        let named = format!("{cut}: 'Private/x.jpg' in it belongs to another user");
        assert_eq!(owner.held_words(&named, None), named);
        assert_eq!(asha.held_words(&named, None), cut);
        for why in [
            "it cannot be removed now: the disk is read-only",
            "it cannot be removed now: its removal was stopped, so a part of it may be gone, and it cannot be checked now",
            "a part of it may be gone: its removal was stopped, and now it is the only copy",
        ] {
            assert_eq!(asha.held_words(why, None), why);
        }
        let kept = "a part of it may be gone: its removal was stopped, and now its kept copy, Kids/Asha/a, is not there";
        assert_eq!(asha.held_words(kept, Some(b"Kids/Asha/a")), kept);
        assert_eq!(asha.held_words(kept, None), "a part of it may be gone");
    }

    /// The one change rule (design review F9), for every role.
    #[test]
    fn may_change_is_the_one_rule_for_changes() {
        let owner = seen(Access::Owner, &[], &[b"Shared"]);
        for p in [
            &b""[..],
            b"Kids/Asha",
            b"Shared/a.jpg",
            b"Owner/Private/notes.txt",
        ] {
            assert!(owner.may_change(p), "{p:?}");
        }
        let asha = seen(
            Access::Family,
            &[b"Kids/Asha/", b"Shared/Asha", b"Work"],
            &[b"Shared"],
        );
        assert!(asha.may_change(b"Kids/Asha/Album"));
        assert!(asha.may_change(b"Work/a.jpg"));
        // She writes into the top of her own folders, but does not rename, move or delete it.
        assert!(asha.may_write_into(b"Kids/Asha"));
        assert!(asha.may_write_into(b"Work"));
        for p in [&b"Kids"[..], b"", b"Shared", b"Shared/Asha", b"Work copy"] {
            assert!(!asha.may_write_into(p), "{p:?}");
        }
        assert!(asha.may_change(b"Kids/Asha/Album/a.jpg"));
        for p in [
            // The top of her own list, however it was written.
            &b"Kids/Asha"[..],
            // Above, beside, or a name that only starts the same.
            b"Kids",
            b"",
            b"Kids/Ravi/a.jpg",
            b"Work copy/a.jpg",
            // Her own folder inside a shared one is still shared.
            b"Shared/Asha/a.jpg",
            b"Shared/a.jpg",
        ] {
            assert!(!asha.may_change(p), "{:?}", String::from_utf8_lossy(p));
        }
        // A hidden prefix inside her own folder stays the owner's, in any letter case.
        let ravi = seen(Access::Family, &[b"Owner"], &[]);
        assert!(ravi.may_change(b"Owner/Album/a.jpg"));
        assert!(!ravi.may_change(b"Owner/Private/notes.txt"));
        assert!(!ravi.may_change(b"Owner/PRIVATE/notes.txt"));
        // A folder given as the top, or as "/", counts as none.
        let top = seen(Access::Family, &[b"", b"/"], &[]);
        for p in [&b""[..], b"Kids/Asha/a.jpg"] {
            assert!(!top.may_change(p), "{p:?}");
        }
        // A name that is not UTF-8: the top of her list is still hers to keep.
        let raw = seen(Access::Family, &[b"Kids/\xff"], &[]);
        assert!(raw.may_change(b"Kids/\xff/a.jpg"));
        assert!(!raw.may_change(b"Kids/\xff"));
        // Viewers never change anything.
        for everything in [true, false] {
            let v = seen(Access::Viewer { everything }, &[b"Kids/Asha"], &[]);
            assert!(!v.may_change(b"Kids/Asha/a.jpg"));
            assert!(!v.may_write_into(b"Kids/Asha"));
        }
    }
}
