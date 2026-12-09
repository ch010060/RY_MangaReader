// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{MAX_DECODE_ALLOC, MAX_DECODE_PIXELS, MAX_DECODE_SIDE};
use libavif_sys as avif;
use std::ptr::NonNull;

pub(super) fn is_avif(bytes: &[u8]) -> bool {
    let input = avif::avifROData {
        data: bytes.as_ptr(),
        size: bytes.len(),
    };
    // SAFETY: The descriptor and its byte slice are live throughout the call.
    unsafe { avif::avifPeekCompatibleFileType(&input) != 0 }
}

struct Decoder(NonNull<avif::avifDecoder>);

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: This guard exclusively owns the decoder returned by libavif.
        unsafe { avif::avifDecoderDestroy(self.0.as_ptr()) }
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    // SAFETY: The decoder guard owns the C allocation and its decoded image. The
    // input outlives the decoder, and RGB conversion borrows a sized Rust buffer.
    unsafe {
        let decoder = Decoder(
            NonNull::new(avif::avifDecoderCreate())
                .ok_or_else(|| "無法配置 AVIF 解碼器".to_string())?,
        );
        let ptr = decoder.0.as_ptr();
        (*ptr).imageDimensionLimit = MAX_DECODE_SIDE;
        (*ptr).imageSizeLimit = MAX_DECODE_PIXELS as u32;
        (*ptr).imageCountLimit = 1;
        (*ptr).ignoreExif = 1;
        (*ptr).ignoreXMP = 1;

        let mut result = avif::avifDecoderSetIOMemory(ptr, bytes.as_ptr(), bytes.len());
        if result == avif::AVIF_RESULT_OK {
            result = avif::avifDecoderParse(ptr);
        }
        if result == avif::AVIF_RESULT_OK {
            result = avif::avifDecoderNextImage(ptr);
        }
        if result != avif::AVIF_RESULT_OK {
            return Err(format!("無法解碼 AVIF（libavif 錯誤 {result}）"));
        }

        let decoded = (*ptr)
            .image
            .as_ref()
            .ok_or_else(|| "AVIF 未包含圖片".to_string())?;
        let (width, height) = (decoded.width, decoded.height);
        let pixel_count = u64::from(width) * u64::from(height);
        if pixel_count == 0
            || width > MAX_DECODE_SIDE
            || height > MAX_DECODE_SIDE
            || pixel_count > MAX_DECODE_PIXELS
            || pixel_count > MAX_DECODE_ALLOC / 4
        {
            return Err(format!("AVIF 圖片尺寸過大（{width}×{height}），已略過"));
        }
        let size = (pixel_count * 4) as usize;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(size).map_err(|e| e.to_string())?;
        pixels.resize(size, 0);

        let mut rgb = avif::avifRGBImage::default();
        avif::avifRGBImageSetDefaults(&mut rgb, decoded);
        rgb.depth = 8;
        rgb.format = avif::AVIF_RGB_FORMAT_RGBA;
        rgb.pixels = pixels.as_mut_ptr();
        rgb.rowBytes = width * 4;
        let result = avif::avifImageYUVToRGB(decoded, &mut rgb);
        if result != avif::AVIF_RESULT_OK {
            return Err(format!("無法轉換 AVIF 像素（libavif 錯誤 {result}）"));
        }

        image::RgbaImage::from_raw(width, height, pixels)
            .map(image::DynamicImage::ImageRgba8)
            .ok_or_else(|| "無法建立 AVIF 圖片".to_string())
    }
}

#[cfg(test)]
mod tests {
    use crate::{decode_dynamic, load_page_frames, make_thumb, Book, SortKey, SortSpec};
    use std::{fs, io::Write, time::Duration};

    // 8×6 red RGBA with alpha 128, encoded with Pillow's AVIF writer.
    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/transparent.avif");

    #[test]
    fn decodes_transparent_avif_and_rejects_truncated_input() {
        let rgba = decode_dynamic(SAMPLE).unwrap().into_rgba8();
        assert_eq!(rgba.dimensions(), (8, 6));
        let [r, g, b, a] = rgba.get_pixel(0, 0).0;
        assert!(r >= 250 && g <= 5 && b <= 5);
        assert_eq!(a, 128);
        assert!(decode_dynamic(&SAMPLE[..128]).is_err());
    }

    #[test]
    fn opens_avif_pages_and_thumbnails_from_folders_and_cbz() {
        let dir = tempfile::tempdir().unwrap();
        let image_path = dir.path().join("001.AVIF");
        fs::write(&image_path, SAMPLE).unwrap();
        let cbz_path = dir.path().join("book.cbz");
        let mut archive = zip::ZipWriter::new(fs::File::create(&cbz_path).unwrap());
        archive
            .start_file("001.AVIF", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(SAMPLE).unwrap();
        archive.finish().unwrap();

        let sort = SortSpec {
            key: SortKey::Name,
            asc: true,
        };
        for path in [&image_path, &cbz_path] {
            let (book, opened_path, _) = Book::open(path, sort).unwrap();
            let frames =
                load_page_frames(book.page_source(0, Some(&opened_path)).unwrap()).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0.size, [8, 6]);
            assert_eq!(frames[0].1, Duration::ZERO);
            assert_eq!(make_thumb(path).unwrap().pixels[0].a(), 128);
        }
    }
}
