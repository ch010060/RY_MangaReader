// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use ffmpeg_the_third as ffmpeg;
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod aspect_cache;
mod avif;
mod continuous_layout;
mod continuous_reader;
mod continuous_toc;
mod file_info;
mod halftone;
mod icons;
mod image_display;
mod jpeg_thumb;
mod jpeg_xl;
mod jump_history;
mod page_jump;
mod page_overview;
mod page_scrub;
mod quick_preview;
mod rar_backend;
mod reader_budget;
mod reader_layout;
mod reader_menu;
mod reader_tools;
mod reading_preferences;
mod recent_pages;
mod seven_backend;
mod stream_archive;
mod theme;
#[cfg(all(windows, feature = "wheel-trace"))]
mod wheel_trace;
#[cfg(windows)]
mod windows_fullscreen;
#[cfg(windows)]
mod windows_wheel;
mod work_completion;
mod work_gate;
mod zip_reader;

use image_display::{AutoTone, Gamma, Resampler, Resampling, ResizeRequest, Rotation};

use file_info::{FileInfo, Overlay};
use work_completion::{
    decode_mark, encode_mark, work_key, FinishAction, ReadingRound, WorkSnapshot,
};

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "webp", "avif", "tif", "tiff", "jxl", "ico",
];
const VIDEO_EXTS: &[&str] = &[
    "webm", "flv", "mpg", "mpeg", "mkv", "avi", "wmv", "rmvb", "mp4", "mov",
];
const ARCHIVE_EXTS: &[&str] = &["zip", "cbz", "rar", "cbr", "7z", "cb7"];
const PDF_MAX_PAGES: usize = 20_000;
/// 超過這個邊長的圖片會先縮小再上傳到 GPU（避免超出貼圖上限）
const MAX_TEXTURE_SIDE: u32 = 4096;
/// 往後預讀的頁數，雙頁模式會補齊最後一組。
const PREFETCH_OPTIONS: [usize; 6] = [1, 2, 3, 5, 8, 10];
/// 頁面貼圖的記憶體預算（位元組）。超過時從離目前頁面最遠的開始丟，避免一堆大圖 / 大型動畫把記憶體吃光
const MAX_CACHE_BYTES: usize = 768 << 20;
/// 依此限制背景預載量，畫面上看得到的縮圖仍全部排入佇列。
const THUMB_QUEUE_MAX: usize = 400;
/// GIF 動畫最多解出幾個畫格 / 總像素（避免超大動畫吃光記憶體，超過就只取前面一段）
const MAX_ANIM_FRAMES: usize = 300;
const MAX_ANIM_PIXELS: u64 = 64_000_000;
/// 縮圖產生時的最大邊長
const THUMB_GEN_SIDE: u32 = 256;
/// 縮圖快取上限（超過時只保留畫面上看得到的）
const THUMB_CACHE_MAX: usize = 300;
/// 縮圖磁碟快取最多 3 GiB。
const THUMB_DISK_CACHE_LIMIT: u64 = 3 * 1024 * 1024 * 1024;
// Rebuild cached thumbnails that predate AVIF presentation transforms.
const THUMB_CACHE_MAGIC: &[u8; 8] = b"RYTHMB02";
const THUMB_CACHE_HEADER_BYTES: u64 = 16;
const THUMB_CACHE_MAX_FILE_BYTES: u64 =
    THUMB_CACHE_HEADER_BYTES + (THUMB_GEN_SIDE as u64 * THUMB_GEN_SIDE as u64 * 4);
/// 安全上限：避免惡意或損毀的壓縮檔 / 圖片耗盡記憶體或硬碟
const MAX_ENTRY_BYTES: u64 = 256 << 20; // 單一圖片檔（壓縮檔內解壓縮後）最多 256 MiB
const MAX_EXTRACT_TOTAL: u64 = 4 << 30; // 一個 RAR / 7z 的總解壓資料量最多 4 GiB
const MAX_EXTRACT_FILES: usize = 20_000; // 一個壓縮檔最多收幾張圖片
const MAX_ARCHIVE_ENTRIES: usize = 50_000; // 避免異常中央目錄 / 項目數造成大量記憶體與掃描時間
/// 限制 7z 標頭與字典的解碼記憶體；解壓資料仍另由單檔／總量上限限制。
const MAX_7Z_MEMORY_KB: usize = 512 * 1024;
const MAX_DECODE_SIDE: u32 = 20_000; // 解碼時圖片單邊最大像素
const MAX_DECODE_PIXELS: u64 = 80_000_000; // 解碼時圖片總像素上限（約 8000 萬像素）
const MAX_DECODE_ALLOC: u64 = 384 << 20; // 解碼時記憶體配置上限

/// 左側檔案清單的搜尋框的識別碼（用來判斷使用者是否正在打字）
const SEARCH_BOX_ID: &str = "ry_search_box";
/// 「播放設定」視窗裡間隔秒數輸入框的識別碼
const INTERVAL_BOX_ID: &str = "ry_interval_box";

/// 搜尋框 / 間隔輸入框有焦點（正在打字）時，只有這些按鍵還能當快速鍵；
/// 其餘按鍵（字母、數字、空白、Backspace、←/→、Home/End、Esc…）都留給文字輸入，
/// 否則在搜尋框打字會同時觸發翻頁、切換雙頁、關閉檔案等動作。
fn shortcut_allowed_while_typing(k: egui::Key) -> bool {
    matches!(
        k,
        egui::Key::Enter
            | egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::PageUp
            | egui::Key::PageDown
            | egui::Key::F5
            | egui::Key::F11
    )
}

// ───────────────────────── 小工具 ─────────────────────────

/// [video-safety] 診斷用：讀出影片的容器、影格率、時間基準與長度（Ctrl/Cmd + I）
fn probe_video_info(path: &Path) -> Option<String> {
    ffmpeg::init().ok()?;
    let input = ffmpeg::format::input(&path).ok()?;
    let stream = input.streams().best(ffmpeg::media::Type::Video)?;
    let avg = stream.avg_frame_rate();
    let real = stream.rate();
    let tb = stream.time_base();
    let seconds = input.duration() as f64 / 1_000_000.0;
    Some(format!(
        "容器={}，avg_fps={}/{}，r_fps={}/{}，time_base={}/{}，長度={:.1}秒",
        input.format().name(),
        avg.numerator(),
        avg.denominator(),
        real.numerator(),
        real.denominator(),
        tb.numerator(),
        tb.denominator(),
        seconds
    ))
}

fn is_image_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 自然排序：page2 < page10（不分大小寫；比較時不配置記憶體，排序大量檔案時比較快）
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let si = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let ta = a[si..i].trim_start_matches('0');
            let tb = b[sj..j].trim_start_matches('0');
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let (Some(ca), Some(cb)) = (a[i..].chars().next(), b[j..].chars().next()) else {
                break;
            };
            let la = ca.to_lowercase().next().unwrap_or(ca);
            let lb = cb.to_lowercase().next().unwrap_or(cb);
            if la != lb {
                return la.cmp(&lb);
            }
            i += ca.len_utf8();
            j += cb.len_utf8();
        }
    }
    (ab.len() - i).cmp(&(bb.len() - j))
}

/// ZIP 內的檔名：優先當 UTF-8，不行就當 Shift-JIS（日本漫畫常見）
fn decode_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (text, _, _) = encoding_rs::SHIFT_JIS.decode(raw);
            text.into_owned()
        }
    }
}

/// 讀取檔案，但不超過指定上限。
fn read_file_limited_to(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    read_file_handle_limited(f, max_bytes)
}

fn read_file_handle_limited(f: File, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    f.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err("檔案太大，已略過".to_string());
    }
    Ok(buf)
}

/// 圖片及一般項目的讀取上限。
fn read_file_limited(path: &Path) -> Result<Vec<u8>, String> {
    read_file_limited_to(path, MAX_ENTRY_BYTES)
}

const MAX_PDF_BYTES: u64 = 512 << 20; // 單一 PDF 最多 512 MiB

/// 不保留解壓內容，只有限額地消耗資料流，避免壓縮檔以非圖片檔案消耗無限 CPU。
fn discard_stream_limited<R: Read + ?Sized>(
    reader: &mut R,
    total: &mut u64,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    let mut buffer = [0u8; 64 * 1024];
    let start_total = *total;
    loop {
        if cancel.is_some_and(|flag| flag.load(SeqCst)) {
            return Err("已取消".to_string());
        }
        let read = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(());
        }
        *total = (*total)
            .checked_add(read as u64)
            .filter(|n| *n <= MAX_EXTRACT_TOTAL)
            .ok_or_else(|| "壓縮檔解壓縮總量超過安全上限，已停止".to_string())?;
        if *total - start_total > MAX_ENTRY_BYTES {
            return Err("壓縮檔的單一項目超過安全上限，已停止".to_string());
        }
    }
}

struct DecodedPicture {
    image: image::DynamicImage,
    format: &'static str,
    preview_only: bool,
}

fn limited_decoder(
    bytes: &[u8],
    format: image::ImageFormat,
) -> Result<impl image::ImageDecoder + '_, String> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS {
        return Err(format!("圖片尺寸過大（{w}×{h}），已略過"));
    }
    limits
        .reserve(decoder.total_bytes())
        .map_err(|error| error.to_string())?;
    decoder
        .set_limits(limits)
        .map_err(|error| error.to_string())?;
    Ok(decoder)
}

/// 自動判斷圖片格式並解碼，同時限制圖片尺寸與記憶體用量。
fn decode_dynamic(bytes: &[u8]) -> Result<DecodedPicture, String> {
    use image::{ImageDecoder, ImageFormat};

    if avif::is_avif(bytes) {
        return Ok(DecodedPicture {
            image: avif::decode(bytes, MAX_DECODE_PIXELS)?,
            format: "AVIF",
            preview_only: false,
        });
    }
    if jpeg_xl::is_jpeg_xl(bytes) {
        let (image, preview_only) = jpeg_xl::decode(bytes)?;
        return Ok(DecodedPicture {
            image,
            format: "JPEG XL",
            preview_only,
        });
    }
    let format = image::guess_format(bytes).map_err(|error| error.to_string())?;
    let mut decoder = limited_decoder(bytes, format)?;
    let preview_only = format == ImageFormat::Tiff
        && tiff::decoder::Decoder::new(std::io::Cursor::new(bytes))
            .map_or(true, |decoder| decoder.more_images());
    let format = match format {
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Tiff => "TIFF",
        other => other.extensions_str().first().copied().unwrap_or(""),
    };
    let orientation = if format == "TIFF" {
        Some(decoder.orientation().map_err(|error| error.to_string())?)
    } else {
        None
    };
    let mut image =
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok(DecodedPicture {
        image,
        format,
        preview_only,
    })
}

/// 解碼一頁；萬一解碼器遇到損毀的檔案而 panic，只當成這一頁讀取失敗，不讓整個程式當掉
fn safe_decode_page(bytes: &[u8]) -> Result<DecodedPage, String> {
    std::panic::catch_unwind(|| decode_page(bytes))
        .unwrap_or_else(|_| Err("圖片檔案損毀，解碼時發生錯誤".to_string()))
}

struct DecodedPage {
    adaptive: Option<halftone::Adaptive>,
    frames: Vec<(egui::ColorImage, Duration)>,
    file_info: FileInfo,
    preview_only: bool,
    /// Original file dimensions for spread pairing and the info overlay.
    uncropped_size: Option<egui::Vec2>,
    trim: reader_tools::Trim,
    /// 尺寸超過貼圖上限時，仍以縮小前的尺寸計算固定倍率。
    original_size: Option<egui::Vec2>,
}

/// 解出一頁的所有畫格：一般圖片只有一格；多畫格的 GIF 會回傳整段動畫
fn decode_page(bytes: &[u8]) -> Result<DecodedPage, String> {
    let (animation, format) = if bytes.starts_with(b"GIF8") {
        (decode_gif_frames(bytes), "GIF")
    } else if bytes.get(8..12) == Some(b"WEBP") {
        (decode_webp_frames(bytes), "WebP")
    } else {
        (None, "")
    };
    if let Some(frames) = animation {
        return Ok(DecodedPage {
            adaptive: None,
            frames,
            file_info: FileInfo {
                image_format: Some(format),
                ..FileInfo::default()
            },
            preview_only: false,
            uncropped_size: None,
            trim: Default::default(),
            original_size: None,
        });
    }

    let DecodedPicture {
        image: img,
        format,
        preview_only,
    } = decode_dynamic(bytes)?;
    let (frame, original_size) = texture_color_image(img);
    Ok(DecodedPage {
        adaptive: None,
        frames: vec![(frame, Duration::ZERO)],
        file_info: FileInfo {
            image_format: Some(format),
            ..FileInfo::default()
        },
        preview_only,
        uncropped_size: None,
        trim: Default::default(),
        original_size,
    })
}

fn texture_color_image(img: image::DynamicImage) -> (egui::ColorImage, Option<egui::Vec2>) {
    let (img, original_size) = if img.width() > MAX_TEXTURE_SIDE || img.height() > MAX_TEXTURE_SIDE
    {
        let original_size = egui::vec2(img.width() as f32, img.height() as f32);
        (
            img.resize(
                MAX_TEXTURE_SIDE,
                MAX_TEXTURE_SIDE,
                image::imageops::FilterType::Triangle,
            ),
            Some(original_size),
        )
    } else {
        (img, None)
    };
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let frame = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    (frame, original_size)
}

/// 多畫格 GIF → 每個畫格的圖片與停留時間；單畫格或解不開時回傳 None（改走一般路徑）
fn decode_gif_frames(bytes: &[u8]) -> Option<Vec<(egui::ColorImage, Duration)>> {
    use image::{AnimationDecoder, ImageDecoder};
    // 解碼器會依 GIF 檔頭宣告的畫布大小配置記憶體，所以先檢查，太大就不走動畫路徑
    if bytes.len() < 10 {
        return None;
    }
    let gw = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let gh = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    if gw == 0 || gh == 0 || gw > MAX_TEXTURE_SIDE || gh > MAX_TEXTURE_SIDE {
        return None;
    }
    let mut decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_TEXTURE_SIDE);
    limits.max_image_height = Some(MAX_TEXTURE_SIDE);
    limits.max_alloc = Some(MAX_ANIM_PIXELS.saturating_mul(4));
    decoder.set_limits(limits).ok()?;
    let canvas_pixels = u64::from(gw) * u64::from(gh);
    let max_frames = (MAX_ANIM_PIXELS / canvas_pixels).min(MAX_ANIM_FRAMES as u64) as usize;
    let mut out: Vec<(egui::ColorImage, Duration)> = Vec::new();
    let mut pixels: u64 = 0;
    for frame in decoder.into_frames().take(max_frames) {
        let Ok(frame) = frame else { break };
        let (num, den) = frame.delay().numer_denom_ms();
        let mut ms = if den == 0 {
            100.0
        } else {
            num as f64 / den as f64
        };
        if ms <= 10.0 {
            ms = 100.0; // 和瀏覽器一樣，把過短的停留時間當成 100ms
        }
        let buf = frame.into_buffer();
        let (w, h) = buf.dimensions();
        if w > MAX_TEXTURE_SIDE || h > MAX_TEXTURE_SIDE {
            return None;
        }
        let frame_pixels = w as u64 * h as u64;
        if pixels.saturating_add(frame_pixels) > MAX_ANIM_PIXELS {
            break;
        }
        pixels += frame_pixels;
        out.push((
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], buf.as_raw()),
            Duration::from_secs_f64(ms / 1000.0),
        ));
        if out.len() >= MAX_ANIM_FRAMES || pixels >= MAX_ANIM_PIXELS {
            break;
        }
    }
    if out.len() > 1 {
        Some(out)
    } else {
        None
    }
}

/// 多畫格 WebP → 每個畫格的圖片與停留時間；單畫格或無法安全解碼時改走靜態圖片路徑。
fn decode_webp_frames(bytes: &[u8]) -> Option<Vec<(egui::ColorImage, Duration)>> {
    use image::{AnimationDecoder, ImageDecoder};

    let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    if !decoder.has_animation() {
        return None;
    }
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w > MAX_TEXTURE_SIDE || h > MAX_TEXTURE_SIDE {
        return None;
    }
    let canvas_pixels = u64::from(w) * u64::from(h);
    let max_frames = (MAX_ANIM_PIXELS / canvas_pixels).min(MAX_ANIM_FRAMES as u64) as usize;

    let mut out = Vec::new();
    let mut pixels = 0_u64;
    for frame in decoder.into_frames().take(max_frames) {
        let frame = frame.ok()?;
        let (num, den) = frame.delay().numer_denom_ms();
        let ms = if den == 0 || num == 0 {
            100
        } else {
            (num / den).max(11)
        };
        let buffer = frame.into_buffer();
        let (fw, fh) = buffer.dimensions();
        if fw == 0 || fh == 0 || fw > MAX_TEXTURE_SIDE || fh > MAX_TEXTURE_SIDE {
            return None;
        }
        let frame_pixels = fw as u64 * fh as u64;
        if pixels.saturating_add(frame_pixels) > MAX_ANIM_PIXELS {
            break;
        }
        pixels += frame_pixels;
        out.push((
            egui::ColorImage::from_rgba_unmultiplied([fw as usize, fh as usize], buffer.as_raw()),
            Duration::from_millis(ms as u64),
        ));
        if out.len() >= MAX_ANIM_FRAMES || pixels >= MAX_ANIM_PIXELS {
            break;
        }
    }
    (out.len() > 1).then_some(out)
}

/// 一頁的內容：一般圖片只有 1 個畫格，GIF 動畫有多個
struct PageImage {
    frames: Vec<(egui::TextureHandle, Duration)>,
    resample_source: Option<Arc<egui::ColorImage>>,
    screen: Option<Arc<halftone::Mask>>,
    file_info: FileInfo,
    preview_only: bool,
    original_size: Option<egui::Vec2>,
    uncropped_size: Option<egui::Vec2>,
    trim: reader_tools::Trim,
    duration: Duration,
    /// 所有畫格的貼圖約佔多少記憶體（寬 × 高 × 4）
    bytes: usize,
}

impl PageImage {
    /// 播放了 elapsed 這麼久之後該顯示哪一格，以及距離下一格還有多久（靜態圖回傳 None）
    fn frame_at(
        &self,
        elapsed: Duration,
        loop_animation: bool,
    ) -> (&egui::TextureHandle, Option<Duration>) {
        if self.frames.len() <= 1 {
            return (&self.frames[0].0, None);
        }
        let total_ms = self.duration.as_millis().max(1);
        let elapsed_ms = elapsed.as_millis();
        if !loop_animation && elapsed_ms >= total_ms {
            return (&self.frames.last().unwrap().0, None);
        }
        let mut pos = if loop_animation {
            elapsed_ms % total_ms
        } else {
            elapsed_ms
        };
        for (tex, d) in &self.frames {
            let dm = d.as_millis();
            if pos < dm {
                return (tex, Some(Duration::from_millis((dm - pos) as u64)));
            }
            pos -= dm;
        }
        (&self.frames[0].0, Some(Duration::from_millis(50)))
    }

    fn animation_duration(&self) -> Option<Duration> {
        (self.frames.len() > 1).then_some(self.duration)
    }

    fn discard_extra_frames(&mut self) -> usize {
        if self.frames.len() < 2 {
            return 0;
        }
        let before = self.bytes;
        self.frames.truncate(1);
        self.duration = self.frames[0].1;
        let [w, h] = self.frames[0].0.size();
        self.bytes = w * h * 4;
        before.saturating_sub(self.bytes)
    }
}

struct AnimationClock {
    page: usize,
    started_at: Option<Instant>,
}

impl AnimationClock {
    fn new(page: usize) -> Self {
        Self {
            page,
            started_at: None,
        }
    }

    fn update(&mut self, page: usize, ready: bool) -> bool {
        let page_changed = self.page != page;
        if page_changed {
            *self = Self::new(page);
        }
        if ready {
            self.started_at.get_or_insert_with(Instant::now);
        }
        page_changed
    }

    fn elapsed(&self) -> Duration {
        self.started_at
            .map_or(Duration::ZERO, |started_at| started_at.elapsed())
    }
}

#[test]
fn page_animation_waits_for_decode_after_turning() {
    let mut clock = AnimationClock::new(44);
    clock.update(44, true);
    assert!(clock.started_at.is_some());

    assert!(clock.update(45, false));
    assert!(!clock.update(45, false));
    assert_eq!(clock.elapsed(), Duration::ZERO);

    let decoded_at = Instant::now();
    assert!(!clock.update(45, true));
    let started_at = clock.started_at.unwrap();
    assert!(started_at >= decoded_at);
    clock.update(45, true);
    assert_eq!(clock.started_at, Some(started_at));
}

/// 頁面的載入狀態：解碼在背景執行緒做，翻頁時不會卡住畫面
enum Slot {
    Pending(u64),
    Ready(PageImage),
    Failed(String),
}

/// 頁面內容的來源。讀檔 / 解壓縮一律交給背景執行緒，主執行緒（畫面）不碰磁碟，翻頁才不會卡
enum PageSource {
    File {
        path: PathBuf,
        extracted: bool,
    },
    Stream(stream_archive::Page),
    ZipEntry {
        archive: std::sync::Weak<zip_reader::Archive>,
        index: usize,
    },
    PdfPage {
        pdf: Arc<hayro::hayro_syntax::Pdf>,
        index: usize,
    },
}

struct PageJob {
    foreground: bool,
    gen: u64,
    index: usize,
    request: u64,
    source: PageSource,
    effects: PageEffects,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PageEffects {
    trim_margins: bool,
    tone: AutoTone,
    reduce_moire: halftone::Mode,
}

impl PageEffects {
    fn apply(self, page: &mut DecodedPage, wanted: &dyn Fn() -> bool) -> bool {
        if self.trim_margins {
            reader_tools::trim_white_margins(page);
        }
        if !wanted() {
            return false;
        }
        self.tone.apply(&mut page.frames);
        if let [(image, _)] = page.frames.as_mut_slice() {
            let Ok(adaptive) = halftone::apply(image, self.reduce_moire, wanted) else {
                return false;
            };
            page.adaptive = adaptive;
        }
        wanted()
    }
}

struct PageResult {
    gen: u64,
    index: usize,
    request: u64,
    page: Option<Result<DecodedPage, String>>,
}

/// 背景讀取頁面，ZIP 工作只在實際讀取期間持有已開啟的檔案。
fn load_page_bytes(source: PageSource) -> Result<(Vec<u8>, Option<chrono::NaiveDateTime>), String> {
    match source {
        PageSource::File { path, extracted } => {
            let file = File::open(path).map_err(|e| e.to_string())?;
            let modified = if extracted {
                None
            } else {
                file.metadata()
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .map(file_info::local_time)
            };
            let bytes = read_file_handle_limited(file, MAX_ENTRY_BYTES)?;
            Ok((bytes, modified))
        }
        PageSource::Stream(page) => page.read().map(|bytes| (bytes, None)),
        PageSource::ZipEntry { archive, index } => archive
            .upgrade()
            .ok_or_else(|| "壓縮檔已關閉".to_string())?
            .read(index)
            .map(|(bytes, modified)| (bytes, modified.and_then(file_info::zip_time))),
        PageSource::PdfPage { .. } => Err("內部錯誤：PDF 頁面需直接繪製".to_string()),
    }
}

fn render_pdf_page(
    pdf: &hayro::hayro_syntax::Pdf,
    index: usize,
    render_side_limit: u32,
) -> Result<egui::ColorImage, String> {
    let page = pdf
        .pages()
        .get(index)
        .ok_or_else(|| "PDF 頁碼超出範圍".to_string())?;
    let (w, h) = page.render_dimensions();
    let max_side = w.max(h).max(1.0);
    let scale = (render_side_limit as f32 / max_side).min(2.0);
    let settings = hayro::PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: hayro::vello_cpu::color::palette::css::WHITE,
    };
    let rendered = hayro::render(
        page,
        &hayro::RenderCache::new(),
        &hayro::hayro_interpret::InterpreterSettings::default(),
        &hayro::RenderSettings::default(),
        &settings,
    );
    let size = [rendered.width() as usize, rendered.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        rendered.data_as_u8_slice(),
    ))
}

#[cfg(test)]
fn load_page_frames(source: PageSource) -> Result<DecodedPage, String> {
    load_wanted_page(source, &work_gate::Gate::default(), true, &|| true).unwrap()
}

// Only small, single-frame JPEGs and PNGs get the higher concurrency limit.
// Unknown dimensions, expensive formats and animated images stay conservative.
fn large_page(bytes: &[u8]) -> bool {
    use image::{ImageDecoder, ImageFormat};
    if bytes.len() >= 8 << 20 {
        return true;
    }
    let header = &bytes[..bytes.len().min(65536)];
    let Ok(format @ (ImageFormat::Jpeg | ImageFormat::Png)) = image::guess_format(header) else {
        return true;
    };
    std::panic::catch_unwind(|| {
        let Ok(decoder) = limited_decoder(header, format) else {
            return true;
        };
        let (w, h) = decoder.dimensions();
        w > MAX_TEXTURE_SIDE || h > MAX_TEXTURE_SIDE || u64::from(w) * u64::from(h) > 8_000_000
    })
    .unwrap_or(true)
}

fn load_wanted_page(
    source: PageSource,
    decoders: &work_gate::Gate,
    foreground: bool,
    wanted: &dyn Fn() -> bool,
) -> Option<Result<DecodedPage, String>> {
    if let PageSource::PdfPage { pdf, index } = source {
        let _permit = decoders.enter(2, foreground, wanted)?;
        return Some(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render_pdf_page(&pdf, index, MAX_TEXTURE_SIDE)
            }))
            .unwrap_or_else(|_| Err("PDF 頁面損毀，繪製時發生錯誤".to_string()))
            .map(|image| DecodedPage {
                adaptive: None,
                frames: vec![(image, Duration::ZERO)],
                file_info: FileInfo::default(),
                preview_only: false,
                uncropped_size: None,
                trim: Default::default(),
                original_size: None,
            }),
        );
    }
    let result = match source {
        PageSource::Stream(page) => page
            .read_prioritized(foreground, wanted)?
            .map(|v| (v, None)),
        other => load_page_bytes(other),
    };
    let (bytes, modified) = match result {
        Ok(pair) => pair,
        Err(e) => return Some(Err(e)),
    };
    let _permit = decoders.enter(
        reader_budget::decode_workers(large_page(&bytes)),
        foreground,
        wanted,
    )?;
    Some(safe_decode_page(&bytes).map(|mut page| {
        page.file_info.bytes = Some(bytes.len() as u64);
        page.file_info.modified = modified;
        page
    }))
}

fn paged_work(
    first: usize,
    last: usize,
    waiting: bool,
    ahead: usize,
    backward: bool,
) -> std::ops::Range<usize> {
    if waiting {
        first..last + 1
    } else if backward {
        first.saturating_sub(ahead)..last + 2
    } else {
        first.saturating_sub(1)..last + 1 + ahead
    }
}

#[test]
fn busy_spreads_skip_queued_neighbors_then_reenable_prefetch() {
    assert_eq!(paged_work(39, 40, false, 5, false), 38..46);
    assert_eq!(paged_work(39, 40, true, 5, false), 39..41);
    assert_eq!(paged_work(39, 40, false, 2, false), 38..43);
    assert_eq!(paged_work(0, 0, false, 2, false), 0..3);
}

#[test]
fn backward_turns_mirror_the_prefetch_budget_and_prioritize_pending_pages() {
    assert_eq!(paged_work(39, 40, false, 5, true), 34..42);
    assert_eq!(paged_work(39, 40, true, 5, true), 39..41);
    assert_eq!(paged_work(1, 1, false, 5, true), 0..3);
    assert_eq!(paged_work(0, 0, false, 5, true), 0..2);
}

fn spawn_page_workers(
    ctx: egui::Context,
    gen: Arc<AtomicU64>,
    page_work: Arc<Mutex<std::ops::Range<usize>>>,
) -> (Sender<PageJob>, Receiver<PageResult>) {
    let (job_tx, job_rx) = mpsc::channel::<PageJob>();
    let (res_tx, res_rx) = mpsc::sync_channel::<PageResult>(2);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let readers = Arc::new(work_gate::Gate::default());
    let decoders = Arc::new(work_gate::Gate::default());
    for _ in 0..reader_budget::MAX_PAGE_WORKERS {
        let readers = readers.clone();
        let decoders = decoders.clone();
        let job_rx = job_rx.clone();
        let res_tx = res_tx.clone();
        let ctx = ctx.clone();
        let gen = gen.clone();
        let page_work = page_work.clone();
        std::thread::spawn(move || loop {
            let job = {
                let guard = match job_rx.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                match guard.recv() {
                    Ok(j) => j,
                    Err(_) => return,
                }
            };
            if job.gen != gen.load(SeqCst) {
                continue; // 已經換書了
            }
            let wanted =
                || job.gen == gen.load(SeqCst) && page_work.lock().unwrap().contains(&job.index);
            // Acknowledge skipped requests so a quick jump back can load them again.
            let page = readers
                .enter(reader_budget::page_workers(), job.foreground, &wanted)
                .and_then(|_slot| {
                    load_wanted_page(job.source, &decoders, job.foreground, &wanted)
                        .filter(|_| wanted())
                        .and_then(|result| match result {
                            Ok(mut page) => {
                                job.effects.apply(&mut page, &wanted).then_some(Ok(page))
                            }
                            Err(e) => Some(Err(e)),
                        })
                });
            let sent = res_tx.send(PageResult {
                gen: job.gen,
                index: job.index,
                request: job.request,
                page,
            });
            if sent.is_err() {
                return;
            }
            ctx.request_repaint();
        });
    }
    (job_tx, res_rx)
}

/// 檔名裡的控制字元，以及會改變文字顯示方向的 Unicode 字元，
/// 可以把「evil\u{202E}gpj.exe」這類檔名偽裝成別的樣子，所以顯示時一律濾掉
fn is_unsafe_display_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}')
        || ('\u{202A}'..='\u{202E}').contains(&c)
        || ('\u{2066}'..='\u{2069}').contains(&c)
}

fn display_name(name: &str) -> String {
    name.chars()
        .filter(|c| !is_unsafe_display_char(*c))
        .collect()
}

fn format_size(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else if b >= 1 << 10 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

fn format_cache_size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1_u64 << 30) as f64)
    } else {
        format_size(bytes)
    }
}

fn format_video_time(milliseconds: i64) -> String {
    let seconds = (milliseconds.max(0) / 1000) as u64;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}

fn apply_page_scrollbar_style(ui: &mut egui::Ui) -> Arc<egui::Style> {
    theme::apply_page_scrollbar_style(ui)
}

fn restore_ui_style(ui: &mut egui::Ui, previous: Arc<egui::Style>) {
    *ui.style_mut() = (*previous).clone();
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 找「桌面 / 下載 / 圖片…」這類使用者資料夾（也考慮 OneDrive 備份後的位置）
fn known_folder(names: &[&str]) -> Option<PathBuf> {
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(h) = home_dir() {
        bases.push(h);
    }
    // 優先使用使用者設定檔底下的標準路徑；OneDrive 只有在標準目錄不存在時才回退。
    if let Some(o) = std::env::var_os("OneDrive") {
        let onedrive = PathBuf::from(o);
        if !bases.contains(&onedrive) {
            bases.push(onedrive);
        }
    }
    for b in &bases {
        for n in names {
            let p = b.join(n);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    None
}

// ───────────────────────── 檔案清單與排序 ─────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum EntryKind {
    Image,
    Video,
    Archive,
    Pdf,
    Folder,
}

#[derive(Clone)]
struct FileEntry {
    path: PathBuf,
    name: String,
    ext: String,
    modified: SystemTime,
    size: u64,
    kind: EntryKind,
}

#[derive(Clone, Copy, PartialEq)]
enum SortKey {
    Name,
    Type,
    Modified,
    Size,
}

#[derive(Clone, Copy, PartialEq)]
struct SortSpec {
    key: SortKey,
    asc: bool,
}

/// 掃描資料夾：收支援的圖片、壓縮檔，以及子資料夾
fn scan_dir(dir: &Path) -> Vec<FileEntry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        let is_dir = meta.is_dir();
        if is_dir && is_hidden(&e) {
            continue;
        }
        if !is_dir && !meta.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(&name)
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
        };
        let kind = if is_dir {
            EntryKind::Folder
        } else if IMAGE_EXTS.contains(&ext.as_str()) {
            EntryKind::Image
        } else if VIDEO_EXTS.contains(&ext.as_str()) {
            EntryKind::Video
        } else if ARCHIVE_EXTS.contains(&ext.as_str()) {
            EntryKind::Archive
        } else if ext == "pdf" {
            EntryKind::Pdf
        } else {
            continue;
        };
        out.push(FileEntry {
            path: e.path(),
            name,
            ext,
            modified: meta.modified().unwrap_or(UNIX_EPOCH),
            size: meta.len(),
            kind,
        });
    }
    out
}

fn sort_entries(v: &mut [FileEntry], spec: SortSpec) {
    v.sort_by(|a, b| {
        // 資料夾永遠排在檔案前面（遞增 / 遞減只影響各自群組內的順序）
        let fa = a.kind == EntryKind::Folder;
        let fb = b.kind == EntryKind::Folder;
        if fa != fb {
            return if fa {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        // 資料夾本身的 metadata 長度不是資料夾內容大小，大小排序時資料夾仍依名稱排列。
        if fa && spec.key == SortKey::Size {
            return natural_cmp(&a.name, &b.name);
        }
        let ord = match spec.key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            SortKey::Type => a
                .ext
                .cmp(&b.ext)
                .then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Modified => a
                .modified
                .cmp(&b.modified)
                .then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Size => a
                .size
                .cmp(&b.size)
                .then_with(|| natural_cmp(&a.name, &b.name)),
        };
        if spec.asc {
            ord
        } else {
            ord.reverse()
        }
    });
}

fn format_entry_info(e: &FileEntry) -> String {
    let dt: chrono::DateTime<chrono::Local> = e.modified.into();
    let name = display_name(&e.name);
    if e.kind == EntryKind::Folder {
        format!("{}\n{}", name, dt.format("%Y-%m-%d %H:%M"))
    } else {
        format!(
            "{}\n{}　{}",
            name,
            dt.format("%Y-%m-%d %H:%M"),
            format_size(e.size)
        )
    }
}

fn list_images(dir: &Path, spec: SortSpec) -> Result<Vec<PathBuf>, String> {
    let mut entries: Vec<FileEntry> = scan_dir(dir)
        .into_iter()
        .filter(|e| e.kind == EntryKind::Image)
        .collect();
    if entries.is_empty() {
        return Err("這個資料夾裡沒有支援的圖片".to_string());
    }
    sort_entries(&mut entries, spec);
    Ok(entries.into_iter().map(|e| e.path).collect())
}

// ───────────────────────── 書（資料夾 / ZIP / RAR / 7z） ─────────────────────────

enum Book {
    Folder {
        files: Vec<PathBuf>,
    },
    Zip {
        archive: Arc<zip_reader::Archive>,
        entries: Vec<(usize, String)>,
        skipped_entries: usize,
    },
    Stream {
        reader: stream_archive::Reader,
        names: Vec<String>,
    },
    /// 分卷等需要完整解壓的相容路徑。
    Extracted {
        files: Vec<PathBuf>,
        names: Vec<String>,
        single_file: bool,
        /// 暫存資料夾（隨機名稱）；這個值被丟棄時會自動刪除整個資料夾
        _dir: tempfile::TempDir,
    },
    Pdf {
        pdf: Arc<hayro::hayro_syntax::Pdf>,
        page_count: usize,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum ArcKind {
    Zip,
    Rar,
    SevenZ,
}

/// 先看檔案開頭的特徵碼（所以副檔名錯了也能開，例如實際是 ZIP 的 .cbr），
/// 認不出來才看副檔名
fn detect_archive(path: &Path) -> Option<ArcKind> {
    if path.is_dir() {
        return None;
    }
    if let Ok(mut f) = File::open(path) {
        let mut head = [0u8; 8];
        let n = f.read(&mut head).unwrap_or(0);
        let h = &head[..n];
        if h.starts_with(b"PK\x03\x04") || h.starts_with(b"PK\x05\x06") {
            return Some(ArcKind::Zip);
        }
        if h.starts_with(b"Rar!\x1a\x07") {
            return Some(ArcKind::Rar);
        }
        if h.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
            return Some(ArcKind::SevenZ);
        }
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "zip" | "cbz" => Some(ArcKind::Zip),
        "rar" | "cbr" => Some(ArcKind::Rar),
        "7z" | "cb7" => Some(ArcKind::SevenZ),
        _ => None,
    }
}

enum LoadMsg {
    Progress(usize),
    Done(Result<(Book, PathBuf), String>),
}

const PDF_CACHE_CAPACITY: usize = 3;

macro_rules! pdf_debug {
    ($($arg:tt)*) => {{
        #[cfg(debug_assertions)]
        eprintln!("[DEBUG] {}", format_args!($($arg)*));
    }};
}

#[cfg(debug_assertions)]
fn pdf_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "<unknown>".to_string())
}

#[derive(Clone, PartialEq, Eq)]
struct PdfCacheKey {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

struct CachedPdf {
    key: PdfCacheKey,
    pdf: Arc<hayro::hayro_syntax::Pdf>,
    page_count: usize,
}

struct PdfParseCache {
    // Oldest entry is at the front; the most recently used is at the back.
    entries: Mutex<VecDeque<CachedPdf>>,
}

impl PdfParseCache {
    fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
        }
    }

    fn get(&self, key: &PdfCacheKey) -> Option<(Arc<hayro::hayro_syntax::Pdf>, usize)> {
        let mut entries = self.entries.lock().ok()?;
        if let Some(index) = entries.iter().position(|entry| entry.key == *key) {
            let entry = entries.remove(index)?;
            let result = (entry.pdf.clone(), entry.page_count);
            entries.push_back(entry);
            return Some(result);
        }

        // A changed file at the same normalized path invalidates its old entry.
        #[cfg(debug_assertions)]
        let invalidated: Vec<_> = entries
            .iter()
            .filter(|entry| entry.key.path == key.path)
            .map(|entry| {
                (
                    pdf_file_name(&entry.key.path),
                    entry.key.size != key.size,
                    entry.key.modified != key.modified,
                )
            })
            .collect();
        entries.retain(|entry| entry.key.path != key.path);
        drop(entries);
        #[cfg(debug_assertions)]
        for (file, size_changed, modified_changed) in invalidated {
            pdf_debug!(
                "PDF_CACHE_INVALIDATED file={} size_changed={} modified_changed={}",
                file,
                size_changed,
                modified_changed
            );
        }
        None
    }

    fn insert(
        &self,
        key: PdfCacheKey,
        pdf: Arc<hayro::hayro_syntax::Pdf>,
        page_count: usize,
    ) -> Option<(usize, Option<PathBuf>)> {
        let mut entries = self.entries.lock().ok()?;
        entries.retain(|entry| entry.key.path != key.path);
        #[cfg(debug_assertions)]
        let file = pdf_file_name(&key.path);
        entries.push_back(CachedPdf {
            key,
            pdf,
            page_count,
        });
        let evicted = if entries.len() > PDF_CACHE_CAPACITY {
            entries.pop_front().map(|entry| entry.key.path)
        } else {
            None
        };
        let count = entries.len();
        pdf_debug!("PDF_CACHE_INSERT file={} entries={}", file, count);
        #[cfg(debug_assertions)]
        if let Some(path) = evicted.as_ref() {
            pdf_debug!(
                "PDF_CACHE_EVICT file={} entries={}",
                pdf_file_name(path),
                count
            );
        }
        Some((count, evicted))
    }
}

fn pdf_cache_key(path: &Path) -> std::io::Result<PdfCacheKey> {
    let path = std::fs::canonicalize(path)?;
    let metadata = std::fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "PDF path is not a file",
        ));
    }
    Ok(PdfCacheKey {
        path,
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

struct PdfLoadRequest {
    path: PathBuf,
    key: PdfCacheKey,
    cancel: Arc<AtomicBool>,
    tx: Sender<LoadMsg>,
}

struct PdfLoadOutcome {
    result: Result<(Book, PathBuf), String>,
    #[cfg(debug_assertions)]
    parse_completed: bool,
    #[cfg(debug_assertions)]
    parse_succeeded: bool,
    #[cfg(debug_assertions)]
    cache_inserted: bool,
}

struct PdfWorkerState {
    pending: Option<PdfLoadRequest>,
    shutdown: bool,
}

struct PdfWorkerQueue {
    state: Mutex<PdfWorkerState>,
    ready: Condvar,
}

struct PdfLoader {
    queue: Arc<PdfWorkerQueue>,
}

impl PdfLoader {
    fn new(cache: Arc<PdfParseCache>) -> Self {
        let queue = Arc::new(PdfWorkerQueue {
            state: Mutex::new(PdfWorkerState {
                pending: None,
                shutdown: false,
            }),
            ready: Condvar::new(),
        });
        let worker_queue = queue.clone();
        std::thread::spawn(move || loop {
            let request = {
                let Ok(mut state) = worker_queue.state.lock() else {
                    return;
                };
                let mut state = loop {
                    if state.shutdown {
                        return;
                    }
                    if state.pending.is_some() {
                        break state;
                    }
                    state = match worker_queue.ready.wait(state) {
                        Ok(state) => state,
                        Err(_) => return,
                    };
                };
                state.pending.take()
            };

            let Some(request) = request else {
                continue;
            };
            if request.cancel.load(SeqCst) {
                continue;
            }

            let outcome = load_pdf_for_cache(&request, &cache);
            // Cache insertion happens even when the UI has cancelled this request.
            // Its receiver belongs only to that request, so it cannot install into
            // a later book after the Loading value has been replaced or dropped.
            let cancelled = request.cancel.load(SeqCst);
            #[cfg(debug_assertions)]
            if cancelled && outcome.parse_completed {
                pdf_debug!(
                    "PDF_PARSE_COMPLETED_AFTER_CANCEL file={} parse_success={} cache_inserted={}",
                    pdf_file_name(&request.path),
                    outcome.parse_succeeded,
                    outcome.cache_inserted
                );
            }
            if !cancelled {
                let _ = request.tx.send(LoadMsg::Done(outcome.result));
            }
        });
        Self { queue }
    }

    fn submit(&self, request: PdfLoadRequest) -> bool {
        let Ok(mut state) = self.queue.state.lock() else {
            return false;
        };
        if state.shutdown {
            return false;
        }
        if let Some(replaced) = state.pending.replace(request) {
            replaced.cancel.store(true, SeqCst);
        }
        self.queue.ready.notify_one();
        true
    }
}

impl Drop for PdfLoader {
    fn drop(&mut self) {
        if let Ok(mut state) = self.queue.state.lock() {
            state.shutdown = true;
            if let Some(pending) = state.pending.take() {
                pending.cancel.store(true, SeqCst);
            }
            self.queue.ready.notify_all();
        }
    }
}

fn load_pdf_for_cache(request: &PdfLoadRequest, cache: &PdfParseCache) -> PdfLoadOutcome {
    #[cfg(debug_assertions)]
    let file = pdf_file_name(&request.path);
    let current_key = match pdf_cache_key(&request.path) {
        Ok(key) => key,
        Err(error) => {
            return PdfLoadOutcome {
                result: Err(format!("無法檢查 PDF 檔案：{error}")),
                #[cfg(debug_assertions)]
                parse_completed: false,
                #[cfg(debug_assertions)]
                parse_succeeded: false,
                #[cfg(debug_assertions)]
                cache_inserted: false,
            }
        }
    };
    if current_key != request.key {
        return PdfLoadOutcome {
            result: Err("PDF 檔案在載入前已變更，請重新開啟".to_string()),
            #[cfg(debug_assertions)]
            parse_completed: false,
            #[cfg(debug_assertions)]
            parse_succeeded: false,
            #[cfg(debug_assertions)]
            cache_inserted: false,
        };
    }
    #[cfg(debug_assertions)]
    let lookup_started = Instant::now();
    if let Some((pdf, page_count)) = cache.get(&request.key) {
        pdf_debug!(
            "PDF_CACHE_HIT file={} lookup_elapsed_ms={} skipped_Book::open=true",
            file,
            lookup_started.elapsed().as_millis()
        );
        return PdfLoadOutcome {
            result: Ok((Book::Pdf { pdf, page_count }, request.path.clone())),
            #[cfg(debug_assertions)]
            parse_completed: false,
            #[cfg(debug_assertions)]
            parse_succeeded: false,
            #[cfg(debug_assertions)]
            cache_inserted: false,
        };
    }

    #[cfg(debug_assertions)]
    let parse_started = Instant::now();
    pdf_debug!("PDF_PARSE_START file={}", file);
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        Book::open(
            &request.path,
            SortSpec {
                key: SortKey::Name,
                asc: true,
            },
        )
    }));
    #[cfg(debug_assertions)]
    let parse_succeeded = matches!(&parsed, Ok(Ok(_)));
    pdf_debug!(
        "PDF_PARSE_DONE file={} elapsed_ms={} success={}",
        file,
        parse_started.elapsed().as_millis(),
        parse_succeeded
    );
    let parsed = match parsed {
        Ok(Ok(parsed)) => parsed,
        Ok(Err(error)) => {
            return PdfLoadOutcome {
                result: Err(error),
                #[cfg(debug_assertions)]
                parse_completed: true,
                #[cfg(debug_assertions)]
                parse_succeeded: false,
                #[cfg(debug_assertions)]
                cache_inserted: false,
            }
        }
        Err(_) => {
            return PdfLoadOutcome {
                result: Err("PDF 檔案損毀，讀取時發生錯誤".to_string()),
                #[cfg(debug_assertions)]
                parse_completed: true,
                #[cfg(debug_assertions)]
                parse_succeeded: false,
                #[cfg(debug_assertions)]
                cache_inserted: false,
            }
        }
    };
    let (book, _, _) = parsed;
    let (pdf, page_count) = match book {
        Book::Pdf { pdf, page_count } => (pdf, page_count),
        _ => {
            return PdfLoadOutcome {
                result: Err("PDF 載入回傳了非 PDF 書本".to_string()),
                #[cfg(debug_assertions)]
                parse_completed: true,
                #[cfg(debug_assertions)]
                parse_succeeded: false,
                #[cfg(debug_assertions)]
                cache_inserted: false,
            }
        }
    };

    let current_key = match pdf_cache_key(&request.path) {
        Ok(key) => key,
        Err(error) => {
            return PdfLoadOutcome {
                result: Err(format!("無法重新檢查 PDF 檔案：{error}")),
                #[cfg(debug_assertions)]
                parse_completed: true,
                #[cfg(debug_assertions)]
                parse_succeeded: true,
                #[cfg(debug_assertions)]
                cache_inserted: false,
            }
        }
    };
    if current_key != request.key {
        return PdfLoadOutcome {
            result: Err("PDF 檔案在解析期間已變更，結果未快取".to_string()),
            #[cfg(debug_assertions)]
            parse_completed: true,
            #[cfg(debug_assertions)]
            parse_succeeded: true,
            #[cfg(debug_assertions)]
            cache_inserted: false,
        };
    }

    #[cfg(debug_assertions)]
    let cache_inserted = cache
        .insert(request.key.clone(), pdf.clone(), page_count)
        .is_some();
    #[cfg(not(debug_assertions))]
    drop(cache.insert(request.key.clone(), pdf.clone(), page_count));
    PdfLoadOutcome {
        result: Ok((Book::Pdf { pdf, page_count }, request.path.clone())),
        #[cfg(debug_assertions)]
        parse_completed: true,
        #[cfg(debug_assertions)]
        parse_succeeded: true,
        #[cfg(debug_assertions)]
        cache_inserted,
    }
}

/// 把壓縮檔裡的圖片逐張寫到暫存資料夾。
/// 暫存資料夾由 tempfile 建立（名稱隨機、不可預測），Extractor 或 Book 被丟棄時會自動刪除。
struct Extractor<'a> {
    dir: Option<tempfile::TempDir>,
    items: Vec<(String, PathBuf)>,
    total_bytes: u64,
    progress: Option<&'a Sender<LoadMsg>>,
    cancel: Option<&'a AtomicBool>,
}

impl<'a> Extractor<'a> {
    fn new(
        progress: Option<&'a Sender<LoadMsg>>,
        cancel: Option<&'a AtomicBool>,
    ) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("RY_MangaReader-")
            .tempdir()
            .map_err(|e| format!("無法建立暫存資料夾：{e}"))?;
        Ok(Extractor {
            dir: Some(dir),
            items: Vec::new(),
            total_bytes: 0,
            progress,
            cancel,
        })
    }

    /// 使用者關閉了這本書或改開別的檔案時，會要求中止解壓縮
    fn cancelled(&self) -> bool {
        self.cancel.map(|c| c.load(SeqCst)).unwrap_or(false)
    }

    fn account_discarded(&mut self, bytes: u64) -> Result<(), String> {
        self.total_bytes = self
            .total_bytes
            .checked_add(bytes)
            .filter(|n| *n <= MAX_EXTRACT_TOTAL)
            .ok_or_else(|| "壓縮檔解壓縮總量超過安全上限，已停止".to_string())?;
        Ok(())
    }

    fn discard<R: Read + ?Sized>(&mut self, reader: &mut R) -> Result<(), String> {
        discard_stream_limited(reader, &mut self.total_bytes, self.cancel)
    }

    fn add(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        if self.cancelled() {
            return Err("已取消".to_string());
        }
        // 防止壓縮炸彈：限制張數、單張大小與總大小
        if self.items.len() >= MAX_EXTRACT_FILES {
            return Err("壓縮檔內的圖片數量太多，已停止".to_string());
        }
        let len = data.len() as u64;
        let total_after = self
            .total_bytes
            .checked_add(len)
            .filter(|n| *n <= MAX_EXTRACT_TOTAL);
        if len > MAX_ENTRY_BYTES || total_after.is_none() {
            return Err("壓縮檔解壓縮後太大，已停止".to_string());
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("img")
            .to_ascii_lowercase();
        let Some(dir) = self.dir.as_ref() else {
            return Err("內部錯誤：暫存資料夾不存在".to_string());
        };
        let file = dir.path().join(format!("{:05}.{}", self.items.len(), ext));
        std::fs::write(&file, data).map_err(|e| format!("寫入暫存檔失敗：{e}"))?;
        self.total_bytes = total_after.unwrap_or(self.total_bytes);
        self.items.push((name.to_string(), file));
        if let Some(tx) = self.progress {
            let _ = tx.send(LoadMsg::Progress(self.items.len()));
        }
        Ok(())
    }

    fn finish(&mut self, single_file: bool) -> Result<Book, String> {
        if self.items.is_empty() {
            return Err("這個壓縮檔裡沒有支援的圖片".to_string());
        }
        let Some(dir) = self.dir.take() else {
            return Err("內部錯誤：暫存資料夾不存在".to_string());
        };
        let mut items = std::mem::take(&mut self.items);
        items.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        let names: Vec<String> = items.iter().map(|i| i.0.clone()).collect();
        let files: Vec<PathBuf> = items.into_iter().map(|i| i.1).collect();
        Ok(Book::Extracted {
            files,
            names,
            single_file,
            _dir: dir,
        })
    }
}

/// 快速預覽、縮圖與相容路徑共用的 7z 讀取器。
fn open_7z(path: &Path) -> Result<sevenz_rust2::ArchiveReader<File>, String> {
    let file = File::open(path).map_err(|e| format!("無法讀取 7z：{e}"))?;
    let mut reader = sevenz_rust2::ArchiveReader::new_with_memory_limit(
        file,
        sevenz_rust2::Password::empty(),
        MAX_7Z_MEMORY_KB,
    )
    .map_err(|e| format!("無法讀取 7z：{e}"))?;
    // 避免多執行緒解壓同時擴大 CPU 與記憶體尖峰。
    reader.set_thread_count(2);
    Ok(reader)
}

fn open_archive(
    path: &Path,
    kind: ArcKind,
    progress: Option<&Sender<LoadMsg>>,
    cancel: &AtomicBool,
) -> Result<Book, String> {
    if kind == ArcKind::Zip {
        return zip_reader::open(path, Some(cancel));
    }
    match stream_archive::open(path, kind, cancel)? {
        Some(book) => Ok(book),
        None => extract_archive(path, kind, progress, Some(cancel)),
    }
}

fn extract_archive(
    path: &Path,
    kind: ArcKind,
    progress: Option<&Sender<LoadMsg>>,
    cancel: Option<&AtomicBool>,
) -> Result<Book, String> {
    let mut ex = Extractor::new(progress, cancel)?;
    let mut single_file = true;
    match kind {
        ArcKind::SevenZ => {
            use sevenz_rust2::EntryDecision::{Continue, Stop};
            let mut reader = open_7z(path)?;
            let mut failure: Option<String> = None;
            let mut entry_count = 0usize;
            reader
                .for_each_entries_with_decision(|entry, r| {
                    entry_count += 1;
                    if entry_count > MAX_ARCHIVE_ENTRIES {
                        failure = Some("壓縮檔項目數超過安全上限，已停止".to_string());
                        return Ok(Stop);
                    }
                    if ex.cancelled() {
                        failure = Some("已取消".to_string());
                        return Ok(Stop);
                    }
                    if entry.is_directory() {
                        return Ok(Continue);
                    }
                    if !is_image_name(entry.name()) {
                        if let Err(e) = ex.discard(r) {
                            failure = Some(e);
                            return Ok(Stop);
                        }
                        return Ok(Continue);
                    }
                    let mut buf = Vec::new();
                    r.take(MAX_ENTRY_BYTES + 1).read_to_end(&mut buf)?;
                    if let Err(e) = ex.add(entry.name(), &buf) {
                        failure = Some(e);
                        return Ok(Stop);
                    }
                    Ok(Continue)
                })
                .map_err(|e| format!("解壓縮 7z 失敗：{e}"))?;
            if let Some(e) = failure {
                return Err(e);
            }
        }
        ArcKind::Rar => {
            let mut archive = unrar::Archive::new(path)
                .open_for_processing()
                .map_err(|e| format!("無法讀取 RAR：{e}"))?;
            single_file = archive.volume_info() == unrar::VolumeInfo::None;
            let mut entry_count = 0usize;
            loop {
                if ex.cancelled() {
                    return Err("已取消".to_string());
                }
                let header = match archive
                    .read_header()
                    .map_err(|e| format!("讀取 RAR 失敗：{e}"))?
                {
                    Some(h) => h,
                    None => break,
                };
                entry_count += 1;
                if entry_count > MAX_ARCHIVE_ENTRIES {
                    return Err("壓縮檔項目數超過安全上限，已停止".to_string());
                }
                let name = header.entry().filename.to_string_lossy().to_string();
                let is_file = header.entry().is_file();
                let unpacked_size = header.entry().unpacked_size;
                let want = is_file && is_image_name(&name) && unpacked_size <= MAX_ENTRY_BYTES;
                archive = if want {
                    let (data, rest) =
                        header.read().map_err(|e| format!("解壓縮 RAR 失敗：{e}"))?;
                    ex.add(&name, &data)?;
                    rest
                } else {
                    if is_file {
                        if unpacked_size > MAX_ENTRY_BYTES {
                            return Err("壓縮檔的單一項目超過安全上限，已停止".to_string());
                        }
                        ex.account_discarded(unpacked_size)?;
                    }
                    header.skip().map_err(|e| format!("讀取 RAR 失敗：{e}"))?
                };
            }
        }
        ArcKind::Zip => return Err("內部錯誤：ZIP 不需要解壓縮到暫存".to_string()),
    }
    ex.finish(single_file)
}

impl Book {
    fn can_finish_previous_work(&self, path: &Path, has_snapshot: bool) -> bool {
        match self {
            Book::Folder { .. } => {
                has_snapshot
                    || std::fs::read_dir(path).is_ok_and(|entries| {
                        entries.into_iter().all(|entry| {
                            entry
                                .and_then(|entry| std::fs::metadata(entry.path()))
                                .is_ok_and(|meta| !meta.is_dir())
                        })
                    })
            }
            Book::Zip {
                skipped_entries, ..
            } => *skipped_entries == 0,
            Book::Stream { reader, .. } => reader.healthy(),
            Book::Extracted { single_file, .. } => *single_file,
            Book::Pdf { .. } => false,
        }
    }

    /// 回傳 (書, 實際開啟的路徑, 起始頁)。
    /// 如果使用者打開的是單張圖片，會改開它所在的資料夾並跳到那一張。
    fn open(path: &Path, spec: SortSpec) -> Result<(Book, PathBuf, Option<usize>), String> {
        if path.is_dir() {
            let files = list_images(path, spec)?;
            return Ok((Book::Folder { files }, path.to_path_buf(), None));
        }

        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            let bytes = read_file_limited_to(path, MAX_PDF_BYTES)?;
            let pdf = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                hayro::hayro_syntax::Pdf::new(bytes)
            }))
            .map_err(|_| "PDF 檔案損毀，讀取時發生錯誤".to_string())?
            .map_err(|e| format!("無法讀取 PDF：{e:?}"))?;
            let page_count = pdf.pages().iter().take(PDF_MAX_PAGES + 1).count();
            if page_count == 0 {
                return Err("PDF 裡沒有可讀取的頁面".to_string());
            }
            if page_count > PDF_MAX_PAGES {
                return Err("PDF 頁數超過安全上限，已停止".to_string());
            }
            return Ok((
                Book::Pdf {
                    pdf: Arc::new(pdf),
                    page_count,
                },
                path.to_path_buf(),
                None,
            ));
        }

        match detect_archive(path) {
            Some(k) => {
                let book = open_archive(path, k, None, &AtomicBool::new(false))?;
                Ok((book, path.to_path_buf(), None))
            }
            None if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| matches!(e.to_ascii_lowercase().as_str(), "lzh" | "cab" | "tar"))
                .unwrap_or(false) =>
            {
                Err("目前不支援這種壓縮格式，請先轉成 ZIP / CBZ".to_string())
            }
            None if is_image_name(&path.to_string_lossy()) => {
                let dir = match path.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                    _ => PathBuf::from("."),
                };
                let files = list_images(&dir, spec)?;
                let start = files.iter().position(|f| f.file_name() == path.file_name());
                Ok((Book::Folder { files }, dir, start))
            }
            None => Err("不支援的檔案格式".to_string()),
        }
    }

    fn len(&self) -> usize {
        match self {
            Book::Folder { files } => files.len(),
            Book::Zip { entries, .. } => entries.len(),
            Book::Stream { names, .. } => names.len(),
            Book::Extracted { files, .. } => files.len(),
            Book::Pdf { page_count, .. } => *page_count,
        }
    }

    fn name(&self, i: usize) -> String {
        match self {
            Book::Folder { files } => files[i]
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            Book::Zip { entries, .. } => entries[i].1.clone(),
            Book::Stream { names, .. } | Book::Extracted { names, .. } => names[i].clone(),
            Book::Pdf { .. } => format!("Page {}", i + 1),
        }
    }

    /// 第 i 頁的來源（交給背景執行緒去讀檔 / 解壓縮）
    fn page_source(&self, i: usize, _book_path: Option<&Path>) -> Result<PageSource, String> {
        match self {
            Book::Stream { reader, .. } => reader.page(i).map(PageSource::Stream),
            Book::Folder { files } | Book::Extracted { files, .. } => files
                .get(i)
                .cloned()
                .map(|path| PageSource::File {
                    path,
                    extracted: matches!(self, Book::Extracted { .. }),
                })
                .ok_or_else(|| "頁碼超出範圍".to_string()),
            Book::Zip {
                archive, entries, ..
            } => {
                let (index, _) = entries.get(i).ok_or_else(|| "頁碼超出範圍".to_string())?;
                Ok(PageSource::ZipEntry {
                    archive: Arc::downgrade(archive),
                    index: *index,
                })
            }
            Book::Pdf { pdf, page_count } => {
                if i >= *page_count {
                    return Err("頁碼超出範圍".to_string());
                }
                Ok(PageSource::PdfPage {
                    pdf: pdf.clone(),
                    index: i,
                })
            }
        }
    }

    fn read(&mut self, i: usize) -> Result<Vec<u8>, String> {
        match self {
            Book::Folder { files } => read_file_limited(&files[i]),
            Book::Stream { reader, .. } => reader.page(i)?.read(),
            Book::Extracted { files, .. } => read_file_limited(&files[i]),
            Book::Zip {
                archive, entries, ..
            } => archive.read(entries[i].0).map(|(bytes, _)| bytes),
            Book::Pdf { .. } => Err("PDF 頁面不是圖片檔案".to_string()),
        }
    }
}

// ───────────────────────── 縮圖（背景執行緒） ─────────────────────────

#[derive(Default)]
struct ThumbQueueState {
    items: Vec<ThumbJob>,
    window: std::ops::Range<usize>,
    generation: u64,
    running: usize,
    worker_limit: usize,
}

impl ThumbQueueState {
    fn take(&mut self) -> Option<ThumbJob> {
        if self.running >= self.worker_limit || self.items.is_empty() {
            return None;
        }
        self.running += 1;
        Some(self.items.remove(0))
    }
}

struct ThumbQueue {
    state: Mutex<ThumbQueueState>,
    wake: std::sync::Condvar,
}

impl ThumbQueue {
    fn new(worker_limit: usize) -> Self {
        Self {
            state: Mutex::new(ThumbQueueState {
                worker_limit,
                ..Default::default()
            }),
            wake: std::sync::Condvar::new(),
        }
    }

    /// 可見區之後緊接預載範圍，兩者共用同一個檔案排序順序。
    fn schedule(
        &self,
        generation: u64,
        window: std::ops::Range<usize>,
        jobs: Vec<ThumbJob>,
    ) -> Vec<ThumbJob> {
        let Ok(mut state) = self.state.lock() else {
            return jobs;
        };
        if state.generation == generation && state.window == window && jobs.is_empty() {
            return Vec::new();
        }
        let dropped = state
            .items
            .extract_if(.., |job| {
                job.gen != generation || !window.contains(&job.index)
            })
            .collect();
        state.generation = generation;
        state.window = window;
        state.items.extend(jobs);
        state.items.sort_unstable_by_key(|job| job.index);
        self.wake.notify_all();
        dropped
    }

    fn set_worker_limit(&self, limit: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.worker_limit = limit;
            self.wake.notify_all();
        }
    }

    fn clear(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.items.clear();
            state.window = 0..0;
        }
    }

    fn pop(&self) -> Option<ThumbJob> {
        let mut state = self.state.lock().ok()?;
        loop {
            if let Some(job) = state.take() {
                return Some(job);
            }
            state = self.wake.wait(state).ok()?;
        }
    }

    fn finish(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.running -= 1;
            self.wake.notify_one();
        }
    }
}

/// 資料夾裡依檔名排序的第一張圖片：只走一遍目錄，不排序、也不讀每個檔案的中繼資料
fn first_image_in_dir(dir: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(String, PathBuf)> = None;
    for e in rd.flatten() {
        let fname = e.file_name();
        let name = fname.to_string_lossy();
        if !is_image_name(&name) {
            continue;
        }
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let better = match &best {
            Some((b, _)) => natural_cmp(&name, b) == Ordering::Less,
            None => true,
        };
        if better {
            best = Some((name.to_string(), e.path()));
        }
    }
    best.map(|(_, p)| p)
}

struct ThumbJob {
    path: PathBuf,
    gen: u64,
    index: usize,
    read_mark: Option<(PathBuf, u64, EntryKind)>,
}

struct ThumbResult {
    path: PathBuf,
    gen: u64,
    image: Option<egui::ColorImage>,
    read_mark: Option<(PathBuf, u64, bool)>,
}

enum Thumb {
    Pending,
    Ready(egui::TextureHandle),
    Failed,
}

/// 縮圖磁碟快取：每筆只存 256px RGBA 縮圖，採來源路徑、大小和修改時間判定是否過期。
#[derive(Clone)]
struct ThumbnailDiskCache {
    directory: PathBuf,
    lock: Arc<Mutex<()>>,
    generation: Arc<AtomicU64>,
}

impl ThumbnailDiskCache {
    fn new() -> Self {
        #[cfg(target_os = "macos")]
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join("Library").join("Caches"))
            .unwrap_or_else(std::env::temp_dir);
        #[cfg(not(target_os = "macos"))]
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_CACHE_HOME")
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache"))
                    })
            })
            .unwrap_or_else(std::env::temp_dir);
        Self {
            directory: base.join("RY_MangaReader").join("thumbnail_cache"),
            lock: Arc::new(Mutex::new(())),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn source_key_path(path: &Path) -> Option<PathBuf> {
        let source = if path.is_dir() {
            first_image_in_dir(path)?
        } else {
            path.to_path_buf()
        };
        Some(std::fs::canonicalize(&source).unwrap_or(source))
    }

    fn cache_file(&self, path: &Path) -> Option<PathBuf> {
        let source = Self::source_key_path(path)?;
        let metadata = std::fs::metadata(&source).ok()?;
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        metadata.len().hash(&mut hasher);
        modified.as_secs().hash(&mut hasher);
        modified.subsec_nanos().hash(&mut hasher);
        THUMB_GEN_SIDE.hash(&mut hasher);
        THUMB_CACHE_MAGIC.hash(&mut hasher);
        Some(self.directory.join(format!("{:016x}.bin", hasher.finish())))
    }

    fn load(&self, path: &Path) -> Option<egui::ColorImage> {
        let _guard = self.lock();
        let file = self.cache_file(path)?;
        match read_thumbnail_cache(&file) {
            Some(image) => Some(image),
            None => {
                // 損壞或格式不符的快取刪除後照常重建，不影響來源檔案。
                let _ = std::fs::remove_file(file);
                None
            }
        }
    }

    fn save(&self, source: &Path, image: &egui::ColorImage, generation: u64) {
        if self.generation.load(SeqCst) != generation
            || image.size.is_empty()
            || image.size[0] == 0
            || image.size[1] == 0
            || image.size[0] > THUMB_GEN_SIDE as usize
            || image.size[1] > THUMB_GEN_SIDE as usize
        {
            return;
        }
        let Some(target) = self.cache_file(source) else {
            return;
        };
        let mut bytes = Vec::with_capacity(
            THUMB_CACHE_HEADER_BYTES as usize + image.pixels.len().saturating_mul(4),
        );
        bytes.extend_from_slice(THUMB_CACHE_MAGIC);
        bytes.extend_from_slice(&(image.size[0] as u32).to_le_bytes());
        bytes.extend_from_slice(&(image.size[1] as u32).to_le_bytes());
        for pixel in &image.pixels {
            bytes.extend_from_slice(&pixel.to_array());
        }
        if bytes.len() as u64 > THUMB_CACHE_MAX_FILE_BYTES
            || bytes.len() as u64 > THUMB_DISK_CACHE_LIMIT
        {
            return;
        }

        let _guard = self.lock();
        if self.generation.load(SeqCst) != generation
            || std::fs::create_dir_all(&self.directory).is_err()
        {
            return;
        }
        if !make_room_for_thumbnail(&self.directory, &target, bytes.len() as u64) {
            return;
        }
        // Persist atomically so interruption cannot leave a partially written valid cache file.
        let Ok(mut temp) = tempfile::NamedTempFile::new_in(&self.directory) else {
            return;
        };
        if temp.write_all(&bytes).is_err() {
            return;
        }
        let _ = temp.persist(target);
    }

    fn clear(&self) -> Result<usize, String> {
        let _guard = self.lock();
        self.generation.fetch_add(1, SeqCst);
        let entries = match std::fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.to_string()),
        };
        let mut removed = 0;
        let mut failed = false;
        for entry in entries.flatten() {
            if entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
            {
                match std::fs::remove_file(entry.path()) {
                    Ok(()) => removed += 1,
                    Err(_) => failed = true,
                }
            }
        }
        if failed {
            Err("部分縮圖快取檔無法刪除".to_string())
        } else {
            Ok(removed)
        }
    }

    fn usage(&self) -> (usize, u64) {
        let _guard = self.lock();
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return (0, 0);
        };
        entries
            .flatten()
            .filter_map(|entry| {
                (entry.path().extension().and_then(|ext| ext.to_str()) == Some("bin"))
                    .then(|| entry.metadata().ok().map(|metadata| metadata.len()))
                    .flatten()
            })
            .fold((0, 0_u64), |(count, bytes), size| {
                (count + 1, bytes.saturating_add(size))
            })
    }
}

fn read_thumbnail_cache(path: &Path) -> Option<egui::ColorImage> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() < THUMB_CACHE_HEADER_BYTES || metadata.len() > THUMB_CACHE_MAX_FILE_BYTES {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if data.get(..8)? != THUMB_CACHE_MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(data.get(8..12)?.try_into().ok()?) as usize;
    let height = u32::from_le_bytes(data.get(12..16)?.try_into().ok()?) as usize;
    let rgba_len = width.checked_mul(height)?.checked_mul(4)?;
    if width == 0
        || height == 0
        || width > THUMB_GEN_SIDE as usize
        || height > THUMB_GEN_SIDE as usize
        || data.len() != THUMB_CACHE_HEADER_BYTES as usize + rgba_len
    {
        return None;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [width, height],
        &data[THUMB_CACHE_HEADER_BYTES as usize..],
    ))
}

fn make_room_for_thumbnail(directory: &Path, target: &Path, new_size: u64) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
    let mut total = 0_u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path == target || path.extension().and_then(|ext| ext.to_str()) != Some("bin") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        total = total.saturating_add(metadata.len());
        files.push((
            metadata.modified().unwrap_or(UNIX_EPOCH),
            path,
            metadata.len(),
        ));
    }
    if total.saturating_add(new_size) <= THUMB_DISK_CACHE_LIMIT {
        return true;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, path, size) in files {
        if std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(size);
            if total.saturating_add(new_size) <= THUMB_DISK_CACHE_LIMIT {
                return true;
            }
        }
    }
    false
}

/// Read one image by its ordinal in the archive. Solid archives must decode
/// preceding data, but previews never extract a whole work into memory or to disk.
fn archive_image(
    path: &Path,
    kind: ArcKind,
    mut ordinal: usize,
    cancel: Option<&AtomicBool>,
) -> Option<Vec<u8>> {
    match kind {
        ArcKind::SevenZ => {
            let mut reader = open_7z(path).ok()?;
            let mut found: Option<Vec<u8>> = None;
            let mut unpacked_total = 0_u64;
            let mut entry_count = 0usize;
            use sevenz_rust2::EntryDecision::{Continue, Stop};
            reader
                .for_each_entries_with_decision(|entry, r| {
                    entry_count += 1;
                    if entry_count > MAX_ARCHIVE_ENTRIES
                        || cancel.is_some_and(|flag| flag.load(SeqCst))
                    {
                        return Ok(Stop);
                    }
                    if entry.is_directory() || !entry.has_stream() {
                        return Ok(Continue);
                    }
                    let image = is_image_name(entry.name());
                    if !image || ordinal > 0 {
                        if image {
                            ordinal -= 1;
                        }
                        if discard_stream_limited(r, &mut unpacked_total, cancel).is_err() {
                            return Ok(Stop);
                        }
                        return Ok(Continue);
                    }
                    let mut buf = Vec::new();
                    let remaining = MAX_ENTRY_BYTES.min(MAX_EXTRACT_TOTAL - unpacked_total);
                    r.take(remaining + 1).read_to_end(&mut buf)?;
                    if buf.len() as u64 <= remaining {
                        found = Some(buf);
                    }
                    Ok(Stop)
                })
                .ok()?;
            found
        }
        ArcKind::Rar => {
            let mut archive = unrar::Archive::new(path).open_for_processing().ok()?;
            let mut unpacked_total = 0_u64;
            let mut entry_count = 0usize;
            loop {
                let header = archive.read_header().ok()??;
                entry_count += 1;
                if entry_count > MAX_ARCHIVE_ENTRIES || cancel.is_some_and(|flag| flag.load(SeqCst))
                {
                    return None;
                }
                let name = header.entry().filename.to_string_lossy().to_string();
                let is_file = header.entry().is_file();
                let unpacked_size = header.entry().unpacked_size;
                if is_file {
                    if unpacked_size > MAX_ENTRY_BYTES {
                        return None;
                    }
                    unpacked_total = unpacked_total.checked_add(unpacked_size)?;
                    if unpacked_total > MAX_EXTRACT_TOTAL {
                        return None;
                    }
                    if is_image_name(&name) {
                        if ordinal == 0 {
                            let (data, _rest) = header.read().ok()?;
                            return Some(data);
                        }
                        ordinal -= 1;
                    }
                }
                archive = header.skip().ok()?;
            }
        }
        ArcKind::Zip => None,
    }
}

/// 圖片檔直接縮；影片取第一個影格；ZIP / RAR / 7z / 資料夾取裡面第一張當封面
fn make_thumb(path: &Path) -> Option<egui::ColorImage> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !path.is_dir() && VIDEO_EXTS.contains(&ext.as_str()) {
        return make_video_thumb(path);
    }
    if ext == "pdf" {
        let bytes = read_file_limited(path).ok()?;
        let pdf = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            hayro::hayro_syntax::Pdf::new(bytes)
        }))
        .ok()?
        .ok()?;
        let page = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_pdf_page(&pdf, 0, THUMB_GEN_SIDE)
        }))
        .ok()?
        .ok()?;
        let rgba: Vec<u8> = page.pixels.iter().flat_map(|p| p.to_array()).collect();
        let image = image::RgbaImage::from_raw(page.size[0] as u32, page.size[1] as u32, rgba)?;
        return Some(thumbnail_color(image::DynamicImage::ImageRgba8(image)));
    }
    let bytes = if path.is_dir() {
        // 資料夾：用裡面第一張圖當縮圖
        read_file_limited(&first_image_in_dir(path)?).ok()?
    } else if IMAGE_EXTS.contains(&ext.as_str()) {
        read_file_limited(path).ok()?
    } else {
        match detect_archive(path) {
            Some(ArcKind::Zip) => {
                // ZIP 取排序後的第一張
                let spec = SortSpec {
                    key: SortKey::Name,
                    asc: true,
                };
                let (mut book, _, _) = Book::open(path, spec).ok()?;
                book.read(0).ok()?
            }
            Some(kind) => archive_image(path, kind, 0, None)?,
            None => return None,
        }
    };
    image_thumbnail(&bytes)
}

fn image_thumbnail(bytes: &[u8]) -> Option<egui::ColorImage> {
    if let Some(thumb) = jpeg_thumb::decode(bytes) {
        return Some(egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width() as usize, thumb.height() as usize],
            thumb.as_raw(),
        ));
    }
    decode_dynamic(bytes)
        .ok()
        .map(|picture| thumbnail_color(picture.image))
}

fn thumbnail_color(img: image::DynamicImage) -> egui::ColorImage {
    let rgba = img.thumbnail(THUMB_GEN_SIDE, THUMB_GEN_SIDE).into_rgba8();
    egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    )
}

/// 用 FFmpeg 解出影片第一個畫格作為預覽縮圖；損毀或不支援的影片只顯示通用圖示。
fn make_video_thumb(path: &Path) -> Option<egui::ColorImage> {
    ffmpeg::init().ok()?;
    let mut input = ffmpeg::format::input(&path).ok()?;
    let stream = input.streams().best(ffmpeg::media::Type::Video)?;
    let stream_index = stream.index();
    let params = stream.parameters();
    let decoder = ffmpeg::codec::context::Context::from_parameters(params)
        .ok()?
        .decoder()
        .video()
        .ok()?;
    let width = decoder.width();
    let height = decoder.height();
    if width == 0 || height == 0 || (width as u64).saturating_mul(height as u64) > MAX_DECODE_PIXELS
    {
        return None;
    }
    let factor = (THUMB_GEN_SIDE as f64 / width as f64)
        .min(THUMB_GEN_SIDE as f64 / height as f64)
        .min(1.0);
    let thumb_width = ((width as f64 * factor).round() as u32).max(1);
    let thumb_height = ((height as f64 * factor).round() as u32).max(1);
    let mut scaler = ffmpeg::software::scaling::context::Context::get(
        decoder.format(),
        width,
        height,
        ffmpeg::format::Pixel::RGBA,
        thumb_width,
        thumb_height,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    )
    .ok()?;
    let mut decoder = decoder;
    let mut decoded = ffmpeg::frame::Video::empty();
    let mut rgba = ffmpeg::frame::Video::empty();
    for packet_result in input.packets() {
        let Ok((stream, packet)) = packet_result else {
            continue;
        };

        if stream.index() != stream_index {
            continue;
        }
        decoder.send_packet(&packet).ok()?;
        if decoder.receive_frame(&mut decoded).is_ok() {
            scaler.run(&decoded, &mut rgba).ok()?;
            let (w, h) = (rgba.width() as usize, rgba.height() as usize);
            let stride = rgba.stride(0);
            let plane = rgba.data(0);
            let mut pixels = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
            for y in 0..h {
                let start = y.checked_mul(stride)?;
                pixels.extend_from_slice(plane.get(start..start.checked_add(w.checked_mul(4)?)?)?);
            }
            return Some(egui::ColorImage::from_rgba_unmultiplied([w, h], &pixels));
        }
    }
    None
}

fn spawn_thumb_workers(
    ctx: egui::Context,
    gen: Arc<AtomicU64>,
    disk_cache: ThumbnailDiskCache,
    worker_capacity: usize,
    worker_limit: usize,
) -> (Arc<ThumbQueue>, Receiver<ThumbResult>) {
    let queue = Arc::new(ThumbQueue::new(worker_limit));
    let (res_tx, res_rx) = mpsc::channel::<ThumbResult>();
    for _ in 0..worker_capacity {
        let queue = queue.clone();
        let res_tx = res_tx.clone();
        let ctx = ctx.clone();
        let gen = gen.clone();
        let disk_cache = disk_cache.clone();
        std::thread::spawn(move || loop {
            let Some(job) = queue.pop() else {
                return;
            };
            if job.gen != gen.load(SeqCst) {
                queue.finish();
                continue; // 使用者已經切到別的資料夾，這個工作作廢
            }
            // 損毀的檔案造成 panic 時，只放棄這一張縮圖，不讓背景執行緒死掉
            let cache_generation = disk_cache.generation.load(SeqCst);
            let image = std::panic::catch_unwind(|| {
                disk_cache.load(&job.path).or_else(|| {
                    let image = make_thumb(&job.path);
                    if let Some(image) = &image {
                        disk_cache.save(&job.path, image, cache_generation);
                    }
                    image
                })
            })
            .unwrap_or(None);
            queue.finish();
            let read_mark = job.read_mark.map(|(key, stamp, kind)| {
                let matches = WorkSnapshot::capture(&key, kind, false)
                    .is_some_and(|work| work.stamp() == stamp);
                (key, stamp, matches)
            });
            let sent = res_tx.send(ThumbResult {
                path: job.path,
                gen: job.gen,
                image,
                read_mark,
            });
            if sent.is_err() {
                return;
            }
            ctx.request_repaint();
        });
    }
    (queue, res_rx)
}

#[cfg(test)]
mod thumbnail_tests {
    use super::*;

    fn job(index: usize) -> ThumbJob {
        ThumbJob {
            path: PathBuf::from(index.to_string()),
            gen: 1,
            index,
            read_mark: None,
        }
    }

    #[test]
    fn every_enabled_worker_takes_the_first_item_regardless_of_format() {
        let queue = ThumbQueue::new(3);
        let mut jobs: Vec<_> = (0..3).rev().map(job).collect();
        jobs[2].path = PathBuf::from("large.png");
        jobs[1].path = PathBuf::from("archive.cbz");
        queue.schedule(1, 0..3, jobs);
        let mut state = queue.state.lock().unwrap();
        for index in 0..3 {
            assert_eq!(state.take().unwrap().index, index);
        }
    }

    #[test]
    fn lowering_worker_limit_waits_for_in_flight_jobs_even_after_clear() {
        let queue = ThumbQueue::new(2);
        queue.schedule(1, 0..4, (0..4).map(job).collect());
        assert_eq!(queue.pop().unwrap().index, 0);
        assert_eq!(queue.pop().unwrap().index, 1);
        assert!(queue.state.lock().unwrap().take().is_none());

        queue.set_worker_limit(1);
        queue.clear();
        queue.schedule(1, 0..4, vec![job(2), job(3)]);
        queue.finish();
        assert!(queue.state.lock().unwrap().take().is_none());
        queue.finish();
        assert_eq!(queue.state.lock().unwrap().take().unwrap().index, 2);
        assert!(queue.state.lock().unwrap().take().is_none());
        queue.set_worker_limit(2);
        assert_eq!(queue.state.lock().unwrap().take().unwrap().index, 3);
    }

    #[test]
    fn worker_preference_defaults_to_full_speed_and_persists_manual_choice() {
        assert_eq!(
            State::from_text("dir\t/books\n").thumbnail_worker_count(32),
            32
        );
        assert_eq!(
            State::from_text("thumbnail_workers\t0\n").thumbnail_worker_count(32),
            32
        );
        let state = State::from_text("thumbnail_workers\t12\n");
        let saved = State::from_text(&state.to_text());
        assert_eq!(saved.thumbnail_worker_count(8), 8);
        assert_eq!(saved.thumbnail_worker_count(32), 12);
    }

    #[test]
    fn compact_thumbnail_mode_round_trips_through_settings() {
        let settings = State::from_text("thumbnail_mode\tcompact\n");
        assert_eq!(
            State::from_text(&settings.to_text()).thumbnail_mode,
            ThumbnailMode::Compact
        );
        for legacy in ["dir\t/books\n", "thumbnail_mode\tunknown\n"] {
            assert_eq!(
                State::from_text(legacy).thumbnail_mode,
                ThumbnailMode::Standard
            );
        }
    }

    #[test]
    fn scrolling_drops_old_work_and_keeps_later_files_in_order() {
        let queue = ThumbQueue::new(1);
        queue.schedule(1, 0..4, (0..4).map(job).collect());
        assert_eq!(queue.pop().unwrap().index, 0);

        let dropped = queue.schedule(1, 2..6, vec![job(4), job(5)]);

        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].index, 1);
        queue.finish();
        for index in 2..6 {
            assert_eq!(queue.pop().unwrap().index, index);
            queue.finish();
        }
    }

    #[test]
    fn large_images_can_generate_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let large = dir.path().join("large.png");
        image::RgbImage::from_pixel(4096, 1024, image::Rgb([0, 100, 200]))
            .save(&large)
            .unwrap();
        assert_eq!(make_thumb(&large).unwrap().size, [256, 64]);
    }
}

// ───────────────────────── 資料夾樹 ─────────────────────────

struct TreeNode {
    name: String,
    path: PathBuf,
    children: Option<Vec<TreeNode>>,
}

impl TreeNode {
    fn new(name: String, path: PathBuf) -> Self {
        TreeNode {
            name,
            path,
            children: None,
        }
    }

    fn prune_recycled(nodes: &mut Vec<Self>, name: &std::ffi::OsStr) {
        nodes.retain_mut(|node| {
            // The same folder can appear under a drive and under a shortcut root.
            if node
                .path
                .file_name()
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
                && path_is_missing(&node.path)
            {
                return false;
            }
            if let Some(children) = &mut node.children {
                Self::prune_recycled(children, name);
            }
            true
        });
    }
}

fn path_is_missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(windows)]
fn is_hidden(e: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    // 0x2 = 隱藏、0x4 = 系統
    e.metadata()
        .map(|m| m.file_attributes() & 0x6 != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_hidden(e: &std::fs::DirEntry) -> bool {
    e.file_name().to_string_lossy().starts_with('.')
}

fn load_subdirs(dir: &Path) -> Vec<TreeNode> {
    let mut v: Vec<TreeNode> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false) && !is_hidden(e))
                .map(|e| TreeNode::new(e.file_name().to_string_lossy().to_string(), e.path()))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    v
}

#[cfg(test)]
#[test]
fn recycled_folder_disappears_from_cached_tree_roots() {
    let fixture = tempfile::tempdir().unwrap();
    let library = fixture.path().join("library");
    let recycled = library.join("01-book");
    let next = library.join("02-book");
    let same_name = next.join("01-book");
    std::fs::create_dir_all(&recycled).unwrap();
    std::fs::create_dir_all(&same_name).unwrap();

    let mut roots = Vec::new();
    for label in ["drive", "shortcut"] {
        let mut root = TreeNode::new(label.to_owned(), library.clone());
        let mut children = load_subdirs(&library);
        children[1].children = Some(load_subdirs(&next));
        assert_eq!(children[0].path, recycled);
        root.children = Some(children);
        roots.push(root);
    }
    std::fs::rename(&recycled, fixture.path().join("moved")).unwrap();

    TreeNode::prune_recycled(&mut roots, recycled.file_name().unwrap());

    for root in roots {
        let children = root.children.unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].path, next);
        assert_eq!(children[0].children.as_ref().unwrap()[0].path, same_name);
    }
}

fn tree_roots() -> Vec<TreeNode> {
    let mut v = Vec::new();
    if let Some(h) = home_dir() {
        v.push(TreeNode::new("使用者資料夾".to_string(), h));
    }
    let known: [(&str, &[&str]); 6] = [
        ("桌面", &["Desktop", "桌面"]),
        ("下載", &["Downloads", "下載"]),
        ("文件", &["Documents", "文件"]),
        ("圖片", &["Pictures", "圖片"]),
        ("影片", &["Videos", "影片"]),
        ("音樂", &["Music", "音樂"]),
    ];
    for (label, names) in known {
        if let Some(p) = known_folder(names) {
            v.push(TreeNode::new(label.to_string(), p));
        }
    }
    #[cfg(windows)]
    {
        for letter in b'C'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", letter as char));
            if p.exists() {
                v.push(TreeNode::new(format!("本機磁碟 ({}:)", letter as char), p));
            }
        }
    }
    #[cfg(not(windows))]
    {
        v.push(TreeNode::new("/".to_string(), PathBuf::from("/")));
    }
    v
}

fn clear_tree_expansion_state(ctx: &egui::Context, nodes: &[TreeNode]) {
    for node in nodes {
        let id = egui::Id::new(("filesystem_tree", node.path.clone()));
        if let Some(state) = egui::collapsing_header::CollapsingState::load(ctx, id) {
            state.remove(ctx);
        }
        if let Some(children) = &node.children {
            clear_tree_expansion_state(ctx, children);
        }
    }
}

fn tree_ui(
    ui: &mut egui::Ui,
    node: &mut TreeNode,
    current: Option<&Path>,
    clicked: &mut Option<PathBuf>,
    language: Language,
    expanded_paths: &mut HashSet<String>,
    expansion_changed: &mut bool,
) {
    let is_cur = current == Some(node.path.as_path());
    let id_path = node.path.clone();
    let tree_state_id = egui::Id::new(("filesystem_tree", node.path.clone()));
    let path_key = node.path.to_string_lossy().into_owned();
    let default_open = expanded_paths.contains(&path_key);
    let response = ui
        .push_id(id_path, |ui| {
            let header = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                tree_state_id,
                default_open,
            )
            .show_header(ui, |ui| {
                let icon_response = paint_tree_icon(ui, node);
                let display_name = match node.name.as_str() {
                    "使用者資料夾" | "桌面" | "下載" | "文件" | "圖片" | "影片" | "音樂" => {
                        tr(
                            language,
                            match node.name.as_str() {
                                "使用者資料夾" => "使用者資料夾",
                                "桌面" => "桌面",
                                "下載" => "下載",
                                "文件" => "文件",
                                "圖片" => "圖片",
                                "影片" => "影片",
                                _ => "音樂",
                            },
                        )
                        .to_string()
                    }
                    _ if node.name.starts_with("本機磁碟 (") => match language {
                        Language::TraditionalChinese => node.name.clone(),
                        Language::SimplifiedChinese => node.name.replace("本機磁碟", "本地磁盘"),
                        Language::English => node.name.replace("本機磁碟", "Local Disk"),
                        Language::Japanese => node.name.replace("本機磁碟", "ローカルディスク"),
                    },
                    _ => node.name.clone(),
                };
                let label_text = if is_cur {
                    egui::RichText::new(display_name)
                        .strong()
                        .color(theme::ACCENT_TEXT)
                } else {
                    egui::RichText::new(display_name)
                };
                let row_bg_idx = ui.painter().add(egui::Shape::Noop);
                let label = ui
                    .add(egui::Label::new(label_text).sense(egui::Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if is_cur {
                    let highlight = icon_response
                        .rect
                        .union(label.rect)
                        .expand2(egui::vec2(4.0, 1.5));
                    ui.painter().set(
                        row_bg_idx,
                        egui::Shape::rect_filled(
                            highlight,
                            theme::ROUNDING_CONTROL,
                            theme::accent_soft(),
                        ),
                    );
                }
                if icon_response.clicked() || label.clicked() {
                    *clicked = Some(node.path.clone());
                }
            });
            let is_open = header.is_open();
            let response = header.body(|ui| {
                if node.children.is_none() {
                    node.children = Some(load_subdirs(&node.path));
                }
                if let Some(children) = node.children.as_mut() {
                    for child in children {
                        tree_ui(
                            ui,
                            child,
                            current,
                            clicked,
                            language,
                            expanded_paths,
                            expansion_changed,
                        );
                    }
                }
            });
            if is_open {
                if expanded_paths.insert(path_key.clone()) {
                    *expansion_changed = true;
                }
            } else if expanded_paths.remove(&path_key) {
                *expansion_changed = true;
            }
            response
        })
        .inner;
    if response.1.response.clicked() {
        *clicked = Some(node.path.clone());
    }
}

fn paint_tree_icon(ui: &mut egui::Ui, node: &TreeNode) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 16.0), egui::Sense::click());
    let painter = ui.painter();
    let is_drive = node.name.starts_with("本機磁碟") || node.path.to_string_lossy().ends_with(':');
    if is_drive {
        icons::paint_tree_drive_icon(painter, rect);
    } else {
        let color = match node.name.as_str() {
            "桌面" => egui::Color32::from_rgb(96, 165, 250),
            "下載" => egui::Color32::from_rgb(74, 222, 128),
            "文件" => theme::TEXT_SECONDARY,
            "圖片" => egui::Color32::from_rgb(56, 189, 248),
            "影片" => theme::BADGE_VIDEO,
            "音樂" => egui::Color32::from_rgb(244, 114, 182),
            _ => theme::FOLDER_ACCENT,
        };
        icons::paint_tree_folder_icon(painter, rect, color);
    }
    response
}
// ───────────────────────── 記住閱讀進度 ─────────────────────────

#[derive(Clone, Copy, PartialEq, Default)]
enum Language {
    #[default]
    TraditionalChinese,
    SimplifiedChinese,
    English,
    Japanese,
}

impl Language {
    fn from_code(code: &str) -> Self {
        match code {
            "zh-CN" => Self::SimplifiedChinese,
            "en" => Self::English,
            "ja" => Self::Japanese,
            _ => Self::TraditionalChinese,
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::TraditionalChinese => "zh-TW",
            Self::SimplifiedChinese => "zh-CN",
            Self::English => "en",
            Self::Japanese => "ja",
        }
    }

    fn language_names(self) -> [&'static str; 4] {
        match self {
            Self::TraditionalChinese => ["繁體中文", "简体中文", "English", "日本語"],
            Self::SimplifiedChinese => ["繁体中文", "简体中文", "English", "日本語"],
            Self::English => [
                "Traditional Chinese",
                "Simplified Chinese",
                "English",
                "Japanese",
            ],
            Self::Japanese => ["繁体字中国語", "簡体字中国語", "英語", "日本語"],
        }
    }

    fn about_text(
        self,
        version: &str,
        cache: String,
        thumb_count: usize,
        thumb_bytes: String,
        cache_location: String,
    ) -> (&'static str, String) {
        let body = match self {
            Self::TraditionalChinese => format!("版本：{version}\n快取用量：約 {cache}\n縮圖暫存檔：{thumb_count} 個，{thumb_bytes}\n縮圖暫存檔位置：{cache_location}\n程式語言：Rust\n需求提供者：R-Yong\n本程式由生成式 AI 協助製作。"),
            Self::SimplifiedChinese => format!("版本：{version}\n缓存用量：约 {cache}\n缩略图缓存文件：{thumb_count} 个，{thumb_bytes}\n缩略图缓存文件位置：{cache_location}\n编程语言：Rust\n需求提供者：R-Yong\n本程序由生成式 AI 协助制作。"),
            Self::English => format!("Version: {version}\nCache usage: approx. {cache}\nThumbnail cache files: {thumb_count}, {thumb_bytes}\nThumbnail cache location: {cache_location}\nProgramming language: Rust\nRequirements provided by: R-Yong\nThis application was made with generative AI assistance."),
            Self::Japanese => format!("バージョン：{version}\nキャッシュ使用量：約 {cache}\nサムネイルキャッシュ：{thumb_count} 個、{thumb_bytes}\nサムネイル一時ファイルの場所：{cache_location}\nプログラミング言語：Rust\n要件提供者：R-Yong\n本アプリは生成 AI の支援を受けて作成されました。"),
        };
        let title = match self {
            Self::TraditionalChinese => "關於 RY MangaReader",
            Self::SimplifiedChinese => "关于 RY MangaReader",
            Self::English => "About RY MangaReader",
            Self::Japanese => "RY MangaReader について",
        };
        (title, body)
    }
}

fn tr(language: Language, traditional: &'static str) -> &'static str {
    match (language, traditional) {
        (Language::SimplifiedChinese, "設定") => "设置",
        (Language::English, "設定") => "Settings",
        (Language::Japanese, "設定") => "設定",
        (Language::SimplifiedChinese, "閱讀模式與排列") => "阅读模式与排列",
        (Language::English, "閱讀模式與排列") => "Reading mode & layout",
        (Language::Japanese, "閱讀模式與排列") => "読書モードと配置",
        (Language::SimplifiedChinese, "頁面縮放") => "页面缩放",
        (Language::English, "頁面縮放") => "Page zoom",
        (Language::Japanese, "頁面縮放") => "ページの拡大縮小",
        (Language::SimplifiedChinese, "影像調整") => "图像调整",
        (Language::English, "影像調整") => "Image adjustments",
        (Language::Japanese, "影像調整") => "画像調整",
        (Language::SimplifiedChinese, "閱讀行為") => "阅读行为",
        (Language::English, "閱讀行為") => "Reading behavior",
        (Language::Japanese, "閱讀行為") => "読書時の操作",
        (Language::SimplifiedChinese, "畫質與效能") => "画质与性能",
        (Language::English, "畫質與效能") => "Quality & performance",
        (Language::Japanese, "畫質與效能") => "画質とパフォーマンス",
        (Language::SimplifiedChinese, "雙頁・右至左") => "双页・从右到左",
        (Language::English, "雙頁・右至左") => "Spread · RTL",
        (Language::Japanese, "雙頁・右至左") => "見開き・右から左",
        (Language::SimplifiedChinese, "雙頁・左至右") => "双页・从左到右",
        (Language::English, "雙頁・左至右") => "Spread · LTR",
        (Language::Japanese, "雙頁・左至右") => "見開き・左から右",
        (Language::SimplifiedChinese, "直向連續") => "纵向连续",
        (Language::English, "直向連續") => "Continuous",
        (Language::Japanese, "直向連續") => "縦スクロール",
        (Language::SimplifiedChinese, "全部關閉") => "全部关闭",
        (Language::English, "全部關閉") => "Off",
        (Language::Japanese, "全部關閉") => "すべてオフ",
        (Language::SimplifiedChinese, "{n} 項開啟") => "已开启 {n} 项",
        (Language::English, "{n} 項開啟") => "Enabled: {n}",
        (Language::Japanese, "{n} 項開啟") => "{n} 項目オン",
        (Language::SimplifiedChinese, "左鍵上一頁") => "左键上一页",
        (Language::English, "左鍵上一頁") => "Left: previous",
        (Language::Japanese, "左鍵上一頁") => "左で前へ",
        (Language::SimplifiedChinese, "左鍵下一頁") => "左键下一页",
        (Language::English, "左鍵下一頁") => "Left: next",
        (Language::Japanese, "左鍵下一頁") => "左で次へ",
        (Language::SimplifiedChinese, "依點擊位置") => "按点击位置",
        (Language::English, "依點擊位置") => "By position",
        (Language::Japanese, "依點擊位置") => "位置に応じる",
        (Language::SimplifiedChinese, "自動") => "自动",
        (Language::English, "自動") => "Auto",
        (Language::Japanese, "自動") => "自動",
        (Language::SimplifiedChinese, "雙線性") => "双线性",
        (Language::English, "雙線性") => "Bilinear",
        (Language::Japanese, "雙線性") => "バイリニア",
        (Language::SimplifiedChinese, "{n} 頁") => "{n} 页",
        (Language::English, "{n} 頁") => "{n}",
        (Language::Japanese, "{n} 頁") => "{n} ページ",
        (Language::SimplifiedChinese, "啟用") => "启用",
        (Language::English, "啟用") => "Enable",
        (Language::Japanese, "啟用") => "有効にする",
        (Language::SimplifiedChinese, "重設") => "重置",
        (Language::English, "重設") => "Reset",
        (Language::Japanese, "重設") => "リセット",
        (Language::SimplifiedChinese, "每頁都看過並從末頁切換到下一部作品後，整部作品及附帶檔案都會移到回收桶。要啟用此設定嗎？") => "看过每一页并从末页切换到下一部作品后，整部作品及附带文件都会移到回收站。要启用此设置吗？",
        (Language::English, "每頁都看過並從末頁切換到下一部作品後，整部作品及附帶檔案都會移到回收桶。要啟用此設定嗎？") => "After you view every page and go from the last page to the next work, the entire work and any accompanying files will move to the Trash. Enable this setting?",
        (Language::Japanese, "每頁都看過並從末頁切換到下一部作品後，整部作品及附帶檔案都會移到回收桶。要啟用此設定嗎？") => "全ページを閲覧し、最終ページから次の作品に移動すると、付属ファイルを含む作品全体がゴミ箱に移動します。有効にしますか？",
        (Language::SimplifiedChinese, "要恢復預設閱讀設定並清除此作品的手動配對嗎？") => "要恢复默认阅读设置并清除此作品的手动配对吗？",
        (Language::English, "要恢復預設閱讀設定並清除此作品的手動配對嗎？") => "Restore the default reading settings and clear manual page grouping for this work?",
        (Language::Japanese, "要恢復預設閱讀設定並清除此作品的手動配對嗎？") => "この作品の読書設定を既定値に戻し、手動で指定したページの組み合わせを消去しますか？",
        (Language::SimplifiedChinese, "頁面總覽") => "页面总览",
        (Language::English, "頁面總覽") => "Page overview",
        (Language::Japanese, "頁面總覽") => "ページ一覧",
        (Language::SimplifiedChinese, "方向鍵選頁　Space 預覽　Enter 跳轉　Tab / Esc 返回") => {
            "方向键选页　Space 预览　Enter 跳转　Tab / Esc 返回"
        }
        (Language::English, "方向鍵選頁　Space 預覽　Enter 跳轉　Tab / Esc 返回") => {
            "Arrows select    Space previews    Enter jumps    Tab / Esc returns"
        }
        (Language::Japanese, "方向鍵選頁　Space 預覽　Enter 跳轉　Tab / Esc 返回") => {
            "矢印で選択　Space でプレビュー　Enter で移動　Tab / Esc で戻る"
        }
        (Language::SimplifiedChinese, "從此頁重新配對") => "从此页重新配对",
        (Language::English, "從此頁重新配對") => "Group from this page",
        (Language::Japanese, "從此頁重新配對") => "このページから見開きを組み直す",
        (Language::SimplifiedChinese, "重設雙頁配對") => "重置双页配对",
        (Language::English, "重設雙頁配對") => "Reset page grouping",
        (Language::Japanese, "重設雙頁配對") => "見開きをリセット",
        (Language::SimplifiedChinese, "重設此作品閱讀設定") => "重置本作品阅读设置",
        (Language::English, "重設此作品閱讀設定") => {
            "Reset reading settings for this book"
        }
        (Language::Japanese, "重設此作品閱讀設定") => "この作品の閲覧設定をリセット",
        (Language::SimplifiedChinese, "自動裁白邊") => "自动裁白边",
        (Language::English, "自動裁白邊") => "Trim white margins",
        (Language::Japanese, "自動裁白邊") => "白い余白を自動で切り取る",
        (Language::SimplifiedChinese, "檔案") => "文件",
        (Language::English, "檔案") => "File",
        (Language::Japanese, "檔案") => "ファイル",
        (Language::SimplifiedChinese, "檢視") => "视图",
        (Language::English, "檢視") => "View",
        (Language::Japanese, "檢視") => "表示",
        (Language::SimplifiedChinese, "自動播放") => "自动播放",
        (Language::English, "自動播放") => "Slideshow",
        (Language::Japanese, "自動播放") => "自動再生",
        (Language::SimplifiedChinese, "排序") => "排序",
        (Language::English, "排序") => "Sort",
        (Language::Japanese, "排序") => "並べ替え",
        (Language::SimplifiedChinese, "語言") => "语言",
        (Language::English, "語言") => "Language",
        (Language::Japanese, "語言") => "言語",
        (Language::SimplifiedChinese, "說明") => "帮助",
        (Language::English, "說明") => "Help",
        (Language::Japanese, "說明") => "ヘルプ",
        (Language::SimplifiedChinese, "關於 RY MangaReader") => "关于 RY MangaReader",
        (Language::English, "關於 RY MangaReader") => "About RY MangaReader",
        (Language::Japanese, "關於 RY MangaReader") => "RY MangaReader について",
        (Language::SimplifiedChinese, "開啟檔案…  (Ctrl+O)") => "打开文件…  (Ctrl+O)",
        (Language::English, "開啟檔案…  (Ctrl+O)") => "Open File…  (Ctrl+O)",
        (Language::Japanese, "開啟檔案…  (Ctrl+O)") => "ファイルを開く…  (Ctrl+O)",
        (Language::SimplifiedChinese, "刪除縮圖暫存檔") => "删除缩略图缓存",
        (Language::English, "刪除縮圖暫存檔") => "Clear Thumbnail Cache",
        (Language::Japanese, "刪除縮圖暫存檔") => "サムネイルキャッシュを削除",
        (Language::SimplifiedChinese, "已清除縮圖暫存檔") => "已清除缩略图缓存",
        (Language::English, "已清除縮圖暫存檔") => "Thumbnail cache cleared",
        (Language::Japanese, "已清除縮圖暫存檔") => "サムネイルキャッシュを削除しました",
        (Language::SimplifiedChinese, "清除縮圖暫存檔失敗") => "清除缩略图缓存失败",
        (Language::English, "清除縮圖暫存檔失敗") => "Failed to clear thumbnail cache",
        (Language::Japanese, "清除縮圖暫存檔失敗") => {
            "サムネイルキャッシュを削除できませんでした"
        }
        (Language::SimplifiedChinese, "開啟資料夾…") => "打开文件夹…",
        (Language::English, "開啟資料夾…") => "Open Folder…",
        (Language::Japanese, "開啟資料夾…") => "フォルダーを開く…",
        (Language::SimplifiedChinese, "重新整理  (F5)") => "刷新  (F5)",
        (Language::English, "重新整理  (F5)") => "Refresh  (F5)",
        (Language::Japanese, "重新整理  (F5)") => "更新  (F5)",
        (Language::SimplifiedChinese, "清除閱覽紀錄與上次位置") => {
            "清除阅读记录和上次位置"
        }
        (Language::English, "清除閱覽紀錄與上次位置") => {
            "Clear Reading History and Last Location"
        }
        (Language::Japanese, "清除閱覽紀錄與上次位置") => "閲覧履歴と前回の場所を消去",
        (Language::SimplifiedChinese, "關閉並回到縮圖  (Esc)") => "关闭并返回缩略图  (Esc)",
        (Language::English, "關閉並回到縮圖  (Esc)") => {
            "Close and Return to Thumbnails  (Esc)"
        }
        (Language::Japanese, "關閉並回到縮圖  (Esc)") => "閉じてサムネイルに戻る  (Esc)",
        (Language::SimplifiedChinese, "離開") => "退出",
        (Language::English, "離開") => "Exit",
        (Language::Japanese, "離開") => "終了",
        (Language::SimplifiedChinese, "播放") => "播放",
        (Language::English, "播放") => "Play",
        (Language::Japanese, "播放") => "再生",
        (Language::SimplifiedChinese, "逆向播放") => "反向播放",
        (Language::English, "逆向播放") => "Play in Reverse",
        (Language::Japanese, "逆向播放") => "逆方向に再生",
        (Language::SimplifiedChinese, "停止") => "停止",
        (Language::English, "停止") => "Stop",
        (Language::Japanese, "停止") => "停止",
        (Language::SimplifiedChinese, "播放設定…") => "播放设置…",
        (Language::English, "播放設定…") => "Slideshow Settings…",
        (Language::Japanese, "播放設定…") => "再生設定…",
        (Language::SimplifiedChinese, "顯示側邊欄") => "显示侧边栏",
        (Language::English, "顯示側邊欄") => "Show Sidebar",
        (Language::Japanese, "顯示側邊欄") => "サイドバーを表示",
        (Language::SimplifiedChinese, "雙頁並排  (S)") => "双页并排  (S)",
        (Language::English, "雙頁並排  (S)") => "Two-page Spread  (S)",
        (Language::Japanese, "雙頁並排  (S)") => "見開き表示  (S)",
        (Language::SimplifiedChinese, "封面單獨顯示  (C)") => "封面单独显示  (C)",
        (Language::English, "封面單獨顯示  (C)") => "Show Cover Alone  (C)",
        (Language::Japanese, "封面單獨顯示  (C)") => "表紙を単独表示  (C)",
        (Language::SimplifiedChinese, "雙頁由右至左排列  (R)") => "双页从右向左排列  (R)",
        (Language::English, "雙頁由右至左排列  (R)") => "Right-to-left Spread  (R)",
        (Language::Japanese, "雙頁由右至左排列  (R)") => "見開きを右から左に配置  (R)",
        (Language::SimplifiedChinese, "滑鼠翻頁按鍵") => "鼠标翻页按键",
        (Language::English, "滑鼠翻頁按鍵") => "Mouse page buttons",
        (Language::Japanese, "滑鼠翻頁按鍵") => "マウスのページ送り",
        (Language::SimplifiedChinese, "顯示檔案資訊  (I)") => "显示文件信息  (I)",
        (Language::English, "顯示檔案資訊  (I)") => "Show file info  (I)",
        (Language::Japanese, "顯示檔案資訊  (I)") => "ファイル情報を表示  (I)",
        (Language::SimplifiedChinese, "修改時間") => "修改时间",
        (Language::English, "修改時間") => "Modified",
        (Language::Japanese, "修改時間") => "更新日時",
        (Language::SimplifiedChinese, "縮放") => "缩放",
        (Language::English, "縮放") => "Zoom",
        (Language::Japanese, "縮放") => "倍率",
        (Language::SimplifiedChinese, "僅預覽第一張") => "仅预览第一张",
        (Language::English, "僅預覽第一張") => "First frame only",
        (Language::Japanese, "僅預覽第一張") => "先頭フレームのみ",
        (Language::SimplifiedChinese, "讀完換作品時") => "读完切换作品时",
        (Language::English, "讀完換作品時") => "After finishing a work",
        (Language::Japanese, "讀完換作品時") => "読了後の動作",
        (Language::SimplifiedChinese, "無動作") => "无操作",
        (Language::English, "無動作") => "Do nothing",
        (Language::Japanese, "無動作") => "何もしない",
        (Language::SimplifiedChinese, "標記已讀") => "标记已读",
        (Language::English, "標記已讀") => "Mark as read",
        (Language::Japanese, "標記已讀") => "既読にする",
        (Language::SimplifiedChinese, "移到回收桶") => "移到回收站",
        (Language::English, "移到回收桶") => "Move to Trash",
        (Language::Japanese, "移到回收桶") => "ゴミ箱に移動",
        (Language::SimplifiedChinese, "已讀") => "已读",
        (Language::English, "已讀") => "Read",
        (Language::Japanese, "已讀") => "既読",
        (Language::SimplifiedChinese, "取消已讀") => "取消已读",
        (Language::English, "取消已讀") => "Mark as unread",
        (Language::Japanese, "取消已讀") => "未読に戻す",
        (Language::SimplifiedChinese, "已移到回收桶") => "已移到回收站",
        (Language::English, "已移到回收桶") => "Moved to Trash",
        (Language::Japanese, "已移到回收桶") => "ゴミ箱に移動しました",
        (Language::SimplifiedChinese, "無法移到回收桶") => "无法移到回收站",
        (Language::English, "無法移到回收桶") => "Could not move to Trash",
        (Language::Japanese, "無法移到回收桶") => "ゴミ箱に移動できませんでした",
        (Language::SimplifiedChinese, "左鍵上一頁、右鍵下一頁") => {
            "左键上一页、右键下一页"
        }
        (Language::English, "左鍵上一頁、右鍵下一頁") => {
            "Left: back, right: next"
        }
        (Language::Japanese, "左鍵上一頁、右鍵下一頁") => {
            "左：前へ　右：次へ"
        }
        (Language::SimplifiedChinese, "左鍵下一頁、右鍵上一頁") => {
            "左键下一页、右键上一页"
        }
        (Language::English, "左鍵下一頁、右鍵上一頁") => {
            "Left: next, right: back"
        }
        (Language::Japanese, "左鍵下一頁、右鍵上一頁") => {
            "左：次へ　右：前へ"
        }
        (Language::SimplifiedChinese, "全螢幕  (F11)") => "全屏  (F11)",
        (Language::English, "全螢幕  (F11)") => "Fullscreen  (F11)",
        (Language::Japanese, "全螢幕  (F11)") => "全画面表示  (F11)",
        (Language::SimplifiedChinese, "符合視窗  (1)") => "适合窗口  (1)",
        (Language::English, "符合視窗  (1)") => "Fit to Window  (1)",
        (Language::Japanese, "符合視窗  (1)") => "ウィンドウに合わせる  (1)",
        (Language::SimplifiedChinese, "符合寬度  (2)") => "适合宽度  (2)",
        (Language::English, "符合寬度  (2)") => "Fit Width  (2)",
        (Language::Japanese, "符合寬度  (2)") => "幅に合わせる  (2)",
        (Language::SimplifiedChinese, "原始大小  (3)") => "原始大小  (3)",
        (Language::English, "原始大小  (3)") => "Original Size  (3)",
        (Language::Japanese, "原始大小  (3)") => "原寸大  (3)",
        (Language::SimplifiedChinese, "固定縮放比例") => "固定缩放比例",
        (Language::English, "固定縮放比例") => "Fixed Zoom",
        (Language::Japanese, "固定縮放比例") => "倍率を固定",
        (Language::SimplifiedChinese, "100%（重設倍率）") => "100%（重置倍率）",
        (Language::English, "100%（重設倍率）") => "100% (Reset Zoom)",
        (Language::Japanese, "100%（重設倍率）") => "100%（倍率をリセット）",
        (Language::SimplifiedChinese, "依檔名") => "按文件名",
        (Language::English, "依檔名") => "By Name",
        (Language::Japanese, "依檔名") => "名前順",
        (Language::SimplifiedChinese, "依類型") => "按类型",
        (Language::English, "依類型") => "By Type",
        (Language::Japanese, "依類型") => "種類順",
        (Language::SimplifiedChinese, "依修改日期") => "按修改日期",
        (Language::English, "依修改日期") => "By Modified Date",
        (Language::Japanese, "依修改日期") => "更新日時順",
        (Language::SimplifiedChinese, "依檔案大小") => "按文件大小",
        (Language::English, "依檔案大小") => "By File Size",
        (Language::Japanese, "依檔案大小") => "ファイルサイズ順",
        (Language::SimplifiedChinese, "遞增") => "升序",
        (Language::English, "遞增") => "Ascending",
        (Language::Japanese, "遞增") => "昇順",
        (Language::SimplifiedChinese, "遞減") => "降序",
        (Language::English, "遞減") => "Descending",
        (Language::Japanese, "遞減") => "降順",
        (Language::SimplifiedChinese, "自動播放設定") => "自动播放设置",
        (Language::English, "自動播放設定") => "Slideshow Settings",
        (Language::Japanese, "自動播放設定") => "自動再生設定",
        (Language::SimplifiedChinese, "每張圖片切換間隔（秒）") => {
            "每张图片切换间隔（秒）"
        }
        (Language::English, "每張圖片切換間隔（秒）") => "Interval per image (seconds)",
        (Language::Japanese, "每張圖片切換間隔（秒）") => "画像の切り替え間隔（秒）",
        (Language::SimplifiedChinese, "套用") => "应用",
        (Language::English, "套用") => "Apply",
        (Language::Japanese, "套用") => "適用",
        (Language::SimplifiedChinese, "取消") => "取消",
        (Language::English, "取消") => "Cancel",
        (Language::Japanese, "取消") => "キャンセル",
        (Language::SimplifiedChinese, "樹狀資料夾") => "文件夹树",
        (Language::English, "樹狀資料夾") => "Folder Tree",
        (Language::Japanese, "樹狀資料夾") => "フォルダーツリー",
        (Language::SimplifiedChinese, "載入中…") => "正在加载…",
        (Language::English, "載入中…") => "Loading…",
        (Language::Japanese, "載入中…") => "読み込み中…",
        (Language::SimplifiedChinese, "無法預覽圖片") => "无法预览图片",
        (Language::English, "無法預覽圖片") => "Could not preview the image",
        (Language::Japanese, "無法預覽圖片") => "画像をプレビューできません",
        (Language::SimplifiedChinese, "縮圖大小") => "缩略图大小",
        (Language::English, "縮圖大小") => "Thumbnail Size",
        (Language::SimplifiedChinese, "縮圖模式") => "缩略图模式",
        (Language::English, "縮圖模式") => "Thumbnail Mode",
        (Language::Japanese, "縮圖模式") => "サムネイル表示",
        (Language::SimplifiedChinese, "一般模式") => "普通模式",
        (Language::English, "一般模式") => "Standard",
        (Language::Japanese, "一般模式") => "標準",
        (Language::SimplifiedChinese, "緊密模式") => "紧凑模式",
        (Language::English, "緊密模式") => "Compact",
        (Language::Japanese, "緊密模式") => "コンパクト",
        (Language::SimplifiedChinese, "閱讀模式") => "阅读模式",
        (Language::English, "閱讀模式") => "Reading Mode",
        (Language::Japanese, "閱讀模式") => "閲覧モード",
        (Language::SimplifiedChinese, "逐頁閱讀") => "逐页阅读",
        (Language::English, "逐頁閱讀") => "Paged",
        (Language::Japanese, "逐頁閱讀") => "ページ送り",
        (Language::SimplifiedChinese, "直向連續捲動") => "纵向连续滚动",
        (Language::English, "直向連續捲動") => "Continuous Vertical Scroll",
        (Language::Japanese, "直向連續捲動") => "縦スクロール",
        (Language::SimplifiedChinese, "跳到頁面…") => "跳到页面…",
        (Language::English, "跳到頁面…") => "Go to Page…",
        (Language::Japanese, "跳到頁面…") => "ページへ移動…",
        (Language::SimplifiedChinese, "跳到頁面") => "跳到页面",
        (Language::English, "跳到頁面") => "Go to Page",
        (Language::Japanese, "跳到頁面") => "ページへ移動",
        (Language::SimplifiedChinese, "頁碼") => "页码",
        (Language::English, "頁碼") => "Page",
        (Language::Japanese, "頁碼") => "ページ番号",
        (Language::SimplifiedChinese, "跳轉") => "跳转",
        (Language::English, "跳轉") => "Go",
        (Language::Japanese, "跳轉") => "移動",
        (Language::SimplifiedChinese, "請輸入正整數") => "请输入正整数",
        (Language::English, "請輸入正整數") => "Enter a positive whole number.",
        (Language::Japanese, "請輸入正整數") => "正の整数を入力してください。",
        (Language::SimplifiedChinese, "將跳到最後一頁（第 {page} 頁）") => {
            "将跳到最后一页（第 {page} 页）"
        }
        (Language::English, "將跳到最後一頁（第 {page} 頁）") => {
            "Will go to the last page (page {page})."
        }
        (Language::Japanese, "將跳到最後一頁（第 {page} 頁）") => {
            "最後のページ（{page} ページ）へ移動します。"
        }
        (Language::SimplifiedChinese, "左鍵點畫面上半區回上一頁，下半區到下一頁") => {
            "左键点画面上半区回上一页，下半区到下一页"
        }
        (Language::English, "左鍵點畫面上半區回上一頁，下半區到下一頁") => {
            "Left-click the upper half for the previous page or the lower half for the next page."
        }
        (Language::Japanese, "左鍵點畫面上半區回上一頁，下半區到下一頁") => {
            "上半分を左クリックすると前のページ、下半分を左クリックすると次のページへ移動します。"
        }
        (Language::SimplifiedChinese, "頁面目錄") => "页面目录",
        (Language::English, "頁面目錄") => "Pages",
        (Language::Japanese, "頁面目錄") => "ページ一覧",
        (Language::SimplifiedChinese, "縮圖") => "缩略图",
        (Language::English, "縮圖") => "Thumbnails",
        (Language::Japanese, "縮圖") => "サムネイル",
        (Language::SimplifiedChinese, "清單") => "列表",
        (Language::English, "清單") => "List",
        (Language::Japanese, "清單") => "リスト",
        (Language::SimplifiedChinese, "縮圖工作執行緒") => "缩略图工作线程",
        (Language::English, "縮圖工作執行緒") => "Thumbnail Workers",
        (Language::Japanese, "縮圖工作執行緒") => "サムネイルのスレッド数",
        (Language::SimplifiedChinese, "Gamma（1.00 為原始值）") => "Gamma（1.00 为原始值）",
        (Language::English, "Gamma（1.00 為原始值）") => "Gamma (1.00 = neutral)",
        (Language::Japanese, "Gamma（1.00 為原始值）") => "ガンマ（1.00 で補正なし）",
        (Language::TraditionalChinese, "停用去網") => "關閉",
        (Language::SimplifiedChinese, "停用去網") => "关闭",
        (Language::English, "停用去網") => "Off",
        (Language::Japanese, "停用去網") => "オフ",
        (Language::SimplifiedChinese, "固定強度") => "固定强度",
        (Language::English, "固定強度") => "Fixed strength",
        (Language::Japanese, "固定強度") => "固定強度",
        (Language::SimplifiedChinese, "自適應") => "自适应",
        (Language::English, "自適應") => "Adaptive",
        (Language::Japanese, "自適應") => "自動調整",
        (Language::SimplifiedChinese, "抑制漫畫摩爾紋") => "抑制漫画摩尔纹",
        (Language::English, "抑制漫畫摩爾紋") => "Reduce manga moiré",
        (Language::Japanese, "抑制漫畫摩爾紋") => "漫画のモアレを軽減",
        (Language::SimplifiedChinese, "預讀頁數") => "预读页数",
        (Language::English, "預讀頁數") => "Pages to preload",
        (Language::Japanese, "預讀頁數") => "先読みページ数",
        (Language::SimplifiedChinese, "縮放演算法") => "缩放算法",
        (Language::English, "縮放演算法") => "Resampling",
        (Language::Japanese, "縮放演算法") => "拡縮フィルター",
        (Language::SimplifiedChinese, "雙線性（快速）") => "双线性（快速）",
        (Language::English, "雙線性（快速）") => "Bilinear (Fast)",
        (Language::Japanese, "雙線性（快速）") => "バイリニア（高速）",
        (Language::SimplifiedChinese, "雙三次（Bicubic）") => "双三次（Bicubic）",
        (Language::English, "雙三次（Bicubic）") => "Bicubic",
        (Language::Japanese, "雙三次（Bicubic）") => "バイキュービック",
        (Language::SimplifiedChinese, "旋轉頁面") => "旋转页面",
        (Language::English, "旋轉頁面") => "Rotate Pages",
        (Language::Japanese, "旋轉頁面") => "ページを回転",
        (Language::SimplifiedChinese, "向左旋轉 90°") => "向左旋转 90°",
        (Language::English, "向左旋轉 90°") => "Rotate Left 90°",
        (Language::Japanese, "向左旋轉 90°") => "左へ 90° 回転",
        (Language::SimplifiedChinese, "向右旋轉 90°") => "向右旋转 90°",
        (Language::English, "向右旋轉 90°") => "Rotate Right 90°",
        (Language::Japanese, "向右旋轉 90°") => "右へ 90° 回転",
        (Language::SimplifiedChinese, "重設旋轉") => "重置旋转",
        (Language::English, "重設旋轉") => "Reset Rotation",
        (Language::Japanese, "重設旋轉") => "回転をリセット",
        (Language::SimplifiedChinese, "自動亮度") => "自动亮度",
        (Language::English, "自動亮度") => "Auto Brightness",
        (Language::Japanese, "自動亮度") => "明るさを自動調整",
        (Language::SimplifiedChinese, "自動對比") => "自动对比度",
        (Language::English, "自動對比") => "Auto Contrast",
        (Language::Japanese, "自動對比") => "コントラストを自動調整",
        (Language::SimplifiedChinese, "自動（全速）") => "自动（全速）",
        (Language::English, "自動（全速）") => "Auto (Full Speed)",
        (Language::Japanese, "自動（全速）") => "自動（全速）",
        (Language::SimplifiedChinese, "自訂執行緒數") => "自定义线程数",
        (Language::English, "自訂執行緒數") => "Custom workers",
        (Language::Japanese, "自訂執行緒數") => "スレッド数を指定",
        (Language::Japanese, "縮圖大小") => "サムネイルサイズ",
        (Language::SimplifiedChinese, "這個資料夾裡沒有支援的圖片或壓縮檔") => {
            "此文件夹中没有受支持的图片或压缩文件"
        }
        (Language::English, "這個資料夾裡沒有支援的圖片或壓縮檔") => {
            "No supported images or archives in this folder"
        }
        (Language::Japanese, "這個資料夾裡沒有支援的圖片或壓縮檔") => {
            "このフォルダーに対応する画像や圧縮ファイルはありません"
        }
        (Language::SimplifiedChinese, "搜尋檔案…") => "搜索文件…",
        (Language::English, "搜尋檔案…") => "Search files…",
        (Language::Japanese, "搜尋檔案…") => "ファイルを検索…",
        (Language::SimplifiedChinese, "壓縮檔內容（點選跳到該頁）") => {
            "压缩文件内容（点击跳到该页）"
        }
        (Language::English, "壓縮檔內容（點選跳到該頁）") => {
            "Archive contents (select to jump to page)"
        }
        (Language::Japanese, "壓縮檔內容（點選跳到該頁）") => {
            "圧縮ファイルの内容（クリックしてページへ移動）"
        }
        (Language::SimplifiedChinese, "上一個檔案 / 資料夾") => "上一个文件 / 文件夹",
        (Language::English, "上一個檔案 / 資料夾") => "Previous file / folder",
        (Language::Japanese, "上一個檔案 / 資料夾") => "前のファイル / フォルダー",
        (Language::SimplifiedChinese, "下一個檔案 / 資料夾") => "下一个文件 / 文件夹",
        (Language::English, "下一個檔案 / 資料夾") => "Next file / folder",
        (Language::Japanese, "下一個檔案 / 資料夾") => "次のファイル / フォルダー",
        (Language::SimplifiedChinese, "上一個資料夾") => "上一个文件夹",
        (Language::English, "上一個資料夾") => "Previous folder",
        (Language::Japanese, "上一個資料夾") => "前のフォルダー",
        (Language::SimplifiedChinese, "下一個資料夾") => "下一个文件夹",
        (Language::English, "下一個資料夾") => "Next folder",
        (Language::Japanese, "下一個資料夾") => "次のフォルダー",
        (Language::SimplifiedChinese, "已經是最後一個，沒有下一個資料夾了") => {
            "已经是最后一个，没有下一个文件夹了"
        }
        (Language::English, "已經是最後一個，沒有下一個資料夾了") => {
            "This is the last folder; there is no next folder"
        }
        (Language::Japanese, "已經是最後一個，沒有下一個資料夾了") => {
            "最後のフォルダーです。次のフォルダーはありません"
        }
        (Language::SimplifiedChinese, "已經是第一個，沒有上一個資料夾了") => {
            "已经是第一个，没有上一个文件夹了"
        }
        (Language::English, "已經是第一個，沒有上一個資料夾了") => {
            "This is the first folder; there is no previous folder"
        }
        (Language::Japanese, "已經是第一個，沒有上一個資料夾了") => {
            "最初のフォルダーです。前のフォルダーはありません"
        }
        (Language::SimplifiedChinese, "已略過無法讀取的壓縮檔項目") => {
            "已跳过无法读取的压缩文件项目"
        }
        (Language::English, "已略過無法讀取的壓縮檔項目") => {
            "Skipped unreadable archive entries"
        }
        (Language::Japanese, "已略過無法讀取的壓縮檔項目") => {
            "読み取れない圧縮ファイル内の項目をスキップしました"
        }
        (Language::SimplifiedChinese, "名稱") => "名称",
        (Language::English, "名稱") => "Name",
        (Language::Japanese, "名稱") => "名前",
        (Language::SimplifiedChinese, "類型") => "类型",
        (Language::English, "類型") => "Type",
        (Language::Japanese, "類型") => "種類",
        (Language::SimplifiedChinese, "日期") => "日期",
        (Language::English, "日期") => "Date",
        (Language::Japanese, "日期") => "日付",
        (Language::SimplifiedChinese, "資料夾") => "文件夹",
        (Language::English, "資料夾") => "Folder",
        (Language::Japanese, "資料夾") => "フォルダー",
        (Language::SimplifiedChinese, "壓縮檔") => "压缩文件",
        (Language::English, "壓縮檔") => "Archive",
        (Language::Japanese, "壓縮檔") => "圧縮ファイル",
        (Language::SimplifiedChinese, "關閉，回到縮圖") => "关闭，返回缩略图",
        (Language::English, "關閉，回到縮圖") => "Close and return to thumbnails",
        (Language::Japanese, "關閉，回到縮圖") => "閉じてサムネイルに戻る",
        (Language::SimplifiedChinese, "沒有可顯示的畫格") => "没有可显示的帧",
        (Language::English, "沒有可顯示的畫格") => "No displayable frames",
        (Language::Japanese, "沒有可顯示的畫格") => "表示可能なフレームがありません",
        (Language::SimplifiedChinese, "尚未開啟任何檔案") => "尚未打开任何文件",
        (Language::English, "尚未開啟任何檔案") => "No file is open",
        (Language::Japanese, "尚未開啟任何檔案") => "ファイルが開かれていません",
        (Language::SimplifiedChinese, "背景解碼執行緒已停止") => "后台解码线程已停止",
        (Language::English, "背景解碼執行緒已停止") => "Background decoder has stopped",
        (Language::Japanese, "背景解碼執行緒已停止") => {
            "バックグラウンドデコーダーが停止しました"
        }
        (Language::SimplifiedChinese, "已經是最後一個，沒有下一個檔案 / 資料夾了") => {
            "已经是最后一个，没有下一个文件/文件夹"
        }
        (Language::English, "已經是最後一個，沒有下一個檔案 / 資料夾了") => {
            "This is the last item; there is no next file or folder"
        }
        (Language::Japanese, "已經是最後一個，沒有下一個檔案 / 資料夾了") => {
            "最後の項目です。次のファイルまたはフォルダーはありません"
        }
        (Language::SimplifiedChinese, "已經是第一個，沒有上一個檔案 / 資料夾了") => {
            "已经是第一个，没有上一个文件/文件夹"
        }
        (Language::English, "已經是第一個，沒有上一個檔案 / 資料夾了") => {
            "This is the first item; there is no previous file or folder"
        }
        (Language::Japanese, "已經是第一個，沒有上一個檔案 / 資料夾了") => {
            "最初の項目です。前のファイルまたはフォルダーはありません"
        }
        (Language::SimplifiedChinese, "遞增 ▲") => "升序 ▲",
        (Language::English, "遞增 ▲") => "Ascending ▲",
        (Language::Japanese, "遞增 ▲") => "昇順 ▲",
        (Language::SimplifiedChinese, "遞減 ▼") => "降序 ▼",
        (Language::English, "遞減 ▼") => "Descending ▼",
        (Language::Japanese, "遞減 ▼") => "降順 ▼",
        (Language::SimplifiedChinese, "個項目") => "个项目",
        (Language::English, "個項目") => "items",
        (Language::Japanese, "個項目") => "項目",
        (Language::SimplifiedChinese, "檔案太大，已略過") => "文件过大，已跳过",
        (Language::English, "檔案太大，已略過") => "File is too large and was skipped",
        (Language::Japanese, "檔案太大，已略過") => {
            "ファイルが大きすぎるためスキップしました"
        }
        (Language::SimplifiedChinese, "已取消") => "已取消",
        (Language::English, "已取消") => "Cancelled",
        (Language::Japanese, "已取消") => "キャンセルしました",
        (Language::SimplifiedChinese, "壓縮檔解壓縮總量超過安全上限，已停止") => {
            "压缩文件解压总量超过安全上限，已停止"
        }
        (Language::English, "壓縮檔解壓縮總量超過安全上限，已停止") => {
            "Archive extraction exceeded the safety limit and was stopped"
        }
        (Language::Japanese, "壓縮檔解壓縮總量超過安全上限，已停止") => {
            "圧縮ファイルの展開量が上限を超えたため停止しました"
        }
        (Language::SimplifiedChinese, "壓縮檔的單一項目超過安全上限，已停止") => {
            "压缩文件中的单个项目超过安全上限，已停止"
        }
        (Language::English, "壓縮檔的單一項目超過安全上限，已停止") => {
            "A single archive entry exceeded the safety limit and was stopped"
        }
        (Language::Japanese, "壓縮檔的單一項目超過安全上限，已停止") => {
            "圧縮ファイル内の項目が上限を超えたため停止しました"
        }
        (Language::SimplifiedChinese, "壓縮檔內的圖片數量太多，已停止") => {
            "压缩文件中的图片数量过多，已停止"
        }
        (Language::English, "壓縮檔內的圖片數量太多，已停止") => {
            "Archive contains too many images and was stopped"
        }
        (Language::Japanese, "壓縮檔內的圖片數量太多，已停止") => {
            "圧縮ファイル内の画像が多すぎるため停止しました"
        }
        (Language::SimplifiedChinese, "壓縮檔解壓縮後太大，已停止") => {
            "压缩文件解压后过大，已停止"
        }
        (Language::English, "壓縮檔解壓縮後太大，已停止") => {
            "Extracted archive data is too large and was stopped"
        }
        (Language::Japanese, "壓縮檔解壓縮後太大，已停止") => {
            "展開後の圧縮ファイルが大きすぎるため停止しました"
        }
        (Language::SimplifiedChinese, "壓縮檔項目數超過安全上限，已停止") => {
            "压缩文件项目数超过安全上限，已停止"
        }
        (Language::English, "壓縮檔項目數超過安全上限，已停止") => {
            "Archive has too many entries and was stopped"
        }
        (Language::Japanese, "壓縮檔項目數超過安全上限，已停止") => {
            "圧縮ファイルの項目数が上限を超えたため停止しました"
        }
        (Language::SimplifiedChinese, "壓縮檔圖片數量超過安全上限，已停止") => {
            "压缩文件图片数量超过安全上限，已停止"
        }
        (Language::English, "壓縮檔圖片數量超過安全上限，已停止") => {
            "Archive image count exceeded the safety limit and was stopped"
        }
        (Language::Japanese, "壓縮檔圖片數量超過安全上限，已停止") => {
            "圧縮ファイル内の画像数が上限を超えたため停止しました"
        }
        (Language::SimplifiedChinese, "圖片檔案損毀，解碼時發生錯誤") => {
            "图片文件损坏，解码时发生错误"
        }
        (Language::English, "圖片檔案損毀，解碼時發生錯誤") => {
            "Image is damaged; a decoding error occurred"
        }
        (Language::Japanese, "圖片檔案損毀，解碼時發生錯誤") => {
            "画像が破損しているため、デコード中にエラーが発生しました"
        }
        (Language::SimplifiedChinese, "這個資料夾裡沒有支援的圖片") => {
            "此文件夹中没有受支持的图片"
        }
        (Language::English, "這個資料夾裡沒有支援的圖片") => {
            "No supported images in this folder"
        }
        (Language::Japanese, "這個資料夾裡沒有支援的圖片") => {
            "このフォルダーに対応する画像はありません"
        }
        (Language::SimplifiedChinese, "這個壓縮檔裡沒有支援的圖片") => {
            "此压缩文件中没有受支持的图片"
        }
        (Language::English, "這個壓縮檔裡沒有支援的圖片") => {
            "No supported images in this archive"
        }
        (Language::Japanese, "這個壓縮檔裡沒有支援的圖片") => {
            "この圧縮ファイルに対応する画像はありません"
        }
        (Language::SimplifiedChinese, "目前不支援這種壓縮格式，請先轉成 ZIP / CBZ") => {
            "暂不支持此压缩格式，请先转换为 ZIP / CBZ"
        }
        (Language::English, "目前不支援這種壓縮格式，請先轉成 ZIP / CBZ") => {
            "This archive format is not supported. Convert it to ZIP / CBZ first"
        }
        (Language::Japanese, "目前不支援這種壓縮格式，請先轉成 ZIP / CBZ") => {
            "この圧縮形式には対応していません。ZIP / CBZ に変換してください"
        }
        (Language::SimplifiedChinese, "不支援的檔案格式") => "不支持的文件格式",
        (Language::English, "不支援的檔案格式") => "Unsupported file format",
        (Language::Japanese, "不支援的檔案格式") => "未対応のファイル形式です",
        (Language::SimplifiedChinese, "這個檔案解壓縮後太大，已略過") => {
            "此文件解压后过大，已跳过"
        }
        (Language::English, "這個檔案解壓縮後太大，已略過") => {
            "File is too large after extraction and was skipped"
        }
        (Language::Japanese, "這個檔案解壓縮後太大，已略過") => {
            "展開後のファイルが大きすぎるためスキップしました"
        }
        (Language::SimplifiedChinese, "內部錯誤：暫存資料夾不存在") => {
            "内部错误：临时文件夹不存在"
        }
        (Language::English, "內部錯誤：暫存資料夾不存在") => {
            "Internal error: temporary folder is missing"
        }
        (Language::Japanese, "內部錯誤：暫存資料夾不存在") => {
            "内部エラー：一時フォルダーがありません"
        }
        (Language::SimplifiedChinese, "已清除閱覽紀錄與上次位置") => {
            "已清除阅读记录和上次位置"
        }
        (Language::English, "已清除閱覽紀錄與上次位置") => {
            "Reading history and last location cleared"
        }
        (Language::Japanese, "已清除閱覽紀錄與上次位置") => {
            "閲覧履歴と前回の場所を消去しました"
        }
        (Language::SimplifiedChinese, "解壓縮時發生內部錯誤（檔案可能已損毀）") => {
            "解压时发生内部错误（文件可能已损坏）"
        }
        (Language::English, "解壓縮時發生內部錯誤（檔案可能已損毀）") => {
            "Internal error during extraction (the file may be damaged)"
        }
        (Language::Japanese, "解壓縮時發生內部錯誤（檔案可能已損毀）") => {
            "展開中に内部エラーが発生しました（ファイルが破損している可能性があります）"
        }
        (Language::SimplifiedChinese, "解壓縮程序意外中止") => "解压程序意外中止",
        (Language::English, "解壓縮程序意外中止") => {
            "The extraction process stopped unexpectedly"
        }
        (Language::Japanese, "解壓縮程序意外中止") => "展開処理が予期せず停止しました",
        (Language::SimplifiedChinese, "暫停") => "暂停",
        (Language::English, "暫停") => "Pause",
        (Language::Japanese, "暫停") => "一時停止",
        (Language::SimplifiedChinese, "繼續") => "继续",
        (Language::English, "繼續") => "Resume",
        (Language::Japanese, "繼續") => "再開",
        (Language::SimplifiedChinese, "音量") => "音量",
        (Language::English, "音量") => "Volume",
        (Language::Japanese, "音量") => "音量",
        (Language::SimplifiedChinese, "切換局部放大鏡（中鍵）") => {
            "切换局部放大镜（中键）"
        }
        (Language::English, "切換局部放大鏡（中鍵）") => {
            "Toggle magnifier (middle mouse button)"
        }
        (Language::Japanese, "切換局部放大鏡（中鍵）") => {
            "部分拡大鏡を切り替え（マウス中ボタン）"
        }
        (Language::SimplifiedChinese, "請輸入 0.05 到 3600 秒的數字") => {
            "请输入 0.05 到 3600 秒之间的数字"
        }
        (Language::English, "請輸入 0.05 到 3600 秒的數字") => {
            "Enter a number from 0.05 to 3600 seconds"
        }
        (Language::Japanese, "請輸入 0.05 到 3600 秒的數字") => {
            "0.05～3600 秒の数値を入力してください"
        }
        (Language::SimplifiedChinese, "使用者資料夾") => "用户文件夹",
        (Language::English, "使用者資料夾") => "User Folder",
        (Language::Japanese, "使用者資料夾") => "ユーザーフォルダー",
        (Language::SimplifiedChinese, "桌面") => "桌面",
        (Language::English, "桌面") => "Desktop",
        (Language::Japanese, "桌面") => "デスクトップ",
        (Language::SimplifiedChinese, "下載") => "下载",
        (Language::English, "下載") => "Downloads",
        (Language::Japanese, "下載") => "ダウンロード",
        (Language::SimplifiedChinese, "文件") => "文档",
        (Language::English, "文件") => "Documents",
        (Language::Japanese, "文件") => "ドキュメント",
        (Language::SimplifiedChinese, "圖片") => "图片",
        (Language::English, "圖片") => "Pictures",
        (Language::Japanese, "圖片") => "画像",
        (Language::SimplifiedChinese, "影片") => "视频",
        (Language::English, "影片") => "Videos",
        (Language::Japanese, "影片") => "ビデオ",
        (Language::SimplifiedChinese, "音樂") => "音乐",
        (Language::English, "音樂") => "Music",
        (Language::Japanese, "音樂") => "ミュージック",
        (Language::SimplifiedChinese, "漫畫 / 圖片") => "漫画 / 图片",
        (Language::English, "漫畫 / 圖片") => "Manga / Images",
        (Language::Japanese, "漫畫 / 圖片") => "漫画 / 画像",
        (Language::SimplifiedChinese, "漫畫 / 圖片 / 影片") => "漫画 / 图片 / 视频",
        (Language::English, "漫畫 / 圖片 / 影片") => "Manga / Images / Videos",
        (Language::Japanese, "漫畫 / 圖片 / 影片") => "漫画 / 画像 / 動画",
        (Language::SimplifiedChinese, "上一部影片") => "上一部视频",
        (Language::English, "上一部影片") => "Previous video",
        (Language::Japanese, "上一部影片") => "前の動画",
        (Language::SimplifiedChinese, "下一部影片") => "下一部视频",
        (Language::English, "下一部影片") => "Next video",
        (Language::Japanese, "下一部影片") => "次の動画",
        (Language::SimplifiedChinese, "已經是最後一部影片") => "已经是最后一部视频",
        (Language::English, "已經是最後一部影片") => "This is the last video",
        (Language::Japanese, "已經是最後一部影片") => "最後の動画です",
        (Language::SimplifiedChinese, "已經是第一部影片") => "已经是第一部视频",
        (Language::English, "已經是第一部影片") => "This is the first video",
        (Language::Japanese, "已經是第一部影片") => "最初の動画です",
        (Language::SimplifiedChinese, "無法開啟影片") => "无法打开视频",
        (Language::English, "無法開啟影片") => "Could not open video",
        (Language::Japanese, "無法開啟影片") => "動画を開けませんでした",
        (Language::SimplifiedChinese, "上一頁") => "上一页",
        (Language::English, "上一頁") => "Previous page",
        (Language::Japanese, "上一頁") => "前のページ",
        (Language::SimplifiedChinese, "下一頁") => "下一页",
        (Language::English, "下一頁") => "Next page",
        (Language::Japanese, "下一頁") => "次のページ",
        (Language::SimplifiedChinese, "單頁") => "单页",
        (Language::English, "單頁") => "Single",
        (Language::Japanese, "單頁") => "単頁",
        (Language::SimplifiedChinese, "雙頁") => "双页",
        (Language::English, "雙頁") => "Spread",
        (Language::Japanese, "雙頁") => "見開き",
        (Language::SimplifiedChinese, "右翻") => "右翻",
        (Language::English, "右翻") => "RTL",
        (Language::Japanese, "右翻") => "右綴じ",
        (Language::SimplifiedChinese, "左翻") => "左翻",
        (Language::English, "左翻") => "LTR",
        (Language::Japanese, "左翻") => "左綴じ",
        (Language::SimplifiedChinese, "視窗") => "窗口",
        (Language::English, "視窗") => "Fit",
        (Language::Japanese, "視窗") => "全体",
        (Language::SimplifiedChinese, "寬度") => "宽度",
        (Language::English, "寬度") => "Width",
        (Language::Japanese, "寬度") => "幅",
        (Language::SimplifiedChinese, "原寸") => "原寸",
        (Language::English, "原寸") => "1:1",
        (Language::Japanese, "原寸") => "原寸",
        (Language::SimplifiedChinese, "連續") => "连续",
        (Language::English, "連續") => "Scroll",
        (Language::Japanese, "連續") => "縦連",
        (Language::SimplifiedChinese, "側邊欄") => "侧边栏",
        (Language::English, "側邊欄") => "Sidebar",
        (Language::Japanese, "側邊欄") => "サイドバー",
        (Language::SimplifiedChinese, "緊密") => "紧凑",
        (Language::English, "緊密") => "Compact",
        (Language::Japanese, "緊密") => "密",
        (Language::SimplifiedChinese, "一般") => "普通",
        (Language::English, "一般") => "Standard",
        (Language::Japanese, "一般") => "標準",
        (Language::SimplifiedChinese, "點擊切換單頁 / 雙頁") => "点击切换单页 / 双页",
        (Language::English, "點擊切換單頁 / 雙頁") => "Toggle single / two-page spread (S)",
        (Language::Japanese, "點擊切換單頁 / 雙頁") => "単頁 / 見開きを切替 (S)",
        (Language::SimplifiedChinese, "點擊切換雙頁方向") => "点击切换双页排列方向",
        (Language::English, "點擊切換雙頁方向") => "Toggle spread direction (R)",
        (Language::Japanese, "點擊切換雙頁方向") => "見開き方向を切替 (R)",
        (Language::SimplifiedChinese, "點擊切換縮放模式") => "点击切换缩放模式",
        (Language::English, "點擊切換縮放模式") => "Cycle fit mode (1 / 2 / 3)",
        (Language::Japanese, "點擊切換縮放模式") => "表示倍率を切替 (1 / 2 / 3)",
        (Language::SimplifiedChinese, "點擊切換逐頁 / 連續捲動") => {
            "点击切换逐页 / 连续滚动"
        }
        (Language::English, "點擊切換逐頁 / 連續捲動") => {
            "Toggle paged / continuous scroll"
        }
        (Language::Japanese, "點擊切換逐頁 / 連續捲動") => {
            "ページ送り / 縦スクロールを切替"
        }
        (Language::SimplifiedChinese, "點擊切換縮圖模式") => "点击切换缩略图模式",
        (Language::English, "點擊切換縮圖模式") => "Toggle standard / compact thumbnails",
        (Language::Japanese, "點擊切換縮圖模式") => "サムネイル表示密度を切替",
        (Language::SimplifiedChinese, "點擊顯示 / 隱藏側邊欄") => "点击显示 / 隐藏侧边栏",
        (Language::English, "點擊顯示 / 隱藏側邊欄") => "Show / hide sidebar",
        (Language::Japanese, "點擊顯示 / 隱藏側邊欄") => "サイドバーの表示を切替",
        (Language::SimplifiedChinese, "關閉") => "关闭",
        (Language::English, "關閉") => "Close",
        (Language::Japanese, "關閉") => "閉じる",
        (Language::SimplifiedChinese, "影片已開啟，但音訊裝置初始化失敗") => {
            "视频已打开，但音频设备初始化失败"
        }
        (Language::English, "影片已開啟，但音訊裝置初始化失敗") => {
            "Video opened, but audio device initialization failed"
        }
        (Language::Japanese, "影片已開啟，但音訊裝置初始化失敗") => {
            "動画を開きましたが、オーディオデバイスを初期化できません"
        }
        _ => traditional,
    }
}

/// Translate application-generated status and error strings at the UI boundary.
/// File paths and decoder/library details are retained verbatim.
fn localize_message(language: Language, message: &str) -> String {
    const EXACT: &[&str] = &[
        "檔案太大，已略過",
        "已取消",
        "壓縮檔解壓縮總量超過安全上限，已停止",
        "壓縮檔的單一項目超過安全上限，已停止",
        "壓縮檔內的圖片數量太多，已停止",
        "壓縮檔解壓縮後太大，已停止",
        "壓縮檔項目數超過安全上限，已停止",
        "壓縮檔圖片數量超過安全上限，已停止",
        "圖片檔案損毀，解碼時發生錯誤",
        "這個資料夾裡沒有支援的圖片",
        "這個壓縮檔裡沒有支援的圖片",
        "目前不支援這種壓縮格式，請先轉成 ZIP / CBZ",
        "不支援的檔案格式",
        "這個檔案解壓縮後太大，已略過",
        "內部錯誤：暫存資料夾不存在",
        "已經是最後一個，沒有下一個檔案 / 資料夾了",
        "已經是第一個，沒有上一個檔案 / 資料夾了",
        "已經是最後一個，沒有下一個資料夾了",
        "已經是第一個，沒有上一個資料夾了",
        "沒有可顯示的畫格",
        "尚未開啟任何檔案",
        "背景解碼執行緒已停止",
        "解壓縮時發生內部錯誤（檔案可能已損毀）",
        "解壓縮程序意外中止",
        "已清除閱覽紀錄與上次位置",
        "請輸入 0.05 到 3600 秒的數字",
        "無法開啟影片",
        "影片已開啟，但音訊裝置初始化失敗",
        "已經是最後一部影片",
        "已經是第一部影片",
    ];
    for key in EXACT {
        if message == *key {
            return tr(language, key).to_string();
        }
    }
    for prefix in ["無法開啟影片：", "影片已開啟，但音訊裝置初始化失敗："] {
        if let Some(detail) = message.strip_prefix(prefix) {
            return format!("{}: {detail}", tr(language, prefix.trim_end_matches('：')));
        }
    }
    if let Some(dimensions) = message.strip_prefix("圖片尺寸過大（") {
        if let Some(dimensions) = dimensions.strip_suffix("），已略過") {
            return match language {
                Language::TraditionalChinese => format!("圖片尺寸過大（{dimensions}），已略過"),
                Language::SimplifiedChinese => format!("图片尺寸过大（{dimensions}），已跳过"),
                Language::English => {
                    format!("Image dimensions are too large ({dimensions}); skipped")
                }
                Language::Japanese => {
                    format!("画像サイズが大きすぎます（{dimensions}）。スキップしました")
                }
            };
        }
    }
    if let Some(rest) = message.strip_prefix("第 ") {
        if let Some((number, detail)) = rest.split_once(" 頁讀取失敗：") {
            let detail = localize_message(language, detail);
            return match language {
                Language::TraditionalChinese => format!("第 {number} 頁讀取失敗：{detail}"),
                Language::SimplifiedChinese => format!("第 {number} 页读取失败：{detail}"),
                Language::English => format!("Failed to load page {number}: {detail}"),
                Language::Japanese => {
                    format!("{number} ページ目の読み込みに失敗しました：{detail}")
                }
            };
        }
    }
    for (prefix, translated) in [
        (
            "無法建立暫存資料夾：",
            [
                "无法创建临时文件夹：",
                "Cannot create temporary folder: ",
                "一時フォルダーを作成できません：",
            ],
        ),
        (
            "寫入暫存檔失敗：",
            [
                "写入临时文件失败：",
                "Failed to write temporary file: ",
                "一時ファイルの書き込みに失敗しました：",
            ],
        ),
        (
            "無法讀取 7z：",
            ["无法读取 7z：", "Cannot read 7z: ", "7z を読み込めません："],
        ),
        (
            "解壓縮 7z 失敗：",
            [
                "解压 7z 失败：",
                "Failed to extract 7z: ",
                "7z の展開に失敗しました：",
            ],
        ),
        (
            "無法讀取 RAR：",
            [
                "无法读取 RAR：",
                "Cannot read RAR: ",
                "RAR を読み込めません：",
            ],
        ),
        (
            "讀取 RAR 失敗：",
            [
                "读取 RAR 失败：",
                "Failed to read RAR: ",
                "RAR の読み込みに失敗しました：",
            ],
        ),
        (
            "解壓縮 RAR 失敗：",
            [
                "解压 RAR 失败：",
                "Failed to extract RAR: ",
                "RAR の展開に失敗しました：",
            ],
        ),
        (
            "無法開啟檔案：",
            [
                "无法打开文件：",
                "Cannot open file: ",
                "ファイルを開けません：",
            ],
        ),
        (
            "無法讀取 ZIP：",
            [
                "无法读取 ZIP：",
                "Cannot read ZIP: ",
                "ZIP を読み込めません：",
            ],
        ),
        (
            "圖片尺寸過大（",
            [
                "图片尺寸过大（",
                "Image dimensions are too large (",
                "画像サイズが大きすぎます（",
            ],
        ),
    ] {
        if let Some(detail) = message.strip_prefix(prefix) {
            let localized_prefix = match language {
                Language::TraditionalChinese => prefix,
                Language::SimplifiedChinese => translated[0],
                Language::English => translated[1],
                Language::Japanese => translated[2],
            };
            return format!("{localized_prefix}{detail}");
        }
    }
    message.to_string()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ThumbnailMode {
    #[default]
    Standard,
    Compact,
}

#[derive(Default)]
struct State {
    last_dir: Option<String>,
    pos: HashMap<String, usize>,
    book_preferences: HashMap<PathBuf, reading_preferences::BookPreferences>,
    aspect_cache: aspect_cache::AspectCache,
    trim_margins: bool,
    continuous_positions: HashMap<String, continuous_reader::Bookmark>,
    continuous_reading: bool,
    continuous_toc: continuous_toc::TocMode,
    finish_action: FinishAction,
    read_works: HashMap<PathBuf, u64>,
    spread: Option<bool>,
    rtl: Option<bool>,
    mouse_left_button_next: bool,
    cover_alone: Option<bool>,
    fit: Option<Fit>,
    sort_key: Option<SortKey>,
    sort_asc: Option<bool>,
    show_sidebar: Option<bool>,
    show_file_info: Option<bool>,
    image: reading_preferences::ImageSettings,
    prefetch_pages: Option<usize>,
    thumbnail_mode: ThumbnailMode,
    thumbnail_workers: Option<usize>,
    tree_height: Option<f32>,
    tree_expanded: HashSet<String>,
    language: Language,
    /// 影片音量（0.0～1.0）；換影片或重開程式後沿用
    video_volume: Option<f32>,
}

fn state_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)?
        .join("Library")
        .join("Application Support");
    #[cfg(not(target_os = "macos"))]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("RY_MangaReader").join("state.txt"))
}

fn write_state_atomically(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "settings path has no parent",
        )
    })?;
    std::fs::create_dir_all(parent)?;

    // Keep the temporary file beside the target so persist() cannot cross filesystems.
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let write_result = temporary
        .write_all(contents)
        .and_then(|()| temporary.as_file_mut().flush())
        .and_then(|()| temporary.as_file().sync_all());
    if let Err(error) = write_result {
        if let Err(cleanup_error) = temporary.close() {
            eprintln!(
                "[settings] failed to remove temporary settings file after write failure: {cleanup_error}"
            );
        }
        return Err(error);
    }

    let persisted = match temporary.persist(path) {
        Ok(file) => file,
        Err(error) => {
            let persist_error = error.error;
            if let Err(cleanup_error) = error.file.close() {
                eprintln!(
                    "[settings] failed to remove temporary settings file after replacement failure: {cleanup_error}"
                );
            }
            return Err(persist_error);
        }
    };
    drop(persisted);

    // Persist the directory entry update on Unix after the atomic rename.
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;

    Ok(())
}

impl State {
    fn prefetch_pages(&self) -> usize {
        self.prefetch_pages.unwrap_or(5)
    }

    fn shows_file_info(&self) -> bool {
        self.show_file_info.unwrap_or(true)
    }

    fn clear_book_progress(&mut self, path: &str) {
        self.pos.remove(path);
        self.continuous_positions.remove(path);
    }

    fn clear_reading_history(&mut self) {
        self.pos.clear();
        self.continuous_positions.clear();
        self.read_works.clear();
        self.book_preferences.clear();
        self.aspect_cache = Default::default();
        self.last_dir = None;
        self.tree_expanded.clear();
        self.save();
    }

    fn load() -> State {
        let Some(path) = state_path() else {
            return Self::default();
        };
        // 設定檔正常只有幾 KB；超過 4 MiB 視為損毀，直接忽略，避免被塞爆記憶體
        if std::fs::metadata(&path)
            .map(|m| m.len() > Self::MAX_STATE_BYTES as u64)
            .unwrap_or(false)
        {
            return Self::default();
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::from_text(&text)
    }

    fn from_text(text: &str) -> Self {
        let mut st = Self::default();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('\t') {
                match k {
                    "dir" => st.last_dir = Some(v.to_string()),
                    "page_aspects" => st.aspect_cache.parse_line(v),
                    "trim_margins" => st.trim_margins = v == "true",
                    "book_preferences" if st.book_preferences.len() < 20_000 => {
                        if let Some((path, settings)) =
                            reading_preferences::BookPreferences::decode(v)
                        {
                            st.book_preferences.insert(path, settings);
                        }
                    }
                    "continuous_reading" => st.continuous_reading = v == "true",
                    "continuous_toc" => st.continuous_toc = continuous_toc::TocMode::parse(v),
                    "continuous_position" => {
                        if st.continuous_positions.len() + st.pos.len() < 20_000 {
                            if let Some((path, bookmark)) = continuous_reader::Bookmark::parse(v) {
                                st.continuous_positions.insert(path.to_owned(), bookmark);
                            }
                        }
                    }
                    "finish_action" => st.finish_action = FinishAction::parse(v),
                    "read_work" => {
                        if let Some((path, stamp)) = decode_mark(v) {
                            st.read_works.insert(path, stamp);
                        }
                    }
                    "spread" => st.spread = v.parse().ok(),
                    "show_file_info" => st.show_file_info = v.parse().ok(),
                    "prefetch_pages" => {
                        st.prefetch_pages = v.parse().ok().filter(|n| PREFETCH_OPTIONS.contains(n))
                    }
                    "resampling" => st.image.resampling = Resampling::parse(v),
                    "auto_brightness" => {
                        st.image.auto_tone.brightness = v.parse().unwrap_or_default()
                    }
                    "reduce_moire" => {
                        st.image.reduce_moire = halftone::Mode::parse(v).unwrap_or_default()
                    }
                    "gamma" => st.image.auto_tone.gamma = Gamma::parse(v),
                    "auto_contrast" => st.image.auto_tone.contrast = v.parse().unwrap_or_default(),
                    "rtl" => st.rtl = v.parse().ok(),
                    "mouse_left_button_next" => {
                        st.mouse_left_button_next = v.parse().unwrap_or_default()
                    }
                    "cover_alone" => st.cover_alone = v.parse().ok(),
                    "fit" => st.fit = Fit::parse(v),
                    "sort_key" => {
                        st.sort_key = match v {
                            "name" => Some(SortKey::Name),
                            "type" => Some(SortKey::Type),
                            "modified" => Some(SortKey::Modified),
                            "size" => Some(SortKey::Size),
                            _ => None,
                        }
                    }
                    "sort_asc" => st.sort_asc = v.parse().ok(),
                    "show_sidebar" => st.show_sidebar = v.parse().ok(),
                    "thumbnail_mode" => {
                        st.thumbnail_mode = match v {
                            "compact" => ThumbnailMode::Compact,
                            _ => ThumbnailMode::Standard,
                        };
                    }
                    "thumbnail_workers" => st.thumbnail_workers = v.parse().ok().filter(|&n| n > 0),
                    "tree_height" => {
                        st.tree_height = v.parse::<f32>().ok().filter(|n| n.is_finite())
                    }
                    "tree_open" => {
                        if st.tree_expanded.len() < 100_000 {
                            st.tree_expanded.insert(v.to_string());
                        }
                    }
                    "language" => st.language = Language::from_code(v),
                    "video_volume" => {
                        st.video_volume = v
                            .parse::<f32>()
                            .ok()
                            .filter(|n| n.is_finite())
                            .map(|n| n.clamp(0.0, 1.0))
                    }
                    _ => {
                        if let Ok(n) = k.parse::<usize>() {
                            if st.continuous_positions.len() + st.pos.len() < 20_000 {
                                st.pos.insert(v.to_string(), n);
                            }
                        }
                    }
                }
            }
        }
        st
    }

    fn thumbnail_worker_count(&self, capacity: usize) -> usize {
        self.thumbnail_workers
            .unwrap_or(capacity)
            .clamp(1, capacity)
    }

    fn save(&self) {
        let Some(path) = state_path() else { return };
        if let Err(error) = write_state_atomically(&path, self.to_text().as_bytes()) {
            eprintln!("[settings] failed to save {}: {error}", path.display());
        }
    }

    const MAX_STATE_BYTES: usize = 4 << 20;

    fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("finish_action\t{}\n", self.finish_action.as_str()));
        out.push_str(&format!("trim_margins\t{}\n", self.trim_margins));
        for (path, settings) in &self.book_preferences {
            if let Some(line) = settings.encode(path) {
                out.push_str(&line);
            }
        }
        for (path, &stamp) in &self.read_works {
            if let Some(value) = encode_mark(path, stamp) {
                out.push_str(&format!("read_work\t{value}\n"));
            }
        }
        if let Some(d) = &self.last_dir {
            out.push_str(&format!("dir\t{d}\n"));
        }
        if let Some(v) = self.spread {
            out.push_str(&format!("spread\t{v}\n"));
        }
        if let Some(v) = self.show_file_info {
            out.push_str(&format!("show_file_info\t{v}\n"));
        }
        out.push_str(&format!(
            "reduce_moire\t{}\n",
            self.image.reduce_moire.setting()
        ));
        out.push_str(&format!("prefetch_pages\t{}\n", self.prefetch_pages()));
        out.push_str(&format!(
            "resampling\t{}\nauto_brightness\t{}\nauto_contrast\t{}\ngamma\t{}\n",
            self.image.resampling.as_str(),
            self.image.auto_tone.brightness,
            self.image.auto_tone.contrast,
            self.image.auto_tone.gamma.label()
        ));
        if let Some(v) = self.rtl {
            out.push_str(&format!("rtl\t{v}\n"));
        }
        out.push_str(&format!(
            "mouse_left_button_next\t{}\n",
            self.mouse_left_button_next
        ));
        if let Some(v) = self.cover_alone {
            out.push_str(&format!("cover_alone\t{v}\n"));
        }
        if let Some(v) = self.fit {
            let value = v.setting();
            out.push_str(&format!("fit\t{value}\n"));
        }
        if let Some(v) = self.sort_key {
            let value = match v {
                SortKey::Name => "name",
                SortKey::Type => "type",
                SortKey::Modified => "modified",
                SortKey::Size => "size",
            };
            out.push_str(&format!("sort_key\t{value}\n"));
        }
        if let Some(v) = self.sort_asc {
            out.push_str(&format!("sort_asc\t{v}\n"));
        }
        if let Some(v) = self.show_sidebar {
            out.push_str(&format!("show_sidebar\t{v}\n"));
        }
        let thumbnail_mode = match self.thumbnail_mode {
            ThumbnailMode::Standard => "standard",
            ThumbnailMode::Compact => "compact",
        };
        out.push_str(&format!("thumbnail_mode\t{thumbnail_mode}\n"));
        if let Some(v) = self.thumbnail_workers {
            out.push_str(&format!("thumbnail_workers\t{v}\n"));
        }
        if let Some(v) = self.tree_height.filter(|n| n.is_finite()) {
            out.push_str(&format!("tree_height\t{v}\n"));
        }
        let mut expanded: Vec<&String> = self.tree_expanded.iter().collect();
        expanded.sort_unstable();
        for path in expanded {
            out.push_str(&format!("tree_open\t{path}\n"));
        }
        out.push_str(&format!("language\t{}\n", self.language.code()));
        if let Some(v) = self.video_volume.filter(|n| n.is_finite()) {
            out.push_str(&format!("video_volume\t{}\n", v.clamp(0.0, 1.0)));
        }
        for (path, page) in &self.pos {
            out.push_str(&format!("{page}\t{path}\n"));
        }
        out.push_str(&format!(
            "continuous_reading\t{}\ncontinuous_toc\t{}\n",
            self.continuous_reading,
            self.continuous_toc.as_str(),
        ));
        for (path, bookmark) in &self.continuous_positions {
            out.push_str(&format!(
                "continuous_position\t{}\t{}\t{}\t{path}\n",
                bookmark.active, bookmark.top.0, bookmark.top.1,
            ));
        }
        self.aspect_cache.write_to(&mut out, Self::MAX_STATE_BYTES);
        out
    }
}

// ───────────────────────── 應用程式 ─────────────────────────

const FIXED_ZOOM_PRESETS: [u16; 10] = [50, 75, 90, 100, 110, 120, 125, 150, 175, 200];

#[derive(Clone, Copy, PartialEq)]
enum Fit {
    Window,
    Width,
    Original,
    Fixed(u16),
}

impl Fit {
    fn label(self, lang: Language) -> String {
        match self {
            Fit::Window => tr(lang, "視窗").to_owned(),
            Fit::Width => tr(lang, "寬度").to_owned(),
            Fit::Original => tr(lang, "原寸").to_owned(),
            Fit::Fixed(p) => format!("{p}%"),
        }
    }
    fn page_size(self, texture_size: egui::Vec2, original_size: Option<egui::Vec2>) -> egui::Vec2 {
        match self {
            Self::Fixed(_) => original_size.unwrap_or(texture_size),
            _ => texture_size,
        }
    }

    fn scale(self, viewport: egui::Vec2, content: egui::Vec2) -> f32 {
        match self {
            Self::Window => (viewport.x / content.x).min(viewport.y / content.y),
            Self::Width => viewport.x / content.x,
            Self::Original => 1.0,
            Self::Fixed(percent) => f32::from(percent) / 100.0,
        }
    }

    fn step_fixed(self, displayed_scale: f32, zoom_in: bool) -> Self {
        let percent = match self {
            Self::Fixed(percent) => f32::from(percent),
            _ => displayed_scale * 100.0,
        };
        let next = if zoom_in {
            FIXED_ZOOM_PRESETS
                .iter()
                .find(|&&preset| f32::from(preset) > percent)
        } else {
            FIXED_ZOOM_PRESETS
                .iter()
                .rev()
                .find(|&&preset| f32::from(preset) < percent)
        };
        next.map_or(self, |&preset| Self::Fixed(preset))
    }
}

fn reader_zoom_wheel(input: &egui::InputState, panel: egui::Rect, page_jump_open: bool) -> f32 {
    if page_jump_open
        || !input
            .pointer
            .hover_pos()
            .is_some_and(|pos| panel.contains(pos))
    {
        return 0.0;
    }
    input
        .events
        .iter()
        .filter_map(|event| match event {
            egui::Event::MouseWheel {
                delta, modifiers, ..
            } if modifiers.ctrl && !modifiers.shift => Some(delta.y),
            _ => None,
        })
        .sum()
}

#[cfg(test)]
mod zoom_tests {
    use super::*;

    #[test]
    fn prefetch_window_defaults_to_five_and_round_trips_only_menu_values() {
        for text in [
            "",
            "prefetch_pages\t0",
            "prefetch_pages\t9999999",
            "prefetch_pages\t-1",
        ] {
            assert_eq!(State::from_text(text).prefetch_pages(), 5);
        }
        for n in PREFETCH_OPTIONS {
            let state = State::from_text(&format!("prefetch_pages\t{n}"));
            assert_eq!(State::from_text(&state.to_text()).prefetch_pages(), n);
        }
    }

    #[test]
    fn image_display_preferences_survive_saving_and_loading() {
        let defaults = State::from_text("fit\twidth\n");
        assert_eq!(defaults.image.resampling, Resampling::Linear);
        assert_eq!(defaults.image.auto_tone, AutoTone::default());
        assert_eq!(defaults.image.reduce_moire, halftone::Mode::Off);
        let settings =
            State::from_text("resampling\tlanczos3\nreduce_moire\ttrue\nauto_brightness\ttrue\nauto_contrast\ttrue\n");
        let reloaded = State::from_text(&settings.to_text());
        assert_eq!(reloaded.image.resampling, Resampling::Lanczos3);
        assert_eq!(reloaded.image.reduce_moire, halftone::Mode::Fixed);
        for mode in [
            halftone::Mode::Off,
            halftone::Mode::Fixed,
            halftone::Mode::Adaptive,
        ] {
            let mut state = State::default();
            state.image.reduce_moire = mode;
            assert_eq!(State::from_text(&state.to_text()).image.reduce_moire, mode);
        }
        assert!(reloaded.image.auto_tone.brightness && reloaded.image.auto_tone.contrast);
        assert_eq!(
            State::from_text("resampling\tunknown\n").image.resampling,
            Resampling::Linear
        );
    }

    #[test]
    fn continuous_bookmark_keeps_the_page_and_intra_page_position() {
        let text = "continuous_reading\ttrue\ncontinuous_toc\tlist\n56\t/books/sample.cbz\ncontinuous_position\t56\t56\t0.42\t/books/sample.cbz\n";
        let saved = State::from_text(text).to_text();
        for line in text.lines() {
            assert!(saved.lines().any(|written| written == line), "{line}");
        }
    }

    #[test]
    fn restarting_a_tracked_work_clears_both_bookmark_formats() {
        let path = "/books/sample.cbz";
        let other_path = "/books/other.cbz";
        let mut state = State::from_text(
            "56\t/books/sample.cbz\ncontinuous_position\t56\t56\t0.42\t/books/sample.cbz\ncontinuous_position\t3\t3\t0.5\t/books/other.cbz\n",
        );
        assert_eq!(state.pos.get(path), Some(&56));
        assert_eq!(state.continuous_positions[path].active, 56);

        state.clear_book_progress(path);

        assert!(!state.pos.contains_key(path));
        assert!(!state.continuous_positions.contains_key(path));
        assert_eq!(state.continuous_positions[other_path].active, 3);
    }

    #[test]
    fn fixed_zoom_round_trips_through_settings() {
        let state = State::from_text("fit\tfixed:120\n");
        assert!(state.fit == Some(Fit::Fixed(120)));
        assert!(state.to_text().lines().any(|line| line == "fit\tfixed:120"));
        assert!(State::from_text("fit\tfixed:999\n").fit.is_none());
        assert!(State::from_text("fit\twidth\n").fit == Some(Fit::Width));
    }

    #[test]
    fn fixed_scale_ignores_viewport_and_page_group_dimensions() {
        let fit = Fit::Fixed(120);
        for (viewport, content) in [
            (egui::vec2(800.0, 600.0), egui::vec2(500.0, 700.0)),
            (egui::vec2(800.0, 600.0), egui::vec2(1000.0, 900.0)),
            (egui::vec2(1024.0, 768.0), egui::vec2(1700.0, 900.0)),
        ] {
            assert_eq!(fit.scale(viewport, content), 1.2);
        }
    }

    #[test]
    fn fixed_zoom_uses_original_dimensions_for_a_downscaled_texture() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4200, 20))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let page = decode_page(png.get_ref()).unwrap();
        let [width, height] = page.frames[0].0.size;
        assert_eq!(width, MAX_TEXTURE_SIDE as usize);
        let texture_size = egui::vec2(width as f32, height as f32);
        assert_eq!(
            Fit::Fixed(120).page_size(texture_size, page.original_size),
            egui::vec2(4200.0, 20.0),
        );
        assert_eq!(
            Fit::Original.page_size(texture_size, page.original_size),
            texture_size
        );
    }

    #[test]
    fn wheel_steps_to_the_next_preset_in_either_direction() {
        assert!(Fit::Fixed(120).step_fixed(1.2, true) == Fit::Fixed(125));
        assert!(Fit::Fixed(120).step_fixed(1.2, false) == Fit::Fixed(110));
        assert!(Fit::Window.step_fixed(0.83, true) == Fit::Fixed(90));
        assert!(Fit::Width.step_fixed(0.83, false) == Fit::Fixed(75));
        assert!(Fit::Fixed(200).step_fixed(2.0, true) == Fit::Fixed(200));
        assert!(Fit::Fixed(50).step_fixed(0.5, false) == Fit::Fixed(50));
    }

    #[test]
    fn only_control_wheel_over_the_reader_changes_zoom() {
        let ctx = egui::Context::default();
        let panel = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 100.0));
        for (pointer, modifiers, page_jump_open, expected) in [
            (egui::pos2(20.0, 20.0), egui::Modifiers::CTRL, false, 1.0),
            (egui::pos2(20.0, 20.0), egui::Modifiers::NONE, false, 0.0),
            (egui::pos2(2.0, 2.0), egui::Modifiers::CTRL, false, 0.0),
            (egui::pos2(20.0, 20.0), egui::Modifiers::CTRL, true, 0.0),
        ] {
            let events = vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, 1.0),
                    modifiers,
                },
            ];
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(
                        ctx.input(|input| reader_zoom_wheel(input, panel, page_jump_open)),
                        expected
                    );
                },
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Nav {
    Previous,
    Next,
}

fn mouse_page_nav(left_clicked: bool, right_clicked: bool, left_button_next: bool) -> Option<Nav> {
    let left_button = match (left_clicked, right_clicked) {
        (_, true) => false,
        (true, false) => true,
        (false, false) => return None,
    };
    Some(if left_button == left_button_next {
        Nav::Next
    } else {
        Nav::Previous
    })
}

fn paged_reader_clicks(response: &egui::Response, left_button_next: bool) -> (Option<Nav>, bool) {
    // A menu can overlap the canvas. Only handle clicks owned by the canvas widget.
    let nav = mouse_page_nav(
        response.clicked_by(egui::PointerButton::Primary),
        response.clicked_by(egui::PointerButton::Secondary),
        left_button_next,
    );
    (nav, response.clicked_by(egui::PointerButton::Middle))
}

#[cfg(test)]
mod mouse_page_tests {
    use super::*;

    #[test]
    fn foreground_clicks_neither_turn_pages_nor_toggle_the_magnifier() {
        use egui::PointerButton::{Middle, Primary, Secondary};
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut reader = (None, false);
            let mut menu_clicked = false;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::Area::new("menu".into())
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(20.0, 40.0))
                    .show(ctx, |ui| {
                        let item = ui.add_sized([120.0, 30.0], egui::Button::new("Settings"));
                        menu_clicked = [Primary, Secondary, Middle]
                            .into_iter()
                            .any(|b| item.clicked_by(b));
                    });
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (_, response) =
                        ui.allocate_exact_size(ui.available_size(), egui::Sense::click());
                    reader = paged_reader_clicks(&response, false);
                });
            });
            (menu_clicked, reader)
        };
        let click = |pos, button| {
            let event = |pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![event(true)]);
            frame(vec![event(false)])
        };
        frame(vec![]);
        for (button, expected) in [
            (Primary, (Some(Nav::Previous), false)),
            (Secondary, (Some(Nav::Next), false)),
            (Middle, (None, true)),
        ] {
            assert_eq!(click(egui::pos2(60.0, 55.0), button), (true, (None, false)));
            assert_eq!(click(egui::pos2(320.0, 200.0), button), (false, expected));
        }
    }

    #[test]
    fn mouse_mapping_defaults_and_restores_independently_of_spread_order() {
        let old_state = State::from_text("rtl\ttrue\n");
        assert!(!old_state.mouse_left_button_next);
        assert_eq!(
            mouse_page_nav(true, false, old_state.mouse_left_button_next),
            Some(Nav::Previous)
        );
        assert_eq!(
            mouse_page_nav(false, true, old_state.mouse_left_button_next),
            Some(Nav::Next)
        );
        assert_eq!(
            mouse_page_nav(false, false, old_state.mouse_left_button_next),
            None
        );

        let reversed = State::from_text("rtl\ttrue\nmouse_left_button_next\ttrue\n");
        let restored = State::from_text(&reversed.to_text());
        assert_eq!(restored.rtl, Some(true));
        assert_eq!(
            mouse_page_nav(true, false, restored.mouse_left_button_next),
            Some(Nav::Next)
        );
        assert_eq!(
            mouse_page_nav(false, true, restored.mouse_left_button_next),
            Some(Nav::Previous)
        );
    }
}

/// 切換到相鄰來源時指定開啟頁面。
#[derive(Clone, Copy)]
enum NavStart {
    First,
}

enum UiAction {
    /// 開啟檔案（圖片 / 壓縮檔）
    Open(PathBuf),
    /// 切到某個資料夾的縮圖瀏覽
    Browse(PathBuf),
    /// 關閉目前開啟的檔案，回到縮圖
    CloseBook,
    /// 跳到目前檔案的第 N 頁（從 0 起算）
    GotoPage(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Playback {
    Stopped,
    Forward,
    Reverse,
    PausedForward,
    PausedReverse,
}

#[derive(Clone, PartialEq, Eq)]
struct PlaybackKey {
    book: Option<PathBuf>,
    pages: Vec<usize>,
    reverse: bool,
    spread: bool,
}

struct Loading {
    // ZIP used to skip unreadable siblings synchronously. Resume only the
    // original navigation request, with completion actions disarmed.
    remaining: Option<(bool, std::vec::IntoIter<PathBuf>)>,
    rx: Receiver<LoadMsg>,
    path: PathBuf,
    count: usize,
    cancel: Arc<AtomicBool>,
    finished: bool,
    source: Option<WorkSnapshot>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        // 關閉這本書、或改開別的檔案時，通知背景的解壓縮工作中止
        if !self.finished
            && self
                .path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        {
            pdf_debug!("PDF_LOAD_CANCELLED file={}", pdf_file_name(&self.path));
        }
        self.cancel.store(true, SeqCst);
    }
}

struct PendingFinish {
    action: FinishAction,
    source: WorkSnapshot,
    destination: PathBuf,
}

struct App {
    // 閱讀
    book: Option<Book>,
    book_path: Option<PathBuf>,
    media_file_info: FileInfo,
    reading_round: ReadingRound,
    pending_finish: Option<PendingFinish>,
    recycle_result: Option<Receiver<(PathBuf, Result<(), String>)>>,
    /// Folder media order includes both images and videos; videos split image spreads.
    folder_media: Vec<FileEntry>,
    folder_media_pos: Option<usize>,
    page: usize,
    spread_layout: reader_layout::SpreadLayout,
    spread_starts: std::collections::BTreeSet<usize>,
    page_jump: Option<page_jump::PageJump>,
    jump_history: jump_history::JumpHistory,
    page_overview: Option<page_overview::PageOverview>,
    page_scrub: page_scrub::PageScrub,
    reader_hud: file_info::ReaderHud,
    continuous: continuous_reader::ContinuousReader,
    cache: HashMap<usize, Slot>,
    recent_pages: recent_pages::RecentPages,
    resampler: Resampler,
    rotation: Rotation,
    spread: bool,
    rtl: bool,
    cover_alone: bool,
    fit: Fit,
    continuous_reading: bool,
    trim_margins: bool,
    image: reading_preferences::ImageSettings,
    fullscreen: bool,
    #[cfg(windows)]
    windowed: Option<windows_fullscreen::Windowed>,
    /// 作業系統上一次回報的全螢幕狀態（macOS 綠色按鈕也能切換全螢幕）
    os_fullscreen: Option<bool>,
    status: String,
    state: State,
    saved_page: usize,
    last_title: String,
    paged_scroll_position: Option<(usize, Rotation)>,
    loading: Option<Loading>,
    pdf_cache: Arc<PdfParseCache>,
    pdf_loader: PdfLoader,
    // 瀏覽（資料夾樹 / 檔案清單 / 縮圖）
    show_sidebar: bool,
    browse_dir: Option<PathBuf>,
    entries: Vec<FileEntry>,
    sort: SortSpec,
    tree_roots: Vec<TreeNode>,
    thumbs: HashMap<PathBuf, Thumb>,
    validated_read: HashSet<PathBuf>,
    thumb_gen: Arc<AtomicU64>,
    job_queue: Arc<ThumbQueue>,
    thumb_worker_capacity: usize,
    res_rx: Receiver<ThumbResult>,
    selected_thumb: Option<usize>,
    quick_preview: quick_preview::QuickPreview,
    thumb_scroll: Option<egui::scroll_area::ScrollAreaOutput<egui::Vec2>>,
    restore_thumb_on_return: bool,
    search_query: String,
    /// 壓縮檔內搜尋結果的快取：(搜尋字串, 書的代號, 符合的頁碼)
    archive_filter: Option<(String, u64, Vec<usize>)>,
    /// 「關於」視窗的磁碟縮圖快取統計：(更新時間, 檔案數, 大小)
    about_stats: Option<(Instant, u64, usize, u64)>,
    thumbnail_disk_cache: ThumbnailDiskCache,
    magnifier_active: bool,
    playback: Playback,
    playback_interval: Duration,
    playback_due: Option<Instant>,
    playback_key: Option<PlaybackKey>,
    playback_settings_open: bool,
    playback_interval_text: String,
    playback_error: Option<String>,
    about_open: bool,
    menu_confirmation: Option<reader_menu::Confirmation>,
    thumb_size: f32,
    // 連續閱讀（自動切換上一個 / 下一個壓縮檔或資料夾）
    nav_start: Option<NavStart>,
    last_switch: Option<Instant>,
    notice: Option<(String, Instant)>,
    // GIF 動畫播放時鐘
    animation_clock: AnimationClock,
    // 縮圖鍵盤操作
    thumb_cols: usize,
    scroll_to_selected: bool,
    // 左下檔案清單：上次已經捲動到哪一列（避免每幀都重設捲動位置）
    list_seen: usize,
    // 背景解碼頁面
    page_tx: Sender<PageJob>,
    page_rx: Receiver<PageResult>,
    // Last actual page turn, independent of the visual left/right arrangement.
    prefetch_back: bool,
    page_gen: Arc<AtomicU64>,
    page_work: Arc<Mutex<std::ops::Range<usize>>>,
    page_request_id: u64,
    last_view: Vec<PageFrame>,
    // 獨立影片播放器；不放進 Book，避免沿用圖片翻頁與動畫控制。
    video_player: Option<egui_video::Player>,
    audio_device: Option<egui_video::AudioDevice>,
    egui_ctx: egui::Context,
    video_seek_repeat: Option<(egui::Key, Instant)>,
    /// 目前的影片音量（0.0～1.0）：開新影片時套用，使用者調整後會寫進設定檔
    video_volume: f32,
    // 延遲寫入閱讀進度（避免每翻一頁就寫一次硬碟）
    save_due: Option<Instant>,
}

impl App {
    fn set_continuous_reading(&mut self, continuous: bool, ctx: &egui::Context) {
        if self.continuous_reading == continuous {
            return;
        }
        self.spread_layout.cancel_turns();
        self.continuous_reading = continuous;
        self.prefetch_back = false;
        self.recent_pages = Default::default();
        self.resampler.clear();
        self.last_view.clear();
        if continuous {
            self.continuous.seek_to(self.page);
        } else {
            *self.page_work.lock().unwrap() = 0..0;
            self.reset_pages();
            self.paged_scroll_position = None;
        }
        self.saved_page = usize::MAX;
        self.save_due = Some(Instant::now() + Duration::from_secs(1));
        ctx.request_repaint();
    }

    fn open_page_jump(&mut self) {
        self.page_jump = Some(page_jump::PageJump::new(self.page));
        self.playback_due = None;
    }

    fn update_animation_clock(&mut self, ready: bool) {
        if self.animation_clock.update(self.page, ready)
            && matches!(self.playback, Playback::Forward | Playback::Reverse)
        {
            self.playback_due = None;
        }
    }

    fn start_playback(&mut self, reverse: bool) {
        if self.book.is_none() {
            return;
        }
        self.playback = if reverse {
            Playback::Reverse
        } else {
            Playback::Forward
        };
        self.playback_due = None;
        self.playback_key = None;
        self.animation_clock = AnimationClock::new(self.page);
    }

    fn stop_playback(&mut self) {
        self.playback = Playback::Stopped;
        self.playback_due = None;
        self.playback_key = None;
    }

    fn playback_button(&mut self) {
        if self.book.is_none() {
            return;
        }
        self.playback = match self.playback {
            Playback::Forward => Playback::PausedForward,
            Playback::Reverse => Playback::PausedReverse,
            Playback::PausedForward => Playback::Forward,
            Playback::PausedReverse => Playback::Reverse,
            Playback::Stopped => Playback::Forward,
        };
        if matches!(self.playback, Playback::Forward | Playback::Reverse) {
            self.playback_due = None;
            self.playback_key = None;
            self.animation_clock = AnimationClock::new(self.page);
        } else {
            self.playback_due = None;
        }
    }

    /// 快速鍵 P（正向）/ Ctrl+P（反向）：每個方向各自在「播放 ⇄ 暫停」之間切換。
    /// 目前是另一個方向（或已停止）時，直接改成這個方向開始播放。
    fn playback_toggle(&mut self, reverse: bool) {
        if self.book.is_none() {
            return;
        }
        let (running, paused) = if reverse {
            (Playback::Reverse, Playback::PausedReverse)
        } else {
            (Playback::Forward, Playback::PausedForward)
        };
        if self.playback == running {
            self.playback = paused;
            self.playback_due = None;
        } else if self.playback == paused {
            // 繼續播放：和按下「繼續」按鈕時一樣，重新計時
            self.playback = running;
            self.playback_due = None;
            self.playback_key = None;
            self.animation_clock = AnimationClock::new(self.page);
        } else {
            self.start_playback(reverse);
        }
    }

    fn new(arg: Option<PathBuf>, ctx: egui::Context) -> App {
        let state = State::load();
        let spread = state.spread.unwrap_or(false);
        let rtl = state.rtl.unwrap_or(true);
        let cover_alone = state.cover_alone.unwrap_or(true);
        let fit = state.fit.unwrap_or(Fit::Window);
        let show_sidebar = state.show_sidebar.unwrap_or(true);
        let video_volume = state.video_volume.unwrap_or(0.5).clamp(0.0, 1.0);
        let sort = SortSpec {
            key: state.sort_key.unwrap_or(SortKey::Name),
            asc: state.sort_asc.unwrap_or(true),
        };
        let thumb_gen = Arc::new(AtomicU64::new(0));
        let thumbnail_disk_cache = ThumbnailDiskCache::new();
        let thumb_worker_capacity = std::thread::available_parallelism().map_or(2, |n| n.get());
        let (job_queue, res_rx) = spawn_thumb_workers(
            ctx.clone(),
            thumb_gen.clone(),
            thumbnail_disk_cache.clone(),
            thumb_worker_capacity,
            state.thumbnail_worker_count(thumb_worker_capacity),
        );
        let page_gen = Arc::new(AtomicU64::new(0));
        let page_work = Arc::new(Mutex::new(0..0));
        let (page_tx, page_rx) =
            spawn_page_workers(ctx.clone(), page_gen.clone(), page_work.clone());
        let pdf_cache = Arc::new(PdfParseCache::new());
        let pdf_loader = PdfLoader::new(pdf_cache.clone());
        let audio_device = match egui_video::AudioDevice::new() {
            Ok(device) => Some(device),
            Err(error) => {
                eprintln!("[audio] SDL initialization failed: {error}");
                None
            }
        };
        let start_dir = state
            .last_dir
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| known_folder(&["Pictures", "圖片"]))
            .or_else(home_dir)
            .unwrap_or_else(|| PathBuf::from("."));

        let mut app = App {
            book: None,
            book_path: None,
            media_file_info: FileInfo::default(),
            reading_round: ReadingRound::default(),
            pending_finish: None,
            recycle_result: None,
            folder_media: Vec::new(),
            folder_media_pos: None,
            page: 0,
            spread_layout: Default::default(),
            spread_starts: Default::default(),
            page_jump: None,
            jump_history: Default::default(),
            page_overview: None,
            page_scrub: Default::default(),
            reader_hud: Default::default(),
            continuous: continuous_reader::ContinuousReader::new(ctx.clone()),
            cache: HashMap::new(),
            recent_pages: Default::default(),
            spread,
            rtl,
            cover_alone,
            fit,
            continuous_reading: state.continuous_reading,
            trim_margins: state.trim_margins,
            image: state.image,
            fullscreen: false,
            #[cfg(windows)]
            windowed: None,
            os_fullscreen: None,
            status: String::new(),
            state,
            saved_page: usize::MAX,
            last_title: String::new(),
            paged_scroll_position: None,
            loading: None,
            pdf_cache,
            pdf_loader,
            show_sidebar,
            browse_dir: None,
            entries: Vec::new(),
            sort,
            tree_roots: tree_roots(),
            thumbs: HashMap::new(),
            validated_read: HashSet::new(),
            thumb_gen,
            job_queue,
            thumb_worker_capacity,
            res_rx,
            selected_thumb: None,
            quick_preview: quick_preview::QuickPreview::default(),
            thumb_scroll: None,
            restore_thumb_on_return: false,
            search_query: String::new(),
            archive_filter: None,
            about_stats: None,
            thumbnail_disk_cache,
            magnifier_active: false,
            playback: Playback::Stopped,
            playback_interval: Duration::from_secs(1),
            playback_due: None,
            playback_key: None,
            playback_settings_open: false,
            playback_interval_text: "1.0".to_string(),
            playback_error: None,
            about_open: false,
            menu_confirmation: None,
            thumb_size: 170.0,
            nav_start: None,
            last_switch: None,
            notice: None,
            animation_clock: AnimationClock::new(usize::MAX),
            thumb_cols: 1,
            scroll_to_selected: false,
            list_seen: usize::MAX,
            page_tx,
            page_rx,
            page_gen,
            page_work,
            prefetch_back: false,
            page_request_id: 0,
            resampler: Resampler::new(ctx.clone()),
            rotation: Rotation::default(),
            last_view: Vec::new(),
            video_player: None,
            audio_device,
            egui_ctx: ctx,
            video_seek_repeat: None,
            video_volume,
            save_due: None,
        };
        app.remember_preferences();
        app.set_browse_dir(start_dir);
        if let Some(p) = arg {
            app.open_path(p);
        }
        app
    }

    fn book_len(&self) -> usize {
        self.book.as_ref().map(|b| b.len()).unwrap_or(0)
    }

    fn open_video(&mut self, path: PathBuf) {
        if let Some(parent) = path.parent() {
            if self.folder_media.is_empty() || self.book_path.as_deref() != Some(parent) {
                self.folder_media = scan_dir(parent)
                    .into_iter()
                    .filter(|entry| matches!(entry.kind, EntryKind::Image | EntryKind::Video))
                    .collect();
                sort_entries(&mut self.folder_media, self.sort);
            }
            self.folder_media_pos = self
                .folder_media
                .iter()
                .position(|entry| entry.path == path);
        }
        self.close_book();
        if let Err(error) = ffmpeg::init() {
            self.status = format!("無法開啟影片：{error}");
            return;
        }
        let path_text = path.to_string_lossy().into_owned();
        // [video-safety] 解碼器初始化時內部出錯也不要讓整個程式閃退
        let created = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            egui_video::Player::new(&self.egui_ctx, &path_text)
        }));
        let created = match created {
            Ok(result) => result,
            Err(_) => {
                self.status = "無法開啟影片：解碼器發生內部錯誤".to_string();
                self.book_path = None;
                return;
            }
        };
        match created {
            Ok(mut player) => {
                if let Some(audio) = self.audio_device.as_mut() {
                    if let Err(error) = player.add_audio(audio) {
                        eprintln!(
                            "[audio] stream/decoder/resampler initialization failed: {error:#}"
                        );
                        self.status = format!("影片已開啟，但音訊裝置初始化失敗：{error}");
                    }
                } else {
                    self.status = "影片已開啟，但音訊裝置初始化失敗".to_string();
                }
                player.options.looping = false;
                // 沿用上次調整的音量（預設 50%），不會因為換影片而重設
                player.options.set_audio_volume(self.video_volume);
                player.start();
                self.video_player = Some(player);
                self.media_file_info = FileInfo::from_path(&path);
                self.book_path = Some(path);
                self.page = 0;
                self.saved_page = usize::MAX;
                self.last_view.clear();
                self.video_seek_repeat = None;
            }
            Err(error) => {
                self.status = format!("無法開啟影片：{error}");
                self.book_path = None;
            }
        }
    }

    fn seek_video_by(&mut self, delta_ms: i64) {
        if let Some(player) = self.video_player.as_mut() {
            if player.duration_ms > 0 {
                let target = (player.elapsed_ms() + delta_ms).clamp(0, player.duration_ms);
                player.seek(target as f32 / player.duration_ms as f32);
            }
        }
    }

    fn adjust_video_volume(&mut self, delta: f32) {
        if let Some(player) = self.video_player.as_mut() {
            let current = player.options.audio_volume.get();
            player.options.set_audio_volume(current + delta);
        }
    }

    fn toggle_video_playback(&mut self) {
        if let Some(player) = self.video_player.as_mut() {
            if player.player_state.get() == egui_video::PlayerState::Playing {
                player.pause();
            } else {
                player.resume();
            }
        }
    }

    fn switch_video(&mut self, forward: bool) {
        if let Some(pos) = self.folder_media_pos {
            let target_pos = if forward {
                pos.checked_add(1).filter(|i| *i < self.folder_media.len())
            } else {
                pos.checked_sub(1)
            };
            if let Some(target_pos) = target_pos {
                let target = self.folder_media[target_pos].clone();
                self.folder_media_pos = Some(target_pos);
                if target.kind == EntryKind::Video {
                    self.open_video(target.path);
                } else if let Some(dir) = target.path.parent() {
                    self.close_book();
                    match Book::open(dir, self.sort) {
                        Ok((book, effective, _)) => {
                            let image_index = match &book {
                                Book::Folder { files } => {
                                    files.iter().position(|p| p == &target.path)
                                }
                                _ => None,
                            }
                            .unwrap_or(0);
                            self.install_book(book, effective, Some(image_index), None);
                        }
                        Err(error) => self.status = error,
                    }
                }
                return;
            }
        }
        let Some(current) = self.book_path.clone() else {
            return;
        };
        let Some(parent) = current.parent() else {
            return;
        };
        let mut videos: Vec<FileEntry> = scan_dir(parent)
            .into_iter()
            .filter(|entry| entry.kind == EntryKind::Video)
            .collect();
        sort_entries(&mut videos, self.sort);
        let Some(index) = videos.iter().position(|entry| entry.path == current) else {
            return;
        };
        let target = if forward {
            videos.get(index + 1)
        } else {
            index.checked_sub(1).and_then(|i| videos.get(i))
        };
        if let Some(target) = target {
            self.open_video(target.path.clone());
        } else {
            self.notice = Some((
                if forward {
                    "已經是最後一部影片"
                } else {
                    "已經是第一部影片"
                }
                .to_string(),
                Instant::now(),
            ));
        }
    }

    fn cache_usage_bytes(&self) -> u64 {
        let pages = self
            .cache
            .values()
            .map(|slot| match slot {
                Slot::Ready(image) => image
                    .frames
                    .iter()
                    .map(|(texture, _)| {
                        let size = texture.size();
                        size[0] as u64 * size[1] as u64 * 4
                    })
                    .sum::<u64>(),
                _ => 0,
            })
            .sum::<u64>();
        let thumbs = self
            .thumbs
            .values()
            .map(|thumb| match thumb {
                Thumb::Ready(texture) => {
                    let size = texture.size();
                    size[0] as u64 * size[1] as u64 * 4
                }
                _ => 0,
            })
            .sum::<u64>();
        pages.saturating_add(thumbs)
    }

    // ── 瀏覽 ──

    fn set_browse_dir(&mut self, dir: PathBuf) {
        if self.browse_dir.as_ref() == Some(&dir) {
            return;
        }
        self.thumb_gen.fetch_add(1, SeqCst);
        self.job_queue.clear();
        self.thumbs.clear();
        self.validated_read.clear();
        self.selected_thumb = None;
        self.thumb_scroll = None;
        self.restore_thumb_on_return = false;
        self.entries = scan_dir(&dir);
        sort_entries(&mut self.entries, self.sort);
        self.state.last_dir = Some(dir.to_string_lossy().to_string());
        self.state.save();
        self.browse_dir = Some(dir);
    }

    fn refresh(&mut self) {
        if let Some(d) = self.browse_dir.take() {
            self.set_browse_dir(d);
        }
    }

    fn save_aspects(&mut self) {
        self.spread_layout.poll_warm();
        if std::mem::take(&mut self.spread_layout.dirty) {
            self.state.aspect_cache.store(&self.spread_layout);
            self.save_due
                .get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
        }
    }

    fn prepare_spreads(&mut self, source_stamp: Option<u64>) {
        let (Some(book), Some(path)) = (&self.book, &self.book_path) else {
            return;
        };
        let mut layout = reader_layout::SpreadLayout::new(book.len(), &self.folder_media);
        self.state
            .aspect_cache
            .attach(&mut layout, book, path, &self.folder_media, source_stamp);
        layout.dirty = false;
        // Browser thumbnails belong to the previous directory listing. Reuse
        // only entries whose path, mtime and length still match this book.
        if let Book::Folder { files } = book {
            if !self.thumbs.is_empty() && self.browse_dir.as_ref() == Some(path) {
                let ready: HashMap<_, _> = self
                    .entries
                    .iter()
                    .filter_map(|entry| {
                        let Thumb::Ready(texture) = self.thumbs.get(&entry.path)? else {
                            return None;
                        };
                        Some((&entry.path, (entry.size, entry.modified, texture.size())))
                    })
                    .collect();
                for (i, (file, entry)) in files
                    .iter()
                    .zip(
                        self.folder_media
                            .iter()
                            .filter(|e| e.kind == EntryKind::Image),
                    )
                    .enumerate()
                {
                    if let Some(&(size, modified, dimensions)) = ready.get(file) {
                        if file == &entry.path && size == entry.size && modified == entry.modified {
                            layout.note_thumbnail(i, dimensions);
                        }
                    }
                }
            }
        }
        self.spread_layout = layout;
    }

    fn close_book(&mut self) {
        self.save_aspects();
        self.jump_history = Default::default();
        self.page_jump = None;
        self.page_overview = None;
        self.reading_round = ReadingRound::default();
        self.pending_finish = None;
        self.stop_playback();
        // [video-safety] 內部出過錯的播放器，停止與釋放時也可能再出錯，所以都包起來
        if let Some(player) = self.video_player.as_mut() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| player.stop()));
        }
        let old_player = self.video_player.take();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(old_player)));
        self.video_seek_repeat = None;
        // 回到縮圖時，讓剛剛看的那個檔案維持選取
        let cur_name = match (&self.book, &self.book_path) {
            (Some(Book::Folder { files }), _) => {
                let selected = self.selected_thumb.and_then(|i| self.entries.get(i));
                let current = selected
                    .filter(|entry| self.current_pages().iter().any(|&i| files[i] == entry.path))
                    .map(|entry| &entry.path)
                    .or_else(|| files.get(self.page));
                current
                    .and_then(|f| f.file_name())
                    .map(|n| n.to_string_lossy().to_string())
            }
            (Some(_), Some(p)) | (None, Some(p)) => {
                p.file_name().map(|n| n.to_string_lossy().to_string())
            }
            _ => None,
        };
        if let Some(name) = cur_name {
            if let Some(i) = self.entries.iter().position(|e| e.name == name) {
                self.selected_thumb = Some(i);
                self.restore_thumb_on_return = true;
            }
        }
        self.book = None;
        self.restore_reading(None);
        self.spread_layout = Default::default();
        self.book_path = None;
        self.media_file_info = FileInfo::default();
        self.list_seen = usize::MAX;
        self.loading = None;
        self.reset_pages();
        self.continuous.reset(0, (0, 0.0));
        *self.page_work.lock().unwrap() = 0..0;
        self.rotation = Rotation::default();
        self.last_view.clear();
        self.status.clear();
        self.saved_page = usize::MAX;
    }

    fn browse_to(&mut self, dir: PathBuf) {
        self.close_book();
        self.set_browse_dir(dir);
    }

    /// 回到上一層資料夾的縮圖，並選取剛剛離開的那個資料夾
    fn go_up_dir(&mut self) {
        let Some(cur) = self.browse_dir.clone() else {
            return;
        };
        let parent = match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => return, // 已經是最上層（磁碟根目錄）
        };
        let name = cur.file_name().map(|n| n.to_string_lossy().to_string());
        self.browse_to(parent);
        if let Some(name) = name {
            if let Some(i) = self
                .entries
                .iter()
                .position(|e| e.kind == EntryKind::Folder && e.name == name)
            {
                self.selected_thumb = Some(i);
                self.scroll_to_selected = true;
            }
        }
    }

    /// 從檔案清單 / 縮圖開啟檔案
    fn open_entry(&mut self, path: PathBuf) {
        // 資料夾：進去瀏覽，不是當成一本書直接開
        if path.is_dir() {
            self.browse_to(path);
            return;
        }

        // 同一個資料夾裡切換圖片：只換頁，不用重新讀取
        if let (Some(Book::Folder { files }), Some(bp)) = (&self.book, &self.book_path) {
            if path.parent() == Some(bp.as_path()) {
                if let Some(pos) = files.iter().position(|f| f == &path) {
                    self.jump_to_page(pos);
                    return;
                }
            }
        }
        self.open_path(path);
    }

    fn apply_sort(&mut self) {
        self.save_aspects();
        // 排序可能改變目前頁面索引，讓自動播放重新以新順序完整計時。
        self.playback_due = None;
        self.playback_key = None;
        self.thumb_gen.fetch_add(1, SeqCst);
        self.job_queue.clear();
        self.thumbs
            .retain(|_, thumb| !matches!(thumb, Thumb::Pending));
        sort_entries(&mut self.entries, self.sort);
        self.selected_thumb = None;
        // 開著資料夾時，頁面順序跟著排序走，並停留在原本那張
        if let (Some(Book::Folder { files }), Some(dir)) =
            (self.book.as_mut(), self.book_path.clone())
        {
            let cur = files.get(self.page).cloned();
            if let Ok(new_files) = list_images(&dir, self.sort) {
                if *files != new_files {
                    self.jump_history = Default::default();
                    let source = self
                        .reading_round
                        .source
                        .take()
                        .filter(|work| work.matches_folder_pages(&new_files));
                    self.reading_round = ReadingRound::new(source, new_files.len());
                }
                let pos = cur
                    .and_then(|c| new_files.iter().position(|f| f == &c))
                    .unwrap_or(0);
                *files = new_files;
                self.folder_media = scan_dir(&dir)
                    .into_iter()
                    .filter(|entry| matches!(entry.kind, EntryKind::Image | EntryKind::Video))
                    .collect();
                sort_entries(&mut self.folder_media, self.sort);
                self.page = pos;
                self.restore_grouping(&dir);
                self.prepare_spreads(None);
                self.reset_pages();
                self.continuous.reset(self.book_len(), (pos, 0.0));
            }
        }
    }

    // ── 開啟 ──

    fn open_path(&mut self, path: PathBuf) {
        self.cancel_pending_finish();
        self.nav_start = None;
        self.open_path_inner(path);
    }

    fn open_path_inner(&mut self, path: PathBuf) {
        self.page_jump = None;
        self.page_overview = None;
        self.quick_preview.close();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        {
            self.open_video(path);
            return;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            self.start_open_pdf(path);
            return;
        }
        // Directory parsing and header validation can involve thousands of seeks.
        if let Some(kind) = detect_archive(&path) {
            self.start_archive(path, kind);
            return;
        }
        self.loading = None;
        let source = self.archive_snapshot(&path);
        match Book::open(&path, self.sort) {
            Ok((book, effective, start)) => self.install_book(book, effective, start, source),
            Err(e) => {
                self.nav_start = None;
                self.status = e;
            }
        }
    }

    fn start_archive(&mut self, path: PathBuf, kind: ArcKind) {
        let ctx = self.egui_ctx.clone();
        let source = self.archive_snapshot(&path);
        let (tx, rx) = mpsc::channel();
        let worker_path = path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                open_archive(&worker_path, kind, Some(&tx), &worker_cancel)
            }))
            .unwrap_or_else(|_| Err("解壓縮時發生內部錯誤（檔案可能已損毀）".to_string()))
            .map(|book| (book, worker_path.clone()));
            // 如果使用者已經改開別的檔案，接收端已關閉，
            // 這裡送不出去的 Book 會被丟棄並自動清掉暫存檔
            if tx.send(LoadMsg::Done(result)).is_ok() {
                ctx.request_repaint();
            }
        });
        self.loading = Some(Loading {
            remaining: None,
            rx,
            path,
            count: 0,
            cancel,
            finished: false,
            source,
        });
        self.status.clear();
    }

    fn start_open_pdf(&mut self, path: PathBuf) {
        // Replacing Loading cancels the previous UI request without blocking its
        // non-cancellable parser worker.
        self.loading = None;
        #[cfg(debug_assertions)]
        let cache_lookup_started = Instant::now();
        let source = WorkSnapshot::capture(&path, EntryKind::Archive, false);
        let key = match pdf_cache_key(&path) {
            Ok(key) => key,
            Err(error) => {
                self.nav_start = None;
                self.status = format!("無法檢查 PDF 檔案：{error}");
                return;
            }
        };
        if let Some((pdf, page_count)) = self.pdf_cache.get(&key) {
            pdf_debug!(
                "PDF_CACHE_HIT file={} lookup_elapsed_ms={} skipped_Book::open=true",
                pdf_file_name(&path),
                cache_lookup_started.elapsed().as_millis()
            );
            self.install_book(Book::Pdf { pdf, page_count }, path, None, source);
            return;
        }
        pdf_debug!(
            "PDF_CACHE_MISS file={} lookup_elapsed_ms={}",
            pdf_file_name(&path),
            cache_lookup_started.elapsed().as_millis()
        );

        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let request = PdfLoadRequest {
            path: path.clone(),
            key,
            cancel: cancel.clone(),
            tx,
        };
        if !self.pdf_loader.submit(request) {
            self.nav_start = None;
            self.status = "PDF 背景載入佇列無法使用".to_string();
            return;
        }
        self.loading = Some(Loading {
            remaining: None,
            rx,
            path,
            count: 0,
            cancel,
            finished: false,
            source,
        });
        self.status.clear();
    }

    fn archive_snapshot(&self, path: &Path) -> Option<WorkSnapshot> {
        let action = self.state.finish_action;
        if detect_archive(path).is_none() {
            return None;
        }
        WorkSnapshot::capture(path, EntryKind::Archive, action == FinishAction::Recycle)
    }

    fn install_book(
        &mut self,
        book: Book,
        effective: PathBuf,
        start: Option<usize>,
        archive_source: Option<WorkSnapshot>,
    ) {
        self.save_aspects();
        let len = book.len();
        let skipped_entries = match &book {
            Book::Zip {
                skipped_entries, ..
            } => *skipped_entries,
            Book::Stream { reader, .. } => reader.skipped(),
            _ => 0,
        };
        let key = effective.to_string_lossy().to_string();
        let action = self.state.finish_action;
        let source_stamp = archive_source.as_ref().map(WorkSnapshot::stamp);
        let source = match &book {
            _ if action == FinishAction::None => None,
            Book::Folder { files } => WorkSnapshot::capture(
                &effective,
                EntryKind::Folder,
                action == FinishAction::Recycle,
            )
            .filter(|work| work.matches_folder_pages(files)),
            Book::Zip {
                skipped_entries: 0, ..
            }
            | Book::Extracted {
                single_file: true, ..
            } => archive_source,
            Book::Stream { .. } if skipped_entries == 0 => archive_source,
            _ => None,
        };
        if action != FinishAction::None && (source.is_some() || skipped_entries > 0) {
            self.state.clear_book_progress(&key);
        }
        let nav_start = self.nav_start.take();
        self.restore_reading(Some((&effective, &book)));
        let saved_continuous = self.state.continuous_positions.get(&key).copied();
        let bookmark = if self.continuous_reading && nav_start.is_none() && start.is_none() {
            saved_continuous
        } else {
            None
        };
        let page = match nav_start {
            Some(NavStart::First) => 0,
            None => start
                .or_else(|| bookmark.map(|value| value.active))
                .or_else(|| self.state.pos.get(&key).copied())
                .or_else(|| {
                    (action == FinishAction::None)
                        .then_some(saved_continuous)
                        .flatten()
                        .map(|value| value.active)
                })
                .unwrap_or(0)
                .min(len.saturating_sub(1)),
        };
        let dir = if effective.is_dir() {
            effective.clone()
        } else {
            effective
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        };
        self.reset_pages();
        self.rotation = Rotation::default();
        self.paged_scroll_position = None;
        self.last_view.clear();
        self.reading_round = ReadingRound::new(source, len);
        if self.pending_finish.as_ref().is_some_and(|pending| {
            pending.destination != effective
                || !book.can_finish_previous_work(&effective, self.reading_round.source.is_some())
        }) {
            self.pending_finish = None;
        }
        self.folder_media.clear();
        self.folder_media_pos = None;
        if let Some(Book::Folder { .. }) = Some(&book) {
            self.folder_media = scan_dir(&effective)
                .into_iter()
                .filter(|entry| matches!(entry.kind, EntryKind::Image | EntryKind::Video))
                .collect();
            sort_entries(&mut self.folder_media, self.sort);
        }
        self.media_file_info = if matches!(book, Book::Pdf { .. }) {
            FileInfo::from_path(&effective)
        } else {
            FileInfo::default()
        };
        self.book = Some(book);
        self.jump_history = Default::default();
        self.book_path = Some(effective);
        self.prepare_spreads(source_stamp);
        self.page = page;
        self.continuous.reset(
            len,
            bookmark
                .filter(|value| value.active == page && value.top.0 < len)
                .map_or((page, 0.0), |value| value.top),
        );
        self.animation_clock = AnimationClock::new(usize::MAX);
        self.playback_due = None;
        self.playback_key = None;
        self.saved_page = usize::MAX; // 強制存一次
        self.status.clear();
        self.notice = (skipped_entries > 0).then(|| {
            (
                format!(
                    "{}: {}",
                    tr(self.state.language, "已略過無法讀取的壓縮檔項目"),
                    skipped_entries
                ),
                Instant::now(),
            )
        });
        self.list_seen = usize::MAX;
        self.set_browse_dir(dir);
        if start.is_some() {
            if let Some(Book::Folder { files }) = &self.book {
                if let Some(path) = files.get(page) {
                    self.selected_thumb = self.entries.iter().position(|entry| entry.path == *path);
                }
            }
        }
    }

    fn poll_loading(&mut self, ctx: &egui::Context) {
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        let mut finished: Option<Result<(Book, PathBuf), String>> = None;
        loop {
            match l.rx.try_recv() {
                Ok(LoadMsg::Progress(n)) => l.count = n,
                Ok(LoadMsg::Done(r)) => finished = Some(r),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // 背景執行緒已經結束卻沒有回報結果：不要一直卡在「解壓縮中」
                    if finished.is_none() {
                        finished = Some(Err("解壓縮程序意外中止".to_string()));
                    }
                    break;
                }
            }
        }
        match finished {
            Some(r) => {
                l.finished = true;
                let source = l.source.take();
                let remaining = l.remaining.take();
                self.loading = None;
                match r {
                    Ok((book, path)) => self.install_book(book, path, None, source),
                    Err(e) => {
                        self.cancel_pending_finish();
                        self.nav_start = None;
                        self.status = e;
                        if let Some((forward, candidates)) = remaining {
                            self.open_sibling(candidates, forward, false);
                        }
                    }
                }
            }
            None => ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }

    fn poll_thumbs(&mut self, ctx: &egui::Context) {
        let cur = self.thumb_gen.load(SeqCst);
        let mut got = 0;
        loop {
            if got >= 8 {
                ctx.request_repaint(); // 還有的話，下一幀再處理
                break;
            }
            match self.res_rx.try_recv() {
                Ok(res) => {
                    got += 1;
                    if res.gen != cur {
                        continue;
                    }
                    if let Some((key, stamp, matches)) = res.read_mark {
                        if self.state.read_works.get(&key) == Some(&stamp) {
                            if matches {
                                self.validated_read.insert(key);
                            } else {
                                self.validated_read.remove(&key);
                            }
                        }
                    }
                    let thumb = match res.image {
                        Some(img) => Thumb::Ready(ctx.load_texture(
                            format!("thumb:{}", res.path.display()),
                            img,
                            egui::TextureOptions::LINEAR,
                        )),
                        None => Thumb::Failed,
                    };
                    self.thumbs.insert(res.path, thumb);
                }
                Err(_) => break,
            }
        }
    }

    fn persist(&mut self) {
        let key = match &self.book_path {
            Some(p) => p.to_string_lossy().to_string(),
            None => return,
        };
        if self.reading_round.is_tracking() {
            self.state.clear_book_progress(&key);
        } else if self.continuous_reading {
            self.state.continuous_positions.insert(
                key.clone(),
                continuous_reader::Bookmark {
                    active: self.page,
                    top: self.continuous.top(),
                },
            );
            self.state.pos.remove(&key);
        } else {
            self.state.continuous_positions.remove(&key);
            self.state.pos.insert(key, self.page);
        }
        self.saved_page = self.page;
        // 停止翻頁約 1 秒後才真的寫檔（結束程式時會立刻寫）
        self.save_due = Some(Instant::now() + Duration::from_millis(1000));
    }

    // ── 閱讀 ──

    fn page_effects(&self) -> PageEffects {
        PageEffects {
            trim_margins: self.trim_margins,
            tone: self.image.auto_tone,
            reduce_moire: self.image.reduce_moire,
        }
    }

    fn reset_pages(&mut self) {
        self.prefetch_back = false;
        self.resampler.clear();
        self.reset_decodes();
    }

    fn reset_decodes(&mut self) {
        self.recent_pages = Default::default();
        self.continuous.clear_recent();
        self.cache.clear();
        self.page_gen.fetch_add(1, SeqCst); // 讓背景還在解的舊頁面作廢
        self.page_scrub.reset();
        self.reader_hud.reset_page();
    }

    /// 收下背景解碼完成的頁面，在這裡建立貼圖（每幀最多處理 4 頁，避免一次卡太久）
    fn poll_pages(&mut self, ctx: &egui::Context) {
        let cur = self.page_gen.load(SeqCst);
        let mut handled = 0;
        while handled < 4 {
            let Ok(res) = self.page_rx.try_recv() else {
                return;
            };
            handled += 1;
            if res.gen != cur
                || !matches!(self.cache.get(&res.index), Some(Slot::Pending(id)) if *id == res.request)
            {
                continue;
            }
            let index = res.index;
            let stale = !self.page_work.lock().unwrap().contains(&index);
            let Some(result) = res.page.filter(|_| !stale) else {
                self.cache.remove(&index);
                continue;
            };
            let slot = match result {
                Ok(mut page) if !page.frames.is_empty() => {
                    if self.continuous_reading {
                        let frame_bytes = |frames: &[(egui::ColorImage, Duration)]| {
                            frames
                                .iter()
                                .map(|(frame, _)| frame.pixels.len() * 4)
                                .sum::<usize>()
                        };
                        let mut projected =
                            self.cache_bytes().saturating_add(frame_bytes(&page.frames));
                        if projected > MAX_CACHE_BYTES {
                            for (index, cached) in &mut self.cache {
                                if *index != self.page {
                                    if let Slot::Ready(image) = cached {
                                        projected =
                                            projected.saturating_sub(image.discard_extra_frames());
                                    }
                                }
                                if projected <= MAX_CACHE_BYTES {
                                    break;
                                }
                            }
                            if projected > MAX_CACHE_BYTES {
                                page.frames.truncate(1);
                            }
                        }
                    }
                    let [w, h] = page.frames[0].0.size;
                    let dimensions = page
                        .original_size
                        .unwrap_or_else(|| egui::vec2(w as f32, h as f32));
                    let raw = page.uncropped_size.unwrap_or(dimensions);
                    self.spread_layout.record(index, raw.x > raw.y);
                    self.continuous.record_size(index, dimensions);
                    let keep_source =
                        self.image.resampling != Resampling::Linear && page.frames.len() == 1;
                    let mut resample_source = None;
                    let frames: Vec<(egui::TextureHandle, Duration)> = page
                        .frames
                        .into_iter()
                        .enumerate()
                        .map(|(n, (img, delay))| {
                            let data = egui::ImageData::from(img);
                            if let egui::ImageData::Color(image) = &data {
                                if keep_source {
                                    resample_source = Some(image.clone());
                                }
                            }
                            let tex = ctx.load_texture(
                                format!("page{index}-{n}"),
                                data,
                                egui::TextureOptions::LINEAR,
                            );
                            (tex, delay)
                        })
                        .collect();
                    let screen = page.adaptive.map(|adaptive| {
                        resample_source = Some(adaptive.source);
                        adaptive.mask
                    });
                    let duration = frames.iter().map(|(_, delay)| *delay).sum();
                    let bytes: usize = frames
                        .iter()
                        .map(|(t, _)| {
                            let sz = t.size();
                            sz[0] * sz[1] * 4
                        })
                        .sum::<usize>()
                        * if resample_source.is_some() { 2 } else { 1 }
                        + screen.as_ref().map_or(0, |m| m.bytes());
                    Slot::Ready(PageImage {
                        frames,
                        resample_source,
                        screen,
                        file_info: page.file_info,
                        preview_only: page.preview_only,
                        original_size: page.original_size,
                        uncropped_size: page.uncropped_size,
                        trim: page.trim,
                        duration,
                        bytes,
                    })
                }
                Ok(_) => Slot::Failed("沒有可顯示的畫格".to_string()),
                Err(e) => Slot::Failed(e),
            };
            if matches!(slot, Slot::Failed(_)) {
                self.spread_layout.decode_failed(index);
            }
            self.cache.insert(index, slot);
        }
        ctx.request_repaint(); // 還有沒處理完的，下一幀繼續
    }

    /// 要求載入某一頁：讀檔與解碼都在背景執行緒進行
    fn request_page(&mut self, i: usize, foreground: bool) {
        if self.cache.contains_key(&i) {
            return;
        }
        let gen = self.page_gen.load(SeqCst);
        self.page_request_id = self.page_request_id.wrapping_add(1);
        let request = self.page_request_id;
        let slot = match self.book.as_ref() {
            None => Slot::Failed("尚未開啟任何檔案".to_string()),
            Some(b) => match b.page_source(i, self.book_path.as_deref()) {
                Ok(source) => {
                    let job = PageJob {
                        foreground,
                        gen,
                        index: i,
                        request,
                        source,
                        effects: self.page_effects(),
                    };
                    if self.page_tx.send(job).is_ok() {
                        Slot::Pending(request)
                    } else {
                        Slot::Failed("背景解碼執行緒已停止".to_string())
                    }
                }
                Err(e) => Slot::Failed(e),
            },
        };
        self.cache.insert(i, slot);
    }

    /// 目前快取中的頁面貼圖大約佔多少記憶體
    fn cache_bytes(&self) -> usize {
        self.cache
            .values()
            .map(|s| match s {
                Slot::Ready(img) => img.bytes,
                _ => 0,
            })
            .sum()
    }

    fn retain_page_cache(&mut self, visible: &[usize], keep: &std::ops::Range<usize>) -> usize {
        // Recent views borrow unused capacity without consuming the
        // active window's 60% preload threshold or adding decode jobs.
        let active_bytes = self
            .cache
            .iter()
            .filter_map(|(k, slot)| match slot {
                Slot::Ready(img) if keep.contains(k) => Some(img.bytes),
                _ => None,
            })
            .sum::<usize>();
        let spare = MAX_CACHE_BYTES
            .saturating_sub(active_bytes)
            .min(reader_budget::recent_page_bytes());
        self.recent_pages
            .trim(visible, spare, |page| match self.cache.get(&page) {
                Some(Slot::Ready(image)) => {
                    Some(if keep.contains(&page) { 0 } else { image.bytes })
                }
                _ => None,
            });
        self.cache
            .retain(|k, _| keep.contains(k) || self.recent_pages.contains(*k));
        active_bytes
    }

    fn cacheable_page(&self, page: usize) -> bool {
        matches!(self.cache.get(&page), Some(Slot::Ready(img))
            if img.frames.len() == 1 && !img.preview_only)
    }

    /// Page order is independent of whether the reader paints right to left.
    fn current_pages(&self) -> Vec<usize> {
        let len = self.book_len();
        if len == 0 {
            return vec![];
        }
        let requested = self.page.min(len - 1);
        if self.continuous_reading || !self.spread {
            return vec![requested];
        }
        self.spread_layout
            .pages(requested, len, self.cover_alone, &self.spread_starts)
    }

    fn cover_blank(&self, pages: &[usize]) -> bool {
        self.spread
            && self.cover_alone
            && pages == [0]
            && self.spread_layout.has_cover()
            && !self.spread_layout.is_wide(0)
    }

    // Use the group's own geometry, including the empty slot beside a cover.
    // Never size one half against the viewport while its partner is decoding.
    fn resize_group(
        &self,
        pages: &[usize],
        viewport: egui::Vec2,
        pixels_per_point: f32,
    ) -> Vec<ResizeRequest> {
        let mut sources = Vec::with_capacity(pages.len());
        for page in pages {
            let Some(Slot::Ready(image)) = self.cache.get(page) else {
                return Vec::new();
            };
            let texture = &image.frames[0].0;
            let size = self
                .rotation
                .size(self.fit.page_size(texture.size_vec2(), image.original_size));
            sources.push((texture.id(), image, (size, image.trim)));
        }
        if self.rtl {
            sources.reverse();
        }
        let geometry =
            reader_tools::page_geometry(self.fit, self.rotation, sources.iter().map(|s| s.2));
        let content = spread_size(geometry.clone().map(|g| g.size), self.cover_blank(pages));
        let scale = self.fit.scale(viewport, content);
        sources
            .iter()
            .copied()
            .zip(geometry)
            .filter_map(|((id, source, _), page)| {
                ResizeRequest::cropped(
                    id,
                    source.resample_source.as_ref()?,
                    source.screen.as_ref(),
                    self.rotation
                        .size(egui::vec2(page.size.x, page.texture_size.y))
                        * scale
                        * pixels_per_point,
                    self.image.resampling,
                    self.rotation.source_rect(page.uv()),
                )
            })
            .collect()
    }

    fn resize_neighbors(
        &self,
        first: usize,
        last: usize,
        viewport: egui::Vec2,
        pixels_per_point: f32,
    ) -> Vec<Vec<ResizeRequest>> {
        let window = self.page_work.lock().unwrap().clone();
        let len = self.book_len();
        let group = |page| {
            if self.spread {
                self.spread_layout
                    .pages(page, len, self.cover_alone, &self.spread_starts)
            } else {
                vec![page]
            }
        };
        let mut neighbors = Vec::new();
        // Work outward from the current group. Keep the nearest group on
        // the other side warm in case the reader immediately turns back.
        let mut prev = first;
        let mut next = last + 1;
        while prev > window.start || next < window.end.min(len) {
            for backward in [self.prefetch_back, !self.prefetch_back] {
                let pages = if backward && prev > window.start {
                    let pages = group(prev - 1);
                    prev = pages[0];
                    pages
                } else if !backward && next < window.end.min(len) {
                    let pages = group(next);
                    if pages[0] != next {
                        next = len;
                        continue;
                    }
                    next += pages.len();
                    pages
                } else {
                    continue;
                };
                if pages[0] > last || *pages.last().unwrap() < first {
                    neighbors.push(self.resize_group(&pages, viewport, pixels_per_point));
                }
            }
        }
        // Reuse completed textures only, after admitting normal preload jobs.
        // Never schedule a resize just to keep an old view warm.
        for pages in self.recent_pages.groups() {
            if pages.iter().any(|p| window.contains(p)) || group(pages[0]) != pages {
                continue;
            }
            let requests = self.resize_group(pages, viewport, pixels_per_point);
            if !requests.is_empty() && self.resampler.cached(&requests) {
                neighbors.push(requests);
            }
        }
        neighbors
    }

    fn resolve_pages(&mut self, ctx: &egui::Context) -> Vec<usize> {
        if self.spread && !self.continuous_reading {
            if let Some(book) = &self.book {
                self.spread_layout.resolve(
                    ctx,
                    book,
                    self.book_path.as_deref(),
                    self.page,
                    self.cover_alone,
                    &self.spread_starts,
                );
            }
        } else {
            self.spread_layout.cancel_scan();
        }
        self.current_pages()
    }

    fn awaiting_visible_pages(&self, pages: &[usize]) -> bool {
        (self.spread && self.spread_layout.waiting_for(self.page))
            || pages
                .iter()
                .any(|p| matches!(self.cache.get(p), None | Some(Slot::Pending(_))))
    }

    fn visible_pages(&mut self, ctx: &egui::Context) -> Vec<usize> {
        let pages = self.resolve_pages(ctx);
        if !self.continuous_reading {
            if let (Some(&first), Some(&last)) = (pages.first(), pages.last()) {
                // A cold jump must supersede queued work. If the target is
                // already in flight, keep useful neighbors running. Cancelling
                // them on every turn can starve a sequence of expensive pages.
                // New preloads still wait for the entire visible group.
                let waiting = self.awaiting_visible_pages(&pages);
                let ahead = self.state.prefetch_pages();
                let cold = waiting && pages.iter().any(|page| !self.cache.contains_key(page));
                let mut range = paged_work(first, last, cold, ahead, self.prefetch_back);
                if self.spread && !waiting {
                    range = self.spread_layout.complete_window(
                        range,
                        self.book_len(),
                        self.cover_alone,
                        &self.spread_starts,
                    );
                }
                *self.page_work.lock().unwrap() = range;
            }
            for &page in &pages {
                self.request_page(page, true);
            }
            // A header probe can be inconclusive. Keep a jump's exact target
            // until its preceding candidate has actually been decoded.
            if let Some(&first) = pages.first() {
                if !matches!(self.cache.get(&first), Some(Slot::Pending(_))) {
                    self.page = first;
                }
            }
        }
        pages
    }

    fn regroup_from(&mut self, page: usize) {
        if page == 0 || page >= self.book_len() || !self.spread || self.continuous_reading {
            return;
        }
        self.spread_starts.insert(page);
        self.seek_page(page);
        self.remember_preferences();
        self.save_due = Some(Instant::now() + Duration::from_secs(1));
    }

    fn reset_grouping(&mut self) {
        self.spread_layout.cancel_turns();
        self.spread_starts.clear();
        self.remember_preferences();
        self.save_due = Some(Instant::now() + Duration::from_secs(1));
    }

    // Pairing only needs dimensions. Waiting for decoded pixels here would
    // drop rapid input even when both page boundaries are already known.
    fn turn_group(&mut self, ctx: &egui::Context) -> Option<(usize, usize)> {
        let pages = self.resolve_pages(ctx);
        if self.spread
            && !self.continuous_reading
            && (self.spread_layout.waiting_for(self.page)
                || pages.iter().any(|&p| {
                    !self.spread_layout.is_known(p)
                        && !matches!(self.cache.get(&p), Some(Slot::Failed(_)))
                }))
        {
            return None;
        }
        Some((*pages.first()?, *pages.last()?))
    }

    // Bound the work per update when a large batch of headers arrives.
    fn resume_turns(&mut self, ctx: &egui::Context) {
        for _ in 0..8 {
            if !self.spread_layout.has_turns() {
                return;
            }
            let Some((first, last)) = self.turn_group(ctx) else {
                return;
            };
            let Some(next) = self.spread_layout.deferred_target(first, last) else {
                return;
            };
            self.prefetch_back = next < first;
            self.page = next;
        }
        if self.spread_layout.has_turns() {
            ctx.request_repaint();
        }
    }

    // Page indices count images only; a video at the boundary takes precedence
    // over the next image. Avoid cloning the entire folder on every turn.
    fn adjacent_video(&self, page: usize, forward: bool) -> Option<PathBuf> {
        let Book::Folder { files } = self.book.as_ref()? else {
            return None;
        };
        if !self.spread_layout.video_at(page + usize::from(forward)) {
            return None;
        }
        let path = files.get(page)?;
        let pos = self
            .folder_media
            .iter()
            .position(|entry| entry.path == *path)?;
        let index = if forward {
            pos + 1
        } else {
            pos.checked_sub(1)?
        };
        let video = self.folder_media.get(index)?;
        (video.kind == EntryKind::Video).then(|| video.path.clone())
    }

    fn requested_group(
        &mut self,
        ctx: &egui::Context,
        forward: bool,
        manual: bool,
    ) -> Option<(usize, usize)> {
        if !self.spread_layout.has_turns() {
            if let Some(group) = self.turn_group(ctx) {
                return Some(group);
            }
        }
        if manual && self.book.is_some() {
            self.spread_layout.defer_turn(forward);
        }
        None
    }

    fn go_next(&mut self, ctx: &egui::Context, manual: bool) {
        let Some((_, last)) = self.requested_group(ctx, true, manual) else {
            return;
        };
        if let Some(path) = self.adjacent_video(last, true) {
            self.open_video(path);
        } else if last + 1 < self.book_len() {
            self.seek_page(last + 1);
        } else {
            self.switch_book(true, manual);
        }
    }

    fn keyboard_turn(&mut self, ctx: &egui::Context, forward: bool, presses: usize) {
        let generation = self.page_gen.load(SeqCst);
        if forward {
            self.go_next(ctx, true);
        } else {
            self.go_prev(ctx);
        }
        // Multiple key repeats may arrive in one update. Only the first
        // may cross a book boundary, and only via explicit input.
        if presses > 1
            && self.spread
            && !self.continuous_reading
            && self.page_gen.load(SeqCst) == generation
        {
            for _ in 1..presses {
                self.spread_layout.defer_turn(forward);
            }
            ctx.request_repaint();
        }
    }

    /// PageUp/PageDown move by content pages, then the display layer aligns the
    /// destination to the relevant spread. Large jumps stay within this book.
    fn jump_pages(&mut self, forward: bool, count: usize) {
        let len = self.book_len();
        if len == 0 {
            return;
        }
        let last = len - 1;
        let page = if forward {
            self.page.saturating_add(count).min(last)
        } else {
            self.page.saturating_sub(count)
        };
        self.jump_to_page(page);
    }

    fn go_prev(&mut self, ctx: &egui::Context) {
        let Some((first, _)) = self.requested_group(ctx, false, true) else {
            return;
        };
        if let Some(path) = self.adjacent_video(first, false) {
            self.open_video(path);
        } else if first > 0 {
            // Resolve the group containing the immediately preceding page.
            self.seek_page(first - 1);
            self.prefetch_back = true;
        } else {
            self.switch_book(false, true);
        }
    }

    /// 和目前這本同層的所有「書」（依目前排序）：
    /// 壓縮檔 → 同資料夾內的壓縮檔；資料夾 → 上層資料夾內的其他子資料夾
    fn sibling_books(&self, cur: &Path) -> Vec<PathBuf> {
        let parent = match cur.parent() {
            Some(p) if p.as_os_str().is_empty() => Path::new("."),
            Some(p) => p,
            None => return Vec::new(),
        };
        if cur.is_dir() {
            let Ok(rd) = std::fs::read_dir(parent) else {
                return Vec::new();
            };
            let mut dirs: Vec<(String, SystemTime, PathBuf)> = rd
                .flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false) && !is_hidden(e))
                .map(|e| {
                    let modified = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH);
                    (
                        e.file_name().to_string_lossy().to_string(),
                        modified,
                        e.path(),
                    )
                })
                .collect();
            let spec = self.sort;
            dirs.sort_by(|a, b| {
                let ord = match spec.key {
                    SortKey::Modified => a.1.cmp(&b.1).then_with(|| natural_cmp(&a.0, &b.0)),
                    SortKey::Size => natural_cmp(&a.0, &b.0),
                    _ => natural_cmp(&a.0, &b.0),
                };
                if spec.asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
            dirs.into_iter().map(|d| d.2).collect()
        } else {
            let mut v: Vec<FileEntry> = scan_dir(parent)
                .into_iter()
                .filter(|e| {
                    matches!(
                        e.kind,
                        EntryKind::Archive | EntryKind::Pdf | EntryKind::Video
                    )
                })
                .collect();
            sort_entries(&mut v, self.sort);
            v.into_iter().map(|e| e.path).collect()
        }
    }

    /// 讀完一本再按下一頁 → 開下一本（從第一頁）；
    /// 在第一頁按上一頁 → 開上一本（同樣從第一頁）。空書會自動跳過。
    fn switch_book(&mut self, forward: bool, manual: bool) {
        // 避免按住按鍵時連續跳過好幾本
        if let Some(t) = self.last_switch {
            if t.elapsed() < Duration::from_millis(500) {
                return;
            }
        }
        self.last_switch = Some(Instant::now());
        self.cancel_pending_finish();

        let Some(cur) = self.book_path.clone() else {
            return;
        };
        let list = self.sibling_books(&cur);
        let Some(pos) = list.iter().position(|p| p.file_name() == cur.file_name()) else {
            return;
        };
        let candidates: Vec<PathBuf> = if forward {
            list[pos + 1..].to_vec()
        } else {
            list[..pos].iter().rev().cloned().collect()
        };
        let finish = forward
            && manual
            && self.reading_round.finished(self.page)
            && !matches!(&self.book, Some(Book::Stream { reader, .. }) if !reader.healthy());

        self.open_sibling(candidates.into_iter(), forward, finish);
    }

    fn open_sibling(
        &mut self,
        mut candidates: std::vec::IntoIter<PathBuf>,
        forward: bool,
        mut finish: bool,
    ) {
        let start = NavStart::First;
        while let Some(cand) = candidates.next() {
            if cand
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
            {
                self.open_video(cand);
                return;
            }
            if cand
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                self.nav_start = Some(start);
                self.start_open_pdf(cand);
                return;
            }
            if let Some(kind) = detect_archive(&cand) {
                self.arm_finish(finish, cand.clone());
                self.nav_start = Some(start);
                self.start_archive(cand, kind);
                if kind == ArcKind::Zip && !candidates.as_slice().is_empty() {
                    if let Some(loading) = &mut self.loading {
                        loading.remaining = Some((forward, candidates));
                    }
                }
                return;
            }
            let source = self.archive_snapshot(&cand);
            if let Ok((book, effective, _)) = Book::open(&cand, self.sort) {
                self.arm_finish(finish, effective.clone());
                self.nav_start = Some(start);
                self.loading = None;
                self.install_book(book, effective, None, source);
                return;
            }
            finish = false;
        }

        let msg = if forward {
            "已經是最後一個，沒有下一個檔案 / 資料夾了"
        } else {
            "已經是第一個，沒有上一個檔案 / 資料夾了"
        };
        self.notice = Some((msg.to_string(), Instant::now()));
    }

    fn arm_finish(&mut self, finish: bool, destination: PathBuf) {
        if finish {
            self.pending_finish = self
                .reading_round
                .source
                .take()
                .map(|source| PendingFinish {
                    action: self.state.finish_action,
                    source,
                    destination,
                });
        }
    }

    fn cancel_pending_finish(&mut self) {
        if let Some(pending) = self.pending_finish.take() {
            if self.book_path.as_deref().and_then(work_key).as_ref() == Some(&pending.source.path) {
                self.reading_round.source = Some(pending.source);
            }
        }
    }

    fn confirm_finish(&mut self, ctx: &egui::Context) {
        if self.loading.is_some() {
            return;
        }
        let Some(pending) = self.pending_finish.take() else {
            return;
        };
        if self.book_path.as_ref() != Some(&pending.destination)
            || matches!(&self.book, Some(Book::Stream { reader, .. }) if !reader.healthy())
            || self.state.finish_action != pending.action
            || pending.source.is_same_work(&pending.destination)
        {
            return;
        }
        match pending.action {
            FinishAction::None => {}
            FinishAction::MarkRead => {
                if pending.source.unchanged() {
                    let stamp = pending.source.stamp();
                    let path = pending.source.path;
                    self.validated_read.insert(path.clone());
                    self.state.read_works.insert(path, stamp);
                    self.state.save();
                }
            }
            FinishAction::Recycle => {
                if self.recycle_result.is_some() {
                    self.show_recycle_error("A Recycle Bin operation is already running.");
                    return;
                }
                let (tx, rx) = mpsc::channel();
                let ctx = ctx.clone();
                self.recycle_result = Some(rx);
                std::thread::spawn(move || {
                    let path = pending.source.path.clone();
                    let result = pending.source.recycle();
                    let _ = tx.send((path, result));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn poll_recycle(&mut self) {
        let Some(result) = &self.recycle_result else {
            return;
        };
        match result.try_recv() {
            Ok((path, result)) => {
                self.recycle_result = None;
                match result {
                    Ok(()) => {
                        // The old book can be reopened while the system trash
                        // operation is pending. Drop its live index before cleanup.
                        if self.book_path.as_deref().and_then(work_key).as_ref() == Some(&path) {
                            self.close_book();
                        }
                        self.state.forget_recycled_work(&path);
                        self.validated_read.remove(&path);
                        self.state.save();
                        if let Some(name) = path.file_name() {
                            TreeNode::prune_recycled(&mut self.tree_roots, name);
                        }
                        if self.browse_dir.as_deref().is_some_and(path_is_missing) {
                            self.go_up_dir();
                        } else {
                            self.refresh();
                        }
                        let message = tr(self.state.language, "已移到回收桶");
                        self.notice = Some((message.to_owned(), Instant::now()));
                    }
                    Err(error) => self.show_recycle_error(&error),
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.recycle_result = None;
                self.show_recycle_error("The Recycle Bin operation ended unexpectedly.");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    fn show_recycle_error(&mut self, error: &str) {
        let label = tr(self.state.language, "無法移到回收桶");
        self.notice = Some((format!("{label}：{error}"), Instant::now()));
    }

    fn change_finish_action(&mut self, action: FinishAction) {
        self.cancel_pending_finish();
        self.state.finish_action = action;
        self.reading_round = ReadingRound::default();
        self.state.save();
        if self.loading.is_none()
            && matches!(
                self.book,
                Some(
                    Book::Folder { .. }
                        | Book::Zip { .. }
                        | Book::Stream { .. }
                        | Book::Extracted { .. }
                )
            )
        {
            if let Some(path) = self.book_path.clone() {
                self.open_path(path);
            }
        } else if let Some(loading) = &mut self.loading {
            loading.source = None;
        }
    }

    /// 在縮圖預覽模式下，切換到目前資料夾的上一個或下一個同層資料夾。
    fn switch_browse_folder(&mut self, forward: bool) {
        let Some(cur) = self.browse_dir.clone() else {
            return;
        };
        let siblings = self.sibling_books(&cur);
        let cur_name = cur.file_name();
        let Some(pos) = siblings
            .iter()
            .position(|path| path == &cur || path.file_name() == cur_name)
        else {
            return;
        };
        let next = if forward {
            siblings.get(pos + 1)
        } else {
            pos.checked_sub(1).and_then(|i| siblings.get(i))
        };
        if let Some(next) = next {
            self.browse_to(next.clone());
            self.scroll_to_selected = false;
        } else {
            let msg = if forward {
                "已經是最後一個，沒有下一個資料夾了"
            } else {
                "已經是第一個，沒有上一個資料夾了"
            };
            self.notice = Some((msg.to_string(), Instant::now()));
        }
    }

    fn go_first(&mut self) {
        self.jump_to_page(0);
    }

    fn go_last(&mut self) {
        self.jump_to_page(self.book_len().saturating_sub(1));
    }

    // ── 右側：縮圖瀏覽 ──

    fn schedule_thumbnails(&mut self, visible: std::ops::Range<usize>) {
        let lookahead = visible
            .len()
            .min(THUMB_QUEUE_MAX.saturating_sub(visible.len()));
        let window = visible.start..(visible.end + lookahead).min(self.entries.len());
        let gen = self.thumb_gen.load(SeqCst);
        let mut jobs = Vec::new();
        for index in window.clone() {
            let entry = &self.entries[index];
            if self.thumbs.contains_key(&entry.path) {
                continue;
            }
            self.thumbs.insert(entry.path.clone(), Thumb::Pending);
            jobs.push(ThumbJob {
                path: entry.path.clone(),
                gen,
                index,
                read_mark: if self.state.read_works.is_empty() {
                    None
                } else {
                    work_key(&entry.path).and_then(|key| {
                        let stamp = *self.state.read_works.get(&key)?;
                        Some((key, stamp, entry.kind))
                    })
                },
            });
        }

        for dropped in self.job_queue.schedule(gen, window.clone(), jobs) {
            self.thumbs.remove(&dropped.path);
        }

        if self.thumbs.len() > THUMB_CACHE_MAX {
            let keep: HashSet<_> = self.entries[window]
                .iter()
                .map(|entry| &entry.path)
                .collect();
            self.thumbs
                .retain(|path, thumb| matches!(thumb, Thumb::Pending) || keep.contains(path));
        }
    }

    fn thumbnail_breadcrumbs(
        ui: &mut egui::Ui,
        crumbs: &[(String, PathBuf)],
        full_path: &str,
        actions: &mut Vec<UiAction>,
    ) {
        ui.spacing_mut().item_spacing.x = 3.0;
        let width = ui.available_width();
        let font = egui::TextStyle::Small.resolve(ui.style());
        let separator =
            ui.painter()
                .layout_no_wrap("›".to_owned(), font.clone(), theme::TEXT_MUTED);
        let ellipsis = ui
            .painter()
            .layout_no_wrap("…".to_owned(), font, theme::TEXT_MUTED);
        let separator_width = separator.size().x.ceil() + 2.0 * ui.spacing().item_spacing.x;
        let ellipsis_width = ellipsis.size().x.ceil();
        let padding = 2.0 * ui.spacing().button_padding.x;
        let count = crumbs.len();
        let max_visible = if width < 260.0 { 2 } else { 4 };
        let collapsed = count > max_visible;
        let mut indices: Vec<Option<usize>> = if collapsed {
            let tail_start = count + 1 - max_visible;
            [Some(0), None]
                .into_iter()
                .chain((tail_start..count).map(Some))
                .collect()
        } else {
            (0..count).map(Some).collect()
        };
        let mut buttons_left = count.min(max_visible);
        let mut button_budget = width - separator_width * (indices.len() - 1) as f32;
        if collapsed {
            button_budget -= ellipsis_width;
        }
        if button_budget < (padding + ellipsis_width) * buttons_left as f32 {
            indices = vec![Some(count - 1)];
            buttons_left = 1;
            button_budget = width;
        }

        for (position, index) in indices.into_iter().enumerate() {
            if position > 0 {
                ui.label(separator.clone());
            }
            let Some(index) = index else {
                ui.label(ellipsis.clone()).on_hover_text(full_path);
                continue;
            };
            let (label, target) = &crumbs[index];
            let is_current = index == count - 1;
            let button =
                egui::Button::new(egui::RichText::new(label).size(12.5).color(if is_current {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                }))
                .truncate()
                .fill(if is_current {
                    theme::SURFACE_CONTROL
                } else {
                    egui::Color32::TRANSPARENT
                })
                .stroke(egui::Stroke::NONE)
                .rounding(egui::Rounding::same(4.0));
            let max_width = (button_budget / buttons_left as f32).floor();
            let response = ui
                .allocate_ui_with_layout(egui::vec2(max_width, 22.0), *ui.layout(), |ui| {
                    ui.add(button)
                })
                .inner
                .on_hover_text(full_path);
            button_budget -= response.rect.width();
            buttons_left -= 1;
            if !is_current && response.clicked() {
                actions.push(UiAction::Browse(target.clone()));
            }
        }
    }

    fn thumbs_ui(
        &mut self,
        ui: &mut egui::Ui,
        actions: &mut Vec<UiAction>,
        restoring_preview: bool,
    ) {
        let crumbs = self
            .browse_dir
            .as_deref()
            .map(theme::path_breadcrumbs)
            .unwrap_or_default();
        let full_dir_text = self
            .browse_dir
            .as_ref()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        egui::Frame::none()
            .fill(egui::Color32::from_rgba_unmultiplied(255, 255, 255, 4))
            .inner_margin(egui::Margin::symmetric(10.0, 5.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let width = ui.available_width();
                    let spacing = ui.spacing().item_spacing.x;
                    let slider_width = (width * 0.5).clamp(40.0, 96.0).min(width);
                    let slider_label_text = tr(self.state.language, "縮圖大小");
                    let slider_label = ui.painter().layout_no_wrap(
                        slider_label_text.to_owned(),
                        egui::TextStyle::Small.resolve(ui.style()),
                        theme::TEXT_SECONDARY,
                    );
                    let label_width = slider_label.size().x.ceil() + spacing;
                    let mut crumb_budget = (width - slider_width - spacing).max(0.0);
                    let show_label = crumb_budget - label_width >= 90.0;
                    if show_label {
                        crumb_budget -= label_width;
                    }
                    if !crumbs.is_empty() && crumb_budget >= 32.0 {
                        ui.allocate_ui_with_layout(
                            egui::vec2(crumb_budget, 22.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(crumb_budget);
                                Self::thumbnail_breadcrumbs(ui, &crumbs, &full_dir_text, actions);
                            },
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().slider_width = slider_width;
                        ui.add(
                            egui::Slider::new(&mut self.thumb_size, 100.0..=240.0)
                                .show_value(false),
                        )
                        .on_hover_text(slider_label_text);
                        if show_label {
                            ui.label(slider_label);
                        }
                    });
                });
            });
        ui.painter().line_segment(
            [
                egui::pos2(ui.min_rect().left(), ui.cursor().top()),
                egui::pos2(ui.max_rect().right(), ui.cursor().top()),
            ],
            egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE),
        );
        ui.add_space(6.0);

        if self.entries.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(tr(
                    self.state.language,
                    "這個資料夾裡沒有支援的圖片或壓縮檔",
                ));
            });
            return;
        }

        let compact = self.state.thumbnail_mode == ThumbnailMode::Compact;
        let box_h = self.thumb_size * 0.75;
        let (cell_w, cell_h, image_inset, label_gap) = if compact {
            (box_h * 0.75 + 6.0, box_h + 24.0, egui::vec2(3.0, 3.0), 2.0)
        } else {
            (
                self.thumb_size + 24.0,
                box_h + 76.0,
                egui::vec2(8.0, 6.0),
                4.0,
            )
        };
        let n = self.entries.len();
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

        let previous_style = apply_page_scrollbar_style(ui);
        let viewport_size = ui.available_size();
        let scrollbar_width = if compact {
            ui.spacing().scroll.allocated_width()
        } else {
            0.0
        };
        let (cols, rows) = thumbnail_grid_size(
            n,
            viewport_size,
            egui::vec2(cell_w, cell_h),
            scrollbar_width,
        );
        let mut area = egui::ScrollArea::vertical().id_salt(THUMB_GRID_SCROLL);
        if std::mem::take(&mut self.restore_thumb_on_return) {
            if let Some(selected) = self.selected_thumb.filter(|&index| index < n) {
                let top = (selected / cols) as f32 * cell_h;
                let previous = self
                    .thumb_scroll
                    .as_ref()
                    .map_or(0.0, |scroll| scroll.inner.y);
                let preserve_partial = cols == self.thumb_cols
                    && self.thumb_scroll.as_ref().is_some_and(|scroll| {
                        (scroll.inner_rect.height() - viewport_size.y).abs() < 1.0
                    });
                let grid_height = rows as f32 * cell_h;
                let offset = restore_thumbnail_offset(
                    previous,
                    viewport_size.y,
                    top..top + cell_h,
                    grid_height,
                    preserve_partial,
                );
                // On the first frame back, use the saved position (or reveal the current page).
                let id = ui.make_persistent_id(egui::Id::new(THUMB_GRID_SCROLL));
                egui::scroll_area::State::default().store(ui.ctx(), id);
                area = area.vertical_scroll_offset(offset);
                if grid_height > viewport_size.y {
                    area = area.scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                    );
                }
            }
        }
        if restoring_preview
            && self
                .thumb_scroll
                .as_ref()
                .is_some_and(|scroll| scroll.content_size.y > scroll.inner_rect.height())
        {
            // The reset scroll state forgets the bar was visible. Reserve its width on return.
            area =
                area.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
        }
        let scroll = area
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                // Keep the row count stable while the compact grid's scrollbar animates.
                let (avail_w, cell_w) = if compact {
                    let width = ui.available_width();
                    (width, cell_w.min((width / cols as f32).max(1.0)))
                } else {
                    (viewport_size.x, cell_w)
                };
                self.thumb_cols = cols;
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(avail_w, rows as f32 * cell_h),
                    egui::Sense::hover(),
                );
                // 用鍵盤移動選取時，捲動到選到的那一格
                if self.scroll_to_selected {
                    self.scroll_to_selected = false;
                    if let Some(sidx) = self.selected_thumb {
                        let target = egui::Rect::from_min_size(
                            rect.min
                                + egui::vec2(
                                    (sidx % cols) as f32 * cell_w,
                                    (sidx / cols) as f32 * cell_h,
                                ),
                            egui::vec2(cell_w, cell_h),
                        );
                        ui.scroll_to_rect(target, None);
                        ui.ctx().request_repaint();
                    }
                }
                let first = (viewport.min.y / cell_h).floor().max(0.0) as usize;
                let last = ((viewport.max.y / cell_h).ceil().max(0.0) as usize).min(rows);
                self.schedule_thumbnails((first * cols).min(n)..(last * cols).min(n));
                let painter = ui.painter().clone();

                for row in first..last {
                    for col in 0..cols {
                        let idx = row * cols + col;
                        if idx >= n {
                            break;
                        }
                        let cell = egui::Rect::from_min_size(
                            rect.min + egui::vec2(col as f32 * cell_w, row as f32 * cell_h),
                            egui::vec2(cell_w, cell_h),
                        );
                        let path = self.entries[idx].path.clone();

                        let resp =
                            ui.interact(cell, ui.id().with(("thumb", idx)), egui::Sense::click());
                        let selected = self.selected_thumb == Some(idx);
                        if !compact {
                            let card = cell.shrink(3.0);
                            if selected {
                                painter.rect_filled(
                                    card,
                                    theme::ROUNDING_CARD,
                                    theme::accent_soft(),
                                );
                                painter.rect_stroke(
                                    card,
                                    theme::ROUNDING_CARD,
                                    egui::Stroke::new(1.5_f32, theme::ACCENT),
                                );
                            } else if resp.hovered() {
                                painter.rect_filled(
                                    card,
                                    theme::ROUNDING_CARD,
                                    theme::SURFACE_HOVER,
                                );
                                painter.rect_stroke(
                                    card,
                                    theme::ROUNDING_CARD,
                                    egui::Stroke::new(1.0_f32, theme::BORDER_STRONG),
                                );
                            } else {
                                painter.rect_filled(
                                    card,
                                    theme::ROUNDING_CARD,
                                    theme::SURFACE_CARD,
                                );
                                painter.rect_stroke(
                                    card,
                                    theme::ROUNDING_CARD,
                                    egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE),
                                );
                            }
                        } else if resp.hovered() {
                            painter.rect_filled(cell.shrink(1.0), 4.0, theme::SURFACE_HOVER);
                        }

                        let area = egui::Rect::from_min_size(
                            cell.min + image_inset,
                            egui::vec2((cell_w - image_inset.x * 2.0).max(1.0), box_h),
                        );
                        let is_folder = self.entries[idx].kind == EntryKind::Folder;
                        let img_area = if is_folder {
                            // 資料夾：低飽和暗金耳框，不搶過內部封面縮圖
                            let body = egui::Rect::from_min_max(
                                area.min + egui::vec2(0.0, 10.0),
                                area.max,
                            );
                            let tab = egui::Rect::from_min_size(
                                area.min,
                                egui::vec2(area.width() * 0.38, 14.0),
                            );
                            let border = egui::Stroke::new(1.0_f32, theme::folder_border());
                            painter.rect_filled(tab, 4.0, theme::FOLDER_TAB);
                            painter.rect_stroke(tab, 4.0, border);
                            painter.rect_filled(body, 6.0, theme::FOLDER_BG);
                            painter.rect_stroke(body, 6.0, border);
                            body.shrink(6.0)
                        } else {
                            if !compact {
                                painter.rect_filled(area, 5.0, theme::CANVAS_READ);
                            }
                            area.shrink(if compact { 0.0 } else { 3.0 })
                        };
                        match self.thumbs.get(&path) {
                            Some(Thumb::Ready(tex)) => {
                                let ts = tex.size_vec2();
                                let s = (img_area.width() / ts.x).min(img_area.height() / ts.y);
                                let r = egui::Rect::from_center_size(img_area.center(), ts * s);
                                painter.image(tex.id(), r, uv, egui::Color32::WHITE);
                            }
                            other => {
                                if !is_folder {
                                    painter.rect_filled(
                                        area.shrink(4.0),
                                        theme::ROUNDING_CONTROL,
                                        theme::SURFACE_CARD,
                                    );
                                    let label = match other {
                                        Some(Thumb::Pending) => "…".to_string(),
                                        _ => self.entries[idx].ext.to_uppercase(),
                                    };
                                    painter.text(
                                        area.center(),
                                        egui::Align2::CENTER_CENTER,
                                        label,
                                        egui::FontId::proportional(16.0),
                                        theme::TEXT_MUTED,
                                    );
                                }
                            }
                        }
                        if !compact {
                            let badge = if is_folder {
                                Some((
                                    tr(self.state.language, "資料夾").to_owned(),
                                    theme::FOLDER_ACCENT,
                                ))
                            } else {
                                match self.entries[idx].kind {
                                    EntryKind::Archive => Some((
                                        self.entries[idx].ext.to_uppercase(),
                                        theme::BADGE_ARCHIVE,
                                    )),
                                    EntryKind::Pdf => Some(("PDF".to_owned(), theme::BADGE_PDF)),
                                    EntryKind::Video => Some((
                                        self.entries[idx].ext.to_uppercase(),
                                        theme::BADGE_VIDEO,
                                    )),
                                    EntryKind::Image | EntryKind::Folder => None,
                                }
                            };
                            if let Some((text, fg)) = badge.filter(|(t, _)| !t.is_empty()) {
                                let pad = egui::vec2(5.0, 2.0);
                                let galley = painter.layout_no_wrap(
                                    text,
                                    egui::FontId::proportional(10.5),
                                    fg,
                                );
                                let bsize = galley.size() + pad * 2.0;
                                let corner =
                                    egui::pos2(area.left() + 5.0, area.bottom() - bsize.y - 5.0);
                                let brect = egui::Rect::from_min_size(corner, bsize);
                                painter.rect_filled(brect, 4.0, theme::badge_bg());
                                painter.rect_stroke(
                                    brect,
                                    4.0,
                                    egui::Stroke::new(1.0_f32, theme::badge_border()),
                                );
                                painter.galley(corner + pad, galley, fg);
                            }
                        }
                        if !self.validated_read.is_empty() {
                            if let Some(key) =
                                work_key(&path).filter(|key| self.validated_read.contains(key))
                            {
                                let lang = self.state.language;
                                let padding = egui::vec2(6.0, 2.5);
                                let galley = painter.layout_no_wrap(
                                    tr(lang, "已讀").to_owned(),
                                    egui::FontId::proportional(11.0),
                                    theme::READ_BADGE_TEXT,
                                );
                                let size = galley.size() + padding * 2.0;
                                let corner = area.right_top() + egui::vec2(-size.x - 5.0, 5.0);
                                let badge_rect = egui::Rect::from_min_size(corner, size);
                                painter.rect_filled(badge_rect, 4.0, theme::read_badge_bg());
                                painter.rect_stroke(
                                    badge_rect,
                                    4.0,
                                    egui::Stroke::new(1.0_f32, theme::read_badge_border()),
                                );
                                painter.galley(corner + padding, galley, theme::READ_BADGE_TEXT);
                                resp.context_menu(|ui| {
                                    if ui.button(tr(lang, "取消已讀")).clicked() {
                                        self.validated_read.remove(&key);
                                        self.state.read_works.remove(&key);
                                        self.state.save();
                                        ui.close_menu();
                                    }
                                });
                            }
                        }
                        if compact && selected {
                            painter.rect_stroke(
                                area.expand(1.0),
                                4.0,
                                egui::Stroke::new(1.5_f32, theme::ACCENT),
                            );
                        }
                        let label_rect = egui::Rect::from_min_max(
                            egui::pos2(cell.left() + 7.0, area.bottom() + label_gap),
                            egui::pos2(cell.right() - 7.0, cell.bottom() - 4.0),
                        );
                        let max_rows = if compact { 1 } else { 3 };
                        let entry = &self.entries[idx];
                        Self::paint_thumbnail_label(
                            &painter.with_clip_rect(cell),
                            label_rect,
                            &display_name(&entry.name),
                            selected,
                            max_rows,
                        );

                        let clicked = resp.clicked();
                        let dbl = resp.double_clicked();
                        let _ = resp.on_hover_ui(|ui| {
                            ui.label(format_entry_info(entry));
                        });
                        if dbl {
                            actions.push(UiAction::Open(path));
                        } else if clicked {
                            self.selected_thumb = if self.selected_thumb == Some(idx) {
                                None
                            } else {
                                Some(idx)
                            };
                        }
                    }
                }
                viewport.min.to_vec2()
            });
        self.thumb_scroll = Some(scroll);
        restore_ui_style(ui, previous_style);
    }

    // ── 左側：檔案清單 ──

    fn paint_thumbnail_label(
        painter: &egui::Painter,
        rect: egui::Rect,
        name: &str,
        selected: bool,
        max_rows: usize,
    ) {
        if !rect.is_positive() {
            return;
        }
        let color = if selected {
            egui::Color32::WHITE
        } else {
            theme::TEXT_PRIMARY
        };
        let font_id = egui::FontId::proportional(12.5);
        let mut job = egui::text::LayoutJob::default();
        job.append(name, 0.0, egui::TextFormat::simple(font_id, color));
        job.halign = egui::Align::Center;
        job.wrap.max_width = rect.width().max(12.0);
        job.wrap.max_rows = max_rows;
        job.wrap.break_anywhere = true;
        job.wrap.overflow_character = Some('…');
        let galley = painter.layout_job(job);
        let text_origin = egui::pos2(rect.center().x, rect.top());
        painter.galley(text_origin, galley, color);
    }

    fn filtered_dir_indices(&self) -> Vec<usize> {
        let query = self.search_query.trim().to_lowercase();
        if query.is_empty() {
            return (0..self.entries.len()).collect();
        }
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.name.to_lowercase().contains(&query).then_some(i))
            .collect()
    }

    fn filtered_archive_indices(&mut self) -> Vec<usize> {
        let n = self.book_len();
        let query = self.search_query.trim().to_lowercase();
        if query.is_empty() {
            // 沒有搜尋條件：不必比對檔名（壓縮檔可能有上萬張，每一幀都複製字串、轉小寫比對很浪費）
            return (0..n).collect();
        }
        let book_id = self.page_gen.load(SeqCst);
        if let Some((q, g, v)) = &self.archive_filter {
            if *g == book_id && *q == query {
                return v.clone();
            }
        }
        let found: Vec<usize> = match self.book.as_ref() {
            Some(b) => (0..n)
                .filter(|&i| b.name(i).to_lowercase().contains(&query))
                .collect(),
            None => Vec::new(),
        };
        self.archive_filter = Some((query, book_id, found.clone()));
        found
    }

    fn file_list_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<UiAction>) {
        let in_archive = matches!(
            self.book,
            Some(Book::Zip { .. } | Book::Stream { .. } | Book::Extracted { .. })
        );
        let total_items = if in_archive {
            self.book_len()
        } else {
            self.entries.len()
        };
        let mut filtered = if in_archive {
            self.filtered_archive_indices()
        } else {
            self.filtered_dir_indices()
        };

        let search_id = egui::Id::new(SEARCH_BOX_ID);
        let search_focused = ui.ctx().memory(|m| m.has_focus(search_id));
        let has_query = !self.search_query.is_empty();
        let has_trimmed_query = !self.search_query.trim().is_empty();
        let count_text = has_trimmed_query.then(|| format!("{}/{}", filtered.len(), total_items));

        let mut query_changed = false;
        egui::Frame::none()
            .fill(theme::SURFACE_INPUT)
            .stroke(egui::Stroke::new(
                1.0_f32,
                if search_focused {
                    theme::ACCENT
                } else {
                    theme::BORDER_CONTROL
                },
            ))
            .rounding(egui::Rounding::same(theme::ROUNDING_CONTROL))
            .inner_margin(egui::Margin::symmetric(6.0, 2.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let (icon_rect, _) =
                        ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::hover());
                    icons::paint_control_icon(
                        ui.painter(),
                        icon_rect,
                        icons::ControlIcon::Magnifier,
                        if search_focused {
                            theme::ACCENT_TEXT
                        } else {
                            theme::TEXT_MUTED
                        },
                    );

                    let avail = ui.available_width();
                    let clear_reserve = if has_query { 22.0 } else { 0.0 };
                    let count_galley = count_text.as_ref().map(|text| {
                        ui.painter().layout_no_wrap(
                            text.clone(),
                            egui::FontId::monospace(11.0),
                            theme::TEXT_MUTED,
                        )
                    });
                    let count_w = count_galley
                        .as_ref()
                        .map_or(0.0, |g| g.size().x.ceil() + 4.0);
                    let show_count =
                        count_galley.is_some() && avail - clear_reserve - count_w >= 64.0;
                    let right_reserve = clear_reserve + if show_count { count_w } else { 0.0 };
                    let edit_width = (avail - right_reserve).max(40.0);

                    let edit_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .frame(false)
                            // `desired_width` excludes the text edit's own margins.
                            .margin(egui::Margin::symmetric(0.0, 2.0))
                            .id(search_id)
                            .hint_text(tr(self.state.language, "搜尋檔案…"))
                            .desired_width(edit_width)
                            .clip_text(true),
                    );
                    query_changed |= edit_resp.changed();

                    if show_count {
                        if let Some(galley) = count_galley {
                            ui.label(galley);
                        }
                    }
                    if has_query {
                        let clear_resp = ui.add_sized(
                            egui::vec2(18.0, 18.0),
                            egui::Button::new(
                                egui::RichText::new("×")
                                    .size(13.0)
                                    .color(theme::TEXT_SECONDARY),
                            )
                            .frame(false),
                        );
                        icons::show_control_keyboard_focus(
                            ui,
                            &clear_resp,
                            theme::ROUNDING_CONTROL,
                        );
                        if clear_resp.clicked() {
                            self.search_query.clear();
                            query_changed = true;
                        }
                    }
                });
            });

        if query_changed {
            ui.ctx().request_repaint();
            filtered = if in_archive {
                self.filtered_archive_indices()
            } else {
                self.filtered_dir_indices()
            };
        }

        if in_archive {
            ui.label(
                egui::RichText::new(tr(self.state.language, "壓縮檔內容（點選跳到該頁）"))
                    .color(theme::TEXT_SECONDARY),
            );
            self.archive_list_ui(ui, &filtered, actions);
        } else {
            self.dir_list_ui(ui, &filtered, actions);
        }
    }

    fn sidebar_list_row(
        ui: &mut egui::Ui,
        row_h: f32,
        kind: EntryKind,
        label: &str,
        selected: bool,
        muted: bool,
    ) -> egui::Response {
        let width = ui.available_width().max(24.0);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            if selected {
                painter.rect_filled(rect, theme::ROUNDING_CONTROL, theme::accent_soft());
                let indicator = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 1.0, rect.top() + 3.0),
                    egui::pos2(rect.left() + 4.0, rect.bottom() - 3.0),
                );
                painter.rect_filled(indicator, 1.5, theme::ACCENT);
            } else if response.hovered() {
                painter.rect_filled(rect, theme::ROUNDING_CONTROL, theme::SURFACE_HOVER);
            }
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 16.0, rect.center().y),
                egui::vec2(16.0, 16.0),
            );
            icons::paint_entry_icon(painter, icon_rect, kind);
            let text_left = rect.left() + 28.0;
            let max_text_w = (rect.right() - text_left - 6.0).max(12.0);
            let color = if selected {
                egui::Color32::WHITE
            } else if muted {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_PRIMARY
            };
            let font_id = egui::TextStyle::Body.resolve(ui.style());
            let mut job =
                egui::text::LayoutJob::simple(label.to_owned(), font_id, color, max_text_w);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            job.wrap.overflow_character = Some('…');
            let galley = painter.layout_job(job);
            let text_pos = egui::pos2(text_left, rect.center().y - galley.size().y * 0.5);
            painter.with_clip_rect(rect).galley(text_pos, galley, color);
        }
        response
    }

    /// 目前資料夾裡的圖片 / 壓縮檔 / 子資料夾
    fn dir_list_ui(&mut self, ui: &mut egui::Ui, filtered: &[usize], actions: &mut Vec<UiAction>) {
        let parent = self
            .browse_dir
            .as_ref()
            .and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let has_parent = parent.is_some();
        let offset = has_parent as usize;
        let total = filtered.len() + offset;
        let row_h = (ui.text_style_height(&egui::TextStyle::Body) + 6.0).max(24.0);
        let current_file: Option<PathBuf> = match (&self.book, &self.book_path) {
            (Some(Book::Folder { files }), _) => files.get(self.page).cloned(),
            (Some(_), Some(p)) | (None, Some(p))
                if self.video_player.is_some() || self.book.is_some() =>
            {
                Some(p.clone())
            }
            _ => None,
        };

        // 目前這一張換了（例如用鍵盤翻頁）就捲動清單，讓它維持在可見範圍
        let cur_row = current_file
            .as_ref()
            .and_then(|c| self.entries.iter().position(|e| &e.path == c))
            .map(|i| i + offset);
        let row_spacing = 2.0;
        let row_pitch = row_h + row_spacing;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = row_spacing;
            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
            if let Some(r) = cur_row {
                if self.list_seen != r {
                    area = area.vertical_scroll_offset(
                        (r as f32 * row_pitch - ui.available_height() / 2.0).max(0.0),
                    );
                    self.list_seen = r;
                }
            }

            area.show_rows(ui, row_h, total, |ui, range| {
                for row in range {
                    if has_parent && row == 0 {
                        let resp =
                            Self::sidebar_list_row(ui, row_h, EntryKind::Folder, "..", false, true);
                        if resp.clicked() {
                            if let Some(p) = &parent {
                                actions.push(UiAction::Browse(p.clone()));
                            }
                        }
                        continue;
                    }
                    let entry_index = filtered[row - offset];
                    let e = &self.entries[entry_index];
                    let selected = current_file.as_ref() == Some(&e.path)
                        || (self.book.is_none()
                            && self.video_player.is_none()
                            && self.loading.is_none()
                            && self.selected_thumb == Some(entry_index));
                    let resp = Self::sidebar_list_row(
                        ui,
                        row_h,
                        e.kind,
                        &display_name(&e.name),
                        selected,
                        false,
                    );
                    let clicked = resp.clicked();
                    let double_clicked = resp.double_clicked();
                    let _ = resp.on_hover_ui(|ui| {
                        ui.label(display_name(&e.name));
                        ui.label(
                            egui::RichText::new(format_entry_info(e))
                                .small()
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
                    if clicked {
                        self.list_seen = row;
                        if self.book.is_none()
                            && self.video_player.is_none()
                            && self.loading.is_none()
                        {
                            self.selected_thumb = Some(entry_index);
                            self.scroll_to_selected = true;
                            if double_clicked {
                                actions.push(UiAction::Open(e.path.clone()));
                            }
                        } else {
                            actions.push(UiAction::Open(e.path.clone()));
                        }
                    }
                }
            });
        });
    }

    /// 目前開啟的壓縮檔裡的檔案
    fn archive_list_ui(
        &mut self,
        ui: &mut egui::Ui,
        filtered: &[usize],
        actions: &mut Vec<UiAction>,
    ) {
        let total = filtered.len() + 1; // 第 0 列是「..」
        let row_h = (ui.text_style_height(&egui::TextStyle::Body) + 6.0).max(24.0);
        let visible_page_row = filtered.iter().position(|&i| i == self.page).map(|i| i + 1);
        let row_spacing = 2.0;
        let row_pitch = row_h + row_spacing;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = row_spacing;
            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
            if let Some(page_row) = visible_page_row.filter(|r| self.list_seen != *r) {
                area = area.vertical_scroll_offset(
                    (page_row as f32 * row_pitch - ui.available_height() / 2.0).max(0.0),
                );
                self.list_seen = page_row;
            }

            area.show_rows(ui, row_h, total, |ui, range| {
                for row in range {
                    if row == 0 {
                        let label = format!(".. ({})", tr(self.state.language, "關閉，回到縮圖"));
                        if Self::sidebar_list_row(ui, row_h, EntryKind::Folder, &label, false, true)
                            .clicked()
                        {
                            actions.push(UiAction::CloseBook);
                        }
                        continue;
                    }
                    let i = filtered[row - 1];
                    let full = self.book.as_ref().map(|b| b.name(i)).unwrap_or_default();
                    let short = full.rsplit(['/', '\\']).next().unwrap_or(&full).to_string();
                    let resp = Self::sidebar_list_row(
                        ui,
                        row_h,
                        EntryKind::Image,
                        &display_name(&short),
                        i == self.page,
                        false,
                    );
                    let clicked = resp.clicked();
                    let _ = resp.on_hover_text(display_name(&full));
                    if clicked {
                        self.list_seen = i;
                        actions.push(UiAction::GotoPage(i));
                    }
                }
            });
        });
    }
}

type PageFrame = (
    usize,
    egui::TextureHandle,
    Option<egui::Vec2>,
    reader_tools::Trim,
);

struct PagePaintOptions {
    scale: f32,
    cover_blank: bool,
    first_page_right: bool,
    magnifier: bool,
    pointer: Option<egui::Pos2>,
    rotation: Rotation,
}

struct PaintPage {
    index: usize,
    texture: egui::TextureId,
    original: egui::TextureId,
    source_width: f32,
    geometry: reader_tools::PageGeometry,
}

const THUMB_GRID_SCROLL: &str = "thumbnail-grid";
const PAGED_READER_SCROLL: &str = "paged-reader";

fn thumbnail_grid_size(
    count: usize,
    viewport: egui::Vec2,
    cell: egui::Vec2,
    scrollbar_width: f32,
) -> (usize, usize) {
    let columns_at_width = |width: f32| ((width / cell.x).floor() as usize).max(1);
    let columns = columns_at_width(viewport.x);
    let rows = count.div_ceil(columns);
    if scrollbar_width > 0.0 && rows as f32 * cell.y > viewport.y {
        let columns = columns_at_width(viewport.x - scrollbar_width);
        (columns, count.div_ceil(columns))
    } else {
        (columns, rows)
    }
}

fn restore_thumbnail_offset(
    previous: f32,
    height: f32,
    target: std::ops::Range<f32>,
    grid_height: f32,
    preserve_partial: bool,
) -> f32 {
    let maximum = (grid_height - height).max(0.0);
    let previous = previous.clamp(0.0, maximum);
    // Keep deliberately clipped thumbnails in place until the viewport reflows.
    if !preserve_partial {
        return previous
            .clamp((target.end - height).min(target.start), target.start)
            .min(maximum);
    }
    if target.end <= previous {
        target.start
    } else if target.start >= previous + height {
        target.start.min(target.end - height).clamp(0.0, maximum)
    } else {
        previous
    }
}

#[cfg(test)]
mod reader_continuity_tests {
    use super::*;

    #[test]
    fn resizing_across_the_compact_scrollbar_threshold_reveals_the_last_tile() {
        let cell = egui::vec2(101.625, 160.0);
        for (height, expected, expected_offset) in [(670.0, (10, 4), 0.0), (638.0, (9, 5), 162.0)] {
            let (cols, rows) = thumbnail_grid_size(40, egui::vec2(1020.0, height), cell, 17.0);
            let tile_top = (39 / cols) as f32 * cell.y;
            assert_eq!((cols, rows), expected);
            assert_eq!(
                restore_thumbnail_offset(
                    0.0,
                    height,
                    tile_top..tile_top + cell.y,
                    rows as f32 * cell.y,
                    false,
                ),
                expected_offset
            );
        }
    }

    #[test]
    fn returning_reuses_the_grid_offset_or_reveals_the_selected_row() {
        assert_eq!(
            restore_thumbnail_offset(400.0, 250.0, 360.0..500.0, 1800.0, true),
            400.0
        );
        assert_eq!(
            restore_thumbnail_offset(400.0, 250.0, 810.0..950.0, 1800.0, true),
            700.0
        );
        assert_eq!(
            restore_thumbnail_offset(400.0, 250.0, 130.0..270.0, 1800.0, true),
            130.0
        );
        assert_eq!(
            restore_thumbnail_offset(900.0, 300.0, 550.0..690.0, 690.0, true),
            390.0
        );
    }

    #[test]
    fn returning_after_reflow_fully_reveals_a_partially_visible_thumbnail() {
        for (preserve_partial, expected) in [(true, 0.0), (false, 154.0)] {
            assert_eq!(
                restore_thumbnail_offset(0.0, 646.0, 640.0..800.0, 800.0, preserve_partial),
                expected
            );
        }
    }

    #[test]
    fn grid_and_paged_reader_keep_separate_scroll_positions() {
        let ctx = egui::Context::default();
        for (salt, force_offset, expected) in [
            (THUMB_GRID_SCROLL, Some(380.0), 380.0),
            (PAGED_READER_SCROLL, Some(70.0), 70.0),
            (THUMB_GRID_SCROLL, None, 380.0),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 320.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut area = egui::ScrollArea::vertical().id_salt(salt);
                        if let Some(offset) = force_offset {
                            area = area.vertical_scroll_offset(offset);
                        }
                        let draw = area.show_viewport(ui, |ui, viewport| {
                            ui.allocate_space(egui::vec2(100.0, 1200.0));
                            viewport.min.y
                        });
                        assert_eq!(draw.inner, expected);
                    });
                },
            );
        }
    }

    #[test]
    fn fractional_spread_join_has_no_gap_or_shading() {
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let mut pages = [0, 1].map(|i| PaintPage {
                index: i,
                texture: egui::TextureId::User(i as u64),
                original: egui::TextureId::User(i as u64),
                source_width: 204.0,
                geometry: reader_tools::PageGeometry::single(egui::vec2(201.0, 300.0)),
            });
            pages[0].geometry.texture_size = egui::vec2(204.0, 280.0);
            pages[0].geometry.offset.y = 20.0;
            let mut presented = Vec::new();
            paint_pages(
                &ctx.layer_painter(egui::LayerId::background()),
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(639.0, 400.0)),
                &pages,
                PagePaintOptions {
                    scale: 0.875,
                    cover_blank: false,
                    first_page_right: false,
                    magnifier: false,
                    pointer: None,
                    rotation: Rotation::default(),
                },
                &mut presented,
            );
            assert_eq!(presented, [0, 1]);
        });
        let bounds: Vec<_> = output
            .shapes
            .iter()
            .map(|s| {
                let egui::Shape::Mesh(mesh) = &s.shape else {
                    panic!("unexpected decoration over page textures");
                };
                assert!(mesh
                    .vertices
                    .iter()
                    .all(|v| v.color == egui::Color32::WHITE));
                mesh.calc_bounds().intersect(s.clip_rect)
            })
            .collect();
        let [padding, edge, left, right] = bounds.as_slice() else {
            panic!("expected a white margin, clamped edge and two pages")
        };
        assert_eq!(padding.bottom(), left.top());
        assert_eq!(padding.right(), right.left());
        assert_eq!(left.right(), edge.left());
        assert_eq!(edge.right(), right.left());
        assert_eq!(left.bottom(), right.bottom());
    }

    #[test]
    fn paired_cover_leaves_its_empty_slot_to_the_reader_background() {
        for first_page_right in [false, true] {
            let ctx = egui::Context::default();
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let texture = egui::TextureId::User(12);
                    let mut presented = Vec::new();
                    paint_pages(
                        ui.painter(),
                        ui.available_rect_before_wrap(),
                        &[PaintPage {
                            index: 0,
                            texture,
                            original: texture,
                            source_width: 100.0,
                            geometry: reader_tools::PageGeometry::single(egui::vec2(200.0, 300.0)),
                        }],
                        PagePaintOptions {
                            scale: 1.0,
                            cover_blank: true,
                            first_page_right,
                            magnifier: false,
                            pointer: None,
                            rotation: Rotation::default(),
                        },
                        &mut presented,
                    );
                    assert_eq!(presented, vec![0]);
                });
            });
            assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.fill == egui::Color32::WHITE)));
        }
    }
}

fn spread_size(sizes: impl Iterator<Item = egui::Vec2>, cover_blank: bool) -> egui::Vec2 {
    let mut size = egui::Vec2::ZERO;
    for page in sizes {
        size.x += page.x;
        size.y = size.y.max(page.y);
    }
    if cover_blank {
        size.x *= 2.0;
    }
    size
}

fn paint_pages(
    painter: &egui::Painter,
    area: egui::Rect,
    pages: &[PaintPage],
    options: PagePaintOptions,
    presented: &mut Vec<usize>,
) {
    let PagePaintOptions {
        scale: s,
        cover_blank,
        first_page_right,
        magnifier,
        pointer,
        rotation,
    } = options;
    let content_w: f32 = pages.iter().map(|page| page.geometry.size.x * s).sum();
    let blank_w = if cover_blank {
        pages
            .first()
            .map(|page| page.geometry.size.x * s)
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let total_w = content_w + blank_w;
    let mut x = area.center().x - total_w / 2.0;
    // The unused half of the spread shows the same background as the rest of the reader.
    if cover_blank && first_page_right {
        x += blank_w;
    }

    for page in pages {
        let sz = page.geometry.size * s;
        let y = area.center().y - sz.y / 2.0;
        let slot = egui::Rect::from_min_size(egui::pos2(x, y), sz);
        let rect = egui::Rect::from_min_size(
            slot.min + page.geometry.offset * s,
            page.geometry.texture_size * s,
        );
        // Crop in UV space so adjacent meshes share the exact same edge.
        // Separate scissor rectangles can round a half-pixel seam differently.
        let image_rect = egui::Rect::from_min_max(
            egui::pos2(slot.left(), rect.top()),
            egui::pos2(slot.right(), rect.bottom()),
        );
        // Restore only the blank rows needed to line up the two halves. Never
        // fill behind transparent artwork or draw over the join.
        for (top, bottom) in [(slot.top(), rect.top()), (rect.bottom(), slot.bottom())] {
            if bottom > top + 0.001 {
                let strip = egui::Rect::from_min_max(
                    egui::pos2(slot.left(), top),
                    egui::pos2(slot.right(), bottom),
                );
                // A filled rect has feathered edges, which can expose the dark
                // canvas where a fractional boundary touches the texture.
                let mut mesh = egui::Mesh::default();
                mesh.add_colored_rect(strip, egui::Color32::WHITE);
                painter.add(mesh);
            }
        }
        // Resampled textures already exclude the gutter. Raw textures (linear
        // mode or a fast turn) need a clamp at the last retained texel center.
        let uv = if page.texture == page.original {
            page.geometry.uv()
        } else {
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.))
        };
        rotation.paint_page(painter, page.texture, image_rect, uv, page.source_width);
        if image_rect.intersect(painter.clip_rect()).is_positive() {
            presented.push(page.index);
        }
        if magnifier {
            if let Some(pos) =
                pointer.filter(|p| image_rect.contains(*p) && painter.clip_rect().contains(*p))
            {
                // Keep the lens above the adjacent page and inside the visible reader.
                let bounds = painter.clip_rect().shrink(2.0);
                if !bounds.is_positive() {
                    return;
                }
                let lens = reader_tools::lens_rect(pos, bounds);
                let top = painter
                    .ctx()
                    .layer_painter(egui::LayerId::new(
                        egui::Order::Middle,
                        egui::Id::new("reader_lens"),
                    ))
                    .with_clip_rect(painter.clip_rect());
                let painter = &top;
                let factor = 2.5;
                let uw = (lens.width() / (rect.width() * factor)).min(1.0);
                let vh = (lens.height() / (rect.height() * factor)).min(1.0);
                let u = ((pos.x - rect.left()) / rect.width() - uw * 0.5).clamp(0.0, 1.0 - uw);
                let v = ((pos.y - rect.top()) / rect.height() - vh * 0.5).clamp(0.0, 1.0 - vh);
                let crop = egui::Rect::from_min_size(egui::pos2(u, v), egui::vec2(uw, vh));
                rotation.paint(painter, page.original, lens, crop);
                painter.rect_stroke(
                    lens,
                    theme::ROUNDING_CONTROL,
                    egui::Stroke::new(2.0_f32, theme::ACCENT),
                );
            }
        }
        x = slot.right();
    }
}

impl eframe::App for App {
    #[cfg(windows)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        windows_fullscreen::fit_to_monitor(input, ctx.zoom_factor());
        self.continuous.wheel.input(ctx, input);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_aspects();
        if self.save_due.is_some() {
            self.state.save();
        }
        // A close can race the OS trash callback. Flush the result before exit.
        if let Some(rx) = self.recycle_result.take() {
            if let Ok((path, Ok(()))) = rx.recv() {
                self.state.forget_recycled_work(&path);
                self.state.save();
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        self.continuous.wheel.attach(_frame);
        self.poll_loading(ctx);
        self.poll_thumbs(ctx);
        self.poll_pages(ctx);
        self.poll_recycle();
        self.spread_layout.poll_warm();
        self.continuous.toc.share_aspects(&mut self.spread_layout);

        // ── 拖放開啟 ──
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone())) {
            self.open_path(p);
        }
        // ── macOS：Finder 開檔（Apple Event）──
        #[cfg(target_os = "macos")]
        if let Some(p) = macos_open::take() {
            self.open_path(p);
        }

        // 以作業系統回報的全螢幕狀態為準：macOS 可用綠色按鈕進出全螢幕，
        // 若只靠自己的旗標，Esc / F11 會判斷錯誤。只在回報值改變時同步，
        // 避免切換動畫期間被尚未更新的舊值蓋回去。
        let os_fullscreen = ctx.input(|i| i.viewport().fullscreen);
        if os_fullscreen != self.os_fullscreen {
            if let Some(fs) = os_fullscreen {
                self.fullscreen = fs;
            }
            self.os_fullscreen = os_fullscreen;
        }

        let sort_before = self.sort;
        let preferences_before = (self.reading_preferences(), self.image, self.sort);
        let browsing = self.book.is_none() && self.video_player.is_none() && self.loading.is_none();
        let continuous_before = self.continuous_reading && self.book.is_some();

        // ── 鍵盤 ──
        // 正在搜尋框 / 間隔輸入框打字時，字母、空白、Backspace、←/→ 等按鍵留給文字輸入
        let typing_in_text = ctx.memory(|m| {
            m.has_focus(egui::Id::new(SEARCH_BOX_ID)) || m.has_focus(egui::Id::new(INTERVAL_BOX_ID))
        });
        if self.show_page_overview(ctx, typing_in_text) {
            self.spread_layout.cancel_turns();
            self.flush_due_save(ctx);
            return;
        }
        // Leave activation keys with focused controls, including when Tab moves focus this frame.
        let control_owns_activation = icons::control_has_keyboard_focus(ctx)
            || ctx.input(|input| input.key_pressed(egui::Key::Tab));
        let settings_was_open = self.settings_open();
        let preview_was_open = self.quick_preview.is_open();
        let preview_entry = self.selected_thumb.and_then(|index| {
            self.entries.get(index).filter(|entry| {
                entry.kind != EntryKind::Video
                    && browsing
                    && !typing_in_text
                    && !control_owns_activation
                    && !settings_was_open
            })
        });
        let preview_shortcut = ctx.input_mut(|input| {
            let action =
                quick_preview::shortcut(&input.events, preview_was_open, preview_entry.is_some());
            if preview_was_open || preview_entry.is_some() {
                input
                    .events
                    .retain(|event| !quick_preview::plain_space(event));
            }
            action
        });
        match preview_shortcut {
            quick_preview::Shortcut::Open => {
                if let Some(entry) = preview_entry {
                    // Folder and solid archive thumbnails may use a different
                    // ordering than the preview. Avoid flashing the wrong page.
                    let thumbnail = match (entry.kind, self.thumbs.get(&entry.path)) {
                        (EntryKind::Image | EntryKind::Pdf, Some(Thumb::Ready(texture))) => {
                            Some(texture.clone())
                        }
                        _ => None,
                    };
                    self.quick_preview
                        .open(ctx, &entry.path, entry.kind, self.sort, thumbnail);
                    if let Some(previous) = &self.thumb_scroll {
                        // Keep the rendered offset and stop any in-flight scroll animation or momentum.
                        let mut scroll = egui::scroll_area::State::default();
                        scroll.offset = previous.inner;
                        scroll.store(ctx, previous.id);
                    }
                }
            }
            quick_preview::Shortcut::Close => self.quick_preview.close(),
            quick_preview::Shortcut::None => {}
        }
        self.quick_preview.poll(ctx);
        let preview_open = self.quick_preview.is_open();
        let preview_blocks_input = preview_was_open || preview_open;
        self.quick_preview.discard_scroll(
            ctx,
            preview_blocks_input || (browsing && self.restore_thumb_on_return),
        );
        if preview_open != preview_was_open {
            ctx.request_repaint();
        }
        let can_jump_to_page =
            self.book_len() > 0 && self.video_player.is_none() && self.loading.is_none();
        if !can_jump_to_page {
            self.page_jump = None;
        } else if self.page_jump.is_none()
            && !settings_was_open
            && !typing_in_text
            && ctx.input_mut(|i| i.consume_shortcut(&page_jump::SHORTCUT))
        {
            self.open_page_jump();
        }
        let jump_open = self.page_jump.is_some();
        let foreground_blocks_input = jump_open || preview_blocks_input;
        let mut overlay_blocks_input = foreground_blocks_input || settings_was_open;
        if self.fullscreen || overlay_blocks_input || !can_jump_to_page || !ctx.input(|i| i.focused)
        {
            self.page_scrub.cancel();
        }
        if jump_open || settings_was_open {
            ctx.input_mut(|i| {
                i.raw_scroll_delta = egui::Vec2::ZERO;
                i.smooth_scroll_delta = egui::Vec2::ZERO;
            });
        }
        if settings_was_open
            && !foreground_blocks_input
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.about_open = false;
            self.menu_confirmation = None;
            self.playback_settings_open = false;
            self.playback_error = None;
        }
        let key = |k: egui::Key| {
            !overlay_blocks_input
                && (!typing_in_text || shortcut_allowed_while_typing(k))
                && ctx.input(|i| i.key_pressed(k))
        };
        // 單純的方向鍵（沒有按 Ctrl / Cmd）：Ctrl+← / → 是「切換上一個 / 下一個」，不能同時翻頁或快退
        let plain_key = |k: egui::Key| {
            !overlay_blocks_input
                && (!typing_in_text || shortcut_allowed_while_typing(k))
                && ctx.input(|i| i.key_pressed(k) && !(i.modifiers.ctrl || i.modifiers.command))
        };
        // Ctrl+←：上一個檔案 / 資料夾 / 影片；Ctrl+→：下一個。
        // macOS 上也接受 Cmd（Ctrl+←/→ 預設會被系統拿去切換桌面空間）。
        // 只在按下的瞬間觸發，按住不放（自動重複）不會連續跳過好幾個。
        // 正在打字時，Ctrl+←/→ 是游標移動，不要拿來切換。
        let ctrl_nav: Option<u8> =
            if overlay_blocks_input || typing_in_text || self.loading.is_some() {
                None
            } else {
                ctx.input(|i| {
                    i.events.iter().find_map(|e| match e {
                        egui::Event::Key {
                            key: k,
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } if modifiers.ctrl || modifiers.command => match k {
                            egui::Key::ArrowLeft => Some(0),
                            egui::Key::ArrowRight => Some(3),
                            _ => None,
                        },
                        _ => None,
                    })
                })
            };
        let mut want_open_file = !overlay_blocks_input
            && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O));
        let mut want_open_dir = false;
        let mut toggle_fullscreen = key(egui::Key::F11)
            // macOS 慣例的 Ctrl+Cmd+F；Mac 鍵盤的 F11 預設是媒體鍵或系統的「顯示桌面」
            || (!overlay_blocks_input
                && ctx.input(|i| {
                    i.modifiers.mac_cmd && i.modifiers.ctrl && i.key_pressed(egui::Key::F)
                }));
        let mut close_requested = false;
        let mut finish_action = None;
        let file_info_before = self.state.shows_file_info();
        let mut show_file_info = file_info_before;
        if !overlay_blocks_input
            && !typing_in_text
            && ctx.input(|i| i.events.iter().any(file_info::shortcut))
        {
            if self.fullscreen && can_jump_to_page {
                self.reader_hud.cycle_info(&mut show_file_info);
            } else {
                show_file_info = !show_file_info;
            }
        }
        let mut want_refresh = key(egui::Key::F5);
        let mut toggle_magnifier = false;

        if key(egui::Key::Escape)
            && ctx.input(|i| i.events.iter().any(quick_preview::fresh_escape))
            && !self.page_scrub.cancel()
        {
            if self.fullscreen {
                toggle_fullscreen = true;
            } else if self.book.is_some() || self.video_player.is_some() || self.loading.is_some() {
                close_requested = true;
            }
        }

        // Backspace：正在看圖 / 壓縮檔 / 資料夾 → 關閉並回到縮圖；
        // 已經在縮圖瀏覽 → 回到上一層資料夾
        let mut go_up = false;
        if key(egui::Key::Backspace) {
            if self.book.is_some() || self.video_player.is_some() || self.loading.is_some() {
                close_requested = true;
            } else if browsing {
                go_up = true;
            }
        }

        // 縮圖瀏覽：方向鍵移動選取、Enter 開啟
        let mut open_selected: Option<PathBuf> = None;
        if browsing && !self.entries.is_empty() {
            let n = self.entries.len();
            let cols = self.thumb_cols.max(1);
            let before = self.selected_thumb;
            let mut sel = before;
            if plain_key(egui::Key::ArrowRight) {
                sel = Some(sel.map(|c| (c + 1).min(n - 1)).unwrap_or(0));
            }
            if plain_key(egui::Key::ArrowLeft) {
                sel = Some(sel.map(|c| c.saturating_sub(1)).unwrap_or(0));
            }
            if key(egui::Key::ArrowDown) {
                sel = Some(
                    sel.map(|c| {
                        if c + cols < n {
                            c + cols
                        } else if c / cols < (n - 1) / cols {
                            n - 1 // 下一排不滿時，跳到最後一個
                        } else {
                            c
                        }
                    })
                    .unwrap_or(0),
                );
            }
            if key(egui::Key::ArrowUp) {
                sel = Some(
                    sel.map(|c| if c >= cols { c - cols } else { c })
                        .unwrap_or(0),
                );
            }
            if key(egui::Key::Home) {
                sel = Some(0);
            }
            if key(egui::Key::End) {
                sel = Some(n - 1);
            }
            if sel != before {
                self.selected_thumb = sel;
                self.scroll_to_selected = true;
            }
            if !control_owns_activation && key(egui::Key::Enter) {
                if let Some(e) = self.selected_thumb.and_then(|i| self.entries.get(i)) {
                    open_selected = Some(e.path.clone());
                }
            }
        }

        if self.video_player.is_some() {
            // [video-safety] Ctrl/Cmd + I：顯示影片診斷資訊。
            if key(egui::Key::I) && ctx.input(|i| i.modifiers.ctrl || i.modifiers.command) {
                if let Some(path) = self.book_path.clone() {
                    let text =
                        probe_video_info(&path).unwrap_or_else(|| "讀不到影片資訊".to_string());
                    eprintln!("影片資訊：{text}");
                    self.notice = Some((format!("影片資訊：{text}"), Instant::now()));
                }
            }
            if !control_owns_activation && key(egui::Key::Space) {
                self.toggle_video_playback();
                // 全域捷徑已處理空白鍵，不再交給其餘控制項。
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space));
            }
            let ctrl_down = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
            let seek_ok = !overlay_blocks_input && !ctrl_down && !typing_in_text;
            // 繪製 4K 影片時，短按的按下與放開事件可能在同一幀送達。
            let seek_active =
                |k| seek_ok && ctx.input(|i| i.key_down(k) || (cfg!(windows) && i.key_pressed(k)));
            let left_down = seek_active(egui::Key::ArrowLeft);
            let right_down = seek_active(egui::Key::ArrowRight);
            let seek_key = if left_down {
                Some(egui::Key::ArrowLeft)
            } else if right_down {
                Some(egui::Key::ArrowRight)
            } else {
                None
            };
            if let Some(seek_key) = seek_key {
                let now = Instant::now();
                let pressed = key(seek_key);
                let repeat = self
                    .video_seek_repeat
                    .is_some_and(|(k, due)| k == seek_key && now >= due);
                if pressed || repeat {
                    self.seek_video_by(if seek_key == egui::Key::ArrowLeft {
                        -1000
                    } else {
                        1000
                    });
                    // Windows 解碼暫停預覽時，按鍵放開事件可能等到下一次重繪才送達。
                    // 第一次連發留出緩衝，持續按住仍維持原本的間隔。
                    let delay = if cfg!(windows) && pressed { 250 } else { 110 };
                    self.video_seek_repeat = Some((seek_key, now + Duration::from_millis(delay)));
                }
                if let Some((_, due)) = self.video_seek_repeat.filter(|(key, _)| *key == seek_key) {
                    ctx.request_repaint_after(due.saturating_duration_since(now));
                }
            } else {
                self.video_seek_repeat = None;
            }
            if key(egui::Key::ArrowUp) {
                self.adjust_video_volume(0.05);
            }
            if key(egui::Key::ArrowDown) {
                self.adjust_video_volume(-0.05);
            }
        } else if self.book.is_some() {
            if can_jump_to_page
                && !overlay_blocks_input
                && !typing_in_text
                && !self.page_scrub.is_dragging()
            {
                self.handle_jump_history(ctx);
            }
            if !self.spread
                || continuous_before
                || overlay_blocks_input
                || typing_in_text
                || self.page_scrub.is_dragging()
                || self.loading.is_some()
            {
                self.spread_layout.cancel_turns();
            } else {
                self.resume_turns(ctx);
            }
            let vertical_page_keys = continuous_before && !typing_in_text;
            let slider_focused = self.page_scrub.has_focus(ctx);
            let right = !slider_focused && plain_key(egui::Key::ArrowRight);
            let space = !control_owns_activation && key(egui::Key::Space);
            let left = !slider_focused && plain_key(egui::Key::ArrowLeft);
            if right || space || (vertical_page_keys && plain_key(egui::Key::ArrowDown)) {
                let count = ctx.input(|i| {
                    usize::from(right) * i.num_presses(egui::Key::ArrowRight)
                        + usize::from(space) * i.num_presses(egui::Key::Space)
                });
                self.keyboard_turn(ctx, true, count);
            }
            if left || (vertical_page_keys && plain_key(egui::Key::ArrowUp)) {
                self.keyboard_turn(
                    ctx,
                    false,
                    ctx.input(|i| i.num_presses(egui::Key::ArrowLeft)),
                );
            }
            if key(egui::Key::PageDown) {
                self.jump_pages(true, 10);
            }
            if key(egui::Key::PageUp) {
                self.jump_pages(false, 10);
            }
            if key(egui::Key::Home) {
                self.go_first();
            }
            if key(egui::Key::End) {
                self.go_last();
            }
            // P：播放 / 暫停 / 繼續；Ctrl（Mac 也可用 Cmd）+P：反向播放 / 暫停 / 繼續
            if key(egui::Key::P) {
                let reverse = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
                self.playback_toggle(reverse);
            }
            if !continuous_before && key(egui::Key::S) {
                self.spread = !self.spread;
            }
            if !continuous_before && key(egui::Key::R) {
                self.rtl = !self.rtl;
            }
            // C：只在雙頁模式的第一組（第一張圖片）切換封面單獨顯示。
            // visible_pages() 會將 self.page 正規化為目前組的起始索引。
            if !continuous_before && key(egui::Key::C) && self.spread && self.page == 0 {
                self.cover_alone = !self.cover_alone;
            }
            if !continuous_before && key(egui::Key::Num1) {
                self.fit = Fit::Window;
            }
            if !continuous_before && key(egui::Key::Num2) {
                self.fit = Fit::Width;
            }
            if !continuous_before && key(egui::Key::Num3) {
                self.fit = Fit::Original;
            }
        }

        // Keyboard navigation can switch books and restore different settings.
        // Prepare the destination once using its own layout and margins.
        let continuous_before = self.continuous_reading && self.book.is_some();
        let resampling_before = self.image.resampling;
        let effects_before = self.page_effects();
        // ── 準備目前要顯示的頁面 ──
        let vis = self.visible_pages(ctx);
        // 預讀視窗決定範圍，解碼預算獨立限制同時執行的工作數。
        // 快取用量已經偏高（超過預算的 60%）時不預先讀取，避免「剛丟掉又重新解碼」來回打轉。
        if !continuous_before {
            if let (Some(&first), Some(&last)) = (vis.first(), vis.last()) {
                let window = self.page_work.lock().unwrap().clone();
                let waiting = self.awaiting_visible_pages(&vis);
                // While foreground work narrows the job range, retain nearby
                // decoded images for a quick return. Drop stale entries before
                // counting bytes and pending slots in the new window.
                let keep = if waiting && self.prefetch_back {
                    first.saturating_sub(self.state.prefetch_pages() + 1)..last + 3
                } else if waiting {
                    first.saturating_sub(2)..last + self.state.prefetch_pages() + 2
                } else {
                    window.clone()
                };
                let active_bytes = self.retain_page_cache(&vis, &keep);
                if !waiting && active_bytes < MAX_CACHE_BYTES / 5 * 3 {
                    let len = self.book_len();
                    // Keep only a small number in flight, even for a long window.
                    let large = vis.iter().any(|i| {
                        matches!(self.cache.get(i), Some(Slot::Ready(p)) if p.bytes >= 32 << 20 || p.frames.len() > 1)
                    });
                    let mut slots = reader_budget::decode_workers(large).saturating_sub(
                        self.cache
                            .values()
                            .filter(|s| matches!(s, Slot::Pending(_)))
                            .count(),
                    );
                    let mut forward = last + 1..window.end.min(len);
                    let mut backward = (window.start..first).rev();
                    let reverse = self.prefetch_back;
                    for i in std::iter::from_fn(|| {
                        if reverse {
                            backward.next().or_else(|| forward.next())
                        } else {
                            forward.next().or_else(|| backward.next())
                        }
                    }) {
                        if slots == 0 {
                            break;
                        }
                        if !self.cache.contains_key(&i) {
                            self.request_page(i, false);
                            slots -= 1;
                        }
                    }
                }
            }
            let p = self.page;
            // 再依記憶體預算修剪：離目前頁面最遠的先丟（目前這一組與前後各一頁一定保留）
            let mut total = self.cache_bytes();
            while total > MAX_CACHE_BYTES {
                let victim = self
                    .cache
                    .iter()
                    .filter(|(k, s)| k.abs_diff(p) > 1 && matches!(s, Slot::Ready(_)))
                    .max_by_key(|(k, _)| k.abs_diff(p))
                    .map(|(k, _)| *k);
                let Some(k) = victim else { break };
                if let Some(Slot::Ready(img)) = self.cache.remove(&k) {
                    total = total.saturating_sub(img.bytes);
                }
            }
        }

        // Queue foreground pixel decodes first. Warm the index only in paged
        // spread mode, and avoid competing with a direct jump on initial open.
        if self.spread && !continuous_before && !self.spread_layout.waiting_for(self.page) {
            if let Some(book) = &self.book {
                self.spread_layout
                    .prefetch(ctx, book, self.book_path.as_deref());
            }
        }

        // 雙頁時，由右至左排列＝先看的頁在右邊
        let order: Vec<usize> = if continuous_before {
            Vec::new()
        } else if self.rtl {
            vis.iter().rev().copied().collect()
        } else {
            vis.clone()
        };
        let mut frames = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        if !continuous_before {
            let visible_ready = !order.is_empty()
                && order
                    .iter()
                    .all(|i| matches!(self.cache.get(i), Some(Slot::Ready(_))));
            self.update_animation_clock(visible_ready);
        }
        let mut repaint_in: Option<Duration> = None;
        let mut pending =
            self.spread && !continuous_before && self.spread_layout.waiting_for(self.page);
        for i in &order {
            match self.cache.get(i) {
                Some(Slot::Ready(p)) => {
                    let looping = !matches!(self.playback, Playback::Forward | Playback::Reverse);
                    let (tex, next) = p.frame_at(self.animation_clock.elapsed(), looping);
                    frames.push((*i, tex.clone(), p.original_size, p.trim));
                    if let Some(d) = next {
                        repaint_in = Some(match repaint_in {
                            Some(x) if x < d => x,
                            _ => d,
                        });
                    }
                }
                Some(Slot::Failed(e)) => errors.push(localize_message(
                    self.state.language,
                    &format!("第 {} 頁讀取失敗：{}", i + 1, e),
                )),
                Some(Slot::Pending(_)) | None => pending = true,
            }
        }
        if let Some(d) = repaint_in {
            ctx.request_repaint_after(d.max(Duration::from_millis(5)));
        }
        // 還有頁面在背景解碼：先繼續顯示上一個畫面，避免空白或閃爍
        if pending && errors.is_empty() {
            frames.clone_from(&self.last_view);
        }

        // ── 視窗標題 ──
        let title = match (&self.book_path, browsing) {
            (Some(p), _) => format!(
                "{} - RY MangaReader",
                p.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            ),
            _ => "RY MangaReader".to_string(),
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        // ── 狀態列文字 ──
        let len = self.book_len();
        let page_number_text = can_jump_to_page.then(|| {
            let label = vis
                .iter()
                .map(|i| (i + 1).to_string())
                .collect::<Vec<_>>()
                .join("-");
            format!("{label} / {len}")
        });
        let mut status_text = if let Some(book) = &self.book {
            let name = vis.first().map(|&i| book.name(i)).unwrap_or_default();
            if self.status.is_empty() {
                if vis.iter().any(|page| {
                    matches!(self.cache.get(page), Some(Slot::Ready(image)) if image.preview_only)
                }) {
                    format!("{name}　{}", tr(self.state.language, "僅預覽第一張"))
                } else {
                    name
                }
            } else {
                localize_message(self.state.language, &self.status)
            }
        } else if let Some(player) = &self.video_player {
            let playback = format!(
                "{}　{} / {}",
                self.book_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                format_video_time(player.elapsed_ms()),
                format_video_time(player.duration_ms)
            );
            if self.status.is_empty() {
                playback
            } else {
                format!(
                    "{playback}　{}",
                    localize_message(self.state.language, &self.status)
                )
            }
        } else if !self.status.is_empty() {
            localize_message(self.state.language, &self.status)
        } else if browsing {
            format!(
                "{} {}",
                self.entries.len(),
                tr(self.state.language, "個項目")
            )
        } else {
            String::new()
        };
        if let Some(l) = &self.loading {
            let filename = l
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let is_pdf = l
                .path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
            status_text = if is_pdf {
                match self.state.language {
                    Language::TraditionalChinese => format!("正在載入 PDF {filename}…"),
                    Language::SimplifiedChinese => format!("正在載入 PDF {filename}…"),
                    Language::English => format!("Loading PDF {filename}…"),
                    Language::Japanese => format!("PDF {filename} を読み込み中…"),
                }
            } else if l.count == 0 {
                match self.state.language {
                    Language::TraditionalChinese => format!("正在讀取壓縮檔目錄 {filename}…"),
                    Language::SimplifiedChinese => format!("正在读取压缩文件目录 {filename}…"),
                    Language::English => format!("Indexing {filename}…"),
                    Language::Japanese => format!("{filename} の目次を読み込み中…"),
                }
            } else {
                match self.state.language {
                    Language::TraditionalChinese => {
                        format!("正在解壓縮 {filename}… 已處理 {} 張圖片", l.count)
                    }
                    Language::SimplifiedChinese => {
                        format!("正在解压 {filename}… 已处理 {} 张图片", l.count)
                    }
                    Language::English => {
                        format!("Extracting {filename}… {} images processed", l.count)
                    }
                    Language::Japanese => {
                        format!("{filename} を展開中… {} 枚の画像を処理しました", l.count)
                    }
                }
            };
        }

        // 暫時性的提示（例如「沒有下一個了」），以浮動 Toast 顯示 2.5 秒並於最後 0.4 秒淡出
        let toast_notice = match &self.notice {
            Some((m, t)) => {
                let elapsed = t.elapsed();
                let total = Duration::from_millis(2500);
                if elapsed < total {
                    let remaining = total.saturating_sub(elapsed);
                    let fade = Duration::from_millis(400);
                    let alpha = if remaining < fade {
                        ctx.request_repaint_after(Duration::from_millis(33));
                        (remaining.as_secs_f32() / fade.as_secs_f32()).clamp(0.0, 1.0)
                    } else {
                        ctx.request_repaint_after(remaining.saturating_sub(fade));
                        1.0
                    };
                    Some((localize_message(self.state.language, m), alpha))
                } else {
                    None
                }
            }
            None => None,
        };
        if toast_notice.is_none() {
            self.notice = None;
        }

        let mut new_page: Option<usize> = None;
        let mut jump: Option<u8> = None; // 0 上一個檔案 / 1 上一頁 / 2 下一頁 / 3 下一個檔案
                                         // Ctrl（或 Cmd）+ ←/→：等同按下底部的 |< / >| 按鈕
                                         // （影片 → 同資料夾的上一部 / 下一部；縮圖瀏覽 → 上一個 / 下一個資料夾；其他 → 上一個 / 下一個檔案或資料夾）
        if self.video_player.is_some() || self.book.is_some() || browsing {
            jump = ctrl_nav;
        }
        let mut actions: Vec<UiAction> = Vec::new();
        let language_before_menu = self.state.language;
        let lang = self.state.language;

        if !self.fullscreen {
            // ── 選單列 ──
            egui::TopBottomPanel::top("menu")
                .frame(theme::chrome_bar_frame())
                .show(ctx, |ui| {
                    if overlay_blocks_input {
                        ui.disable();
                    }
                    egui::menu::bar(ui, |ui| {
                        ui.menu_button(tr(lang, "檔案"), |ui| {
                            ui.set_min_width(260.0);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                            if ui.button(tr(lang, "開啟檔案…  (Ctrl+O)")).clicked() {
                                want_open_file = true;
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "開啟資料夾…")).clicked() {
                                want_open_dir = true;
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "重新整理  (F5)")).clicked() {
                                want_refresh = true;
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "刪除縮圖暫存檔")).clicked() {
                                self.about_stats = None;
                                let message = match self.thumbnail_disk_cache.clear() {
                                    Ok(_) => "已清除縮圖暫存檔",
                                    Err(_) => "清除縮圖暫存檔失敗",
                                };
                                self.notice = Some((message.to_string(), Instant::now()));
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "清除閱覽紀錄與上次位置")).clicked() {
                                self.spread_layout.aspect_key = None;
                                self.state.clear_reading_history();
                                if self.book.is_some() {
                                    self.restore_reading_defaults(ctx);
                                }
                                self.jump_history = Default::default();
                                self.validated_read.clear();
                                self.cancel_pending_finish();
                                clear_tree_expansion_state(ctx, &self.tree_roots);
                                self.saved_page = self.page;
                                self.notice =
                                    Some(("已清除閱覽紀錄與上次位置".to_string(), Instant::now()));
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "關閉並回到縮圖  (Esc)")).clicked() {
                                close_requested = true;
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button(tr(lang, "離開")).clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        });
                        self.view_menu(
                            ui,
                            can_jump_to_page,
                            &mut show_file_info,
                            &mut toggle_fullscreen,
                        );
                        ui.menu_button(tr(lang, "自動播放"), |ui| {
                            if ui.button(tr(lang, "播放")).clicked() {
                                self.start_playback(false);
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "逆向播放")).clicked() {
                                self.start_playback(true);
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "停止")).clicked() {
                                self.stop_playback();
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button(tr(lang, "播放設定…")).clicked() {
                                self.playback_interval_text =
                                    format!("{}", self.playback_interval.as_secs_f32());
                                self.playback_settings_open = true;
                                ui.close_menu();
                            }
                        });
                        ui.menu_button(tr(lang, "排序"), |ui| {
                            ui.set_min_width(180.0);
                            ui.radio_value(&mut self.sort.key, SortKey::Name, tr(lang, "依檔名"));
                            ui.radio_value(&mut self.sort.key, SortKey::Type, tr(lang, "依類型"));
                            ui.radio_value(
                                &mut self.sort.key,
                                SortKey::Modified,
                                tr(lang, "依修改日期"),
                            );
                            ui.radio_value(
                                &mut self.sort.key,
                                SortKey::Size,
                                tr(lang, "依檔案大小"),
                            );
                            ui.separator();
                            ui.radio_value(&mut self.sort.asc, true, tr(lang, "遞增"));
                            ui.radio_value(&mut self.sort.asc, false, tr(lang, "遞減"));
                        });
                        self.settings_menu(ui, &mut finish_action);
                        ui.menu_button(tr(lang, "說明"), |ui| {
                            if ui.button(tr(lang, "關於 RY MangaReader")).clicked() {
                                self.about_open = true;
                                ui.close_menu();
                            }
                        });
                        if self.continuous_reading && self.book.is_some() {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(tr(lang, "直向連續捲動"));
                                },
                            );
                        }
                    });
                });
            if language_before_menu != self.state.language {
                self.state.save();
            }

            overlay_blocks_input |= self.settings_open();
            if self.about_open {
                // 統計數字最多每秒更新一次，避免每一幀都掃描快取目錄。
                let stale = self
                    .about_stats
                    .map(|(t, ..)| t.elapsed() > Duration::from_secs(1))
                    .unwrap_or(true);
                if stale {
                    let cache_bytes = self.cache_usage_bytes();
                    let (count, bytes) = self.thumbnail_disk_cache.usage();
                    self.about_stats = Some((Instant::now(), cache_bytes, count, bytes));
                }
                ctx.request_repaint_after(Duration::from_secs(1));
                let (cache, count, bytes) = match self.about_stats {
                    Some((_, cache, count, bytes)) => (cache, count, bytes),
                    None => (0, 0, 0),
                };
                let (title, body) = self.state.language.about_text(
                    env!("CARGO_PKG_VERSION"),
                    format_cache_size(cache),
                    count,
                    format_cache_size(bytes),
                    self.thumbnail_disk_cache.directory.display().to_string(),
                );
                if !foreground_blocks_input {
                    theme::paint_modal_backdrop(ctx, "about-backdrop");
                }
                let mut still_open = self.about_open;
                let mut close_clicked = false;
                egui::Window::new(title)
                    .id(egui::Id::new("about-dialog"))
                    .order(egui::Order::Foreground)
                    .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .open(&mut still_open)
                    .collapsible(false)
                    .resizable(false)
                    .movable(false)
                    .frame(theme::modal_window_frame(ctx))
                    .fade_in(false)
                    .show(ctx, |ui| {
                        if foreground_blocks_input {
                            ui.disable();
                        }
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        ui.label(body);
                        ui.add_space(12.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(theme::primary_button(tr(lang, "關閉"))).clicked() {
                                close_clicked = true;
                            }
                        });
                    });
                self.about_open = still_open && !close_clicked;
            }

            // ── 狀態列 / 翻頁按鈕 / 頁碼滑桿 ──
            egui::TopBottomPanel::bottom("status")
                .frame(theme::chrome_bar_frame())
                .show(ctx, |ui| {
                    if overlay_blocks_input {
                        ui.disable();
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        // 左區：導覽與播放控制（向量圖示，Windows / macOS 一致）
                        if self.video_player.is_some() {
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::PrevBook,
                                false,
                                tr(lang, "上一部影片"),
                            )
                            .clicked()
                            {
                                jump = Some(0);
                            }
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::NextBook,
                                false,
                                tr(lang, "下一部影片"),
                            )
                            .clicked()
                            {
                                jump = Some(3);
                            }
                        } else if self.book.is_some() {
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::PrevBook,
                                false,
                                tr(lang, "上一個檔案 / 資料夾"),
                            )
                            .clicked()
                            {
                                jump = Some(0);
                            }
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::PrevPage,
                                false,
                                tr(lang, "上一頁"),
                            )
                            .clicked()
                            {
                                jump = Some(1);
                            }
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::NextPage,
                                false,
                                tr(lang, "下一頁"),
                            )
                            .clicked()
                            {
                                jump = Some(2);
                            }
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::NextBook,
                                false,
                                tr(lang, "下一個檔案 / 資料夾"),
                            )
                            .clicked()
                            {
                                jump = Some(3);
                            }
                        } else if browsing {
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::PrevBook,
                                false,
                                tr(lang, "上一個資料夾"),
                            )
                            .clicked()
                            {
                                jump = Some(0);
                            }
                            if icons::icon_button(
                                ui,
                                icons::ControlIcon::NextBook,
                                false,
                                tr(lang, "下一個資料夾"),
                            )
                            .clicked()
                            {
                                jump = Some(3);
                            }
                        }

                        // 細隔線
                        let (div_rect, _) =
                            ui.allocate_exact_size(egui::vec2(6.0, 16.0), egui::Sense::hover());
                        ui.painter().line_segment(
                            [div_rect.center_top(), div_rect.center_bottom()],
                            egui::Stroke::new(1.0_f32, theme::BORDER_CONTROL),
                        );

                        let (is_playing, play_tooltip) = if let Some(player) = &self.video_player {
                            if player.player_state.get() == egui_video::PlayerState::Playing {
                                (true, tr(lang, "暫停"))
                            } else {
                                (false, tr(lang, "繼續"))
                            }
                        } else {
                            match self.playback {
                                Playback::Forward | Playback::Reverse => (true, tr(lang, "暫停")),
                                Playback::PausedForward | Playback::PausedReverse => {
                                    (false, tr(lang, "繼續"))
                                }
                                Playback::Stopped => (false, tr(lang, "播放")),
                            }
                        };
                        let play_icon = if is_playing {
                            icons::ControlIcon::Pause
                        } else {
                            icons::ControlIcon::Play
                        };
                        if icons::icon_button(ui, play_icon, is_playing, play_tooltip).clicked() {
                            if self.video_player.is_some() {
                                self.toggle_video_playback();
                            } else {
                                self.playback_button();
                            }
                        }
                        if icons::icon_button(
                            ui,
                            icons::ControlIcon::Magnifier,
                            self.magnifier_active,
                            tr(lang, "切換局部放大鏡（中鍵）"),
                        )
                        .clicked()
                        {
                            self.magnifier_active = !self.magnifier_active;
                        }

                        ui.add_space(6.0);

                        // 中區：影片進度 / 頁碼滑桿 + 可點擊頁碼膠囊
                        if let Some(player) = self.video_player.as_mut() {
                            if player.duration_ms > 0 {
                                let duration = player.duration_ms as f32;
                                let mut fraction =
                                    (player.elapsed_ms() as f32 / duration).clamp(0.0, 1.0);
                                let width = (ui.available_width() - 260.0).clamp(80.0, 220.0);
                                let response = ui.add_sized(
                                    egui::vec2(width, 18.0),
                                    egui::Slider::new(&mut fraction, 0.0..=1.0).show_value(false),
                                );
                                if response.changed() {
                                    player.seek(fraction);
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} / {}",
                                        format_video_time(player.elapsed_ms()),
                                        format_video_time(player.duration_ms)
                                    ))
                                    .monospace()
                                    .small()
                                    .color(theme::TEXT_SECONDARY),
                                );
                            }
                            let mut volume = player.options.audio_volume.get().clamp(0.0, 1.0);
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(tr(lang, "音量"))
                                    .small()
                                    .color(theme::TEXT_SECONDARY),
                            );
                            let volume_response = ui.add_sized(
                                egui::vec2(84.0, 18.0),
                                egui::Slider::new(&mut volume, 0.0_f32..=1.0_f32).show_value(false),
                            );
                            if volume_response.changed() {
                                player.options.set_audio_volume(volume);
                            }
                            ui.label(
                                egui::RichText::new(format!("{:.0}%", volume * 100.0))
                                    .monospace()
                                    .small()
                                    .color(theme::TEXT_SECONDARY),
                            );
                        } else if len > 1 {
                            if let Some(book) = &self.book {
                                new_page =
                                    self.page_scrub
                                        .show(ui, book, self.book_path.as_deref(), &vis);
                            }
                        }

                        if let Some(label) = &page_number_text {
                            let pill = egui::Button::new(
                                egui::RichText::new(label)
                                    .monospace()
                                    .size(12.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::SURFACE_CONTROL)
                            .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_CONTROL))
                            .rounding(egui::Rounding::same(10.0));
                            let pill = ui.add(pill).on_hover_text(tr(lang, "跳到頁面…"));
                            icons::show_control_keyboard_focus(ui, &pill, 10.0);
                            if pill.clicked() {
                                self.open_page_jump();
                            }
                        }

                        // 右區：高頻閱讀模式開關 chip + 截斷顯示的狀態/檔名
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if self.book.is_some() && self.video_player.is_none() {
                                let is_cont = self.continuous_reading;
                                if icons::mode_chip(
                                    ui,
                                    tr(lang, "連續"),
                                    is_cont,
                                    tr(lang, "點擊切換逐頁 / 連續捲動"),
                                )
                                .clicked()
                                {
                                    self.set_continuous_reading(!is_cont, ctx);
                                }
                                if !is_cont {
                                    let fit_label = self.fit.label(lang);
                                    if icons::mode_chip(
                                        ui,
                                        &fit_label,
                                        !matches!(self.fit, Fit::Window),
                                        tr(lang, "點擊切換縮放模式"),
                                    )
                                    .clicked()
                                    {
                                        self.fit = match self.fit {
                                            Fit::Window => Fit::Width,
                                            Fit::Width => Fit::Original,
                                            Fit::Original | Fit::Fixed(_) => Fit::Window,
                                        };
                                    }
                                    if self.spread {
                                        let dir_label = if self.rtl {
                                            tr(lang, "右翻")
                                        } else {
                                            tr(lang, "左翻")
                                        };
                                        if icons::mode_chip(
                                            ui,
                                            dir_label,
                                            self.rtl,
                                            tr(lang, "點擊切換雙頁方向"),
                                        )
                                        .clicked()
                                        {
                                            self.rtl = !self.rtl;
                                        }
                                    }
                                    let spread_label = if self.spread {
                                        tr(lang, "雙頁")
                                    } else {
                                        tr(lang, "單頁")
                                    };
                                    if icons::mode_chip(
                                        ui,
                                        spread_label,
                                        self.spread,
                                        tr(lang, "點擊切換單頁 / 雙頁"),
                                    )
                                    .clicked()
                                    {
                                        self.spread = !self.spread;
                                    }
                                }
                            } else if browsing {
                                if icons::mode_chip(
                                    ui,
                                    tr(lang, "側邊欄"),
                                    self.show_sidebar,
                                    tr(lang, "點擊顯示 / 隱藏側邊欄"),
                                )
                                .clicked()
                                {
                                    self.show_sidebar = !self.show_sidebar;
                                    self.state.show_sidebar = Some(self.show_sidebar);
                                    self.state.save();
                                }
                                let compact = self.state.thumbnail_mode == ThumbnailMode::Compact;
                                let mode_label = if compact {
                                    tr(lang, "緊密")
                                } else {
                                    tr(lang, "一般")
                                };
                                if icons::mode_chip(
                                    ui,
                                    mode_label,
                                    compact,
                                    tr(lang, "點擊切換縮圖模式"),
                                )
                                .clicked()
                                {
                                    self.state.thumbnail_mode = if compact {
                                        ThumbnailMode::Standard
                                    } else {
                                        ThumbnailMode::Compact
                                    };
                                    self.scroll_to_selected |= self.selected_thumb.is_some();
                                    self.save_due = Some(Instant::now() + Duration::from_secs(1));
                                }
                            }

                            if !status_text.is_empty() && ui.available_width() > 48.0 {
                                if self.book.is_some() || browsing {
                                    ui.add_space(6.0);
                                }
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&status_text)
                                            .small()
                                            .color(theme::TEXT_SECONDARY),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                    });
                });

            if self.playback_settings_open {
                if !foreground_blocks_input {
                    theme::paint_modal_backdrop(ctx, "playback-settings-backdrop");
                }
                egui::Window::new(tr(self.state.language, "自動播放設定"))
                    .id(egui::Id::new("playback-settings-dialog"))
                    .order(egui::Order::Foreground)
                    .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .collapsible(false)
                    .resizable(false)
                    .movable(false)
                    .default_size(egui::vec2(340.0, 0.0))
                    .frame(theme::modal_window_frame(ctx))
                    .fade_in(false)
                    .show(ctx, |ui| {
                        if foreground_blocks_input {
                            ui.disable();
                        }
                        ui.label(
                            egui::RichText::new(tr(self.state.language, "每張圖片切換間隔（秒）"))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.playback_interval_text)
                                .id(egui::Id::new(INTERVAL_BOX_ID))
                                .desired_width(ui.available_width()),
                        );
                        if let Some(error) = &self.playback_error {
                            ui.add_space(4.0);
                            ui.colored_label(
                                theme::ERROR_FG,
                                localize_message(self.state.language, error),
                            );
                        }
                        ui.add_space(12.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(theme::primary_button(tr(self.state.language, "套用")))
                                .clicked()
                            {
                                match self.playback_interval_text.trim().parse::<f64>() {
                                    Ok(v) if v.is_finite() && (0.05..=3600.0).contains(&v) => {
                                        self.playback_interval = Duration::from_secs_f64(v);
                                        self.playback_error = None;
                                        if matches!(
                                            self.playback,
                                            Playback::Forward | Playback::Reverse
                                        ) {
                                            self.playback_due = None;
                                        }
                                        self.playback_settings_open = false;
                                    }
                                    _ => {
                                        self.playback_error =
                                            Some("請輸入 0.05 到 3600 秒的數字".to_string())
                                    }
                                }
                            }
                            if ui.button(tr(self.state.language, "取消")).clicked() {
                                self.playback_settings_open = false;
                                self.playback_error = None;
                            }
                        });
                    });
            }

            // ── 左側：資料夾樹 + 檔案清單 ──
            if self.show_sidebar {
                let mut save_tree_height = false;
                egui::SidePanel::left("browser")
                    .frame(theme::sidebar_frame())
                    .resizable(!preview_open)
                    .default_width(300.0)
                    .min_width(180.0)
                    .max_width(640.0)
                    .show(ctx, |ui| {
                        if overlay_blocks_input {
                            ui.disable();
                        }
                        if self.continuous_reading {
                            if let Some(book) = self.book.as_ref() {
                                let previous = self.state.continuous_toc;
                                let target = self.continuous.toc.show(
                                    ui,
                                    book,
                                    self.book_path.as_deref(),
                                    self.page,
                                    &mut self.state,
                                    &self.cache,
                                );
                                if self.state.continuous_toc != previous {
                                    self.save_due = Some(Instant::now() + Duration::from_secs(1));
                                }
                                if let Some(page) = target {
                                    self.seek_toc_page(page);
                                    ctx.request_repaint();
                                }
                                return;
                            }
                        }
                        let total = ui.available_height();
                        let max_tree_height = (total - 180.0).max(100.0);
                        let mut tree_height = self
                            .state
                            .tree_height
                            .unwrap_or(total * 0.4)
                            .clamp(100.0, max_tree_height);
                        ui.label(
                            egui::RichText::new(tr(self.state.language, "樹狀資料夾"))
                                .small()
                                .strong()
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.add_space(2.0);
                        ui.push_id("tree", |ui| {
                            egui::ScrollArea::both()
                                .min_scrolled_height(tree_height)
                                .max_height(tree_height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let cur = self.browse_dir.clone();
                                    let mut clicked: Option<PathBuf> = None;
                                    let mut expansion_changed = false;
                                    for root in self.tree_roots.iter_mut() {
                                        tree_ui(
                                            ui,
                                            root,
                                            cur.as_deref(),
                                            &mut clicked,
                                            self.state.language,
                                            &mut self.state.tree_expanded,
                                            &mut expansion_changed,
                                        );
                                    }
                                    if expansion_changed {
                                        self.state.save();
                                    }
                                    if let Some(p) = clicked {
                                        actions.push(UiAction::Browse(p));
                                    }
                                });
                        });
                        let (split_rect, split_response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 12.0),
                            egui::Sense::drag(),
                        );
                        let split_active = split_response.hovered() || split_response.dragged();
                        if split_active {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                        }
                        ui.painter().line_segment(
                            [split_rect.left_center(), split_rect.right_center()],
                            egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE),
                        );
                        let grip = egui::Rect::from_center_size(
                            split_rect.center(),
                            egui::vec2(32.0, 3.0),
                        );
                        ui.painter().rect_filled(
                            grip,
                            1.5,
                            if split_active {
                                theme::ACCENT
                            } else {
                                theme::BORDER_STRONG
                            },
                        );
                        if split_response.dragged() {
                            tree_height = (tree_height + split_response.drag_delta().y)
                                .clamp(100.0, max_tree_height);
                            self.state.tree_height = Some(tree_height);
                        }
                        if split_response.drag_stopped() {
                            save_tree_height = true;
                        }
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(tr(lang, "排序"))
                                    .small()
                                    .color(theme::TEXT_SECONDARY),
                            );
                            let current_sort_label = match self.sort.key {
                                SortKey::Name => tr(lang, "依檔名"),
                                SortKey::Type => tr(lang, "依類型"),
                                SortKey::Modified => tr(lang, "依修改日期"),
                                SortKey::Size => tr(lang, "依檔案大小"),
                            };
                            let combo_w = (ui.available_width() - 34.0).max(76.0);
                            let sort_combo = egui::ComboBox::from_id_salt("sidebar-sort-key")
                                .width(combo_w)
                                .selected_text(current_sort_label)
                                .show_ui(ui, |ui| {
                                    for (key, label) in [
                                        (SortKey::Name, "依檔名"),
                                        (SortKey::Type, "依類型"),
                                        (SortKey::Modified, "依修改日期"),
                                        (SortKey::Size, "依檔案大小"),
                                    ] {
                                        let option = ui.selectable_value(
                                            &mut self.sort.key,
                                            key,
                                            tr(lang, label),
                                        );
                                        icons::show_control_keyboard_focus(
                                            ui,
                                            &option,
                                            theme::ROUNDING_CONTROL,
                                        );
                                    }
                                });
                            icons::show_control_keyboard_focus(
                                ui,
                                &sort_combo.response,
                                theme::ROUNDING_CONTROL,
                            );
                            let (sort_icon, sort_tip) = if self.sort.asc {
                                (icons::ControlIcon::SortAsc, tr(lang, "遞增"))
                            } else {
                                (icons::ControlIcon::SortDesc, tr(lang, "遞減"))
                            };
                            if icons::icon_button(ui, sort_icon, false, sort_tip).clicked() {
                                self.sort.asc = !self.sort.asc;
                            }
                        });
                        ui.add_space(2.0);
                        ui.push_id("files", |ui| {
                            self.file_list_ui(ui, &mut actions);
                        });
                    });
                if save_tree_height {
                    self.state.save();
                }
            }
        }

        if !foreground_blocks_input {
            self.confirm_menu_action(ctx, &mut finish_action);
        }
        // ── 中央顯示區 ──
        if settings_was_open != self.settings_open() {
            ctx.request_repaint();
        }
        let has_book = self.book.is_some();
        let continuous = self.continuous_reading && has_book;
        let mut nav: Option<Nav> = None;
        let mut presented = Vec::new();
        if show_file_info != file_info_before {
            self.state.show_file_info = Some(show_file_info);
            self.state.save();
        }
        let resampling = self.image.resampling;
        let use_resampler =
            resampling != Resampling::Linear || self.image.reduce_moire == halftone::Mode::Adaptive;
        let effects_changed = self.page_effects() != effects_before;
        if resampling != resampling_before || effects_changed {
            // Keep the previous textures until the replacement is ready, including
            // when switching directly between Bicubic and Lanczos3.
            self.resampler.invalidate();
            if self.trim_margins != effects_before.trim_margins {
                self.paged_scroll_position = None;
            }
            if effects_changed
                || (resampling == Resampling::Linear) != (resampling_before == Resampling::Linear)
            {
                // Frames were selected before the menu handled this input.
                // Keep the last committed view until the new effects are ready.
                self.reset_decodes();
                if !continuous {
                    pending = true;
                    frames.clone_from(&self.last_view);
                }
                ctx.request_repaint();
            }
        }
        if browsing || (!use_resampler && !pending) || (!continuous && frames.is_empty()) {
            self.resampler.clear();
        }
        let fullscreen_reader = self.fullscreen && can_jump_to_page;
        if !fullscreen_reader {
            self.reader_hud = Default::default();
        }
        let show_file_info = self.fullscreen
            && show_file_info
            && (self.video_player.is_some() || self.reader_hud.pinned());

        let mut video_panicked = false; // [video-safety]
        let mut continuous_failed = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(if browsing {
                theme::CANVAS_BROWSE
            } else if fullscreen_reader {
                theme::CANVAS_FULLSCREEN
            } else {
                theme::CANVAS_READ
            }))
            .show(ctx, |ui| {
                if overlay_blocks_input {
                    ui.disable();
                }
                if browsing {
                    if !preview_open {
                        self.thumbs_ui(ui, &mut actions, preview_was_open);
                    }
                    return;
                }

                if let Some(player) = self.video_player.as_mut() {
                    let panel = ui.available_rect_before_wrap();
                    let available = ui.available_size();
                    let aspect = if player.size.y > 0.0 {
                        player.size.x / player.size.y
                    } else {
                        16.0 / 9.0
                    };
                    let size = egui::vec2(
                        available.x.min(available.y * aspect),
                        (available.x / aspect).min(available.y),
                    );
                    ui.vertical_centered(|ui| {
                        let response = player.render_frame(ui, size);
                        if response.clicked() {
                            if player.player_state.get() == egui_video::PlayerState::Playing {
                                player.pause();
                            } else {
                                player.resume();
                            }
                        }
                    });
                    if show_file_info {
                        if let Some(name) = self.book_path.as_deref().and_then(Path::file_name) {
                            Overlay {
                                name: &name.to_string_lossy(),
                                page: None,
                                file: self.media_file_info,
                                dimensions: Some(player.size),
                                zoom: None,
                            }
                            .paint(
                                ui.painter(),
                                panel,
                                false,
                                self.state.language,
                            );
                        }
                    }
                    // 滑鼠滾輪調整音量：往上滾加大、往下滾減小（每個滾輪刻度約 5%）
                    if ui.ui_contains_pointer() {
                        let wheel = ui.input(|i| i.raw_scroll_delta.y);
                        if wheel != 0.0 {
                            let volume = (player.options.audio_volume.get() + wheel / 1000.0)
                                .clamp(0.0, 1.0);
                            player.options.set_audio_volume(volume);
                        }
                    }
                    // [video-safety] 解碼器內部 panic 時，標記起來，等這一幀結束後關閉播放器
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        player.process_state()
                    }))
                    .is_err()
                    {
                        video_panicked = true;
                        return;
                    }
                    if !matches!(
                        player.player_state.get(),
                        egui_video::PlayerState::Paused | egui_video::PlayerState::Stopped
                    ) {
                        ctx.request_repaint_after(Duration::from_millis(30));
                    }
                    return;
                }

                if continuous {
                    (continuous_failed, nav) =
                        self.show_continuous(ui, &mut presented, show_file_info);
                    return;
                }

                let panel = ui.available_rect_before_wrap();

                if frames.is_empty() {
                    ui.centered_and_justified(|ui| {
                        if !errors.is_empty() {
                            ui.label(errors.join("\n"));
                        } else if !has_book {
                            ui.label(status_text.clone());
                        } else if pending {
                            ui.label(tr(self.state.language, "載入中…"));
                        }
                    });
                    return;
                }

                let wheel_zoom =
                    ctx.input(|input| reader_zoom_wheel(input, panel, overlay_blocks_input));
                let rotation = self.rotation;
                if wheel_zoom != 0.0 {
                    let fixed_sizes = frames.iter().map(|(_, texture, original_size, trim)| {
                        let size = Fit::Fixed(100).page_size(texture.size_vec2(), *original_size);
                        (rotation.size(size), *trim)
                    });
                    let geometry = reader_tools::page_geometry(self.fit, rotation, fixed_sizes);
                    let content = spread_size(geometry.map(|g| g.size), self.cover_blank(&vis));
                    let current_scale = self.fit.scale(panel.size(), content);
                    self.fit = self.fit.step_fixed(current_scale, wheel_zoom > 0.0);
                }
                if !pending && use_resampler && !vis.is_empty() {
                    let dpi = ctx.pixels_per_point();
                    let requests = self.resize_group(&vis, panel.size(), dpi);
                    let neighbors =
                        self.resize_neighbors(vis[0], *vis.last().unwrap(), panel.size(), dpi);
                    if !self.resampler.prepare(ctx, &vis, requests, neighbors) {
                        pending = true;
                        frames.clone_from(&self.last_view);
                        if frames.is_empty() {
                            ui.centered_and_justified(|ui| {
                                ui.label(tr(self.state.language, "載入中…"));
                            });
                            return;
                        }
                    }
                }
                if !pending && errors.is_empty() {
                    self.last_view.clone_from(&frames);
                }
                let cover_blank = matches!(frames.as_slice(), [(0, ..)]) && self.cover_blank(&[0]);
                let fit = self.fit;
                let sizes = frames.iter().map(|(_, texture, original_size, trim)| {
                    (
                        rotation.size(fit.page_size(texture.size_vec2(), *original_size)),
                        *trim,
                    )
                });
                let geometry = reader_tools::page_geometry(fit, rotation, sizes);
                let content = spread_size(geometry.clone().map(|g| g.size), cover_blank);
                let scale = fit.scale(panel.size(), content);
                let imgs: Vec<_> = frames
                    .iter()
                    .zip(geometry)
                    .map(|((page, original, ..), geometry)| PaintPage {
                        index: *page,
                        texture: self.resampler.texture(original.id()),
                        original: original.id(),
                        source_width: rotation.size(original.size_vec2()).x,
                        geometry,
                    })
                    .collect();

                if fit == Fit::Window {
                    let (rect, response) =
                        ui.allocate_exact_size(panel.size(), egui::Sense::click());
                    paint_pages(
                        ui.painter(),
                        rect,
                        &imgs,
                        PagePaintOptions {
                            scale,
                            cover_blank,
                            first_page_right: self.rtl,
                            magnifier: self.magnifier_active,
                            pointer: ctx.input(|i| i.pointer.latest_pos()),
                            rotation,
                        },
                        &mut presented,
                    );
                    if !overlay_blocks_input {
                        let (turn, middle) =
                            paged_reader_clicks(&response, self.state.mouse_left_button_next);
                        nav = turn;
                        toggle_magnifier |= middle;
                    }
                } else {
                    let area = egui::ScrollArea::both()
                        .id_salt(PAGED_READER_SCROLL)
                        .drag_to_scroll(!overlay_blocks_input)
                        .auto_shrink([false, false]);
                    let shown_position = Some((self.page, rotation));
                    if !(pending && errors.is_empty())
                        && self.paged_scroll_position != shown_position
                    {
                        let id = ui.make_persistent_id(egui::Id::new(PAGED_READER_SCROLL));
                        egui::scroll_area::State::default().store(ctx, id);
                        self.paged_scroll_position = shown_position;
                    }
                    let previous_style = apply_page_scrollbar_style(ui);
                    area.show(ui, |ui| {
                        let viewport = ui.available_size();
                        let size = egui::vec2(
                            (content.x * scale).max(viewport.x),
                            (content.y * scale).max(viewport.y),
                        );
                        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                        paint_pages(
                            ui.painter(),
                            rect,
                            &imgs,
                            PagePaintOptions {
                                scale,
                                cover_blank,
                                first_page_right: self.rtl,
                                magnifier: self.magnifier_active,
                                pointer: ctx.input(|i| i.pointer.latest_pos()),
                                rotation,
                            },
                            &mut presented,
                        );
                        if !overlay_blocks_input {
                            let (turn, middle) =
                                paged_reader_clicks(&response, self.state.mouse_left_button_next);
                            if reader_tools::needs_pan(size, viewport) {
                                // The scroll area handles drag and inertia. Ignore both
                                // page buttons even on a short drag classified as a click.
                                if response.contains_pointer() {
                                    let dragging = ctx.input(|i| i.pointer.primary_down());
                                    ctx.set_cursor_icon(if dragging {
                                        egui::CursorIcon::Grabbing
                                    } else {
                                        egui::CursorIcon::Grab
                                    });
                                }
                            } else {
                                nav = turn;
                            }
                            toggle_magnifier |= middle;
                        }
                    });
                    restore_ui_style(ui, previous_style);
                }
                if show_file_info && !pending {
                    if let Some(book) = &self.book {
                        let pdf_name = self.book_path.as_deref().and_then(Path::file_name);
                        for (side, (page, texture, original_size, _)) in frames
                            .iter()
                            .enumerate()
                            .filter(|(_, (page, ..))| presented.contains(page))
                        {
                            let right = side == 1;
                            let mut area = panel;
                            if presented.len() > 1 {
                                if right {
                                    area.min.x = panel.center().x;
                                } else {
                                    area.max.x = panel.center().x;
                                }
                            }
                            let name = book.name(*page);
                            let overlay = if matches!(book, Book::Pdf { .. }) {
                                Overlay {
                                    name: pdf_name.and_then(|name| name.to_str()).unwrap_or(&name),
                                    page: Some((*page, book.len())),
                                    file: self.media_file_info,
                                    dimensions: None,
                                    zoom: None,
                                }
                            } else {
                                let Some(Slot::Ready(image)) = self.cache.get(page) else {
                                    continue;
                                };
                                let size = original_size.unwrap_or_else(|| texture.size_vec2());
                                let shown_width =
                                    rotation.size(imgs[side].geometry.texture_size).x * scale;
                                Overlay {
                                    name: &name,
                                    page: Some((*page, book.len())),
                                    file: image.file_info,
                                    dimensions: image.uncropped_size.or(Some(size)),
                                    zoom: Some(shown_width / size.x),
                                }
                            };
                            overlay.paint(ui.painter(), area, right, self.state.language);
                        }
                    }
                }
            });

        if fullscreen_reader {
            let page = if continuous {
                Some((self.page, self.page))
            } else {
                vis.first().copied().zip(vis.last().copied())
            };
            let ready =
                page.filter(|(first, _)| presented.contains(first) && (continuous || !pending));
            self.reader_hud.show(
                ctx,
                self.state.shows_file_info(),
                ready,
                len,
                overlay_blocks_input,
                toast_notice.is_some(),
            );
        }
        if let Some(dialog) = &mut self.page_jump {
            let outcome = dialog.show(ctx, len, lang);
            if let page_jump::Outcome::Jump(page) = outcome {
                new_page = Some(page);
            }
            if !matches!(outcome, page_jump::Outcome::Pending) {
                self.page_jump = None;
                ctx.request_repaint();
            }
        }
        self.quick_preview.show(
            ctx,
            lang,
            self.state.shows_file_info(),
            toast_notice.is_some(),
        );
        if let Some((message, alpha)) = toast_notice {
            theme::paint_toast(ctx, &message, alpha, self.fullscreen);
        }

        if (!continuous && pending) || ctx.input(|i| i.viewport().minimized == Some(true)) {
            // The previous view may be drawn while the new pages are still loading.
            presented.clear();
        }
        if continuous {
            self.continuous.remember_presented(&presented);
        } else if !vis.is_empty()
            && vis
                .iter()
                .all(|page| presented.contains(page) && self.cacheable_page(*page))
        {
            self.recent_pages.record(&vis);
        }
        if self.reading_round.is_tracking() {
            let read_pages: Vec<_> = presented.iter().copied().filter(|page| {
                matches!(self.cache.get(page), Some(Slot::Ready(image)) if !image.preview_only)
            }).collect();
            self.reading_round.presented(self.page, &read_pages);
        }
        let destination_failed = if continuous {
            (self.page == 0 && continuous_failed) || (self.page != 0 && !presented.contains(&0))
        } else {
            !errors.is_empty()
        };
        if destination_failed
            && self
                .pending_finish
                .as_ref()
                .is_some_and(|p| self.book_path.as_ref() == Some(&p.destination))
        {
            self.cancel_pending_finish();
        }
        let destination_visible = if continuous {
            presented.contains(&0)
                && matches!(self.cache.get(&0), Some(Slot::Ready(page)) if !page.preview_only)
        } else {
            !presented.is_empty()
        };
        let painted_destination = destination_visible
            && !destination_failed
            && self
                .pending_finish
                .as_ref()
                .is_some_and(|p| self.book_path.as_ref() == Some(&p.destination));
        let painted_generation = self.page_gen.load(SeqCst);

        // ── 套用操作結果 ──
        for a in actions {
            match a {
                UiAction::Open(p) => self.open_entry(p),
                UiAction::Browse(d) => self.browse_to(d),
                UiAction::CloseBook => self.close_book(),
                UiAction::GotoPage(i) => self.jump_to_page(i),
            }
            ctx.request_repaint();
        }

        if toggle_magnifier {
            self.magnifier_active = !self.magnifier_active;
        }

        if let Some(p) = open_selected {
            self.open_entry(p);
            ctx.request_repaint();
        }

        match nav {
            Some(Nav::Previous) => {
                self.go_prev(ctx);
                ctx.request_repaint();
            }
            Some(Nav::Next) => {
                self.go_next(ctx, true);
                ctx.request_repaint();
            }
            None => {}
        }
        match jump {
            Some(0) if self.video_player.is_some() => self.switch_video(false),
            Some(0) if browsing => self.switch_browse_folder(false),
            Some(0) => self.switch_book(false, true),
            Some(1) => self.go_prev(ctx),
            Some(2) => self.go_next(ctx, true),
            Some(3) if self.video_player.is_some() => self.switch_video(true),
            Some(3) if browsing => self.switch_browse_folder(true),
            Some(3) => self.switch_book(true, true),
            _ => {}
        }
        if let Some(p) = new_page {
            self.jump_to_page(p);
            ctx.request_repaint();
        }

        if close_requested {
            self.close_book();
            ctx.request_repaint();
        }
        if go_up {
            self.go_up_dir();
            ctx.request_repaint();
        }
        if want_refresh {
            self.refresh();
            ctx.request_repaint();
        }
        if self.sort != sort_before {
            self.apply_sort();
            ctx.request_repaint();
        }
        if let Some(action) = finish_action {
            self.change_finish_action(action);
            ctx.request_repaint();
        }
        if painted_destination
            && painted_generation == self.page_gen.load(SeqCst)
            && !want_open_file
            && !want_open_dir
            && !ctx.input(|i| i.viewport().close_requested())
        {
            self.confirm_finish(ctx);
        }

        let preferences_after = (self.reading_preferences(), self.image, self.sort);
        if preferences_after != preferences_before {
            self.spread_layout.cancel_turns();
            self.remember_preferences();
            self.save_due = Some(Instant::now() + Duration::from_millis(1000));
        }

        if toggle_fullscreen {
            self.fullscreen = !self.fullscreen;
            #[cfg(windows)]
            if self.fullscreen {
                self.windowed = windows_fullscreen::enter(_frame);
            } else {
                windows_fullscreen::leave(_frame, self.windowed.take());
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }

        if want_open_file {
            let extensions: Vec<_> = ARCHIVE_EXTS
                .iter()
                .chain(IMAGE_EXTS)
                .chain(VIDEO_EXTS)
                .copied()
                .chain(std::iter::once("pdf"))
                .collect();
            if let Some(p) = rfd::FileDialog::new()
                .add_filter(tr(self.state.language, "漫畫 / 圖片 / 影片"), &extensions)
                .pick_file()
            {
                self.open_path(p);
            }
            ctx.request_repaint();
        }
        if want_open_dir {
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                self.browse_to(p);
            }
            ctx.request_repaint();
        }

        if !overlay_blocks_input
            && self.page_jump.is_none()
            && !self.page_scrub.is_dragging()
            && matches!(self.playback, Playback::Forward | Playback::Reverse)
        {
            if self.book.is_none() && self.loading.is_none() {
                self.stop_playback();
            } else if self.book.is_some() && self.loading.is_none() {
                let pages = self.visible_pages(ctx);
                let key = PlaybackKey {
                    book: self.book_path.clone(),
                    pages: pages.clone(),
                    reverse: self.playback == Playback::Reverse,
                    spread: self.spread && !self.continuous_reading,
                };
                if self.playback_key.as_ref() != Some(&key) {
                    self.playback_key = Some(key);
                    self.playback_due = None;
                    self.animation_clock = AnimationClock::new(self.page);
                }

                let ready = !(self.spread
                    && !self.continuous_reading
                    && self.spread_layout.waiting_for(self.page))
                    && pages
                        .iter()
                        .all(|i| !matches!(self.cache.get(i), None | Some(Slot::Pending(_))));
                if ready {
                    let now = Instant::now();
                    if self.playback_due.is_some_and(|due| now >= due) {
                        if self.playback == Playback::Forward {
                            self.go_next(ctx, false);
                        } else {
                            self.go_prev(ctx);
                        }
                        self.playback_due = None;
                        self.playback_key = None;
                        self.animation_clock = AnimationClock::new(self.page);
                        ctx.request_repaint();
                    } else if self.playback_due.is_none() {
                        let animation_duration = pages
                            .iter()
                            .filter_map(|i| match self.cache.get(i) {
                                Some(Slot::Ready(image)) => image.animation_duration(),
                                _ => None,
                            })
                            .max();
                        let spread_interval = if self.spread && !self.continuous_reading {
                            self.playback_interval.saturating_mul(2)
                        } else {
                            self.playback_interval
                        };
                        let delay = animation_duration.unwrap_or(spread_interval);
                        self.playback_due = Some(now + delay);
                    }
                    if let Some(due) = self.playback_due {
                        ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
                    }
                }
            }
        }

        if video_panicked {
            // [video-safety] 影片解碼器內部發生錯誤（常見於格式特殊的 AVI / MPG）：關掉播放器並提示
            self.close_book();
            self.notice = Some((
                "這部影片無法播放（解碼器發生內部錯誤）".to_string(),
                Instant::now(),
            ));
        }
        // 影片音量有變動（滑桿或 ↑ / ↓）：記下來，稍後寫入設定檔（拖動滑桿時不會每幀寫硬碟）
        if let Some(player) = self.video_player.as_ref() {
            let volume = player.options.audio_volume.get();
            if volume.is_finite() {
                let volume = volume.clamp(0.0, 1.0);
                if (volume - self.video_volume).abs() > 0.001 {
                    self.video_volume = volume;
                    self.state.video_volume = Some(volume);
                    self.save_due = Some(Instant::now() + Duration::from_millis(1000));
                }
            }
        }
        if self.book.is_some()
            && self.page != self.saved_page
            && (!self.continuous_reading || !self.continuous.has_seek())
        {
            self.persist();
        }
        self.flush_due_save(ctx);
    }
}

impl App {
    fn flush_due_save(&mut self, ctx: &egui::Context) {
        if self.spread_layout.dirty && self.spread_layout.aspect_key.is_some() {
            self.save_due
                .get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
        }
        if let Some(due) = self.save_due {
            let closing = ctx.input(|i| i.viewport().close_requested());
            let now = Instant::now();
            if closing || now >= due {
                self.save_aspects();
                self.state.save();
                self.save_due = None;
            } else {
                ctx.request_repaint_after(due - now);
            }
        }
    }
}

// ───────────────────────── 字型與進入點 ─────────────────────────

/// egui 內建字型沒有中日文，所以載入系統上的 CJK 字型
fn setup_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msjh.ttc", // 微軟正黑體
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\meiryo.ttc",
        r"C:\Windows\Fonts\YuGothM.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk".to_owned(), egui::FontData::from_owned(bytes));
            // Keep proportional CJK+Latin baseline consistent across Windows and macOS.
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// macOS：接收 Finder 開檔的 Apple Event（實作在 src/macos_open.m）
#[cfg(target_os = "macos")]
mod macos_open {
    use eframe::egui;
    use std::ffi::{c_char, CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static CTX: OnceLock<egui::Context> = OnceLock::new();

    extern "C" {
        fn ry_install_open_handler(cb: extern "C" fn(*const c_char));
    }

    extern "C" fn on_open(path: *const c_char) {
        if path.is_null() {
            return;
        }
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        if let Ok(mut pending) = PENDING.lock() {
            pending.push(PathBuf::from(OsStr::from_bytes(bytes)));
        }
        // App 閒置時不會重畫，要主動喚醒才會處理
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
    }

    /// 必須在 eframe::run_native 之前呼叫（要趕在 AppKit 完成啟動前註冊）
    pub fn install() {
        unsafe { ry_install_open_handler(on_open) }
    }

    pub fn set_ctx(ctx: &egui::Context) {
        let _ = CTX.set(ctx.clone());
    }

    /// 一次選多個檔案時只開最後一個（App 一次只顯示一本）
    pub fn take() -> Option<PathBuf> {
        PENDING.lock().ok()?.drain(..).last()
    }
}

/// 視窗左上角與工作列的圖示（從 assets/icon.ico 載入）
fn load_window_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.ico"))
        .ok()?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    let arg = std::env::args_os().nth(1).map(PathBuf::from);
    #[cfg(target_os = "macos")]
    macos_open::install();
    let options = eframe::NativeOptions {
        viewport: {
            let mut vb = egui::ViewportBuilder::default()
                .with_inner_size([1280.0, 800.0])
                .with_min_inner_size([640.0, 400.0])
                .with_title("RY MangaReader");
            if let Some(icon) = load_window_icon() {
                vb = vb.with_icon(icon);
            }
            vb
        },
        ..Default::default()
    };
    eframe::run_native(
        "RY MangaReader",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            #[cfg(target_os = "macos")]
            macos_open::set_ctx(&cc.egui_ctx);
            theme::apply_theme(&cc.egui_ctx);
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
            Ok(Box::new(App::new(arg, cc.egui_ctx.clone())))
        }),
    )
}
