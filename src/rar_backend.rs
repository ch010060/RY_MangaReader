// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Single-volume RARs. Listing skips compressed data even for solid archives.
//! In processing mode UnRAR can seek over independent files, but a solid
//! dictionary requires decoding each preceding entry in the same pass.

use crate::{
    is_image_name, stream_archive::Item, MAX_ARCHIVE_ENTRIES, MAX_ENTRY_BYTES, MAX_EXTRACT_FILES,
    MAX_EXTRACT_TOTAL,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use unrar::{Archive, FileHeader, VolumeInfo};

#[derive(Default)]
struct Limits {
    bytes: u64,
    images: usize,
}

impl Limits {
    // Count non-image payloads too. Solid streams must process even skipped files.
    fn account(&mut self, ordinal: usize, entry: &FileHeader) -> Result<bool, String> {
        if ordinal >= MAX_ARCHIVE_ENTRIES {
            return Err("壓縮檔項目數超過安全上限，已停止".into());
        }
        if entry.unpacked_size > MAX_ENTRY_BYTES {
            return Err("壓縮檔的單一項目超過安全上限，已停止".into());
        }
        self.bytes = self
            .bytes
            .checked_add(entry.unpacked_size)
            .filter(|&bytes| bytes <= MAX_EXTRACT_TOTAL)
            .ok_or_else(|| "壓縮檔解壓縮總量超過安全上限，已停止".to_string())?;
        let image = entry.is_file() && is_image_name(&entry.filename.to_string_lossy());
        if image {
            self.images += 1;
            if self.images > MAX_EXTRACT_FILES {
                return Err("壓縮檔內的圖片數量太多，已停止".into());
            }
        }
        Ok(image)
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(SeqCst) {
        Err("已取消".into())
    } else {
        Ok(())
    }
}

pub(super) fn list(path: &Path, cancel: &AtomicBool) -> Result<Option<Vec<Item>>, String> {
    check_cancel(cancel)?;
    let archive = Archive::new(path)
        .open_for_listing()
        .map_err(|e| format!("無法讀取 RAR：{e}"))?;
    if archive.volume_info() != VolumeInfo::None || archive.has_encrypted_headers() {
        return Ok(None);
    }
    let solid = archive.is_solid();
    let mut items = Vec::new();
    let mut limits = Limits::default();
    for (ordinal, entry) in archive.enumerate() {
        check_cancel(cancel)?;
        let entry = entry.map_err(|e| format!("讀取 RAR 失敗：{e}"))?;
        if entry.is_split() || entry.is_encrypted() {
            return Ok(None);
        }
        if limits.account(ordinal, &entry)? {
            items.push(Item {
                name: entry.filename.to_string_lossy().into_owned(),
                ordinal,
                size: entry.unpacked_size,
                group: if solid { 0 } else { ordinal },
            });
        }
    }
    Ok(Some(items))
}

pub(super) fn decode(
    path: &Path,
    group: usize,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(usize, Vec<u8>) -> Result<(), String>,
) -> Result<(), String> {
    decode_groups(path, &[group], cancel, emit)
}

// Read independent groups in physical order with one archive cursor. All
// intervening headers still count toward the same extraction limits.
pub(super) fn decode_groups(
    path: &Path,
    mut groups: &[usize],
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(usize, Vec<u8>) -> Result<(), String>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    let mut archive = Archive::new(path)
        .open_for_processing()
        .map_err(|e| format!("無法讀取 RAR：{e}"))?;
    let solid = archive.is_solid();
    if archive.volume_info() != VolumeInfo::None
        || archive.has_encrypted_headers()
        || (solid && groups != [0])
    {
        return Err("RAR 已變更，請重新開啟".into());
    }
    let mut limits = Limits::default();
    for ordinal in 0.. {
        check_cancel(cancel)?;
        let Some(header) = archive
            .read_header()
            .map_err(|e| format!("讀取 RAR 失敗：{e}"))?
        else {
            break;
        };
        let entry = header.entry();
        if entry.is_split() || entry.is_encrypted() {
            return Err("RAR 已變更，請重新開啟".into());
        }
        let image = limits.account(ordinal, entry)?;
        let wanted = solid || groups.first() == Some(&ordinal);
        if !solid && wanted && !image {
            return Err("RAR 已變更，請重新開啟".into());
        }
        archive = if image && wanted {
            let expected = entry.unpacked_size;
            let (bytes, next) = header.read().map_err(|e| format!("解壓縮 RAR 失敗：{e}"))?;
            check_cancel(cancel)?;
            if bytes.len() as u64 != expected {
                return Err("RAR 項目大小與檔頭不符".into());
            }
            emit(ordinal, bytes)?;
            if !solid {
                groups = &groups[1..];
                if groups.is_empty() {
                    return Ok(());
                }
            }
            next
        } else {
            header.skip().map_err(|e| format!("讀取 RAR 失敗：{e}"))?
        };
    }
    if solid && limits.images > 0 {
        Ok(())
    } else {
        Err("找不到指定的 RAR 圖片".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // RAR5 fixtures generated with rar -ma5 -qo- -tsm- -oi- and three tiny
    // files: 2.jpg ("second"), note.txt ("text") and 1.jpg ("first").
    // -m0 -s- preserves input order, -m1 -s sorts images first.
    const PLAIN: &[u8] = &[
        0x52, 0x61, 0x72, 0x21, 0x1a, 0x07, 0x01, 0x00, 0xc1, 0xdf, 0x5f, 0x56, 0x03, 0x01, 0x04,
        0x00, 0xef, 0x03, 0x95, 0x90, 0x17, 0x02, 0x02, 0x86, 0x00, 0x04, 0x86, 0x00, 0xa4, 0x83,
        0x02, 0x69, 0x11, 0x1f, 0xb6, 0x80, 0x00, 0x01, 0x05, 0x32, 0x2e, 0x6a, 0x70, 0x67, 0x73,
        0x65, 0x63, 0x6f, 0x6e, 0x64, 0x47, 0x78, 0xba, 0x53, 0x1a, 0x02, 0x02, 0x84, 0x00, 0x04,
        0x84, 0x00, 0xa4, 0x83, 0x02, 0xc7, 0xa7, 0x8b, 0x3b, 0x80, 0x00, 0x01, 0x08, 0x6e, 0x6f,
        0x74, 0x65, 0x2e, 0x74, 0x78, 0x74, 0x74, 0x65, 0x78, 0x74, 0xd0, 0xa8, 0x3f, 0xc9, 0x17,
        0x02, 0x02, 0x85, 0x00, 0x04, 0x85, 0x00, 0xa4, 0x83, 0x02, 0x57, 0xee, 0x71, 0x92, 0x80,
        0x00, 0x01, 0x05, 0x31, 0x2e, 0x6a, 0x70, 0x67, 0x66, 0x69, 0x72, 0x73, 0x74, 0x1d, 0x77,
        0x56, 0x51, 0x03, 0x05, 0x04, 0x00,
    ];
    const SOLID: &[u8] = &[
        0x52, 0x61, 0x72, 0x21, 0x1a, 0x07, 0x01, 0x00, 0xd8, 0x1b, 0x32, 0x51, 0x03, 0x01, 0x04,
        0x04, 0x3c, 0x90, 0x2f, 0xe1, 0x17, 0x02, 0x02, 0x95, 0x00, 0x04, 0x85, 0x00, 0xa4, 0x83,
        0x02, 0x57, 0xee, 0x71, 0x92, 0x80, 0x19, 0x01, 0x05, 0x31, 0x2e, 0x6a, 0x70, 0x67, 0xc0,
        0x88, 0x12, 0x20, 0x44, 0x2f, 0xb3, 0x2a, 0xc2, 0xfa, 0x0e, 0x2a, 0x0f, 0xf6, 0x0d, 0xfe,
        0xff, 0x16, 0xab, 0xe6, 0x00, 0xe8, 0x2a, 0xf3, 0x2d, 0x17, 0x02, 0x02, 0x86, 0x00, 0x04,
        0x86, 0x00, 0xa4, 0x83, 0x02, 0x69, 0x11, 0x1f, 0xb6, 0xc0, 0x19, 0x01, 0x05, 0x32, 0x2e,
        0x6a, 0x70, 0x67, 0x45, 0x1c, 0x03, 0x6a, 0x37, 0x24, 0xde, 0x50, 0x47, 0x37, 0x1a, 0x02,
        0x02, 0x85, 0x00, 0x04, 0x84, 0x00, 0xa4, 0x83, 0x02, 0xc7, 0xa7, 0x8b, 0x3b, 0xc0, 0x19,
        0x01, 0x08, 0x6e, 0x6f, 0x74, 0x65, 0x2e, 0x74, 0x78, 0x74, 0x42, 0x1a, 0x02, 0x17, 0x80,
        0x1d, 0x77, 0x56, 0x51, 0x03, 0x05, 0x04, 0x00,
    ];

    #[test]
    fn streamed_book_sorts_pages_and_drops_stale_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.cbr");
        for bytes in [PLAIN, SOLID] {
            std::fs::write(&path, bytes).unwrap();
            let book =
                crate::open_archive(&path, crate::ArcKind::Rar, None, &AtomicBool::new(false))
                    .unwrap();
            assert!(matches!(book, crate::Book::Stream { .. }));
            assert_eq!(book.len(), 2);
            assert_eq!(book.name(0), "1.jpg");
            std::thread::scope(|s| {
                for i in [1, 0, 0, 1] {
                    let source = book.page_source(i, None).unwrap();
                    s.spawn(move || {
                        let (actual, _) = crate::load_page_bytes(source).unwrap();
                        assert_eq!(
                            actual,
                            if i == 0 {
                                &b"first"[..]
                            } else {
                                &b"second"[..]
                            }
                        );
                    });
                }
            });
            assert!(book.can_finish_previous_work(&path, true));
            let stale = book.page_source(0, None).unwrap();
            drop(book);
            assert!(crate::load_page_bytes(stale).is_err());
        }
    }

    #[test]
    fn replacement_and_failed_reads_prohibit_completion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.rar");
        std::fs::write(&path, PLAIN).unwrap();
        let mut book =
            crate::open_archive(&path, crate::ArcKind::Rar, None, &AtomicBool::new(false)).unwrap();
        std::fs::rename(&path, dir.path().join("old.rar")).unwrap();
        std::fs::write(&path, PLAIN).unwrap();
        assert!(book.read(0).is_err());
        assert!(!book.can_finish_previous_work(&path, true));
    }

    #[test]
    fn independent_rar_uses_physical_ordinals_and_emits_only_requested_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.cbr");
        // A damaged first payload must not get decoded on a jump to the other page.
        let mut damaged = PLAIN.to_vec();
        let start = damaged.windows(6).position(|s| s == b"second").unwrap();
        damaged[start] ^= 1;
        std::fs::write(&path, damaged).unwrap();
        let cancel = AtomicBool::new(false);
        let pages = list(&path, &cancel).unwrap().unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!((pages[0].name.as_str(), pages[0].group), ("2.jpg", 0));
        assert_eq!((pages[1].name.as_str(), pages[1].group), ("1.jpg", 2));
        assert_eq!((pages[1].ordinal, pages[1].size), (2, 5));
        let mut seen = Vec::new();
        decode(&path, pages[1].group, &cancel, &mut |i, bytes| {
            seen.push((i, bytes));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [(2, b"first".to_vec())]);
        assert!(decode(&path, 0, &cancel, &mut |_, _| unreachable!()).is_err());
        assert!(decode(&path, 1, &cancel, &mut |_, _| unreachable!()).is_err());
    }

    #[test]
    fn one_pass_preserves_physical_ordinals_and_stops_on_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.rar");
        std::fs::write(&path, PLAIN).unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        decode_groups(&path, &[0, 2], &cancel, &mut |i, bytes| {
            seen.push((i, bytes));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [(0, b"second".to_vec()), (2, b"first".to_vec())]);
        let result = decode_groups(&path, &[0, 2], &cancel, &mut |i, _| {
            assert_eq!(i, 0);
            cancel.store(true, SeqCst);
            Ok(())
        });
        assert_eq!(result.unwrap_err(), "已取消");
        cancel.store(false, SeqCst);
        std::fs::write(&path, SOLID).unwrap();
        assert!(decode_groups(&path, &[0, 2], &cancel, &mut |_, _| unreachable!()).is_err());
    }

    #[test]
    fn rar_limits_include_non_image_data_before_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.rar");
        std::fs::write(&path, PLAIN).unwrap();
        let mut entry = Archive::new(&path)
            .open_for_listing()
            .unwrap()
            .nth(1)
            .unwrap()
            .unwrap();
        let mut limits = Limits::default();
        entry.unpacked_size = MAX_ENTRY_BYTES + 1;
        assert!(limits.account(0, &entry).is_err());
        entry.unpacked_size = MAX_ENTRY_BYTES;
        for i in 0..MAX_EXTRACT_TOTAL / MAX_ENTRY_BYTES {
            assert!(!limits.account(i as usize, &entry).unwrap());
        }
        assert!(limits.account(17, &entry).is_err());
    }

    #[test]
    fn solid_rar_emits_in_order_and_observes_cancellation_between_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("solid.rar");
        std::fs::write(&path, SOLID).unwrap();
        let cancel = AtomicBool::new(false);
        let pages = list(&path, &cancel).unwrap().unwrap();
        assert_eq!(pages.len(), 2);
        assert!(pages.iter().all(|item| item.group == 0));
        let mut seen = Vec::new();
        decode(&path, 0, &cancel, &mut |i, bytes| {
            seen.push((i, bytes));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [(0, b"first".to_vec()), (1, b"second".to_vec())]);
        let result = decode(&path, 0, &cancel, &mut |i, _| {
            assert_eq!(i, 0);
            cancel.store(true, SeqCst);
            Ok(())
        });
        assert_eq!(result.unwrap_err(), "已取消");
        assert!(list(&path, &cancel).is_err());
    }
}
