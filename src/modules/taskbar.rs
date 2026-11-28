//! Native Liquid Glass Taskbar application discovery, grouping, icons, previews, and actions.

use crate::core::config::TaskbarConfig;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    GetObjectW, ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_D,
    VK_LWIN,
};
use windows::Win32::UI::Shell::{SHGetFileInfoW, ShellExecuteW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, EnumWindows, GetClassLongPtrW, GetClassNameW, GetForegroundWindow, GetIconInfo,
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
    SetForegroundWindow, ShowWindow, GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE, GW_OWNER, HICON,
    ICONINFO, SMTO_ABORTIFHUNG, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, WM_CLOSE,
    WM_GETICON, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

const MAX_ICON_CACHE: usize = 48;
const MAX_PREVIEW_CACHE: usize = 6;
const PW_RENDERFULLCONTENT_FLAG: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinnedAppEntry {
    pub key: String,
    pub display_name: String,
    pub target_path: String,
}

#[derive(Debug, Clone)]
pub struct RawWindowEntry {
    pub hwnd: isize,
    pub pid: u32,
    pub app_key: String,
    pub display_name: String,
    pub exe_path: String,
    pub title: String,
    pub is_minimized: bool,
    pub is_active: bool,
    pub is_hung: bool,
    pub rect: RECT,
}

#[derive(Debug, Clone)]
pub struct CachedIconRgba {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>, // PBGRA32
}

#[derive(Debug, Clone)]
pub struct CachedPreviewThumb {
    pub hwnd: isize,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct TaskbarAppItem {
    pub key: String,
    pub display_name: String,
    pub launch_target: String,
    pub hwnds: Vec<isize>,
    pub window_titles: Vec<String>,
    pub active_hwnd: Option<isize>,
    pub is_pinned: bool,
    pub is_active: bool,
    pub is_minimized: bool,
    pub is_hung: bool,
    pub icon: Option<Arc<CachedIconRgba>>,
}

impl TaskbarAppItem {
    pub fn window_count(&self) -> usize {
        self.hwnds.len()
    }

    pub fn is_running(&self) -> bool {
        !self.hwnds.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarFlyoutKind {
    None,
    Preview(usize),
    ContextMenu(usize),
    QuickSettings,
}

pub fn pins_file_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("xflot").join("taskbar_pins.toml")
    } else {
        PathBuf::from("taskbar_pins.toml")
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PinnedFileDoc {
    #[serde(default)]
    pinned: Vec<PinnedAppEntry>,
}

pub fn load_pinned_apps() -> Vec<PinnedAppEntry> {
    let path = pins_file_path();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(doc) = toml::from_str::<PinnedFileDoc>(&raw) {
            if !doc.pinned.is_empty() {
                return doc.pinned;
            }
        }
    }
    seed_windows_user_pinned_apps()
}

pub fn save_pinned_apps(pins: &[PinnedAppEntry]) {
    let path = pins_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let doc = PinnedFileDoc {
        pinned: pins.to_vec(),
    };
    if let Ok(serialized) = toml::to_string_pretty(&doc) {
        let _ = std::fs::write(&path, serialized);
    }
}

/// Discovers existing Windows User Pinned taskbar `.lnk` entries safely for initial seeding.
pub fn seed_windows_user_pinned_apps() -> Vec<PinnedAppEntry> {
    let mut out = Vec::new();
    let Ok(appdata) = std::env::var("APPDATA") else {
        return out;
    };
    let pinned_dir = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Internet Explorer")
        .join("Quick Launch")
        .join("User Pinned")
        .join("TaskBar");
    let Ok(rd) = std::fs::read_dir(&pinned_dir) else {
        return out;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("lnk")).unwrap_or(false) {
            let name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("App")
                .to_string();
            let full = p.to_string_lossy().to_string();
            let key = normalize_app_key(&name, &full);
            if !out.iter().any(|x: &PinnedAppEntry| x.key == key) {
                out.push(PinnedAppEntry {
                    key,
                    display_name: name,
                    target_path: full,
                });
            }
        }
    }
    out.truncate(12);
    out
}

pub fn normalize_app_key(display_name: &str, exe_or_target: &str) -> String {
    let p = Path::new(exe_or_target);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(display_name);
    stem.trim().to_ascii_lowercase()
}

pub fn nice_display_name(exe_or_target: &str, fallback: &str) -> String {
    let stem = Path::new(exe_or_target)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(fallback)
        .trim();
    if stem.is_empty() {
        return fallback.to_string();
    }
    match stem.to_ascii_lowercase().as_str() {
        "msedge" => "Edge".to_string(),
        "chrome" => "Chrome".to_string(),
        "firefox" => "Firefox".to_string(),
        "code" => "VS Code".to_string(),
        "windowsterminal" | "wt" => "Terminal".to_string(),
        "explorer" => "Files".to_string(),
        "spotify" => "Spotify".to_string(),
        "discord" => "Discord".to_string(),
        _ => {
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => fallback.to_string(),
            }
        }
    }
}

pub fn rects_intersect(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// Pure grouping logic combining pinned entries, live windows, exclusions, and stable ordering.
pub fn group_windows_with_pins(
    pins: &[PinnedAppEntry],
    raw: &[RawWindowEntry],
    excluded_apps: &[String],
    seen_order: &mut Vec<String>,
) -> Vec<TaskbarAppItem> {
    let excluded: HashSet<String> = excluded_apps
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut grouped_live: HashMap<String, Vec<&RawWindowEntry>> = HashMap::new();
    for w in raw {
        if excluded.contains(&w.app_key) {
            continue;
        }
        grouped_live.entry(w.app_key.clone()).or_default().push(w);
        if !seen_order.iter().any(|k| k == &w.app_key) {
            seen_order.push(w.app_key.clone());
        }
    }

    // Prune closed unpinned items from seen_order
    seen_order.retain(|k| grouped_live.contains_key(k) || pins.iter().any(|p| &p.key == k));

    let mut items = Vec::new();
    let mut emitted = HashSet::new();

    for pin in pins {
        if excluded.contains(&pin.key) {
            continue;
        }
        let live = grouped_live.remove(&pin.key);
        let (hwnds, titles, active_hwnd, is_active, is_minimized, is_hung, launch_target) =
            summarize_group(live.as_deref(), &pin.target_path);
        emitted.insert(pin.key.clone());
        items.push(TaskbarAppItem {
            key: pin.key.clone(),
            display_name: pin.display_name.clone(),
            launch_target,
            hwnds,
            window_titles: titles,
            active_hwnd,
            is_pinned: true,
            is_active,
            is_minimized,
            is_hung,
            icon: None,
        });
    }

    for key in seen_order.iter() {
        if emitted.contains(key) || excluded.contains(key) {
            continue;
        }
        if let Some(live) = grouped_live.remove(key) {
            let first = live[0];
            let (hwnds, titles, active_hwnd, is_active, is_minimized, is_hung, launch_target) =
                summarize_group(Some(&live), &first.exe_path);
            emitted.insert(key.clone());
            items.push(TaskbarAppItem {
                key: key.clone(),
                display_name: first.display_name.clone(),
                launch_target,
                hwnds,
                window_titles: titles,
                active_hwnd,
                is_pinned: false,
                is_active,
                is_minimized,
                is_hung,
                icon: None,
            });
        }
    }

    items
}

fn summarize_group(
    live: Option<&[&RawWindowEntry]>,
    default_target: &str,
) -> (Vec<isize>, Vec<String>, Option<isize>, bool, bool, bool, String) {
    let Some(wins) = live else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            false,
            false,
            false,
            default_target.to_string(),
        );
    };
    let hwnds: Vec<isize> = wins.iter().map(|w| w.hwnd).collect();
    let titles: Vec<String> = wins.iter().map(|w| w.title.clone()).collect();
    let active_hwnd = wins
        .iter()
        .find(|w| w.is_active)
        .or_else(|| wins.iter().find(|w| !w.is_minimized))
        .or_else(|| wins.first())
        .map(|w| w.hwnd);
    let is_active = wins.iter().any(|w| w.is_active);
    let is_minimized = !wins.is_empty() && wins.iter().all(|w| w.is_minimized);
    let is_hung = wins.iter().any(|w| w.is_hung);
    let launch_target = wins
        .first()
        .map(|w| w.exe_path.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_target.to_string());
    (
        hwnds,
        titles,
        active_hwnd,
        is_active,
        is_minimized,
        is_hung,
        launch_target,
    )
}

struct EnumState {
    own_pid: u32,
    fg_hwnd: isize,
    entries: Vec<RawWindowEntry>,
}

unsafe extern "system" fn enum_taskbar_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut EnumState);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut cloaked: u32 = 0;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return BOOL(1);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let is_tool = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
    let is_app = (ex_style & WS_EX_APPWINDOW.0) != 0;
    if is_tool && !is_app {
        return BOOL(1);
    }
    let owner = GetWindow(hwnd, GW_OWNER).ok().filter(|h| !h.0.is_null());
    if owner.is_some() && !is_app {
        return BOOL(1);
    }

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == state.own_pid {
        return BOOL(1);
    }

    let mut cls_buf = [0u16; 64];
    let cls_len = GetClassNameW(hwnd, &mut cls_buf);
    let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
    if matches!(
        cls_name.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
    ) {
        return BOOL(1);
    }

    let mut title_buf = [0u16; 256];
    let title_len = GetWindowTextW(hwnd, &mut title_buf);
    if title_len <= 0 {
        return BOOL(1);
    }
    let title = String::from_utf16_lossy(&title_buf[..title_len as usize]);
    if title.trim().is_empty() {
        return BOOL(1);
    }

    let exe_path = query_process_exe_path(pid).unwrap_or_default();
    let display_name = nice_display_name(&exe_path, &title);
    let app_key = normalize_app_key(&display_name, &exe_path);

    let mut rect = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rect);

    state.entries.push(RawWindowEntry {
        hwnd: hwnd.0 as isize,
        pid,
        app_key,
        display_name,
        exe_path,
        title,
        is_minimized: IsIconic(hwnd).as_bool(),
        is_active: (hwnd.0 as isize) == state.fg_hwnd,
        is_hung: IsHungAppWindow(hwnd).as_bool(),
        rect,
    });
    BOOL(1)
}

fn query_process_exe_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if ok && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

pub fn enumerate_windows_for_taskbar() -> Vec<RawWindowEntry> {
    unsafe {
        let mut state = EnumState {
            own_pid: GetCurrentProcessId(),
            fg_hwnd: GetForegroundWindow().0 as isize,
            entries: Vec::with_capacity(24),
        };
        let _ = EnumWindows(
            Some(enum_taskbar_window_proc),
            LPARAM(&mut state as *mut EnumState as isize),
        );
        state.entries
    }
}

struct OverlapCheckState {
    own_pid: u32,
    dock_rect: RECT,
    overlaps: bool,
}

unsafe extern "system" fn enum_overlap_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut OverlapCheckState);
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut cloaked: u32 = 0;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return BOOL(1);
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == state.own_pid {
        return BOOL(1);
    }
    let mut cls_buf = [0u16; 64];
    let cls_len = GetClassNameW(hwnd, &mut cls_buf);
    let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
    if matches!(
        cls_name.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return BOOL(1);
    }
    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_ok() {
        if wr.right - wr.left > 40 && wr.bottom - wr.top > 40 && rects_intersect(wr, state.dock_rect)
        {
            state.overlaps = true;
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// Returns true if any non-minimized third-party window overlaps `dock_rect`.
pub fn is_any_window_overlapping_rect(dock_rect: RECT) -> bool {
    unsafe {
        let mut st = OverlapCheckState {
            own_pid: GetCurrentProcessId(),
            dock_rect,
            overlaps: false,
        };
        let _ = EnumWindows(
            Some(enum_overlap_proc),
            LPARAM(&mut st as *mut OverlapCheckState as isize),
        );
        st.overlaps
    }
}

/// Converts an `HICON` to 32bpp premultiplied BGRA bitmap pixels without leaking GDI handles.
fn hicon_to_bgra(hicon: HICON, target_sz: i32) -> Option<Arc<CachedIconRgba>> {
    if hicon.0.is_null() {
        return None;
    }
    unsafe {
        let mut ii = ICONINFO::default();
        if GetIconInfo(hicon, &mut ii).is_err() {
            return None;
        }
        let mut bmp_info = BITMAP::default();
        let src_bmp = if !ii.hbmColor.0.is_null() { ii.hbmColor } else { ii.hbmMask };
        if src_bmp.0.is_null() {
            if !ii.hbmColor.0.is_null() { let _ = DeleteObject(ii.hbmColor); }
            if !ii.hbmMask.0.is_null() { let _ = DeleteObject(ii.hbmMask); }
            return None;
        }
        let _ = GetObjectW(
            src_bmp,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bmp_info as *mut BITMAP as *mut _),
        );
        let w = bmp_info.bmWidth.max(1).min(target_sz.max(32));
        let h = bmp_info.bmHeight.max(1).min(target_sz.max(32));

        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let dib_bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, dib_bmp);

        // Draw white-cleared? No, draw directly via GDI DrawIconEx on zeroed buffer
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut pixels = vec![0u8; (w * h * 4) as usize];
        // Pull direct color bits when available (preserves crisp alpha channel)
        let color_h = if !ii.hbmColor.0.is_null() { bmp_info.bmHeight.max(1) } else { h };
        let color_w = if !ii.hbmColor.0.is_null() { bmp_info.bmWidth.max(1) } else { w };
        if !ii.hbmColor.0.is_null() && color_w == w && color_h == h {
            GetDIBits(
                mem_dc,
                ii.hbmColor,
                0,
                h as u32,
                Some(pixels.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );
        } else {
            let mut src_bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: color_w,
                    biHeight: -color_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw = vec![0u8; (color_w * color_h * 4) as usize];
            GetDIBits(
                mem_dc,
                src_bmp,
                0,
                color_h as u32,
                Some(raw.as_mut_ptr() as *mut _),
                &mut src_bi,
                DIB_RGB_COLORS,
            );
            // Nearest/bilinear downsample into (w, h)
            for y in 0..h {
                let sy = (y * color_h) / h;
                for x in 0..w {
                    let sx = (x * color_w) / w;
                    let si = ((sy * color_w + sx) * 4) as usize;
                    let di = ((y * w + x) * 4) as usize;
                    pixels[di..di + 4].copy_from_slice(&raw[si..si + 4]);
                }
            }
        }

        // Ensure premultiplied alpha for Direct2D BGRA
        let any_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
        if !any_alpha {
            for p in pixels.chunks_exact_mut(4) {
                if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                    p[3] = 255;
                }
            }
        } else {
            for p in pixels.chunks_exact_mut(4) {
                let a = p[3] as f32 / 255.0;
                p[0] = ((p[0] as f32) * a).round() as u8;
                p[1] = ((p[1] as f32) * a).round() as u8;
                p[2] = ((p[2] as f32) * a).round() as u8;
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        if !ii.hbmColor.0.is_null() { let _ = DeleteObject(ii.hbmColor); }
        if !ii.hbmMask.0.is_null() { let _ = DeleteObject(ii.hbmMask); }

        Some(Arc::new(CachedIconRgba {
            width: w as u32,
            height: h as u32,
            bgra: pixels,
        }))
    }
}

fn extract_icon_for_item(hwnd_opt: Option<HWND>, path: &str) -> Option<Arc<CachedIconRgba>> {
    unsafe {
        if let Some(hwnd) = hwnd_opt {
            if IsWindow(hwnd).as_bool() {
                let mut res: usize = 0;
                if SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    WPARAM(1), // ICON_BIG
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    35,
                    Some(&mut res),
                )
                .0 != 0
                    && res != 0
                {
                    if let Some(img) = hicon_to_bgra(HICON(res as *mut _), 36) {
                        return Some(img);
                    }
                }
                let cls_icon = GetClassLongPtrW(hwnd, GCLP_HICON);
                if cls_icon != 0 {
                    if let Some(img) = hicon_to_bgra(HICON(cls_icon as *mut _), 36) {
                        return Some(img);
                    }
                }
                let cls_sm = GetClassLongPtrW(hwnd, GCLP_HICONSM);
                if cls_sm != 0 {
                    if let Some(img) = hicon_to_bgra(HICON(cls_sm as *mut _), 36) {
                        return Some(img);
                    }
                }
            }
        }
        if !path.is_empty() {
            let mut wide: Vec<u16> = path.encode_utf16().collect();
            wide.push(0);
            let mut sfi = SHFILEINFOW::default();
            let flags = SHGFI_ICON | SHGFI_LARGEICON;
            let got = SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                Default::default(),
                Some(&mut sfi),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                flags,
            );
            if got != 0 && !sfi.hIcon.0.is_null() {
                let img = hicon_to_bgra(sfi.hIcon, 36);
                let _ = DestroyIcon(sfi.hIcon);
                return img;
            }
        }
        None
    }
}

/// Captures a bounded scaled preview thumbnail of a window via `PrintWindow`.
pub fn capture_window_preview(hwnd_raw: isize, title: &str) -> Option<CachedPreviewThumb> {
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return None;
        }
        let sw = (wr.right - wr.left).max(1);
        let sh = (wr.bottom - wr.top).max(1);
        let tw = 204i32;
        let th = 116i32;

        let screen_dc = GetDC(None);
        let src_dc = CreateCompatibleDC(screen_dc);
        let dst_dc = CreateCompatibleDC(screen_dc);
        let src_bmp = CreateCompatibleBitmap(screen_dc, sw, sh);
        let dst_bmp = CreateCompatibleBitmap(screen_dc, tw, th);
        let old_src = SelectObject(src_dc, src_bmp);
        let old_dst = SelectObject(dst_dc, dst_bmp);

        let ok = PrintWindow(hwnd, src_dc, PW_RENDERFULLCONTENT_FLAG).as_bool()
            || PrintWindow(hwnd, src_dc, PRINT_WINDOW_FLAGS(0)).as_bool();

        let out = if ok {
            SetStretchBltMode(dst_dc, HALFTONE);
            let _ = StretchBlt(dst_dc, 0, 0, tw, th, src_dc, 0, 0, sw, sh, SRCCOPY);
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: tw,
                    biHeight: -th,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (tw * th * 4) as usize];
            GetDIBits(
                dst_dc,
                dst_bmp,
                0,
                th as u32,
                Some(px.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );
            for c in px.chunks_exact_mut(4) {
                c[3] = 255;
            }
            Some(CachedPreviewThumb {
                hwnd: hwnd_raw,
                width: tw as u32,
                height: th as u32,
                bgra: px,
                title: title.to_string(),
            })
        } else {
            None
        };

        SelectObject(src_dc, old_src);
        SelectObject(dst_dc, old_dst);
        let _ = DeleteObject(src_bmp);
        let _ = DeleteObject(dst_bmp);
        let _ = DeleteDC(src_dc);
        let _ = DeleteDC(dst_dc);
        let _ = ReleaseDC(None, screen_dc);
        out
    }
}

pub fn trigger_start_menu() {
    send_key_combo(&[VK_LWIN]);
}

pub fn trigger_show_desktop() {
    unsafe {
        let inputs = [
            key_input(VK_LWIN, false),
            key_input(VK_D, false),
            key_input(VK_D, true),
            key_input(VK_LWIN, true),
        ];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_key_combo(keys: &[VIRTUAL_KEY]) {
    unsafe {
        let mut inputs = Vec::with_capacity(keys.len() * 2);
        for &k in keys {
            inputs.push(key_input(k, false));
        }
        for &k in keys.iter().rev() {
            inputs.push(key_input(k, true));
        }
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn activate_or_toggle_window(hwnd_raw: isize) {
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let fg = GetForegroundWindow();
        if fg == hwnd && !IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        } else {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn launch_app_target(target_path: &str) {
    if target_path.trim().is_empty() {
        return;
    }
    let wide: Vec<u16> = target_path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn close_window_gracefully(hwnd_raw: isize) {
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        if IsWindow(hwnd).as_bool() {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Stateful controller holding taskbar app items, pins, bounded icon cache, and hover preview cache.
pub struct TaskbarState {
    pub items: Vec<TaskbarAppItem>,
    pub pins: Vec<PinnedAppEntry>,
    seen_order: Vec<String>,
    icon_cache: HashMap<String, Arc<CachedIconRgba>>,
    icon_lru: Vec<String>,
    preview_cache: HashMap<isize, CachedPreviewThumb>,
    pub flyout: TaskbarFlyoutKind,
    pub hovered_item_idx: Option<usize>,
    pub is_visible: bool,
    pub overlap_hidden: bool,
    pub fullscreen_hidden: bool,
    pub dragging_idx: Option<usize>,
}

impl TaskbarState {
    pub fn new(cfg: &TaskbarConfig) -> Self {
        let mut pins = load_pinned_apps();
        if !cfg.pinned_apps.is_empty() {
            for target in &cfg.pinned_apps {
                let name = nice_display_name(target, "App");
                let key = normalize_app_key(&name, target);
                if !pins.iter().any(|p| p.key == key) {
                    pins.push(PinnedAppEntry {
                        key,
                        display_name: name,
                        target_path: target.clone(),
                    });
                }
            }
        }
        Self {
            items: Vec::new(),
            pins,
            seen_order: Vec::new(),
            icon_cache: HashMap::new(),
            icon_lru: Vec::new(),
            preview_cache: HashMap::new(),
            flyout: TaskbarFlyoutKind::None,
            hovered_item_idx: None,
            is_visible: true,
            overlap_hidden: false,
            fullscreen_hidden: false,
            dragging_idx: None,
        }
    }

    /// Re-queries live Windows top-level windows and merges them with pinned apps & icons.
    pub fn refresh(&mut self, cfg: &TaskbarConfig) {
        let raw = enumerate_windows_for_taskbar();
        let mut items = group_windows_with_pins(
            &self.pins,
            &raw,
            &cfg.excluded_apps,
            &mut self.seen_order,
        );

        for item in &mut items {
            if let Some(cached) = self.icon_cache.get(&item.key) {
                item.icon = Some(cached.clone());
            } else {
                let first_hwnd = item.hwnds.first().map(|&h| HWND(h as *mut _));
                if let Some(icon) = extract_icon_for_item(first_hwnd, &item.launch_target) {
                    self.insert_icon_cache(item.key.clone(), icon.clone());
                    item.icon = Some(icon);
                }
            }
        }
        self.items = items;
    }

    fn insert_icon_cache(&mut self, key: String, icon: Arc<CachedIconRgba>) {
        if self.icon_lru.len() >= MAX_ICON_CACHE {
            if let Some(oldest) = self.icon_lru.first().cloned() {
                self.icon_lru.remove(0);
                self.icon_cache.remove(&oldest);
            }
        }
        if !self.icon_lru.contains(&key) {
            self.icon_lru.push(key.clone());
        }
        self.icon_cache.insert(key, icon);
    }

    pub fn release_previews(&mut self) {
        self.preview_cache.clear();
    }

    pub fn get_or_capture_preview(&mut self, item_idx: usize) -> Option<&CachedPreviewThumb> {
        let item = self.items.get(item_idx)?;
        let hwnd = item.active_hwnd.or_else(|| item.hwnds.first().copied())?;
        if !self.preview_cache.contains_key(&hwnd) {
            if self.preview_cache.len() >= MAX_PREVIEW_CACHE {
                if let Some(&k) = self.preview_cache.keys().next() {
                    self.preview_cache.remove(&k);
                }
            }
            let title = item
                .window_titles
                .first()
                .map(|s| s.as_str())
                .unwrap_or(&item.display_name);
            if let Some(thumb) = capture_window_preview(hwnd, title) {
                self.preview_cache.insert(hwnd, thumb);
            }
        }
        self.preview_cache.get(&hwnd)
    }

    pub fn toggle_pin(&mut self, item_idx: usize) {
        let Some(item) = self.items.get(item_idx).cloned() else {
            return;
        };
        if let Some(pos) = self.pins.iter().position(|p| p.key == item.key) {
            self.pins.remove(pos);
        } else {
            self.pins.push(PinnedAppEntry {
                key: item.key,
                display_name: item.display_name,
                target_path: item.launch_target,
            });
        }
        save_pinned_apps(&self.pins);
    }

    pub fn reorder_items(&mut self, from_idx: usize, to_idx: usize) {
        if from_idx >= self.items.len() || to_idx >= self.items.len() || from_idx == to_idx {
            return;
        }
        let from_key = self.items[from_idx].key.clone();
        let to_key = self.items[to_idx].key.clone();

        if let (Some(pf), Some(pt)) = (
            self.pins.iter().position(|p| p.key == from_key),
            self.pins.iter().position(|p| p.key == to_key),
        ) {
            let entry = self.pins.remove(pf);
            self.pins.insert(pt, entry);
            save_pinned_apps(&self.pins);
        }
        if let (Some(sf), Some(st)) = (
            self.seen_order.iter().position(|k| k == &from_key),
            self.seen_order.iter().position(|k| k == &to_key),
        ) {
            let key = self.seen_order.remove(sf);
            self.seen_order.insert(st, key);
        }
        let moved = self.items.remove(from_idx);
        self.items.insert(to_idx, moved);
    }

    pub fn apply_demo_items(&mut self) {
        let make_icon = |r: u8, g: u8, b: u8| -> Arc<CachedIconRgba> {
            let mut bgra = vec![0u8; 32 * 32 * 4];
            for y in 4..28 {
                for x in 4..28 {
                    let dx = (x as f32 - 15.5) / 12.0;
                    let dy = (y as f32 - 15.5) / 12.0;
                    if dx * dx + dy * dy <= 1.0 {
                        let i = ((y * 32 + x) * 4) as usize;
                        bgra[i] = b;
                        bgra[i + 1] = g;
                        bgra[i + 2] = r;
                        bgra[i + 3] = 255;
                    }
                }
            }
            Arc::new(CachedIconRgba {
                width: 32,
                height: 32,
                bgra,
            })
        };
        self.items = vec![
            TaskbarAppItem {
                key: "explorer".into(),
                display_name: "Files".into(),
                launch_target: String::new(),
                hwnds: vec![1],
                window_titles: vec!["Documents".into()],
                active_hwnd: Some(1),
                is_pinned: true,
                is_active: false,
                is_minimized: false,
                is_hung: false,
                icon: Some(make_icon(245, 194, 72)),
            },
            TaskbarAppItem {
                key: "msedge".into(),
                display_name: "Edge".into(),
                launch_target: String::new(),
                hwnds: vec![2, 3],
                window_titles: vec!["Notch Design Spec".into(), "GitHub".into()],
                active_hwnd: Some(2),
                is_pinned: true,
                is_active: true,
                is_minimized: false,
                is_hung: false,
                icon: Some(make_icon(45, 168, 245)),
            },
            TaskbarAppItem {
                key: "code".into(),
                display_name: "VS Code".into(),
                launch_target: String::new(),
                hwnds: vec![4],
                window_titles: vec!["xflot - liquid_glass.rs".into()],
                active_hwnd: Some(4),
                is_pinned: true,
                is_active: false,
                is_minimized: false,
                is_hung: false,
                icon: Some(make_icon(58, 148, 238)),
            },
            TaskbarAppItem {
                key: "windowsterminal".into(),
                display_name: "Terminal".into(),
                launch_target: String::new(),
                hwnds: vec![5],
                window_titles: vec!["PowerShell 7".into()],
                active_hwnd: Some(5),
                is_pinned: true,
                is_active: false,
                is_minimized: false,
                is_hung: false,
                icon: Some(make_icon(68, 76, 94)),
            },
            TaskbarAppItem {
                key: "spotify".into(),
                display_name: "Spotify".into(),
                launch_target: String::new(),
                hwnds: Vec::new(),
                window_titles: Vec::new(),
                active_hwnd: None,
                is_pinned: true,
                is_active: false,
                is_minimized: false,
                is_hung: false,
                icon: Some(make_icon(42, 212, 108)),
            },
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_raw(hwnd: isize, key: &str, name: &str, active: bool) -> RawWindowEntry {
        RawWindowEntry {
            hwnd,
            pid: 100 + hwnd as u32,
            app_key: key.to_string(),
            display_name: name.to_string(),
            exe_path: format!("C:\\Apps\\{}.exe", key),
            title: format!("{} Window {}", name, hwnd),
            is_minimized: false,
            is_active: active,
            is_hung: false,
            rect: RECT { left: 100, top: 100, right: 800, bottom: 700 },
        }
    }

    #[test]
    fn groups_multiple_windows_and_respects_pinned_order_and_exclusions() {
        let pins = vec![
            PinnedAppEntry {
                key: "code".into(),
                display_name: "VS Code".into(),
                target_path: "C:\\Apps\\code.exe".into(),
            },
            PinnedAppEntry {
                key: "spotify".into(),
                display_name: "Spotify".into(),
                target_path: "C:\\Apps\\spotify.exe".into(),
            },
        ];
        let raw = vec![
            mk_raw(1, "msedge", "Edge", false),
            mk_raw(2, "code", "VS Code", true),
            mk_raw(3, "code", "VS Code", false),
            mk_raw(4, "secret", "SecretApp", false),
        ];
        let mut order = Vec::new();
        let items = group_windows_with_pins(&pins, &raw, &["secret".into()], &mut order);

        assert_eq!(items.len(), 3);
        assert_eq!(items[0].key, "code");
        assert_eq!(items[0].window_count(), 2);
        assert!(items[0].is_active);
        assert!(items[0].is_pinned);
        assert_eq!(items[1].key, "spotify");
        assert_eq!(items[1].window_count(), 0);
        assert_eq!(items[2].key, "msedge");
        assert!(!items[2].is_pinned);
    }

    #[test]
    fn overlap_rect_geometry_detects_bottom_dock_collision() {
        let dock = RECT { left: 400, top: 1020, right: 1520, bottom: 1080 };
        let non_overlapping = RECT { left: 100, top: 80, right: 1400, bottom: 980 };
        let overlapping = RECT { left: 200, top: 100, right: 1700, bottom: 1060 };
        assert!(!rects_intersect(non_overlapping, dock));
        assert!(rects_intersect(overlapping, dock));
    }
}
