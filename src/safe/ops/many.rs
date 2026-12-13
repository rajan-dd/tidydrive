//! Rename many (file 17 section 7, "T4 and T1b"): things of one folder, each with its new name,
//! as ONE action. Checked whole before the first rename (every new name usable, no two the same,
//! none taken in any capitals by a thing that is not renamed); done in an order that never needs
//! a name still taken, so a chain (1 to 2, 2 to 3) works and no temporary name is ever made; a
//! ring (a to b, b to a) would need one, so it is refused in plain words. One History line, one
//! Undo. A rename that fails part-way stops there: what was done is written down and can be
//! undone, as a 3a move (`instant.rs`, `lines::part_way`).

use crate::db::{self, name_key};
use crate::places;
use crate::safe::Refusal;
use std::collections::{HashMap, HashSet, VecDeque};

/// The words of a ring of names: TidyDrive uses no temporary names, so it cannot do it.
fn ring_words(names: &[Vec<u8>]) -> String {
    let shown: Vec<String> = names
        .iter()
        .map(|n| format!("'{}'", db::lossy(n)))
        .collect();
    format!(
        "These new names go round in a ring ({}): it would need a name for a while, and TidyDrive uses no temporary names. Rename one of them on its own first. Nothing was changed.",
        shown.join(" → ")
    )
}

/// What the whole check says: the order to rename in (indexes into the lists), or the plain
/// words of a ring (a Plan shows them as its problem; a run refuses with them).
pub(super) enum Order {
    Go(Vec<usize>),
    Ring(String),
}

/// Checks the renames of one folder whole: `there` is every name in the folder now, `olds` the
/// names of the things renamed and `news` their new names (same order). Refuses, before
/// anything is done, two things given one new name (in any capitals), a new name taken by a
/// thing that is not renamed (in any capitals, ruling N2), and a thing given its own name. Then
/// the order: a thing whose new name is still the name of another thing in the list goes after
/// it; a ring has no such order.
pub(super) fn check(
    there: &[Vec<u8>],
    olds: &[Vec<u8>],
    news: &[Vec<u8>],
) -> Result<Order, Refusal> {
    let n = olds.len();
    // By name in any capitals, so the whole check reads each list once (no n times n).
    let mut new_keys: HashMap<String, usize> = HashMap::with_capacity(n);
    for i in 0..n {
        if news[i] == olds[i] {
            return Err(Refusal::new(format!(
                "'{}' keeps its name: leave it out. Nothing was changed.",
                db::lossy(&olds[i])
            )));
        }
        if let Some(&j) = new_keys.get(&name_key(&news[i])) {
            return Err(Refusal::new(format!(
                "'{}' and '{}' would get the same new name '{}'. Nothing was changed.",
                db::lossy(&olds[j]),
                db::lossy(&olds[i]),
                db::lossy(&news[i])
            )));
        }
        new_keys.insert(name_key(&news[i]), i);
    }
    // The names that stay: a new name may not take one of them.
    let renamed: HashSet<&[u8]> = olds.iter().map(Vec::as_slice).collect();
    let mut staying: HashMap<String, &[u8]> = HashMap::new();
    for t in there.iter().filter(|t| !renamed.contains(t.as_slice())) {
        staying.insert(name_key(t), t);
    }
    for new in news {
        if let Some(there) = staying.get(&name_key(new)) {
            let r = places::taken_name(&[there.to_vec()], new, None)
                .err()
                .unwrap_or_else(|| {
                    Refusal::new(format!("'{}' is there already.", db::lossy(there)))
                });
            return Err(Refusal::new(format!("{} Nothing was changed.", r.text)));
        }
    }
    // After whom each one goes: the things whose name (in any capitals) it takes.
    let mut old_keys: HashMap<String, Vec<usize>> = HashMap::with_capacity(n);
    for (j, old) in olds.iter().enumerate() {
        old_keys.entry(name_key(old)).or_default().push(j);
    }
    let after: Vec<Vec<usize>> = (0..n)
        .map(|i| {
            old_keys
                .get(&name_key(&news[i]))
                .map(|js| js.iter().copied().filter(|&j| j != i).collect())
                .unwrap_or_default()
        })
        .collect();
    // Kahn's order: one goes as soon as every thing whose name it takes has gone.
    let mut waits: Vec<usize> = after.iter().map(Vec::len).collect();
    let mut freed_by: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, js) in after.iter().enumerate() {
        for &j in js {
            freed_by[j].push(i);
        }
    }
    let mut ready: VecDeque<usize> = (0..n).filter(|&i| waits[i] == 0).collect();
    let mut done = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while let Some(i) = ready.pop_front() {
        done[i] = true;
        order.push(i);
        for &k in &freed_by[i] {
            waits[k] -= 1;
            if waits[k] == 0 {
                ready.push_back(k);
            }
        }
    }
    if order.len() < n {
        // Every one left waits for another. Walking from one of them along what it waits for
        // comes into a ring within n steps; then one round of it names the ring.
        let next = |at: usize| after[at].iter().copied().find(|&j| !done[j]);
        let mut at = (0..n).find(|&i| !done[i]).unwrap_or(0);
        for _ in 0..n {
            match next(at) {
                Some(j) => at = j,
                None => break,
            }
        }
        let start = at;
        let mut ring = vec![olds[start].clone()];
        for _ in 0..n {
            let Some(j) = next(at) else { break };
            ring.push(olds[j].clone());
            if j == start {
                break;
            }
            at = j;
        }
        return Ok(Order::Ring(ring_words(&ring)));
    }
    Ok(Order::Go(order))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(names: &[&str]) -> Vec<Vec<u8>> {
        names.iter().map(|n| n.as_bytes().to_vec()).collect()
    }

    #[test]
    fn a_chain_goes_from_its_free_end() {
        let there = v(&["1.jpg", "2.jpg", "x.jpg"]);
        let Ok(Order::Go(order)) = check(&there, &v(&["1.jpg", "2.jpg"]), &v(&["2.jpg", "3.jpg"]))
        else {
            panic!("a chain has an order");
        };
        assert_eq!(order, [1, 0], "2 to 3 first, then 1 to 2");
    }

    #[test]
    fn a_ring_is_named_in_words() {
        let there = v(&["a.jpg", "b.jpg"]);
        let Ok(Order::Ring(words)) =
            check(&there, &v(&["a.jpg", "b.jpg"]), &v(&["b.jpg", "a.jpg"]))
        else {
            panic!("a ring has no order");
        };
        assert!(words.contains("'a.jpg' → 'b.jpg' → 'a.jpg'"), "{words}");
    }

    #[test]
    fn a_name_taken_by_a_thing_that_stays_is_refused_in_any_capitals() {
        let there = v(&["a.jpg", "C.JPG"]);
        let e = check(&there, &v(&["a.jpg"]), &v(&["c.jpg"])).err().unwrap();
        assert!(e.text.contains("is there already"), "{}", e.text);
    }

    #[test]
    fn capitals_only_is_a_rename_of_its_own_name() {
        let there = v(&["a.jpg"]);
        assert!(matches!(
            check(&there, &v(&["a.jpg"]), &v(&["A.jpg"])),
            Ok(Order::Go(_))
        ));
    }
}
