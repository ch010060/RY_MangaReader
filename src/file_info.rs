use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::theme;
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use eframe::egui;

#[derive(Clone, Copy, Default)]
pub struct FileInfo {
    pub bytes: Option<u64>,
    pub modified: Option<NaiveDateTime>,
    pub image_format: Option<&'static str>,
}

impl FileInfo {
    pub fn from_path(path: &Path) -> Self {
        fs::metadata(path).map_or_else(
            |_| Self::default(),
            |meta| Self {
                bytes: Some(meta.len()),
                modified: meta.modified().ok().map(local_time),
                image_format: None,
            },
        )
    }
}

pub fn local_time(time: SystemTime) -> NaiveDateTime {
    let time: DateTime<Local> = time.into();
    time.naive_local()
}

pub fn zip_time(time: zip::DateTime) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(time.year().into(), time.month().into(), time.day().into())?
        .and_hms_opt(
            time.hour().into(),
            time.minute().into(),
            time.second().into(),
        )
}

pub fn shortcut(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: egui::Key::I,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } if modifiers.is_none()
    )
}

/// Only the master preference is persisted. The pin lasts for this fullscreen session.
#[derive(Default)]
pub(crate) struct ReaderHud {
    pinned: bool,
    shown: Option<((usize, usize), f64)>,
    pointer_idle_since: Option<f64>,
}

impl ReaderHud {
    pub(crate) fn reset_page(&mut self) {
        self.shown = None;
    }

    pub(crate) fn pinned(&self) -> bool {
        self.pinned
    }

    pub(crate) fn cycle_info(&mut self, enabled: &mut bool) {
        // Auto → pin details → off → auto.
        let was_pinned = self.pinned;
        self.pinned = *enabled && !was_pinned;
        *enabled = !was_pinned;
        self.reset_page();
    }

    fn badge(
        &mut self,
        now: f64,
        enabled: bool,
        pages: Option<(usize, usize)>,
    ) -> Option<(f32, Duration)> {
        if !enabled || self.pinned {
            self.reset_page();
            return None;
        }
        let pages = pages?;
        if self.shown.map(|v| v.0) != Some(pages) {
            self.shown = Some((pages, now));
        }
        let elapsed = now - self.shown?.1;
        if elapsed < 1.0 {
            Some((1.0, Duration::from_secs_f64(1.0 - elapsed)))
        } else if elapsed < 1.15 {
            Some((((1.15 - elapsed) / 0.15) as f32, Duration::from_millis(16)))
        } else {
            None
        }
    }

    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        enabled: bool,
        pages: Option<(usize, usize)>,
        count: usize,
        blocked: bool,
        toast: bool,
    ) {
        let (now, can_hide, moved) = ctx.input(|i| {
            (
                i.time,
                i.focused && !i.pointer.any_down(),
                i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_released(),
            )
        });
        if blocked || !can_hide {
            self.pointer_idle_since = None;
        } else {
            if moved {
                self.pointer_idle_since = Some(now);
            }
            let idle = now - *self.pointer_idle_since.get_or_insert(now);
            if idle >= 2.0 {
                ctx.set_cursor_icon(egui::CursorIcon::None);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(2.0 - idle));
            }
        }
        if let (Some((first, last)), Some((opacity, next))) =
            (pages, self.badge(now, enabled, pages))
        {
            ctx.request_repaint_after(next);
            if !blocked && !toast {
                let label = if first == last {
                    format!("{} / {count}", first + 1)
                } else {
                    format!("{}–{} / {count}", first + 1, last + 1)
                };
                // Size from this page's text. Reusing a floating area's previous
                // width wraps the label when going from 9 to 10 or 99 to 100.
                let painter = ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::new("reader-page-number"),
                ));
                let color = theme::TEXT_PRIMARY.gamma_multiply(opacity);
                let text = painter.layout_no_wrap(label, egui::FontId::proportional(14.0), color);
                let size = text.size() + egui::vec2(32.0, 12.0);
                let center =
                    ctx.screen_rect().center_bottom() - egui::vec2(0.0, 24.0 + size.y * 0.5);
                painter.rect(
                    egui::Rect::from_center_size(center, size),
                    size.y * 0.5,
                    egui::Color32::from_rgba_unmultiplied(14, 16, 20, 230).gamma_multiply(opacity),
                    egui::Stroke::new(1.0_f32, theme::BORDER_STRONG.gamma_multiply(opacity)),
                );
                painter.galley(center - text.size() * 0.5, text, color);
            }
        }
    }
}

pub struct Overlay<'a> {
    pub name: &'a str,
    pub page: Option<(usize, usize)>,
    pub file: FileInfo,
    pub dimensions: Option<egui::Vec2>,
    pub zoom: Option<f32>,
}

impl Overlay<'_> {
    fn lines(&self, lang: super::Language) -> Vec<String> {
        let path = Path::new(self.name);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(self.name);
        let name = super::display_name(name);
        let title = match self.page {
            Some((index, count)) => format!("{} / {count}　{name}", index + 1),
            None => name,
        };
        let mut lines = vec![title];
        let mut file = Vec::new();
        if let Some(format) = self.file.image_format {
            file.push(format.to_uppercase());
        } else if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
            file.push(super::display_name(ext).to_uppercase());
        }
        if let Some(bytes) = self.file.bytes {
            file.push(if bytes < 1024 {
                format!("{bytes} B")
            } else {
                format!("{:.0} KiB", bytes as f64 / 1024.0)
            });
        }
        if let Some(size) = self.dimensions.filter(|size| size.x > 0.0 && size.y > 0.0) {
            file.push(format!("{:.0} × {:.0} px", size.x, size.y));
        }
        if !file.is_empty() {
            lines.push(file.join(" · "));
        }
        let mut view = Vec::new();
        if let Some(modified) = self.file.modified {
            view.push(format!(
                "{} {}",
                super::tr(lang, "修改時間"),
                modified.format("%Y-%m-%d %H:%M:%S")
            ));
        }
        if let Some(zoom) = self.zoom.filter(|zoom| zoom.is_finite() && *zoom > 0.0) {
            view.push(format!("{} {:.0}%", super::tr(lang, "縮放"), zoom * 100.0));
        }
        if !view.is_empty() {
            lines.push(view.join(" · "));
        }
        lines
    }

    pub fn paint(
        &self,
        painter: &egui::Painter,
        area: egui::Rect,
        right: bool,
        lang: super::Language,
    ) {
        let margin = egui::vec2(12.0, 12.0);
        let padding = egui::vec2(10.0, 7.0);
        let line_gap = 2.0;
        let width = (area.width() - 2.0 * (margin.x + padding.x)).min(520.0);
        if width <= 0.0 {
            return;
        }
        let rows: Vec<_> = self
            .lines(lang)
            .into_iter()
            .enumerate()
            .map(|(idx, line)| {
                let (size, color) = if idx == 0 {
                    (13.5, theme::TEXT_PRIMARY)
                } else {
                    (12.0, theme::TEXT_SECONDARY)
                };
                let mut job = egui::text::LayoutJob::simple(
                    line,
                    egui::FontId::proportional(size),
                    color,
                    width,
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                (painter.layout_job(job), color)
            })
            .collect();
        let content_width = rows.iter().map(|(row, _)| row.size().x).fold(0.0, f32::max);
        let gaps = rows.len().saturating_sub(1) as f32 * line_gap;
        let content_height = rows.iter().map(|(row, _)| row.size().y).sum::<f32>() + gaps;
        let size = egui::vec2(content_width, content_height) + padding * 2.0;
        let x = if right {
            area.right() - margin.x - size.x
        } else {
            area.left() + margin.x
        };
        let origin = egui::pos2(x, area.top() + margin.y);

        // A paint-only overlay leaves clicks, scrolling and zoom with the reader.
        let panel_rect = egui::Rect::from_min_size(origin, size);
        painter.rect_filled(
            panel_rect,
            6.0,
            egui::Color32::from_rgba_unmultiplied(14, 16, 20, 218),
        );
        painter.rect_stroke(
            panel_rect,
            6.0,
            egui::Stroke::new(
                1.0_f32,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            ),
        );
        let mut pos = origin + padding;
        for (row, color) in rows {
            let height = row.size().y;
            painter.galley(pos, row, color);
            pos.y += height + line_gap;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_digit_count_keeps_fullscreen_page_numbers_on_one_line() {
        let ctx = egui::Context::default();
        let mut hud = ReaderHud::default();
        for (first, last) in [(8, 8), (9, 9), (99, 100)] {
            let output = ctx.run(Default::default(), |ctx| {
                hud.show(ctx, true, Some((first, last)), 120, false, false);
            });
            let label = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(&t.galley),
                    _ => None,
                })
                .unwrap();
            assert_eq!(label.rows.len(), 1);
        }
    }

    #[test]
    fn fullscreen_cursor_reappears_on_motion_and_in_dialogs() {
        let mut hud = ReaderHud::default();
        let ctx = egui::Context::default();
        let mut cursor = |time, x, blocked| {
            let input = egui::RawInput {
                time: Some(time),
                events: vec![egui::Event::PointerMoved(egui::pos2(x, 40.0))],
                ..Default::default()
            };
            ctx.run(input, |ctx| hud.show(ctx, false, None, 1, blocked, false))
                .platform_output
                .cursor_icon
        };
        assert_eq!(cursor(0.0, 12.0, false), egui::CursorIcon::Default);
        assert_eq!(cursor(2.1, 12.0, false), egui::CursorIcon::None);
        assert_eq!(cursor(2.2, 48.0, false), egui::CursorIcon::Default);
        assert_eq!(cursor(4.3, 48.0, false), egui::CursorIcon::None);
        assert_eq!(cursor(4.4, 48.0, true), egui::CursorIcon::Default);
    }

    #[test]
    fn page_badge_sleeps_until_fade_then_stops_and_restarts_only_on_a_new_page() {
        let mut hud = ReaderHud::default();
        let spread = Some((7, 8));
        assert_eq!(hud.badge(0.0, true, None), None);
        assert_eq!(
            hud.badge(1.0, true, spread),
            Some((1.0, Duration::from_secs(1)))
        );
        assert!((hud.badge(2.075, true, spread).unwrap().0 - 0.5).abs() < 0.001);
        assert_eq!(hud.badge(2.2, true, spread), None);
        assert_eq!(hud.badge(9.0, true, spread), None);
        assert_eq!(hud.badge(10.0, true, Some((9, 9))).unwrap().0, 1.0);
    }

    #[test]
    fn no_page_badge_when_info_is_disabled_or_pinned() {
        let mut hud = ReaderHud::default();
        let mut enabled = false;
        assert_eq!(hud.badge(0.0, enabled, Some((0, 0))), None);
        hud.cycle_info(&mut enabled);
        assert!(enabled && !hud.pinned());
        assert!(hud.badge(1.0, enabled, Some((0, 0))).is_some());
        hud.cycle_info(&mut enabled);
        assert!(enabled && hud.pinned());
        assert_eq!(hud.badge(2.0, enabled, Some((1, 1))), None);
        hud.cycle_info(&mut enabled);
        assert!(!enabled && !hud.pinned());
        assert_eq!(hud.badge(3.0, enabled, Some((2, 2))), None);
    }

    #[test]
    fn file_info_defaults_on_and_keeps_an_explicit_off_setting() {
        use crate::State;

        assert!(State::from_text("").shows_file_info());
        let state = State::from_text("show_file_info\tfalse\n");
        assert!(!State::from_text(&state.to_text()).shows_file_info());
    }

    #[test]
    fn plain_i_toggles_once_and_preserves_modified_shortcuts() {
        let key = |modifiers, pressed, repeat| egui::Event::Key {
            key: egui::Key::I,
            physical_key: None,
            modifiers,
            pressed,
            repeat,
        };
        assert!(shortcut(&key(egui::Modifiers::NONE, true, false)));
        assert!(!shortcut(&key(egui::Modifiers::NONE, true, true)));
        assert!(!shortcut(&key(egui::Modifiers::NONE, false, false)));
        assert!(!shortcut(&key(egui::Modifiers::CTRL, true, false)));
        assert!(!shortcut(&egui::Event::Text("i".to_string())));
    }

    #[test]
    fn overlay_reports_original_dimensions_and_decoded_format() {
        let lines = Overlay {
            name: "comic/001.jpg",
            page: Some((0, 33)),
            file: FileInfo {
                bytes: Some(2_654 * 1024),
                image_format: Some("PNG"),
                ..Default::default()
            },
            dimensions: Some(egui::vec2(1426.0, 2014.0)),
            zoom: Some(0.84),
        }
        .lines(super::super::Language::TraditionalChinese);
        assert_eq!(
            lines,
            [
                "1 / 33　001.jpg",
                "PNG · 2654 KiB · 1426 × 2014 px",
                "縮放 84%",
            ]
        );
    }
}
