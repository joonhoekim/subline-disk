//! Content-sized terminal tables with a detachable last column.
//! Numeric columns stay intact. When even the headings will not fit, the
//! caller can replace the table with a view specific to its data.
use ratatui::style::{Color, Stylize};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use super::controls;
use super::draw::wrapped;
use super::paint::{broken, left, right};

pub(super) struct Column {
    title: &'static str,
    color: Color,
    numeric: bool,
    wrap_at: Option<usize>,
    width: usize,
}

impl Column {
    pub fn text(title: &'static str, color: Color) -> Self {
        Self { title, color, numeric: false, wrap_at: None, width: title.width() }
    }

    pub fn number(title: &'static str, color: Color) -> Self {
        Self { numeric: true, ..Self::text(title, color) }
    }

    pub fn wrap_at(mut self, min_width: usize) -> Self {
        self.wrap_at = Some(min_width.max(self.title.width()).max(2));
        self
    }

    fn pad(&self, value: &str) -> String {
        if self.numeric { right(value, self.width) } else { left(value, self.width) }
    }
}

/// A sentence can wrap inside its column. A plot needs one uninterrupted line.
pub(super) enum Detail {
    Prose { min_width: usize },
    Plot,
}

struct Layout {
    gap: usize,
    detail_x: Option<usize>,
}

pub(super) struct Table {
    columns: Vec<Column>,
    last: Column,
    detail: Detail,
    rows: Vec<(Vec<String>, String)>,
}

impl Table {
    pub fn new(columns: Vec<Column>, last: Column, detail: Detail) -> Self {
        Self { columns, last, detail, rows: Vec::new() }
    }

    pub fn push(&mut self, cells: Vec<String>, detail: String) {
        assert_eq!(cells.len(), self.columns.len());
        for (column, cell) in self.columns.iter_mut().zip(&cells) {
            column.width = column.width.max(cell.width());
        }
        self.last.width = self.last.width.max(detail.width());
        self.rows.push((cells, detail));
    }

    fn layout(&mut self, width: usize) -> Option<Layout> {
        if self.columns.is_empty() || matches!(self.detail, Detail::Plot) && self.last.width > width {
            return None;
        }
        let n = self.columns.len();
        let natural = self.columns.iter().map(|c| c.width).sum::<usize>();
        let min_detail = match self.detail {
            Detail::Prose { min_width } => self.last.width.min(min_width.max(self.last.title.width())),
            Detail::Plot => self.last.width,
        };
        // Try full rows first, then wrapped descriptions, then a separate detail line.
        for tail in [self.last.width, min_detail] {
            for gap in [3, 2, 1] {
                let offset = natural + gap * n;
                if offset + tail <= width {
                    return Some(Layout { gap, detail_x: Some(offset) });
                }
            }
        }

        for gap in [3, 2] {
            if natural + gap * (n - 1) <= width {
                return Some(Layout { gap, detail_x: None });
            }
        }
        let mut excess = (natural + n - 1).saturating_sub(width);
        for column in self.columns.iter_mut().rev() {
            if let Some(min) = column.wrap_at {
                let shrink = excess.min(column.width.saturating_sub(min));
                column.width -= shrink;
                excess -= shrink;
            }
        }
        (excess == 0).then_some(Layout { gap: 1, detail_x: None })
    }

    pub fn render(mut self, width: usize) -> Option<(Line<'static>, Vec<Line<'static>>)> {
        let Layout { gap, detail_x } = self.layout(width)?;
        let mut titles: Vec<_> = self.columns.iter().map(|c| c.pad(c.title)).collect();
        if detail_x.is_some() {
            titles.push(self.last.title.into());
        }
        let mut header = Line::default();
        for title in titles {
            if !header.spans.is_empty() {
                header.push_span(controls::separator(gap));
            }
            header.push_span(title);
        }
        let header = controls::table_header(header, width);
        let mut lines = Vec::new();
        for (cells, detail) in self.rows {
            let mut row = Vec::<Line>::new();
            let mut x = 0;
            for (column, text) in self.columns.iter().zip(cells) {
                let parts = wrap(text, column.width);
                row.resize_with(row.len().max(parts.len()), Line::default);
                for (line, part) in row.iter_mut().zip(parts) {
                    place(line, x, gap, column.pad(&part), column.color);
                }
                x += column.width + gap;
            }

            let indent = detail_x
                .unwrap_or(match self.detail {
                    Detail::Prose { .. } => 2,
                    Detail::Plot => 0,
                })
                .min(width);
            let available = width - indent;
            let extra = match self.detail {
                Detail::Prose { .. } => wrap(detail, available),
                Detail::Plot => vec![detail],
            };
            let start = if detail_x.is_some() { 0 } else { row.len() };
            row.resize_with(row.len().max(start + extra.len()), Line::default);
            for (line, text) in row[start..].iter_mut().zip(extra) {
                place(line, indent, gap, text, self.last.color);
            }
            lines.extend(row);
        }
        Some((header, lines))
    }
}

fn wrap(text: String, width: usize) -> Vec<String> {
    if text.width() <= width {
        return vec![text];
    }
    wrapped(&text, width).into_iter().flat_map(|line| broken(&line, width)).collect()
}

fn place(line: &mut Line<'static>, x: usize, gap: usize, text: String, color: Color) {
    let pad = x.saturating_sub(line.width());
    if gap == 3 && pad == gap && !line.spans.is_empty() {
        line.push_span(controls::separator(gap));
    } else if pad > 0 {
        line.push_span(" ".repeat(pad));
    }
    line.push_span(text.fg(color));
}
