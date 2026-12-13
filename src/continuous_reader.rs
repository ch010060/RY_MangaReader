// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::continuous_layout::ContinuousLayout;
use super::continuous_toc::{ContinuousToc, TocMode};
use super::{
    apply_page_scrollbar_style, display_name, localize_message, paint_pages, restore_ui_style,
    theme, tr, App, Nav, Overlay, PagePaintOptions, PaintPage, Playback, Rotation, Slot,
    MAX_CACHE_BYTES,
};
use eframe::egui;
use std::ops::Range;
use std::time::Duration;

// Decode and resize must agree about both the window and the order of work.
struct ScrollWindow {
    visible: Range<usize>,
    priority: Vec<usize>,
    load: Range<usize>,
    neighbors: Vec<usize>,
}

impl ScrollWindow {
    // Record the closest departed page last, so it becomes the most recent.
    fn departed<'a>(&'a self, previous: &'a [usize]) -> impl Iterator<Item = usize> + 'a {
        let above = previous.iter().take_while(|&&p| p < self.visible.start);
        let below = previous
            .iter()
            .rev()
            .take_while(|&&p| p >= self.visible.end);
        above.chain(below).copied()
    }

    fn new(
        visible: Range<usize>,
        active: usize,
        count: usize,
        ahead: usize,
        backward: bool,
    ) -> Self {
        let (above, below) = if backward { (ahead, 1) } else { (1, ahead) };
        let load = visible.start.saturating_sub(above)..(visible.end + below).min(count);
        let up = (load.start..visible.start).rev();
        let down = visible.end..load.end;
        let neighbors = if backward {
            up.chain(down).collect()
        } else {
            down.chain(up).collect()
        };
        let mut priority: Vec<_> = visible.clone().collect();
        if visible.contains(&active) {
            priority[..=active - visible.start].rotate_right(1);
        }
        Self {
            visible,
            priority,
            load,
            neighbors,
        }
    }
}

// Require a small net movement against the current direction. Noise from
// inertial scrolling should not cancel a whole window of useful work.
#[derive(Default)]
struct ScrollMotion {
    opposing: f32,
}

impl ScrollMotion {
    fn update(&mut self, backward: &mut bool, delta: f32, forced: bool) {
        if forced {
            self.opposing = 0.0;
            return;
        }
        let change = if *backward { delta } else { -delta };
        self.opposing = (self.opposing + change).max(0.0);
        if self.opposing >= 12.0 {
            *backward = !*backward;
            self.opposing = 0.0;
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Bookmark {
    pub(crate) active: usize,
    pub(crate) top: (usize, f32),
}

impl Bookmark {
    pub(crate) fn parse(value: &str) -> Option<(&str, Self)> {
        let mut fields = value.splitn(4, '\t');
        let active = fields.next()?.parse().ok()?;
        let top = fields.next()?.parse().ok()?;
        let fraction: f32 = fields.next()?.parse().ok()?;
        let path = fields.next()?;
        if path.is_empty() || !(0.0..=1.0).contains(&fraction) {
            return None;
        }
        Some((
            path,
            Self {
                active,
                top: (top, fraction),
            },
        ))
    }
}

pub(crate) struct ContinuousReader {
    pub(crate) toc: ContinuousToc,
    layout: ContinuousLayout,
    sizes: Vec<Option<egui::Vec2>>,
    rotation: Rotation,
    top: (usize, f32),
    next_top: (usize, f32),
    seek: Option<(usize, f32)>,
    offset: f32,
    #[cfg(windows)]
    pub(super) wheel: crate::windows_wheel::Wheel,
    motion: ScrollMotion,
    last_presented: Vec<usize>,
    pinned: bool,
    // Preserve a thumbnail click through reflows until the first manual scroll.
    pinned_center: Option<f32>,
}

impl ContinuousReader {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        Self {
            toc: ContinuousToc::new(ctx),
            layout: ContinuousLayout::default(),
            sizes: Vec::new(),
            rotation: Rotation::default(),
            top: (0, 0.0),
            next_top: (0, 0.0),
            seek: None,
            offset: 0.0,
            #[cfg(windows)]
            wheel: Default::default(),
            motion: ScrollMotion::default(),
            last_presented: Vec::new(),
            pinned: false,
            pinned_center: None,
        }
    }

    pub(crate) fn reset(&mut self, pages: usize, top: (usize, f32)) {
        self.clear_recent();
        self.layout.reset(pages);
        self.sizes.clear();
        self.sizes.resize(pages, None);
        self.toc.reset();
        self.rotation = Rotation::default();
        self.seek = Some(top);
        self.top = top;
        self.next_top = top;
        self.offset = 0.0;
        self.pinned = true;
        self.pinned_center = None;
    }

    pub(super) fn clear_recent(&mut self) {
        #[cfg(windows)]
        self.wheel.cancel();
        self.last_presented.clear();
        self.motion = ScrollMotion::default();
    }

    pub(super) fn remember_presented(&mut self, pages: &[usize]) {
        if self.last_presented != pages {
            self.last_presented.clear();
            self.last_presented.extend_from_slice(pages);
        }
    }

    pub(crate) fn seek_to(&mut self, page: usize) {
        self.seek_position((page, 0.0));
    }

    pub(crate) fn seek_position(&mut self, top: (usize, f32)) {
        #[cfg(windows)]
        self.wheel.cancel();
        self.seek = Some(top);
        self.pinned = true;
        self.pinned_center = None;
    }

    pub(crate) fn has_seek(&self) -> bool {
        self.seek.is_some()
    }

    pub(crate) fn top(&self) -> (usize, f32) {
        self.top
    }

    pub(crate) fn record_size(&mut self, page: usize, size: egui::Vec2) {
        if self
            .sizes
            .get(page)
            .is_some_and(|known| *known != Some(size))
        {
            self.sizes[page] = Some(size);
            let size = self.rotation.size(size);
            self.layout.set_aspect(page, size.y / size.x);
        }
    }

    fn prepare_layout(&mut self, width: f32, rotation: Rotation) -> Option<(usize, f32)> {
        if rotation != self.rotation {
            self.rotation = rotation;
            for (page, size) in self.sizes.iter().enumerate() {
                if let Some(size) = size {
                    let size = rotation.size(*size);
                    self.layout.set_aspect(page, size.y / size.x);
                }
            }
        }
        let changed = self.layout.reflow(width);
        self.seek
            .take()
            .or_else(|| changed.then_some(self.next_top))
    }

    fn keep_scroll_input_through_reflow(&mut self, top: f32) {
        self.next_top = self.layout.position_at(top);
        if (top - self.offset).abs() > 0.01 {
            self.pinned = false;
        }
    }

    fn aligned_offset(
        &self,
        target: Option<(usize, f32)>,
        height: f32,
        active: usize,
    ) -> Option<f32> {
        let offset = target.map(|(page, fraction)| {
            if let Some(center) = self.pinned_center.filter(|_| self.pinned) {
                // A not-yet-decoded page initially uses an estimated height.
                self.layout.centered_offset(active, center, height)
            } else {
                self.layout.offset_at(page, fraction)
            }
        });
        let top = offset.unwrap_or(self.offset);
        let page = self.layout.page_bounds(active);
        if self.pinned && (page.start >= top + height || page.end <= top) {
            Some(page.start)
        } else {
            offset
        }
    }

    fn track(
        &mut self,
        top: f32,
        viewport_height: f32,
        max_offset: f32,
        forced_offset: bool,
        active: usize,
    ) -> usize {
        if !forced_offset && (top - self.offset).abs() > 0.01 {
            self.pinned = false;
        }
        self.offset = top;
        self.top = self.layout.position_at(top);
        if self.pinned {
            active
        } else if top <= 0.01 {
            0
        } else if top >= max_offset - 0.01 {
            self.layout.len() - 1
        } else {
            self.layout.page_at(top + viewport_height / 3.0)
        }
    }
}

fn continuous_click_nav(click: egui::Pos2, viewport: egui::Rect, image: egui::Rect) -> Option<Nav> {
    if !viewport.contains(click) || !image.contains(click) {
        return None;
    }
    Some(if click.y < viewport.center().y {
        Nav::Previous
    } else {
        Nav::Next
    })
}

impl App {
    pub(crate) fn seek_toc_page(&mut self, (page, fraction): (usize, f32)) {
        self.record_jump(page, fraction > 0.0);
        self.seek_page(page);
        if fraction > 0.0 {
            self.continuous.pinned_center = Some(fraction);
        }
    }

    pub(crate) fn seek_page(&mut self, page: usize) {
        self.spread_layout.cancel_turns();
        self.prefetch_back = false;
        self.page = page;
        if self.continuous_reading {
            self.continuous.seek_to(page);
        }
    }

    pub(crate) fn show_continuous(
        &mut self,
        ui: &mut egui::Ui,
        presented: &mut Vec<usize>,
        show_file_info: bool,
    ) -> (bool, Option<Nav>) {
        let count = self.continuous.layout.len();
        if count == 0 {
            return (false, None);
        }

        let previous_style = apply_page_scrollbar_style(ui);
        let width = (ui.available_width() - ui.spacing().scroll.allocated_width()).max(1.0);
        let viewport_height = ui.available_height();
        let target = self.continuous.prepare_layout(width, self.rotation);
        let layout = &self.continuous.layout;
        // Allow explicit jumps to the top of the last page even if it is short.
        let last_start = layout.page_bounds(count - 1).start;
        let content_height = layout.height().max(last_start + viewport_height);
        let max_offset = (content_height - viewport_height).max(0.0);
        let forced_offset = self
            .continuous
            .aligned_offset(target, viewport_height, self.page)
            .map(|offset| offset.min(max_offset));
        #[cfg(windows)]
        let wheel_offset = self.continuous.wheel.advance(
            ui,
            forced_offset.unwrap_or(self.continuous.offset),
            max_offset,
            &mut self.prefetch_back,
        );
        #[cfg(not(windows))]
        let wheel_offset: Option<f32> = None;
        let mut area = egui::ScrollArea::vertical()
            .id_salt("continuous-reading-pages")
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
        if let Some(offset) = wheel_offset.or(forced_offset) {
            area = area.vertical_scroll_offset(offset);
        }
        let before_page = self.page;
        let before_top = self.continuous.top;
        let output = area.show_viewport(ui, |ui, viewport| {
            self.continuous.motion.update(
                &mut self.prefetch_back,
                viewport.min.y - self.continuous.offset,
                forced_offset.is_some() || wheel_offset.is_some(),
            );
            self.page = self.continuous.track(
                viewport.min.y,
                viewport.height(),
                max_offset,
                forced_offset.is_some() && wheel_offset.is_none(),
                self.page,
            );
            let visible = self
                .continuous
                .layout
                .visible(viewport.min.y, viewport.max.y);
            let window = ScrollWindow::new(
                visible,
                self.page,
                count,
                self.state.prefetch_pages(),
                self.prefetch_back,
            );
            // During a rapid reversal the viewport can just clear a seam and
            // immediately cross it again. Keep the already decoded far side
            // of that seam at lowest priority, never queue a decode for it.
            #[cfg(windows)]
            let window = if wheel_offset.is_some() {
                let mut window = window;
                let spare = if self.prefetch_back {
                    window.load.end
                } else {
                    window.load.start.saturating_sub(1)
                };
                if !window.load.contains(&spare)
                    && self.cacheable_page(spare)
                    && self.cache_bytes() <= MAX_CACHE_BYTES
                    && matches!(self.cache.get(&spare), Some(Slot::Ready(img))
                        if img.bytes <= super::reader_budget::recent_page_bytes())
                {
                    window.load.start = window.load.start.min(spare);
                    window.load.end = window.load.end.max(spare + 1);
                    window.neighbors.push(spare);
                }
                window
            } else {
                window
            };
            *self.page_work.lock().unwrap() = window.load.clone();
            // Only pages actually painted on the previous frame qualify. A
            // scroll can move several tiles off screen in one update.
            for page in window.departed(&self.continuous.last_presented) {
                if self.cacheable_page(page) {
                    self.recent_pages.record(&[page]);
                }
            }
            let active_bytes = self.retain_page_cache(&window.priority, &window.load);
            // Queue the tracked page first, then the other visible pages, then neighbors.
            let pending = self
                .cache
                .values()
                .filter(|slot| matches!(slot, Slot::Pending(_)))
                .count();
            let mut available = super::reader_budget::page_workers()
                .max(4)
                .saturating_sub(pending);
            let prefetch = (active_bytes < MAX_CACHE_BYTES * 3 / 5)
                .then_some(window.neighbors.iter().copied());
            for page in window
                .priority
                .iter()
                .copied()
                .chain(prefetch.into_iter().flatten())
            {
                if available == 0 {
                    break;
                }
                if !self.cache.contains_key(&page) {
                    self.request_page(page, window.visible.contains(&page));
                    available -= 1;
                }
            }
            let mut bytes = self.cache_bytes();
            for &page in window.neighbors.iter().rev() {
                if bytes <= MAX_CACHE_BYTES {
                    break;
                }
                if let Some(Slot::Ready(image)) = self.cache.get(&page) {
                    bytes = bytes.saturating_sub(image.bytes);
                    self.cache.remove(&page);
                }
            }

            let (region, response) =
                ui.allocate_exact_size(egui::vec2(width, content_height), egui::Sense::click());
            if response.clicked_by(egui::PointerButton::Middle) {
                self.magnifier_active = !self.magnifier_active;
            }
            let click = if response.clicked_by(egui::PointerButton::Primary) {
                response.interact_pointer_pos().map(|pos| {
                    let viewport_rect = egui::Rect::from_min_size(
                        region.min + viewport.min.to_vec2(),
                        viewport.size(),
                    );
                    (pos, viewport_rect)
                })
            } else {
                None
            };
            let current_page_ready = window.visible.contains(&self.page)
                && matches!(self.cache.get(&self.page), Some(Slot::Ready(_)));
            self.update_animation_clock(current_page_ready);
            #[cfg(all(windows, feature = "wheel-trace"))]
            let visible_count = window.visible.len();
            let nav =
                self.paint_continuous_pages(ui, region, window, presented, show_file_info, click);
            #[cfg(all(windows, feature = "wheel-trace"))]
            crate::wheel_trace::frame(
                viewport.min.y,
                self.page,
                self.prefetch_back,
                visible_count,
                presented.len(),
                wheel_offset.is_some(),
            );
            (
                matches!(self.cache.get(&self.page), Some(Slot::Failed(_))),
                nav,
            )
        });
        self.continuous
            .keep_scroll_input_through_reflow(output.state.offset.y);
        restore_ui_style(ui, previous_style);
        // The sidebar renders first. Refresh once when the painted viewport changes,
        // including same-page scrolling and resizing while the book is stationary.
        let mut repaint = before_page != self.page;
        if !self.fullscreen && self.show_sidebar && self.state.continuous_toc == TocMode::Thumbnails
        {
            let top = self.continuous.offset;
            let slice = self
                .continuous
                .layout
                .visible_fraction(self.page, top..top + output.inner_rect.height());
            repaint |= self
                .continuous
                .toc
                .update_viewport(self.rotation, self.page, slice);
        }
        if repaint {
            ui.ctx().request_repaint();
        }
        if self.saved_page != self.page || before_top != self.continuous.top {
            self.persist();
        }
        output.inner
    }

    fn paint_continuous_pages(
        &mut self,
        ui: &egui::Ui,
        region: egui::Rect,
        window: ScrollWindow,
        presented: &mut Vec<usize>,
        show_file_info: bool,
        click: Option<(egui::Pos2, egui::Rect)>,
    ) -> Option<Nav> {
        let ctx = ui.ctx();
        let lang = self.state.language;
        let resampling = self.image.resampling;
        let looping = !matches!(self.playback, Playback::Forward | Playback::Reverse);
        let visible = window.visible;
        let frames: Vec<_> = visible
            .clone()
            .filter_map(|page| {
                let Some(Slot::Ready(image)) = self.cache.get(&page) else {
                    return None;
                };
                let (texture, next) = image.frame_at(self.animation_clock.elapsed(), looping);
                if let Some(next) = next {
                    ctx.request_repaint_after(next.max(Duration::from_millis(5)));
                }
                Some((page, texture.clone(), image.original_size))
            })
            .collect();
        if resampling != super::Resampling::Linear
            || self.image.reduce_moire == super::halftone::Mode::Adaptive
        {
            let dpi = ctx.pixels_per_point();
            let request = |page: usize| {
                let Slot::Ready(image) = self.cache.get(&page)? else {
                    return None;
                };
                let source = image.resample_source.as_ref()?;
                let texture = &image.frames[0].0;
                let size = self
                    .rotation
                    .size(image.original_size.unwrap_or_else(|| texture.size_vec2()));
                let bounds = self.continuous.layout.page_bounds(page);
                let scale = (region.width() / size.x).min((bounds.end - bounds.start) / size.y);
                super::ResizeRequest::new(
                    texture.id(),
                    source,
                    image.screen.as_ref(),
                    self.rotation.size(size) * scale * dpi,
                    resampling,
                )
            };
            let current = window.priority.into_iter().filter_map(request).collect();
            let mut neighbors: Vec<_> = window.neighbors.into_iter().filter_map(request).collect();
            // Retain only matching completed textures, after active work. A
            // resize or rotation must not start new jobs for offscreen history.
            for group in self.recent_pages.groups() {
                let page = group[0];
                if !window.load.contains(&page) {
                    if let Some(job) = request(page) {
                        if self.resampler.cached(std::slice::from_ref(&job)) {
                            neighbors.push(job);
                        }
                    }
                }
            }
            self.resampler.prepare_continuous(ctx, current, neighbors);
        }
        let mut frames = frames.into_iter().peekable();
        let mut nav = None;
        for page in visible {
            let bounds = self.continuous.layout.page_bounds(page);
            let tile = egui::Rect::from_min_size(
                region.min + egui::vec2(0.0, bounds.start),
                egui::vec2(region.width(), bounds.end - bounds.start),
            );
            let Some((_, texture, original_size)) = frames.next_if(|(index, _, _)| *index == page)
            else {
                ui.painter().rect_filled(tile, 0.0, theme::SURFACE_CARD);
                let message = match self.cache.get(&page) {
                    Some(Slot::Failed(error)) => {
                        localize_message(lang, &format!("第 {} 頁讀取失敗：{}", page + 1, error))
                    }
                    _ => tr(lang, "載入中…").to_owned(),
                };
                ui.painter().text(
                    tile.intersect(ui.clip_rect()).center(),
                    egui::Align2::CENTER_CENTER,
                    message,
                    egui::FontId::proportional(14.0),
                    theme::TEXT_SECONDARY,
                );
                continue;
            };
            let size = self
                .rotation
                .size(original_size.unwrap_or_else(|| texture.size_vec2()));
            let scale = (tile.width() / size.x).min(tile.height() / size.y);
            if let Some((pos, viewport)) = click {
                let image_rect = egui::Rect::from_center_size(tile.center(), size * scale);
                if let Some(direction) = continuous_click_nav(pos, viewport, image_rect) {
                    nav = Some(direction);
                }
            }
            let Some(Slot::Ready(image)) = self.cache.get(&page) else {
                continue;
            };
            let texture_id = self.resampler.texture(texture.id());
            #[cfg(all(windows, feature = "wheel-trace"))]
            crate::wheel_trace::paint(texture_id != texture.id());
            paint_pages(
                ui.painter(),
                tile,
                &[PaintPage {
                    index: page,
                    texture: texture_id,
                    original: texture.id(),
                    source_width: texture.size_vec2().x,
                    geometry: super::reader_tools::PageGeometry::single(size),
                }],
                PagePaintOptions {
                    scale,
                    cover_blank: false,
                    first_page_right: false,
                    magnifier: self.magnifier_active,
                    pointer: ctx.input(|input| input.pointer.latest_pos()),
                    rotation: self.rotation,
                },
                presented,
            );
            if show_file_info && page == self.page {
                if let Some(book) = self.book.as_ref() {
                    Overlay {
                        name: &display_name(&book.name(page)),
                        page: Some((page, book.len())),
                        file: image.file_info,
                        dimensions: image
                            .uncropped_size
                            .or(original_size)
                            .or(Some(texture.size_vec2())),
                        zoom: Some(scale),
                    }
                    .paint(ui.painter(), ui.clip_rect(), false, lang);
                }
            }
        }
        nav
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_pages_lead_and_preloads_follow_the_scroll_direction() {
        let down = ScrollWindow::new(7..10, 8, 30, 5, false);
        assert_eq!(down.priority, [8, 7, 9]);
        assert_eq!(down.load, 6..15);
        assert_eq!(down.neighbors, [10, 11, 12, 13, 14, 6]);
        let up = ScrollWindow::new(7..10, 8, 30, 5, true);
        assert_eq!(up.priority, down.priority);
        assert_eq!(up.load, 2..11);
        assert_eq!(up.neighbors, [6, 5, 4, 3, 2, 10]);
        assert_eq!(ScrollWindow::new(0..1, 0, 3, 10, true).neighbors, [1]);
        assert_eq!(ScrollWindow::new(2..3, 2, 3, 10, false).neighbors, [1]);
        assert_eq!(ScrollWindow::new(0..1, 0, 1, 1, true).neighbors, []);
    }

    #[test]
    fn only_painted_pages_leaving_the_viewport_enter_history() {
        let window = ScrollWindow::new(7..10, 7, 30, 5, false);
        let exits = |prev: &[usize]| window.departed(prev).collect::<Vec<_>>();
        assert_eq!(exits(&[2, 4, 7]), [2, 4]);
        assert_eq!(exits(&[8, 9, 10, 12]), [12, 10]);
        assert!(exits(&[7, 9]).is_empty());
    }

    #[test]
    fn small_reversals_and_reflow_do_not_flip_preload_direction() {
        let mut motion = ScrollMotion::default();
        let mut backward = false;
        for dy in [-5.0, 4.0, -6.0, 1.0] {
            motion.update(&mut backward, dy, false);
            assert!(!backward);
        }
        motion.update(&mut backward, -6.0, false);
        assert!(backward);
        motion.update(&mut backward, 900.0, true);
        assert!(backward);
        motion.update(&mut backward, 15.0, false);
        assert!(!backward);
    }

    #[test]
    fn thumbnail_focus_survives_decode_but_not_manual_scroll_or_next_jump() {
        let mut view = ContinuousReader::new(egui::Context::default());
        view.reset(3, (0, 0.0));
        view.seek_to(1);
        view.pinned_center = Some(0.75);
        let target = view.prepare_layout(100.0, Rotation::default());
        let top = view.aligned_offset(target, 100.0, 1).unwrap();
        view.track(top, 100.0, 1000.0, true, 1);
        view.keep_scroll_input_through_reflow(top);
        view.record_size(1, egui::vec2(100.0, 400.0));
        let target = view.prepare_layout(100.0, Rotation::default());
        let top = view.aligned_offset(target, 100.0, 1).unwrap();
        assert_eq!(view.layout.position_at(top + 50.0), (1, 0.75));
        view.track(top, 100.0, 1000.0, true, 1);
        view.keep_scroll_input_through_reflow(top - 50.0);
        let target = view.prepare_layout(200.0, Rotation::default());
        let top = view.aligned_offset(target, 100.0, 1).unwrap();
        assert_eq!(view.layout.position_at(top), (1, 0.5));
        view.seek_to(2);
        let target = view.prepare_layout(200.0, Rotation::default());
        assert_eq!(
            view.aligned_offset(target, 100.0, 2),
            Some(view.layout.page_bounds(2).start)
        );
    }

    #[test]
    fn continuous_clicks_use_the_visible_reader_half_and_require_a_page_hit() {
        let viewport = egui::Rect::from_min_max(egui::pos2(300.0, 50.0), egui::pos2(900.0, 650.0));
        let tall_page =
            egui::Rect::from_min_max(egui::pos2(320.0, -600.0), egui::pos2(880.0, 2000.0));
        let navigation = |x, y, image| continuous_click_nav(egui::pos2(x, y), viewport, image);
        assert_eq!(navigation(500.0, 160.0, tall_page), Some(Nav::Previous));
        assert_eq!(navigation(500.0, 550.0, tall_page), Some(Nav::Next));
        assert_eq!(navigation(310.0, 160.0, tall_page), None);
        assert_eq!(navigation(500.0, 660.0, tall_page), None);
        let short_page =
            egui::Rect::from_min_max(egui::pos2(320.0, 50.0), egui::pos2(880.0, 220.0));
        assert_eq!(navigation(500.0, 240.0, short_page), None);
    }

    #[test]
    fn a_direct_jump_stays_selected_until_reader_scrolls() {
        let mut view = ContinuousReader::new(egui::Context::default());
        view.reset(120, (56, 0.0));
        for i in 56..59 {
            view.record_size(i, egui::vec2(300.0, 80.0));
        }
        let (page, fraction) = view.prepare_layout(720.0, Rotation::default()).unwrap();
        let top = view.layout.offset_at(page, fraction);
        assert_eq!(view.track(top, 720.0, 1.0e6, true, 56), 56);
        assert_eq!(view.track(top, 720.0, 1.0e6, false, 56), 56);
        assert_eq!(view.track(top + 220.0, 720.0, 1.0e6, false, 56), 58);
    }

    #[test]
    fn reflow_preserves_scroll_input_applied_after_the_viewport_was_painted() {
        let mut view = ContinuousReader::new(egui::Context::default());
        view.reset(120, (56, 0.0));
        view.prepare_layout(800.0, Rotation::default());
        let at_open = view.layout.offset_at(56, 0.0);
        assert_eq!(view.track(at_open, 700.0, 1.0e6, true, 56), 56);
        view.keep_scroll_input_through_reflow(view.layout.offset_at(56, 0.5));
        view.record_size(56, egui::vec2(500.0, 1900.0));

        let (page, fraction) = view.prepare_layout(800.0, Rotation::default()).unwrap();
        assert_eq!(page, 56);
        assert!((fraction - 0.5).abs() < 0.0001);
        let top = view.layout.offset_at(page, fraction);
        assert_eq!(view.track(top, 700.0, 1.0e6, true, 56), 56);
    }

    #[test]
    fn invalid_bookmarks_are_ignored() {
        assert!(Bookmark::parse("56\t56\tNaN\t/books/a.cbz").is_none());
        assert!(Bookmark::parse("56\t56\t1.5\t/books/a.cbz").is_none());
        assert!(Bookmark::parse("56\t56\t0.5\t").is_none());
    }
    #[test]
    fn resume_reveals_the_saved_page_if_the_viewport_got_shorter() {
        let mut view = ContinuousReader::new(egui::Context::default());
        view.reset(12, (6, 0.5));
        view.record_size(6, egui::vec2(600.0, 60.0));
        view.record_size(7, egui::vec2(600.0, 60.0));
        let target = view.prepare_layout(600.0, Rotation::default());
        assert_eq!(
            view.aligned_offset(target, 30.0, 8),
            Some(view.layout.page_bounds(8).start)
        );
        assert_eq!(
            view.aligned_offset(target, 300.0, 8),
            Some(view.layout.offset_at(6, 0.5))
        );
    }
}
