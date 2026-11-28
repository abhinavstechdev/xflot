//! GPU-accelerated Direct2D + optical Liquid Glass renderer for the native Taskbar dock,
//! magnetic app icons, live widgets, window preview popups, Quick Settings, and context menu.

use crate::activity::manager::ActivityManager;
use crate::activity::types::BatteryStatus;
use crate::core::config::{
    BackgroundStyle, Config, GeometryStyle, TaskbarAlignment,
};
use crate::modules::taskbar::{
    CachedIconRgba, CachedPreviewThumb, TaskbarFlyoutKind, TaskbarState,
};
use crate::render::device::RenderDevice;
use crate::render::geometry::CapsuleRect;
use crate::render::icons::{draw_lucide_icon, LucideIcon};
use crate::render::liquid_glass::{
    GlassDrawRequest, GlassEdgeMode, LiquidGlassEngine, ResolvedQualityTier,
};
use crate::render::theme::{rgba, ThemeTokens};
use std::collections::HashMap;
use std::sync::Arc;
use windows::core::{w, Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DeviceContext, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TaskbarHitAction {
    StartButton,
    AppItem(usize),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    FocusToggle,
    NotificationsOpen,
    QuickSettingsToggle,
    ShowDesktop,
    PreviewActivate(isize),
    PreviewClose(isize),
    ContextFocusOrLaunch(usize),
    ContextPinToggle(usize),
    ContextClose(usize),
    ContextExclude(usize),
    QuickVolumeSlider,
    QuickBrightnessSlider,
    QuickMuteToggle,
    QuickQualityCycle,
}

#[derive(Debug, Clone, Copy)]
pub struct TaskbarHitRegion {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: TaskbarHitAction,
}

impl TaskbarHitRegion {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub struct TaskbarPainter {
    _dwrite: IDWriteFactory,
    brush: ID2D1SolidColorBrush,
    stroke_round: ID2D1StrokeStyle,
    fmt_label: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_clock: IDWriteTextFormat,
    fmt_right: IDWriteTextFormat,
    fmt_center: IDWriteTextFormat,
    icon_bitmaps: HashMap<String, (usize, ID2D1Bitmap)>,
    preview_bitmap: Option<(isize, ID2D1Bitmap)>,
}

impl TaskbarPainter {
    pub fn new(dev: &RenderDevice) -> Result<Self> {
        unsafe {
            let rt: ID2D1RenderTarget = dev.d2d_context.cast()?;
            let brush = rt.CreateSolidColorBrush(&rgba(255, 255, 255, 1.0), None)?;
            let sp = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
                ..Default::default()
            };
            let stroke_round: ID2D1StrokeStyle = dev.d2d_factory.CreateStrokeStyle(&sp, None)?.into();

            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let mk_fmt = |size: f32, weight, align| -> Result<IDWriteTextFormat> {
                let fmt = dev.dwrite_factory.CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                let _ = fmt.SetTextAlignment(align);
                let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = fmt.SetTrimming(&trim, None);
                Ok(fmt)
            };

            Ok(Self {
                _dwrite: dev.dwrite_factory.clone(),
                brush,
                stroke_round,
                fmt_label: mk_fmt(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                fmt_small: mk_fmt(10.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                fmt_clock: mk_fmt(11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                fmt_right: mk_fmt(10.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                fmt_center: mk_fmt(11.0, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                icon_bitmaps: HashMap::new(),
                preview_bitmap: None,
            })
        }
    }

    fn get_or_upload_icon(
        &mut self,
        ctx: &ID2D1DeviceContext,
        key: &str,
        icon: &Arc<CachedIconRgba>,
    ) -> Option<ID2D1Bitmap> {
        let ptr_id = Arc::as_ptr(icon) as usize;
        if let Some((pid, bmp)) = self.icon_bitmaps.get(key) {
            if *pid == ptr_id {
                return Some(bmp.clone());
            }
        }
        if self.icon_bitmaps.len() > 64 {
            self.icon_bitmaps.clear();
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let rt: ID2D1RenderTarget = ctx.cast().ok()?;
        let bmp = unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U {
                    width: icon.width,
                    height: icon.height,
                },
                Some(icon.bgra.as_ptr() as *const _),
                icon.width * 4,
                &props,
            )
            .ok()?
        };
        self.icon_bitmaps.insert(key.to_string(), (ptr_id, bmp.clone()));
        Some(bmp)
    }

    fn get_or_upload_preview(
        &mut self,
        ctx: &ID2D1DeviceContext,
        thumb: &CachedPreviewThumb,
    ) -> Option<ID2D1Bitmap> {
        if let Some((h, bmp)) = &self.preview_bitmap {
            if *h == thumb.hwnd {
                return Some(bmp.clone());
            }
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let rt: ID2D1RenderTarget = ctx.cast().ok()?;
        let bmp = unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U {
                    width: thumb.width,
                    height: thumb.height,
                },
                Some(thumb.bgra.as_ptr() as *const _),
                thumb.width * 4,
                &props,
            )
            .ok()?
        };
        self.preview_bitmap = Some((thumb.hwnd, bmp.clone()));
        Some(bmp)
    }

    /// Computes layout geometry & draws optical Liquid Glass + Taskbar icons, widgets, and active flyout.
    pub fn paint(
        &mut self,
        dev: &mut RenderDevice,
        cfg: &Config,
        state: &mut TaskbarState,
        activity: &ActivityManager,
        canvas_w_dip: f32,
        canvas_h_dip: f32,
        reveal_t: f32,
        hover_pos: Option<(f32, f32)>,
        brightness_pct: u8,
        hit_regions: &mut Vec<TaskbarHitRegion>,
        mut glass: Option<(&mut LiquidGlassEngine, (i32, i32), ResolvedQualityTier)>,
    ) -> Result<(CapsuleRect, Option<CapsuleRect>)> {
        hit_regions.clear();
        let t_vis = reveal_t.clamp(0.0, 1.0);
        let dock_h = cfg.taskbar.height_px.clamp(40.0, 68.0);
        let icon_sz = cfg.taskbar.icon_size_px.clamp(22.0, 38.0);
        let icon_gap = cfg.taskbar.icon_spacing_px.clamp(4.0, 18.0);
        let slot_w = icon_sz + icon_gap + 6.0;
        let is_edge_notch = matches!(cfg.taskbar_glass.geometry_style, GeometryStyle::EdgeConnected);
        let bottom_margin = if is_edge_notch { 0.0 } else { 8.0 };

        // Estimate natural width from visible widgets + app items
        let w_cfg = &cfg.taskbar.widgets;
        let mut left_w = 12.0;
        if w_cfg.start_button {
            left_w += 36.0;
        }
        let apps_w = (state.items.len().max(1) as f32) * slot_w + 8.0;
        let mut right_w = 12.0;
        if w_cfg.media && activity.media.active {
            right_w += 148.0;
        }
        if w_cfg.focus && (activity.timer.is_compact_active() || activity.timer.seconds > 0) {
            right_w += 68.0;
        }
        if w_cfg.volume || w_cfg.brightness || w_cfg.network || w_cfg.bluetooth || w_cfg.battery {
            right_w += 86.0;
        }
        if w_cfg.notifications {
            right_w += 26.0;
        }
        if w_cfg.clock {
            right_w += 58.0;
        }
        if w_cfg.show_desktop {
            right_w += 14.0;
        }

        let max_dock_w = (canvas_w_dip * (cfg.taskbar.max_width_pct / 100.0)).max(440.0).min(canvas_w_dip - 24.0);
        let dock_w = (left_w + apps_w + right_w + 22.0).clamp(320.0, max_dock_w);
        let dock_x = match cfg.taskbar.alignment {
            TaskbarAlignment::Center => (canvas_w_dip - dock_w) * 0.5,
            TaskbarAlignment::Left => 14.0,
        };
        let hidden_shift = (1.0 - t_vis) * (dock_h + bottom_margin - cfg.taskbar.peek_height_px.clamp(3.0, 10.0));
        let dock_y = (canvas_h_dip - dock_h - bottom_margin) + hidden_shift;
        let radius = if is_edge_notch {
            cfg.taskbar_glass.corner_curvature.min(20.0)
        } else {
            (dock_h * 0.44).min(cfg.taskbar_glass.corner_curvature.max(16.0))
        };

        let dock_rect = CapsuleRect {
            x: dock_x,
            y: dock_y,
            w: dock_w,
            h: dock_h,
            radius,
        };

        let mut _tokens = ThemeTokens::from_config(cfg, None);
        if cfg.taskbar_glass.tint_strength < 0.35 && cfg.taskbar_glass.tint_color[0] > 180 {
            _tokens.text_primary = rgba(246, 250, 255, 0.96);
        }

        // Precompute app item slot rects so optical glass & flyout positioning know them
        let mut apps_start_x = dock_x + 12.0;
        if w_cfg.start_button {
            apps_start_x += 36.0;
        }
        if cfg.taskbar.alignment == TaskbarAlignment::Center {
            let free = (dock_w - left_w - right_w - apps_w).max(0.0);
            apps_start_x = dock_x + left_w + free * 0.5;
        }

        // Compute optional flyout rect (Preview, ContextMenu, QuickSettings)
        let mut flyout_rect: Option<CapsuleRect> = None;
        if t_vis > 0.85 {
            match state.flyout {
                TaskbarFlyoutKind::Preview(idx) if idx < state.items.len() => {
                    let cx = apps_start_x + idx as f32 * slot_w + slot_w * 0.5;
                    let fw = 224.0f32;
                    let fh = 152.0f32;
                    let fx = (cx - fw * 0.5).clamp(12.0, canvas_w_dip - fw - 12.0);
                    let fy = (dock_y - fh - 10.0).max(4.0);
                    flyout_rect = Some(CapsuleRect { x: fx, y: fy, w: fw, h: fh, radius: 16.0 });
                }
                TaskbarFlyoutKind::ContextMenu(idx) if idx < state.items.len() => {
                    let cx = apps_start_x + idx as f32 * slot_w + slot_w * 0.5;
                    let fw = 188.0f32;
                    let fh = 128.0f32;
                    let fx = (cx - fw * 0.5).clamp(12.0, canvas_w_dip - fw - 12.0);
                    let fy = (dock_y - fh - 10.0).max(4.0);
                    flyout_rect = Some(CapsuleRect { x: fx, y: fy, w: fw, h: fh, radius: 14.0 });
                }
                TaskbarFlyoutKind::QuickSettings => {
                    let fw = 256.0f32;
                    let fh = 132.0f32;
                    let fx = (dock_x + dock_w - fw - 6.0).clamp(12.0, canvas_w_dip - fw - 12.0);
                    let fy = (dock_y - fh - 10.0).max(4.0);
                    flyout_rect = Some(CapsuleRect { x: fx, y: fy, w: fw, h: fh, radius: 16.0 });
                }
                _ => {}
            }
        }

        // 1. Render Optical Liquid Glass Shell into shared GPU DXGI surface before D2D draw
        let mut glass_bmp = None;
        let skip_optical = cfg.background_style == BackgroundStyle::PureBlack
            || cfg.taskbar_glass.preset == crate::core::config::GlassMaterialPreset::PureBlack
            || cfg.ultra_low_resource;
        if !skip_optical {
            if let Some((engine, origin_px, tier)) = glass.as_mut() {
                let edge_mode = if is_edge_notch {
                    GlassEdgeMode::BottomNotch
                } else {
                    GlassEdgeMode::Floating
                };
                let req = GlassDrawRequest {
                    main_rect: dock_rect,
                    drop_rect: flyout_rect,
                    edge_mode,
                    meniscus: 0.0,
                    alpha_mul: ((0.25 + 0.75 * t_vis) * cfg.opacity.clamp(0.15, 1.0)).clamp(0.0, 1.0),
                    accent_rgb: cfg.accent_color,
                    hover_sheen_x: hover_pos
                        .map(|(hx, _)| ((hx - dock_x) / dock_w).clamp(0.0, 1.0))
                        .unwrap_or(0.5),
                    screen_origin_px: *origin_px,
                    canvas_px: (dev.width_px, dev.height_px),
                    scale: dev.dpi / 96.0,
                    profile: cfg.taskbar_glass.clone(),
                    tier: *tier,
                    ambient_tint_alpha: if activity.media.active { 0.03 } else { 0.0 },
                    self_occlude: cfg.screenshot_visibility != crate::core::config::ScreenshotVisibilityMode::HideIsland,
                    debug_raw_backdrop: cfg.debug_show_raw_backdrop,
                };
                if let Ok(bmp) = engine.render_to_d2d_bitmap(dev, 1, &req) {
                    glass_bmp = Some(bmp);
                }
            }
        }
        let optical_ok = glass_bmp.is_some();

        let ctx = &dev.d2d_context;
        unsafe {
            ctx.BeginDraw();
            ctx.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            if let Some(ref gbmp) = glass_bmp {
                let dst = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: canvas_w_dip,
                    bottom: canvas_h_dip,
                };
                ctx.DrawBitmap(gbmp, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
            if !optical_ok {
                let drect = D2D_RECT_F { left: dock_rect.x, top: dock_rect.y, right: dock_rect.x + dock_rect.w, bottom: dock_rect.y + dock_rect.h };
                let fb_a = if cfg.background_style == BackgroundStyle::PureBlack
                    || cfg.taskbar_glass.preset == crate::core::config::GlassMaterialPreset::PureBlack
                {
                    0.94 * cfg.opacity.clamp(0.15, 1.0)
                } else {
                    ((1.0 - cfg.taskbar_glass.transparency * 0.85) * cfg.opacity.clamp(0.15, 1.0)).clamp(0.12, 0.92)
                };
                self.brush.SetColor(&rgba(12, 15, 22, fb_a));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: drect,
                        radiusX: dock_rect.radius,
                        radiusY: dock_rect.radius,
                    },
                    &self.brush,
                );
                self.brush.SetColor(&rgba(255, 255, 255, 0.16));
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: drect,
                        radiusX: dock_rect.radius,
                        radiusY: dock_rect.radius,
                    },
                    &self.brush,
                    0.8,
                    None,
                );
                if let Some(fr) = flyout_rect {
                    self.brush.SetColor(&rgba(16, 20, 28, (fb_a + 0.06).min(0.95)));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: fr.x, top: fr.y, right: fr.x + fr.w, bottom: fr.y + fr.h },
                            radiusX: fr.radius,
                            radiusY: fr.radius,
                        },
                        &self.brush,
                    );
                }
            }

            if t_vis > 0.22 {
                // Sharp vector + icon content inside Dock
                let cy = dock_y + dock_h * 0.5;
                let mut cur_x = dock_x + 12.0;

                // Start Button
                if w_cfg.start_button {
                    let bx = cur_x;
                    let by = cy - 16.0;
                    let bw = 32.0;
                    let bh = 32.0;
                    let hov = hover_pos.map_or(false, |(px, py)| px >= bx && px <= bx + bw && py >= by && py <= by + bh);
                    if hov {
                        self.brush.SetColor(&rgba(255, 255, 255, 0.16));
                        ctx.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F { left: bx, top: by, right: bx + bw, bottom: by + bh },
                                radiusX: 9.0,
                                radiusY: 9.0,
                            },
                            &self.brush,
                        );
                    }
                    self.draw_start_grid(ctx, bx + bw * 0.5, cy, 13.0);
                    hit_regions.push(TaskbarHitRegion {
                        x: bx,
                        y: by,
                        w: bw,
                        h: bh,
                        action: TaskbarHitAction::StartButton,
                    });
                    cur_x += 36.0;

                    // Subtle glass separator
                    self.brush.SetColor(&rgba(255, 255, 255, 0.16));
                    ctx.DrawLine(
                        D2D_POINT_2F { x: cur_x - 2.0, y: dock_y + 11.0 },
                        D2D_POINT_2F { x: cur_x - 2.0, y: dock_y + dock_h - 11.0 },
                        &self.brush,
                        1.0,
                        None,
                    );
                }

                // Pinned + Running App Icons
                for (i, item) in state.items.iter().enumerate() {
                    let ix = apps_start_x + i as f32 * slot_w;
                    let cx = ix + slot_w * 0.5;
                    let iy = dock_y + 4.0;
                    let ih = dock_h - 8.0;

                    let dist_factor = if cfg.taskbar.dock_magnification {
                        if let Some((hx, hy)) = hover_pos {
                            if hy >= dock_y - 6.0 && hy <= dock_y + dock_h + 4.0 {
                                let d = ((hx - cx).abs() / (slot_w * 1.9)).min(1.0);
                                1.0 + (1.0 - d) * (1.0 - d) * 0.24
                            } else {
                                1.0
                            }
                        } else {
                            1.0
                        }
                    } else {
                        1.0
                    };
                    let is_hovered = state.hovered_item_idx == Some(i);

                    // Glossy pill highlight for Active or Hovered app
                    if item.is_active || is_hovered {
                        let fill_a = if item.is_active { 0.20 } else { 0.12 };
                        self.brush.SetColor(&rgba(255, 255, 255, fill_a));
                        ctx.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F { left: ix + 2.0, top: iy, right: ix + slot_w - 2.0, bottom: iy + ih },
                                radiusX: 11.0,
                                radiusY: 11.0,
                            },
                            &self.brush,
                        );
                        if item.is_active {
                            self.brush.SetColor(&rgba(255, 255, 255, 0.34));
                            ctx.DrawRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F { left: ix + 2.0, top: iy, right: ix + slot_w - 2.0, bottom: iy + ih },
                                    radiusX: 11.0,
                                    radiusY: 11.0,
                                },
                                &self.brush,
                                0.85,
                                None,
                            );
                        }
                    }

                    let draw_sz = icon_sz * dist_factor;
                    let icon_rect = D2D_RECT_F {
                        left: cx - draw_sz * 0.5,
                        top: cy - draw_sz * 0.5 - 2.0,
                        right: cx + draw_sz * 0.5,
                        bottom: cy + draw_sz * 0.5 - 2.0,
                    };

                    if let Some(ref ic) = item.icon {
                        if let Some(bmp) = self.get_or_upload_icon(ctx, &item.key, ic) {
                            let opacity = if item.is_minimized { 0.65 } else { 1.0 };
                            ctx.DrawBitmap(
                                &bmp,
                                Some(&icon_rect),
                                opacity,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                None,
                                None,
                            );
                        }
                    } else {
                        // Crisp monochrome glass badge monogram fallback
                        self.brush.SetColor(&rgba(255, 255, 255, 0.22));
                        ctx.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: icon_rect, radiusX: 8.0, radiusY: 8.0 },
                            &self.brush,
                        );
                        let ch = item.display_name.chars().next().unwrap_or('A').to_string();
                        self.draw_text(ctx, &self.fmt_center, &ch, icon_rect, rgba(255, 255, 255, 0.95));
                    }

                    // Running / Active / Window-count indicators
                    if cfg.taskbar.show_running_indicators && item.is_running() {
                        let ind_y = dock_y + dock_h - 6.0;
                        let count = item.window_count();
                        if item.is_active {
                            self.brush.SetColor(&rgba(cfg.accent_color[0], cfg.accent_color[1], cfg.accent_color[2], 0.96));
                            ctx.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F { left: cx - 7.5, top: ind_y - 1.5, right: cx + 7.5, bottom: ind_y + 1.5 },
                                    radiusX: 1.5,
                                    radiusY: 1.5,
                                },
                                &self.brush,
                            );
                        } else {
                            let dot_count = if cfg.taskbar.show_window_count && count > 1 { count.min(3) } else { 1 };
                            let span = (dot_count as f32 - 1.0) * 5.0;
                            self.brush.SetColor(&rgba(255, 255, 255, 0.72));
                            for d in 0..dot_count {
                                let dx = cx - span * 0.5 + d as f32 * 5.0;
                                ctx.FillEllipse(
                                    &D2D1_ELLIPSE {
                                        point: D2D_POINT_2F { x: dx, y: ind_y },
                                        radiusX: 1.8,
                                        radiusY: 1.8,
                                    },
                                    &self.brush,
                                );
                            }
                        }
                    }

                    hit_regions.push(TaskbarHitRegion {
                        x: ix,
                        y: dock_y,
                        w: slot_w,
                        h: dock_h,
                        action: TaskbarHitAction::AppItem(i),
                    });
                }

                // Right Integrated Widgets Cluster
                let mut rx = dock_x + dock_w - 8.0;

                // Show Desktop sliver
                if w_cfg.show_desktop {
                    rx -= 10.0;
                    self.brush.SetColor(&rgba(255, 255, 255, 0.24));
                    ctx.DrawLine(
                        D2D_POINT_2F { x: rx + 6.0, y: dock_y + 12.0 },
                        D2D_POINT_2F { x: rx + 6.0, y: dock_y + dock_h - 12.0 },
                        &self.brush,
                        1.5,
                        None,
                    );
                    hit_regions.push(TaskbarHitRegion {
                        x: rx,
                        y: dock_y,
                        w: 16.0,
                        h: dock_h,
                        action: TaskbarHitAction::ShowDesktop,
                    });
                    rx -= 6.0;
                }

                // Clock & Date
                if w_cfg.clock {
                    let (time_s, date_s) = current_clock_strings();
                    let cw = 54.0;
                    rx -= cw;
                    self.draw_text(
                        ctx,
                        &self.fmt_clock,
                        &time_s,
                        D2D_RECT_F { left: rx, top: cy - 15.0, right: rx + cw, bottom: cy + 1.0 },
                        rgba(255, 255, 255, 0.96),
                    );
                    self.draw_text(
                        ctx,
                        &self.fmt_right,
                        &date_s,
                        D2D_RECT_F { left: rx, top: cy + 1.0, right: rx + cw, bottom: cy + 15.0 },
                        rgba(220, 230, 245, 0.72),
                    );
                    rx -= 6.0;
                }

                // Notifications bell + unread count
                if w_cfg.notifications {
                    rx -= 24.0;
                    let unread = activity.notif_history.len();
                    let col = if unread > 0 {
                        rgba(255, 255, 255, 0.94)
                    } else {
                        rgba(225, 232, 245, 0.68)
                    };
                    let _ = draw_lucide_icon(ctx, &self.brush, &self.stroke_round, LucideIcon::Bell, rx + 12.0, cy, 14.5, 1.6, col);
                    if unread > 0 {
                        self.brush.SetColor(&rgba(cfg.accent_color[0], cfg.accent_color[1], cfg.accent_color[2], 1.0));
                        ctx.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: D2D_POINT_2F { x: rx + 18.0, y: cy - 6.0 },
                                radiusX: 3.5,
                                radiusY: 3.5,
                            },
                            &self.brush,
                        );
                    }
                    hit_regions.push(TaskbarHitRegion {
                        x: rx,
                        y: dock_y + 4.0,
                        w: 24.0,
                        h: dock_h - 8.0,
                        action: TaskbarHitAction::NotificationsOpen,
                    });
                    rx -= 6.0;
                }

                // Quick Settings Cluster (Network + Volume + Battery)
                if w_cfg.volume || w_cfg.network || w_cfg.battery || w_cfg.quick_settings {
                    let qsw = 82.0;
                    rx -= qsw;
                    let pill_r = D2D_RECT_F { left: rx, top: cy - 15.0, right: rx + qsw, bottom: cy + 15.0 };
                    self.brush.SetColor(&rgba(255, 255, 255, 0.12));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: pill_r, radiusX: 11.0, radiusY: 11.0 },
                        &self.brush,
                    );
                    // Wi-Fi waves icon
                    self.draw_wifi_glyph(ctx, rx + 16.0, cy, rgba(242, 248, 255, 0.90));
                    // Volume speaker icon
                    self.draw_speaker_glyph(ctx, rx + 36.0, cy, activity.volume_muted, rgba(242, 248, 255, 0.90));
                    // Battery percentage pill
                    let bat_txt = match activity.sysmon.battery_pct {
                        Some(p) => {
                            if matches!(activity.sysmon.battery_status, BatteryStatus::Charging | BatteryStatus::PluggedIdle) {
                                format!("{}%+", p)
                            } else {
                                format!("{}%", p)
                            }
                        }
                        None => "AC".to_string(),
                    };
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        &bat_txt,
                        D2D_RECT_F { left: rx + 49.0, top: cy - 12.0, right: rx + qsw - 4.0, bottom: cy + 12.0 },
                        rgba(242, 248, 255, 0.92),
                    );
                    hit_regions.push(TaskbarHitRegion {
                        x: rx,
                        y: pill_r.top,
                        w: qsw,
                        h: 30.0,
                        action: TaskbarHitAction::QuickSettingsToggle,
                    });
                    rx -= 8.0;
                }

                // Focus Timer Widget
                if w_cfg.focus && (activity.timer.is_compact_active() || activity.timer.seconds > 0) {
                    let fw = 64.0;
                    rx -= fw;
                    let pill_r = D2D_RECT_F { left: rx, top: cy - 15.0, right: rx + fw, bottom: cy + 15.0 };
                    self.brush.SetColor(&rgba(255, 255, 255, 0.12));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: pill_r, radiusX: 11.0, radiusY: 11.0 },
                        &self.brush,
                    );
                    let secs = activity.timer.seconds;
                    let txt = format!("{:02}:{:02}", secs / 60, secs % 60);
                    let dot_c = if activity.timer.is_running() { rgba(86, 226, 148, 0.95) } else { rgba(255, 198, 92, 0.90) };
                    let _ = draw_lucide_icon(ctx, &self.brush, &self.stroke_round, LucideIcon::Timer, rx + 13.0, cy, 12.0, 1.5, dot_c);
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        &txt,
                        D2D_RECT_F { left: rx + 24.0, top: cy - 12.0, right: rx + fw - 4.0, bottom: cy + 12.0 },
                        rgba(248, 252, 255, 0.95),
                    );
                    hit_regions.push(TaskbarHitRegion {
                        x: rx,
                        y: pill_r.top,
                        w: fw,
                        h: 30.0,
                        action: TaskbarHitAction::FocusToggle,
                    });
                    rx -= 8.0;
                }

                // Live Media Mini-Widget
                if w_cfg.media && activity.media.active {
                    let mw = 144.0;
                    rx -= mw;
                    let pill_r = D2D_RECT_F { left: rx, top: cy - 15.0, right: rx + mw, bottom: cy + 15.0 };
                    self.brush.SetColor(&rgba(255, 255, 255, 0.13));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: pill_r, radiusX: 11.0, radiusY: 11.0 },
                        &self.brush,
                    );
                    let _ = draw_lucide_icon(ctx, &self.brush, &self.stroke_round, LucideIcon::Music2, rx + 13.0, cy, 12.5, 1.6, rgba(112, 200, 255, 0.95));
                    let title = if activity.media.title.is_empty() { "Media" } else { &activity.media.title };
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        title,
                        D2D_RECT_F { left: rx + 24.0, top: cy - 12.0, right: rx + mw - 42.0, bottom: cy + 12.0 },
                        rgba(248, 252, 255, 0.95),
                    );
                    // Mini Play/Pause + Next glyphs
                    let pp_x = rx + mw - 30.0;
                    self.draw_play_pause_glyph(ctx, pp_x, cy, activity.media.clock.is_playing());
                    hit_regions.push(TaskbarHitRegion {
                        x: pp_x - 10.0,
                        y: pill_r.top,
                        w: 20.0,
                        h: 30.0,
                        action: TaskbarHitAction::MediaPlayPause,
                    });
                    let nx_x = rx + mw - 12.0;
                    self.draw_next_glyph(ctx, nx_x, cy);
                    hit_regions.push(TaskbarHitRegion {
                        x: nx_x - 8.0,
                        y: pill_r.top,
                        w: 18.0,
                        h: 30.0,
                        action: TaskbarHitAction::MediaNext,
                    });
                }

                // Render active Flyout UI on top of Flyout Glass Shell
                if let Some(fr) = flyout_rect {
                    self.draw_flyout_content(
                        ctx,
                        cfg,
                        state,
                        activity,
                        fr,
                        brightness_pct,
                        hit_regions,
                    );
                }
            }

            let _ = ctx.EndDraw(None, None);
        }

        Ok((dock_rect, flyout_rect))
    }

    unsafe fn draw_flyout_content(
        &mut self,
        ctx: &ID2D1DeviceContext,
        cfg: &Config,
        state: &mut TaskbarState,
        activity: &ActivityManager,
        fr: CapsuleRect,
        brightness_pct: u8,
        hit_regions: &mut Vec<TaskbarHitRegion>,
    ) {
        match state.flyout {
            TaskbarFlyoutKind::Preview(idx) => {
                if let Some(thumb) = state.get_or_capture_preview(idx).cloned() {
                    let hdr = D2D_RECT_F {
                        left: fr.x + 12.0,
                        top: fr.y + 8.0,
                        right: fr.x + fr.w - 30.0,
                        bottom: fr.y + 26.0,
                    };
                    self.draw_text(ctx, &self.fmt_small, &thumb.title, hdr, rgba(246, 250, 255, 0.96));
                    let x_rect = D2D_RECT_F {
                        left: fr.x + fr.w - 26.0,
                        top: fr.y + 7.0,
                        right: fr.x + fr.w - 8.0,
                        bottom: fr.y + 25.0,
                    };
                    self.draw_text(ctx, &self.fmt_center, "x", x_rect, rgba(255, 130, 130, 0.95));
                    hit_regions.push(TaskbarHitRegion {
                        x: x_rect.left,
                        y: x_rect.top,
                        w: 18.0,
                        h: 18.0,
                        action: TaskbarHitAction::PreviewClose(thumb.hwnd),
                    });

                    if let Some(bmp) = self.get_or_upload_preview(ctx, &thumb) {
                        let dst = D2D_RECT_F {
                            left: fr.x + 10.0,
                            top: fr.y + 30.0,
                            right: fr.x + fr.w - 10.0,
                            bottom: fr.y + fr.h - 10.0,
                        };
                        ctx.DrawBitmap(&bmp, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                    }
                    hit_regions.push(TaskbarHitRegion {
                        x: fr.x + 8.0,
                        y: fr.y + 28.0,
                        w: fr.w - 16.0,
                        h: fr.h - 36.0,
                        action: TaskbarHitAction::PreviewActivate(thumb.hwnd),
                    });
                } else if let Some(item) = state.items.get(idx) {
                    let title = item.window_titles.first().map(|s| s.as_str()).unwrap_or(&item.display_name);
                    self.draw_text(
                        ctx,
                        &self.fmt_label,
                        title,
                        D2D_RECT_F { left: fr.x + 14.0, top: fr.y + 12.0, right: fr.x + fr.w - 14.0, bottom: fr.y + 40.0 },
                        rgba(246, 250, 255, 0.95),
                    );
                }
            }
            TaskbarFlyoutKind::ContextMenu(idx) => {
                if let Some(item) = state.items.get(idx) {
                    let rows = [
                        (if item.is_running() { "Focus Window" } else { "Launch App" }, TaskbarHitAction::ContextFocusOrLaunch(idx)),
                        (if item.is_pinned { "Unpin App" } else { "Pin to Dock" }, TaskbarHitAction::ContextPinToggle(idx)),
                        ("Close Window", TaskbarHitAction::ContextClose(idx)),
                        ("Hide App", TaskbarHitAction::ContextExclude(idx)),
                    ];
                    let row_h = (fr.h - 14.0) / rows.len() as f32;
                    for (ri, (label, act)) in rows.iter().enumerate() {
                        let ry = fr.y + 7.0 + ri as f32 * row_h;
                        let r = D2D_RECT_F { left: fr.x + 10.0, top: ry, right: fr.x + fr.w - 10.0, bottom: ry + row_h - 2.0 };
                        self.brush.SetColor(&rgba(255, 255, 255, 0.08));
                        ctx.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: r, radiusX: 7.0, radiusY: 7.0 },
                            &self.brush,
                        );
                        self.draw_text(ctx, &self.fmt_small, label, D2D_RECT_F { left: r.left + 8.0, ..r }, rgba(246, 250, 255, 0.95));
                        hit_regions.push(TaskbarHitRegion {
                            x: r.left,
                            y: r.top,
                            w: r.right - r.left,
                            h: r.bottom - r.top,
                            action: *act,
                        });
                    }
                }
            }
            TaskbarFlyoutKind::QuickSettings => {
                // Header
                self.draw_text(
                    ctx,
                    &self.fmt_label,
                    "Quick Controls",
                    D2D_RECT_F { left: fr.x + 14.0, top: fr.y + 10.0, right: fr.x + 150.0, bottom: fr.y + 28.0 },
                    rgba(248, 252, 255, 0.96),
                );
                // Quality badge button
                let q_r = D2D_RECT_F { left: fr.x + fr.w - 92.0, top: fr.y + 10.0, right: fr.x + fr.w - 12.0, bottom: fr.y + 28.0 };
                self.brush.SetColor(&rgba(255, 255, 255, 0.14));
                ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: q_r, radiusX: 8.0, radiusY: 8.0 }, &self.brush);
                self.draw_text(
                    ctx,
                    &self.fmt_center,
                    cfg.glass_quality.label(),
                    q_r,
                    rgba(248, 252, 255, 0.95),
                );
                hit_regions.push(TaskbarHitRegion {
                    x: q_r.left,
                    y: q_r.top,
                    w: q_r.right - q_r.left,
                    h: q_r.bottom - q_r.top,
                    action: TaskbarHitAction::QuickQualityCycle,
                });

                // Volume Slider row
                let vol_lbl = if activity.volume_muted {
                    "Volume: Muted".to_string()
                } else {
                    format!("Volume: {}%", (activity.volume_level * 100.0).round() as u32)
                };
                self.draw_text(
                    ctx,
                    &self.fmt_small,
                    &vol_lbl,
                    D2D_RECT_F { left: fr.x + 14.0, top: fr.y + 36.0, right: fr.x + fr.w - 58.0, bottom: fr.y + 54.0 },
                    rgba(232, 240, 255, 0.90),
                );
                let mute_r = D2D_RECT_F { left: fr.x + fr.w - 54.0, top: fr.y + 36.0, right: fr.x + fr.w - 12.0, bottom: fr.y + 54.0 };
                self.brush.SetColor(&rgba(255, 255, 255, if activity.volume_muted { 0.28 } else { 0.12 }));
                ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: mute_r, radiusX: 6.0, radiusY: 6.0 }, &self.brush);
                self.draw_text(ctx, &self.fmt_center, "Mute", mute_r, rgba(255, 255, 255, 0.94));
                hit_regions.push(TaskbarHitRegion {
                    x: mute_r.left,
                    y: mute_r.top,
                    w: 42.0,
                    h: 18.0,
                    action: TaskbarHitAction::QuickMuteToggle,
                });
                let vtrack = D2D_RECT_F { left: fr.x + 14.0, top: fr.y + 58.0, right: fr.x + fr.w - 14.0, bottom: fr.y + 66.0 };
                self.draw_slider_bar(ctx, vtrack, if activity.volume_muted { 0.0 } else { activity.volume_level }, cfg.accent_color);
                hit_regions.push(TaskbarHitRegion {
                    x: vtrack.left,
                    y: vtrack.top - 5.0,
                    w: vtrack.right - vtrack.left,
                    h: 18.0,
                    action: TaskbarHitAction::QuickVolumeSlider,
                });

                // Brightness Slider row
                self.draw_text(
                    ctx,
                    &self.fmt_small,
                    &format!("Brightness: {}%", brightness_pct),
                    D2D_RECT_F { left: fr.x + 14.0, top: fr.y + 78.0, right: fr.x + fr.w - 14.0, bottom: fr.y + 96.0 },
                    rgba(232, 240, 255, 0.90),
                );
                let btrack = D2D_RECT_F { left: fr.x + 14.0, top: fr.y + 100.0, right: fr.x + fr.w - 14.0, bottom: fr.y + 108.0 };
                self.draw_slider_bar(ctx, btrack, (brightness_pct as f32 / 100.0).clamp(0.0, 1.0), [255, 206, 102]);
                hit_regions.push(TaskbarHitRegion {
                    x: btrack.left,
                    y: btrack.top - 5.0,
                    w: btrack.right - btrack.left,
                    h: 18.0,
                    action: TaskbarHitAction::QuickBrightnessSlider,
                });
            }
            TaskbarFlyoutKind::None => {}
        }
    }

    unsafe fn draw_slider_bar(&self, ctx: &ID2D1DeviceContext, track: D2D_RECT_F, frac: f32, rgb: [u8; 3]) {
        self.brush.SetColor(&rgba(255, 255, 255, 0.16));
        ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: track, radiusX: 4.0, radiusY: 4.0 }, &self.brush);
        let fill_w = ((track.right - track.left) * frac.clamp(0.0, 1.0)).max(6.0);
        self.brush.SetColor(&rgba(rgb[0], rgb[1], rgb[2], 0.94));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { right: track.left + fill_w, ..track },
                radiusX: 4.0,
                radiusY: 4.0,
            },
            &self.brush,
        );
    }

    unsafe fn draw_start_grid(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, sz: f32) {
        let half = sz * 0.5;
        let gap = 1.4;
        let cell = half - gap * 0.5;
        self.brush.SetColor(&rgba(244, 249, 255, 0.95));
        for (ox, oy) in [(-half, -half), (gap * 0.5, -half), (-half, gap * 0.5), (gap * 0.5, gap * 0.5)] {
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + ox,
                        top: cy + oy,
                        right: cx + ox + cell,
                        bottom: cy + oy + cell,
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                },
                &self.brush,
            );
        }
    }

    unsafe fn draw_wifi_glyph(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        ctx.FillEllipse(
            &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy + 4.0 }, radiusX: 1.6, radiusY: 1.6 },
            &self.brush,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - 3.5, y: cy + 1.0 },
            D2D_POINT_2F { x: cx + 3.5, y: cy + 1.0 },
            &self.brush,
            1.4,
            Some(&self.stroke_round),
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - 6.0, y: cy - 2.5 },
            D2D_POINT_2F { x: cx + 6.0, y: cy - 2.5 },
            &self.brush,
            1.4,
            Some(&self.stroke_round),
        );
    }

    unsafe fn draw_speaker_glyph(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, muted: bool, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - 5.5, top: cy - 2.5, right: cx - 1.5, bottom: cy + 2.5 },
                radiusX: 1.0,
                radiusY: 1.0,
            },
            &self.brush,
        );
        if muted {
            self.brush.SetColor(&rgba(255, 120, 120, 0.95));
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + 0.5, y: cy - 3.0 },
                D2D_POINT_2F { x: cx + 5.5, y: cy + 3.0 },
                &self.brush,
                1.5,
                Some(&self.stroke_round),
            );
        } else {
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + 1.5, y: cy - 3.0 },
                D2D_POINT_2F { x: cx + 1.5, y: cy + 3.0 },
                &self.brush,
                1.5,
                Some(&self.stroke_round),
            );
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + 4.5, y: cy - 4.5 },
                D2D_POINT_2F { x: cx + 4.5, y: cy + 4.5 },
                &self.brush,
                1.5,
                Some(&self.stroke_round),
            );
        }
    }

    unsafe fn draw_play_pause_glyph(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, playing: bool) {
        self.brush.SetColor(&rgba(250, 252, 255, 0.96));
        if playing {
            ctx.DrawLine(D2D_POINT_2F { x: cx - 2.2, y: cy - 4.0 }, D2D_POINT_2F { x: cx - 2.2, y: cy + 4.0 }, &self.brush, 2.0, Some(&self.stroke_round));
            ctx.DrawLine(D2D_POINT_2F { x: cx + 2.2, y: cy - 4.0 }, D2D_POINT_2F { x: cx + 2.2, y: cy + 4.0 }, &self.brush, 2.0, Some(&self.stroke_round));
        } else {
            ctx.DrawLine(D2D_POINT_2F { x: cx - 2.0, y: cy - 4.0 }, D2D_POINT_2F { x: cx + 3.5, y: cy }, &self.brush, 2.0, Some(&self.stroke_round));
            ctx.DrawLine(D2D_POINT_2F { x: cx - 2.0, y: cy + 4.0 }, D2D_POINT_2F { x: cx + 3.5, y: cy }, &self.brush, 2.0, Some(&self.stroke_round));
            ctx.DrawLine(D2D_POINT_2F { x: cx - 2.0, y: cy - 4.0 }, D2D_POINT_2F { x: cx - 2.0, y: cy + 4.0 }, &self.brush, 2.0, Some(&self.stroke_round));
        }
    }

    unsafe fn draw_next_glyph(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32) {
        self.brush.SetColor(&rgba(220, 232, 250, 0.88));
        ctx.DrawLine(D2D_POINT_2F { x: cx - 3.0, y: cy - 3.5 }, D2D_POINT_2F { x: cx + 1.5, y: cy }, &self.brush, 1.8, Some(&self.stroke_round));
        ctx.DrawLine(D2D_POINT_2F { x: cx - 3.0, y: cy + 3.5 }, D2D_POINT_2F { x: cx + 1.5, y: cy }, &self.brush, 1.8, Some(&self.stroke_round));
        ctx.DrawLine(D2D_POINT_2F { x: cx + 3.0, y: cy - 3.5 }, D2D_POINT_2F { x: cx + 3.0, y: cy + 3.5 }, &self.brush, 1.8, Some(&self.stroke_round));
    }

    unsafe fn draw_text(
        &self,
        ctx: &ID2D1DeviceContext,
        fmt: &IDWriteTextFormat,
        text: &str,
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.brush.SetColor(&color);
        ctx.DrawText(&wide, fmt, &rect, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
    }
}

fn current_clock_strings() -> (String, String) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    let h12 = if st.wHour % 12 == 0 { 12 } else { st.wHour % 12 };
    let ampm = if st.wHour >= 12 { "PM" } else { "AM" };
    let time = format!("{}:{:02} {}", h12, st.wMinute, ampm);
    let date = format!("{}/{}", st.wMonth, st.wDay);
    (time, date)
}
