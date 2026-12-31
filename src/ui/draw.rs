//! The views. Nothing here changes what the app knows, apart from keeping a scroll position in range.
mod clean;
mod dialogs;
mod disk;
mod history;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::controls;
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
        self.place.set(None);
        fill(f, f.area(), p.base);
        let notes = (self.errors.len() as u16).min(4);
        let diagnostics = matches!(self.tab, Tab::Health | Tab::Benchmark);
        let disk_rows = if diagnostics { u16::from(f.area().height > 16) } else { 2 };
        let [head, disk, body, errors, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(disk_rows),
            Constraint::Min(1),
            Constraint::Length(notes),
            Constraint::Length(1),
        ])
        .areas(f.area());
        self.draw_head(f, head);
        if !diagnostics {
            self.draw_disk_use(f, disk);
        }
        match self.tab {
            Tab::Clean => self.draw_clean(f, body),
            Tab::Disk => self.draw_disk(f, body),
            Tab::History => self.draw_history(f, body),
            Tab::Health => self.draw_health(f, body),
            Tab::Benchmark => self.bench.draw(f, body, &self.targets),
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
    fn draw_hover(&mut self, f: &mut Frame) {
        // Help uses the entire screen as a click-to-close target.
        if self.drag.is_none() && !matches!(self.mode, Mode::Help) {
            self.feedback.draw(f, &self.targets, self.mouse);
        }
    }

    fn draw_head(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        fill(f, area, p.side);
        let mut x = area.x;
        let tabs = [
            ("Clean", Tab::Clean, '1'),
            ("Disk", Tab::Disk, '2'),
            ("History", Tab::History, '3'),
            ("Health", Tab::Health, '4'),
            ("Benchmark", Tab::Benchmark, '5'),
        ];
        // Spend spare cells on padding before falling back to shorter names.
        let names = match area.width {
            36.. => tabs.map(|(name, _, _)| name),
            27.. => ["Clean", "Disk", "Log", "Health", "Test"],
            _ => ["1", "2", "3", "4", "5"],
        };
        let used = names.iter().map(|name| name.width() as u16).sum::<u16>();
        let pad = (area.width.saturating_sub(used) / tabs.len() as u16).min(4);
        if pad == 1 && area.width > used + 5 {
            x += 1;
        }
        for ((_, tab, key), name) in tabs.into_iter().zip(names) {
            let width = (name.width() as u16 + pad).min(area.right() - x);
            let place = Rect { x, width, ..area };
            controls::tab(f, place, name, tab == self.tab);
            if !self.bench.modal() {
                self.targets.add(place, Hit::Key(KeyCode::Char(key)));
            }
            x += width;
        }
        let rest = Rect { x, width: area.right() - x, ..area };
        let mut text = if self.tab == Tab::Benchmark {
            vec!["File benchmark  ".fg(p.muted)]
        } else if self.tab == Tab::Health {
            let count = self.health.as_ref().map_or(0, |h| h.devices.len());
            let noun = if count == 1 { "drive" } else { "drives" };
            let mut spans = vec![format!("{count} {noun} ").fg(p.text).bold()];
            if let Some(stall) = self.health.as_ref().and_then(|h| h.io_stall_percent_60s)
                && rest.width >= 39
            {
                spans.push(format!(" ·  I/O pressure (1m) {stall:.2}% ").fg(p.muted));
            }
            spans
        } else {
            let d = &self.disk;
            vec![human(d.free).fg(p.text).bold(), format!(" free of {} ", human(d.total)).fg(p.muted)]
        };
        if self.busy() && !matches!(self.mode, Mode::Removing(_)) {
            let spin = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'][self.tick % 10];
            let what = match self.explore.progress() {
                _ if self.bench.running() => "Benchmarking".into(),
                _ if self.smartctl.loading() || self.bench.fio.loading() => "Preparing Nix shell".into(),
                _ if self.checking.is_some() => "Checking drives".into(),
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
        if self.tab == Tab::Benchmark {
            self.bench.foot(f, buttons);
            return;
        }
        if self.tab == Tab::Health {
            buttons.add_right(f, "q", "Quit", Look::Plain, key('q'));
            buttons.add_right(f, "?", "Keys", Look::Plain, key('?'));
            if self.smartctl.loading() {
                buttons.add(f, "Esc", "Cancel", Look::On, KeyCode::Esc);
            } else if self.checking.is_none() {
                if self.smartctl.can_request() {
                    buttons.add(f, "n", "Use nix shell", Look::On, key('n'));
                }
                buttons.add(f, "r", "Refresh", Look::Plain, key('r'));
                if self.smartctl.message().is_none() {
                    buttons.add(f, "S", "Check with sudo", Look::On, key('S'));
                }
            }
            if self.health.as_ref().is_some_and(|h| !h.devices.is_empty()) {
                buttons.add(f, "a", "ALL", Look::Plain, key('a'));
                buttons.add(f, "Space", self.health_flow.fold_action(self.health_scroll), Look::Plain, key(' '));
                if buttons.room.width >= 34 {
                    buttons.add(f, "[", "Prev section", Look::Plain, key('['));
                    buttons.add(f, "]", "Next section", Look::Plain, key(']'));
                }
                if buttons.room.width >= 18 {
                    buttons.add(f, "↑", "Prev", Look::Plain, KeyCode::Up);
                    buttons.add(f, "↓", "Next", Look::Plain, KeyCode::Down);
                }
            }
            if self.health_more && buttons.room.width >= 22 {
                buttons.add(f, "PgUp", "Up", Look::Plain, KeyCode::PageUp);
                buttons.add(f, "PgDn", "Down", Look::Plain, KeyCode::PageDown);
            }
            return;
        }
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
        if self.pane_hidden() {
            buttons.add_right(f, "p", "Details", Look::Plain, key('p'));
        }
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
            Tab::History | Tab::Health | Tab::Benchmark => {}
        }
        if count > 0 {
            buttons.add(f, "u", "Unmark all", Look::Plain, key('u'));
        }
    }
}

/// Breaks a sentence between words.
pub(super) fn wrapped(text: &str, width: usize) -> Vec<String> {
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
