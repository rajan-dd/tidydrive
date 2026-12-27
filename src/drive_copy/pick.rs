//! Choosing what to copy from a drive (10 B, the tick model of 10 A): a choice is kept as rules,
//! not as a list of every file. A ticked folder is one include; an unticked thing inside a
//! ticked folder is one exclude; a tick inside an excluded folder is an include again. A path is
//! chosen when its nearest rule at or above it is an include. It only reads.

use crate::places;
use crate::safe::Refusal;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// At most this many rules in one choice (10 A).
pub const MOST_RULES: usize = 10_000;

/// A choice as the page sends it: hex of paths below the drive's top.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Pick {
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// A choice read and checked: each rule by its path of checked names ("/" between them; the
/// top is ""), looked up by the ancestors of a path, so a file costs its depth, not the number
/// of rules (security review 2b #4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// true for a tick, false for an untick; at the same path the untick wins.
    rules: HashMap<Vec<u8>, bool>,
    /// Every folder strictly above a tick, for skipping folders while counting.
    above_ticks: HashSet<Vec<u8>>,
}

impl Pick {
    /// Reads the rules: hex paths of plain names (never `..`, never TidyDrive's own names), at
    /// most `MOST_RULES` of them. The top itself ("") may be included: everything.
    pub fn read(&self) -> Result<Chosen, Refusal> {
        if self.include.len() + self.exclude.len() > MOST_RULES {
            return Err(Refusal::new(TOO_MANY));
        }
        let mut chosen = Chosen {
            rules: HashMap::new(),
            above_ticks: HashSet::new(),
        };
        for (list, on) in [(&self.include, true), (&self.exclude, false)] {
            for h in list {
                let path = places::names_from_hex(h)?.join(&b'/');
                if on {
                    for up in ancestors(&path).skip(1) {
                        chosen.above_ticks.insert(up.to_vec());
                    }
                }
                chosen.rules.insert(path, on);
            }
        }
        if self.include.is_empty() {
            return Err(Refusal::new(
                "Nothing is chosen. Tick at least one file or folder.",
            ));
        }
        Ok(chosen)
    }
}

/// The words when a choice has more rules than one request may carry (10 A).
pub const TOO_MANY: &str = "Too many ticks. Tick whole folders instead.";

/// A path and every folder above it, the deepest first, the top ("") last. Empty names (a
/// slash at either end, or two together) are not names: "a//b/" is "a/b".
fn ancestors(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    let path = trim(path);
    let mut next = Some(path);
    std::iter::from_fn(move || {
        let now = next?;
        next = if now.is_empty() {
            None
        } else {
            Some(trim(match now.iter().rposition(|b| *b == b'/') {
                Some(cut) => &now[..cut],
                None => b"",
            }))
        };
        Some(now)
    })
}

fn trim(path: &[u8]) -> &[u8] {
    let start = path.iter().position(|b| *b != b'/').unwrap_or(path.len());
    let end = path
        .iter()
        .rposition(|b| *b != b'/')
        .map_or(start, |e| e + 1);
    &path[start..end.max(start)]
}

impl Chosen {
    /// Whether the file at `rel` (raw bytes, "/" between names) is chosen: its nearest rule at
    /// or above it is a tick. An untick can never widen a choice.
    pub fn holds(&self, rel: &[u8]) -> bool {
        if rel.windows(2).any(|w| w == b"//") {
            // Not a path the drive's list makes; looked up name by name all the same.
            let clean: Vec<u8> = rel
                .split(|b| *b == b'/')
                .filter(|n| !n.is_empty())
                .collect::<Vec<_>>()
                .join(&b'/');
            return self.holds(&clean);
        }
        ancestors(rel)
            .find_map(|up| self.rules.get(up).copied())
            .unwrap_or(false)
    }

    /// Whether anything at or below this folder can be chosen (to skip folders while counting).
    pub fn may_hold_below(&self, folder: &[u8]) -> bool {
        self.holds(folder) || self.above_ticks.contains(trim(folder))
    }

    /// The ticks that none of these paths is at or below, in order of name: what a person ticked
    /// and nothing was found of. A path below an untick does not count for the ticks above it.
    /// The top itself is not named: a drive without files has its own words.
    pub(crate) fn ticks_without<'a>(&self, found: impl Iterator<Item = &'a [u8]>) -> Vec<Vec<u8>> {
        let mut left: HashSet<&[u8]> = self
            .rules
            .iter()
            .filter(|(path, on)| **on && !path.is_empty())
            .map(|(path, _)| path.as_slice())
            .collect();
        for rel in found {
            if left.is_empty() {
                break;
            }
            for up in ancestors(rel) {
                match self.rules.get(up) {
                    Some(true) => {
                        left.remove(up);
                    }
                    Some(false) => break,
                    None => {}
                }
            }
        }
        let mut left: Vec<Vec<u8>> = left.into_iter().map(<[u8]>::to_vec).collect();
        left.sort();
        left
    }
}

/// Whether `path` is below `folder` (a slash at its end does not count), not it itself.
pub(crate) fn is_below(path: &[u8], folder: &[u8]) -> bool {
    ancestors(path).skip(1).any(|up| up == trim(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(inc: &[&str], exc: &[&str]) -> Chosen {
        let h = |l: &[&str]| l.iter().map(hex::encode).collect();
        Pick {
            include: h(inc),
            exclude: h(exc),
        }
        .read()
        .unwrap()
    }

    #[test]
    fn the_nearest_rule_decides_three_deep() {
        let c = pick(&["Cam", "Cam/2019/Trip 2019/keep"], &["Cam/2019"]);
        assert!(c.holds(b"Cam/a.jpg"));
        assert!(!c.holds(b"Cam/2019/a.jpg"));
        assert!(!c.holds(b"Cam/2019/Trip 2019/b.jpg"));
        assert!(c.holds(b"Cam/2019/Trip 2019/keep/c.jpg"));
        assert!(!c.holds(b"Documents/d.pdf"));
        assert!(
            !c.holds(b"Cam2/x.jpg"),
            "a name that only starts the same is not inside"
        );
        assert!(c.may_hold_below(b"Cam/2019"));
        assert!(!c.may_hold_below(b"Documents"));
        let all = pick(&[""], &["Old PC dump"]);
        assert!(all.holds(b"a.jpg"));
        assert!(!all.holds(b"Old PC dump/x.bin"));
    }

    #[test]
    fn an_exclude_never_widens_and_bad_choices_are_refused() {
        let only_exclude = Pick {
            include: vec![],
            exclude: vec![hex::encode("Cam")],
        };
        assert!(only_exclude.read().is_err(), "nothing chosen");
        let bad = Pick {
            include: vec![hex::encode("Cam/../..")],
            exclude: vec![],
        };
        assert!(bad.read().is_err());
        let ours = Pick {
            include: vec![hex::encode(".tidydrive-safebin")],
            exclude: vec![],
        };
        assert!(ours.read().is_err());
        let many = Pick {
            include: vec![hex::encode("a"); MOST_RULES],
            exclude: vec![hex::encode("b")],
        };
        assert_eq!(
            many.read().unwrap_err().text,
            "Too many ticks. Tick whole folders instead."
        );
        let c = pick(&["Cam/2019"], &["Cam"]);
        assert!(c.holds(b"Cam/2019/a.jpg"), "the deeper include wins");
        assert!(!c.holds(b"Cam/b.jpg"));
        let tie = pick(&["Cam"], &["Cam"]);
        assert!(!tie.holds(b"Cam/a.jpg"), "at the same path the untick wins");
    }

    #[test]
    fn a_tick_that_nothing_was_found_of_is_named() {
        let c = pick(
            &["Cam", "Cam/2019/keep", "Old/x.jpg", "Empty"],
            &["Cam/2019"],
        );
        let left = |found: &[&str]| -> Vec<String> {
            c.ticks_without(found.iter().map(|f| f.as_bytes()))
                .into_iter()
                .map(|p| String::from_utf8(p).unwrap())
                .collect()
        };
        assert_eq!(
            left(&["Cam/a.jpg", "Old/x.jpg"]),
            ["Cam/2019/keep", "Empty"]
        );
        assert_eq!(
            left(&["Cam/2019/keep/b.jpg"]),
            ["Cam", "Empty", "Old/x.jpg"],
            "a file below an untick is not one of the tick above it"
        );
        assert_eq!(left(&["Old"]).len(), 4, "a folder above a tick is not it");
        let all = pick(&[""], &[]);
        assert!(all.ticks_without(std::iter::empty()).is_empty());
        assert!(is_below(b"Old/x.jpg", b"Old/"));
        assert!(!is_below(b"Old", b"Old"));
        assert!(!is_below(b"Older/x", b"Old"));
        assert!(is_below(b"Old", b""));
    }

    /// Security review 2b #4: a file costs its depth, not the number of rules.
    #[test]
    fn many_rules_over_many_files_are_quick() {
        let many: Vec<String> = (0..MOST_RULES)
            .map(|i| hex::encode(format!("Backup 2019/f{i}")))
            .collect();
        let c = Pick {
            include: many,
            exclude: vec![],
        }
        .read()
        .unwrap();
        let start = std::time::Instant::now();
        let mut n = 0;
        for i in 0..200_000 {
            if c.holds(format!("Backup 2019/f{}/Trip 2019/{i}.jpg", i % 20_000).as_bytes()) {
                n += 1;
            }
        }
        assert_eq!(n, 100_000);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        assert!(c.may_hold_below(b"Backup 2019"));
        assert!(c.may_hold_below(b""));
        assert!(!c.may_hold_below(b"Old PC dump"));
    }
}
