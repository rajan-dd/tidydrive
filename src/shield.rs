//! What must never be suggested for removal: the leave-alone rules of the config, the folders
//! the admin chose to leave alone, and the Protect marks. One place decides it, for the pages, the plan and the export.

use crate::config::RootConfig;
use crate::db::{self, Paths};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

/// The four kinds of Protect mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    /// This one file.
    Copy,
    /// Every file with this content, also ones found later.
    Same,
    /// Every file directly in this folder, also ones added later.
    Folder,
    /// This folder and everything below it, also files added later.
    Tree,
}

impl MarkKind {
    pub fn word(self) -> &'static str {
        match self {
            MarkKind::Copy => "copy",
            MarkKind::Same => "same",
            MarkKind::Folder => "folder",
            MarkKind::Tree => "tree",
        }
    }
    pub fn from_word(word: &str) -> Option<MarkKind> {
        [
            MarkKind::Copy,
            MarkKind::Same,
            MarkKind::Folder,
            MarkKind::Tree,
        ]
        .into_iter()
        .find(|k| k.word() == word)
    }
}

/// Why one thing stays. `inside` is for a folder that is not covered as a whole but holds
/// something that is; it cannot go as a whole either.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reason {
    pub label: String,
    pub inside: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Why {
    pub leave: Option<Reason>,
    pub mark: Option<Reason>,
}

impl Why {
    pub fn stays(&self) -> bool {
        self.leave.is_some() || self.mark.is_some()
    }
}

/// Labels of what is held somewhere below a folder.
#[derive(Debug, Clone, Default)]
struct Held {
    leave: Option<String>,
    mark: Option<String>,
}

/// One leave-alone rule, in small letters: capital letters do not matter, to be on the safe side.
struct Rule {
    name: Option<String>,
    path: Vec<String>,
    label: String,
}

#[derive(Default)]
pub struct Shield {
    rules: Vec<Rule>,
    /// Folders chosen in the app to be left alone, with their labels.
    left: HashMap<Vec<u8>, String>,
    copies: HashSet<Vec<u8>>,
    same: HashSet<Vec<u8>>,
    folders: HashSet<Vec<u8>>,
    trees: HashSet<Vec<u8>>,
    /// Folders with something below them that stays; filled by `find_holders`.
    held: HashMap<i64, Held>,
}

fn small(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_lowercase()
}

pub fn parent(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => &path[..cut],
        None => b"",
    }
}

/// The nearest folder that holds all these things: the folder of things that lie side by side.
pub fn folder_of_all<P: AsRef<[u8]>>(paths: impl IntoIterator<Item = P>) -> Vec<u8> {
    let mut paths = paths.into_iter();
    let Some(first) = paths.next() else {
        return Vec::new();
    };
    let mut up = parent(first.as_ref()).to_vec();
    for path in paths {
        while !crate::paths::within(parent(path.as_ref()), &up) {
            up = parent(&up).to_vec();
        }
    }
    up
}

/// The path itself and every folder above it, the root ("") last.
pub fn upwards(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut next = Some(path);
    std::iter::from_fn(move || {
        let now = next?;
        next = if now.is_empty() {
            None
        } else {
            Some(parent(now))
        };
        Some(now)
    })
}

pub fn folder_word(path: &[u8]) -> String {
    if path.is_empty() {
        "the top folder".into()
    } else {
        db::lossy(path)
    }
}

impl Shield {
    pub fn load(conn: &Connection, root: &RootConfig) -> Result<Shield> {
        let mut shield = Shield {
            rules: root
                .leave_rules()
                .into_iter()
                .map(|r| Rule {
                    name: r.name.map(|n| n.to_lowercase()),
                    path: r
                        .path
                        .unwrap_or_default()
                        .split('/')
                        .filter(|p| !p.is_empty())
                        .map(str::to_lowercase)
                        .collect(),
                    label: r.label,
                })
                .collect(),
            ..Shield::default()
        };
        let mut stmt = conn.prepare("SELECT path,label FROM leave_marks")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            shield.left.insert(r.get(0)?, r.get(1)?);
        }
        let mut stmt = conn.prepare("SELECT kind,path,hash FROM protect_marks")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let kind: String = r.get(0)?;
            let path: Vec<u8> = r.get(1)?;
            match MarkKind::from_word(&kind) {
                Some(MarkKind::Copy) => shield.copies.insert(path),
                Some(MarkKind::Same) => shield.same.insert(r.get(2)?),
                Some(MarkKind::Folder) => shield.folders.insert(path),
                // A kind from a newer version covers as much as it can.
                Some(MarkKind::Tree) | None => shield.trees.insert(path),
            };
        }
        Ok(shield)
    }

    fn leave(&self, path: &[u8]) -> Option<Reason> {
        if let Some(label) = upwards(path).find_map(|p| self.left.get(p)) {
            return Some(Reason {
                label: label.clone(),
                inside: false,
            });
        }
        let parts: Vec<String> = path.split(|b| *b == b'/').map(small).collect();
        let hit = self.rules.iter().find(|rule| match &rule.name {
            Some(name) => parts.contains(name),
            None => parts.starts_with(&rule.path),
        })?;
        Some(Reason {
            label: hit.label.clone(),
            inside: false,
        })
    }

    /// A folder chosen in the app to be left alone, at or above `path`: its label.
    pub fn left_mark(&self, path: &[u8]) -> Option<String> {
        upwards(path).find_map(|p| self.left.get(p)).cloned()
    }

    /// A leave-alone rule (by a name or a path in the config) that matches `path`: its label.
    pub fn left_by_rule(&self, path: &[u8]) -> Option<String> {
        let parts: Vec<String> = path.split(|b| *b == b'/').map(small).collect();
        self.rules
            .iter()
            .find(|rule| match &rule.name {
                Some(name) => parts.contains(name),
                None => parts.starts_with(&rule.path),
            })
            .map(|r| r.label.clone())
    }

    /// A "files in" protect mark on exactly this folder: its words.
    pub fn files_in(&self, folder: &[u8]) -> Option<String> {
        self.folders
            .contains(folder)
            .then(|| format!("files in {}", folder_word(folder)))
    }

    /// An "all of" protect mark at or above `path`: its words.
    pub fn all_of(&self, path: &[u8]) -> Option<String> {
        self.tree_above(path)
    }

    fn tree_above(&self, path: &[u8]) -> Option<String> {
        let hit = upwards(path).find(|p| self.trees.contains(*p))?;
        Some(format!("all of {}", folder_word(hit)))
    }

    /// Why a file stays, from its path and its content.
    pub fn file(&self, path: &[u8], hash: Option<&[u8]>) -> Why {
        let mark = if self.copies.contains(path) {
            Some("this copy".to_string())
        } else if hash.is_some_and(|h| self.same.contains(h)) {
            Some("all copies of this file".to_string())
        } else if self.folders.contains(parent(path)) {
            Some(format!("files in {}", folder_word(parent(path))))
        } else {
            self.tree_above(path)
        };
        Why {
            leave: self.leave(path),
            mark: mark.map(|label| Reason {
                label,
                inside: false,
            }),
        }
    }

    /// Why a folder stays, as a whole, from its path alone.
    pub fn whole_folder(&self, path: &[u8]) -> Why {
        Why {
            leave: self.leave(path),
            mark: self.tree_above(path).map(|label| Reason {
                label,
                inside: false,
            }),
        }
    }

    /// Why a folder stays, as a whole or because of something in it. Needs `find_holders`.
    pub fn folder(&self, id: i64, path: &[u8]) -> Why {
        let mut why = self.whole_folder(path);
        if let Some(held) = self.held.get(&id) {
            let inside = |label: &String| Reason {
                label: label.clone(),
                inside: true,
            };
            why.leave = why.leave.or(held.leave.as_ref().map(inside));
            why.mark = why.mark.or(held.mark.as_ref().map(inside));
        }
        why
    }

    /// What `named_holders` says of one folder.
    pub fn named_in(&self, conn: &Connection, dir: i64, generation: i64) -> Result<Option<String>> {
        if self.rules.iter().all(|r| r.name.is_none()) {
            return Ok(None);
        }
        for sql in [
            "SELECT name FROM dirs WHERE parent_id=?1 AND generation>=?2 ORDER BY id",
            "SELECT name FROM files WHERE dir_id=?1 AND generation>=?2 AND status<>'gone' ORDER BY id",
        ] {
            let mut stmt = conn.prepare_cached(sql)?;
            let mut rows = stmt.query([dir, generation])?;
            while let Some(r) = rows.next()? {
                let name = small(r.get_ref(0)?.as_blob()?);
                // The last rule of a name counts, as in `named_holders`.
                if let Some(rule) = self
                    .rules
                    .iter()
                    .rev()
                    .find(|r| r.name.as_ref() == Some(&name))
                {
                    return Ok(Some(rule.label.clone()));
                }
            }
        }
        Ok(None)
    }

    /// The folders that directly hold something left alone by its name. Reads every name, so
    /// the answer is kept between changes that cannot alter it.
    pub fn named_holders(
        &self,
        conn: &Connection,
        root_id: i64,
        generation: i64,
    ) -> Result<Vec<(i64, String)>> {
        let mut found = HashMap::new();
        let names: HashMap<String, String> = self
            .rules
            .iter()
            .filter_map(|r| Some((r.name.clone()?, r.label.clone())))
            .collect();
        if !names.is_empty() {
            for sql in [
                "SELECT parent_id,name FROM dirs WHERE root_id=?2 AND generation>=?1 AND parent_id>0 ORDER BY id",
                "SELECT dir_id,name FROM files WHERE generation>=?1 AND ?2=?2 AND status<>'gone' ORDER BY id",
            ] {
                let mut stmt = conn.prepare(sql)?;
                let mut rows = stmt.query(params![generation, root_id])?;
                while let Some(r) = rows.next()? {
                    if let Some(label) = names.get(&small(r.get_ref(1)?.as_blob()?)) {
                        found.entry(r.get(0)?).or_insert_with(|| label.clone());
                    }
                }
            }
        }
        let mut found: Vec<_> = found.into_iter().collect();
        found.sort();
        Ok(found)
    }

    /// Finds every folder that holds something that stays, at any depth.
    pub fn find_holders(
        &mut self,
        conn: &Connection,
        root_id: i64,
        generation: i64,
        paths: &mut Paths,
        named: &[(i64, String)],
    ) -> Result<()> {
        self.held.clear();
        for (dir, label) in named {
            self.hold_leave(conn, paths, *dir, label)?;
        }
        for (path, label) in self.left.clone() {
            if let (false, Some(up)) = (path.is_empty(), db::dir_at(conn, root_id, parent(&path))?)
                && db::dir_at(conn, root_id, &path)?.is_some()
            {
                self.hold_leave(conn, paths, up, &label)?;
            }
        }
        let prefixes: Vec<(Vec<String>, String)> = self
            .rules
            .iter()
            .filter(|r| r.name.is_none())
            .map(|r| (r.path.clone(), r.label.clone()))
            .collect();
        for (path, label) in prefixes {
            for holder in db::holders_of(conn, root_id, &path)? {
                self.hold_leave(conn, paths, holder, &label)?;
            }
        }
        for path in self.trees.clone() {
            // The root has nothing above it, and its tree covers everything as it is.
            if let (false, Some(up)) = (path.is_empty(), db::dir_at(conn, root_id, parent(&path))?)
                && db::dir_at(conn, root_id, &path)?.is_some()
            {
                self.hold_mark(conn, paths, up)?;
            }
        }
        for path in self.folders.clone() {
            if let Some(id) = db::dir_at(conn, root_id, &path)? {
                self.hold_mark(conn, paths, id)?;
            }
        }
        for path in self.copies.clone() {
            if let Some(id) = db::dir_at(conn, root_id, parent(&path))? {
                self.hold_mark(conn, paths, id)?;
            }
        }
        for hash in self.same.clone() {
            let dirs: Vec<i64> = conn
                .prepare_cached(
                    "SELECT DISTINCT dir_id FROM files WHERE full_hash=?1 AND generation>=?2 AND status<>'gone'",
                )?
                .query_map(params![hash, generation], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for id in dirs {
                self.hold_mark(conn, paths, id)?;
            }
        }
        Ok(())
    }

    fn hold_leave(
        &mut self,
        conn: &Connection,
        paths: &mut Paths,
        dir: i64,
        label: &str,
    ) -> Result<()> {
        for id in paths.chain(conn, dir)? {
            let held = self.held.entry(id).or_default();
            if held.leave.is_some() {
                break;
            }
            held.leave = Some(label.to_string());
        }
        Ok(())
    }

    fn hold_mark(&mut self, conn: &Connection, paths: &mut Paths, dir: i64) -> Result<()> {
        for id in paths.chain(conn, dir)? {
            let held = self.held.entry(id).or_default();
            if held.mark.is_some() {
                break;
            }
            held.mark = Some("protected files".into());
        }
        Ok(())
    }

    /// Folders that hold something that stays but are not covered as a whole. What is inside
    /// such a folder is looked at on its own, because the folder cannot go as one.
    pub fn held_open(&self, conn: &Connection, paths: &mut Paths) -> Result<HashSet<i64>> {
        let mut out = HashSet::new();
        for id in self.held.keys() {
            let path = paths.bytes(conn, *id, None)?;
            if !self.whole_folder(&path).stays() {
                out.insert(*id);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shield() -> Shield {
        let rule = |name: Option<&str>, path: &str, label: &str| Rule {
            name: name.map(String::from),
            path: path
                .split('/')
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect(),
            label: label.into(),
        };
        Shield {
            rules: vec![
                rule(Some(".svn"), "", "version history"),
                rule(None, "backups/appdata", "program data"),
            ],
            copies: [b"a/one".to_vec()].into(),
            same: [vec![7u8]].into(),
            folders: [b"flat".to_vec()].into(),
            trees: [b"deep/er".to_vec()].into(),
            ..Shield::default()
        }
    }

    #[test]
    fn leave_alone_matches_whole_names_only() {
        let s = shield();
        let label = |p: &str| s.file(p.as_bytes(), None).leave.map(|r| r.label);
        for p in [".svn/x", "p/.SVN/pristine/x", "p/.svn"] {
            assert_eq!(label(p).as_deref(), Some("version history"), "{p}");
        }
        for p in [
            "Backups/AppData/x",
            "backups/appdata",
            "BACKUPS/APPDATA/a/b",
        ] {
            assert_eq!(label(p).as_deref(), Some("program data"), "{p}");
        }
        for p in [
            "x.svn/a",
            ".svnx/a",
            "Backups/AppData2/x",
            "z/Backups/AppData/x",
        ] {
            assert_eq!(label(p), None, "{p}");
        }
    }

    #[test]
    fn the_four_kinds_of_mark() {
        let s = shield();
        let marked = |p: &str, h: Option<&[u8]>| s.file(p.as_bytes(), h).mark.is_some();
        assert!(marked("a/one", None) && !marked("a/one2", None) && !marked("b/a/one", None));
        assert!(marked("anywhere", Some(&[7])) && !marked("anywhere", Some(&[8])));
        assert!(marked("flat/x", None) && !marked("flat/sub/x", None));
        assert!(marked("deep/er/x", None) && marked("deep/er/a/b/x", None));
        assert!(!marked("deep/er2/x", None) && !marked("deep/x", None));
        assert!(s.whole_folder(b"deep/er").stays() && s.whole_folder(b"deep/er/a").stays());
        assert!(!s.whole_folder(b"flat").stays() && !s.whole_folder(b"deep").stays());
    }

    #[test]
    fn the_top_folder_can_be_marked() {
        let s = Shield {
            trees: [vec![]].into(),
            ..Shield::default()
        };
        assert!(s.file(b"x", None).stays() && s.whole_folder(b"a/b").stays());
        let s = Shield {
            folders: [vec![]].into(),
            ..Shield::default()
        };
        assert!(s.file(b"x", None).stays() && !s.file(b"a/x", None).stays());
    }
}
