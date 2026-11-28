use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_NOT_PRESENT, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed,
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
