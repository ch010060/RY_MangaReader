// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

unsafe extern "C" {
    fn ry_jpeg_thumbnail(
        bytes: *const u8,
        len: usize,
        width: u32,
        height: u32,
        output: *mut u8,
        out_width: u32,
        out_height: u32,
    ) -> bool;
}

pub(super) fn decode(
    bytes: &[u8],
    width: u32,
    height: u32,
    w: u32,
    h: u32,
) -> Option<image::RgbaImage> {
    let mut output = image::RgbaImage::new(w, h);
    // SAFETY: the synchronous helper only borrows the encoded bytes and writes
    // at most h rows of w RGBA pixels into this uniquely owned buffer.
    let ok = unsafe {
        ry_jpeg_thumbnail(
            bytes.as_ptr(),
            bytes.len(),
            width,
            height,
            output.as_mut_ptr(),
            w,
            h,
        )
    };
    ok.then_some(output)
}
