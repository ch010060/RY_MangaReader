#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(clippy::approx_constant)]
#![allow(clippy::missing_safety_doc)]
#![allow(clippy::redundant_static_lifetimes)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::type_complexity)]

extern crate libc;

// bindgen 0.69 derives equality for callbacks and transmutes bitfield values.
// Keep its generated API intact and keep these lints active in handwritten code.
#[allow(unpredictable_function_pointer_comparisons, unnecessary_transmutes)]
mod bindings {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}
pub use bindings::*;

mod avutil;
pub use crate::avutil::*;
