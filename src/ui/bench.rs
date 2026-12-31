//! Benchmark navigation and confirmation. Only the confirmation state accepts a start key.
mod draw;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use super::text::{Refused, TextField};
use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::benchmark::{self, Plan, Profile, Run, Running, Settings};

#[derive(Default)]
enum State {
    #[default]
    Setup,
    Folder(TextField),
    Confirm(Plan),
    Testing(Running),
    History(usize),
}

#[derive(Default, Clone, Copy)]
enum Unit {
    #[default]
    Throughput,
    Iops,
    Latency,
}

#[derive(Default)]
pub(super) struct Panel {
    pub target: PathBuf,
    pub(super) fio: crate::tools::Availability,
    settings: Settings,
    state: State,
    unit: Unit,
    runs: Vec<Run>,
    message: Option<String>,
    scroll: usize,
    page: usize,
}

fn folder_error(error: Refused) -> String {
    match error {
        Refused::Control => "Enter a single path without control characters.",
        Refused::TooLong => "The path is too long.",
    }
    .into()
}

impl Panel {
    pub fn open(&mut self, home: &Path) {
        self.fio.refresh(crate::tools::Tool::Fio);
        self.state = State::Setup;
        self.message = None;
        self.scroll = 0;
        if self.target.as_os_str().is_empty() {
            self.target = std::env::current_dir().unwrap_or_else(|_| home.into());
        }
        match benchmark::load(home) {
            Ok(runs) => self.runs = runs,
            Err(e) => {
                self.runs.clear();
                self.message = Some(format!("{e:#}"));
            }
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Testing(_))
    }

    pub fn modal(&self) -> bool {
        matches!(self.state, State::Testing(_) | State::Confirm(_) | State::Folder(_))
    }

    pub fn cancel(&self) {
        if let State::Testing(test) = &self.state {
            test.cancel();
        }
    }

    pub fn receive(&mut self, home: &Path) {
        self.fio.poll();
        let State::Testing(test) = &mut self.state else { return };
        let Some(result) = test.poll() else { return };
        self.state = State::Setup;
        self.scroll = 0;
        match result {
            Ok(run) => {
                self.message = benchmark::save(home, &run).err().map(|e| format!("Result not saved. {e:#}"));
                self.runs.insert(0, run);
                self.runs.truncate(50);
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    pub fn wheel(&mut self, by: isize) {
        self.scroll = self.scroll.saturating_add_signed(by);
    }

    fn choose_folder(&mut self, input: &str) {
        if input.is_empty() {
            self.state = State::Setup;
            return;
        }
        let path = if let Ok(rest) = Path::new(input).strip_prefix("~") {
            crate::home().unwrap_or_default().join(rest)
        } else {
            PathBuf::from(input)
        };
        match path.canonicalize() {
            Ok(path) if path.is_dir() => {
                self.target = path;
                self.state = State::Setup;
            }
            _ => self.message = Some("Enter an existing folder.".into()),
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let State::Folder(input) = &mut self.state {
            self.message = input.insert(text).err().map(folder_error);
        }
    }

    pub fn key(&mut self, key: impl Into<KeyEvent>) {
        let key = key.into();
        let code = key.code;
        if let State::Folder(input) = &mut self.state {
            self.message = None;
            match code {
                KeyCode::Esc => self.state = State::Setup,
                KeyCode::Enter => {
                    let path = input.to_string();
                    self.choose_folder(&path);
                }
                _ => self.message = input.key(&key).err().map(folder_error),
            }
            return;
        }
        match code {
            KeyCode::PageUp => return self.wheel(-(self.page as isize)),
            KeyCode::PageDown => return self.wheel(self.page as isize),
            _ => {}
        }
        if let State::Testing(_) = self.state {
            if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
                self.cancel();
            }
            return;
        }
        self.scroll = 0;
        self.message = None;
        if matches!(self.state, State::Confirm(_)) {
            match code {
                KeyCode::Char('y') => {
                    let State::Confirm(plan) = std::mem::take(&mut self.state) else { unreachable!() };
                    match plan.start() {
                        Ok(test) => self.state = State::Testing(test),
                        Err(e) => self.message = Some(format!("{e:#}")),
                    }
                }
                KeyCode::Esc | KeyCode::Char('n' | 'q') => self.state = State::Setup,
                _ => {}
            }
            return;
        }
        if code == KeyCode::Char('u') {
            self.unit = match self.unit {
                Unit::Throughput => Unit::Iops,
                Unit::Iops => Unit::Latency,
                Unit::Latency => Unit::Throughput,
            };
            return;
        }
        if let State::History(index) = &mut self.state {
            match code {
                KeyCode::Up | KeyCode::Char('k') => *index = index.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *index = (*index + 1).min(self.runs.len().saturating_sub(1)),
                KeyCode::Esc | KeyCode::Char('h') | KeyCode::Enter => self.state = State::Setup,
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Char('f') => self.state = State::Folder(TextField::default()),
            KeyCode::Char('h') if self.runs.is_empty() => self.message = Some("No benchmarks saved yet.".into()),
            KeyCode::Char('h') => self.state = State::History(0),
            KeyCode::Char('p') => {
                self.settings = match self.settings.profile {
                    Profile::Quick => Settings { profile: Profile::Standard, size_mib: 1024, passes: 3 },
                    Profile::Standard => Settings { profile: Profile::Custom, ..self.settings },
                    Profile::Custom => Settings::default(),
                };
            }
            KeyCode::Char('+' | '=' | '-' | '[' | ']') => {
                let s = &mut self.settings;
                s.profile = Profile::Custom;
                match code {
                    KeyCode::Char('[') => s.passes = (s.passes - 1).max(1),
                    KeyCode::Char(']') => s.passes = (s.passes + 1).min(5),
                    KeyCode::Char('-') => s.size_mib = (s.size_mib / 4).max(64),
                    _ => s.size_mib = (s.size_mib * 4).min(4096),
                }
            }
            KeyCode::Char('n') => self.fio.request(),
            KeyCode::Esc => self.fio.cancel(),
            KeyCode::Enter => {
                self.fio.refresh(crate::tools::Tool::Fio);
                if self.fio.message().is_none() {
                    match Plan::prepare(&self.target, self.settings, self.fio.path()) {
                        Ok(plan) => self.state = State::Confirm(plan),
                        Err(e) => self.message = Some(format!("{e:#}")),
                    }
                }
            }
            _ => {}
        }
    }
}
