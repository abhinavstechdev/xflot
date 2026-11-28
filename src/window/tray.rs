use crate::core::config::{Config, Preset};
use crate::core::events::WM_XFLOT_TRAY;
use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
};

pub const CMD_SHOW_HIDE: usize = 1001;
pub const CMD_SETTINGS: usize = 1002;
pub const CMD_ULTRA_LOW: usize = 1003;
pub const CMD_EXIT: usize = 1099;
pub const CMD_PRESET_BASE: usize = 1100;

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let hicon = create_pill_icon();
        let mut tray = Self {
            hwnd,
            hicon,
            added: false,
        };
        tray.add();
        tray
    }

    pub fn add(&mut self) {
        unsafe {
            let mut nid = NOTIFYICONDATAW::default();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_XFLOT_TRAY;
            nid.hIcon = self.hicon;
            let tip = "xflot — Dynamic Island";
            for (i, ch) in tip.encode_utf16().take(127).enumerate() {
                nid.szTip[i] = ch;
            }
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn show_menu(&self, cfg: &Config, hidden: bool) -> Option<usize> {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return None;
            };
            let Ok(presets_menu) = CreatePopupMenu() else {
                let _ = DestroyMenu(menu);
                return None;
            };

            for (i, preset) in Preset::all().iter().enumerate() {
                let flags = if cfg.preset == *preset {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING | MF_UNCHECKED
                };
                let label: Vec<u16> = preset
                    .label()
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let _ = AppendMenuW(
                    presets_menu,
                    flags,
                    CMD_PRESET_BASE + i,
                    windows::core::PCWSTR(label.as_ptr()),
                );
            }

            let toggle_text = if hidden {
                w!("Show Dynamic Island")
            } else {
                w!("Hide Dynamic Island")
            };
            let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW_HIDE, toggle_text);
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_POPUP,
                presets_menu.0 as usize,
                w!("Visual Presets"),
            );
            let ultra_flags = if cfg.ultra_low_resource {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let _ = AppendMenuW(
                menu,
                ultra_flags,
                CMD_ULTRA_LOW,
                w!("Ultra-Low Resource Mode"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("Settings..."));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("Exit xflot"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            if cmd.0 > 0 {
                Some(cmd.0 as usize)
            } else {
                None
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let mut nid = NOTIFYICONDATAW::default();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd;
                nid.uID = 1;
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

/// Generates a crisp 32x32 Dynamic Island pill tray icon in memory (zero external asset files).
fn create_pill_icon() -> HICON {
    let w = 32i32;
    let h = 32i32;
    let mut pixels = vec![0u32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Pill centered at (16, 16), width 26, height 14, radius 7
            let dx = (fx - 16.0).abs() - 6.0;
            let dy = (fy - 16.0).abs();
            let d = (dx.max(0.0).powi(2) + dy.powi(2)).sqrt() - 7.0;
            if d <= 0.5 {
                let alpha = (0.5 - d).clamp(0.0, 1.0);
                let rim = if d > -1.3 { 215u8 } else { 18u8 };
                let a = (alpha * 255.0) as u32;
                let (r, g, b) = if d > -1.3 {
                    (140u32, 185u32, 255u32)
                } else {
                    (rim as u32, rim as u32, 22u32)
                };
                // Dot inside pill
                let dot_d = ((fx - 21.5).powi(2) + (fy - 16.0).powi(2)).sqrt();
                let (r, g, b) = if dot_d < 2.3 { (79, 140, 255) } else { (r, g, b) };
                pixels[(y * w + x) as usize] = (a << 24) | (r << 16) | (g << 8) | b;
            }
        }
    }
    let mask = vec![0u8; ((w * h) / 8) as usize];
    unsafe {
        let hbm_color: HBITMAP = CreateBitmap(w, h, 1, 32, Some(pixels.as_ptr() as *const _));
        let hbm_mask: HBITMAP = CreateBitmap(w, h, 1, 1, Some(mask.as_ptr() as *const _));
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}
