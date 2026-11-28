use crate::modules::hub::clipboard::write_text_to_clipboard;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PickedColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub pinned: bool,
}

impl PickedColor {
    pub fn hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn rgb_str(&self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    pub fn hsl_str(&self) -> String {
        let (h, s, l) = rgb_to_hsl(self.r, self.g, self.b);
        format!("hsl({}, {}%, {}%)", h, s, l)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedColors {
    colors: Vec<PickedColor>,
}

pub struct ColorPickerState {
    pub picking: bool,
    pub preview_color: PickedColor,
    pub hex_input: String,
    pub rgb_input: String,
    pub loupe_rgb: Vec<[u8; 3]>, // 9x9 magnified grid around cursor
    pub history: Vec<PickedColor>,
    pub status_msg: Option<String>,
    loaded: bool,
}

impl Default for ColorPickerState {
    fn default() -> Self {
        let preview = PickedColor { r: 56, g: 189, b: 248, pinned: false };
        Self {
            picking: false,
            hex_input: preview.hex(),
            rgb_input: preview.rgb_str(),
            preview_color: preview,
            loupe_rgb: Vec::new(),
            history: vec![
                PickedColor { r: 56, g: 189, b: 248, pinned: true },
                PickedColor { r: 129, g: 140, b: 248, pinned: true },
                PickedColor { r: 52, g: 211, b: 153, pinned: false },
                PickedColor { r: 244, g: 114, b: 182, pinned: false },
            ],
            status_msg: None,
            loaded: false,
        }
    }
}

impl ColorPickerState {
    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let path = colors_store_path();
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(p) = toml::from_str::<PersistedColors>(&raw) {
                if !p.colors.is_empty() {
                    self.history = p.colors;
                    self.preview_color = self.history[0];
                    self.sync_inputs_from_color();
                }
            }
        }
    }

    pub fn save(&self) {
        let path = colors_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedColors { colors: self.history.clone() };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn sample_cursor_pixel(&mut self) {
        self.ensure_loaded();
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
            let hdc = GetDC(None);
            if hdc.is_invalid() {
                return;
            }
            let cref = GetPixel(hdc, pt.x, pt.y);
            let mut loupe = Vec::with_capacity(25);
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let c = GetPixel(hdc, pt.x + dx, pt.y + dy);
                    let raw = c.0;
                    loupe.push([
                        (raw & 0xFF) as u8,
                        ((raw >> 8) & 0xFF) as u8,
                        ((raw >> 16) & 0xFF) as u8,
                    ]);
                }
            }
            let _ = ReleaseDC(None, hdc);
            let raw = cref.0;
            if raw != 0xFFFF_FFFF {
                self.preview_color = PickedColor {
                    r: (raw & 0xFF) as u8,
                    g: ((raw >> 8) & 0xFF) as u8,
                    b: ((raw >> 16) & 0xFF) as u8,
                    pinned: false,
                };
                self.sync_inputs_from_color();
                self.loupe_rgb = loupe;
            }
        }
    }

    pub fn commit_current_pick(&mut self) {
        self.ensure_loaded();
        let c = self.preview_color;
        self.history.retain(|x| !(x.r == c.r && x.g == c.g && x.b == c.b && !x.pinned));
        self.history.insert(0, c);
        if self.history.len() > 14 {
            self.history.pop();
        }
        self.picking = false;
        self.loupe_rgb.clear();
        let _ = write_text_to_clipboard(&c.hex());
        self.status_msg = Some(format!("Copied {}", c.hex()));
        self.save();
    }

    pub fn copy_format(&mut self, fmt: u16) -> bool {
        let s = match fmt {
            0 => self.preview_color.hex(),
            1 => self.preview_color.rgb_str(),
            _ => self.preview_color.hsl_str(),
        };
        if write_text_to_clipboard(&s) {
            self.status_msg = Some(format!("Copied {}", s));
            true
        } else {
            false
        }
    }

    pub fn release_heavy_resources(&mut self) {
        self.picking = false;
        self.loupe_rgb.clear();
    }

    pub fn sync_inputs_from_color(&mut self) {
        self.hex_input = self.preview_color.hex();
        self.rgb_input = self.preview_color.rgb_str();
    }

    pub fn apply_hex_input(&mut self) -> bool {
        let s = self.hex_input.trim().trim_start_matches('#');
        let parsed = if s.len() == 6 && s.chars().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&s[0..2], 16).ok();
            let g = u8::from_str_radix(&s[2..4], 16).ok();
            let b = u8::from_str_radix(&s[4..6], 16).ok();
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => Some((r, g, b)),
                _ => None,
            }
        } else if s.len() == 3 && s.chars().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&s[0..1], 16).ok().map(|v| v * 17);
            let g = u8::from_str_radix(&s[1..2], 16).ok().map(|v| v * 17);
            let b = u8::from_str_radix(&s[2..3], 16).ok().map(|v| v * 17);
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => Some((r, g, b)),
                _ => None,
            }
        } else {
            None
        };
        if let Some((r, g, b)) = parsed {
            self.preview_color = PickedColor { r, g, b, pinned: self.preview_color.pinned };
            self.rgb_input = self.preview_color.rgb_str();
            self.status_msg = Some(format!("Applied {}", self.preview_color.hex()));
            true
        } else {
            false
        }
    }

    pub fn apply_rgb_input(&mut self) -> bool {
        let cleaned = self
            .rgb_input
            .trim()
            .trim_start_matches("rgb(")
            .trim_start_matches("RGB(")
            .trim_end_matches(')');
        let nums: Vec<u8> = cleaned
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<u16>().ok().filter(|&v| v <= 255).map(|v| v as u8))
            .collect();
        if nums.len() == 3 {
            self.preview_color = PickedColor {
                r: nums[0],
                g: nums[1],
                b: nums[2],
                pinned: self.preview_color.pinned,
            };
            self.hex_input = self.preview_color.hex();
            self.status_msg = Some(format!("Applied {}", self.preview_color.rgb_str()));
            true
        } else {
            false
        }
    }
}

pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d < 1e-5 {
        return (0, 0, (l * 100.0).round() as u8);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if (max - rf).abs() < 1e-5 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-5 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    (((h * 60.0).round() as i32).rem_euclid(360) as u16, (s * 100.0).round() as u8, (l * 100.0).round() as u8)
}

fn colors_store_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("colors.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_formats_hex_rgb_hsl() {
        let c = PickedColor { r: 56, g: 189, b: 248, pinned: false };
        assert_eq!(c.hex(), "#38BDF8");
        assert_eq!(c.rgb_str(), "rgb(56, 189, 248)");
        let (h, s, l) = rgb_to_hsl(56, 189, 248);
        assert!((196..=201).contains(&h) && s > 80 && (55..=65).contains(&l));
    }
}
