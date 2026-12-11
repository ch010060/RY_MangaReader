// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    decode_dynamic, read_file_limited_to, texture_color_image, tr, Language, MAX_ENTRY_BYTES,
};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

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
    // Only one decode runs at a time. Switching images while it runs replaces the pending request.
    decoding: Option<(PathBuf, Receiver<Option<egui::ColorImage>>)>,
}

struct Preview {
    path: PathBuf,
    texture: Option<egui::TextureHandle>,
    loading: bool,
}

impl QuickPreview {
    pub(crate) fn is_open(&self) -> bool {
        self.visible.is_some()
    }

    pub(crate) fn open(&mut self, path: PathBuf, thumbnail: Option<egui::TextureHandle>) {
        self.visible = Some(Preview {
            path,
            texture: thumbnail,
            loading: true,
        });
    }

    pub(crate) fn close(&mut self) {
        self.visible = None;
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        if let Some((path, receiver)) = &self.decoding {
            let image = match receiver.try_recv() {
                Ok(image) => image,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            };
            if let Some(preview) = self
                .visible
                .as_mut()
                .filter(|preview| preview.path == *path)
            {
                preview.texture = image.map(|image| {
                    ctx.load_texture("quick-preview", image, egui::TextureOptions::LINEAR)
                });
                preview.loading = false;
            }
            self.decoding = None;
        }
        if let Some(preview) = self.visible.as_mut().filter(|preview| preview.loading) {
            let (sender, receiver) = mpsc::channel();
            let path = preview.path.clone();
            let worker_ctx = ctx.clone();
            let worker = std::thread::Builder::new()
                .name("quick-preview".to_string())
                .spawn(move || {
                    let image = std::panic::catch_unwind(|| decode_preview(&path))
                        .ok()
                        .flatten();
                    let _ = sender.send(image);
                    worker_ctx.request_repaint();
                });
            if worker.is_ok() {
                self.decoding = Some((preview.path.clone(), receiver));
            } else {
                preview.texture = None;
                preview.loading = false;
            }
        }
    }

    pub(crate) fn show(&self, ctx: &egui::Context, lang: Language) {
        let Some(preview) = &self.visible else {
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
                painter.rect_filled(rect, 0.0, egui::Color32::from_gray(12));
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
                        egui::Color32::LIGHT_GRAY,
                    );
                }
            });
    }
}

fn decode_preview(path: &Path) -> Option<egui::ColorImage> {
    let bytes = read_file_limited_to(path, MAX_ENTRY_BYTES).ok()?;
    let decoded = decode_dynamic(&bytes).ok()?;
    Some(texture_color_image(decoded.image).0)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(shortcut(&[plain.clone()], false, true), Shortcut::Open);
        assert_eq!(shortcut(&[plain.clone()], true, false), Shortcut::Close);
        assert_eq!(shortcut(&[plain], false, false), Shortcut::None);
        for event in [
            space(true, egui::Modifiers::NONE),
            space(false, egui::Modifiers::COMMAND),
        ] {
            assert_eq!(shortcut(&[event.clone()], false, true), Shortcut::None);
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
        assert_eq!(shortcut(&[escape.clone()], true, false), Shortcut::Close);
        assert_eq!(shortcut(&[escape], false, true), Shortcut::None);
    }
}
