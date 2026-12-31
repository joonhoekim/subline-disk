use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::KeyCode::{self, Char, End, Home, PageDown};

use super::*;
use crate::config::Config;
use crate::health::Report;
use crate::ui::{Start, Tab};

struct Health {
    app: App,
    terminal: Terminal<TestBackend>,
}

impl Health {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut app = App::new(Config::parse(home.path(), "").unwrap(), Start::Clean);
        while app.scan.is_some() {
            app.receive();
        }
        let devices = ["alpha", "beta"].map(|name| {
            let mut d = drive();
            d.reading.device = format!("/dev/{name}");
            d.reading.attributes = (1..=24).map(attribute).collect();
            d.reading.attributes[0] = Attribute { name: "온도".into(), raw: "측정값31".into(), ..attribute(194) };
            d.reading.attributes[23].raw = format!("{name}-24");
            d
        });
        app.health =
            Some(Report { checked_at: 120, devices: devices.into(), problem: None, io_stall_percent_60s: None });
        app.tab = Tab::Health;
        let terminal = Terminal::new(TestBackend::new(120, 14)).unwrap();
        let mut health = Self { app, terminal };
        health.draw();
        health
    }

    fn draw(&mut self) -> String {
        // The test backend can retain an old symbol under the second cell
        // of a wide glyph. Read the complete frame before the terminal diff.
        let frame = self.terminal.draw(|f| self.app.draw(f)).unwrap();
        let mut screen = String::new();
        for line in frame.buffer.content().chunks(frame.area.width as usize) {
            let mut cells = line.iter();
            while let Some(cell) = cells.next() {
                screen.push_str(cell.symbol());
                if cell.symbol().width() == 2 {
                    cells.next();
                }
            }
            screen.push('\n');
        }
        screen
    }

    fn resize(&mut self, width: u16, height: u16) -> String {
        self.terminal.backend_mut().resize(width, height);
        self.draw()
    }

    fn press(&mut self, key: KeyCode) -> String {
        self.app.normal_key(key);
        self.draw()
    }

    fn click(&mut self, target: Hit) -> String {
        let (_, hit) = self.app.targets.all().into_iter().find(|(_, hit)| *hit == target).unwrap();
        self.app.click(hit);
        self.draw()
    }

    fn headings(&self) -> Vec<Hit> {
        let mut targets = self.app.targets.all();
        targets.sort_by_key(|(area, _)| area.y);
        targets.into_iter().map(|(_, hit)| hit).filter(|hit| matches!(hit, Hit::Section(..))).collect()
    }
}

#[test]
fn all_scrolls_from_overview_through_every_drive_without_moving_the_list() {
    let mut health = Health::new();
    let mut page = health.draw();
    assert!(page.contains("2 passed"), "{page}");
    let list =
        |app: &App| app.targets.all().into_iter().filter(|(_, hit)| matches!(hit, Hit::Drive(_))).collect::<Vec<_>>();
    let fixed = list(&health.app);
    assert_eq!(fixed.len(), 3);
    let mut seen = Vec::new();
    for _ in 0..64 {
        for heading in health.headings() {
            if !seen.contains(&heading) {
                seen.push(heading);
            }
        }
        if page.contains("beta-24") {
            break;
        }
        let before = health.app.health_scroll;
        page = health.press(PageDown);
        assert!(health.app.health_scroll > before, "{page}");
        assert_eq!(health.app.drive_row, 0);
        assert_eq!(list(&health.app), fixed);
    }
    assert!(page.contains("beta-24"), "{page}");
    assert_eq!(seen.first(), Some(&Hit::Section(0, Section::Overview)));
    let expected = [1, 2].into_iter().flat_map(|index| {
        [Section::Summary, Section::Trends, Section::Attributes].map(|section| Hit::Section(index, section))
    });
    assert_eq!(&seen[1..], expected.collect::<Vec<_>>());
    assert!(health.press(Home).contains("2 passed"));
}

#[test]
fn returning_to_all_starts_at_the_overview_even_after_a_later_drive() {
    let mut health = Health::new();
    health.click(Hit::Drive(2));
    health.press(Char('i'));
    let all = health.press(Char('a'));
    assert_eq!(health.app.health_scroll, 0);
    assert_eq!(health.headings().first(), Some(&Hit::Section(0, Section::Overview)), "{all}");
    health.press(Char('i'));
    assert_eq!(health.headings().first(), Some(&Hit::Section(1, Section::Attributes)));
}

#[test]
fn selecting_a_drive_limits_the_sections_but_keeps_the_other_drive_in_the_list() {
    let mut health = Health::new();
    health.resize(220, 110);
    let page = health.click(Hit::Drive(1));
    assert_eq!(health.app.drive_row, 1);
    assert!(page.contains("beta") && page.contains("alpha-24") && !page.contains("beta-24"), "{page}");
    assert_eq!(
        health.headings(),
        [Hit::Section(1, Section::Summary), Hit::Section(1, Section::Trends), Hit::Section(1, Section::Attributes)]
    );
    let all = health.press(Char('a'));
    assert_eq!(health.app.drive_row, 0);
    assert!(all.contains("2 passed") && all.contains("alpha-24") && all.contains("beta-24"), "{all}");
}

#[test]
fn jumps_in_all_follow_the_current_drive_across_section_boundaries() {
    let mut health = Health::new();
    for (key, index, section) in [
        ('t', 1, Section::Trends),
        ('i', 1, Section::Attributes),
        (']', 2, Section::Summary),
        ('[', 1, Section::Attributes),
        (']', 2, Section::Summary),
        ('i', 2, Section::Attributes),
        ('t', 2, Section::Trends),
        ('s', 2, Section::Summary),
    ] {
        let page = health.press(Char(key));
        assert_eq!(health.app.drive_row, 0);
        assert_eq!(health.headings().first(), Some(&Hit::Section(index, section)), "{key}\n{page}");
    }
}

#[test]
fn folding_by_keyboard_and_click_affects_only_one_drive_and_shortcuts_reopen_it() {
    let mut health = Health::new();
    assert!(health.press(Char('i')).contains("측정값31"));
    let closed = health.press(Char(' '));
    assert!(!closed.contains("측정값31") && !closed.contains("SMART attribute"), "{closed}");
    assert!(health.press(Char('i')).contains("측정값31"));
    health.resize(220, 110);
    let closed = health.click(Hit::Section(2, Section::Attributes));
    assert!(closed.contains("alpha-24") && !closed.contains("beta-24"), "{closed}");
    let opened = health.click(Hit::Section(2, Section::Attributes));
    assert!(opened.contains("alpha-24") && opened.contains("beta-24"), "{opened}");
}

#[test]
fn paging_both_ways_reaches_each_reading_even_in_short_windows() {
    let mut health = Health::new();
    health.app.select_drive(2);
    for height in [8, 10, 15, 28] {
        health.resize(220, height);
        for (start, step) in [(Home, PageDown), (End, KeyCode::PageUp)] {
            let mut pages = health.press(start);
            for _ in 0..100 {
                let before = health.app.health_scroll;
                pages.push_str(&health.press(step));
                if health.app.health_scroll == before {
                    break;
                }
            }
            for id in 2..24 {
                assert!(pages.split_whitespace().any(|s| s == format!("raw-{id}")), "{height} {step:?} {id}");
            }
            assert!(pages.contains("측정값31") && pages.contains("beta-24"), "{height} {step:?}");
        }
    }
}

#[test]
fn refresh_preserves_collapsed_sections_by_device_even_when_reordered() {
    let mut health = Health::new();
    health.press(Char('i'));
    health.press(Char(' '));
    let mut report = health.app.health.take().unwrap();
    let mut previous =
        Report { checked_at: 120, devices: vec![drive(), drive()], problem: None, io_stall_percent_60s: None };
    previous.devices[0].reading.device = "/dev/alpha".into();
    previous.devices[1].reading.device = "/dev/beta".into();
    health.app.health = Some(previous);
    report.devices.reverse();
    let (tx, rx) = std::sync::mpsc::channel();
    health.app.checking = Some(rx);
    tx.send(report).unwrap();
    health.app.receive();
    let page = health.resize(220, 110);
    assert!(page.contains("beta-24") && !page.contains("alpha-24"));
    assert!(health.click(Hit::Section(2, Section::Attributes)).contains("alpha-24"));
}

#[test]
fn left_and_right_scroll_one_reading_past_the_pinned_attribute_header() {
    let mut health = Health::new();
    health.resize(220, 14);
    assert!(health.press(Char('i')).contains("측정값31"));
    let next = health.press(KeyCode::Right);
    assert!(next.contains("SMART attribute") && !next.contains("측정값31") && next.contains("raw-2"), "{next}");
    let back = health.press(KeyCode::Left);
    assert!(back.contains("SMART attribute") && back.contains("측정값31"), "{back}");
}

#[test]
fn section_and_table_headings_stay_visible_while_scrolling_and_resizing() {
    let mut health = Health::new();
    health.app.select_drive(1);
    for width in [32, 80, 220] {
        health.resize(width, 16);
        let first = health.press(Char('i'));
        assert!(first.contains("온도") && first.contains("측정값31"), "{first}");
        let page = health.press(End);
        assert!(
            health.app.health_scroll > 0 && page.contains("SMART attribute") && page.contains("alpha-24"),
            "{page}"
        );
        assert!(page.lines().any(|line| line.contains("alpha") && line.contains("Attributes")), "{page}");
        if width == 220 {
            assert!(page.contains("Meaning") && page.contains("Raw units unknown"), "{page}");
        }
    }
    health.resize(220, 12);
    let trends = health.press(Char('t'));
    assert!(trends.contains("3 checks") && trends.contains("Temperature"), "{trends}");
    health.app.wheel(3);
    let page = health.draw();
    assert!(page.lines().any(|line| line.contains("alpha") && line.contains("Trends")), "{page}");
    assert!(page.lines().any(|line| line.contains("Metric") && line.contains("History")), "{page}");
    assert!(!page.contains("Temperature") && page.contains("Pending sectors"), "{page}");
    health.press(Char('t'));
    let narrow = health.resize(32, 16);
    assert!(narrow.contains("Latest") && narrow.contains("28°C"), "{narrow}");
    let expanded = health.resize(220, 24);
    assert!(expanded.contains("3 checks over 2 min") && expanded.contains("History"), "{expanded}");
    for key in ['t', 'i'] {
        health.press(Char(key));
        for (width, height) in [(1, 1), (2, 16), (12, 8), (80, 16)] {
            health.resize(width, height);
        }
    }
}

#[test]
fn wheel_over_a_long_list_browses_without_selecting_a_drive() {
    let mut health = Health::new();
    let report = health.app.health.as_mut().unwrap();
    for n in 3..=9 {
        let mut d = drive();
        d.reading.device = format!("/dev/disk{n}");
        report.devices.push(d);
    }
    health.draw();
    let visible =
        |app: &App, n| app.targets.all().into_iter().find(|(_, hit)| *hit == Hit::Drive(n)).map(|(rect, _)| rect);
    let area = visible(&health.app, 1).unwrap();
    health.app.mouse = Some((area.x, area.y).into());
    health.app.wheel(3);
    health.draw();
    assert_eq!(visible(&health.app, 2), Some(area));
    assert_eq!((health.app.drive_row, health.app.health_scroll), (0, 0));
    health.click(Hit::Drive(2));
    assert_eq!(visible(&health.app, 2), Some(area));
    health.press(KeyCode::Up);
    assert_eq!(visible(&health.app, 1), Some(area));
    health.resize(110, 48);
    health.app.mouse = Some((area.x, visible(&health.app, 1).unwrap().y).into());
    health.app.wheel(3);
    assert_eq!(health.app.drive_row, 1);
    assert!(health.app.health_scroll > 0);
}
