// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    archive_image, decode_dynamic, detect_archive, file_info::ReaderHud, is_image_name,
    natural_cmp, open_7z, read_file_limited, render_pdf_page, texture_color_image, theme, tr,
    ArcKind, Book, EntryKind, Language, SortSpec, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_FILES,
    MAX_TEXTURE_SIDE,
};
use eframe::egui;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering::SeqCst},
    mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
    Arc,
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Shortcut {
    None,
    Open,
    Close,
}

pub(crate) fn plain_space(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key { key: egui::Key::Space, pressed: true, modifiers, .. }
            if modifiers.is_none()
    )
}

pub(crate) fn fresh_escape(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: egui::Key::Escape,
            pressed: true,
            repeat: false,
            ..
        }
    )
}

pub(crate) fn shortcut(events: &[egui::Event], open: bool, can_open: bool) -> Shortcut {
    let space = events
        .iter()
        .any(|event| plain_space(event) && matches!(event, egui::Event::Key { repeat: false, .. }));
    if open && (space || events.iter().any(fresh_escape)) {
        Shortcut::Close
    } else if !open && can_open && space {
        Shortcut::Open
    } else {
        Shortcut::None
    }
}

#[derive(Default)]
pub(crate) struct QuickPreview {
    visible: Option<Preview>,
    discard_wheel_tail: bool,
    // One worker even across rapid close/reopen. Each preview has its own
    // channels so late frames can never leak into a different session.
    worker: Option<Sender<Session>>,
}

struct Preview {
    texture: Option<egui::TextureHandle>,
    loading: bool,
    target: usize,
    count: Option<usize>,
    requests: Sender<usize>,
    frames: Receiver<Frame>,
    cancelled: Arc<AtomicBool>,
    hud: ReaderHud,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.cancelled.store(true, SeqCst);
    }
}

struct Frame {
    page: usize,
    count: usize,
    image: Option<egui::ColorImage>,
}

struct Session {
    path: PathBuf,
    kind: EntryKind,
    sort: SortSpec,
    requests: Receiver<usize>,
    frames: SyncSender<Frame>,
    cancelled: Arc<AtomicBool>,
}

impl QuickPreview {
    pub(crate) fn discard_scroll(&mut self, ctx: &egui::Context, blocked: bool) {
        let discarded = ctx.input_mut(|input| {
            if blocked {
                self.discard_wheel_tail = true;
            } else if input.raw_scroll_delta != egui::Vec2::ZERO
                || input.smooth_scroll_delta == egui::Vec2::ZERO
            {
                self.discard_wheel_tail = false;
            }
            if !self.discard_wheel_tail {
                return false;
            }

            // egui carries unapplied wheel input over to later frames for smooth scrolling.
            let discarded = input.smooth_scroll_delta != egui::Vec2::ZERO;
            input.raw_scroll_delta = egui::Vec2::ZERO;
            input.smooth_scroll_delta = egui::Vec2::ZERO;
            discarded
        });
        if discarded {
            ctx.request_repaint();
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.visible.is_some()
    }

    pub(crate) fn open(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        kind: EntryKind,
        sort: SortSpec,
        thumbnail: Option<egui::TextureHandle>,
    ) {
        let worker = self.worker.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Session>();
            let ctx = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("quick-preview".to_string())
                .spawn(move || {
                    for session in rx {
                        if !session.cancelled.load(SeqCst) {
                            session.run(&ctx);
                        }
                    }
                });
            tx
        });
        let (requests, rx) = mpsc::channel();
        let (tx, frames) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let _ = requests.send(0);
        let _ = worker.send(Session {
            path: path.to_owned(),
            kind,
            sort,
            requests: rx,
            frames: tx,
            cancelled: cancelled.clone(),
        });
        self.visible = Some(Preview {
            texture: thumbnail,
            loading: true,
            target: 0,
            count: (kind == EntryKind::Image).then_some(1),
            requests,
            frames,
            cancelled,
            hud: ReaderHud::default(),
        });
    }

    pub(crate) fn close(&mut self) {
        self.visible = None;
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        let Some(preview) = self.visible.as_mut() else {
            return;
        };
        let target = ctx.input_mut(|input| {
            let mut target = preview.target;
            input.events.retain(|event| {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                {
                    if modifiers.is_none() {
                        match key {
                            egui::Key::ArrowLeft => target = target.saturating_sub(1),
                            egui::Key::ArrowRight => {
                                let last = preview.count.unwrap_or(usize::MAX).saturating_sub(1);
                                target = target.saturating_add(1).min(last);
                            }
                            _ => return true,
                        }
                        return false;
                    }
                }
                true
            });
            target
        });
        if target != preview.target {
            preview.target = target;
            if !preview.loading {
                preview.loading = true;
                let _ = preview.requests.send(target);
            }
        }
        if !preview.loading {
            return;
        }
        match preview.frames.try_recv() {
            Ok(frame) => {
                preview.count = Some(frame.count);
                preview.target = preview.target.min(frame.count.saturating_sub(1));
                if preview.target == frame.page {
                    preview.texture = frame.image.map(|image| {
                        ctx.load_texture("quick-preview", image, egui::TextureOptions::LINEAR)
                    });
                    preview.loading = false;
                } else {
                    // Coalesce repeated arrows into one request, once the
                    // previous decode completes and the page count is known.
                    let _ = preview.requests.send(preview.target);
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                preview.texture = None;
                preview.loading = false;
                self.worker = None;
            }
        }
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context, lang: Language, info: bool, toast: bool) {
        let Some(preview) = &mut self.visible else {
            return;
        };
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("quick-preview"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .default_size(screen.size())
            .movable(false)
            .constrain(false)
            .sense(egui::Sense::click_and_drag())
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::hover());
                let painter = ui.painter();
                painter.rect_filled(rect, 0.0, theme::CANVAS_READ);
                if let Some(texture) = &preview.texture {
                    let size = texture.size_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    painter.image(
                        texture.id(),
                        egui::Rect::from_center_size(rect.center(), size * scale),
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    let message = if preview.loading {
                        "載入中…"
                    } else {
                        "無法預覽圖片"
                    };
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(lang, message),
                        egui::TextStyle::Body.resolve(ui.style()),
                        theme::TEXT_SECONDARY,
                    );
                }
            });
        if let Some(count) = preview.count.filter(|&count| count > 1) {
            let ready = (!preview.loading).then_some((preview.target, preview.target));
            preview.hud.show(ctx, info, ready, count, false, toast);
        }
    }
}

impl Session {
    fn run(self, ctx: &egui::Context) {
        let mut source = catch_unwind(AssertUnwindSafe(|| Source::open(&self)))
            .ok()
            .flatten();
        let count = source.as_ref().map_or(0, Source::len);
        while let Ok(page) = self.requests.recv() {
            if self.cancelled.load(SeqCst) {
                break;
            }
            let image = source.as_mut().and_then(|source| {
                catch_unwind(AssertUnwindSafe(|| source.decode(&self, page)))
                    .ok()
                    .flatten()
            });
            if self.frames.send(Frame { page, count, image }).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    }
}

// A private, read-only book on the worker. No progress, completion or
// per-work preferences are shared with the main reader.
enum Source {
    Single,
    Paged(Book),
    Solid(ArcKind, Vec<usize>),
}

impl Source {
    fn open(session: &Session) -> Option<Self> {
        if session.kind == EntryKind::Image {
            return Some(Self::Single);
        }
        if session.kind == EntryKind::Archive {
            let kind = detect_archive(&session.path)?;
            if kind == ArcKind::Zip {
                return Some(Self::Paged(
                    crate::zip_reader::open(&session.path, Some(&session.cancelled)).ok()?,
                ));
            }
            return Some(Self::Solid(
                kind,
                solid_order(&session.path, kind, &session.cancelled)?,
            ));
        }
        let (book, _, _) = Book::open(&session.path, session.sort).ok()?;
        Some(Self::Paged(book))
    }

    fn len(&self) -> usize {
        match self {
            Self::Single => 1,
            Self::Paged(book) => book.len(),
            Self::Solid(_, order) => order.len(),
        }
    }

    fn decode(&mut self, session: &Session, page: usize) -> Option<egui::ColorImage> {
        let bytes = match self {
            Self::Single => read_file_limited(&session.path).ok()?,
            Self::Paged(Book::Pdf { pdf, .. }) => {
                return render_pdf_page(pdf, page, MAX_TEXTURE_SIDE).ok();
            }
            Self::Paged(book) => book.read(page).ok()?,
            Self::Solid(kind, order) => archive_image(
                &session.path,
                *kind,
                *order.get(page)?,
                Some(&session.cancelled),
            )?,
        };
        if session.cancelled.load(SeqCst) {
            return None;
        }
        Some(texture_color_image(decode_dynamic(&bytes).ok()?.image).0)
    }
}

// List headers only, then map natural reading order to the ordinal used by
// archive_image. Equal names are distinct pages and keep their archive order.
fn solid_order(path: &Path, kind: ArcKind, cancelled: &AtomicBool) -> Option<Vec<usize>> {
    let mut pages = Vec::new();
    let mut add = |name: &str| {
        if is_image_name(name) {
            if pages.len() >= MAX_EXTRACT_FILES {
                return None;
            }
            pages.push((name.to_owned(), pages.len()));
        }
        Some(())
    };
    match kind {
        ArcKind::SevenZ => {
            let reader = open_7z(path).ok()?;
            let files = &reader.archive().files;
            if files.len() > MAX_ARCHIVE_ENTRIES {
                return None;
            }
            for entry in files {
                if entry.has_stream() && !entry.is_directory() {
                    add(entry.name())?;
                }
            }
        }
        ArcKind::Rar => {
            let headers = unrar::Archive::new(path).open_for_listing().ok()?;
            for (index, entry) in headers.enumerate() {
                if index >= MAX_ARCHIVE_ENTRIES || cancelled.load(SeqCst) {
                    return None;
                }
                let entry = entry.ok()?;
                if entry.is_file() {
                    add(&entry.filename.to_string_lossy())?;
                }
            }
        }
        ArcKind::Zip => return None,
    }
    if pages.is_empty() {
        return None;
    }
    pages.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    Some(pages.into_iter().map(|(_, index)| index).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use std::time::{Duration, Instant};

    fn png(width: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, 1)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn read_preview(
        ctx: &egui::Context,
        quick: &mut QuickPreview,
        keys: &[egui::Key],
    ) -> (usize, usize, Option<usize>) {
        let mut input = egui::RawInput::default();
        for &key in keys {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = ctx.run(std::mem::take(&mut input), |ctx| quick.poll(ctx));
            let preview = quick.visible.as_ref().unwrap();
            if !preview.loading {
                return (
                    preview.target,
                    preview.count.unwrap(),
                    preview.texture.as_ref().map(|t| t.size()[0]),
                );
            }
            assert!(Instant::now() < deadline, "preview worker timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn preview_browses_cbz_in_reading_order_and_clamps_without_changing_works() {
        use egui::Key::{ArrowLeft, ArrowRight};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.cbz");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for width in [10, 2, 3] {
            zip.start_file(
                format!("{width}.png"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(&png(width)).unwrap();
        }
        drop(zip.finish().unwrap());
        let sort = SortSpec {
            key: crate::SortKey::Name,
            asc: false,
        };
        let mut quick = QuickPreview::default();
        let ctx = egui::Context::default();
        quick.open(&ctx, &path, EntryKind::Archive, sort, None);
        assert_eq!(read_preview(&ctx, &mut quick, &[]), (0, 3, Some(2)));
        assert_eq!(
            read_preview(&ctx, &mut quick, &[ArrowLeft]),
            (0, 3, Some(2))
        );
        assert_eq!(
            read_preview(&ctx, &mut quick, &[ArrowRight, ArrowRight, ArrowRight]),
            (2, 3, Some(10))
        );
        assert_eq!(
            read_preview(&ctx, &mut quick, &[ArrowLeft]),
            (1, 3, Some(3))
        );
        quick.close();
        assert!(!quick.is_open());
    }

    #[test]
    fn preview_reopen_drops_stale_results_and_uses_current_folder_sort() {
        let dir = tempfile::tempdir().unwrap();
        for width in [2, 10] {
            std::fs::write(dir.path().join(format!("{width}.png")), png(width)).unwrap();
        }
        let mut quick = QuickPreview::default();
        let ctx = egui::Context::default();
        let mut sort = SortSpec {
            key: crate::SortKey::Name,
            asc: true,
        };
        quick.open(&ctx, dir.path(), EntryKind::Folder, sort, None);
        let first = quick.visible.as_ref().unwrap().cancelled.clone();
        quick.close();
        assert!(first.load(SeqCst));
        sort.asc = false;
        quick.open(&ctx, dir.path(), EntryKind::Folder, sort, None);
        assert_eq!(read_preview(&ctx, &mut quick, &[]), (0, 2, Some(10)));
        assert_eq!(
            read_preview(&ctx, &mut quick, &[egui::Key::ArrowRight]),
            (1, 2, Some(2))
        );
        quick.close();
        quick.open(
            &ctx,
            &dir.path().join("10.png"),
            EntryKind::Image,
            sort,
            None,
        );
        assert_eq!(
            read_preview(&ctx, &mut quick, &[egui::Key::ArrowRight]),
            (0, 1, Some(10))
        );
    }

    #[test]
    fn early_arrows_are_coalesced_and_broken_pages_do_not_close_preview() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("1.png"), b"invalid").unwrap();
        std::fs::write(dir.path().join("2.png"), png(4)).unwrap();
        let mut quick = QuickPreview::default();
        let ctx = egui::Context::default();
        let sort = SortSpec {
            key: crate::SortKey::Name,
            asc: true,
        };
        quick.open(&ctx, dir.path(), EntryKind::Folder, sort, None);
        // No frames have been polled yet, so the final page index is unknown.
        let right = egui::Key::ArrowRight;
        assert_eq!(
            read_preview(&ctx, &mut quick, &[right, right]),
            (1, 2, Some(4))
        );
        assert_eq!(
            read_preview(&ctx, &mut quick, &[egui::Key::ArrowLeft]),
            (0, 2, None)
        );
        assert_eq!(read_preview(&ctx, &mut quick, &[right]), (1, 2, Some(4)));
    }

    #[test]
    fn space_toggles_only_on_a_fresh_unmodified_press() {
        let space = |repeat, modifiers| egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        };
        let plain = space(false, egui::Modifiers::NONE);
        assert_eq!(
            shortcut(std::slice::from_ref(&plain), false, true),
            Shortcut::Open
        );
        assert_eq!(
            shortcut(std::slice::from_ref(&plain), true, false),
            Shortcut::Close
        );
        assert_eq!(shortcut(&[plain], false, false), Shortcut::None);
        for event in [
            space(true, egui::Modifiers::NONE),
            space(false, egui::Modifiers::COMMAND),
        ] {
            assert_eq!(
                shortcut(std::slice::from_ref(&event), false, true),
                Shortcut::None
            );
            assert_eq!(shortcut(&[event], true, false), Shortcut::None);
        }
    }

    #[test]
    fn escape_closes_only_an_open_preview() {
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            shortcut(std::slice::from_ref(&escape), true, false),
            Shortcut::Close
        );
        assert_eq!(shortcut(&[escape], false, true), Shortcut::None);
    }

    #[test]
    fn preview_wheel_motion_does_not_carry_over_to_the_grid() {
        let ctx = egui::Context::default();
        let mut preview = QuickPreview::default();
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 25.0),
            modifiers: egui::Modifiers::NONE,
        };
        for (time, blocked, events) in [
            (0.0, true, vec![wheel.clone()]),
            (0.016, false, vec![]),
            (0.032, false, vec![wheel]),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    preview.discard_scroll(ctx, blocked);
                    let (raw, smooth) =
                        ctx.input(|input| (input.raw_scroll_delta, input.smooth_scroll_delta));
                    if time < 0.032 {
                        assert_eq!((raw, smooth), (egui::Vec2::ZERO, egui::Vec2::ZERO));
                    } else {
                        assert!(raw.y > 0.0 && smooth.y > 0.0);
                    }
                },
            );
        }
    }
}
