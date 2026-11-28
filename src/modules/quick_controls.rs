use windows::core::PCWSTR;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn get_volume_state() -> (f32, bool) {
    unsafe {
        if let Ok(ep) = get_volume_endpoint() {
            let lvl = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5).clamp(0.0, 1.0);
            let muted = ep.GetMute().map(|m| m.as_bool()).unwrap_or(false);
            return (lvl, muted);
        }
    }
    (0.5, false)
}

pub fn set_volume(scalar: f32) {
    unsafe {
        if let Ok(ep) = get_volume_endpoint() {
            let clamped = scalar.clamp(0.0, 1.0);
            let _ = ep.SetMasterVolumeLevelScalar(clamped, std::ptr::null());
            if clamped > 0.01 {
                let _ = ep.SetMute(false, std::ptr::null());
            }
        }
    }
}

pub fn step_volume(delta_pct: i32) {
    unsafe {
        if let Ok(ep) = get_volume_endpoint() {
            if let Ok(cur) = ep.GetMasterVolumeLevelScalar() {
                let next = (cur + (delta_pct as f32 / 100.0)).clamp(0.0, 1.0);
                let _ = ep.SetMasterVolumeLevelScalar(next, std::ptr::null());
                if delta_pct > 0 && next > 0.01 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }
}

pub fn toggle_mute() {
    unsafe {
        if let Ok(ep) = get_volume_endpoint() {
            if let Ok(muted) = ep.GetMute() {
                let _ = ep.SetMute(!muted.as_bool(), std::ptr::null());
            }
        }
    }
}

unsafe fn get_volume_endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
    device.Activate(CLSCTX_INPROC_SERVER, None)
}

pub fn launch_path(path: &str) {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// Launches or activates the media source application using its AUMID or executable name.
pub fn launch_media_source(source_app: &str) {
    if source_app.is_empty() {
        return;
    }
    let lower = source_app.to_lowercase();
    let target = if source_app.contains('!') {
        format!("shell:AppsFolder\\{}", source_app)
    } else if lower.contains("spotify") {
        "spotify:".to_string()
    } else if lower.contains("chrome") {
        "chrome.exe".to_string()
    } else if lower.contains("msedge") || lower.contains("edge") {
        "msedge.exe".to_string()
    } else if lower.contains("firefox") {
        "firefox.exe".to_string()
    } else if lower.contains("vlc") {
        "vlc.exe".to_string()
    } else {
        source_app.to_string()
    };
    launch_path(&target);
}
