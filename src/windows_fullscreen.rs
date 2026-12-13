// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Keep winit's borderless mode, monitor selection and saved window placement.
//! An exact monitor-sized OpenGL surface can trigger NVIDIA's game overlay and
//! variable refresh. Add one physical row before Windows commits the resize,
//! then exclude it from both the visible window and egui's layout.
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        CreateRectRgn, DeleteObject, GetMonitorInfoW, GetWindowRgnBox, MonitorFromRect,
        SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTONULL, SIMPLEREGION,
    },
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            WINDOWPOS, WM_NCDESTROY, WM_SIZE, WM_WINDOWPOSCHANGING,
        },
    },
};

pub(super) fn window(frame: &eframe::Frame) -> Option<HWND> {
    let RawWindowHandle::Win32(window) = frame.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(HWND(window.hwnd.get() as _))
}

pub(crate) struct Windowed(RECT);

fn current_monitor(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rect).ok()?;
    }
    monitor_bounds(rect)
}

pub(crate) fn enter(frame: &eframe::Frame) -> Option<Windowed> {
    let hwnd = window(frame)?;
    // Called on the window's UI thread before winit receives Fullscreen.
    // No borrowed Rust state is retained by the subclass.
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(window_proc), 1, 0);
    }
    current_monitor(hwnd).map(Windowed)
}

pub(crate) fn leave(frame: &eframe::Frame, saved: Option<Windowed>) {
    let Some(hwnd) = window(frame) else { return };
    unsafe {
        // Restore the original DPI while winit still treats the window as
        // fullscreen. Otherwise WM_DPICHANGED scales the saved placement again,
        // including the normal bounds behind a maximized window.
        if let Some(Windowed(origin)) = saved {
            if current_monitor(hwnd) != Some(origin) && monitor_bounds(origin) == Some(origin) {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    origin.left,
                    origin.top,
                    origin.right - origin.left,
                    origin.bottom - origin.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
        if RemoveWindowSubclass(hwnd, Some(window_proc), 1).as_bool() {
            SetWindowRgn(hwnd, None, true);
        }
    }
}

fn monitor_bounds(rect: RECT) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
        GetMonitorInfoW(monitor, &mut info)
            .as_bool()
            .then_some(info.rcMonitor)
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
    }
    // Let winit resolve the target monitor first, including Win+Shift+Arrow.
    let result = DefSubclassProc(hwnd, msg, wp, lp);
    if msg == WM_WINDOWPOSCHANGING {
        // Windows supplies a writable WINDOWPOS for the duration of this message.
        let pos = &mut *(lp.0 as *mut WINDOWPOS);
        if !pos.flags.contains(SWP_NOMOVE | SWP_NOSIZE) {
            let mut rect = RECT::default();
            if pos.flags.contains(SWP_NOMOVE) {
                if GetWindowRect(hwnd, &mut rect).is_err() {
                    return result;
                }
            } else {
                rect.left = pos.x;
                rect.top = pos.y;
            }
            // A move-only request can cross monitors of different sizes.
            // Use the destination origin, not the previous window's extent.
            rect.right = rect.left.saturating_add(1);
            rect.bottom = rect.top.saturating_add(1);
            if let Some(monitor) = monitor_bounds(rect) {
                let width = monitor.right - monitor.left;
                let height = monitor.bottom - monitor.top;
                if (rect.left, rect.top) == (monitor.left, monitor.top)
                    && (pos.flags.contains(SWP_NOSIZE) || (pos.cx, pos.cy) == (width, height))
                {
                    pos.flags &= !SWP_NOSIZE;
                    pos.cx = width;
                    pos.cy = height + 1;
                }
            }
        }
    } else if msg == WM_SIZE {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            clip_extra_row(hwnd, rect);
        }
    }
    result
}

fn clip_extra_row(hwnd: HWND, mut rect: RECT) {
    rect.bottom = rect.bottom.saturating_sub(1);
    if monitor_bounds(rect) != Some(rect) {
        return;
    }
    let clip = RECT {
        right: rect.right - rect.left,
        bottom: rect.bottom - rect.top,
        ..Default::default()
    };
    // A display can start immediately below this one. Clip in window-local
    // pixels so neither drawing nor mouse input can spill onto that display.
    unsafe {
        let mut old = RECT::default();
        if GetWindowRgnBox(hwnd, &mut old) == SIMPLEREGION && old == clip {
            return;
        }
        let region = CreateRectRgn(0, 0, clip.right, clip.bottom);
        if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), true) == 0 {
            // Windows takes ownership only on success.
            let _ = DeleteObject(region.into());
        }
    }
}

pub(crate) fn fit_to_monitor(input: &mut egui::RawInput, zoom: f32) {
    let view = input.viewport();
    let (Some(true), Some(size), Some(dpi), Some(mut screen)) = (
        view.fullscreen,
        view.monitor_size,
        view.native_pixels_per_point,
        input.screen_rect,
    ) else {
        return;
    };
    let pixels_per_point = dpi * zoom;
    let extra = (screen.size() * pixels_per_point).round() - (size * pixels_per_point).round();
    if extra == egui::vec2(0.0, 1.0) {
        screen.set_height(size.y);
        input.screen_rect = Some(screen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{vec2, Pos2, RawInput, Rect, Vec2};

    fn layout(fullscreen: bool, size: Vec2, delta: Vec2, dpi: f32, zoom: f32) -> Vec2 {
        let mut input = RawInput::default();
        let view = input.viewports.get_mut(&input.viewport_id).unwrap();
        let scale = dpi * zoom;
        view.fullscreen = Some(fullscreen);
        view.native_pixels_per_point = Some(dpi);
        view.monitor_size = Some(size / scale);
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, (size + delta) / scale));
        fit_to_monitor(&mut input, zoom);
        (input.screen_rect.unwrap().size() * scale).round()
    }

    #[test]
    fn fullscreen_padding_is_one_physical_row_at_any_scale() {
        for size in [vec2(3840., 2160.), vec2(1200., 1920.), vec2(1366., 768.)] {
            for dpi in [1., 1.25, 1.5, 1.75, 2.] {
                for zoom in [0.9, 1., 1.2] {
                    assert_eq!(layout(true, size, Vec2::Y, dpi, zoom), size);
                }
            }
        }
    }

    #[test]
    fn leave_windowed_and_unpadded_or_transitional_sizes_unchanged() {
        let size = vec2(2560., 1440.);
        assert_eq!(layout(false, size, Vec2::Y, 1.5, 1.), size + Vec2::Y);
        for delta in [Vec2::ZERO, vec2(-1., 1.), vec2(0., 2.), vec2(0., -1.)] {
            assert_eq!(layout(true, size, delta, 1.5, 1.), size + delta);
        }
    }
}
