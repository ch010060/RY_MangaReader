// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Parse the ZIP directory once per book. Each page reader has its own
//! logical cursor over the same file, even if the path is later replaced.

use super::{
    decode_name, is_image_name, natural_cmp, Book, MAX_ARCHIVE_ENTRIES, MAX_ENTRY_BYTES,
    MAX_EXTRACT_FILES,
};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

// File::try_clone shares the OS seek position. Always use an explicit offset,
// including on Windows where seek_read also advances that shared position.
#[derive(Clone)]
struct FileCursor {
    file: Arc<File>,
    len: u64,
    pos: u64,
}

impl Read for FileCursor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.len.saturating_sub(self.pos).min(buf.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(&*self.file, &mut buf[..count], self.pos)?;
        #[cfg(windows)]
        let read =
            std::os::windows::fs::FileExt::seek_read(&*self.file, &mut buf[..count], self.pos)?;
        self.pos += read as u64;
        Ok(read)
    }
}

impl Seek for FileCursor {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.pos = match from {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

pub(super) struct Archive(zip::ZipArchive<FileCursor>);

impl Archive {
    // ZipArchive::clone shares the parsed metadata via Arc.
    pub(super) fn reader(&self) -> zip::ZipArchive<impl Read + Seek> {
        self.0.clone()
    }

    pub(super) fn read(&self, idx: usize) -> Result<(Vec<u8>, Option<zip::DateTime>), String> {
        let mut archive = self.reader();
        let mut f = archive.by_index(idx).map_err(|e| e.to_string())?;
        let cap = f.size().min(64 << 20) as usize;
        let mut buf = Vec::with_capacity(cap);
        // 檔頭宣告的大小可能是假的，實際讀取時也要設上限（防 zip bomb）
        (&mut f)
            .take(MAX_ENTRY_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.len() as u64 > MAX_ENTRY_BYTES {
            return Err("這個檔案解壓縮後太大，已略過".to_string());
        }
        Ok((buf, f.last_modified()))
    }
}

pub(super) fn open(path: &Path, cancel: Option<&AtomicBool>) -> Result<Book, String> {
    let check_cancel = || {
        if cancel.is_some_and(|flag| flag.load(Relaxed)) {
            Err("已取消".to_owned())
        } else {
            Ok(())
        }
    };
    check_cancel()?;
    let file = File::open(path).map_err(|e| format!("無法開啟檔案：{e}"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("無法讀取 ZIP：{e}"))?
        .len();
    let mut archive = zip::ZipArchive::new(FileCursor {
        file: Arc::new(file),
        len,
        pos: 0,
    })
    .map_err(|e| format!("無法讀取 ZIP：{e}"))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err("壓縮檔項目數超過安全上限，已停止".to_string());
    }
    let mut entries = Vec::new();
    let mut skipped_entries = 0;
    let has_duplicate_names = archive.has_duplicate_names();
    for i in 0..archive.len() {
        check_cancel()?;
        // 逐項檢查標頭；單一項目損毀時略過它，繼續讀取其他項目。
        let entry = if has_duplicate_names {
            // 重複名稱會觸發 zip 套件的全檔拒絕；此程式只讀取、不解壓到名稱路徑，
            // 因此仍逐項讀取，讓其他有效項目可用。
            archive.by_index(i)
        } else {
            archive.by_index_with_options(
                i,
                zip::read::ZipReadOptions::new().enforce_header_consistency(true),
            )
        };
        let f = match entry {
            Ok(f) => f,
            Err(_) => {
                skipped_entries += 1;
                continue;
            }
        };
        if f.is_dir() {
            continue;
        }
        let name = decode_name(f.name_raw());
        if is_image_name(&name) && !name.contains("__MACOSX") {
            if entries.len() >= MAX_EXTRACT_FILES {
                return Err("壓縮檔圖片數量超過安全上限，已停止".to_string());
            }
            entries.push((i, name));
        }
    }
    if entries.is_empty() {
        return Err("這個壓縮檔裡沒有支援的圖片".to_string());
    }
    entries.sort_by(|a, b| natural_cmp(&a.1, &b.1));
    check_cancel()?;
    Ok(Book::Zip {
        archive: Arc::new(Archive(archive)),
        entries,
        skipped_entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_book(path: &Path) {
        let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, byte, method) in [
            ("10.jpg", 10, zip::CompressionMethod::Deflated),
            ("__MACOSX/1.jpg", 1, zip::CompressionMethod::Stored),
            ("2.jpg", 2, zip::CompressionMethod::Stored),
        ] {
            writer
                .start_file(
                    name,
                    zip::write::SimpleFileOptions::default().compression_method(method),
                )
                .unwrap();
            writer.write_all(&vec![byte; 128 * 1024]).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn shared_directory_has_independent_concurrent_page_cursors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.cbz");
        make_book(&path);
        let book = open(&path, None).unwrap();
        assert_eq!(book.len(), 2);
        assert_eq!(book.name(0), "2.jpg");
        let Book::Zip { archive, .. } = &book else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(
            &archive.reader().metadata(),
            &archive.reader().metadata()
        ));
        // A changed path cannot pair a replacement file with the old directory.
        std::fs::rename(&path, dir.path().join("old.cbz")).unwrap();
        std::fs::write(&path, b"different file").unwrap();
        std::thread::scope(|scope| {
            for index in [0, 1, 0, 1] {
                let source = book.page_source(index, Some(&path)).unwrap();
                scope.spawn(move || {
                    let (bytes, _) = crate::load_page_bytes(source).unwrap();
                    assert_eq!(bytes.len(), 128 * 1024);
                    let expected = if index == 0 { 2 } else { 10 };
                    assert!(bytes.iter().all(|b| *b == expected));
                });
            }
        });
    }

    #[test]
    fn bad_local_header_keeps_good_pages_but_disables_auto_finish() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.cbz");
        make_book(&path);
        let mut bytes = std::fs::read(&path).unwrap();
        // Only change the first local name, leaving the central directory intact.
        let offset = bytes.windows(6).position(|name| name == b"10.jpg").unwrap();
        bytes[offset] = b'9';
        std::fs::write(&path, bytes).unwrap();
        let book = open(&path, None).unwrap();
        assert_eq!(book.len(), 1);
        assert_eq!(book.name(0), "2.jpg");
        assert!(!book.can_finish_previous_work(&path, true));
    }

    #[test]
    fn cancelled_open_and_stale_jobs_do_not_hold_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.cbz");
        make_book(&path);
        assert!(open(&path, Some(&AtomicBool::new(true))).is_err());
        let book = open(&path, None).unwrap();
        let source = book.page_source(0, None).unwrap();
        drop(book);
        assert!(crate::load_page_bytes(source).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
