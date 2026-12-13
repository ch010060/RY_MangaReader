// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Dense, achromatic manga screens. Detection runs once on the cropped,
// tone-corrected image. Fixed mode retains the original binary classifier.
use eframe::egui::{Color32, ColorImage};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Mode {
    #[default]
    Off,
    Fixed,
    Adaptive,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "false" => Some(Self::Off),
            "true" => Some(Self::Fixed),
            "adaptive" => Some(Self::Adaptive),
            _ => None,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::Off => "false",
            Self::Fixed => "true",
            Self::Adaptive => "adaptive",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "停用去網",
            Self::Fixed => "固定強度",
            Self::Adaptive => "自適應",
        }
    }
}

const TILE: usize = 16;

// Zero means rejected. In adaptive mode, score the weaker of the two axes
// and reject diagonal strokes that only alternate in one diagonal direction.
fn confidence(pixels: &[Color32], width: usize, adaptive: bool) -> u8 {
    let mut ink = [0_u32; 4];
    let mut vertical_runs = [0_u8; TILE];
    let (mut horizontal, mut vertical) = (0_u32, 0_u32);
    let (mut slash, mut backslash) = (0_u32, 0_u32);
    for y in 0..TILE {
        let start = y * width;
        let row = &pixels[start..start + TILE];
        let mut run = 0;
        for (x, p) in row.iter().enumerate() {
            let [r, g, b, a] = p.to_array();
            if a != 255 || r.max(g).max(b) - r.min(g).min(b) > 8 {
                return 0;
            }
            run = if g < 48 { run + 1 } else { 0 };
            vertical_runs[x] = if g < 48 { vertical_runs[x] + 1 } else { 0 };
            if run >= 8 || vertical_runs[x] >= 8 {
                return 0;
            }
            ink[(y / 8) * 2 + x / 8] += u32::from(g);
            if x > 0 {
                horizontal += u32::from(g.abs_diff(row[x - 1].g()) >= 48);
            }
            if y > 0 {
                let above = pixels[start - width + x].g();
                vertical += u32::from(g.abs_diff(above) >= 48);
                if adaptive && x > 0 {
                    slash += u32::from(row[x - 1].g().abs_diff(above) >= 48);
                    backslash += u32::from(pixels[start - width + x - 1].g().abs_diff(g) >= 48);
                }
            }
        }
    }
    let weaker = horizontal.min(vertical);
    if weaker < 56
        || ink.iter().max().unwrap() - ink.iter().min().unwrap() > 64 * 52
        || slash.max(backslash) > 4 * slash.min(backslash) + 16
    {
        0
    } else if adaptive {
        (136 + weaker).min(255) as u8
    } else {
        192
    }
}

// Each tile stores one confidence byte. The cleared border makes all
// neighbor lookups safe, including for images with partial edge tiles.
pub(super) struct Mask {
    scores: Vec<u8>,
    stride: usize,
}

impl Mask {
    fn detect(image: &ColorImage, adaptive: bool, wanted: &dyn Fn() -> bool) -> Option<Self> {
        let [w, h] = image.size;
        let (cols, rows) = (w / TILE, h / TILE);
        let stride = cols + 2;
        let mut candidates = vec![0; (rows + 2) * stride];
        for ty in 0..rows {
            if !wanted() {
                return None;
            }
            for tx in 0..cols {
                let start = (ty * w + tx) * TILE;
                candidates[(ty + 1) * stride + tx + 1] =
                    confidence(&image.pixels[start..], w, adaptive);
            }
        }
        if !adaptive {
            // The original filter feathers against all candidates, even isolated ones.
            return Some(Self {
                scores: candidates,
                stride,
            });
        }
        // Never progressively erode the mask while testing neighbors.
        let mut scores = vec![0; candidates.len()];
        for k in stride..scores.len() - stride {
            let center = candidates[k];
            if center == 0 {
                continue;
            }
            let sides = [
                candidates[k - 1],
                candidates[k + 1],
                candidates[k - stride],
                candidates[k + stride],
            ];
            if sides[..2] == [0, 0] || sides[2..] == [0, 0] {
                continue;
            }
            scores[k] =
                ((4 * u16::from(center) + sides.into_iter().map(u16::from).sum::<u16>() + 4) / 8)
                    as u8;
        }
        Some(Self { scores, stride })
    }

    pub fn bytes(&self) -> usize {
        self.scores.len()
    }

    fn strength(score: u8, blend: i32) -> i32 {
        let score = i32::from(score);
        ((blend * score + 127) / 255).max(((score - 192) * 192 + 31) / 63)
    }

    // Q8 blend ranges from 53% near native to 91% at half size.
    fn blend(scale: f32) -> i32 {
        136 + (96.0 * ((1.0 - scale) * 2.0).clamp(0., 1.)).round() as i32
    }

    fn filter(
        &self,
        image: &mut ColorImage,
        gray: impl Fn(usize) -> u8,
        blend: Option<i32>,
        wanted: &dyn Fn() -> bool,
    ) -> bool {
        let [w, h] = image.size;
        let stride = self.stride;
        for ty in 0..h / TILE {
            if !wanted() {
                return false;
            }
            for tx in 0..w / TILE {
                let k = (ty + 1) * stride + tx + 1;
                let score = self.scores[k];
                if score == 0 {
                    continue;
                }
                let (left, right, top, bottom) = (
                    self.scores[k - 1] != 0,
                    self.scores[k + 1] != 0,
                    self.scores[k - stride] != 0,
                    self.scores[k + stride] != 0,
                );
                if blend.is_none() && (!(left || right) || !(top || bottom)) {
                    continue;
                }
                let strength = blend.map_or(192, |b| Self::strength(score, b));
                let feather = |p: usize, lo: bool, hi: bool| {
                    let a = if lo { 4 } else { p.min(4) };
                    if hi {
                        a
                    } else {
                        a.min(TILE - 1 - p)
                    }
                };
                for y in 0..TILE {
                    let dy = feather(y, top, bottom);
                    if dy == 0 {
                        continue;
                    }
                    let row = (ty * TILE + y) * w + tx * TILE;
                    for x in 0..TILE {
                        let weight = dy.min(feather(x, left, right)) as i32;
                        if weight == 0 {
                            continue;
                        }
                        let i = row + x;
                        let sum = |j: usize| {
                            i32::from(gray(j - 1)) + 2 * i32::from(gray(j)) + i32::from(gray(j + 1))
                        };
                        let blur = sum(i - w) + 2 * sum(i) + sum(i + w);
                        let [r, g, b, _] = image.pixels[i].to_array();
                        let diff = ((blur - 16 * i32::from(g)) * strength * weight + 8192) >> 14;
                        let adjust = |v| (i32::from(v) + diff).clamp(0, 255) as u8;
                        image.pixels[i] = Color32::from_rgb(adjust(r), adjust(g), adjust(b));
                    }
                }
            }
        }
        true
    }

    pub fn render(&self, source: &ColorImage, scale: f32) -> ColorImage {
        let mut image = source.clone();
        self.filter(
            &mut image,
            |i| source.pixels[i].g(),
            Some(Self::blend(scale)),
            &|| true,
        );
        image
    }
}

// The original is the resampler's source, not an additional full-page cache.
// The initial texture is also the 1:1, magnifier and fast-turn fallback.
pub(super) struct Adaptive {
    pub source: Arc<ColorImage>,
    pub mask: Arc<Mask>,
}

pub(super) fn apply(
    image: &mut ColorImage,
    mode: Mode,
    wanted: &dyn Fn() -> bool,
) -> Result<Option<Adaptive>, ()> {
    if mode == Mode::Off || image.size.iter().any(|n| *n < 2 * TILE) {
        return Ok(None);
    }
    let mask = Mask::detect(image, mode == Mode::Adaptive, wanted).ok_or(())?;
    if !mask.scores.iter().any(|s| *s != 0) {
        return Ok(None);
    }
    if mode == Mode::Fixed {
        let gray: Vec<u8> = image.pixels.iter().map(|p| p.g()).collect();
        return mask
            .filter(image, |i| gray[i], None, wanted)
            .then_some(None)
            .ok_or(());
    }
    let source = Arc::new(image.clone());
    if !mask.filter(
        image,
        |i| source.pixels[i].g(),
        Some(Mask::blend(1.0)),
        wanted,
    ) {
        return Err(());
    }
    Ok(Some(Adaptive {
        source,
        mask: Arc::new(mask),
    }))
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
        assert!(apply(&mut img, Mode::Fixed, &|| true).is_ok());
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
            adaptive: None,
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
            reduce_moire: Mode::Fixed,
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
            adaptive: None,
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
            reduce_moire: Mode::Fixed,
        };
        let mut actual = page();
        assert!(effects.apply(&mut actual, &|| true));
        let mut reference = page();
        crate::reader_tools::trim_white_margins(&mut reference);
        effects.tone.apply(&mut reference.frames);
        assert_ne!(actual.frames[0].0.pixels, reference.frames[0].0.pixels);
        assert!(apply(&mut reference.frames[0].0, Mode::Fixed, &|| true).is_ok());
        assert_eq!(actual.frames[0].0.size, [118, 118]);
        assert_eq!(actual.frames[0].0.pixels, reference.frames[0].0.pixels);
    }

    #[test]
    fn adaptive_reuses_the_unfiltered_source_at_every_scale() {
        let original = dots();
        let mut first = original.clone();
        let adaptive = apply(&mut first, Mode::Adaptive, &|| true)
            .unwrap()
            .unwrap();
        assert_eq!(adaptive.source.pixels, original.pixels);
        let at = |scale| adaptive.mask.render(&adaptive.source, scale);
        assert_eq!(first.pixels, at(1.0).pixels);
        assert_eq!(first.pixels, at(1.75).pixels);
        let shrunk = at(0.5);
        assert_eq!(shrunk.pixels, at(0.2).pixels);
        assert!(shrunk[(20, 20)].r() > first[(20, 20)].r());
        assert!(shrunk[(22, 22)].r() < first[(22, 22)].r());
        assert_eq!(at(1.0).pixels, first.pixels);
        assert_eq!(adaptive.mask.bytes(), 81);
        assert_eq!(Mask::strength(255, Mask::blend(1.0)), 192);
        assert_eq!(Mask::strength(255, Mask::blend(0.54)), 224);
        assert!(Mask::strength(192, Mask::blend(1.0)) < 192);
    }

    #[test]
    fn adaptive_rejects_diagonal_hatching_color_alpha_and_isolated_tiles() {
        let mut img = dots();
        for y in 0..112 {
            for x in 0..112 {
                img[(x, y)] = if x < 16 && y < 16 {
                    img[(x, y)]
                } else if x < 32 || y < 32 {
                    Color32::WHITE
                } else if y >= 80 {
                    Color32::TRANSPARENT
                } else if x >= 80 {
                    Color32::RED
                } else if (x + y) % 4 < 2 {
                    Color32::BLACK
                } else {
                    Color32::WHITE
                };
            }
        }
        let before = img.clone();
        assert!(apply(&mut img, Mode::Adaptive, &|| true).unwrap().is_none());
        assert_eq!(before.pixels, img.pixels);
    }

    #[test]
    fn adaptive_stops_obsolete_analysis_and_handles_partial_tiles() {
        let mut img = dots();
        assert!(apply(&mut img, Mode::Adaptive, &|| false).is_err());
        let mut partial = ColorImage::new([113, 115], Color32::WHITE);
        for y in 0..112 {
            for x in 0..112 {
                partial[(x, y)] = img[(x, y)];
            }
        }
        let a = apply(&mut partial, Mode::Adaptive, &|| true)
            .unwrap()
            .unwrap();
        assert_eq!(a.mask.render(&a.source, 0.5)[(112, 114)], Color32::WHITE);
    }
}
