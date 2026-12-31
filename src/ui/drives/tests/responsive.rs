use super::*;

// Column widths vary with the readings. Compare terminal cells, including wide characters.
fn aligned(header: &str, row: &str, label: &str, value: &str) {
    let position = |line: &str, part: &str| {
        line.split_once(part).unwrap_or_else(|| panic!("{part} missing from {line}")).0.width()
    };
    let x = position(header, label);
    let y = position(row, value);
    assert!(x == y || x + label.width() == y + value.width(), "{value} outside {label}\n{header}\n{row}");
}

#[test]
fn wide_attributes_keep_each_reading_and_its_meaning_on_one_line() {
    let mut d = drive();
    d.reading.attributes = vec![
        Attribute { name: "온도".into(), raw: "값31".into(), ..attribute(194) },
        Attribute { name: "Current_Pending_Sector".into(), raw: "2".into(), ..attribute(197) },
    ];
    let (header, lines) = attributes::table(&d, 220);
    let header = header.unwrap().to_string();
    let rendered = text(lines, 220);
    let rows: Vec<_> = rendered.lines().collect();
    assert_eq!(rows.len(), 2, "{rendered}");
    for (label, value) in [
        ("ID", "194"),
        ("SMART attribute", "온도"),
        ("Value", "123"),
        ("Worst", "99"),
        ("Threshold", "42"),
        ("Raw", "값31"),
        ("Meaning", "Raw units unknown"),
    ] {
        aligned(&header, rows[0], label, value);
    }
    aligned(&header, rows[1], "SMART attribute", "Current_Pending_Sector");
    aligned(&header, rows[1], "Meaning", "2 sectors awaiting remap");
}

#[test]
fn wrapped_unicode_names_and_raw_values_survive_layout_changes() {
    let mut d = drive();
    let name = "저장장치온도".repeat(4);
    let raw = "測定結果".repeat(9);
    d.reading.attributes = vec![Attribute { name: name.clone(), raw: raw.clone(), ..attribute(194) }];
    for width in 18..=220 {
        let (header, lines) = attributes::table(&d, width);
        let rendered = text(header.into_iter().chain(lines).collect(), width);
        // Wrapped name and raw fragments can share a row.
        for field in [&name, &raw] {
            let joined: String = rendered.chars().filter(|&c| field.contains(c)).collect();
            assert_eq!(&joined, field, "width {width}\n{rendered}");
        }
        if width == 18 {
            let title = rendered.lines().find(|line| line.contains("194")).unwrap();
            assert!(!title.contains("Value") && !title.contains("Raw"), "{rendered}");
        }
    }
}

#[test]
fn trends_align_latest_min_max_and_move_long_graphs_below_the_readings() {
    let mut d = drive();
    let (header, lines) = trends::table(&d, 220);
    let header = header.last().unwrap().to_string();
    assert_eq!(header.matches('│').count(), 4);
    assert_eq!(
        header.split_whitespace().filter(|&word| word != "│").collect::<Vec<_>>(),
        ["Metric", "Latest", "Min", "Max", "History"]
    );
    let rendered = text(lines, 220);
    let row = rendered.lines().find(|line| line.contains("Temperature")).unwrap();
    for (label, value) in
        [("Metric", "Temperature"), ("Latest", "28°C"), ("Min", "23°C"), ("Max", "34°C"), ("History", "█▁▄")]
    {
        aligned(&header, row, label, value);
    }
    d.history = (0..50).map(|n| sample(n, Some(31), n as u64)).collect();
    let (header, lines) = trends::table(&d, 80);
    let header = header.last().unwrap().to_string();
    let rendered = text(lines, 80);
    let mut rows = rendered.lines().skip_while(|line| !line.contains("Temperature"));
    let row = rows.next().unwrap();
    assert!(row.contains("31°C") && !row.contains('▁'), "{row}");
    assert_eq!(rows.next().unwrap().trim(), "▁".repeat(50));
    let row = rendered.lines().find(|line| line.contains("Media errors")).unwrap();
    aligned(&header, row, "Latest", "49");
    aligned(&header, row, "Min", "0");
}

#[test]
fn trend_graphs_use_unrounded_totals_and_mark_missing_latest_readings() {
    let mut d = drive();
    for (i, sample) in d.history.iter_mut().enumerate() {
        sample.written_bytes = Some(u64::MAX - 2 + i as u64);
        sample.read_bytes = [Some(512_000), Some(1_024_000), None][i];
    }
    let (header, lines) = trends::table(&d, 220);
    let header = header.last().unwrap().to_string();
    let rendered = text(lines, 220);
    let written = rendered.lines().find(|line| line.contains("Lifetime written")).unwrap();
    aligned(&header, written, "History", "▁▅█");
    let read = rendered.lines().find(|line| line.contains("Lifetime read")).unwrap();
    aligned(&header, read, "Latest", "—");
    aligned(&header, read, "Min", "512 kB");
    aligned(&header, read, "Max", "1.02 MB");
    aligned(&header, read, "History", "▁█×");
}

#[test]
fn narrow_trends_wrap_between_measurements_and_keep_the_latest_samples() {
    let mut d = drive();
    d.history = (0..90)
        .map(|i| {
            let mut reading = sample(i, None, i as u64);
            reading.read_bytes = Some((i as u64 + 1) * 7_000_000);
            reading
        })
        .collect();
    for width in 18..=180 {
        let (mut headings, rows) = trends::table(&d, width);
        headings.extend(rows);
        let rendered = text(headings, width);
        assert!(rendered.contains("630 MB"), "{width}\n{rendered}");
        let graph = rendered.lines().find(|line| line.contains('█')).unwrap();
        let bars = graph.chars().filter(|c| ('▁'..='█').contains(c)).count();
        assert_eq!(bars, width.min(90), "{width}\n{rendered}");
    }
}

#[test]
fn ata_temperature_range_and_counts_share_rows_at_desktop_width() {
    let mut d = drive();
    d.reading.reallocated_sectors = Some(1);
    d.reading.attributes = vec![
        Attribute { name: "Reallocated_Sector_Ct".into(), raw: "1".into(), ..attribute(5) },
        Attribute { name: "Temperature_Celsius".into(), raw: "38 (Min/Max 12/52)".into(), ..attribute(194) },
    ];
    let (header, rows) = attributes::table(&d, 133);
    assert!(header.unwrap().to_string().contains("Meaning"));
    assert_eq!(rows.len(), 2);
    assert!(rows[0].to_string().contains("Count unchanged"));
    assert!(rows[1].to_string().contains("38 (Min/Max 12/52)"));
}

#[test]
fn drive_list_keeps_health_visible_before_adding_capacity_and_model() {
    let mut d = drive();
    d.status = Status::Unavailable;
    d.reading.model = Some("Data disk".into());
    d.reading.capacity_bytes = Some(512_000_000_000);
    for width in 19..=128 {
        let row = drive_row(Entry::Device(&d), false, width);
        let text = row.to_string();
        assert_eq!(row.width(), width);
        assert!(text.contains("Unavailable"), "{text}");
        assert_eq!(text.contains("512 GB"), width >= 30);
        if width >= 80 {
            assert!(text.contains("Data disk"));
        }
    }
}
