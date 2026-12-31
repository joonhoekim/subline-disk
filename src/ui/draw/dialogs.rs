use super::*;
impl App {
    pub(super) fn draw_confirm(&mut self, f: &mut Frame) {
        let p = theme::get();
        let home = &self.config.home;
        let marked = self.list.marked();
        let (mut review, mut safe): (Vec<_>, Vec<_>) = marked.iter().copied().partition(|i| !i.safe);
        let by_size = |i: &&Item| std::cmp::Reverse(i.size);
        review.sort_by_key(by_size);
        safe.sort_by_key(by_size);
        let (count, total) = self.marked_size();
        let wide = 100.min(f.area().width);
        let width = (wide as usize).saturating_sub(6);
        let line = |i: &Item| {
            let path = match &i.action {
                Action::Run { command, .. } => vec![command.join(" ").into()],
                Action::Delete => {
                    path_spans(fit_path(&short(home, &i.path), width.saturating_sub(SIZE + 3)), i.kind == Kind::Build)
                }
            };
            let mut line = vec!["  ".into()];
            line.extend(path);
            ends(line, vec![right(&size_of(i), SIZE).into()], width)
        };
        let mut lines = vec![];
        // What needs a look comes first.
        for (items, title, color) in [(&review, "Look at these first", p.gold), (&safe, "Safe", p.mint)] {
            if items.is_empty() {
                continue;
            }
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            let size = items.iter().filter_map(|i| i.size).sum();
            lines.push(ends(
                vec![title.fg(color).bold(), format!("  {}", items.len()).fg(p.muted)],
                vec![human(size).fg(color).bold()],
                width,
            ));
            for i in items {
                lines.push(line(i));
                let warn = |w: &String| Line::from(format!("  ! {}", fit(w, width.saturating_sub(4), false)).fg(p.red));
                lines.extend(i.warnings.iter().map(warn));
            }
        }
        let sudo = marked.iter().any(|i| i.root);
        let height = (lines.len() + 7).min(f.area().height as usize) as u16;
        let area = dialog(f, &self.targets, wide, height, p.red);
        put(
            f,
            row(area, 0),
            format!("Delete {count} {}, {}?", if count == 1 { "item" } else { "items" }, human(total)).bold(),
        );
        let note =
            if sudo { "This cannot be undone. Some are deleted through sudo." } else { "This cannot be undone." };
        put(f, row(area, 1), note.fg(p.muted));
        let list = Rect { y: area.y + 3.min(area.height), height: area.height.saturating_sub(5), ..area };
        let len = lines.len();
        let Mode::Confirm { scroll } = &mut self.mode else { return };
        *scroll = (*scroll).min(len.saturating_sub(list.height as usize));
        let scroll = *scroll;
        f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), list);
        scrollbar(f, Rect { width: list.width + 2, ..list }.intersection(f.area()), len, scroll);
        if area.height > 2 {
            let mut buttons = Buttons { room: row(area, area.height - 1), targets: &self.targets };
            buttons.add_right(f, "y", &format!("Delete {}", human(total)), Look::Danger, KeyCode::Char('y'));
            buttons.add(f, "n", "Cancel", Look::Plain, KeyCode::Char('n'));
        }
    }

    pub(super) fn draw_removing(&self, f: &mut Frame) {
        let p = theme::get();
        let Mode::Removing(r) = &self.mode else { return };
        let area = dialog(f, &self.targets, 80, 9, p.mint);
        let width = area.width as usize;
        let head = vec!["Deleting".bold(), format!("  {} of {}", r.at, r.count).fg(p.muted)];
        let size = vec![human(r.done).fg(p.mint).bold(), format!(" of {}", human(r.total)).fg(p.muted)];
        put(f, row(area, 0), ends(head, size, width));
        put(f, row(area, 2), Line::from(gauge(r.done, r.total, width, p.mint).to_vec()));
        put(f, row(area, 3), fit_path(&short(&self.config.home, &r.path), width).fg(p.muted));
        if r.cancel.load(Relaxed) {
            put(f, row(area, 6), "Stopping…".fg(p.muted));
        } else {
            let mut buttons = Buttons { room: row(area, 6), targets: &self.targets };
            buttons.add(f, "Esc", "Stop", Look::Plain, KeyCode::Esc);
        }
    }

    pub(super) fn draw_help(&self, f: &mut Frame) {
        let p = theme::get();
        let groups: [(&str, Keys); 4] = [
            (
                "Move",
                &[
                    ("↑ ↓  j k", "one row"),
                    ("g G", "first and last row"),
                    ("[ ]", "previous and next group"),
                    ("→ ←", "look inside, go back; fold a group"),
                    ("1–5  Tab", "Clean, Disk, History, Health, Benchmark"),
                    ("↑ ↓  PgUp/Dn", "Health: choose a drive, scroll details, a for ALL"),
                    ("s t i", "Health: jump to summary, trends or attributes"),
                    ("[ ]  Space", "Health: previous/next section, fold or expand"),
                    ("← →", "Health: scroll one line up or down"),
                    ("n", "NixOS only, load a missing tool for this session"),
                    ("f p u h", "Benchmark folder, profile, unit and history"),
                    ("- +  [ ]", "Benchmark file size and number of passes"),
                    ("Enter ⌫", "into a folder on the map, and out"),
                ],
            ),
            (
                "Mark and delete",
                &[
                    ("space", "mark a row, or all that is safe in a group"),
                    ("v", "begin a range; space marks it"),
                    ("a", "mark all shown that is safe"),
                    ("u", "unmark all"),
                    ("d", "delete the marked, after one question"),
                ],
            ),
            (
                "Show",
                &[
                    ("/", "find by path or note"),
                    ("m", "the Disk tab as a map or as a list"),
                    ("+ -", "a larger map, that scrolls, with more names; a smaller one"),
                    ("p", "hide or show the details; drag their border"),
                    ("s", "change the order, or the colours of the map"),
                    ("o", "only what is untouched for 7, 30 or 90 days"),
                    ("z", "also what is below 1M"),
                    ("r", "measure again"),
                    ("~", "home, in the Disk tab"),
                    ("S", "check SMART with sudo in Health, unlock folders elsewhere"),
                ],
            ),
            (
                "Signs",
                &[
                    ("!", "look first, such as at unpushed git work"),
                    ("+1.2G", "grown since the scan of an earlier day"),
                ],
            ),
        ];
        let column = |groups: &[(&str, Keys)], gap: bool| {
            let mut lines = vec![];
            for (n, (title, keys)) in groups.iter().enumerate() {
                if gap && n > 0 {
                    lines.push(Line::default());
                }
                lines.push(Line::from((*title).to_owned().fg(p.mint).bold()));
                let key = |(k, what): &(&str, &'static str)| {
                    let cap = controls::keycap(k);
                    let gap = " ".repeat(14usize.saturating_sub(cap.width()));
                    Line::from(vec![cap, gap.into(), Span::from(*what)])
                };
                lines.extend(keys.iter().map(key));
            }
            lines
        };
        let hint = "Everything can be clicked. A double click opens, a right click marks.";
        let all = f.area();
        let one = column(&groups, true);
        // A low screen gets two columns, or no empty rows when it is narrow too.
        let columns = match all.height as usize >= one.len() + 4 {
            true => vec![one],
            false if all.width >= 124 => vec![column(&groups[..2], true), column(&groups[2..], true)],
            false => vec![column(&groups, false)],
        };
        let high = columns.iter().map(Vec::len).max().unwrap_or(0) as u16;
        let width = if columns.len() == 2 { 124 } else { 76 };
        let area = dialog(f, &self.targets, width, high + 4, p.mint);
        let parts = Layout::horizontal(vec![Constraint::Fill(1); columns.len()]).split(area);
        for (lines, part) in columns.into_iter().zip(parts.iter()) {
            f.render_widget(Paragraph::new(lines), *part);
        }
        if area.height > high {
            put(f, row(area, area.height - 1), hint.fg(p.muted));
        }
        // A click anywhere closes it, as any key does.
        self.targets.add(f.area(), Hit::Key(KeyCode::Esc));
    }
}
