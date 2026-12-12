// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use eframe::egui;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

// 4-tier dark surface hierarchy (shared identically on Windows and macOS)
pub(crate) const CANVAS_READ: egui::Color32 = egui::Color32::from_rgb(14, 16, 20);
pub(crate) const CANVAS_BROWSE: egui::Color32 = egui::Color32::from_rgb(17, 20, 26);
// Near-black grays can visibly pulse on OLED displays with variable refresh.
// Keep the fullscreen reading margins and page picker at the same black level.
pub(crate) const CANVAS_FULLSCREEN: egui::Color32 = egui::Color32::BLACK;
pub(crate) const SURFACE_SIDEBAR: egui::Color32 = egui::Color32::from_rgb(22, 25, 32);
pub(crate) const SURFACE_CHROME: egui::Color32 = egui::Color32::from_rgb(30, 34, 43);
pub(crate) const SURFACE_CARD: egui::Color32 = egui::Color32::from_rgb(27, 32, 41);
pub(crate) const SURFACE_CONTROL: egui::Color32 = egui::Color32::from_rgb(37, 43, 55);
pub(crate) const SURFACE_HOVER: egui::Color32 = egui::Color32::from_rgb(43, 50, 64);
pub(crate) const SURFACE_ACTIVE: egui::Color32 = egui::Color32::from_rgb(52, 60, 77);
pub(crate) const SURFACE_INPUT: egui::Color32 = egui::Color32::from_rgb(18, 21, 28);

// Borders
pub(crate) const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(40, 47, 61);
pub(crate) const BORDER_CONTROL: egui::Color32 = egui::Color32::from_rgb(52, 60, 77);
pub(crate) const BORDER_STRONG: egui::Color32 = egui::Color32::from_rgb(70, 80, 102);

// Typography
pub(crate) const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(230, 234, 242);
pub(crate) const TEXT_SECONDARY: egui::Color32 = egui::Color32::from_rgb(148, 163, 184);
pub(crate) const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(112, 124, 144);

// Single unified accent palette
pub(crate) const ACCENT: egui::Color32 = egui::Color32::from_rgb(79, 140, 255);
pub(crate) const ACCENT_TEXT: egui::Color32 = egui::Color32::from_rgb(147, 197, 253);
pub(crate) const ACCENT_SELECTION_BG: egui::Color32 = egui::Color32::from_rgb(56, 102, 184);

#[inline]
pub(crate) fn accent_soft() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(79, 140, 255, 26)
}

#[inline]
pub(crate) fn accent_border() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(79, 140, 255, 215)
}

// Semantic accents (badges, folders, errors)
#[inline]
pub(crate) fn read_badge_bg() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(16, 120, 78, 224)
}

#[inline]
pub(crate) fn read_badge_border() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(110, 231, 183, 104)
}

pub(crate) const READ_BADGE_TEXT: egui::Color32 = egui::Color32::from_rgb(236, 253, 245);
pub(crate) const FOLDER_TAB: egui::Color32 = egui::Color32::from_rgb(42, 38, 30);
pub(crate) const FOLDER_BG: egui::Color32 = egui::Color32::from_rgb(23, 26, 33);
pub(crate) const FOLDER_ACCENT: egui::Color32 = egui::Color32::from_rgb(212, 166, 87);

#[inline]
pub(crate) fn folder_border() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(212, 166, 87, 125)
}

#[inline]
pub(crate) fn badge_bg() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(14, 16, 20, 210)
}

#[inline]
pub(crate) fn badge_border() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 32)
}
pub(crate) const BADGE_ARCHIVE: egui::Color32 = egui::Color32::from_rgb(147, 197, 253);
pub(crate) const BADGE_PDF: egui::Color32 = egui::Color32::from_rgb(252, 165, 165);
pub(crate) const BADGE_VIDEO: egui::Color32 = egui::Color32::from_rgb(196, 181, 253);
pub(crate) const ERROR_FG: egui::Color32 = egui::Color32::from_rgb(248, 113, 113);

// Geometry
pub(crate) const ROUNDING_CONTROL: f32 = 5.0;
pub(crate) const ROUNDING_CARD: f32 = 8.0;
pub(crate) const ROUNDING_WINDOW: f32 = 10.0;
pub(crate) const SCROLLBAR_WIDTH: f32 = 8.0;

pub(crate) fn chrome_bar_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(SURFACE_CHROME)
        .inner_margin(egui::Margin::symmetric(8.0, 4.0))
}

pub(crate) fn sidebar_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(SURFACE_SIDEBAR)
        .inner_margin(egui::Margin::symmetric(8.0, 8.0))
}

pub(crate) fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = SURFACE_SIDEBAR;
    visuals.window_fill = SURFACE_CHROME;
    visuals.window_stroke = egui::Stroke::new(1.0_f32, BORDER_CONTROL);
    visuals.window_rounding = egui::Rounding::same(ROUNDING_WINDOW);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 6.0),
        blur: 18.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(120),
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 4.0),
        blur: 12.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(110),
    };
    visuals.menu_rounding = egui::Rounding::same(6.0);
    visuals.extreme_bg_color = SURFACE_INPUT;
    visuals.faint_bg_color = SURFACE_CARD;
    visuals.code_bg_color = SURFACE_INPUT;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.warn_fg_color = FOLDER_ACCENT;
    visuals.error_fg_color = ERROR_FG;
    visuals.hyperlink_color = ACCENT_TEXT;
    visuals.selection = egui::style::Selection {
        bg_fill: ACCENT_SELECTION_BG,
        stroke: egui::Stroke::new(1.0_f32, ACCENT_TEXT),
    };
    visuals.slider_trailing_fill = true;
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);

    let control_rounding = egui::Rounding::same(ROUNDING_CONTROL);

    visuals.widgets.noninteractive.bg_fill = SURFACE_SIDEBAR;
    visuals.widgets.noninteractive.weak_bg_fill = SURFACE_SIDEBAR;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_SECONDARY);
    visuals.widgets.noninteractive.rounding = control_rounding;

    visuals.widgets.inactive.bg_fill = SURFACE_CONTROL;
    visuals.widgets.inactive.weak_bg_fill = SURFACE_CONTROL;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_CONTROL);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.rounding = control_rounding;

    visuals.widgets.hovered.bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.hovered.rounding = control_rounding;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = SURFACE_ACTIVE;
    visuals.widgets.active.weak_bg_fill = SURFACE_ACTIVE;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.active.rounding = control_rounding;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = SURFACE_HOVER;
    visuals.widgets.open.weak_bg_fill = SURFACE_HOVER;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, accent_border());
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.open.rounding = control_rounding;

    style.visuals = visuals;

    style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.menu_margin = egui::Margin::same(6.0);
    style.spacing.window_margin = egui::Margin::same(12.0);
    style.spacing.interact_size = egui::vec2(36.0, 22.0);
    style.spacing.slider_rail_height = 5.0;
    style.spacing.scroll.bar_width = SCROLLBAR_WIDTH;
    style.spacing.scroll.floating = true;
    style.spacing.scroll.bar_inner_margin = 3.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.foreground_color = false;

    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(11.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(13.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(15.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new(13.0, egui::FontFamily::Monospace),
    );

    ctx.set_style_of(egui::Theme::Dark, style);
}

pub(crate) fn apply_page_scrollbar_style(ui: &mut egui::Ui) -> Arc<egui::Style> {
    let previous = ui.style().clone();
    let style = ui.style_mut();
    style.spacing.scroll.floating = false;
    style.spacing.scroll.bar_width = SCROLLBAR_WIDTH;
    style.spacing.scroll.bar_inner_margin = 3.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.foreground_color = false;
    style.visuals.extreme_bg_color = egui::Color32::from_rgb(20, 24, 31);
    style.visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(66, 75, 94);
    style.visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(98, 111, 136);
    style.visuals.widgets.active.bg_fill = ACCENT;
    previous
}

pub(crate) fn paint_toast(ctx: &egui::Context, message: &str, alpha: f32, fullscreen: bool) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 || message.is_empty() {
        return;
    }
    let y_offset = if fullscreen { -24.0 } else { -46.0 };
    egui::Area::new(egui::Id::new("ry-toast-notice"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, y_offset))
        .interactable(false)
        .movable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let bg = egui::Color32::from_rgba_unmultiplied(
                SURFACE_CHROME.r(),
                SURFACE_CHROME.g(),
                SURFACE_CHROME.b(),
                (238.0 * alpha) as u8,
            );
            let border = egui::Color32::from_rgba_unmultiplied(
                ACCENT.r(),
                ACCENT.g(),
                ACCENT.b(),
                (140.0 * alpha) as u8,
            );
            let fg = egui::Color32::from_rgba_unmultiplied(
                TEXT_PRIMARY.r(),
                TEXT_PRIMARY.g(),
                TEXT_PRIMARY.b(),
                (255.0 * alpha) as u8,
            );
            egui::Frame::none()
                .fill(bg)
                .stroke(egui::Stroke::new(1.0_f32, border))
                .rounding(egui::Rounding::same(16.0))
                .inner_margin(egui::Margin::symmetric(14.0, 6.0))
                .shadow(egui::epaint::Shadow {
                    offset: egui::vec2(0.0, 4.0),
                    blur: 14.0,
                    spread: 0.0,
                    color: egui::Color32::from_black_alpha((120.0 * alpha) as u8),
                })
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(message).size(12.5).color(fg));
                });
        });
}

pub(crate) fn paint_modal_backdrop(ctx: &egui::Context, id: &str) {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new(id))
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
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(128));
        });
}

pub(crate) fn modal_window_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::window(&ctx.style())
        .fill(SURFACE_CHROME)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_CONTROL))
        .rounding(egui::Rounding::same(ROUNDING_WINDOW))
        .inner_margin(egui::Margin::same(16.0))
}

pub(crate) fn primary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE))
        .fill(ACCENT)
        .stroke(egui::Stroke::new(1.0_f32, ACCENT))
        .rounding(egui::Rounding::same(ROUNDING_CONTROL))
}

/// Split a directory path into clickable `(label, full_path)` breadcrumb segments.
/// Works consistently for Windows drive/UNC paths and Unix/macOS paths.
pub(crate) fn path_breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut segments = Vec::new();
    let mut acc = PathBuf::new();
    let mut has_prefix = false;

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                acc.push(component.as_os_str());
                has_prefix = true;
                let label = prefix.as_os_str().to_string_lossy().into_owned();
                segments.push((label, acc.clone()));
            }
            Component::RootDir => {
                acc.push(component.as_os_str());
                if has_prefix {
                    if let Some((_, last_path)) = segments.last_mut() {
                        *last_path = acc.clone();
                    }
                } else {
                    segments.push(("/".to_owned(), acc.clone()));
                }
            }
            Component::Normal(part) => {
                acc.push(part);
                segments.push((part.to_string_lossy().into_owned(), acc.clone()));
            }
            Component::CurDir | Component::ParentDir => {
                acc.push(component.as_os_str());
                segments.push((
                    component.as_os_str().to_string_lossy().into_owned(),
                    acc.clone(),
                ));
            }
        }
    }

    if segments.is_empty() && !path.as_os_str().is_empty() {
        segments.push((path.display().to_string(), path.to_path_buf()));
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_configures_surface_hierarchy_and_typography() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        let style = ctx.style();
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(style.visuals.panel_fill, SURFACE_SIDEBAR);
        assert_eq!(style.visuals.window_fill, SURFACE_CHROME);
        assert_eq!(style.visuals.selection.bg_fill, ACCENT_SELECTION_BG);
        assert!(style.visuals.slider_trailing_fill);
        assert_eq!(
            style.visuals.interact_cursor,
            Some(egui::CursorIcon::PointingHand)
        );
        assert_eq!(style.spacing.scroll.bar_width, SCROLLBAR_WIDTH);
        assert!(
            style.text_styles[&egui::TextStyle::Heading].size
                > style.text_styles[&egui::TextStyle::Body].size
        );
        assert!(
            style.text_styles[&egui::TextStyle::Body].size
                > style.text_styles[&egui::TextStyle::Small].size
        );
    }

    #[test]
    fn dark_theme_stays_locked_under_light_system_theme() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        let input = egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            assert_eq!(ctx.theme(), egui::Theme::Dark);
            assert!(ctx.style().visuals.dark_mode);
            assert_eq!(ctx.style().visuals.panel_fill, SURFACE_SIDEBAR);
        });
    }

    #[test]
    fn path_breadcrumbs_splits_unix_paths_progressively() {
        let crumbs = path_breadcrumbs(Path::new("/Users/alice/Comics/Fantasy"));
        let labels: Vec<&str> = crumbs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, vec!["/", "Users", "alice", "Comics", "Fantasy"]);
        assert_eq!(crumbs[0].1, PathBuf::from("/"));
        assert_eq!(crumbs[2].1, PathBuf::from("/Users/alice"));
        assert_eq!(crumbs[4].1, PathBuf::from("/Users/alice/Comics/Fantasy"));
    }

    #[test]
    fn toast_paints_when_visible_and_skips_when_faded() {
        let ctx = egui::Context::default();
        let visible = ctx.run(egui::RawInput::default(), |ctx| {
            paint_toast(ctx, "已清除縮圖暫存檔", 1.0, false);
        });
        assert!(!visible.shapes.is_empty());

        let hidden = ctx.run(egui::RawInput::default(), |ctx| {
            paint_toast(ctx, "已清除縮圖暫存檔", 0.0, false);
        });
        assert!(hidden.shapes.is_empty());
    }
}
