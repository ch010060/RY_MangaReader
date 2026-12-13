// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Opt-in timing for isolated Windows benchmarks. No paths or image data in the trace.
use std::{
    cell::RefCell,
    fs::File,
    io::{BufWriter, Write},
    time::Instant,
};

struct Trace {
    start: Instant,
    output: Option<BufWriter<File>>,
    hq: usize,
}

thread_local! {
    static TRACE: RefCell<Trace> = RefCell::new(Trace {
        start: Instant::now(),
        output: std::env::var_os("RY_WHEEL_TRACE").and_then(|path|File::create_new(path).ok()).map(BufWriter::new),
        hq:0,
    });
}

fn log(t: &mut Trace, args: std::fmt::Arguments<'_>) {
    if let Some(out) = &mut t.output {
        let _ = writeln!(out, "{} {args}", t.start.elapsed().as_micros());
    }
}

pub(super) fn message(delta: i16, mouse: bool) {
    TRACE.with_borrow_mut(|t| log(t, format_args!("wheel {delta} {mouse}")));
}

pub(super) fn paint(hq: bool) {
    TRACE.with_borrow_mut(|t| t.hq += usize::from(hq));
}

pub(super) fn frame(y: f32, page: usize, back: bool, visible: usize, painted: usize, custom: bool) {
    TRACE.with_borrow_mut(|t| {
        let hq = std::mem::take(&mut t.hq);
        log(
            t,
            format_args!("frame {y} {page} {back} {visible} {painted} {hq} {custom}"),
        );
    })
}
