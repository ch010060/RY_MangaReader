// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Recent paged views, newest first. Indices only, never a second copy
//! of the image or a source of reading progress.

const RECENT_PAGES: usize = 5;

#[derive(Default)]
pub(super) struct RecentPages {
    groups: Vec<Vec<usize>>,
}

impl RecentPages {
    pub fn record(&mut self, pages: &[usize]) {
        if pages.is_empty() || self.groups.first().is_some_and(|g| g == pages) {
            return;
        }
        // A manual pairing change can move one half into a different spread.
        self.groups.retain(|g| !g.iter().any(|p| pages.contains(p)));
        self.groups.insert(0, pages.to_vec());
    }

    pub fn groups(&self) -> impl Iterator<Item = &[usize]> {
        self.groups.iter().map(Vec::as_slice)
    }

    pub fn contains(&self, page: usize) -> bool {
        self.groups.iter().any(|g| g.contains(&page))
    }

    // The active window has already been accounted for. Charge only the
    // extra pages, admitting or evicting an entire spread at a time.
    pub fn trim(
        &mut self,
        visible: &[usize],
        mut budget: usize,
        extra_bytes: impl Fn(usize) -> Option<usize>,
    ) {
        let mut remaining = RECENT_PAGES;
        self.groups.retain(|group| {
            let count = group.iter().filter(|p| !visible.contains(p)).count();
            if count > 0 && remaining == 0 {
                return false;
            }
            let Some(bytes) = group.iter().map(|&p| extra_bytes(p)).sum::<Option<usize>>() else {
                return false;
            };
            if bytes > budget {
                return false;
            }
            budget -= bytes;
            // Round up at the last spread so its two halves stay together.
            remaining = remaining.saturating_sub(count);
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_previous_pages_survive_the_first_direction_change() {
        let mut recent = RecentPages::default();
        for page in 0..10 {
            recent.record(&[page]);
            recent.trim(&[page], 10, |_| Some(1));
        }
        assert_eq!(recent.groups.len(), 6);
        assert!(!recent.contains(3));
        for page in (4..9).rev() {
            assert!(recent.contains(page));
            recent.record(&[page]);
            recent.trim(&[page], 10, |_| Some(1));
        }
        assert_eq!(recent.groups.len(), 6);
    }

    #[test]
    fn spreads_round_up_and_repairing_removes_overlapping_groups() {
        let mut recent = RecentPages::default();
        for page in (0..10).step_by(2) {
            recent.record(&[page, page + 1]);
        }
        recent.trim(&[8, 9], 8, |_| Some(1));
        assert_eq!(recent.groups.len(), 4);
        assert!(recent.contains(2) && recent.contains(3));
        recent.record(&[5, 6]);
        assert!(!recent.contains(4) && !recent.contains(7));
    }

    #[test]
    fn active_pages_cost_nothing_and_partial_or_oversized_pairs_drop() {
        let mut recent = RecentPages::default();
        for page in [0, 2, 4, 6] {
            recent.record(&[page, page + 1]);
        }
        recent.trim(&[6, 7], 3, |p| match p {
            2 => None,
            6 | 7 => Some(0),
            _ => Some(1),
        });
        assert_eq!(recent.groups, [vec![6, 7], vec![4, 5]]);
        recent.trim(&[6, 7], 0, |p| Some(usize::from(p < 6)));
        assert_eq!(recent.groups, [vec![6, 7]]);
    }
}
