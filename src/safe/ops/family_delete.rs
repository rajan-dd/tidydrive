//! What a family member's delete never takes (T10; 03 section 10): an only copy. A thing goes only
//! when a copy they may see stays: a checked copy of it, a whole copy in a Main folder, or
//! another name of the very file. Whether a copy exists where they may not look is never told:
//! the words are the same with and without one. An empty file and a folder with no file in it
//! hold nothing to lose, so they go; so does, by its Undo, what the person made themselves
//! (`Engine::things_body_made`).

use super::names::NamesFact;
use super::refs::said;
use crate::paths::join;
use crate::safe::disk::{Folder, Kind};
use crate::safe::plan::{PlanGroup, Thing};
use crate::safe::{Engine, Refusal};
use anyhow::Result;
use std::collections::HashSet;

/// What of a folder may go with it: files that go as extras of their own, and files another name
/// in sight keeps, by device and inode.
struct Covered {
    extras: HashSet<Vec<u8>>,
    named: HashSet<(i64, i64)>,
}

impl Covered {
    /// The first thing below `dir` (at `path`) that nothing in sight keeps, by the disk as it is
    /// now. What cannot be read, and what is neither a file nor a folder, counts as such.
    fn first_not_kept(&self, dir: &Folder, path: &[u8]) -> Option<Vec<u8>> {
        let Ok(mut names) = dir.names() else {
            return Some(path.to_vec());
        };
        names.sort();
        names.into_iter().find_map(|name| {
            let at = join(path, &name);
            match dir.stat(&name) {
                Ok(st) if st.kind == Kind::File => {
                    let kept = st.size == 0
                        || self.extras.contains(&at)
                        || self.named.contains(&(st.dev, st.ino));
                    (!kept).then_some(at)
                }
                Ok(st) if st.kind == Kind::Folder => match dir.open(&name) {
                    Ok(below) => self.first_not_kept(&below, &at),
                    Err(_) => Some(at),
                },
                _ => Some(at),
            }
        })
    }
}

impl Engine {
    /// Refuses a delete that would take an only copy, naming the first.
    pub(super) fn never_an_only_copy(
        &self,
        root: &Folder,
        extras: &[PlanGroup],
        only_files: &[Thing],
        only_folders: &[Thing],
        names: &[NamesFact],
    ) -> Result<()> {
        if let Some(t) = only_files.iter().find(|t| t.size > 0) {
            return Err(self.only_copy_words(&t.path_bytes(), None));
        }
        let covered = Covered {
            extras: extras
                .iter()
                .flat_map(|g| g.extras.iter().map(Thing::path_bytes))
                .collect(),
            named: names
                .iter()
                .filter(|f| f.keeps())
                .map(|f| (f.dev, f.ino))
                .collect(),
        };
        for t in only_folders {
            let path = t.path_bytes();
            let open = crate::safe::verify::find(root, &path)
                .ok()
                .and_then(|f| f.parent.open(&f.name).ok());
            let first = match open {
                Some(dir) => covered.first_not_kept(&dir, &path),
                None => Some(path.clone()),
            };
            if let Some(first) = first {
                return Err(self.only_copy_words(&path, Some(&first)));
            }
        }
        Ok(())
    }

    /// The refusal of a thing that is an only copy to a family member; `first`: what in the
    /// folder is one.
    pub(crate) fn only_copy_words(&self, path: &[u8], first: Option<&[u8]>) -> anyhow::Error {
        let what = match first {
            None => format!(
                "TidyDrive knows no checked copy of {} in the folders you can see",
                said(path)
            ),
            Some(first) => format!(
                "{} is not a whole copy of what the Main folders you can see hold ({} is one thing only here)",
                said(path),
                said(first)
            ),
        };
        Refusal::not_allowed(format!(
            "Nothing was moved: {what}, and only {} can move an only copy to the Safe Bin. {}",
            self.owner(),
            self.ask_owner()
        ))
        .into()
    }
}
