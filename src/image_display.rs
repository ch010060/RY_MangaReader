use eframe::egui;
use fast_image_resize as fir;
use image::{imageops::FilterType, RgbaImage};
use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
pub(crate) enum Gamma {
    Darker,
    #[default]
    Neutral,
    Lighter,
    Lightest,
}

impl Gamma {
    pub(crate) const PRESETS: [Self; 4] =
        [Self::Darker, Self::Neutral, Self::Lighter, Self::Lightest];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Darker => "0.90",
            Self::Neutral => "1.00",
            Self::Lighter => "1.10",
            Self::Lightest => "1.20",
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        Self::PRESETS
            .into_iter()
            .find(|p| p.label() == value)
            .unwrap_or_default()
    }

    fn value(self) -> f32 {
        match self {
            Self::Darker => 0.9,
            Self::Neutral => 1.0,
            Self::Lighter => 1.1,
            Self::Lightest => 1.2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AutoTone {
    pub(crate) brightness: bool,
    pub(crate) contrast: bool,
    pub(crate) gamma: Gamma,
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
        // Combine manual gamma and automatic corrections into one lookup per channel.
        let (black, white, automatic) = if self.brightness || self.contrast {
            self.auto_levels(image)
        } else {
            (0.0, 255.0, 1.0)
        };
        let exponent = automatic / self.gamma.value();
        if black == 0.0 && white == 255.0 && exponent == 1.0 {
            return None;
        }
        Some(std::array::from_fn(|i| {
            let value = ((i as f32 - black) / (white - black)).clamp(0.0, 1.0);
            (value.powf(exponent) * 255.0).round() as u8
        }))
    }

    fn auto_levels(self, image: &egui::ColorImage) -> (f32, f32, f32) {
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
            return (0.0, 255.0, 1.0);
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
        (black, white, gamma)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rotation(u8);

impl Rotation {
    pub(crate) fn degrees(self) -> u16 {
        u16::from(self.0) * 90
    }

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

    // Linear filtering clamps only at actual texture boundaries. Repeat the
    // innermost texel over its outer half instead of blending in the gutter.
    pub(crate) fn paint_page(
        self,
        painter: &egui::Painter,
        id: egui::TextureId,
        mut rect: egui::Rect,
        mut uv: egui::Rect,
        source_width: f32,
    ) {
        let half = 0.5 / source_width;
        let dx = rect.width() * half / uv.width();
        let mut edge = rect;
        if uv.left() > half {
            rect.min.x += dx;
            edge.max.x = rect.min.x;
            uv.min.x += half;
            self.paint(
                painter,
                id,
                edge,
                egui::Rect::from_x_y_ranges(uv.min.x..=uv.min.x, 0.0..=1.0),
            );
        } else if uv.right() < 1.0 - half {
            rect.max.x -= dx;
            edge.min.x = rect.max.x;
            uv.max.x -= half;
            self.paint(
                painter,
                id,
                edge,
                egui::Rect::from_x_y_ranges(uv.max.x..=uv.max.x, 0.0..=1.0),
            );
        }
        self.paint(painter, id, rect, uv);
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

    pub(crate) fn source_rect(self, uv: egui::Rect) -> egui::Rect {
        egui::Rect::from_two_pos(
            self.uv(egui::Vec2::ZERO, uv),
            self.uv(egui::vec2(1., 1.), uv),
        )
    }
}

// Integer source bounds are part of the cache key. The same page can be
// regrouped or rotated without changing its texture ID or destination size.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SourceRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl SourceRect {
    fn new(size: [usize; 2], uv: egui::Rect) -> Self {
        let pixels = |t: f32, n: usize| (t.clamp(0., 1.) * n as f32).round() as u32;
        let x = pixels(uv.left(), size[0]);
        let y = pixels(uv.top(), size[1]);
        Self {
            x,
            y,
            w: pixels(uv.right(), size[0]) - x,
            h: pixels(uv.bottom(), size[1]) - y,
        }
    }
}

const FULL: egui::Rect = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.));

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ResizeKey {
    // A new decoded image (including a crop/tone change) has a new texture ID.
    source: egui::TextureId,
    crop: SourceRect,
    size: [u32; 2],
    filter: Resampling,
}

pub(crate) struct ResizeRequest {
    key: ResizeKey,
    image: Arc<egui::ColorImage>,
    screen: Option<Arc<crate::halftone::Mask>>,
}

impl ResizeRequest {
    pub(crate) fn new(
        source: egui::TextureId,
        image: &Arc<egui::ColorImage>,
        screen: Option<&Arc<crate::halftone::Mask>>,
        target: egui::Vec2,
        filter: Resampling,
    ) -> Option<Self> {
        Self::cropped(source, image, screen, target, filter, FULL)
    }

    pub(crate) fn cropped(
        source: egui::TextureId,
        image: &Arc<egui::ColorImage>,
        screen: Option<&Arc<crate::halftone::Mask>>,
        target: egui::Vec2,
        filter: Resampling,
        uv: egui::Rect,
    ) -> Option<Self> {
        if (filter == Resampling::Linear && screen.is_none())
            || !target.is_finite()
            || target.min_elem() <= 0.0
            || target.max_elem() > crate::MAX_TEXTURE_SIDE as f32
        {
            return None;
        }
        let size = [
            target.x.round().max(1.0) as u32,
            target.y.round().max(1.0) as u32,
        ];
        let crop = SourceRect::new(image.size, uv);
        // At 1:1 (or when magnifying with the GPU) the original texture
        // already has the native-scale adaptive treatment.
        if filter == Resampling::Linear && size[0] >= crop.w && size[1] >= crop.h {
            return None;
        }
        (crop.w > 0 && crop.h > 0 && size != [crop.w, crop.h]).then(|| Self {
            screen: screen.cloned(),
            key: ResizeKey {
                source,
                crop,
                size,
                filter,
            },
            image: image.clone(),
        })
    }

    fn bytes(&self) -> usize {
        self.key.size[0] as usize * self.key.size[1] as usize * 4
    }
}

// Allow the current and next spreads even at the 4096² limit. Admit complete groups
// within the remaining budget, independently of the original page cache.
const MAX_RESAMPLED_BYTES: usize = 256 << 20;

pub(crate) struct Resampler {
    jobs: mpsc::Sender<ResizeRequest>,
    results: mpsc::Receiver<(ResizeKey, egui::ColorImage)>,
    busy: bool,
    textures: HashMap<ResizeKey, egui::TextureHandle>,
    pages: Vec<usize>,
    opened: bool,
    preview: Option<Vec<ResizeKey>>,
    displayed: Vec<ResizeKey>,
}

impl Resampler {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        let (jobs, work) = mpsc::channel::<ResizeRequest>();
        let (ready, results) = mpsc::channel();
        std::thread::spawn(move || {
            let mut resizer = fir::Resizer::new();
            while let Ok(ResizeRequest { key, image, screen }) = work.recv() {
                // The texture ID identifies a single source/mask. The cropped
                // dimensions and physical target size already key the scale.
                let filtered = screen.as_ref().map(|mask| {
                    let scale = (key.size[0] as f32 / key.crop.w as f32)
                        .min(key.size[1] as f32 / key.crop.h as f32);
                    mask.render(&image, scale)
                });
                let resized = resize(
                    &mut resizer,
                    filtered.as_ref().unwrap_or(&image),
                    key.size,
                    key.filter,
                    key.crop,
                );
                // Avoid retaining a worst-case scratch buffer after one large page.
                if resizer.size_of_internal_buffers() > 32 << 20 {
                    resizer.reset_internal_buffers();
                }
                if ready.send((key, resized)).is_err() {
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
            pages: Vec::new(),
            opened: false,
            preview: None,
            displayed: Vec::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.displayed.clear();
        self.invalidate();
    }

    // Source settings changed. The previous spread remains visible only
    // until replacement pixels are available, including across intervening seeks.
    pub(crate) fn invalidate(&mut self) {
        self.textures.retain(|key, _| self.displayed.contains(key));
        self.pages.clear();
        self.opened = false;
        self.preview = None;
        if self.results.try_recv().is_ok() {
            self.busy = false;
        }
    }

    pub(crate) fn cached(&self, group: &[ResizeRequest]) -> bool {
        group.iter().all(|job| self.textures.contains_key(&job.key))
    }

    fn schedule(
        &mut self,
        ctx: &egui::Context,
        mut visible: Vec<ResizeRequest>,
        neighbors: impl IntoIterator<Item = Vec<ResizeRequest>>,
        hold_previous: bool,
    ) {
        let mut bytes = visible.iter().map(ResizeRequest::bytes).sum::<usize>();
        if hold_previous {
            bytes += self
                .displayed
                .iter()
                .map(|key| key.size[0] as usize * key.size[1] as usize * 4)
                .sum::<usize>();
        }
        for group in neighbors {
            bytes += group.iter().map(ResizeRequest::bytes).sum::<usize>();
            if bytes > MAX_RESAMPLED_BYTES {
                break;
            }
            visible.extend(group);
        }
        let wanted = |key: &ResizeKey| visible.iter().any(|job| job.key == *key);
        self.textures
            .retain(|key, _| wanted(key) || (hold_previous && self.displayed.contains(key)));
        if let Ok((key, image)) = self.results.try_recv() {
            self.busy = false;
            if wanted(&key) {
                self.textures.insert(
                    key,
                    ctx.load_texture("resampled-page", image, egui::TextureOptions::LINEAR),
                );
            }
        }
        // Recompute priorities every frame. Only one job can be outstanding,
        // so a jump or resize never waits for a queue of obsolete pages.
        if !self.busy {
            if let Some(job) = visible
                .into_iter()
                .find(|job| !self.textures.contains_key(&job.key))
            {
                self.busy = self.jobs.send(job).is_ok();
            }
        }
    }

    // Continuous tiles enter the viewport independently, with no spread boundary.
    pub(crate) fn prepare_continuous(
        &mut self,
        ctx: &egui::Context,
        visible: Vec<ResizeRequest>,
        neighbors: Vec<ResizeRequest>,
    ) {
        self.displayed = visible.iter().map(|job| job.key).collect();
        self.schedule(
            ctx,
            visible,
            neighbors.into_iter().map(|job| vec![job]),
            false,
        );
    }

    // Called only for a fully decoded group. While the next group is decoding,
    // keep painting the last committed textures, even if the originals were evicted.
    pub(crate) fn prepare(
        &mut self,
        ctx: &egui::Context,
        pages: &[usize],
        visible: Vec<ResizeRequest>,
        neighbors: impl IntoIterator<Item = Vec<ResizeRequest>>,
    ) -> bool {
        let keys: Vec<_> = visible.iter().map(|job| job.key).collect();
        // A non-adjacent jump may land well outside the warm window. Keep
        // the last committed spread until the destination is ready, even
        // when another jump supersedes this one before the worker returns.
        let jump = self.opened
            && pages
                .iter()
                .all(|page| self.pages.iter().all(|prev| prev.abs_diff(*page) > 1));
        let hold =
            (jump || !self.opened) && keys.iter().any(|key| !self.textures.contains_key(key));
        self.schedule(ctx, visible, neighbors, hold);
        let ready = keys.iter().all(|key| self.textures.contains_key(key));
        if hold && self.busy && !ready {
            return false;
        }
        if hold {
            ctx.request_repaint(); // release the previous textures and fill the new window
        }
        if self.pages != pages {
            // On a fast adjacent turn, commit to one quality for this visit.
            // Finishing a job may warm the cache but cannot change a displayed page.
            let turn = !pages.iter().any(|page| self.pages.contains(page));
            self.preview = (self.opened && turn && !ready).then(|| keys.clone());
            self.pages = pages.to_vec();
        } else if self.preview.as_ref().is_some_and(|old| old != &keys) {
            self.preview = None;
        }
        self.displayed.clear();
        if self.preview.is_some() {
            return true;
        }
        if ready {
            self.displayed = keys;
        }
        // Cold open stays on the existing loading view. Explicit zoom or
        // window changes can preview while a new size is being calculated.
        self.opened |= ready || !self.busy;
        self.opened
    }

    pub(crate) fn texture(&self, source: egui::TextureId) -> egui::TextureId {
        self.displayed
            .iter()
            .find(|key| key.source == source)
            .and_then(|key| self.textures.get(key))
            .map_or(source, egui::TextureHandle::id)
    }
}

fn resize(
    resizer: &mut fir::Resizer,
    source: &egui::ColorImage,
    size: [u32; 2],
    filter: Resampling,
    crop: SourceRect,
) -> egui::ColorImage {
    simd_resize(resizer, source, size, filter, crop)
        .unwrap_or_else(|| fallback_resize(source, size, filter, crop))
}

fn simd_resize(
    resizer: &mut fir::Resizer,
    source: &egui::ColorImage,
    size: [u32; 2],
    filter: Resampling,
    crop: SourceRect,
) -> Option<egui::ColorImage> {
    if resizer.cpu_extensions() == fir::CpuExtensions::None {
        return None;
    }
    let kernel = match filter {
        Resampling::Bicubic => fir::FilterType::CatmullRom,
        Resampling::Lanczos3 => fir::FilterType::Lanczos3,
        Resampling::Linear => fir::FilterType::Bilinear,
    };
    // egui's RGBA bytes already contain premultiplied alpha. Borrow both
    // buffers directly and convolve all four channels exactly once.
    let input = fir::images::ImageRef::new(
        source.size[0] as u32,
        source.size[1] as u32,
        source.as_raw(),
        fir::PixelType::U8x4,
    )
    .ok()?;
    // Clip before convolution so discarded white gutter pixels never tint the join.
    let input = fir::images::CroppedImage::new(&input, crop.x, crop.y, crop.w, crop.h).ok()?;
    let mut output = egui::ColorImage::new(size.map(|n| n as usize), egui::Color32::TRANSPARENT);
    let mut dst = fir::images::Image::from_slice_u8(
        size[0],
        size[1],
        output.as_raw_mut(),
        fir::PixelType::U8x4,
    )
    .ok()?;
    let options = fir::ResizeOptions::new()
        .resize_alg(if filter == Resampling::Linear {
            fir::ResizeAlg::Interpolation(kernel)
        } else {
            fir::ResizeAlg::Convolution(kernel)
        })
        .use_alpha(false);
    resizer.resize(&input, &mut dst, &options).ok()?;
    Some(output)
}

fn fallback_resize(
    source: &egui::ColorImage,
    size: [u32; 2],
    filter: Resampling,
    crop: SourceRect,
) -> egui::ColorImage {
    let pixels = source
        .pixels
        .chunks_exact(source.size[0])
        .skip(crop.y as usize)
        .take(crop.h as usize)
        .flat_map(|row| &row[crop.x as usize..(crop.x + crop.w) as usize])
        .flat_map(|pixel| pixel.to_array())
        .collect();
    let image = RgbaImage::from_raw(crop.w, crop.h, pixels).unwrap();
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
    fn spread_filter_excludes_white_gutters_in_all_rotations() {
        let mut resizer = fir::Resizer::new();
        let mut rotation = Rotation::default();
        for _ in 0..4 {
            let mut image = egui::ColorImage::new([24, 24], egui::Color32::BLACK);
            let uv = egui::Rect::from_x_y_ranges(0.0..=0.875, 0.0..=1.0);
            let crop = SourceRect::new(image.size, rotation.source_rect(uv));
            for y in 0..24 {
                for x in 0..24 {
                    if !(crop.x..crop.x + crop.w).contains(&x)
                        || !(crop.y..crop.y + crop.h).contains(&y)
                    {
                        image[(x as usize, y as usize)] = egui::Color32::WHITE;
                    }
                }
            }
            assert_eq!(crop.w * crop.h, 21 * 24);
            for filter in [Resampling::Bicubic, Resampling::Lanczos3] {
                for size in [[9, 11], [39, 41]] {
                    for output in [
                        resize(&mut resizer, &image, size, filter, crop),
                        fallback_resize(&image, size, filter, crop),
                    ] {
                        assert!(output.pixels.iter().all(|&p| p == egui::Color32::BLACK));
                    }
                }
            }
            rotation = rotation.right();
        }
    }

    #[test]
    fn opposite_gutters_do_not_share_a_resized_texture() {
        let image = Arc::new(egui::ColorImage::new([32, 48], egui::Color32::WHITE));
        let key = |x| {
            ResizeRequest::cropped(
                egui::TextureId::Managed(1),
                &image,
                None,
                egui::vec2(12., 20.),
                Resampling::Lanczos3,
                egui::Rect::from_x_y_ranges(x, 0.0..=1.0),
            )
            .unwrap()
            .key
        };
        assert!(key(0.0..=0.875) != key(0.125..=1.0));
    }

    fn request(n: u64) -> ResizeRequest {
        let image = Arc::new(egui::ColorImage::new([16, 24], egui::Color32::WHITE));
        ResizeRequest::new(
            egui::TextureId::Managed(n + 1000),
            &image,
            None,
            egui::vec2(8.0, 12.0),
            Resampling::Lanczos3,
        )
        .unwrap()
    }

    #[test]
    fn cached_spread_requires_all_textures_at_the_current_size_and_filter() {
        let ctx = egui::Context::default();
        let mut r = Resampler::new(ctx.clone());
        let mut pair = [request(1), request(2)];
        for i in 0..2 {
            assert!(!r.cached(&pair));
            let texture = ctx.load_texture(
                "recent",
                egui::ColorImage::new([8, 12], egui::Color32::WHITE),
                egui::TextureOptions::LINEAR,
            );
            r.textures.insert(pair[i].key, texture);
        }
        assert!(r.cached(&pair));
        pair[1].key.size[0] += 1;
        assert!(!r.cached(&pair));
        pair[1] = request(2);
        pair[0].key.filter = Resampling::Bicubic;
        assert!(!r.cached(&pair));
        assert!(!r.busy);
    }

    #[test]
    fn preloads_complete_spreads_and_reuses_them_in_both_directions() {
        let ctx = egui::Context::default();
        let mut r = Resampler::new(ctx.clone());
        let start = std::time::Instant::now();
        loop {
            let shown = r.prepare(
                &ctx,
                &[0, 1],
                vec![request(0), request(1)],
                [vec![request(2), request(3)]],
            );
            assert_eq!(shown, r.textures.len() >= 2);
            assert_eq!(r.displayed.len(), if shown { 2 } else { 0 });
            if r.textures.len() == 4 {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        for n in [2, 0, 2, 0] {
            assert!(r.prepare(
                &ctx,
                &[n, n + 1],
                vec![request(n as u64), request(n as u64 + 1)],
                [vec![request(2 - n as u64), request(3 - n as u64)]]
            ));
            assert!(!r.busy);
            for i in [n, n + 1] {
                let source = request(i as u64).key.source;
                assert_ne!(r.texture(source), source);
            }
        }
        r.clear();
        assert!(r.textures.is_empty() && r.displayed.is_empty());
    }

    #[test]
    fn fast_turn_locks_both_previews_even_after_the_second_result_arrives() {
        let ctx = egui::Context::default();
        let mut r = Resampler::new(ctx.clone());
        let (tx, rx) = mpsc::channel();
        r.results = rx;
        r.busy = true;
        assert!(r.prepare(&ctx, &[0], vec![], []));
        for n in [1, 2] {
            tx.send((
                request(n).key,
                egui::ColorImage::new([8, 12], egui::Color32::WHITE),
            ))
            .unwrap();
            assert!(r.prepare(&ctx, &[1, 2], vec![request(1), request(2)], []));
            assert!(r.displayed.is_empty());
        }
        assert_eq!(r.textures.len(), 2);
        // A deliberate re-layout on the same page may now use the cached result.
        assert!(r.prepare(&ctx, &[1], vec![request(1)], []));
        assert_eq!(r.displayed.len(), 1);
    }

    #[test]
    fn rapid_jumps_hold_committed_spread_and_discard_superseded_jobs() {
        let ctx = egui::Context::default();
        let mut r = Resampler::new(ctx.clone());
        let (tx, rx) = mpsc::channel();
        let (jobs, work) = mpsc::channel();
        r.jobs = jobs;
        r.results = rx;
        let image = || egui::ColorImage::new([8, 12], egui::Color32::WHITE);
        let old = request(1).key;
        r.textures
            .insert(old, ctx.load_texture("old", image(), Default::default()));
        assert!(r.prepare(&ctx, &[1], vec![request(1)], []));
        let shown = r.texture(old.source);
        assert_ne!(shown, old.source);
        assert!(!r.prepare(&ctx, &[40], vec![request(40)], [vec![request(41)]]));
        assert_eq!(r.texture(old.source), shown);
        r.invalidate();
        let job = work.try_recv().unwrap();
        assert_eq!(job.key.source, request(40).key.source);
        tx.send((job.key, image())).unwrap();
        for expected in [70, 71] {
            assert!(!r.prepare(
                &ctx,
                &[70, 71],
                vec![request(70), request(71)],
                [vec![request(72)]]
            ));
            assert!(!r.textures.contains_key(&job.key));
            assert_eq!(r.texture(old.source), shown);
            let next = work.try_recv().unwrap();
            assert_eq!(next.key.source, request(expected).key.source);
            tx.send((next.key, image())).unwrap();
        }
        assert!(r.prepare(&ctx, &[70, 71], vec![request(70), request(71)], []));
        for n in [70, 71] {
            let source = request(n).key.source;
            assert_ne!(r.texture(source), source);
        }
        assert_eq!(r.texture(old.source), old.source);
    }

    #[test]
    fn accelerated_resize_preserves_premultiplied_alpha_and_matches_fallback_on_flat_colors() {
        let mut resizer = fir::Resizer::new();
        let pixel = egui::Color32::from_rgba_premultiplied(64, 32, 16, 128);
        let image = egui::ColorImage::new([68, 96], pixel);
        for filter in [Resampling::Lanczos3, Resampling::Bicubic] {
            for size in [[37, 53], [98, 139]] {
                let crop = SourceRect::new(image.size, FULL);
                let actual = resize(&mut resizer, &image, size, filter, crop);
                let fallback = fallback_resize(&image, size, filter, crop);
                assert_eq!(actual.pixels, fallback.pixels);
                assert!(actual.pixels.iter().all(|&p| p == pixel));
            }
        }
    }

    #[test]
    fn old_resize_results_cannot_override_a_new_target_or_filter() {
        let ctx = egui::Context::default();
        let mut r = Resampler::new(ctx.clone());
        let (tx, rx) = mpsc::channel();
        r.results = rx;
        for change_filter in [false, true] {
            let mut old = request(1).key;
            if change_filter {
                old.filter = Resampling::Bicubic;
            } else {
                old.size = [10, 15];
            }
            tx.send((old, egui::ColorImage::new([8, 12], egui::Color32::BLACK)))
                .unwrap();
            assert!(!r.prepare(&ctx, &[1], vec![request(1)], []));
            assert!(r.textures.is_empty());
        }
    }

    #[test]
    fn adaptive_jobs_follow_physical_size_and_seam_crop() {
        let mut image = egui::ColorImage::new([64, 64], egui::Color32::WHITE);
        for y in 0..64 {
            for x in 0..64 {
                if (x + y) % 2 == 0 {
                    image[(x, y)] = egui::Color32::BLACK;
                }
            }
        }
        let adaptive =
            crate::halftone::apply(&mut image, crate::halftone::Mode::Adaptive, &|| true)
                .unwrap()
                .unwrap();
        let make = |width, filter| {
            ResizeRequest::cropped(
                egui::TextureId::Managed(1),
                &adaptive.source,
                Some(&adaptive.mask),
                egui::vec2(width, width * 2.0),
                filter,
                egui::Rect::from_x_y_ranges(0.0..=0.5, 0.0..=1.0),
            )
        };
        for filter in [
            Resampling::Linear,
            Resampling::Bicubic,
            Resampling::Lanczos3,
        ] {
            let a = make(16., filter).unwrap();
            let b = make(24., filter).unwrap();
            assert!(a.key != b.key);
            assert_eq!(a.key.crop.w, 32);
            assert!(Arc::ptr_eq(
                a.screen.as_ref().unwrap(),
                b.screen.as_ref().unwrap()
            ));
            assert!(make(32., filter).is_none());
        }
        assert!(make(40., Resampling::Linear).is_none());
    }

    #[test]
    fn bypasses_linear_native_and_oversized_targets() {
        let job = request(1);
        for (size, filter) in [
            (8., Resampling::Linear),
            (16., Resampling::Bicubic),
            (4097., Resampling::Lanczos3),
        ] {
            assert!(ResizeRequest::new(
                job.key.source,
                &job.image,
                None,
                egui::vec2(size, size * 1.5),
                filter
            )
            .is_none());
        }
    }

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
    fn gamma_presets_adjust_midtones_and_preserve_endpoints_and_alpha() {
        let gray = egui::Color32::from_gray;
        let image = egui::ColorImage {
            size: [4, 1],
            pixels: vec![
                gray(0),
                gray(128),
                gray(255),
                egui::Color32::from_white_alpha(72),
            ],
        };
        let midtones = Gamma::PRESETS.map(|gamma| {
            let mut frames = [(image.clone(), Duration::ZERO)];
            AutoTone {
                gamma,
                ..Default::default()
            }
            .apply(&mut frames);
            let pixels = &frames[0].0.pixels;
            assert_eq!(pixels[0], gray(0));
            assert_eq!(pixels[2], gray(255));
            assert_eq!(pixels[3].a(), 72);
            assert_eq!(Gamma::parse(gamma.label()), gamma);
            pixels[1].r()
        });
        assert_eq!(midtones[1], 128);
        assert!(midtones.windows(2).all(|v| v[0] < v[1]));
        assert_eq!(Gamma::parse("NaN"), Gamma::Neutral);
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
            ..Default::default()
        }
        .apply(&mut frames);
        assert!(frames[0].0.pixels[1].r() > 112);
        assert_eq!(frames[0].0.pixels, frames[1].0.pixels);
        assert_eq!(frames[0].0.pixels[3], egui::Color32::TRANSPARENT);

        let mut frames = vec![(dark, Duration::ZERO)];
        AutoTone {
            contrast: true,
            ..Default::default()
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
        let mut resizer = fir::Resizer::new();
        let crop = SourceRect::new(source.size, FULL);
        let bicubic = resize(&mut resizer, &source, [7, 5], Resampling::Bicubic, crop);
        let lanczos = resize(&mut resizer, &source, [7, 5], Resampling::Lanczos3, crop);
        assert_eq!(bicubic.size, [7, 5]);
        assert_eq!(lanczos.size, [7, 5]);
        assert_eq!(lanczos.pixels.len(), 35);
        assert_ne!(bicubic.pixels, lanczos.pixels);
    }
}
