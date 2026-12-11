//! The rules that decide which copy stays. Pure: no index, no disk. The order is
//! Protect, Home, a folder already kept, the complete set, Old copies and backup-like names,
//! the shorter path, the clean name, and last the older file. What no rule settles is left
//! for a person, and nothing of it is called extra.

use anyhow::Result;

/// What the owner said about a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    Home,
    Old,
    Undecided,
}

impl Label {
    pub fn word(self) -> &'static str {
        match self {
            Label::Home => "home",
            Label::Old => "old",
            Label::Undecided => "undecided",
        }
    }
    pub fn from_word(word: &str) -> Option<Label> {
        [Label::Home, Label::Old, Label::Undecided]
            .into_iter()
            .find(|l| l.word() == word)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    Check,
    Probably,
    Sure,
}

impl Confidence {
    pub fn word(self) -> &'static str {
        match self {
            Confidence::Sure => "sure",
            Confidence::Probably => "probably",
            Confidence::Check => "check",
        }
    }
}

/// Why one copy stays and another can go, or why a person has to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Protected,
    HoldsProtected,
    Home,
    Kept,
    Set,
    Old,
    Dump,
    Depth,
    Clean,
    Time,
    Both,
    Only,
    /// Every copy is inside a larger finding.
    Inside,
    /// A folder whose every file has a copy in a Home: its files are decided one by one.
    ByFile,
    // From here on a person has to look.
    TwoHomes,
    HomeNotFuller,
    Fuller,
    SetAgainstName,
    Tie,
    Away,
    FolderFirst,
    NotDone,
}

/// The rules a trust test can be taken for, in the order they are shown.
pub const TESTED: [Rule; 9] = [
    Rule::Protected,
    Rule::Home,
    Rule::Kept,
    Rule::Set,
    Rule::Old,
    Rule::Dump,
    Rule::Depth,
    Rule::Clean,
    Rule::Time,
];

impl Rule {
    pub fn word(self) -> &'static str {
        match self {
            Rule::Protected | Rule::HoldsProtected => "protected",
            Rule::Home => "home",
            Rule::Kept => "kept",
            Rule::Set => "set",
            Rule::Old => "old",
            Rule::Dump => "dump",
            Rule::Depth => "depth",
            Rule::Clean => "clean",
            Rule::Time => "time",
            Rule::Both => "both",
            Rule::Only => "only",
            Rule::Inside => "inside",
            Rule::ByFile => "by-file",
            Rule::TwoHomes => "two-homes",
            Rule::HomeNotFuller => "home-not-fuller",
            Rule::Fuller => "fuller",
            Rule::SetAgainstName => "set-against-name",
            Rule::Tie => "tie",
            Rule::Away => "away",
            Rule::FolderFirst => "folder-first",
            Rule::NotDone => "not-done",
        }
    }

    /// The name a person knows the rule by.
    pub fn name(self) -> &'static str {
        match self {
            Rule::Protected | Rule::HoldsProtected => "Protected",
            Rule::Home => "Main folder",
            Rule::Kept => "Kept folder",
            Rule::Set => "Complete set",
            Rule::Old => "Old copies",
            Rule::Dump => "Backup-like name",
            Rule::Depth => "Shorter path",
            Rule::Clean => "Clean name",
            Rule::Time => "Older file",
            Rule::Both => "Two sets",
            Rule::Only | Rule::Inside => "Larger finding",
            Rule::ByFile => "Main folder",
            Rule::TwoHomes => "Main folder against Main folder",
            Rule::HomeNotFuller | Rule::Fuller | Rule::SetAgainstName => "Fuller set",
            Rule::Tie => "No difference",
            Rule::Away => "Not a safe place",
            Rule::FolderFirst => "Folder first",
            Rule::NotDone => "Scan not finished",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Rule::Protected => "Protected: you protected this copy.",
            Rule::HoldsProtected => "Protected: it holds something you protected.",
            Rule::Home => {
                "Main folder: this copy is in a folder you chose as a Main folder, and its folder is at least as complete as the others."
            }
            Rule::Kept => "Kept folder: it is inside a folder we already suggest keeping.",
            Rule::Set => {
                "Complete set: its folder holds everything the other folder has, and more."
            }
            Rule::Old => "Old copies: the others are in a folder you marked Old copies.",
            Rule::Dump => {
                "Backup-like name: the others look like backups or copies by their folder names."
            }
            Rule::Depth => "Shorter path: the others are deeper down in folders.",
            Rule::Clean => "Clean name: the others have a name like \"(1)\" or \"- Copy\".",
            Rule::Time => {
                "Older file: nothing else sets the copies apart, and this one is the oldest."
            }
            Rule::Both => "Two sets: the file belongs to two different sets, so both copies stay.",
            Rule::Only => "Larger finding: it is the only copy that stays where it is.",
            Rule::Inside => "Larger finding: the copies that can go are inside larger findings.",
            Rule::ByFile => {
                "Main folder: every file in it has a copy in a Main folder, so each file is decided on its own."
            }
            Rule::TwoHomes => {
                "Main folder against Main folder: more than one copy is in a Main folder, so you decide."
            }
            Rule::HomeNotFuller => {
                "Fuller set: the folder outside the Main folder holds more of this set than the Main folder does."
            }
            Rule::Fuller => "Fuller set: the copy that would go is in the fuller folder.",
            Rule::SetAgainstName => {
                "Fuller set: the complete set is in a folder that looks like a backup."
            }
            Rule::Tie => "No difference: nothing sets the copies apart.",
            Rule::Away => {
                "Not a safe place: every copy is on a removable drive or in a Safe Bin, so none counts as kept."
            }
            Rule::FolderFirst => {
                "Folder first: decide between the whole folders these copies are in."
            }
            Rule::NotDone => "Scan not finished: the suggestion follows when the scan ends.",
        }
    }
}

/// How the folders of two copies compare: how many different contents each holds, and how
/// many both hold. Files that were never read count as contents of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub mine: usize,
    pub theirs: usize,
    pub shared: usize,
}

impl Pair {
    pub const SAME: Pair = Pair {
        mine: 1,
        theirs: 1,
        shared: 1,
    };
    pub fn turned(self) -> Pair {
        Pair {
            mine: self.theirs,
            theirs: self.mine,
            shared: self.shared,
        }
    }
    /// Mine holds all that theirs does, and more.
    fn holds(self) -> bool {
        self.shared == self.theirs && self.mine > self.theirs
    }
    /// Each side has something of its own.
    fn overlap(self) -> bool {
        self.shared < self.mine && self.shared < self.theirs
    }
    /// Theirs is the fuller version of the same set: it has at least half of mine, and more.
    pub fn theirs_fuller(self) -> bool {
        self.shared * 2 >= self.mine && self.theirs > self.mine
    }
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: Vec<u8>,
    pub mtime_ns: i64,
    pub is_folder: bool,
    pub label: Option<Label>,
    /// Which Home it is in; the same number for one Home, 0 for none.
    pub home: u64,
    /// Some(true) when only something inside the folder is protected.
    pub protected: Option<bool>,
    pub in_kept: bool,
    /// It may be the kept copy. False under a leave-alone rule, in a folder that goes or that
    /// waits for a decision, on a removable drive and in a Safe Bin.
    pub can_keep: bool,
    /// It may be called extra.
    pub can_go: bool,
    pub inode: (i64, i64),
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub keep: Option<usize>,
    /// Copies that also stay, because they complete another set or are in a Home.
    pub both: Vec<usize>,
    /// True: nothing is settled, so every copy stays until a person decides.
    pub check: bool,
    pub rule: Rule,
    pub confidence: Confidence,
}

impl Decision {
    pub fn look(rule: Rule) -> Decision {
        Decision {
            keep: None,
            both: Vec::new(),
            check: true,
            rule,
            confidence: Confidence::Check,
        }
    }
}

// ---- Names ----

fn digits(text: &str, n: usize) -> bool {
    text.len() == n && text.bytes().all(|b| b.is_ascii_digit())
}

/// A folder name that carries a date, such as 2019-05-01, 01.05.2019 or 20190501.
fn has_date(name: &str) -> bool {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let year = |w: &str| digits(w, 4) && (w.starts_with("19") || w.starts_with("20"));
    let small = |w: &str| digits(w, 2) && w.parse::<u32>().is_ok_and(|n| (1..=31).contains(&n));
    words
        .iter()
        .any(|w| digits(w, 8) && (w.starts_with("19") || w.starts_with("20")))
        || words.windows(3).any(|w| {
            (year(w[0]) && small(w[1]) && small(w[2])) || (small(w[0]) && small(w[1]) && year(w[2]))
        })
}

/// "(1)", "(12)" and so on.
fn has_number_in_brackets(name: &str) -> bool {
    name.split('(').skip(1).any(|rest| {
        rest.split_once(')').is_some_and(|(inside, _)| {
            !inside.is_empty() && inside.len() <= 3 && inside.bytes().all(|b| b.is_ascii_digit())
        })
    })
}

fn lower(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_lowercase()
}

/// A name that a computer gave to a second copy, or that says it is one.
fn is_unclean(name: &str) -> bool {
    name.contains("copy of")
        || name.contains(" - copy")
        || has_number_in_brackets(name)
        || name
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "bak" | "old" | "copy") || w.starts_with("backup"))
}

/// A folder name that looks like a place things were dumped in.
pub fn is_dump_name(name: &[u8]) -> bool {
    let name = lower(name);
    let words = || name.split(|c: char| !c.is_alphanumeric());
    words().any(|w| {
        matches!(
            w,
            "bak" | "old" | "copy" | "copies" | "dump" | "downloads" | "recovered" | "temp" | "tmp"
        ) || w.starts_with("backup")
    }) || name.starts_with("new folder")
        || name.starts_with("untitled folder")
        || name.contains(" - copy")
        || has_number_in_brackets(&name)
        || has_date(&name)
}

fn parts(path: &[u8]) -> Vec<&[u8]> {
    path.split(|b| *b == b'/').collect()
}

/// Any folder on the way that looks like a dump; for a folder finding, the folder itself too,
/// apart from "(1)" and "- Copy" on it, which are the clean name rule's.
fn in_dump(c: &Candidate) -> bool {
    let parts = parts(&c.path);
    let (last, above) = parts.split_last().unwrap();
    above.iter().any(|n| is_dump_name(n))
        || (c.is_folder && is_dump_name(last) && !only_second_copy(last))
}

/// A folder name such as "Goa (1)" or "Goa - Copy", with nothing else against it.
fn only_second_copy(name: &[u8]) -> bool {
    let name = lower(name);
    if name.ends_with(" - copy") {
        return !is_dump_name(name.trim_end_matches(" - copy").as_bytes());
    }
    name.rsplit_once(" (").is_some_and(|(stem, rest)| {
        rest.strip_suffix(')')
            .is_some_and(|n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
            && !is_dump_name(stem.as_bytes())
    })
}

fn unclean(c: &Candidate) -> bool {
    is_unclean(&lower(parts(&c.path).last().unwrap()))
}

fn depth(c: &Candidate) -> usize {
    c.path.iter().filter(|b| **b == b'/').count()
}

/// Nearer than this, two times say nothing: some disks keep only every second one.
const TIME_STEP_NS: i64 = 2_000_000_000;

type Key<'c> = (bool, bool, usize, bool, i64, &'c [u8]);

/// Reading names takes time, so it is done once for each copy.
fn key(c: &Candidate) -> Key<'_> {
    (
        c.label == Some(Label::Old),
        in_dump(c),
        depth(c),
        unclean(c),
        c.mtime_ns,
        &c.path,
    )
}

fn keys(list: &[Candidate]) -> Vec<Key<'_>> {
    list.iter().map(key).collect()
}

/// Marked Old copies, or a backup by its names.
fn low(key: &Key) -> bool {
    key.0 || key.1
}

/// The best of some places by names, depth and time alone.
fn best(keys: &[Key], allowed: &[usize]) -> usize {
    *allowed
        .iter()
        .min_by_key(|i| keys[**i])
        .expect("at least one place")
}

pub fn best_among(list: &[Candidate], allowed: &[usize]) -> usize {
    best(&keys(list), allowed)
}

// ---- The decision ----

enum Verdict {
    Goes(Rule, Confidence),
    Both,
    Look(Rule),
}

/// Whether `j` can go when `b` stays, and by which rule. `pair` is from `b` to `j`.
fn judge(b: &Key, j: &Key, pair: Pair) -> Verdict {
    use Confidence::{Probably, Sure};
    if pair.theirs_fuller() {
        return Verdict::Look(Rule::Fuller);
    }
    if pair.holds() {
        return match (low(b), low(j)) {
            (true, false) => Verdict::Look(Rule::SetAgainstName),
            (false, true) => Verdict::Goes(Rule::Set, Sure),
            _ => Verdict::Goes(Rule::Set, Probably),
        };
    }
    if pair.overlap() && !low(j) {
        return Verdict::Both;
    }
    let exact = if pair.overlap() { Probably } else { Sure };
    if b.0 != j.0 {
        Verdict::Goes(Rule::Old, exact)
    } else if b.1 != j.1 {
        Verdict::Goes(Rule::Dump, exact)
    } else if pair.overlap() && pair.mine > pair.theirs {
        Verdict::Goes(Rule::Set, Probably)
    } else if b.2 != j.2 {
        Verdict::Goes(Rule::Depth, Probably)
    } else if b.3 != j.3 {
        let same_place = parts(b.5).split_last().unwrap().1 == parts(j.5).split_last().unwrap().1;
        Verdict::Goes(Rule::Clean, if same_place { exact } else { Probably })
    } else if j.4.saturating_sub(b.4) >= TIME_STEP_NS {
        Verdict::Goes(Rule::Time, Probably)
    } else {
        Verdict::Look(Rule::Tie)
    }
}

/// Decides one finding. `pair(i, j)` compares the folders of two copies.
pub fn decide(
    list: &[Candidate],
    pair: &mut dyn FnMut(usize, usize) -> Result<Pair>,
) -> Result<Decision> {
    let able: Vec<usize> = (0..list.len()).filter(|i| list[*i].can_keep).collect();
    if able.is_empty() {
        return Ok(Decision::look(Rule::Away));
    }
    let keys = keys(list);
    let protected: Vec<usize> = able
        .iter()
        .copied()
        .filter(|i| list[*i].protected.is_some())
        .collect();
    if !protected.is_empty() && protected.len() < list.len() {
        let b = best(&keys, &protected);
        let rule = if list[b].protected == Some(true) {
            Rule::HoldsProtected
        } else {
            Rule::Protected
        };
        return finish(list, &keys, b, Some((rule, Confidence::Sure)), pair);
    }
    let homes: Vec<usize> = able
        .iter()
        .copied()
        .filter(|i| list[*i].label == Some(Label::Home))
        .collect();
    if !homes.is_empty() {
        let b = best(&keys, &homes);
        let others = |i: &usize| list[*i].inode != list[b].inode;
        if homes.iter().any(others) {
            // Inside one Home a clean name beats "(1)" and "- Copy"; a Home against another
            // Home is never decided.
            let one_home = homes.iter().all(|i| list[*i].home == list[b].home);
            let clean = !keys[b].3 && homes.iter().filter(|i| others(i)).all(|i| keys[*i].3);
            if !one_home || !clean {
                return Ok(Decision::look(Rule::TwoHomes));
            }
        }
        for j in (0..list.len()).filter(|j| list[*j].can_go && *j != b) {
            if pair(b, j)?.theirs_fuller() {
                return Ok(Decision::look(Rule::HomeNotFuller));
            }
        }
        return finish(list, &keys, b, Some((Rule::Home, Confidence::Sure)), pair);
    }
    let in_kept: Vec<usize> = able.iter().copied().filter(|i| list[*i].in_kept).collect();
    if !in_kept.is_empty() && in_kept.len() < list.len() {
        let b = best(&keys, &in_kept);
        return finish(
            list,
            &keys,
            b,
            Some((Rule::Kept, Confidence::Probably)),
            pair,
        );
    }
    // A copy whose folder is only a part of another copy's folder is a stray.
    let mut whole: Vec<usize> = Vec::new();
    for i in &able {
        let mut stray = false;
        for j in able.iter().filter(|j| *j != i) {
            stray = stray || pair(*i, *j)?.turned().holds();
        }
        if !stray {
            whole.push(*i);
        }
    }
    if whole.is_empty() {
        whole = able;
    }
    let mut b = best(&keys, &whole);
    // Between two of a kind, the fuller one stays.
    for j in &whole {
        if low(&keys[*j]) == low(&keys[b]) && *j != b && pair(b, *j)?.theirs_fuller() {
            b = *j;
        }
    }
    finish(list, &keys, b, None, pair)
}

/// `given`: the rule is settled already, and only the sets are still looked at.
fn finish(
    list: &[Candidate],
    keys: &[Key],
    b: usize,
    given: Option<(Rule, Confidence)>,
    pair: &mut dyn FnMut(usize, usize) -> Result<Pair>,
) -> Result<Decision> {
    let mut both: Vec<usize> = Vec::new();
    let mut weakest: Option<(Rule, Confidence)> = None;
    let mut rest: Vec<usize> = (0..list.len())
        .filter(|j| *j != b && list[*j].can_go && list[*j].inode != list[b].inode)
        .collect();
    rest.sort_by_key(|j| keys[*j]);
    for j in rest {
        let c = &list[j];
        if c.label == Some(Label::Home) {
            let same_home = c.home == list[b].home && list[b].label == Some(Label::Home);
            if !(same_home && keys[j].3 && !keys[b].3) {
                both.push(j);
                continue;
            }
            if pair(b, j)?.theirs_fuller() {
                return Ok(Decision::look(Rule::Fuller));
            }
            let same_place = parts(keys[b].5).split_last().unwrap().1
                == parts(keys[j].5).split_last().unwrap().1;
            let sure = if same_place {
                Confidence::Sure
            } else {
                Confidence::Probably
            };
            if weakest.is_none_or(|(r, s)| sure < s || (sure == s && Rule::Clean as u8 > r as u8)) {
                weakest = Some((Rule::Clean, sure));
            }
            continue;
        }
        // It can go when it can go beside any one copy that stays; it is a set of its own only
        // when it is one beside all of them.
        let mut goes: Option<(Rule, Confidence)> = None;
        let mut look = None;
        for k in std::iter::once(b).chain(both.iter().copied().filter(|k| list[*k].can_keep)) {
            let verdict = match (given, judge(&keys[k], &keys[j], pair(k, j)?)) {
                (_, Verdict::Look(Rule::Fuller)) => Verdict::Look(Rule::Fuller),
                (Some((Rule::Home, sure)), _) => Verdict::Goes(Rule::Home, sure),
                (Some(_), Verdict::Both) => Verdict::Both,
                (Some((rule, sure)), _) => Verdict::Goes(rule, sure),
                (None, verdict) => verdict,
            };
            match verdict {
                Verdict::Look(rule) => look = look.or(Some(rule)),
                Verdict::Both => {}
                Verdict::Goes(rule, sure) => {
                    if goes.is_none_or(|(_, s)| sure > s) {
                        goes = Some((rule, sure));
                    }
                }
            }
        }
        match (goes, look) {
            (Some((rule, sure)), _) => {
                // Among equals, the rule that comes later says it best.
                if weakest.is_none_or(|(r, s)| sure < s || (sure == s && rule as u8 > r as u8)) {
                    weakest = Some((rule, sure));
                }
            }
            (None, Some(rule)) => return Ok(Decision::look(rule)),
            (None, None) => both.push(j),
        }
    }
    let (rule, confidence) = match (weakest, given) {
        (Some(w), _) => w,
        (None, _) if !both.is_empty() => (Rule::Both, Confidence::Probably),
        (None, Some(g)) => g,
        (None, None) => (Rule::Only, Confidence::Sure),
    };
    Ok(Decision {
        keep: Some(b),
        both,
        check: false,
        rule,
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(path: &str) -> Candidate {
        Candidate {
            path: path.into(),
            mtime_ns: 0,
            is_folder: false,
            label: None,
            home: 0,
            protected: None,
            in_kept: false,
            can_keep: true,
            can_go: true,
            inode: (
                1,
                blake3::hash(path.as_bytes()).as_bytes()[0] as i64 * 1000 + path.len() as i64,
            ),
        }
    }
    fn home(path: &str) -> Candidate {
        Candidate {
            label: Some(Label::Home),
            home: 1 + path.split('/').next().unwrap().len() as u64,
            ..c(path)
        }
    }
    fn old(path: &str) -> Candidate {
        Candidate {
            label: Some(Label::Old),
            ..c(path)
        }
    }
    fn at(path: &str, secs: i64) -> Candidate {
        Candidate {
            mtime_ns: secs * 1_000_000_000,
            ..c(path)
        }
    }

    /// Every pair of folders the same, but for the ones given as (i, j, mine, theirs, shared).
    fn run(list: &[Candidate], pairs: &[(usize, usize, usize, usize, usize)]) -> Decision {
        decide(list, &mut |i, j| {
            for (a, b, mine, theirs, shared) in pairs.iter().copied() {
                let p = Pair {
                    mine,
                    theirs,
                    shared,
                };
                if (a, b) == (i, j) {
                    return Ok(p);
                }
                if (a, b) == (j, i) {
                    return Ok(p.turned());
                }
            }
            Ok(Pair::SAME)
        })
        .unwrap()
    }
    fn goes(list: &[Candidate], d: &Decision) -> Vec<usize> {
        let keep = match d.keep {
            Some(k) if !d.check => k,
            _ => return Vec::new(),
        };
        (0..list.len())
            .filter(|i| {
                *i != keep
                    && !d.both.contains(i)
                    && list[*i].can_go
                    && list[*i].inode != list[keep].inode
            })
            .collect()
    }
    /// The rule, how sure, the kept copy and what goes.
    fn said(
        list: &[Candidate],
        pairs: &[(usize, usize, usize, usize, usize)],
    ) -> (Rule, Confidence, Option<usize>, Vec<usize>) {
        let d = run(list, pairs);
        (d.rule, d.confidence, d.keep, goes(list, &d))
    }
    use Confidence::{Check, Probably, Sure};

    #[test]
    fn dump_and_unclean_names() {
        for p in [
            "Backup 2019",
            "bak",
            "Old",
            "Old laptop",
            "2019-05-01",
            "Photos 20190501",
            "01-05-2019",
            "Backups",
            "New folder",
            "New folder (2)",
            "Desktop dump",
            "Downloads",
            "x (1)",
            "x - Copy",
        ] {
            assert!(is_dump_name(p.as_bytes()), "{p}");
        }
        for p in [
            "Gold",
            "older",
            "Film (1999)",
            "Photos 2019",
            "Copyright",
            "Template",
            "Temperature",
        ] {
            assert!(!is_dump_name(p.as_bytes()), "{p}");
        }
        for p in [
            "copy of a.txt",
            "a - copy.txt",
            "a (1).jpg",
            "a.bak",
            "a old.doc",
        ] {
            assert!(is_unclean(p), "{p}");
        }
        for p in ["img_20190501.jpg", "copyright.txt", "2019-05-01 bill.pdf"] {
            assert!(!is_unclean(p), "{p}");
        }
        assert!(only_second_copy(b"Goa (1)") && only_second_copy(b"Goa - Copy"));
        assert!(!only_second_copy(b"Old (1)") && !only_second_copy(b"Goa"));
    }

    #[test]
    fn protect_comes_before_everything() {
        let mut p = c("backup/deep/down/a (1)");
        p.protected = Some(false);
        p.can_go = false;
        let list = [home("Photos/a"), p, c("x/a")];
        let d = run(&list, &[]);
        assert_eq!(
            (d.keep, d.rule, d.confidence),
            (Some(1), Rule::Protected, Sure)
        );
        // A copy in a Home still stays; only the other one goes.
        assert_eq!(goes(&list, &d), [2]);
    }

    #[test]
    fn a_copy_under_a_leave_alone_rule_is_never_kept_for_another() {
        let mut leave = c("a");
        (leave.can_keep, leave.can_go) = (false, false);
        let list = [leave, c("x/y/z/a")];
        assert_eq!(said(&list, &[]), (Rule::Only, Sure, Some(1), vec![]));
    }

    #[test]
    fn home_wins_only_when_its_set_is_as_complete() {
        let list = [c("a"), home("Photos/2019/Goa/a (1)")];
        assert_eq!(said(&list, &[]), (Rule::Home, Sure, Some(1), vec![0]));
        // The Home holds more, or the other folder is mostly something else.
        assert_eq!(said(&list, &[(1, 0, 100, 80, 80)]).2, Some(1));
        assert_eq!(
            said(&list, &[(1, 0, 100, 300, 1)]),
            (Rule::Home, Sure, Some(1), vec![0])
        );
        // The other folder is the fuller one: nothing is decided.
        for pair in [
            (1, 0, 100, 110, 100),
            (1, 0, 100, 110, 60),
            (1, 0, 1, 300, 1),
        ] {
            assert_eq!(
                said(&list, &[pair]),
                (Rule::HomeNotFuller, Check, None, vec![]),
                "{pair:?}"
            );
        }
    }

    #[test]
    fn home_against_home_is_never_decided() {
        let list = [home("Photos/a"), home("Work/a"), c("backup/a")];
        assert_eq!(said(&list, &[]), (Rule::TwoHomes, Check, None, vec![]));
        // Clean names on both sides, or "(1)" on both: a person decides.
        let list = [home("Photos/a"), home("Photos/x/a")];
        assert_eq!(said(&list, &[]), (Rule::TwoHomes, Check, None, vec![]));
        let list = [home("Photos/a (2)"), home("Photos/a (1)")];
        assert_eq!(said(&list, &[]), (Rule::TwoHomes, Check, None, vec![]));
        // Another Home with a "(1)" is still another Home.
        let list = [home("Photos/a"), home("Work/a (1)")];
        assert_eq!(said(&list, &[]), (Rule::TwoHomes, Check, None, vec![]));
        // Two names of one physical file are not two copies.
        let mut twin = home("Work/a");
        twin.inode = list[0].inode;
        let list = [list[0].clone(), twin, c("backup/a")];
        assert_eq!(said(&list, &[]), (Rule::Home, Sure, Some(0), vec![2]));
    }

    #[test]
    fn inside_one_home_a_clean_name_beats_a_second_copy() {
        let list = [home("Photos/a (1)"), home("Photos/a"), c("backup/a")];
        assert_eq!(said(&list, &[]), (Rule::Clean, Sure, Some(1), vec![0, 2]));
        let list = [home("Photos/x/a - Copy"), home("Photos/a")];
        assert_eq!(said(&list, &[]), (Rule::Clean, Probably, Some(1), vec![0]));
        // Never the fuller folder.
        assert_eq!(said(&list, &[(1, 0, 3, 9, 3)]).0, Rule::HomeNotFuller);
        // A copy in another Home stays, as before.
        let list = [home("Photos/a (1)"), home("Photos/a"), home("Work/a")];
        assert_eq!(said(&list, &[]), (Rule::TwoHomes, Check, None, vec![]));
    }

    #[test]
    fn complete_set_beats_stray() {
        let list = [c("a"), c("Photos/2019/Goa/a")];
        assert_eq!(
            said(&list, &[(1, 0, 100, 1, 1)]),
            (Rule::Set, Probably, Some(1), vec![0])
        );
        let list = [c("Backup 2019/a"), c("Photos/2019/Goa/a")];
        assert_eq!(
            said(&list, &[(1, 0, 100, 1, 1)]),
            (Rule::Set, Sure, Some(1), vec![0])
        );
        // The complete set sits in a backup and the stray does not: a person looks.
        let list = [c("Downloads/a"), c("Tax/a")];
        assert_eq!(
            said(&list, &[(0, 1, 300, 1, 1)]),
            (Rule::SetAgainstName, Check, None, vec![])
        );
    }

    #[test]
    fn the_fuller_set_is_never_extra() {
        // By name the first would stay, but the backup holds more of the same set.
        let list = [c("Photos/a"), c("Backup/Photos/a")];
        assert_eq!(said(&list, &[(0, 1, 100, 120, 90)]).0, Rule::Fuller);
        // Between two backups the fuller one stays.
        let list = [c("Backup 1/a"), c("Backup 2/deeper/a")];
        assert_eq!(
            said(&list, &[(0, 1, 100, 120, 90)]),
            (Rule::Set, Probably, Some(1), vec![0])
        );
        // Not even a Protect mark makes it extra.
        let mut p = c("x/a");
        (p.protected, p.can_go) = (Some(false), false);
        assert_eq!(said(&[p, c("y/a")], &[(0, 1, 3, 9, 3)]).0, Rule::Fuller);
    }

    #[test]
    fn a_file_in_two_sets_stays_in_both() {
        let list = [c("Goa/a"), c("Best of 2019/a"), c("Backup/Goa/a")];
        let pairs = [(0, 1, 100, 30, 5), (1, 2, 30, 100, 5)];
        let d = run(&list, &pairs);
        assert_eq!(
            (d.keep, d.both.clone(), d.rule, d.confidence),
            (Some(1), vec![0], Rule::Dump, Sure)
        );
        assert_eq!(goes(&list, &d), [2]);
        let d = run(&list[..2], &pairs[..1]);
        assert_eq!((d.rule, d.confidence), (Rule::Both, Probably));
        // A dump that overlaps is not a set of its own.
        let list = [c("Goa/a"), c("Desktop dump/a")];
        assert_eq!(
            said(&list, &[(0, 1, 100, 300, 5)]),
            (Rule::Dump, Probably, Some(0), vec![1])
        );
    }

    #[test]
    fn names_depth_and_time_in_their_order() {
        assert_eq!(
            said(&[c("backup/a"), c("x/y/z/a")], &[]),
            (Rule::Dump, Sure, Some(1), vec![0])
        );
        assert_eq!(
            said(&[old("x/a"), c("backup/y/z/a")], &[]),
            (Rule::Old, Sure, Some(1), vec![0])
        );
        assert_eq!(
            said(&[at("x/y/a", 1), at("x/a", 900)], &[]),
            (Rule::Depth, Probably, Some(1), vec![0])
        );
        assert_eq!(
            said(&[at("x/a (1)", 1), at("x/a", 900)], &[]),
            (Rule::Clean, Sure, Some(1), vec![0])
        );
        assert_eq!(
            said(&[c("y/a - copy"), c("x/a")], &[]),
            (Rule::Clean, Probably, Some(1), vec![0])
        );
        assert_eq!(
            said(&[at("x/a", 500), at("y/a", 200)], &[]),
            (Rule::Time, Probably, Some(1), vec![0])
        );
        assert_eq!(
            said(&[at("x/a", 5), at("y/a", 4)], &[]),
            (Rule::Tie, Check, None, vec![])
        );
    }

    #[test]
    fn the_least_sure_pair_speaks_for_the_finding() {
        let list = [c("x/a"), c("backup/a"), c("x/y/a")];
        assert_eq!(
            said(&list, &[]),
            (Rule::Depth, Probably, Some(0), vec![1, 2])
        );
    }

    #[test]
    fn a_removable_drive_never_holds_the_kept_copy() {
        let mut usb = c("a");
        usb.can_keep = false;
        assert_eq!(said(&[usb.clone(), c("x/y/a")], &[]).2, Some(1));
        let mut other = c("usb2/a");
        other.can_keep = false;
        assert_eq!(said(&[usb, other], &[]), (Rule::Away, Check, None, vec![]));
    }

    #[test]
    fn folders() {
        let f = |p: &str| Candidate {
            is_folder: true,
            ..c(p)
        };
        assert_eq!(said(&[f("Backup 2019"), f("x/y")], &[]).0, Rule::Dump);
        assert_eq!(
            said(&[f("Goa (1)"), f("Goa")], &[]),
            (Rule::Clean, Sure, Some(1), vec![0])
        );
    }

    /// Whatever the copies are: the kept one may be kept, no Home and no fuller set goes, and
    /// something always stays.
    #[test]
    fn random_findings_keep_the_promises() {
        let mut dice = blake3::Hasher::new().update(b"dice").finalize_xof();
        let mut roll = |n: usize| {
            let mut b = [0u8; 1];
            dice.fill(&mut b);
            b[0] as usize % n
        };
        let mut went = 0;
        for _ in 0..20_000 {
            let n = 2 + roll(3);
            let list: Vec<Candidate> = (0..n)
                .map(|i| {
                    let top = ["", "backup/", "Photos/", "x/y/", "old/z/"][roll(5)];
                    let end = ["a", "a (1)", "a - Copy"][roll(3)];
                    let mut k = at(&format!("{top}{i}/{end}"), roll(3) as i64 * 10);
                    k.label = [None, None, Some(Label::Home), Some(Label::Old)][roll(4)];
                    k.home = if k.label == Some(Label::Home) {
                        1 + roll(2) as u64
                    } else {
                        0
                    };
                    k.protected = [None, None, None, Some(false)][roll(4)];
                    k.in_kept = roll(5) == 0;
                    k.can_keep = roll(5) != 0;
                    k.can_go = k.protected.is_none() && !k.in_kept && roll(6) != 0;
                    k.inode = (1, if roll(8) == 0 { 0 } else { i as i64 + 1 });
                    k
                })
                .collect();
            let mut pairs = Vec::new();
            for i in 0..n {
                for j in 0..i {
                    let shared = 1 + roll(4);
                    pairs.push((
                        i,
                        j,
                        shared + roll(3) * roll(5),
                        shared + roll(3) * roll(5),
                        shared,
                    ));
                }
            }
            let d = run(&list, &pairs);
            let gone = goes(&list, &d);
            went += gone.len();
            assert!(gone.is_empty() || list[d.keep.unwrap()].can_keep);
            for j in gone {
                let b = d.keep.unwrap();
                assert!(list[j].can_go);
                // A Home copy goes only for a clean name in the same Home.
                if list[j].label == Some(Label::Home) {
                    assert!(list[j].home == list[b].home && keys(&list)[j].3 && !keys(&list)[b].3);
                }
                let fuller = |k: usize| {
                    pairs.iter().any(|(a, z, mine, theirs, shared)| {
                        let (mine, theirs, shared) = (*mine, *theirs, *shared);
                        let p = Pair {
                            mine,
                            theirs,
                            shared,
                        };
                        ((*a, *z) == (k, j) && p.theirs_fuller())
                            || ((*a, *z) == (j, k) && p.turned().theirs_fuller())
                    })
                };
                assert!(!fuller(d.keep.unwrap()) || d.both.iter().any(|k| !fuller(*k)));
            }
        }
        assert!(went > 1000, "{went}");
    }
}
