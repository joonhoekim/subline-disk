use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::*;
use crate::config::Config;
use crate::health::{Attribute, Reading, Report, Sample};
use crate::ui::{Start, Tab};

fn sample(time: i64, temperature_c: Option<i64>, errors: u64) -> Sample {
    Sample {
        time,
        temperature_c,
        media_errors: Some(errors),
        endurance_used_percent: Some(101),
        pending_sectors: Some(0),
        reallocated_sectors: Some(1),
        offline_uncorrectable: Some(2),
        read_bytes: None,
        written_bytes: None,
    }
}

fn drive() -> Drive {
    Drive {
        reading: Reading {
            device: "/dev/test".into(),
            firmware: Some("F123".into()),
            interface: Some("SATA 3.3".into()),
            features: vec!["TRIM".into(), "NCQ".into()],
            temperature_c: Some(28),
            read_bytes: Some(2_000_000_000_000),
            written_bytes: Some(123_000_000_000),
            ..Default::default()
        },
        history: vec![sample(0, Some(34), 0), sample(60, Some(23), 1), sample(120, Some(28), 2)],
        previous: Some(sample(60, Some(23), 1)),
        status: Status::Passed,
        advice: vec![],
        history_problem: None,
        pcie_link: None,
        pcie_max: None,
    }
}

fn text(lines: Vec<Line>, width: usize) -> String {
    assert!(lines.iter().all(|l| l.width() <= width), "{lines:?}");
    lines.iter().map(Line::to_string).collect::<Vec<_>>().join("\n")
}

#[test]
fn summary_includes_identity_lifetime_totals_and_observed_temperatures() {
    let mut d = drive();
    for width in [34, 80, 120] {
        let rendered = text(summary(&d, 120, width), width);
        for label in [
            "Firmware",
            "F123",
            "Interface",
            "SATA 3.3",
            "TRIM",
            "NCQ",
            "Lifetime read",
            "2.00 TB",
            "Lifetime written",
            "123 GB",
            "28°C",
            "min 23°C",
            "max 34°C",
            "Previous check 1 min",
        ] {
            assert!(rendered.contains(label), "{label} missing from {rendered}");
        }
    }
    d.reading.temperature_c = None;
    d.history.last_mut().unwrap().temperature_c = None;
    d.reading.written_bytes = None;
    let rendered = text(summary(&d, 120, 80), 80);
    assert!(rendered.contains("Temperature  —") && !rendered.contains("Lifetime written"), "{rendered}");
}

#[test]
fn trends_distinguish_gaps_flat_series_and_large_counter_changes() {
    let mut d = drive();
    d.history = vec![sample(0, Some(-4), u64::MAX - 2), sample(60, None, u64::MAX - 1), sample(120, Some(8), u64::MAX)];
    let rendered = text(trends::lines(&d, 90), 90);
    for label in [
        "3 checks over 2 min",
        "min -4°C",
        "max 8°C",
        "▁×█",
        "Wear  101%",
        "▁▁▁",
        "Media errors",
        "▁▅█",
        "Pending sectors",
        "Reallocated sectors",
        "Offline uncorrectable sectors",
    ] {
        assert!(rendered.contains(label), "{label} missing from {rendered}");
    }
    d.history = (0..50).map(|n| sample(n, None, n as u64)).collect();
    let rendered = text(trends::lines(&d, 26), 26);
    assert!(rendered.contains("Last 26 of 50 checks") && !rendered.contains("Temperature"), "{rendered}");
    d.history.truncate(1);
    assert!(text(trends::lines(&d, 40), 40).contains("One check"));
    d.history.clear();
    assert!(text(trends::lines(&d, 40), 40).contains("No history"));
}

fn attribute(id: u64) -> Attribute {
    Attribute {
        id: Some(id),
        name: format!("Attribute_{id}"),
        value: Some(123),
        worst: Some(99),
        threshold: Some(42),
        raw: format!("raw-{id}"),
    }
}

#[test]
fn attributes_retain_long_raw_values_and_optional_columns() {
    let mut d = drive();
    assert!(text(attributes::table(&d, 40).1, 40).contains("No SMART attributes"));
    let raw = "1234567890".repeat(6);
    d.reading.attributes =
        vec![Attribute { name: "Data units written".into(), raw: raw.clone(), ..Default::default() }];
    let (header, lines) = attributes::table(&d, 40);
    let header = header.unwrap().to_string();
    assert!(header.contains("Raw") && !header.contains("Worst"));
    assert!(text(lines, 40).replace([' ', '\n'], "").contains(&raw));

    d.reading.attributes = vec![Attribute { name: "온도".into(), raw, worst: None, ..attribute(194) }, attribute(197)];
    for width in [22, 36, 60, 90] {
        let (header, lines) = attributes::table(&d, width);
        let rendered = text(header.into_iter().chain(lines).collect(), width);
        for label in ["ID", "194", "온도", "Value", "Worst", "Threshold", "123", "—", "42", "raw-197"] {
            assert!(rendered.contains(label), "{label} missing from {rendered}");
        }
    }
}

#[test]
fn ata_explanations_wrap_under_their_values_and_compare_only_normalized_scores() {
    let mut d = drive();
    d.reading.attributes = vec![
        Attribute { name: "Current_Pending_Sector".into(), raw: "2".into(), value: Some(42), ..attribute(197) },
        Attribute { name: "Temperature_Celsius".into(), raw: "31 (Min/Max 21/36)".into(), ..attribute(194) },
        Attribute { name: "Vendor_Field".into(), raw: "1234".into(), threshold: Some(0), ..attribute(5) },
    ];
    for width in [22, 32, 75, 120] {
        let lines = text(attributes::table(&d, width).1, width);
        assert!(lines.replace([' ', '\n'], "").contains("31(Min/Max21/36)"));
        let rendered = lines.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut rest = rendered.as_str();
        for part in [
            "2 sectors awaiting possible remapping",
            "Normalized value 42 is at the threshold of 42",
            "31 (Min/Max",
            "Drive temperature is 31°C",
            "above the threshold of 42",
            "Vendor_Field",
            "Raw units unknown",
            "No active threshold",
        ] {
            rest = rest.split_once(part).unwrap_or_else(|| panic!("{part} missing from {rendered}")).1;
        }
        assert!(!rendered.contains("remapped to spares"));
    }
}

fn field(name: &str, raw: &str) -> Attribute {
    Attribute { name: name.into(), raw: raw.into(), ..Default::default() }
}

fn attributes_text(d: &Drive) -> String {
    text(attributes::table(d, 120).1, 120).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn missing_or_packed_raw_values_do_not_become_counts() {
    let mut d = drive();
    d.reading.attributes = vec![
        Attribute { value: Some(40), ..field("Reallocated_Sector_Ct", "12 (3 4)") },
        Attribute { threshold: Some(40), ..field("Offline_Uncorrectable", "—") },
        Attribute { value: Some(38), threshold: Some(40), ..field("Raw_Read_Error_Rate", "1489123") },
    ];
    let rendered = attributes_text(&d);
    assert!(rendered.contains("Raw format varies") && rendered.contains("No threshold reported"));
    assert!(rendered.contains("Count unavailable") && rendered.contains("Cannot compare"));
    assert!(rendered.contains("combine several counters") && rendered.contains("below the threshold of 40"));
    assert!(!rendered.contains("12 sectors") && !rendered.contains("No uncorrectable"));
}

#[test]
fn nvme_explains_warning_bits_endurance_and_spare_boundaries() {
    let mut d = drive();
    d.reading.spare_threshold_percent = Some(10);
    d.reading.attributes = vec![
        field("critical_warning", "138"),
        field("percentage_used", "103"),
        field("available_spare", "10"),
        field("temperature_sensor_2", "-1"),
    ];
    let rendered = attributes_text(&d);
    for part in ["temperature outside limits", "read-only media", "unknown bits 0x80", "103%", "at the 10%", "-1°C"] {
        assert!(rendered.contains(part), "{part} missing from {rendered}");
    }
    assert!(!rendered.contains("low spare") && !rendered.contains("below"));
    d.reading.spare_percent = Some(9);
    d.reading.attributes = vec![field("available_spare_threshold", "10"), field("critical_warning", "0")];
    let rendered = attributes_text(&d);
    assert!(rendered.contains("drops below 10%") && rendered.contains("now below that limit"));
    assert!(rendered.contains("no active critical warnings"));
    d.reading.spare_percent = None;
    assert!(attributes_text(&d).contains("Current percentage unavailable"));
}

#[test]
fn nvme_data_uses_rounded_units_and_handles_missing_or_huge_totals() {
    let mut d = drive();
    d.reading.attributes = vec![
        field("data_units_written", "2"),
        field("data_units_read", "0"),
        field("host_writes", "1"),
        field("vendor_field", "7"),
    ];
    let rendered = attributes_text(&d);
    for part in ["1.02 MB", "read by the host is unavailable", "1 host write command completed", "Raw units unknown"] {
        assert!(rendered.contains(part), "{part} missing from {rendered}");
    }
    d.reading.attributes = vec![field("data_units_read", &u64::MAX.to_string())];
    assert!(attributes_text(&d).contains("512,000-byte units"));
}

#[test]
fn attributes_compare_matching_nonzero_counts_with_the_previous_check() {
    let mut d = drive();
    d.reading.pending_sectors = Some(3);
    d.reading.reallocated_sectors = Some(1);
    d.reading.offline_uncorrectable = Some(4);
    d.reading.attributes = vec![
        field("Current_Pending_Sector_Count", "3"),
        field("Reallocated_Sector_Count", "1"),
        field("Offline_Uncorrectable_Sector_Ct", "4"),
    ];
    let rendered = attributes_text(&d);
    assert!(rendered.contains("Count increased by 3") && rendered.contains("Count increased by 2"));
    assert!(rendered.contains("Count unchanged since the previous check"));
    d.reading.media_errors = Some(2);
    d.reading.attributes = vec![field("media_errors", "2")];
    assert!(attributes_text(&d).contains("Count increased by 1"));
    d.reading.attributes[0].raw = "2 (3 4)".into();
    assert!(!attributes_text(&d).contains("previous check"));
    d.reading.attributes[0].raw = "2".into();
    d.previous = None;
    assert!(!attributes_text(&d).contains("previous check"));
    d.previous = Some(sample(0, None, 0));
    d.reading.media_errors = Some(0);
    d.reading.attributes = vec![field("media_errors", "0")];
    assert!(!attributes_text(&d).contains("previous check"));
}

#[test]
fn selector_and_attribute_header_remain_visible_while_scrolling() {
    let home = tempfile::tempdir().unwrap();
    let mut app = App::new(Config::parse(home.path(), "").unwrap(), Start::Clean);
    while app.scan.is_some() {
        app.receive();
    }
    let mut d = drive();
    d.reading.attributes = (1..=24).map(attribute).collect();
    app.health = Some(Report { checked_at: 120, devices: vec![d], problem: None, io_stall_percent_60s: None });
    app.tab = Tab::Health;
    app.select_drive(1);
    let screen = |app: &mut App, width, height| {
        let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        t.backend().to_string()
    };
    let click = |app: &mut App, key| {
        let (_, hit) = app.targets.all().into_iter().find(|(_, h)| *h == Hit::Key(KeyCode::Char(key))).unwrap();
        app.click(hit);
        assert_eq!(app.health_scroll, 0);
    };
    for width in [32, 80] {
        screen(&mut app, width, 12);
        click(&mut app, 'i');
        app.normal_key(KeyCode::End);
        let page = screen(&mut app, width, 12);
        assert!(app.health_scroll > 0 && page.contains("SMART attribute") && page.contains("raw-24"), "{page}");
        click(&mut app, 't');
        assert!(screen(&mut app, width, 12).contains("3 checks"));
        click(&mut app, 's');
        assert_eq!(app.health_view, View::Summary);
    }
    for key in ['t', 'i'] {
        app.normal_key(KeyCode::Char(key));
        for (width, height) in [(1, 1), (2, 16), (12, 8)] {
            screen(&mut app, width, height);
        }
    }
}
