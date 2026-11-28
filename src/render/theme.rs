use crate::core::config::{BackgroundStyle, Config};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone)]
pub struct ThemeTokens {
    pub surface_top: D2D1_COLOR_F,
    pub surface_bottom: D2D1_COLOR_F,
    pub rim_top: D2D1_COLOR_F,
    pub rim_bottom: D2D1_COLOR_F,
    pub inner_glow: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_soft: D2D1_COLOR_F,
    pub emerald: D2D1_COLOR_F,
    pub amber: D2D1_COLOR_F,
    pub crimson: D2D1_COLOR_F,
    pub pill_ctrl_bg: D2D1_COLOR_F,
    pub pill_ctrl_hover: D2D1_COLOR_F,
}

impl ThemeTokens {
    pub fn from_config(cfg: &Config, context_accent: Option<[u8; 3]>) -> Self {
        let a = cfg.opacity.clamp(0.15, 1.0);
        let glass_fill_a = ((1.0 - cfg.island_glass.transparency * 0.85) * a).clamp(0.10, 0.94);
        let [ar, ag, ab] = context_accent.unwrap_or(cfg.accent_color);
        let accent = rgba(ar, ag, ab, 1.0);
        let accent_soft = rgba(ar, ag, ab, 0.18);

        match cfg.background_style {
            BackgroundStyle::PureBlack => Self {
                surface_top: rgba(7, 7, 9, a),
                surface_bottom: rgba(4, 4, 6, a),
                rim_top: rgba(255, 255, 255, 0.12),
                rim_bottom: rgba(255, 255, 255, 0.04),
                inner_glow: rgba(255, 255, 255, 0.02),
                text_primary: rgba(246, 247, 250, 0.98),
                text_secondary: rgba(164, 170, 184, 0.88),
                accent,
                accent_soft,
                emerald: rgba(52, 211, 153, 1.0),
                amber: rgba(251, 191, 36, 1.0),
                crimson: rgba(248, 113, 113, 1.0),
                pill_ctrl_bg: rgba(255, 255, 255, 0.06),
                pill_ctrl_hover: rgba(255, 255, 255, 0.13),
            },
            BackgroundStyle::LiquidGlass => Self {
                surface_top: rgba(22, 26, 36, glass_fill_a),
                surface_bottom: rgba(12, 15, 22, (glass_fill_a * 1.05).min(0.95)),
                rim_top: rgba(255, 255, 255, 0.16),
                rim_bottom: rgba(255, 255, 255, 0.05),
                inner_glow: rgba(255, 255, 255, 0.03),
                text_primary: rgba(248, 250, 255, 0.99),
                text_secondary: rgba(214, 222, 238, 0.94),
                accent,
                accent_soft,
                emerald: rgba(52, 211, 153, 1.0),
                amber: rgba(251, 191, 36, 1.0),
                crimson: rgba(248, 113, 113, 1.0),
                pill_ctrl_bg: rgba(255, 255, 255, 0.055),
                pill_ctrl_hover: rgba(255, 255, 255, 0.13),
            },
            BackgroundStyle::SpatialGlass => Self {
                surface_top: rgba(24, 30, 42, glass_fill_a),
                surface_bottom: rgba(13, 16, 24, (glass_fill_a * 1.05).min(0.95)),
                rim_top: rgba(255, 255, 255, 0.20),
                rim_bottom: rgba(ar, ag, ab, 0.14),
                inner_glow: rgba(ar, ag, ab, 0.05),
                text_primary: rgba(250, 251, 255, 1.0),
                text_secondary: rgba(218, 226, 242, 0.95),
                accent,
                accent_soft,
                emerald: rgba(52, 211, 153, 1.0),
                amber: rgba(251, 191, 36, 1.0),
                crimson: rgba(248, 113, 113, 1.0),
                pill_ctrl_bg: rgba(255, 255, 255, 0.06),
                pill_ctrl_hover: rgba(255, 255, 255, 0.14),
            },
        }
    }
}

#[inline]
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (r as f32) / 255.0,
        g: (g as f32) / 255.0,
        b: (b as f32) / 255.0,
        a: a.clamp(0.0, 1.0),
    }
}
