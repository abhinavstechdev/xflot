use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::w;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipKind {
    Text,
    Link,
    Command,
    Color,
    Path,
    Image,
}

impl ClipKind {
    pub fn badge(&self) -> &'static str {
        match self {
            Self::Text => "TXT",
            Self::Link => "URL",
            Self::Command => "CMD",
            Self::Color => "CLR",
            Self::Path => "PATH",
            Self::Image => "IMG",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardEntry {
    pub id: u64,
    pub kind: ClipKind,
    pub content: String,
    pub preview: String,
    pub pinned: bool,
    pub created_epoch: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedClipboard {
    items: Vec<ClipboardEntry>,
}

pub struct ClipboardManager {
    pub entries: VecDeque<ClipboardEntry>,
    pub search_query: String,
    pub selected_idx: usize,
    next_id: u64,
    loaded: bool,
}

impl Default for ClipboardManager {
    fn default() -> Self {
        Self {
            entries: VecDeque::with_capacity(32),
            search_query: String::new(),
            selected_idx: 0,
            next_id: 1,
            loaded: false,
        }
    }
}

impl ClipboardManager {
    pub fn ensure_loaded(&mut self, persist: bool) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if !persist {
            return;
        }
        let path = clipboard_store_path();
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(p) = toml::from_str::<PersistedClipboard>(&raw) {
                for it in p.items {
                    self.next_id = self.next_id.max(it.id + 1);
                    self.entries.push_back(it);
                }
            }
        }
    }

    pub fn save_if_enabled(&self, persist: bool) {
        let path = clipboard_store_path();
        if !persist {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedClipboard {
            items: self.entries.iter().cloned().collect(),
        };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn push_text(
        &mut self,
        text: String,
        limit: usize,
        expiry_hours: u32,
        persist: bool,
    ) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.ensure_loaded(persist);
        self.prune_expired(expiry_hours);

        // Deduplicate & preserve pin if same entry already exists
        let mut was_pinned = false;
        if let Some(pos) = self.entries.iter().position(|e| e.content == text) {
            was_pinned = self.entries[pos].pinned;
            self.entries.remove(pos);
        }

        let kind = classify_clip_text(trimmed);
        let preview = trimmed
            .lines()
            .next()
            .unwrap_or(trimmed)
            .chars()
            .take(64)
            .collect::<String>();
        let id = self.next_id;
        self.next_id += 1;
        let entry = ClipboardEntry {
            id,
            kind,
            content: text,
            preview,
            pinned: was_pinned,
            created_epoch: now_epoch(),
        };
        self.entries.push_front(entry);
        self.enforce_limit(limit.clamp(8, 100));
        self.sort_pinned_first();
        self.save_if_enabled(persist);
        true
    }

    pub fn push_image_notice(&mut self, summary: String, limit: usize, persist: bool) {
        self.ensure_loaded(persist);
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push_front(ClipboardEntry {
            id,
            kind: ClipKind::Image,
            content: summary.clone(),
            preview: summary,
            pinned: false,
            created_epoch: now_epoch(),
        });
        self.enforce_limit(limit.clamp(8, 100));
        self.sort_pinned_first();
        self.save_if_enabled(persist);
    }

    pub fn prune_expired(&mut self, expiry_hours: u32) {
        if expiry_hours == 0 {
            return;
        }
        let max_age = expiry_hours as u64 * 3600;
        let now = now_epoch();
        self.entries
            .retain(|e| e.pinned || now.saturating_sub(e.created_epoch) <= max_age);
    }

    fn enforce_limit(&mut self, limit: usize) {
        while self.entries.len() > limit {
            if let Some(idx) = self.entries.iter().rposition(|e| !e.pinned) {
                self.entries.remove(idx);
            } else {
                break;
            }
        }
    }

    fn sort_pinned_first(&mut self) {
        let mut items: Vec<_> = self.entries.drain(..).collect();
        items.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.created_epoch.cmp(&a.created_epoch)));
        self.entries.extend(items);
    }

    pub fn toggle_pin(&mut self, id: u64, persist: bool) {
        if let Some(e) = self.entries.iter_mut().find(|x| x.id == id) {
            e.pinned = !e.pinned;
        }
        self.sort_pinned_first();
        self.save_if_enabled(persist);
    }

    pub fn remove_entry(&mut self, id: u64, persist: bool) {
        self.entries.retain(|x| x.id != id);
        self.save_if_enabled(persist);
    }

    pub fn clear_unpinned(&mut self, persist: bool) {
        self.entries.retain(|x| x.pinned);
        self.save_if_enabled(persist);
    }

    pub fn filtered(&self) -> Vec<&ClipboardEntry> {
        let q = self.search_query.trim().to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                q.is_empty()
                    || e.content.to_ascii_lowercase().contains(&q)
                    || e.kind.badge().to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

pub fn classify_clip_text(s: &str) -> ClipKind {
    let low = s.trim().to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("www.") {
        return ClipKind::Link;
    }
    if parse_color_hex(s).is_some()
        || low.starts_with("rgb(")
        || low.starts_with("rgba(")
        || low.starts_with("hsl(")
    {
        return ClipKind::Color;
    }
    if (s.len() >= 3 && s.as_bytes()[1] == b':' && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/'))
        || s.starts_with("\\\\")
    {
        if Path::new(s.trim()).exists() || s.trim().contains('\\') {
            return ClipKind::Path;
        }
    }
    for prefix in [
        "cargo ", "git ", "npm ", "pnpm ", "yarn ", "python ", "pip ", "docker ", "kubectl ",
        "cd ", "ls ", "dir ", "curl ", "ssh ", "winget ",
    ] {
        if low.starts_with(prefix) {
            return ClipKind::Command;
        }
    }
    ClipKind::Text
}

pub fn parse_color_hex(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.trim().strip_prefix('#')?;
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some((r, g, b))
    } else if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        Some((r, g, b))
    } else {
        None
    }
}

pub fn write_text_to_clipboard(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem): windows::core::Result<HGLOBAL> = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT.0 as u32, windows::Win32::Foundation::HANDLE(hmem.0)).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

pub fn read_text_from_clipboard() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let mut out = None;
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                let hglob = HGLOBAL(h.0);
                let ptr = GlobalLock(hglob) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while len < 16384 && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)));
                    let _ = GlobalUnlock(hglob);
                }
            }
        }
        let _ = CloseClipboard();
        out
    }
}

pub fn is_foreground_app_sensitive(sensitive_apps: &[String]) -> bool {
    if sensitive_apps.is_empty() {
        return false;
    }
    unsafe {
        let hwnd = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(proc_h) = windows::Win32::System::Threading::OpenProcess(
            windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) else {
            return false;
        };
        let mut buf = [0u16; 260];
        let mut sz = buf.len() as u32;
        let ok = windows::Win32::System::Threading::QueryFullProcessImageNameW(
            proc_h,
            windows::Win32::System::Threading::PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut sz,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(proc_h);
        if !ok || sz == 0 {
            return false;
        }
        let exe = String::from_utf16_lossy(&buf[..sz as usize]).to_ascii_lowercase();
        sensitive_apps.iter().any(|p| {
            let pat = p.trim().to_ascii_lowercase();
            !pat.is_empty() && exe.contains(&pat)
        })
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn clipboard_store_path() -> std::path::PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    appdata.join("xflot").join("clipboard.toml")
}

#[allow(dead_code)]
fn _keep_w() {
    let _ = w!("");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_classification_pin_dedup_and_limit() {
        assert_eq!(classify_clip_text("https://rust-lang.org"), ClipKind::Link);
        assert_eq!(classify_clip_text("#38BDF8"), ClipKind::Color);
        assert_eq!(classify_clip_text("cargo test --release"), ClipKind::Command);
        assert_eq!(classify_clip_text("C:\\Windows\\System32"), ClipKind::Path);

        let mut mgr = ClipboardManager::default();
        mgr.loaded = true;
        mgr.push_text("first".into(), 10, 0, false);
        mgr.push_text("#ff00aa".into(), 10, 0, false);
        let pin_id = mgr.entries[0].id;
        mgr.toggle_pin(pin_id, false);
        for i in 0..12 {
            mgr.push_text(format!("item {}", i), 8, 0, false);
        }
        assert_eq!(mgr.entries.len(), 8);
        assert!(mgr.entries.iter().any(|e| e.content == "#ff00aa" && e.pinned));
    }
}
