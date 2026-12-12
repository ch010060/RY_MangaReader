// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{continuous_toc::decode_thumbnail, egui, icons, theme, Book, PageSource};
use std::{
    collections::VecDeque,
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

const DWELL_SECONDS: f64 = 0.075;
const CACHE_SIZE: usize = 12;

#[derive(Default)]
pub(crate) struct PageScrub {
    id: Option<egui::Id>,
    dragging: Option<usize>,
    target: Option<(usize, f64)>,
    suppress_hover: bool,
    generation: u64,
    worker: Option<Worker>,
    cache: VecDeque<(usize, Option<egui::TextureHandle>)>,
}

impl PageScrub {
    pub(crate) fn reset(&mut self) {
        self.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.cache.clear();
    }

    pub(crate) fn cancel(&mut self) -> bool {
        self.id = None;
        self.suppress_hover |= self.is_dragging() || self.target.is_some();
        self.target = None;
        self.dragging.take().is_some()
    }

    pub(crate) fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.id.is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        book: &Book,
        path: Option<&Path>,
        visible: &[usize],
    ) -> Option<usize> {
        let current = *visible.first()?;
        let len = book.len();
        let mut value = self.dragging.unwrap_or(current) + 1;
        ui.spacing_mut().slider_width = (ui.available_width() - 360.0).clamp(80.0, 220.0);
        let response = ui.add(
            egui::Slider::new(&mut value, 1..=len)
                .step_by(1.0)
                .smart_aim(false)
                .show_value(false),
        );
        self.id = Some(response.id);
        // Unlike a button, the slider does not activate on Space or Enter.
        icons::paint_keyboard_focus(ui, &response, theme::ROUNDING_CONTROL);
        if !ui.is_enabled() || !ui.input(|i| i.focused) {
            self.cancel();
            return None;
        }
        // The outer response includes a horizontal layout. Use the actual circular
        // handle's travel range for hover so the preview agrees with a click.
        let rect = ui
            .ctx()
            .read_response(response.id)
            .map_or(response.rect, |r| r.rect);
        let hover = response.hover_pos().filter(|p| rect.contains(*p));
        let hovered_page = hover.map(|p| {
            let rail = rect.x_range().shrink(rect.height() / 2.5);
            egui::remap_clamp(p.x, rail, 0.0..=(len - 1) as f32).round() as usize
        });
        let primary = egui::PointerButton::Primary;
        let mut jump = None;
        if response.dragged_by(primary) {
            if response.drag_started() || self.is_dragging() {
                self.dragging = Some(value - 1);
            } else {
                // Escape, a modal, or a book change cancelled this gesture.
                ui.ctx().stop_dragging();
                ui.ctx().request_repaint();
            }
        } else {
            let was_dragging = self.dragging.take().is_some();
            if response.drag_stopped_by(primary) && was_dragging {
                jump = Some(value - 1);
            } else if ui.input(|i| i.pointer.primary_pressed() && i.pointer.primary_clicked()) {
                // egui's drag-only slider misses a press + release in one frame.
                jump = hovered_page;
            } else if response.changed() && response.interact_pointer_pos().is_none() {
                // egui counts modified arrows too. Keep book shortcuts with the reader.
                let switching_books = ui.input(|i| {
                    i.events.iter().any(|event| {
                        matches!(
                            event, egui::Event::Key {
                                key: egui::Key::ArrowLeft | egui::Key::ArrowRight,
                                pressed: true, modifiers, ..
                            } if modifiers.ctrl || modifiers.command
                        )
                    })
                });
                if !switching_books {
                    // A one-page increment within the spread would snap back to its start.
                    let page = value - 1;
                    jump = if page > current && visible.contains(&page) {
                        Some(visible.last()? + 1).filter(|&next| next < len)
                    } else {
                        Some(page)
                    };
                }
            }
        }
        // Keep the page unobscured after a jump or Escape, even if the pointer
        // stays over the slider while the new page loads.
        if jump.is_some() || response.drag_stopped() {
            self.suppress_hover = true;
        } else if self.is_dragging()
            || ui.input(|i| {
                !i.pointer.primary_down()
                    && !i.pointer.primary_released()
                    && i.pointer.delta() != egui::Vec2::ZERO
            })
        {
            self.suppress_hover = false;
        }
        if self.suppress_hover {
            self.target = None;
            return jump.filter(|page| *page != current);
        }
        let now = ui.input(|i| i.time);
        if let Some(page) = self.dragging.or(hovered_page) {
            if self.target.map(|t| t.0) != Some(page) {
                self.target = Some((page, now + DWELL_SECONDS));
            }
            let x = ui
                .input(|i| i.pointer.latest_pos())
                .map_or(rect.center().x, |p| p.x);
            let texture = self.preview(ui.ctx(), book, path, page, now);
            paint_preview(
                ui.ctx(),
                egui::pos2(x.clamp(rect.left(), rect.right()), rect.top()),
                page,
                len,
                texture,
            );
        } else {
            self.target = None;
        }
        jump.filter(|page| *page != current)
    }

    fn preview(
        &mut self,
        ctx: &egui::Context,
        book: &Book,
        path: Option<&Path>,
        page: usize,
        now: f64,
    ) -> Option<&egui::TextureHandle> {
        if let Some(worker) = &mut self.worker {
            if let Ok(image) = worker.results.try_recv() {
                if let Some((generation, index)) = worker.busy.take() {
                    if generation == self.generation {
                        let texture = image.map(|image| {
                            ctx.load_texture(
                                format!("scrub-{index}"),
                                image,
                                egui::TextureOptions::LINEAR,
                            )
                        });
                        self.cache.push_front((index, texture));
                        self.cache.truncate(CACHE_SIZE);
                    }
                }
            }
        }
        if let Some(hit) = self.cache.iter().find(|(index, _)| *index == page) {
            return hit.1.as_ref();
        }
        // While moving, show the number immediately but decode only after a pause.
        // No queued jobs: the worker's repaint always rechecks the latest target.
        let wait = self.target?.1 - now;
        if wait > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        } else {
            let worker = self.worker.get_or_insert_with(|| Worker::new(ctx.clone()));
            if worker.busy.is_none() {
                if let Ok(source) = book.page_source(page, path) {
                    if worker.jobs.send(source).is_ok() {
                        worker.busy = Some((self.generation, page));
                    }
                }
            }
        }
        None
    }
}

struct Worker {
    jobs: Sender<PageSource>,
    results: Receiver<Option<egui::ColorImage>>,
    busy: Option<(u64, usize)>,
}

impl Worker {
    fn new(ctx: egui::Context) -> Self {
        let (jobs, requests) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(source) = requests.recv() {
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    decode_thumbnail(source)
                }))
                .unwrap_or(None);
                if tx.send(image).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            jobs,
            results,
            busy: None,
        }
    }
}

fn paint_preview(
    ctx: &egui::Context,
    anchor: egui::Pos2,
    page: usize,
    len: usize,
    texture: Option<&egui::TextureHandle>,
) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("page-scrub"),
    ));
    let size = texture.map_or(egui::Vec2::ZERO, |texture| {
        let size = texture.size_vec2();
        size * (144.0 / size.x).min(176.0 / size.y)
    });
    let width = (size.x + 12.0).max(112.0);
    let screen = ctx.screen_rect();
    let left = (anchor.x - width / 2.0)
        .min(screen.right() - width - 4.0)
        .max(screen.left() + 4.0);
    let bottom = anchor.y - 8.0;
    let rect = egui::Rect::from_min_max(
        egui::pos2(left, bottom - 30.0 - size.y),
        egui::pos2(left + width, bottom),
    );
    painter.rect(
        rect,
        theme::ROUNDING_CARD,
        theme::SURFACE_CHROME,
        egui::Stroke::new(1.0_f32, theme::BORDER_STRONG),
    );
    if let Some(texture) = texture {
        let center = rect.center_top() + egui::vec2(0.0, 6.0 + size.y / 2.0);
        painter.image(
            texture.id(),
            egui::Rect::from_center_size(center, size),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
    painter.text(
        rect.center_bottom() - egui::vec2(0.0, 14.0),
        egui::Align2::CENTER_CENTER,
        format!("{} / {len}", page + 1),
        egui::FontId::monospace(12.0),
        theme::TEXT_PRIMARY,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    struct Fixture {
        ctx: egui::Context,
        scrub: PageScrub,
        rect: egui::Rect,
    }

    impl Fixture {
        fn new() -> Self {
            let mut fixture = Self {
                ctx: egui::Context::default(),
                scrub: PageScrub::default(),
                rect: egui::Rect::NOTHING,
            };
            fixture.frame(vec![]);
            fixture
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> Option<usize> {
            self.frame_on(&[0], events)
        }

        fn frame_on(&mut self, visible: &[usize], events: Vec<egui::Event>) -> Option<usize> {
            let mut jump = None;
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let book = Book::Folder {
                files: vec![Default::default(); 101],
            };
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        jump = self.scrub.show(ui, &book, None, visible).or(jump);
                    });
                    self.rect = ctx.read_response(self.scrub.id.unwrap()).unwrap().rect;
                });
            });
            jump
        }
    }

    #[test]
    fn only_release_commits_even_when_released_outside_rail() {
        let mut f = Fixture::new();
        let middle = f.rect.center();
        let end = f.rect.right_center() + egui::vec2(40.0, -10.0);
        assert_eq!(f.frame(vec![egui::Event::PointerMoved(middle)]), None);
        assert_eq!(f.scrub.target.map(|t| t.0), Some(50));
        assert_eq!(f.frame(vec![button(middle, true)]), None);
        assert!(f.scrub.is_dragging());
        assert_eq!(f.frame(vec![egui::Event::PointerMoved(end)]), None);
        assert_eq!(f.scrub.target.map(|t| t.0), Some(100));
        assert_eq!(f.frame(vec![button(end, false)]), Some(100));
        assert_eq!(f.frame(vec![]), None);
    }

    #[test]
    fn escape_abandons_drag_and_allows_new_click() {
        let mut f = Fixture::new();
        let middle = f.rect.center();
        assert_eq!(f.frame(vec![button(middle, true)]), None);
        assert!(f.scrub.cancel());
        assert_eq!(
            f.frame(vec![egui::Event::PointerMoved(f.rect.right_center())]),
            None
        );
        assert_eq!(f.frame(vec![button(f.rect.right_center(), false)]), None);
        assert_eq!(f.frame(vec![]), None);
        assert!(f.scrub.target.is_none());
        assert_eq!(
            f.frame(vec![button(middle, true), button(middle, false)]),
            Some(50)
        );
    }

    #[test]
    fn release_hides_preview_until_pointer_moves_again() {
        let mut f = Fixture::new();
        let middle = f.rect.center();
        assert_eq!(f.frame(vec![button(middle, true)]), None);
        assert!(f.scrub.target.is_some());
        assert_eq!(f.frame(vec![button(middle, false)]), Some(50));
        assert!(f.scrub.target.is_none());
        assert_eq!(f.frame(vec![]), None);
        assert!(f.scrub.target.is_none());
        let other = middle + egui::vec2(8.0, 0.0);
        assert_eq!(f.frame(vec![egui::Event::PointerMoved(other)]), None);
        assert!(f.scrub.target.is_some());
    }

    #[test]
    fn pending_thumbnail_never_queues_intermediate_pages_or_leaks_across_books() {
        let ctx = egui::Context::default();
        let book = Book::Folder {
            files: vec!["a".into(), "b".into(), "c".into()],
        };
        let (jobs, rx) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        let mut scrub = PageScrub {
            worker: Some(Worker {
                jobs,
                results,
                busy: None,
            }),
            ..Default::default()
        };
        for page in 0..3 {
            scrub.target = Some((page, 1.0));
            assert!(scrub.preview(&ctx, &book, None, page, 2.0).is_none());
        }
        assert!(
            matches!(rx.try_recv(), Ok(PageSource::File { path, .. }) if path == Path::new("a"))
        );
        assert!(rx.try_recv().is_err());
        scrub.reset();
        scrub.target = Some((2, 3.0));
        tx.send(None).unwrap();
        assert!(scrub.preview(&ctx, &book, None, 2, 4.0).is_none());
        assert!(scrub.cache.is_empty());
        assert!(
            matches!(rx.try_recv(), Ok(PageSource::File { path, .. }) if path == Path::new("c"))
        );
        tx.send(Some(egui::ColorImage::new([1, 1], egui::Color32::WHITE)))
            .unwrap();
        assert!(scrub.preview(&ctx, &book, None, 2, 5.0).is_some());
        assert!(scrub.preview(&ctx, &book, None, 2, 6.0).is_some());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn keyboard_steps_past_the_visible_pages_and_leaves_book_shortcuts_alone() {
        let mut f = Fixture::new();
        f.ctx.memory_mut(|m| m.request_focus(f.scrub.id.unwrap()));
        assert!(f.scrub.has_focus(&f.ctx));
        assert!(!icons::control_has_keyboard_focus(&f.ctx));
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let right = || key(egui::Key::ArrowRight, egui::Modifiers::NONE);
        assert_eq!(f.frame(vec![right()]), Some(1));
        assert_eq!(f.frame_on(&[7, 8], vec![right()]), Some(9));
        assert_eq!(f.frame_on(&[99, 100], vec![right()]), None);
        let left = key(egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert_eq!(f.frame_on(&[7, 8], vec![left]), Some(6));
        for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::COMMAND] {
            assert_eq!(
                f.frame_on(&[7, 8], vec![key(egui::Key::ArrowRight, modifiers)]),
                None
            );
        }
    }
}
