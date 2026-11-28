use crate::render::theme::{rgba, ThemeTokens};
use std::f32::consts::PI;
use std::time::Instant;
use windows::core::{Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1LinearGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_ROUNDED_RECT,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IndicatorRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
}

impl IndicatorRect {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PortalFrame {
    pub rect: IndicatorRect,
    pub opacity: f32,
    pub singularity_glow: f32,
}

/// GPU-friendly, zero-allocation Portal Transformation state machine for button-to-button selection.
/// Phase 1 (0..0.36): Compress into a tiny liquid point at `from` and vanish into portal.
/// Phase 2 (0.36..1.0): Relocate instantly to `to`, emerge from tiny point with elastic overshoot
/// and organic liquid deformation before settling.
pub struct PortalIndicator {
    current_key: usize,
    from_rect: Option<IndicatorRect>,
    to_rect: Option<IndicatorRect>,
    started_at: Option<Instant>,
    duration_secs: f32,
    start_scale: f32,
}

impl PortalIndicator {
    pub fn new(initial_key: usize) -> Self {
        Self {
            current_key: initial_key,
            from_rect: None,
            to_rect: None,
            started_at: None,
            duration_secs: 0.39, // 390 ms within 350–450 ms target
            start_scale: 1.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.started_at.is_some()
    }

    /// Triggers or retargets the portal transition smoothly even mid-flight.
    pub fn select(&mut self, new_key: usize, rect: IndicatorRect, reduced_motion: bool, speed_mul: f32) {
        if self.to_rect.is_none() {
            self.current_key = new_key;
            self.to_rect = Some(rect);
            self.from_rect = Some(rect);
            self.started_at = None;
            return;
        }
        if new_key == self.current_key {
            self.to_rect = Some(rect);
            return;
        }

        if reduced_motion {
            self.current_key = new_key;
            self.from_rect = Some(rect);
            self.to_rect = Some(rect);
            self.started_at = None;
            self.start_scale = 1.0;
            return;
        }

        let now = Instant::now();
        self.duration_secs = (0.39 / speed_mul.clamp(0.6, 1.8)).clamp(0.28, 0.45);

        if let Some(t0) = self.started_at {
            let p = (now.duration_since(t0).as_secs_f32() / self.duration_secs).clamp(0.0, 1.0);
            const SPLIT: f32 = 0.36;
            if p < SPLIT {
                // Still collapsing at `from_rect`: keep `from_rect` & progress, just retarget destination!
                self.current_key = new_key;
                self.to_rect = Some(rect);
                return;
            } else {
                // Mid-emergence at previous `to_rect`: collapse smoothly from current live scale!
                let u = ((p - SPLIT) / (1.0 - SPLIT)).clamp(0.0, 1.0);
                let live_s = emerge_scale(u);
                self.from_rect = self.to_rect;
                self.to_rect = Some(rect);
                self.current_key = new_key;
                self.start_scale = live_s.clamp(0.15, 1.08);
                self.started_at = Some(now);
                return;
            }
        }

        self.from_rect = self.to_rect;
        self.to_rect = Some(rect);
        self.current_key = new_key;
        self.start_scale = 1.0;
        self.started_at = Some(now);
    }

    /// Updates button rect if layout shifted while idle.
    pub fn sync_rect(&mut self, key: usize, rect: IndicatorRect) {
        if key == self.current_key {
            self.to_rect = Some(rect);
            if self.started_at.is_none() {
                self.from_rect = Some(rect);
            }
        }
    }

    /// Syncs layout rect for the active key, or triggers a Portal transition if key changed externally.
    pub fn sync_or_select(
        &mut self,
        key: usize,
        rect: IndicatorRect,
        reduced_motion: bool,
        speed_mul: f32,
    ) {
        if key == self.current_key {
            self.sync_rect(key, rect);
        } else {
            self.select(key, rect, reduced_motion, speed_mul);
        }
    }

    /// Evaluates current frame geometry and clears active state once settled.
    pub fn evaluate(&mut self) -> Option<PortalFrame> {
        let to = self.to_rect?;
        let Some(t0) = self.started_at else {
            return Some(PortalFrame {
                rect: to,
                opacity: 1.0,
                singularity_glow: 0.0,
            });
        };

        let elapsed = t0.elapsed().as_secs_f32();
        let p = (elapsed / self.duration_secs).clamp(0.0, 1.0);
        if p >= 1.0 {
            self.started_at = None;
            self.from_rect = Some(to);
            self.start_scale = 1.0;
            return Some(PortalFrame {
                rect: to,
                opacity: 1.0,
                singularity_glow: 0.0,
            });
        }

        const SPLIT: f32 = 0.38;
        if p < SPLIT {
            // Phase 1: Portal collapse into tiny droplet point at `from`
            let from = self.from_rect.unwrap_or(to);
            let u = (p / SPLIT).clamp(0.0, 1.0);
            let ease_in = u * u * (0.35 + 0.65 * u);
            let base_s = self.start_scale + (0.04 - self.start_scale) * ease_in;
            // Subtle organic pinch: fluid squeeze into the droplet core
            let sx = (base_s * (1.0 - 0.22 * (u * PI).sin())).max(0.03);
            let sy = (base_s * (1.0 + 0.12 * (u * PI).sin())).max(0.03);
            let opacity = if u < 0.68 {
                1.0
            } else {
                (1.0 - (u - 0.68) / 0.32).clamp(0.0, 1.0)
            };
            let glow = ((u - 0.45) / 0.55).clamp(0.0, 1.0);
            let (cx, cy) = from.center();
            let w = (from.w * sx).max(3.5);
            let h = (from.h * sy).max(3.5);
            Some(PortalFrame {
                rect: IndicatorRect {
                    x: cx - w * 0.5,
                    y: cy - h * 0.5,
                    w,
                    h,
                    radius: (from.radius * base_s.max(0.25)).min(w.min(h) * 0.5),
                },
                opacity,
                singularity_glow: glow,
            })
        } else {
            // Phase 2: Instant teleport to `to`, emerge from tiny point with elastic overshoot & liquid deformation
            let u = ((p - SPLIT) / (1.0 - SPLIT)).clamp(0.0, 1.0);
            let s = emerge_scale(u);
            // Organic liquid deformation: gentle vertical/horizontal slosh that damps to 0 at settle
            let slosh = (1.0 - u).powf(1.25) * (u * PI * 2.2).sin() * 0.08;
            let sx = (s + slosh).max(0.04);
            let sy = (s - slosh * 0.85).max(0.04);
            let opacity = (u / 0.22).clamp(0.0, 1.0);
            let glow = (1.0 - u / 0.38).clamp(0.0, 1.0);
            let (cx, cy) = to.center();
            let w = (to.w * sx).max(3.5);
            let h = (to.h * sy).max(3.5);
            Some(PortalFrame {
                rect: IndicatorRect {
                    x: cx - w * 0.5,
                    y: cy - h * 0.5,
                    w,
                    h,
                    radius: (to.radius * (s.min(1.06))).min(w.min(h) * 0.5),
                },
                opacity,
                singularity_glow: glow,
            })
        }
    }
}

/// Smooth emergence curve from tiny point (0.04) -> subtle elastic overshoot (1.055) -> settle (1.0).
#[inline]
fn emerge_scale(u: f32) -> f32 {
    if u >= 1.0 {
        return 1.0;
    }
    let inv = 1.0 - u;
    let decay = inv.powi(3);
    // Damped cosine overshoot: rises swiftly from ~0.04, overshoots ~1.055 around u=0.58, settles cleanly
    let osc = (u * PI * 1.45).cos();
    let val = 1.0 - decay * (0.96 * osc + 0.04 * inv);
    // Add gentle overshoot hump around mid-late settle
    let overshoot = ((u - 0.15).max(0.0) * PI * 1.15).sin().max(0.0) * (1.0 - u).powi(2) * 0.14;
    (val + overshoot).clamp(0.04, 1.075)
}

/// Draws the Liquid Glass Portal selection indicator behind stationary button labels,
/// preserving glass transparency, specular reflections, rounded corners, and visual depth.
pub unsafe fn draw_portal_glass_indicator(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    frame: &PortalFrame,
    tokens: &ThemeTokens,
    alpha_mul: f32,
) {
    let a = (frame.opacity * alpha_mul).clamp(0.0, 1.0);
    if a <= 0.01 && frame.singularity_glow <= 0.02 {
        return;
    }

    let r = frame.rect;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        },
        radiusX: r.radius.min(r.w * 0.5).min(r.h * 0.5),
        radiusY: r.radius.min(r.w * 0.5).min(r.h * 0.5),
    };

    // 1. Subtle portal singularity glow at collapse/emergence moment
    if frame.singularity_glow > 0.02 {
        let (cx, cy) = r.center();
        let gr = 4.0 + frame.singularity_glow * 10.0;
        let mut gc = tokens.accent;
        gc.a = 0.28 * frame.singularity_glow * alpha_mul;
        brush.SetColor(&gc);
        ctx.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: gr,
                radiusY: gr * 0.75,
            },
            brush,
        );
    }

    if a <= 0.01 {
        return;
    }

    // 2. Soft ambient glass depth shadow underneath indicator
    let mut shadow_c = rgba(0, 0, 0, 0.24 * a);
    shadow_c.a = 0.24 * a;
    brush.SetColor(&shadow_c);
    ctx.FillRoundedRectangle(
        &D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: r.x - 1.0,
                top: r.y + 1.5,
                right: r.x + r.w + 1.0,
                bottom: r.y + r.h + 2.5,
            },
            radiusX: rr.radiusX + 1.0,
            radiusY: rr.radiusY + 1.0,
        },
        brush,
    );

    // 3. Liquid Glass translucent fill gradient (top reflection tint -> deeper bottom tint)
    let mut top_col = tokens.accent;
    top_col.a = 0.34 * a;
    let mut bot_col = tokens.accent;
    bot_col.a = 0.14 * a;
    if let Ok(grad) = make_grad(ctx, r.y, r.y + r.h, top_col, bot_col) {
        ctx.FillRoundedRectangle(&rr, &grad);
    } else {
        brush.SetColor(&top_col);
        ctx.FillRoundedRectangle(&rr, brush);
    }

    // 4. Top specular reflection highlight inside upper half of the glass droplet
    if r.w > 10.0 && r.h > 8.0 {
        let spec_h = (r.h * 0.44).max(3.0);
        let spec_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: r.x + 1.5,
                top: r.y + 1.0,
                right: r.x + r.w - 1.5,
                bottom: r.y + 1.0 + spec_h,
            },
            radiusX: (rr.radiusX - 1.0).max(1.0),
            radiusY: (spec_h * 0.5).max(1.0),
        };
        if let Ok(spec_grad) = make_grad(
            ctx,
            r.y + 1.0,
            r.y + 1.0 + spec_h,
            rgba(255, 255, 255, 0.24 * a),
            rgba(255, 255, 255, 0.01 * a),
        ) {
            ctx.FillRoundedRectangle(&spec_rr, &spec_grad);
        }
    }

    // 5. Crisp Liquid Glass rim border
    let mut rim_bot = tokens.accent;
    rim_bot.a = 0.24 * a;
    if let Ok(rim_grad) = make_grad(
        ctx,
        r.y,
        r.y + r.h,
        rgba(255, 255, 255, 0.38 * a),
        rim_bot,
    ) {
        ctx.DrawRoundedRectangle(&rr, &rim_grad, 1.0, None);
    }
}

unsafe fn make_grad(
    ctx: &ID2D1DeviceContext,
    y0: f32,
    y1: f32,
    c0: D2D1_COLOR_F,
    c1: D2D1_COLOR_F,
) -> Result<ID2D1LinearGradientBrush> {
    let rt: ID2D1RenderTarget = ctx.cast()?;
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: c0,
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: c1,
        },
    ];
    let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    rt.CreateLinearGradientBrush(
        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: D2D_POINT_2F { x: 0.0, y: y0 },
            endPoint: D2D_POINT_2F { x: 0.0, y: y1 },
        },
        None,
        &coll,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn btn(x: f32) -> IndicatorRect {
        IndicatorRect {
            x,
            y: 12.0,
            w: 60.0,
            h: 28.0,
            radius: 14.0,
        }
    }

    #[test]
    fn portal_collapse_teleport_emerge_and_rapid_switch() {
        let mut p = PortalIndicator::new(0);
        p.sync_rect(0, btn(20.0));
        assert!(!p.is_active());

        // Trigger switch 0 -> 1
        p.select(1, btn(100.0), false, 1.0);
        assert!(p.is_active());
        let f0 = p.evaluate().unwrap();
        assert!(f0.rect.w > 0.0 && f0.rect.h > 0.0);

        // Rapid mid-flight switch 1 -> 2 while still collapsing
        p.select(2, btn(180.0), false, 1.0);
        assert!(p.is_active());

        // Reduced motion snaps immediately
        p.select(3, btn(260.0), true, 1.0);
        assert!(!p.is_active());
        let f_snap = p.evaluate().unwrap();
        assert!((f_snap.rect.x - 260.0).abs() < 0.01);
        assert!((f_snap.opacity - 1.0).abs() < 0.01);
    }
}
