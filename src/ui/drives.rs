//! Compare physical devices above the selected drive's readings and mounted filesystems.
mod attributes;
mod flow;
pub(super) use flow::{Flow, Section};
#[cfg(test)]
mod tests;
mod trends;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::draw::wrapped;
use super::paint::{Hit, bar, broken, fit, fit_path, inset, left, put, right, row, scrollbar};
use super::{App, controls, theme};
use crate::health::{Drive, Filesystem, Status};

// A firmware revision or raw SMART value can be wider than the entire pane.
fn note(text: &str, width: usize, color: Color) -> impl Iterator<Item = Line<'static>> + use<> {
    wrapped(text, width).into_iter().flat_map(move |s| broken(&s, width)).map(move |s| Line::from(s).fg(color))
}

// Wrap between fields so a measurement stays with its label and unit.
fn fields(items: impl IntoIterator<Item = String>, separator: &str, width: usize, color: Color) -> Vec<Line<'static>> {
    let mut lines = vec![];
    let mut line = String::new();
    for item in items {
        if !line.is_empty() && line.width() + separator.width() + item.width() > width {
            lines.extend(note(&line, width, color));
            line.clear();
        }
        if !line.is_empty() {
            line.push_str(separator);
        }
        line.push_str(&item);
    }
    lines.extend(note(&line, width, color));
    lines
}

fn duration(seconds: i64) -> String {
    match seconds {
        ..60 => "less than a minute".into(),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86400),
    }
}

// Use the decimal units printed on drives. Keep the same scale for filesystem sizes here.
fn size(bytes: u64) -> String {
    scaled(bytes, 1000., &["B", "kB", "MB", "GB", "TB", "PB", "EB"])
}

fn scaled(bytes: u64, step: f64, units: &[&str]) -> String {
    let mut n = bytes as f64;
    for &unit in units {
        if n < step - 0.5 {
            let digits = if unit == "B" || n >= 99.95 {
                0
            } else if n >= 9.995 {
                1
            } else {
                2
            };
            return format!("{n:.digits$} {unit}");
        }
        n /= step;
    }
    unreachable!()
}

fn status(d: &Drive) -> (&'static str, Color) {
    let p = theme::get();
    match d.status {
        Status::Critical => ("Critical", p.red),
        Status::Attention => ("Attention", p.gold),
        Status::Passed => ("Passed", p.mint),
        Status::Unavailable => match d.reading.problem.as_deref() {
            Some("permission denied") => ("No access", p.gold),
            Some("drive in standby") => ("Standby", p.muted),
            _ => ("Unavailable", p.muted),
        },
    }
}

enum Entry<'a> {
    Header,
    All(&'a [Drive]),
    Device(&'a Drive),
}

fn name(d: &Drive) -> &str {
    d.reading.device.strip_prefix("/dev/").unwrap_or(&d.reading.device)
}

fn overall(drives: &[Drive]) -> (&'static str, Color) {
    let p = theme::get();
    let has = |s| drives.iter().any(|d| d.status == s);
    if has(Status::Critical) {
        ("Critical", p.red)
    } else if has(Status::Attention) {
        ("Attention", p.gold)
    } else if has(Status::Unavailable) {
        if has(Status::Passed) { ("Partial", p.gold) } else { ("Unavailable", p.muted) }
    } else {
        ("Passed", p.mint)
    }
}

fn drive_row(entry: Entry, selected: bool, width: usize) -> Line<'static> {
    let p = theme::get();
    let header = matches!(entry, Entry::Header);
    let r = match entry {
        Entry::Device(d) => Some(&d.reading),
        _ => None,
    };
    let value = |title: &str, data: Option<String>| {
        if header { title.into() } else { data.unwrap_or_else(|| "—".into()) }
    };
    let (name, model, capacity, (label, color)) = match entry {
        Entry::Header => ("Drive", None, None, ("Health", p.mint)),
        Entry::All(drives) => {
            let bytes = drives.iter().try_fold(0u64, |sum, d| sum.checked_add(d.reading.capacity_bytes?));
            let noun = if drives.len() == 1 { "drive" } else { "drives" };
            ("ALL", Some(format!("{} {noun}", drives.len())), bytes, overall(drives))
        }
        Entry::Device(d) => (name(d), d.reading.model.clone(), d.reading.capacity_bytes, status(d)),
    };
    let show_capacity = width >= 30;
    let temp = width >= 41;
    let wear = width >= 48;
    let gap = if width >= 56 { 3 } else { 1 };
    let fixed = 2
        + 11
        + gap
        + usize::from(show_capacity) * (10 + gap)
        + usize::from(temp) * (6 + gap)
        + usize::from(wear) * (5 + gap);
    let room = width.saturating_sub(fixed);
    let show_model = room >= 20 + gap;
    let name_width = if show_model { 10 } else { room.max(5) };
    let marker = if selected { "› ".fg(p.mint).bold() } else { "  ".into() };
    let mut cells = vec![marker, left(&controls::middle(name, name_width), name_width).into()];
    if show_model {
        let space = room - name_width - gap;
        cells.push(controls::separator(gap));
        cells.push(left(&controls::middle(&value("Model", model), space), space).into());
    }
    if show_capacity {
        let capacity = value("Capacity", capacity.map(size));
        cells.push(controls::separator(gap));
        cells.push(right(&capacity, 10).into());
    }
    if temp {
        let t = value("Temp", r.and_then(|r| r.temperature_c).map(|t| format!("{t}°C")));
        cells.push(controls::separator(gap));
        cells.push(right(&t, 6).into());
    }
    if wear {
        let used = value("Wear", r.and_then(|r| r.endurance_used_percent).map(|n| format!("{n}%")));
        cells.push(controls::separator(gap));
        cells.push(right(&used, 5).into());
    }
    cells.push(controls::separator(gap));
    cells.push(format!("{label:<11}").fg(color).bold());
    let line = Line::from(cells);
    if selected {
        line.bg(p.selected).bold()
    } else if header {
        controls::table_header(line, width)
    } else if matches!(entry, Entry::All(_)) {
        line.bold()
    } else {
        line
    }
}

fn mounts(lines: &mut Vec<Line<'static>>, drives: &[Drive], all: bool, width: usize) {
    let p = theme::get();
    let filesystems: Vec<_> =
        drives.iter().flat_map(|d| d.reading.filesystems.iter().map(move |fs| (name(d), fs))).collect();
    if filesystems.is_empty() {
        return;
    }
    lines.push(Line::default());
    let reserved = |fs: &Filesystem| fs.total_bytes.saturating_sub(fs.used_bytes).saturating_sub(fs.available_bytes);
    let show_reserved = filesystems.iter().any(|(_, fs)| reserved(fs) > 0);
    let device = if all { 8 } else { 0 };
    let columns = width.min(105).saturating_sub(device + if show_reserved { 10 } else { 0 });
    let track = if columns < 59 { 0 } else { (columns - 53).min(24) };
    let mount = columns.saturating_sub(track + 37);
    if mount >= 12 {
        lines.push(controls::table_header(
            Line::from(format!(
                "{}{}{}{:>10}{:>11}{}{:>10}",
                if all { left("Drive", device) } else { String::new() },
                left("Mounted at", mount),
                left(if track >= 7 { "Used / total" } else { "Usage" }, track + 6),
                "Used",
                "Available",
                if show_reserved { "  Reserved" } else { "" },
                "Total"
            )),
            width,
        ));
    }
    for (drive, fs) in filesystems {
        let used = size(fs.used_bytes);
        let free = size(fs.available_bytes);
        let total = size(fs.total_bytes);
        let percent = if fs.total_bytes == 0 {
            "—".to_owned()
        } else {
            format!("{:.0}%", 100. * fs.used_bytes as f64 / fs.total_bytes as f64)
        };
        if mount < 12 {
            let prefix = if all { format!("{drive}  ") } else { String::new() };
            lines.push(
                Line::from(format!("{prefix}{}", fit_path(&fs.mount, width.saturating_sub(prefix.width())))).bold(),
            );
            let mut amounts =
                vec![format!("{used} used ({percent})"), format!("{free} available"), format!("{total} total")];
            if reserved(fs) > 0 {
                amounts.push(format!("{} reserved", size(reserved(fs))));
            }
            lines.extend(fields(amounts, "  ·  ", width, p.text));
            continue;
        }
        let mut cells = vec![];
        if all {
            cells.push(left(&fit(drive, device - 1, false), device).fg(p.muted));
        }
        cells.push(left(&fit_path(&fs.mount, mount - 2), mount).into());
        let filled = bar(fs.used_bytes, fs.total_bytes, track);
        let rest = track.saturating_sub(filled.width());
        cells.extend([
            filled.fg(p.blue),
            "─".repeat(rest).fg(p.rule),
            right(&percent, 6).into(),
            right(&used, 10).into(),
            right(&free, 11).fg(p.mint),
        ]);
        if show_reserved {
            cells.push(right(&size(reserved(fs)), 10).fg(p.muted));
        }
        cells.push(right(&total, 10).into());
        lines.push(Line::from(cells));
    }
}

fn overview(drives: &[Drive], width: usize) -> Vec<Line<'static>> {
    let p = theme::get();
    let mut lines = vec![];
    let mut counts = Line::from("Drive health".fg(p.text).bold());
    for (status, label, color) in [
        (Status::Critical, "critical", p.red),
        (Status::Attention, "with warnings", p.gold),
        (Status::Unavailable, "unavailable", p.muted),
        (Status::Passed, "passed", p.mint),
    ] {
        let count = drives.iter().filter(|d| d.status == status).count();
        if count > 0 {
            let text = format!("{count} {label}");
            if counts.width() + 5 + text.width() > width {
                lines.push(std::mem::take(&mut counts));
            } else {
                counts.push_span("  ·  ".fg(p.rule));
            }
            counts.push_span(text.fg(color));
        }
    }
    lines.push(counts);
    let mut note = |text: &str, color| {
        lines.extend(wrapped(text, width).into_iter().map(|s| Line::from(s).fg(color)));
    };
    for d in drives {
        if let Some(advice) = d.advice.first() {
            note(&format!("{}  {advice}", name(d)), if d.status == Status::Critical { p.red } else { p.gold });
        }
    }
    if drives.iter().any(|d| d.reading.problem.as_deref() == Some("permission denied")) {
        note("Press S to read SMART with sudo.", p.gold);
    }
    if drives.iter().any(|d| d.reading.capacity_bytes.is_none()) {
        note("Total capacity is unavailable because some drive sizes are unknown.", p.muted);
    }
    mounts(&mut lines, drives, true, width);
    if cfg!(target_os = "linux") {
        let missing = drives.iter().filter(|d| d.reading.filesystems.is_empty()).map(name).collect::<Vec<_>>();
        if !missing.is_empty() {
            lines.push(Line::default());
            let message = format!("No mounted filesystem data for {}.", missing.join(", "));
            lines.extend(wrapped(&message, width).into_iter().map(|s| Line::from(s).fg(p.muted)));
        }
    }
    lines
}

fn summary(drive: &Drive, checked_at: i64, width: usize) -> Vec<Line<'static>> {
    let p = theme::get();
    let r = &drive.reading;
    let mut lines = vec![];
    let note = |text: &str, color| note(text, width, color);
    let mut title = vec![r.device.clone()];
    title.extend(r.model.clone());
    title.extend(r.protocol.clone());
    lines.extend(note(&title.join("  ·  "), p.text).map(|l| l.bold()));
    if let Some(issue) = &r.problem {
        let message = if issue == "permission denied" {
            "SMART requires device access. Press S to check with sudo.".to_owned()
        } else {
            format!("SMART: {issue}")
        };
        lines.extend(note(&message, p.gold));
    }
    for advice in &drive.advice {
        lines.extend(note(advice, if drive.status == Status::Critical { p.red } else { p.gold }));
    }
    if r.filesystems.is_empty() && cfg!(target_os = "linux") {
        lines.push(Line::default());
        lines.extend(note("No mounted filesystem data for this drive.", p.muted));
    } else {
        mounts(&mut lines, std::slice::from_ref(drive), false, width);
    }
    let mut metrics = vec![];
    if let Some(bytes) = r.capacity_bytes {
        let binary = scaled(bytes, 1024., &["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]);
        metrics.push(("Capacity", format!("{} ({binary})", size(bytes))));
    }
    if let Some(firmware) = &r.firmware {
        metrics.push(("Firmware", firmware.clone()));
    }
    if let Some(interface) = &r.interface {
        metrics.push(("Interface", interface.clone()));
    }
    if let Some(link) = &drive.pcie_link {
        metrics.push(("PCIe link", link.clone()));
        if let Some(max) = &drive.pcie_max {
            metrics.push(("Device maximum", max.clone()));
        }
    }
    if let Some(n) = r.power_on_hours {
        metrics.push(("Power on", format!("{n} h")));
    }
    if let Some(n) = r.power_cycles {
        metrics.push(("Power cycles", n.to_string()));
    }
    if let Some(bytes) = r.read_bytes {
        metrics.push(("Lifetime read", size(bytes)));
    }
    if let Some(bytes) = r.written_bytes {
        metrics.push(("Lifetime written", size(bytes)));
    }
    if let Some(n) = r.endurance_used_percent {
        metrics.push(("Endurance used", format!("{n}%")));
    }
    if let Some(n) = r.spare_percent {
        metrics.push(("Available spare", format!("{n}%")));
    }
    for (label, count) in [
        ("Media errors", r.media_errors),
        ("Pending sectors", r.pending_sectors),
        ("Reallocated", r.reallocated_sectors),
        ("Uncorrectable", r.offline_uncorrectable),
    ] {
        if let Some(n) = count {
            metrics.push((label, n.to_string()));
        }
    }
    if !metrics.is_empty() {
        lines.push(Line::default());
        let column = 17 + metrics.iter().map(|(_, value)| value.width()).max().unwrap_or_default();
        let count = if width >= column * 2 + 2 { 2 } else { 1 };
        for pair in metrics.chunks(count) {
            let mut row: Vec<Span> = vec![];
            for (i, (label, value)) in pair.iter().enumerate() {
                if i == 1 {
                    let offset = (width / 2).min(53.max(column + 2));
                    row.push(" ".repeat(offset.saturating_sub(row.iter().map(Span::width).sum())).into());
                }
                if width < 17 + value.width() {
                    lines.extend(note(&format!("{label} {value}"), p.text));
                } else {
                    row.push(left(label, 17).fg(p.muted));
                    row.push(value.clone().into());
                }
            }
            if !row.is_empty() {
                lines.push(Line::from(row));
            }
        }
    }
    let temperatures = drive.history.iter().filter_map(|s| s.temperature_c).chain(r.temperature_c);
    if let (Some(low), Some(high)) = (temperatures.clone().min(), temperatures.max()) {
        let current = r.temperature_c.map_or_else(|| "—".into(), |n| format!("{n}°C"));
        let label = format!("Temperature  {current}");
        let range = format!("Recorded min {low}°C  ·  max {high}°C");
        if width >= label.width() + 4 + range.width() {
            lines.push(Line::from(vec![label.into(), format!("    {range}").fg(p.muted)]));
        } else {
            lines.extend(note(&label, p.text));
            lines.extend(note(&range, p.muted));
        }
    }
    if !r.features.is_empty() {
        lines.extend(note(&format!("Features  {}", r.features.join("  ·  ")), p.text));
    }
    if let Some(previous) = &drive.previous {
        let since = duration(checked_at.saturating_sub(previous.time));
        let mut text = format!("Previous check {since} earlier");
        if let Some((old, new)) = previous.endurance_used_percent.zip(r.endurance_used_percent)
            && new != old
        {
            text.push_str(&format!("  ·  Endurance used {old}% → {new}%"));
        }
        lines.extend(note(&text, p.muted));
    }
    if let Some(problem) = &drive.history_problem {
        lines.extend(note(problem, p.gold));
    }
    lines
}

impl App {
    pub(super) fn draw_health(&mut self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let Some(report) = &self.health else {
            put(f, area, "  Checking drive health…".fg(p.mint));
            return;
        };
        let area = inset(area, 1, 0);
        if let Some(problem) = &report.problem {
            let message = self.smartctl.message().unwrap_or(problem);
            f.render_widget(Paragraph::new(message).fg(p.gold).wrap(Default::default()), area);
            return;
        }
        let drives = &report.devices;
        if drives.is_empty() {
            return;
        }
        let width = area.width.saturating_sub(1) as usize;
        let visible = drives.len().min((area.height as usize / 3).max(1));
        let first = self.health_flow.list.layout(drives.len(), visible, self.drive_row.saturating_sub(1));
        put(f, row(area, 0), drive_row(Entry::Header, false, width));
        put(f, row(area, 1), drive_row(Entry::All(drives), self.drive_row == 0, width));
        self.targets.add(row(area, 1), Hit::Drive(0));
        for (i, d) in drives.iter().enumerate().skip(first).take(visible) {
            let rect = row(area, (i - first + 2) as u16);
            put(f, rect, drive_row(Entry::Device(d), i + 1 == self.drive_row, width));
            self.targets.add(rect, Hit::Drive(i + 1));
        }
        scrollbar(f, Rect { height: visible as u16, ..row(area, 2) }.intersection(area), drives.len(), first);
        let top = (visible as u16 + 2).min(area.height);
        let body = Rect { y: area.y + top, height: area.height - top, ..area };
        let body = inset(body, if body.width >= 40 { 2 } else { 0 }, 0);
        self.health_more =
            self.health_flow.draw(f, body, &self.targets, report, self.drive_row, &mut self.health_scroll);
    }
}
