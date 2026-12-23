//! The views. Nothing here changes what the app knows, apart from keeping a scroll position in range.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::list::{List, Row, Sort};
use super::paint::{
    Buttons, Hit, Look, bar, broken, dialog, ends, fill, fit, fit_path, fit_paths, gauge, inset, left, put, right, row,
    scrollbar,
};
use super::{App, Mode, Tab, theme};
use crate::model::{Action, Item, Kind, age, days_since, human, now, short};
use crate::state::Removed;
use crate::walk::{Is, Node};
use crate::{root, scan};

/// Columns at the right of every table.
const AGE: usize = 7;
const SIZE: usize = 8;
const BAR: usize = 10;

fn size_of(i: &Item) -> String {
    i.size.map_or("…".into(), human)
}

fn age_of(changed: i64) -> String {
    if changed > 0 { age(changed) } else { String::new() }
}

fn widths(spans: &[Span]) -> usize {
    spans.iter().map(Span::width).sum()
}

fn files(n: u64) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

fn ago(time: i64) -> String {
    if days_since(time) > 0 { format!("{} ago", age(time)) } else { age(time) }
}

/// `+1.2G`, or nothing for a change too small to matter.
fn grown(i: &Item) -> Option<Span<'static>> {
    let by = i.grown().filter(|g| g.unsigned_abs() >= 1 << 20)?;
    let text = human(by.unsigned_abs());
    let p = theme::get();
    Some(if by > 0 { format!("+{text}").fg(p.gold) } else { format!("-{text}").fg(p.mint) })
}

fn state(i: &Item) -> Span<'static> {
    let p = theme::get();
    match (i.in_use, i.safe) {
        (true, _) => "in use".fg(p.muted),
        (_, true) => "safe".fg(p.mint),
        _ => "review".fg(p.gold),
    }
}

/// A path with the name that tells most in it brighter: the project of a build, the last name of others.
fn path_spans(shown: String, build: bool) -> Vec<Span<'static>> {
    let p = theme::get();
    let end = match shown.rfind('/') {
        Some(i) if build => i,
        _ => shown.len(),
    };
    let start = shown[..end].rfind('/').map_or(0, |i| i + 1);
    vec![
        shown[..start].to_owned().fg(p.muted),
        shown[start..end].to_owned().fg(p.text),
        shown[end..].to_owned().fg(p.muted),
    ]
}

/// A label and what it says, for the pane of details.
fn fact(label: &str, value: Vec<Span<'static>>) -> Line<'static> {
    let mut line = vec![left(label, 9).fg(theme::get().muted)];
    line.extend(value);
    Line::from(line)
}

fn fact_text(label: &str, value: &str, width: usize) -> Vec<Line<'static>> {
    let parts = broken(value, width.saturating_sub(9));
    parts.into_iter().enumerate().map(|(n, part)| fact(if n == 0 { label } else { "" }, vec![part.into()])).collect()
}

/// The largest things inside, with bars.
fn contents(parts: &[(String, u64)], width: usize) -> Vec<Line<'static>> {
    let p = theme::get();
    let max = parts.first().map_or(0, |t| t.1);
    let mut lines = vec![Line::default(), Line::from("Inside").fg(p.muted)];
    for (name, size) in parts {
        let room = width.saturating_sub(BAR + SIZE + 1);
        lines.push(Line::from(vec![
            left(&fit(name, room, false), room).into(),
            format!(" {}", left(&bar(*size, max, BAR), BAR)).fg(p.blue),
            right(&human(*size), SIZE).fg(p.muted),
        ]));
    }
    lines
}

/// Keys and what they do.
type Keys = &'static [(&'static str, &'static str)];

/// Deletions of one sitting, with the time of the first.
type Run<'a> = (i64, Vec<&'a Removed>);

impl App {
    pub(super) fn draw(&mut self, f: &mut Frame) {
        let p = theme::get();
        self.targets.clear();
        fill(f, f.area(), p.base);
        let notes = (self.errors.len() as u16).min(4);
        let [head, disk, body, errors, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(notes),
            Constraint::Length(1),
        ])
        .areas(f.area());
        self.draw_head(f, head);
        self.draw_disk_use(f, disk);
        match self.tab {
            Tab::Clean => self.draw_clean(f, body),
            Tab::Disk => self.draw_disk(f, body),
            Tab::History => self.draw_history(f, body),
        }
        for (n, e) in self.errors.iter().rev().take(4).enumerate() {
            let area = row(errors, n as u16);
            fill(f, area, p.side);
            put(f, area, Line::from(vec![" ✕ ".fg(p.red).bold(), e.clone().into()]));
            if n == 0 {
                let mut buttons = Buttons { room: area, targets: &self.targets };
                buttons.add_right(f, "Esc", "Dismiss", Look::Plain, KeyCode::Esc);
            }
        }
        self.draw_foot(f, foot);
        match self.mode {
            Mode::Help => self.draw_help(f),
            Mode::Confirm { .. } => self.draw_confirm(f),
            Mode::Removing(_) => self.draw_removing(f),
            _ => {}
        }
        self.draw_hover(f);
    }

    /// Shows what a click would reach.
    fn draw_hover(&self, f: &mut Frame) {
        let p = theme::get();
        let Some((area, hit)) = self.mouse.and_then(|at| self.targets.at(at)) else { return };
        let area = area.intersection(f.area());
        for at in area.positions() {
            let cell = &mut f.buffer_mut()[at];
            match hit {
                Hit::Nothing => {}
                Hit::Row(_) | Hit::Mark(_) if cell.bg == p.selected => {}
                Hit::Row(_) | Hit::Mark(_) => _ = cell.set_bg(p.hover),
                // Only the name: what is inside keeps its colours.
                Hit::Tile(_) if at.y > area.y || cell.bg == p.text => {}
                _ if cell.bg == p.red || cell.bg == p.mint => {}
                _ => _ = cell.set_bg(p.rule),
            }
        }
    }

    fn draw_head(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        fill(f, area, p.side);
        let mut x = area.x;
        let tabs = [("Clean", Tab::Clean, '1'), ("Disk", Tab::Disk, '2'), ("History", Tab::History, '3')];
        for (name, tab, key) in tabs {
            let title = format!("  {name}  ");
            let width = (title.len() as u16).min(area.right() - x);
            let place = Rect { x, width, ..area };
            put(f, place, if tab == self.tab { title.fg(p.mint).bg(p.selected).bold() } else { title.fg(p.muted) });
            self.targets.add(place, Hit::Key(KeyCode::Char(key)));
            x += width;
        }
        let rest = Rect { x, width: area.right() - x, ..area };
        let d = &self.disk;
        let mut text = vec![human(d.free).fg(p.text).bold(), format!(" free of {} ", human(d.total)).fg(p.muted)];
        if self.busy() && !matches!(self.mode, Mode::Removing(_)) {
            let spin = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'][self.tick % 10];
            let what = match self.explore.progress() {
                Some((files, _)) => format!("{files} files"),
                None => "Measuring".into(),
            };
            text.insert(0, format!("{spin} {what}   ").fg(p.mint));
        }
        let text = Line::from(text);
        if text.width() < rest.width as usize {
            put(f, rest, text.right_aligned());
        }
    }

    /// The whole disk as a line: what stays, what is marked, and what is free.
    fn draw_disk_use(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let area = inset(row(area, 0), 1, 0);
        let width = area.width as usize;
        let marked = self.marked_size().1.min(self.disk.used);
        let cells = |n: u64| {
            if self.disk.total == 0 { 0 } else { (n as f64 / self.disk.total as f64 * width as f64).round() as usize }
        };
        let used = cells(self.disk.used).min(width);
        // A small choice still shows.
        let gone = if marked == 0 { 0 } else { cells(marked).max(1) }.min(used);
        let full = self.disk.free < self.disk.total / 10;
        put(
            f,
            area,
            Line::from(vec![
                "━".repeat(used - gone).fg(if full { p.red } else { p.blue }),
                "━".repeat(gone).fg(p.gold),
                "━".repeat(width - used).fg(p.rule),
            ]),
        );
    }

    fn marked_size(&self) -> (usize, u64) {
        let marked = self.list.marked();
        (marked.len(), marked.iter().filter_map(|i| i.size).sum())
    }

    fn draw_foot(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        fill(f, area, p.side);
        let mut buttons = Buttons { room: area, targets: &self.targets };
        let key = KeyCode::Char;
        if matches!(self.mode, Mode::Search) {
            buttons.add(f, "Enter", "Keep the filter", Look::Plain, KeyCode::Enter);
            buttons.add(f, "Esc", "Clear it", Look::Plain, KeyCode::Esc);
            return;
        }
        let (count, size) = self.marked_size();
        let chip = match (count, self.freed) {
            (0, 0) => None,
            (0, freed) => Some(format!(" ✓ {} freed ", human(freed)).fg(p.mint)),
            _ => Some(format!(" {count} marked · {} ", human(size)).fg(p.ink).bg(p.mint).bold()),
        };
        if let Some(chip) = chip {
            let width = (chip.width() as u16).min(area.width);
            put(f, Rect { width, ..area }, chip);
            buttons.room = Rect { x: area.x + width, width: area.width - width, ..area };
        }
        if count > 0 {
            buttons.add(f, "d", "Delete…", Look::Danger, key('d'));
        }
        buttons.add_right(f, "q", "Quit", Look::Plain, key('q'));
        buttons.add_right(f, "?", "Keys", Look::Plain, key('?'));
        if root::locked() {
            buttons.add_right(f, "S", "Use sudo", Look::On, key('S'));
        }
        match self.tab {
            Tab::Clean if self.list.anchor.is_some() => {
                buttons.add(f, "space", "Mark the range", Look::On, key(' '));
                buttons.add(f, "Esc", "Cancel", Look::Plain, KeyCode::Esc);
            }
            Tab::Clean => {
                buttons.add(f, "space", "Mark", Look::Plain, key(' '));
                buttons.add(f, "a", "All safe", Look::Plain, key('a'));
                buttons.add(f, "→", "Look inside", Look::Plain, KeyCode::Right);
            }
            Tab::Disk => {
                buttons.add(f, "space", "Mark", Look::Plain, key(' '));
                buttons.add(f, "Enter", "Open", Look::Plain, KeyCode::Enter);
                buttons.add(f, "⌫", "Up", Look::Plain, KeyCode::Backspace);
                buttons.add(f, "~", "Home", Look::Plain, key('~'));
            }
            Tab::History => {}
        }
        if count > 0 {
            buttons.add(f, "u", "Unmark all", Look::Plain, key('u'));
        }
    }

    /// Splits off a pane for details: at the right on a wide screen, below on a tall one.
    pub fn split(f: &mut Frame, area: Rect) -> (Rect, Option<Rect>) {
        let p = theme::get();
        let (area, side) = if area.width >= 110 {
            let width = (area.width / 3).clamp(40, 60);
            let [a, b] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(width)]).areas(area);
            (a, b)
        } else if area.height >= 20 {
            let [a, b] = Layout::vertical([Constraint::Fill(1), Constraint::Length(8)]).areas(area);
            (a, b)
        } else {
            return (area, None);
        };
        fill(f, side, p.side);
        (area, Some(inset(side, 2, 1)))
    }

    fn draw_clean(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let home = &self.config.home;
        let (area, side) = Self::split(f, area);
        let rows = self.list.rows(home);
        let (_, at) = self.list.cursor(&rows);
        let width = area.width as usize;

        self.draw_filters(f, row(area, 0));
        let area = Rect { y: area.y + 2.min(area.height), height: area.height.saturating_sub(2), ..area };
        if rows.is_empty() {
            let text = if self.scan.is_some() {
                "Looking…"
            } else if self.list.query.is_empty() && self.list.min_age == 0 {
                "Nothing to clean. The Disk tab shows what fills the disk."
            } else {
                "Nothing matches. Esc clears the filter."
            };
            put(f, area, format!("  {text}").fg(p.muted));
        }

        let first = self.view.first(Path::new(""), rows.len(), at, area.height);
        let on_screen = || rows.iter().enumerate().skip(first).take(area.height as usize);
        let biggest = self.list.items.iter().filter_map(|i| i.size).max().unwrap_or(0);
        // The column takes room only when there is something to say.
        let growth = self.list.items.iter().any(|i| grown(i).is_some());
        // Notes line up right of the longest path, unless that leaves no room for them.
        let items: Vec<&Item> =
            on_screen().filter_map(|(_, r)| if let Row::Item(p) = r { self.list.get(p) } else { None }).collect();
        let room = |i: &Item| width.saturating_sub(5 + widths(&self.item_end(i, biggest, growth, width)));
        let room = items.iter().map(|i| room(i)).min().unwrap_or(0);
        let paths: Vec<String> = items.iter().map(|i| short(home, &i.path)).collect();
        let longest = paths.iter().map(|p| p.width()).max().unwrap_or(0);
        let mut paths = fit_paths(&paths, room).into_iter();
        let range = self.list.anchor.as_ref().and_then(|a| rows.iter().position(|r| r == a));
        let range = range.map(|a| a.min(at)..=a.max(at));

        for (n, what) in on_screen() {
            let place = row(area, (n - first) as u16);
            let mut color = if matches!(what, Row::Group(_)) { p.side } else { p.base };
            if n == at || range.as_ref().is_some_and(|r| r.contains(&n)) {
                color = p.selected;
            }
            fill(f, place, color);
            self.targets.add(place, Hit::Row(n));
            let line = match what {
                Row::Group(k) => self.group_line(*k, width),
                Row::Small(k) => {
                    let small = self.list.group(home, *k).1;
                    let text = format!("     {} below 1M", small.len()).fg(p.muted);
                    ends(vec![text], vec![format!("{} ", right(&human(List::total(&small)), SIZE)).fg(p.muted)], width)
                }
                Row::Item(path) => {
                    let Some(i) = self.list.get(path) else { continue };
                    self.targets.add(Rect { width: 5.min(place.width), ..place }, Hit::Mark(n));
                    let end = self.item_end(i, biggest, growth, width);
                    self.item_line(i, paths.next().unwrap_or_default(), longest, end, width, n == at)
                }
            };
            put(f, place, line);
        }
        scrollbar(f, area, rows.len(), first);

        if let Some(side) = side {
            let lines = match rows.get(at) {
                Some(Row::Item(path)) => self.list.get(path).map(|i| self.details(i, side)),
                Some(Row::Group(k) | Row::Small(k)) => Some(self.group_details(*k, side)),
                None => None,
            };
            f.render_widget(Paragraph::new(lines.unwrap_or_default()), side);
        }
    }

    /// What decides which rows show and in which order.
    fn draw_filters(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let key = KeyCode::Char;
        let mut buttons = Buttons { room: area, targets: &self.targets };
        let look = |on: bool| if on { Look::On } else { Look::Plain };
        let typing = matches!(self.mode, Mode::Search);
        if typing || !self.list.query.is_empty() {
            let text = format!("{}{}", self.list.query, if typing { "▏" } else { "" });
            buttons.add(f, "/", &fit(&text, (area.width as usize).saturating_sub(8), true), Look::On, key('/'));
        } else {
            buttons.add(f, "/", "Find", Look::Plain, key('/'));
        }
        let sort = match self.list.sort {
            Sort::Size => "Largest first",
            Sort::Oldest => "Oldest first",
            Sort::Grown => "Most grown first",
            Sort::Name => "By name",
        };
        buttons.add(f, "s", sort, look(self.list.sort != Sort::Size), key('s'));
        let age = match self.list.min_age {
            0 => "Any age".into(),
            days => format!("Older than {days}d"),
        };
        buttons.add(f, "o", &age, look(self.list.min_age > 0), key('o'));
        buttons.add(f, "r", "Rescan", Look::Plain, key('r'));
        // Names of the columns, when there is room left.
        let names = format!("{}{} ", right("changed", AGE + 1), right("size", SIZE));
        if names.len() <= buttons.room.width as usize {
            put(f, buttons.room, Line::from(names.fg(p.muted)).right_aligned());
        }
    }

    fn group_line(&self, kind: Kind, width: usize) -> Line<'static> {
        let p = theme::get();
        let (shown, small) = self.list.group(&self.config.home, kind);
        let all: Vec<&Item> = shown.iter().chain(&small).copied().collect();
        let marked: Vec<&Item> = all.iter().filter(|i| self.list.marks.contains(&i.path)).copied().collect();
        let arrow = if self.list.is_folded(kind) { "▸" } else { "▾" };
        let mut line = vec![
            format!(" {arrow} ").fg(p.muted),
            kind.label().fg(p.text).bold(),
            format!("  {}", all.len()).fg(p.muted),
        ];
        if !marked.is_empty() {
            line.push(format!("   {} marked · {}", marked.len(), human(List::total(&marked))).fg(p.mint));
        }
        ends(line, vec![format!("{} ", right(&human(List::total(&all)), SIZE)).fg(p.text).bold()], width)
    }

    fn mark(&self, i: &Item, marked: bool) -> Span<'static> {
        let p = theme::get();
        match (i.in_use, marked) {
            (true, _) => "  –  ".fg(p.muted),
            (_, true) => " [✓] ".fg(if i.safe { p.mint } else { p.gold }).bold(),
            _ => " [ ] ".fg(p.muted),
        }
    }

    /// The columns at the right of a row.
    fn item_end(&self, i: &Item, biggest: u64, growth: bool, width: usize) -> Vec<Span<'static>> {
        let p = theme::get();
        let state = state(i);
        let mut end = vec![
            if i.warnings.is_empty() { "   ".into() } else { " ! ".fg(p.red).bold() },
            " ".repeat(6usize.saturating_sub(state.width())).into(),
            state,
        ];
        if growth && width >= 74 {
            let g = grown(i).unwrap_or_default();
            end.extend([" ".repeat(8usize.saturating_sub(g.width())).into(), g]);
        }
        end.push(right(&age_of(i.changed), AGE).fg(p.muted));
        if width >= 90 {
            end.push(format!("  {}", left(&bar(i.size.unwrap_or(0), biggest, BAR), BAR)).fg(p.blue));
        }
        end.push(right(&size_of(i), SIZE).fg(if i.in_use { p.muted } else { p.text }).bold());
        end.push(" ".into());
        end
    }

    fn item_line(
        &self,
        i: &Item,
        path: String,
        longest: usize,
        end: Vec<Span<'static>>,
        width: usize,
        on: bool,
    ) -> Line<'static> {
        let p = theme::get();
        let mut line = vec![self.mark(i, self.list.marks.contains(&i.path))];
        let room = width.saturating_sub(5 + widths(&end));
        let used = path.width();
        if i.in_use {
            line.push(path.fg(p.muted));
        } else {
            line.extend(path_spans(path, i.kind == Kind::Build));
        }
        if on {
            line[2..].iter_mut().take(1).for_each(|s| s.style = s.style.fg(p.mint).bold());
        }
        // The note fills what the path leaves, if that is enough to read it.
        let start = longest.min(room * 3 / 5).max(used) + 2;
        if room >= start + 10 {
            let note = i.note.split(';').next().unwrap_or_default();
            line.push(" ".repeat(start - used).into());
            line.push(fit(note, room - start, false).fg(p.muted));
        }
        ends(line, end, width)
    }

    /// The name of a path in full, broken into lines, and what is above it.
    fn title(&self, path: &Path, width: usize) -> Vec<Line<'static>> {
        let p = theme::get();
        let shown = short(&self.config.home, path);
        let (above, name) = shown.rsplit_once('/').map_or(("", shown.as_str()), |(a, n)| (a, n));
        let mut v: Vec<_> = broken(name, width).into_iter().map(|l| Line::from(l.fg(p.mint).bold())).collect();
        if !above.is_empty() {
            v.extend(broken(&format!("in {above}"), width).into_iter().map(|l| Line::from(l.fg(p.muted))));
        }
        v
    }

    pub fn details(&self, i: &Item, area: Rect) -> Vec<Line<'static>> {
        let p = theme::get();
        let (width, tall) = (area.width as usize, area.height > 10);
        let mut v = self.title(&i.path, width);
        if tall {
            v.push(Line::default());
        }
        v.push(match (i.in_use, i.safe) {
            (true, _) => Line::from("● In use by a running process, so it stays").fg(p.muted),
            (_, true) => Line::from("● Safe to delete").fg(p.mint),
            _ => Line::from("● Look before deleting").fg(p.gold),
        });
        for w in &i.warnings {
            v.extend(broken(&format!("! {w}"), width).into_iter().map(|l| Line::from(l.fg(p.red))));
        }
        if tall {
            v.push(Line::default());
        }
        if !i.note.is_empty() {
            v.extend(fact_text("What", &i.note, width));
        }
        let within = if i.files > 0 { format!(" in {}", files(i.files)) } else { String::new() };
        v.push(fact("Size", vec![size_of(i).bold(), within.fg(p.muted)]));
        if i.changed > 0 {
            v.push(fact("Changed", vec![ago(i.changed).into()]));
        }
        if let Some(g) = grown(i) {
            v.push(fact("Growth", vec![g, " since the last scan".fg(p.muted)]));
        }
        if !i.restore.is_empty() {
            v.extend(fact_text("Restore", &i.restore, width));
        }
        if let Action::Run { command, root } = &i.action {
            v.extend(fact_text("Runs", &format!("{}{}", if *root { "sudo " } else { "" }, command.join(" ")), width));
        } else if i.root {
            v.push(fact("Owner", vec!["root; deleted through sudo".into()]));
        }
        if tall && !i.top.is_empty() {
            v.extend(contents(&i.top, width));
        }
        v
    }

    fn group_details(&self, kind: Kind, area: Rect) -> Vec<Line<'static>> {
        let p = theme::get();
        let (shown, small) = self.list.group(&self.config.home, kind);
        let all: Vec<&Item> = shown.into_iter().chain(small).collect();
        let mut v = vec![Line::from(kind.label().fg(p.mint).bold())];
        v.extend(wrapped(about(kind), area.width as usize).into_iter().map(|l| Line::from(l.fg(p.muted))));
        v.push(Line::default());
        type Test = fn(&Item) -> bool;
        let parts: [(&str, Color, Test); 3] = [
            ("Safe", p.mint, |i| i.safe && !i.in_use),
            ("Review", p.gold, |i| !i.safe && !i.in_use),
            ("In use", p.muted, |i| i.in_use),
        ];
        for (name, color, is) in parts {
            let some: Vec<&Item> = all.iter().filter(|i| is(i)).copied().collect();
            if !some.is_empty() {
                let size = right(&human(List::total(&some)), 6).fg(color).bold();
                v.push(fact(name, vec![size, format!("   {}", some.len()).fg(p.muted)]));
            }
        }
        v
    }

    fn draw_disk(&mut self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        if let Some((files, bytes)) = self.explore.progress() {
            let area = inset(area, 2, 1);
            let base = short(&self.config.home, &self.explore.base);
            put(f, row(area, 0), Line::from(vec!["Measuring ".into(), base.bold()]));
            put(f, row(area, 1), format!("{files} files · {}", human(bytes)).fg(p.mint));
            let mut buttons = Buttons { room: row(area, 3), targets: &self.targets };
            buttons.add(f, "Esc", "Stop", Look::Plain, KeyCode::Esc);
            return;
        }
        let Some(here) = self.explore.here() else {
            let area = inset(area, 2, 1);
            put(f, area, "Not measured.".fg(p.muted));
            let mut buttons = Buttons { room: row(area, 2), targets: &self.targets };
            buttons.add(f, "r", "Measure", Look::Plain, KeyCode::Char('r'));
            return;
        };
        if !self.explore.as_list {
            return self.draw_map(f, area);
        }
        let folder = self.explore.folder();
        let (area, side) = Self::split(f, area);
        let width = area.width as usize;
        self.draw_crumbs(f, row(area, 0), &folder);
        let area = Rect { y: area.y + 2.min(area.height), height: area.height.saturating_sub(2), ..area };

        let children = self.explore.children();
        let at = self.explore.cursor();
        let first = self.disk_view.first(&folder, children.len(), at, area.height);
        let biggest = children.iter().map(|n| n.size).max().unwrap_or(0);
        if children.is_empty() {
            put(f, area, "  Empty.".fg(p.muted));
        }
        for (n, node) in children.iter().enumerate().skip(first).take(area.height as usize) {
            let place = row(area, (n - first) as u16);
            fill(f, place, if n == at { p.selected } else { p.base });
            self.targets.add(place, Hit::Row(n));
            if node.is != Is::Small {
                self.targets.add(Rect { width: 5.min(place.width), ..place }, Hit::Mark(n));
            }
            put(f, place, self.node_line(node, &folder.join(&node.name), here.size, biggest, width, n == at));
        }
        scrollbar(f, area, children.len(), first);

        let (Some(side), Some(node)) = (side, children.get(at)) else { return };
        let path = folder.join(&node.name);
        let lines = match self.list.get(&path) {
            Some(i) if node.is != Is::Small => self.details(i, side),
            _ => self.node_details(node, &path, side),
        };
        f.render_widget(Paragraph::new(lines), side);
    }

    /// The path of the folder on screen, each part of which can be clicked.
    pub fn draw_crumbs(&self, f: &mut Frame, area: Rect, folder: &Path) {
        let p = theme::get();
        let mut buttons = Buttons { room: area, targets: &self.targets };
        let (list, by_age) = (self.explore.as_list, self.explore.by_age);
        let sort = match (list, by_age) {
            (true, true) => "Oldest first",
            (true, false) => "Largest first",
            (false, true) => "Colour: age",
            (false, false) => "Colour: deletable",
        };
        let look = if self.explore.by_age { Look::On } else { Look::Plain };
        if area.width >= 60 {
            buttons.add_right(f, "r", "Rescan", Look::Plain, KeyCode::Char('r'));
            buttons.add_right(f, "s", sort, look, KeyCode::Char('s'));
        }
        if area.width >= 80 && !list {
            let look = if self.explore.zoom > 0 { Look::On } else { Look::Plain };
            buttons.add_right(f, "+", "Larger", look, KeyCode::Char('+'));
            if self.explore.zoom > 0 {
                buttons.add_right(f, "-", "Smaller", Look::Plain, KeyCode::Char('-'));
            }
        }
        if area.width >= 30 {
            buttons.add_right(f, "m", if list { "Map" } else { "List" }, Look::Plain, KeyCode::Char('m'));
        }
        let room = Rect { x: buttons.room.x + 1, width: buttons.room.width.saturating_sub(1), ..area };
        let mut parts: Vec<(String, PathBuf)> = vec![];
        let mut path = PathBuf::new();
        for c in folder.components() {
            path.push(c);
            parts.push((c.as_os_str().to_string_lossy().into_owned(), path.clone()));
        }
        // The last names matter most.
        let wide = |parts: &[(String, PathBuf)]| parts.iter().map(|(n, _)| n.width() + 3).sum::<usize>();
        let mut from = 0;
        while from + 1 < parts.len() && wide(&parts[from..]) > room.width as usize {
            from += 1;
        }
        let mut x = room.x;
        for (n, (name, path)) in parts.iter().enumerate().skip(from) {
            let last = n + 1 == parts.len();
            let name = fit(name, (room.right() - x) as usize, false);
            let place = Rect { x, width: name.width() as u16, ..room };
            put(f, place, if last { name.fg(p.mint).bold() } else { name.fg(p.text) });
            self.targets.add(place, Hit::Folder(path.clone()));
            x += place.width;
            if !last {
                let place = Rect { x, width: 3.min(room.right() - x), ..room };
                put(f, place, " › ".fg(p.muted));
                x += place.width;
            }
        }
    }

    fn node_line(&self, node: &Node, path: &Path, whole: u64, biggest: u64, width: usize, on: bool) -> Line<'static> {
        let p = theme::get();
        let known = (node.is != Is::Small).then(|| self.list.get(path)).flatten();
        let marked = node.is != Is::Small && path.ancestors().any(|a| self.list.marks.contains(a));
        let mut end = vec![right(&age_of(node.changed), AGE).fg(p.muted)];
        if width >= 64 {
            end.push(format!("  {}", left(&bar(node.size, biggest, BAR), BAR)).fg(p.blue));
            end.push(format!("{:>4}%", node.size * 100 / whole.max(1)).fg(p.muted));
        }
        end.push(format!("{} ", right(&human(node.size), SIZE)).bold());

        let mark = match known {
            _ if node.is == Is::Small => "     ".into(),
            Some(i) => self.mark(i, marked),
            None if marked => " [✓] ".fg(p.gold).bold(),
            None => " [ ] ".fg(p.muted),
        };
        let mut notes = vec![];
        let (name, color) = match node.is {
            Is::Dir => (format!("{}/", node.name), p.text),
            Is::File => (node.name.clone(), p.text),
            Is::Link => (node.name.clone(), p.muted),
            Is::Small => (scan::small(node.files), p.muted),
            Is::Mount | Is::Denied => (format!("{}/", node.name), p.muted),
        };
        match node.is {
            Is::Link => notes.push("  link".fg(p.muted)),
            Is::Mount => notes.push("  another filesystem".fg(p.muted)),
            Is::Denied => notes.push("  not readable".fg(p.red)),
            _ => {}
        }
        if let Some(i) = known {
            notes.extend(["  ".into(), state(i)]);
        } else if node.is == Is::Dir {
            let is = |i: &&Item| i.deletes() && i.safe && !i.in_use && i.path.starts_with(path);
            let inside: Vec<&Item> = self.list.items.iter().filter(is).collect();
            let size = List::total(&inside);
            if size >= 1 << 20 {
                notes.push(format!("  {} safe inside", human(size)).fg(p.mint));
            }
        }
        let room = width.saturating_sub(5 + widths(&end));
        if widths(&notes) + name.width().min(12) > room {
            notes.clear();
        }
        let name = fit(&name, room - widths(&notes), false);
        let mut line = vec![mark, if on { name.fg(p.mint).bold() } else { name.fg(color) }];
        line.extend(notes);
        ends(line, end, width)
    }

    pub fn node_details(&self, node: &Node, path: &Path, area: Rect) -> Vec<Line<'static>> {
        let p = theme::get();
        let (width, tall) = (area.width as usize, area.height > 10);
        let mut v = if node.is == Is::Small {
            vec![Line::from(scan::small(node.files).fg(p.mint).bold())]
        } else {
            self.title(path, width)
        };
        if tall {
            v.push(Line::default());
        }
        v.push(fact("Size", vec![human(node.size).bold(), format!(" in {}", files(node.files)).fg(p.muted)]));
        if node.changed > 0 {
            v.push(fact("Changed", vec![ago(node.changed).into()]));
        }
        if tall && !node.children.is_empty() {
            let name = |c: &Node| if c.is == Is::Small { scan::small(c.files) } else { c.name.clone() };
            let parts: Vec<_> = node.children.iter().take(14).map(|c| (name(c), c.size)).collect();
            v.extend(contents(&parts, width));
        }
        v
    }

    fn draw_history(&mut self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let tall = area.height > 16;
        let [chart, _, area] = Layout::vertical([
            Constraint::Length(if tall { 9 } else { 0 }),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(area);
        if tall {
            fill(f, chart, p.side);
            self.draw_days(f, inset(chart, 2, 1));
        }
        let width = area.width as usize;
        let mut runs: Vec<Run> = vec![];
        for r in &self.history {
            // Newest first; deletions within ten minutes are one run.
            match runs.last_mut() {
                Some((time, rs)) if *time - r.time < 600 => {
                    *time = r.time;
                    rs.push(r);
                }
                _ => runs.push((r.time, vec![r])),
            }
        }
        let mut lines = vec![];
        for (time, rs) in &mut runs {
            rs.sort_by_key(|r| std::cmp::Reverse(r.size));
            let minutes = (now() - *time) / 60;
            let when = match minutes {
                0 => "Just now".into(),
                m if m < 60 => format!("{m} min ago"),
                m if m < 1440 => format!("{} h ago", m / 60),
                _ => ago(*time),
            };
            let end = |size: u64| format!("{} ", right(&human(size), SIZE));
            let head = vec!["  ".into(), when.bold(), format!("  {}", rs.len()).fg(p.muted)];
            let total = rs.iter().map(|r| r.size).sum();
            lines.push(ends(head, vec![end(total).fg(p.mint).bold()], width).bg(p.side));
            for r in rs.iter().take(8) {
                let path = fit_path(&short(&self.config.home, &r.path), width.saturating_sub(SIZE + 6));
                let mut line = vec!["    ".into()];
                line.extend(path_spans(path, false));
                lines.push(ends(line, vec![end(r.size).fg(p.muted)], width));
            }
            if rs.len() > 8 {
                let rest = rs[8..].iter().map(|r| r.size).sum();
                let more = format!("    {} more", rs.len() - 8).fg(p.muted);
                lines.push(ends(vec![more], vec![end(rest).fg(p.muted)], width));
            }
        }
        if lines.is_empty() {
            lines.push(Line::from("  Nothing deleted yet.".fg(p.muted)));
        }
        let len = lines.len();
        self.history_scroll = self.history_scroll.min(len.saturating_sub(area.height as usize));
        f.render_widget(Paragraph::new(lines).scroll((self.history_scroll as u16, 0)), area);
        scrollbar(f, area, len, self.history_scroll);
    }

    /// What the disk held on each day.
    fn draw_days(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let total: u64 = self.history.iter().map(|r| r.size).sum();
        let freed = vec![human(total).fg(p.mint).bold(), " freed so far".fg(p.muted)];
        let days = &self.state.days;
        let (Some(oldest), Some(last)) = (days.first(), days.last()) else { return };
        let mut head = vec![human(self.disk.used).bold(), " used now".fg(p.muted)];
        let span = last.day - oldest.day;
        if span > 0 {
            let (was, is) = (oldest.used, last.used);
            let by = human(is.abs_diff(was));
            head.push(if is >= was { format!("   +{by}").fg(p.gold) } else { format!("   -{by}").fg(p.mint) });
            head.push(format!(" in {span} days").fg(p.muted));
        }
        put(f, row(area, 0), ends(head, freed, area.width as usize));
        if span == 0 {
            put(f, row(area, 2), "Scan again on another day to see how usage changes.".fg(p.muted));
            return;
        }
        // One bar for each day; a day without a scan repeats the one before.
        let (bottom, plot) = (row(area, area.height - 1), row(area, 2));
        let height = (area.height - 3) as u64;
        let step = (area.width as i64 / (span + 1)).clamp(1, 6);
        let count = (i64::from(area.width) / step).min(span + 1);
        let on = |day: i64| days.iter().rev().find(|d| d.day <= day).map_or(0, |d| d.used);
        let used: Vec<u64> = (last.day - count + 1..=last.day).map(on).collect();
        // From zero the changes would not show.
        let (low, high) = (used.iter().min().copied().unwrap_or(0), used.iter().max().copied().unwrap_or(0));
        let low = low.saturating_sub((high - low) / 2 + 1);
        let body = (step - i64::from(step > 1)) as usize;
        for y in 0..height {
            let from = (height - 1 - y) * 8;
            let mut line = String::new();
            for u in &used {
                let eighths = ((u - low) as f64 / (high - low) as f64 * (height * 8) as f64).round() as u64;
                let block = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][eighths.saturating_sub(from).min(8) as usize];
                line.extend(std::iter::repeat_n(block, body));
                line.extend(std::iter::repeat_n(' ', step as usize - body));
            }
            put(f, Rect { y: plot.y + y as u16, ..plot }, line.fg(p.blue));
        }
        let (from, to) = (format!("{}d ago", count - 1), "last scan");
        let gap = (count * step) as usize;
        put(
            f,
            bottom,
            format!("{from}{}", right(to, gap.saturating_sub(from.len() + 1).max(to.len() + 2))).fg(p.muted),
        );
    }

    fn draw_confirm(&mut self, f: &mut Frame) {
        let p = theme::get();
        let home = &self.config.home;
        let marked = self.list.marked();
        let (mut review, mut safe): (Vec<_>, Vec<_>) = marked.iter().copied().partition(|i| !i.safe);
        let by_size = |i: &&Item| std::cmp::Reverse(i.size);
        review.sort_by_key(by_size);
        safe.sort_by_key(by_size);
        let (count, total) = self.marked_size();
        let wide = 100.min(f.area().width);
        let width = (wide as usize).saturating_sub(6);
        let line = |i: &Item| {
            let path = match &i.action {
                Action::Run { command, .. } => vec![command.join(" ").into()],
                Action::Delete => {
                    path_spans(fit_path(&short(home, &i.path), width.saturating_sub(SIZE + 3)), i.kind == Kind::Build)
                }
            };
            let mut line = vec!["  ".into()];
            line.extend(path);
            ends(line, vec![right(&size_of(i), SIZE).into()], width)
        };
        let mut lines = vec![];
        // What needs a look comes first.
        for (items, title, color) in [(&review, "Look at these first", p.gold), (&safe, "Safe", p.mint)] {
            if items.is_empty() {
                continue;
            }
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            let size = items.iter().filter_map(|i| i.size).sum();
            lines.push(ends(
                vec![title.fg(color).bold(), format!("  {}", items.len()).fg(p.muted)],
                vec![human(size).fg(color).bold()],
                width,
            ));
            for i in items {
                lines.push(line(i));
                let warn = |w: &String| Line::from(format!("  ! {}", fit(w, width.saturating_sub(4), false)).fg(p.red));
                lines.extend(i.warnings.iter().map(warn));
            }
        }
        let sudo = marked.iter().any(|i| i.root);
        let height = (lines.len() + 7).min(f.area().height as usize) as u16;
        let area = dialog(f, &self.targets, wide, height, p.red);
        put(
            f,
            row(area, 0),
            format!("Delete {count} {}, {}?", if count == 1 { "item" } else { "items" }, human(total)).bold(),
        );
        let note =
            if sudo { "This cannot be undone. Some are deleted through sudo." } else { "This cannot be undone." };
        put(f, row(area, 1), note.fg(p.muted));
        let list = Rect { y: area.y + 3.min(area.height), height: area.height.saturating_sub(5), ..area };
        let len = lines.len();
        let Mode::Confirm { scroll } = &mut self.mode else { return };
        *scroll = (*scroll).min(len.saturating_sub(list.height as usize));
        let scroll = *scroll;
        f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), list);
        scrollbar(f, Rect { width: list.width + 2, ..list }.intersection(f.area()), len, scroll);
        if area.height > 2 {
            let mut buttons = Buttons { room: row(area, area.height - 1), targets: &self.targets };
            buttons.add_right(f, "y", &format!("Delete {}", human(total)), Look::Danger, KeyCode::Char('y'));
            buttons.add(f, "n", "Cancel", Look::Plain, KeyCode::Char('n'));
        }
    }

    fn draw_removing(&self, f: &mut Frame) {
        let p = theme::get();
        let Mode::Removing(r) = &self.mode else { return };
        let area = dialog(f, &self.targets, 80, 9, p.mint);
        let width = area.width as usize;
        let head = vec!["Deleting".bold(), format!("  {} of {}", r.at, r.count).fg(p.muted)];
        let size = vec![human(r.done).fg(p.mint).bold(), format!(" of {}", human(r.total)).fg(p.muted)];
        put(f, row(area, 0), ends(head, size, width));
        put(f, row(area, 2), Line::from(gauge(r.done, r.total, width, p.mint).to_vec()));
        put(f, row(area, 3), fit_path(&short(&self.config.home, &r.path), width).fg(p.muted));
        if r.cancel.load(Relaxed) {
            put(f, row(area, 6), "Stopping…".fg(p.muted));
        } else {
            let mut buttons = Buttons { room: row(area, 6), targets: &self.targets };
            buttons.add(f, "Esc", "Stop", Look::Plain, KeyCode::Esc);
        }
    }

    fn draw_help(&self, f: &mut Frame) {
        let p = theme::get();
        let groups: [(&str, Keys); 4] = [
            (
                "Move",
                &[
                    ("↑ ↓  j k", "one row"),
                    ("g G", "first and last row"),
                    ("[ ]", "previous and next group"),
                    ("→ ←", "look inside, go back; fold a group"),
                    ("1 2 3  Tab", "Clean, Disk, History"),
                    ("Enter ⌫", "on the map: into a folder and out; arrows go to what is beside"),
                ],
            ),
            (
                "Mark and delete",
                &[
                    ("space", "mark a row, or all that is safe in a group"),
                    ("v", "begin a range; space marks it"),
                    ("a", "mark all shown that is safe"),
                    ("u", "unmark all"),
                    ("d", "delete the marked, after one question"),
                ],
            ),
            (
                "Show",
                &[
                    ("/", "find by path or note"),
                    ("m", "the Disk tab as a map or as a list"),
                    ("+ -", "a larger map, that scrolls, with more names; a smaller one"),
                    ("s", "change the order, or the colours of the map"),
                    ("o", "only what is untouched for 7, 30 or 90 days"),
                    ("z", "also what is below 1M"),
                    ("r", "measure again"),
                    ("~", "home, in the Disk tab"),
                    ("S", "sudo password, for folders of root"),
                ],
            ),
            (
                "Signs",
                &[
                    ("!", "look first, such as at unpushed git work"),
                    ("+1.2G", "grown since the scan of an earlier day"),
                ],
            ),
        ];
        let column = |groups: &[(&str, Keys)], gap: bool| {
            let mut lines = vec![];
            for (n, (title, keys)) in groups.iter().enumerate() {
                if gap && n > 0 {
                    lines.push(Line::default());
                }
                lines.push(Line::from((*title).to_owned().fg(p.mint).bold()));
                let key = |(k, what): &(&str, &'static str)| {
                    Line::from(vec![left(k, 12).fg(p.blue).bold(), Span::from(*what)])
                };
                lines.extend(keys.iter().map(key));
            }
            lines
        };
        let hint = "Everything can be clicked. A double click opens, a right click marks; the wheel scrolls.";
        let all = f.area();
        let one = column(&groups, true);
        // A low screen gets two columns, or no empty rows when it is narrow too.
        let columns = match all.height as usize >= one.len() + 4 {
            true => vec![one],
            false if all.width >= 124 => vec![column(&groups[..2], true), column(&groups[2..], true)],
            false => vec![column(&groups, false)],
        };
        let high = columns.iter().map(Vec::len).max().unwrap_or(0) as u16;
        let width = if columns.len() == 2 { 124 } else { 76 };
        let area = dialog(f, &self.targets, width, high + 4, p.mint);
        let parts = Layout::horizontal(vec![Constraint::Fill(1); columns.len()]).split(area);
        for (lines, part) in columns.into_iter().zip(parts.iter()) {
            f.render_widget(Paragraph::new(lines), *part);
        }
        if area.height > high {
            put(f, row(area, area.height - 1), hint.fg(p.muted));
        }
        // A click anywhere closes it, as any key does.
        self.targets.add(f.area(), Hit::Key(KeyCode::Esc));
    }
}

/// Breaks a sentence between words.
fn wrapped(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("never empty");
        if line.is_empty() {
            *line = word.into();
        } else if line.width() + 1 + word.width() <= width {
            *line = format!("{line} {word}");
        } else {
            lines.push(word.into());
        }
    }
    lines
}

fn about(kind: Kind) -> &'static str {
    match kind {
        Kind::Build => {
            "Folders that a build or an install made in a project. Those with files tracked by git are left out."
        }
        Kind::Cache => "Folders that programs fill again when they need to.",
        Kind::Installed => "Versions of languages, models and virtual machines. Look which ones you still use.",
        Kind::System => "What package managers and services keep, freed by their own commands.",
        Kind::Stray => "Logs left in home, old downloads, and what lies in folders the configuration names.",
        Kind::Extra => "Paths that the configuration names.",
        Kind::Picked => "Marked in the Disk tab.",
    }
}
