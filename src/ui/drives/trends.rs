//! Each bar represents a check. Checks can be irregularly spaced in time.
use ratatui::style::Stylize;
use ratatui::text::Line;

use super::{Drive, duration, fields, note, size, theme};
use crate::health::Sample;
use crate::ui::table::{Column, Detail, Table};

struct Metric {
    label: &'static str,
    latest: String,
    min: String,
    max: String,
    plot: String,
}

fn metric(
    samples: &[Sample],
    label: &'static str,
    field: impl Fn(&Sample) -> Option<i128>,
    format: impl Fn(i128) -> String,
) -> Option<Metric> {
    let values: Vec<_> = samples.iter().map(field).collect();
    let known = values.iter().flatten().copied();
    let (min, max) = (known.clone().min()?, known.max()?);
    let latest = values.last().copied().flatten().map_or_else(|| "—".into(), &format);

    // Scale before formatting so one additional byte or error remains visible.
    let plot = values
        .into_iter()
        .map(|value| match value {
            None => '×',
            Some(_) if min == max => '▁',
            Some(n) => {
                let level = ((n - min) * 7 + (max - min) / 2) / (max - min);
                ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][level as usize]
            }
        })
        .collect();
    Some(Metric { label, latest, min: format(min), max: format(max), plot })
}

fn metrics(samples: &[Sample]) -> impl Iterator<Item = Metric> {
    let bytes = |b: i128| size(b as u64);
    let count = |n: i128| n.to_string();
    [
        metric(samples, "Temperature", |s| s.temperature_c.map(i128::from), |t| format!("{t}°C")),
        metric(samples, "Wear", |s| s.endurance_used_percent.map(i128::from), |n| format!("{n}%")),
        metric(samples, "Lifetime written", |s| s.written_bytes.map(i128::from), bytes),
        metric(samples, "Lifetime read", |s| s.read_bytes.map(i128::from), bytes),
        metric(samples, "Media errors", |s| s.media_errors.map(i128::from), count),
        metric(samples, "Pending sectors", |s| s.pending_sectors.map(i128::from), count),
        metric(samples, "Reallocated sectors", |s| s.reallocated_sectors.map(i128::from), count),
        metric(samples, "Offline uncorrectable sectors", |s| s.offline_uncorrectable.map(i128::from), count),
    ]
    .into_iter()
    .flatten()
}

pub(super) fn table(drive: &Drive, width: usize) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let p = theme::get();
    let mut lines = vec![];
    if let Some(reason) = drive.history_problem.as_ref().or(drive.reading.problem.as_ref()) {
        lines.extend(note(reason, width, p.gold));
    }
    let total = drive.history.len();
    if total < 2 {
        let message = if total == 0 {
            "No history for this drive. Trends need successful checks with a stable drive identity."
        } else {
            "One check recorded. Check again to see trends."
        };
        lines.extend(note(message, width, p.muted));
        return (vec![], lines);
    }

    let samples = &drive.history[total.saturating_sub(width.max(1))..];
    let count = samples.len();
    let heading = if count == total { format!("{count} checks") } else { format!("Last {count} of {total} checks") };
    let span = duration(samples[count - 1].time.saturating_sub(samples[0].time));
    let rows: Vec<_> = metrics(samples).collect();
    if rows.is_empty() {
        lines.extend(note("No comparable readings in these checks.", width, p.muted));
        return (vec![], lines);
    }

    let mut legend = vec![format!("{heading} over {span}"), "oldest → newest".into()];
    if rows.iter().any(|m| m.plot.contains('×')) {
        legend.push("× missing".into());
    }
    lines.extend(fields(legend, "  ·  ", width, p.muted));

    let columns = vec![
        Column::text("Metric", p.text),
        Column::number("Latest", p.mint),
        Column::number("Min", p.muted),
        Column::number("Max", p.muted),
    ];
    let mut table = Table::new(columns, Column::text("History", p.blue), Detail::Plot);
    for m in &rows {
        table.push(vec![m.label.into(), m.latest.clone(), m.min.clone(), m.max.clone()], m.plot.clone());
    }
    if let Some((header, body)) = table.render(width) {
        lines.push(header);
        return (lines, body);
    }
    for m in rows {
        lines.extend(note(m.label, width, p.text).map(|line| line.bold()));
        let values = [format!("Latest {}", m.latest), format!("Min {}", m.min), format!("Max {}", m.max)];
        lines.extend(fields(values, "  ", width, p.muted));
        lines.push(Line::from(m.plot).fg(p.blue));
    }
    (vec![], lines)
}
