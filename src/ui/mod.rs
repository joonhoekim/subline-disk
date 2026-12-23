//! The screen: candidates, the disk, and what earlier runs did.

mod draw;
mod explore;
mod list;
mod map;
mod paint;
mod pane;
mod theme;

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Position, Rect};

use crate::config::Config;
use crate::held::Held;
use crate::model::{Action, Item, Kind, short};
use crate::remove::{self, Allowed};
use crate::scan::{self, Msg};
use crate::state::{Removed, State};
use crate::{root, system};
use explore::{Explore, Move};
use list::{List, Row, Sort};
use map::{Tile, To};
use paint::{Hit, Targets, View};
use pane::{Drag, Place};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clean,
    Disk,
    History,
}

enum Mode {
    Normal,
    /// Typing a filter.
    Search,
    Help,
    Confirm {
        scroll: usize,
    },
    Removing(Removing),
}

struct Removing {
    rx: Receiver<Step>,
    cancel: Arc<AtomicBool>,
    total: u64,
    done: u64,
    count: usize,
    at: usize,
    path: PathBuf,
}

enum Step {
    Start(PathBuf),
    Freed(u64),
    Removed(PathBuf, u64),
    /// With what was freed before that.
    Failed(PathBuf, String, u64),
    End,
}

/// A path, what git says would be lost with it, and its inode.
type Risks = (PathBuf, (Vec<String>, Option<(u64, u64)>));

/// What needs the terminal for a password, and goes on afterwards.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unlock {
    ThenScan,
    ThenRemove,
}

#[derive(Default, Clone, Copy)]
pub struct Disk {
    pub total: u64,
    pub used: u64,
    /// Without the blocks reserved for root, so less than `total - used`.
    pub free: u64,
}

impl Disk {
    pub fn of(path: &std::path::Path) -> Self {
        rustix::fs::statvfs(path)
            .map(|s| Self {
                total: s.f_blocks * s.f_frsize,
                used: (s.f_blocks - s.f_bfree) * s.f_frsize,
                free: s.f_bavail * s.f_frsize,
            })
            .unwrap_or_default()
    }
}

/// Gives the mouse back to the terminal, also after a panic.
struct Mouse;

impl Mouse {
    fn take() -> Self {
        let _ = execute!(std::io::stdout(), EnableMouseCapture);
        Self
    }
}

impl Drop for Mouse {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), DisableMouseCapture);
    }
}

const DOUBLE_CLICK: Duration = Duration::from_millis(400);

pub struct App {
    config: Config,
    state: State,
    tab: Tab,
    mode: Mode,
    list: List,
    explore: Explore,
    history: Vec<Removed>,
    history_scroll: usize,
    scan: Option<(Receiver<Msg>, Arc<AtomicBool>)>,
    unlock: Option<Unlock>,
    rescan_after: bool,
    /// Marked by `d` itself: the mark goes when the answer is no.
    asked: Option<PathBuf>,
    /// Git warnings for picked paths, read in the background.
    risks: (Sender<Risks>, Receiver<Risks>),
    disk: Disk,
    freed: u64,
    errors: Vec<String>,
    tick: usize,
    view: View,
    disk_view: View,
    targets: Targets,
    mouse: Option<Position>,
    /// The last click on a row or a tile, for the second one of a double click.
    clicked: Option<(Instant, Hit)>,
    /// The map as it was drawn last.
    tiles: Vec<Tile>,
    place: Cell<Option<Place>>,
    drag: Option<Drag>,
}

impl App {
    pub fn new(config: Config, look_at: Option<PathBuf>) -> Self {
        let state = State::load(&config.home);
        let mut app = Self {
            disk: Disk::of(&config.home),
            history: state.removed(),
            state,
            tab: Tab::Clean,
            mode: Mode::Normal,
            list: List::default(),
            explore: Explore::default(),
            history_scroll: 0,
            scan: None,
            unlock: None,
            rescan_after: false,
            asked: None,
            risks: channel(),
            freed: 0,
            errors: vec![],
            tick: 0,
            view: View::default(),
            disk_view: View::default(),
            tiles: vec![],
            place: Cell::new(None),
            drag: None,
            targets: Targets::default(),
            mouse: None,
            clicked: None,
            config,
        };
        app.rescan();
        if let Some(path) = look_at {
            app.explore.open(path, false);
            app.tab = Tab::Disk;
        }
        app
    }

    fn rescan(&mut self) {
        if let Some((_, cancel)) = self.scan.take() {
            cancel.store(true, Relaxed);
        }
        let before: HashMap<_, _> =
            self.state.earlier().map(|d| d.sizes.clone().into_iter().collect()).unwrap_or_default();
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let picked = |i: &Item| i.kind == Kind::Picked;
        self.list.items.retain(picked);
        let left: Vec<_> = self.list.items.iter().map(|i| i.path.clone()).collect();
        self.list.marks.retain(|m| left.contains(m));
        self.errors.clear();
        self.disk = Disk::of(&self.config.home);
        scan::start(self.config.clone(), before, tx, cancel.clone());
        self.scan = Some((rx, cancel));
    }

    /// Returns the bytes freed.
    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<u64> {
        theme::init();
        let mut mouse = Mouse::take();
        loop {
            self.receive();
            if let Some(then) = self.unlock.take() {
                drop(mouse);
                ratatui::restore();
                println!("Paths owned by root need your password.");
                let ok = root::unlock();
                *terminal = ratatui::init();
                terminal.clear()?;
                mouse = Mouse::take();
                match then {
                    _ if !ok => self.errors.push("sudo did not accept".into()),
                    Unlock::ThenScan => self.rescan(),
                    Unlock::ThenRemove => {
                        // Folders of root were not measured without the password.
                        self.rescan_after = true;
                        self.remove_marked();
                    }
                }
            }
            terminal.draw(|f| self.draw(f))?;
            let busy = self.busy();
            if !event::poll(Duration::from_millis(if busy { 80 } else { 500 }))? {
                self.tick += 1;
                continue;
            }
            // The mouse sends more events than are worth a frame each.
            loop {
                let quit = match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.key(key),
                    Event::Mouse(m) if self.mouse(m) => return Ok(self.freed),
                    Event::Mouse(m) if matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) => {
                        if event::poll(Duration::ZERO)? {
                            continue;
                        }
                        false
                    }
                    _ => false,
                };
                if quit {
                    return Ok(self.freed);
                }
                break;
            }
        }
    }

    fn busy(&self) -> bool {
        self.scan.is_some() || self.explore.progress().is_some() || matches!(self.mode, Mode::Removing(_))
    }

    fn receive(&mut self) {
        self.explore.receive();
        while let Ok((path, (warnings, id))) = self.risks.1.try_recv() {
            if let Some(i) = self.list.items.iter_mut().find(|i| i.path == path) {
                i.warnings = warnings;
                // Seen first by this side when it can, by root otherwise.
                i.id = i.id.or(id);
            }
        }
        let mut done = false;
        while let Some(Ok(msg)) = self.scan.as_ref().map(|(rx, _)| rx.try_recv()) {
            let place = |items: &mut Vec<Item>, item: Item| match items.iter_mut().find(|i| i.path == item.path) {
                Some(i) => *i = item,
                None => items.push(item),
            };
            match msg {
                Msg::Found(item) | Msg::Measured(item) => place(&mut self.list.items, *item),
                Msg::Dropped(path) => {
                    self.list.items.retain(|i| i.path != path);
                    self.list.marks.remove(&path);
                }
                Msg::Done => done = true,
            }
        }
        if done {
            self.scan = None;
            self.errors.extend(root::trouble());
            let sizes: BTreeMap<_, _> =
                self.list.items.iter().filter_map(|i| Some((i.path.clone(), i.size?))).collect();
            self.state.save_day(self.disk.used, sizes);
        }
        self.receive_removed();
    }

    fn receive_removed(&mut self) {
        let Mode::Removing(r) = &mut self.mode else { return };
        let mut end = false;
        while let Ok(step) = r.rx.try_recv() {
            match step {
                Step::Start(path) => (r.path, r.at) = (path, r.at + 1),
                Step::Freed(n) => r.done += n,
                Step::Removed(path, size) => {
                    self.freed += size;
                    self.state.record(&path, size);
                    self.explore.removed(&path);
                    if self.list.get(&path).is_some_and(Item::deletes) {
                        self.list.removed(&path, size);
                    } else {
                        self.list.items.retain(|i| i.path != path);
                        self.list.marks.remove(&path);
                    }
                }
                Step::Failed(path, why, size) => {
                    if size > 0 {
                        self.freed += size;
                        self.state.record(&path, size);
                        for i in self.list.items.iter_mut().filter(|i| i.path == path) {
                            i.size = i.size.map(|s| s.saturating_sub(size));
                        }
                    }
                    self.errors.push(format!("{}: {why}", short(&self.config.home, &path)));
                }
                Step::End => end = true,
            }
        }
        if end {
            self.mode = Mode::Normal;
            self.history = self.state.removed();
            self.disk = Disk::of(&self.config.home);
            if std::mem::take(&mut self.rescan_after) {
                let errors = std::mem::take(&mut self.errors);
                self.rescan();
                self.errors = errors;
            }
        }
    }

    /// Returns true to quit.
    fn mouse(&mut self, m: MouseEvent) -> bool {
        let at = Position::new(m.column, m.row);
        self.mouse = Some(at);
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
    fn hovered(&self) -> Option<(Rect, Hit)> {
        self.mouse.filter(|_| self.drag.is_none()).and_then(|at| self.targets.at(at))
    }

    fn wheel(&mut self, by: isize) {
        match &mut self.mode {
            Mode::Confirm { scroll } => *scroll = scroll.saturating_add_signed(by),
            Mode::Help | Mode::Removing(_) => {}
            _ => match self.tab {
                Tab::Clean => self.view.wheel(by),
                Tab::Disk => self.disk_view.wheel(by),
                Tab::History => self.history_scroll = self.history_scroll.saturating_add_signed(by),
            },
        }
    }

    fn click(&mut self, hit: Hit) -> bool {
        // A click elsewhere ends typing, and is not typed.
        if matches!(self.mode, Mode::Search) && !matches!(hit, Hit::Key(KeyCode::Enter | KeyCode::Esc)) {
            self.mode = Mode::Normal;
        }
        let last = self.clicked.take();
        let twice = |hit: &Hit| last.as_ref().is_some_and(|(when, h)| h == hit && when.elapsed() < DOUBLE_CLICK);
        match hit {
            Hit::Key(code) => return self.key(code.into()),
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
                    Tab::History => {}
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
            Tab::History => {}
        }
    }

    /// Returns true to quit.
    fn key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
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
                KeyCode::Backspace => {
                    self.list.query.pop();
                }
                KeyCode::Char(c) => self.list.query.push(c),
                _ => {}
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
            Mode::Normal => return self.normal_key(key.code),
        }
        false
    }

    fn normal_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('1') => self.tab = Tab::Clean,
            KeyCode::Char('2') => self.open_disk(),
            KeyCode::Char('3') => self.tab = Tab::History,
            KeyCode::Tab => match self.tab {
                Tab::Clean => self.open_disk(),
                Tab::Disk => self.tab = Tab::History,
                Tab::History => self.tab = Tab::Clean,
            },
            KeyCode::Char('S') if root::locked() => self.unlock = Some(Unlock::ThenScan),
            KeyCode::Char('d') | KeyCode::Delete => self.ask(),
            KeyCode::Char('u') => self.list.clear_marks(),
            KeyCode::Char('p') => self.toggle_pane(),
            _ => match self.tab {
                Tab::Clean => return self.clean_key(code),
                Tab::Disk => self.disk_key(code),
                Tab::History => self.history_scroll = scrolled(self.history_scroll, code),
            },
        }
        false
    }

    fn ask(&mut self) {
        self.errors.clear();
        let had_marks = !self.list.marks.is_empty();
        // With nothing marked, the row under the cursor is meant.
        if self.list.marks.is_empty() {
            match self.tab {
                Tab::Clean => {
                    if let Some(i) = self.list.current_item(&self.config.home).filter(|i| !i.in_use) {
                        let path = i.path.clone();
                        self.list.marks.insert(path);
                    }
                }
                Tab::Disk => self.pick(),
                Tab::History => {}
            }
        }
        if !had_marks {
            self.asked = self.list.marks.iter().next().cloned();
        }
        if !self.list.marked().is_empty() {
            self.mode = Mode::Confirm { scroll: 0 };
        }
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
    fn pick(&mut self) {
        let Some(path) = self.explore.current_path() else { return };
        self.errors.clear();
        if self.list.marks.remove(&path) {
            self.list.items.retain(|i| i.kind != Kind::Picked || i.path != path);
            return;
        }
        let known = self.list.get(&path);
        // Something with a command of its own is freed by that.
        let command = known.is_some_and(|i| !i.deletes());
        let why = if command { None } else { remove::check(&path, &self.allowed()).err().map(|e| e.to_string()) };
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

    fn allowed(&self) -> Allowed {
        Allowed { home: self.config.home.clone(), roots: self.config.projects.clone(), keep: self.config.keep.clone() }
    }

    fn remove_marked(&mut self) {
        let mut items: Vec<Item> = self.list.marked().into_iter().cloned().collect();
        if items.iter().any(|i| i.root) && !root::ready() {
            self.unlock = Some(Unlock::ThenRemove);
            return;
        }
        // Commands last: the nix garbage collector then frees what deleted links held.
        items.sort_by_key(|i| (!i.deletes(), i.path == std::path::Path::new("/nix/store")));
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.mode = Mode::Removing(Removing {
            rx,
            cancel: cancel.clone(),
            total: items.iter().filter_map(|i| i.size).sum(),
            done: 0,
            count: items.len(),
            at: 0,
            path: PathBuf::new(),
        });
        let allowed = self.allowed();
        std::thread::spawn(move || {
            for item in items {
                if cancel.load(Relaxed) {
                    break;
                }
                let _ = tx.send(Step::Start(item.path.clone()));
                let _ = tx.send(match remove_one(&item, &allowed, &tx, &cancel) {
                    (Ok(()), size) => Step::Removed(item.path, size),
                    (Err(e), size) => Step::Failed(item.path, format!("{e:#}"), size),
                });
            }
            let _ = tx.send(Step::End);
        });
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

/// Frees one item. The bytes count also when it fails halfway.
fn remove_one(item: &Item, allowed: &Allowed, tx: &Sender<Step>, cancel: &AtomicBool) -> (Result<()>, u64) {
    let sum = std::sync::atomic::AtomicU64::new(0);
    let freed = |n: u64| {
        sum.fetch_add(n, Relaxed);
        let _ = tx.send(Step::Freed(n));
    };
    let done = free(item, allowed, &freed, cancel);
    (done, sum.into_inner())
}

fn free(item: &Item, allowed: &Allowed, freed: &dyn Fn(u64), cancel: &AtomicBool) -> Result<()> {
    if let Action::Run { command, root } = &item.action {
        let before = system::usage(item);
        run(command, *root)?;
        // Some programs decide by themselves to do nothing, and say it worked.
        if let (Some(before), Some(after)) = (before, system::usage(item)) {
            if after >= before && item.size.is_some_and(|s| s > 0) {
                anyhow::bail!(format!("{} freed nothing", command.join(" ")));
            }
            freed(before.saturating_sub(after));
        }
        return Ok(());
    }
    if item.root {
        return root::remove(item, allowed, freed, cancel);
    }
    let mut held = Held::now();
    if root::open() {
        held.join(root::held());
    }
    let done = remove::remove(&item.path, item.id, allowed, &held, freed, cancel);
    // Files of root in an own folder, such as those a container wrote.
    let denied = done.as_ref().is_err_and(|e| {
        let kinds = e.chain().filter_map(|c| c.downcast_ref::<std::io::Error>()).map(std::io::Error::kind);
        kinds.into_iter().any(|k| k == std::io::ErrorKind::PermissionDenied)
    });
    if denied && root::ready() { root::remove(item, allowed, freed, cancel) } else { done }
}

fn run(command: &[String], root: bool) -> Result<()> {
    let sudo = ["sudo".to_owned(), "-n".to_owned()];
    let all: Vec<&String> = if root { sudo.iter().chain(command).collect() } else { command.iter().collect() };
    let out = std::process::Command::new(all[0])
        .args(&all[1..])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let last = text.lines().last().unwrap_or_default().to_owned();
        anyhow::bail!(format!("{} failed: {last}", command.join(" ")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::fs;
    use std::path::Path;

    fn app(home: &Path) -> App {
        let mut app = App::new(Config::parse(home, "").unwrap(), None);
        while app.scan.is_some() {
            app.receive();
        }
        app
    }

    fn press(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            app.key(code.into());
        }
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        t.backend().to_string()
    }

    fn finish(app: &mut App) {
        while matches!(app.mode, Mode::Removing(_)) {
            app.receive();
        }
    }

    fn home() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for d in ["code/a/target", "code/a/src", ".cache/uv"] {
            fs::create_dir_all(t.path().join(d)).unwrap();
        }
        fs::write(t.path().join("code/a/Cargo.toml"), "x").unwrap();
        fs::write(t.path().join("code/a/src/main.rs"), vec![1; 2 << 20]).unwrap();
        fs::write(t.path().join("code/a/target/out"), vec![1; 4 << 20]).unwrap();
        fs::write(t.path().join(".cache/uv/f"), vec![1; 3 << 20]).unwrap();
        t
    }

    #[test]
    fn deletes_the_marked_and_nothing_else() {
        let t = home();
        let mut app = app(t.path());
        press(&mut app, "ad");
        let text = screen(&mut app, 110, 30);
        assert!(text.contains("~/code/a/target") && text.contains("cannot be undone"), "{text}");
        // Enter opens the dialog in other programs: it must not delete here.
        press(&mut app, "\n");
        assert!(matches!(app.mode, Mode::Confirm { .. }) && t.path().join("code/a/target").exists());
        press(&mut app, "y");
        finish(&mut app);
        assert!(!t.path().join("code/a/target").exists() && !t.path().join(".cache/uv").exists());
        assert!(t.path().join("code/a/src/main.rs").exists());
        assert!(app.errors.is_empty(), "{:?}", app.errors);
        assert!((7 << 20..8 << 20).contains(&app.freed), "{}", app.freed);
        assert_eq!(app.history.len(), 2);
    }

    #[test]
    fn cancelling_deletes_nothing_and_quitting_needs_q() {
        let t = home();
        let mut app = app(t.path());
        press(&mut app, "adn\x1b\x1b\x1b");
        assert!(matches!(app.mode, Mode::Normal) && t.path().join("code/a/target").exists());
        assert!(app.key(KeyCode::Char('q').into()));
    }

    #[test]
    fn a_path_picked_in_the_disk_view_joins_the_marks() {
        let t = home();
        let mut app = app(t.path());
        app.explore.open(t.path().join("code/a"), false);
        while app.explore.progress().is_some() {
            app.receive();
        }
        app.tab = Tab::Disk;
        // Largest first: target, src.
        press(&mut app, "mj ");
        assert_eq!(app.list.marked()[0].kind, Kind::Picked);
        press(&mut app, "dy");
        finish(&mut app);
        assert!(!t.path().join("code/a/src").exists() && t.path().join("code/a/target").exists());
    }

    /// Clicks the first target that does this.
    fn click_on(app: &mut App, is: impl Fn(&Hit) -> bool) {
        screen(app, 126, 36);
        let (area, _) = app.targets.all().into_iter().rev().find(|(_, h)| is(h)).expect("nothing to click");
        let kind = MouseEventKind::Down(MouseButton::Left);
        app.mouse(MouseEvent { kind, column: area.x, row: area.y, modifiers: KeyModifiers::NONE });
    }

    #[test]
    fn the_mouse_alone_marks_cancels_and_deletes() {
        let t = home();
        let mut app = app(t.path());
        let build = app.list.rows(t.path()).iter().position(|r| matches!(r, Row::Item(p) if p.ends_with("target")));
        let build = build.unwrap();
        click_on(&mut app, |h| *h == Hit::Mark(build));
        assert_eq!(app.list.marks.len(), 1);
        assert_eq!(app.list.current_item(t.path()).unwrap().path, t.path().join("code/a/target"));
        click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('d')));
        // The dialog covers the rest: a click beside it does nothing.
        let kind = MouseEventKind::Down(MouseButton::Left);
        app.mouse(MouseEvent { kind, column: 0, row: 35, modifiers: KeyModifiers::NONE });
        assert!(matches!(app.mode, Mode::Confirm { .. }));
        click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('n')));
        assert!(matches!(app.mode, Mode::Normal) && t.path().join("code/a/target").exists());
        click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('d')));
        click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('y')));
        finish(&mut app);
        assert!(!t.path().join("code/a/target").exists() && t.path().join(".cache/uv").exists());
    }

    fn mouse(app: &mut App, kind: MouseEventKind, x: u16) {
        app.mouse(MouseEvent { kind, column: x, row: 20, modifiers: KeyModifiers::NONE });
        screen(app, 150, 36);
    }

    #[test]
    fn the_border_of_the_pane_is_dragged_and_its_width_kept() {
        let left = MouseButton::Left;
        let (down, drag, up) = (MouseEventKind::Down(left), MouseEventKind::Drag(left), MouseEventKind::Up(left));
        let border = |app: &App| app.targets.all().into_iter().find(|(_, h)| *h == Hit::Grip).unwrap().0.x;
        let t = home();
        let mut app = app(t.path());
        screen(&mut app, 150, 36);
        assert_eq!(border(&app), 100);
        // The second column of the border does as well, and nothing jumps.
        mouse(&mut app, down, 101);
        mouse(&mut app, drag, 91);
        assert_eq!(border(&app), 90);
        // The list keeps its room.
        mouse(&mut app, drag, 3);
        assert_eq!(border(&app), 50);
        mouse(&mut app, drag, 81);
        mouse(&mut app, up, 81);
        mouse(&mut app, MouseEventKind::Moved, 120);
        assert_eq!((border(&app), State::load(t.path()).panes.clean.width), (80, Some(70)));
        assert_eq!(app.state.panes.disk, Default::default());

        // At the edge it hides, and comes back as wide as it was.
        mouse(&mut app, down, 80);
        mouse(&mut app, drag, 145);
        mouse(&mut app, up, 145);
        assert_eq!((border(&app), State::load(t.path()).panes.clean.hidden), (149, true));
        mouse(&mut app, down, 149);
        mouse(&mut app, up, 149);
        assert_eq!(border(&app), 80);
        press(&mut app, "p");
        screen(&mut app, 150, 36);
        assert_eq!(border(&app), 149);
        press(&mut app, "p");
        screen(&mut app, 150, 36);

        // Twice gives the usual width again.
        for kind in [down, up, down, up] {
            mouse(&mut app, kind, 80);
        }
        assert_eq!((border(&app), State::load(t.path()).panes.clean), (100, Default::default()));
    }

    #[test]
    fn a_pane_below_only_hides() {
        let t = home();
        let mut app = app(t.path());
        assert!(screen(&mut app, 90, 36).contains("Hide"));
        press(&mut app, "p");
        let text = screen(&mut app, 90, 36);
        assert!(!text.contains("Hide") && text.contains("Details"));
        // Too low for a pane: the key does nothing that could not be seen.
        screen(&mut app, 90, 15);
        press(&mut app, "p");
        assert!(app.state.panes.clean.hidden);
    }

    #[test]
    fn a_click_while_typing_is_not_typed() {
        let t = home();
        let mut app = app(t.path());
        press(&mut app, "/tar");
        click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('s')));
        assert_eq!((app.list.query.as_str(), app.list.sort), ("tar", Sort::Oldest));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn every_screen_draws_at_any_size() {
        let t = home();
        let mut app = app(t.path());
        app.explore.open(t.path().into(), false);
        while app.explore.progress().is_some() {
            app.receive();
        }
        for (w, h) in [(200, 60), (120, 30), (80, 24), (40, 10), (12, 4), (1, 1)] {
            for keys in ["1", "2", "2+", "2m", "2m", "3", "1?", "1ad", "1/zz\n", "\x1b", "1p", "2p", "2m", "2m"] {
                press(&mut app, keys);
                screen(&mut app, w, h);
                app.mode = Mode::Normal;
            }
        }
    }

    #[test]
    fn no_takes_back_the_mark_that_d_made() {
        let t = home();
        let mut app = app(t.path());
        press(&mut app, "jdn");
        assert!(app.list.marks.is_empty());
        press(&mut app, " dn");
        assert_eq!(app.list.marks.len(), 1, "a mark of the user stays");
    }

    fn on_the_map(path: &Path) -> App {
        let mut app = app(path);
        app.explore.open(path.into(), false);
        while app.explore.progress().is_some() {
            app.receive();
        }
        app.tab = Tab::Disk;
        screen(&mut app, 120, 40);
        app
    }

    #[test]
    fn the_map_is_walked_by_arrows_and_folders() {
        let t = home();
        let mut app = on_the_map(t.path());
        assert_eq!(app.explore.current_rel(), Some("code".into()));
        press(&mut app, "j");
        assert_eq!(app.explore.current_rel(), Some(".cache".into()));
        press(&mut app, "k\n");
        assert_eq!((app.explore.folder(), app.explore.current_rel()), (t.path().join("code"), Some("a".into())));
        app.key(KeyCode::Backspace.into());
        assert_eq!((app.explore.folder(), app.explore.current_rel()), (t.path().into(), Some("code".into())));
        // The colours change, and the selection stays in both orders.
        press(&mut app, "js");
        assert_eq!(app.explore.current_rel(), Some(".cache".into()));
    }

    #[test]
    fn a_click_reaches_what_is_deep_inside_and_a_right_click_marks_it() {
        let t = home();
        let mut app = on_the_map(t.path());
        let target = PathBuf::from("code/a/target");
        click_on(&mut app, |h| *h == Hit::Tile(target.clone()));
        assert_eq!(app.explore.current_path(), Some(t.path().join(&target)));
        let hit = app.targets.all().into_iter().rfind(|(_, h)| *h == Hit::Tile(target.clone())).unwrap().0;
        let kind = MouseEventKind::Down(MouseButton::Right);
        app.mouse(MouseEvent { kind, column: hit.x, row: hit.y, modifiers: KeyModifiers::NONE });
        assert!(app.list.marks.contains(&t.path().join(&target)));
        press(&mut app, "dy");
        finish(&mut app);
        assert!(!t.path().join(&target).exists() && t.path().join("code/a/src/main.rs").exists());
        screen(&mut app, 120, 40);
        assert_eq!(app.explore.current_rel(), Some("code".into()));
    }

    #[test]
    fn a_low_screen_scrolls_the_map_and_a_click_does_not_move_it() {
        let t = home();
        let mut app = on_the_map(t.path());
        screen(&mut app, 60, 14);
        let below = |app: &App| app.tiles.iter().map(|t| t.area.bottom()).max().unwrap() > 14;
        assert!(below(&app));
        app.wheel(9);
        let before = screen(&mut app, 60, 14);
        app.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 8,
            modifiers: KeyModifiers::NONE,
        });
        let first_words = |s: &str| s.lines().map(|l| l.split_whitespace().last().map(str::to_owned)).nth(5);
        assert_eq!(first_words(&before), first_words(&screen(&mut app, 60, 14)));
        assert!(app.explore.current_rel().is_some_and(|p| p.iter().count() > 1));
    }
}
