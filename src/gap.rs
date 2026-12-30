//! Where the keyboard goes on after a delete. Nothing is selected then, so a
//! second Delete can't take an item nobody picked, but the arrow keys continue
//! from the spot where the deleted items were.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Gap {
    /// The nearest items that stay, above and below the first deleted one.
    before: Option<PathBuf>,
    after: Option<PathBuf>,
}

impl Gap {
    /// The gap that opens in `items` (in display order) when those `gone` says
    /// yes to are deleted. None when it holds none of them.
    pub fn around<'a>(items: impl Iterator<Item = &'a Path>, gone: impl Fn(&Path) -> bool) -> Option<Gap> {
        let (mut before, mut open) = (None, false);
        for p in items {
            if gone(p) {
                open = true;
            } else if open {
                return Some(Gap { before, after: Some(p.to_path_buf()) });
            } else {
                before = Some(p.to_path_buf());
            }
        }
        open.then_some(Gap { before, after: None })
    }

    /// Nothing is selected any more, but `item` is still there: one step in
    /// either direction goes back to it.
    pub fn at(item: PathBuf) -> Gap {
        Gap { before: Some(item.clone()), after: Some(item) }
    }

    /// The place in the list of the item that follows the gap (the length of
    /// the list when it is at the end). `find` gives an item's place.
    pub fn pos(&self, find: impl Fn(&Path) -> Option<usize>) -> Option<usize> {
        let after = self.after.as_deref().and_then(&find);
        after.or_else(|| Some(self.before.as_deref().and_then(&find)? + 1))
    }

    /// Where a move by `step` lands in a list of `len` items. One step goes to
    /// the item right below or above; the deleted ones may still be listed.
    /// None when both neighbors are gone too, or for Home and End.
    pub fn step(&self, step: isize, len: usize, find: impl Fn(&Path) -> Option<usize>) -> Option<usize> {
        if len == 0 || step == isize::MIN || step == isize::MAX {
            return None;
        }
        let near = if step < 0 { &self.before } else { &self.after };
        let to = match near.as_deref().and_then(&find) {
            Some(k) if step.abs() == 1 => k as isize,
            _ => self.pos(&find)? as isize + step,
        };
        Some(to.clamp(0, len as isize - 1) as usize)
    }

    /// The item to keep in view: the one below, or else the one above.
    pub fn neighbor(&self) -> Option<&Path> {
        self.after.as_deref().or(self.before.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at<'a>(list: &'a [&'a str]) -> impl Fn(&Path) -> Option<usize> + 'a {
        |p| list.iter().position(|x| Path::new(x) == p)
    }

    fn gap(list: &[&str], gone: &[&str]) -> Option<Gap> {
        Gap::around(list.iter().map(Path::new), |p| gone.iter().any(|g| Path::new(g) == p))
    }

    #[test]
    fn arrows_go_on_from_where_the_deleted_item_was() {
        let list = ["a", "b", "c", "d", "e"];
        let g = gap(&list, &["b", "c"]).unwrap();
        // The same item, whether the deleted ones are still listed or not.
        for now in [&list[..], &["a", "d", "e"]] {
            let go = |s| g.step(s, now.len(), at(now)).map(|k| now[k]);
            assert_eq!((go(1), go(-1)), (Some("d"), Some("a")));
            assert_eq!((go(9), go(-9)), (Some("e"), Some("a")));
            assert_eq!((go(isize::MIN), go(isize::MAX)), (None, None));
        }
        assert_eq!(g.neighbor(), Some(Path::new("d")));
    }

    #[test]
    fn gaps_at_the_ends() {
        let list = ["a", "b", "c"];
        let now = ["a", "b"];
        let g = gap(&list, &["c"]).unwrap();
        assert_eq!((g.step(1, 2, at(&now)), g.step(-1, 2, at(&now))), (Some(1), Some(1)));
        assert_eq!(g.pos(at(&now)), Some(2));
        let now = ["b", "c"];
        let g = gap(&list, &["a"]).unwrap();
        assert_eq!((g.step(1, 2, at(&now)), g.step(-1, 2, at(&now))), (Some(0), Some(0)));
        // Everything deleted, nothing deleted.
        let g = gap(&list, &list).unwrap();
        assert_eq!((g.step(1, 0, at(&[])), g.step(1, 1, at(&["new"]))), (None, None));
        assert_eq!(gap(&list, &["x"]), None);
    }

    #[test]
    fn whole_rows_of_tiles_keep_the_column() {
        // Three to a row; the gap is where "e" was, now taken by "f".
        let now = ["a", "b", "c", "d", "f", "g", "h", "i"];
        let g = gap(&["a", "b", "c", "d", "e", "f", "g", "h", "i"], &["e"]).unwrap();
        assert_eq!(g.step(3, now.len(), at(&now)), Some(7));
        assert_eq!(g.step(-3, now.len(), at(&now)), Some(1));
    }
}
