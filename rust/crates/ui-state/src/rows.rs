//! A list and its filter.
//!
//! Which rows pass the filter is worked out when the list or the filter changes. A page asks
//! for the rows in view while it draws, so drawing costs the same for ten rows as for ten
//! thousand.

use std::ops::Deref;

pub trait RowFilter<T> {
    fn shows(&self, item: &T) -> bool;
}

/// Reads like a slice of all items. [`Self::shown`] has the ones that pass the filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rows<T, F> {
    items: Vec<T>,
    filter: F,
    shown: Vec<usize>,
    revision: u64,
}

impl<T, F: Default> Default for Rows<T, F> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            filter: F::default(),
            shown: Vec::new(),
            revision: 0,
        }
    }
}

impl<T, F> Deref for Rows<T, F> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<T, F: RowFilter<T>> Rows<T, F> {
    pub fn set_items(&mut self, items: Vec<T>) {
        self.items = items;
        self.update();
    }

    pub const fn filter(&self) -> &F {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: F) {
        self.filter = filter;
        self.update();
    }

    fn update(&mut self) {
        let filter = &self.filter;
        self.shown.clear();
        self.shown
            .extend((0..self.items.len()).filter(|&index| filter.shows(&self.items[index])));
        self.revision += 1;
    }
}

impl<T, F> Rows<T, F> {
    pub const fn shown_count(&self) -> usize {
        self.shown.len()
    }

    /// The item in row `row` of the page.
    pub fn shown_at(&self, row: usize) -> Option<&T> {
        self.items.get(*self.shown.get(row)?)
    }

    pub fn shown(&self) -> impl Iterator<Item = &T> {
        self.shown.iter().map(|&index| &self.items[index])
    }

    /// Updates matching items in place without changing order, filter membership, or revision.
    pub fn update_in_place<U>(&mut self, incoming: Vec<U>, mut apply: impl FnMut(&mut T, U)) {
        if self.items.len() != incoming.len() {
            return;
        }
        for (slot, next) in self.items.iter_mut().zip(incoming) {
            apply(slot, next);
        }
    }

    /// Goes up when the rows may have changed.
    pub const fn revision(&self) -> u64 {
        self.revision
    }
}
