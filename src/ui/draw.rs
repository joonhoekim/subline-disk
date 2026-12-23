//! Drawing only: nothing here changes what the app knows, apart from clamping a scroll position.

use std::path::Path;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Sparkline, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::list::{List, Row, Sort};
use super::{App, Mode, Tab};
use crate::model::{Action, Item, Kind, age, days_since, human, now, short};
use crate::walk::Is;
use crate::{root, scan};

const ACCENT: Color = Color::Cyan;
const SAFE: Color = Color::Green;
const REVIEW: Color = Color::Yellow;
const DIM: Style = Style::new().add_modifier(Modifier::DIM);

/// Cuts text to a width in cells, at the front when `tail`: the end of a path tells more.
fn fit(text: &str, width: usize, tail: bool) -> String {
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
fn fit_path(path: &str, width: usize) -> String {
    let cut = fit(path, width, true);
    match cut.strip_prefix('…').and_then(|rest| rest.find('/').map(|i| &rest[i..])) {
        Some(whole) if whole.len() > 1 && cut != path => format!("…{whole}"),
        _ => cut,
    }
}

fn right(text: &str, width: usize) -> String {
    format!("{}{text}", " ".repeat(width.saturating_sub(text.width())))
}

fn left(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

/// A bar with eighths of a cell.
fn bar(part: u64, whole: u64, width: usize) -> String {
    let eighths = if whole == 0 { 0 } else { (part as f64 / whole as f64 * width as f64 * 8.0).round() as usize };
    let (full, rest) = (eighths.min(width * 8) / 8, eighths.min(width * 8) % 8);
    let mut s = "█".repeat(full);
    if rest > 0 {
        s.push(['▏', '▎', '▍', '▌', '▋', '▊', '▉'][rest - 1]);
    }
    left(&s, width)
}

fn size_of(i: &Item) -> String {
    i.size.map_or("…".into(), human)
}

/// `+1.2G`, or nothing for a change too small to matter.
fn grown(i: &Item) -> Option<Span<'static>> {
    let by = i.grown().filter(|g| g.unsigned_abs() >= 1 << 20)?;
    let text = human(by.unsigned_abs());
    Some(if by > 0 { format!("+{text}").fg(Color::Red) } else { format!("-{text}").fg(SAFE) })
}

impl App {
    pub(super) fn draw(&mut self, f: &mut Frame) {
        let errors = (self.errors.len() as u16).min(4);
        let [tabs, gauge, _, body, errs, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(errors),
            Constraint::Length(1),
        ])
        .areas(f.area());
        self.draw_tabs(f, tabs);
        self.draw_gauge(f, gauge);
        match self.tab {
            Tab::Clean => self.draw_clean(f, body),
            Tab::Disk => self.draw_disk(f, body),
            Tab::History => self.draw_history(f, body),
        }
        let shown: Vec<_> = self.errors.iter().rev().take(4).map(|e| Line::from(format!(" {e}")).red()).collect();
        f.render_widget(Paragraph::new(shown), errs);
        f.render_widget(self.keys(), foot);
        match self.mode {
            Mode::Help => draw_help(f),
            Mode::Confirm { .. } => self.draw_confirm(f),
            Mode::Removing(_) => self.draw_removing(f),
            _ => {}
        }
    }

    fn draw_tabs(&self, f: &mut Frame, area: Rect) {
        let mut line = vec![" subline-disk ".bold().fg(ACCENT), " ".into()];
        let tabs = [(Tab::Clean, "Clean"), (Tab::Disk, "Disk"), (Tab::History, "History")];
        for (n, (tab, name)) in tabs.into_iter().enumerate() {
            let label = format!(" {} {name} ", n + 1);
            line.push(if tab == self.tab { label.reversed() } else { label.dim() });
        }
        if self.busy() && !matches!(self.mode, Mode::Removing(_)) {
            let spin = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'][self.tick % 10];
            let what = match self.explore.progress() {
                Some((files, bytes)) => format!("{files} files · {}", human(bytes)),
                None => "measuring".into(),
            };
            line.push(format!("  {spin} {what}").fg(ACCENT));
        }
        f.render_widget(Line::from(line), area);
    }

    fn draw_gauge(&self, f: &mut Frame, area: Rect) {
        let marked = self.list.marked();
        let chosen: u64 = marked.iter().filter_map(|i| i.size).sum::<u64>().min(self.disk.used);
        let mut text = vec![Span::from(format!(" {} / {}", human(self.disk.used), human(self.disk.total)))];
        if marked.is_empty() {
            text.push(format!(" · {} free", human(self.disk.free)).dim());
        } else {
            text.push(format!(" · {} marked, {}", marked.len(), human(chosen)).fg(ACCENT).bold());
            text.push(format!(" → {} free", human(self.disk.free + chosen)).fg(SAFE));
        }
        if self.freed > 0 {
            text.push(format!(" · {} freed", human(self.freed)).fg(SAFE));
        }
        let text = Line::from(text);
        let width = (area.width as usize).saturating_sub(text.width() + 2).min(50);
        let cells = |n: u64| {
            if self.disk.total == 0 { 0 } else { (n as f64 / self.disk.total as f64 * width as f64).round() as usize }
        };
        let used = cells(self.disk.used).min(width);
        // A small choice still shows.
        let gone = if marked.is_empty() { 0 } else { cells(chosen).clamp(1, used.max(1)) }.min(used);
        let full = self.disk.free < self.disk.total / 10;
        let mut line = vec![
            Span::from(" "),
            "█".repeat(used - gone).fg(if full { Color::Red } else { Color::Blue }),
            "▒".repeat(gone).fg(ACCENT),
            "░".repeat(width - used).dim(),
        ];
        line.extend(text.spans);
        f.render_widget(Line::from(line), area);
    }

    fn keys(&self) -> Line<'static> {
        if matches!(self.mode, Mode::Search) {
            return Line::from(vec![
                " / ".bold().fg(ACCENT),
                self.list.query.clone().into(),
                "▏".fg(ACCENT),
                "   Enter keep · Esc clear".dim(),
            ]);
        }
        let mut keys = match self.tab {
            Tab::Clean if self.list.anchor.is_some() => {
                vec![("j/k", "range"), ("space", "mark range"), ("Esc", "cancel")]
            }
            Tab::Clean => vec![
                ("space", "mark"),
                ("a", "all safe"),
                ("d", "delete"),
                ("→", "look inside"),
                ("/", "find"),
                ("s", "sort"),
                ("o", "older"),
            ],
            Tab::Disk => vec![
                ("→ ←", "in · out"),
                ("space", "mark"),
                ("d", "delete"),
                ("s", "sort"),
                ("r", "measure again"),
                ("~", "home"),
            ],
            Tab::History => vec![("j/k", "scroll")],
        };
        if root::locked() {
            keys.push(("S", "use sudo"));
        }
        keys.extend([("?", "help"), ("q", "quit")]);
        let mut line = vec![Span::from(" ")];
        for (key, what) in keys {
            line.extend([key.bold().fg(ACCENT), format!(" {what}  ").dim()]);
        }
        Line::from(line)
    }

    /// Splits off a pane for details: at the right on a wide screen, below on a tall one.
    fn split(area: Rect) -> (Rect, Option<Rect>) {
        if area.width >= 118 {
            let [a, b] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(46)]).areas(area);
            (a, Some(b))
        } else if area.height >= 18 {
            let [a, b] = Layout::vertical([Constraint::Fill(1), Constraint::Length(7)]).areas(area);
            (a, Some(b))
        } else {
            (area, None)
        }
    }

    fn draw_clean(&self, f: &mut Frame, area: Rect) {
        let home = &self.config.home;
        let (area, side) = Self::split(area);
        let rows = self.list.rows(home);
        let (_, at) = self.list.cursor(&rows);

        let sort = match self.list.sort {
            Sort::Size => "largest first",
            Sort::Oldest => "oldest first",
            Sort::Grown => "most grown first",
            Sort::Name => "by name",
        };
        let mut head = vec![format!(" {sort}").dim()];
        if self.list.min_age > 0 {
            head.push(format!(" · untouched for {} days", self.list.min_age).fg(ACCENT));
        }
        if !self.list.query.is_empty() {
            head.push(format!(" · /{}", self.list.query).fg(ACCENT));
        }
        let [top, area] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        f.render_widget(Line::from(head), top);

        if rows.is_empty() {
            let text = if self.scan.is_some() {
                "Looking…"
            } else if self.list.query.is_empty() && self.list.min_age == 0 {
                "Nothing to clean. Press 2 to look at the disk itself."
            } else {
                "Nothing matches. Esc clears the filter."
            };
            f.render_widget(Paragraph::new(format!(" {text}")).dim(), area);
        }

        let biggest = self.list.items.iter().filter_map(|i| i.size).max().unwrap_or(0);
        // The column takes room only when there is something to say.
        let growth = self.list.items.iter().any(|i| grown(i).is_some());
        let range = self.list.anchor.as_ref().and_then(|a| rows.iter().position(|r| r == a));
        let range = range.map(|a| a.min(at)..=a.max(at));
        for (y, n) in window(rows.len(), at, area.height) {
            let line = match &rows[n] {
                Row::Group(k) => self.group_line(home, *k),
                Row::Small(k) => {
                    let small = self.list.group(home, *k).1;
                    let text = format!(
                        "    {}  {} below 1M (z shows them)",
                        right(&human(List::total(&small)), 6),
                        small.len()
                    );
                    Line::from(text).dim()
                }
                Row::Item(p) => {
                    let Some(i) = self.list.get(p) else { continue };
                    self.item_line(home, i, biggest, growth, area.width as usize)
                }
            };
            let row = Rect { y: area.y + y, height: 1, ..area };
            let marked = range.as_ref().is_some_and(|r| r.contains(&n));
            draw_row(f, row, line, n == at, marked);
        }
        scrollbar(f, area, rows.len(), at);

        if let Some(side) = side {
            let lines = match rows.get(at) {
                Some(Row::Item(p)) => self.list.get(p).map(|i| self.details(i, side)),
                Some(Row::Group(k)) => Some(vec![Line::from(k.label()).bold(), Line::from(about(*k)).dim()]),
                _ => None,
            };
            draw_side(f, side, lines.unwrap_or_default());
        }
    }

    fn group_line(&self, home: &Path, kind: Kind) -> Line<'static> {
        let (shown, small) = self.list.group(home, kind);
        let all: Vec<&Item> = shown.iter().chain(&small).copied().collect();
        let marked = all.iter().filter(|i| self.list.marks.contains(&i.path)).count();
        let arrow = if self.list.is_folded(kind) { "▸" } else { "▾" };
        let mut line = vec![
            format!(" {arrow} {}", kind.label()).bold(),
            format!("  {} · {}", human(List::total(&all)), all.len()).dim(),
        ];
        if marked > 0 {
            line.push(format!(" · {} marked", marked).fg(ACCENT));
        }
        Line::from(line)
    }

    fn item_line(&self, home: &Path, i: &Item, biggest: u64, growth: bool, width: usize) -> Line<'static> {
        let mark = if i.in_use {
            "  - ".dim()
        } else if self.list.marks.contains(&i.path) {
            " [x]".bold().fg(ACCENT)
        } else {
            " [ ]".dim()
        };
        let (state, color) = match (i.in_use, i.safe) {
            (true, _) => ("in use", Color::DarkGray),
            (_, true) => ("safe", SAFE),
            _ => ("review", REVIEW),
        };
        let wide = width >= 84;
        let mut line = vec![mark, format!(" {}", right(&size_of(i), 6)).bold()];
        if wide {
            line.push(format!(" {}", bar(i.size.unwrap_or(0), biggest, 10)).fg(color));
        }
        line.push(format!(" {}", right(&if i.changed > 0 { age(i.changed) } else { String::new() }, 6)).dim());
        if wide && growth {
            let g = grown(i).unwrap_or_default();
            line.push(Span::from(" ".repeat(8usize.saturating_sub(g.width()))));
            line.push(g);
        }
        line.push(format!("  {} ", left(state, 7)).fg(color));
        let used: usize = line.iter().map(Span::width).sum();
        let room = width.saturating_sub(used + 2);
        let path = fit_path(&short(home, &i.path), room);
        let rest = room.saturating_sub(path.width() + 2);
        let warned = if i.warnings.is_empty() { "" } else { " !" };
        line.push(if i.in_use { path.dim() } else { path.into() });
        line.push(warned.bold().fg(Color::Red));
        // The note fills what the path leaves, if that is enough to read it.
        if rest >= 14 && !i.note.is_empty() {
            line.push(format!("  {}", fit(&i.note, rest - 2, false)).dim());
        }
        Line::from(line)
    }

    fn details(&self, i: &Item, area: Rect) -> Vec<Line<'static>> {
        let mut v = vec![Line::from(short(&self.config.home, &i.path)).bold()];
        for w in &i.warnings {
            v.push(Line::from(format!("! {w}")).fg(Color::Red));
        }
        if !i.note.is_empty() {
            v.push(i.note.clone().into());
        }
        let state = match (i.in_use, i.safe) {
            (true, _) => "a running process uses it; it stays".dim(),
            (_, true) => "safe to delete".fg(SAFE),
            _ => "look before deleting".fg(REVIEW),
        };
        v.push(Line::from(state));
        if let Action::Run { command, root } = &i.action {
            v.push(format!("runs: {}{}", if *root { "sudo " } else { "" }, command.join(" ")).into());
        } else if i.root {
            v.push("deleted through sudo".into());
        }
        if !i.restore.is_empty() {
            v.push(format!("to get it back: {}", i.restore).into());
        }
        let mut facts = vec![size_of(i)];
        if i.files > 0 {
            facts.push(format!("{} files", i.files));
        }
        if i.changed > 0 {
            facts.push(format!("last change {}", age(i.changed)));
        }
        let mut line = vec![Span::from(facts.join(" · ")).dim()];
        if let Some(g) = grown(i) {
            line.extend([" · ".dim(), g, " since the last scan".dim()]);
        }
        v.push(Line::from(line));
        // Below the list there is no room for the contents.
        if area.height > 10 && !i.top.is_empty() {
            v.push(Line::default());
            let width = (area.width as usize).saturating_sub(4);
            let max = i.top.first().map_or(0, |t| t.1);
            for (name, size) in &i.top {
                let name = left(&fit(name, width.saturating_sub(17), false), width.saturating_sub(17));
                let line = vec![
                    format!("{} ", right(&human(*size), 6)).dim(),
                    bar(*size, max, 8).fg(Color::Blue),
                    format!(" {name}").into(),
                ];
                v.push(Line::from(line));
            }
        }
        v
    }

    fn draw_disk(&mut self, f: &mut Frame, area: Rect) {
        let home = &self.config.home;
        let [top, area] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        if let Some((files, bytes)) = self.explore.progress() {
            let text = vec![
                Line::from(format!(" Measuring {}", short(home, &self.explore.base))),
                Line::from(format!(" {files} files, {}", human(bytes))).fg(ACCENT),
                Line::from(" Esc stops").dim(),
            ];
            f.render_widget(Paragraph::new(text), area);
            return;
        }
        let Some(here) = self.explore.here() else {
            f.render_widget(Paragraph::new(" Not readable. r measures again.").dim(), area);
            return;
        };
        let folder = self.explore.folder();
        let head = vec![
            format!(" {}", fit_path(&short(home, &folder), (top.width as usize).saturating_sub(30))).bold(),
            format!("  {} · {} files", human(here.size), here.files).dim(),
        ];
        f.render_widget(Line::from(head), top);
        let (area, side) = Self::split(area);
        let children = self.explore.children();
        let at = self.explore.cursor();
        let whole = here.size.max(1);
        let biggest = children.iter().map(|n| n.size).max().unwrap_or(0);
        for (y, n) in window(children.len(), at, area.height) {
            let node = children[n];
            let path = folder.join(&node.name);
            let known = (node.is != Is::Small).then(|| self.list.get(&path)).flatten();
            let marked = node.is != Is::Small && path.ancestors().any(|a| self.list.marks.contains(a));
            let name = match node.is {
                Is::Dir => format!("{}/", node.name).into(),
                Is::File => Span::from(node.name.clone()),
                Is::Link => format!("{} (link)", node.name).dim(),
                Is::Small => scan::small(node.files).dim(),
                Is::Mount => format!("{}/ (another filesystem)", node.name).dim(),
                Is::Denied => format!("{}/ (not readable)", node.name).fg(Color::Red),
            };
            let color = if known.is_some_and(|i| i.safe) { SAFE } else { Color::Blue };
            let mut line = vec![
                if marked { " [x]".bold().fg(ACCENT) } else { "    ".into() },
                format!(" {}", right(&human(node.size), 6)).bold(),
                format!(" {:>3}%", node.size * 100 / whole).dim(),
                format!(" {}", bar(node.size, biggest, 14)).fg(color),
                format!(" {}  ", right(&if node.changed > 0 { age(node.changed) } else { String::new() }, 6)).dim(),
                name,
            ];
            if let Some(i) = known {
                let state = if i.safe { "safe".fg(SAFE) } else { "review".fg(REVIEW) };
                line.extend(["  ".into(), state, format!(" {}", i.note).dim()]);
            } else if node.is == Is::Dir {
                let inside: Vec<&Item> = self
                    .list
                    .items
                    .iter()
                    .filter(|i| i.deletes() && i.safe && !i.in_use && i.path.starts_with(&path))
                    .collect();
                let size = List::total(&inside);
                if size >= 1 << 20 {
                    line.push(format!("  {} to clean", human(size)).fg(SAFE));
                }
            }
            draw_row(f, Rect { y: area.y + y, height: 1, ..area }, Line::from(line), n == at, false);
        }
        scrollbar(f, area, children.len(), at);
        let Some(side) = side else { return };
        let mut lines = vec![];
        if let Some(node) = children.get(at) {
            let path = folder.join(&node.name);
            match self.list.get(&path) {
                Some(i) if node.is != Is::Small => lines = self.details(i, side),
                _ => {
                    let label = if node.is == Is::Small { scan::small(node.files) } else { short(home, &path) };
                    lines.push(Line::from(label).bold());
                    let facts =
                        format!("{} · {} files · last change {}", human(node.size), node.files, age(node.changed));
                    lines.push(Line::from(facts).dim());
                    if side.height > 10 && !node.children.is_empty() {
                        lines.push(Line::default());
                        let width = (side.width as usize).saturating_sub(4);
                        for c in node.children.iter().take(14) {
                            let name = if c.is == Is::Small { scan::small(c.files) } else { c.name.clone() };
                            let line = vec![
                                format!("{} ", right(&human(c.size), 6)).dim(),
                                bar(c.size, node.children[0].size, 8).fg(Color::Blue),
                                format!(" {}", fit(&name, width.saturating_sub(17), false)).into(),
                            ];
                            lines.push(Line::from(line));
                        }
                    }
                }
            }
        }
        draw_side(f, side, lines);
    }

    fn draw_history(&mut self, f: &mut Frame, area: Rect) {
        let home = &self.config.home;
        let [chart, area] =
            Layout::vertical([Constraint::Length(if area.height > 14 { 7 } else { 0 }), Constraint::Fill(1)])
                .areas(area);
        // One column for each day, the days without a scan filled from the one before.
        let days = &self.state.days;
        if chart.height > 0 && days.len() > 1 {
            let block = Block::bordered().border_type(BorderType::Rounded).border_style(DIM);
            let block = block.title(" Used, by day ");
            let last = days[days.len() - 1].day;
            let width = i64::from(chart.width.saturating_sub(2));
            let at = |day: i64| days.iter().rev().find(|d| d.day <= day).map(|d| d.used);
            let used: Vec<u64> = (last - width + 1..=last).filter_map(at).collect();
            // From zero the changes would not show.
            let low = used.iter().min().copied().unwrap_or(0) * 9 / 10;
            let data: Vec<u64> = used.iter().map(|u| (u - low) >> 20).collect();
            f.render_widget(Sparkline::default().data(data).style(Color::Blue).block(block), chart);
        } else if chart.height > 0 {
            let text = " Scan again on another day to see how usage changes.";
            f.render_widget(Paragraph::new(text).dim(), chart);
        }
        let total: u64 = self.history.iter().map(|r| r.size).sum();
        let mut lines = vec![Line::from(format!(" {} freed so far", human(total))).bold()];
        let mut runs = vec![];
        for r in &self.history {
            // Newest first; deletions within ten minutes are one run.
            match runs.last_mut() {
                Some((time, rs)) if *time - r.time < 600 => {
                    *time = r.time;
                    rs
                }
                _ => {
                    runs.push((r.time, vec![]));
                    &mut runs.last_mut().expect("just pushed").1
                }
            }
            .push(r);
        }
        for (time, rs) in &mut runs {
            rs.sort_by_key(|r| std::cmp::Reverse(r.size));
            let when = if days_since(*time) == 0 {
                let minutes = (now() - *time) / 60;
                if minutes < 60 { format!("{} min ago", minutes) } else { format!("{} h ago", minutes / 60) }
            } else {
                format!("{} ago", age(*time))
            };
            let size = human(rs.iter().map(|r| r.size).sum());
            lines.push(Line::default());
            lines.push(Line::from(vec![format!(" {when}").bold(), format!("  {size} · {} items", rs.len()).fg(SAFE)]));
            for r in rs.iter().take(8) {
                lines.push(Line::from(vec![
                    format!("   {}  ", right(&human(r.size), 6)).dim(),
                    short(home, &r.path).into(),
                ]));
            }
            if rs.len() > 8 {
                lines.push(Line::from(format!("           and {} more", rs.len() - 8)).dim());
            }
        }
        self.history_scroll = self.history_scroll.min(lines.len().saturating_sub(area.height as usize));
        f.render_widget(Paragraph::new(lines).scroll((self.history_scroll as u16, 0)), area);
    }

    fn draw_confirm(&mut self, f: &mut Frame) {
        let home = &self.config.home;
        let marked = self.list.marked();
        let (mut review, mut safe): (Vec<_>, Vec<_>) = marked.iter().copied().partition(|i| !i.safe);
        let by_size = |i: &&Item| std::cmp::Reverse(i.size);
        review.sort_by_key(by_size);
        safe.sort_by_key(by_size);
        let area = popup(f.area(), 110, u16::MAX);
        let width = (area.width as usize).saturating_sub(4);
        let line = |i: &Item| {
            let path = match &i.action {
                Action::Run { command, .. } => command.join(" "),
                Action::Delete => short(home, &i.path),
            };
            format!(" {}  {}", right(&size_of(i), 6), fit_path(&path, width.saturating_sub(10)))
        };
        let mut lines = vec![];
        // What needs a look comes first.
        if !review.is_empty() {
            lines.push(Line::from(format!(" {} to look at", review.len())).bold().fg(REVIEW));
            for i in &review {
                lines.push(Line::from(line(i)));
                lines.extend(
                    i.warnings
                        .iter()
                        .map(|w| Line::from(format!("         ! {}", fit(w, width.saturating_sub(12), false))).red()),
                );
            }
            lines.push(Line::default());
        }
        if !safe.is_empty() {
            lines.push(Line::from(format!(" {} safe to delete", safe.len())).bold().fg(SAFE));
            lines.extend(safe.iter().map(|i| Line::from(line(i))));
        }
        let total: u64 = marked.iter().filter_map(|i| i.size).sum();
        let mut foot = vec![Line::default()];
        if marked.iter().any(|i| i.root) {
            foot.push(Line::from(" Some are deleted through sudo.").dim());
        }
        foot.push(Line::from(vec![
            format!(" Delete {}, {}. This cannot be undone.", marked.len(), human(total)).bold(),
            "   y".bold().fg(Color::Red),
            " delete  ".into(),
            "n".bold().fg(ACCENT),
            " cancel".into(),
        ]));
        let height = (lines.len() + foot.len() + 2).min(area.height as usize) as u16;
        let area = popup(f.area(), 110, height);
        f.render_widget(Clear, area);
        let more = lines.len() > (height as usize).saturating_sub(foot.len() + 2);
        let mut block = Block::bordered().border_type(BorderType::Rounded).border_style(Color::Red);
        block = block.title(" Delete ");
        if more {
            block = block.title_bottom(" j/k scroll ");
        }
        let [list, end] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(foot.len() as u16)]).areas(block.inner(area));
        let last = lines.len().saturating_sub(list.height as usize);
        let Mode::Confirm { scroll } = &mut self.mode else { return };
        *scroll = (*scroll).min(last);
        let scroll = *scroll as u16;
        f.render_widget(block, area);
        f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), list);
        f.render_widget(Paragraph::new(foot), end);
    }

    fn draw_removing(&self, f: &mut Frame) {
        let Mode::Removing(r) = &self.mode else { return };
        let area = popup(f.area(), 80, 6);
        let width = (area.width as usize).saturating_sub(4);
        let stopping = r.cancel.load(std::sync::atomic::Ordering::Relaxed);
        let lines = vec![
            Line::from(format!(" {}", fit_path(&short(&self.config.home, &r.path), width))),
            Line::from(format!(" {}", bar(r.done, r.total.max(1), width.saturating_sub(1)))).fg(ACCENT),
            Line::from(format!(" {} / {} · {}/{}", human(r.done), human(r.total), r.at, r.count)).bold(),
            Line::from(if stopping { " Stopping…" } else { " Esc stops" }).dim(),
        ];
        let block = Block::bordered().border_type(BorderType::Rounded).border_style(ACCENT);
        f.render_widget(Clear, area);
        f.render_widget(Paragraph::new(lines).block(block.title(" Deleting ")), area);
    }
}

/// Row on screen and index of what is shown, with the cursor kept away from the edges.
fn window(len: usize, at: usize, height: u16) -> impl Iterator<Item = (u16, usize)> {
    let height = height as usize;
    let first = at.saturating_sub(height / 2).min(len.saturating_sub(height));
    (first..len.min(first + height)).enumerate().map(|(y, n)| (y as u16, n))
}

fn draw_row(f: &mut Frame, area: Rect, line: Line, at: bool, ranged: bool) {
    let style = if at {
        Style::new().bg(Color::Indexed(238)).add_modifier(Modifier::BOLD)
    } else if ranged {
        Style::new().bg(Color::Indexed(236))
    } else {
        Style::new()
    };
    f.render_widget(Paragraph::new(line).style(style), area);
}

fn scrollbar(f: &mut Frame, area: Rect, len: usize, at: usize) {
    let height = area.height as usize;
    if len <= height || area.width == 0 || height == 0 {
        return;
    }
    let thumb = (height * height / len).max(1);
    let top = at * (height - thumb) / (len - 1).max(1);
    let area = Rect { x: area.right() - 1, y: area.y + top as u16, width: 1, height: thumb as u16 };
    f.render_widget(Paragraph::new(vec![Line::from("▐"); thumb]).dim(), area);
}

fn draw_side(f: &mut Frame, area: Rect, lines: Vec<Line>) {
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(DIM);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), area);
}

fn popup(area: Rect, width: u16, height: u16) -> Rect {
    let (w, h) = (width.min(area.width.saturating_sub(2)), height.min(area.height.saturating_sub(2)));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

fn about(kind: Kind) -> &'static str {
    match kind {
        Kind::Build => {
            "Folders that a build or an install made in a project. Those with files tracked by git are left out."
        }
        Kind::Cache => "Folders that programs fill again when they need to.",
        Kind::System => "What package managers and services keep, freed by their own commands.",
        Kind::Stray => "Logs left in home, old downloads, and what lies in folders the configuration names.",
        Kind::Extra => "[[path]] of the configuration.",
        Kind::Picked => "Marked in the disk view.",
    }
}

fn draw_help(f: &mut Frame) {
    let keys = [
        ("1 2 3 · Tab", "clean, disk and history view"),
        ("j k ↑ ↓ g G", "move"),
        ("[ ]", "previous and next group"),
        ("→ Enter · ←", "in and out, fold a group"),
        ("space", "mark; on a group, all that is safe"),
        ("v", "begin a range, space ends it"),
        ("a", "mark all shown that is safe"),
        ("u", "unmark all"),
        ("d", "delete the marked, after one question"),
        ("/", "find by path or note"),
        ("s", "change the order"),
        ("o", "only what is untouched for 7, 30 or 90 days"),
        ("z", "show what is below 1M"),
        ("r", "measure again"),
        ("S", "enter the sudo password to measure folders of root"),
        ("~", "home, in the disk view"),
        ("q", "quit"),
    ];
    let mut lines: Vec<Line> = keys
        .iter()
        .map(|(k, what)| Line::from(vec![format!(" {}", left(k, 14)).bold().fg(ACCENT), (*what).into()]))
        .collect();
    lines.push(Line::default());
    lines.push(Line::from(vec![" ! ".bold().fg(Color::Red), "git work inside that would be lost".into()]));
    lines.push(Line::from(vec![" +1.2G ".fg(Color::Red), "grown since the scan of an earlier day".into()]));
    let area = popup(f.area(), 72, lines.len() as u16 + 2);
    f.render_widget(Clear, area);
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(ACCENT);
    f.render_widget(Paragraph::new(lines).block(block.title(" Help ")), area);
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
        assert_eq!(bar(1, 2, 4), "██  ");
        assert_eq!(bar(9, 2, 2), "██");
    }

    #[test]
    fn the_window_holds_the_cursor() {
        let shown = |len, at, h| window(len, at, h).map(|(_, n)| n).collect::<Vec<_>>();
        assert_eq!(shown(3, 2, 10), [0, 1, 2]);
        assert_eq!(shown(10, 9, 3), [7, 8, 9]);
        assert_eq!(shown(10, 5, 3), [4, 5, 6]);
        assert!(shown(0, 0, 3).is_empty());
    }
}
