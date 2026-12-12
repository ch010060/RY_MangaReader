// macOS playback only. FFmpeg owns the device and the lifetime of mapped CVPixelBuffers.
use super::{timestamp_to_millisec, Pixel, Streamer, Video, VideoStreamer};
use anyhow::Result;
use ffmpeg::{codec, decoder, ffi, Error};
use std::ptr;

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    fn VTRegisterSupplementalVideoDecoderIfAvailable(codec: u32);
}

fn supported(parameters: &codec::Parameters) -> bool {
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

fn attach_device(context: &mut codec::Context) -> bool {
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

#[derive(Default)]
pub(super) struct Playback {
    device: bool,
    skip_through_ms: Option<i64>,
    reported: bool,
}

pub(super) fn open(parameters: codec::Parameters) -> Result<(decoder::Video, Playback)> {
    if std::env::var_os("RY_DISABLE_VIDEOTOOLBOX").is_none() && supported(&parameters) {
        let mut context = codec::Context::from_parameters(parameters.clone())?;
        // avcodec_default_get_format prefers the matching device and retries a
        // software format if this stream's profile cannot initialize the session.
        if attach_device(&mut context) {
            if let Ok(decoder) = context.decoder().video() {
                return Ok((
                    decoder,
                    Playback {
                        device: true,
                        ..Default::default()
                    },
                ));
            }
        }
    }
    let decoder = codec::Context::from_parameters(parameters)?
        .decoder()
        .video()?;
    Ok((decoder, Playback::default()))
}

// Keep src alive through conversion. av_hwframe_map locks the pixel buffer and
// installs an unmap callback on the destination AVFrame. No CPU copy is needed.
fn map_frame(src: &Video) -> Result<Video> {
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

impl VideoStreamer {
    // A runtime fallback may need to replay a long GOP. Drain iteratively so
    // the stack does not grow with the number of packets before the target.
    pub(super) fn next_video_frame(&mut self) -> Result<Video> {
        loop {
            let error = match self.decode_frame() {
                Ok(frame) if self.skip_preroll(&frame) => continue,
                Ok(frame) => return Ok(frame),
                Err(e) if super::is_ffmpeg_incomplete_error(&e) => match self.recieve_next_packet()
                {
                    Ok(()) => continue,
                    Err(e) => e,
                },
                Err(e) => e,
            };
            if !self.retry_software(&error) {
                return Err(error);
            }
        }
    }

    pub(super) fn readable_frame(&mut self, src: &Video) -> Result<Option<Video>> {
        let mapped = if src.format() == Pixel::VIDEOTOOLBOX {
            Some(map_frame(src)?)
        } else {
            None
        };
        if !self.vt.reported {
            self.vt.reported = true;
            if diagnostics() {
                eprintln!(
                    "[video] decoder={:?} pixels={:?} {}x{}",
                    src.format(),
                    mapped.as_ref().unwrap_or(src).format(),
                    src.width(),
                    src.height()
                );
            }
        }
        Ok(mapped)
    }

    // Retry once per stream. Rewind only the video demuxer to the preceding key
    // frame and discard preroll, leaving audio, playback clocks and pause state intact.
    pub(super) fn retry_software(&mut self, error: &anyhow::Error) -> bool {
        if !self.vt.device
            || super::is_ffmpeg_incomplete_error(error)
            || (self.vt.reported && super::is_ffmpeg_eof_error(error))
        {
            return false;
        }
        self.vt.device = false;
        let Some(stream) = self.input_context.stream(*self.video_stream_index) else {
            return false;
        };
        let Ok(software) = codec::Context::from_parameters(stream.parameters())
            .and_then(|ctx| ctx.decoder().video())
        else {
            return false;
        };
        self.video_decoder = software;
        let resume = self.last_frame_timestamp_ms;
        let target = resume.unwrap_or(0).saturating_mul(1000);
        if self.input_context.seek(target, ..target).is_ok() {
            self.vt.skip_through_ms = resume;
        }
        self.vt.reported = false;
        if diagnostics() {
            eprintln!("[video] retrying in software at {resume:?} ms after {error:#}");
        }
        true
    }

    fn skip_preroll(&mut self, frame: &Video) -> bool {
        if let Some(last) = self.vt.skip_through_ms {
            if frame
                .timestamp()
                .is_some_and(|ts| timestamp_to_millisec(ts, self.stream_time_base) <= last)
            {
                return true;
            }
            self.vt.skip_through_ms = None;
        }
        false
    }
}

impl Playback {
    pub(super) fn reset_seek(&mut self) {
        self.skip_through_ms = None;
    }
}

pub(super) fn diagnostics() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("RY_VIDEO_DIAGNOSTICS").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert_frame;

    #[test]
    fn unaligned_nv12_matches_planar_chroma_at_sharp_edges() {
        let mut planar = Video::new(Pixel::YUV420P, 854, 32);
        let mut nv12 = Video::new(Pixel::NV12, 854, 32);
        planar.data_mut(0).fill(120);
        nv12.data_mut(0).fill(120);
        for plane in 1..=2 {
            let stride = planar.stride(plane);
            let uv_stride = nv12.stride(1);
            for y in 0..16 {
                for x in 0..427 {
                    let value = if (x + y + plane) % 2 == 0 { 48 } else { 208 };
                    planar.data_mut(plane)[y * stride + x] = value;
                    nv12.data_mut(1)[y * uv_stride + 2 * x + plane - 1] = value;
                }
            }
        }
        let mut cache = None;
        let expected = convert_frame(&mut cache, &planar).unwrap();
        let actual = convert_frame(&mut cache, &nv12).unwrap();
        assert_eq!(expected.size, actual.size);
        assert!(expected
            .pixels
            .iter()
            .zip(actual.pixels)
            .all(|(x, y)| *x == y));
    }
}
