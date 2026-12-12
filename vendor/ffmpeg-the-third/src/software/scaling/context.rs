use std::ptr;

use super::Flags;
use crate::ffi::*;
use crate::util::format;
use crate::{frame, Error};
use libc::c_int;

#[derive(Eq, PartialEq, Copy, Clone, Debug)]
pub struct Definition {
    pub format: format::Pixel,
    pub width: u32,
    pub height: u32,
}

pub struct Context {
    ptr: *mut SwsContext,

    input: Definition,
    output: Definition,
    #[cfg(windows)]
    threaded: bool,
}

impl Context {
    #[inline(always)]
    pub unsafe fn as_ptr(&self) -> *const SwsContext {
        self.ptr as *const _
    }

    #[inline(always)]
    pub unsafe fn as_mut_ptr(&mut self) -> *mut SwsContext {
        self.ptr
    }
}

impl Context {
    pub fn get(
        src_format: format::Pixel,
        src_w: u32,
        src_h: u32,
        dst_format: format::Pixel,
        dst_w: u32,
        dst_h: u32,
        flags: Flags,
    ) -> Result<Self, Error> {
        unsafe {
            let ptr = sws_getContext(
                src_w as c_int,
                src_h as c_int,
                src_format.into(),
                dst_w as c_int,
                dst_h as c_int,
                dst_format.into(),
                flags.bits(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );

            if !ptr.is_null() {
                Ok(Context {
                    ptr,
                    #[cfg(windows)]
                    threaded: false,

                    input: Definition {
                        format: src_format,
                        width: src_w,
                        height: src_h,
                    },

                    output: Definition {
                        format: dst_format,
                        width: dst_w,
                        height: dst_h,
                    },
                })
            } else {
                Err(Error::InvalidData)
            }
        }
    }

    /// Configure slice workers before initialization. sws_getContext does
    /// both steps at once, before callers can set the thread count.
    #[cfg(windows)]
    pub fn get_threaded(
        input: Definition,
        output: Definition,
        flags: Flags,
        threads: u32,
    ) -> Result<Self, Error> {
        unsafe {
            let ptr = sws_alloc_context();
            if ptr.is_null() {
                return Err(Error::Other {
                    errno: libc::ENOMEM,
                });
            }
            // Own the context immediately so any option failure also frees it.
            let context = Self {
                ptr,
                input,
                output,
                threaded: true,
            };
            for (key, value) in [
                (c"srcw", input.width as i64),
                (c"srch", input.height as i64),
                (c"dstw", output.width as i64),
                (c"dsth", output.height as i64),
                (c"src_format", AVPixelFormat::from(input.format) as i64),
                (c"dst_format", AVPixelFormat::from(output.format) as i64),
                (c"sws_flags", flags.bits() as i64),
                (c"threads", threads as i64),
            ] {
                let ret = av_opt_set_int(ptr.cast(), key.as_ptr(), value, 0);
                if ret < 0 {
                    return Err(Error::from(ret));
                }
            }
            let ret = sws_init_context(ptr, ptr::null_mut(), ptr::null_mut());
            if ret < 0 {
                return Err(Error::from(ret));
            }
            Ok(context)
        }
    }

    pub fn cached(
        &mut self,
        src_format: format::Pixel,
        src_w: u32,
        src_h: u32,
        dst_format: format::Pixel,
        dst_w: u32,
        dst_h: u32,
        flags: Flags,
    ) {
        self.input = Definition {
            format: src_format,
            width: src_w,
            height: src_h,
        };

        self.output = Definition {
            format: dst_format,
            width: dst_w,
            height: dst_h,
        };

        unsafe {
            self.ptr = sws_getCachedContext(
                self.as_mut_ptr(),
                src_w as c_int,
                src_h as c_int,
                src_format.into(),
                dst_w as c_int,
                dst_h as c_int,
                dst_format.into(),
                flags.bits(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
        }
    }

    #[inline]
    pub fn input(&self) -> &Definition {
        &self.input
    }

    #[inline]
    pub fn output(&self) -> &Definition {
        &self.output
    }

    pub fn run(&mut self, input: &frame::Video, output: &mut frame::Video) -> Result<(), Error> {
        if input.format() != self.input.format
            || input.width() != self.input.width
            || input.height() != self.input.height
        {
            return Err(Error::InputChanged);
        }

        unsafe {
            if output.is_empty() {
                output.alloc(self.output.format, self.output.width, self.output.height);
                if output.is_empty() {
                    return Err(Error::Other {
                        errno: libc::ENOMEM,
                    });
                }
            }
        }

        if output.format() != self.output.format
            || output.width() != self.output.width
            || output.height() != self.output.height
        {
            return Err(Error::OutputChanged);
        }

        unsafe {
            // Only the whole-frame API dispatches the slice workers.
            #[cfg(windows)]
            if self.threaded {
                let ret = sws_scale_frame(self.as_mut_ptr(), output.as_mut_ptr(), input.as_ptr());
                return if ret < 0 {
                    Err(Error::from(ret))
                } else {
                    Ok(())
                };
            }
            let rows = sws_scale(
                self.as_mut_ptr(),
                (*input.as_ptr()).data.as_ptr() as *const *const _,
                (*input.as_ptr()).linesize.as_ptr() as *const _,
                0,
                self.input.height as c_int,
                (*output.as_mut_ptr()).data.as_ptr() as *const *mut _,
                (*output.as_mut_ptr()).linesize.as_ptr() as *mut _,
            );
            if rows < 0 {
                return Err(Error::from(rows));
            }
            // This call always supplies the whole frame. A short write would
            // leave stale rows in a reused destination.
            if rows as u32 != self.output.height {
                return Err(Error::InvalidData);
            }
        }

        Ok(())
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            sws_freeContext(self.as_mut_ptr());
        }
    }
}
