//! Workbench list scrolling, independent of the selected row.
use std::cell::Cell;

/// The drawing pass knows the current capacity. Wheel events use its bounds
/// and can move the selection off screen until the next navigation command.
#[derive(Default)]
pub struct Viewport {
    first: Cell<usize>,
    last: Cell<usize>,
    manual: bool,
}

impl Viewport {
    pub fn layout(&self, count: usize, capacity: usize, selected: usize) -> usize {
        let capacity = capacity.max(1);
        let last = count.saturating_sub(capacity);
        self.last.set(last);
        let mut first = self.first.get();
        if !self.manual {
            first = first.clamp((selected + 1).saturating_sub(capacity), selected);
        }
        self.first.set(first.min(last));
        self.first.get()
    }

    pub fn scroll(&mut self, delta: i32) {
        let first = self.first.get().saturating_add_signed(delta as isize).min(self.last.get());
        if first != self.first.get() {
            self.first.set(first);
            self.manual = true;
        }
    }

    /// Keep the pointer on a disclosure button when rows appear above the selection.
    pub fn hold(&mut self) {
        self.manual = true;
    }

    pub fn follow(&mut self) {
        self.manual = false;
    }

    pub fn overflows(&self) -> bool {
        self.last.get() > 0
    }
}
