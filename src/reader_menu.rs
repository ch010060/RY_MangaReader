// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{
    egui, page_jump, theme, tr, App, FinishAction, Fit, Gamma, Language, Resampling, ThumbnailMode,
    FIXED_ZOOM_PRESETS, PREFETCH_OPTIONS,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const WARNING: egui::Color32 = egui::Color32::from_rgb(255, 177, 107);

pub(super) enum Confirmation {
    EnableRecycle,
    ResetBook(PathBuf),
}

// Size in egui points. Keep the scroll fallback on short windows and at high DPI.
fn top_menu(ui: &mut egui::Ui, title: &str, contents: impl FnOnce(&mut egui::Ui)) {
    let height = (ui.ctx().screen_rect().bottom()
        - ui.max_rect().bottom()
        - ui.spacing().menu_margin.sum().y)
        .max(ui.spacing().interact_size.y);
    ui.menu_button(title, |ui| {
        ui.set_max_height(height);
        ui.set_min_width(224.0);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        egui::ScrollArea::vertical().show(ui, contents);
    });
}

// The built-in submenu button has no shortcut column. Reserve space for the
// localized value and draw it just before the arrow without intercepting input.
fn submenu(
    ui: &mut egui::Ui,
    title: &str,
    value: impl Into<egui::WidgetText>,
    contents: impl FnOnce(&mut egui::Ui),
) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let value = value.into().into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let title_width = ui.fonts(|f| {
        f.layout_no_wrap(title.to_owned(), font, theme::TEXT_PRIMARY)
            .size()
            .x
    });
    let needed = title_width + value.size().x + 52.0;
    ui.set_min_width(needed);
    let response = ui
        .menu_button(title, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            contents(ui);
        })
        .response;
    let pos =
        response.rect.right_center() - egui::vec2(26.0 + value.size().x, value.size().y / 2.0);
    ui.painter().galley(pos, value, theme::TEXT_SECONDARY);
}

fn finish_label(action: FinishAction) -> &'static str {
    match action {
        FinishAction::None => "無動作",
        FinishAction::MarkRead => "標記已讀",
        FinishAction::Recycle => "移到回收桶",
    }
}

// Never put a new recycle action in the update loop's commit slot on selection.
fn select_finish_action(
    current: FinishAction,
    selected: FinishAction,
    confirmation: &mut Option<Confirmation>,
) -> Option<FinishAction> {
    if selected == current {
        return None;
    }
    if selected == FinishAction::Recycle {
        *confirmation = Some(Confirmation::EnableRecycle);
        return None;
    }
    Some(selected)
}

fn zoom_menu(ui: &mut egui::Ui, lang: Language, fit: &mut Fit) {
    for (choice, label) in [
        (Fit::Window, "符合視窗  (1)"),
        (Fit::Width, "符合寬度  (2)"),
        (Fit::Original, "原始大小  (3)"),
    ] {
        ui.radio_value(fit, choice, tr(lang, label));
    }
    ui.separator();
    ui.label(tr(lang, "固定縮放比例"));
    egui::Grid::new("fixed-zoom").num_columns(3).show(ui, |ui| {
        for row in FIXED_ZOOM_PRESETS.chunks(3) {
            for &percent in row {
                let response = ui.selectable_value(fit, Fit::Fixed(percent), format!("{percent}%"));
                if percent == 100 {
                    response.on_hover_text(tr(lang, "100%（重設倍率）"));
                }
            }
            ui.end_row();
        }
    });
}

impl App {
    pub(super) fn view_menu(
        &mut self,
        ui: &mut egui::Ui,
        can_jump: bool,
        show_info: &mut bool,
        toggle_fullscreen: &mut bool,
    ) {
        let lang = self.state.language;
        top_menu(ui, tr(lang, "檢視"), |ui| {
            if ui.button(tr(lang, "全螢幕  (F11)")).clicked() {
                *toggle_fullscreen = true;
                ui.close_menu();
            }
            if ui
                .checkbox(&mut self.show_sidebar, tr(lang, "顯示側邊欄"))
                .changed()
            {
                self.state.show_sidebar = Some(self.show_sidebar);
                self.state.save();
            }
            ui.checkbox(show_info, tr(lang, "顯示檔案資訊  (I)"));
            ui.separator();
            let jump = egui::Button::new(tr(lang, "跳到頁面…"))
                .shortcut_text(ui.ctx().format_shortcut(&page_jump::SHORTCUT));
            if ui.add_enabled(can_jump, jump).clicked() {
                self.open_page_jump();
                ui.close_menu();
            }
            let paged = !self.continuous_reading || self.book.is_none();
            ui.add_enabled(
                paged,
                egui::Checkbox::new(&mut self.spread, tr(lang, "雙頁並排  (S)")),
            );
            let mode = if self.continuous_reading {
                "直向連續"
            } else if !self.spread {
                "單頁"
            } else if self.rtl {
                "雙頁・右至左"
            } else {
                "雙頁・左至右"
            };
            submenu(ui, tr(lang, "閱讀模式與排列"), tr(lang, mode), |ui| {
                for (continuous, label) in [(false, "逐頁閱讀"), (true, "直向連續捲動")] {
                    if ui
                        .radio(self.continuous_reading == continuous, tr(lang, label))
                        .clicked()
                    {
                        self.set_continuous_reading(continuous, ui.ctx());
                        ui.close_menu();
                    }
                }
                ui.separator();
                ui.add_enabled(
                    paged,
                    egui::Checkbox::new(&mut self.cover_alone, tr(lang, "封面單獨顯示  (C)")),
                );
                ui.add_enabled(
                    paged,
                    egui::Checkbox::new(&mut self.rtl, tr(lang, "雙頁由右至左排列  (R)")),
                );
                ui.separator();
                if ui
                    .add_enabled(
                        self.book.is_some(),
                        egui::Button::new(format!("{}…", tr(lang, "重設此作品閱讀設定"))),
                    )
                    .clicked()
                {
                    self.menu_confirmation = self.book_path.clone().map(Confirmation::ResetBook);
                    ui.close_menu();
                }
            });
            ui.separator();
            let zoom = if !paged {
                tr(lang, "寬度").to_owned()
            } else {
                self.fit.label(lang)
            };
            ui.add_enabled_ui(paged, |ui| {
                submenu(ui, tr(lang, "頁面縮放"), &zoom, |ui| {
                    zoom_menu(ui, lang, &mut self.fit)
                });
            });
            ui.add_enabled_ui(self.book.is_some() && self.video_player.is_none(), |ui| {
                submenu(
                    ui,
                    tr(lang, "旋轉頁面"),
                    &format!("{}°", self.rotation.degrees()),
                    |ui| {
                        for (rotation, label) in [
                            (self.rotation.left(), "向左旋轉 90°"),
                            (self.rotation.right(), "向右旋轉 90°"),
                            (Default::default(), "重設旋轉"),
                        ] {
                            if ui.button(tr(lang, label)).clicked() {
                                self.rotation = rotation;
                                ui.close_menu();
                            }
                        }
                    },
                );
            });
            let n = [
                self.trim_margins,
                self.image.auto_tone.brightness,
                self.image.auto_tone.contrast,
                self.image.reduce_moire != crate::halftone::Mode::Off,
                self.image.auto_tone.gamma != Gamma::Neutral,
            ]
            .into_iter()
            .filter(|on| *on)
            .count();
            let effects = if n == 0 {
                tr(lang, "全部關閉").to_owned()
            } else {
                tr(lang, "{n} 項開啟").replace("{n}", &n.to_string())
            };
            submenu(ui, tr(lang, "影像調整"), &effects, |ui| {
                ui.checkbox(&mut self.trim_margins, tr(lang, "自動裁白邊"));
                ui.checkbox(&mut self.image.auto_tone.brightness, tr(lang, "自動亮度"));
                ui.checkbox(&mut self.image.auto_tone.contrast, tr(lang, "自動對比"));
                use crate::halftone::Mode;
                submenu(
                    ui,
                    tr(lang, "抑制漫畫摩爾紋"),
                    tr(lang, self.image.reduce_moire.label()),
                    |ui| {
                        for mode in [Mode::Off, Mode::Fixed, Mode::Adaptive] {
                            if ui
                                .radio_value(
                                    &mut self.image.reduce_moire,
                                    mode,
                                    tr(lang, mode.label()),
                                )
                                .clicked()
                            {
                                ui.close_menu();
                            }
                        }
                    },
                );
                ui.separator();
                ui.label(tr(lang, "Gamma（1.00 為原始值）"));
                ui.horizontal(|ui| {
                    for preset in Gamma::PRESETS {
                        ui.selectable_value(
                            &mut self.image.auto_tone.gamma,
                            preset,
                            preset.label(),
                        );
                    }
                });
            });
            ui.separator();
            let label = match self.state.thumbnail_mode {
                ThumbnailMode::Standard => "一般模式",
                ThumbnailMode::Compact => "緊密模式",
            };
            submenu(ui, tr(lang, "縮圖模式"), tr(lang, label), |ui| {
                for (mode, label) in [
                    (ThumbnailMode::Standard, "一般模式"),
                    (ThumbnailMode::Compact, "緊密模式"),
                ] {
                    let choice =
                        ui.radio_value(&mut self.state.thumbnail_mode, mode, tr(lang, label));
                    if choice.changed() {
                        self.scroll_to_selected |= self.selected_thumb.is_some();
                        self.save_due = Some(Instant::now() + Duration::from_secs(1));
                    }
                    if choice.clicked() {
                        ui.close_menu();
                    }
                }
            });
        });
    }

    pub(super) fn settings_menu(
        &mut self,
        ui: &mut egui::Ui,
        finish_action: &mut Option<FinishAction>,
    ) {
        let lang = self.state.language;
        top_menu(ui, tr(lang, "設定"), |ui| {
            ui.colored_label(theme::ACCENT_TEXT, tr(lang, "閱讀行為"));
            let paged = !self.continuous_reading || self.book.is_none();
            let mouse = if !paged {
                "依點擊位置"
            } else if self.state.mouse_left_button_next {
                "左鍵下一頁"
            } else {
                "左鍵上一頁"
            };
            ui.add_enabled_ui(paged, |ui| {
                submenu(ui, tr(lang, "滑鼠翻頁按鍵"), tr(lang, mouse), |ui| {
                    for (next, label) in [
                        (false, "左鍵上一頁、右鍵下一頁"),
                        (true, "左鍵下一頁、右鍵上一頁"),
                    ] {
                        let option = ui.radio_value(
                            &mut self.state.mouse_left_button_next,
                            next,
                            tr(lang, label),
                        );
                        if option.changed() {
                            self.save_due = Some(Instant::now() + Duration::from_secs(1));
                        }
                        if option.clicked() {
                            ui.close_menu();
                        }
                    }
                });
            })
            .response
            .on_disabled_hover_text(tr(lang, "左鍵點畫面上半區回上一頁，下半區到下一頁"));
            let action_label = |action| {
                let text = egui::RichText::new(tr(lang, finish_label(action)));
                if action == FinishAction::Recycle {
                    text.color(WARNING)
                } else {
                    text
                }
            };
            submenu(
                ui,
                tr(lang, "讀完換作品時"),
                action_label(self.state.finish_action),
                |ui| {
                    for action in [
                        FinishAction::None,
                        FinishAction::MarkRead,
                        FinishAction::Recycle,
                    ] {
                        let current = self.state.finish_action == action;
                        if ui.radio(current, action_label(action)).clicked() {
                            *finish_action = select_finish_action(
                                self.state.finish_action,
                                action,
                                &mut self.menu_confirmation,
                            );
                            ui.close_menu();
                        }
                    }
                },
            );
            ui.separator();
            ui.colored_label(theme::ACCENT_TEXT, tr(lang, "畫質與效能"));
            let filter = match self.image.resampling {
                Resampling::Linear => tr(lang, "雙線性"),
                Resampling::Bicubic => "Bicubic",
                Resampling::Lanczos3 => "Lanczos3",
            };
            submenu(ui, tr(lang, "縮放演算法"), filter, |ui| {
                for (filter, label) in [
                    (Resampling::Linear, "雙線性（快速）"),
                    (Resampling::Bicubic, "雙三次（Bicubic）"),
                    (Resampling::Lanczos3, "Lanczos3"),
                ] {
                    if ui
                        .radio_value(&mut self.image.resampling, filter, tr(lang, label))
                        .clicked()
                    {
                        ui.close_menu();
                    }
                }
            });
            let ahead = tr(lang, "{n} 頁").replace("{n}", &self.state.prefetch_pages().to_string());
            submenu(ui, tr(lang, "預讀頁數"), ahead, |ui| {
                for count in PREFETCH_OPTIONS {
                    if ui
                        .radio(self.state.prefetch_pages() == count, count.to_string())
                        .clicked()
                    {
                        self.state.prefetch_pages = Some(count);
                        self.state.save();
                        ui.ctx().request_repaint();
                        ui.close_menu();
                    }
                }
            });
            let capacity = self.thumb_worker_capacity;
            let workers = if self.state.thumbnail_workers.is_some() {
                self.state.thumbnail_worker_count(capacity).to_string()
            } else {
                tr(lang, "自動").to_owned()
            };
            submenu(ui, tr(lang, "縮圖工作執行緒"), workers, |ui| {
                let previous = self.state.thumbnail_workers;
                if ui
                    .selectable_label(
                        previous.is_none(),
                        format!("{}  ({capacity})", tr(lang, "自動（全速）")),
                    )
                    .clicked()
                {
                    self.state.thumbnail_workers = None;
                }
                ui.label(tr(lang, "自訂執行緒數"));
                ui.spacing_mut().slider_width = 86.0;
                let mut count = self.state.thumbnail_worker_count(capacity);
                if ui
                    .add_enabled(capacity > 1, egui::Slider::new(&mut count, 1..=capacity))
                    .changed()
                {
                    self.state.thumbnail_workers = Some(count);
                }
                if self.state.thumbnail_workers != previous {
                    self.job_queue
                        .set_worker_limit(self.state.thumbnail_worker_count(capacity));
                    self.save_due = Some(Instant::now() + Duration::from_secs(1));
                }
            });
            ui.separator();
            let title = if lang == Language::English {
                "Language".to_owned()
            } else {
                format!("{} / Language", tr(lang, "語言"))
            };
            let languages = [
                Language::TraditionalChinese,
                Language::SimplifiedChinese,
                Language::English,
                Language::Japanese,
            ];
            let native_name = |language: Language| match language {
                Language::TraditionalChinese => "繁體中文",
                Language::SimplifiedChinese => "简体中文",
                Language::English => "English",
                Language::Japanese => "日本語",
            };
            submenu(ui, &title, native_name(lang), |ui| {
                for (language, localized) in languages.into_iter().zip(lang.language_names()) {
                    if ui
                        .radio_value(&mut self.state.language, language, native_name(language))
                        .on_hover_text(localized)
                        .clicked()
                    {
                        ui.close_menu();
                    }
                }
            });
        });
    }

    pub(super) fn settings_open(&self) -> bool {
        self.about_open || self.playback_settings_open || self.menu_confirmation.is_some()
    }

    pub(super) fn confirm_menu_action(
        &mut self,
        ctx: &egui::Context,
        finish_action: &mut Option<FinishAction>,
    ) {
        let Some(action) = self.menu_confirmation.as_ref() else {
            return;
        };
        let lang = self.state.language;
        let (title, body, accept) = match action {
            Confirmation::EnableRecycle => (
                "讀完換作品時",
                "每頁都看過並從末頁切換到下一部作品後，整部作品及附帶檔案都會移到回收桶。要啟用此設定嗎？",
                "啟用",
            ),
            Confirmation::ResetBook(path) => {
                if self.book_path.as_ref() != Some(path) || self.book.is_none() {
                    self.menu_confirmation = None;
                    return;
                }
                (
                    "重設此作品閱讀設定",
                    "要恢復預設閱讀設定並清除此作品的手動配對嗎？",
                    "重設",
                )
            }
        };
        theme::paint_modal_backdrop(ctx, "reader-confirm-backdrop");
        let mut open = true;
        let mut confirmed = false;
        egui::Window::new(tr(lang, title))
            .id(egui::Id::new("reader-confirm"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .frame(theme::modal_window_frame(ctx))
            .fade_in(false)
            .show(ctx, |ui| {
                ui.set_width(355.0);
                ui.label(tr(lang, body));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(tr(lang, "取消")).clicked() {
                        open = false;
                    }
                    confirmed = ui
                        .button(egui::RichText::new(tr(lang, accept)).color(WARNING))
                        .clicked();
                });
            });
        if confirmed {
            match action {
                Confirmation::EnableRecycle => *finish_action = Some(FinishAction::Recycle),
                Confirmation::ResetBook(_) => self.reset_book_preferences(ctx),
            }
        }
        if confirmed || !open {
            self.menu_confirmation = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_recycle_selections_require_confirmation() {
        let actions = [
            FinishAction::None,
            FinishAction::MarkRead,
            FinishAction::Recycle,
        ];
        for current in actions {
            for selected in actions {
                let mut prompt = None;
                let result = select_finish_action(current, selected, &mut prompt);
                let must_confirm = selected == FinishAction::Recycle && current != selected;
                assert_eq!(
                    matches!(prompt, Some(Confirmation::EnableRecycle)),
                    must_confirm
                );
                assert!(result == (current != selected && !must_confirm).then_some(selected));
            }
        }
    }
}
