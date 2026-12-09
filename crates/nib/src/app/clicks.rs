//! Double clicks on the rows of a list. Everywhere in nib a double click on a row does what
//! Enter does on it: the first click is the arrow keys (it picks the row), the second is Enter.
//! One exception: on a file in the file tree the second click keeps the file open but leaves the
//! keyboard in the tree, so the arrow keys go on browsing.

use std::time::{Duration, Instant};

/// Two clicks on one row within this are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// The last click on a list, keyed by what was clicked (a row index, a path).
#[derive(Debug, Default)]
pub(super) struct Clicks<K> {
    last: Option<(K, Instant)>,
}

impl<K: PartialEq> Clicks<K> {
    /// A click on `key`: true when it is the second of a double click. A third click starts over
    /// rather than counting as another double click.
    pub fn press(&mut self, key: K) -> bool {
        let double = self.last.take().is_some_and(|(k, when)| k == key && when.elapsed() < DOUBLE_CLICK);
        if !double {
            self.last = Some((key, Instant::now()));
        }
        double
    }
}

#[cfg(test)]
mod tests {
    use super::Clicks;

    #[test]
    fn second_click_on_the_same_row_is_a_double_click() {
        let mut c = Clicks::default();
        assert!(!c.press(1));
        assert!(c.press(1), "the second click on row 1 is a double click");
        assert!(!c.press(1), "a third starts over");
        assert!(!c.press(2), "another row is a click of its own");
        assert!(!c.press(1));
    }
}
