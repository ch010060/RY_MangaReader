// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{MAX_DECODE_ALLOC, MAX_DECODE_SIDE};
use image::{imageops, RgbaImage};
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

struct Decoder<'a>(
    NonNull<avif::avifDecoder>,
    std::marker::PhantomData<&'a [u8]>,
);

impl Drop for Decoder<'_> {
    fn drop(&mut self) {
        // SAFETY: This guard exclusively owns the decoder returned by libavif.
        unsafe { avif::avifDecoderDestroy(self.0.as_ptr()) }
    }
}

fn parse(bytes: &[u8], source_len: u64, max_pixels: u64) -> Result<Decoder<'_>, String> {
    // SAFETY: The guard owns the C allocation and keeps the input borrowed.
    unsafe {
        let decoder = Decoder(
            NonNull::new(avif::avifDecoderCreate())
                .ok_or_else(|| "無法配置 AVIF 解碼器".to_string())?,
            std::marker::PhantomData,
        );
        let ptr = decoder.0.as_ptr();
        (*ptr).imageDimensionLimit = MAX_DECODE_SIDE;
        (*ptr).imageSizeLimit = max_pixels as u32;
        (*ptr).imageCountLimit = 1;
        (*ptr).ignoreExif = 1;
        (*ptr).ignoreXMP = 1;

        let mut result = avif::avifDecoderSetIOMemory(ptr, bytes.as_ptr(), bytes.len());
        if result == avif::AVIF_RESULT_OK {
            // A header probe only has the prefix. libavif checks the declared
            // item lengths against sizeHint, but its memory reader separately
            // clamps every read to bytes.len().
            (*(*ptr).io).sizeHint = source_len;
            result = avif::avifDecoderParse(ptr);
        }
        if result != avif::AVIF_RESULT_OK {
            return Err(format!("無法解碼 AVIF（libavif 錯誤 {result}）"));
        }
        Ok(decoder)
    }
}

fn presentation(
    decoded: &avif::avifImage,
    max_pixels: u64,
) -> Result<(avif::avifCropRect, u8, Option<u8>), String> {
    let (width, height) = (decoded.width, decoded.height);
    let pixel_count = u64::from(width) * u64::from(height);
    if pixel_count == 0
        || width > MAX_DECODE_SIDE
        || height > MAX_DECODE_SIDE
        || pixel_count > max_pixels
        || pixel_count > MAX_DECODE_ALLOC / 4
    {
        return Err(format!("AVIF 圖片尺寸過大（{width}×{height}），已略過"));
    }
    let mut crop = avif::avifCropRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let flags = decoded.transformFlags;
    if flags & avif::AVIF_TRANSFORM_CLAP != 0 {
        // SAFETY: All inputs and outputs live throughout this call.
        let valid = unsafe {
            avif::avifCropRectFromCleanApertureBox(
                &mut crop,
                &decoded.clap,
                width,
                height,
                &mut avif::avifDiagnostics::default(),
            )
        };
        if valid == 0
            || crop.width == 0
            || crop.height == 0
            || crop.width > width
            || crop.height > height
            || crop.x > width - crop.width
            || crop.y > height - crop.height
        {
            return Err("AVIF 裁切範圍無效".to_string());
        }
    }
    let rotation = if flags & avif::AVIF_TRANSFORM_IROT != 0 {
        decoded.irot.angle
    } else {
        0
    };
    let mirror = (flags & avif::AVIF_TRANSFORM_IMIR != 0).then_some(decoded.imir.axis);
    Ok((crop, rotation, mirror))
}

pub(super) fn dimensions(bytes: &[u8], source_len: u64) -> Option<(u32, u32)> {
    let decoder = parse(bytes, source_len, crate::MAX_DECODE_PIXELS).ok()?;
    // SAFETY: After parsing the decoder owns the image metadata until drop.
    let image = unsafe { decoder.0.as_ref().image.as_ref()? };
    let (crop, rotation, _) = presentation(image, crate::MAX_DECODE_PIXELS).ok()?;
    Some(if rotation == 1 || rotation == 3 {
        (crop.height, crop.width)
    } else {
        (crop.width, crop.height)
    })
}

pub(super) fn decode(bytes: &[u8], max_pixels: u64) -> Result<image::DynamicImage, String> {
    // SAFETY: The decoder guard owns the C allocation and its decoded image. The
    // input outlives the decoder, and RGB conversion borrows a sized Rust buffer.
    let (pixels, width, height, crop, rotation, mirror) = unsafe {
        let decoder = parse(bytes, bytes.len() as u64, max_pixels)?;
        let ptr = decoder.0.as_ptr();
        let result = avif::avifDecoderNextImage(ptr);
        if result != avif::AVIF_RESULT_OK {
            return Err(format!("無法解碼 AVIF（libavif 錯誤 {result}）"));
        }
        let decoded = (*ptr)
            .image
            .as_ref()
            .ok_or_else(|| "AVIF 未包含圖片".to_string())?;
        let (crop, rotation, mirror) = presentation(decoded, max_pixels)?;
        let (width, height) = (decoded.width, decoded.height);
        let pixel_count = u64::from(width) * u64::from(height);

        let mut pixels = allocate_pixels((pixel_count * 4) as usize)?;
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

        (pixels, width, height, crop, rotation, mirror)
    };
    apply_presentation(pixels, width, height, crop, rotation, mirror)
        .map(image::DynamicImage::ImageRgba8)
}

fn allocate_pixels(len: usize) -> Result<Vec<u8>, String> {
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).map_err(|e| e.to_string())?;
    pixels.resize(len, 0);
    Ok(pixels)
}

fn apply_presentation(
    mut pixels: Vec<u8>,
    width: u32,
    height: u32,
    crop: avif::avifCropRect,
    rotation: u8,
    mirror: Option<u8>,
) -> Result<RgbaImage, String> {
    // MIAF applies the clean aperture first, then rotation, then mirroring.
    if (crop.width, crop.height) != (width, height) {
        let stride = width as usize * 4;
        let row_bytes = crop.width as usize * 4;
        let first = crop.y as usize * stride + crop.x as usize * 4;
        for row in 0..crop.height as usize {
            let source = first + row * stride;
            pixels.copy_within(source..source + row_bytes, row * row_bytes);
        }
        pixels.truncate(row_bytes * crop.height as usize);
    }
    let mut image = RgbaImage::from_raw(crop.width, crop.height, pixels)
        .ok_or_else(|| "無法建立 AVIF 圖片".to_string())?;

    match rotation {
        0 => {}
        1 | 3 => {
            let mut rotated = RgbaImage::from_raw(
                image.height(),
                image.width(),
                allocate_pixels(image.as_raw().len())?,
            )
            .ok_or_else(|| "無法建立旋轉後的 AVIF 圖片".to_string())?;
            // AVIF uses counter-clockwise angles, imageops uses clockwise.
            let result = if rotation == 1 {
                imageops::rotate270_in(&image, &mut rotated)
            } else {
                imageops::rotate90_in(&image, &mut rotated)
            };
            result.map_err(|e| e.to_string())?;
            image = rotated;
        }
        2 => imageops::rotate180_in_place(&mut image),
        _ => return Err("AVIF 旋轉角度無效".to_string()),
    }

    match mirror {
        None => {}
        Some(0) => imageops::flip_vertical_in_place(&mut image),
        Some(1) => imageops::flip_horizontal_in_place(&mut image),
        Some(_) => return Err("AVIF 鏡像方向無效".to_string()),
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use crate::{decode_dynamic, load_page_frames, make_thumb, Book, SortKey, SortSpec};
    use std::{fs, io::Write, time::Duration};

    // 8×6 red RGBA with alpha 128, encoded with Pillow's AVIF writer.
    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/transparent.avif");

    #[test]
    fn decodes_transparent_avif_and_rejects_truncated_input() {
        let rgba = decode_dynamic(SAMPLE).unwrap().image.into_rgba8();
        assert_eq!(rgba.dimensions(), (8, 6));
        let [r, g, b, a] = rgba.get_pixel(0, 0).0;
        assert!(r >= 250 && g <= 5 && b <= 5);
        assert_eq!(a, 128);
        assert!(decode_dynamic(&SAMPLE[..128]).is_err());
    }

    #[test]
    fn applies_avif_presentation_to_pages_and_thumbnails() {
        // A 10×8 raster with a black border. avifenc -l --crop 2,2,6,4 --irot 1 --imir 1.
        let bytes = include_bytes!("../tests/fixtures/presentation.avif");
        let rgba = decode_dynamic(bytes).unwrap().image.into_rgba8();
        assert_eq!(rgba.dimensions(), (4, 6));
        assert_eq!(rgba.get_pixel(0, 0).0, [0, 255, 255, 255]);
        assert_eq!(rgba.get_pixel(3, 0).0, [0, 0, 255, 255]);
        assert_eq!(rgba.get_pixel(0, 2).0, [255, 0, 255, 255]);
        assert_eq!(rgba.get_pixel(3, 2).0, [0, 255, 0, 255]);
        assert_eq!(rgba.get_pixel(0, 5).0, [255, 255, 0, 255]);
        assert_eq!(rgba.get_pixel(3, 5).0, [255, 0, 0, 255]);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presentation.avif");
        fs::write(&path, bytes).unwrap();
        let thumb = make_thumb(&path).unwrap();
        assert!(thumb.size[0] < thumb.size[1]);
        assert_eq!(thumb.pixels[0].to_array(), [0, 255, 255, 255]);
        assert_eq!(thumb.pixels.last().unwrap().to_array(), [255, 0, 0, 255]);
    }

    #[test]
    fn opens_avif_pages_and_thumbnails_from_folders_and_cbz() {
        let dir = tempfile::tempdir().unwrap();
        let image_path = dir.path().join("001.AVIF");
        fs::write(&image_path, SAMPLE).unwrap();
        let cbz_path = dir.path().join("book.cbz");
        let mut archive = zip::ZipWriter::new(fs::File::create(&cbz_path).unwrap());
        let modified = zip::DateTime::from_date_and_time(2021, 5, 18, 13, 37, 12).unwrap();
        archive
            .start_file(
                "001.AVIF",
                zip::write::SimpleFileOptions::default().last_modified_time(modified),
            )
            .unwrap();
        archive.write_all(SAMPLE).unwrap();
        archive.finish().unwrap();

        let sort = SortSpec {
            key: SortKey::Name,
            asc: true,
        };
        for path in [&image_path, &cbz_path] {
            let (book, opened_path, _) = Book::open(path, sort).unwrap();
            let page = load_page_frames(book.page_source(0, Some(&opened_path)).unwrap()).unwrap();
            assert_eq!(page.frames.len(), 1);
            assert_eq!(page.frames[0].0.size, [8, 6]);
            assert_eq!(page.frames[0].1, Duration::ZERO);
            assert_eq!(page.file_info.bytes, Some(SAMPLE.len() as u64));
            assert_eq!(page.file_info.image_format, Some("AVIF"));
            if path == &cbz_path {
                let expected = chrono::NaiveDate::from_ymd_opt(2021, 5, 18)
                    .unwrap()
                    .and_hms_opt(13, 37, 12);
                assert_eq!(page.file_info.modified, expected);
            }
            assert_eq!(make_thumb(path).unwrap().pixels[0].a(), 128);
        }
    }
}
