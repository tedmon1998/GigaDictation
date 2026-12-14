//! Supersampled, premultiplied-alpha graphics for the tiny always-on-top panel.
use super::paint::{color, font, microphone, rect, rounded, text};
use std::{
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

const AA: i32 = 4;

struct Bitmap {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u32,
    width: i32,
    height: i32,
}
impl Bitmap {
    unsafe fn new(width: i32, height: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..zeroed()
                },
                ..zeroed()
            };
            let mut pixels = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let previous = SelectObject(dc, bitmap);
            std::ptr::write_bytes(pixels, 0, (width * height * 4) as usize);
            Some(Self {
                dc,
                bitmap,
                previous,
                pixels: pixels.cast(),
                width,
                height,
            })
        }
    }
    unsafe fn resolve(&self) -> Option<Self> {
        unsafe {
            GdiFlush();
            let output = Self::new(self.width / AA, self.height / AA)?;
            for y in 0..output.height {
                for x in 0..output.width {
                    let (mut r, mut g, mut b, mut a) = (0, 0, 0, 0);
                    for sy in 0..AA {
                        for sx in 0..AA {
                            let pixel = *self
                                .pixels
                                .add(((y * AA + sy) * self.width + x * AA + sx) as usize);
                            if pixel & 0x00ffffff != 0 {
                                a += 255;
                            }
                            r += (pixel >> 16) & 255;
                            g += (pixel >> 8) & 255;
                            b += pixel & 255;
                        }
                    }
                    let count = (AA * AA) as u32;
                    *output.pixels.add((y * output.width + x) as usize) = ((a / count) << 24)
                        | ((r / count) << 16)
                        | ((g / count) << 8)
                        | (b / count);
                }
            }
            Some(output)
        }
    }
}
impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub unsafe fn app_icon(size: i32) -> HICON {
    unsafe {
        let Some(high) = Bitmap::new(size * AA, size * AA) else {
            return null_mut();
        };
        let side = size * AA;
        rounded(
            high.dc,
            rect(0, 0, side, side),
            0x7164ec,
            0x7164ec,
            side * 2 / 5,
        );
        microphone(high.dc, side / 8, side / 8, side * 3 / 4, 0xffffff, 0.0);
        let Some(small) = high.resolve() else {
            return null_mut();
        };
        let mask = CreateBitmap(size, size, 1, 1, null());
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: 1,
            hbmMask: mask,
            hbmColor: small.bitmap,
            ..zeroed()
        });
        DeleteObject(mask);
        icon
    }
}

pub const WIDTH: i32 = 280;
pub const HEIGHT: i32 = 68;
pub const CANCEL_X: i32 = 244;

pub struct PanelLayout {
    dpi: u32,
}
impl PanelLayout {
    pub fn at_dpi(dpi: u32) -> Self {
        Self {
            dpi: if dpi == 0 { 96 } else { dpi },
        }
    }
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
    pub fn size(&self) -> (i32, i32) {
        (
            (WIDTH as f32 * self.scale()).round() as i32,
            (HEIGHT as f32 * self.scale()).round() as i32,
        )
    }
    pub fn cancel_hit(&self, x: i32) -> bool {
        x >= (CANCEL_X as f32 * self.scale()).round() as i32
    }
}

pub unsafe fn recording_panel(
    hwnd: HWND,
    layout: PanelLayout,
    elapsed: f32,
    level: f32,
    busy: bool,
    caption: &str,
) {
    unsafe {
        let scale = layout.scale();
        let (w, h) = layout.size();
        let Some(high) = Bitmap::new(w * AA, h * AA) else {
            return;
        };
        let s = |n: f32| (n * scale * AA as f32).round() as i32;
        rounded(
            high.dc,
            rect(0, 0, w * AA, h * AA),
            0x202530,
            0x444b5e,
            s(22.0),
        );
        rounded(
            high.dc,
            rect(s(7.0), s(6.0), s(32.0), s(32.0)),
            if busy { 0x393259 } else { 0x423045 },
            if busy { 0x393259 } else { 0x423045 },
            s(32.0),
        );
        microphone(
            high.dc,
            s(13.0),
            s(11.0),
            s(20.0),
            if busy { 0xb9aaff } else { 0xff8a9b },
            0.0,
        );
        for i in 0..7 {
            let middle = 1.0 - ((i as f32 - 3.0) / 4.0).abs();
            let pulse = if busy {
                0.3 + 0.25 * (elapsed * 5.0 - i as f32 * 0.7).sin()
            } else {
                level * middle * (0.8 + 0.2 * (elapsed * 8.0 + i as f32).sin())
            };
            let bar = s((5.0 + 23.0 * pulse.clamp(0.0, 1.0)).round());
            rounded(
                high.dc,
                rect(s(49.0 + i as f32 * 6.0), (s(44.0) - bar) / 2, s(3.0), bar),
                if busy { 0xa999f5 } else { 0xe59aaf },
                if busy { 0xa999f5 } else { 0xe59aaf },
                s(3.0),
            );
        }
        let face = font(s(13.0), FW_MEDIUM);
        let seconds = elapsed as u32;
        let timer = format!("{:02}:{:02}", seconds / 60, seconds % 60);
        text(
            high.dc,
            &timer,
            rect(s(98.0), 0, s(120.0), s(44.0)),
            face,
            0xe9ebf5,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        DeleteObject(face);
        // A stop square communicates that the recording is already running.
        rounded(
            high.dc,
            rect(s(230.0), s(18.0), s(8.0), s(8.0)),
            if busy { 0x70798f } else { 0xff8a9b },
            if busy { 0x70798f } else { 0xff8a9b },
            s(2.0),
        );
        let pen = CreatePen(PS_SOLID, s(1.5).max(1), color(0xc3cadb));
        let previous = SelectObject(high.dc, pen);
        for (x1, y1, x2, y2) in [(258., 17., 268., 27.), (268., 17., 258., 27.)] {
            MoveToEx(high.dc, s(x1), s(y1), null_mut());
            LineTo(high.dc, s(x2), s(y2));
        }
        SelectObject(high.dc, previous);
        DeleteObject(pen);
        let caption_font = font(s(11.0), FW_NORMAL);
        text(
            high.dc,
            caption,
            rect(s(10.0), s(43.0), s(260.0), s(21.0)),
            caption_font,
            0xc8ccda,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        DeleteObject(caption_font);
        let Some(low) = high.resolve() else {
            return;
        };
        let size = SIZE { cx: w, cy: h };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            BlendFlags: 0,
        };
        UpdateLayeredWindow(
            hwnd,
            null_mut(),
            null(),
            &size,
            low.dc,
            &origin,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monitor_dpi_keeps_stop_and_cancel_hit_targets_aligned_with_the_panel() {
        let standard = PanelLayout::at_dpi(96);
        let doubled = PanelLayout::at_dpi(192);
        assert_eq!(standard.size(), (280, 68));
        assert_eq!(doubled.size(), (560, 136));
        assert!(standard.cancel_hit(258));
        assert!(!doubled.cancel_hit(300));
        assert!(doubled.cancel_hit(520));
        assert_eq!(PanelLayout::at_dpi(0).size(), (280, 68));
    }
}
