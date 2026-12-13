// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Keep native device information until winit delivers the corresponding
//! line scrolls. Unknown sources and mixed batches always go through egui.
use eframe::egui::{self, Event, MouseWheelUnit};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::{GetCurrentInputMessageSource, IMDT_MOUSE, INPUT_MESSAGE_SOURCE},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{WM_MOUSEWHEEL, WM_NCDESTROY},
    },
};

#[derive(Default, Copy, Clone)]
struct Batch {
    count: usize,
    ticks: i32,
    fallback: bool,
}

impl Batch {
    fn push(&mut self, delta: i16, mouse: bool) {
        self.count += 1;
        self.fallback |= !mouse || delta == 0 || delta % 120 != 0;
        self.ticks = self.ticks.saturating_add(i32::from(delta));
    }

    fn lines(self, events: &[Event]) -> Option<f32> {
        if self.fallback || self.count == 0 {
            return None;
        }
        let (mut count, mut lines) = (0, 0.0);
        for e in events {
            match e {
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta,
                    modifiers,
                } if modifiers.is_none() && delta.x == 0.0 && delta.y.fract() == 0.0 => {
                    lines += delta.y;
                    count += 1;
                }
                Event::MouseWheel { .. }
                | Event::PointerButton { .. }
                | Event::PointerGone
                | Event::Touch { .. }
                | Event::Zoom(_)
                | Event::Key { .. } => return None,
                _ => {}
            }
        }
        (count == self.count && lines * 120.0 == self.ticks as f32).then_some(lines)
    }
}

thread_local! {
    static NATIVE: Cell<Batch> = Cell::default();
}

// The window procedure and eframe's raw_input_hook run on the same UI thread.
// Never consume a message or retain a pointer to the App across callbacks.
unsafe extern "system" fn observe(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_MOUSEWHEEL {
        let mut source = INPUT_MESSAGE_SOURCE::default();
        let mouse =
            GetCurrentInputMessageSource(&mut source).is_ok() && source.deviceType == IMDT_MOUSE;
        let delta = (wp.0 >> 16) as i16;
        #[cfg(feature = "wheel-trace")]
        crate::wheel_trace::message(delta, mouse);
        NATIVE.with(|state| {
            let mut batch = state.get();
            batch.push(delta, mouse);
            state.set(batch);
        });
    } else if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(observe), id);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[derive(Default)]
pub(super) struct Wheel {
    attached: bool,
    panel: Option<(egui::Rect, egui::LayerId)>,
    lines: f32,
    remaining: f32,
    last: Option<Instant>,
    duration: f32,
}

impl Wheel {
    pub fn attach(&mut self, frame: &eframe::Frame) {
        if !self.attached {
            if let Some(hwnd) = crate::windows_fullscreen::window(frame) {
                self.attached = unsafe { SetWindowSubclass(hwnd, Some(observe), 2, 0) }.as_bool();
            }
        }
    }

    pub fn cancel(&mut self) {
        self.remaining = 0.0;
        self.lines = 0.0;
        self.last = None;
    }

    pub fn input(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let batch = NATIVE.with(Cell::take);
        let panel = self.panel.take();
        self.lines = 0.0;
        let Some((rect, layer)) = panel else {
            self.cancel();
            return;
        };
        if !input
            .events
            .iter()
            .any(|e| matches!(e, Event::MouseWheel { .. }))
        {
            if input.events.iter().any(|e| {
                matches!(
                    e,
                    Event::PointerButton { .. }
                        | Event::Touch { .. }
                        | Event::PointerGone
                        | Event::Zoom(_)
                )
            }) {
                self.cancel();
            }
            return;
        }
        // Take the event before egui adds it to its own smoothing accumulator.
        // A side panel, popup, drag, or modified scroll keeps native handling.
        let pos = input
            .events
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::PointerMoved(p) => Some(*p),
                _ => None,
            })
            .or_else(|| ctx.pointer_hover_pos());
        if let Some(lines) = batch.lines(&input.events) {
            if pos.is_some_and(|p| rect.contains(p) && ctx.layer_id_at(p) == Some(layer))
                && !ctx.is_using_pointer()
                && input.modifiers.is_none()
            {
                input
                    .events
                    .retain(|e| !matches!(e, Event::MouseWheel { .. }));
                self.lines = lines;
                return;
            }
        }
        self.cancel();
    }

    pub fn advance(
        &mut self,
        ui: &egui::Ui,
        top: f32,
        limit: f32,
        backward: &mut bool,
    ) -> Option<f32> {
        if !ui.is_enabled() {
            self.cancel();
            return None;
        }
        self.panel = Some((ui.available_rect_before_wrap(), ui.layer_id()));
        if self.lines == 0.0 && self.remaining == 0.0 {
            return None;
        }
        let speed = ui.ctx().options(|o| o.line_scroll_speed);
        let dt = ui.input(|i| i.stable_dt);
        let offset = self.step(Instant::now(), dt, speed, top, limit, backward);
        if self.remaining != 0.0 {
            ui.ctx().request_repaint();
        }
        Some(offset)
    }

    fn step(
        &mut self,
        now: Instant,
        dt: f32,
        speed: f32,
        top: f32,
        limit: f32,
        backward: &mut bool,
    ) -> f32 {
        let lines = std::mem::take(&mut self.lines);
        if lines != 0.0 {
            // Give the new direction priority before waiting for the viewport
            // to cross the normal movement threshold. Preserve net distance.
            let reverse = *backward != (lines > 0.0);
            let rapid = self
                .last
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(85));
            self.duration = if reverse && (rapid || self.remaining != 0.0) {
                0.025
            } else if rapid || lines.abs() > 1.0 {
                0.040
            } else {
                0.060
            };
            self.last = Some(now);
            *backward = lines > 0.0;
            self.remaining -= lines * speed;
        }
        let target = (top + self.remaining).clamp(0.0, limit);
        let fraction =
            egui::emath::exponential_smooth_factor(0.9, self.duration, dt.clamp(0.001, 0.1));
        let next = top + (target - top) * fraction;
        self.remaining = target - next;
        if self.remaining.abs() < 0.5 || next == top {
            self.remaining = 0.0;
            target
        } else {
            next
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, MouseWheelUnit::*};

    fn event(y: f32) -> Event {
        Event::MouseWheel {
            unit: Line,
            delta: egui::vec2(0.0, y),
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn only_confirmed_whole_mouse_notches_are_eligible() {
        let mut b = Batch::default();
        b.push(120, true);
        assert_eq!(b.lines(&[event(1.0)]), Some(1.0));
        assert_eq!(b.lines(&[event(-1.0)]), None);
        assert_eq!(b.lines(&[event(1.0), event(1.0)]), None);
        for evt in [
            Event::MouseWheel {
                unit: Point,
                delta: egui::vec2(0.0, 1.0),
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: Line,
                delta: egui::vec2(1.0, 1.0),
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: Line,
                delta: egui::vec2(0.0, 1.0),
                modifiers: Modifiers::CTRL,
            },
        ] {
            assert!(b.lines(&[evt]).is_none());
        }
        b.push(-240, false);
        assert!(b.lines(&[event(1.0), event(-2.0)]).is_none());
        let mut high_resolution = Batch::default();
        high_resolution.push(60, true);
        assert!(high_resolution.lines(&[event(0.5)]).is_none());
    }

    #[test]
    fn adaptive_wheel_conserves_distance_and_prioritizes_reversals() {
        for fps in [60, 120, 144, 240] {
            let mut w = Wheel::default();
            let mut back = false;
            let mut pos = 500.0;
            let mut now = Instant::now();
            let dt = 1.0 / fps as f32;
            for (i, lines) in [-1.0, -1.0, 1.0].into_iter().enumerate() {
                w.lines = lines;
                pos = w.step(now, dt, 40.0, pos, 2000.0, &mut back);
                assert_eq!(back, lines > 0.0);
                assert_eq!(w.duration, [0.060, 0.040, 0.025][i]);
                now += Duration::from_millis(32);
            }
            for _ in 0..fps {
                if w.remaining == 0.0 {
                    break;
                }
                pos = w.step(now, dt, 40.0, pos, 2000.0, &mut back);
            }
            assert_eq!(w.remaining, 0.0);
            assert!((pos - 540.0).abs() < 0.01);
        }
    }

    #[test]
    fn edges_and_jumps_leave_no_deferred_scroll() {
        let mut w = Wheel::default();
        let mut back = false;
        let now = Instant::now();
        w.lines = 1.0;
        assert_eq!(w.step(now, 0.01, 40.0, 0.0, 800.0, &mut back), 0.0);
        assert_eq!(w.remaining, 0.0);
        w.lines = -1.0;
        assert!(w.step(now, 0.01, 40.0, 0.0, 800.0, &mut back) > 0.0);
        w.cancel();
        assert_eq!(w.remaining, 0.0);
        assert!(w.last.is_none());
    }

    #[test]
    fn routing_leaves_touchpad_modifier_and_outside_events_untouched() {
        let ctx = egui::Context::default();
        let mut w = Wheel::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                w.advance(ui, 500.0, 1000.0, &mut false);
            });
        });
        let layer = egui::LayerId::background();
        let rect = egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(400.0, 400.0));
        for (mouse, x, modifiers, accept) in [
            (false, 150.0, Modifiers::NONE, false),
            (true, 30.0, Modifiers::NONE, false),
            (true, 150.0, Modifiers::SHIFT, false),
            (true, 150.0, Modifiers::NONE, true),
        ] {
            let mut batch = Batch::default();
            batch.push(120, mouse);
            NATIVE.with(|state| state.set(batch));
            w.panel = Some((rect, layer));
            let mut raw = egui::RawInput {
                events: vec![Event::PointerMoved(egui::pos2(x, 150.0)), event(1.0)],
                modifiers,
                ..Default::default()
            };
            let before = raw.events.clone();
            w.input(&ctx, &mut raw);
            if accept {
                assert_eq!(w.lines, 1.0);
                assert_eq!(raw.events.len(), 1);
            } else {
                assert_eq!(w.lines, 0.0);
                assert_eq!(raw.events, before);
            }
        }
    }
}
