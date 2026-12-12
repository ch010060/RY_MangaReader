// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::DecodedPage;
use eframe::egui::{self, Pos2, Rect, Vec2};

// Work on the display copy before tone correction. Keep every dark mark,
// including small page numbers, and never crop more than 20% from one side.
pub(super) fn trim_white_margins(page: &mut DecodedPage) {
    let [(image, _)] = page.frames.as_mut_slice() else {
        return;
    };
    let [w, h] = image.size;
    if w < 64 || h < 64 {
        return;
    }
    let white = |p: egui::Color32| p.a() == 255 && p.r() >= 248 && p.g() >= 248 && p.b() >= 248;
    let rows = || image.pixels.chunks_exact(w);
    let blank = |row: &&[egui::Color32]| row.iter().copied().all(white);
    let pad = (w.min(h) / 100).max(3);
    let top = rows()
        .take(h / 5)
        .take_while(blank)
        .count()
        .saturating_sub(pad);
    let bottom = rows()
        .rev()
        .take(h / 5)
        .take_while(blank)
        .count()
        .saturating_sub(pad);
    let column = |x: &usize| rows().all(|row| white(row[*x]));
    let left = (0..w / 5).take_while(column).count().saturating_sub(pad);
    let right = (0..w)
        .rev()
        .take(w / 5)
        .take_while(column)
        .count()
        .saturating_sub(pad);
    if left + right + top + bottom == 0 || image.pixels.iter().copied().all(white) {
        return;
    }
    let width = w - left - right;
    let height = h - top - bottom;
    let original = page.original_size.unwrap_or(egui::vec2(w as f32, h as f32));
    page.uncropped_size = Some(original);
    if page.original_size.is_some() {
        page.original_size =
            Some(original * egui::vec2(width as f32 / w as f32, height as f32 / h as f32));
    }
    // Compact the rows in-place instead of allocating a second large buffer.
    for row in 0..height {
        let start = (row + top) * w + left;
        image.pixels.copy_within(start..start + width, row * width);
    }
    image.pixels.truncate(width * height);
    image.pixels.shrink_to_fit();
    image.size = [width, height];
}

pub(super) fn lens_rect(pointer: Pos2, visible: Rect) -> Rect {
    let size = egui::vec2(190.0, 150.0).min(visible.size());
    let place = |p: f32, min: f32, max: f32, length: f32| {
        let start = if p + 18.0 + length <= max {
            p + 18.0
        } else {
            p - 18.0 - length
        };
        start.clamp(min, (max - length).max(min))
    };
    Rect::from_min_size(
        egui::pos2(
            place(pointer.x, visible.left(), visible.right(), size.x),
            place(pointer.y, visible.top(), visible.bottom(), size.y),
        ),
        size,
    )
}

pub(super) fn needs_pan(content: Vec2, viewport: Vec2) -> bool {
    content.x > viewport.x + 0.5 || content.y > viewport.y + 0.5
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Color32};

    fn sample() -> DecodedPage {
        let mut image = egui::ColorImage::new([200, 300], Color32::WHITE);
        for y in 30..270 {
            for x in 20..180 {
                image[(x, y)] = Color32::BLACK;
            }
        }
        DecodedPage {
            frames: vec![(image, std::time::Duration::ZERO)],
            file_info: Default::default(),
            preview_only: false,
            original_size: None,
            uncropped_size: None,
        }
    }

    #[test]
    fn crop_preserves_padding_source_resolution_and_fixed_scale() {
        let mut p = sample();
        p.original_size = Some(vec2(400., 600.));
        trim_white_margins(&mut p);
        assert_eq!(p.uncropped_size, Some(vec2(400., 600.)));
        let img = &p.frames[0].0;
        assert_eq!(img.size, [166, 246]);
        assert_eq!(p.original_size, Some(vec2(332., 492.)));
        assert_eq!(img[(2, 3)], Color32::WHITE);
        assert_eq!(img[(3, 3)], Color32::BLACK);
        assert_eq!(img[(162, 242)], Color32::BLACK);
        assert_eq!(img[(162, 243)], Color32::WHITE);
    }

    #[test]
    fn crop_keeps_edge_marks_and_skips_animations_and_blank_pages() {
        let mut p = sample();
        p.frames[0].0[(2, 6)] = Color32::BLACK;
        trim_white_margins(&mut p);
        assert_eq!(p.frames[0].0[(2, 3)], Color32::BLACK);
        let mut p = sample();
        p.frames.push(p.frames[0].clone());
        trim_white_margins(&mut p);
        assert_eq!(p.frames[0].0.size, [200, 300]);
        p.frames.pop();
        p.frames[0].0.pixels.fill(Color32::WHITE);
        trim_white_margins(&mut p);
        assert_eq!(p.frames[0].0.size, [200, 300]);
    }

    #[test]
    fn lens_stays_visible_at_all_corners_and_in_small_windows() {
        let panel = Rect::from_min_size(pos2(250., 42.), vec2(900., 660.));
        for corner in [
            panel.left_top(),
            panel.left_bottom(),
            panel.right_top(),
            panel.right_bottom(),
        ] {
            let lens = lens_rect(corner, panel);
            assert!(panel.contains_rect(lens));
            assert!(!lens.contains(corner));
            assert_eq!(lens.size(), vec2(190., 150.));
        }
        let tiny = Rect::from_min_size(pos2(80., 62.), vec2(120., 50.));
        assert_eq!(lens_rect(tiny.center(), tiny), tiny);
    }

    #[test]
    fn pan_depends_on_overflow_in_either_axis() {
        let view = vec2(700., 600.);
        assert!(!needs_pan(view, view));
        assert!(!needs_pan(vec2(300., 400.), view));
        assert!(needs_pan(vec2(705., 600.), view));
        assert!(needs_pan(vec2(400., 1000.), view));
    }
}
