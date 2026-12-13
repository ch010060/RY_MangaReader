// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fullscreen page picker. The reader stays parked until a choice is confirmed.
use crate::{display_name, file_info::ReaderHud, icons, quick_preview, theme, tr, App, Slot};
use eframe::egui::{self, Key};
use std::sync::{mpsc, Arc, OnceLock, Weak};

const CARD_HEIGHT: f32 = 200.0;
const GAP: f32 = 12.0;
const PITCH: f32 = CARD_HEIGHT + GAP;

#[derive(Default)]
pub(crate) struct PageOverview {
    selected: usize,
    columns: usize,
    offset: f32,
    menu_open: bool,
    preview: Option<Preview>,
}

// Keep the reader's page, prefetch window, and continuous layout parked. For
// misses, one background decoder serves all openings of the overview. Dropping
// or replacing the preview cancels pending reads and invalidates late results.
type PreviewResult = OnceLock<Option<egui::TextureHandle>>;

struct PreviewJob {
    source: crate::PageSource,
    effects: crate::PageEffects,
    ctx: egui::Context,
    result: Weak<PreviewResult>,
}

#[derive(Default)]
struct Preview {
    result: Option<Arc<PreviewResult>>,
    displayed: Option<egui::TextureHandle>,
    hud: ReaderHud,
}

impl Preview {
    fn request(
        ctx: &egui::Context,
        source: Result<crate::PageSource, String>,
        effects: crate::PageEffects,
    ) -> Arc<PreviewResult> {
        static WORKER: OnceLock<mpsc::Sender<PreviewJob>> = OnceLock::new();
        let jobs = WORKER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<PreviewJob>();
            std::thread::spawn(move || {
                let gate = crate::work_gate::Gate::default();
                for job in rx {
                    let wanted = || job.result.strong_count() != 0;
                    if !wanted() {
                        continue;
                    }
                    let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let mut page =
                            crate::load_wanted_page(job.source, &gate, true, &wanted)?.ok()?;
                        if !wanted() || !job.effects.apply(&mut page, &wanted) {
                            return None;
                        }
                        let (image, _) = page.frames.into_iter().next()?;
                        let max = job.ctx.input(|i| i.max_texture_side);
                        image.size.iter().all(|&side| side <= max).then_some(image)
                    }))
                    .ok()
                    .flatten();
                    if let Some(result) = job.result.upgrade() {
                        let _ = result.set(image.map(|image| {
                            job.ctx.load_texture(
                                "overview-preview",
                                image,
                                egui::TextureOptions::LINEAR,
                            )
                        }));
                        job.ctx.request_repaint();
                    }
                }
            });
            tx
        });
        let result = Arc::new(PreviewResult::new());
        if !source.is_ok_and(|source| {
            jobs.send(PreviewJob {
                source,
                effects,
                ctx: ctx.clone(),
                result: Arc::downgrade(&result),
            })
            .is_ok()
        }) {
            let _ = result.set(None);
        }
        result
    }

    fn show(&mut self, ctx: &egui::Context, app: &App, page: usize, total: usize) {
        let ready = match app.cache.get(&page) {
            Some(Slot::Ready(image)) => Some(image.frames.first().map(|frame| &frame.0)),
            Some(Slot::Pending(_)) => None,
            Some(Slot::Failed(_)) => Some(None),
            None => self
                .result
                .get_or_insert_with(|| {
                    let source = app
                        .book
                        .as_ref()
                        .unwrap()
                        .page_source(page, app.book_path.as_deref());
                    Self::request(ctx, source, app.page_effects())
                })
                .get()
                .map(Option::as_ref),
        };
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(egui::LayerId::background());
        // Keep the previous image through rapid arrow presses. Do not label it
        // with the new page number until the requested frame is actually ready.
        if let Some(texture) = ready {
            self.displayed = texture.cloned();
        }
        if let Some(texture) = &self.displayed {
            let size = app.rotation.size(texture.size_vec2());
            let scale = (screen.width() / size.x).min(screen.height() / size.y);
            app.rotation.paint(
                &painter,
                texture.id(),
                egui::Rect::from_center_size(screen.center(), size * scale),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            );
        } else {
            let message = if ready.is_none() {
                "載入中…"
            } else {
                "無法預覽圖片"
            };
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                tr(app.state.language, message),
                egui::FontId::proportional(14.0),
                theme::TEXT_SECONDARY,
            );
        }
        self.hud.show(
            ctx,
            app.state.shows_file_info(),
            ready.map(|_| (page, page)),
            total,
            false,
            false,
        );
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Action {
    #[default]
    Stay,
    Cancel,
    Jump(usize),
    Regroup(usize),
    Reset,
}

fn fresh_key(input: &egui::InputState, key: Key) -> bool {
    input.events.iter().any(|event| {
        matches!(event,
            egui::Event::Key { key: k, pressed: true, repeat: false, modifiers, .. }
                if *k == key && modifiers.is_none()
        )
    })
}

impl App {
    /// Render the grid instead of painting the book behind an overlay. This
    /// also keeps "seen pages", playback and continuous scroll state untouched.
    pub(crate) fn show_page_overview(&mut self, ctx: &egui::Context, typing: bool) -> bool {
        if !self.fullscreen
            || self.book_len() == 0
            || self.loading.is_some()
            || self.video_player.is_some()
            || self.page_jump.is_some()
            || self.settings_open()
            || self.quick_preview.is_open()
        {
            self.page_overview = None;
            return false;
        }
        let mut grid = match self.page_overview.take() {
            Some(grid) => grid,
            None => {
                if typing
                    || !ctx.input(|i| fresh_key(i, Key::Tab))
                    || icons::control_has_keyboard_focus(ctx)
                    || ctx.memory(|m| m.any_popup_open())
                {
                    return false;
                }
                self.playback_due = None;
                self.page_scrub.cancel();
                PageOverview {
                    selected: self.page,
                    ..Default::default()
                }
            }
        };
        let action = egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(theme::CANVAS_FULLSCREEN)
                    .inner_margin(18.0),
            )
            .show(ctx, |ui| grid.show(ui, self))
            .inner;
        match action {
            Action::Stay => {
                self.page_overview = Some(grid);
                return true;
            }
            Action::Cancel => {}
            Action::Jump(page) => self.jump_to_page(page),
            Action::Regroup(page) => self.regroup_from(page),
            Action::Reset => self.reset_grouping(),
        }
        // Do not leak the picker’s scroll momentum into a zoomed or long page.
        self.quick_preview.discard_scroll(ctx, true);
        ctx.request_repaint();
        true
    }
}

impl PageOverview {
    fn navigate(&mut self, input: &egui::InputState, columns: usize, total: usize) -> Action {
        if self.menu_open {
            return Action::Stay;
        }
        if (self.columns > 0 || self.preview.is_some()) && fresh_key(input, Key::Tab) {
            return Action::Cancel;
        }
        if input.events.iter().any(quick_preview::fresh_escape) {
            return if self.preview.take().is_some() {
                Action::Stay
            } else {
                Action::Cancel
            };
        }
        let step = if self.preview.is_some() { 1 } else { columns };
        for event in &input.events {
            let egui::Event::Key {
                pressed: true,
                key,
                modifiers,
                repeat,
                ..
            } = event
            else {
                continue;
            };
            if !modifiers.is_none() {
                continue;
            }
            let selected = match key {
                Key::ArrowLeft => self.selected.saturating_sub(1),
                Key::ArrowRight => (self.selected + 1).min(total - 1),
                Key::ArrowUp => self.selected.saturating_sub(step),
                Key::ArrowDown => (self.selected + step).min(total - 1),
                Key::Home => 0,
                Key::End => total - 1,
                Key::Enter if !repeat => return Action::Jump(self.selected),
                Key::Space if !repeat => {
                    if self.preview.take().is_none() {
                        self.preview = Some(Preview::default());
                    }
                    return Action::Stay;
                }
                _ => continue,
            };
            if selected != self.selected {
                self.selected = selected;
                if let Some(preview) = &mut self.preview {
                    preview.result = None;
                }
            }
        }
        Action::Stay
    }

    fn reveal(&self, columns: usize, total: usize, height: f32, moved: bool) -> Option<f32> {
        let top = (self.selected / columns) as f32 * PITCH;
        if columns != self.columns {
            let limit = (total.div_ceil(columns) as f32 * PITCH - GAP - height).max(0.0);
            Some((top + (CARD_HEIGHT - height) * 0.5).clamp(0.0, limit))
        } else if moved && top < self.offset {
            Some(top)
        } else if moved && top + CARD_HEIGHT > self.offset + height {
            Some(top + (CARD_HEIGHT - height).min(0.0))
        } else {
            None
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, app: &mut App) -> Action {
        let book = app.book.as_ref().unwrap();
        let total = book.len();
        let lang = app.state.language;
        let path = app.book_path.as_deref();
        theme::apply_page_scrollbar_style(ui);
        let width = ui.available_width() - ui.spacing().scroll.allocated_width();
        let columns = (((width + GAP) / 164.0) as usize).max(1);
        let previous = self.selected;
        let was_preview = self.preview.is_some();
        let mut action = ui.input(|i| self.navigate(i, columns, total));
        if let Some(preview) = &mut self.preview {
            preview.show(ui.ctx(), app, self.selected, total);
            return action;
        }
        if was_preview {
            app.quick_preview.discard_scroll(ui.ctx(), true);
        }
        ui.horizontal(|ui| {
            ui.heading(tr(lang, "頁面總覽"));
            ui.colored_label(
                theme::ACCENT_TEXT,
                format!("{} / {total}", self.selected + 1),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.available_width() > 560.0 {
                    ui.colored_label(
                        theme::TEXT_SECONDARY,
                        tr(lang, "方向鍵選頁　Space 預覽　Enter 跳轉　Tab / Esc 返回"),
                    );
                }
                if let Some(name) = path.and_then(|p| p.file_name()) {
                    ui.add(egui::Label::new(display_name(&name.to_string_lossy())).truncate());
                }
            });
        });
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.y = GAP;
        let scroll_id = egui::Id::new("page-overview");
        if self.columns == 0 || was_preview {
            // Stop old scroll momentum on (re)entry without losing the grid's position.
            let mut scroll_state = egui::scroll_area::State::default();
            scroll_state.offset.y = self.offset;
            scroll_state.store(ui.ctx(), ui.make_persistent_id(scroll_id));
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false]);
        if let Some(y) = self.reveal(
            columns,
            total,
            ui.available_height(),
            was_preview || self.selected != previous,
        ) {
            scroll = scroll.vertical_scroll_offset(y);
        }
        self.columns = columns;
        let toc = &mut app.continuous.toc;
        toc.poll_thumbnail(ui.ctx());
        let menu_was_open = self.menu_open;
        self.menu_open = false;
        let output = scroll.show_rows(ui, CARD_HEIGHT, total.div_ceil(columns), |ui, rows| {
            let pages = rows.start * columns..(rows.end * columns).min(total);
            toc.prepare_thumbnails(ui.ctx(), book, path, self.selected, pages, 4);
            let card_width = ((width + GAP) / columns as f32 - GAP).max(1.0);
            for row in rows {
                let (line, _) = ui.allocate_exact_size(
                    egui::vec2(width.max(1.0), CARD_HEIGHT),
                    egui::Sense::hover(),
                );
                for col in 0..columns {
                    let page = row * columns + col;
                    if page >= total {
                        break;
                    }
                    let rect = egui::Rect::from_min_size(
                        line.min + egui::vec2(col as f32 * (card_width + GAP), 0.0),
                        egui::vec2(card_width, CARD_HEIGHT),
                    );
                    let response = ui
                        .interact(
                            rect,
                            ui.id().with(("page-overview", page)),
                            egui::Sense {
                                focusable: false,
                                ..egui::Sense::click()
                            },
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.clicked() && !menu_was_open {
                        action = Action::Jump(page);
                    }
                    if app.spread
                        && !app.continuous_reading
                        && (page > 0 || !app.spread_starts.is_empty())
                    {
                        response.context_menu(|ui| {
                            if page > 0 && ui.button(tr(lang, "從此頁重新配對")).clicked() {
                                action = Action::Regroup(page);
                                ui.close_menu();
                            }
                            if !app.spread_starts.is_empty()
                                && ui.button(tr(lang, "重設雙頁配對")).clicked()
                            {
                                action = Action::Reset;
                                ui.close_menu();
                            }
                        });
                        self.menu_open |= response.context_menu_opened();
                    }
                    let selected = page == self.selected;
                    let painter = ui.painter();
                    let (fill, border) = if selected {
                        (
                            theme::accent_soft(),
                            egui::Stroke::new(1.5_f32, theme::ACCENT),
                        )
                    } else if response.hovered() || response.context_menu_opened() {
                        (
                            theme::SURFACE_HOVER,
                            egui::Stroke::new(1.0_f32, theme::BORDER_STRONG),
                        )
                    } else {
                        (
                            theme::CANVAS_FULLSCREEN,
                            egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE),
                        )
                    };
                    painter.rect(rect, theme::ROUNDING_CARD, fill, border);
                    let mut preview = rect.shrink(7.0);
                    preview.max.y -= 22.0;
                    // Show the loaded page immediately without cloning its full-size texture.
                    let texture = toc.thumbnail(page).or_else(|| match app.cache.get(&page) {
                        Some(Slot::Ready(image)) => image.frames.first().map(|frame| &frame.0),
                        _ => None,
                    });
                    if let Some(texture) = texture {
                        let size = app.rotation.size(texture.size_vec2());
                        let scale = (preview.width() / size.x).min(preview.height() / size.y);
                        app.rotation.paint(
                            painter,
                            texture.id(),
                            egui::Rect::from_center_size(preview.center(), size * scale),
                            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        );
                    } else {
                        painter.rect_filled(
                            preview,
                            theme::ROUNDING_CONTROL,
                            theme::CANVAS_FULLSCREEN,
                        );
                    }
                    let number = painter.text(
                        egui::pos2(rect.center().x, rect.bottom() - 14.0),
                        egui::Align2::CENTER_CENTER,
                        page + 1,
                        egui::FontId::proportional(13.0),
                        if selected {
                            theme::ACCENT_TEXT
                        } else {
                            theme::TEXT_SECONDARY
                        },
                    );
                    if page == app.page {
                        painter.circle_filled(
                            number.left_center() - egui::vec2(8.0, 0.0),
                            3.0,
                            theme::ACCENT,
                        );
                    }
                }
            }
        });
        self.offset = output.state.offset.y;
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, repeat: bool) -> egui::InputState {
        let mut input = egui::InputState::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    #[test]
    fn centers_on_open_and_reflows_without_fighting_manual_scroll() {
        let mut grid = PageOverview {
            selected: 50,
            ..Default::default()
        };
        assert_eq!(
            grid.reveal(5, 100, 600.0, false),
            Some(10.0 * PITCH - 200.0)
        );
        grid.columns = 5;
        assert_eq!(grid.reveal(5, 100, 600.0, false), None);
        assert_eq!(grid.reveal(5, 100, 600.0, true), Some(10.0 * PITCH - 400.0));
        assert_eq!(
            grid.reveal(10, 100, 600.0, false),
            Some(5.0 * PITCH - 200.0)
        );
        assert_eq!(
            grid.reveal(10, 51, 600.0, false),
            Some(6.0 * PITCH - GAP - 600.0)
        );
    }

    #[test]
    fn navigating_does_not_commit_until_enter() {
        let mut grid = PageOverview {
            selected: 4,
            columns: 5,
            ..Default::default()
        };
        for (k, page) in [
            (Key::ArrowRight, 5),
            (Key::ArrowDown, 10),
            (Key::ArrowDown, 11),
            (Key::ArrowRight, 11),
            (Key::ArrowUp, 6),
            (Key::ArrowLeft, 5),
            (Key::Home, 0),
            (Key::ArrowLeft, 0),
            (Key::End, 11),
        ] {
            assert_eq!(grid.navigate(&key(k, false), 5, 12), Action::Stay);
            assert_eq!(grid.selected, page);
        }
        assert_eq!(grid.navigate(&key(Key::Enter, true), 5, 12), Action::Stay);
        assert_eq!(
            grid.navigate(&key(Key::Enter, false), 5, 12),
            Action::Jump(11)
        );
    }

    #[test]
    fn preview_browses_single_pages_and_cancels_stale_jobs_without_jumping() {
        let mut grid = PageOverview {
            selected: 4,
            columns: 5,
            ..Default::default()
        };
        assert_eq!(grid.navigate(&key(Key::Space, false), 5, 12), Action::Stay);
        let pending = Arc::new(PreviewResult::new());
        let token = Arc::downgrade(&pending);
        grid.preview.as_mut().unwrap().result = Some(pending);
        assert_eq!(grid.navigate(&key(Key::Space, true), 5, 12), Action::Stay);
        assert_eq!(token.strong_count(), 1);
        assert_eq!(
            grid.navigate(&key(Key::ArrowDown, false), 5, 12),
            Action::Stay
        );
        assert_eq!(grid.selected, 5);
        assert_eq!(token.strong_count(), 0);
        assert_eq!(grid.navigate(&key(Key::Escape, false), 5, 12), Action::Stay);
        assert!(grid.preview.is_none());
        assert_eq!(grid.selected, 5);
        assert_eq!(grid.navigate(&key(Key::Escape, true), 5, 12), Action::Stay);
        assert_eq!(
            grid.navigate(&key(Key::Escape, false), 5, 12),
            Action::Cancel
        );
    }

    #[test]
    fn preview_space_returns_to_grid_and_enter_is_an_explicit_jump() {
        let mut grid = PageOverview {
            columns: 3,
            ..Default::default()
        };
        for k in [Key::Space, Key::End, Key::ArrowRight, Key::Space] {
            assert_eq!(grid.navigate(&key(k, false), 3, 22), Action::Stay);
        }
        assert!(grid.preview.is_none());
        assert_eq!(grid.selected, 21);
        assert_eq!(grid.reveal(3, 22, 400.0, true), Some(7.0 * PITCH - 200.0));
        for k in [Key::Space, Key::ArrowLeft] {
            assert_eq!(grid.navigate(&key(k, false), 3, 22), Action::Stay);
        }
        assert!(grid.preview.is_some());
        assert_eq!(grid.navigate(&key(Key::Enter, true), 3, 22), Action::Stay);
        assert_eq!(
            grid.navigate(&key(Key::Enter, false), 3, 22),
            Action::Jump(20)
        );
        assert_eq!(grid.navigate(&key(Key::Tab, false), 3, 22), Action::Cancel);
    }

    #[test]
    fn uncached_preview_recovers_from_a_bad_page_and_obeys_texture_limits() {
        use std::time::{Duration, Instant};
        let ctx = egui::Context::default();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("page.png");
        let request = || {
            let result = Preview::request(
                &ctx,
                Ok(crate::PageSource::File {
                    path: path.clone(),
                    extracted: false,
                }),
                crate::PageEffects {
                    trim_margins: false,
                    tone: Default::default(),
                    reduce_moire: crate::halftone::Mode::Off,
                },
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(texture) = result.get() {
                    return texture.as_ref().map(|t| t.size());
                }
                assert!(Instant::now() < deadline, "overview preview timed out");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        std::fs::write(&path, b"broken").unwrap();
        assert_eq!(request(), None);
        image::RgbImage::new(3000, 1).save(&path).unwrap();
        for (limit, expected) in [(2048, None), (4096, Some([3000, 1]))] {
            let input = egui::RawInput {
                max_texture_side: Some(limit),
                ..Default::default()
            };
            let _ = ctx.run(input, |_| {});
            assert_eq!(request(), expected);
        }
    }

    #[test]
    fn tab_opens_once_and_cancels_on_the_next_distinct_press() {
        let mut grid = PageOverview::default();
        assert_eq!(grid.navigate(&key(Key::Tab, false), 2, 3), Action::Stay);
        grid.columns = 2;
        assert_eq!(grid.navigate(&key(Key::Tab, true), 2, 3), Action::Stay);
        assert_eq!(grid.navigate(&key(Key::Tab, false), 2, 3), Action::Cancel);
        assert_eq!(
            grid.navigate(&key(Key::Escape, false), 2, 3),
            Action::Cancel
        );
        grid.menu_open = true;
        assert_eq!(grid.navigate(&key(Key::Escape, false), 2, 3), Action::Stay);
    }
}
