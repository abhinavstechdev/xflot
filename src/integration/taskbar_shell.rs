//! Safe Windows Shell taskbar Companion / Replacement lifecycle & crash-recovery guard.
//!
//! NEVER terminates `explorer.exe` and NEVER patches OS binaries.
//! Replacement mode hides `Shell_TrayWnd` / `Shell_SecondaryTrayWnd` reversibly while
//! maintaining an on-disk crash sentinel (`taskbar_restore.flag`), atomic shutdown/panic
//! restoration hooks, and a `Ctrl+Alt+Shift+R` emergency restore hotkey.

use crate::core::config::TaskbarOperatingMode;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABM_NEW, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, IsWindowVisible, PostMessageW, ShowWindow, HWND_BROADCAST,
    SW_HIDE, SW_SHOW, WM_SETTINGCHANGE,
};

pub const HOTKEY_RESTORE_TASKBAR_ID: i32 = 0x5852; // Ctrl+Alt+Shift+R

static TASKBAR_HIDDEN_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn sentinel_path_in(dir: &Path) -> PathBuf {
    dir.join("taskbar_restore.flag")
}

pub fn default_sentinel_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("xflot")
    } else {
        std::env::temp_dir().join("xflot")
    }
}

pub fn write_sentinel(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(sentinel_path_in(dir), b"xflot_shell_taskbar_hidden=1\n")
}

pub fn clear_sentinel(dir: &Path) {
    let _ = std::fs::remove_file(sentinel_path_in(dir));
}

pub fn has_sentinel(dir: &Path) -> bool {
    sentinel_path_in(dir).exists()
}

/// Immediately restores the Windows Shell taskbar (`Shell_TrayWnd` and any secondary trays)
/// and removes any crash sentinel flag on disk. Safe to call repeatedly from panic hooks or shutdown.
pub fn emergency_restore_shell_taskbar() {
    unsafe {
        if let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !primary.0.is_null() {
                let _ = ShowWindow(primary, SW_SHOW);
            }
        }
        let mut prev = HWND::default();
        for _ in 0..16 {
            let Ok(sec) = FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), None)
            else {
                break;
            };
            if sec.0.is_null() {
                break;
            }
            let _ = ShowWindow(sec, SW_SHOW);
            prev = sec;
        }
        let _ = PostMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, None, None);
    }
    TASKBAR_HIDDEN_ACTIVE.store(false, Ordering::SeqCst);
    clear_sentinel(&default_sentinel_dir());
}

/// Checks if a previous session exited uncleanly while hiding the Windows taskbar, and restores it.
pub fn recover_crashed_session_taskbar() -> bool {
    let dir = default_sentinel_dir();
    if has_sentinel(&dir) {
        emergency_restore_shell_taskbar();
        true
    } else {
        false
    }
}

/// Returns true if a panic hook needs to restore the Windows taskbar right now.
pub fn is_shell_taskbar_hidden_by_xflot() -> bool {
    TASKBAR_HIDDEN_ACTIVE.load(Ordering::SeqCst)
}

/// Manages OS taskbar state (Disabled / Companion / Replacement) cleanly.
pub struct TaskbarShellManager {
    active_mode: TaskbarOperatingMode,
    hiding_shell: bool,
    appbar_registered: bool,
    appbar_hwnd: HWND,
    hotkey_hwnd: HWND,
    pub last_fallback_notice: Option<String>,
}

impl TaskbarShellManager {
    pub fn new() -> Self {
        Self {
            active_mode: TaskbarOperatingMode::Disabled,
            hiding_shell: false,
            appbar_registered: false,
            appbar_hwnd: HWND::default(),
            hotkey_hwnd: HWND::default(),
            last_fallback_notice: None,
        }
    }

    pub fn sync_emergency_hotkey(&mut self, hwnd: HWND, enabled: bool) {
        if !self.hotkey_hwnd.0.is_null() && (!enabled || self.hotkey_hwnd != hwnd) {
            unsafe {
                let _ = UnregisterHotKey(self.hotkey_hwnd, HOTKEY_RESTORE_TASKBAR_ID);
            }
            self.hotkey_hwnd = HWND::default();
        }
        if enabled && !hwnd.0.is_null() && self.hotkey_hwnd != hwnd {
            unsafe {
                if RegisterHotKey(
                    hwnd,
                    HOTKEY_RESTORE_TASKBAR_ID,
                    MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                    b'R' as u32,
                )
                .is_ok()
                {
                    self.hotkey_hwnd = hwnd;
                }
            }
        }
    }

    pub fn effective_mode(&self) -> TaskbarOperatingMode {
        self.active_mode
    }

    /// Applies desired operating mode, falling back safely to Companion if Replacement is restricted.
    pub fn apply_mode(
        &mut self,
        requested: TaskbarOperatingMode,
        dock_hwnd: Option<HWND>,
        reserve_workarea_rect: Option<RECT>,
    ) -> TaskbarOperatingMode {
        self.last_fallback_notice = None;
        if requested != TaskbarOperatingMode::Replacement {
            self.restore();
            self.active_mode = requested;
            return requested;
        }

        // Replacement requested: attempt reversible hide of Windows taskbar
        let sentinel_dir = default_sentinel_dir();
        let _ = write_sentinel(&sentinel_dir);

        unsafe {
            let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), None) else {
                clear_sentinel(&sentinel_dir);
                self.last_fallback_notice = Some(
                    "Windows Shell_TrayWnd unavailable; using Companion mode".to_string(),
                );
                self.active_mode = TaskbarOperatingMode::Companion;
                return TaskbarOperatingMode::Companion;
            };
            if primary.0.is_null() {
                clear_sentinel(&sentinel_dir);
                self.last_fallback_notice = Some(
                    "Windows Shell_TrayWnd not found; using Companion mode".to_string(),
                );
                self.active_mode = TaskbarOperatingMode::Companion;
                return TaskbarOperatingMode::Companion;
            }

            let _ = ShowWindow(primary, SW_HIDE);
            if IsWindowVisible(primary).as_bool() {
                // Restricted by OS / Explorer policy -> fall back cleanly without half-broken state
                let _ = ShowWindow(primary, SW_SHOW);
                clear_sentinel(&sentinel_dir);
                self.last_fallback_notice = Some(
                    "OS restricted taskbar hiding; automatically using Companion mode".to_string(),
                );
                self.active_mode = TaskbarOperatingMode::Companion;
                return TaskbarOperatingMode::Companion;
            }

            let mut prev = HWND::default();
            for _ in 0..16 {
                let Ok(sec) =
                    FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), None)
                else {
                    break;
                };
                if sec.0.is_null() {
                    break;
                }
                let _ = ShowWindow(sec, SW_HIDE);
                prev = sec;
            }
        }

        self.hiding_shell = true;
        TASKBAR_HIDDEN_ACTIVE.store(true, Ordering::SeqCst);

        if let (Some(hwnd), Some(rect)) = (dock_hwnd, reserve_workarea_rect) {
            self.update_appbar_reservation(hwnd, rect);
        }

        self.active_mode = TaskbarOperatingMode::Replacement;
        TaskbarOperatingMode::Replacement
    }

    pub fn update_appbar_reservation(&mut self, hwnd: HWND, rect: RECT) {
        if !self.hiding_shell || hwnd.0.is_null() {
            return;
        }
        unsafe {
            if !self.appbar_registered || self.appbar_hwnd != hwnd {
                self.remove_appbar();
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: hwnd,
                    ..Default::default()
                };
                let _ = SHAppBarMessage(ABM_NEW, &mut abd);
                self.appbar_registered = true;
                self.appbar_hwnd = hwnd;
            }
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.appbar_hwnd,
                uEdge: ABE_BOTTOM,
                rc: rect,
                ..Default::default()
            };
            let _ = SHAppBarMessage(ABM_SETPOS, &mut abd);
        }
    }

    pub fn remove_appbar(&mut self) {
        if self.appbar_registered && !self.appbar_hwnd.0.is_null() {
            unsafe {
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: self.appbar_hwnd,
                    ..Default::default()
                };
                let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
        }
        self.appbar_registered = false;
        self.appbar_hwnd = HWND::default();
    }

    pub fn restore(&mut self) {
        self.remove_appbar();
        if self.hiding_shell || is_shell_taskbar_hidden_by_xflot() {
            emergency_restore_shell_taskbar();
            self.hiding_shell = false;
        }
        if self.active_mode == TaskbarOperatingMode::Replacement {
            self.active_mode = TaskbarOperatingMode::Companion;
        }
    }
}

impl Drop for TaskbarShellManager {
    fn drop(&mut self) {
        if !self.hotkey_hwnd.0.is_null() {
            unsafe {
                let _ = UnregisterHotKey(self.hotkey_hwnd, HOTKEY_RESTORE_TASKBAR_ID);
            }
        }
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentinel_flag_lifecycle_writes_and_clears() {
        let dir = std::env::temp_dir().join("xflot_sentinel_unit_test");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!has_sentinel(&dir));
        write_sentinel(&dir).expect("write sentinel");
        assert!(has_sentinel(&dir));
        clear_sentinel(&dir);
        assert!(!has_sentinel(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
