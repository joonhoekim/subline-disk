//! Each bar represents a check. Checks can be irregularly spaced in time.
use ratatui::style::Stylize;
use ratatui::text::Line;

use super::{Drive, duration, note, theme};
use crate::health::Sample;

fn chart(
    lines: &mut Vec<Line<'static>>,
    samples: &[Sample],
    width: usize,
    title: &str,
    unit: &str,
    field: impl Fn(&Sample) -> Option<i128>,
) {
    let values: Vec<_> = samples.iter().map(field).collect();
    let known = values.iter().flatten().copied();
    let (Some(min), Some(max)) = (known.clone().min(), known.max()) else { return };
    let current = values.last().copied().flatten().map_or_else(|| "—".into(), |v| format!("{v}{unit}"));
    let label = format!("{title}  {current}  ·  min {min}{unit}  ·  max {max}{unit}");
    let p = theme::get();
    lines.extend(note(&label, width, p.text));

    // Scale differences as integers so a single increment near u64::MAX remains visible.
    let graph: String = values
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
    lines.push(Line::from(graph).fg(p.blue));
}

pub(super) fn lines(drive: &Drive, width: usize) -> Vec<Line<'static>> {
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
        return lines;
    }

    let samples = &drive.history[total.saturating_sub(width.max(2))..];
    let count = samples.len();
    let heading = if count == total { format!("{count} checks") } else { format!("Last {count} of {total} checks") };
    let span = duration(samples[count - 1].time.saturating_sub(samples[0].time));
    lines.extend(note(&format!("{heading} over {span}  ·  oldest → newest  ·  × missing"), width, p.muted));
    let start = lines.len();
    chart(&mut lines, samples, width, "Temperature", "°C", |s| s.temperature_c.map(i128::from));
    chart(&mut lines, samples, width, "Wear", "%", |s| s.endurance_used_percent.map(i128::from));
    chart(&mut lines, samples, width, "Lifetime written", " GB", |s| {
        s.written_bytes.map(|b| i128::from(b / 1_000_000_000))
    });
    chart(&mut lines, samples, width, "Lifetime read", " GB", |s| s.read_bytes.map(|b| i128::from(b / 1_000_000_000)));
    chart(&mut lines, samples, width, "Media errors", "", |s| s.media_errors.map(i128::from));
    chart(&mut lines, samples, width, "Pending sectors", "", |s| s.pending_sectors.map(i128::from));
    chart(&mut lines, samples, width, "Reallocated sectors", "", |s| s.reallocated_sectors.map(i128::from));
    chart(&mut lines, samples, width, "Offline uncorrectable sectors", "", |s| s.offline_uncorrectable.map(i128::from));
    if lines.len() == start {
        lines.extend(note("No comparable readings in these checks.", width, p.muted));
    }
    lines
}
