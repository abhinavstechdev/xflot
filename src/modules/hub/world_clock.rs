use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetSystemTime;
use windows::Win32::System::Time::{
    EnumDynamicTimeZoneInformation, SystemTimeToTzSpecificLocalTimeEx,
    DYNAMIC_TIME_ZONE_INFORMATION,
};

#[derive(Debug, Clone)]
pub struct TimeZoneEntry {
    pub key_name: String,
    pub display_name: String,
    pub city_label: String,
    pub info: DYNAMIC_TIME_ZONE_INFORMATION,
}

#[derive(Debug, Clone)]
pub struct ClockSnapshot {
    pub key_name: String,
    pub label: String,
    pub time_str: String,
    pub date_str: String,
    pub is_day: bool,
    pub is_local: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedClocks {
    keys: Vec<String>,
}

pub struct WorldClockManager {
    pub active_keys: Vec<String>,
    pub search_query: String,
    all_zones: Vec<TimeZoneEntry>,
    loaded: bool,
}

impl Default for WorldClockManager {
    fn default() -> Self {
        Self {
            active_keys: vec![
                "Eastern Standard Time".into(),
                "GMT Standard Time".into(),
                "Tokyo Standard Time".into(),
                "India Standard Time".into(),
            ],
            search_query: String::new(),
            all_zones: Vec::new(),
            loaded: false,
        }
    }
}

impl WorldClockManager {
    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.all_zones = enumerate_windows_timezones();
        let path = clocks_store_path();
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(p) = toml::from_str::<PersistedClocks>(&raw) {
                if !p.keys.is_empty() {
                    self.active_keys = p.keys;
                }
            }
        }
    }

    pub fn save(&self) {
        let path = clocks_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedClocks { keys: self.active_keys.clone() };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn toggle_zone(&mut self, key: &str) {
        self.ensure_loaded();
        if let Some(pos) = self.active_keys.iter().position(|k| k == key) {
            self.active_keys.remove(pos);
        } else if self.active_keys.len() < 8 {
            self.active_keys.push(key.to_string());
        }
        self.save();
    }

    pub fn snapshots(&mut self, clock_24h: bool) -> Vec<ClockSnapshot> {
        self.ensure_loaded();
        self.snapshots_readonly(clock_24h)
    }

    pub fn snapshots_readonly(&self, clock_24h: bool) -> Vec<ClockSnapshot> {
        let mut out = Vec::new();
        unsafe {
            let local = windows::Win32::System::SystemInformation::GetLocalTime();
            out.push(ClockSnapshot {
                key_name: "__local".into(),
                label: "Local Time".into(),
                time_str: format_sys_time(&local, clock_24h),
                date_str: format!("{:02}/{:02}", local.wDay, local.wMonth),
                is_day: (6..19).contains(&local.wHour),
                is_local: true,
            });
            let utc = GetSystemTime();
            for key in &self.active_keys {
                if let Some(tz) = self.all_zones.iter().find(|z| z.key_name == *key) {
                    let mut st = SYSTEMTIME::default();
                    if SystemTimeToTzSpecificLocalTimeEx(Some(&tz.info), &utc, &mut st).is_ok() {
                        out.push(ClockSnapshot {
                            key_name: tz.key_name.clone(),
                            label: tz.city_label.clone(),
                            time_str: format_sys_time(&st, clock_24h),
                            date_str: format!("{:02}/{:02}", st.wDay, st.wMonth),
                            is_day: (6..19).contains(&st.wHour),
                            is_local: false,
                        });
                    }
                }
            }
        }
        out
    }

    pub fn search_zones(&mut self) -> Vec<(String, String)> {
        self.ensure_loaded();
        self.search_zones_readonly()
    }

    pub fn search_zones_readonly(&self) -> Vec<(String, String)> {
        let q = self.search_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.all_zones
            .iter()
            .filter(|z| {
                z.city_label.to_ascii_lowercase().contains(&q)
                    || z.key_name.to_ascii_lowercase().contains(&q)
                    || z.display_name.to_ascii_lowercase().contains(&q)
            })
            .take(5)
            .map(|z| (z.key_name.clone(), z.city_label.clone()))
            .collect()
    }
}

fn format_sys_time(st: &SYSTEMTIME, h24: bool) -> String {
    if h24 {
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    } else {
        let pm = st.wHour >= 12;
        let h = match st.wHour % 12 {
            0 => 12,
            x => x,
        };
        format!("{}:{:02} {}", h, st.wMinute, if pm { "PM" } else { "AM" })
    }
}

fn enumerate_windows_timezones() -> Vec<TimeZoneEntry> {
    let mut out = Vec::new();
    unsafe {
        let mut idx = 0u32;
        loop {
            let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
            let res = EnumDynamicTimeZoneInformation(idx, &mut info);
            if res != 0 {
                break;
            }
            idx += 1;
            let key_end = info
                .TimeZoneKeyName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.TimeZoneKeyName.len());
            let key_name = String::from_utf16_lossy(&info.TimeZoneKeyName[..key_end]);
            let std_end = info
                .StandardName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.StandardName.len());
            let display_name = String::from_utf16_lossy(&info.StandardName[..std_end]);
            let city_label = friendly_city_for_tz(&key_name, &display_name);
            out.push(TimeZoneEntry {
                key_name,
                display_name,
                city_label,
                info,
            });
            if idx > 220 {
                break;
            }
        }
    }
    out
}

fn friendly_city_for_tz(key: &str, std_name: &str) -> String {
    match key {
        "Eastern Standard Time" => "New York".into(),
        "Pacific Standard Time" => "Los Angeles".into(),
        "Central Standard Time" => "Chicago".into(),
        "GMT Standard Time" => "London".into(),
        "W. Europe Standard Time" => "Berlin / Paris".into(),
        "India Standard Time" => "New Delhi".into(),
        "Tokyo Standard Time" => "Tokyo".into(),
        "China Standard Time" => "Shanghai".into(),
        "Singapore Standard Time" => "Singapore".into(),
        "Arabian Standard Time" => "Dubai".into(),
        "AUS Eastern Standard Time" => "Sydney".into(),
        "UTC" => "UTC".into(),
        _ => std_name
            .replace(" Standard Time", "")
            .replace(" Time", ""),
    }
}

fn clocks_store_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("clocks.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_timezone_enumeration_produces_live_dst_clocks() {
        let mut wc = WorldClockManager::default();
        let snaps = wc.snapshots(true);
        assert!(!snaps.is_empty());
        assert!(snaps[0].is_local);
        assert!(snaps.len() >= 3);
    }
}
