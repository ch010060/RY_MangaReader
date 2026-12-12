// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// Only accelerate complete JPEGs that benefit from at least 2x downsampling.
/// Other formats and native decoder failures retain the regular reader path.
#[cfg(any(target_os = "macos", windows))]
pub(super) fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    use super::THUMB_GEN_SIDE;
    use image::ImageDecoder;
    #[cfg(target_os = "macos")]
    use macos as native;
    #[cfg(windows)]
    use windows as native;

    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    // Apply the same input dimension, pixel and allocation limits as full reads.
    let (width, height) = super::limited_decoder(bytes, image::ImageFormat::Jpeg)
        .ok()?
        .dimensions();
    if width == 0 || height == 0 || width.max(height) < 2 * THUMB_GEN_SIDE {
        return None;
    }
    // Match DynamicImage::thumbnail even when the native decoder rounds differently.
    let scale = f64::from(THUMB_GEN_SIDE) / f64::from(width.max(height));
    let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
    native::decode(bytes, width, height, scaled(width), scaled(height))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn decode(_: &[u8]) -> Option<image::RgbaImage> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::jpeg::JpegEncoder, Rgb, RgbImage};

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let image = RgbImage::from_fn(w, h, |x, y| {
            if x < w / 2 && y < h / 2 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        });
        let mut data = Vec::new();
        JpegEncoder::new(&mut data).encode_image(&image).unwrap();
        data
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn large_jpeg_preserves_aspect_orientation_and_channels() {
        let bytes = jpeg(1025, 1537);
        let thumb = decode(&bytes).expect("native JPEG decoder");
        assert_eq!(thumb.dimensions(), (171, 256));
        let [r, _, b, a] = thumb.get_pixel(16, 16).0;
        assert!(r > 240 && b < 15 && a == 255);
        let [r, _, b, a] = thumb.get_pixel(16, 240).0;
        assert!(b > 240 && r < 15 && a == 255);
    }

    #[test]
    fn unsupported_inputs_keep_original_thumbnail_path() {
        let mut trailing = jpeg(640, 512);
        trailing.extend_from_slice(b"trailing data");
        for bytes in [jpeg(63, 37), trailing] {
            assert!(decode(&bytes).is_none());
            let expected = crate::thumbnail_color(crate::decode_dynamic(&bytes).unwrap().image);
            assert_eq!(crate::image_thumbnail(&bytes).unwrap(), expected);
        }
        assert!(decode(b"not a jpeg").is_none());
        assert!(crate::image_thumbnail(&[0xff, 0xd8, 0xff, 0xd9]).is_none());
    }

    #[test]
    fn native_path_respects_reader_dimension_limits() {
        let mut bytes = jpeg(640, 480);
        let start = bytes.windows(2).position(|v| v == [0xff, 0xc0]).unwrap();
        bytes[start + 5..start + 9].copy_from_slice(&[0x27, 0x10, 0x27, 0x10]);
        assert!(decode(&bytes).is_none());
        assert!(crate::image_thumbnail(&bytes).is_none());
    }
}
