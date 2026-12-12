use super::{timestamp_to_millisec, Pixel, Streamer, Video, VideoStreamer};
use anyhow::Result;
use ffmpeg::{codec, decoder, ffi, Error};

#[cfg(target_os = "macos")]
#[path = "videotoolbox.rs"]
mod backend;
#[cfg(windows)]
#[path = "d3d11va.rs"]
mod backend;

#[derive(Default)]
pub(super) struct Playback {
    device: bool,
    skip_through_ms: Option<i64>,
    reported: bool,
}

pub(super) fn open(parameters: codec::Parameters) -> Result<(decoder::Video, Playback)> {
    if std::env::var_os(backend::DISABLE).is_none() && backend::supported(&parameters) {
        let mut context = codec::Context::from_parameters(parameters.clone())?;
        // avcodec_default_get_format prefers the matching device and retries a
        // software format if this stream's profile cannot initialize the session.
        if backend::attach_device(&mut context) {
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
        let mapped = if src.format() == backend::FORMAT {
            Some(backend::map_frame(src)?)
        } else {
            None
        };
        if !self.hw.reported {
            self.hw.reported = true;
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
        if !self.hw.device
            || super::is_ffmpeg_incomplete_error(error)
            || (self.hw.reported && super::is_ffmpeg_eof_error(error))
        {
            return false;
        }
        self.hw.device = false;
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
            self.hw.skip_through_ms = resume;
        }
        self.hw.reported = false;
        if diagnostics() {
            eprintln!("[video] retrying in software at {resume:?} ms after {error:#}");
        }
        true
    }

    fn skip_preroll(&mut self, frame: &Video) -> bool {
        if let Some(last) = self.hw.skip_through_ms {
            if frame
                .timestamp()
                .is_some_and(|ts| timestamp_to_millisec(ts, self.stream_time_base) <= last)
            {
                return true;
            }
            self.hw.skip_through_ms = None;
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
        check_nv12(854);
    }

    #[cfg(windows)]
    #[test]
    fn packed_rgba_matches_planar_chroma_at_sharp_edges() {
        check_nv12(1920);
    }

    fn check_nv12(width: u32) {
        let mut planar = Video::new(Pixel::YUV420P, width, 32);
        let mut nv12 = Video::new(Pixel::NV12, width, 32);
        planar.data_mut(0).fill(120);
        nv12.data_mut(0).fill(120);
        for plane in 1..=2 {
            let stride = planar.stride(plane);
            let uv_stride = nv12.stride(1);
            for y in 0..16 {
                for x in 0..width as usize / 2 {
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

    #[cfg(windows)]
    #[test]
    fn p010_slices_match_planar_ten_bit_across_boundaries() {
        let mut planar = Video::new(Pixel::YUV420P10LE, 3840, 2160);
        let mut p010 = Video::new(Pixel::P010LE, 3840, 2160);
        for plane in 0..3 {
            // Both widths are aligned. P010 interleaves U/V in the high ten bits.
            let src = planar.data_mut(plane);
            let dst = p010.data_mut(plane.min(1));
            let step = if plane == 0 { 2 } else { 4 };
            let start = if plane == 2 { 2 } else { 0 };
            for (i, (a, b)) in src
                .chunks_exact_mut(2)
                .zip(dst[start..].chunks_mut(step))
                .enumerate()
            {
                let sample = (64 + (i * 17 + plane * 311) % 876) as u16;
                a.copy_from_slice(&sample.to_le_bytes());
                b[..2].copy_from_slice(&(sample << 6).to_le_bytes());
            }
        }
        let mut cache = None;
        let expected = convert_frame(&mut cache, &planar).unwrap();
        let actual = convert_frame(&mut cache, &p010).unwrap();
        assert_eq!(actual.size, expected.size);
        assert!(actual.pixels == expected.pixels);
    }
}
