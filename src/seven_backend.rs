// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Index a 7z once. Each decoder seeks straight to one compression block.
//! Entry ordinals include directories and empty files, even in solid blocks.

use super::{
    is_image_name, stream_archive::Item, MAX_7Z_MEMORY_KB, MAX_ARCHIVE_ENTRIES, MAX_ENTRY_BYTES,
    MAX_EXTRACT_FILES, MAX_EXTRACT_TOTAL,
};
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone)]
pub(super) struct Index {
    archive: Arc<Archive>,
    pub(super) small_blocks: bool,
    pub(super) skipped: usize,
    size: u64,
    modified: Option<SystemTime>,
}

fn is_page(entry: &ArchiveEntry) -> bool {
    entry.has_stream && entry.size > 0 && !entry.is_directory && is_image_name(&entry.name)
}

pub(super) fn list(path: &Path, cancel: &AtomicBool) -> Result<Option<(Vec<Item>, Index)>, String> {
    if cancel.load(SeqCst) {
        return Err("已取消".into());
    }
    let mut file = File::open(path).map_err(|e| format!("無法讀取 7z：{e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let archive = Archive::read_with_memory_limit(&mut file, &Password::empty(), MAX_7Z_MEMORY_KB)
        .map_err(|e| format!("無法讀取 7z：{e}"))?;
    if archive.files.len() > MAX_ARCHIVE_ENTRIES {
        return Err("壓縮檔項目數超過安全上限，已停止".into());
    }
    let mut items = Vec::new();
    let mut total = 0_u64;
    let mut skipped = 0;
    for (ordinal, entry) in archive.files.iter().enumerate() {
        if cancel.load(SeqCst) {
            return Err("已取消".into());
        }
        // Charge non-images too: a solid block may have to decode all of them.
        if entry.size > MAX_ENTRY_BYTES || entry.size > MAX_EXTRACT_TOTAL - total {
            return Err("壓縮檔解壓縮後太大，已停止".into());
        }
        total += entry.size;
        if archive.is_file_encrypted(ordinal) {
            return Ok(None); // Keep legacy password/error handling for mixed archives.
        }
        if entry.is_directory || !is_image_name(&entry.name) {
            continue;
        }
        if items.len() + skipped >= MAX_EXTRACT_FILES {
            return Err("壓縮檔內的圖片數量太多，已停止".into());
        }
        if !is_page(entry) {
            skipped += 1;
            continue;
        }
        let group = archive.stream_map.file_block_index[ordinal].ok_or("7z 項目缺少壓縮區塊")?;
        items.push(Item {
            name: entry.name.clone(),
            ordinal,
            size: entry.size,
            group,
        });
    }
    if items.is_empty() {
        return Err("這個壓縮檔裡沒有支援的圖片".into());
    }
    // COPY needs no dictionary. LZMA2 property 24 represents 16 MiB.
    // Mixed filters and unknown methods use the full dictionary budget.
    use sevenz_rust2::EncoderMethod;
    let small_blocks = archive
        .blocks
        .iter()
        .all(|block| match block.coders.as_slice() {
            [coder] => match coder.encoder_method_id() {
                EncoderMethod::ID_COPY => true,
                EncoderMethod::ID_LZMA2 => matches!(coder.properties(), [0..=24]),
                _ => false,
            },
            _ => false,
        });
    Ok(Some((
        items,
        Index {
            small_blocks,
            archive: Arc::new(archive),
            skipped,
            size: meta.len(),
            modified: meta.modified().ok(),
        },
    )))
}

impl Index {
    fn open_checked(&self, path: &Path) -> Result<File, String> {
        let file = File::open(path).map_err(|e| format!("無法讀取 7z：{e}"))?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if meta.len() != self.size || meta.modified().ok() != self.modified {
            return Err("壓縮檔已變更，請重新開啟".into());
        }
        Ok(file)
    }

    // A spread probe is only a hint. Stop the decoder before it drains the
    // payload. Actual page reads must still go through decode and verify CRC.
    pub(super) fn prefix(
        &self,
        path: &Path,
        group: usize,
        ordinal: usize,
        buf: &mut [u8],
    ) -> Option<u64> {
        if self.archive.stream_map.block_first_file_index.get(group) != Some(&ordinal) {
            return None;
        }
        let entry = self.archive.files.get(ordinal)?;
        if !is_page(entry) || entry.size <= buf.len() as u64 {
            return None;
        }
        let mut file = self.open_checked(path).ok()?;
        let password = Password::empty();
        let decoder = BlockDecoder::new_with_memory_limit(
            1,
            MAX_7Z_MEMORY_KB,
            group,
            &self.archive,
            &password,
            &mut file,
        );
        // A block containing just one image may also contain non-image files.
        if decoder.entry_count() != 1 {
            return None;
        }
        let mut size = None;
        decoder
            .for_each_entries(&mut |entry, reader| {
                reader.read_exact(buf)?;
                size = Some(entry.size);
                Ok(false)
            })
            .ok()?;
        size
    }

    pub(super) fn decode(
        &self,
        path: &Path,
        group: usize,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(usize, Vec<u8>) -> Result<(), String>,
    ) -> Result<(), String> {
        if cancel.load(SeqCst) {
            return Err("已取消".into());
        }
        let mut file = self.open_checked(path)?;
        let mut ordinal = *self
            .archive
            .stream_map
            .block_first_file_index
            .get(group)
            .ok_or("7z 壓縮區塊不存在")?;
        let password = Password::empty();
        // The threaded LZMA2 reader buffers an entire segment before delivery.
        // Stream instead so the first page can be emitted and cancellation
        // observed while the rest of a large solid block is still unread.
        let decoder = BlockDecoder::new_with_memory_limit(
            1,
            MAX_7Z_MEMORY_KB,
            group,
            &self.archive,
            &password,
            &mut file,
        );
        let mut scratch = vec![0; 64 * 1024];
        decoder
            .for_each_entries(&mut |entry, reader| {
                let index = ordinal;
                ordinal += 1;
                let mut data =
                    is_page(entry).then(|| Vec::with_capacity(entry.size.min(4 << 20) as usize));
                let mut read = 0_u64;
                loop {
                    if cancel.load(SeqCst) {
                        // Only this block is in flight. False ends its decoder.
                        return Ok(false);
                    }
                    let n = reader.read(&mut scratch)?;
                    if n == 0 {
                        break;
                    }
                    read += n as u64;
                    // The sum of these immutable entry sizes was checked at open.
                    if read > entry.size {
                        return Err(sevenz_rust2::Error::Other("7z 項目超出宣告大小".into()));
                    }
                    if let Some(data) = &mut data {
                        data.extend_from_slice(&scratch[..n]);
                    }
                }
                if read != entry.size {
                    return Err(sevenz_rust2::Error::Other("7z 項目長度不符".into()));
                }
                if let Some(data) = data {
                    emit(index, data).map_err(|e| sevenz_rust2::Error::Other(e.into()))?;
                }
                Ok(!cancel.load(SeqCst))
            })
            .map_err(|e| format!("解壓縮 7z 失敗：{e}"))
            .and_then(|done| {
                if done {
                    Ok(())
                } else {
                    Err("已取消".into())
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 7zz -mx0 and -mx1 -ms=on. Physical order is empty 4.jpg,
    // 1.jpg ("abc"), 2.txt ("not a page"), 3.jpg ("xyz").
    const INDEPENDENT: &str = "377abcaf271c0004cbc1f281100000000000000086000000000000001be530df\
        6162636e6f742061207061676578797a010406000309030a0300070b03000101000101000101000c030a030008\
        0a01c2412435f12efe7f67ba8eeb000005040e01800f0180190600000000000011310034002e006a0070006700\
        000031002e006a0070006700000032002e00740078007400000033002e006a00700067000000151201002080a4\
        812080a4812080a4812080a4810000";
    const SOLID: &str = "377abcaf271c000400cfa4a11400000000000000860000000000000061d08aea\
        01000f6162636e6f742061207061676578797a000104060001091400070b010001212101000c1000080d030903\
        0a0a01c2412435f12efe7f67ba8eeb000005040e01800f0180190900000000000000000011310034002e006a00\
        70006700000031002e006a0070006700000032002e00740078007400000033002e006a00700067000000151201\
        002080a4812080a4812080a4812080a4810000";

    fn fixture(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn header_probe_skips_payload_without_approving_damaged_pages_or_solid_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("probe.cb7");
        let cancel = AtomicBool::new(false);
        let mut bytes = fixture(INDEPENDENT);
        bytes[34] ^= 1; // Corrupt the last byte of the first page.
        std::fs::write(&path, bytes).unwrap();
        let (items, index) = list(&path, &cancel).unwrap().unwrap();
        let first = &items[0];
        let mut buf = [0; 2];
        assert_eq!(
            index.prefix(&path, first.group, first.ordinal, &mut buf),
            Some(3)
        );
        assert_eq!(&buf, b"ab");
        assert_eq!(
            index.prefix(&path, first.group, items[1].ordinal, &mut buf),
            None
        );
        assert!(index
            .decode(&path, first.group, &cancel, &mut |_, _| Ok(()))
            .is_err());

        std::fs::write(&path, fixture(SOLID)).unwrap();
        let (items, index) = list(&path, &cancel).unwrap().unwrap();
        assert_eq!(
            index.prefix(&path, items[0].group, items[0].ordinal, &mut buf),
            None
        );
    }

    #[test]
    fn independent_seek_skips_damaged_previous_block() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seek.cb7");
        let mut data = fixture(INDEPENDENT);
        data[32] ^= 1; // First block must fail its CRC when actually read.
        std::fs::write(&path, data).unwrap();
        let cancel = AtomicBool::new(false);
        let (items, index) = list(&path, &cancel).unwrap().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].name, "3.jpg");
        assert_eq!((items[1].ordinal, items[1].size), (3, 3));
        assert_ne!(items[0].group, items[1].group);
        let mut pages = Vec::new();
        index
            .decode(&path, items[1].group, &cancel, &mut |i, data| {
                pages.push((i, data));
                Ok(())
            })
            .unwrap();
        assert_eq!(pages, [(3, b"xyz".to_vec())]);
        assert!(index
            .decode(&path, items[0].group, &cancel, &mut |_, _| Ok(()))
            .is_err());
    }

    #[test]
    fn streamed_book_uses_the_index_for_reads_and_rejects_completion_with_missing_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.cb7");
        for bytes in [INDEPENDENT, SOLID] {
            std::fs::write(&path, fixture(bytes)).unwrap();
            let cancel = AtomicBool::new(true);
            assert!(crate::open_archive(&path, crate::ArcKind::SevenZ, None, &cancel).is_err());
            cancel.store(false, SeqCst);
            let mut book =
                crate::open_archive(&path, crate::ArcKind::SevenZ, None, &cancel).unwrap();
            assert!(matches!(book, crate::Book::Stream { .. }));
            assert_eq!(book.name(1), "3.jpg");
            assert_eq!(book.read(1).unwrap(), b"xyz");
            assert_eq!(book.read(0).unwrap(), b"abc");
            assert!(!book.can_finish_previous_work(&path, true)); // 4.jpg is empty
        }
    }

    #[test]
    fn failed_block_wakes_waiting_readers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corrupt.7z");
        let mut bytes = fixture(SOLID);
        bytes[36] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        let book =
            crate::open_archive(&path, crate::ArcKind::SevenZ, None, &AtomicBool::new(false))
                .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..2 {
            let page = book.page_source(1, None).unwrap();
            let tx = tx.clone();
            std::thread::spawn(move || tx.send(crate::load_page_bytes(page).is_err()).unwrap());
        }
        for _ in 0..2 {
            assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap());
        }
    }

    #[test]
    fn solid_emits_each_image_and_cancels_between_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("progress.7z");
        std::fs::write(&path, fixture(SOLID)).unwrap();
        let cancel = AtomicBool::new(false);
        let (items, index) = list(&path, &cancel).unwrap().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].group, items[1].group);
        for stop in [false, true] {
            let mut pages = Vec::new();
            let result = index.decode(&path, items[0].group, &cancel, &mut |i, data| {
                pages.push((i, data));
                cancel.store(stop, SeqCst);
                Ok(())
            });
            assert_eq!(result.is_err(), stop);
            let expected = [(1, b"abc".to_vec()), (3, b"xyz".to_vec())];
            assert_eq!(pages, expected[..if stop { 1 } else { 2 }]);
        }
    }
}
