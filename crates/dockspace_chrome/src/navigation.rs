use crate::nonnegative_finite;

/// Popup navigation independent of toolkit events. Odd generations are open,
/// even generations are closed. Reopening always invalidates the previous identity.
#[derive(Clone, Debug, PartialEq)]
pub struct PopupNavigation<Key> {
    popup_id: u64,
    scroll_offset: f64,
    highlighted: Option<Key>,
    just_opened: bool,
}

impl<Key> Default for PopupNavigation<Key> {
    fn default() -> Self {
        Self {
            popup_id: 0,
            scroll_offset: 0.0,
            highlighted: None,
            just_opened: false,
        }
    }
}

impl<Key> PopupNavigation<Key> {
    /// Starts a new popup at the top with an optional initial row.
    pub fn open(&mut self, highlighted: Option<Key>) {
        self.close();
        self.popup_id += 1;
        self.highlighted = highlighted;
        self.just_opened = true;
    }

    /// Closes the current generation and clears its navigation state.
    pub fn close(&mut self) {
        if self.is_open() {
            self.popup_id += 1;
        }
        self.highlighted = None;
        self.scroll_offset = 0.0;
        self.just_opened = false;
    }

    /// Whether the popup is currently active.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.popup_id % 2 == 1
    }

    /// Monotonic generation for identifying a particular opening.
    #[must_use]
    pub const fn popup_id(&self) -> u64 {
        self.popup_id
    }

    /// Current row identity, if any.
    #[must_use]
    pub const fn highlighted(&self) -> Option<&Key> {
        self.highlighted.as_ref()
    }

    /// Current logical vertical offset.
    #[must_use]
    pub const fn scroll_offset(&self) -> f64 {
        self.scroll_offset
    }

    /// Consumes the one-shot initial reveal flag.
    pub fn take_just_opened(&mut self) -> bool {
        std::mem::take(&mut self.just_opened)
    }

    /// Sets or clears the highlight while open.
    pub fn highlight(&mut self, key: Option<Key>) {
        if self.is_open() {
            self.highlighted = key;
        }
    }

    /// Clamps the requested scroll position to the current menu range.
    pub fn scroll_to(&mut self, offset: f64, max_offset: f64) {
        if self.is_open() {
            self.scroll_offset = nonnegative_finite(offset).min(nonnegative_finite(max_offset));
        }
    }
}

impl<Key: Clone + PartialEq> PopupNavigation<Key> {
    /// Advances with wraparound, starting at the first row when unhighlighted.
    pub fn move_next(&mut self, rows: &[Key]) {
        let next = self
            .highlighted()
            .and_then(|key| rows.iter().position(|k| k == key))
            .and_then(|i| rows.get(i + 1))
            .or_else(|| rows.first());
        self.highlight(next.cloned());
    }

    /// Moves backward with wraparound, starting at the last row when unhighlighted.
    pub fn move_previous(&mut self, rows: &[Key]) {
        let previous = self
            .highlighted()
            .and_then(|key| rows.iter().position(|k| k == key))
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| rows.get(i))
            .or_else(|| rows.last());
        self.highlight(previous.cloned());
    }

    /// Preserves a surviving highlight across reorders, falling back to the first row.
    /// An empty menu closes the popup.
    pub fn reconcile_rows(&mut self, rows: &[Key]) {
        if rows.is_empty() {
            self.close();
        } else if !self.highlighted().is_some_and(|key| rows.contains(key)) {
            self.highlight(rows.first().cloned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PopupNavigation;

    #[test]
    fn navigation_is_generation_scoped_and_reconciles_by_key() {
        let mut nav = PopupNavigation::default();
        nav.move_next(&[1, 2]);
        assert_eq!(nav.highlighted(), None);
        nav.open(None);
        let first = nav.popup_id();
        assert!(nav.take_just_opened());
        assert!(!nav.take_just_opened());
        nav.move_previous(&[1, 2, 3]);
        assert_eq!(nav.highlighted(), Some(&3));
        nav.move_next(&[1, 2, 3]);
        assert_eq!(nav.highlighted(), Some(&1));
        nav.reconcile_rows(&[3, 1]);
        assert_eq!(nav.highlighted(), Some(&1));
        nav.reconcile_rows(&[3, 2]);
        assert_eq!(nav.highlighted(), Some(&3));
        nav.scroll_to(200., 40.);
        assert_eq!(nav.scroll_offset().to_bits(), 40_f64.to_bits());
        nav.scroll_to(f64::NAN, 40.);
        assert_eq!(nav.scroll_offset().to_bits(), 0);
        nav.reconcile_rows(&[]);
        assert!(!nav.is_open());
        nav.open(Some(2));
        assert!(nav.popup_id() > first);
        let second = nav.popup_id();
        nav.open(Some(3));
        assert!(nav.popup_id() > second);
        nav.close();
        assert!(!nav.take_just_opened());
    }
}
