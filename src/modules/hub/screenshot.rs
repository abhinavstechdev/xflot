use std::path::PathBuf;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsWindowVisible, SM_CXSCREEN,
    SM_CYSCREEN,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Fullscreen,
    Window,
    Region,
}

#[derive(Default)]
pub struct ScreenshotToolState {
    pub last_saved_path: Option<String>,
    pub status_msg: Option<String>,
    pub stage_to_shelf: bool,
    pub copy_to_clipboard: bool,
}

impl ScreenshotToolState {
    pub fn new() -> Self {
        Self {
            last_saved_path: None,
            status_msg: None,
            stage_to_shelf: true,
            copy_to_clipboard: true,
        }
    }
}

pub fn capture_screen_rect(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    copy_clip: bool,
) -> Option<String> {
    if w <= 4 || h <= 4 {
        return None;
    }
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbmp = CreateCompatibleBitmap(hdc_screen, w, h);
        if hdc_mem.is_invalid() || hbmp.is_invalid() {
            if !hbmp.is_invalid() {
                let _ = DeleteObject(hbmp);
            }
            if !hdc_mem.is_invalid() {
                let _ = DeleteDC(hdc_mem);
            }
            let _ = ReleaseDC(None, hdc_screen);
            return None;
        }
        let old = SelectObject(hdc_mem, HGDIOBJ(hbmp.0));
        let ok_blt = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, x, y, SRCCOPY).is_ok();
        let _ = SelectObject(hdc_mem, old);
        let _ = ReleaseDC(None, hdc_screen);
        if !ok_blt {
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(hdc_mem);
            return None;
        }

        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down for WIC PNG encoding
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            h as u32,
            Some(bgra.as_mut_ptr().cast()),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(hdc_mem);
        if lines == 0 {
            return None;
        }
        // Opaque alpha for desktop DC bits
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }

        if copy_clip {
            copy_bgra_as_dib(&bgra, w, h);
        }

        let out_path = next_screenshot_path();
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if save_bgra_png(&bgra, w as u32, h as u32, &out_path) {
            Some(out_path.to_string_lossy().to_string())
        } else {
            None
        }
    }
}

pub fn capture_mode(mode: CaptureMode, self_hwnd: HWND, copy_clip: bool) -> Option<String> {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN).max(1);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(1);
        let (x, y, w, h) = match mode {
            CaptureMode::Fullscreen => (0, 0, sw, sh),
            CaptureMode::Region => {
                // Centered 65% focus region capture
                let rw = (sw * 65 / 100).max(200);
                let rh = (sh * 65 / 100).max(200);
                ((sw - rw) / 2, (sh - rh) / 2, rw, rh)
            }
            CaptureMode::Window => {
                let fg = GetForegroundWindow();
                if !fg.0.is_null() && fg != self_hwnd && IsWindowVisible(fg).as_bool() {
                    let mut rc = RECT::default();
                    if GetWindowRect(fg, &mut rc).is_ok()
                        && rc.right - rc.left > 40
                        && rc.bottom - rc.top > 40
                    {
                        (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
                    } else {
                        (0, 0, sw, sh)
                    }
                } else {
                    (0, 0, sw, sh)
                }
            }
        };
        capture_screen_rect(x, y, w, h, copy_clip)
    }
}

unsafe fn copy_bgra_as_dib(bgra_top_down: &[u8], w: i32, h: i32) {
    if OpenClipboard(None).is_err() {
        return;
    }
    let _ = EmptyClipboard();
    let hdr_sz = std::mem::size_of::<BITMAPINFOHEADER>();
    let row_bytes = (w as usize) * 4;
    let total = hdr_sz + row_bytes * (h as usize);
    let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total) else {
        let _ = CloseClipboard();
        return;
    };
    let ptr = GlobalLock(hmem) as *mut u8;
    if !ptr.is_null() {
        let hdr = BITMAPINFOHEADER {
            biSize: hdr_sz as u32,
            biWidth: w,
            biHeight: h, // bottom-up standard CF_DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: (row_bytes * (h as usize)) as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, ptr, hdr_sz);
        let dst_pixels = ptr.add(hdr_sz);
        for row in 0..(h as usize) {
            let src_row = (h as usize - 1 - row) * row_bytes;
            std::ptr::copy_nonoverlapping(
                bgra_top_down.as_ptr().add(src_row),
                dst_pixels.add(row * row_bytes),
                row_bytes,
            );
        }
        let _ = GlobalUnlock(hmem);
        let _ = SetClipboardData(CF_DIB.0 as u32, windows::Win32::Foundation::HANDLE(hmem.0));
    }
    let _ = CloseClipboard();
}

unsafe fn save_bgra_png(bgra: &[u8], w: u32, h: u32, path: &PathBuf) -> bool {
    let Ok(wic): windows::core::Result<IWICImagingFactory> =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) else {
        return false;
    };
    let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let Ok(stream) = wic.CreateStream() else {
        return false;
    };
    if stream
        .InitializeFromFilename(PCWSTR(wide.as_ptr()), 0x4000_0000)
        .is_err()
    {
        return false;
    }
    let Ok(encoder) = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()) else {
        return false;
    };
    if encoder.Initialize(&stream, WICBitmapEncoderNoCache).is_err() {
        return false;
    }
    let mut frame = None;
    let mut bag = None;
    if encoder.CreateNewFrame(&mut frame, &mut bag).is_err() {
        return false;
    }
    let Some(f) = frame else {
        return false;
    };
    if f.Initialize(bag.as_ref()).is_err() {
        return false;
    }
    if f.SetSize(w, h).is_err() {
        return false;
    }
    let mut pf = GUID_WICPixelFormat32bppBGRA;
    if f.SetPixelFormat(&mut pf).is_err() {
        return false;
    }
    if f.WritePixels(h, w * 4, bgra).is_err() {
        return false;
    }
    f.Commit().is_ok() && encoder.Commit().is_ok()
}

fn next_screenshot_path() -> PathBuf {
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let base = std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Pictures").join("Screenshots"))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(format!(
        "xflot_{:04}{:02}{:02}_{:02}{:02}{:02}.png",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    ))
}
