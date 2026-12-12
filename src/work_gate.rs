// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Bound concurrent work without blocking the UI. A changed viewport doesn't
//! signal this condition variable, so waiters recheck relevance periodically.
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Gate {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    active: usize,
    foreground_waiting: usize,
}

pub(super) struct Permit<'a>(&'a Gate);

impl Gate {
    pub(super) fn enter(
        &self,
        limit: usize,
        foreground: bool,
        wanted: &dyn Fn() -> bool,
    ) -> Option<Permit<'_>> {
        let mut state = self.state.lock().unwrap();
        state.foreground_waiting += usize::from(foreground);
        loop {
            if !wanted() {
                state.foreground_waiting -= usize::from(foreground);
                self.changed.notify_all();
                return None;
            }
            if state.active < limit && (foreground || state.foreground_waiting == 0) {
                state.foreground_waiting -= usize::from(foreground);
                state.active += 1;
                return Some(Permit(self));
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(10))
                .unwrap()
                .0;
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        state.active -= 1;
        self.0.changed.notify_all();
    }
}

#[test]
fn cancelled_request_releases_priority_and_permits_are_reusable() {
    let gate = Gate::default();
    let first = gate.enter(1, false, &|| true).unwrap();
    assert!(gate.enter(1, true, &|| false).is_none());
    let second = gate.enter(2, false, &|| true).unwrap();
    assert_eq!(gate.state.lock().unwrap().active, 2);
    drop((first, second));
    assert!(gate.enter(1, false, &|| true).is_some());
}

#[test]
fn visible_page_overtakes_an_already_waiting_probe() {
    let gate = Gate::default();
    let busy = gate.enter(1, false, &|| true).unwrap();
    let (queued, waiting) = std::sync::mpsc::channel();
    let (entered, order) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for foreground in [false, true] {
            let gate = &gate;
            let queued = queued.clone();
            let entered = entered.clone();
            scope.spawn(move || {
                let once = std::sync::Once::new();
                let _permit = gate
                    .enter(1, foreground, &|| {
                        // Called under the gate lock after registering priority.
                        once.call_once(|| queued.send(()).unwrap());
                        true
                    })
                    .unwrap();
                entered.send(foreground).unwrap();
            });
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        drop(busy);
    });
    drop(entered);
    assert_eq!(order.into_iter().collect::<Vec<_>>(), [true, false]);
}
