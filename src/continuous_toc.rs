// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    collections::HashMap,
    ops::Range,
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
};

use super::{
    display_name, egui, image_thumbnail, load_page_bytes, render_pdf_page, theme, tr, Book,
    PageSource, Rotation, THUMB_GEN_SIDE,
};

const THUMB_ROW_HEIGHT: f32 = 142.0;
const THUMB_CACHE_MARGIN: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TocMode {
    #[default]
    Thumbnails,
    List,
}

impl TocMode {
    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "list" => Self::List,
            _ => Self::Thumbnails,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Thumbnails => "thumbnails",
            Self::List => "list",
        }
    }
}

struct ThumbnailJob {
    generation: u64,
    page: usize,
    source: PageSource,
}

struct ThumbnailResult {
    generation: u64,
    page: usize,
    image: Option<egui::ColorImage>,
}

pub(crate) fn decode_thumbnail(source: PageSource) -> Option<egui::ColorImage> {
    match source {
        PageSource::PdfPage { pdf, index } => render_pdf_page(&pdf, index, THUMB_GEN_SIDE).ok(),
        image_source => {
            let (bytes, _) = load_page_bytes(image_source).ok()?;
            image_thumbnail(&bytes)
        }
    }
}

struct VisibleRows {
    mode: TocMode,
    current: usize,
    offset: f32,
}

pub(crate) struct ContinuousToc {
    jobs: Sender<ThumbnailJob>,
    results: Receiver<ThumbnailResult>,
    generation: u64,
    // One job for the sidebar. The fullscreen grid can feed the worker a
    // short batch without waiting for a new UI frame between every thumbnail.
    in_flight: Vec<(u64, usize)>,
    thumbnails: HashMap<usize, Option<egui::TextureHandle>>,
    aspects: Vec<(usize, [usize; 2])>,
    visible_rows: Option<VisibleRows>,
    rotation: Rotation,
    visible_slice: Option<(usize, Range<f32>)>,
}

impl ContinuousToc {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        let (jobs, job_rx) = mpsc::channel::<ThumbnailJob>();
        let (result_tx, results) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(job) = job_rx.recv() {
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    decode_thumbnail(job.source)
                }))
                .unwrap_or(None);
                let result = ThumbnailResult {
                    generation: job.generation,
                    page: job.page,
                    image,
                };
                if result_tx.send(result).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            jobs,
            results,
            generation: 0,
            in_flight: Vec::new(),
            thumbnails: HashMap::new(),
            aspects: Vec::new(),
            visible_rows: None,
            rotation: Rotation::default(),
            visible_slice: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.thumbnails.clear();
        self.aspects.clear();
        self.visible_rows = None;
        self.rotation = Rotation::default();
        self.visible_slice = None;
    }

    pub(crate) fn update_viewport(
        &mut self,
        rotation: Rotation,
        page: usize,
        slice: Option<Range<f32>>,
    ) -> bool {
        let visible_slice = slice.map(|range| (page, range));
        let changed = self.visible_slice != visible_slice || self.rotation != rotation;
        self.visible_slice = visible_slice;
        self.rotation = rotation;
        changed
    }

    pub(crate) fn share_aspects(&mut self, layout: &mut crate::reader_layout::SpreadLayout) {
        for (index, size) in self.aspects.drain(..) {
            layout.note_thumbnail(index, size);
        }
    }

    pub(crate) fn poll_thumbnail(&mut self, ctx: &egui::Context) {
        while let Ok(result) = self.results.try_recv() {
            self.in_flight
                .retain(|id| *id != (result.generation, result.page));
            if result.generation == self.generation {
                let texture = result.image.map(|image| {
                    self.aspects.push((result.page, image.size));
                    ctx.load_texture(
                        format!("toc-page-{}", result.page),
                        image,
                        egui::TextureOptions::LINEAR,
                    )
                });
                self.thumbnails.insert(result.page, texture);
            }
        }
    }

    fn request_thumbnail(
        &mut self,
        ctx: &egui::Context,
        book: &Book,
        book_path: Option<&Path>,
        page: usize,
    ) {
        let job = book
            .page_source(page, book_path)
            .map(|source| ThumbnailJob {
                generation: self.generation,
                page,
                source,
            });
        if job.is_ok_and(|job| self.jobs.send(job).is_ok()) {
            self.in_flight.push((self.generation, page));
        } else {
            self.thumbnails.insert(page, None);
            ctx.request_repaint();
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        book: &Book,
        book_path: Option<&Path>,
        current_page: usize,
        settings: &mut crate::State,
        cache: &HashMap<usize, crate::Slot>,
    ) -> Option<(usize, f32)> {
        let lang = settings.language;
        let mode = &mut settings.continuous_toc;
        ui.heading(tr(lang, "頁面目錄"));
        ui.horizontal(|ui| {
            ui.selectable_value(mode, TocMode::Thumbnails, tr(lang, "縮圖"));
            ui.selectable_value(mode, TocMode::List, tr(lang, "清單"));
        });
        ui.separator();

        let mode = *mode;
        let row_height = match mode {
            TocMode::Thumbnails => THUMB_ROW_HEIGHT,
            TocMode::List => ui.spacing().interact_size.y,
        };
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("continuous-toc")
            .auto_shrink([false, false]);
        let previous = self.visible_rows.as_ref().filter(|rows| rows.mode == mode);
        if previous.is_none_or(|rows| rows.current != current_page) {
            let pitch = row_height + ui.spacing().item_spacing.y;
            if let Some(offset) = follow_offset(
                current_page,
                pitch,
                ui.available_height(),
                previous.map(|rows| rows.offset),
            ) {
                scroll = scroll.vertical_scroll_offset(offset);
            }
        }

        self.poll_thumbnail(ui.ctx());
        let output = scroll.show_rows(ui, row_height, book.len(), |ui, rows| {
            if mode == TocMode::Thumbnails {
                self.prepare_thumbnails(ui.ctx(), book, book_path, current_page, rows.clone(), 1);
            } else {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            }
            let mut target = None;
            for page in rows {
                let title = display_name(&book.name(page));
                let selected = page == current_page;
                let (response, image) = match mode {
                    TocMode::Thumbnails => {
                        // A trimmed page uses the same coordinates in the TOC and reader.
                        let trimmed = match cache.get(&page) {
                            Some(crate::Slot::Ready(p)) if p.uncropped_size.is_some() => {
                                Some(&p.frames[0].0)
                            }
                            _ => None,
                        };
                        self.thumbnail_row(
                            ui,
                            page,
                            selected,
                            &title,
                            trimmed.or_else(|| self.thumbnail(page)),
                        )
                    }
                    TocMode::List => {
                        let label = format!("{}  {title}", page + 1);
                        let response = ui.add_sized(
                            [ui.available_width().max(0.0), row_height],
                            egui::SelectableLabel::new(selected, label),
                        );
                        (response, None)
                    }
                };
                if response.clicked() {
                    let fraction = thumbnail_fraction(image, response.interact_pointer_pos());
                    target = Some((page, fraction));
                }
                response.on_hover_text(title);
            }
            target
        });
        self.visible_rows = Some(VisibleRows {
            mode,
            current: current_page,
            offset: output.state.offset.y,
        });
        output.inner
    }

    pub(crate) fn prepare_thumbnails(
        &mut self,
        ctx: &egui::Context,
        book: &Book,
        book_path: Option<&Path>,
        current_page: usize,
        rows: Range<usize>,
        limit: usize,
    ) {
        let cached_rows =
            rows.start.saturating_sub(THUMB_CACHE_MARGIN)..rows.end + THUMB_CACHE_MARGIN;
        self.thumbnails.retain(|page, _| cached_rows.contains(page));
        let focused = rows.contains(&current_page).then_some(current_page);
        for page in focused.into_iter().chain(rows) {
            if self.in_flight.len() >= limit {
                break;
            }
            if !self.thumbnails.contains_key(&page)
                && !self.in_flight.contains(&(self.generation, page))
            {
                self.request_thumbnail(ctx, book, book_path, page);
            }
        }
    }

    pub(crate) fn thumbnail(&self, page: usize) -> Option<&egui::TextureHandle> {
        self.thumbnails.get(&page)?.as_ref()
    }

    fn thumbnail_row(
        &self,
        ui: &mut egui::Ui,
        page: usize,
        selected: bool,
        title: &str,
        texture: Option<&egui::TextureHandle>,
    ) -> (egui::Response, Option<egui::Rect>) {
        let (row, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().max(0.0), THUMB_ROW_HEIGHT),
            egui::Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Button,
                ui.is_enabled(),
                selected,
                format!("{}  {title}", page + 1),
            )
        });
        let card = egui::Rect::from_center_size(
            row.center(),
            egui::vec2(row.width().min(124.0), row.height() - 2.0),
        );
        let painter = ui.painter();
        if selected {
            painter.rect_filled(card, 6.0, theme::accent_soft());
            painter.rect_stroke(card, 6.0, egui::Stroke::new(1.5_f32, theme::ACCENT));
        } else if response.hovered() || response.has_focus() {
            painter.rect_filled(card, 6.0, theme::SURFACE_HOVER);
            painter.rect_stroke(card, 6.0, egui::Stroke::new(1.0_f32, theme::BORDER_CONTROL));
        } else {
            painter.rect_filled(card, 6.0, theme::SURFACE_CARD);
            painter.rect_stroke(card, 6.0, egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE));
        }
        let preview = egui::Rect::from_center_size(
            egui::pos2(card.center().x, card.top() + 60.0),
            egui::vec2((card.width() - 8.0).max(0.0), 112.0),
        );
        let image = if let Some(texture) = texture {
            let size = self.rotation.size(texture.size_vec2());
            let scale = (preview.width() / size.x).min(preview.height() / size.y);
            let image = egui::Rect::from_center_size(preview.center(), size * scale);
            self.rotation.paint(
                painter,
                texture.id(),
                image,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            );
            if selected {
                if let Some((_, slice)) = self.visible_slice.as_ref().filter(|(i, _)| *i == page) {
                    paint_visible_slice(painter, image, slice);
                }
            }
            Some(image)
        } else {
            painter.rect_filled(preview, 4.0, theme::CANVAS_READ);
            None
        };
        painter.text(
            egui::pos2(card.center().x, card.bottom() - 10.0),
            egui::Align2::CENTER_CENTER,
            page + 1,
            egui::FontId::proportional(12.5),
            if selected {
                theme::ACCENT_TEXT
            } else {
                theme::TEXT_SECONDARY
            },
        );
        (response, image)
    }
}

fn thumbnail_fraction(image: Option<egui::Rect>, pointer: Option<egui::Pos2>) -> f32 {
    match (image, pointer) {
        (Some(image), Some(pos)) if image.is_positive() && image.contains(pos) => {
            (pos.y - image.top()) / image.height()
        }
        // Labels, whitespace, list rows and keyboard activation jump to the page start.
        _ => 0.0,
    }
}

fn paint_visible_slice(painter: &egui::Painter, image: egui::Rect, slice: &Range<f32>) {
    if slice.start <= 0.0 && slice.end >= 1.0 {
        return;
    }
    let top = image.top() + image.height() * slice.start;
    let bottom = image.top() + image.height() * slice.end;
    let dim = egui::Color32::from_black_alpha(100);
    for (start, end) in [(image.top(), top), (bottom, image.bottom())] {
        if start < end {
            painter.rect_filled(
                egui::Rect::from_x_y_ranges(image.x_range(), start..=end),
                0.0,
                dim,
            );
        }
    }
    painter.rect_stroke(
        egui::Rect::from_x_y_ranges(image.x_range(), top..=bottom),
        2.0,
        egui::Stroke::new(2.0_f32, theme::ACCENT_TEXT),
    );
}

fn follow_offset(
    page: usize,
    pitch: f32,
    viewport_height: f32,
    previous_offset: Option<f32>,
) -> Option<f32> {
    let top = page as f32 * pitch;
    let bottom = top + pitch;
    if let Some(offset) = previous_offset {
        let end = offset + viewport_height;
        if top >= offset && bottom <= end {
            return None;
        }
        if viewport_height >= pitch && top <= end && bottom >= offset {
            return Some(if top < offset {
                top
            } else {
                bottom - viewport_height
            });
        }
    }
    Some((top + (pitch - viewport_height) * 0.5).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_prioritizes_selection_and_bounds_pending_work_across_book_changes() {
        let ctx = egui::Context::default();
        let mut toc = ContinuousToc::new(ctx.clone());
        let (jobs, requests) = mpsc::channel();
        toc.jobs = jobs;
        let book = Book::Folder {
            files: vec!["page.jpg".into(); 1_000],
        };
        toc.prepare_thumbnails(&ctx, &book, None, 502, 500..540, 4);
        toc.prepare_thumbnails(&ctx, &book, None, 502, 500..540, 4);
        assert_eq!(
            requests.try_iter().map(|job| job.page).collect::<Vec<_>>(),
            [502, 500, 501, 503]
        );
        let (results, inbox) = mpsc::channel();
        toc.results = inbox;
        for &(generation, page) in &toc.in_flight {
            results
                .send(ThumbnailResult {
                    generation,
                    page,
                    image: None,
                })
                .unwrap();
        }
        toc.reset();
        toc.poll_thumbnail(&ctx);
        assert!(toc.thumbnails.is_empty());
        toc.prepare_thumbnails(&ctx, &book, None, 2, 0..10, 1);
        assert_eq!(
            requests.try_iter().map(|job| job.page).collect::<Vec<_>>(),
            [2]
        );
    }

    #[test]
    fn viewport_only_requests_an_extra_frame_for_changes() {
        let mut toc = ContinuousToc::new(egui::Context::default());
        let rotation = Rotation::default();
        assert!(toc.update_viewport(rotation, 1, Some(0.0..0.5)));
        assert!(!toc.update_viewport(rotation, 1, Some(0.0..0.5)));
        assert!(toc.update_viewport(rotation, 1, Some(0.25..0.75)));
        assert!(toc.update_viewport(rotation.right(), 1, Some(0.25..0.75)));
        assert!(!toc.update_viewport(rotation.right(), 1, Some(0.25..0.75)));
    }

    #[test]
    fn only_an_image_hit_seeks_inside_the_page() {
        let image = egui::Rect::from_min_max(egui::pos2(25.0, 8.0), egui::pos2(75.0, 120.0));
        let click = |x, y| thumbnail_fraction(Some(image), Some(egui::pos2(x, y)));
        assert_eq!(click(50.0, 92.0), 0.75);
        assert_eq!(click(50.0, 133.0), 0.0);
        assert_eq!(click(12.0, 92.0), 0.0);
        assert_eq!(thumbnail_fraction(Some(image), None), 0.0);
        assert_eq!(thumbnail_fraction(None, Some(image.center())), 0.0);
    }

    #[test]
    fn toc_reveals_a_page_on_open_or_jump_and_scrolls_only_when_needed() {
        assert_eq!(follow_offset(56, 100.0, 500.0, None), Some(5400.0));
        assert_eq!(follow_offset(56, 100.0, 500.0, Some(5400.0)), None);
        assert_eq!(follow_offset(59, 100.0, 500.0, Some(5400.0)), Some(5500.0));
        assert_eq!(follow_offset(10, 100.0, 500.0, Some(5500.0)), Some(800.0));
        assert_eq!(follow_offset(0, 100.0, 500.0, None), Some(0.0));
    }

    #[test]
    fn toc_uses_thumbnails_when_the_preference_is_missing_or_unrecognized() {
        assert_eq!(TocMode::default(), TocMode::Thumbnails);
        assert_eq!(TocMode::parse("unexpected"), TocMode::Thumbnails);
        assert_eq!(TocMode::parse(TocMode::List.as_str()), TocMode::List);
    }
}
