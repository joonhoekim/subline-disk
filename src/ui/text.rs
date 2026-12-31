//! One line of text with a cursor that moves by what the user sees as one
//! character. Control characters and text beyond the limit never get in.
use ratatui::crossterm::event::{KeyCode as Key, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Stylize},
    text::Line,
};
use std::ops::Deref;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// In bytes. Enough for any path the system accepts.
const LIMIT: usize = 4096;

#[derive(Clone, Debug, Default)]
pub struct TextField {
    text: String,
    /// A byte offset between two graphemes.
    cursor: usize,
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    Control,
    TooLong,
}

#[derive(Debug, PartialEq)]
pub enum Edit {
    /// The key has no meaning here, so the dialog may use it.
    Ignored,
    Moved,
    Changed,
}

impl Deref for TextField {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl From<String> for TextField {
    fn from(text: String) -> Self {
        let cursor = text.len();
        Self { text, cursor }
    }
}

impl From<&str> for TextField {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl PartialEq<str> for TextField {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for TextField {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl TextField {
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn move_to_end(&mut self) {
        self.cursor = self.text.len();
    }

    /// Insert typed or pasted text, all of it or nothing.
    pub fn insert(&mut self, text: &str) -> Result<(), Refused> {
        if text.chars().any(char::is_control) {
            return Err(Refused::Control);
        }
        if self.text.len() + text.len() > LIMIT {
            return Err(Refused::TooLong);
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        Ok(())
    }

    /// Insert what fits below `limit` bytes, without control characters. For
    /// a search, where part of a long paste is better than an error.
    pub fn insert_clipped(&mut self, text: &str, limit: usize) {
        let mut room = limit.min(LIMIT).saturating_sub(self.text.len());
        let mut clean = String::new();
        for g in text.graphemes(true) {
            if g.chars().any(char::is_control) {
                continue;
            }
            if g.len() > room {
                break;
            }
            room -= g.len();
            clean.push_str(g);
        }
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    pub fn key(&mut self, key: &KeyEvent) -> Result<Edit, Refused> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let before = &self.text[..self.cursor];
        let after = &self.text[self.cursor..];
        let previous = before.graphemes(true).next_back().map_or(0, str::len);
        let next = after.graphemes(true).next().map_or(0, str::len);
        match key.code {
            Key::Left => self.cursor -= previous,
            Key::Right => self.cursor += next,
            Key::Home => self.cursor = 0,
            Key::End => self.move_to_end(),
            Key::Backspace => {
                self.cursor -= previous;
                self.text.drain(self.cursor..self.cursor + previous);
                return Ok(Edit::Changed);
            }
            Key::Delete => {
                self.text.drain(self.cursor..self.cursor + next);
                return Ok(Edit::Changed);
            }
            Key::Char('u') if ctrl => {
                self.clear();
                return Ok(Edit::Changed);
            }
            Key::Char(c) if !ctrl => {
                self.insert(c.encode_utf8(&mut [0; 4]))?;
                return Ok(Edit::Changed);
            }
            _ => return Ok(Edit::Ignored),
        }
        Ok(Edit::Moved)
    }

    /// The part to show in `width` cells and the cursor's column in it. The
    /// start scrolls away so that the cursor always has a cell.
    fn view(&self, width: u16, focused: bool) -> (&str, u16) {
        if !focused {
            return (&self.text, 0);
        }
        let before = &self.text[..self.cursor];
        let mut column = before.width();
        let mut from = 0;
        for g in before.graphemes(true) {
            if column < usize::from(width) {
                break;
            }
            column = column.saturating_sub(g.width());
            from += g.len();
        }
        (&self.text[from..], column as u16)
    }

    /// Draw the text on whatever is behind it. A focused field also places
    /// the terminal's cursor.
    pub fn draw(&self, f: &mut Frame, area: Rect, focused: bool, ink: Color) {
        let (text, column) = self.view(area.width, focused);
        if !area.is_empty() {
            f.render_widget(Line::from(text.fg(ink)), Rect { height: 1, ..area });
        }
        if focused && !area.is_empty() {
            f.set_cursor_position((area.x + column, area.y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(field: &mut TextField, code: Key) -> Edit {
        field.key(&code.into()).unwrap()
    }

    #[test]
    fn editing_moves_over_whole_characters_and_keeps_the_rest() {
        let mut field = TextField::default();
        field.insert("a한e\u{301}👨‍👩‍👧z").unwrap();
        press(&mut field, Key::Left);
        assert_eq!(press(&mut field, Key::Backspace), Edit::Changed);
        assert_eq!(field, "a한e\u{301}z");
        assert_eq!(press(&mut field, Key::Left), Edit::Moved);
        press(&mut field, Key::Backspace);
        assert_eq!(field, "ae\u{301}z");
        press(&mut field, Key::Delete);
        assert_eq!(field, "az");
        press(&mut field, Key::Home);
        press(&mut field, Key::Backspace);
        press(&mut field, Key::Char('글'));
        assert_eq!(field, "글az");
        press(&mut field, Key::End);
        press(&mut field, Key::Delete);
        press(&mut field, Key::Right);
        assert_eq!(press(&mut field, Key::Tab), Edit::Ignored);
        let clear = KeyEvent::new(Key::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(field.key(&clear), Ok(Edit::Changed));
        assert!(field.is_empty());
    }

    #[test]
    fn unusable_text_is_refused_whole_and_a_search_takes_what_fits() {
        let mut field = TextField::from("x".repeat(LIMIT - 1));
        assert_eq!(field.insert("한"), Err(Refused::TooLong));
        assert_eq!(field.insert("a\nb"), Err(Refused::Control));
        assert_eq!(field.len(), LIMIT - 1);
        let mut field = TextField::default();
        field.insert_clipped("de\nsign 한글", 12);
        assert_eq!(field, "design 한");
        field.insert_clipped("long", 4);
        assert_eq!(field, "design 한");
    }

    #[test]
    fn a_narrow_field_keeps_the_cursor_in_view() {
        let mut field = TextField::from("ab한글cd".to_owned());
        assert_eq!(field.view(5, true), ("글cd", 4));
        assert_eq!(field.view(5, false), ("ab한글cd", 0));
        press(&mut field, Key::Home);
        assert_eq!(field.view(5, true), ("ab한글cd", 0));
        field.move_to_end();
        assert_eq!(field.view(9, true), ("ab한글cd", 8));
        assert_eq!(field.view(0, true).1, 0);
    }
}
