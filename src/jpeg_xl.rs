use image::{DynamicImage, RgbImage, RgbaImage};
use jxl_oxide::{AllocTracker, EnumColourEncoding, InitializeResult, JxlImage, RenderingIntent};

use crate::{MAX_DECODE_ALLOC, MAX_DECODE_PIXELS, MAX_DECODE_SIDE};

pub fn is_jpeg_xl(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\x0a") || bytes.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n")
}

fn parse_header(mut input: &[u8]) -> Result<(JxlImage, &[u8]), String> {
    let mut decoder = JxlImage::builder()
        .alloc_tracker(AllocTracker::with_limit(MAX_DECODE_ALLOC as usize))
        .build_uninit();

    // Read the header first so large images can be rejected before feeding the full payload.
    let image = loop {
        let chunk = &input[..input.len().min(4096)];
        let consumed = decoder
            .feed_bytes(chunk)
            .map_err(|error| error.to_string())?;
        input = &input[consumed..];
        match decoder.try_init().map_err(|error| error.to_string())? {
            InitializeResult::Initialized(image) => break image,
            InitializeResult::NeedMoreData(next) if consumed > 0 => decoder = next,
            InitializeResult::NeedMoreData(_) => return Err("JPEG XL 檔頭不完整".to_owned()),
        }
    };
    let (width, height) = (image.width(), image.height());
    if width == 0
        || height == 0
        || width > MAX_DECODE_SIDE
        || height > MAX_DECODE_SIDE
        || u64::from(width) * u64::from(height) > MAX_DECODE_PIXELS
    {
        return Err(format!("圖片尺寸過大（{width}×{height}），已略過"));
    }

    Ok((image, input))
}

pub(super) fn dimensions(input: &[u8]) -> Option<(u32, u32)> {
    let (image, _) = parse_header(input).ok()?;
    Some((image.width(), image.height()))
}

pub fn decode(input: &[u8]) -> Result<(DynamicImage, bool), String> {
    let (mut image, mut input) = parse_header(input)?;
    let (width, height) = (image.width(), image.height());
    let preview_only = image.image_header().metadata.animation.is_some();
    while !input.is_empty() && !image.is_loading_done() {
        if preview_only && image.num_loaded_keyframes() > 0 {
            break;
        }
        let chunk = &input[..input.len().min(64 * 1024)];
        let consumed = image.feed_bytes(chunk).map_err(|error| error.to_string())?;
        if consumed == 0 {
            break;
        }
        input = &input[consumed..];
    }
    if image.num_loaded_keyframes() == 0 || (!preview_only && !image.is_loading_done()) {
        return Err("JPEG XL 圖片資料不完整".to_owned());
    }

    image.set_cms(jxl_oxide::Moxcms);
    image.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
    let frame = image.render_frame(0).map_err(|error| error.to_string())?;
    let mut stream = frame.stream();
    let channels = stream.channels();
    let mut pixels = vec![0u8; width as usize * height as usize * channels as usize];
    if (stream.width(), stream.height()) != (width, height)
        || stream.write_to_buffer(&mut pixels) != pixels.len()
    {
        return Err("JPEG XL 畫格尺寸不符".to_owned());
    }
    let decoded = match channels {
        3 => RgbImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgb8),
        4 => RgbaImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgba8),
        _ => None,
    };
    decoded
        .map(|image| (image, preview_only))
        .ok_or_else(|| "不支援的 JPEG XL 色彩格式".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_page_frames, make_thumb, safe_decode_page, Book, SortKey, SortSpec};
    use image::ImageFormat;
    use std::fs::{self, File};
    use std::io::{Cursor, Write};

    const STILL: &[u8] = include_bytes!("../tests/fixtures/transparent.jxl");
    const ANIMATED: &[u8] = include_bytes!("../tests/fixtures/two-frames.jxl");

    #[test]
    fn jpeg_xl_transparency_and_truncated_input() {
        assert!(is_jpeg_xl(STILL));
        let (image, preview) = decode(STILL).unwrap();
        assert!(!preview);
        assert_eq!(image.width(), 8);
        assert_eq!(image.height(), 6);
        assert_eq!(image.into_rgba8().get_pixel(0, 0)[3], 128);
        assert!(safe_decode_page(&STILL[..20]).is_err());
    }

    fn make_tiff(page_count: usize) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut output).unwrap();
        for _ in 0..page_count {
            encoder
                .write_image::<tiff::encoder::colortype::RGB8>(8, 6, &[210; 8 * 6 * 3])
                .unwrap();
        }
        output.into_inner()
    }

    #[test]
    fn multipage_and_animated_inputs_are_preview_only() {
        let tiff = safe_decode_page(&make_tiff(2)).unwrap();
        assert!(tiff.preview_only);
        assert_eq!(tiff.frames[0].0.size, [8, 6]);
        let jxl = safe_decode_page(ANIMATED).unwrap();
        assert!(jxl.preview_only);
        assert_eq!(jxl.frames[0].0.size, [8, 6]);
    }

    #[test]
    fn new_formats_open_as_files_folder_covers_and_cbz_pages() {
        let temp = tempfile::tempdir().unwrap();
        let sort = SortSpec {
            key: SortKey::Name,
            asc: true,
        };
        let cases = [
            ("TIF", "TIFF", Some(make_tiff(1)), None),
            ("TIFF", "TIFF", Some(make_tiff(1)), None),
            ("JXL", "JPEG XL", Some(STILL.to_vec()), None),
            ("ICO", "ico", None, Some(ImageFormat::Ico)),
            ("JFIF", "JPEG", None, Some(ImageFormat::Jpeg)),
            ("JPE", "JPEG", None, Some(ImageFormat::Jpeg)),
        ];
        for (extension, format, bytes, encoder) in cases {
            let folder = temp.path().join(extension);
            fs::create_dir(&folder).unwrap();
            let filename = format!("01.{extension}");
            let path = folder.join(&filename);
            if let Some(bytes) = bytes {
                fs::write(&path, bytes).unwrap();
            } else if encoder == Some(ImageFormat::Ico) {
                RgbaImage::from_pixel(8, 6, image::Rgba([210, 70, 50, 128]))
                    .save_with_format(&path, ImageFormat::Ico)
                    .unwrap();
            } else {
                RgbImage::from_pixel(8, 6, image::Rgb([210, 70, 50]))
                    .save_with_format(&path, encoder.unwrap())
                    .unwrap();
            }
            let container = temp.path().join(format!("{extension}.cbz"));
            let mut archive = zip::ZipWriter::new(File::create(&container).unwrap());
            archive
                .start_file(filename, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(&fs::read(&path).unwrap()).unwrap();
            archive.finish().unwrap();

            for source in [&path, &folder, &container] {
                let (book, opened, _) = Book::open(source, sort).unwrap();
                assert_eq!(book.len(), 1);
                let page = load_page_frames(book.page_source(0, Some(&opened)).unwrap()).unwrap();
                assert_eq!(page.frames[0].0.size, [8, 6]);
                assert_eq!(page.file_info.image_format, Some(format));
                assert!(!page.preview_only);
                assert_eq!(make_thumb(source).unwrap().size, [256, 192]);
            }
        }
    }
}
