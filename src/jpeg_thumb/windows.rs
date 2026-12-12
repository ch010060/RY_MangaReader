// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use ::windows::{
    core::Interface,
    Win32::{
        Graphics::Imaging::{
            CLSID_WICImagingFactory, CLSID_WICJpegDecoder, GUID_WICPixelFormat24bppBGR,
            GUID_WICPixelFormat8bppGray, IWICBitmapDecoder, IWICBitmapSourceTransform,
            IWICImagingFactory, WICBitmapTransformRotate0, WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
    },
};
use image::{DynamicImage, GrayImage, RgbImage, RgbaImage};

pub(super) fn decode(
    bytes: &[u8],
    width: u32,
    height: u32,
    target_w: u32,
    target_h: u32,
) -> Option<RgbaImage> {
    // InitializeFromMemory takes a UINT length and borrows the input until
    // all WIC objects have been released.
    u32::try_from(bytes.len()).ok()?;
    let longest = width.max(height);

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // Balance both S_OK and S_FALSE on the same worker thread.
            unsafe { CoUninitialize() };
        }
    }

    // SAFETY: all COM interfaces stay on this thread and drop before the
    // apartment guard and the borrowed JPEG bytes, including on early returns.
    let reduced = unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return None;
        }
        let _apartment = Apartment;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder: IWICBitmapDecoder =
            CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER).ok()?;
        decoder
            .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        if (w, h) != (width, height) {
            return None;
        }

        let transform: IWICBitmapSourceTransform = frame.cast().ok()?;
        // WIC JPEG supports native 1/2, 1/4 and 1/8 decoding. Even an 80 MP
        // input fits under 2 MP at 1/8. Cap the intermediate at 6 MB of BGR.
        (w, h) = (target_w, target_h);
        transform.GetClosestSize(&mut w, &mut h).ok()?;
        if w < target_w
            || h < target_h
            || w > width
            || h > height
            || w.max(h) >= longest
            || u64::from(w) * u64::from(h) > 2_000_000
        {
            return None;
        }
        let mut format = frame.GetPixelFormat().ok()?;
        transform.GetClosestPixelFormat(&mut format).ok()?;
        let channels = if format == GUID_WICPixelFormat24bppBGR {
            3
        } else if format == GUID_WICPixelFormat8bppGray {
            1
        } else {
            return None;
        };
        let stride = w * channels;
        let mut pixels = vec![0; (stride * h) as usize];
        transform
            .CopyPixels(
                std::ptr::null(),
                w,
                h,
                &format,
                WICBitmapTransformRotate0,
                stride,
                &mut pixels,
            )
            .ok()?;
        if channels == 1 {
            DynamicImage::ImageLuma8(GrayImage::from_raw(w, h, pixels)?)
        } else {
            for bgr in pixels.as_chunks_mut::<3>().0 {
                bgr.swap(0, 2);
            }
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, pixels)?)
        }
    };
    Some(reduced.thumbnail_exact(target_w, target_h).into_rgba8())
}
