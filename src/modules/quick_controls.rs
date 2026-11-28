use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, FreeLibrary, BOOL, HMODULE, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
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

pub fn set_mute(muted: bool) -> bool {
    unsafe {
        if let Ok(ep) = get_volume_endpoint() {
            return ep.SetMute(muted, std::ptr::null()).is_ok();
        }
    }
    false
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

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    handle: isize,
    description: [u16; 128],
}

impl Default for PhysicalMonitor {
    fn default() -> Self {
        Self {
            handle: 0,
            description: [0u16; 128],
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DisplayBrightness {
    uc_display_policy: u8,
    uc_ac_brightness: u8,
    uc_dc_brightness: u8,
}

const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;

/// Queries current display brightness percentage using native Windows LCD IOCTL or DDC/CI.
pub fn get_brightness_pct() -> Option<u8> {
    if let Some(pct) = query_lcd_brightness() {
        return Some(pct);
    }
    query_ddcci_brightness()
}

/// Sets display brightness percentage (0..=100) using native Windows LCD IOCTL or DDC/CI.
pub fn set_brightness_pct(pct: u8) -> Result<u8, &'static str> {
    let clamped = pct.min(100);
    if set_lcd_brightness(clamped) {
        return Ok(query_lcd_brightness().unwrap_or(clamped));
    }
    if set_ddcci_brightness(clamped) {
        return Ok(query_ddcci_brightness().unwrap_or(clamped));
    }
    Err("Display brightness control is unsupported on the active display hardware")
}

fn query_lcd_brightness() -> Option<u8> {
    unsafe {
        let path: Vec<u16> = r"\\.\LCD".encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(h) = CreateFileW(
            PCWSTR(path.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        ) else {
            return None;
        };
        let mut out = DisplayBrightness::default();
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            None,
            0,
            Some(&mut out as *mut _ as *mut _),
            std::mem::size_of::<DisplayBrightness>() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if ok {
            Some(out.uc_ac_brightness.max(out.uc_dc_brightness).min(100))
        } else {
            None
        }
    }
}

fn set_lcd_brightness(pct: u8) -> bool {
    unsafe {
        let path: Vec<u16> = r"\\.\LCD".encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(h) = CreateFileW(
            PCWSTR(path.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        ) else {
            return false;
        };
        let mut val = DisplayBrightness {
            uc_display_policy: 3, // apply to both AC and DC
            uc_ac_brightness: pct,
            uc_dc_brightness: pct,
        };
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
            Some(&mut val as *mut _ as *mut _),
            std::mem::size_of::<DisplayBrightness>() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

unsafe extern "system" fn collect_hmonitors(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HMONITOR>);
    list.push(hmon);
    BOOL(1)
}

fn enumerate_hmonitors() -> Vec<HMONITOR> {
    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_hmonitors),
            LPARAM(&mut list as *mut Vec<HMONITOR> as isize),
        );
    }
    list
}

struct Dxva2Fns {
    lib: HMODULE,
    get_num: unsafe extern "system" fn(HMONITOR, *mut u32) -> i32,
    get_mons: unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> i32,
    destroy_mons: unsafe extern "system" fn(u32, *const PhysicalMonitor) -> i32,
    get_bri: unsafe extern "system" fn(isize, *mut u32, *mut u32, *mut u32) -> i32,
    set_bri: unsafe extern "system" fn(isize, u32) -> i32,
}

impl Drop for Dxva2Fns {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.lib);
        }
    }
}

impl Dxva2Fns {
    fn load() -> Option<Self> {
        unsafe {
            let name: Vec<u16> = "dxva2.dll\0".encode_utf16().collect();
            let lib = LoadLibraryW(PCWSTR(name.as_ptr())).ok()?;
            let get_num = GetProcAddress(lib, windows::core::s!("GetNumberOfPhysicalMonitorsFromHMONITOR"))?;
            let get_mons = GetProcAddress(lib, windows::core::s!("GetPhysicalMonitorsFromHMONITOR"))?;
            let destroy_mons = GetProcAddress(lib, windows::core::s!("DestroyPhysicalMonitors"))?;
            let get_bri = GetProcAddress(lib, windows::core::s!("GetMonitorBrightness"))?;
            let set_bri = GetProcAddress(lib, windows::core::s!("SetMonitorBrightness"))?;
            Some(Self {
                lib,
                get_num: std::mem::transmute(get_num),
                get_mons: std::mem::transmute(get_mons),
                destroy_mons: std::mem::transmute(destroy_mons),
                get_bri: std::mem::transmute(get_bri),
                set_bri: std::mem::transmute(set_bri),
            })
        }
    }
}

fn query_ddcci_brightness() -> Option<u8> {
    let fns = Dxva2Fns::load()?;
    for hmon in enumerate_hmonitors() {
        unsafe {
            let mut count = 0u32;
            if (fns.get_num)(hmon, &mut count) == 0 || count == 0 {
                continue;
            }
            let mut mons = vec![PhysicalMonitor::default(); count as usize];
            if (fns.get_mons)(hmon, count, mons.as_mut_ptr()) == 0 {
                continue;
            }
            let mut min_b = 0u32;
            let mut cur_b = 0u32;
            let mut max_b = 0u32;
            let ok = (fns.get_bri)(mons[0].handle, &mut min_b, &mut cur_b, &mut max_b) != 0;
            let _ = (fns.destroy_mons)(count, mons.as_ptr());
            if ok && max_b > min_b {
                let pct = (((cur_b - min_b) as f32 / (max_b - min_b) as f32) * 100.0).round() as u8;
                return Some(pct.min(100));
            }
        }
    }
    None
}

fn set_ddcci_brightness(pct: u8) -> bool {
    let Some(fns) = Dxva2Fns::load() else {
        return false;
    };
    let mut any_ok = false;
    for hmon in enumerate_hmonitors() {
        unsafe {
            let mut count = 0u32;
            if (fns.get_num)(hmon, &mut count) == 0 || count == 0 {
                continue;
            }
            let mut mons = vec![PhysicalMonitor::default(); count as usize];
            if (fns.get_mons)(hmon, count, mons.as_mut_ptr()) == 0 {
                continue;
            }
            for m in &mons {
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 0u32;
                if (fns.get_bri)(m.handle, &mut min_b, &mut cur_b, &mut max_b) != 0 && max_b >= min_b {
                    let target = min_b + (((max_b - min_b) as f32) * (pct as f32 / 100.0)).round() as u32;
                    if (fns.set_bri)(m.handle, target) != 0 {
                        any_ok = true;
                    }
                }
            }
            let _ = (fns.destroy_mons)(count, mons.as_ptr());
        }
    }
    any_ok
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