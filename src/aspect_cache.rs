// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Compact snapshots of confirmed spread classifications, newest first.
//! Never let a disposable index push saved settings over the state file limit.

use crate::{
    decode_mark, encode_mark, reader_layout::SpreadLayout, work_key, Book, EntryKind, FileEntry,
    WorkSnapshot,
};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

const MAX_WORKS: usize = 64;
const MAX_PAGES: usize = 20_000;
const MAX_INDEX_BYTES: usize = 256 << 10;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct AspectKey {
    path: PathBuf,
    stamp: u64,
    count: usize,
}

impl AspectKey {
    fn new(
        book: &Book,
        path: &Path,
        media: &[FileEntry],
        source_stamp: Option<u64>,
    ) -> Option<Self> {
        let count = book.len();
        if !(1..=MAX_PAGES).contains(&count) {
            return None;
        }
        let path = work_key(path)?;
        path.to_str()?;
        let mut hash = DefaultHasher::new();
        std::mem::discriminant(book).hash(&mut hash);
        if let Book::Folder { files } = book {
            // Reuse the directory listing. Stat'ing all pages on the UI thread
            // would make restoring a long book as expensive as probing it.
            let mut images = media.iter().filter(|entry| entry.kind == EntryKind::Image);
            for file in files {
                let entry = images.next()?;
                if entry.path != *file || entry.modified == std::time::UNIX_EPOCH {
                    return None;
                }
                file.file_name()?.hash(&mut hash);
                entry.size.hash(&mut hash);
                entry.modified.hash(&mut hash);
            }
            if images.next().is_some() {
                return None;
            }
        } else {
            // Only the source can identify an extracted book across launches.
            // A single stamp cannot validate all volumes of a multipart RAR.
            match book {
                Book::Extracted {
                    single_file: false, ..
                } => return None,
                Book::Stream { names, .. } | Book::Extracted { names, .. } => names.hash(&mut hash),
                Book::Zip { entries, .. } => entries.hash(&mut hash),
                _ => {}
            }
            // The source may have been atomically replaced during extraction.
            let stamp = WorkSnapshot::capture(&path, EntryKind::Archive, false)?.stamp();
            if Some(stamp) != source_stamp {
                return None;
            }
            stamp.hash(&mut hash);
        }
        Some(Self {
            path,
            stamp: hash.finish(),
            count,
        })
    }
}

#[derive(Default)]
pub(super) struct AspectCache {
    entries: VecDeque<(AspectKey, String)>,
}

impl AspectCache {
    pub(super) fn attach(
        &mut self,
        layout: &mut SpreadLayout,
        book: &Book,
        path: &Path,
        media: &[FileEntry],
        source_stamp: Option<u64>,
    ) {
        layout.aspect_key = AspectKey::new(book, path, media, source_stamp);
        let Some(key) = &layout.aspect_key else {
            return;
        };
        if let Some(index) = self.entries.iter().position(|(k, _)| k.path == key.path) {
            let (old, pages) = self.entries.remove(index).unwrap();
            if old == *key {
                for (page, code) in pages.bytes().enumerate() {
                    if code != b'?' {
                        layout.record(page, code == b'w');
                    }
                }
                self.entries.push_front((old, pages));
            }
        }
    }

    pub(super) fn store(&mut self, layout: &SpreadLayout) {
        let Some(key) = &layout.aspect_key else {
            return;
        };
        let pages: String = layout
            .known_aspects()
            .map(|wide| match wide {
                Some(true) => 'w',
                Some(false) => 'p',
                None => '?',
            })
            .collect();
        if pages.len() != key.count || pages.bytes().all(|c| c == b'?') {
            return;
        }
        self.remove(&key.path);
        self.entries.push_front((key.clone(), pages));
        self.entries.truncate(MAX_WORKS);
    }

    pub(super) fn remove(&mut self, path: &Path) {
        self.entries.retain(|(key, _)| key.path != path);
    }

    pub(super) fn parse_line(&mut self, value: &str) {
        if self.entries.len() == MAX_WORKS {
            return;
        }
        let Some((pages, mark)) = value.split_once('\t') else {
            return;
        };
        if !(1..=MAX_PAGES).contains(&pages.len())
            || !pages.bytes().all(|c| matches!(c, b'w' | b'p' | b'?'))
        {
            return;
        }
        if let Some((path, stamp)) = decode_mark(mark) {
            let key = AspectKey {
                path,
                stamp,
                count: pages.len(),
            };
            self.entries.push_back((key, pages.to_owned()));
        }
    }

    pub(super) fn write_to(&self, out: &mut String, state_limit: usize) {
        let limit = state_limit.min(out.len() + MAX_INDEX_BYTES);
        for (key, pages) in &self.entries {
            if let Some(mark) = encode_mark(&key.path, key.stamp) {
                let line = format!("page_aspects\t{pages}\t{mark}\n");
                if out.len() + line.len() <= limit {
                    out.push_str(&line);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scan_dir, sort_entries, SortKey, SortSpec, State};
    use std::fs;

    fn restore(state: &mut State, path: &Path, asc: bool) -> SpreadLayout {
        let spec = SortSpec {
            key: SortKey::Name,
            asc,
        };
        let (book, _, _) = Book::open(path, spec).unwrap();
        let mut media = scan_dir(path);
        sort_entries(&mut media, spec);
        let mut layout = SpreadLayout::new(book.len(), &media);
        let stamp = WorkSnapshot::capture(path, EntryKind::Archive, false).map(|s| s.stamp());
        state
            .aspect_cache
            .attach(&mut layout, &book, path, &media, stamp);
        layout
    }

    #[test]
    fn remembers_only_confirmed_pages_and_invalidates_changed_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("漫畫 %2F");
        fs::create_dir(&path).unwrap();
        for name in ["1.png", "2.png", "3.png"] {
            fs::write(path.join(name), b"original").unwrap();
        }
        let mut st = State::default();
        let mut view = restore(&mut st, &path, true);
        view.record(0, false);
        view.record(1, true);
        view.decode_failed(2);
        st.aspect_cache.store(&view);
        let text = st.to_text();
        let load = |asc| {
            restore(&mut State::from_text(&text), &path, asc)
                .known_aspects()
                .collect::<Vec<_>>()
        };
        assert_eq!(load(true), [Some(false), Some(true), None]);
        assert_eq!(load(false), [None; 3]);
        let page = path.join("2.png");
        fs::File::options()
            .write(true)
            .open(page)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        assert_eq!(load(true), [None; 3]);
    }

    #[test]
    fn extracted_book_uses_original_source_and_page_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.cbr");
        fs::write(&path, b"fixture").unwrap();
        let extracted = |name: &str, single_file| {
            let tmp = tempfile::tempdir().unwrap();
            Book::Extracted {
                files: vec![tmp.path().join("0001.jpg")],
                names: vec![name.to_owned()],
                single_file,
                _dir: tmp,
            }
        };
        let stamp = WorkSnapshot::capture(&path, EntryKind::Archive, false)
            .unwrap()
            .stamp();
        let key = |name, single_file| {
            AspectKey::new(&extracted(name, single_file), &path, &[], Some(stamp))
        };
        let first = key("cover.jpg", true).unwrap();
        assert!(key("cover.jpg", true).as_ref() == Some(&first));
        assert!(key("page.jpg", true).as_ref() != Some(&first));
        assert!(key("cover.jpg", false).is_none());
        fs::write(&path, b"changed while extracting").unwrap();
        assert!(key("cover.jpg", true).is_none());
    }

    #[test]
    fn archive_cache_expires_on_replacement_and_successful_recycle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.cbz");
        let make_archive = |extra: bool| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            zip.start_file("1.jpg", zip::write::SimpleFileOptions::default())
                .unwrap();
            if extra {
                zip.set_comment("changed").unwrap();
            }
            zip.finish().unwrap();
        };
        let mut state = State::default();
        make_archive(false);
        let mut view = restore(&mut state, &path, true);
        view.record(0, true);
        state.aspect_cache.store(&view);
        state.clear_book_progress(&path.to_string_lossy());
        let text = state.to_text();
        assert!(restore(&mut State::from_text(&text), &path, true).is_wide(0));
        state.forget_recycled_work(&path);
        assert!(!state.to_text().contains("page_aspects"));
        make_archive(true);
        assert!(!restore(&mut State::from_text(&text), &path, true).is_wide(0));
    }

    #[test]
    fn cache_is_bounded_and_cannot_evict_settings_from_state() {
        let mut cache = AspectCache::default();
        let dir = tempfile::tempdir().unwrap();
        let line = |n: usize| {
            format!(
                "pw?\t{:016x}\t{}",
                n,
                dir.path().join(n.to_string()).display()
            )
        };
        cache.parse_line(&line(0).replace("pw?", "BAD"));
        assert!(cache.entries.is_empty());
        for i in 0..MAX_WORKS + 10 {
            cache.parse_line(&line(i));
        }
        assert_eq!(cache.entries.len(), MAX_WORKS);
        let mut out = String::from("settings");
        cache.write_to(&mut out, 9);
        assert_eq!(out, "settings");
    }
}
