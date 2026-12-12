// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Page groups are bounded by the cover, landscape pages, videos and manual
//! corrections. Keep only the aspect classification when textures are evicted.

use super::{Book, EntryKind, FileEntry, PageSource};
use eframe::egui;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{mpsc, Arc};

#[derive(Default)]
pub(crate) struct SpreadLayout {
    video_breaks: BTreeSet<usize>,
    wide: BTreeSet<usize>,
    unknown: BTreeSet<usize>,
    failed_probes: BTreeSet<usize>,
    scan: Option<mpsc::Receiver<Vec<(usize, Option<bool>)>>>,
    lifetime: Arc<()>,
    waiting: Option<usize>,
}

impl SpreadLayout {
    pub(crate) fn new(count: usize, media: &[FileEntry]) -> Self {
        let mut layout = Self {
            unknown: (0..count).collect(),
            ..Default::default()
        };
        let mut index = 0;
        for entry in media {
            match entry.kind {
                EntryKind::Video => {
                    layout.video_breaks.insert(index);
                }
                EntryKind::Image => index += 1,
                _ => {}
            }
        }
        layout
    }

    pub(crate) fn has_cover(&self) -> bool {
        !self.video_at(0)
    }

    pub(crate) fn video_at(&self, page: usize) -> bool {
        self.video_breaks.contains(&page)
    }

    pub(crate) fn is_wide(&self, page: usize) -> bool {
        self.wide.contains(&page)
    }

    pub(crate) fn record(&mut self, page: usize, wide: bool) {
        self.unknown.remove(&page);
        self.failed_probes.remove(&page);
        if wide {
            self.wide.insert(page);
        } else {
            self.wide.remove(&page);
        }
    }

    // Pages following the most recent boundary pair by parity from that
    // boundary. This also makes backward navigation the inverse of forward.
    fn floor(&self, page: usize, cover: bool, manual: &BTreeSet<usize>) -> usize {
        usize::from(cover && self.has_cover())
            .max(self.wide.range(..page).next_back().map_or(0, |i| i + 1))
            .max(
                self.video_breaks
                    .range(..=page)
                    .next_back()
                    .copied()
                    .unwrap_or(0),
            )
            .max(manual.range(..=page).next_back().copied().unwrap_or(0))
            .min(page)
    }

    fn alone(&self, page: usize, cover: bool) -> bool {
        (cover && page == 0 && self.has_cover()) || self.is_wide(page)
    }

    pub(crate) fn pages(
        &self,
        page: usize,
        count: usize,
        cover: bool,
        manual: &BTreeSet<usize>,
    ) -> Vec<usize> {
        if self.alone(page, cover) || self.unknown.contains(&page) || self.waiting_for(page) {
            return vec![page];
        }
        let start = page - (page - self.floor(page, cover, manual)) % 2;
        let second = start + 1;
        if second < count
            && !self.is_wide(second)
            && !self.video_breaks.contains(&second)
            && !manual.contains(&second)
        {
            vec![start, second]
        } else {
            vec![start]
        }
    }

    pub(crate) fn waiting_for(&self, page: usize) -> bool {
        self.waiting == Some(page)
    }

    // Sequential reading obtains dimensions from the normal page decoder.
    // A jump into an unvisited range only needs headers back to the nearest
    // boundary. Batch them to keep both memory and UI work bounded.
    pub(crate) fn resolve(
        &mut self,
        ctx: &egui::Context,
        book: &Book,
        path: Option<&Path>,
        page: usize,
        cover: bool,
        manual: &BTreeSet<usize>,
    ) {
        self.waiting = None;
        if let Some(rx) = &self.scan {
            match rx.try_recv() {
                Ok(results) => {
                    self.scan = None;
                    for (i, wide) in results {
                        if self.unknown.contains(&i) {
                            if let Some(wide) = wide {
                                self.record(i, wide);
                            } else {
                                // A missing or invalid source stays unknown until the page
                                // loader runs. Do not re-scan it on every repaint.
                                self.failed_probes.insert(i);
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.scan = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.alone(page, cover) || self.unknown.contains(&page) {
            return;
        }
        let floor = self.floor(page, cover, manual);
        let mut missing = self
            .unknown
            .range(floor..page)
            .rev()
            .filter(|i| !self.failed_probes.contains(i))
            .peekable();
        if missing.peek().is_none() {
            return;
        }
        self.waiting = Some(page);
        if self.scan.is_some() {
            return;
        }
        let sources: Vec<_> = missing
            .take(256)
            .map(|&i| (i, book.page_source(i, path)))
            .collect();
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        let ctx = ctx.clone();
        let lifetime = Arc::downgrade(&self.lifetime);
        std::thread::spawn(move || {
            let mut zip = None;
            let mut results = Vec::new();
            for (i, source) in sources {
                if lifetime.strong_count() == 0 {
                    return; // The book was closed or resorted.
                }
                let wide = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    is_landscape(source.ok()?, &mut zip)
                }))
                .ok()
                .flatten();
                results.push((i, wide));
                if wide == Some(true) {
                    break;
                }
            }
            if tx.send(results).is_ok() {
                ctx.request_repaint();
            }
        });
    }
}

fn is_landscape(source: PageSource, zip: &mut Option<zip::ZipArchive<File>>) -> Option<bool> {
    match source {
        PageSource::File { path, .. } => {
            let file = File::open(path).ok()?;
            let size = file.metadata().ok()?.len();
            landscape_header(file, size)
        }
        PageSource::ZipEntry { path, index } => {
            if zip.is_none() {
                *zip = Some(zip::ZipArchive::new(File::open(path).ok()?).ok()?);
            }
            let entry = zip.as_mut()?.by_index(index).ok()?;
            let size = entry.size();
            landscape_header(entry, size)
        }
        PageSource::PdfPage { pdf, index } => {
            let (w, h) = pdf.pages().get(index)?.render_dimensions();
            Some(w > h)
        }
    }
}

// Mirror decode_dynamic's format dispatch and presentation transforms.
fn display_dimensions(bytes: &[u8], source_len: u64) -> Option<(u32, u32)> {
    use image::{ImageDecoder, ImageFormat};
    if super::avif::is_avif(bytes) {
        return super::avif::dimensions(bytes, source_len);
    }
    if super::jpeg_xl::is_jpeg_xl(bytes) {
        return super::jpeg_xl::dimensions(bytes);
    }
    let format = image::guess_format(bytes).ok()?;
    let mut decoder = super::limited_decoder(bytes, format).ok()?;
    let (w, h) = decoder.dimensions();
    if format == ImageFormat::Tiff && decoder.orientation().ok()?.to_exif() >= 5 {
        Some((h, w))
    } else {
        Some((w, h))
    }
}

fn landscape_header(mut reader: impl Read, source_len: u64) -> Option<bool> {
    if source_len == 0 || source_len > super::MAX_ENTRY_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    // Some files store metadata after a large profile or the pixel payload.
    // Only extend an inconclusive probe up to the normal page size limit.
    for limit in [4096, 65536, source_len] {
        (&mut reader)
            .take(limit - bytes.len() as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if let Some((w, h)) = display_dimensions(&bytes, source_len) {
            return Some(w > h);
        }
        if bytes.len() as u64 >= source_len || bytes.len() < limit as usize {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(count: usize, wide: &[usize]) -> SpreadLayout {
        let mut layout = SpreadLayout::new(count, &[]);
        for i in 0..count {
            layout.record(i, wide.contains(&i));
        }
        layout
    }

    #[test]
    fn cover_and_landscape_pages_are_alone_and_restart_the_pairing() {
        let view = layout(9, &[3, 7, 8]);
        let manual = BTreeSet::new();
        let pages = |i| view.pages(i, 9, true, &manual);
        assert_eq!(pages(0), [0]);
        assert_eq!(pages(1), [1, 2]);
        assert_eq!(pages(2), [1, 2]);
        assert_eq!(pages(3), [3]);
        assert_eq!(pages(4), [4, 5]);
        assert_eq!(pages(6), [6]);
        assert_eq!(pages(7), [7]);
        assert_eq!(pages(8), [8]);
    }

    #[test]
    fn manual_regrouping_leaves_previous_page_alone_and_is_reversible() {
        let view = layout(8, &[]);
        let mut manual = BTreeSet::from([2, 5]);
        assert_eq!(view.pages(1, 8, true, &manual), [1]);
        assert_eq!(view.pages(3, 8, true, &manual), [2, 3]);
        assert_eq!(view.pages(4, 8, true, &manual), [4]);
        assert_eq!(view.pages(5, 8, true, &manual), [5, 6]);
        manual.clear();
        assert_eq!(view.pages(2, 8, true, &manual), [1, 2]);
    }

    #[test]
    fn folder_videos_split_pairs_without_becoming_pages_or_extra_covers() {
        let media = [
            EntryKind::Video,
            EntryKind::Image,
            EntryKind::Image,
            EntryKind::Image,
            EntryKind::Video,
            EntryKind::Video,
            EntryKind::Image,
            EntryKind::Image,
        ]
        .map(|kind| FileEntry {
            path: Default::default(),
            name: String::new(),
            ext: String::new(),
            modified: std::time::UNIX_EPOCH,
            size: 0,
            kind,
        });
        let mut view = SpreadLayout::new(5, &media);
        for i in 0..5 {
            view.record(i, false);
        }
        let manual = BTreeSet::new();
        assert!(!view.has_cover());
        assert_eq!(view.pages(0, 5, true, &manual), [0, 1]);
        assert_eq!(view.pages(2, 5, true, &manual), [2]);
        assert_eq!(view.pages(4, 5, true, &manual), [3, 4]);
    }

    #[test]
    fn jumps_and_backward_steps_visit_exactly_the_same_groups_as_forward_steps() {
        const COUNT: usize = 7;
        for mask in 0..(1 << COUNT) {
            let wide: Vec<usize> = (0..COUNT).filter(|i| mask & (1 << i) != 0).collect();
            let view = layout(COUNT, &wide);
            for cover in [true, false] {
                for manual in [BTreeSet::new(), BTreeSet::from([1, 4])] {
                    let pages = |i| view.pages(i, COUNT, cover, &manual);
                    let mut next = 0;
                    let mut previous = vec![];
                    while next < COUNT {
                        let group = pages(next);
                        assert_eq!(group[0], next);
                        if next > 0 {
                            assert_eq!(pages(next - 1), previous);
                        }
                        for &i in &group {
                            assert_eq!(i, next);
                            assert_eq!(pages(i), group);
                            if wide.contains(&i) {
                                assert_eq!(group.len(), 1);
                            }
                            next += 1;
                        }
                        previous = group;
                    }
                    assert_eq!(next, COUNT);
                }
            }
        }
    }

    #[test]
    fn cbz_probe_reuses_archive_and_reads_jpeg_headers_in_page_order() {
        use std::io::{Cursor, Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("headers.cbz");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for (index, (w, h)) in [(512, 1024), (1024, 512)].into_iter().enumerate() {
            let mut data = Cursor::new(Vec::new());
            image::RgbImage::new(w, h)
                .write_to(&mut data, image::ImageFormat::Jpeg)
                .unwrap();
            assert!(data.get_ref().len() > 4096);
            zip.start_file(
                format!("{index}.jpg"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(data.get_ref()).unwrap();
        }
        zip.finish().unwrap();
        let mut handle = None;
        for index in [1, 0] {
            let page = PageSource::ZipEntry {
                path: path.clone(),
                index,
            };
            assert_eq!(is_landscape(page, &mut handle), Some(index == 1));
        }
    }

    #[test]
    fn late_jpeg_dimensions_and_inconclusive_probes() {
        use std::io::Cursor;
        let mut jpeg = Cursor::new(Vec::new());
        image::RgbImage::new(120, 80)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let mut bytes = vec![0xff, 0xd8];
        for _ in 0..2 {
            bytes.extend_from_slice(&[0xff, 0xfe, 0xa0, 0x02]);
            bytes.resize(bytes.len() + 40960, 0);
        }
        bytes.extend_from_slice(&jpeg.into_inner()[2..]);
        assert_eq!(landscape_header(&bytes[..], bytes.len() as u64), Some(true));
        let (tx, rx) = mpsc::channel();
        let mut view = SpreadLayout::new(2, &[]);
        view.record(1, false);
        view.scan = Some(rx);
        tx.send(vec![(0, None)]).unwrap();
        view.resolve(
            &egui::Context::default(),
            &Book::Folder { files: vec![] },
            None,
            1,
            false,
            &BTreeSet::new(),
        );
        assert!(view.unknown.contains(&0));
        assert!(!view.waiting_for(1));
        assert!(view.scan.is_none());
        view.record(0, true);
        assert_eq!(view.pages(1, 2, false, &BTreeSet::new()), [1]);
    }

    #[test]
    fn special_formats_use_display_dimensions_without_decoding_pixels() {
        let rotated = include_bytes!("../tests/fixtures/presentation.avif");
        let avif = include_bytes!("../tests/fixtures/transparent.avif");
        let jxl = include_bytes!("../tests/fixtures/transparent.jxl");
        // Model a larger AVIF by increasing the primary item's byte length
        // in iloc. The first 4 KiB still contains all the required metadata.
        let mut large = avif.to_vec();
        let iloc = large
            .windows(4)
            .position(|box_type| box_type == b"iloc")
            .unwrap();
        let size = iloc + 22;
        assert_eq!(&large[size..size + 4], &39_u32.to_be_bytes());
        large[size..size + 4].copy_from_slice(&100_000_u32.to_be_bytes());
        large.resize(100_448, 0);
        let mut reader = std::io::Cursor::new(&large);
        assert_eq!(
            landscape_header(&mut reader, large.len() as u64),
            Some(true)
        );
        assert_eq!(reader.position(), 4096);
        assert_eq!(
            landscape_header(&rotated[..], rotated.len() as u64),
            Some(false)
        );
        assert_eq!(landscape_header(&jxl[..72], jxl.len() as u64), Some(true));
    }

    #[test]
    fn jump_into_unseen_pages_resolves_headers_back_to_nearest_landscape() {
        for wide_page in [None, Some("transparent.avif"), Some("transparent.jxl")] {
            check_jump(wide_page);
        }
    }

    fn check_jump(wide_page: Option<&str>) {
        let dir = tempfile::tempdir().unwrap();
        let files = (0..7)
            .map(|i| {
                if let (2, Some(name)) = (i, wide_page) {
                    return Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/fixtures")
                        .join(name);
                }
                let path = dir.path().join(format!("{i}.png"));
                let (w, h) = if i == 2 { (120, 80) } else { (80, 120) };
                image::RgbImage::new(w, h).save(&path).unwrap();
                path
            })
            .collect();
        let book = Book::Folder { files };
        let ctx = egui::Context::default();
        let manual = BTreeSet::new();
        let mut view = SpreadLayout::new(7, &[]);
        view.record(5, false);
        view.resolve(&ctx, &book, Some(dir.path()), 5, false, &manual);
        assert!(view.waiting_for(5));
        assert_eq!(view.pages(5, 7, false, &manual), [5]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while view.waiting_for(5) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
            view.resolve(&ctx, &book, Some(dir.path()), 5, false, &manual);
        }
        assert_eq!(view.pages(5, 7, false, &manual), [5, 6]);
        assert!(view.is_wide(2));
        assert!(view.unknown.contains(&1));
    }
}
