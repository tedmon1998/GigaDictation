//! Small GDI renderer. All handles are used on the Windows UI thread only.
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
pub fn color(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
}
pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub unsafe fn font(size: i32, weight: u32) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            wide("Segoe UI").as_ptr(),
        )
    }
}

pub unsafe fn rounded(dc: HDC, area: RECT, fill: u32, border: u32, radius: i32) {
    unsafe {
        let brush = CreateSolidBrush(color(fill));
        let pen = CreatePen(PS_SOLID, 1, color(border));
        let old_brush = SelectObject(dc, brush);
        let old_pen = SelectObject(dc, pen);
        RoundRect(
            dc,
            area.left,
            area.top,
            area.right,
            area.bottom,
            radius,
            radius,
        );
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}

pub unsafe fn text(dc: HDC, value: &str, mut area: RECT, font: HFONT, rgb: u32, flags: u32) {
    unsafe {
        let old = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color(rgb));
        let value = wide(value);
        DrawTextW(dc, value.as_ptr(), -1, &mut area, flags | DT_NOPREFIX);
        SelectObject(dc, old);
    }
}

pub unsafe fn microphone(dc: HDC, x: i32, y: i32, size: i32, rgb: u32, scale: f32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, (size / 12).max(1), color(rgb));
        let old_pen = SelectObject(dc, pen);
        let brush = CreateSolidBrush(color(rgb));
        let old_brush = SelectObject(dc, brush);
        let cx = x + size / 2;
        RoundRect(
            dc,
            cx - size / 7,
            y + size / 8,
            cx + size / 7 + 1,
            y + size * 5 / 8,
            size / 4,
            size / 4,
        );
        SelectObject(dc, GetStockObject(NULL_BRUSH));
        Arc(
            dc,
            cx - size / 3,
            y + size / 5,
            cx + size / 3,
            y + size * 4 / 5,
            cx - size / 3,
            y + size * 2 / 5,
            cx + size / 3,
            y + size * 2 / 5,
        );
        MoveToEx(dc, cx, y + size * 3 / 4, std::ptr::null_mut());
        LineTo(dc, cx, y + size * 7 / 8);
        MoveToEx(dc, cx - size / 6, y + size * 7 / 8, std::ptr::null_mut());
        LineTo(dc, cx + size / 6, y + size * 7 / 8);
        if scale > 0.6 {
            let r = size / 2;
            Arc(
                dc,
                cx - r,
                y,
                cx + r,
                y + size,
                cx - r,
                y + size / 3,
                cx - r,
                y + size * 2 / 3,
            );
        }
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}
