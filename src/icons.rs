// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{theme, EntryKind};
use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlIcon {
    PrevBook,
    PrevPage,
    NextPage,
    NextBook,
    Play,
    Pause,
    Magnifier,
    SortAsc,
    SortDesc,
}

pub(crate) fn control_has_keyboard_focus(ctx: &egui::Context) -> bool {
    let Some(focused) = ctx.memory(|memory| memory.focused()) else {
        return false;
    };
    let previous_pass = ctx.cumulative_pass_nr().saturating_sub(1);
    ctx.data(|data| {
        data.get_temp::<u64>(focused.with("owns-activation-keys"))
            .is_some_and(|pass| pass >= previous_pass)
    })
}

pub(crate) fn show_control_keyboard_focus(ui: &egui::Ui, response: &egui::Response, rounding: f32) {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.ctx().data_mut(|data| {
        data.insert_temp(response.id.with("owns-activation-keys"), pass);
    });
    paint_keyboard_focus(ui, response, rounding);
}

pub(crate) fn paint_keyboard_focus(ui: &egui::Ui, response: &egui::Response, rounding: f32) {
    if response.has_focus() && ui.is_rect_visible(response.rect) {
        ui.painter().rect_stroke(
            response.rect.shrink(1.0),
            rounding,
            egui::Stroke::new(1.5_f32, theme::ACCENT_TEXT),
        );
    }
}

pub(crate) fn icon_button(
    ui: &mut egui::Ui,
    icon: ControlIcon,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let size = egui::vec2(26.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if active {
            painter.rect_filled(rect, theme::ROUNDING_CONTROL, theme::accent_soft());
            painter.rect_stroke(
                rect,
                theme::ROUNDING_CONTROL,
                egui::Stroke::new(1.0_f32, theme::accent_border()),
            );
        } else if response.is_pointer_button_down_on() {
            painter.rect_filled(rect, theme::ROUNDING_CONTROL, theme::SURFACE_ACTIVE);
        } else if response.hovered() || response.has_focus() {
            painter.rect_filled(rect, theme::ROUNDING_CONTROL, theme::SURFACE_HOVER);
        }
        let color = if active {
            theme::ACCENT_TEXT
        } else if response.hovered() {
            egui::Color32::WHITE
        } else {
            theme::TEXT_PRIMARY
        };
        paint_control_icon(painter, rect.shrink2(egui::vec2(5.0, 3.0)), icon, color);
    }
    show_control_keyboard_focus(ui, &response, theme::ROUNDING_CONTROL);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

pub(crate) fn mode_chip(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let font_id = egui::FontId::proportional(11.5);
    let text_color = if active {
        theme::ACCENT_TEXT
    } else {
        theme::TEXT_SECONDARY
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, text_color);
    let padding = egui::vec2(7.0, 2.5);
    let size = egui::vec2(galley.size().x + padding.x * 2.0, 21.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let (fill, stroke, fg) = if active {
            (
                theme::accent_soft(),
                egui::Stroke::new(1.0_f32, theme::accent_border()),
                theme::ACCENT_TEXT,
            )
        } else if response.hovered() {
            (
                theme::SURFACE_HOVER,
                egui::Stroke::new(1.0_f32, theme::BORDER_STRONG),
                theme::TEXT_PRIMARY,
            )
        } else {
            (
                theme::SURFACE_CONTROL,
                egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE),
                theme::TEXT_SECONDARY,
            )
        };
        painter.rect_filled(rect, theme::ROUNDING_CONTROL, fill);
        painter.rect_stroke(rect, theme::ROUNDING_CONTROL, stroke);
        let pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(pos, galley, fg);
    }
    show_control_keyboard_focus(ui, &response, theme::ROUNDING_CONTROL);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

pub(crate) fn paint_control_icon(
    p: &egui::Painter,
    rect: egui::Rect,
    icon: ControlIcon,
    color: egui::Color32,
) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    let stroke = egui::Stroke::new(1.5_f32, color);

    match icon {
        ControlIcon::PrevBook => {
            let bx = c.x - r * 0.72;
            p.line_segment(
                [egui::pos2(bx, c.y - r * 0.8), egui::pos2(bx, c.y + r * 0.8)],
                stroke,
            );
            let pts = vec![
                egui::pos2(c.x + r * 0.65, c.y - r * 0.75),
                egui::pos2(c.x - r * 0.15, c.y),
                egui::pos2(c.x + r * 0.65, c.y + r * 0.75),
            ];
            p.add(egui::Shape::line(pts, stroke));
        }
        ControlIcon::PrevPage => {
            let pts = vec![
                egui::pos2(c.x + r * 0.35, c.y - r * 0.75),
                egui::pos2(c.x - r * 0.45, c.y),
                egui::pos2(c.x + r * 0.35, c.y + r * 0.75),
            ];
            p.add(egui::Shape::line(pts, stroke));
        }
        ControlIcon::NextPage => {
            let pts = vec![
                egui::pos2(c.x - r * 0.35, c.y - r * 0.75),
                egui::pos2(c.x + r * 0.45, c.y),
                egui::pos2(c.x - r * 0.35, c.y + r * 0.75),
            ];
            p.add(egui::Shape::line(pts, stroke));
        }
        ControlIcon::NextBook => {
            let pts = vec![
                egui::pos2(c.x - r * 0.65, c.y - r * 0.75),
                egui::pos2(c.x + r * 0.15, c.y),
                egui::pos2(c.x - r * 0.65, c.y + r * 0.75),
            ];
            p.add(egui::Shape::line(pts, stroke));
            let bx = c.x + r * 0.72;
            p.line_segment(
                [egui::pos2(bx, c.y - r * 0.8), egui::pos2(bx, c.y + r * 0.8)],
                stroke,
            );
        }
        ControlIcon::Play => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - r * 0.55, c.y - r * 0.8),
                    egui::pos2(c.x + r * 0.85, c.y),
                    egui::pos2(c.x - r * 0.55, c.y + r * 0.8),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        ControlIcon::Pause => {
            let bar_w = (r * 0.46).max(2.0);
            let half_h = r * 0.78;
            let left = egui::Rect::from_center_size(
                egui::pos2(c.x - r * 0.42, c.y),
                egui::vec2(bar_w, half_h * 2.0),
            );
            let right = egui::Rect::from_center_size(
                egui::pos2(c.x + r * 0.42, c.y),
                egui::vec2(bar_w, half_h * 2.0),
            );
            p.rect_filled(left, 1.0, color);
            p.rect_filled(right, 1.0, color);
        }
        ControlIcon::Magnifier => {
            let lens_c = egui::pos2(c.x - r * 0.18, c.y - r * 0.18);
            let lens_r = r * 0.62;
            p.circle_stroke(lens_c, lens_r, stroke);
            let handle_start = lens_c + egui::vec2(lens_r * 0.72, lens_r * 0.72);
            let handle_end = egui::pos2(c.x + r * 0.85, c.y + r * 0.85);
            p.line_segment([handle_start, handle_end], stroke);
        }
        ControlIcon::SortAsc => {
            let ax = c.x - r * 0.52;
            p.line_segment(
                [
                    egui::pos2(ax, c.y + r * 0.75),
                    egui::pos2(ax, c.y - r * 0.68),
                ],
                stroke,
            );
            p.add(egui::Shape::line(
                vec![
                    egui::pos2(ax - r * 0.36, c.y - r * 0.25),
                    egui::pos2(ax, c.y - r * 0.72),
                    egui::pos2(ax + r * 0.36, c.y - r * 0.25),
                ],
                stroke,
            ));
            let bx = c.x + r * 0.08;
            p.line_segment(
                [
                    egui::pos2(bx, c.y - r * 0.52),
                    egui::pos2(c.x + r * 0.85, c.y - r * 0.52),
                ],
                stroke,
            );
            p.line_segment(
                [egui::pos2(bx, c.y), egui::pos2(c.x + r * 0.65, c.y)],
                stroke,
            );
            p.line_segment(
                [
                    egui::pos2(bx, c.y + r * 0.52),
                    egui::pos2(c.x + r * 0.42, c.y + r * 0.52),
                ],
                stroke,
            );
        }
        ControlIcon::SortDesc => {
            let ax = c.x - r * 0.52;
            p.line_segment(
                [
                    egui::pos2(ax, c.y - r * 0.75),
                    egui::pos2(ax, c.y + r * 0.68),
                ],
                stroke,
            );
            p.add(egui::Shape::line(
                vec![
                    egui::pos2(ax - r * 0.36, c.y + r * 0.25),
                    egui::pos2(ax, c.y + r * 0.72),
                    egui::pos2(ax + r * 0.36, c.y + r * 0.25),
                ],
                stroke,
            ));
            let bx = c.x + r * 0.08;
            p.line_segment(
                [
                    egui::pos2(bx, c.y - r * 0.52),
                    egui::pos2(c.x + r * 0.42, c.y - r * 0.52),
                ],
                stroke,
            );
            p.line_segment(
                [egui::pos2(bx, c.y), egui::pos2(c.x + r * 0.65, c.y)],
                stroke,
            );
            p.line_segment(
                [
                    egui::pos2(bx, c.y + r * 0.52),
                    egui::pos2(c.x + r * 0.85, c.y + r * 0.52),
                ],
                stroke,
            );
        }
    }
}

pub(crate) fn paint_tree_drive_icon(p: &egui::Painter, rect: egui::Rect) {
    let body = egui::Rect::from_center_size(rect.center(), egui::vec2(14.0, 9.5));
    let stroke = egui::Stroke::new(1.2_f32, theme::TEXT_SECONDARY);
    p.rect_filled(
        body,
        2.0,
        egui::Color32::from_rgba_unmultiplied(148, 163, 184, 28),
    );
    p.rect_stroke(body, 2.0, stroke);
    p.line_segment(
        [
            egui::pos2(body.left() + 2.0, body.bottom() - 3.5),
            egui::pos2(body.right() - 2.0, body.bottom() - 3.5),
        ],
        egui::Stroke::new(0.9_f32, theme::BORDER_STRONG),
    );
    p.circle_filled(
        egui::pos2(body.right() - 3.0, body.bottom() - 1.8),
        1.1,
        theme::ACCENT,
    );
}

pub(crate) fn paint_tree_folder_icon(p: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let box_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(14.0, 11.5));
    let tab = egui::Rect::from_min_max(
        box_rect.min,
        egui::pos2(box_rect.left() + 5.8, box_rect.top() + 3.2),
    );
    let body = egui::Rect::from_min_max(
        egui::pos2(box_rect.left(), box_rect.top() + 2.2),
        box_rect.max,
    );
    let fill = egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 46);
    let stroke = egui::Stroke::new(1.2_f32, color);
    p.rect_filled(tab, 1.5, fill);
    p.rect_stroke(tab, 1.5, stroke);
    p.rect_filled(body, 2.0, fill);
    p.rect_stroke(body, 2.0, stroke);
}

pub(crate) fn paint_entry_icon(p: &egui::Painter, rect: egui::Rect, kind: EntryKind) {
    match kind {
        EntryKind::Folder => paint_tree_folder_icon(p, rect, theme::FOLDER_ACCENT),
        EntryKind::Archive => {
            let box_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(12.5, 12.5));
            let color = theme::BADGE_ARCHIVE;
            p.rect_filled(
                box_rect,
                2.0,
                egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 26),
            );
            p.rect_stroke(box_rect, 2.0, egui::Stroke::new(1.2_f32, color));
            let cx = box_rect.center().x;
            for step in 0..3 {
                let y = box_rect.top() + 2.5 + step as f32 * 3.0;
                p.line_segment(
                    [egui::pos2(cx, y), egui::pos2(cx, y + 1.5)],
                    egui::Stroke::new(1.2_f32, color),
                );
            }
            p.rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(cx, box_rect.center().y + 1.5),
                    egui::vec2(3.2, 2.8),
                ),
                0.8,
                color,
            );
        }
        EntryKind::Pdf => {
            let doc = egui::Rect::from_center_size(rect.center(), egui::vec2(11.0, 13.0));
            let color = theme::BADGE_PDF;
            p.rect_filled(
                doc,
                1.8,
                egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28),
            );
            p.rect_stroke(doc, 1.8, egui::Stroke::new(1.2_f32, color));
            p.line_segment(
                [
                    egui::pos2(doc.left() + 2.5, doc.center().y - 1.0),
                    egui::pos2(doc.right() - 2.5, doc.center().y - 1.0),
                ],
                egui::Stroke::new(1.2_f32, color),
            );
            p.line_segment(
                [
                    egui::pos2(doc.left() + 2.5, doc.center().y + 2.5),
                    egui::pos2(doc.right() - 4.0, doc.center().y + 2.5),
                ],
                egui::Stroke::new(1.2_f32, color),
            );
        }
        EntryKind::Video => {
            let frame = egui::Rect::from_center_size(rect.center(), egui::vec2(13.5, 10.5));
            let color = theme::BADGE_VIDEO;
            p.rect_filled(
                frame,
                2.0,
                egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 26),
            );
            p.rect_stroke(frame, 2.0, egui::Stroke::new(1.2_f32, color));
            let c = frame.center();
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - 2.0, c.y - 2.8),
                    egui::pos2(c.x + 3.0, c.y),
                    egui::pos2(c.x - 2.0, c.y + 2.8),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        EntryKind::Image => {
            let frame = egui::Rect::from_center_size(rect.center(), egui::vec2(13.0, 11.0));
            let color = theme::TEXT_SECONDARY;
            p.rect_stroke(frame, 2.0, egui::Stroke::new(1.15_f32, color));
            p.circle_filled(
                egui::pos2(frame.left() + 3.6, frame.top() + 3.6),
                1.1,
                color,
            );
            p.add(egui::Shape::line(
                vec![
                    egui::pos2(frame.left() + 1.8, frame.bottom() - 2.2),
                    egui::pos2(frame.left() + 5.2, frame.center().y + 0.3),
                    egui::pos2(frame.center().x + 1.2, frame.bottom() - 2.6),
                    egui::pos2(frame.right() - 3.6, frame.center().y - 0.3),
                    egui::pos2(frame.right() - 1.8, frame.bottom() - 2.2),
                ],
                egui::Stroke::new(1.1_f32, color),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_mode_chip_owns_space_and_enter() {
        for key in [egui::Key::Space, egui::Key::Enter] {
            let ctx = egui::Context::default();
            let mut chip_id = None;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    chip_id = Some(mode_chip(ui, "Fit", true, "Change fit").id);
                });
            });
            let id = chip_id.unwrap();
            assert!(!control_has_keyboard_focus(&ctx));
            ctx.memory_mut(|memory| memory.request_focus(id));

            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                assert!(ctx.input(|input| input.key_pressed(key)));
                assert!(control_has_keyboard_focus(ctx));
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(mode_chip(ui, "Fit", true, "Change fit").clicked());
                });
            });

            ctx.memory_mut(|memory| memory.surrender_focus(id));
            assert!(!control_has_keyboard_focus(&ctx));
        }
    }

    #[test]
    fn vector_controls_and_entry_icons_paint_cleanly() {
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for icon in [
                        ControlIcon::PrevBook,
                        ControlIcon::PrevPage,
                        ControlIcon::NextPage,
                        ControlIcon::NextBook,
                        ControlIcon::Play,
                        ControlIcon::Pause,
                        ControlIcon::Magnifier,
                        ControlIcon::SortAsc,
                        ControlIcon::SortDesc,
                    ] {
                        let _ = icon_button(ui, icon, false, "test");
                    }
                    let _ = mode_chip(ui, "雙頁", true, "spread");
                });
                for kind in [
                    EntryKind::Folder,
                    EntryKind::Image,
                    EntryKind::Archive,
                    EntryKind::Pdf,
                    EntryKind::Video,
                ] {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(18.0, 16.0), egui::Sense::hover());
                    paint_entry_icon(ui.painter(), rect, kind);
                }
            });
        });
        assert!(!output.shapes.is_empty());
    }
}
