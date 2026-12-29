//! Screenshots (GDI BitBlt). They work while the display is off, too, but the taskbar and the apps may have
//! stopped drawing by then: what comes back is the screen as it was (see `power::DisplayOn`).

use std::ffi::c_void;

use anyhow::{Result, bail};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, GetDC, HDC, ROP_CODE, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, GetSystemMetrics, HICON, ICONINFO,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::sys::Rect;
use crate::i18n::Msg;

/// Virtual desktop rectangle covering all monitors (physical pixels).
pub fn virtual_screen() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// The pixels of `area` as Windows gives them: BGRA, rows top to bottom, alpha meaningless. With `cursor` the
/// mouse pointer is drawn in where it is on the screen (a screenshot does not include it).
pub fn grab(area: Rect, cursor: bool) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    grab_into(area, cursor, &mut buf)?;
    Ok(buf)
}

/// `grab` into `buf`, which is resized to fit: the live view passes the same two buffers back and forth, so a
/// frame needs no new memory. Most of the time goes into waiting for Windows to hand the screen over.
pub fn grab_into(area: Rect, cursor: bool, buf: &mut Vec<u8>) -> Result<()> {
    if area.w <= 0 || area.h <= 0 {
        bail!("invalid area: {area:?}");
    }
    // A thread sees its own desktop only: without this the lock screen and the "allow this app" prompt
    // would come back black (see sys::desk)
    super::desk::follow();
    let len = area.w as usize * area.h as usize * 4;
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            bail!(Msg::new("err.screen_unavailable"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: area.w,
                biHeight: -area.h, // negative: rows top to bottom
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // Copied straight into memory this process can read (no conversion afterwards)
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(screen_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) if !bits.is_null() => b,
            _ => {
                ReleaseDC(None, screen_dc);
                bail!(Msg::new("err.screen_unavailable"));
            }
        };
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let old = SelectObject(mem_dc, bmp.into());
        let blt = BitBlt(
            mem_dc,
            0,
            0,
            area.w,
            area.h,
            Some(screen_dc),
            area.x,
            area.y,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        );
        if cursor && blt.is_ok() {
            draw_cursor(mem_dc, area);
        }
        // Drawing is finished before the pixels are read
        let _ = GdiFlush();
        if blt.is_ok() {
            buf.resize(len, 0);
            buf.copy_from_slice(std::slice::from_raw_parts(bits as *const u8, len));
        }
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        blt?;
    }
    Ok(())
}

/// The mouse pointer, drawn on a copy of `area` at its place on the screen (a hidden pointer is left out).
unsafe fn draw_cursor(dc: HDC, area: Rect) {
    unsafe {
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        if GetCursorInfo(&mut ci).is_err() || ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.is_invalid() {
            return;
        }
        let icon = HICON(ci.hCursor.0);
        let mut ii = ICONINFO::default();
        if GetIconInfo(icon, &mut ii).is_err() {
            return;
        }
        for b in [ii.hbmMask, ii.hbmColor] {
            if !b.is_invalid() {
                let _ = DeleteObject(b.into());
            }
        }
        let (x, y) = (ci.ptScreenPos.x - ii.xHotspot as i32 - area.x, ci.ptScreenPos.y - ii.yHotspot as i32 - area.y);
        let _ = DrawIconEx(dc, x, y, icon, 0, 0, 0, None, DI_NORMAL);
    }
}
