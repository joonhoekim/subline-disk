//! What the views are drawn with: text that fits, bars, buttons, and lists that scroll.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::theme;

/// What a click does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The same as this key.
    Key(KeyCode),
    /// A row of the list or the disk view, and its box to mark.
    Row(usize),
    Drive(usize),
    Mark(usize),
    /// A part of the map, from the folder on screen.
    Tile(PathBuf),
    Folder(PathBuf),
    /// The border of the pane, to drag; a double click gives it the usual width.
    Grip,
    /// Nothing, and what is below cannot be reached.
    Nothing,
}

/// Where the last frame put something to click.
#[derive(Default)]
pub struct Targets(RefCell<Vec<(Rect, Hit)>>);

impl Targets {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    pub fn add(&self, area: Rect, hit: Hit) {
        self.0.borrow_mut().push((area, hit));
    }

    pub fn at(&self, p: Position) -> Option<(Rect, Hit)> {
        self.0.borrow().iter().rev().find(|(r, _)| r.contains(p)).cloned()
    }

    #[cfg(test)]
    pub fn all(&self) -> Vec<(Rect, Hit)> {
        self.0.borrow().clone()
    }
}

/// The part of a long list that is on screen. It follows the cursor, and the wheel moves it alone.
#[derive(Default)]
pub struct View {
    first: Cell<usize>,
    /// The folder and the cursor that were drawn last.
    drawn: RefCell<Option<(PathBuf, usize)>>,
    still: Cell<bool>,
}

impl View {
    pub fn wheel(&self, by: isize) {
        self.first.set(self.first.get().saturating_add_signed(by));
    }

    /// Does not follow the next move of the cursor: what was clicked is on screen, and has to stay under the mouse.
    pub fn hold(&self) {
        self.still.set(true);
    }

    pub fn first(&self, folder: &Path, len: usize, at: usize, height: u16) -> usize {
        self.first_of(folder, len, at..at + 1, height)
    }

    /// The same for something that is many rows high; when it does not fit, its beginning counts.
    pub fn first_of(&self, folder: &Path, len: usize, rows: Range<usize>, height: u16) -> usize {
        let (height, at) = (height as usize, rows.start);
        let now = Some((folder.to_path_buf(), at));
        let mut first = self.first.get();
        if *self.drawn.borrow() != now {
            // A few rows stay visible around the cursor.
            let margin = 2.min(height.saturating_sub(1) / 2);
            if !self.still.get() {
                first = first.max((rows.end + margin).saturating_sub(height)).min(at.saturating_sub(margin));
            }
            self.drawn.replace(now);
        }
        self.still.set(false);
        first = first.min(len.saturating_sub(height));
        self.first.set(first);
        first
    }
}

/// Cuts text to a width in cells, at the front when `tail`: the end of a path tells more.
pub fn fit(text: &str, width: usize, tail: bool) -> String {
    if text.width() <= width {
        return text.into();
    }
    if width == 0 {
        return String::new();
    }
    let mut left = width - 1;
    let mut take = |c: &char| {
        let w = c.width().unwrap_or(0);
        let ok = w <= left;
        left = left.saturating_sub(w);
        ok
    };
    if tail {
        let mut kept: Vec<char> = text.chars().rev().take_while(|c| take(c)).collect();
        kept.reverse();
        format!("…{}", kept.into_iter().collect::<String>())
    } else {
        format!("{}…", text.chars().take_while(|c| take(c)).collect::<String>())
    }
}

/// Cuts a path at the front, between two names when one is left whole.
pub fn fit_path(path: &str, width: usize) -> String {
    let cut = fit(path, width, true);
    match cut.strip_prefix('…').and_then(|rest| rest.find('/').map(|i| &rest[i..])) {
        Some(whole) if whole.len() > 1 && cut != path => format!("…{whole}"),
        _ => cut,
    }
}

/// Cuts paths, and where that makes some look the same, leaves the name by which they differ: `…/v2/…/app/target`.
pub fn fit_paths(paths: &[String], width: usize) -> Vec<String> {
    let mut cut: Vec<String> = paths.iter().map(|p| fit_path(p, width)).collect();
    // The same project in two places also differs in what was cut away.
    let ends: Vec<String> = paths.iter().map(|p| p.rsplit('/').take(2).collect()).collect();
    for i in 0..paths.len() {
        if cut[i] == paths[i] {
            continue;
        }
        let alike: Vec<Vec<&str>> =
            (0..paths.len()).filter(|j| ends[*j] == ends[i]).map(|j| paths[j].split('/').collect()).collect();
        let own: Vec<&str> = paths[i].split('/').collect();
        let differs = (0..own.len()).find(|n| alike.iter().any(|a| a.get(*n) != Some(&own[*n])));
        let Some(n) = differs.filter(|n| n + 3 < own.len()) else { continue };
        if cut[i].contains(&format!("/{}/", own[n])) {
            continue;
        }
        let text = format!("…/{}/…/{}", own[n], own[own.len() - 2..].join("/"));
        if text.width() <= width {
            cut[i] = text;
        }
    }
    cut
}

/// Breaks text into lines of a width, wherever that is.
pub fn broken(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width.max(2) {
            lines.push(String::new());
            used = 0;
        }
        used += w;
        lines.last_mut().expect("never empty").push(c);
    }
    lines
}

pub fn right(text: &str, width: usize) -> String {
    format!("{}{text}", " ".repeat(width.saturating_sub(text.width())))
}

pub fn left(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

/// The filled part of a bar, in halves of a cell. Anything at all shows as a half.
pub fn bar(part: u64, whole: u64, width: usize) -> String {
    let halves = if whole == 0 { 0 } else { (part as f64 / whole as f64 * width as f64 * 2.0).round() as usize };
    let halves = halves.max(usize::from(part > 0 && whole > 0)).min(width * 2);
    format!("{}{}", "━".repeat(halves / 2), if halves % 2 == 1 { "╸" } else { "" })
}

/// A bar on its track.
pub fn gauge(part: u64, whole: u64, width: usize, color: Color) -> [Span<'static>; 2] {
    let filled = bar(part, whole, width);
    let rest = width - filled.width();
    [filled.fg(color), "━".repeat(rest).fg(theme::get().rule)]
}

/// One line with something at both ends. The left one is expected to fit.
pub fn ends(mut left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let used: usize = left.iter().chain(&right).map(Span::width).sum();
    left.push(" ".repeat(width.saturating_sub(used)).into());
    left.extend(right);
    Line::from(left)
}

pub fn fill(f: &mut Frame, area: Rect, color: Color) {
    f.render_widget(Block::new().style(Style::new().bg(color).fg(theme::get().text)), area);
}

pub fn put(f: &mut Frame, area: Rect, line: impl Into<Line<'static>>) {
    f.render_widget(Paragraph::new(line.into()), Rect { height: area.height.min(1), ..area });
}

pub fn inset(area: Rect, x: u16, y: u16) -> Rect {
    let (x, y) = (x.min(area.width / 2), y.min(area.height / 2));
    Rect { x: area.x + x, y: area.y + y, width: area.width - 2 * x, height: area.height - 2 * y }
}

/// Row `n` of an area, empty when it has none.
pub fn row(area: Rect, n: u16) -> Rect {
    let n = n.min(area.height);
    Rect { y: area.y + n, height: (area.height - n).min(1), ..area }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    /// Differs from the default, so that a filter in use is not missed.
    On,
    /// The one that deletes.
    Danger,
}

/// Buttons side by side, each with the key that does the same.
pub struct Buttons<'a> {
    pub room: Rect,
    pub targets: &'a Targets,
}

impl Buttons<'_> {
    fn draw(&mut self, f: &mut Frame, key: &str, title: &str, look: Look, code: KeyCode, at_end: bool) {
        let p = theme::get();
        let cap = if key.is_empty() { String::new() } else { format!(" {key} ") };
        let width = (cap.width() + title.width() + 2) as u16;
        if width > self.room.width || self.room.height == 0 {
            return;
        }
        let x = if at_end { self.room.right() - width } else { self.room.x };
        let area = Rect { x, width, height: 1, ..self.room };
        let line = match look {
            Look::Danger => Line::from(vec![cap.bold(), format!(" {title} ").bold()]).fg(p.ink).bg(p.red),
            _ => {
                let title = format!(" {title} ").fg(if look == Look::On { p.mint } else { p.text });
                Line::from(vec![cap.bold().fg(p.blue).bg(p.selected), title])
            }
        };
        put(f, area, line);
        self.targets.add(area, Hit::Key(code));
        self.room.width -= width;
        if !at_end {
            self.room.x += width;
        }
    }

    pub fn add(&mut self, f: &mut Frame, key: &str, title: &str, look: Look, code: KeyCode) {
        self.draw(f, key, title, look, code, false);
    }

    pub fn add_right(&mut self, f: &mut Frame, key: &str, title: &str, look: Look, code: KeyCode) {
        self.draw(f, key, title, look, code, true);
    }
}

pub fn scrollbar(f: &mut Frame, area: Rect, len: usize, first: usize) {
    let height = area.height as usize;
    if len <= height || area.width == 0 || height == 0 {
        return;
    }
    let thumb = (height * height / len).max(1);
    let top = first * (height - thumb) / (len - height);
    let area = Rect { x: area.right() - 1, y: area.y + top as u16, width: 1, height: thumb as u16 };
    f.render_widget(Paragraph::new(vec![Line::from("▐"); thumb]).fg(theme::get().muted), area);
}

/// Opens a dialog in the middle and returns the room inside. What is behind it fades and cannot be clicked.
pub fn dialog(f: &mut Frame, targets: &Targets, width: u16, height: u16, border: Color) -> Rect {
    let p = theme::get();
    let all = f.area();
    for cell in &mut f.buffer_mut().content {
        cell.set_fg(p.rule);
        if cell.bg != p.base {
            cell.set_bg(p.side);
        }
    }
    targets.add(all, Hit::Nothing);
    let (w, h) = (width.min(all.width), height.min(all.height));
    let area = Rect { x: all.x + (all.width - w) / 2, y: all.y + (all.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, area);
    let block = Block::bordered().border_style(Style::new().fg(border)).style(Style::new().bg(p.side).fg(p.text));
    f.render_widget(block, area);
    inset(area, 3, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_by_cells_not_letters() {
        assert_eq!(fit("~/work/target", 8, true), "…/target");
        assert_eq!(fit("日本語 名前", 6, false), "日本…");
        assert_eq!(fit("abc", 0, true), "");
        assert_eq!(fit_path("~/work/long/target", 12), "…/target");
        assert_eq!(fit_path("~/work/target", 6), "…arget");
        let paths = ["/r/v1/src/deep/app/target", "/r/v2/src/deep/app/target", "/r/other/deep/x/target", "~/b"];
        let paths = paths.map(String::from);
        assert_eq!(
            fit_paths(&paths, 20),
            ["…/v1/…/app/target", "…/v2/…/app/target", "…/other/deep/x/target", "~/b"].map(|p| fit_path(p, 20))
        );
        assert_eq!(fit_paths(&paths, 40), paths);
        assert_eq!(broken("日本語a", 4), ["日本", "語a"]);
    }

    #[test]
    fn a_bar_fits_and_shows_the_smallest_part() {
        assert_eq!(bar(1, 2, 4), "━━");
        assert_eq!(bar(9, 2, 2), "━━");
        assert_eq!(bar(1, 1000, 4), "╸");
        assert_eq!((bar(0, 5, 4), bar(3, 0, 4)), (String::new(), String::new()));
    }

    #[test]
    fn the_view_follows_the_cursor_and_the_wheel_moves_it_alone() {
        let (v, here) = (View::default(), Path::new("/a"));
        assert_eq!(v.first(here, 3, 2, 10), 0);
        assert_eq!(v.first(here, 100, 50, 10), 43);
        assert_eq!(v.first(here, 100, 49, 10), 43, "no jump for a cursor that is visible");
        v.wheel(20);
        assert_eq!(v.first(here, 100, 49, 10), 63);
        assert_eq!(v.first(here, 100, 48, 10), 46, "a key brings the cursor back");
        v.wheel(500);
        assert_eq!(v.first(here, 100, 48, 10), 90);
        assert_eq!(v.first(Path::new("/b"), 100, 48, 10), 46);
        assert_eq!(v.first(here, 0, 0, 0), 0);
    }
}
