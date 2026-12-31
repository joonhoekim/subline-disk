use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use super::*;
use crate::benchmark::Measurement;
use crate::ui::paint::{Buttons, Hit, Targets, row};
use crate::ui::theme;

fn render(panel: &mut Panel, width: u16) -> (Buffer, Targets) {
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
    let targets = Targets::default();
    let frame = terminal
        .draw(|f| {
            let area = f.area();
            panel.draw(f, Rect { height: 23, ..area }, &targets);
            panel.foot(f, Buttons { room: row(area, 23), targets: &targets });
        })
        .unwrap();
    (frame.buffer.clone(), targets)
}

fn text(buffer: &Buffer, rect: Rect) -> String {
    rect.positions().map(|p| buffer[p].symbol()).collect()
}

#[test]
fn setup_keys_stay_visible_and_clickable_across_wrap_points() {
    let mut panel = Panel::default();
    panel.key(KeyCode::Char('p'));
    for width in 22..=86 {
        let (buffer, targets) = render(&mut panel, width);
        let actions = targets.all();
        for key in ['f', 'p', '-', '+', '[', ']', 'u', 'h'] {
            let hit = Hit::Key(KeyCode::Char(key));
            let &(rect, _) =
                actions.iter().find(|(_, action)| action == &hit).unwrap_or_else(|| panic!("missing {key} at {width}"));
            assert!(!text(&buffer, rect).trim().is_empty());
            if matches!(key, '-' | '+' | '[' | ']') {
                assert_eq!(text(&buffer, rect).trim(), key.to_string());
            }
            for pos in rect.positions() {
                assert_eq!(targets.at(pos), Some((rect, hit.clone())));
            }
        }
        assert!(!actions.iter().any(|(_, hit)| *hit == Hit::Key(KeyCode::Char('y'))));
        let screen = text(&buffer, buffer.area);
        assert!(screen.contains("1024 MiB file") && screen.contains("3 passes"), "{width}");
    }
}

fn run(read: f64, write: f64) -> Run {
    let settings = Settings::default();
    let results = settings
        .jobs()
        .into_iter()
        .map(|job| {
            let value = if job.write { write } else { read };
            Measurement { job, bytes_per_sec: value * 1e6, iops: value * 100000., latency_us: value / 2. }
        })
        .collect();
    Run {
        target: "/tmp".into(),
        settings,
        checked_at: 0,
        fio_version: "fio-test".into(),
        peak_temperature_c: None,
        device: Some("disk".into()),
        results,
    }
}

#[test]
fn measurement_labels_align_with_values_and_latency_reverses_change_colors() {
    let mut panel = Panel { runs: vec![run(150., 75.), run(100., 100.)], ..Panel::default() };
    panel.key(KeyCode::Char('h'));
    let p = theme::get();
    for (unit, read, write, faster, slower) in [
        ("MB/s", "150.00", "75.00", p.mint, p.gold),
        ("IOPS", "15000000", "7500000", p.mint, p.gold),
        ("Latency (µs)", "75.00", "37.50", p.gold, p.mint),
    ] {
        let (buffer, _) = render(&mut panel, 88);
        let rows: Vec<_> = buffer.area.rows().map(|r| text(&buffer, r)).collect();
        let y = rows.iter().position(|s| s.contains("SEQ 1M Q1")).unwrap();
        assert!(rows[y - 2].contains(unit));
        for (title, value, delta, color) in [("Read", read, "+50%", faster), ("Write", write, "-25%", slower)] {
            let end = |line: &str, part: &str| line.split_once(part).unwrap().0.width() + part.width();
            assert_eq!(end(&rows[y - 1], title), end(&rows[y], value));
            let x = rows[y].find(delta).unwrap();
            assert_eq!(buffer[(x as u16, y as u16)].fg, color);
        }
        let (small, _) = render(&mut panel, 22);
        let screen = text(&small, small.area);
        assert!(screen.contains(unit) && screen.contains(read) && screen.contains(write), "{screen}");
        panel.key(KeyCode::Char('u'));
    }
}
