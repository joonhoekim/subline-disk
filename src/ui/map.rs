//! The disk view as a map: every folder is a rectangle as large as its share, with what is inside drawn into it.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::paint::{Buttons, Hit, Look, ends, fit, fit_path, put, row, scrollbar};
use super::{App, theme};
use crate::model::{Kind, days_since, human, short};
use crate::scan;
use crate::walk::{Is, Node};

/// Cells that a map needs to tell something. Where the screen has fewer, the map is higher than the screen.
const ENOUGH: usize = 2400;
/// Rows of the map for each row it needs, in percent.
pub const ZOOMS: [usize; 6] = [100, 150, 200, 300, 450, 700];
/// Columns that look as long as a row is high. A bit more than in truth, as names need wide tiles.
const ROW: f64 = 3.0;
const DEEP: usize = 8;
/// Cells below which a tile tells nothing by itself: such ones are put together.
const TINY: f64 = 10.0;
/// Columns that hold a name of a few letters and the space around it.
const NARROW: u16 = 5;
/// Rows from which a tile of the first level gives one to the space below it.
const GAP_FROM: u16 = 3;

/// One rectangle of the map, in cells from the top of the map.
#[derive(Debug, Clone)]
pub struct Tile {
    pub area: Rect,
    /// From the folder on screen.
    pub path: PathBuf,
    name: String,
    /// `Small` also for what is too small to be drawn by itself.
    pub is: Is,
    pub depth: usize,
    /// What is inside is drawn too, below a row with the name.
    open: bool,
    size: u64,
    changed: i64,
    /// Another one follows at the right, so the last column holds the space between them.
    edge: bool,
    /// The tile around it.
    parent: Option<usize>,
}

/// Those around a tile come before it. What is `whole` is drawn as one, without what is inside.
pub fn layout(folder: &Node, width: u16, height: u16, whole: &dyn Fn(&Path) -> bool) -> Vec<Tile> {
    let mut tiles = vec![];
    place(folder, Path::new(""), Rect::new(0, 0, width, height), None, whole, &mut tiles);
    tiles
}

/// What gets a tile in `folder`: the children, with the tiny ones put together.
fn parts(folder: &Node, area: Rect) -> Vec<Cow<'_, Node>> {
    let total: u64 = folder.children.iter().map(|c| c.size).sum();
    let tiny = |c: &Node| (c.size as f64) * f64::from(area.area()) < TINY * total as f64;
    // Largest first, so they are all at the end.
    let (large, rest) = folder.children.split_at(folder.children.partition_point(|c| !tiny(c)));
    let mut v: Vec<_> = large.iter().map(Cow::Borrowed).collect();
    let count = rest.iter().filter(|c| c.size > 0).count();
    if count == 1 {
        v.push(Cow::Borrowed(&rest[0]));
    } else if count > 1 {
        let (mut size, mut files, mut changed) = (0, 0, 0);
        for c in rest {
            (size, files, changed) = (size + c.size, files + c.files, c.changed.max(changed));
        }
        let more = Node { name: format!("{count} more"), is: Is::Small, size, files, changed, children: vec![] };
        v.insert(v.partition_point(|c| c.size >= size), Cow::Owned(more));
    }
    v
}

/// The parts of a folder with their places. A sliver without room for a name is left out when it is next to nothing.
fn divided(folder: &Node, room: Rect) -> Vec<(Cow<'_, Node>, Rect)> {
    let mut parts = parts(folder, room);
    let mut sizes: Vec<u64> = parts.iter().map(|c| c.size).collect();
    let mut spare = sizes.iter().sum::<u64>() / 10;
    loop {
        let places = squares(&sizes, room);
        let smallest = sizes.last().copied().unwrap_or(0);
        if sizes.len() < 2 || smallest > spare || places.iter().all(|r| r.is_empty() || r.width >= NARROW) {
            return parts.into_iter().zip(places).collect();
        }
        spare -= smallest;
        sizes.pop();
        parts.pop();
    }
}

fn place(
    folder: &Node,
    path: &Path,
    room: Rect,
    parent: Option<usize>,
    whole: &dyn Fn(&Path) -> bool,
    tiles: &mut Vec<Tile>,
) {
    let depth = parent.map_or(0, |p: usize| tiles[p].depth + 1);
    for (node, mut area) in divided(folder, room) {
        if area.is_empty() {
            continue;
        }
        let edge = area.right() < room.right() || parent.is_some_and(|p| tiles[p].edge);
        // Those of the first level have a column and half a row between them, which look the same.
        let edge = edge && depth > 0;
        if depth == 0 && area.width > 1 {
            area.width -= 1;
        }
        if depth == 0 && area.height >= GAP_FROM {
            area.height -= 1;
        }
        let small = node.is == Is::Small;
        let path = if small { path.to_path_buf() } else { path.join(&node.name) };
        let open = node.is == Is::Dir
            && depth < DEEP
            && area.width >= 8
            && area.height >= 3
            && node.children.iter().any(|c| c.size > 0)
            && !whole(&path);
        let name = if small && node.name.is_empty() { scan::small(node.files) } else { node.name.clone() };
        let (is, size, changed) = (node.is, node.size, node.changed);
        tiles.push(Tile { area, path: path.clone(), name, is, depth, open, size, changed, edge, parent });
        if open {
            let inside = Rect { y: area.y + 1, height: area.height - 1, ..area };
            place(&node, &path, inside, Some(tiles.len() - 1), whole, tiles);
        }
    }
}

/// Divides `area` by `sizes`, the largest first, into rectangles that are as square as they can be. Together they fill
/// it; what is too small for a cell gets an empty one.
fn squares(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let total: u64 = sizes.iter().sum();
    let mut v = Vec::with_capacity(sizes.len());
    if total == 0 || area.is_empty() {
        return vec![Rect::default(); sizes.len()];
    }
    let (mut x, mut y) = (0.0, 0.0);
    let (right, bottom) = (f64::from(area.width), f64::from(area.height) * ROW);
    let scale = right * bottom / total as f64;
    // Neighbours share an edge, so rounding leaves neither gaps nor overlaps.
    let cells = |x: f64, y: f64, to_x: f64, to_y: f64| {
        let column = |x: f64| (x.round() as u16).min(area.width);
        let line = |y: f64| ((y / ROW).round() as u16).min(area.height);
        let (a, b) = (column(x), line(y));
        Rect::new(area.x + a, area.y + b, column(to_x).saturating_sub(a), line(to_y).saturating_sub(b))
    };
    while v.len() < sizes.len() {
        let rest = &sizes[v.len()..];
        let (w, h) = ((right - x).max(1e-9), (bottom - y).max(1e-9));
        let short = w.min(h);
        // Takes as many into one strip as makes them more square.
        let largest = rest[0] as f64 * scale;
        let (mut sum, mut count, mut worst) = (0.0, 0, f64::INFINITY);
        for size in rest {
            let part = *size as f64 * scale;
            let with = sum + part;
            let ratio = (short * short * largest / (with * with)).max(with * with / (short * short * part));
            if count > 0 && (ratio > worst || part == 0.0) {
                break;
            }
            (sum, count, worst) = (with, count + 1, ratio);
        }
        let last = v.len() + count == sizes.len();
        let thick = sum / short;
        let mut at = 0.0;
        for (n, size) in rest[..count].iter().enumerate() {
            let long = if n + 1 == count { short - at } else { *size as f64 * scale / thick.max(1e-9) };
            v.push(if w >= h {
                cells(x, y + at, if last { right } else { x + thick }, y + at + long)
            } else {
                cells(x + at, y, x + at + long, if last { bottom } else { y + thick })
            });
            at += long;
        }
        if w >= h { x += thick } else { y += thick }
    }
    v
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum To {
    Left,
    Right,
    Up,
    Down,
}

/// The tile next to `from` in one direction: one of the same level, or a whole one of a level above.
pub fn next(tiles: &[Tile], from: &Path, to: To) -> Option<PathBuf> {
    let Some(at) = tiles.iter().find(|t| t.path == from && t.is != Is::Small) else {
        return tiles.iter().find(|t| t.is != Is::Small).map(|t| t.path.clone());
    };
    let (a, down) = (at.area, matches!(to, To::Up | To::Down));
    let away = |b: Rect| -> Option<(i32, i32)> {
        let i = i32::from;
        let ahead = match to {
            To::Left => i(a.x) - i(b.right()),
            To::Right => i(b.x) - i(a.right()),
            To::Up => i(a.y) - i(b.bottom()),
            To::Down => i(b.y) - i(a.bottom()),
        };
        let (a, b) = if down { ((a.x, a.right()), (b.x, b.right())) } else { ((a.y, a.bottom()), (b.y, b.bottom())) };
        // How far aside, and then how far from the same beginning: names are at the top left.
        let aside = (i(b.0) - i(a.1) + 1).max(i(a.0) - i(b.1) + 1).max(0);
        (ahead >= 0).then_some((ahead + aside * 4, (i(a.0) - i(b.0)).abs()))
    };
    let near = tiles.iter().filter(|t| t.is != Is::Small && (t.depth == at.depth || (t.depth < at.depth && !t.open)));
    near.filter_map(|t| Some((away(t.area)?, t))).min_by_key(|(far, _)| *far).map(|(_, t)| t.path.clone())
}

/// What the colour of a tile says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Plain,
    Safe,
    Review,
    InUse,
    Marked,
}

impl App {
    pub fn draw_map(&mut self, f: &mut Frame, area: Rect) {
        let folder = self.explore.folder();
        // On a wide screen the details take a pane of their own; elsewhere the map needs the room.
        let (area, side) = if area.width >= 110 { Self::split(f, area) } else { (area, None) };
        self.draw_crumbs(f, row(area, 0), &folder);
        let below = if side.is_none() && area.height >= 12 { 2 } else { 1 };
        let map = Rect { y: area.y + 1.min(area.height), height: area.height.saturating_sub(1 + below), ..area };

        let need = (ENOUGH / usize::from(map.width.max(1))).min(400) as u16;
        // A few rows are not worth scrolling for.
        let need = if need > map.height + map.height / 4 { need } else { map.height };
        let height = (usize::from(need) * ZOOMS[self.explore.zoom.min(ZOOMS.len() - 1)] / 100).min(4000) as u16;
        // What the scan found is one thing to delete, so it is one tile. What a person picked can still be looked into.
        let whole =
            |path: &Path| self.list.get(&folder.join(path)).is_some_and(|i| i.deletes() && i.kind != Kind::Picked);
        let tiles = self.explore.here().map(|n| layout(n, map.width, height, &whole)).unwrap_or_default();
        let small = self.explore.current().is_some_and(|n| n.is == Is::Small);
        let selected = self.explore.current_rel();
        let selected = tiles.iter().find(|t| match &selected {
            Some(path) => t.path == *path && t.is != Is::Small,
            None => small && t.depth == 0 && t.is == Is::Small,
        });
        let (from, to) = selected.map_or((0, 1), |t| (t.area.y as usize, t.area.bottom() as usize));
        let on = folder.join(selected.map(|t| t.path.as_path()).unwrap_or(Path::new("")));
        let first = self.disk_view.first_of(&on, height.into(), from..to, map.height) as u16;

        // The part of a tile that is on screen.
        let shown = |r: Rect| {
            let (top, end) = (r.y.max(first), r.bottom().min(first + map.height));
            (top < end).then(|| Rect { x: map.x + r.x, y: map.y + top - first, width: r.width, height: end - top })
        };
        let mut states: Vec<State> = Vec::with_capacity(tiles.len());
        let around = folder.ancestors().map(|a| self.state_of(a)).find(|s| *s != State::Plain);
        let marked = folder.ancestors().any(|a| self.list.marks.contains(a));
        let around = if marked { State::Marked } else { around.unwrap_or(State::Plain) };
        for t in &tiles {
            let outer = t.parent.map_or(around, |p| states[p]);
            let own = if t.is == Is::Small { State::Plain } else { self.state_of(&folder.join(&t.path)) };
            states.push(if outer == State::Marked || own == State::Plain { outer } else { own });
            if let Some(place) = shown(t.area) {
                let cut = (first > t.area.y, t.area.bottom() > first + map.height);
                self.draw_tile(f, t, place, cut, states[states.len() - 1], &folder);
                if t.is != Is::Small {
                    self.targets.add(place, Hit::Tile(t.path.clone()));
                }
            }
        }
        if let Some((t, place)) = selected.and_then(|t| Some((t, shown(t.area)?))) {
            select(f, place, first > t.area.y);
        }
        for t in tiles.iter().filter(|t| t.depth == 0 && t.area.height + 1 >= GAP_FROM) {
            let below = Rect { y: t.area.bottom(), height: 1, ..t.area };
            if below.y < height
                && let Some(place) = shown(below)
            {
                space_below(f, place, place.y > map.y);
            }
        }
        if tiles.is_empty() {
            put(f, map, "  Nothing here takes space.".fg(theme::get().muted));
        }
        scrollbar(f, map, height.into(), first.into());

        // The legend, or what the mouse is on: small tiles have no room for a name.
        let hovered = self.mouse.and_then(|at| self.targets.at(at)).and_then(|(_, hit)| match hit {
            Hit::Tile(path) => tiles.iter().find(|t| t.path == path && t.is != Is::Small),
            _ => None,
        });
        if below == 2 {
            self.draw_about(f, row(area, area.height - 2), hovered.or(selected), &folder);
            self.draw_legend(f, row(area, area.height - 1));
        } else if let Some(t) = hovered {
            self.draw_about(f, row(area, area.height.saturating_sub(1)), Some(t), &folder);
        } else {
            self.draw_legend(f, row(area, area.height.saturating_sub(1)));
        }

        if let (Some(side), Some(node)) = (side, self.explore.current()) {
            let path = self.explore.current_path().unwrap_or(folder);
            let lines = match self.list.get(&path) {
                Some(i) if node.is != Is::Small => self.details(i, side),
                _ => self.node_details(node, &path, side),
            };
            f.render_widget(Paragraph::new(lines), side);
        }
        self.tiles = tiles;
    }

    /// What the scan says about exactly this path.
    fn state_of(&self, path: &Path) -> State {
        if self.list.marks.contains(path) {
            return State::Marked;
        }
        match self.list.get(path) {
            Some(i) if !i.deletes() => State::Plain,
            Some(i) if i.in_use => State::InUse,
            Some(i) if i.safe => State::Safe,
            Some(_) => State::Review,
            None => State::Plain,
        }
    }

    fn color(&self, state: State, changed: i64, depth: usize, extra: u16) -> Color {
        let p = theme::get();
        let step = depth.min(5) as u16 * 3 + extra;
        if self.explore.by_age && state != State::Marked {
            return AGES
                .iter()
                .rev()
                .find(|(days, ..)| changed > 0 && days_since(changed) >= *days)
                .map_or_else(|| p.shade(6 + step), |(_, _, percent)| p.tint(p.blue, percent + step));
        }
        match state {
            // It cannot be deleted now, which its text says.
            State::Plain | State::InUse => p.shade(6 + step),
            State::Safe => p.tint(p.mint, 24 + step),
            State::Review => p.tint(p.gold, 24 + step),
            State::Marked => p.tint(p.red, 45 + step),
        }
    }

    /// `cut`: whether its first row, with the name, and its last one are off the screen.
    fn draw_tile(
        &self,
        f: &mut Frame,
        t: &Tile,
        place: Rect,
        (cut, cut_below): (bool, bool),
        state: State,
        folder: &Path,
    ) {
        let p = theme::get();
        let bg = self.color(state, t.changed, t.depth, 0);
        // Without shades of its own, a terminal shows accents in full, where only one colour can be read.
        let loud = !p.has_shades() && bg != p.base;
        let (text, muted) = match (loud, state) {
            (true, _) => (p.ink, p.ink),
            _ if t.is == Is::Small && state == State::Plain => (p.muted, p.muted),
            (_, State::Plain | State::InUse) => (p.text, p.muted),
            _ => (p.text, p.text),
        };
        let buf = f.buffer_mut();
        for y in place.top()..place.bottom() {
            // The row with the name is lighter, and so shows where a tile begins.
            let bg = if y == place.y && !cut { self.color(state, t.changed, t.depth, 5) } else { bg };
            for x in place.left()..place.right() {
                buf[(x, y)].set_symbol(" ").set_style(Style::new().fg(text).bg(bg));
            }
        }
        let last = place.right() - 1;
        if p.has_shades() {
            // Half a column of background: with `space_below`, the corners meet exactly.
            for y in (place.top()..place.bottom()).filter(|_| t.edge && place.width > 1) {
                buf[(last, y)].set_symbol("▐").set_fg(p.base);
            }
        } else if place.width > 1 {
            // Without shades it takes lines.
            for y in place.top()..place.bottom() {
                buf[(last, y)].set_symbol("│").set_fg(p.rule).set_bg(p.base);
            }
            if !t.open && t.area.height > 1 && !cut_below {
                for x in place.left()..last {
                    buf[(x, place.bottom() - 1)].set_symbol("─").set_fg(p.rule).set_bg(p.base);
                }
                buf[(last, place.bottom() - 1)].set_symbol("┘").set_fg(p.rule).set_bg(p.base);
            }
        }
        // A space before, and the edge after.
        let room = usize::from(place.width).saturating_sub(2);
        if room < 2 || cut {
            return;
        }
        let path = folder.join(&t.path);
        let name = match t.is {
            Is::Dir | Is::File | Is::Link if self.list.marks.contains(&path) => format!("✓ {}", t.name),
            _ => t.name.clone(),
        };
        let size = human(t.size);
        let same_row = t.open || t.area.height < 2 + u16::from(!p.has_shades());
        let name_room = if same_row && room > size.width() + 5 { room - size.width() - 1 } else { room };
        let bold = Style::new().fg(text);
        let bold = if t.depth == 0 || t.open { bold.bold() } else { bold };
        buf.set_stringn(place.x + 1, place.y, fit(&name, name_room, false), name_room, bold);
        let quiet = Style::new().fg(muted);
        if name_room < room {
            buf.set_string(place.right() - 1 - size.width() as u16, place.y, &size, quiet);
        }
        if !same_row {
            let note = self.list.get(&path).filter(|i| i.deletes() && t.is != Is::Small).map(|i| {
                let note = if i.in_use { "in use" } else { &i.note };
                fit(note, room, false)
            });
            for (n, text) in [Some(size), note].into_iter().flatten().enumerate() {
                let y = place.y + 1 + n as u16;
                // Without shades the last row is a line.
                if y + u16::from(!p.has_shades()) < place.bottom() && text.width() <= room {
                    buf.set_string(place.x + 1, y, text, quiet);
                }
            }
        }
    }

    fn draw_about(&self, f: &mut Frame, area: Rect, tile: Option<&Tile>, folder: &Path) {
        let (p, Some(t)) = (theme::get(), tile) else { return };
        let path = folder.join(&t.path);
        let known = self.list.get(&path).filter(|_| t.is != Is::Small);
        let mut end = vec![];
        if let Some(i) = known {
            end.push(format!("{}  ", i.note).fg(p.muted));
        }
        end.push(format!("{} ", human(t.size)).bold());
        let used: usize = end.iter().map(Span::width).sum();
        let mut width = usize::from(area.width).saturating_sub(1);
        if width < used + 20 && end.len() > 1 {
            end.remove(0);
        }
        width = width.saturating_sub(end.iter().map(Span::width).sum::<usize>() + 1);
        let name = if t.is == Is::Small { t.name.clone() } else { short(&self.config.home, &path) };
        put(f, area, ends(vec![format!(" {}", fit_path(&name, width)).into()], end, area.width.into()));
    }

    fn draw_legend(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let mut line: Vec<Span> = vec![" ".into()];
        let mut chip = |color: Color, text: &str| {
            line.push("■ ".fg(color));
            line.push(format!("{text}  ").fg(p.muted));
        };
        if self.explore.by_age {
            for (_, text, percent) in AGES {
                chip(p.tint(p.blue, percent + 20), text);
            }
        } else {
            chip(p.mint, "safe to delete");
            chip(p.gold, "review");
        }
        if !self.list.marks.is_empty() {
            chip(p.red, "marked");
        }
        let mounts = self.explore.here().map_or(0, |n| n.children.iter().filter(|c| c.is == Is::Mount).count());
        let mut buttons = Buttons { room: area, targets: &self.targets };
        if mounts > 0 && area.width >= 90 {
            // They have no size here, so they are only in the list.
            buttons.add_right(f, "m", &format!("{mounts} other filesystems"), Look::Plain, KeyCode::Char('m'));
        }
        put(f, buttons.room, Line::from(line));
    }
}

/// From how many days on, what the legend calls it, and how much colour it gets.
const AGES: [(i64, &str, u16); 3] = [(30, "untouched for a month", 12), (180, "half a year", 28), (365, "a year", 46)];

/// Makes the selected tile stand out: its name inverted, and all inside it lighter, whatever is drawn there.
fn select(f: &mut Frame, place: Rect, cut: bool) {
    let p = theme::get();
    let (color, ink) = if p.has_shades() { (p.text, p.base) } else { (p.blue, p.ink) };
    let buf = f.buffer_mut();
    for at in place.positions() {
        let cell = &mut buf[at];
        if at.y == place.y && !cut {
            // The space at the right stays one.
            if cell.symbol() != "▐" {
                cell.set_fg(ink);
            }
            cell.set_bg(color).modifier.insert(Modifier::BOLD);
        } else if p.has_shades() {
            cell.set_bg(theme::mixed(cell.bg, p.text, 14));
        } else if at.x == place.x {
            cell.set_symbol("▌").set_fg(color);
        }
    }
}

/// Half a row between tiles of the first level. The upper half goes on with what is above.
fn space_below(f: &mut Frame, place: Rect, above: bool) {
    let p = theme::get();
    let buf = f.buffer_mut();
    for at in place.positions() {
        if !above || !p.has_shades() {
            buf[at].set_symbol(" ").set_bg(p.base);
            continue;
        }
        let over = &buf[(at.x, at.y - 1)];
        let (corner, bg) = (over.symbol() == "▐", over.bg);
        buf[at].set_symbol(if corner { "▟" } else { "▄" }).set_fg(p.base).set_bg(bg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, size: u64, children: Vec<Node>) -> Node {
        let is = if children.is_empty() { Is::File } else { Is::Dir };
        Node { name: name.into(), is, size, files: 1, changed: 0, children }
    }

    #[test]
    fn rectangles_fill_the_area_without_overlap_and_by_share() {
        let cases: [&[u64]; 6] =
            [&[1], &[5, 5], &[600, 300, 60, 30, 9, 1], &[7; 40], &[1000, 1, 1, 0, 0], &[u64::MAX / 4, u64::MAX / 8]];
        for sizes in cases {
            for (w, h) in [(80, 24), (30, 90), (7, 5), (1, 1), (200, 3)] {
                let area = Rect::new(3, 2, w, h);
                let v = squares(sizes, area);
                assert_eq!(v.len(), sizes.len());
                let mut hits = vec![0; area.area() as usize];
                for r in v.iter().filter(|r| !r.is_empty()) {
                    assert_eq!(r.intersection(area), *r, "{sizes:?} {w}x{h}");
                    r.positions().for_each(|p| hits[((p.y - 2) * w + p.x - 3) as usize] += 1);
                }
                assert!(hits.iter().all(|n| *n == 1), "{sizes:?} {w}x{h}: {v:?}");
            }
        }
        let v = squares(&[600, 300, 100], Rect::new(0, 0, 100, 40));
        let share: Vec<_> = v.iter().map(|r| r.area() / 40).collect();
        assert!((57..=63).contains(&share[0]) && (27..=33).contains(&share[1]), "{share:?}");
        assert!(squares(&[0, 0], Rect::new(0, 0, 9, 9)).iter().all(|r| r.is_empty()));
    }

    #[test]
    fn folders_hold_their_contents_and_arrows_go_to_neighbours() {
        let tree = node(
            "",
            100,
            vec![
                node("a", 60, vec![node("x", 40, vec![]), node("y", 20, vec![])]),
                node("b", 30, vec![]),
                node("c", 10, vec![]),
            ],
        );
        let tiles = layout(&tree, 100, 30, &|_| false);
        let area = |p: &str| tiles.iter().find(|t| t.path == Path::new(p)).unwrap().area;
        assert!(area("a/x").y == area("a").y + 1 && area("a").contains(area("a/y").as_position()));
        let go = |from: &str, to| next(&tiles, Path::new(from), to);
        assert_eq!(go("a", To::Right), Some("b".into()));
        assert_eq!(go("b", To::Left), Some("a".into()));
        assert_eq!(go("b", To::Down), Some("c".into()));
        assert_eq!(go("a", To::Left), None);
        // From inside a folder to the next one that is whole.
        assert_eq!(go("a/x", To::Down), Some("a/y".into()));
        assert_eq!(go("a/x", To::Right), Some("b".into()));
        assert_eq!(go("gone", To::Right), Some("a".into()));
        let closed = layout(&tree, 100, 30, &|p| p == Path::new("a"));
        assert_eq!(closed.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
    }

    #[test]
    fn a_sliver_goes_only_when_it_is_next_to_nothing() {
        let names = |sizes: [u64; 2], w| -> Vec<String> {
            let folder = node("", sizes[0] + sizes[1], vec![node("a", sizes[0], vec![]), node("b", sizes[1], vec![])]);
            layout(&folder, w, 12, &|_| false).into_iter().map(|t| t.name).collect()
        };
        assert_eq!(names([95, 5], 40), ["a"]);
        assert_eq!(names([80, 20], 12), ["a", "b"]);
    }

    #[test]
    fn spaces_are_between_tiles_and_not_beside_them() {
        let tree = node(
            "",
            100,
            vec![node("a", 60, vec![node("x", 30, vec![]), node("y", 30, vec![])]), node("b", 40, vec![])],
        );
        let tiles = layout(&tree, 100, 20, &|_| false);
        let of = |p: &str| tiles.iter().find(|t| t.path == Path::new(p)).unwrap();
        // One column between the first level, half a row below, and inside only where another tile follows.
        assert_eq!((of("b").area.x - of("a").area.right(), of("a").area.height), (1, 19));
        assert!(!of("a").edge && !of("b").edge);
        let inside = [of("a/x"), of("a/y")];
        for t in inside {
            assert_eq!(t.edge, t.area.right() < of("a").area.right());
        }
    }

    #[test]
    fn tiny_ones_are_put_together_and_nothing_is_lost() {
        let mut children = vec![node("big", 100_000, vec![])];
        children.extend((0..300).map(|n| node(&n.to_string(), 100, vec![])));
        let tiles = layout(&node("", 130_000, children), 80, 24, &|_| false);
        assert_eq!(
            tiles.iter().map(|t| (t.name.as_str(), t.size)).collect::<Vec<_>>(),
            [("big", 100_000), ("300 more", 30_000)]
        );
    }
}
