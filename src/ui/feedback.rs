//! Draw pointer feedback from the same rectangles used for dispatch.
use super::*;
use ratatui::Frame;
use ratatui::style::{Color, Modifier};

const PRESS: Duration = Duration::from_millis(130);

#[derive(Default)]
pub(super) struct Feedback {
    target: Option<(Rect, Hit)>,
    pressed_until: Option<Instant>,
}

impl Feedback {
    pub fn is_on(&self, target: &(Rect, Hit)) -> bool {
        self.target.as_ref() == Some(target)
    }

    /// Returns whether motion changed the visible target.
    pub fn handle(&mut self, targets: &Targets, mouse: MouseEvent) -> bool {
        use MouseEventKind::*;
        let target = match mouse.kind {
            Moved | Down(MouseButton::Left) | Up(MouseButton::Left) => {
                targets.at((mouse.column, mouse.row).into()).filter(|(_, hit)| *hit != Hit::Nothing)
            }
            _ => None,
        };
        let changed = self.target != target;
        if matches!(mouse.kind, Down(MouseButton::Left)) {
            // Down and up can arrive together for a tap.
            self.pressed_until = target.as_ref().map(|_| Instant::now() + PRESS);
        } else if changed {
            self.pressed_until = None;
        }
        self.target = target;
        changed
    }

    pub fn expire(&mut self, now: Instant) {
        if self.pressed_until.is_some_and(|end| end <= now) {
            self.pressed_until = None;
        }
    }

    pub fn timeout(&self, wait: Duration) -> Duration {
        self.pressed_until.map_or(wait, |end| wait.min(end.saturating_duration_since(Instant::now())))
    }

    pub fn draw(&mut self, f: &mut Frame, targets: &Targets, mouse: Option<Position>) {
        let (Some(target @ (area, hit)), Some(mouse)) = (&self.target, mouse) else { return };
        let all = targets.regions();
        // A dialog or a refreshed list can replace the target without a mouse event.
        let index = all.iter().rposition(|(rect, _)| rect.contains(mouse));
        let Some(index) = index.filter(|&i| &all[i] == target) else {
            *self = Self::default();
            return;
        };
        if *hit == Hit::Grip {
            return; // The pane paints the border itself.
        }
        let front = &all[index + 1..];
        let p = theme::get();
        let row = matches!(hit, Hit::Row(_) | Hit::Mark(_) | Hit::Drive(_));
        let tile = matches!(hit, Hit::Tile(_));
        let selected_tile = if p.has_shades() { p.text } else { p.blue };
        let mut area = area.intersection(f.area());
        if tile {
            // Only the name. Nested tiles keep their own colours.
            area.height = area.height.min(1);
        }
        let buffer = f.buffer_mut();
        for at in area.positions() {
            if front.iter().any(|(rect, _)| rect.contains(at)) {
                continue;
            }
            let cell = &mut buffer[at];
            if self.pressed_until.is_some() {
                cell.set_fg(p.base).set_bg(p.blue);
            } else if (row && cell.bg == p.selected) || (tile && cell.bg == selected_tile) {
                continue;
            } else if cell.bg == p.mint {
                cell.set_bg(p.blue);
            } else if let (Color::Rgb(..), Color::Rgb(..)) = (cell.bg, p.mint) {
                let base = if row && cell.bg == p.base { p.hover } else { cell.bg };
                cell.set_bg(theme::mixed(base, p.mint, 24));
            } else {
                cell.modifier.insert(Modifier::REVERSED);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MouseEventKind::{Down, Moved, Up};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn mouse(kind: MouseEventKind, column: u16) -> MouseEvent {
        MouseEvent { kind, column, row: 0, modifiers: KeyModifiers::NONE }
    }

    #[test]
    fn a_tap_outlasts_release_but_not_a_move_to_another_target() {
        let targets = Targets::default();
        targets.add(Rect::new(0, 0, 4, 1), Hit::Folder("data".into()));
        targets.add(Rect::new(4, 0, 1, 1), Hit::Folder("other".into()));
        let mut feedback = Feedback::default();
        assert!(feedback.handle(&targets, mouse(Moved, 0)));
        assert!(!feedback.handle(&targets, mouse(Moved, 1)));
        feedback.handle(&targets, mouse(Down(MouseButton::Left), 1));
        feedback.handle(&targets, mouse(Up(MouseButton::Left), 1));
        let end = feedback.pressed_until.unwrap();
        let wait = Duration::from_secs(1);
        assert!(feedback.timeout(wait) <= PRESS);
        let mut terminal = Terminal::new(TestBackend::new(5, 1)).unwrap();
        let mut draw = |feedback: &mut Feedback| {
            terminal.draw(|f| feedback.draw(f, &targets, Some((1, 0).into()))).unwrap();
            terminal.backend().buffer()[(1, 0)].clone()
        };
        assert_eq!(draw(&mut feedback).bg, theme::get().blue);
        feedback.expire(end);
        assert_eq!(feedback.timeout(wait), wait);
        assert!(draw(&mut feedback).modifier.contains(Modifier::REVERSED));
        feedback.handle(&targets, mouse(Down(MouseButton::Left), 1));
        assert!(feedback.handle(&targets, mouse(Moved, 4)));
        assert!(feedback.pressed_until.is_none());
        assert!(feedback.handle(&targets, mouse(Moved, 5)));
        assert!(feedback.target.is_none());
    }

    #[test]
    fn a_nested_mark_and_a_dialog_take_precedence_over_the_row() {
        let targets = Targets::default();
        let row = Rect::new(0, 0, 8, 1);
        targets.add(row, Hit::Row(2));
        targets.add(Rect::new(0, 0, 2, 1), Hit::Mark(2));
        let mut feedback = Feedback::default();
        feedback.handle(&targets, mouse(Moved, 3));
        let mut terminal = Terminal::new(TestBackend::new(5, 1)).unwrap();
        let mut draw = |feedback: &mut Feedback| {
            terminal
                .draw(|f| {
                    f.buffer_mut()[(4, 0)].set_bg(theme::get().selected);
                    feedback.draw(f, &targets, Some((3, 0).into()));
                })
                .unwrap();
            terminal.backend().buffer().clone()
        };
        let buffer = draw(&mut feedback);
        assert!(!buffer[(0, 0)].modifier.contains(Modifier::REVERSED));
        assert!(buffer[(3, 0)].modifier.contains(Modifier::REVERSED));
        assert!(!buffer[(4, 0)].modifier.contains(Modifier::REVERSED));
        targets.add(row, Hit::Nothing);
        assert!(!draw(&mut feedback)[(3, 0)].modifier.contains(Modifier::REVERSED));
        assert!(feedback.target.is_none());
        targets.clear();
        targets.add(row, Hit::Row(2));
        assert!(!draw(&mut feedback)[(3, 0)].modifier.contains(Modifier::REVERSED));
    }

    fn app(home: &Path) -> App {
        let mut app = App::new(Config::parse(home, "").unwrap(), Start::Clean);
        while app.scan.is_some() {
            app.receive();
        }
        app
    }

    #[test]
    fn keyboard_resize_focus_loss_and_opening_help_clear_a_pressed_button() {
        let home = tempfile::tempdir().unwrap();
        let mut app = app(home.path());
        app.targets.add(Rect::new(0, 0, 4, 1), Hit::Key(KeyCode::Char('1')));
        app.targets.add(Rect::new(4, 0, 1, 1), Hit::Key(KeyCode::Char('?')));
        for event in [Event::Key(KeyCode::Home.into()), Event::Resize(40, 12), Event::FocusLost] {
            app.mouse(mouse(Down(MouseButton::Left), 1));
            assert!(app.feedback.pressed_until.is_some());
            assert!(matches!(app.input(Event::Mouse(mouse(Moved, 2))), input::Response::Motion(false)));
            app.input(event);
            assert!(app.hovered().is_none() && app.feedback.pressed_until.is_none());
        }
        app.mouse(mouse(Down(MouseButton::Left), 4));
        assert!(matches!(app.mode, Mode::Help));
        assert!(app.hovered().is_none() && app.feedback.pressed_until.is_none());
    }

    #[test]
    fn finishing_a_removal_clears_the_dialog_target_even_if_the_shortcut_stays() {
        let home = tempfile::tempdir().unwrap();
        let mut app = app(home.path());
        let (tx, rx) = channel();
        app.mode = Mode::Removing(Removing {
            rx,
            cancel: Arc::default(),
            total: 0,
            done: 0,
            count: 0,
            at: 0,
            path: PathBuf::new(),
        });
        app.targets.add(Rect::new(0, 0, 4, 1), Hit::Key(KeyCode::Esc));
        app.mouse(mouse(Moved, 1));
        assert!(app.hovered().is_some());
        tx.send(Step::End).unwrap();
        app.receive();
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.hovered().is_none());
    }
}
