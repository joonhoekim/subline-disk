//! Standalone versions of the workbench controls from subline-code.
//! The disk UI uses its own hit targets and can run outside the workbench.
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::paint::{Look, fill, put};
use super::theme;

pub(super) fn keycap(key: &str) -> Span<'static> {
    let p = theme::get();
    let bg = if p.has_shades() { p.tint(p.blue, 17) } else { p.selected };
    key.to_owned().fg(p.blue).bg(bg).bold()
}

/// Keep the action name visible before spending cells on shortcut hints.
pub(super) fn shortcut(f: &mut Frame, area: Rect, key: &str, title: &str, look: Look) {
    let p = theme::get();
    let mut label = title.to_owned().fg(p.text);
    match look {
        Look::Danger => {
            fill(f, area, p.red);
            label = label.fg(p.ink).bold();
        }
        Look::On => {
            fill(f, area, p.selected);
            label = label.fg(p.mint).bold();
        }
        Look::Plain => {}
    }
    let mut parts = Vec::new();
    let room = (area.width as usize).saturating_sub(title.width() + key.width());
    if !key.is_empty() && room > 0 {
        let cap = if room >= 3 { format!(" {key} ") } else { key.to_owned() };
        parts.push(if matches!(look, Look::Danger) { cap.fg(p.ink).bold() } else { keycap(&cap) });
        parts.push(Span::raw(" "));
    }
    parts.push(label);
    put(f, area, Line::from(parts).centered());
}

// With only one spare cell, always leave it on the right. Centering would
// alternate sides for even and odd labels and join adjacent tab names.
fn label_line(label: Span<'static>, width: u16) -> Line<'static> {
    if width as usize == label.width() + 1 { Line::from(label) } else { Line::from(label).centered() }
}

pub(super) fn tab(f: &mut Frame, area: Rect, label: &str, active: bool) {
    let p = theme::get();
    if active {
        fill(f, area, if p.has_shades() { p.rule } else { p.selected });
        put(f, area, label_line(label.to_owned().fg(p.mint).bold(), area.width));
        if area.width as usize >= label.width() + 2 {
            put(f, Rect { width: 1, ..area }, "▎".fg(p.mint));
        }
    } else {
        put(f, area, label_line(label.to_owned().fg(p.text), area.width));
    }
}

pub(super) fn separator(width: usize) -> Span<'static> {
    if width == 3 { " │ ".fg(theme::get().rule) } else { Span::raw(" ".repeat(width)) }
}

pub(super) fn table_header(mut line: Line<'static>, width: usize) -> Line<'static> {
    let p = theme::get();
    line.push_span(" ".repeat(width.saturating_sub(line.width())));
    line.bg(p.side).fg(p.mint).bold()
}

pub(super) fn heading(title: &str, detail: &str, width: usize) -> Line<'static> {
    let p = theme::get();
    let title = middle(title, width);
    let mut parts = vec![title.fg(p.text).bold()];
    let room = width.saturating_sub(parts[0].width());
    if !detail.is_empty() && room >= 5 {
        parts.push(format!("  {}", middle(detail, room - 2)).fg(p.muted));
    }
    rule(Line::from(parts), width)
}

pub(super) fn rule(mut line: Line<'static>, width: usize) -> Line<'static> {
    let remaining = width.saturating_sub(line.width() + 2);
    if remaining > 0 {
        line.push_span(format!("  {}", "─".repeat(remaining)).fg(theme::get().rule));
    }
    line
}

// Keep both ends of a name, as in the workbench tree.
pub(super) fn middle(name: &str, width: usize) -> String {
    if name.width() <= width {
        return name.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut end = name.len();
    let mut remaining = (width - 1) / 2;
    for (i, glyph) in name.grapheme_indices(true).rev() {
        let Some(room) = remaining.checked_sub(glyph.width()) else {
            break;
        };
        remaining = room;
        end = i;
    }
    let mut start = 0;
    remaining += width / 2;
    for glyph in name[..end].graphemes(true) {
        let Some(room) = remaining.checked_sub(glyph.width()) else {
            break;
        };
        remaining = room;
        start += glyph.len();
    }
    format!("{}…{}", &name[..start], &name[end..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::paint::broken;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn labels_and_wrapping_preserve_graphemes() {
        let label = "👩‍💻ABCDEFé";
        assert_eq!(middle(label, 5), "👩‍💻…Fé");
        for width in 0..=12 {
            assert!(middle(label, width).width() <= width);
        }
        assert_eq!(broken("👩‍💻a\u{301}b", 2), ["👩‍💻", "a\u{301}b"]);
    }

    #[test]
    fn short_buttons_keep_the_title_and_wide_buttons_show_the_key() {
        for width in 4..=12 {
            let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
            let frame = terminal.draw(|f| shortcut(f, f.area(), "Esc", "Back", Look::On)).unwrap();
            let text: String = frame.buffer.content().iter().map(|c| c.symbol()).collect();
            assert!(text.contains("Back"));
            assert_eq!(text.contains("Esc"), width >= 8);
            if let Some(x) = text.find("Esc") {
                assert_eq!(frame.buffer[(x as u16, 0)].fg, theme::get().blue);
            }
        }
    }
}
