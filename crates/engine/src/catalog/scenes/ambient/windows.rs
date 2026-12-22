use super::*;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

pub(super) fn color(a: Area) -> Result<Rgb> {
    const W: i32 = 40;
    const H: i32 = 24;
    // The source DC belongs to this thread. Downscale straight into a tiny
    // 32-bit DIB and finish all GDI work before touching its memory.
    unsafe {
        let [x, y, w, h] = a
            .rect(
                GetSystemMetrics(SM_CXSCREEN) as u32,
                GetSystemMetrics(SM_CYSCREEN) as u32,
            )?
            .map(|n| n as i32);
        let display = GetDC(null_mut());
        ensure!(!display.is_null(), "Couldn’t read the primary display.");
        let dc = CreateCompatibleDC(display);
        let mut data = null_mut();
        let meta = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W,
                biHeight: -H,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let dib = CreateDIBSection(display, &meta, DIB_RGB_COLORS, &mut data, null_mut(), 0);
        let result = (|| {
            ensure!(
                !dc.is_null() && !dib.is_null() && !data.is_null(),
                "Couldn’t sample the display."
            );
            let old = SelectObject(dc, dib);
            ensure!(
                !old.is_null() && old as isize != -1,
                "Display sampling failed"
            );
            let ready = SetStretchBltMode(dc, HALFTONE) != 0
                && SetBrushOrgEx(dc, 0, 0, null_mut()) != 0
                && StretchBlt(dc, 0, 0, W, H, display, x, y, w, h, SRCCOPY) != 0
                && GdiFlush() != 0;
            SelectObject(dc, old);
            ensure!(
                ready,
                "Ambient couldn’t read this screen. Try again on your normal desktop."
            );
            let pixels = std::slice::from_raw_parts(data.cast::<[u8; 4]>(), (W * H) as usize);
            mean(pixels.iter().map(|p| [p[2], p[1], p[0]]))
        })();
        if !dc.is_null() {
            DeleteDC(dc);
        }
        if !dib.is_null() {
            DeleteObject(dib);
        }
        ReleaseDC(null_mut(), display);
        result
    }
}
