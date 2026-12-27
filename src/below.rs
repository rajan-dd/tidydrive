//! The folders a walk still has to look at, without holding each of them open.

use std::rc::Rc;

/// What a walk down a tree has still to look at. Only the folders on the way down are kept
/// open, never the ones that wait their turn: a folder with thousands of folders in it takes
/// one open file, not thousands (a program may have 1,024 open). Each waiting folder is opened
/// from its open parent when its turn comes, one name, so no path is walked again and no link
/// is followed. A parent is let go with its last folder: a chain of single folders of any depth
/// keeps two open.
pub struct Below<D, T> {
    levels: Vec<(Rc<D>, Vec<T>)>,
}

impl<D, T> Default for Below<D, T> {
    fn default() -> Self {
        Below { levels: Vec::new() }
    }
}

impl<D, T> Below<D, T> {
    /// The folders inside `dir`, in the order they are to be looked at. They come before all
    /// that waits already: a walk goes down first.
    pub fn add(&mut self, dir: D, mut inside: Vec<T>) {
        if !inside.is_empty() {
            inside.reverse();
            self.levels.push((Rc::new(dir), inside));
        }
    }

    /// The next one, with its open parent to open it from.
    pub fn pop(&mut self) -> Option<(Rc<D>, T)> {
        let (dir, inside) = self.levels.last_mut()?;
        let (dir, next) = (dir.clone(), inside.pop()?);
        if inside.is_empty() {
            self.levels.pop();
        }
        Some((dir, next))
    }

    /// All that was not looked at.
    pub fn rest(self) -> impl Iterator<Item = T> {
        self.levels.into_iter().flat_map(|(_, inside)| inside)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// First by name first, and down before along; a parent goes with its last folder.
    #[test]
    fn a_walk_goes_down_first_and_lets_a_parent_go_with_its_last_folder() {
        let (top, kids) = (Rc::new(()), Rc::new(()));
        let mut below = Below::default();
        below.add(top.clone(), vec!["Kids", "Photos", "Work"]);
        assert_eq!(below.pop().unwrap().1, "Kids");
        below.add(kids.clone(), vec!["Kids/Asha", "Kids/Ravi"]);
        assert_eq!(below.pop().unwrap().1, "Kids/Asha");
        assert_eq!(Rc::strong_count(&kids), 2);
        assert_eq!(below.pop().unwrap().1, "Kids/Ravi");
        assert_eq!(Rc::strong_count(&kids), 1, "still held after its last one");
        assert_eq!(below.pop().unwrap().1, "Photos");
        assert_eq!(Rc::strong_count(&top), 2);
        assert_eq!(below.rest().collect::<Vec<_>>(), ["Work"]);
        assert_eq!(Rc::strong_count(&top), 1);
    }

    #[test]
    fn a_folder_with_nothing_below_is_not_kept() {
        let mut below: Below<(), &str> = Below::default();
        below.add((), Vec::new());
        assert!(below.pop().is_none());
    }
}
