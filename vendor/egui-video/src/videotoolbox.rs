use super::{codec, ffi, Error, Result, Video};
use std::ptr;

pub(super) const FORMAT: super::Pixel = super::Pixel::VIDEOTOOLBOX;
pub(super) const DISABLE: &str = "RY_DISABLE_VIDEOTOOLBOX";

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    fn VTRegisterSupplementalVideoDecoderIfAvailable(codec: u32);
}

pub(super) fn supported(parameters: &codec::Parameters) -> bool {
    // Keep the existing software color pipeline for full range and non-4:2:0 input.
    // SAFETY: the parameters are borrowed from the selected stream for this call.
    let params = unsafe { &*parameters.as_ptr() };
    if params.color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG
        || (params.format != ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32
            && params.format != ffi::AVPixelFormat::AV_PIX_FMT_YUV420P10LE as i32)
    {
        return false;
    }
    let code = match parameters.id() {
        codec::Id::H264 => *b"avc1",
        codec::Id::HEVC => *b"hvc1",
        codec::Id::VP9 => *b"vp09",
        _ => return false,
    };
    let codec = u32::from_be_bytes(code);
    // SAFETY: both functions take a CMVideoCodecType value. On macOS 11+
    // the supplemental VP9 decoder must be registered before querying support.
    unsafe {
        if parameters.id() == codec::Id::VP9 {
            VTRegisterSupplementalVideoDecoderIfAvailable(codec);
        }
        VTIsHardwareDecodeSupported(codec) != 0
    }
}

pub(super) fn attach_device(context: &mut codec::Context) -> bool {
    // SAFETY: the fresh decoder has no device. On success ownership of the
    // AVBufferRef passes to AVCodecContext, including on codec-open failure.
    unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut (*context.as_mut_ptr()).hw_device_ctx,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
            ptr::null(),
            ptr::null_mut(),
            0,
        ) >= 0
    }
}

// Keep src alive through conversion. av_hwframe_map locks the pixel buffer and
// installs an unmap callback on the destination AVFrame. No CPU copy is needed.
pub(super) fn map_frame(src: &Video) -> Result<Video> {
    let mut mapped = Video::empty();
    // SAFETY: only called on a decoded AV_PIX_FMT_VIDEOTOOLBOX frame. The
    // returned AVFrame owns the mapping or the downloaded pixel storage.
    unsafe {
        if (*src.as_ptr()).hw_frames_ctx.is_null() || (*src.as_ptr()).data[3].is_null() {
            return Err(Error::InvalidData.into());
        }
        if ffi::av_hwframe_map(
            mapped.as_mut_ptr(),
            src.as_ptr(),
            ffi::AV_HWFRAME_MAP_READ as i32,
        ) < 0
        {
            mapped = Video::empty();
            let result = ffi::av_hwframe_transfer_data(mapped.as_mut_ptr(), src.as_ptr(), 0);
            if result < 0 {
                return Err(Error::from(result).into());
            }
        }
    }
    Ok(mapped)
}
