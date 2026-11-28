use crate::core::events::{SmartActivityEvent, SysNotifyKind};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub id: u64,
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub time_hhmm: String,
    pub title: String,
    #[serde(default)]
    pub reminded: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedCalendar {
    events: Vec<CalendarEvent>,
}

pub struct CalendarManager {
    pub view_year: i32,
    pub view_month: u32,
    pub selected_day: u32,
    pub today: (i32, u32, u32),
    pub events: Vec<CalendarEvent>,
    pub draft_title: String,
    pub draft_time: String,
    next_id: u64,
    loaded: bool,
}

impl Default for CalendarManager {
    fn default() -> Self {
        let (y, m, d) = current_local_ymd();
        Self {
            view_year: y,
            view_month: m,
            selected_day: d,
            today: (y, m, d),
            events: Vec::new(),
            draft_title: String::new(),
            draft_time: "10:00".to_string(),
            next_id: 1,
            loaded: false,
        }
    }
}

impl CalendarManager {
    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let path = cal_store_path();
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(p) = toml::from_str::<PersistedCalendar>(&raw) {
                self.events = p.events;
                self.next_id = self.events.iter().map(|e| e.id + 1).max().unwrap_or(1);
            }
        }
    }

    pub fn save(&self) {
        let path = cal_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedCalendar { events: self.events.clone() };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn step_month(&mut self, delta: i32) {
        let total = self.view_year * 12 + (self.view_month as i32 - 1) + delta;
        self.view_year = total.div_euclid(12);
        self.view_month = total.rem_euclid(12) as u32 + 1;
        let max_d = days_in_month(self.view_year, self.view_month);
        self.selected_day = self.selected_day.min(max_d);
    }

    pub fn add_event(&mut self, y: i32, m: u32, d: u32, time_hhmm: &str, title: &str) -> Option<u64> {
        self.ensure_loaded();
        let t = title.trim();
        if t.is_empty() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.events.push(CalendarEvent {
            id,
            year: y,
            month: m,
            day: d,
            time_hhmm: time_hhmm.trim().to_string(),
            title: t.to_string(),
            reminded: false,
        });
        self.events.sort_by(|a, b| {
            (a.year, a.month, a.day, &a.time_hhmm).cmp(&(b.year, b.month, b.day, &b.time_hhmm))
        });
        self.save();
        Some(id)
    }

    pub fn import_ics_str(&mut self, raw: &str) -> usize {
        self.ensure_loaded();
        let mut added = 0usize;
        let mut in_ev = false;
        let mut sum = String::new();
        let mut dt = String::new();
        for line in raw.lines() {
            let l = line.trim();
            if l == "BEGIN:VEVENT" {
                in_ev = true;
                sum.clear();
                dt.clear();
            } else if l == "END:VEVENT" && in_ev {
                in_ev = false;
                if let Some((y, m, d, hhmm)) = parse_ics_dt(&dt) {
                    if self.add_event(y, m, d, &hhmm, &sum).is_some() {
                        added += 1;
                    }
                }
            } else if in_ev {
                if let Some(rest) = l.strip_prefix("SUMMARY:") {
                    sum = rest.to_string();
                } else if l.starts_with("DTSTART") {
                    if let Some((_, val)) = l.split_once(':') {
                        dt = val.to_string();
                    }
                }
            }
        }
        added
    }

    pub fn has_event_on(&self, y: i32, m: u32, d: u32) -> bool {
        self.events.iter().any(|e| e.year == y && e.month == m && e.day == d)
    }

    pub fn events_for_selected(&self) -> Vec<&CalendarEvent> {
        self.events
            .iter()
            .filter(|e| {
                e.year == self.view_year && e.month == self.view_month && e.day == self.selected_day
            })
            .collect()
    }

    pub fn poll_event_reminders(&mut self, y: i32, m: u32, d: u32, hhmm: &str) -> Vec<SmartActivityEvent> {
        if !self.loaded {
            self.ensure_loaded();
        }
        let mut out = Vec::new();
        let mut changed = false;
        for ev in &mut self.events {
            if !ev.reminded && ev.year == y && ev.month == m && ev.day == d && ev.time_hhmm == hhmm {
                ev.reminded = true;
                changed = true;
                let mut act = SmartActivityEvent::simple(
                    SysNotifyKind::AppToast,
                    format!("cal_ev:{}", ev.id),
                    "Calendar Event",
                    format!("{} · {}", ev.time_hhmm, ev.title),
                );
                act.app_name = Some("Calendar".into());
                act.arrival_time = Some(ev.time_hhmm.clone());
                act.is_sensitive = false;
                out.push(act);
            }
        }
        if changed {
            self.save();
        }
        out
    }
}

pub fn month_name(m: u32) -> &'static str {
    match m {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

pub fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap_year(y) { 29 } else { 28 },
        _ => 30,
    }
}

/// Returns weekday 0 = Sunday .. 6 = Saturday (Sakamoto algorithm)
pub fn weekday_of(y: i32, m: u32, d: u32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut yy = y;
    if m < 3 {
        yy -= 1;
    }
    ((yy + yy / 4 - yy / 100 + yy / 400 + T[(m.clamp(1, 12) - 1) as usize] + d as i32).rem_euclid(7)) as u32
}

pub fn current_local_ymd() -> (i32, u32, u32) {
    unsafe {
        let st = windows::Win32::System::SystemInformation::GetLocalTime();
        (st.wYear as i32, st.wMonth as u32, st.wDay as u32)
    }
}

fn parse_ics_dt(s: &str) -> Option<(i32, u32, u32, String)> {
    let clean: String = s.chars().filter(|c| c.is_ascii_digit() || *c == 'T').collect();
    if clean.len() < 8 {
        return None;
    }
    let y: i32 = clean[0..4].parse().ok()?;
    let m: u32 = clean[4..6].parse().ok()?;
    let d: u32 = clean[6..8].parse().ok()?;
    let hhmm = if let Some((_, tm)) = clean.split_once('T') {
        if tm.len() >= 4 {
            format!("{}:{}", &tm[0..2], &tm[2..4])
        } else {
            "09:00".to_string()
        }
    } else {
        "09:00".to_string()
    };
    Some((y, m, d, hhmm))
}

fn cal_store_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("calendar.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_math_and_ics_import() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(weekday_of(2026, 11, 28), 6); // Saturday

        let mut cal = CalendarManager::default();
        cal.loaded = true;
        let n = cal.import_ics_str(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART:20261128T153000\nSUMMARY:Design Sync\nEND:VEVENT\nEND:VCALENDAR\n",
        );
        assert_eq!(n, 1);
        assert!(cal.has_event_on(2026, 11, 28));
        assert_eq!(cal.poll_event_reminders(2026, 11, 28, "15:30").len(), 1);
    }
}
