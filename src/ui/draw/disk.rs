use super::*;
impl App {
    pub(super) fn draw_disk(&mut self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        if let Some((files, bytes)) = self.explore.progress() {
            let area = inset(area, 2, 1);
            let base = short(&self.config.home, &self.explore.base);
            put(f, row(area, 0), Line::from(vec!["Measuring ".into(), base.bold()]));
            put(f, row(area, 1), format!("{files} files · {}", human(bytes)).fg(p.mint));
            let mut buttons = Buttons { room: row(area, 3), targets: &self.targets };
            buttons.add(f, "Esc", "Stop", Look::Plain, KeyCode::Esc);
            return;
        }
        let Some(here) = self.explore.here() else {
            let area = inset(area, 2, 1);
            put(f, area, "Not measured.".fg(p.muted));
            let mut buttons = Buttons { room: row(area, 2), targets: &self.targets };
            buttons.add(f, "r", "Measure", Look::Plain, KeyCode::Char('r'));
            return;
        };
        if !self.explore.as_list {
            return self.draw_map(f, area);
        }
        let folder = self.explore.folder();
        let (area, side) = self.split(f, area);
        let width = area.width as usize;
        self.draw_crumbs(f, row(area, 0), &folder);
        let area = Rect { y: area.y + 2.min(area.height), height: area.height.saturating_sub(2), ..area };

        let children = self.explore.children();
        let at = self.explore.cursor();
        let first = self.disk_view.first(&folder, children.len(), at, area.height);
        let biggest = children.iter().map(|n| n.size).max().unwrap_or(0);
        if children.is_empty() {
            put(f, area, "  Empty.".fg(p.muted));
        }
        for (n, node) in children.iter().enumerate().skip(first).take(area.height as usize) {
            let place = row(area, (n - first) as u16);
            fill(f, place, if n == at { p.selected } else { p.base });
            self.targets.add(place, Hit::Row(n));
            if node.is != Is::Small {
                self.targets.add(Rect { width: 5.min(place.width), ..place }, Hit::Mark(n));
            }
            put(f, place, self.node_line(node, &folder.join(&node.name), here.size, biggest, width, n == at));
        }
        scrollbar(f, area, children.len(), first);

        let (Some(side), Some(node)) = (side, children.get(at)) else { return };
        let path = folder.join(&node.name);
        let lines = match self.list.get(&path) {
            Some(i) if node.is != Is::Small => self.details(i, side),
            _ => self.node_details(node, &path, side),
        };
        f.render_widget(Paragraph::new(lines), side);
    }

    /// The path of the folder on screen, each part of which can be clicked.
    pub fn draw_crumbs(&self, f: &mut Frame, area: Rect, folder: &Path) {
        let p = theme::get();
        let mut buttons = Buttons { room: area, targets: &self.targets };
        let (list, by_age) = (self.explore.as_list, self.explore.by_age);
        let sort = match (list, by_age) {
            (true, true) => "Oldest first",
            (true, false) => "Largest first",
            (false, true) => "Colour: age",
            (false, false) => "Colour: deletable",
        };
        let look = if self.explore.by_age { Look::On } else { Look::Plain };
        if area.width >= 60 {
            buttons.add_right(f, "r", "Rescan", Look::Plain, KeyCode::Char('r'));
            buttons.add_right(f, "s", sort, look, KeyCode::Char('s'));
        }
        if area.width >= 80 && !list {
            let look = if self.explore.zoom > 0 { Look::On } else { Look::Plain };
            buttons.add_right(f, "+", "Larger", look, KeyCode::Char('+'));
            if self.explore.zoom > 0 {
                buttons.add_right(f, "-", "Smaller", Look::Plain, KeyCode::Char('-'));
            }
        }
        if area.width >= 30 {
            buttons.add_right(f, "m", if list { "Map" } else { "List" }, Look::Plain, KeyCode::Char('m'));
        }
        let room = Rect { x: buttons.room.x + 1, width: buttons.room.width.saturating_sub(1), ..area };
        let mut parts: Vec<(String, PathBuf)> = vec![];
        let mut path = PathBuf::new();
        for c in folder.components() {
            path.push(c);
            parts.push((c.as_os_str().to_string_lossy().into_owned(), path.clone()));
        }
        // The last names matter most.
        let wide = |parts: &[(String, PathBuf)]| parts.iter().map(|(n, _)| n.width() + 3).sum::<usize>();
        let mut from = 0;
        while from + 1 < parts.len() && wide(&parts[from..]) > room.width as usize {
            from += 1;
        }
        let mut x = room.x;
        for (n, (name, path)) in parts.iter().enumerate().skip(from) {
            let last = n + 1 == parts.len();
            let name = fit(name, (room.right() - x) as usize, false);
            let place = Rect { x, width: name.width() as u16, ..room };
            put(f, place, if last { name.fg(p.mint).bold() } else { name.fg(p.text) });
            self.targets.add(place, Hit::Folder(path.clone()));
            x += place.width;
            if !last {
                let place = Rect { x, width: 3.min(room.right() - x), ..room };
                put(f, place, " › ".fg(p.muted));
                x += place.width;
            }
        }
    }

    fn node_line(&self, node: &Node, path: &Path, whole: u64, biggest: u64, width: usize, on: bool) -> Line<'static> {
        let p = theme::get();
        let known = (node.is != Is::Small).then(|| self.list.get(path)).flatten();
        let marked = node.is != Is::Small && path.ancestors().any(|a| self.list.marks.contains(a));
        let mut end = vec![right(&age_of(node.changed), AGE).fg(p.muted)];
        if width >= 64 {
            end.push(format!("  {}", left(&bar(node.size, biggest, BAR), BAR)).fg(p.blue));
            end.push(format!("{:>4}%", node.size * 100 / whole.max(1)).fg(p.muted));
        }
        end.push(format!("{} ", right(&human(node.size), SIZE)).bold());

        let mark = match known {
            _ if node.is == Is::Small => "     ".into(),
            Some(i) => self.mark(i, marked),
            None if marked => " [✓] ".fg(p.gold).bold(),
            None => " [ ] ".fg(p.muted),
        };
        let mut notes = vec![];
        let (name, color) = match node.is {
            Is::Dir => (format!("{}/", node.name), p.text),
            Is::File => (node.name.clone(), p.text),
            Is::Link => (node.name.clone(), p.muted),
            Is::Small => (scan::small(node.files), p.muted),
            Is::Mount | Is::Denied => (format!("{}/", node.name), p.muted),
        };
        match node.is {
            Is::Link => notes.push("  link".fg(p.muted)),
            Is::Mount => notes.push("  another filesystem".fg(p.muted)),
            Is::Denied => notes.push("  not readable".fg(p.red)),
            _ => {}
        }
        if let Some(i) = known {
            notes.extend(["  ".into(), state(i)]);
        } else if node.is == Is::Dir {
            let is = |i: &&Item| i.deletes() && i.safe && !i.in_use && i.path.starts_with(path);
            let inside: Vec<&Item> = self.list.items.iter().filter(is).collect();
            let size = List::total(&inside);
            if size >= 1 << 20 {
                notes.push(format!("  {} safe inside", human(size)).fg(p.mint));
            }
        }
        let room = width.saturating_sub(5 + widths(&end));
        if widths(&notes) + name.width().min(12) > room {
            notes.clear();
        }
        let name = fit(&name, room - widths(&notes), false);
        let mut line = vec![mark, if on { name.fg(p.mint).bold() } else { name.fg(color) }];
        line.extend(notes);
        ends(line, end, width)
    }

    pub fn node_details(&self, node: &Node, path: &Path, area: Rect) -> Vec<Line<'static>> {
        let p = theme::get();
        let (width, tall) = (area.width as usize, area.height > 10);
        let mut v = if node.is == Is::Small {
            vec![Line::from(scan::small(node.files).fg(p.mint).bold())]
        } else {
            self.title(path, width)
        };
        if tall {
            v.push(Line::default());
        }
        v.push(fact("Size", vec![human(node.size).bold(), format!(" in {}", files(node.files)).fg(p.muted)]));
        if node.changed > 0 {
            v.push(fact("Changed", vec![ago(node.changed).into()]));
        }
        if tall && !node.children.is_empty() {
            let name = |c: &Node| if c.is == Is::Small { scan::small(c.files) } else { c.name.clone() };
            let parts: Vec<_> = node.children.iter().take(14).map(|c| (name(c), c.size)).collect();
            v.extend(contents(&parts, width));
        }
        v
    }
}
