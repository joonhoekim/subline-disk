use super::*;
impl App {
    pub(super) fn draw_history(&mut self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let tall = area.height > 16;
        let [chart, _, area] = Layout::vertical([
            Constraint::Length(if tall { 9 } else { 0 }),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(area);
        if tall {
            fill(f, chart, p.side);
            self.draw_days(f, inset(chart, 2, 1));
        }
        let width = area.width as usize;
        let mut runs: Vec<Run> = vec![];
        for r in &self.history {
            // Newest first; deletions within ten minutes are one run.
            match runs.last_mut() {
                Some((time, rs)) if *time - r.time < 600 => {
                    *time = r.time;
                    rs.push(r);
                }
                _ => runs.push((r.time, vec![r])),
            }
        }
        let mut lines = vec![];
        for (time, rs) in &mut runs {
            rs.sort_by_key(|r| std::cmp::Reverse(r.size));
            let minutes = (now() - *time) / 60;
            let when = match minutes {
                0 => "Just now".into(),
                m if m < 60 => format!("{m} min ago"),
                m if m < 1440 => format!("{} h ago", m / 60),
                _ => ago(*time),
            };
            let end = |size: u64| format!("{} ", right(&human(size), SIZE));
            let head = vec!["  ".into(), when.bold(), format!("  {}", rs.len()).fg(p.muted)];
            let total = rs.iter().map(|r| r.size).sum();
            lines.push(ends(head, vec![end(total).fg(p.mint).bold()], width).bg(p.side));
            for r in rs.iter().take(8) {
                let path = fit_path(&short(&self.config.home, &r.path), width.saturating_sub(SIZE + 6));
                let mut line = vec!["    ".into()];
                line.extend(path_spans(path, false));
                lines.push(ends(line, vec![end(r.size).fg(p.muted)], width));
            }
            if rs.len() > 8 {
                let rest = rs[8..].iter().map(|r| r.size).sum();
                let more = format!("    {} more", rs.len() - 8).fg(p.muted);
                lines.push(ends(vec![more], vec![end(rest).fg(p.muted)], width));
            }
        }
        if lines.is_empty() {
            lines.push(Line::from("  Nothing deleted yet.".fg(p.muted)));
        }
        let len = lines.len();
        self.history_scroll = self.history_scroll.min(len.saturating_sub(area.height as usize));
        f.render_widget(Paragraph::new(lines).scroll((self.history_scroll as u16, 0)), area);
        scrollbar(f, area, len, self.history_scroll);
    }

    /// What the disk held on each day.
    fn draw_days(&self, f: &mut Frame, area: Rect) {
        let p = theme::get();
        let total: u64 = self.history.iter().map(|r| r.size).sum();
        let freed = vec![human(total).fg(p.mint).bold(), " freed so far".fg(p.muted)];
        let days = &self.state.days;
        let (Some(oldest), Some(last)) = (days.first(), days.last()) else { return };
        let mut head = vec![human(self.disk.used).bold(), " used now".fg(p.muted)];
        let span = last.day - oldest.day;
        if span > 0 {
            let (was, is) = (oldest.used, last.used);
            let by = human(is.abs_diff(was));
            head.push(if is >= was { format!("   +{by}").fg(p.gold) } else { format!("   -{by}").fg(p.mint) });
            head.push(format!(" in {span} days").fg(p.muted));
        }
        put(f, row(area, 0), ends(head, freed, area.width as usize));
        if span == 0 {
            put(f, row(area, 2), "Scan again on another day to see how usage changes.".fg(p.muted));
            return;
        }
        // One bar for each day; a day without a scan repeats the one before.
        let (bottom, plot) = (row(area, area.height - 1), row(area, 2));
        let height = (area.height - 3) as u64;
        let step = (area.width as i64 / (span + 1)).clamp(1, 6);
        let count = (i64::from(area.width) / step).min(span + 1);
        let on = |day: i64| days.iter().rev().find(|d| d.day <= day).map_or(0, |d| d.used);
        let used: Vec<u64> = (last.day - count + 1..=last.day).map(on).collect();
        // From zero the changes would not show.
        let (low, high) = (used.iter().min().copied().unwrap_or(0), used.iter().max().copied().unwrap_or(0));
        let low = low.saturating_sub((high - low) / 2 + 1);
        let body = (step - i64::from(step > 1)) as usize;
        for y in 0..height {
            let from = (height - 1 - y) * 8;
            let mut line = String::new();
            for u in &used {
                let eighths = ((u - low) as f64 / (high - low) as f64 * (height * 8) as f64).round() as u64;
                let block = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][eighths.saturating_sub(from).min(8) as usize];
                line.extend(std::iter::repeat_n(block, body));
                line.extend(std::iter::repeat_n(' ', step as usize - body));
            }
            put(f, Rect { y: plot.y + y as u16, ..plot }, line.fg(p.blue));
        }
        let (from, to) = (format!("{}d ago", count - 1), "last scan");
        let gap = (count * step) as usize;
        put(
            f,
            bottom,
            format!("{from}{}", right(to, gap.saturating_sub(from.len() + 1).max(to.len() + 2))).fg(p.muted),
        );
    }
}
