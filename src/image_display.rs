use eframe::egui;
use image::{imageops::FilterType, RgbaImage};
use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Resampling {
    #[default]
    Linear,
    Bicubic,
    Lanczos3,
}

impl Resampling {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "bicubic" => Self::Bicubic,
            "lanczos3" => Self::Lanczos3,
            _ => Self::Linear,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Bicubic => "bicubic",
            Self::Lanczos3 => "lanczos3",
        }
    }

    fn filter(self) -> FilterType {
        match self {
            Self::Linear => FilterType::Triangle,
            Self::Bicubic => FilterType::CatmullRom,
            Self::Lanczos3 => FilterType::Lanczos3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AutoTone {
    pub(crate) brightness: bool,
    pub(crate) contrast: bool,
}

impl AutoTone {
    pub(crate) fn apply(self, frames: &mut [(egui::ColorImage, Duration)]) {
        if self == Self::default() {
            return;
        }
        let Some((first, _)) = frames.first() else {
            return;
        };
        let Some(curve) = self.curve(first) else {
            return;
        };
        // Use the same curve throughout an animation to avoid frame-to-frame flicker.
        for (frame, _) in frames {
            for pixel in &mut frame.pixels {
                let [r, g, b, a] = pixel.to_srgba_unmultiplied();
                *pixel = egui::Color32::from_rgba_unmultiplied(
                    curve[r as usize],
                    curve[g as usize],
                    curve[b as usize],
                    a,
                );
            }
        }
    }

    fn curve(self, image: &egui::ColorImage) -> Option<[u8; 256]> {
        let mut histogram = [0_usize; 256];
        let stride = (image.pixels.len() / 65_536).max(1) | 1;
        for pixel in image.pixels.iter().step_by(stride) {
            let [r, g, b, a] = pixel.to_srgba_unmultiplied();
            if a >= 128 {
                let luma = (54 * r as usize + 183 * g as usize + 19 * b as usize + 128) / 256;
                histogram[luma] += 1;
            }
        }
        let count = histogram.iter().sum::<usize>();
        if count == 0 {
            return None;
        }
        let percentile = |percent: usize| {
            let rank = (count * percent).div_ceil(100);
            let mut accumulated = 0;
            histogram
                .iter()
                .position(|bin| {
                    accumulated += bin;
                    accumulated >= rank
                })
                .unwrap_or(255) as f32
        };
        let low = percentile(1);
        let high = percentile(99);
        let (black, white) = if self.contrast && high - low >= 24.0 {
            (low.min(48.0), high.max(208.0))
        } else {
            (0.0, 255.0)
        };
        let light = percentile(90);
        let gamma = if self.brightness && light > 0.0 && light < 192.0 {
            ((208.0_f32 / 255.0).ln() / (light / 255.0).ln()).max(0.65)
        } else {
            1.0
        };
        if black == 0.0 && white == 255.0 && gamma == 1.0 {
            return None;
        }
        Some(std::array::from_fn(|i| {
            let value = ((i as f32 - black) / (white - black)).clamp(0.0, 1.0);
            (value.powf(gamma) * 255.0).round() as u8
        }))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rotation(u8);

impl Rotation {
    pub(crate) fn right(self) -> Self {
        Self((self.0 + 1) % 4)
    }

    pub(crate) fn left(self) -> Self {
        Self((self.0 + 3) % 4)
    }

    pub(crate) fn size(self, size: egui::Vec2) -> egui::Vec2 {
        if self.0 % 2 == 1 {
            egui::vec2(size.y, size.x)
        } else {
            size
        }
    }

    pub(crate) fn paint(
        self,
        painter: &egui::Painter,
        id: egui::TextureId,
        rect: egui::Rect,
        uv: egui::Rect,
    ) {
        if self == Self::default() {
            painter.image(id, rect, uv, egui::Color32::WHITE);
            return;
        }
        let mut mesh = egui::Mesh::with_texture(id);
        let positions = [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
        for position in positions {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: position,
                uv: self.uv((position - rect.min) / rect.size(), uv),
                color: egui::Color32::WHITE,
            });
        }
        mesh.indices.extend([0, 1, 2, 0, 2, 3]);
        painter.add(egui::Shape::mesh(mesh));
    }

    fn uv(self, p: egui::Vec2, crop: egui::Rect) -> egui::Pos2 {
        let egui::Vec2 { x, y } = crop.min.to_vec2() + p * crop.size();
        match self.0 {
            1 => egui::pos2(y, 1.0 - x),
            2 => egui::pos2(1.0 - x, 1.0 - y),
            3 => egui::pos2(1.0 - y, x),
            _ => egui::pos2(x, y),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ResizeKey {
    source: egui::TextureId,
    size: [u32; 2],
    filter: Resampling,
}

pub(crate) struct Resampler {
    jobs: mpsc::Sender<(ResizeKey, Arc<egui::ColorImage>)>,
    results: mpsc::Receiver<(ResizeKey, egui::ColorImage)>,
    busy: bool,
    textures: HashMap<egui::TextureId, (ResizeKey, egui::TextureHandle)>,
}

impl Resampler {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        let (jobs, work) = mpsc::channel::<(ResizeKey, Arc<egui::ColorImage>)>();
        let (ready, results) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok((key, image)) = work.recv() {
                if ready
                    .send((key, resize(&image, key.size, key.filter)))
                    .is_err()
                {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            jobs,
            results,
            busy: false,
            textures: HashMap::new(),
        }
    }

    pub(crate) fn prepare(
        &mut self,
        ctx: &egui::Context,
        filter: Resampling,
        frames: &[(usize, egui::TextureHandle, Option<egui::Vec2>)],
    ) {
        let visible = |source| frames.iter().any(|(_, tex, _)| tex.id() == source);
        self.textures
            .retain(|id, (key, _)| filter == key.filter && visible(*id));
        if let Ok((key, image)) = self.results.try_recv() {
            self.busy = false;
            if key.filter == filter && visible(key.source) {
                let texture =
                    ctx.load_texture("resampled-page", image, egui::TextureOptions::LINEAR);
                self.textures.insert(key.source, (key, texture));
            }
        }
    }

    pub(crate) fn texture(
        &mut self,
        original: &egui::TextureHandle,
        image: &Arc<egui::ColorImage>,
        target: egui::Vec2,
        filter: Resampling,
    ) -> egui::TextureId {
        let source = original.id();
        if filter == Resampling::Linear
            || !target.is_finite()
            || target.x > crate::MAX_TEXTURE_SIDE as f32
            || target.y > crate::MAX_TEXTURE_SIDE as f32
        {
            return source;
        }
        let size = [
            target.x.round().max(1.0) as u32,
            target.y.round().max(1.0) as u32,
        ];
        if size.map(|n| n as usize) == image.size {
            return source;
        }
        let key = ResizeKey {
            source,
            size,
            filter,
        };
        if let Some((cached, texture)) = self.textures.get(&source) {
            if *cached == key {
                return texture.id();
            }
        }
        // A linear preview remains visible while the single worker computes the latest target.
        if !self.busy {
            self.busy = self.jobs.send((key, image.clone())).is_ok();
        }
        source
    }
}

fn resize(source: &egui::ColorImage, size: [u32; 2], filter: Resampling) -> egui::ColorImage {
    let pixels = source
        .pixels
        .iter()
        .flat_map(|pixel| pixel.to_array())
        .collect();
    let image = RgbaImage::from_raw(source.size[0] as u32, source.size[1] as u32, pixels).unwrap();
    let resized = image::imageops::resize(&image, size[0], size[1], filter.filter());
    egui::ColorImage {
        size: size.map(|n| n as usize),
        pixels: resized
            .pixels()
            .map(|p| {
                let [r, g, b, a] = p.0;
                egui::Color32::from_rgba_premultiplied(r, g, b, a)
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_swaps_dimensions_and_maps_the_magnifier_crop() {
        let start = Rotation::default();
        let right = start.right();
        let left = start.left();
        let portrait = egui::vec2(400.0, 600.0);
        assert_eq!(right.size(portrait), egui::vec2(600.0, 400.0));
        assert_eq!(right.right().size(portrait), portrait);
        assert!(right.left() == start);
        let crop = egui::Rect::from_min_max(egui::pos2(0.25, 0.5), egui::pos2(0.75, 1.0));
        assert_eq!(right.uv(egui::Vec2::ZERO, crop), egui::pos2(0.5, 0.75));
        assert_eq!(left.uv(egui::Vec2::ZERO, crop), egui::pos2(0.5, 0.25));
    }

    #[test]
    fn auto_brightness_and_contrast_are_independent_and_preserve_alpha() {
        let gray = egui::Color32::from_gray;
        let dark = egui::ColorImage {
            size: [4, 1],
            pixels: vec![gray(48), gray(112), gray(180), egui::Color32::TRANSPARENT],
        };
        let mut frames = vec![
            (dark.clone(), Duration::ZERO),
            (dark.clone(), Duration::ZERO),
        ];
        AutoTone {
            brightness: true,
            contrast: false,
        }
        .apply(&mut frames);
        assert!(frames[0].0.pixels[1].r() > 112);
        assert_eq!(frames[0].0.pixels, frames[1].0.pixels);
        assert_eq!(frames[0].0.pixels[3], egui::Color32::TRANSPARENT);

        let mut frames = vec![(dark, Duration::ZERO)];
        AutoTone {
            brightness: false,
            contrast: true,
        }
        .apply(&mut frames);
        assert_eq!(frames[0].0.pixels[0], egui::Color32::BLACK);
        assert!(frames[0].0.pixels[2].r() > 180);
        assert_eq!(frames[0].0.pixels[3], egui::Color32::TRANSPARENT);
    }

    #[test]
    fn resize_filters_produce_pixels_at_the_requested_size() {
        let mut source = egui::ColorImage::new([12, 8], egui::Color32::BLACK);
        for row in source.pixels.chunks_exact_mut(12) {
            row[4..8].fill(egui::Color32::WHITE);
        }
        let bicubic = resize(&source, [7, 5], Resampling::Bicubic);
        let lanczos = resize(&source, [7, 5], Resampling::Lanczos3);
        assert_eq!(bicubic.size, [7, 5]);
        assert_eq!(lanczos.size, [7, 5]);
        assert_eq!(lanczos.pixels.len(), 35);
        assert_ne!(bicubic.pixels, lanczos.pixels);
    }
}
