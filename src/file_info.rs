use std::fs;
use std::path::Path;
use std::time::SystemTime;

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
