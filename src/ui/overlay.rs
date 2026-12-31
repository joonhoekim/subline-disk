//! Remove both halves of a wide character crossed by a popup border.
use ratatui::{
    buffer::{Buffer, CellWidth},
    layout::Rect,
    style::Modifier,
    widgets::{Clear, Widget},
};

pub(crate) struct ClearOverlay;

impl Widget for ClearOverlay {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        if area.is_empty() {
            return;
        }
        // A lead cell left of the popup would make the diff skip its first
        // column. Keep the underlying background on the exposed half at
        // either edge, without carrying over a link or text decoration.
        for y in area.top()..area.bottom() {
            for x in [area.left(), area.right()] {
                if x <= buf.area.left() || x >= buf.area.right() {
                    continue;
                }
                let lead = &buf[(x - 1, y)];
                if lead.cell_width() > 1 {
                    let bg = if lead.modifier.contains(Modifier::REVERSED) { lead.fg } else { lead.bg };
                    let outside = if x == area.left() { x - 1 } else { x };
                    let cell = &mut buf[(outside, y)];
                    cell.reset();
                    cell.set_bg(bg);
                }
            }
        }
        Clear.render(area, buf);
    }
}

#[test]
fn popup_clears_both_edges_of_split_wide_glyphs() {
    use ratatui::style::Color;
    let mut buffer = Buffer::empty(Rect::new(0, 0, 8, 1));
    for x in [0, 6] {
        buffer[(x, 0)].set_symbol("한").set_bg(Color::Blue);
    }
    buffer[(6, 0)].set_fg(Color::Green).set_style(Modifier::REVERSED);
    ClearOverlay.render(Rect::new(1, 0, 6, 1), &mut buffer);
    assert!(buffer.content().iter().all(|cell| cell.symbol() == " "));
    assert_eq!(buffer[(0, 0)].bg, Color::Blue);
    assert_eq!(buffer[(7, 0)].bg, Color::Green);
}
