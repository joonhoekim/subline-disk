use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{Panel, State, Unit};
use crate::benchmark::{Job, Measurement, Run, Settings};
use crate::model::{age, now};
use crate::ui::draw::wrapped;
use crate::ui::paint::{Buttons, Look, Targets, broken, fit, gauge, inset, left, right, row, scrollbar};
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
    lines.extend(wrapped(text, width).into_iter().map(|s| Line::from(s).fg(color)));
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
    let col = (width.saturating_sub(12) / 2).min(31);
    let change = previous.is_some() && col >= 20;
    let number =
        |job, measurements: &[Measurement]| measurements.iter().rev().find(|m| m.job == job).map(|m| unit.value(m));
    let cell = |job: Job| -> Vec<Span<'static>> {
        let current = number(job, data);
        let value = match current {
            None => "—".to_string(),
            Some(n) if matches!(unit, Unit::Iops) || n >= 10000. => format!("{n:.0}"),
            Some(n) => format!("{n:.2}"),
        };
        let mut spans = vec![
            right(&value, if change { col - 8 } else { col })
                .fg(if current.is_some() { p.text } else { p.muted })
                .bold(),
        ];
        if change {
            let old = previous.and_then(|run| number(job, &run.results)).filter(|n| *n > 0.);
            if let Some((n, before)) = current.zip(old) {
                let delta = (n / before - 1.) * 100.;
                let good = if matches!(unit, Unit::Latency) { delta < 0. } else { delta > 0. };
                let color = if delta.abs() < 0.5 {
                    p.muted
                } else if good {
                    p.mint
                } else {
                    p.gold
                };
                spans.push(right(&format!("{delta:+.0}%"), 8).fg(color));
            } else {
                spans.push("        ".into());
            }
        }
        spans
    };
    lines.push(
        Line::from(format!("{}{}{}", left(unit.name(), 12), right("Read", col), right("Write", col)))
            .fg(p.muted)
            .bg(p.side),
    );
    for job in settings.jobs().into_iter().filter(|j| !j.write) {
        let mut spans = vec![left(&job.label(), 12).fg(p.blue)];
        spans.extend(cell(job));
        spans.extend(cell(Job { write: true, ..job }));
        lines.push(Line::from(spans));
    }
}

impl Panel {
    pub(in crate::ui) fn draw(&mut self, f: &mut Frame, area: Rect, targets: &Targets) {
        let p = theme::get();
        let mut area = inset(area, 2, 0);
        let width = area.width.saturating_sub(1) as usize;
        let mut lines = vec![];
        let mut settings = self.settings;
        let mut target = &self.target;
        let mut index = None;
        match &self.state {
            State::History(i) => {
                if let Some(run) = self.runs.get(*i) {
                    index = Some(*i);
                    target = &run.target;
                    settings = run.settings;
                    lines.push(Line::from(format!("History    {} / {}", i + 1, self.runs.len())).fg(p.mint).bold());
                }
            }
            State::Setup => {
                index = self.runs.iter().position(|r| &r.target == target && r.settings == settings);
                let mut buttons = Buttons { room: row(area, 0), targets };
                buttons.add(f, "f", "Folder", Look::Plain, KeyCode::Char('f'));
                buttons.add(f, "p", &format!("{:?}", settings.profile), Look::On, KeyCode::Char('p'));
                for (key, label) in [('-', "Smaller"), ('+', "Larger"), ('[', "Fewer"), (']', "More")] {
                    buttons.add(f, &key.to_string(), label, Look::Plain, KeyCode::Char(key));
                }
                let step = area.height.min(2);
                area.y += step;
                area.height -= step;
            }
            State::Confirm(plan) => {
                target = &plan.target;
                lines.push(Line::from("Confirm benchmark").fg(p.gold).bold());
            }
            State::Testing(_) => lines.push(Line::from("Benchmark in progress").fg(p.mint).bold()),
            State::Folder(_) => lines.push(Line::from("Choose an existing folder").fg(p.mint).bold()),
        }
        if let State::Folder(text) = &self.state {
            lines.push(Line::from(fit(&format!("> {text}▏"), width, true)).bold());
            note(
                &mut lines,
                "Enter a path or use ~/ for your home folder. Esc keeps the current path.",
                width,
                p.muted,
            );
        } else {
            let path = format!("Target    {}", target.display());
            lines.extend(broken(&path, width).into_iter().map(|s| Line::from(s).bold()));
            let passes = if settings.passes == 1 { "pass" } else { "passes" };
            let description = format!(
                "{:?}  ·  {} MiB file  ·  {} {passes}  ·  {} MiB of test writes",
                settings.profile,
                settings.size_mib,
                settings.passes,
                settings.write_bytes() >> 20
            );
            note(&mut lines, &description, width, p.muted);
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
                let mut spans = vec![progress.fg(p.mint)];
                if let Some(peak) = test.peak {
                    spans.push(format!("   Peak {peak}°C").into());
                }
                lines.push(Line::from(spans));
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
        scrollbar(f, area, len, self.scroll);
    }

    pub(in crate::ui) fn foot(&self, f: &mut Frame, mut buttons: Buttons) {
        use KeyCode::{Char, Enter, Esc};
        match self.state {
            State::Testing(_) => buttons.add(f, "Esc", "Cancel", Look::On, Esc),
            State::Folder(_) => {
                buttons.add(f, "Enter", "Use folder", Look::On, Enter);
                buttons.add(f, "Esc", "Cancel", Look::Plain, Esc);
            }
            State::Confirm(_) => {
                buttons.add(f, "y", "Run test", Look::On, Char('y'));
                buttons.add(f, "Esc", "Cancel", Look::Plain, Esc);
            }
            State::History(_) => {
                buttons.add(f, "h", "Back", Look::On, Char('h'));
                buttons.add(f, "↑", "Newer", Look::Plain, KeyCode::Up);
                buttons.add(f, "↓", "Older", Look::Plain, KeyCode::Down);
                buttons.add(f, "u", "Unit", Look::Plain, Char('u'));
            }
            State::Setup => {
                if self.fio.loading() {
                    buttons.add(f, "Esc", "Cancel", Look::On, Esc);
                } else if self.fio.can_request() {
                    buttons.add(f, "n", "Use nix shell", Look::On, Char('n'));
                } else {
                    buttons.add(f, "Enter", "Review", Look::On, Enter);
                }
                buttons.add(f, "u", "Unit", Look::Plain, Char('u'));
                buttons.add(f, "h", "History", Look::Plain, Char('h'));
                buttons.add_right(f, "q", "Quit", Look::Plain, Char('q'));
                buttons.add_right(f, "?", "Keys", Look::Plain, Char('?'));
            }
        }
    }
}
