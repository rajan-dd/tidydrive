//! A folder that could not be saved held more than the one name TidyDrive had just given: a file
//! another program put there shortly before was in the same failed save, and the kernel tells
//! the error once. So the files that came into the folder, or were changed there, since its last
//! save that is known to be good are written down with it, as files that may not be saved.
//!
//! What is known to be good: a name TidyDrive gave in this folder and saw saved, since the
//! program started; else what was there before the machine started. By the change time, which a
//! new name sets. Folders are not written down, as that would close them to the person.
//!
//! To look at every file of a folder of 20,000 takes a third of a second, and a disk that fails
//! can fail for each of 20,000 copies. So a big folder of the Archive is looked at whole only now
//! and then (`WHOLE_AGAIN`), and between two such looks by its list of names: only a name that was
//! not in the list before, or has another inode number, is looked at. What that cannot see (a file
//! that went and came back, or a new one with the number of the old one) the next whole look finds
//! by its change time. That look is owed, and comes at the latest with the worker's regular look,
//! and before anything goes because of a kept copy (`owed`).

use super::disk::{Folder, Kind, Stat};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Of one folder: what has a change time before the first is on the disk, or written down
/// already; and the file named last, which is on the disk too.
type Good = (i64, (i64, i64));

/// By the folder's device and inode. A number that another folder has now only says less than
/// could be known.
static GOOD: Mutex<Option<HashMap<(i64, i64), Good>>> = Mutex::new(None);

/// Forgotten and begun again above this many folders.
const MANY: usize = 20_000;

/// A folder with fewer names than this is looked at whole each time.
const BIG: usize = 1_000;

/// A big folder is looked at whole again after this long at the soonest, and after so many times
/// the time the last such look took.
const WHOLE_AGAIN: (Duration, u32) = (Duration::from_secs(2), 20);

/// The lists of at most so many big folders are kept.
const LISTS: usize = 8;

/// A big folder of the Archive, as its last look saw it.
struct Big {
    is: (i64, i64),
    names: HashSet<u64>,
    whole_at: Instant,
    took: Duration,
    owed: Option<Owed>,
}

/// A whole look at a folder that only its list of names was looked at since.
struct Owed {
    /// The data folder of the index, the folder's path, and the folder itself.
    data: PathBuf,
    path: Vec<u8>,
    dir: Folder,
    /// What was known to be good at the first of these looks, and the time of the last one.
    since: Good,
    until: i64,
}

static LISTED: Mutex<Vec<Big>> = Mutex::new(Vec::new());

fn listed() -> MutexGuard<'static, Vec<Big>> {
    LISTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// A name with the number the folder has for it.
fn entry(name: &[u8], number: u64) -> u64 {
    let mut h = DefaultHasher::new();
    (name, number).hash(&mut h);
    h.finish()
}

fn good<T>(with: impl FnOnce(&mut HashMap<(i64, i64), Good>) -> T) -> T {
    let mut all = GOOD.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(HashMap::new);
    if all.len() > MANY {
        all.clear();
    }
    with(all)
}

/// The thing `st` got its name in `dir`, and the folder was saved after that.
pub(super) fn saved(dir: &Folder, st: &Stat) {
    if let Ok(d) = dir.stat_self() {
        good(|all| {
            let one = all.entry((d.dev, d.ino)).or_insert((i64::MIN, (0, 0)));
            if st.ctime_ns >= one.0 {
                *one = (st.ctime_ns, (st.dev, st.ino));
            }
        });
    }
}

fn now_ns() -> i64 {
    chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
}

/// What a look found: the files, each with its name.
type Files = Vec<(Vec<u8>, Stat)>;

/// Those of `names` that are files with a change time from `since` on.
fn files_since(dir: &Folder, names: impl Iterator<Item = Vec<u8>>, (since, last): Good) -> Files {
    names
        .filter(|n| !n.starts_with(crate::scan::walk::PART_FILE))
        .filter_map(|n| dir.stat(&n).ok().map(|st| (n, st)))
        .filter(|(_, st)| st.kind == Kind::File && st.ctime_ns >= since && (st.dev, st.ino) != last)
        .collect()
}

/// The files of `dir`, a save of which just failed, that may have been in that save. `up`: the
/// seconds since the machine started, when they can be read. `at`: for a folder of the Archive,
/// the data folder of the index and the folder's path; else it is looked at whole each time (a
/// folder of a drive that is held open would keep the drive from being ejected).
pub(super) fn in_doubt(dir: &Folder, up: Option<i64>, at: Option<(&Path, &[u8])>) -> Files {
    let Ok(d) = dir.stat_self() else {
        return Vec::new();
    };
    let is = (d.dev, d.ino);
    let looked = now_ns();
    // A little before the start: the clock of the change times is a coarse one.
    let start = up.map_or(i64::MIN, |up| {
        looked.saturating_sub((up + 2).saturating_mul(1_000_000_000))
    });
    let known = good(|all| all.get(&is).copied()).unwrap_or((start, (0, 0)));
    let began = Instant::now();
    let Ok(names) = dir.names_and_numbers() else {
        return Vec::new();
    };
    let at = at.filter(|_| names.len() >= BIG && !dir.times_untrusted().unwrap_or(true));
    let Some((data, path)) = at else {
        let found = files_since(dir, names.into_iter().map(|(n, _)| n), known);
        // The next failure of this folder has these already.
        let upto = looked.saturating_sub(1_000_000_000).max(known.0);
        good(|all| all.insert(is, (upto, known.1)));
        return found;
    };
    let mut all = listed();
    let now: HashSet<u64> = names.iter().map(|(n, number)| entry(n, *number)).collect();
    if let Some(big) = all.iter_mut().find(|b| b.is == is)
        && big.whole_at.elapsed() < WHOLE_AGAIN.0.max(big.took * WHOLE_AGAIN.1)
        && let Ok(open) = dir.open_self()
    {
        let new = (names.into_iter())
            .filter(|(n, number)| !big.names.contains(&entry(n, *number)))
            .map(|(n, _)| n);
        let found = files_since(dir, new, known);
        big.names = now;
        let owed = big.owed.get_or_insert_with(|| Owed {
            data: data.to_path_buf(),
            path: path.to_vec(),
            dir: open,
            since: known,
            until: looked,
        });
        owed.until = looked;
        return found;
    }
    let i = all.iter().position(|b| b.is == is);
    let owed = i.and_then(|i| all.remove(i).owed);
    // What was good at the first look by names only, not a good save that came after it.
    let since = owed.map_or(known, |o| if o.since.0 < known.0 { o.since } else { known });
    let found = files_since(dir, names.into_iter().map(|(n, _)| n), since);
    let upto = looked.saturating_sub(1_000_000_000).max(known.0);
    good(|all| all.insert(is, (upto, known.1)));
    if all.len() >= LISTS
        && let Some(i) = all.iter().position(|b| b.owed.is_none())
    {
        all.remove(i);
    }
    // One whose look is owed is never forgotten: then this one is looked at whole next time.
    if all.len() < LISTS {
        all.push(Big {
            is,
            names: now,
            whole_at: began,
            took: began.elapsed(),
            owed: None,
        });
    }
    found
}

/// The whole looks that are owed, made now: the data folder of the index, the folder and its path,
/// and the files that may not be saved.
pub(super) fn owed() -> Vec<(PathBuf, Folder, Vec<u8>, Files)> {
    let mut all = listed();
    let owed = all.iter_mut().filter(|b| b.owed.is_some());
    owed.filter_map(|b| {
        // A folder whose names cannot be read now is looked at the next time.
        let names = b.owed.as_ref()?.dir.names().ok()?;
        let o = b.owed.take()?;
        let mut files = files_since(&o.dir, names.into_iter(), o.since);
        // What came later was in none of the saves that failed. (The clock of the change times is
        // a coarse one.)
        files.retain(|(_, st)| st.ctime_ns <= o.until.saturating_add(1_000_000_000));
        Some((o.data, o.dir, o.path, files))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(files: Files) -> Vec<String> {
        let mut all: Vec<String> = (files.iter())
            .map(|(n, _)| String::from_utf8_lossy(n).into_owned())
            .collect();
        all.sort();
        all
    }

    /// Between two whole looks at a big folder nothing that came into it is missed: a new name and
    /// another file at an old one are found at once, and what the list of names cannot show is
    /// found by the whole look that is owed. A good save in between takes nothing away from it.
    #[test]
    fn a_big_folder_is_looked_at_whole_only_now_and_then_and_no_file_is_missed() {
        let tmp = tempfile::tempdir().unwrap();
        let put = |n: &str| std::fs::write(tmp.path().join(n), n).unwrap();
        for n in 0..BIG + 10 {
            put(&format!("{n}.jpg"));
        }
        let dir = Folder::open_path(tmp.path()).unwrap();
        let look = || names(in_doubt(&dir, None, Some((Path::new("/data"), b"Big"))));
        // What changed in the second before a whole look is found by the next one too.
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(look().len(), BIG + 10, "the first look is whole");
        assert_eq!(look(), Vec::<String>::new());
        put("new.jpg");
        assert_eq!(look(), ["new.jpg"]);
        assert_eq!(look(), Vec::<String>::new(), "it is written down already");
        put("other");
        let to = |n: &str| tmp.path().join(n);
        std::fs::rename(to("other"), to("5.jpg")).unwrap();
        assert_eq!(look(), ["5.jpg"]);
        // Gone and back, with its own number.
        std::fs::rename(to("7.jpg"), to("away")).unwrap();
        std::fs::rename(to("away"), to("7.jpg")).unwrap();
        assert_eq!(look(), Vec::<String>::new());
        put("ours.jpg");
        saved(&dir, &dir.stat(b"ours.jpg").unwrap());
        let mut found = owed();
        assert_eq!(found.len(), 1);
        let (data, _, path, files) = found.remove(0);
        assert_eq!((data, path), ("/data".into(), b"Big".to_vec()));
        let found = names(files);
        assert!(found.contains(&"7.jpg".to_string()));
        assert!(!found.contains(&"8.jpg".to_string()));
        assert!(owed().is_empty(), "it is made once");
    }
}
