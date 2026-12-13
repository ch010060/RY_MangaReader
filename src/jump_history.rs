// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{egui, App};
use std::collections::VecDeque;

// Session-only. Neither stack owns a book, a texture, or a decoded page.
const LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Location {
    page: usize,
    // The active page can differ from the page at the top of a continuous view.
    top: Option<(usize, f32)>,
}

#[derive(Default)]
pub(super) struct JumpHistory {
    back: VecDeque<Location>,
    forward: VecDeque<Location>,
}

fn push(stack: &mut VecDeque<Location>, location: Location) {
    if stack.back() == Some(&location) {
        return;
    }
    if stack.len() == LIMIT {
        stack.pop_front();
    }
    stack.push_back(location);
}

impl JumpHistory {
    fn record(&mut self, from: Location) {
        push(&mut self.back, from);
        self.forward.clear();
    }

    fn travel(&mut self, current: Location, forward: bool, visible: &[usize]) -> Option<Location> {
        let (source, destination) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        // Ordinary turns can take the reader back to a recorded location.
        while let Some(target) = source.pop_back() {
            if current == target || (current.top.is_none() && visible.contains(&target.page)) {
                continue;
            }
            push(destination, current);
            return Some(target);
        }
        None
    }
}

fn consume_direction(events: &mut Vec<egui::Event>) -> Option<bool> {
    let mut forward = None;
    events.retain(|event| {
        if let egui::Event::Key {
            key,
            modifiers,
            pressed: true,
            repeat,
            ..
        } = event
        {
            if modifiers == &egui::Modifiers::ALT
                && matches!(key, egui::Key::ArrowLeft | egui::Key::ArrowRight)
            {
                if !repeat {
                    forward = Some(*key == egui::Key::ArrowRight);
                }
                // Also consume repeats so neither the reader nor a focused slider turns pages.
                return false;
            }
        }
        true
    });
    forward
}

impl App {
    fn location(&self) -> Location {
        Location {
            page: self.page,
            top: self.continuous_reading.then(|| self.continuous.top()),
        }
    }

    pub(super) fn record_jump(&mut self, page: usize, center_in_page: bool) {
        let from = self.location();
        let moved = match from.top {
            Some(top) => center_in_page || from.page != page || top != (page, 0.0),
            None => !self.current_pages().contains(&page),
        };
        if moved {
            self.jump_history.record(from);
        }
    }

    pub(super) fn jump_to_page(&mut self, page: usize) {
        if page < self.book_len() {
            self.record_jump(page, false);
            self.seek_page(page);
        }
    }

    pub(super) fn handle_jump_history(&mut self, ctx: &egui::Context) {
        let Some(forward) = ctx.input_mut(|input| consume_direction(&mut input.events)) else {
            return;
        };
        if ctx.memory(|m| m.any_popup_open()) {
            return;
        }
        let current = self.location();
        let visible = self.current_pages();
        if let Some(target) = self.jump_history.travel(current, forward, &visible) {
            self.seek_page(target.page);
            if let Some(top) = target.top.filter(|_| self.continuous_reading) {
                self.continuous.seek_position(top);
            }
            self.playback_due = None;
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(page: usize) -> Location {
        Location { page, top: None }
    }

    #[test]
    fn back_and_forward_follow_jumps_and_a_new_jump_discards_the_forward_branch() {
        let mut history = JumpHistory::default();
        history.record(page(119));
        history.record(page(34));
        assert_eq!(history.travel(page(67), false, &[67]), Some(page(34)));
        assert_eq!(history.travel(page(34), false, &[34]), Some(page(119)));
        assert_eq!(history.travel(page(119), true, &[119]), Some(page(34)));
        history.record(page(34));
        assert_eq!(history.travel(page(10), true, &[10]), None);
        assert_eq!(history.travel(page(10), false, &[10]), Some(page(34)));
    }

    #[test]
    fn repeated_positions_are_coalesced_and_oldest_jumps_expire() {
        let mut history = JumpHistory::default();
        for i in 0..=LIMIT {
            history.record(page(i));
            history.record(page(i));
        }
        assert_eq!(history.back.len(), LIMIT);
        assert_eq!(history.back.front(), Some(&page(1)));
        assert_eq!(history.back.back(), Some(&page(LIMIT)));
    }

    #[test]
    fn skips_the_current_spread_but_keeps_distinct_offsets_on_one_page() {
        let mut history = JumpHistory::default();
        history.record(page(1));
        history.record(page(5));
        assert_eq!(history.travel(page(4), false, &[4, 5]), Some(page(1)));
        let a = Location {
            page: 8,
            top: Some((7, 0.94)),
        };
        let b = Location {
            page: 8,
            top: Some((8, 0.42)),
        };
        history.record(a);
        assert_eq!(history.travel(b, false, &[8]), Some(a));
        assert_eq!(history.travel(a, true, &[8]), Some(b));
    }

    #[test]
    fn only_fresh_alt_arrows_navigate_history_and_repeats_do_not_leak() {
        let key = |modifiers, repeat| egui::Event::Key {
            key: egui::Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        };
        let mut events = vec![key(egui::Modifiers::ALT, true)];
        assert_eq!(consume_direction(&mut events), None);
        assert!(events.is_empty());
        events.extend([
            key(egui::Modifiers::NONE, false),
            key(egui::Modifiers::COMMAND, false),
            key(egui::Modifiers::ALT, false),
        ]);
        assert_eq!(consume_direction(&mut events), Some(false));
        assert_eq!(events.len(), 2);
    }
}
