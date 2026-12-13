// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Optional descreening for dense, achromatic manga tones. Work on the
//! decoded display copy once so every scale and the preview see the same ink.
use eframe::egui::{Color32, ColorImage};

const TILE: usize = 16;

// A screen has frequent transitions in both axes and similar ink density
// in all four quadrants. Reject strokes, panel borders and non-opaque art.
fn is_screen(pixels: &[Color32], width: usize) -> bool {
    let mut ink = [0_u32; 4];
    let mut vertical_runs = [0_u8; TILE];
    let (mut horizontal, mut vertical) = (0_u32, 0_u32);
    for y in 0..TILE {
        let start = y * width;
        let row = &pixels[start..start + TILE];
        let mut run = 0;
        for (x, p) in row.iter().enumerate() {
            let [r, g, b, a] = p.to_array();
            if a != 255 || r.max(g).max(b) - r.min(g).min(b) > 8 {
                return false;
            }
            // Long solid black strokes are unlikely to be dots.
            run = if g < 48 { run + 1 } else { 0 };
            vertical_runs[x] = if g < 48 { vertical_runs[x] + 1 } else { 0 };
            if run >= 8 || vertical_runs[x] >= 8 {
                return false;
            }
            ink[(y / 8) * 2 + x / 8] += u32::from(g);
            if x > 0 {
                horizontal += u32::from(g.abs_diff(row[x - 1].g()) >= 48);
            }
            if y > 0 {
                vertical += u32::from(g.abs_diff(pixels[start - width + x].g()) >= 48);
            }
        }
    }
    // A 4 px pitch with 2×2 solid dots has at least 7 transitions
    // on 8 scan lines per axis, including when aligned to the tile edge.
    horizontal >= 56
        && vertical >= 56
        && ink.iter().max().unwrap() - ink.iter().min().unwrap() <= 64 * 52
}

// Return false if the reader moved away. Partial data is never published.
pub(super) fn reduce_moire(image: &mut ColorImage, wanted: &dyn Fn() -> bool) -> bool {
    let [w, h] = image.size;
    let (cols, rows) = (w / TILE, h / TILE);
    if cols < 2 || rows < 2 {
        return true;
    }
    let stride = cols + 2;
    let mut mask = vec![false; (rows + 2) * stride];
    for y in 0..rows {
        if !wanted() {
            return false;
        }
        for x in 0..cols {
            let start = (y * w + x) * TILE;
            mask[(y + 1) * stride + x + 1] = is_screen(&image.pixels[start..], w);
        }
    }
    if !mask.contains(&true) {
        return true;
    }

    // One immutable intensity plane, no second RGBA page. A normalized
    // 1-2-1 kernel reduces near-Nyquist oscillations without shifting DC.
    let gray: Vec<u8> = image.pixels.iter().map(|p| p.g()).collect();
    for ty in 0..rows {
        if !wanted() {
            return false;
        }
        for tx in 0..cols {
            let k = (ty + 1) * stride + tx + 1;
            let (left, right, top, bottom) =
                (mask[k - 1], mask[k + 1], mask[k - stride], mask[k + stride]);
            if !mask[k] || !(left || right) || !(top || bottom) {
                continue;
            }
            for y in 0..TILE {
                let dy = if y < 4 && !top {
                    y
                } else if !bottom {
                    (TILE - 1 - y).min(4)
                } else {
                    4
                };
                if dy == 0 {
                    continue;
                }
                let row = (ty * TILE + y) * w + tx * TILE;
                for x in 0..TILE {
                    let dx = if x < 4 && !left {
                        x
                    } else if !right {
                        (TILE - 1 - x).min(4)
                    } else {
                        4
                    };
                    let weight = dx.min(dy) as i32;
                    if weight == 0 {
                        continue;
                    }
                    let i = row + x;
                    let sum = |j: usize| {
                        i32::from(gray[j - 1]) + 2 * i32::from(gray[j]) + i32::from(gray[j + 1])
                    };
                    let blurred = sum(i - w) + 2 * sum(i) + sum(i + w);
                    // Feather the boundary and keep some of the original pattern.
                    let diff = ((blurred - 16 * i32::from(gray[i])) * weight * 3 + 128) >> 8;
                    let [r, g, b, _] = image.pixels[i].to_array();
                    let adjust = |v| (i32::from(v) + diff).clamp(0, 255) as u8;
                    image.pixels[i] = Color32::from_rgb(adjust(r), adjust(g), adjust(b));
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AutoTone, DecodedPage, PageEffects};
    use std::time::Duration;

    fn dots() -> ColorImage {
        let mut img = ColorImage::new([112, 112], Color32::WHITE);
        for y in 0..112 {
            for x in 0..112 {
                if x % 4 < 2 && y % 4 < 2 {
                    img[(x, y)] = Color32::BLACK;
                }
            }
        }
        img
    }

    #[test]
    fn suppresses_dense_dots_without_bleeding_into_text_color_or_alpha() {
        let mut img = dots();
        for x in 0..112 {
            for y in 0..112 {
                if y == 40 || x == 40 {
                    img[(x, y)] = Color32::BLACK;
                } else if x >= 64 && y >= 64 {
                    img[(x, y)] = if y >= 80 {
                        Color32::TRANSPARENT
                    } else {
                        Color32::RED
                    };
                }
            }
        }
        let before = img.clone();
        assert!(reduce_moire(&mut img, &|| true));
        assert!(img[(20, 20)].r() > 0 && img[(22, 22)].r() < 255);
        for y in 0..112 {
            for x in 0..112 {
                if x == 40 || y == 40 || (x >= 64 && y >= 64) {
                    assert_eq!(img[(x, y)], before[(x, y)]);
                }
            }
        }
    }

    #[test]
    fn page_effects_ignore_animation_and_stop_obsolete_work() {
        let frame = dots();
        let mut page = DecodedPage {
            frames: vec![(frame.clone(), Duration::ZERO); 2],
            file_info: Default::default(),
            preview_only: false,
            original_size: None,
            uncropped_size: None,
            trim: Default::default(),
        };
        let effects = PageEffects {
            trim_margins: false,
            tone: AutoTone::default(),
            reduce_moire: true,
        };
        assert!(effects.apply(&mut page, &|| true));
        assert!(page
            .frames
            .iter()
            .all(|(img, _)| img.pixels == frame.pixels));
        page.frames.truncate(1);
        let calls = std::cell::Cell::new(0);
        assert!(!effects.apply(&mut page, &|| {
            calls.set(calls.get() + 1);
            calls.get() < 4
        }));
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn combined_effects_use_cropped_tone_corrected_pixels() {
        let mut src = ColorImage::new([144, 144], Color32::WHITE);
        for (n, pixel) in dots().pixels.iter().enumerate() {
            src[(16 + n % 112, 16 + n / 112)] =
                Color32::from_gray(if pixel.r() == 0 { 36 } else { 155 });
        }
        let page = || DecodedPage {
            frames: vec![(src.clone(), Duration::ZERO)],
            file_info: Default::default(),
            preview_only: false,
            original_size: None,
            uncropped_size: None,
            trim: Default::default(),
        };
        let effects = PageEffects {
            trim_margins: true,
            tone: AutoTone {
                brightness: true,
                contrast: true,
                gamma: crate::image_display::Gamma::Lighter,
            },
            reduce_moire: true,
        };
        let mut actual = page();
        assert!(effects.apply(&mut actual, &|| true));
        let mut reference = page();
        crate::reader_tools::trim_white_margins(&mut reference);
        effects.tone.apply(&mut reference.frames);
        assert_ne!(actual.frames[0].0.pixels, reference.frames[0].0.pixels);
        assert!(reduce_moire(&mut reference.frames[0].0, &|| true));
        assert_eq!(actual.frames[0].0.size, [118, 118]);
        assert_eq!(actual.frames[0].0.pixels, reference.frames[0].0.pixels);
    }
}
