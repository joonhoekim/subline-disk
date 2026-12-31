use super::*;
impl App {
    pub(super) fn draw_clean(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let home = &self.config.home;
        let (area, side) = self.split(f, area);
        let rows = self.list.rows(home);
        let (_, at) = self.list.cursor(&rows);
        let width = area.width as usize;

        self.draw_filters(f, row(area, 0));
        let area = Rect { y: area.y + 2.min(area.height), height: area.height.saturating_sub(2), ..area };
        if rows.is_empty() {
            let text = if self.scan.is_some() {
                "Looking…"
            } else if self.list.query.is_empty() && self.list.min_age == 0 {
                "Nothing to clean. The Disk tab shows what fills the disk."
            } else {
                "Nothing matches. Esc clears the filter."
            };
            put(f, area, format!("  {text}").fg(p.muted));
        }

        let first = self.view.first(Path::new(""), rows.len(), at, area.height);
        let on_screen = || rows.iter().enumerate().skip(first).take(area.height as usize);
        let biggest = self.list.items.iter().filter_map(|i| i.size).max().unwrap_or(0);
        // The column takes room only when there is something to say.
        let growth = self.list.items.iter().any(|i| grown(i).is_some());
        // Notes line up right of the longest path, unless that leaves no room for them.
        let items: Vec<&Item> =
            on_screen().filter_map(|(_, r)| if let Row::Item(p) = r { self.list.get(p) } else { None }).collect();
        let room = |i: &Item| width.saturating_sub(5 + widths(&self.item_end(i, biggest, growth, width)));
        let room = items.iter().map(|i| room(i)).min().unwrap_or(0);
        let paths: Vec<String> = items.iter().map(|i| short(home, &i.path)).collect();
        let longest = paths.iter().map(|p| p.width()).max().unwrap_or(0);
        let mut paths = fit_paths(&paths, room).into_iter();
        let range = self.list.anchor.as_ref().and_then(|a| rows.iter().position(|r| r == a));
        let range = range.map(|a| a.min(at)..=a.max(at));

        for (n, what) in on_screen() {
            let place = row(area, (n - first) as u16);
            let mut color = if matches!(what, Row::Group(_)) { p.side } else { p.base };
            if n == at || range.as_ref().is_some_and(|r| r.contains(&n)) {
                color = p.selected;
            }
            fill(f, place, color);
            self.targets.add(place, Hit::Row(n));
            let line = match what {
                Row::Group(k) => self.group_line(*k, width),
                Row::Small(k) => {
                    let small = self.list.group(home, *k).1;
                    let text = format!("     {} below 1M", small.len()).fg(p.muted);
                    ends(vec![text], vec![format!("{} ", right(&human(List::total(&small)), SIZE)).fg(p.muted)], width)
                }
                Row::Item(path) => {
                    let Some(i) = self.list.get(path) else { continue };
                    self.targets.add(Rect { width: 5.min(place.width), ..place }, Hit::Mark(n));
                    let end = self.item_end(i, biggest, growth, width);
                    self.item_line(i, paths.next().unwrap_or_default(), longest, end, width, n == at)
                }
            };
            put(f, place, line);
        }
        scrollbar(f, area, rows.len(), first);

        if let Some(side) = side {
            let lines = match rows.get(at) {
                Some(Row::Item(path)) => self.list.get(path).map(|i| self.details(i, side)),
                Some(Row::Group(k) | Row::Small(k)) => Some(self.group_details(*k, side)),
                None => None,
            };
            f.render_widget(Paragraph::new(lines.unwrap_or_default()), side);
        }
    }

    /// What decides which rows show and in which order.
    fn draw_filters(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let key = KeyCode::Char;
        let mut buttons = Buttons { room: area, targets: &self.targets };
        let look = |on: bool| if on { Look::On } else { Look::Plain };
        let typing = matches!(self.mode, Mode::Search);
        if typing {
            let width = (self.list.query.width() + 6).max(16).min(area.width as usize) as u16;
            let field = Rect { width, ..area };
            fill(f, field, p.selected);
            put(f, field, controls::keycap(" / "));
            let prefix = width.min(4);
            self.list.query.draw(f, Rect { x: field.x + prefix, width: width - prefix, ..field }, true, p.text);
            buttons.room.x += width;
            buttons.room.width -= width;
        } else if !self.list.query.is_empty() {
            let text = fit(&self.list.query, (area.width as usize).saturating_sub(8), true);
            buttons.add(f, "/", &text, Look::On, key('/'));
        } else {
            buttons.add(f, "/", "Find", Look::Plain, key('/'));
        }
        let sort = match self.list.sort {
            Sort::Size => "Largest first",
            Sort::Oldest => "Oldest first",
            Sort::Grown => "Most grown first",
            Sort::Name => "By name",
        };
        buttons.add(f, "s", sort, look(self.list.sort != Sort::Size), key('s'));
        let age = match self.list.min_age {
            0 => "Any age".into(),
            days => format!("Older than {days}d"),
        };
        buttons.add(f, "o", &age, look(self.list.min_age > 0), key('o'));
        buttons.add(f, "r", "Rescan", Look::Plain, key('r'));
        // Names of the columns, when there is room left.
        let names = format!("{}{} ", right("changed", AGE + 1), right("size", SIZE));
        if names.len() <= buttons.room.width as usize {
            put(f, buttons.room, Line::from(names.fg(p.muted)).right_aligned());
        }
    }

    fn group_line(&self, kind: Kind, width: usize) -> Line<'static> {
        let p = theme::get();
        let (shown, small) = self.list.group(&self.config.home, kind);
        let all: Vec<&Item> = shown.iter().chain(&small).copied().collect();
        let marked: Vec<&Item> = all.iter().filter(|i| self.list.marks.contains(&i.path)).copied().collect();
        let arrow = if self.list.is_folded(kind) { "▸" } else { "▾" };
        let mut line = vec![
            format!(" {arrow} ").fg(p.muted),
            kind.label().fg(p.text).bold(),
            format!("  {}", all.len()).fg(p.muted),
        ];
        if !marked.is_empty() {
            line.push(format!("   {} marked · {}", marked.len(), human(List::total(&marked))).fg(p.mint));
        }
        ends(line, vec![format!("{} ", right(&human(List::total(&all)), SIZE)).fg(p.text).bold()], width)
    }

    pub(super) fn mark(&self, i: &Item, marked: bool) -> Span<'static> {
        let p = theme::get();
        match (i.in_use, marked) {
            (true, _) => "  –  ".fg(p.muted),
            (_, true) => " [✓] ".fg(if i.safe { p.mint } else { p.gold }).bold(),
            _ => " [ ] ".fg(p.muted),
        }
    }

    /// The columns at the right of a row.
    fn item_end(&self, i: &Item, biggest: u64, growth: bool, width: usize) -> Vec<Span<'static>> {
        let p = theme::get();
        let state = state(i);
        let mut end = vec![
            if i.warnings.is_empty() { "   ".into() } else { " ! ".fg(p.red).bold() },
            " ".repeat(6usize.saturating_sub(state.width())).into(),
            state,
        ];
        if growth && width >= 74 {
            let g = grown(i).unwrap_or_default();
            end.extend([" ".repeat(8usize.saturating_sub(g.width())).into(), g]);
        }
        end.push(right(&age_of(i.changed), AGE).fg(p.muted));
        if width >= 90 {
            end.push(format!("  {}", left(&bar(i.size.unwrap_or(0), biggest, BAR), BAR)).fg(p.blue));
        }
        end.push(right(&size_of(i), SIZE).fg(if i.in_use { p.muted } else { p.text }).bold());
        end.push(" ".into());
        end
    }

    fn item_line(
        &self,
        i: &Item,
        path: String,
        longest: usize,
        end: Vec<Span<'static>>,
        width: usize,
        on: bool,
    ) -> Line<'static> {
        let p = theme::get();
        let mut line = vec![self.mark(i, self.list.marks.contains(&i.path))];
        let room = width.saturating_sub(5 + widths(&end));
        let used = path.width();
        if i.in_use {
            line.push(path.fg(p.muted));
        } else {
            line.extend(path_spans(path, i.kind == Kind::Build));
        }
        if on {
            line[2..].iter_mut().take(1).for_each(|s| s.style = s.style.fg(p.mint).bold());
        }
        // The note fills what the path leaves, if that is enough to read it.
        let start = longest.min(room * 3 / 5).max(used) + 2;
        if room >= start + 10 {
            let note = i.note.split(';').next().unwrap_or_default();
            line.push(" ".repeat(start - used).into());
            line.push(fit(note, room - start, false).fg(p.muted));
        }
        ends(line, end, width)
    }

    /// The name of a path in full, broken into lines, and what is above it.
    pub(super) fn title(&self, path: &Path, width: usize) -> Vec<Line<'static>> {
        let p = theme::get();
        let shown = short(&self.config.home, path);
        let (above, name) = shown.rsplit_once('/').map_or(("", shown.as_str()), |(a, n)| (a, n));
        let mut v: Vec<_> = broken(name, width).into_iter().map(|l| Line::from(l.fg(p.mint).bold())).collect();
        if !above.is_empty() {
            v.extend(broken(&format!("in {above}"), width).into_iter().map(|l| Line::from(l.fg(p.muted))));
        }
        v
    }

    pub fn details(&self, i: &Item, area: Rect) -> Vec<Line<'static>> {
        let p = theme::get();
        let (width, tall) = (area.width as usize, area.height > 10);
        let mut v = self.title(&i.path, width);
        if tall {
            v.push(Line::default());
        }
        v.push(match (i.in_use, i.safe) {
            (true, _) => Line::from("● In use by a running process, so it stays").fg(p.muted),
            (_, true) => Line::from("● Safe to delete").fg(p.mint),
            _ => Line::from("● Look before deleting").fg(p.gold),
        });
        for w in &i.warnings {
            v.extend(broken(&format!("! {w}"), width).into_iter().map(|l| Line::from(l.fg(p.red))));
        }
        if tall {
            v.push(Line::default());
        }
        if !i.note.is_empty() {
            v.extend(fact_text("What", &i.note, width));
        }
        let within = if i.files > 0 { format!(" in {}", files(i.files)) } else { String::new() };
        v.push(fact("Size", vec![size_of(i).bold(), within.fg(p.muted)]));
        if i.changed > 0 {
            v.push(fact("Changed", vec![ago(i.changed).into()]));
        }
        if let Some(g) = grown(i) {
            v.push(fact("Growth", vec![g, " since the last scan".fg(p.muted)]));
        }
        if !i.restore.is_empty() {
            v.extend(fact_text("Restore", &i.restore, width));
        }
        if let Action::Run { command, root } = &i.action {
            v.extend(fact_text("Runs", &format!("{}{}", if *root { "sudo " } else { "" }, command.join(" ")), width));
        } else if i.root {
            v.push(fact("Owner", vec!["root; deleted through sudo".into()]));
        }
        if tall && !i.top.is_empty() {
            v.extend(contents(&i.top, width));
        }
        v
    }

    fn group_details(&self, kind: Kind, area: Rect) -> Vec<Line<'static>> {
        let p = theme::get();
        let (shown, small) = self.list.group(&self.config.home, kind);
        let all: Vec<&Item> = shown.into_iter().chain(small).collect();
        let mut v = vec![Line::from(kind.label().fg(p.mint).bold())];
        v.extend(wrapped(about(kind), area.width as usize).into_iter().map(|l| Line::from(l.fg(p.muted))));
        v.push(Line::default());
        type Test = fn(&Item) -> bool;
        let parts: [(&str, Color, Test); 3] = [
            ("Safe", p.mint, |i| i.safe && !i.in_use),
            ("Review", p.gold, |i| !i.safe && !i.in_use),
            ("In use", p.muted, |i| i.in_use),
        ];
        for (name, color, is) in parts {
            let some: Vec<&Item> = all.iter().filter(|i| is(i)).copied().collect();
            if !some.is_empty() {
                let size = right(&human(List::total(&some)), 6).fg(color).bold();
                v.push(fact(name, vec![size, format!("   {}", some.len()).fg(p.muted)]));
            }
        }
        v
    }
}
