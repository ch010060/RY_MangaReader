// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Shared admission limits for decoding and archive storage. A tighter limit
//! stops new background work without interrupting an in-flight decoder.
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) const MAX_PAGE_WORKERS: usize = 6;
const MIB: usize = 1 << 20;

#[derive(Clone, Copy)]
struct Budget {
    pages: usize,
    large: usize,
    seven: usize,
    cache: usize,
    recent: usize,
}

impl Budget {
    fn new(cpus: usize, total_mib: usize, available_mib: usize) -> Self {
        let available = available_mib.min(total_mib);
        // Keep the original two page slots even if the OS cannot report memory.
        // Large pages need extra space for resizing and color conversion.
        let pages = cpus
            .saturating_sub(1)
            .min(available / 512)
            .clamp(2, MAX_PAGE_WORKERS);
        let large = pages.min((available / 1024).clamp(2, 4));
        // Each independent block can require a 512 MiB LZMA dictionary.
        let seven = if cpus >= 4 && available >= 3072 { 2 } else { 1 };
        // 128 MiB per 8 GiB installed, capped by current headroom.
        let cache = if available < 1024 {
            0
        } else {
            (total_mib / 64).min(available / 8).min(1024) * MIB
        };
        Self {
            pages,
            large,
            seven,
            cache,
            // Leave the last GiB untouched. This is a sublimit of the page
            // cache, not a separate allocation on top of it.
            recent: ((available.saturating_sub(1024) / 16) * MIB)
                .min(crate::MAX_CACHE_BYTES * 2 / 5),
        }
    }
}

fn current() -> Budget {
    static LAST: Mutex<Option<(Instant, Budget)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if let Some((time, budget)) = *last {
        if time.elapsed() < Duration::from_secs(1) {
            return budget;
        }
    }
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    let (total, available) = physical_memory().unwrap_or_default();
    let budget = Budget::new(cpus, (total >> 20) as usize, (available >> 20) as usize);
    *last = Some((Instant::now(), budget));
    budget
}

pub(super) fn page_workers() -> usize {
    current().pages
}

pub(super) fn decode_workers(large: bool) -> usize {
    if large {
        current().large
    } else {
        page_workers()
    }
}

pub(super) fn seven_workers(small_blocks: bool) -> usize {
    let budget = current();
    if small_blocks && budget.pages >= 3 {
        2
    } else {
        budget.seven
    }
}

pub(super) fn cache_bytes() -> usize {
    current().cache
}

pub(super) fn recent_page_bytes() -> usize {
    current().recent
}

#[cfg(windows)]
fn physical_memory() -> Option<(u64, u64)> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: status is writable for the entire call, with the required size.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.ullTotalPhys, status.ullAvailPhys))
}

#[cfg(target_os = "macos")]
fn physical_memory() -> Option<(u64, u64)> {
    unsafe extern "C" {
        fn ry_reader_memory(total: *mut u64, available: *mut u64) -> bool;
    }
    let (mut total, mut available) = (0, 0);
    // SAFETY: the synchronous helper only writes the two provided u64 outputs.
    unsafe { ry_reader_memory(&mut total, &mut available) }.then_some((total, available))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn physical_memory() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_reports_physical_memory_for_the_reader_budget() {
        let (total, available) = physical_memory().expect("GlobalMemoryStatusEx");
        assert!(total > 0 && available <= total);
    }

    #[test]
    fn absent_or_low_memory_keeps_original_concurrency_and_disk_fallback() {
        for (total, free) in [(0, 0), (8192, 512), (0, 4096)] {
            let b = Budget::new(16, total, free);
            assert_eq!((b.pages, b.large, b.seven, b.cache), (2, 2, 1, 0));
        }
    }

    #[test]
    fn both_cpu_and_memory_bound_background_work() {
        for (cpus, free, expected) in [
            (2, 8192, (2, 2, 1)),
            (16, 2048, (4, 2, 1)),
            (16, 3072, (6, 3, 2)),
            (16, 8192, (6, 4, 2)),
        ] {
            let b = Budget::new(cpus, 16384, free);
            assert_eq!((b.pages, b.large, b.seven), expected);
        }
    }

    #[test]
    fn recent_pages_use_only_spare_memory() {
        assert_eq!(Budget::new(8, 0, 4096).recent, 0);
        assert_eq!(Budget::new(8, 8192, 1024).recent, 0);
        assert_eq!(Budget::new(8, 8192, 2048).recent, 64 * MIB);
        assert_eq!(
            Budget::new(8, 65536, 32768).recent,
            crate::MAX_CACHE_BYTES * 2 / 5
        );
    }

    #[test]
    fn solid_cache_respects_installed_and_available_memory() {
        for (gib, mib) in [(8, 128), (16, 256), (32, 512), (64, 1024), (128, 1024)] {
            assert_eq!(Budget::new(8, gib * 1024, 8192).cache, mib * MIB);
        }
        assert_eq!(Budget::new(8, 65536, 1024).cache, 128 * MIB);
    }
}
