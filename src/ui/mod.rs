//! The screen: candidates, the disk, and what earlier runs did.

mod bench;
mod controls;
mod draw;
mod drives;
mod explore;
mod feedback;
mod input;
mod list;
mod map;
mod overlay;
mod paint;
mod pane;
mod removal;
mod table;
mod text;
mod theme;
mod viewport;

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange,
    EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Position, Rect};

use crate::config::Config;
use crate::held::Held;
use crate::model::{Action, Item, Kind, short};
use crate::remove::{self, Allowed};
use crate::scan::{self, Msg};
use crate::state::{Removed, State};
use crate::{health, root, system};
use explore::{Explore, Move};
use list::{List, Row, Sort};
use map::{Tile, To};
use paint::{Hit, Targets, View};
use pane::{Drag, Place};

pub enum Start {
    Clean,
    Disk(PathBuf),
    Health,
    Benchmark(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clean,
    Disk,
    History,
    Health,
    Benchmark,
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
    Scan,
    Remove,
    Check,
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
        let _ = execute!(std::io::stdout(), EnableMouseCapture, EnableFocusChange, EnableBracketedPaste);
        Self
    }
}

impl Drop for Mouse {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), DisableBracketedPaste, DisableFocusChange, DisableMouseCapture);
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
    smartctl: crate::tools::Availability,
    health: Option<health::Report>,
    health_flow: drives::Flow,
    bench: bench::Panel,
    checking: Option<Receiver<health::Report>>,
    health_scroll: usize,
    /// Row zero is ALL. Individual drives start at one.
    drive_row: usize,
    health_more: bool,
    defer_scan: bool,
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
    feedback: feedback::Feedback,
    mouse: Option<Position>,
    /// The last click on a row or a tile, for the second one of a double click.
    clicked: Option<(Instant, Hit)>,
    /// The map as it was drawn last.
    tiles: Vec<Tile>,
    place: Cell<Option<Place>>,
    drag: Option<Drag>,
}

impl App {
    pub fn new(config: Config, start: Start) -> Self {
        let state = State::load(&config.home);
        let mut app = Self {
            disk: Disk::of(&config.home),
            history: state.removed().unwrap_or_default(),
            state,
            tab: Tab::Clean,
            mode: Mode::Normal,
            list: List::default(),
            explore: Explore::default(),
            history_scroll: 0,
            smartctl: Default::default(),
            health: None,
            health_flow: drives::Flow::default(),
            bench: bench::Panel::default(),
            checking: None,
            health_scroll: 0,
            drive_row: 0,
            health_more: false,
            defer_scan: matches!(start, Start::Health | Start::Benchmark(_)),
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
            feedback: feedback::Feedback::default(),
            mouse: None,
            clicked: None,
            config,
        };
        if let Start::Benchmark(target) = start {
            app.bench.target = target;
            app.open_benchmark();
        } else if app.defer_scan {
            app.open_health();
        } else {
            app.rescan();
            if let Start::Disk(path) = start {
                app.explore.open(path, false);
                app.tab = Tab::Disk;
            }
        }
        app
    }

    fn rescan(&mut self) {
        self.defer_scan = false;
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
                self.clear_pointer();
                drop(mouse);
                ratatui::restore();
                let ok = if then == Unlock::Check {
                    println!("Use sudo to read drive health with smartctl.");
                    root::authenticate()
                } else {
                    println!("Paths owned by root need your password.");
                    root::unlock()
                };
                *terminal = ratatui::init();
                terminal.clear()?;
                mouse = Mouse::take();
                match then {
                    _ if !ok => self.errors.push("sudo did not accept".into()),
                    Unlock::Scan => self.rescan(),
                    Unlock::Check => self.check_health(true),
                    Unlock::Remove => {
                        // Folders of root were not measured without the password.
                        self.rescan_after = true;
                        self.remove_marked();
                    }
                }
            }
            self.feedback.expire(Instant::now());
            terminal.draw(|f| self.draw(f))?;
            let next = Instant::now() + Duration::from_millis(if self.busy() { 80 } else { 500 });
            let mut redraw = false;
            loop {
                // Motion within one target must not postpone a scan update or a press timeout.
                let wait = self.feedback.timeout(next.saturating_duration_since(Instant::now()));
                if wait.is_zero() || !event::poll(if redraw { Duration::ZERO } else { wait })? {
                    if Instant::now() >= next {
                        self.tick += 1;
                    }
                    break;
                }
                match self.input(event::read()?) {
                    input::Response::Quit => return Ok(self.freed),
                    input::Response::Motion(changed) => redraw |= changed,
                    input::Response::Redraw => break,
                }
            }
        }
    }

    fn busy(&self) -> bool {
        self.bench.running()
            || self.bench.fio.loading()
            || self.smartctl.loading()
            || self.checking.is_some()
            || self.scan.is_some()
            || self.explore.progress().is_some()
            || matches!(self.mode, Mode::Removing(_))
    }

    fn check_health(&mut self, elevated: bool) {
        if self.checking.is_some() || self.smartctl.loading() {
            return;
        }
        self.smartctl.refresh(crate::tools::Tool::Smartctl);
        let temporary = self.smartctl.path().map(Path::to_owned);
        let home = self.config.home.clone();
        let (tx, rx) = channel();
        self.checking = Some(rx);
        self.health_scroll = 0;
        std::thread::spawn(move || {
            let _ = tx.send(health::check(&home, elevated, temporary.as_deref()));
        });
    }

    fn receive(&mut self) {
        let mode = self.input_mode();
        self.bench.receive(&self.config.home);
        if self.smartctl.poll() {
            self.check_health(false);
        }
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Ok(report) => {
                    self.health_more = false;
                    self.drive_row = self
                        .health
                        .as_ref()
                        .and_then(|old| old.devices.get(self.drive_row.checked_sub(1)?))
                        .and_then(|old| report.devices.iter().position(|d| d.reading.device == old.reading.device))
                        .map_or(0, |i| i + 1);
                    self.health_flow.refresh(self.health.as_ref(), &report);
                    self.health_scroll = 0;
                    self.health = Some(report);
                    self.checking = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.errors.push("Drive check stopped unexpectedly.".into());
                    self.checking = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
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
        if mode != self.input_mode() {
            self.clear_pointer();
        }
    }
}

#[cfg(test)]
mod tests;
