use super::{codec, ffi, Error, Pixel, Result, Video};
use std::ptr;

pub(super) const FORMAT: Pixel = Pixel::D3D11;
pub(super) const DISABLE: &str = "RY_DISABLE_D3D11VA";

pub(super) fn supported(parameters: &codec::Parameters) -> bool {
    // SAFETY: the selected stream owns these parameters throughout this call.
    let params = unsafe { &*parameters.as_ptr() };
    if params.color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG {
        return false;
    }
    let eight_bit = params.format == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
    let ten_bit = params.format == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P10LE as i32;
    match parameters.id() {
        codec::Id::H264 => eight_bit,
        codec::Id::HEVC | codec::Id::VP9 => eight_bit || ten_bit,
        _ => false,
    }
}

pub(super) fn attach_device(context: &mut codec::Context) -> bool {
    // FFmpeg uses the default DXGI adapter. The new codec context owns the
    // device reference and releases it even if opening the decoder fails.
    unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut (*context.as_mut_ptr()).hw_device_ctx,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            ptr::null(),
            ptr::null_mut(),
            0,
        ) >= 0
    }
}

pub(super) fn map_frame(src: &Video) -> Result<Video> {
    let mut downloaded = Video::empty();
    // SAFETY: the caller holds the D3D11 frame through the transfer. FFmpeg
    // allocates the CPU frame and releases its staging texture lock on return.
    unsafe {
        if (*src.as_ptr()).hw_frames_ctx.is_null() || (*src.as_ptr()).data[0].is_null() {
            return Err(Error::InvalidData.into());
        }
        let result = ffi::av_hwframe_transfer_data(downloaded.as_mut_ptr(), src.as_ptr(), 0);
        if result < 0 {
            return Err(Error::from(result).into());
        }
    }
    Ok(downloaded)
}
