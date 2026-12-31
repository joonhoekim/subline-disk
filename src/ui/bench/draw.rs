use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::{Panel, State, Unit};
use crate::benchmark::{Job, Measurement, Run, Settings};
use crate::model::{age, now};
use crate::ui::controls::{heading, keycap, table_header};
use crate::ui::draw::wrapped;
use crate::ui::paint::{Buttons, Hit, Look, Targets, broken, gauge, inset, left, put, right, row, scrollbar};
use crate::ui::theme;

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Self::Throughput => "MB/s",
            Self::Iops => "IOPS",
            Self::Latency => "Latency (µs)",
        }
    }

    fn value(self, m: &Measurement) -> f64 {
        match self {
            Self::Throughput => m.bytes_per_sec / 1e6,
            Self::Iops => m.iops,
            Self::Latency => m.latency_us,
        }
    }
}

fn since(time: i64) -> String {
    match now().saturating_sub(time) {
        ..60 => "just now".into(),
        t @ 60..3600 => format!("{} min ago", t / 60),
        t @ 3600..86400 => format!("{} h ago", t / 3600),
        _ => format!("{} ago", age(time)),
    }
}

fn note(lines: &mut Vec<Line<'static>>, text: &str, width: usize, color: Color) {
    lines.extend(wrapped(text, width).into_iter().flat_map(|s| broken(&s, width)).map(|s| Line::from(s).fg(color)));
}

fn passes(settings: Settings) -> String {
    let suffix = if settings.passes == 1 { "pass" } else { "passes" };
    format!("{} {suffix}", settings.passes)
}

/// Keep each pair of adjustment keys together with the value it changes.
fn setup(f: &mut Frame, area: Rect, targets: &Targets, settings: Settings) -> Rect {
    let width = area.width as usize;
    let volume = settings.write_bytes() >> 20;
    let title = if width >= 31 {
        heading("Setup", &format!("{volume} MiB of test writes"), width)
    } else {
        heading("Writes", &format!("{volume} MiB"), width)
    };
    put(f, row(area, 0), title);
    let mut buttons = Buttons { room: row(area, 1), targets };
    let folder = if width >= 24 { "Folder" } else { "Path" };
    buttons.add(f, "f", folder, Look::Plain, KeyCode::Char('f'));
    buttons.add(f, "p", &format!("{:?}", settings.profile), Look::On, KeyCode::Char('p'));

    let size = format!(" {} MiB file ", settings.size_mib);
    let count = format!(" {} ", passes(settings));
    let labels = size.width() + count.width() + 2;
    let key_width = if width >= labels + 4 * 3 { 3 } else { 1 };
    let both = labels + 4 * key_width;
    let mut room = buttons.room;
    if room.width as usize <= both {
        room = row(area, 2);
    } else {
        room.x += 1;
    }
    for (minus, value, plus) in [('-', size, '+'), ('[', count, ']')] {
        let len = (2 * key_width + value.width()) as u16;
        if room.x + len > area.right() {
            room = row(area, 3);
        }
        let cap = |key: char, x| {
            let span = keycap(&format!("{key:^key_width$}"));
            targets.add(Rect { x, width: span.width() as u16, ..room }, Hit::Key(KeyCode::Char(key)));
            span
        };
        let parts = vec![cap(minus, room.x), value.bold(), cap(plus, room.x + len - key_width as u16)];
        put(f, Rect { width: len, ..room }, Line::from(parts));
        room.x += len + 2;
    }
    let used = room.y - area.y + 1;
    Rect { y: area.y + used, height: area.height - used, ..area }
}

fn table(
    lines: &mut Vec<Line<'static>>,
    width: usize,
    unit: Unit,
    settings: Settings,
    data: &[Measurement],
    previous: Option<&Run>,
) {
    let p = theme::get();
    let title = if width >= unit.name().width() + 14 {
        heading("Measurements", unit.name(), width)
    } else {
        heading(unit.name(), "", width)
    };
    lines.push(title);
    let cell = |job: Job| {
        let number =
            |measurements: &[Measurement]| measurements.iter().rev().find(|m| m.job == job).map(|m| unit.value(m));
        let current = number(data);
        let value = match current {
            None => "—".fg(p.muted),
            Some(n) if matches!(unit, Unit::Iops) || n >= 10000. => format!("{n:.0}").bold(),
            Some(n) => format!("{n:.2}").bold(),
        };
        let old = previous.and_then(|run| number(&run.results)).filter(|n| *n > 0.);
        let change = current.zip(old).map(|(n, before)| {
            let delta = (n / before - 1.) * 100.;
            let good = if matches!(unit, Unit::Latency) { delta < 0. } else { delta > 0. };
            let color = if delta.abs() < 0.5 {
                p.muted
            } else if good {
                p.mint
            } else {
                p.gold
            };
            format!("{delta:+.0}%").fg(color)
        });
        (value, change)
    };
    let rows: Vec<_> = settings
        .jobs()
        .into_iter()
        .filter(|j| !j.write)
        .map(|job| (job.label(), [cell(job), cell(Job { write: true, ..job })]))
        .collect();
    let cells = rows.iter().flat_map(|(_, pair)| pair);
    let label = rows.iter().map(|(name, _)| name.width()).max().unwrap_or(0).max(10);
    let value = cells.clone().map(|(n, _)| n.width()).max().unwrap_or(0).max(5);
    let delta = cells.filter_map(|(_, d)| d.as_ref().map(Span::width)).max().unwrap_or(0);
    let col = width.saturating_sub(label) / 2;
    let titles = ["Read", "Write"];
    if col <= value {
        for (name, pair) in rows {
            lines.push(Line::from(name).fg(p.blue));
            for (title, (n, _)) in titles.into_iter().zip(pair) {
                if title.width() + n.width() < width {
                    lines.push(Line::from(vec![left(title, width - n.width()).fg(p.muted), n]));
                } else {
                    lines.push(Line::from(title).fg(p.muted));
                    note(lines, &n.content, width, p.text);
                }
            }
        }
        return;
    }
    // Align each heading with the number itself, even when changes are shown.
    let change = if delta > 0 && col >= value + delta + 4 { delta + 2 } else { 0 };
    let number = col.min(24.max(value + change + 2)) - change;
    let mut header = vec![Span::raw(left("Workload", label))];
    for title in titles {
        header.push(right(title, number).into());
        if change > 0 {
            header.push(right("Δ", change).fg(p.muted));
        }
    }
    lines.push(table_header(Line::from(header), width));
    for (name, pair) in rows {
        let mut spans = vec![left(&name, label).fg(p.blue)];
        for (n, d) in pair {
            spans.push(" ".repeat(number - n.width()).into());
            spans.push(n);
            if change > 0 {
                let d = d.unwrap_or_default();
                spans.push(" ".repeat(change - d.width()).into());
                spans.push(d);
            }
        }
        lines.push(Line::from(spans));
    }
}

impl Panel {
    pub(in crate::ui) fn draw(&mut self, f: &mut Frame, area: Rect, targets: &Targets) {
        let p = theme::get();
        let mut area = inset(area, if area.width >= 64 { 2 } else { 1 }, 0);
        let width = area.width.saturating_sub(1) as usize;
        let mut lines = vec![];
        let mut settings = self.settings;
        let mut target = &self.target;
        let mut index = None;
        let controls = matches!(self.state, State::Setup) && area.width >= 20 && area.height >= 5;
        match &self.state {
            State::History(i) => {
                if let Some(run) = self.runs.get(*i) {
                    index = Some(*i);
                    target = &run.target;
                    settings = run.settings;
                    lines.push(heading("History", &format!("{} / {}", i + 1, self.runs.len()), width));
                }
            }
            State::Setup => {
                index = self.runs.iter().position(|r| &r.target == target && r.settings == settings);
                if controls {
                    area = setup(f, area, targets, settings);
                }
            }
            State::Confirm(plan) => {
                target = &plan.target;
                settings = plan.settings;
                lines.push(heading("Confirm benchmark", "", width));
            }
            State::Testing(test) => {
                settings = test.settings;
                lines.push(heading("Benchmark in progress", "", width));
            }
            State::Folder(_) => lines.push(heading("Choose an existing folder", "", width)),
        }
        if let State::Folder(_) = &self.state {
            lines.push(Line::from("› ".fg(p.mint)).bg(p.selected));
            note(
                &mut lines,
                "Enter a path or use ~/ for your home folder. Esc keeps the current path.",
                width,
                p.muted,
            );
        } else {
            let path = target.display().to_string();
            if path.width() + 8 <= width {
                lines.push(Line::from(vec!["Target  ".fg(p.muted), path.bold()]));
            } else {
                lines.push(Line::from("Target").fg(p.muted));
                lines.extend(broken(&path, width).into_iter().map(|s| Line::from(s).bold()));
            }
            if !controls {
                let description = format!(
                    "{:?}  ·  {} MiB file  ·  {}  ·  {} MiB of test writes",
                    settings.profile,
                    settings.size_mib,
                    passes(settings),
                    settings.write_bytes() >> 20
                );
                note(&mut lines, &description, width, p.muted);
            }
        }
        if matches!(self.state, State::Setup) {
            if let Some(message) = self.fio.message() {
                lines.push(Line::default());
                note(&mut lines, message, width, p.gold);
            } else if self.fio.path().is_some() {
                note(&mut lines, "fio is ready for this session via nix shell.", width, p.mint);
            }
        }
        if let Some(msg) = &self.message {
            lines.push(Line::default());
            note(&mut lines, msg, width, p.gold);
        }
        lines.push(Line::default());
        match &self.state {
            State::Confirm(_) => {
                note(
                    &mut lines,
                    "fio will create a private temporary file here, run read and write tests, then remove the file. This can slow other work and adds SSD wear.",
                    width,
                    p.text,
                );
                lines.push(Line::default());
                note(&mut lines, "Start the benchmark? Press y to run or Esc to cancel.", width, p.gold);
            }
            State::Folder(_) => {}
            State::Testing(test) => {
                let total = test.settings.jobs().len() * test.settings.passes as usize;
                let progress = if test.stopping() {
                    "Cancelling…".into()
                } else {
                    format!("{} / {} measurements", test.samples.len(), total)
                };
                let peak = test.peak.map(|v| format!("  ·  Peak {v}°C")).unwrap_or_default();
                note(&mut lines, &format!("{progress}{peak}"), width, p.mint);
                lines.push(Line::from(gauge(test.samples.len() as u64, total as u64, width, p.mint).to_vec()));
                lines.push(Line::default());
                table(&mut lines, width, self.unit, settings, &test.samples, None);
            }
            _ => {
                let run = index.and_then(|i| self.runs.get(i));
                let previous =
                    index.zip(run).and_then(|(i, r)| self.runs[i + 1..].iter().find(|other| r.comparable(other)));
                if let Some(r) = run {
                    let mut text = format!("Last measured {}  ·  {}", since(r.checked_at), r.fio_version);
                    if let Some(peak) = r.peak_temperature_c {
                        text.push_str(&format!("  ·  Peak {peak}°C"));
                    }
                    note(&mut lines, &text, width, p.mint);
                }
                table(&mut lines, width, self.unit, settings, run.map_or(&[], |r| &r.results), previous);
                lines.push(Line::default());
                if let Some((r, old)) = run.zip(previous) {
                    note(
                        &mut lines,
                        &format!("Compared with a matching test run {}.", since(old.checked_at)),
                        width,
                        p.muted,
                    );
                    for advice in r.advice(old) {
                        note(&mut lines, &advice, width, p.gold);
                    }
                } else if run.is_some() {
                    note(&mut lines, "No earlier result with matching settings and device.", width, p.muted);
                } else if self.fio.message().is_none() {
                    note(
                        &mut lines,
                        "Sequential 1 MiB and random 4 KiB I/O. Press Enter to review before starting.",
                        width,
                        p.muted,
                    );
                }
            }
        }
        self.page = area.height.saturating_sub(1).max(1) as usize;
        let len = lines.len();
        self.scroll = self.scroll.min(len.saturating_sub(area.height as usize));
        f.render_widget(Paragraph::new(lines).scroll((self.scroll as u16, 0)), area);
        if let State::Folder(input) = &self.state
            && self.scroll <= 1
            && width > 2
        {
            let line = row(area, 1 - self.scroll as u16);
            input.draw(f, Rect { x: line.x + 2, width: width as u16 - 2, ..line }, true, p.text);
        }
        scrollbar(f, area, len, self.scroll);
    }

    pub(in crate::ui) fn foot(&self, f: &mut Frame, mut buttons: Buttons) {
        use KeyCode::{Char, Enter, Esc};
        let width = buttons.room.width;
        match self.state {
            State::Testing(_) => buttons.add(f, "Esc", "Cancel", Look::On, Esc),
            State::Folder(_) => {
                let label = if width >= 32 { "Use folder" } else { "Use" };
                buttons.add(f, "Enter", label, Look::On, Enter);
                buttons.add(f, "Esc", "Cancel", Look::Plain, Esc);
            }
            State::Confirm(_) => {
                let label = if width >= 26 { "Run test" } else { "Run" };
                buttons.add(f, "y", label, Look::On, Char('y'));
                buttons.add(f, "Esc", "Cancel", Look::Plain, Esc);
            }
            State::History(_) => {
                buttons.add(f, "h", "Back", Look::On, Char('h'));
                if width >= 33 {
                    buttons.add(f, "↑", "Newer", Look::Plain, KeyCode::Up);
                    buttons.add(f, "↓", "Older", Look::Plain, KeyCode::Down);
                } else {
                    buttons.add(f, "", "↑", Look::Plain, KeyCode::Up);
                    buttons.add(f, "", "↓", Look::Plain, KeyCode::Down);
                }
                buttons.add(f, "u", "Unit", Look::Plain, Char('u'));
            }
            State::Setup => {
                if self.fio.loading() {
                    buttons.add(f, "Esc", "Cancel", Look::On, Esc);
                } else if self.fio.can_request() {
                    let label = match width {
                        39.. => "Use nix shell",
                        27.. => "Nix shell",
                        _ => "Nix",
                    };
                    buttons.add(f, "n", label, Look::On, Char('n'));
                } else {
                    let key = if width >= 36 { "Enter" } else { "↵" };
                    buttons.add(f, key, "Review", Look::On, Enter);
                }
                let key = if buttons.room.width >= 13 { "u" } else { "" };
                buttons.add(f, key, "Unit", Look::Plain, Char('u'));
                let label = if buttons.room.width >= 7 { "History" } else { "Runs" };
                buttons.add(f, "h", label, Look::Plain, Char('h'));
                buttons.add_right(f, "q", "Quit", Look::Plain, Char('q'));
                buttons.add_right(f, "?", "Keys", Look::Plain, Char('?'));
            }
        }
    }
}
