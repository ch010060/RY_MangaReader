// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{tr, Language};
use eframe::egui;
use egui::text::{CCursor, CCursorRange};

pub(crate) const SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::G);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Pending,
    Cancel,
    Jump(usize),
}

pub(crate) struct PageJump {
    text: String,
    focus_on_open: bool,
}

impl PageJump {
    pub(crate) fn new(current_page: usize) -> Self {
        Self {
            text: (current_page + 1).to_string(),
            focus_on_open: true,
        }
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context, total: usize, lang: Language) -> Outcome {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return Outcome::Cancel;
        }
        let enter = ctx.input_mut(|input| {
            let pressed = input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if modifiers.is_none()
                )
            });
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            pressed
        }) && !self.focus_on_open;

        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("page-jump-backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .movable(false)
            .default_size(screen.size())
            .constrain(false)
            .sense(egui::Sense::click_and_drag())
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(110));
            });

        egui::Window::new(tr(lang, "跳到頁面"))
            .id(egui::Id::new("page-jump"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .default_size(egui::vec2(360.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(egui::Margin::same(12.0)))
            .fade_in(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr(lang, "頁碼"));
                    let input_id = ui.id().with("page-number");
                    if self.focus_on_open && !ui.is_sizing_pass() {
                        let mut state = egui::text_edit::TextEditState::default();
                        state.cursor.set_char_range(Some(CCursorRange::two(
                            CCursor::new(0),
                            CCursor::new(self.text.chars().count()),
                        )));
                        state.store(ui.ctx(), input_id);
                        ui.memory_mut(|memory| memory.request_focus(input_id));
                        self.focus_on_open = false;
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.text)
                            .id(input_id)
                            .desired_width(ui.available_width()),
                    );
                });
                ui.label(format!("1–{total}"));
                let target = parse_page(&self.text, total);
                match &target {
                    Some(page) if page.clamped => {
                        ui.label(
                            tr(lang, "將跳到最後一頁（第 {page} 頁）")
                                .replace("{page}", &total.to_string()),
                        );
                    }
                    None => {
                        ui.colored_label(ui.visuals().error_fg_color, tr(lang, "請輸入正整數"));
                    }
                    _ => {}
                }
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let jump = ui.add_enabled(
                            target.is_some(),
                            egui::Button::new(tr(lang, "跳轉"))
                                .fill(ui.visuals().selection.bg_fill),
                        );
                        let cancel = ui.button(tr(lang, "取消"));
                        if cancel.clicked() || (enter && cancel.has_focus()) {
                            Outcome::Cancel
                        } else if let Some(page) = target.filter(|_| jump.clicked() || enter) {
                            Outcome::Jump(page.index)
                        } else {
                            Outcome::Pending
                        }
                    },
                )
                .inner
            })
            .and_then(|dialog| dialog.inner)
            .unwrap_or(Outcome::Pending)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PageTarget {
    index: usize,
    clamped: bool,
}

fn parse_page(text: &str, total: usize) -> Option<PageTarget> {
    let text = text.trim();
    let digits = text.strip_prefix('+').unwrap_or(text);
    if total == 0 || digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    match digits.parse::<usize>() {
        Ok(0) => None,
        Ok(page) if page <= total => Some(PageTarget {
            index: page - 1,
            clamped: false,
        }),
        _ => Some(PageTarget {
            index: total - 1,
            clamped: true,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_valid_page_numbers_to_reader_indices() {
        for (input, index) in [("1", 0), ("85", 84), (" 120 ", 119), ("+2", 1)] {
            assert_eq!(
                parse_page(input, 120),
                Some(PageTarget {
                    index,
                    clamped: false,
                })
            );
        }
    }

    #[test]
    fn rejects_zero_and_non_integer_input() {
        for invalid in ["", "0", "-1", "1.5", "one", "999999999999999999999999a"] {
            assert_eq!(parse_page(invalid, 120), None, "{invalid}");
        }
        assert_eq!(parse_page("1", 0), None);
    }

    #[test]
    fn resolves_oversized_positive_integers_to_the_last_page() {
        for input in ["99", "999999999999999999999999"] {
            assert_eq!(
                parse_page(input, 60),
                Some(PageTarget {
                    index: 59,
                    clamped: true,
                })
            );
        }
    }

    #[test]
    fn oversized_page_waits_for_confirmation_and_jumps_to_last_page() {
        let ctx = egui::Context::default();
        let mut dialog = PageJump::new(23);
        let mut run = |events| {
            let mut outcome = Outcome::Pending;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..egui::RawInput::default()
                },
                |ctx| outcome = dialog.show(ctx, 60, Language::TraditionalChinese),
            );
            outcome
        };
        assert_eq!(run(Vec::new()), Outcome::Pending);
        assert_eq!(run(Vec::new()), Outcome::Pending);
        assert_eq!(
            run(vec![egui::Event::Text("99".to_owned())]),
            Outcome::Pending
        );
        assert_eq!(
            run(vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)]),
            Outcome::Jump(59)
        );
    }

    #[test]
    fn shortcut_matches_windows_control_and_macos_command() {
        let windows_control = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        let macos_command = egui::Modifiers {
            mac_cmd: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        for (modifiers, expected) in [
            (windows_control, true),
            (macos_command, true),
            (egui::Modifiers::NONE, false),
        ] {
            let input = egui::RawInput {
                events: vec![key_press(egui::Key::G, modifiers)],
                ..egui::RawInput::default()
            };
            let ctx = egui::Context::default();
            let _ = ctx.run(input, |ctx| {
                assert_eq!(
                    ctx.input_mut(|input| input.consume_shortcut(&SHORTCUT)),
                    expected
                );
            });
        }
    }

    #[test]
    fn modal_selects_current_page_validates_and_cancels() {
        let ctx = egui::Context::default();
        let mut dialog = PageJump::new(56);
        assert_eq!(
            run_dialog(
                &ctx,
                &mut dialog,
                vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)]
            ),
            Outcome::Pending
        );
        assert_eq!(run_dialog(&ctx, &mut dialog, Vec::new()), Outcome::Pending);
        assert_eq!(
            run_dialog(&ctx, &mut dialog, vec![egui::Event::Text("0".to_owned())]),
            Outcome::Pending,
        );
        assert_eq!(dialog.text, "0");
        assert_eq!(
            run_dialog(
                &ctx,
                &mut dialog,
                vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)]
            ),
            Outcome::Pending
        );
        assert_eq!(
            run_dialog(
                &ctx,
                &mut dialog,
                vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)]
            ),
            Outcome::Cancel
        );
    }

    #[test]
    fn modal_submits_a_new_page_with_enter() {
        let ctx = egui::Context::default();
        let mut dialog = PageJump::new(56);
        assert_eq!(run_dialog(&ctx, &mut dialog, Vec::new()), Outcome::Pending);
        assert_eq!(run_dialog(&ctx, &mut dialog, Vec::new()), Outcome::Pending);
        assert_eq!(
            run_dialog(
                &ctx,
                &mut dialog,
                vec![
                    egui::Event::Text("85".to_owned()),
                    key_press(egui::Key::Enter, egui::Modifiers::NONE)
                ]
            ),
            Outcome::Jump(84),
        );
    }

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn run_dialog(ctx: &egui::Context, dialog: &mut PageJump, events: Vec<egui::Event>) -> Outcome {
        let mut outcome = Outcome::Pending;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            events,
            ..egui::RawInput::default()
        };
        let _ = ctx.run(input, |ctx| {
            outcome = dialog.show(ctx, 120, Language::TraditionalChinese);
        });
        outcome
    }
}
