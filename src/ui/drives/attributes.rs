//! Keep the reported raw text, including vendor-specific units and subfields.
mod ata;
mod nvme;

use ratatui::style::Stylize;
use ratatui::text::Line;

use super::{broken, fields, note, theme};
use crate::health::{Attribute, Drive};
use crate::ui::table::{Column, Detail, Table};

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
        std::cmp::Ordering::Greater => Some(format!(" +{} since last check.", now - before)),
        std::cmp::Ordering::Equal => Some(" Count unchanged.".into()),
        std::cmp::Ordering::Less => None,
    }
}

fn explanation(drive: &Drive, a: &Attribute) -> String {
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
    description
}

fn stacked(drive: &Drive, width: usize) -> Vec<Line<'static>> {
    let p = theme::get();
    let mut lines = vec![];
    for a in &drive.reading.attributes {
        let title = a.id.map_or_else(|| a.name.clone(), |id| format!("ID {id}  {}", a.name));
        lines.extend(note(&title, width, p.blue).map(|line| line.bold()));
        if a.value.is_some() || a.worst.is_some() || a.threshold.is_some() {
            let values = [
                format!("Value {}", number(a.value)),
                format!("Worst {}", number(a.worst)),
                format!("Threshold {}", number(a.threshold)),
            ];
            lines.extend(fields(values, "  ", width, p.muted));
        }
        lines.extend(broken(&format!("Raw  {}", a.raw), width).into_iter().map(Line::from));
        lines.extend(note(&explanation(drive, a), width, p.muted));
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
    let mut columns = vec![];
    if ids {
        columns.push(Column::number("ID", p.muted));
    }
    columns.push(Column::text("SMART attribute", p.blue).wrap_at(15));
    if normalized {
        columns.extend(["Value", "Worst", "Threshold"].map(|name| Column::number(name, p.text)));
    }
    columns.push(Column::text("Raw", p.text).wrap_at(8));
    let mut table = Table::new(columns, Column::text("Meaning", p.muted), Detail::Prose { min_width: 32 });
    for a in attrs {
        let mut cells = vec![];
        if ids {
            cells.push(number(a.id));
        }
        cells.push(a.name.clone());
        if normalized {
            cells.extend([a.value, a.worst, a.threshold].map(number));
        }
        cells.push(a.raw.clone());
        table.push(cells, explanation(drive, a));
    }
    match table.render(width) {
        Some((header, rows)) => (Some(header), rows),
        None => (Some(Line::from("SMART attributes").fg(p.muted)), stacked(drive, width)),
    }
}
