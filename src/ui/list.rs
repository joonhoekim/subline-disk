//! The candidates: groups, filters, marks and the cursor.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::model::{Item, Kind, days_since, short};

/// Smaller items are folded into one row.
const SMALL: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Group(Kind),
    Item(PathBuf),
    Small(Kind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Size,
    Oldest,
    Grown,
    Name,
}

#[derive(Debug, Clone)]
pub struct List {
    pub items: Vec<Item>,
    pub marks: HashSet<PathBuf>,
    pub sort: Sort,
    pub query: super::text::TextField,
    /// Shows only what has not changed for this many days.
    pub min_age: i64,
    pub show_small: bool,
    folded: HashSet<Kind>,
    /// The cursor stays on its row while others move around it.
    at: Option<Row>,
    index: usize,
    /// Where a range began.
    pub anchor: Option<Row>,
}

impl Default for List {
    fn default() -> Self {
        Self {
            items: vec![],
            marks: HashSet::new(),
            sort: Sort::Size,
            query: Default::default(),
            min_age: 0,
            show_small: false,
            folded: HashSet::new(),
            at: None,
            index: 0,
            anchor: None,
        }
    }
}

impl List {
    pub fn get(&self, path: &Path) -> Option<&Item> {
        self.items.iter().find(|i| i.path == path)
    }

    fn passes(&self, home: &Path, i: &Item) -> bool {
        let query = self.query.to_lowercase();
        // Commands have no age of their own.
        (self.min_age == 0 || (i.deletes() && i.changed > 0 && days_since(i.changed) >= self.min_age))
            && (query.is_empty()
                || short(home, &i.path).to_lowercase().contains(&query)
                || i.note.to_lowercase().contains(&query))
    }

    fn is_small(&self, i: &Item) -> bool {
        !self.show_small && i.kind != Kind::Picked && i.size.is_some_and(|s| s < SMALL) && !self.marks.contains(&i.path)
    }

    /// Items of a group that pass the filters, in order, and those too small to show.
    pub fn group(&self, home: &Path, kind: Kind) -> (Vec<&Item>, Vec<&Item>) {
        let passing = self.items.iter().filter(|i| i.kind == kind && self.passes(home, i));
        let (small, mut shown): (Vec<_>, Vec<_>) = passing.partition(|i| self.is_small(i));
        shown.sort_by(|a, b| {
            let by = match self.sort {
                Sort::Size => b.size.cmp(&a.size),
                Sort::Oldest => a.changed.cmp(&b.changed),
                Sort::Grown => b.grown().cmp(&a.grown()),
                Sort::Name => std::cmp::Ordering::Equal,
            };
            by.then_with(|| a.path.cmp(&b.path))
        });
        (shown, small)
    }

    pub fn rows(&self, home: &Path) -> Vec<Row> {
        let mut rows = vec![];
        let mut groups: Vec<_> = Kind::ALL.into_iter().map(|k| (k, self.group(home, k))).collect();
        groups.retain(|(_, (shown, small))| !shown.is_empty() || !small.is_empty());
        // What a person picked stays on top.
        groups.sort_by_key(|(k, (shown, _))| (*k != Kind::Picked, std::cmp::Reverse(Self::total(shown))));
        for (kind, (shown, small)) in groups {
            rows.push(Row::Group(kind));
            if !self.folded.contains(&kind) {
                rows.extend(shown.iter().map(|i| Row::Item(i.path.clone())));
                if !small.is_empty() {
                    rows.push(Row::Small(kind));
                }
            }
        }
        rows
    }

    pub fn is_folded(&self, kind: Kind) -> bool {
        self.folded.contains(&kind)
    }

    /// The row under the cursor, and its index.
    pub fn cursor(&self, rows: &[Row]) -> (Option<Row>, usize) {
        let found = self.at.as_ref().and_then(|at| rows.iter().position(|r| r == at));
        let index = found.unwrap_or(self.index.min(rows.len().saturating_sub(1)));
        (rows.get(index).cloned(), index)
    }

    pub fn move_by(&mut self, home: &Path, by: isize) {
        let rows = self.rows(home);
        let last = rows.len().saturating_sub(1) as isize;
        self.index = (self.cursor(&rows).1 as isize).saturating_add(by).clamp(0, last) as usize;
        self.at = rows.get(self.index).cloned();
    }

    pub fn select(&mut self, home: &Path, n: usize) {
        self.at = self.rows(home).get(n).cloned();
        self.index = n;
    }

    /// Moves to the next or the previous group.
    pub fn jump(&mut self, home: &Path, forward: bool) {
        let rows = self.rows(home);
        let (_, now) = self.cursor(&rows);
        let group = |i: &usize| matches!(rows[*i], Row::Group(_));
        let to = if forward { (now + 1..rows.len()).find(group) } else { (0..now).rev().find(group) };
        if let Some(to) = to {
            (self.index, self.at) = (to, Some(rows[to].clone()));
        }
    }

    pub fn current(&self, home: &Path) -> Option<Row> {
        self.cursor(&self.rows(home)).0
    }

    pub fn current_item(&self, home: &Path) -> Option<&Item> {
        match self.current(home)? {
            Row::Item(path) => self.get(&path),
            _ => None,
        }
    }

    /// Marks what can be made again in `paths`, or unmarks it when all of it is marked.
    fn toggle_safe(&mut self, paths: Vec<PathBuf>) {
        if paths.iter().all(|p| self.marks.contains(p)) {
            self.marks.retain(|m| !paths.contains(m));
        } else {
            self.marks.extend(paths);
        }
    }

    pub fn toggle_all_safe(&mut self, home: &Path) {
        let safe = Kind::ALL
            .iter()
            .flat_map(|k| self.group(home, *k).0)
            .filter(|i| i.safe && !i.in_use && i.size.is_some())
            .map(|i| i.path.clone())
            .collect();
        self.toggle_safe(safe);
    }

    /// Space: one item, the safe ones of a group, or the range since `v`.
    pub fn toggle(&mut self, home: &Path) {
        let rows = self.rows(home);
        let (row, at) = self.cursor(&rows);
        if let Some(from) = self.anchor.take().and_then(|a| rows.iter().position(|r| *r == a)) {
            for row in &rows[from.min(at)..=from.max(at)] {
                if let Row::Item(p) = row
                    && self.get(p).is_some_and(|i| !i.in_use)
                {
                    self.marks.insert(p.clone());
                }
            }
            return;
        }
        match row {
            Some(Row::Item(p)) => {
                if self.marks.remove(&p) {
                    self.items.retain(|i| i.kind != Kind::Picked || i.path != p);
                } else if self.get(&p).is_some_and(|i| !i.in_use) {
                    self.marks.insert(p);
                }
                self.move_by(home, 1);
            }
            Some(Row::Group(k)) => {
                let (shown, _) = self.group(home, k);
                let safe =
                    shown.iter().filter(|i| i.safe && !i.in_use && i.size.is_some()).map(|i| i.path.clone()).collect();
                self.toggle_safe(safe);
            }
            Some(Row::Small(_)) => self.show_small = true,
            None => {}
        }
    }

    pub fn fold(&mut self, kind: Kind) {
        if !self.folded.remove(&kind) {
            self.folded.insert(kind);
        }
        self.at = Some(Row::Group(kind));
    }

    pub fn clear_marks(&mut self) {
        self.marks.clear();
        self.items.retain(|i| i.kind != Kind::Picked);
    }

    /// Marked items without those inside another marked one, so that nothing is counted or deleted twice.
    pub fn marked(&self) -> Vec<&Item> {
        let whole: HashSet<&Path> = self
            .items
            .iter()
            .filter(|i| i.deletes() && self.marks.contains(&i.path))
            .map(|i| i.path.as_path())
            .collect();
        let inside = |i: &Item| i.deletes() && i.path.ancestors().skip(1).any(|a| whole.contains(a));
        self.items.iter().filter(|i| self.marks.contains(&i.path) && !inside(i)).collect()
    }

    /// Takes out what was deleted, and its size from what holds it.
    pub fn removed(&mut self, path: &Path, size: u64) {
        for i in &mut self.items {
            if i.deletes() && path.starts_with(&i.path) {
                i.size = i.size.map(|s| s.saturating_sub(size));
            }
        }
        self.items.retain(|i| !i.deletes() || !i.path.starts_with(path));
        let left: HashSet<&PathBuf> = self.items.iter().map(|i| &i.path).collect();
        self.marks.retain(|m| left.contains(m));
    }

    /// Bytes of all shown items of a group, nested ones once.
    pub fn total(items: &[&Item]) -> u64 {
        let paths: HashSet<&Path> = items.iter().map(|i| i.path.as_path()).collect();
        items.iter().filter(|i| !i.path.ancestors().skip(1).any(|a| paths.contains(a))).filter_map(|i| i.size).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "/h";

    fn item(path: &str, size: u64, safe: bool) -> Item {
        let kind = if safe { Kind::Build } else { Kind::Stray };
        let mut i = Item::new(path.into(), kind, safe, "", "");
        i.size = Some(size << 20);
        i
    }

    fn list(items: Vec<Item>) -> List {
        List { items, ..List::default() }
    }

    #[test]
    fn a_nested_mark_is_counted_once() {
        let mut l = list(vec![item("/h/w", 100, false), item("/h/w/target", 60, true)]);
        l.marks.extend(["/h/w".into(), "/h/w/target".into()]);
        assert_eq!(l.marked().iter().map(|i| i.size.unwrap() >> 20).collect::<Vec<_>>(), [100]);
        l.removed(Path::new("/h/w/target"), 60 << 20);
        assert_eq!(l.items.iter().map(|i| i.size.unwrap() >> 20).collect::<Vec<_>>(), [40]);
    }

    #[test]
    fn all_safe_leaves_out_what_is_in_use_hidden_or_needs_a_look() {
        let mut busy = item("/h/b/target", 5, true);
        busy.in_use = true;
        let items = vec![item("/h/w", 100, false), item("/h/a/target", 60, true), item("/h/tiny", 0, true), busy];
        let mut l = list(items);
        l.toggle_all_safe(Path::new(H));
        assert_eq!(l.marks, HashSet::from(["/h/a/target".into()]));
        l.toggle_all_safe(Path::new(H));
        assert!(l.marks.is_empty());
    }

    #[test]
    fn the_cursor_stays_on_its_row_when_a_larger_one_arrives() {
        let mut l = list(vec![item("/h/a", 10, true), item("/h/b", 5, true)]);
        l.move_by(Path::new(H), 1);
        assert_eq!(l.current(Path::new(H)), Some(Row::Item("/h/a".into())));
        l.items.push(item("/h/c", 50, true));
        assert_eq!(l.current(Path::new(H)), Some(Row::Item("/h/a".into())));
    }

    #[test]
    fn a_range_marks_all_rows_between() {
        let mut l = list(vec![item("/h/a", 10, true), item("/h/b", 5, true), item("/h/c", 3, true)]);
        l.move_by(Path::new(H), 1);
        l.anchor = l.current(Path::new(H));
        l.move_by(Path::new(H), 1);
        l.toggle(Path::new(H));
        assert_eq!(l.marks, HashSet::from(["/h/a".into(), "/h/b".into()]));
    }

    #[test]
    fn filters_by_text_and_age() {
        let mut old = item("/h/old", 10, true);
        old.changed = 1;
        let mut l = list(vec![old, item("/h/new", 5, true)]);
        l.min_age = 30;
        assert_eq!(l.rows(Path::new(H)).len(), 2);
        l.min_age = 0;
        l.query = "NEW".into();
        assert_eq!(l.rows(Path::new(H)), [Row::Group(Kind::Build), Row::Item("/h/new".into())]);
    }
}
