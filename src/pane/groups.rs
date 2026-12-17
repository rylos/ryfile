//! "Group by" in the list view: the items put in groups (kind, modified date, size, first
//! letter), each under a title row that folds it; the order of the sort is kept inside
//! each group, folders first.

use super::Pane;
use crate::config::{Config, GroupBy, ViewMode};
use crate::fsx::{self, Entry, SortKey};
use crate::i18n::tr;

/// A row of a grouped list: a group's title, or an item by its place in `visible`.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Head { label: String, count: usize, folded: bool },
    Item(usize),
}

/// Where a group goes (its rank, then its label) and its title.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Key {
    rank: u32,
    label: String,
}

/// The modified date's groups, the newest first.
const DATES: [&str; 6] = ["Today", "Yesterday", "This week", "This month", "Earlier this year", "Older"];
/// The size's groups, after the folders whose size is not known: the bounds below each.
const SIZES: [(&str, u64); 5] = [("Tiny", 16_000), ("Small", 1_000_000), ("Medium", 128_000_000), ("Large", 1_000_000_000), ("Huge", u64::MAX)];

/// Days since 1970-01-01 of a date of the calendar (Howard Hinnant's `days_from_civil`).
fn day_number(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date group of a day, against today: both as (year, month, day).
pub(super) fn date_bucket(t: (i32, u32, u32), today: (i32, u32, u32)) -> usize {
    let (d, now) = (day_number(t.0, t.1, t.2), day_number(today.0, today.1, today.2));
    // Monday is the first day of the week; 1970-01-01 was a Thursday
    let monday = now - (now + 3).rem_euclid(7);
    if d >= now {
        0
    } else if d == now - 1 {
        1
    } else if d >= monday {
        2
    } else if (t.0, t.1) == (today.0, today.1) {
        3
    } else if t.0 == today.0 {
        4
    } else {
        5
    }
}

/// The size group of a number of bytes.
pub(super) fn size_bucket(bytes: u64) -> usize {
    SIZES.iter().position(|(_, below)| bytes < *below).unwrap_or(SIZES.len() - 1)
}

/// The first letter's group: digits, letters, then the rest; a dot in front left out.
pub(super) fn letter(name: &str) -> (u32, String) {
    match name.trim_start_matches('.').chars().next() {
        Some(c) if c.is_ascii_digit() => (0, "0–9".into()),
        Some(c) if c.is_alphabetic() => (1, c.to_uppercase().collect()),
        _ => (2, "#".into()),
    }
}

/// The group of an entry; `size` is a folder's computed size when known.
pub(super) fn key_of(by: GroupBy, e: &Entry, size: Option<u64>, today: (i32, u32, u32)) -> Key {
    let (rank, label) = match by {
        GroupBy::None => (0, String::new()),
        GroupBy::Kind => (u32::from(!e.is_dir_like()), crate::icons::kind_base(e).to_string()),
        GroupBy::Modified => {
            let b = if e.mtime == 0 {
                DATES.len() - 1
            } else {
                let lt = fsx::local_time(e.mtime);
                date_bucket((lt.year, lt.month, lt.day), today)
            };
            (b as u32, tr(DATES[b]).to_string())
        }
        GroupBy::Size => match size {
            Some(s) => {
                let b = size_bucket(s);
                (b as u32 + 1, tr(SIZES[b].0).to_string())
            }
            None => (0, tr("Folders").to_string()),
        },
        GroupBy::Letter => letter(&e.name),
    };
    Key { rank, label }
}

/// Whether the groups go the other way: the sort by the same thing, turned around (the
/// largest first sorting by size, Z to A by name).
pub(super) fn reversed(by: GroupBy, sort: SortKey, ascending: bool) -> bool {
    match by {
        GroupBy::Kind => sort == SortKey::Kind && !ascending,
        GroupBy::Letter => sort == SortKey::Name && !ascending,
        // the newest first is the date's own order
        GroupBy::Modified => sort == SortKey::Modified && ascending,
        GroupBy::Size => sort == SortKey::Size && !ascending,
        GroupBy::None => false,
    }
}

/// Puts the sorted items `order` (indexes into the entries, with their groups) in groups:
/// the rows, and the items left shown (those of the folded groups are not).
pub(super) fn arrange(mut order: Vec<(Key, usize)>, reverse: bool, folded: impl Fn(&str) -> bool) -> (Vec<Row>, Vec<usize>) {
    // stable: the sort's order stays inside each group
    order.sort_by(|a, b| if reverse { b.0.cmp(&a.0) } else { a.0.cmp(&b.0) });
    let mut rows = Vec::new();
    let mut shown = Vec::new();
    let mut i = 0;
    while i < order.len() {
        let key = &order[i].0;
        let n = order[i..].iter().take_while(|(k, _)| k == key).count();
        let fold = folded(&key.label);
        rows.push(Row::Head { label: key.label.clone(), count: n, folded: fold });
        if !fold {
            for (_, idx) in &order[i..i + n] {
                rows.push(Row::Item(shown.len()));
                shown.push(*idx);
            }
        }
        i += n;
    }
    (rows, shown)
}

impl Pane {
    /// Whether the list is grouped: the list view only, not the grid or the columns.
    pub fn grouped(&self) -> bool {
        self.group != GroupBy::None && self.view == ViewMode::List
    }

    /// Groups `visible` (by `refresh`): the rows of the list, the folded groups' items left out.
    pub(super) fn group_visible(&mut self) {
        self.rows.clear();
        self.vis_row.clear();
        if !self.grouped() {
            return;
        }
        let lt = fsx::local_time(fsx::now());
        let today = (lt.year, lt.month, lt.day);
        let order = self
            .visible
            .iter()
            .map(|&i| {
                let e = &self.entries[i];
                let size = if e.is_dir_like() { self.dir_sizes.get(&e.path).map(|s| s.0) } else { Some(e.size) };
                (key_of(self.group, e, size, today), i)
            })
            .collect();
        let reverse = reversed(self.group, self.sort, self.ascending);
        let (loc, by) = (self.loc.clone(), self.group);
        let (rows, shown) = arrange(order, reverse, |label| self.folded.contains(&(loc.clone(), by, label.to_string())));
        self.visible = shown;
        self.vis_row = rows.iter().enumerate().filter(|(_, r)| matches!(r, Row::Item(_))).map(|(n, _)| n).collect();
        self.rows = rows;
    }

    /// Whether the rows match the items shown (they are made again with them).
    pub(super) fn rows_ok(&self) -> bool {
        !self.rows.is_empty() && self.vis_row.len() == self.visible.len()
    }

    /// Folds or unfolds a group of this folder (for as long as ryfile runs).
    pub(super) fn toggle_group(&mut self, label: &str, cfg: &Config) {
        let k = (self.loc.clone(), self.group, label.to_string());
        if !self.folded.remove(&k) {
            self.folded.insert(k);
        }
        self.refresh(cfg);
    }

    /// Groups the list by `by` (the header's menu, the view menus).
    pub fn set_group(&mut self, by: GroupBy, cfg: &Config) {
        if self.group != by {
            self.group = by;
            self.refresh(cfg);
            self.scroll_to_cursor = true;
        }
    }
}

/// The titles of the groups, translated where they are made (the translation test checks them).
#[cfg(test)]
pub(crate) fn titles() -> Vec<&'static str> {
    DATES.iter().copied().chain(SIZES.iter().map(|s| s.0)).chain(["Folders"]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_fall_in_their_groups() {
        // Wednesday 16 December 2026
        let today = (2026, 12, 16);
        assert_eq!(date_bucket((2026, 12, 16), today), 0);
        assert_eq!(date_bucket((2026, 12, 20), today), 0, "the future is today");
        assert_eq!(date_bucket((2026, 12, 15), today), 1);
        assert_eq!(date_bucket((2026, 12, 14), today), 2, "Monday");
        assert_eq!(date_bucket((2026, 12, 13), today), 3, "the Sunday before");
        assert_eq!(date_bucket((2026, 12, 1), today), 3);
        assert_eq!(date_bucket((2026, 11, 30), today), 4);
        assert_eq!(date_bucket((2026, 1, 1), today), 4);
        assert_eq!(date_bucket((2025, 12, 31), today), 5);
        // on a Monday, the Sunday is yesterday; a week starting last month is still this week
        assert_eq!(date_bucket((2026, 11, 29), (2026, 11, 30)), 1);
        assert_eq!(date_bucket((2026, 11, 30), (2026, 12, 2)), 2);
        // on 1 January yesterday is last year
        assert_eq!(date_bucket((2025, 12, 31), (2026, 1, 1)), 1);
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1), 11_017);
    }

    #[test]
    fn sizes_fall_in_their_groups() {
        assert_eq!(size_bucket(0), 0);
        assert_eq!(size_bucket(15_999), 0);
        assert_eq!(size_bucket(16_000), 1);
        assert_eq!(size_bucket(999_999), 1);
        assert_eq!(size_bucket(1_000_000), 2);
        assert_eq!(size_bucket(127_999_999), 2);
        assert_eq!(size_bucket(128_000_000), 3);
        assert_eq!(size_bucket(1_000_000_000), 4);
        assert_eq!(size_bucket(u64::MAX), 4);
    }

    #[test]
    fn first_letters() {
        assert_eq!(letter("apple"), (1, "A".into()));
        assert_eq!(letter(".bashrc"), (1, "B".into()));
        assert_eq!(letter("èrba"), (1, "È".into()));
        assert_eq!(letter("2024 photos"), (0, "0–9".into()));
        assert_eq!(letter("_build"), (2, "#".into()));
        assert_eq!(letter(""), (2, "#".into()));
    }

    fn key(rank: u32, label: &str) -> Key {
        Key { rank, label: label.into() }
    }

    #[test]
    fn groups_keep_the_sort_inside() {
        // sorted already (folders first): 0 and 1 are folders
        let order = vec![(key(0, "Folder"), 0), (key(1, "Image"), 1), (key(1, "Document"), 2), (key(1, "Image"), 3), (key(1, "Document"), 4)];
        let (rows, shown) = arrange(order.clone(), false, |_| false);
        assert_eq!(shown, [0, 2, 4, 1, 3]);
        assert_eq!(
            rows,
            [
                Row::Head { label: "Folder".into(), count: 1, folded: false },
                Row::Item(0),
                Row::Head { label: "Document".into(), count: 2, folded: false },
                Row::Item(1),
                Row::Item(2),
                Row::Head { label: "Image".into(), count: 2, folded: false },
                Row::Item(3),
                Row::Item(4),
            ]
        );
        // a folded group keeps its title and count, its items are not shown
        let (rows, shown) = arrange(order.clone(), false, |l| l == "Document");
        assert_eq!(shown, [0, 1, 3]);
        assert_eq!(rows[2], Row::Head { label: "Document".into(), count: 2, folded: true });
        assert_eq!(rows[3], Row::Head { label: "Image".into(), count: 2, folded: false });
        // turned around: the groups go the other way, the order inside them stays
        let (_, shown) = arrange(order, true, |_| false);
        assert_eq!(shown, [1, 3, 2, 4, 0]);
    }

    #[test]
    fn groups_follow_their_own_sort() {
        assert!(reversed(GroupBy::Size, SortKey::Size, false));
        assert!(!reversed(GroupBy::Size, SortKey::Name, false));
        assert!(reversed(GroupBy::Modified, SortKey::Modified, true));
        assert!(!reversed(GroupBy::Modified, SortKey::Modified, false));
        assert!(reversed(GroupBy::Letter, SortKey::Name, false));
    }
}
