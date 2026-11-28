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
        let a = cfg.opacity.clamp(0.45, 1.0);
        let [ar, ag, ab] = context_accent.unwrap_or(cfg.accent_color);
        let accent = rgba(ar, ag, ab, 1.0);
        let accent_soft = rgba(ar, ag, ab, 0.22);

        match cfg.background_style {
            BackgroundStyle::PureBlack => Self {
                surface_top: rgba(8, 8, 10, a),
                surface_bottom: rgba(5, 5, 7, a),
                rim_top: rgba(255, 255, 255, 0.14),
                rim_bottom: rgba(255, 255, 255, 0.05),
                inner_glow: rgba(255, 255, 255, 0.03),
                text_primary: rgba(246, 247, 250, 0.98),
                text_secondary: rgba(164, 170, 184, 0.88),
                accent,
                accent_soft,
                emerald: rgba(52, 211, 153, 1.0),
                amber: rgba(251, 191, 36, 1.0),
                crimson: rgba(248, 113, 113, 1.0),
                pill_ctrl_bg: rgba(255, 255, 255, 0.08),
                pill_ctrl_hover: rgba(255, 255, 255, 0.16),
            },
            BackgroundStyle::LiquidGlass => Self {
                surface_top: rgba(16, 18, 24, a * 0.95),
                surface_bottom: rgba(9, 10, 14, a),
                rim_top: rgba(255, 255, 255, 0.24),
                rim_bottom: rgba(255, 255, 255, 0.07),
                inner_glow: rgba(255, 255, 255, 0.06),
                text_primary: rgba(248, 250, 255, 0.98),
                text_secondary: rgba(176, 184, 200, 0.88),
                accent,
                accent_soft,
                emerald: rgba(52, 211, 153, 1.0),
                amber: rgba(251, 191, 36, 1.0),
                crimson: rgba(248, 113, 113, 1.0),
                pill_ctrl_bg: rgba(255, 255, 255, 0.09),
                pill_ctrl_hover: rgba(255, 255, 255, 0.18),
            },
            BackgroundStyle::SpatialGlass => Self {
                surface_top: rgba(22, 26, 36, a * 0.90),
                surface_bottom: rgba(11, 13, 19, a * 0.96),
                rim_top: rgba(255, 255, 255, 0.30),
                rim_bottom: rgba(ar, ag, ab, 0.22),
                inner_glow: rgba(ar, ag, ab, 0.09),
                text_primary: rgba(250, 251, 255, 1.0),
                text_secondary: rgba(182, 192, 212, 0.90),
                accent,
                accent_soft,
                emerald: rgba(52, 211, 153, 1.0),
                amber: rgba(251, 191, 36, 1.0),
                crimson: rgba(248, 113, 113, 1.0),
                pill_ctrl_bg: rgba(255, 255, 255, 0.10),
                pill_ctrl_hover: rgba(255, 255, 255, 0.20),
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
