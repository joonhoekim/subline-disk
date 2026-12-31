//! The pane with details: at the right on a wide screen, below on a tall one. The mouse drags its border, `p` hides it.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;

use super::paint::{Buttons, Hit, Look, fill, inset, put, row};
use super::{App, Tab, theme};
use crate::state::Pane;

/// From this width on, the pane is at the right.
pub const WIDE: u16 = 110;
const NARROWEST: u16 = 24;
/// Dragged to less than this, the pane hides.
const HIDES: u16 = 12;
/// What stays for the list or the map.
const MAIN: u16 = 50;

/// Where the last frame had the pane, or the place for it.
#[derive(Clone, Copy)]
pub struct Place {
    whole: Rect,
    /// The column of the border; none when the pane is below.
    border: Option<u16>,
}

/// The border under the mouse button.
pub struct Drag {
    whole: Rect,
    from: u16,
    /// The mouse is this far right of the border.
    off: u16,
    moved: bool,
    before: Pane,
}

fn width_in(pane: Pane, whole: u16) -> u16 {
    let auto = (whole / 3).clamp(40, 60);
    pane.width.unwrap_or(auto).clamp(NARROWEST, (whole.saturating_sub(MAIN)).max(NARROWEST))
}

impl App {
    fn pane(&self) -> Pane {
        if self.tab == Tab::Disk { self.state.panes.disk } else { self.state.panes.clean }
    }

    fn pane_mut(&mut self) -> &mut Pane {
        match self.tab {
            Tab::Disk => &mut self.state.panes.disk,
            Tab::Clean | Tab::History | Tab::Health | Tab::Benchmark => &mut self.state.panes.clean,
        }
    }

    pub fn pane_hidden(&self) -> bool {
        self.pane().hidden && self.place.get().is_some()
    }

    /// Splits off the pane, and gives the part of it to write on.
    pub fn split(&self, f: &mut Frame, whole: Rect) -> (Rect, Option<Rect>) {
        let p = theme::get();
        let pane = self.pane();
        let wide = whole.width >= WIDE;
        if !wide && whole.height < 20 {
            return (whole, None);
        }
        let (area, side) = if wide {
            // Hidden, its border stays at the edge, to pull it out again.
            let width = if pane.hidden { 1 } else { width_in(pane, whole.width) };
            let [a, b] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(width)]).areas(whole);
            (a, b)
        } else {
            let height = if pane.hidden { 0 } else { 8 };
            let [a, b] = Layout::vertical([Constraint::Fill(1), Constraint::Length(height)]).areas(whole);
            (a, b)
        };
        self.place.set(Some(Place { whole, border: wide.then_some(side.x) }));
        fill(f, side, p.side);
        if wide {
            let grip = Rect { width: 2.min(side.width), ..side };
            self.targets.add(grip, Hit::Grip);
            let on = self.drag.is_some() || self.hovered().is_some_and(|(_, hit)| hit == Hit::Grip);
            for y in 0..side.height {
                put(f, Rect { width: 1, ..row(side, y) }, "▏".fg(if on { p.mint } else { p.rule }).bg(p.side));
            }
        }
        if pane.hidden {
            return (area, None);
        }
        let mut buttons = Buttons { room: row(side, 0), targets: &self.targets };
        buttons.add_right(f, "p", "Hide", Look::Plain, KeyCode::Char('p'));
        (area, Some(inset(side, 2, 1)))
    }

    /// Does nothing where the screen has no place for the pane.
    pub fn toggle_pane(&mut self) {
        if self.place.get().is_some() {
            let pane = self.pane_mut();
            pane.hidden = !pane.hidden;
            self.state.save_panes();
        }
    }

    pub fn grab(&mut self, twice: bool) {
        let (Some(at), Some(Place { whole, border: Some(border) })) = (self.mouse, self.place.get()) else { return };
        if twice {
            *self.pane_mut() = Pane::default();
            self.state.save_panes();
            return;
        }
        let before = self.pane();
        self.drag = Some(Drag { whole, from: at.x, off: at.x.saturating_sub(border), moved: false, before });
        self.clicked = Some((Instant::now(), Hit::Grip));
    }

    pub fn drag_to(&mut self, x: u16) {
        let Some(drag) = &mut self.drag else { return };
        // Up and down alone changes nothing.
        if !drag.moved && x == drag.from {
            return;
        }
        drag.moved = true;
        let width = (drag.whole.right() + drag.off).saturating_sub(x);
        let pane = if width < HIDES {
            Pane { hidden: true, ..drag.before }
        } else {
            let width = width_in(Pane { width: Some(width), hidden: false }, drag.whole.width);
            Pane { width: Some(width), hidden: false }
        };
        self.clicked = None;
        *self.pane_mut() = pane;
    }

    pub fn release(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        if !drag.moved && drag.before.hidden {
            self.clicked = None;
            self.pane_mut().hidden = false;
        }
        if self.pane() != drag.before {
            self.state.save_panes();
        }
    }
}
