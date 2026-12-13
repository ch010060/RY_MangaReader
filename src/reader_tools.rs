// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{DecodedPage, Fit, Rotation};
use eframe::egui::{self, Pos2, Rect, Vec2};

// Fractions of the retained texture, clockwise from the top. These stay valid
// through texture downsizing, manual regrouping and changes of reading direction.
#[derive(Clone, Copy, Default)]
pub(super) struct Trim {
    removed: [f32; 4],
    white: [f32; 4],
}

#[derive(Clone, Copy)]
pub(super) struct PageGeometry {
    pub size: Vec2,
    pub texture_size: Vec2,
    pub offset: Vec2,
}

impl PageGeometry {
    pub fn uv(self) -> Rect {
        let u = -self.offset.x / self.texture_size.x;
        Rect::from_min_size(
            egui::pos2(u, 0.0),
            egui::vec2(self.size.x / self.texture_size.x, 1.0),
        )
    }

    pub fn single(size: Vec2) -> Self {
        Self {
            size,
            texture_size: size,
            offset: Vec2::ZERO,
        }
    }
}

// Both prefetch and paint supply pages in visual order, with rotation already
// applied to the sizes. A cover or a landscape page keeps its own crop.
pub(super) fn page_geometry(
    fit: Fit,
    rotation: Rotation,
    mut pages: impl Iterator<Item = (Vec2, Trim)>,
) -> impl Iterator<Item = PageGeometry> + Clone {
    let pair = match (pages.next(), pages.next()) {
        (Some(a), Some(b)) => [a, b],
        (single, _) => {
            return [single.map(|(size, _)| PageGeometry::single(size)), None]
                .into_iter()
                .flatten()
        }
    };
    // Align by the original paper, not the height of the ink. Keep enough
    // white space on BOTH pages to include every mark on either page.
    let edges = pair.map(|(_, mut trim)| {
        let turns = usize::from(rotation.degrees() / 90);
        trim.removed.rotate_right(turns);
        trim.white.rotate_right(turns);
        trim
    });
    let full = [0, 1].map(|i| pair[i].0.y * (1.0 + edges[i].removed[0] + edges[i].removed[2]));
    let fraction = |i: usize, side: usize| edges[i].removed[side] * pair[i].0.y / full[i];
    let top = fraction(0, 0).min(fraction(1, 0));
    let bottom = fraction(0, 2).min(fraction(1, 2));
    [0, 1]
        .map(|i| {
            let height = match fit {
                Fit::Window | Fit::Width => full[0].max(full[1]),
                Fit::Original | Fit::Fixed(_) => full[i],
            };
            let texture_size = pair[i].0 * (height / full[i]);
            // Only remove proven white padding on the two facing edges.
            let gutter = texture_size.x * edges[i].white[if i == 0 { 1 } else { 3 }];
            Some(PageGeometry {
                size: egui::vec2(texture_size.x - gutter, height * (1.0 - top - bottom)),
                texture_size,
                offset: egui::vec2(
                    if i == 0 { 0.0 } else { -gutter },
                    height * (fraction(i, 0) - top),
                ),
            })
        })
        .into_iter()
        .flatten()
}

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
    let top = rows().take(h / 5).take_while(blank).count();
    let bottom = rows().rev().take(h / 5).take_while(blank).count();
    let column = |x: &usize| rows().all(|row| white(row[*x]));
    let left = (0..w / 5).take_while(column).count();
    let right = (0..w).rev().take(w / 5).take_while(column).count();
    if left + right + top + bottom == 0 || image.pixels.iter().copied().all(white) {
        return;
    }
    let blank = [top, right, bottom, left];
    let [top, right, bottom, left] = blank.map(|v| v.saturating_sub(pad));
    let width = w - left - right;
    let height = h - top - bottom;
    let fraction = |[t, r, b, l]: [usize; 4]| {
        [
            t as f32 / height as f32,
            r as f32 / width as f32,
            b as f32 / height as f32,
            l as f32 / width as f32,
        ]
    };
    page.trim = Trim {
        removed: fraction([top, right, bottom, left]),
        white: fraction(blank.map(|v| v.min(pad))),
    };
    if width == w && height == h {
        return;
    }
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
            adaptive: None,
            frames: vec![(image, std::time::Duration::ZERO)],
            file_info: Default::default(),
            preview_only: false,
            original_size: None,
            uncropped_size: None,
            trim: Trim::default(),
        }
    }

    #[test]
    fn pairs_fit_to_equal_height_without_distorting_or_changing_fixed_zoom() {
        let pages = [vec2(600., 900.), vec2(1000., 1800.)];
        for fit in [Fit::Window, Fit::Width, Fit::Original, Fit::Fixed(120)] {
            let mut layout = page_geometry(
                fit,
                Rotation::default(),
                pages.into_iter().map(|size| (size, Trim::default())),
            );
            let a = layout.next().unwrap();
            let b = layout.next().unwrap();
            assert_eq!(b.size, pages[1]);
            assert_eq!(
                a.size,
                match fit {
                    Fit::Window | Fit::Width => pages[0] * 2.0,
                    _ => pages[0],
                }
            );
            assert_eq!(a.size, a.texture_size);
            assert_eq!(b.size, b.texture_size);
        }
    }

    #[test]
    fn pairs_share_vertical_crop_and_remove_only_blank_inner_padding() {
        let mut normal = sample();
        let mut marked = sample();
        marked.frames[0].0[(0, 5)] = Color32::BLACK;
        trim_white_margins(&mut normal);
        trim_white_margins(&mut marked);
        let sizes = |p: &DecodedPage| {
            let [w, h] = p.frames[0].0.size;
            (vec2(w as f32, h as f32), p.trim)
        };
        let a = sizes(&normal);
        let b = sizes(&marked);
        let measure = |pair: [_; 2], rotation| {
            let mut geom = page_geometry(Fit::Window, rotation, pair.into_iter());
            [geom.next().unwrap(), geom.next().unwrap()]
        };
        let [left, right] = measure([a, b], Rotation::default());
        // Original y=30 maps to y=28 on both halves; the mark at x=0 survives.
        assert!((left.offset.y + 3.0 - 28.0).abs() < 0.001);
        assert_eq!(right.offset, Vec2::ZERO);
        assert_eq!(left.size.y, right.size.y);
        assert!((left.size.x - 163.0).abs() < 0.001);
        assert!((right.size.x - b.0.x).abs() < 0.001);
        // Regrouping and rotation change which edges meet, without decoding again.
        let [left, right] = measure([b, a], Rotation::default());
        assert!((left.size.x - (b.0.x - 3.0)).abs() < 0.001);
        assert!((right.offset.x + 3.0).abs() < 0.001);
        let [left, _] = measure([b, a], Rotation::default().right().right());
        assert!((left.size.x - b.0.x).abs() < 0.001);
        let single = page_geometry(Fit::Window, Rotation::default(), [a].into_iter())
            .next()
            .unwrap();
        assert_eq!(single.size, a.0);
        assert_eq!(single.offset, Vec2::ZERO);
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
