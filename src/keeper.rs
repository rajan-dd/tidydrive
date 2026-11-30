//! Which copy we suggest keeping: not one that looks like a copy, then the shortest path,
//! then the oldest, then the first by name.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub path: Vec<u8>,
    pub mtime_ns: i64,
    pub is_folder: bool,
}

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

fn name_looks_like_copy(name: &[u8], is_folder: bool) -> bool {
    let name = String::from_utf8_lossy(name).to_lowercase();
    if name.contains("copy of") || name.contains(" - copy") || has_number_in_brackets(&name) {
        return true;
    }
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    if words.any(|w| w == "bak" || w == "old" || w.starts_with("backup")) {
        return true;
    }
    // Photo names carry dates too, so only a folder's date counts.
    is_folder && has_date(&name)
}

pub fn looks_like_copy(path: &[u8], is_folder: bool) -> bool {
    let names: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
    let last = names.len() - 1;
    names
        .iter()
        .enumerate()
        .any(|(i, name)| name_looks_like_copy(name, is_folder || i < last))
}

/// The places in the list, best copy to keep first.
fn rank(list: &[Candidate]) -> Vec<usize> {
    let mut places: Vec<usize> = (0..list.len()).collect();
    places.sort_by_cached_key(|i| sort_key(&list[*i]));
    places
}

fn sort_key(c: &Candidate) -> (bool, usize, i64, Vec<u8>) {
    (
        looks_like_copy(&c.path, c.is_folder),
        c.path.iter().filter(|b| **b == b'/').count(),
        c.mtime_ns,
        c.path.clone(),
    )
}

/// The place of the keeper in the list, and why, in plain words.
pub fn choose(list: &[Candidate]) -> (usize, &'static str) {
    choose_among(list, &(0..list.len()).collect::<Vec<_>>())
}

/// The same, with only some places allowed. `allowed` must not be empty.
pub fn choose_among(list: &[Candidate], allowed: &[usize]) -> (usize, &'static str) {
    let order: Vec<usize> = rank(list)
        .into_iter()
        .filter(|i| allowed.contains(i))
        .collect();
    let best = order[0];
    let reason = match order.get(1) {
        None => "It is the only copy that stays where it is.",
        Some(second) => {
            let (a, b) = (sort_key(&list[best]), sort_key(&list[*second]));
            if a.0 != b.0 {
                "The others look like copies or backups by their names."
            } else if a.1 != b.1 {
                "It has the shortest path."
            } else if a.2 != b.2 {
                "It is the oldest."
            } else {
                "It comes first by name; nothing else sets the copies apart."
            }
        }
    };
    (best, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(path: &str, mtime_ns: i64) -> Candidate {
        Candidate {
            path: path.into(),
            mtime_ns,
            is_folder: false,
        }
    }

    #[test]
    fn copy_looks() {
        for p in [
            "Copy of a.txt",
            "a - Copy.txt",
            "a (1).jpg",
            "Backup 2019/a",
            "x/bak/a",
            "Old/a",
            "2019-05-01/a",
            "Photos 20190501/a",
            "01-05-2019/a",
            "a.bak",
            "Backups/a",
        ] {
            assert!(looks_like_copy(p.as_bytes(), false), "{p}");
        }
        for p in [
            "Gold/a",
            "Photos/IMG_20190501.jpg",
            "older/a",
            "Folder/2019-05-01 bill.pdf",
            "Film (1999)/a",
            "Photos 2019/a",
            "Copyright/a",
        ] {
            assert!(!looks_like_copy(p.as_bytes(), false), "{p}");
        }
        assert!(looks_like_copy(b"2019-05-01", true));
    }

    #[test]
    fn order_of_rules() {
        assert_eq!(choose(&[c("backup/a", 1), c("x/y/z/a", 9)]).0, 1);
        assert_eq!(
            choose(&[c("x/y/a", 1), c("x/a", 9)]),
            (1, "It has the shortest path.")
        );
        assert_eq!(
            choose(&[c("x/a", 5), c("y/a", 2)]),
            (1, "It is the oldest.")
        );
        assert_eq!(choose(&[c("y/a", 2), c("x/a", 2)]).0, 1);
    }
}
