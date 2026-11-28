use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW, ENUM_CURRENT_SETTINGS,
    HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub index: usize,
    pub hmonitor: isize,
    pub name: String,
    pub rect: RECT,
    pub work_rect: RECT,
    pub dpi: u32,
    pub scale: f32,
    pub refresh_hz: u32,
    pub is_primary: bool,
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut list: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_cb),
            LPARAM(&mut list as *mut Vec<MonitorInfo> as isize),
        );
    }
    list.sort_by_key(|m| if m.is_primary { 0 } else { 1 });
    for (i, m) in list.iter_mut().enumerate() {
        m.index = i;
    }
    list
}

pub fn target_monitor(preferred: Option<usize>) -> MonitorInfo {
    let monitors = enumerate_monitors();
    if let Some(idx) = preferred {
        if let Some(m) = monitors.get(idx) {
            return m.clone();
        }
    }
    monitors.into_iter().next().unwrap_or(MonitorInfo {
        index: 0,
        hmonitor: 0,
        name: "Primary".to_string(),
        rect: RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        work_rect: RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        },
        dpi: 96,
        scale: 1.0,
        refresh_hz: 60,
        is_primary: true,
    })
}

unsafe extern "system" fn enum_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut mi.monitorInfo).as_bool() {
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        let name_len = mi
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(mi.szDevice.len());
        let name = String::from_utf16_lossy(&mi.szDevice[..name_len]);

        let mut devmode = DEVMODEW::default();
        devmode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        let refresh_hz = if EnumDisplaySettingsW(
            windows::core::PCWSTR(mi.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut devmode,
        )
        .as_bool()
            && devmode.dmDisplayFrequency > 1
        {
            devmode.dmDisplayFrequency
        } else {
            60
        };

        let is_primary = (mi.monitorInfo.dwFlags & 1) != 0;
        list.push(MonitorInfo {
            index: list.len(),
            hmonitor: hmon.0 as isize,
            name,
            rect: mi.monitorInfo.rcMonitor,
            work_rect: mi.monitorInfo.rcWork,
            dpi: dpi_x.max(96),
            scale: (dpi_x.max(96) as f32) / 96.0,
            refresh_hz,
            is_primary,
        });
    }
    BOOL(1)
}
