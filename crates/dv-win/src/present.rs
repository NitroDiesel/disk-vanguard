//! Shows CPU-drawn pixels in a window with GDI, one horizontal band at a time. The desktop app draws each band into a
//! small buffer and copies it here, so it never holds a full-window back buffer (4 MB at 1280×800).

use std::io;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC, SetDIBitsToDevice, ValidateRect, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC};

/// A window's device context for one frame.
pub struct WindowDc {
    hwnd: HWND,
    dc: HDC,
}

impl WindowDc {
    /// `hwnd` is the window handle as winit's raw-window-handle reports it.
    pub fn new(hwnd: isize) -> io::Result<Self> {
        let hwnd = hwnd as HWND;
        // SAFETY: GetDC accepts any window handle and returns null on failure, which is checked.
        let dc = unsafe { GetDC(hwnd) };
        if dc.is_null() {
            return Err(io::Error::other("GetDC failed"));
        }
        Ok(Self { hwnd, dc })
    }

    /// Copies `h` rows of `w` 0RGB pixels (top row first) to the client area, starting at row `y`.
    pub fn band(&self, y: i32, w: u32, h: u32, px: &[u32]) -> io::Result<()> {
        let n = (w as usize).checked_mul(h as usize).ok_or_else(|| io::Error::other("band too large"))?;
        if px.len() < n || w == 0 || h == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "band buffer smaller than w × h"));
        }
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            // Negative height: rows are stored top-down.
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        // SAFETY: BITMAPINFO is plain data; its colour table is unused for 32-bit BI_RGB.
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = header;
        // SAFETY: `self.dc` is a live DC from GetDC; `px` holds at least `w * h` 32-bit pixels (checked above), which is
        // exactly what a top-down 32 bpp BI_RGB bitmap of that size reads; `info` describes it.
        let lines = unsafe { SetDIBitsToDevice(self.dc, 0, y, w, h, 0, 0, 0, h, px.as_ptr().cast(), &info, DIB_RGB_COLORS) };
        if lines == 0 { Err(io::Error::other("SetDIBitsToDevice copied nothing")) } else { Ok(()) }
    }
}

impl Drop for WindowDc {
    fn drop(&mut self) {
        // SAFETY: the DC came from GetDC for this window and is released once. Validating the whole client area tells
        // Windows the frame is drawn, so it stops sending WM_PAINT for it.
        unsafe {
            ValidateRect(self.hwnd, std::ptr::null());
            ReleaseDC(self.hwnd, self.dc);
        }
    }
}
