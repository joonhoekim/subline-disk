//! Mouse and keyboard commands for the current tab and modal dialogs.
use super::*;

pub(super) enum Response {
    Quit,
    Redraw,
    Motion(bool),
}

impl App {
    pub(super) fn input(&mut self, event: Event) -> Response {
        match event {
            Event::Mouse(m) => return self.mouse(m),
            Event::Paste(text) => {
                self.clear_pointer();
                match self.mode {
                    Mode::Search => self.list.query.insert_clipped(&text, 4096),
                    Mode::Normal if self.tab == Tab::Benchmark => self.bench.paste(&text),
                    _ => {}
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if self.key(key) {
                    return Response::Quit;
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Release => {}
            Event::Key(_) | Event::Resize(..) | Event::FocusLost => self.clear_pointer(),
            _ => {}
        }
        Response::Redraw
    }

    pub(super) fn clear_pointer(&mut self) {
        self.release();
        self.mouse = None;
        self.feedback = feedback::Feedback::default();
    }

    // The same shortcut can be active in two different dialogs.
    pub(super) fn input_mode(&self) -> (std::mem::Discriminant<Mode>, bool, bool) {
        (std::mem::discriminant(&self.mode), self.bench.modal(), self.bench.running())
    }

    pub(super) fn mouse(&mut self, m: MouseEvent) -> Response {
        let at = Position::new(m.column, m.row);
        self.mouse = Some(at);
        let changed = self.feedback.handle(&self.targets, m) || self.drag.is_some();
        let mode = self.input_mode();
        if self.dispatch_mouse(m, at) {
            return Response::Quit;
        }
        if mode != self.input_mode() {
            self.clear_pointer();
        }
        match m.kind {
            MouseEventKind::Moved | MouseEventKind::Drag(_) => Response::Motion(changed),
            _ => Response::Redraw,
        }
    }

    fn dispatch_mouse(&mut self, m: MouseEvent, at: Position) -> bool {
        match m.kind {
            MouseEventKind::ScrollDown => self.wheel(3),
            MouseEventKind::ScrollUp => self.wheel(-3),
            MouseEventKind::Drag(MouseButton::Left) => self.drag_to(m.column),
            // Without a button: the release was not told.
            MouseEventKind::Up(MouseButton::Left) | MouseEventKind::Moved => self.release(),
            MouseEventKind::Down(MouseButton::Left) => {
                self.release();
                if let Some((_, hit)) = self.targets.at(at) {
                    return self.click(hit);
                }
            }
            // Marks, wherever on it the click is.
            MouseEventKind::Down(MouseButton::Right) if matches!(self.mode, Mode::Normal) => {
                match self.targets.at(at) {
                    Some((_, Hit::Row(n))) => return self.click(Hit::Mark(n)),
                    Some((_, Hit::Tile(path))) => {
                        self.clicked = None;
                        self.click(Hit::Tile(path));
                        self.clicked = None;
                        self.pick();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        false
    }

    /// What the mouse is on, unless it drags something.
    fn pointer_target(&self) -> Option<(Rect, Hit)> {
        self.mouse.filter(|_| self.drag.is_none()).and_then(|at| self.targets.at(at))
    }

    pub(super) fn hovered(&self) -> Option<(Rect, Hit)> {
        self.pointer_target().filter(|hit| self.feedback.is_on(hit))
    }

    pub(super) fn wheel(&mut self, by: isize) {
        match &mut self.mode {
            Mode::Confirm { scroll } => *scroll = scroll.saturating_add_signed(by),
            Mode::Help | Mode::Removing(_) => {}
            _ => match self.tab {
                Tab::Clean => self.view.wheel(by),
                Tab::Disk => self.disk_view.wheel(by),
                Tab::History => self.history_scroll = self.history_scroll.saturating_add_signed(by),
                Tab::Health
                    if self.health_flow.list.overflows()
                        && matches!(self.pointer_target(), Some((_, Hit::Drive(_)))) =>
                {
                    self.health_flow.list.scroll(by.signum() as i32);
                }
                Tab::Health => self.health_scroll = self.health_flow.scroll(self.health_scroll, by),
                Tab::Benchmark => self.bench.wheel(by),
            },
        }
    }

    pub(super) fn click(&mut self, hit: Hit) -> bool {
        // A click elsewhere ends typing, and is not typed.
        if matches!(self.mode, Mode::Search) && !matches!(hit, Hit::Key(KeyCode::Enter | KeyCode::Esc)) {
            self.mode = Mode::Normal;
        }
        let last = self.clicked.take();
        let twice = |hit: &Hit| last.as_ref().is_some_and(|(when, h)| h == hit && when.elapsed() < DOUBLE_CLICK);
        match hit {
            Hit::Key(code) => return self.dispatch_key(code.into()),
            Hit::Drive(n) => {
                self.select_drive(n);
                self.health_flow.list.hold();
            }
            Hit::Section(n, section) => self.health_flow.toggle(n, section, self.health_scroll),
            Hit::Row(n) => {
                self.select(n);
                let group = match self.list.current(&self.config.home) {
                    Some(Row::Group(k)) if self.tab == Tab::Clean => Some(k),
                    _ => None,
                };
                if let Some(k) = group {
                    self.list.fold(k);
                } else if twice(&Hit::Row(n)) {
                    return self.key(KeyCode::Enter.into());
                } else {
                    self.clicked = Some((Instant::now(), Hit::Row(n)));
                }
            }
            Hit::Mark(n) => {
                self.select(n);
                match self.tab {
                    Tab::Clean => {
                        self.list.toggle(&self.config.home);
                        self.select(n);
                    }
                    Tab::Disk => self.pick(),
                    Tab::History | Tab::Health | Tab::Benchmark => {}
                }
            }
            Hit::Tile(path) => {
                let hit = Hit::Tile(path.clone());
                self.explore.select_path(&path);
                self.disk_view.hold();
                if twice(&hit) {
                    return self.key(KeyCode::Enter.into());
                }
                self.clicked = Some((Instant::now(), hit));
            }
            Hit::Folder(path) => self.explore.go(&path),
            Hit::Grip => self.grab(twice(&Hit::Grip)),
            Hit::Nothing => {}
        }
        false
    }

    fn select(&mut self, n: usize) {
        match self.tab {
            Tab::Clean => self.list.select(&self.config.home, n),
            Tab::Disk => self.explore.select(n),
            Tab::History | Tab::Health | Tab::Benchmark => {}
        }
    }

    /// Returns true to quit.
    pub(super) fn key(&mut self, key: KeyEvent) -> bool {
        self.clear_pointer();
        self.dispatch_key(key)
    }

    fn dispatch_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.bench.running() {
                self.bench.cancel();
                return false;
            }
            // Stops a deletion first: quitting would hide how far it came.
            if let Mode::Removing(r) = &self.mode {
                r.cancel.store(true, Relaxed);
                return false;
            }
            return true;
        }
        match &mut self.mode {
            Mode::Help => self.mode = Mode::Normal,
            Mode::Search => match key.code {
                KeyCode::Enter => self.mode = Mode::Normal,
                KeyCode::Esc => {
                    self.list.query.clear();
                    self.mode = Mode::Normal;
                }
                _ => {
                    let _ = self.list.query.key(&key);
                }
            },
            Mode::Confirm { scroll } => match key.code {
                KeyCode::Char('y') => {
                    self.asked = None;
                    self.remove_marked();
                }
                KeyCode::Char('n' | 'q') | KeyCode::Esc => {
                    self.mode = Mode::Normal;
                    if let Some(path) = self.asked.take() {
                        self.list.marks.remove(&path);
                        self.list.items.retain(|i| i.kind != Kind::Picked || i.path != path);
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll += 10,
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                _ => {}
            },
            Mode::Removing(r) => {
                if key.code == KeyCode::Esc {
                    r.cancel.store(true, Relaxed);
                }
            }
            Mode::Normal if self.tab == Tab::Benchmark && self.bench.modal() => self.bench.key(key),
            Mode::Normal => return self.normal_key(key.code),
        }
        false
    }

    pub(super) fn normal_key(&mut self, code: KeyCode) -> bool {
        if self.tab == Tab::Benchmark && self.bench.modal() {
            self.bench.key(code);
            return false;
        }
        match code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('1') => self.tab = Tab::Clean,
            KeyCode::Char('2') => self.open_disk(),
            KeyCode::Char('3') => self.tab = Tab::History,
            KeyCode::Char('4') => self.open_health(),
            KeyCode::Char('5') => self.open_benchmark(),
            KeyCode::Tab => match self.tab {
                Tab::Clean => self.open_disk(),
                Tab::Disk => self.tab = Tab::History,
                Tab::History => self.open_health(),
                Tab::Health => self.open_benchmark(),
                Tab::Benchmark => self.tab = Tab::Clean,
            },
            _ if self.tab == Tab::Benchmark => self.bench.key(code),
            _ if self.tab == Tab::Health => match code {
                KeyCode::Char('r') => self.check_health(false),
                KeyCode::Char('n') if self.checking.is_none() => self.smartctl.request(),
                KeyCode::Esc => self.smartctl.cancel(),
                KeyCode::Char('S') if self.checking.is_none() && self.smartctl.message().is_none() => {
                    self.unlock = Some(Unlock::Check);
                }
                KeyCode::Char('a') => self.select_drive(0),
                KeyCode::Up | KeyCode::Char('k') => self.select_drive(self.drive_row.saturating_sub(1)),
                KeyCode::Down | KeyCode::Char('j') => self.select_drive(self.drive_row + 1),
                KeyCode::PageDown | KeyCode::PageUp => {
                    self.health_scroll = self.health_flow.page(self.health_scroll, code == KeyCode::PageDown);
                }
                KeyCode::Left => self.health_scroll = self.health_flow.scroll(self.health_scroll, -1),
                KeyCode::Right => self.health_scroll = self.health_flow.scroll(self.health_scroll, 1),
                KeyCode::Home | KeyCode::End | KeyCode::Char('g' | 'G') => {
                    self.health_flow.unfocus();
                    self.health_scroll =
                        if matches!(code, KeyCode::Home | KeyCode::Char('g')) { 0 } else { self.health_flow.len() };
                }
                KeyCode::Char(c) => self.health_flow.key(c, self.drive_row, self.health_scroll),
                _ => {}
            },
            KeyCode::Char('S') if root::locked() => self.unlock = Some(Unlock::Scan),
            KeyCode::Char('d') | KeyCode::Delete => self.ask(),
            KeyCode::Char('u') => self.list.clear_marks(),
            KeyCode::Char('p') => self.toggle_pane(),
            _ => match self.tab {
                Tab::Clean => return self.clean_key(code),
                Tab::Disk => self.disk_key(code),
                Tab::History => self.history_scroll = scrolled(self.history_scroll, code),
                Tab::Health | Tab::Benchmark => unreachable!(),
            },
        }
        if self.defer_scan && matches!(self.tab, Tab::Clean | Tab::Disk) {
            self.rescan();
        }
        false
    }

    pub(super) fn select_drive(&mut self, index: usize) {
        let last = self.health.as_ref().map_or(0, |h| h.devices.len());
        self.health_flow.list.follow();
        self.drive_row = index.min(last);
        self.health_flow.unfocus();
        self.health_scroll = 0;
    }

    pub(super) fn open_health(&mut self) {
        self.tab = Tab::Health;
        if self.health.is_none() {
            self.check_health(false);
        }
    }

    pub(super) fn open_benchmark(&mut self) {
        self.tab = Tab::Benchmark;
        self.bench.open(&self.config.home);
    }

    fn open_disk(&mut self) {
        self.tab = Tab::Disk;
        if self.explore.tree.is_none() && self.explore.progress().is_none() {
            // The root of a Mac is a sealed system volume; what fills it is in home.
            let base = if cfg!(target_os = "macos") { self.config.home.clone() } else { "/".into() };
            self.explore.open(base, false);
        }
    }

    fn clean_key(&mut self, code: KeyCode) -> bool {
        let home = self.config.home.clone();
        match code {
            KeyCode::Down | KeyCode::Char('j') => self.list.move_by(&home, 1),
            KeyCode::Up | KeyCode::Char('k') => self.list.move_by(&home, -1),
            KeyCode::PageDown => self.list.move_by(&home, 15),
            KeyCode::PageUp => self.list.move_by(&home, -15),
            KeyCode::Home | KeyCode::Char('g') => self.list.move_by(&home, isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.list.move_by(&home, isize::MAX / 2),
            KeyCode::Char(']') => self.list.jump(&home, true),
            KeyCode::Char('[') => self.list.jump(&home, false),
            KeyCode::Char(' ') => self.list.toggle(&home),
            KeyCode::Char('a') => self.list.toggle_all_safe(&home),
            KeyCode::Char('v') => {
                let at = self.list.current(&home);
                self.list.anchor = if self.list.anchor.is_some() { None } else { at };
            }
            KeyCode::Char('/') => self.mode = Mode::Search,
            KeyCode::Char('s') => {
                self.list.sort = match self.list.sort {
                    Sort::Size => Sort::Oldest,
                    Sort::Oldest => Sort::Grown,
                    Sort::Grown => Sort::Name,
                    Sort::Name => Sort::Size,
                }
            }
            KeyCode::Char('o') => {
                self.list.min_age = match self.list.min_age {
                    0 => 7,
                    7 => 30,
                    30 => 90,
                    _ => 0,
                }
            }
            KeyCode::Char('z') => self.list.show_small = !self.list.show_small,
            KeyCode::Char('r') if self.scan.is_none() => self.rescan(),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => match self.list.current(&home) {
                Some(Row::Item(path)) if path.is_absolute() => {
                    // A command item shows its folder, a file shows the folder it is in.
                    let dir = if path.is_file() { path.parent().map(Into::into).unwrap_or(path) } else { path };
                    self.explore.show(&dir);
                    self.tab = Tab::Disk;
                }
                Some(Row::Group(k)) => self.list.fold(k),
                Some(Row::Small(_)) => self.list.show_small = true,
                _ => {}
            },
            KeyCode::Left | KeyCode::Char('h') => match self.list.current(&home) {
                Some(Row::Group(k)) if self.list.is_folded(k) => {}
                Some(Row::Group(k)) => self.list.fold(k),
                Some(_) => self.list.jump(&home, false),
                None => {}
            },
            KeyCode::Esc => self.step_back(),
            _ => {}
        }
        false
    }

    /// Esc undoes one thing at a time and does not quit by surprise.
    fn step_back(&mut self) {
        if self.list.anchor.take().is_some() {
            return;
        }
        if !self.errors.is_empty() {
            self.errors.clear();
        } else if !self.list.query.is_empty() {
            self.list.query.clear();
        } else {
            self.list.min_age = 0;
        }
    }

    /// The keys that do something else on the map than in the list. Returns false for the others.
    fn map_key(&mut self, code: KeyCode) -> bool {
        let to = match code {
            KeyCode::Left | KeyCode::Char('h') => To::Left,
            KeyCode::Right | KeyCode::Char('l') => To::Right,
            KeyCode::Up | KeyCode::Char('k') => To::Up,
            KeyCode::Down | KeyCode::Char('j') => To::Down,
            KeyCode::PageDown | KeyCode::PageUp => {
                self.disk_view.wheel(if code == KeyCode::PageDown { 12 } else { -12 });
                return true;
            }
            KeyCode::Char(' ') => {
                self.pick();
                return true;
            }
            KeyCode::Char('+' | '=') => {
                self.explore.zoom = (self.explore.zoom + 1).min(map::ZOOMS.len() - 1);
                return true;
            }
            KeyCode::Char('-') => {
                self.explore.zoom = self.explore.zoom.saturating_sub(1);
                return true;
            }
            _ => return false,
        };
        if let Some(path) = map::next(&self.tiles, &self.explore.current_rel().unwrap_or_default(), to) {
            self.explore.select_path(&path);
        }
        true
    }

    fn disk_key(&mut self, code: KeyCode) {
        if !self.explore.as_list && self.explore.here().is_some() && self.map_key(code) {
            return;
        }
        match code {
            KeyCode::Char('m') => self.explore.as_list = !self.explore.as_list,
            KeyCode::Down | KeyCode::Char('j') => self.explore.move_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.explore.move_by(-1),
            KeyCode::PageDown => self.explore.move_by(15),
            KeyCode::PageUp => self.explore.move_by(-15),
            KeyCode::Home | KeyCode::Char('g') => self.explore.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.explore.move_by(isize::MAX / 2),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => self.explore.enter(),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                if matches!(self.explore.up(), Move::Leave) {
                    self.tab = Tab::Clean;
                }
            }
            KeyCode::Char('s') => self.explore.toggle_age(),
            KeyCode::Char('~') => self.explore.open(self.config.home.clone(), false),
            KeyCode::Char('r') => self.explore.open(self.explore.folder(), self.explore.from_list),
            KeyCode::Char(' ') => {
                self.pick();
                self.explore.move_by(1);
            }
            KeyCode::Esc => {
                if self.explore.progress().is_some() {
                    self.explore.stop();
                }
                self.errors.clear();
            }
            _ => {}
        }
    }

    /// Marks what is under the cursor of the disk view, or takes the mark away.
    pub(super) fn pick(&mut self) {
        let Some(path) = self.explore.current_path() else { return };
        self.errors.clear();
        if self.list.marks.remove(&path) {
            self.list.items.retain(|i| i.kind != Kind::Picked || i.path != path);
            return;
        }
        let known = self.list.get(&path);
        // Something with a command of its own is freed by that.
        let command = known.is_some_and(|i| !i.deletes());
        let why =
            if command { None } else { remove::check(&path, &self.config.allowed()).err().map(|e| e.to_string()) };
        let why = why.or_else(|| known.is_some_and(|i| i.in_use).then(|| "a running process uses it".into()));
        if let Some(why) = why {
            self.errors.push(format!("{}: {why}", short(&self.config.home, &path)));
            return;
        }
        if known.is_none() {
            let Some(node) = self.explore.current() else { return };
            self.list.items.push(scan::pick(path.clone(), node.size, node.files, node.changed));
            let (tx, p) = (self.risks.0.clone(), path.clone());
            std::thread::spawn(move || tx.send((p.clone(), scan::risks(&p))));
        }
        self.list.marks.insert(path);
    }
}

fn scrolled(at: usize, code: KeyCode) -> usize {
    match code {
        KeyCode::Down | KeyCode::Char('j') => at + 1,
        KeyCode::Up | KeyCode::Char('k') => at.saturating_sub(1),
        KeyCode::PageDown => at + 15,
        KeyCode::PageUp => at.saturating_sub(15),
        KeyCode::Home | KeyCode::Char('g') => 0,
        _ => at,
    }
}
