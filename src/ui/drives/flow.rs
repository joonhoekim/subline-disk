//! One scroll position for the overview and all visible drive sections.
use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use super::{attributes, name, overview, put, row, scrollbar, size, summary, theme, trends};
use crate::health::Report;
use crate::ui::paint::{Hit, Targets};
use crate::ui::{controls, viewport::Viewport};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::ui) enum Section {
    Overview,
    Summary,
    Trends,
    Attributes,
}

impl Section {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Overview => ("", "Overview"),
            Self::Summary => ("s", "Summary"),
            Self::Trends => ("t", "Trends"),
            Self::Attributes => ("i", "Attributes"),
        }
    }
}

// The drive index follows the pinned list. Zero is the ALL overview.
type Key = (usize, Section);

struct Block {
    key: Key,
    first: usize,
    headers: usize,
    lines: Vec<Line<'static>>,
}

#[derive(Default)]
struct Document {
    width: usize,
    selection: usize,
    blocks: Vec<Block>,
    len: usize,
}

impl Document {
    fn build(report: &Report, selection: usize, width: usize, folded: &HashSet<Key>) -> Self {
        let mut doc = Self { width, selection, ..Self::default() };
        let mut add = |key: Key| {
            let (mut lines, body) = match key.1 {
                _ if folded.contains(&key) => (vec![], vec![]),
                Section::Overview => (vec![], overview(&report.devices, width)),
                Section::Summary => (vec![], summary(&report.devices[key.0 - 1], report.checked_at, width)),
                Section::Trends => trends::table(&report.devices[key.0 - 1], width),
                Section::Attributes => {
                    let (header, rows) = attributes::table(&report.devices[key.0 - 1], width);
                    (header.into_iter().collect(), rows)
                }
            };
            let headers = lines.len();
            lines.extend(body);
            let first = doc.len;
            doc.len += 1 + lines.len();
            doc.blocks.push(Block { key, first, headers, lines });
        };
        if selection == 0 {
            add((0, Section::Overview));
        }
        for n in 1..=report.devices.len() {
            if selection == 0 || n == selection {
                for section in [Section::Summary, Section::Trends, Section::Attributes] {
                    add((n, section));
                }
            }
        }
        doc
    }

    fn at(&self, pos: usize) -> Option<&Block> {
        let end = self.blocks.partition_point(|b| b.first <= pos);
        self.blocks.get(end.checked_sub(1)?)
    }

    fn find(&self, key: Key) -> Option<&Block> {
        self.blocks.iter().find(|b| b.key == key)
    }

    // Repeat only headers that have scrolled out. Leave at least one content row.
    fn pinned(&self, pos: usize, height: usize) -> usize {
        let Some(b) = self.at(pos) else { return 0 };
        if pos == b.first || height < 2 {
            return 0;
        }
        1 + usize::from(height > 2 && b.headers > 0 && pos > b.first + b.headers)
    }

    // First scroll position that can display all lines up to the given end.
    fn ending_at(&self, end: usize, height: usize) -> usize {
        let mut start = end.saturating_sub(height);
        while start + height < end + self.pinned(start, height) {
            start += 1;
        }
        start
    }

    // Moving a heading from the page to its pinned position alone leaves
    // the display unchanged. Count only steps that reveal another line.
    fn advance(&self, mut pos: usize, by: isize, height: usize) -> usize {
        let repeats = |i| i > 0 && self.pinned(i, height) > self.pinned(i - 1, height);
        for _ in 0..by.unsigned_abs() {
            if by > 0 {
                if pos >= self.len {
                    break;
                }
                pos += 1;
                while pos < self.len && repeats(pos) {
                    pos += 1;
                }
            } else {
                if pos == 0 {
                    break;
                }
                pos -= 1;
                while repeats(pos) {
                    pos -= 1;
                }
            }
        }
        pos
    }
}

#[derive(Default)]
pub(in crate::ui) struct Flow {
    pub(in crate::ui) list: Viewport,
    document: Document,
    folded: HashSet<Key>,
    focus: Option<Key>,
    jump: Option<Key>,
    dirty: bool,
    height: usize,
}

impl Flow {
    pub(in crate::ui) fn len(&self) -> usize {
        self.document.len
    }

    fn current(&self, scroll: usize) -> Option<Key> {
        self.focus.or_else(|| self.document.at(scroll).map(|b| b.key))
    }

    pub(in crate::ui) fn fold_action(&self, scroll: usize) -> &'static str {
        if self.current(scroll).is_some_and(|key| self.folded.contains(&key)) { "Expand" } else { "Fold" }
    }

    pub(in crate::ui) fn refresh(&mut self, old: Option<&Report>, report: &Report) {
        // Device order can change between scans.
        let mut folded = HashSet::new();
        for &(n, section) in &self.folded {
            if n == 0 {
                folded.insert((0, section));
            } else if let Some(drive) = old.and_then(|r| r.devices.get(n - 1))
                && let Some(i) = report.devices.iter().position(|d| d.reading.device == drive.reading.device)
            {
                folded.insert((i + 1, section));
            }
        }
        *self = Self { folded, ..Self::default() };
    }

    pub(in crate::ui) fn unfocus(&mut self) {
        self.focus = None;
        self.jump = None;
    }

    pub(in crate::ui) fn scroll(&mut self, pos: usize, by: isize) -> usize {
        self.unfocus();
        self.document.advance(pos, by, self.height)
    }

    pub(in crate::ui) fn page(&mut self, pos: usize, down: bool) -> usize {
        self.unfocus();
        let doc = &self.document;
        let height = self.height.max(1);
        if down {
            let shown = height - doc.pinned(pos, height);
            // Overlap by one line where possible, even when pinned rows change.
            (pos + shown - 1).max(doc.advance(pos, 1, height))
        } else {
            doc.ending_at(pos + 1, height).min(doc.advance(pos, -1, height))
        }
    }

    pub(in crate::ui) fn toggle(&mut self, n: usize, section: Section, scroll: usize) {
        let key = (n, section);
        if !self.folded.insert(key) {
            self.folded.remove(&key);
        }
        self.dirty = true;
        self.focus = Some(key);
        if self.document.find(key).is_some_and(|b| b.first <= scroll) {
            self.jump = Some(key);
        }
    }

    pub(in crate::ui) fn key(&mut self, c: char, selection: usize, scroll: usize) {
        let doc = &self.document;
        let current = self.current(scroll).unwrap_or(if selection == 0 {
            (0, Section::Overview)
        } else {
            (selection, Section::Summary)
        });
        let n = if selection == 0 { current.0.max(1) } else { selection };
        let target = match c {
            's' => (n, Section::Summary),
            't' => (n, Section::Trends),
            'i' => (n, Section::Attributes),
            ' ' => return self.toggle(current.0, current.1, scroll),
            '[' | ']' => {
                let Some(i) = doc.blocks.iter().position(|b| b.key == current) else { return };
                let next = if c == '[' { i.saturating_sub(1) } else { i + 1 };
                let Some(b) = doc.blocks.get(next) else { return };
                b.key
            }
            _ => return,
        };
        if matches!(c, 's' | 't' | 'i') {
            self.dirty |= self.folded.remove(&target);
        }
        self.jump = Some(target);
        self.focus = Some(target);
    }

    pub(super) fn draw(
        &mut self,
        f: &mut Frame,
        area: Rect,
        targets: &Targets,
        report: &Report,
        selection: usize,
        scroll: &mut usize,
    ) -> bool {
        let width = area.width.saturating_sub(1) as usize;
        let height = area.height as usize;
        self.height = height;
        if height == 0 || width == 0 {
            return false;
        }
        let doc = &mut self.document;
        if self.dirty || selection != doc.selection || width != doc.width {
            let origin = doc.at(*scroll).map(|b| (b.key, *scroll - b.first));
            *doc = Document::build(report, selection, width, &self.folded);
            self.dirty = false;
            if *scroll != 0
                && let Some((key, offset)) = origin
                && let Some(b) = doc.find(key)
            {
                *scroll = b.first + offset.min(b.lines.len());
            }
        }
        if let Some(target) = self.jump.take()
            && let Some(b) = doc.find(target)
        {
            *scroll = b.first;
        }
        let bottom = doc.ending_at(doc.len, height);
        *scroll = (*scroll).min(bottom);
        let pins = doc.pinned(*scroll, height);
        let Some(current) = doc.at(*scroll) else { return false };
        let active = self.focus.unwrap_or(current.key);
        for y in 0..height {
            let pos = match y {
                0 if pins > 0 => current.first,
                1 if pins > 1 => current.first + current.headers,
                _ => *scroll + y - pins,
            };
            if pos >= doc.len {
                break;
            }
            let block = doc.at(pos).unwrap();
            let rect = row(area, y as u16);
            if pos == block.first {
                let key = block.key;
                let title = heading(report, key, width, self.folded.contains(&key), key == active);
                put(f, rect, title);
                targets.add(rect, Hit::Section(key.0, key.1));
            } else {
                put(f, rect, block.lines[pos - block.first - 1].clone());
            }
        }
        scrollbar(f, area, bottom + height, *scroll);
        bottom > 0
    }
}

fn heading(report: &Report, (n, section): Key, width: usize, folded: bool, active: bool) -> Line<'static> {
    let p = theme::get();
    let arrow = if folded { "▸" } else { "▾" };
    let (key, title) = section.label();
    let mut line = Line::from(format!("{arrow} ").fg(if active { p.mint } else { p.muted }));
    if !key.is_empty() {
        let cap = if width >= title.width() + 11 { format!(" {key} ") } else { key.to_owned() };
        line.push_span(controls::keycap(&cap));
        line.push_span(" ");
    }
    let drive = n.checked_sub(1).map(|i| &report.devices[i]);
    if line.width() + title.width() <= width {
        line.push_span(title.fg(if active { p.mint } else { p.text }).bold());
    }
    if let Some(drive) = drive
        && line.width() + 3 <= width
    {
        let device = controls::middle(name(drive), width.saturating_sub(line.width() + 2));
        line.push_span(format!("  {device}").fg(p.muted));
        if let Some(bytes) = drive.reading.capacity_bytes {
            let capacity = format!("  ·  {}", size(bytes));
            if line.width() + capacity.width() <= width {
                line.push_span(capacity.fg(p.muted));
            }
        }
    }
    controls::rule(line, width)
}
