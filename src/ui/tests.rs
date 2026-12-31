use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::fs;
use std::path::Path;

fn app(home: &Path) -> App {
    let mut app = App::new(Config::parse(home, "").unwrap(), Start::Clean);
    while app.scan.is_some() {
        app.receive();
    }
    app
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let code = match c {
            '\n' => KeyCode::Enter,
            '\x1b' => KeyCode::Esc,
            c => KeyCode::Char(c),
        };
        app.key(code.into());
    }
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    t.backend().to_string()
}

fn finish(app: &mut App) {
    while matches!(app.mode, Mode::Removing(_)) {
        app.receive();
    }
}

fn home() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    for d in ["code/a/target", "code/a/src", ".cache/uv"] {
        fs::create_dir_all(t.path().join(d)).unwrap();
    }
    fs::write(t.path().join("code/a/Cargo.toml"), "x").unwrap();
    fs::write(t.path().join("code/a/src/main.rs"), vec![1; 2 << 20]).unwrap();
    fs::write(t.path().join("code/a/target/out"), vec![1; 4 << 20]).unwrap();
    fs::write(t.path().join(".cache/uv/f"), vec![1; 3 << 20]).unwrap();
    t
}

#[test]
fn deletes_the_marked_and_nothing_else() {
    let t = home();
    let mut app = app(t.path());
    press(&mut app, "ad");
    let text = screen(&mut app, 110, 30);
    assert!(text.contains("~/code/a/target") && text.contains("cannot be undone"), "{text}");
    // Enter opens the dialog in other programs: it must not delete here.
    press(&mut app, "\n");
    assert!(matches!(app.mode, Mode::Confirm { .. }) && t.path().join("code/a/target").exists());
    press(&mut app, "y");
    finish(&mut app);
    assert!(!t.path().join("code/a/target").exists() && !t.path().join(".cache/uv").exists());
    assert!(t.path().join("code/a/src/main.rs").exists());
    assert!(app.errors.is_empty(), "{:?}", app.errors);
    assert!((7 << 20..8 << 20).contains(&app.freed), "{}", app.freed);
    assert_eq!(app.history.len(), 2);
}

#[test]
fn cancelling_deletes_nothing_and_quitting_needs_q() {
    let t = home();
    let mut app = app(t.path());
    press(&mut app, "adn\x1b\x1b\x1b");
    assert!(matches!(app.mode, Mode::Normal) && t.path().join("code/a/target").exists());
    assert!(app.key(KeyCode::Char('q').into()));
}

#[test]
fn a_path_picked_in_the_disk_view_joins_the_marks() {
    let t = home();
    let mut app = app(t.path());
    app.explore.open(t.path().join("code/a"), false);
    while app.explore.progress().is_some() {
        app.receive();
    }
    app.tab = Tab::Disk;
    // Largest first: target, src.
    press(&mut app, "mj ");
    assert_eq!(app.list.marked()[0].kind, Kind::Picked);
    press(&mut app, "dy");
    finish(&mut app);
    assert!(!t.path().join("code/a/src").exists() && t.path().join("code/a/target").exists());
}

/// Clicks the first target that does this.
fn click_on(app: &mut App, is: impl Fn(&Hit) -> bool) {
    screen(app, 126, 36);
    let (area, _) = app.targets.all().into_iter().rev().find(|(_, h)| is(h)).expect("nothing to click");
    let kind = MouseEventKind::Down(MouseButton::Left);
    app.mouse(MouseEvent { kind, column: area.x, row: area.y, modifiers: KeyModifiers::NONE });
}

#[test]
fn the_mouse_alone_marks_cancels_and_deletes() {
    let t = home();
    let mut app = app(t.path());
    let build = app.list.rows(t.path()).iter().position(|r| matches!(r, Row::Item(p) if p.ends_with("target")));
    let build = build.unwrap();
    click_on(&mut app, |h| *h == Hit::Mark(build));
    assert_eq!(app.list.marks.len(), 1);
    assert_eq!(app.list.current_item(t.path()).unwrap().path, t.path().join("code/a/target"));
    click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('d')));
    // The dialog covers the rest: a click beside it does nothing.
    let kind = MouseEventKind::Down(MouseButton::Left);
    app.mouse(MouseEvent { kind, column: 0, row: 35, modifiers: KeyModifiers::NONE });
    assert!(matches!(app.mode, Mode::Confirm { .. }));
    click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('n')));
    assert!(matches!(app.mode, Mode::Normal) && t.path().join("code/a/target").exists());
    click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('d')));
    click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('y')));
    finish(&mut app);
    assert!(!t.path().join("code/a/target").exists() && t.path().join(".cache/uv").exists());
}

fn mouse(app: &mut App, kind: MouseEventKind, x: u16) {
    app.mouse(MouseEvent { kind, column: x, row: 20, modifiers: KeyModifiers::NONE });
    screen(app, 150, 36);
}

#[test]
fn the_border_of_the_pane_is_dragged_and_its_width_kept() {
    let left = MouseButton::Left;
    let (down, drag, up) = (MouseEventKind::Down(left), MouseEventKind::Drag(left), MouseEventKind::Up(left));
    let border = |app: &App| app.targets.all().into_iter().find(|(_, h)| *h == Hit::Grip).unwrap().0.x;
    let t = home();
    let mut app = app(t.path());
    screen(&mut app, 150, 36);
    assert_eq!(border(&app), 100);
    // The second column of the border does as well, and nothing jumps.
    mouse(&mut app, down, 101);
    mouse(&mut app, drag, 91);
    assert_eq!(border(&app), 90);
    // The list keeps its room.
    mouse(&mut app, drag, 3);
    assert_eq!(border(&app), 50);
    mouse(&mut app, drag, 81);
    mouse(&mut app, up, 81);
    mouse(&mut app, MouseEventKind::Moved, 120);
    assert_eq!((border(&app), State::load(t.path()).panes.clean.width), (80, Some(70)));
    assert_eq!(app.state.panes.disk, Default::default());

    // At the edge it hides, and comes back as wide as it was.
    mouse(&mut app, down, 80);
    mouse(&mut app, drag, 145);
    mouse(&mut app, up, 145);
    assert_eq!((border(&app), State::load(t.path()).panes.clean.hidden), (149, true));
    mouse(&mut app, down, 149);
    mouse(&mut app, up, 149);
    assert_eq!(border(&app), 80);
    press(&mut app, "p");
    screen(&mut app, 150, 36);
    assert_eq!(border(&app), 149);
    press(&mut app, "p");
    screen(&mut app, 150, 36);

    // Twice gives the usual width again.
    for kind in [down, up, down, up] {
        mouse(&mut app, kind, 80);
    }
    assert_eq!((border(&app), State::load(t.path()).panes.clean), (100, Default::default()));
}

#[test]
fn a_pane_below_only_hides() {
    let t = home();
    let mut app = app(t.path());
    assert!(screen(&mut app, 90, 36).contains("Hide"));
    press(&mut app, "p");
    let text = screen(&mut app, 90, 36);
    assert!(!text.contains("Hide") && text.contains("Details"));
    // Too low for a pane: the key does nothing that could not be seen.
    screen(&mut app, 90, 15);
    press(&mut app, "p");
    assert!(app.state.panes.clean.hidden);
}

#[test]
fn a_click_while_typing_is_not_typed() {
    let t = home();
    let mut app = app(t.path());
    press(&mut app, "/tar");
    click_on(&mut app, |h| *h == Hit::Key(KeyCode::Char('s')));
    assert_eq!((&*app.list.query, app.list.sort), ("tar", Sort::Oldest));
    assert!(matches!(app.mode, Mode::Normal));
}

#[test]
fn health_is_read_only_even_with_marks_and_can_scroll_to_advice() {
    let t = home();
    let mut app = app(t.path());
    assert!(app.checking.is_none());
    press(&mut app, "a");
    assert!(!app.list.marks.is_empty());
    let marks = app.list.marks.clone();
    app.health = Some(health::Report {
        checked_at: 1,
        devices: vec![health::Drive {
            reading: health::Reading {
                device: "/dev/test".into(),
                model: Some("Example SSD".into()),
                temperature_c: Some(43),
                media_errors: Some(3),
                ..Default::default()
            },
            status: health::Status::Attention,
            advice: vec!["Verify backups and monitor for new errors.".into()],
            history_problem: None,
            previous: None,
            pcie_link: None,
            pcie_max: None,
            history: vec![],
        }],
        problem: None,
        io_stall_percent_60s: Some(0.01),
    });
    press(&mut app, "3");
    app.normal_key(KeyCode::Tab);
    press(&mut app, "du");
    assert!(matches!(app.mode, Mode::Normal));
    assert_eq!(app.list.marks, marks);
    let overview = screen(&mut app, 80, 24);
    assert!(overview.contains("› ALL") && overview.contains("test  Verify backups"), "{overview}");
    press(&mut app, "j");
    let page = screen(&mut app, 80, 24);
    for label in ["Example SSD", "Attention", "43°C", "Verify backups", "Media errors     3", "Check with sudo"] {
        assert!(page.contains(label), "{page}");
    }
    assert!(!page.contains("Delete"));
    press(&mut app, "G");
    screen(&mut app, 40, 8);
    assert!(app.health_scroll > 0);
    press(&mut app, "g");
    assert_eq!(app.health_scroll, 0);
    for (w, h) in [(1, 1), (12, 5), (32, 8)] {
        screen(&mut app, w, h);
    }
    app.normal_key(KeyCode::Tab);
    assert!(app.tab == Tab::Benchmark);
    assert!(app.checking.is_none());
}

#[test]
fn health_compares_capacities_and_shows_only_the_selected_mounts() {
    let t = home();
    let mut app = app(t.path());
    let device = |name: &str, bytes, mount: &str| health::Drive {
        reading: health::Reading {
            device: format!("/dev/{name}"),
            capacity_bytes: bytes,
            filesystems: vec![health::Filesystem {
                mount: mount.into(),
                total_bytes: 100_000_000_000,
                used_bytes: 75_000_000_000,
                available_bytes: 23_000_000_000,
            }],
            ..Default::default()
        },
        status: health::Status::Unavailable,
        advice: vec![],
        history_problem: None,
        previous: None,
        pcie_link: None,
        pcie_max: None,
        history: vec![],
    };
    app.health = Some(health::Report {
        checked_at: 1,
        devices: vec![
            device("nvme0", Some(2_048_408_248_320), "/work"),
            device("nvme1", Some(512_110_190_592), "/backup"),
            device("sda", None, "/external"),
        ],
        problem: None,
        io_stall_percent_60s: None,
    });
    press(&mut app, "4");
    let overview = screen(&mut app, 88, 24);
    for label in ["› ALL", "3 unavailable", "Total capacity is unavailable", "/work", "/backup", "/external"] {
        assert!(overview.contains(label), "{overview}");
    }
    assert!(!overview.contains("2.56 TB"));
    app.health.as_mut().unwrap().devices[2].reading.capacity_bytes = Some(512_110_190_592);
    let overview = screen(&mut app, 88, 24);
    assert!(overview.contains("3.07 TB"), "{overview}");
    press(&mut app, "j");
    for width in [40, 60, 80, 120] {
        let page = screen(&mut app, width, 24);
        for label in ["2.05 TB", "1.86 TiB", "512 GB", "/work", "75%", "23.0 GB", "100 GB", "2.00 GB"] {
            assert!(page.contains(label), "{page}");
        }
        assert!(!page.contains("/backup") && !page.contains("free of"), "{page}");
    }
    press(&mut app, "j");
    let page = screen(&mut app, 80, 24);
    assert!(page.contains("/backup") && !page.contains("/work"));
    click_on(&mut app, |hit| *hit == Hit::Drive(3));
    assert!(screen(&mut app, 80, 24).contains("/external"));
    press(&mut app, "j");
    assert_eq!(app.drive_row, 3);
    press(&mut app, "k");
    assert_eq!(app.drive_row, 2);
    press(&mut app, "a");
    assert_eq!(app.drive_row, 0);
    press(&mut app, "j");
    click_on(&mut app, |hit| *hit == Hit::Drive(0));
    assert_eq!(app.drive_row, 0);
}

#[test]
fn all_prioritizes_warnings_and_follows_selection_across_refreshes() {
    let t = home();
    let mut app = app(t.path());
    let device = |name: &str, status| health::Drive {
        reading: health::Reading { device: name.into(), ..Default::default() },
        status,
        advice: vec![],
        history_problem: None,
        previous: None,
        pcie_link: None,
        pcie_max: None,
        history: vec![],
    };
    let refresh = |app: &mut App, devices| {
        let (tx, rx) = channel();
        app.checking = Some(rx);
        tx.send(health::Report { checked_at: 1, devices, problem: None, io_stall_percent_60s: None }).unwrap();
        app.receive();
    };
    use health::Status::*;
    refresh(&mut app, vec![device("one", Passed), device("two", Unavailable)]);
    press(&mut app, "4");
    let summary = |app: &mut App| screen(app, 80, 24).lines().find(|s| s.contains("› ALL")).unwrap().to_owned();
    assert!(summary(&mut app).contains("Partial"));
    refresh(&mut app, vec![device("one", Attention), device("two", Critical)]);
    assert!(summary(&mut app).contains("Critical"));
    press(&mut app, "j");
    refresh(&mut app, vec![device("two", Passed), device("one", Passed)]);
    assert_eq!(app.drive_row, 2);
    refresh(&mut app, vec![device("two", Passed)]);
    assert!(summary(&mut app).contains("Passed"));
}

#[test]
fn benchmark_setup_never_scans_or_writes_and_folder_input_is_modal() {
    let t = tempfile::tempdir().unwrap();
    let mut app = App::new(Config::parse(t.path(), "").unwrap(), Start::Benchmark(t.path().into()));
    assert!(app.tab == Tab::Benchmark && app.scan.is_none());
    assert!(screen(&mut app, 88, 24).contains("80 MiB of test writes"));
    press(&mut app, "p");
    assert!(screen(&mut app, 88, 24).contains("6240 MiB of test writes"));
    press(&mut app, "p+[u");
    let text = screen(&mut app, 88, 24);
    assert!(text.contains("4096 MiB file") && text.contains("2 passes") && text.contains("IOPS"), "{text}");
    press(&mut app, "uh");
    let text = screen(&mut app, 88, 24);
    assert!(text.contains("Latency") && text.contains("No benchmarks saved yet."));
    press(&mut app, "f1qsd5");
    assert!(app.tab == Tab::Benchmark && app.bench.modal());
    press(&mut app, "\x1b");
    assert!(!app.bench.modal() && !app.bench.running());
    for (w, h) in [(1, 1), (15, 3), (40, 12), (70, 20)] {
        screen(&mut app, w, h);
    }
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
    app.normal_key(KeyCode::Tab);
    assert!(app.tab == Tab::Clean && app.scan.is_some());
    while app.scan.is_some() {
        app.receive();
    }
}

#[test]
fn every_screen_draws_at_any_size() {
    let t = home();
    let mut app = app(t.path());
    app.explore.open(t.path().into(), false);
    while app.explore.progress().is_some() {
        app.receive();
    }
    for (w, h) in [(200, 60), (120, 30), (80, 24), (40, 10), (12, 4), (1, 1)] {
        for keys in ["1", "2", "2+", "2m", "2m", "3", "1?", "1ad", "1/zz\n", "\x1b", "1p", "2p", "2m", "2m"] {
            press(&mut app, keys);
            screen(&mut app, w, h);
            app.mode = Mode::Normal;
        }
    }
}

#[test]
fn no_takes_back_the_mark_that_d_made() {
    let t = home();
    let mut app = app(t.path());
    press(&mut app, "jdn");
    assert!(app.list.marks.is_empty());
    press(&mut app, " dn");
    assert_eq!(app.list.marks.len(), 1, "a mark of the user stays");
}

fn on_the_map(path: &Path) -> App {
    let mut app = app(path);
    app.explore.open(path.into(), false);
    while app.explore.progress().is_some() {
        app.receive();
    }
    app.tab = Tab::Disk;
    screen(&mut app, 120, 40);
    app
}

#[test]
fn the_map_is_walked_by_arrows_and_folders() {
    let t = home();
    let mut app = on_the_map(t.path());
    assert_eq!(app.explore.current_rel(), Some("code".into()));
    press(&mut app, "j");
    assert_eq!(app.explore.current_rel(), Some(".cache".into()));
    press(&mut app, "k\n");
    assert_eq!((app.explore.folder(), app.explore.current_rel()), (t.path().join("code"), Some("a".into())));
    app.key(KeyCode::Backspace.into());
    assert_eq!((app.explore.folder(), app.explore.current_rel()), (t.path().into(), Some("code".into())));
    // The colours change, and the selection stays in both orders.
    press(&mut app, "js");
    assert_eq!(app.explore.current_rel(), Some(".cache".into()));
}

#[test]
fn a_click_reaches_what_is_deep_inside_and_a_right_click_marks_it() {
    let t = home();
    let mut app = on_the_map(t.path());
    let target = PathBuf::from("code/a/target");
    click_on(&mut app, |h| *h == Hit::Tile(target.clone()));
    assert_eq!(app.explore.current_path(), Some(t.path().join(&target)));
    let hit = app.targets.all().into_iter().rfind(|(_, h)| *h == Hit::Tile(target.clone())).unwrap().0;
    let kind = MouseEventKind::Down(MouseButton::Right);
    app.mouse(MouseEvent { kind, column: hit.x, row: hit.y, modifiers: KeyModifiers::NONE });
    assert!(app.list.marks.contains(&t.path().join(&target)));
    press(&mut app, "dy");
    finish(&mut app);
    assert!(!t.path().join(&target).exists() && t.path().join("code/a/src/main.rs").exists());
    screen(&mut app, 120, 40);
    assert_eq!(app.explore.current_rel(), Some("code".into()));
}

#[test]
fn a_low_screen_scrolls_the_map_and_a_click_does_not_move_it() {
    let t = home();
    let mut app = on_the_map(t.path());
    screen(&mut app, 60, 14);
    let below = |app: &App| app.tiles.iter().map(|t| t.area.bottom()).max().unwrap() > 14;
    assert!(below(&app));
    app.wheel(9);
    let before = screen(&mut app, 60, 14);
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 10,
        row: 8,
        modifiers: KeyModifiers::NONE,
    });
    let first_words = |s: &str| s.lines().map(|l| l.split_whitespace().last().map(str::to_owned)).nth(5);
    assert_eq!(first_words(&before), first_words(&screen(&mut app, 60, 14)));
    assert!(app.explore.current_rel().is_some_and(|p| p.iter().count() > 1));
}

#[test]
fn tabs_stay_separate_and_clickable_at_compact_widths() {
    let t = home();
    let mut app = app(t.path());
    for width in [22, 27, 32, 36, 40, 41, 72, 120] {
        let mut terminal = Terminal::new(TestBackend::new(width, 20)).unwrap();
        let frame = terminal.draw(|f| app.draw(f)).unwrap();
        let row: String = (0..width).map(|x| frame.buffer[(x, 0)].symbol()).collect();
        let row = row.replace('▎', " ");
        let names = match width {
            36.. => ["Clean", "Disk", "History", "Health", "Benchmark"],
            27.. => ["Clean", "Disk", "Log", "Health", "Test"],
            _ => ["1", "2", "3", "4", "5"],
        };
        assert_eq!(row.split_whitespace().take(5).collect::<Vec<_>>(), names, "{row}");
        for (name, key) in names.into_iter().zip('1'..='5') {
            let x = row.find(name).unwrap() as u16;
            assert_eq!(app.targets.at((x, 0).into()).unwrap().1, Hit::Key(KeyCode::Char(key)));
        }
    }
}

#[test]
fn pastes_only_edit_a_focused_field_and_never_trigger_shortcuts() {
    let t = home();
    let mut app = app(t.path());
    app.input(Event::Paste("5f".into()));
    assert!(app.tab == Tab::Clean);
    press(&mut app, "/ab");
    app.key(KeyCode::Left.into());
    app.input(Event::Paste("한\n글".into()));
    assert_eq!(app.list.query, "a한글b");
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(app.list.query.is_empty());
    press(&mut app, "\n5f");
    let original = app.bench.target.clone();
    app.input(Event::Paste("bad\ny".into()));
    assert!(screen(&mut app, 80, 18).contains("control characters"));
    app.input(Event::Paste(t.path().display().to_string()));
    press(&mut app, "X");
    app.key(KeyCode::Left.into());
    app.key(KeyCode::Delete.into());
    assert_eq!(app.bench.target, original);
    press(&mut app, "\n");
    assert_eq!(app.bench.target, t.path().canonicalize().unwrap());
    assert!(!app.bench.running());
}
