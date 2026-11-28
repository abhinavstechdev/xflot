use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING, Interface, PCWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, ShellExecuteW,
    SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutEntry {
    pub id: u64,
    pub name: String,
    pub target: String,
    pub is_custom: bool,
    pub favorite: bool,
    #[serde(skip)]
    pub icon_hash: u64,
    #[serde(skip)]
    pub icon_bgra: Option<Vec<u8>>,
    #[serde(skip)]
    pub icon_size: (u32, u32),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedLauncher {
    custom_shortcuts: Vec<ShortcutEntry>,
    favorites: Vec<String>,
}

pub struct AppLauncherManager {
    pub apps: Vec<ShortcutEntry>,
    pub search_query: String,
    pub status_msg: Option<String>,
    favorites: HashSet<String>,
    loaded: bool,
    icons_cached: usize,
    next_id: u64,
}

impl Default for AppLauncherManager {
    fn default() -> Self {
        Self {
            apps: Vec::new(),
            search_query: String::new(),
            status_msg: None,
            favorites: HashSet::new(),
            loaded: false,
            icons_cached: 0,
            next_id: 1,
        }
    }
}

impl AppLauncherManager {
    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let path = launcher_store_path();
        let mut custom = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(p) = toml::from_str::<PersistedLauncher>(&raw) {
                for f in p.favorites {
                    self.favorites.insert(f.to_ascii_lowercase());
                }
                custom = p.custom_shortcuts;
            }
        }
        for mut c in custom {
            self.next_id = self.next_id.max(c.id + 1);
            c.is_custom = true;
            c.favorite = self.favorites.contains(&c.target.to_ascii_lowercase()) || c.favorite;
            c.icon_hash = hash_str(&c.target);
            self.apps.push(c);
        }

        // Scan Start Menu shortcuts (bounded to avoid bloat)
        let mut seen = HashSet::new();
        for existing in &self.apps {
            seen.insert(existing.name.to_ascii_lowercase());
        }
        for root in start_menu_roots() {
            collect_lnk_shortcuts(&root, 0, &mut seen, &mut self.apps, &mut self.next_id, &self.favorites);
            if self.apps.len() >= 140 {
                break;
            }
        }
        self.sort_apps();
    }

    pub fn release_heavy_resources(&mut self) {
        for app in &mut self.apps {
            app.icon_bgra = None;
            app.icon_size = (0, 0);
        }
        self.icons_cached = 0;
    }

    pub fn ensure_visible_icons(&mut self, max_extract: usize) {
        self.ensure_loaded();
        let q = self.search_query.trim().to_ascii_lowercase();
        let mut count = 0usize;
        for app in &mut self.apps {
            if !(q.is_empty() || app.name.to_ascii_lowercase().contains(&q)) {
                continue;
            }
            if count >= max_extract {
                break;
            }
            count += 1;
            if app.icon_bgra.is_none() && self.icons_cached < 16 {
                if let Some((bgra, sz)) = extract_shell_icon_24(&app.target) {
                    app.icon_bgra = Some(bgra);
                    app.icon_size = sz;
                    self.icons_cached += 1;
                }
            }
        }
    }

    pub fn save(&self) {
        let path = launcher_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let custom_shortcuts: Vec<ShortcutEntry> = self
            .apps
            .iter()
            .filter(|a| a.is_custom)
            .cloned()
            .collect();
        let favorites: Vec<String> = self.favorites.iter().cloned().collect();
        let payload = PersistedLauncher {
            custom_shortcuts,
            favorites,
        };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn add_dropped_shortcuts(&mut self, paths: &[String]) -> usize {
        self.ensure_loaded();
        let mut added = 0usize;
        for raw in paths {
            let p = raw.trim();
            if p.is_empty() || self.apps.iter().any(|a| a.target.eq_ignore_ascii_case(p)) {
                continue;
            }
            let name = Path::new(p)
                .file_stem()
                .or_else(|| Path::new(p).file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("Shortcut")
                .to_string();
            let id = self.next_id;
            self.next_id += 1;
            self.favorites.insert(p.to_ascii_lowercase());
            self.apps.insert(
                0,
                ShortcutEntry {
                    id,
                    name,
                    target: p.to_string(),
                    is_custom: true,
                    favorite: true,
                    icon_hash: hash_str(p),
                    icon_bgra: None,
                    icon_size: (0, 0),
                },
            );
            added += 1;
        }
        if added > 0 {
            self.sort_apps();
            self.save();
            self.status_msg = Some(format!("Added {} shortcut(s)", added));
        }
        added
    }

    pub fn toggle_favorite(&mut self, id: u64) {
        if let Some(app) = self.apps.iter_mut().find(|a| a.id == id) {
            app.favorite = !app.favorite;
            let key = app.target.to_ascii_lowercase();
            if app.favorite {
                self.favorites.insert(key);
            } else {
                self.favorites.remove(&key);
            }
        }
        self.sort_apps();
        self.save();
    }

    pub fn launch(&mut self, target: &str) -> bool {
        let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let inst = ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
            let ok = (inst.0 as usize) > 32;
            self.status_msg = Some(if ok { "Launched".into() } else { "Launch failed".into() });
            ok
        }
    }

    pub fn filtered(&self) -> Vec<&ShortcutEntry> {
        let q = self.search_query.trim().to_ascii_lowercase();
        self.apps
            .iter()
            .filter(|a| {
                q.is_empty()
                    || a.name.to_ascii_lowercase().contains(&q)
                    || a.target.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    fn sort_apps(&mut self) {
        self.apps.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.is_custom.cmp(&a.is_custom))
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
    }
}

fn start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    roots
}

fn collect_lnk_shortcuts(
    dir: &Path,
    depth: u32,
    seen: &mut HashSet<String>,
    out: &mut Vec<ShortcutEntry>,
    next_id: &mut u64,
    favs: &HashSet<String>,
) {
    if depth > 2 || out.len() >= 140 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        if out.len() >= 140 {
            break;
        }
        let p = ent.path();
        if p.is_dir() {
            collect_lnk_shortcuts(&p, depth + 1, seen, out, next_id, favs);
            continue;
        }
        if p.extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false)
        {
            let name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let low = name.to_ascii_lowercase();
            if name.is_empty()
                || low.contains("uninstall")
                || low.contains("readme")
                || low.contains("help")
                || !seen.insert(low)
            {
                continue;
            }
            let target = p.to_string_lossy().to_string();
            let id = *next_id;
            *next_id += 1;
            let fav = favs.contains(&target.to_ascii_lowercase());
            out.push(ShortcutEntry {
                id,
                name,
                target: target.clone(),
                is_custom: false,
                favorite: fav,
                icon_hash: hash_str(&target),
                icon_bgra: None,
                icon_size: (0, 0),
            });
        }
    }
}

fn extract_shell_icon_24(path: &str) -> Option<(Vec<u8>, (u32, u32))> {
    if path.starts_with("http://") || path.starts_with("https://") {
        return None;
    }
    unsafe {
        let hpath = HSTRING::from(path);
        let item: IShellItem = SHCreateItemFromParsingName(&hpath, None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let hbmp = factory
            .GetImage(
                SIZE { cx: 24, cy: 24 },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let res = hbitmap_to_pbgra(hbmp);
        let _ = DeleteObject(hbmp);
        res
    }
}

unsafe fn hbitmap_to_pbgra(hbmp: HBITMAP) -> Option<(Vec<u8>, (u32, u32))> {
    let mut bmp = BITMAP::default();
    if GetObjectW(hbmp, std::mem::size_of::<BITMAP>() as i32, Some(&mut bmp as *mut _ as *mut _)) == 0 {
        return None;
    }
    let w = bmp.bmWidth.max(1) as u32;
    let h = bmp.bmHeight.unsigned_abs().max(1);
    if w > 64 || h > 64 {
        return None;
    }
    let hdc = CreateCompatibleDC(None);
    if hdc.is_invalid() {
        return None;
    }
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(h as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let old = windows::Win32::Graphics::Gdi::SelectObject(hdc, HGDIOBJ(hbmp.0));
    let copied = GetDIBits(hdc, hbmp, 0, h, Some(buf.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
    let _ = windows::Win32::Graphics::Gdi::SelectObject(hdc, old);
    let _ = DeleteDC(hdc);
    if copied == 0 {
        return None;
    }
    // Premultiply alpha
    for px in buf.chunks_exact_mut(4) {
        let a = px[3] as f32 / 255.0;
        px[0] = (px[0] as f32 * a).round() as u8;
        px[1] = (px[1] as f32 * a).round() as u8;
        px[2] = (px[2] as f32 * a).round() as u8;
    }
    Some((buf, (w, h)))
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish().max(1)
}

fn launcher_store_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("launcher.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_enumerates_and_filters_apps() {
        let mut l = AppLauncherManager::default();
        l.ensure_loaded();
        // Start menu on Windows always contains at least several entries or custom shortcuts work
        l.add_dropped_shortcuts(&["https://example.com".into()]);
        l.search_query = "example".into();
        assert!(!l.filtered().is_empty());
        assert_eq!(
            l.filtered().iter().filter(|a| a.target == "https://example.com").count(),
            1
        );
        l.release_heavy_resources();
        assert_eq!(l.icons_cached, 0);
    }
}
