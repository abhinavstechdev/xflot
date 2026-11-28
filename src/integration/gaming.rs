use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_NOT_PRESENT, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetTopWindow, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
    GWL_EXSTYLE, GW_HWNDNEXT, WS_EX_TOPMOST,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundEnv {
    /// Desktop, shell taskbar, or xflot itself is focused.
    DesktopOrSelf,
    /// An ordinary or maximized user application window is active/focused.
    AppFocusedOrMaximized,
    /// Exclusive fullscreen game, borderless fullscreen on target monitor, or locked/secure desktop.
    ExclusiveFullscreenOrSecure,
}

/// Event-driven classification of the current Windows foreground environment.
/// Respects virtual desktops (DWMWA_CLOAKED), multi-monitor boundaries, maximized apps,
/// borderless fullscreen apps, exclusive D3D fullscreen games, and secure/locked desktops.
pub fn classify_foreground_env(
    target_hmon: isize,
    exclude_borderless_fullscreen: bool,
) -> ForegroundEnv {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_NOT_PRESENT {
                return ForegroundEnv::ExclusiveFullscreenOrSecure;
            }
        }

        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return ForegroundEnv::DesktopOrSelf;
        }

        // Ignore windows cloaked on inactive virtual desktops
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return ForegroundEnv::DesktopOrSelf;
        }

        // Never treat xflot itself (Island or Settings window) as an obscuring app
        let mut fg_pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        if fg_pid == GetCurrentProcessId() {
            return ForegroundEnv::DesktopOrSelf;
        }

        // Exclude Windows desktop, taskbar, and system shell flyouts
        let mut cls_buf = [0u16; 128];
        let len = GetClassNameW(fg, &mut cls_buf);
        if len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..len as usize]);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "Windows.UI.Core.CoreWindow"
                    | "ForegroundStaging"
                    | "TaskListThumbnailWnd"
            ) {
                return ForegroundEnv::DesktopOrSelf;
            }
        }

        let mut wnd_rc = RECT::default();
        if GetWindowRect(fg, &mut wnd_rc).is_err() {
            return ForegroundEnv::DesktopOrSelf;
        }

        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let on_target_monitor = target_hmon == 0 || (hmon.0 as isize) == target_hmon;
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let m = mi.rcMonitor;
            let covers_full = wnd_rc.left <= m.left
                && wnd_rc.top <= m.top
                && wnd_rc.right >= m.right
                && wnd_rc.bottom >= m.bottom;
            let w = wnd_rc.right - wnd_rc.left;
            let h = wnd_rc.bottom - wnd_rc.top;
            let mw = m.right - m.left;
            let mh = m.bottom - m.top;
            // Borderless fullscreen on target monitor (not simply maximized inside work area)
            if covers_full && w >= mw && h >= mh && !IsZoomed(fg).as_bool() {
                if exclude_borderless_fullscreen && on_target_monitor {
                    return ForegroundEnv::ExclusiveFullscreenOrSecure;
                }
            }
        }

        ForegroundEnv::AppFocusedOrMaximized
    }
}

/// Backward-compatible helper for gaming/fullscreen detection.
pub fn is_fullscreen_active() -> bool {
    classify_foreground_env(0, true) == ForegroundEnv::ExclusiveFullscreenOrSecure
}

/// Pure classifier determining whether a foreground window is a Windows/third-party screenshot
/// or screen clipping overlay (Snipping Tool, Win+Shift+S ScreenClippingHost, Game Bar, etc.).
pub fn classify_capture_overlay_identity(
    exe_stem_lower: &str,
    class_name: &str,
    title: &str,
    covers_full_monitor: bool,
    is_topmost: bool,
) -> bool {
    if matches!(
        exe_stem_lower,
        "screenclippinghost" | "snippingtool" | "gamebar" | "gamebarftserver"
    ) {
        return true;
    }
    if covers_full_monitor
        && is_topmost
        && matches!(
            exe_stem_lower,
            "sharex" | "greenshot" | "lightshot" | "flameshot" | "picpick" | "snagit32"
                | "snagiteditor"
        )
    {
        return true;
    }
    let tl = title.to_ascii_lowercase();
    if covers_full_monitor
        && is_topmost
        && (class_name.contains("ScreenClipping")
            || tl.contains("screen snipping")
            || tl.contains("snipping tool"))
    {
        return true;
    }
    false
}

fn foreground_exe_stem_lower(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = std::path::Path::new(&full)
            .file_stem()
            .and_then(|s| s.to_str())?
            .to_ascii_lowercase();
        Some(stem)
    }
}

unsafe fn window_is_capture_overlay(hwnd: HWND, own_pid: u32) -> bool {
    if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == own_pid {
        return false;
    }
    let exe_stem = foreground_exe_stem_lower(hwnd).unwrap_or_default();

    let mut cls_buf = [0u16; 128];
    let cls_len = GetClassNameW(hwnd, &mut cls_buf);
    let cls = if cls_len > 0 {
        String::from_utf16_lossy(&cls_buf[..cls_len as usize])
    } else {
        String::new()
    };

    let mut title_buf = [0u16; 128];
    let title_len = GetWindowTextW(hwnd, &mut title_buf);
    let title = if title_len > 0 {
        String::from_utf16_lossy(&title_buf[..title_len as usize])
    } else {
        String::new()
    };

    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let is_topmost = (ex & WS_EX_TOPMOST.0) != 0;

    let mut covers_full = false;
    let mut wnd_rc = RECT::default();
    if GetWindowRect(hwnd, &mut wnd_rc).is_ok() {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let m = mi.rcMonitor;
            covers_full = wnd_rc.left <= m.left
                && wnd_rc.top <= m.top
                && wnd_rc.right >= m.right
                && wnd_rc.bottom >= m.bottom;
        }
    }

    classify_capture_overlay_identity(&exe_stem, &cls, &title, covers_full, is_topmost)
}

/// Event-driven check on the current foreground HWND plus visible topmost band (zero full-process enumeration).
pub fn is_foreground_capture_overlay() -> bool {
    unsafe {
        let own_pid = GetCurrentProcessId();
        let fg = GetForegroundWindow();
        if window_is_capture_overlay(fg, own_pid) {
            return true;
        }
        // Check visible WS_EX_TOPMOST overlay band (Win11 SnippingTool / ScreenClippingHost can overlay before focus arrives)
        let mut cur = GetTopWindow(None).unwrap_or_default();
        for _ in 0..16 {
            if cur.0.is_null() {
                break;
            }
            let ex = GetWindowLongPtrW(cur, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOPMOST.0) == 0 {
                break;
            }
            if cur != fg && window_is_capture_overlay(cur, own_pid) {
                return true;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_overlay_detection_matches_snipping_and_clipping_host_only() {
        assert!(classify_capture_overlay_identity("screenclippinghost", "Windows.UI.Core.CoreWindow", "", true, true));
        assert!(classify_capture_overlay_identity("snippingtool", "SnippingToolWindow", "Snipping Tool", false, true));
        assert!(classify_capture_overlay_identity("gamebar", "Windows.UI.Core.CoreWindow", "Xbox Game Bar", false, true));
        assert!(classify_capture_overlay_identity("sharex", "Form", "ShareX", true, true));
        assert!(!classify_capture_overlay_identity("sharex", "Form", "ShareX Settings", false, false));
        assert!(!classify_capture_overlay_identity("code", "Chrome_WidgetWin_1", "Visual Studio Code", false, false));
    }
}
