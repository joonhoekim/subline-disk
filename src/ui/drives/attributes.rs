//! Keep the reported raw text, including vendor-specific units and subfields.
mod ata;
mod nvme;

use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::{broken, left, note, right, theme};
use crate::health::{Attribute, Drive};

fn number(value: Option<u64>) -> String {
    value.map_or_else(|| "—".into(), |n| n.to_string())
}

fn relation(value: u64, limit: u64) -> &'static str {
    match value.cmp(&limit) {
        std::cmp::Ordering::Less => "below",
        std::cmp::Ordering::Equal => "at",
        std::cmp::Ordering::Greater => "above",
    }
}

fn change(drive: &Drive, a: &Attribute) -> Option<String> {
    let old = drive.previous.as_ref()?;
    let r = &drive.reading;
    let (before, now) = match a.name.as_str() {
        "media_errors" if a.id.is_none() => (old.media_errors, r.media_errors),
        "Current_Pending_Sector" | "Current_Pending_Sector_Count" => (old.pending_sectors, r.pending_sectors),
        "Reallocated_Sector_Ct" | "Reallocated_Sector_Count" => (old.reallocated_sectors, r.reallocated_sectors),
        "Offline_Uncorrectable" | "Offline_Uncorrectable_Sector_Ct" => {
            (old.offline_uncorrectable, r.offline_uncorrectable)
        }
        _ => return None,
    };
    let (before, now) = (before?, now?);
    // Packed raw fields can contain other counters besides the displayed count.
    if now == 0 || a.raw.parse::<u64>().ok()? != now {
        return None;
    }
    match now.cmp(&before) {
        std::cmp::Ordering::Greater => Some(format!(" Count increased by {} since the previous check.", now - before)),
        std::cmp::Ordering::Equal => Some(" Count unchanged since the previous check.".into()),
        std::cmp::Ordering::Less => None,
    }
}

fn explain(lines: &mut Vec<Line<'static>>, drive: &Drive, a: &Attribute, width: usize) {
    let reading = &drive.reading;
    let has_ata_fields = a.id.is_some() || a.value.is_some() || a.worst.is_some() || a.threshold.is_some();
    let mut description =
        if !has_ata_fields && reading.protocol.as_deref().is_none_or(|p| p.eq_ignore_ascii_case("nvme")) {
            nvme::describe(reading, a).unwrap_or_else(|| ata::describe(a))
        } else {
            ata::describe(a)
        };
    if let Some(change) = change(drive, a) {
        description.push_str(&change);
    }
    let indent = if width >= 24 { "  " } else { "" };
    for mut line in note(&description, width - indent.len(), theme::get().muted) {
        line.spans.insert(0, Span::raw(indent));
        lines.push(line);
    }
}

fn stacked(drive: &Drive, width: usize) -> Vec<Line<'static>> {
    let p = theme::get();
    let mut lines = vec![];
    for a in &drive.reading.attributes {
        let title = a.id.map_or_else(|| a.name.clone(), |id| format!("ID {id}  {}", a.name));
        lines.extend(note(&title, width, p.blue).map(|line| line.bold()));
        if a.value.is_some() || a.worst.is_some() || a.threshold.is_some() {
            let text =
                format!("Value {}  Worst {}  Threshold {}", number(a.value), number(a.worst), number(a.threshold));
            lines.extend(note(&text, width, p.muted));
        }
        lines.extend(broken(&format!("Raw  {}", a.raw), width).into_iter().map(Line::from));
        explain(&mut lines, drive, a, width);
    }
    lines
}

pub(super) fn table(drive: &Drive, width: usize) -> (Option<Line<'static>>, Vec<Line<'static>>) {
    let p = theme::get();
    let reading = &drive.reading;
    let attrs = &reading.attributes;
    if attrs.is_empty() {
        let mut lines: Vec<_> = note("No SMART attributes reported.", width, p.muted).collect();
        if let Some(reason) = &reading.problem {
            lines.extend(note(reason, width, p.gold));
        }
        return (None, lines);
    }

    // NVMe logs typically have only a name and a raw value.
    let ids = attrs.iter().any(|a| a.id.is_some());
    let normalized = attrs.iter().any(|a| a.value.is_some() || a.worst.is_some() || a.threshold.is_some());
    let digits = |label: &str, field: fn(&Attribute) -> Option<u64>| {
        attrs.iter().filter_map(field).max().map_or(label.len(), |n| n.to_string().len().max(label.len()))
    };
    let id = digits("ID", |a| a.id);
    let value = digits("Value", |a| a.value);
    let worst = digits("Worst", |a| a.worst);
    let threshold = digits("Threshold", |a| a.threshold);
    let prefix = if ids { format!("{}  ", right("ID", id)) } else { String::new() };
    let middle = if normalized {
        format!("  {:>value$}  {:>worst$}  {:>threshold$}", "Value", "Worst", "Threshold")
    } else {
        String::new()
    };
    let available = width.saturating_sub(prefix.len() + middle.len() + 2);
    let title = "SMART attribute";
    if available < title.len() + 8 {
        return (Some(Line::from("SMART attributes").fg(p.muted)), stacked(drive, width));
    }
    let name = attrs.iter().map(|a| a.name.width()).max().unwrap().clamp(title.len(), available - 8);
    let raw = available - name;
    let header = format!("{prefix}{}{middle}  Raw", left(title, name));

    let mut lines = vec![];
    for a in attrs {
        let names = broken(&a.name, name);
        let values = broken(&a.raw, raw);
        for i in 0..names.len().max(values.len()) {
            let mut cells = vec![];
            if ids {
                let text = if i == 0 { right(&number(a.id), id) } else { " ".repeat(id) };
                cells.push(format!("{text}  ").fg(p.muted));
            }
            cells.push(left(names.get(i).map_or("", String::as_str), name).fg(p.blue));
            if normalized {
                let text = if i == 0 {
                    format!(
                        "  {:>value$}  {:>worst$}  {:>threshold$}",
                        number(a.value),
                        number(a.worst),
                        number(a.threshold)
                    )
                } else {
                    " ".repeat(middle.len())
                };
                cells.push(text.into());
            }
            cells.push(format!("  {}", values.get(i).map_or("", String::as_str)).into());
            lines.push(Line::from(cells));
        }
        explain(&mut lines, drive, a, width);
    }
    (Some(Line::from(header).fg(p.muted)), lines)
}
