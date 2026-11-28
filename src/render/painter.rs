use crate::activity::manager::ActivityManager;
use crate::activity::types::{ActivityKind, BatteryStatus, HitAction, HitRegion, SysCardKind, SYSMON_HIST_LEN};
use crate::animation::engine::{AnimationEngine, IslandState, MediaExpandedMetrics};
use crate::animation::portal::{draw_portal_glass_indicator, IndicatorRect};
use crate::core::config::{BackgroundStyle, CompactSysMetric, Config, NavDisplayMode, ShelfViewMode, SysMonPerfMode};
use crate::core::events::{MediaSourceKind, SysNotifyKind};
use crate::render::device::RenderDevice;
use crate::render::geometry::{build_unified_liquid_shape, CapsuleRect};
use crate::render::icons::{draw_lucide_icon, LucideIcon};
use crate::render::liquid_glass::{
    GlassDrawRequest, GlassEdgeMode, LiquidGlassEngine, ResolvedQualityTier,
};
use crate::render::theme::{rgba, ThemeTokens};
use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::PI;
use windows::core::{w, Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Brush, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry,
    ID2D1LinearGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL,
    D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_DASH, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_GAMMA_2_2,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
    D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, IDWriteTypography, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_RANGE,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::IStream;
use windows::Win32::UI::Shell::SHCreateMemStream;

pub struct Painter {
    pub(super) d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    tabular_typo: Option<IDWriteTypography>,
    pub(super) brush: ID2D1SolidColorBrush,
    pub(super) round_stroke: ID2D1StrokeStyle,
    pub(super) dash_stroke: ID2D1StrokeStyle,
    pub(super) fmt_title: IDWriteTextFormat,
    pub(super) fmt_sub: IDWriteTextFormat,
    pub(super) fmt_small: IDWriteTextFormat,
    pub(super) fmt_center: IDWriteTextFormat,
    pub(super) fmt_timer_lg: IDWriteTextFormat,
    pub(super) fmt_metric_lg: IDWriteTextFormat,
    pub(super) fmt_right: IDWriteTextFormat,
    art_hash: u64,
    art_bitmap: Option<ID2D1Bitmap>,
    art_size: (u32, u32),
    pub art_accent: Option<[u8; 3]>,
    src_icon_hash: u64,
    src_icon_bitmap: Option<ID2D1Bitmap>,
    src_icon_size: (u32, u32),
    shelf_bitmaps: HashMap<u64, (ID2D1Bitmap, (u32, u32))>,
    pub(super) launcher_bitmaps: HashMap<u64, ID2D1Bitmap>,
    notif_icon_hash: u64,
    notif_icon_bitmap: Option<ID2D1Bitmap>,
    media_position_ms: u64,
    media_times: RefCell<(MediaTimeText, MediaTimeText)>,
}

impl Painter {
    pub fn new(dev: &RenderDevice, cfg: &Config) -> Result<Self> {
        unsafe {
            let rt: ID2D1RenderTarget = dev.d2d_context.cast()?;
            let brush = rt.CreateSolidColorBrush(&rgba(255, 255, 255, 1.0), None)?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
                ..Default::default()
            };
            let round_stroke = dev.d2d_factory.CreateStrokeStyle(&stroke_props, None)?.into();
            let dash_props = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                dashStyle: D2D1_DASH_STYLE_DASH,
                miterLimit: 10.0,
                transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
                ..Default::default()
            };
            let dash_stroke = dev.d2d_factory.CreateStrokeStyle(&dash_props, None)?.into();

            let tabular_typo = dev.dwrite_factory.CreateTypography().ok().and_then(|typo| {
                typo.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                })
                .ok()
                .map(|_| typo)
            });

            let base_sz = cfg.font_size.clamp(10.0, 18.0);
            let fmt_title = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                base_sz,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            let fmt_sub = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_REGULAR,
                (base_sz - 1.5).max(10.0),
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            let fmt_small = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_MEDIUM,
                (base_sz - 2.2).max(9.5),
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            let fmt_center = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                (base_sz - 1.0).max(10.0),
                DWRITE_TEXT_ALIGNMENT_CENTER,
            )?;
            let fmt_timer_lg = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_BOLD,
                21.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            )?;
            let fmt_metric_lg = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_BOLD,
                16.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            let fmt_right = make_text_format(
                &dev.dwrite_factory,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                (base_sz - 2.6).max(9.2),
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            )?;

            Ok(Self {
                d2d_factory: dev.d2d_factory.clone(),
                dwrite_factory: dev.dwrite_factory.clone(),
                tabular_typo,
                brush,
                round_stroke,
                dash_stroke,
                fmt_title,
                fmt_sub,
                fmt_small,
                fmt_center,
                fmt_timer_lg,
                fmt_metric_lg,
                fmt_right,
                art_hash: 0,
                art_bitmap: None,
                art_size: (0, 0),
                art_accent: None,
                src_icon_hash: 0,
                src_icon_bitmap: None,
                src_icon_size: (0, 0),
                shelf_bitmaps: HashMap::new(),
                launcher_bitmaps: HashMap::new(),
                notif_icon_hash: 0,
                notif_icon_bitmap: None,
                media_position_ms: 0,
                media_times: RefCell::default(),
            })
        }
    }

    fn sync_shelf_bitmaps(&mut self, dev: &mut RenderDevice, activity: &ActivityManager) {
        if activity.file_tray.is_empty() {
            if !self.shelf_bitmaps.is_empty() {
                self.shelf_bitmaps.clear();
            }
            return;
        }
        self.shelf_bitmaps
            .retain(|h, _| activity.file_tray.items.iter().any(|it| it.thumb_hash == *h));
        let off = activity.file_tray.clamped_offset();
        let cap = activity.file_tray.visible_capacity();
        for it in activity.file_tray.items.iter().skip(off).take(cap) {
            if self.shelf_bitmaps.contains_key(&it.thumb_hash) {
                continue;
            }
            if let Some(ref bgra) = it.thumb_bgra {
                let (w, h) = it.thumb_size;
                if w > 0 && h > 0 && bgra.len() >= (w * h * 4) as usize {
                    unsafe {
                        if let Ok(rt) = dev.d2d_context.cast::<ID2D1RenderTarget>() {
                            let props = D2D1_BITMAP_PROPERTIES {
                                pixelFormat: D2D1_PIXEL_FORMAT {
                                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                                },
                                dpiX: 96.0,
                                dpiY: 96.0,
                            };
                            if let Ok(bmp) = rt.CreateBitmap(
                                D2D_SIZE_U { width: w, height: h },
                                Some(bgra.as_ptr().cast()),
                                w * 4,
                                &props,
                            ) {
                                if self.shelf_bitmaps.len() >= 24 {
                                    if let Some(&k) = self.shelf_bitmaps.keys().next() {
                                        self.shelf_bitmaps.remove(&k);
                                    }
                                }
                                self.shelf_bitmaps.insert(it.thumb_hash, (bmp, (w, h)));
                            }
                        }
                    }
                }
            }
        }
    }

    fn sync_launcher_bitmaps(&mut self, dev: &mut RenderDevice, activity: &ActivityManager) {
        let launcher_active = activity.expanded
            && activity.active_tab == ActivityKind::Productivity
            && activity.hub.active_tool == Some(crate::core::config::ToolId::Launcher);
        if !launcher_active {
            if !self.launcher_bitmaps.is_empty() {
                self.launcher_bitmaps.clear();
            }
            return;
        }
        let Some(ref l) = activity.hub.launcher else {
            return;
        };
        for app in l.filtered().into_iter().take(12) {
            if self.launcher_bitmaps.contains_key(&app.icon_hash) {
                continue;
            }
            if let Some(ref bgra) = app.icon_bgra {
                let (w, h) = app.icon_size;
                if w > 0 && h > 0 && bgra.len() >= (w * h * 4) as usize {
                    unsafe {
                        if let Ok(rt) = dev.d2d_context.cast::<ID2D1RenderTarget>() {
                            let props = D2D1_BITMAP_PROPERTIES {
                                pixelFormat: D2D1_PIXEL_FORMAT {
                                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                                },
                                dpiX: 96.0,
                                dpiY: 96.0,
                            };
                            if let Ok(bmp) = rt.CreateBitmap(
                                D2D_SIZE_U { width: w, height: h },
                                Some(bgra.as_ptr().cast()),
                                w * 4,
                                &props,
                            ) {
                                self.launcher_bitmaps.insert(app.icon_hash, bmp);
                            }
                        }
                    }
                }
            }
        }
    }

    fn sync_notif_icon(&mut self, dev: &mut RenderDevice, activity: &ActivityManager) {
        let Some(ref n) = activity.notification else {
            self.notif_icon_hash = 0;
            self.notif_icon_bitmap = None;
            return;
        };
        if n.icon_hash == 0 {
            self.notif_icon_hash = 0;
            self.notif_icon_bitmap = None;
            return;
        }
        if n.icon_hash == self.notif_icon_hash {
            return;
        }
        self.notif_icon_hash = n.icon_hash;
        self.notif_icon_bitmap = None;
        if let Some(ref bgra) = n.icon_bgra {
            let (w, h) = n.icon_size;
            if w > 0 && h > 0 && bgra.len() >= (w * h * 4) as usize {
                unsafe {
                    if let Ok(rt) = dev.d2d_context.cast::<ID2D1RenderTarget>() {
                        let props = D2D1_BITMAP_PROPERTIES {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                        };
                        if let Ok(bmp) = rt.CreateBitmap(
                            D2D_SIZE_U { width: w, height: h },
                            Some(bgra.as_ptr().cast()),
                            w * 4,
                            &props,
                        ) {
                            self.notif_icon_bitmap = Some(bmp);
                        }
                    }
                }
            }
        }
    }

    fn sync_artwork(&mut self, dev: &mut RenderDevice, activity: &ActivityManager) {
        if !activity.media.active {
            if self.art_bitmap.is_some() || self.art_accent.is_some() || self.src_icon_bitmap.is_some() {
                self.art_bitmap = None;
                self.art_hash = 0;
                self.art_size = (0, 0);
                self.art_accent = None;
                self.src_icon_bitmap = None;
                self.src_icon_hash = 0;
                self.src_icon_size = (0, 0);
            }
            return;
        }
        let icon_hash = activity.media.source_icon_hash;
        if icon_hash != self.src_icon_hash {
            self.src_icon_hash = icon_hash;
            self.src_icon_bitmap = None;
            self.src_icon_size = (0, 0);
            if let Some(ref bgra) = activity.media.source_icon_bgra {
                let (iw, ih) = activity.media.source_icon_size;
                if iw > 0 && ih > 0 && bgra.len() >= (iw * ih * 4) as usize {
                    unsafe {
                        if let Ok(rt) = dev.d2d_context.cast::<ID2D1RenderTarget>() {
                            let props = D2D1_BITMAP_PROPERTIES {
                                pixelFormat: D2D1_PIXEL_FORMAT {
                                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                                },
                                dpiX: 96.0,
                                dpiY: 96.0,
                            };
                            if let Ok(bmp) = rt.CreateBitmap(
                                D2D_SIZE_U { width: iw, height: ih },
                                Some(bgra.as_ptr().cast()),
                                iw * 4,
                                &props,
                            ) {
                                self.src_icon_bitmap = Some(bmp);
                                self.src_icon_size = (iw, ih);
                            }
                        }
                    }
                }
            }
        }
        let hash = activity.media.artwork_hash;
        if hash == self.art_hash {
            return;
        }
        self.art_hash = hash;
        self.art_bitmap = None;
        self.art_size = (0, 0);
        self.art_accent = None;
        if let Some(ref bytes) = activity.media.artwork_bytes {
            if !bytes.is_empty() {
                let ctx = dev.d2d_context.clone();
                if let Ok(wic) = dev.ensure_wic() {
                    if let Ok((bmp, sz, accent)) = unsafe { decode_wic_bitmap_and_accent(&ctx, wic, bytes) } {
                        self.art_bitmap = Some(bmp);
                        self.art_size = sz;
                        self.art_accent = accent;
                    }
                }
            }
        }
    }

    pub fn paint(
        &mut self,
        dev: &mut RenderDevice,
        cfg: &Config,
        anim: &mut AnimationEngine,
        activity: &ActivityManager,
        media_position_ms: u64,
        canvas_w_dip: f32,
        hit_regions: &mut Vec<HitRegion>,
        mut glass: Option<(&mut LiquidGlassEngine, (i32, i32), ResolvedQualityTier)>,
    ) -> Result<(CapsuleRect, Option<CapsuleRect>)> {
        hit_regions.clear();
        self.media_position_ms = media_position_ms;
        self.sync_artwork(dev, activity);
        self.sync_shelf_bitmaps(dev, activity);
        self.sync_notif_icon(dev, activity);
        self.sync_launcher_bitmaps(dev, activity);

        let effective_accent = activity.context_accent(cfg).or_else(|| {
            if cfg.modules.media && activity.media.active {
                self.art_accent
            } else {
                None
            }
        });
        let target_rgb = effective_accent.unwrap_or(cfg.accent_color);
        anim.ambient_r.set_target(target_rgb[0] as f32);
        anim.ambient_g.set_target(target_rgb[1] as f32);
        anim.ambient_b.set_target(target_rgb[2] as f32);
        let smooth_rgb = [
            anim.ambient_r.value.clamp(0.0, 255.0) as u8,
            anim.ambient_g.value.clamp(0.0, 255.0) as u8,
            anim.ambient_b.value.clamp(0.0, 255.0) as u8,
        ];
        let tokens = ThemeTokens::from_config(cfg, Some(smooth_rgb));
        let scale = anim.hover_scale.value;
        let sq = anim.squeeze.value.clamp(0.86, 1.16);
        let main_w = anim.width.value * scale * sq;
        let main_h = (anim.height.value * scale) / sq.sqrt();
        let main_r = anim.radius.value * scale;

        let drop_on = anim.droplet_opacity.value > 0.02 && anim.droplet_width.value > 4.0;
        let drop_w = if drop_on { anim.droplet_width.value * scale } else { 0.0 };
        let drop_h = anim.droplet_height.value * scale;
        let drop_gap = anim.droplet_gap.value;

        let total_w = if drop_on {
            (main_w + drop_gap.max(-drop_w) + drop_w).max(main_w)
        } else {
            main_w
        };
        let start_x = ((canvas_w_dip - total_w) * 0.5).max(8.0);
        let top_y = anim.offset_y.value.max(0.0);

        let main_rect = CapsuleRect {
            x: start_x,
            y: top_y,
            w: main_w,
            h: main_h,
            radius: main_r,
        };

        let drop_max_r = (drop_h * 0.5).max(1.0);
        let drop_rect = if drop_on {
            Some(CapsuleRect {
                x: main_rect.x + main_rect.w + drop_gap,
                y: main_rect.y + (main_rect.h - drop_h) * 0.5,
                w: drop_w,
                h: drop_h,
                radius: (drop_max_r * cfg.corner_curvature).clamp(1.0_f32.min(drop_max_r), drop_max_r),
            })
        } else {
            None
        };

        let ctx = &dev.d2d_context;
        let alpha_mul = anim.opacity.value.clamp(0.0, 1.0);
        let glass_shell_alpha = alpha_mul * cfg.opacity.clamp(0.15, 1.0);

        let show_ambient = (activity.media.active
            || activity.timer.is_compact_active()
            || (anim.state == IslandState::Expanded && activity.active_tab == ActivityKind::Timer))
            && matches!(
                anim.state,
                IslandState::Expanded
                    | IslandState::Compact
                    | IslandState::Split
                    | IslandState::Peek
            );

        let mut glass_bmp: Option<ID2D1Bitmap> = None;
        let skip_optical = cfg.background_style == BackgroundStyle::PureBlack
            || cfg.island_glass.preset == crate::core::config::GlassMaterialPreset::PureBlack
            || cfg.ultra_low_resource;
        if !skip_optical {
            if let Some((engine, origin_px, tier)) = glass.as_mut() {
                let edge_mode = if matches!(anim.state, IslandState::Peek) || anim.peek_t.value > 0.5 {
                    if matches!(cfg.island_glass.geometry_style, crate::core::config::GeometryStyle::EdgeConnected) {
                        GlassEdgeMode::TopNotch
                    } else {
                        GlassEdgeMode::Floating
                    }
                } else {
                    LiquidGlassEngine::resolve_island_edge_mode(&cfg.island_glass, main_rect.y)
                };
                let amb_alpha = if !show_ambient {
                    0.0
                } else if matches!(
                    cfg.island_glass.preset,
                    crate::core::config::GlassMaterialPreset::ClearLiquidGlass
                        | crate::core::config::GlassMaterialPreset::CrystalGlass
                ) {
                    0.03
                } else {
                    0.08
                };
                let req = GlassDrawRequest {
                    main_rect,
                    drop_rect,
                    edge_mode,
                    meniscus: anim.meniscus.value,
                    alpha_mul: glass_shell_alpha,
                    accent_rgb: smooth_rgb,
                    hover_sheen_x: anim.hover_sheen_x.value,
                    screen_origin_px: *origin_px,
                    canvas_px: (dev.width_px, dev.height_px),
                    scale: dev.dpi / 96.0,
                    profile: cfg.island_glass.clone(),
                    tier: *tier,
                    ambient_tint_alpha: amb_alpha,
                    self_occlude: cfg.screenshot_visibility != crate::core::config::ScreenshotVisibilityMode::HideIsland,
                    debug_raw_backdrop: cfg.debug_show_raw_backdrop,
                };
                if let Ok(bmp) = engine.render_to_d2d_bitmap(dev, 0, &req) {
                    glass_bmp = Some(bmp);
                }
            }
        }
        let optical_ok = glass_bmp.is_some();

        unsafe {
            ctx.BeginDraw();
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            if let Some(ref gbmp) = glass_bmp {
                let s = (dev.dpi / 96.0).max(1.0);
                let canvas_h_dip = dev.height_px as f32 / s;
                let dst = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: canvas_w_dip,
                    bottom: canvas_h_dip,
                };
                ctx.DrawBitmap(gbmp, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }

            if alpha_mul > 0.01 {
                // Unified seamless liquid geometry (used for morph clipping and fallback fill)
                let liquid_geom_opt: Option<ID2D1Geometry> = build_unified_liquid_shape(
                    &dev.d2d_factory,
                    &main_rect,
                    drop_rect.as_ref(),
                    anim.meniscus.value,
                )
                .ok()
                .map(|g| g.into());

                if !optical_ok {
                    self.draw_shadow(ctx, &main_rect, alpha_mul);
                    if let Some(ref dr) = drop_rect {
                        self.draw_shadow(ctx, dr, alpha_mul * anim.droplet_opacity.value);
                    }

                    if let Some(ref liquid_geom) = liquid_geom_opt {
                        if let Ok(grad) = make_vertical_gradient(
                            ctx,
                            0.0,
                            main_rect.y + main_rect.h,
                            mul_alpha(tokens.surface_top, alpha_mul),
                            mul_alpha(tokens.surface_bottom, alpha_mul),
                        ) {
                            ctx.FillGeometry(liquid_geom, &grad, None);
                        } else {
                            self.brush.SetColor(&mul_alpha(tokens.surface_bottom, alpha_mul));
                            ctx.FillGeometry(liquid_geom, &self.brush, None);
                        }

                        if show_ambient {
                            let mut amb_top = tokens.accent;
                            amb_top.a = 0.16 * alpha_mul;
                            let mut amb_bot = tokens.accent;
                            amb_bot.a = 0.015 * alpha_mul;
                            if let Ok(amb_grad) = make_vertical_gradient(
                                ctx,
                                main_rect.y,
                                main_rect.y + main_rect.h,
                                amb_top,
                                amb_bot,
                            ) {
                                ctx.FillGeometry(liquid_geom, &amb_grad, None);
                            }
                        }

                        if main_rect.w > 40.0 && main_rect.h > 20.0 {
                            let sheen_shift = (anim.hover_sheen_x.value - 0.5) * 0.04;
                            if let Ok(spec) = make_vertical_gradient(
                                ctx,
                                main_rect.y,
                                main_rect.y + (main_rect.h * (0.40 + sheen_shift)).min(48.0),
                                rgba(255, 255, 255, 0.08 * alpha_mul),
                                rgba(255, 255, 255, 0.0),
                            ) {
                                ctx.FillGeometry(liquid_geom, &spec, None);
                            }
                        }

                        if let Ok(rim_grad) = make_vertical_gradient(
                            ctx,
                            main_rect.y,
                            main_rect.y + main_rect.h,
                            mul_alpha(tokens.rim_top, alpha_mul),
                            mul_alpha(tokens.rim_bottom, alpha_mul),
                        ) {
                            ctx.DrawGeometry(liquid_geom, &rim_grad, 1.05, None);
                        }
                    } else {
                        self.draw_capsule_shell(ctx, &main_rect, &tokens, alpha_mul);
                        if let Some(ref dr) = drop_rect {
                            self.draw_capsule_shell(ctx, dr, &tokens, alpha_mul * anim.droplet_opacity.value);
                        }
                    }
                }

                // 5. Content inside main & droplet (kept sharp and unaffected by glass shell transparency)
                let content_alpha = alpha_mul
                    * anim.content_fade.value.clamp(0.0, 1.0)
                    * cfg.island_glass.foreground_opacity.clamp(0.25, 1.0);
                let (resolved_state, primary_kind, split_kind) = activity.resolve_layout(cfg);
                let et = anim.expand_t.value.clamp(0.0, 1.0);
                let pk = anim.peek_t.value.clamp(0.0, 1.0);
                let dismiss_t = anim.notif_dismiss_t.value.clamp(0.0, 1.0);
                let notif_contracting = activity.dismissing_notification.is_some() && dismiss_t > 0.02;
                let is_morphing_shape = !anim.width.is_settled()
                    || !anim.height.is_settled()
                    || (et > 0.005 && et < 0.995)
                    || (pk > 0.005 && pk < 0.995)
                    || notif_contracting;

                let pushed_capsule_clip = if is_morphing_shape {
                    if let Some(ref geom) = liquid_geom_opt {
                        let pad_b = 4.0;
                        let bounds = D2D_RECT_F {
                            left: (main_rect.x - pad_b).max(0.0),
                            top: (main_rect.y - pad_b).max(0.0),
                            right: main_rect.x + main_rect.w + drop_w + drop_gap.max(0.0) + pad_b,
                            bottom: main_rect.y + main_rect.h + pad_b,
                        };
                        let layer_params = D2D1_LAYER_PARAMETERS1 {
                            contentBounds: bounds,
                            geometricMask: std::mem::ManuallyDrop::new(Some(geom.clone())),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: windows::Foundation::Numerics::Matrix3x2::identity(),
                            opacity: 1.0,
                            opacityBrush: std::mem::ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                        };
                        ctx.PushLayer(&layer_params, None);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };

                let media_shared_morph = et > 0.005
                    && et < 0.995
                    && activity.media.active
                    && primary_kind == ActivityKind::Media
                    && activity.active_tab == ActivityKind::Media
                    && matches!(
                        resolved_state,
                        IslandState::Compact | IslandState::Split | IslandState::Expanded
                    );
                let timer_shared_morph = et > 0.005
                    && et < 0.995
                    && activity.timer.is_compact_active()
                    && primary_kind == ActivityKind::Timer
                    && activity.active_tab == ActivityKind::Timer
                    && matches!(
                        resolved_state,
                        IslandState::Compact | IslandState::Split | IslandState::Expanded
                    );

                if media_shared_morph {
                    self.draw_media_morph(
                        ctx,
                        &main_rect,
                        activity,
                        cfg,
                        anim,
                        &tokens,
                        content_alpha,
                        et,
                        resolved_state == IslandState::Expanded,
                        hit_regions,
                    );
                    if resolved_state == IslandState::Split {
                        if let (Some(ref dr), Some(sk)) = (&drop_rect, split_kind) {
                            self.draw_droplet_content(
                                ctx,
                                dr,
                                sk,
                                activity,
                                cfg,
                                anim,
                                &tokens,
                                alpha_mul * anim.droplet_opacity.value,
                            );
                        }
                    }
                } else if timer_shared_morph {
                    self.draw_timer_morph(
                        ctx,
                        &main_rect,
                        activity,
                        cfg,
                        anim,
                        &tokens,
                        content_alpha,
                        et,
                        resolved_state == IslandState::Expanded,
                        hit_regions,
                    );
                    if resolved_state == IslandState::Split {
                        if let (Some(ref dr), Some(sk)) = (&drop_rect, split_kind) {
                            self.draw_droplet_content(
                                ctx,
                                dr,
                                sk,
                                activity,
                                cfg,
                                anim,
                                &tokens,
                                alpha_mul * anim.droplet_opacity.value,
                            );
                        }
                    }
                } else {
                    if let (true, Some(ref dnotif)) = (
                        notif_contracting && resolved_state != IslandState::Notification,
                        &activity.dismissing_notification,
                    ) {
                        let out_a = content_alpha * smoothstep01(dismiss_t);
                        if out_a > 0.02 {
                            let mut dummy_hits = Vec::new();
                            self.draw_notification_view(
                                ctx,
                                &main_rect,
                                dnotif,
                                activity,
                                anim,
                                &tokens,
                                out_a,
                                false,
                                &mut dummy_hits,
                            );
                        }
                    }
                    let underlying_mul = if notif_contracting && resolved_state != IslandState::Notification {
                        smoothstep01(1.0 - dismiss_t)
                    } else {
                        1.0
                    };
                    let u_alpha = content_alpha * underlying_mul;
                    match resolved_state {
                        IslandState::Peek => {
                            let peek_a = u_alpha * smoothstep01((pk - 0.15) / 0.85);
                            if peek_a > 0.02 {
                                self.draw_peek(ctx, &main_rect, activity, &tokens, peek_a);
                            }
                            if pk < 0.85 {
                                let c_fade = u_alpha * (1.0 - smoothstep01(pk / 0.65));
                                if c_fade > 0.02 {
                                    self.draw_compact(
                                        ctx,
                                        &main_rect,
                                        primary_kind,
                                        activity,
                                        cfg,
                                        anim,
                                        &tokens,
                                        c_fade,
                                        hit_regions,
                                    );
                                }
                            }
                        }
                        IslandState::Dormant => {
                            if u_alpha > 0.02 {
                                self.draw_dormant(ctx, &main_rect, &tokens, u_alpha);
                            }
                        }
                        IslandState::Compact | IslandState::Split => {
                            if pk > 0.02 {
                                let peek_a = u_alpha * smoothstep01((pk - 0.15) / 0.85);
                                if peek_a > 0.02 {
                                    self.draw_peek(ctx, &main_rect, activity, &tokens, peek_a);
                                }
                            }
                            let c_fade = u_alpha
                                * (1.0 - smoothstep01((et - 0.10) / 0.65))
                                * (1.0 - smoothstep01((pk - 0.10) / 0.60));
                            if c_fade > 0.02 {
                                self.draw_compact(
                                    ctx,
                                    &main_rect,
                                    primary_kind,
                                    activity,
                                    cfg,
                                    anim,
                                    &tokens,
                                    c_fade,
                                    hit_regions,
                                );
                            }
                            if et > 0.15 {
                                let e_fade = u_alpha * smoothstep01((et - 0.25) / 0.75);
                                if e_fade > 0.02 {
                                    let mut dummy_hits = Vec::new();
                                    self.draw_expanded(
                                        ctx,
                                        &main_rect,
                                        activity,
                                        cfg,
                                        anim,
                                        &tokens,
                                        e_fade,
                                        false,
                                        &mut dummy_hits,
                                    );
                                }
                            }
                            if let (Some(ref dr), Some(sk)) = (&drop_rect, split_kind) {
                                self.draw_droplet_content(
                                    ctx,
                                    dr,
                                    sk,
                                    activity,
                                    cfg,
                                    anim,
                                    &tokens,
                                    alpha_mul * anim.droplet_opacity.value * underlying_mul,
                                );
                            }
                        }
                        IslandState::Notification => {
                            self.draw_notification(ctx, &main_rect, activity, anim, &tokens, content_alpha, true, hit_regions);
                        }
                        IslandState::Expanded => {
                            self.draw_expanded(
                                ctx,
                                &main_rect,
                                activity,
                                cfg,
                                anim,
                                &tokens,
                                u_alpha,
                                true,
                                hit_regions,
                            );
                        }
                        IslandState::Hidden => {}
                    }
                }

                if pushed_capsule_clip {
                    ctx.PopLayer();
                }
            }

            ctx.EndDraw(None, None)?;
        }

        Ok((main_rect, drop_rect))
    }

    unsafe fn draw_shadow(&self, ctx: &ID2D1DeviceContext, cap: &CapsuleRect, alpha: f32) {
        for (expand, a) in [(5.0f32, 0.08f32), (2.2f32, 0.14f32)] {
            let rr = CapsuleRect {
                x: cap.x - expand * 0.5,
                y: cap.y + expand * 0.45,
                w: cap.w + expand,
                h: cap.h + expand,
                radius: cap.radius + expand * 0.5,
            };
            self.brush.SetColor(&rgba(0, 0, 0, a * alpha));
            ctx.FillRoundedRectangle(&rr.to_d2d_rounded(), &self.brush);
        }
    }

    unsafe fn draw_capsule_shell(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let rr = cap.to_d2d_rounded();
        if let Ok(grad) = make_vertical_gradient(
            ctx,
            cap.y,
            cap.y + cap.h,
            mul_alpha(tokens.surface_top, alpha),
            mul_alpha(tokens.surface_bottom, alpha),
        ) {
            ctx.FillRoundedRectangle(&rr, &grad);
        } else {
            self.brush.SetColor(&mul_alpha(tokens.surface_bottom, alpha));
            ctx.FillRoundedRectangle(&rr, &self.brush);
        }

        // Subtle inner rim highlight
        let inset = CapsuleRect {
            x: cap.x + 0.6,
            y: cap.y + 0.6,
            w: (cap.w - 1.2).max(1.0),
            h: (cap.h - 1.2).max(1.0),
            radius: (cap.radius - 0.6).max(0.0),
        };
        if let Ok(rim_grad) = make_vertical_gradient(
            ctx,
            inset.y,
            inset.y + inset.h,
            mul_alpha(tokens.rim_top, alpha),
            mul_alpha(tokens.rim_bottom, alpha),
        ) {
            ctx.DrawRoundedRectangle(&inset.to_d2d_rounded(), &rim_grad, 1.0, None);
        }
    }

    unsafe fn draw_peek(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let bar_w = (cap.w * 0.28).clamp(14.0, 28.0);
        let bar_h = 2.0;
        let bx = cap.x + (cap.w - bar_w) * 0.5;
        let by = (cap.y + cap.h - 3.6).max(cap.y + 1.0);
        let col = if activity.media.active || activity.timer.is_compact_active() {
            mul_alpha(tokens.accent, 0.85 * alpha)
        } else {
            rgba(255, 255, 255, 0.34 * alpha)
        };
        self.brush.SetColor(&col);
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bx,
                    top: by,
                    right: bx + bar_w,
                    bottom: by + bar_h,
                },
                radiusX: 1.0,
                radiusY: 1.0,
            },
            &self.brush,
        );
    }

    unsafe fn draw_dormant(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let cy = cap.y + cap.h * 0.5;
        let dot_x = cap.x + cap.w - 14.0;
        self.brush.SetColor(&mul_alpha(tokens.accent, alpha * 0.75));
        ctx.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: dot_x, y: cy },
                radiusX: 2.8,
                radiusY: 2.8,
            },
            &self.brush,
        );
    }

    unsafe fn draw_compact(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        kind: ActivityKind,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        hits: &mut Vec<HitRegion>,
    ) {
        let cy = cap.y + cap.h * 0.5;
        match kind {
            ActivityKind::Media => {
                let row_cy = cy - 0.8;
                let art_sz = (cap.h - 15.0).clamp(18.0, 23.0);
                let art_x = cap.x + 8.0;
                let art_y = row_cy - art_sz * 0.5;
                self.draw_artwork_tile(ctx, art_x, art_y, art_sz, 6.0, tokens, alpha);

                let wave_right = cap.x + cap.w - 12.0;
                self.draw_waveform_bars(
                    ctx,
                    wave_right,
                    row_cy,
                    activity.media.active && activity.media.clock.is_playing(),
                    anim.waveform_phase,
                    9.0,
                    2.0,
                    tokens.accent,
                    alpha,
                );

                // Title with smooth edge-fade when overflowing
                let text_left = art_x + art_sz + 8.0;
                let text_right = (wave_right - 20.0).max(text_left + 20.0);
                let avail_w = (text_right - text_left).max(16.0);
                let title_w = self.measure_text_width(&self.fmt_title, &activity.media.title);
                let clip_rc = D2D_RECT_F {
                    left: text_left,
                    top: cap.y,
                    right: text_right,
                    bottom: cap.y + cap.h - 3.0,
                };
                if title_w > avail_w + 2.0 {
                    self.draw_faded_text(
                        ctx,
                        &self.fmt_title,
                        &activity.media.title,
                        D2D_RECT_F {
                            left: text_left,
                            top: clip_rc.top,
                            right: text_left + title_w + 20.0,
                            bottom: clip_rc.bottom,
                        },
                        clip_rc,
                        mul_alpha(tokens.text_primary, alpha),
                        false,
                        true,
                    );
                } else {
                    self.draw_text(
                        ctx,
                        &self.fmt_title,
                        &activity.media.title,
                        clip_rc,
                        mul_alpha(tokens.text_primary, alpha),
                    );
                }

                // Subtle playback progress indicator along the lower inner rim
                if activity.media.active {
                    self.draw_compact_progress(ctx, cap, activity, tokens, alpha);
                }
            }
            ActivityKind::Timer => {
                let [fr, fg, fb] = activity.timer.mode.accent_rgb();
                let focus_accent = rgba(fr, fg, fb, 1.0);
                let mins = activity.timer.seconds / 60;
                let secs = activity.timer.seconds % 60;
                let time_lbl = format!("{:02}:{:02}", mins, secs);
                let frac = anim.timer_progress.value.clamp(0.0, 1.0);
                let ring_cx = cap.x + 19.5;
                let ring_r = 10.5;
                self.draw_arc_ring(
                    ctx,
                    ring_cx,
                    cy,
                    ring_r,
                    2.4,
                    frac,
                    focus_accent,
                    alpha,
                    false,
                );
                // Tabular remaining time right of ring
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_title,
                    &time_lbl,
                    D2D_RECT_F {
                        left: cap.x + 36.0,
                        top: cap.y,
                        right: cap.x + 84.0,
                        bottom: cap.y + cap.h,
                    },
                    mul_alpha(tokens.text_primary, alpha),
                );
                // Session status label
                let status_str = if activity.timer.is_running() {
                    activity.timer.mode.compact_label()
                } else {
                    "Paused"
                };
                self.draw_text(
                    ctx,
                    &self.fmt_sub,
                    status_str,
                    D2D_RECT_F {
                        left: cap.x + 84.0,
                        top: cap.y,
                        right: cap.x + cap.w - 36.0,
                        bottom: cap.y + cap.h,
                    },
                    mul_alpha(
                        if activity.timer.is_running() { focus_accent } else { tokens.text_secondary },
                        alpha * 0.92,
                    ),
                );
                // Compact circular Play/Pause control on right
                let play_r = 11.0;
                let play_cx = cap.x + cap.w - 19.0;
                let play_scale = self.ctrl_scale(activity, anim, HitAction::TimerToggle);
                let hovered = activity.hovered_action == Some(HitAction::TimerToggle);
                self.brush.SetColor(&rgba(255, 255, 255, if hovered { 0.20 } else { 0.11 } * alpha));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: play_cx, y: cy },
                        radiusX: play_r * play_scale,
                        radiusY: play_r * play_scale,
                    },
                    &self.brush,
                );
                self.brush.SetColor(&mul_alpha(focus_accent, 0.35 * alpha));
                ctx.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: play_cx, y: cy },
                        radiusX: play_r * play_scale,
                        radiusY: play_r * play_scale,
                    },
                    &self.brush,
                    0.9,
                    None,
                );
                self.draw_play_pause_morph(
                    ctx,
                    play_cx,
                    cy,
                    3.8 * play_scale,
                    anim.timer_play_morph.value,
                    mul_alpha(tokens.text_primary, alpha),
                );
                hits.push(HitRegion {
                    x: play_cx - play_r - 2.0,
                    y: cy - play_r - 2.0,
                    w: (play_r + 2.0) * 2.0,
                    h: (play_r + 2.0) * 2.0,
                    action: HitAction::TimerToggle,
                });
            }
            ActivityKind::SysMon => {
                let cpu_v = anim.sys_cpu_smooth.value;
                let cpu_col = temp_accent_with_caps(
                    rgba(56, 189, 248, 1.0),
                    activity.sysmon.cpu_temp_c,
                    cfg.sysmon.warn_temp_c,
                    cfg.sysmon.crit_temp_c,
                );
                let ring_cx = cap.x + 19.0;
                let ring_cy = cap.y + cap.h * 0.5;
                self.draw_arc_ring(
                    ctx,
                    ring_cx,
                    ring_cy,
                    9.5,
                    2.2,
                    (cpu_v / 100.0).clamp(0.0, 1.0),
                    cpu_col,
                    alpha,
                    false,
                );
                self.brush.SetColor(&mul_alpha(cpu_col, alpha));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: ring_cx, y: ring_cy },
                        radiusX: 2.0,
                        radiusY: 2.0,
                    },
                    &self.brush,
                );
                let txt = format_compact_sysmon(&activity.sysmon, &cfg.sysmon.compact_metrics, anim);
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_small,
                    &txt,
                    D2D_RECT_F {
                        left: cap.x + 34.0,
                        top: cap.y,
                        right: cap.x + cap.w - 10.0,
                        bottom: cap.y + cap.h,
                    },
                    mul_alpha(tokens.text_primary, alpha),
                );
            }
            ActivityKind::FileTray => {
                let count = activity.file_tray.len();
                let stack_t = anim.shelf_stack.value.clamp(0.0, 1.0);
                let fan = 2.0 * stack_t;
                // Layered mini stacked cards on left
                let card_x = cap.x + 12.0;
                let card_y = cy - 7.5;
                let layers = count.clamp(1, 3);
                for layer in (0..layers).rev() {
                    let off = layer as f32 * (1.8 + fan);
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: card_x + off,
                            top: card_y - off * 0.5,
                            right: card_x + 13.0 + off,
                            bottom: card_y + 15.0 - off * 0.5,
                        },
                        radiusX: 3.5,
                        radiusY: 3.5,
                    };
                    let fill_a = (0.14 + (layers - layer) as f32 * 0.08) * alpha;
                    self.brush.SetColor(&mul_alpha(tokens.accent, fill_a));
                    ctx.FillRoundedRectangle(&rr, &self.brush);
                    self.brush.SetColor(&rgba(255, 255, 255, 0.28 * alpha));
                    ctx.DrawRoundedRectangle(&rr, &self.brush, 0.9, None);
                }

                let text_l = card_x + 22.0;
                let badge_w = 24.0;
                let text_r = (cap.x + cap.w - badge_w - 14.0).max(text_l + 30.0);
                let lead = activity
                    .file_tray
                    .items
                    .first()
                    .map(|i| i.name.as_str())
                    .unwrap_or("File Shelf");
                let lead_w = self.measure_text_width(&self.fmt_title, lead);
                let clip_rc = D2D_RECT_F {
                    left: text_l,
                    top: cap.y,
                    right: text_r,
                    bottom: cap.y + cap.h,
                };
                if lead_w > (text_r - text_l) + 2.0 {
                    self.draw_faded_text(
                        ctx,
                        &self.fmt_title,
                        lead,
                        D2D_RECT_F {
                            left: text_l,
                            top: cap.y,
                            right: text_l + lead_w + 18.0,
                            bottom: cap.y + cap.h,
                        },
                        clip_rc,
                        mul_alpha(tokens.text_primary, alpha),
                        false,
                        true,
                    );
                } else {
                    self.draw_text(
                        ctx,
                        &self.fmt_title,
                        lead,
                        clip_rc,
                        mul_alpha(tokens.text_primary, alpha),
                    );
                }

                // Count pill on right
                let pill_x = cap.x + cap.w - badge_w - 10.0;
                let pill_y = cy - 9.0;
                self.brush.SetColor(&mul_alpha(tokens.accent, 0.26 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: pill_x,
                            top: pill_y,
                            right: pill_x + badge_w,
                            bottom: pill_y + 18.0,
                        },
                        radiusX: 9.0,
                        radiusY: 9.0,
                    },
                    &self.brush,
                );
                let cnt_lbl = format!("{}", count);
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_center,
                    &cnt_lbl,
                    D2D_RECT_F {
                        left: pill_x,
                        top: pill_y,
                        right: pill_x + badge_w,
                        bottom: pill_y + 18.0,
                    },
                    mul_alpha(tokens.text_primary, alpha),
                );
            }
            ActivityKind::Agents => {
                self.draw_compact_agents(ctx, cap, activity, tokens, alpha);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_droplet_content(
        &self,
        ctx: &ID2D1DeviceContext,
        dr: &CapsuleRect,
        kind: ActivityKind,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let cx = dr.x + dr.w * 0.5;
        let cy = dr.y + dr.h * 0.5;
        match kind {
            ActivityKind::Media => {
                self.draw_music_icon(ctx, cx, cy, 7.5, mul_alpha(tokens.accent, alpha));
            }
            ActivityKind::Timer => {
                let [fr, fg, fb] = activity.timer.mode.accent_rgb();
                let focus_accent = rgba(fr, fg, fb, 1.0);
                let frac = anim.timer_progress.value.clamp(0.0, 1.0);
                self.draw_arc_ring(ctx, cx, cy, 10.5, 2.3, frac, focus_accent, alpha, false);
            }
            ActivityKind::SysMon => {
                let frac = (anim.sys_cpu_smooth.value / 100.0).clamp(0.0, 1.0);
                let col = temp_accent_with_caps(
                    rgba(56, 189, 248, 1.0),
                    activity.sysmon.cpu_temp_c,
                    cfg.sysmon.warn_temp_c,
                    cfg.sysmon.crit_temp_c,
                );
                self.draw_arc_ring(ctx, cx, cy, 10.5, 2.3, frac, col, alpha, false);
                self.draw_cpu_icon(ctx, cx, cy, 3.6, mul_alpha(col, alpha));
            }
            ActivityKind::FileTray => {
                self.draw_stacked_cards_icon(ctx, cx, cy, 6.2, mul_alpha(tokens.accent, alpha));
            }
            ActivityKind::Agents => {
                let col = activity
                    .bridge_view
                    .primary_session()
                    .map(|s| {
                        let [r, g, b] = s.status.accent_rgb();
                        rgba(r, g, b, 1.0)
                    })
                    .unwrap_or(tokens.accent);
                draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Bot, cx, cy, 15.0, 1.7, mul_alpha(col, alpha));
            }
            _ => {
                self.brush.SetColor(&mul_alpha(tokens.accent, alpha));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: 4.5,
                        radiusY: 4.5,
                    },
                    &self.brush,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_notification(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let Some(ref notif) = activity.notification else {
            return;
        };
        self.draw_notification_view(ctx, cap, notif, activity, anim, tokens, alpha, push_hits, hits);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_notification_view(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        notif: &crate::activity::types::NotificationView,
        activity: &ActivityManager,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let cy = cap.y + cap.h * 0.5;
        let is_toast = notif.kind == SysNotifyKind::AppToast;
        let badge_color = match notif.kind {
            SysNotifyKind::Mute
            | SysNotifyKind::MicMute
            | SysNotifyKind::LowBattery
            | SysNotifyKind::ThermalWarning
            | SysNotifyKind::CameraActive => tokens.crimson,
            SysNotifyKind::Charging | SysNotifyKind::FocusComplete | SysNotifyKind::MicActive => {
                tokens.emerald
            }
            SysNotifyKind::Brightness | SysNotifyKind::Battery => tokens.amber,
            SysNotifyKind::UsbDevice | SysNotifyKind::Screenshot => rgba(168, 85, 247, 1.0),
            SysNotifyKind::DownloadProgress | SysNotifyKind::FileTransfer => rgba(99, 102, 241, 1.0),
            SysNotifyKind::Bluetooth
            | SysNotifyKind::AudioDevice
            | SysNotifyKind::Wifi
            | SysNotifyKind::Ethernet
            | SysNotifyKind::Internet
            | SysNotifyKind::Network => rgba(56, 189, 248, 1.0),
            _ => tokens.accent,
        };

        // Leading icon well / decoded app logo
        let icon_cx = cap.x + 27.0;
        let icon_cy = if is_toast { cap.y + 30.0 } else { cy };
        self.brush.SetColor(&mul_alpha(badge_color, alpha * 0.18));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: icon_cx - 15.0,
                    top: icon_cy - 15.0,
                    right: icon_cx + 15.0,
                    bottom: icon_cy + 15.0,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            },
            &self.brush,
        );
        self.brush.SetColor(&mul_alpha(badge_color, alpha * 0.35));
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: icon_cx - 15.0,
                    top: icon_cy - 15.0,
                    right: icon_cx + 15.0,
                    bottom: icon_cy + 15.0,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            },
            &self.brush,
            0.9,
            None,
        );

        if is_toast {
            if let Some(ref bmp) = self.notif_icon_bitmap {
                let dst = D2D_RECT_F {
                    left: icon_cx - 12.0,
                    top: icon_cy - 12.0,
                    right: icon_cx + 12.0,
                    bottom: icon_cy + 12.0,
                };
                ctx.DrawBitmap(
                    bmp,
                    Some(&dst),
                    alpha,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            } else {
                self.draw_smart_notify_icon(ctx, notif, anim, icon_cx, icon_cy, mul_alpha(badge_color, alpha));
            }
        } else {
            self.draw_smart_notify_icon(ctx, notif, anim, icon_cx, icon_cy, mul_alpha(badge_color, alpha));
        }

        // Grouped count / queue stack pill on top-right corner of icon well
        if notif.grouped_count > 1 {
            let bx = icon_cx + 7.0;
            let by = icon_cy - 15.0;
            self.brush.SetColor(&mul_alpha(badge_color, alpha * 0.95));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bx,
                        top: by,
                        right: bx + 16.0,
                        bottom: by + 13.0,
                    },
                    radiusX: 6.5,
                    radiusY: 6.5,
                },
                &self.brush,
            );
            let cnt_lbl = format!("{}", notif.grouped_count.min(99));
            self.draw_text(
                ctx,
                &self.fmt_small,
                &cnt_lbl,
                D2D_RECT_F {
                    left: bx,
                    top: by - 0.5,
                    right: bx + 16.0,
                    bottom: by + 13.0,
                },
                rgba(10, 14, 20, alpha),
            );
        }

        // Right-side widgets (progress bar OR toast action controls + dismiss)
        let mut text_right = cap.x + cap.w - 14.0;
        let top_row_y = if is_toast { cap.y + 8.0 } else { cap.y + 7.0 };

        if is_toast {
            let dismiss_w = 22.0;
            let dx = cap.x + cap.w - 12.0 - dismiss_w;
            let dy = cap.y + 9.0;
            let d_hov = activity.hovered_action == Some(HitAction::NotificationDismiss);
            self.draw_glass_icon_chip(ctx, dx, dy, dismiss_w, 22.0, d_hov, false, tokens, alpha);
            self.draw_close_icon(ctx, dx + 11.0, dy + 11.0, 3.8, mul_alpha(tokens.text_secondary, alpha));
            if push_hits {
                hits.push(HitRegion { x: dx, y: dy, w: dismiss_w, h: 22.0, action: HitAction::NotificationDismiss });
            }

            let priv_w = 22.0;
            let px = dx - priv_w - 4.0;
            let p_hov = activity.hovered_action == Some(HitAction::NotificationTogglePrivacy);
            self.draw_glass_icon_chip(ctx, px, dy, priv_w, 22.0, p_hov, notif.privacy_masked, tokens, alpha);
            // Eye / shield dot indicator inside privacy toggle
            self.brush.SetColor(&if notif.privacy_masked {
                mul_alpha(tokens.accent, alpha)
            } else {
                mul_alpha(tokens.text_secondary, alpha)
            });
            ctx.DrawEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: px + 11.0, y: dy + 11.0 }, radiusX: 5.0, radiusY: 3.2 },
                &self.brush,
                1.1,
                None,
            );
            ctx.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: px + 11.0, y: dy + 11.0 }, radiusX: 1.6, radiusY: 1.6 },
                &self.brush,
            );
            if push_hits {
                hits.push(HitRegion { x: px, y: dy, w: priv_w, h: 22.0, action: HitAction::NotificationTogglePrivacy });
            }

            if notif.app_id.as_ref().map(|s| !s.is_empty()).unwrap_or(false)
                || notif.launch_target.as_ref().map(|s| !s.is_empty()).unwrap_or(false)
            {
                let chip_lbl = match notif.launch_target.as_deref() {
                    Some("__xflot_update_install__") => "Update",
                    Some("__xflot_update_apply__") => "Install",
                    Some("__xflot_update_cancel__") => "Cancel",
                    _ => "Open",
                };
                let open_w = if chip_lbl.len() > 4 { 52.0 } else { 42.0 };
                let ox = cap.x + cap.w - 12.0 - open_w;
                let oy = cap.y + cap.h - 27.0;
                let o_hov = activity.hovered_action == Some(HitAction::NotificationOpen);
                self.draw_glass_chip(ctx, ox, oy, open_w, 19.0, chip_lbl, o_hov, chip_lbl != "Open", tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: ox, y: oy, w: open_w, h: 19.0, action: HitAction::NotificationOpen });
                }
            }
            text_right = px - 8.0;
        } else if notif.level.is_some() {
            let has_cancel = notif.launch_target.as_deref() == Some("__xflot_update_cancel__");
            let bw = 72.0;
            let cancel_w = if has_cancel { 50.0 } else { 0.0 };
            let bx = cap.x + cap.w - if has_cancel { 142.0 } else { 88.0 };
            let by = cy - 3.5;
            self.brush.SetColor(&mul_alpha(tokens.pill_ctrl_bg, alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bx,
                        top: by,
                        right: bx + bw,
                        bottom: by + 7.0,
                    },
                    radiusX: 3.5,
                    radiusY: 3.5,
                },
                &self.brush,
            );
            let smooth_lvl = anim.notif_level_smooth.value.clamp(0.0, 1.0);
            let fw = (bw * smooth_lvl).max(if smooth_lvl > 0.01 { 5.0 } else { 0.0 });
            if fw > 0.0 {
                self.brush.SetColor(&mul_alpha(badge_color, alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: bx,
                            top: by,
                            right: bx + fw,
                            bottom: by + 7.0,
                        },
                        radiusX: 3.5,
                        radiusY: 3.5,
                    },
                    &self.brush,
                );
            }
            if has_cancel {
                let cx_chip = cap.x + cap.w - 14.0 - cancel_w;
                let cy_chip = cy - 10.0;
                let c_hov = activity.hovered_action == Some(HitAction::NotificationOpen);
                self.draw_glass_chip(ctx, cx_chip, cy_chip, cancel_w, 20.0, "Cancel", c_hov, false, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: cx_chip, y: cy_chip, w: cancel_w, h: 20.0, action: HitAction::NotificationOpen });
                }
            }
            text_right = bx - 10.0;
        } else if !activity.notif_queue.is_empty() {
            let q_lbl = format!("+{}", activity.notif_queue.len());
            self.draw_glass_chip(
                ctx,
                cap.x + cap.w - 40.0,
                cy - 10.0,
                28.0,
                20.0,
                &q_lbl,
                false,
                true,
                tokens,
                alpha,
            );
            text_right = cap.x + cap.w - 46.0;
        }

        // Metadata header for AppToast (`App Name · HH:MM`)
        let text_left = cap.x + 50.0;
        if is_toast {
            let mut meta = notif.app_name.clone().unwrap_or_else(|| "Notification".to_string());
            if let Some(ref t) = notif.arrival_time {
                if !t.is_empty() {
                    meta.push_str(" · ");
                    meta.push_str(t);
                }
            }
            if !activity.notif_queue.is_empty() {
                meta.push_str(&format!(" · +{}", activity.notif_queue.len()));
            }
            self.draw_text(
                ctx,
                &self.fmt_small,
                &meta,
                D2D_RECT_F {
                    left: text_left,
                    top: top_row_y - 1.0,
                    right: text_right.max(text_left + 40.0),
                    bottom: top_row_y + 15.0,
                },
                mul_alpha(badge_color, alpha * 0.92),
            );
            self.draw_text(
                ctx,
                &self.fmt_title,
                &notif.title,
                D2D_RECT_F {
                    left: text_left,
                    top: top_row_y + 14.0,
                    right: text_right.max(text_left + 40.0),
                    bottom: top_row_y + 33.0,
                },
                mul_alpha(tokens.text_primary, alpha),
            );
            self.draw_text(
                ctx,
                &self.fmt_sub,
                &notif.subtitle,
                D2D_RECT_F {
                    left: text_left,
                    top: top_row_y + 32.0,
                    right: (cap.x + cap.w - 60.0).max(text_left + 40.0),
                    bottom: cap.y + cap.h - 6.0,
                },
                mul_alpha(tokens.text_secondary, alpha),
            );
        } else {
            self.draw_text(
                ctx,
                &self.fmt_title,
                &notif.title,
                D2D_RECT_F {
                    left: text_left,
                    top: cap.y + 7.0,
                    right: text_right.max(text_left + 40.0),
                    bottom: cap.y + 27.0,
                },
                mul_alpha(tokens.text_primary, alpha),
            );
            self.draw_text(
                ctx,
                &self.fmt_sub,
                &notif.subtitle,
                D2D_RECT_F {
                    left: text_left,
                    top: cap.y + 26.0,
                    right: text_right.max(text_left + 40.0),
                    bottom: cap.y + 45.0,
                },
                mul_alpha(tokens.text_secondary, alpha),
            );
        }

        // Smooth linear hardware-transformed auto-dismiss countdown fill along bottom edge (pauses on hover)
        let frac = notif.remaining_fraction(std::time::Instant::now());
        if frac > 0.004 && !notif.is_ongoing {
            let line_x0 = cap.x + cap.radius.max(12.0) * 0.75;
            let line_w = (cap.w - cap.radius.max(12.0) * 1.5).max(20.0);
            let line_y = cap.y + cap.h - 3.0;
            let track_rc = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: line_x0,
                    top: line_y,
                    right: line_x0 + line_w,
                    bottom: line_y + 2.0,
                },
                radiusX: 1.0,
                radiusY: 1.0,
            };
            self.brush.SetColor(&rgba(255, 255, 255, 0.09 * alpha));
            ctx.FillRoundedRectangle(&track_rc, &self.brush);

            let bar_alpha = if notif.paused_by_hover { 0.78 } else { 0.56 };
            self.brush.SetColor(&mul_alpha(badge_color, alpha * bar_alpha));
            let scale_x = frac.clamp(0.0, 1.0);
            let scale_mtx = windows::Foundation::Numerics::Matrix3x2 {
                M11: scale_x,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: line_x0 * (1.0 - scale_x),
                M32: 0.0,
            };
            ctx.SetTransform(&scale_mtx);
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: line_x0,
                        top: line_y,
                        right: line_x0 + line_w,
                        bottom: line_y + 2.0,
                    },
                    radiusX: 1.0,
                    radiusY: 1.0,
                },
                &self.brush,
            );
            ctx.SetTransform(&windows::Foundation::Numerics::Matrix3x2::identity());
        }
    }

    unsafe fn draw_smart_notify_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        notif: &crate::activity::types::NotificationView,
        anim: &AnimationEngine,
        cx: f32,
        cy: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        match notif.kind {
            SysNotifyKind::Volume | SysNotifyKind::Mute => {
                let muted = notif.kind == SysNotifyKind::Mute && !notif.state_flag;
                let lvl = anim.notif_level_smooth.value.clamp(0.0, 1.0);
                self.draw_speaker_icon(ctx, cx, cy, 8.5, lvl, muted, color);
            }
            SysNotifyKind::Brightness => {
                // Sun core + 8 radial rays morphing length slightly with level
                let lvl = anim.notif_level_smooth.value.clamp(0.0, 1.0);
                let core_r = 3.2 + 0.8 * lvl;
                ctx.FillEllipse(
                    &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: core_r, radiusY: core_r },
                    &self.brush,
                );
                let r_in = core_r + 2.1;
                let r_out = r_in + 1.8 + 1.4 * lvl;
                for i in 0..8 {
                    let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                    let (sa, ca) = ang.sin_cos();
                    ctx.DrawLine(
                        D2D_POINT_2F { x: cx + ca * r_in, y: cy + sa * r_in },
                        D2D_POINT_2F { x: cx + ca * r_out, y: cy + sa * r_out },
                        &self.brush,
                        1.4,
                        &self.round_stroke,
                    );
                }
            }
            SysNotifyKind::Battery | SysNotifyKind::LowBattery | SysNotifyKind::Charging => {
                let lvl = notif.level.unwrap_or(0.6).clamp(0.0, 1.0);
                let chg = notif.kind == SysNotifyKind::Charging && notif.state_flag;
                self.draw_battery_icon(ctx, cx + 1.0, cy, 8.5, lvl, chg, color);
            }
            SysNotifyKind::Bluetooth => {
                // Crisp Bluetooth rune
                let pts = [
                    (cx - 3.2, cy - 3.2, cx + 3.2, cy + 3.2),
                    (cx + 3.2, cy + 3.2, cx, cy + 6.5),
                    (cx, cy + 6.5, cx, cy - 6.5),
                    (cx, cy - 6.5, cx + 3.2, cy - 3.2),
                    (cx + 3.2, cy - 3.2, cx - 3.2, cy + 3.2),
                ];
                for (x0, y0, x1, y1) in pts {
                    ctx.DrawLine(
                        D2D_POINT_2F { x: x0, y: y0 },
                        D2D_POINT_2F { x: x1, y: y1 },
                        &self.brush,
                        1.4,
                        &self.round_stroke,
                    );
                }
            }
            SysNotifyKind::AudioDevice => {
                // Headphones headband + earcups
                for sgn in [-1.0f32, 1.0f32] {
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: cx + sgn * 5.0 - 2.0,
                                top: cy - 1.0,
                                right: cx + sgn * 5.0 + 2.0,
                                bottom: cy + 5.5,
                            },
                            radiusX: 1.5,
                            radiusY: 1.5,
                        },
                        &self.brush,
                    );
                }
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx - 5.2, y: cy + 1.0 },
                    D2D_POINT_2F { x: cx - 3.5, y: cy - 5.2 },
                    &self.brush,
                    1.5,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx - 3.5, y: cy - 5.2 },
                    D2D_POINT_2F { x: cx + 3.5, y: cy - 5.2 },
                    &self.brush,
                    1.5,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx + 3.5, y: cy - 5.2 },
                    D2D_POINT_2F { x: cx + 5.2, y: cy + 1.0 },
                    &self.brush,
                    1.5,
                    &self.round_stroke,
                );
            }
            SysNotifyKind::Wifi | SysNotifyKind::Internet | SysNotifyKind::Ethernet | SysNotifyKind::Network => {
                self.draw_net_icon(ctx, cx, cy, 8.5, color);
                if !notif.state_flag {
                    ctx.DrawLine(
                        D2D_POINT_2F { x: cx - 6.0, y: cy + 6.0 },
                        D2D_POINT_2F { x: cx + 6.0, y: cy - 6.0 },
                        &self.brush,
                        1.6,
                        &self.round_stroke,
                    );
                }
            }
            SysNotifyKind::UsbDevice => {
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy + 6.0 },
                    D2D_POINT_2F { x: cx, y: cy - 6.0 },
                    &self.brush,
                    1.5,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy + 1.5 },
                    D2D_POINT_2F { x: cx - 4.2, y: cy - 2.2 },
                    &self.brush,
                    1.3,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy + 2.5 },
                    D2D_POINT_2F { x: cx + 4.2, y: cy - 1.5 },
                    &self.brush,
                    1.3,
                    &self.round_stroke,
                );
                ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy + 6.0 }, radiusX: 2.0, radiusY: 2.0 }, &self.brush);
            }
            SysNotifyKind::CapsLock | SysNotifyKind::NumLock => {
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: cx - 6.5, top: cy - 6.5, right: cx + 6.5, bottom: cy + 6.5 },
                        radiusX: 3.0,
                        radiusY: 3.0,
                    },
                    &self.brush,
                    1.35,
                    None,
                );
                let txt = if notif.kind == SysNotifyKind::CapsLock { "A" } else { "1" };
                self.draw_text(
                    ctx,
                    &self.fmt_small,
                    txt,
                    D2D_RECT_F { left: cx - 6.0, top: cy - 6.5, right: cx + 6.0, bottom: cy + 6.5 },
                    color,
                );
            }
            SysNotifyKind::MicMute | SysNotifyKind::MicActive => {
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: cx - 2.8, top: cy - 6.5, right: cx + 2.8, bottom: cy + 1.5 },
                        radiusX: 2.8,
                        radiusY: 2.8,
                    },
                    &self.brush,
                    1.4,
                    None,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy + 2.2 },
                    D2D_POINT_2F { x: cx, y: cy + 6.5 },
                    &self.brush,
                    1.4,
                    &self.round_stroke,
                );
                if notif.kind == SysNotifyKind::MicMute && !notif.state_flag {
                    ctx.DrawLine(
                        D2D_POINT_2F { x: cx - 6.0, y: cy - 5.5 },
                        D2D_POINT_2F { x: cx + 6.0, y: cy + 5.5 },
                        &self.brush,
                        1.5,
                        &self.round_stroke,
                    );
                }
            }
            SysNotifyKind::CameraActive => {
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: cx - 6.5, top: cy - 4.5, right: cx + 4.0, bottom: cy + 4.5 },
                        radiusX: 2.5,
                        radiusY: 2.5,
                    },
                    &self.brush,
                    1.4,
                    None,
                );
                ctx.FillEllipse(
                    &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + 6.0, y: cy - 4.5 }, radiusX: 2.5, radiusY: 2.5 },
                    &self.brush,
                );
            }
            SysNotifyKind::DownloadProgress | SysNotifyKind::FileTransfer => {
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy - 6.0 },
                    D2D_POINT_2F { x: cx, y: cy + 3.0 },
                    &self.brush,
                    1.6,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx - 3.8, y: cy - 0.5 },
                    D2D_POINT_2F { x: cx, y: cy + 3.2 },
                    &self.brush,
                    1.6,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx + 3.8, y: cy - 0.5 },
                    D2D_POINT_2F { x: cx, y: cy + 3.2 },
                    &self.brush,
                    1.6,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx - 5.5, y: cy + 6.0 },
                    D2D_POINT_2F { x: cx + 5.5, y: cy + 6.0 },
                    &self.brush,
                    1.5,
                    &self.round_stroke,
                );
            }
            SysNotifyKind::Screenshot => {
                // Crisp camera viewfinder corners
                let r = 5.8;
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: cx - r, top: cy - r * 0.8, right: cx + r, bottom: cy + r * 0.8 },
                        radiusX: 2.2,
                        radiusY: 2.2,
                    },
                    &self.brush,
                    1.4,
                    None,
                );
                ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 2.2, radiusY: 2.2 }, &self.brush);
            }
            _ => {
                // Notification bell / alert indicator
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: cx - 4.5, top: cy - 5.5, right: cx + 4.5, bottom: cy + 3.5 },
                        radiusX: 4.5,
                        radiusY: 4.0,
                    },
                    &self.brush,
                    1.45,
                    None,
                );
                ctx.FillEllipse(
                    &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy + 5.8 }, radiusX: 1.8, radiusY: 1.8 },
                    &self.brush,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_expanded_tabs_and_gear(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) -> (f32, f32) {
        let tab_y = cap.y + 9.0;
        let nav_items: [(Option<ActivityKind>, HitAction, LucideIcon, &str); 8] = [
            (Some(ActivityKind::Media), HitAction::TabSelect(ActivityKind::Media), LucideIcon::Music2, "Media"),
            (Some(ActivityKind::Timer), HitAction::TabSelect(ActivityKind::Timer), LucideIcon::Timer, "Focus"),
            (Some(ActivityKind::SysMon), HitAction::TabSelect(ActivityKind::SysMon), LucideIcon::Activity, "System"),
            (Some(ActivityKind::FileTray), HitAction::TabSelect(ActivityKind::FileTray), LucideIcon::Layers, "Tray"),
            (Some(ActivityKind::Productivity), HitAction::TabSelect(ActivityKind::Productivity), LucideIcon::LayoutGrid, "Hub"),
            (Some(ActivityKind::Notifications), HitAction::TabSelect(ActivityKind::Notifications), LucideIcon::Bell, "Alerts"),
            (Some(ActivityKind::Agents), HitAction::TabSelect(ActivityKind::Agents), LucideIcon::Bot, "Agents"),
            (None, HitAction::OpenSettings, LucideIcon::Settings, "Prefs"),
        ];

        let with_text = cfg.hub.nav_display_mode == NavDisplayMode::IconsAndText;
        let bar_x = cap.x + pad;
        let bar_w = (cap.w - pad * 2.0).max(280.0);
        let th = 30.0;
        let bar_h = 34.0;
        let bar_y = tab_y - 2.0;

        // Full-width Liquid Glass Navigation Bar track with specular rim
        let bar_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: bar_x,
                top: bar_y,
                right: bar_x + bar_w,
                bottom: bar_y + bar_h,
            },
            radiusX: 17.0,
            radiusY: 17.0,
        };
        self.brush.SetColor(&mul_alpha(rgba(255, 255, 255, 0.032), alpha));
        ctx.FillRoundedRectangle(&bar_rr, &self.brush);
        self.brush.SetColor(&mul_alpha(rgba(255, 255, 255, 0.085), alpha));
        ctx.DrawRoundedRectangle(&bar_rr, &self.brush, 0.70, None);

        let inner_pad = 3.0;
        let slot_gap = 3.0;
        let inner_w = (bar_w - inner_pad * 2.0).max(240.0);
        let slot_w = (inner_w - slot_gap * 7.0) / 8.0;

        for (idx, (kind_opt, act, _, _)) in nav_items.iter().enumerate() {
            let sx = bar_x + inner_pad + idx as f32 * (slot_w + slot_gap);
            let rect = IndicatorRect {
                x: sx,
                y: tab_y,
                w: slot_w,
                h: th,
                radius: 14.0,
            };
            if kind_opt.map(|k| k == activity.active_tab).unwrap_or(false) {
                anim.tab_portal
                    .sync_or_select(idx, rect, cfg.reduced_motion, cfg.animation_speed);
            }
            if push_hits {
                hits.push(HitRegion {
                    x: sx,
                    y: bar_y,
                    w: slot_w,
                    h: bar_h,
                    action: *act,
                });
            }
        }

        // Portal selection indicator renders behind icons and never intercepts mouse input
        if let Some(frame) = anim.tab_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, alpha);
        }

        // Draw evenly distributed Lucide navigation icons with magnetic hover, press compression & focus ring
        for (idx, (kind_opt, act, icon, label)) in nav_items.iter().enumerate() {
            let sx = bar_x + inner_pad + idx as f32 * (slot_w + slot_gap);
            let selected = kind_opt.map(|k| activity.active_tab == k).unwrap_or(false);
            let hovered = activity.hovered_action == Some(*act);
            let pressed = activity.pressed_action == Some(*act);
            let kbd_focus = activity.nav_focus_idx == Some(idx);

            if hovered && !selected {
                self.brush.SetColor(&mul_alpha(rgba(255, 255, 255, 0.085), alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: sx + 1.0,
                            top: tab_y + 1.0,
                            right: sx + slot_w - 1.0,
                            bottom: tab_y + th - 1.0,
                        },
                        radiusX: 13.0,
                        radiusY: 13.0,
                    },
                    &self.brush,
                );
            }
            if kbd_focus {
                self.brush.SetColor(&mul_alpha(tokens.accent, alpha * 0.78));
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: sx + 1.0,
                            top: tab_y + 1.0,
                            right: sx + slot_w - 1.0,
                            bottom: tab_y + th - 1.0,
                        },
                        radiusX: 13.0,
                        radiusY: 13.0,
                    },
                    &self.brush,
                    1.2,
                    None,
                );
            }

            let icx = if with_text { sx + 16.0 } else { sx + slot_w * 0.5 };
            let icy = tab_y + th * 0.5 - if hovered && !selected { 0.8 } else { 0.0 };
            let icon_sz = if pressed {
                18.0
            } else if hovered || selected {
                20.8
            } else {
                19.6
            };
            let stroke_w = if selected { 1.85 } else { 1.65 };
            let col = if selected {
                tokens.text_primary
            } else if hovered {
                rgba(240, 246, 255, 0.94 * alpha)
            } else {
                mul_alpha(tokens.text_secondary, alpha * 0.88)
            };
            draw_lucide_icon(ctx, &self.brush, &self.round_stroke, *icon, icx, icy, icon_sz, stroke_w, col);

            if *kind_opt == Some(ActivityKind::Notifications)
                && (!activity.notif_history.is_empty() || !activity.notif_queue.is_empty())
            {
                self.brush.SetColor(&mul_alpha(rgba(251, 146, 60, 1.0), alpha));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: icx + 7.5, y: icy - 6.5 },
                        radiusX: 2.5,
                        radiusY: 2.5,
                    },
                    &self.brush,
                );
            }

            if with_text {
                self.draw_text(
                    ctx,
                    &self.fmt_small,
                    label,
                    D2D_RECT_F {
                        left: sx + 28.0,
                        top: tab_y,
                        right: sx + slot_w - 3.0,
                        bottom: tab_y + th,
                    },
                    col,
                );
            }
        }
        (tab_y, bar_x + bar_w)
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_media_morph(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        et: f32,
        is_expanding: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let pad = 14.0;
        let exp_a = alpha * smoothstep01((et - 0.25) / 0.75);
        let push_hits = is_expanding && et > 0.55;
        let (tab_y, gear_x) = if exp_a > 0.02 {
            self.draw_expanded_tabs_and_gear(
                ctx, cap, pad, activity, cfg, anim, tokens, exp_a, push_hits, hits,
            )
        } else {
            (cap.y + 10.0, cap.x + cap.w - pad - 24.0)
        };
        let body_y = tab_y + 33.0;
        self.draw_media_shared_body(
            ctx, cap, pad, tab_y, gear_x, body_y, activity, cfg, anim, tokens, alpha, et,
            push_hits, hits,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_timer_morph(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        et: f32,
        is_expanding: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let pad = 14.0;
        let exp_a = alpha * smoothstep01((et - 0.25) / 0.75);
        let push_hits = is_expanding && et > 0.55;
        let (tab_y, gear_x) = if exp_a > 0.02 {
            self.draw_expanded_tabs_and_gear(
                ctx, cap, pad, activity, cfg, anim, tokens, exp_a, push_hits, hits,
            )
        } else {
            (cap.y + 10.0, cap.x + cap.w - pad - 24.0)
        };
        let body_y = tab_y + 33.0;
        self.draw_timer_shared_body(
            ctx, cap, pad, tab_y, gear_x, body_y, activity, cfg, anim, tokens, alpha, et,
            push_hits, hits,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_expanded(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let pad = 14.0;
        let (tab_y, gear_x) = self.draw_expanded_tabs_and_gear(
            ctx, cap, pad, activity, cfg, anim, tokens, alpha, push_hits, hits,
        );

        let body_y = tab_y + 33.0;
        match activity.active_tab {
            ActivityKind::Media => {
                self.draw_media_shared_body(
                    ctx, cap, pad, tab_y, gear_x, body_y, activity, cfg, anim, tokens, alpha, 1.0,
                    push_hits, hits,
                );
            }
            ActivityKind::Timer => {
                self.draw_timer_shared_body(
                    ctx, cap, pad, tab_y, gear_x, body_y, activity, cfg, anim, tokens, alpha, 1.0,
                    push_hits, hits,
                );
            }
            ActivityKind::SysMon => {
                self.draw_sysmon_dashboard(
                    ctx, cap, pad, tab_y, gear_x, body_y, activity, cfg, anim, tokens, alpha,
                    push_hits, hits,
                );
            }
            ActivityKind::FileTray => {
                self.draw_file_shelf_body(
                    ctx, cap, pad, body_y, activity, anim, tokens, alpha, push_hits, hits,
                );
            }
            ActivityKind::Productivity => {
                self.draw_productivity_hub(
                    ctx, cap, pad, body_y, activity, cfg, anim, tokens, alpha, push_hits, hits,
                );
            }
            ActivityKind::Notifications => {
                self.draw_notifications_tab(
                    ctx, cap, pad, body_y, activity, cfg, tokens, alpha, push_hits, hits,
                );
            }
            ActivityKind::Agents => {
                self.draw_agents_and_widgets_tab(
                    ctx, cap, pad, body_y, activity, tokens, alpha, push_hits, hits,
                );
            }
            _ => {}
        }

        if push_hits {
            if let Some(tip) = activity.delayed_tooltip(std::time::Instant::now()) {
                if let Some(reg) = hits.iter().find(|r| Some(r.action) == activity.hovered_action) {
                    let tw = self.measure_text_width(&self.fmt_small, tip) + 18.0;
                    let tx = (reg.x + reg.w * 0.5 - tw * 0.5)
                        .clamp(cap.x + 8.0, cap.x + cap.w - tw - 8.0);
                    let ty = (reg.y + reg.h + 4.0).min(cap.y + cap.h - 24.0);
                    self.brush.SetColor(&rgba(14, 18, 28, 0.94 * alpha));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: tx, top: ty, right: tx + tw, bottom: ty + 20.0 },
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &self.brush,
                    );
                    self.brush.SetColor(&rgba(255, 255, 255, 0.18 * alpha));
                    ctx.DrawRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: tx, top: ty, right: tx + tw, bottom: ty + 20.0 },
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &self.brush,
                        0.85,
                        None,
                    );
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        tip,
                        D2D_RECT_F { left: tx + 9.0, top: ty, right: tx + tw - 9.0, bottom: ty + 20.0 },
                        mul_alpha(tokens.text_primary, alpha),
                    );
                }
            }
        }
    }

    unsafe fn draw_pill_button(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        tokens: &ThemeTokens,
        alpha: f32,
        hits: &mut Vec<HitRegion>,
        action: HitAction,
    ) {
        self.brush.SetColor(&mul_alpha(tokens.pill_ctrl_bg, alpha));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: h * 0.5,
                radiusY: h * 0.5,
            },
            &self.brush,
        );
        self.draw_text(
            ctx,
            &self.fmt_center,
            label,
            D2D_RECT_F {
                left: x + 4.0,
                top: y,
                right: x + w - 4.0,
                bottom: y + h,
            },
            mul_alpha(tokens.text_primary, alpha),
        );
        hits.push(HitRegion {
            x,
            y,
            w,
            h,
            action,
        });
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_file_shelf_body(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        body_y: f32,
        activity: &ActivityManager,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let shelf = &activity.file_tray;
        let mag_t = anim.shelf_magnet.value.clamp(0.0, 1.0);
        let absorb_t = anim.shelf_absorb.value.clamp(0.0, 1.0);
        let extract_t = anim.shelf_extract.value.clamp(0.0, 1.0);
        let x0 = cap.x + pad;
        let w = (cap.w - pad * 2.0).max(120.0);

        // Header toolbar: item count + status pill + Paste / View / Clear buttons
        let hdr_h = 24.0;
        let mut right_x = x0 + w;

        if !shelf.is_empty() {
            let clr_w = 50.0;
            right_x -= clr_w;
            let clr_hov = activity.hovered_action == Some(HitAction::ClearFiles);
            self.draw_glass_chip(
                ctx,
                right_x,
                body_y,
                clr_w,
                hdr_h,
                if shelf.items.iter().any(|i| i.pinned) && shelf.items.iter().any(|i| !i.pinned) {
                    "Tidy"
                } else {
                    "Clear"
                },
                clr_hov,
                false,
                tokens,
                alpha,
            );
            if push_hits {
                hits.push(HitRegion {
                    x: right_x,
                    y: body_y,
                    w: clr_w,
                    h: hdr_h,
                    action: HitAction::ClearFiles,
                });
            }
            right_x -= 6.0;
        }

        // View mode toggle (Grid / List)
        let vm_w = 28.0;
        right_x -= vm_w;
        let vm_hov = activity.hovered_action == Some(HitAction::ShelfToggleView);
        self.draw_glass_icon_chip(ctx, right_x, body_y, vm_w, hdr_h, vm_hov, false, tokens, alpha);
        if shelf.view_mode == ShelfViewMode::Grid {
            self.draw_list_icon(
                ctx,
                right_x + vm_w * 0.5,
                body_y + hdr_h * 0.5,
                5.2,
                mul_alpha(tokens.text_primary, alpha),
            );
        } else {
            self.draw_grid_icon(
                ctx,
                right_x + vm_w * 0.5,
                body_y + hdr_h * 0.5,
                5.2,
                mul_alpha(tokens.text_primary, alpha),
            );
        }
        if push_hits {
            hits.push(HitRegion {
                x: right_x,
                y: body_y,
                w: vm_w,
                h: hdr_h,
                action: HitAction::ShelfToggleView,
            });
        }
        right_x -= 6.0;

        // Paste clipboard button
        let paste_w = 54.0;
        right_x -= paste_w;
        let paste_hov = activity.hovered_action == Some(HitAction::ShelfPasteClipboard);
        self.draw_glass_chip(
            ctx,
            right_x,
            body_y,
            paste_w,
            hdr_h,
            "Paste",
            paste_hov,
            false,
            tokens,
            alpha,
        );
        if push_hits {
            hits.push(HitRegion {
                x: right_x,
                y: body_y,
                w: paste_w,
                h: hdr_h,
                action: HitAction::ShelfPasteClipboard,
            });
        }

        // Left status / item count text
        let count_lbl = if let Some(ref banner) = shelf.status_banner {
            banner.clone()
        } else if shelf.is_empty() {
            "File Shelf".to_string()
        } else {
            let pinned_n = shelf.items.iter().filter(|i| i.pinned).count();
            if pinned_n > 0 {
                format!("{} items · {} pinned", shelf.len(), pinned_n)
            } else {
                format!(
                    "{} item{}",
                    shelf.len(),
                    if shelf.len() == 1 { "" } else { "s" }
                )
            }
        };
        let count_col = if shelf.status_banner.is_some() || mag_t > 0.2 {
            mul_alpha(tokens.accent, alpha)
        } else {
            mul_alpha(tokens.text_secondary, alpha)
        };
        self.draw_text(
            ctx,
            &self.fmt_small,
            &count_lbl,
            D2D_RECT_F {
                left: x0,
                top: body_y,
                right: (right_x - 8.0).max(x0 + 40.0),
                bottom: body_y + hdr_h,
            },
            count_col,
        );

        let content_y = body_y + hdr_h + 8.0;

        if shelf.is_empty() {
            let dz_h = (cap.y + cap.h - 14.0 - content_y).max(74.0);
            let dz_pad = 2.0 * (1.0 - mag_t);
            let dz_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x0 + dz_pad,
                    top: content_y + dz_pad,
                    right: x0 + w - dz_pad,
                    bottom: content_y + dz_h - dz_pad,
                },
                radiusX: 14.0,
                radiusY: 14.0,
            };
            let bg_a = (0.04 + 0.08 * mag_t) * alpha;
            self.brush.SetColor(&mul_alpha(tokens.accent, bg_a));
            ctx.FillRoundedRectangle(&dz_rr, &self.brush);

            self.brush.SetColor(&mul_alpha(
                tokens.accent,
                (0.32 + 0.56 * mag_t) * alpha,
            ));
            ctx.DrawRoundedRectangle(&dz_rr, &self.brush, 1.3 + 0.6 * mag_t, &self.dash_stroke);

            let icon_y = content_y + dz_h * 0.34 - 2.0 * mag_t;
            self.draw_folder_plus_icon(
                ctx,
                x0 + w * 0.5,
                icon_y,
                11.0 + 1.5 * mag_t,
                mul_alpha(
                    if mag_t > 0.25 { tokens.accent } else { tokens.text_primary },
                    alpha * (0.86 + 0.14 * mag_t),
                ),
            );
            let prompt_main = if shelf.drag_hovering {
                "Release to stage files or folders"
            } else {
                "Drop files or folders here"
            };
            self.draw_text(
                ctx,
                &self.fmt_center,
                prompt_main,
                D2D_RECT_F {
                    left: x0 + 12.0,
                    top: icon_y + 13.0,
                    right: x0 + w - 12.0,
                    bottom: icon_y + 32.0,
                },
                mul_alpha(tokens.text_primary, alpha),
            );
            self.draw_text(
                ctx,
                &self.fmt_small,
                "Drag out to any app · Supports clipboard images & folders",
                D2D_RECT_F {
                    left: x0 + 12.0,
                    top: icon_y + 30.0,
                    right: x0 + w - 12.0,
                    bottom: icon_y + 46.0,
                },
                mul_alpha(tokens.text_secondary, alpha * 0.85),
            );
            return;
        }

        // Populated virtualized shelf (Grid 3x2 or List 4 rows)
        let off = shelf.clamped_offset();
        let cap_vis = shelf.visible_capacity();
        let needs_scroll = shelf.len() > cap_vis;
        let scroll_rail_w = if needs_scroll { 18.0 } else { 0.0 };
        let area_w = (w - scroll_rail_w).max(100.0);

        let selected_item = shelf
            .selected_id
            .and_then(|sid| shelf.items.iter().find(|it| it.id == sid));
        let action_bar_h = if selected_item.is_some() { 26.0 } else { 0.0 };
        let action_gap = if selected_item.is_some() { 6.0 } else { 0.0 };

        let vis_items: Vec<&crate::activity::types::ShelfItem> =
            shelf.items.iter().skip(off).take(cap_vis).collect();

        match shelf.view_mode {
            ShelfViewMode::Grid => {
                let cols = 3usize;
                let gap = 8.0;
                let card_w = ((area_w - gap * (cols as f32 - 1.0)) / cols as f32).max(80.0);
                let card_h = 56.0;
                for (vi, item) in vis_items.iter().enumerate() {
                    let col = vi % cols;
                    let row = vi / cols;
                    let bump = if vi == 0 { absorb_t * 3.0 } else { 0.0 };
                    let is_drag_out = shelf.drag_out_active_id == Some(item.id);
                    let lift = if is_drag_out { extract_t * 3.0 } else { 0.0 };
                    let card_a = if is_drag_out { alpha * (1.0 - 0.35 * extract_t) } else { alpha };

                    let cx = x0 + col as f32 * (card_w + gap) + bump * 0.25;
                    let cy = content_y + row as f32 * (card_h + gap) - lift;
                    let is_sel = shelf.selected_id == Some(item.id);
                    let is_hov = activity.hovered_action == Some(HitAction::ShelfSelectItem(item.id));

                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx,
                            top: cy,
                            right: cx + card_w,
                            bottom: cy + card_h,
                        },
                        radiusX: 11.0,
                        radiusY: 11.0,
                    };
                    let fill_col = if is_sel {
                        mul_alpha(tokens.accent, 0.20 * card_a)
                    } else if is_hov {
                        rgba(255, 255, 255, 0.11 * card_a)
                    } else {
                        rgba(255, 255, 255, 0.06 * card_a)
                    };
                    self.brush.SetColor(&fill_col);
                    ctx.FillRoundedRectangle(&rr, &self.brush);

                    let rim_col = if !item.available {
                        rgba(248, 113, 113, 0.55 * card_a)
                    } else if is_sel {
                        mul_alpha(tokens.accent, 0.75 * card_a)
                    } else if item.pinned {
                        mul_alpha(tokens.accent, 0.35 * card_a)
                    } else {
                        rgba(255, 255, 255, 0.14 * card_a)
                    };
                    self.brush.SetColor(&rim_col);
                    ctx.DrawRoundedRectangle(&rr, &self.brush, if is_sel { 1.3 } else { 0.85 }, None);

                    // Thumbnail / OS icon tile
                    let th_sz = 34.0;
                    let th_x = cx + 8.0;
                    let th_y = cy + (card_h - th_sz) * 0.5;
                    self.draw_shelf_thumb_tile(ctx, th_x, th_y, th_sz, 7.5, item, tokens, card_a);

                    // Top-right small pin/clip indicator
                    let mut text_right = cx + card_w - 7.0;
                    if item.pinned {
                        self.draw_pin_icon(
                            ctx,
                            cx + card_w - 11.0,
                            cy + 11.0,
                            3.8,
                            mul_alpha(tokens.accent, card_a),
                        );
                        text_right -= 10.0;
                    }
                    let tx_l = th_x + th_sz + 7.0;
                    let clip_name = D2D_RECT_F {
                        left: tx_l,
                        top: cy + 8.0,
                        right: text_right.max(tx_l + 16.0),
                        bottom: cy + 27.0,
                    };
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        &item.name,
                        clip_name,
                        mul_alpha(tokens.text_primary, card_a),
                    );

                    let sub_lbl = if !item.available {
                        "Missing".to_string()
                    } else if item.is_dir {
                        "Folder".to_string()
                    } else {
                        format!("{} · {}", item.ext_label, item.size_label)
                    };
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        &sub_lbl,
                        D2D_RECT_F {
                            left: tx_l,
                            top: cy + 29.0,
                            right: cx + card_w - 7.0,
                            bottom: cy + 46.0,
                        },
                        if !item.available {
                            rgba(248, 113, 113, 0.9 * card_a)
                        } else {
                            mul_alpha(tokens.text_secondary, card_a * 0.88)
                        },
                    );

                    if push_hits {
                        hits.push(HitRegion {
                            x: cx,
                            y: cy,
                            w: card_w,
                            h: card_h,
                            action: HitAction::ShelfSelectItem(item.id),
                        });
                    }
                }
            }
            ShelfViewMode::List => {
                let row_h = 33.0;
                let row_gap = 5.0;
                for (vi, item) in vis_items.iter().enumerate() {
                    let is_drag_out = shelf.drag_out_active_id == Some(item.id);
                    let card_a = if is_drag_out { alpha * (1.0 - 0.35 * extract_t) } else { alpha };
                    let ry = content_y + vi as f32 * (row_h + row_gap);
                    let is_sel = shelf.selected_id == Some(item.id);
                    let is_hov = activity.hovered_action == Some(HitAction::ShelfSelectItem(item.id));

                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: x0,
                            top: ry,
                            right: x0 + area_w,
                            bottom: ry + row_h,
                        },
                        radiusX: 9.0,
                        radiusY: 9.0,
                    };
                    let fill_col = if is_sel {
                        mul_alpha(tokens.accent, 0.20 * card_a)
                    } else if is_hov {
                        rgba(255, 255, 255, 0.10 * card_a)
                    } else {
                        rgba(255, 255, 255, 0.055 * card_a)
                    };
                    self.brush.SetColor(&fill_col);
                    ctx.FillRoundedRectangle(&rr, &self.brush);
                    self.brush.SetColor(&if is_sel {
                        mul_alpha(tokens.accent, 0.72 * card_a)
                    } else {
                        rgba(255, 255, 255, 0.13 * card_a)
                    });
                    ctx.DrawRoundedRectangle(&rr, &self.brush, 0.9, None);

                    self.draw_shelf_thumb_tile(ctx, x0 + 6.0, ry + 5.5, 22.0, 5.5, item, tokens, card_a);

                    // Inline quick Remove & Pin on right of row
                    let rem_x = x0 + area_w - 24.0;
                    let pin_x = rem_x - 22.0;
                    if push_hits {
                        hits.push(HitRegion {
                            x: rem_x,
                            y: ry + 4.0,
                            w: 20.0,
                            h: 25.0,
                            action: HitAction::ShelfRemoveItem(item.id),
                        });
                        hits.push(HitRegion {
                            x: pin_x,
                            y: ry + 4.0,
                            w: 20.0,
                            h: 25.0,
                            action: HitAction::ShelfPinItem(item.id),
                        });
                    }
                    self.draw_pin_icon(
                        ctx,
                        pin_x + 10.0,
                        ry + row_h * 0.5,
                        3.8,
                        if item.pinned {
                            mul_alpha(tokens.accent, card_a)
                        } else {
                            mul_alpha(tokens.text_secondary, card_a * 0.65)
                        },
                    );
                    self.draw_close_icon(
                        ctx,
                        rem_x + 10.0,
                        ry + row_h * 0.5,
                        3.5,
                        mul_alpha(tokens.text_secondary, card_a * 0.8),
                    );

                    let meta_lbl = if !item.available {
                        "Missing".to_string()
                    } else {
                        format!("{} · {}", item.ext_label, item.size_label)
                    };
                    let meta_w = 88.0;
                    let meta_l = pin_x - meta_w - 4.0;
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        &meta_lbl,
                        D2D_RECT_F {
                            left: meta_l,
                            top: ry,
                            right: pin_x - 4.0,
                            bottom: ry + row_h,
                        },
                        if !item.available {
                            rgba(248, 113, 113, 0.9 * card_a)
                        } else {
                            mul_alpha(tokens.text_secondary, card_a * 0.85)
                        },
                    );

                    let name_l = x0 + 34.0;
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        &item.name,
                        D2D_RECT_F {
                            left: name_l,
                            top: ry,
                            right: (meta_l - 6.0).max(name_l + 30.0),
                            bottom: ry + row_h,
                        },
                        mul_alpha(tokens.text_primary, card_a),
                    );

                    if push_hits {
                        hits.push(HitRegion {
                            x: x0,
                            y: ry,
                            w: (pin_x - x0 - 2.0).max(40.0),
                            h: row_h,
                            action: HitAction::ShelfSelectItem(item.id),
                        });
                    }
                }
            }
        }

        // Virtualized scroll buttons when shelf holds more items than fit the viewport
        if needs_scroll {
            let rx = x0 + w - 14.0;
            let list_h = (cap.y + cap.h - 14.0 - action_bar_h - action_gap - content_y).max(60.0);
            if push_hits {
                hits.push(HitRegion {
                    x: rx - 2.0,
                    y: content_y,
                    w: 18.0,
                    h: list_h * 0.5,
                    action: HitAction::ShelfScroll(-1),
                });
                hits.push(HitRegion {
                    x: rx - 2.0,
                    y: content_y + list_h * 0.5,
                    w: 18.0,
                    h: list_h * 0.5,
                    action: HitAction::ShelfScroll(1),
                });
            }
            self.brush.SetColor(&rgba(255, 255, 255, 0.08 * alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: rx + 4.0,
                        top: content_y + 4.0,
                        right: rx + 8.0,
                        bottom: content_y + list_h - 4.0,
                    },
                    radiusX: 2.0,
                    radiusY: 2.0,
                },
                &self.brush,
            );
            let track_h = (list_h - 8.0).max(16.0);
            let thumb_h = (track_h * (cap_vis as f32 / shelf.len() as f32)).max(14.0);
            let max_off = (shelf.len() - cap_vis).max(1) as f32;
            let thumb_y = content_y + 4.0 + (track_h - thumb_h) * (off as f32 / max_off);
            self.brush.SetColor(&mul_alpha(tokens.accent, 0.72 * alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: rx + 4.0,
                        top: thumb_y,
                        right: rx + 8.0,
                        bottom: thumb_y + thumb_h,
                    },
                    radiusX: 2.0,
                    radiusY: 2.0,
                },
                &self.brush,
            );
        }

        // Bottom quick-action strip for selected item (Open, Copy Path, Reveal, Pin, Remove)
        if let Some(sel) = selected_item {
            let ay = cap.y + cap.h - 14.0 - action_bar_h;
            let acts: [(&str, HitAction, bool); 5] = [
                ("Open", HitAction::ShelfOpenItem(sel.id), false),
                ("Copy Path", HitAction::ShelfCopyPath(sel.id), false),
                ("Reveal", HitAction::ShelfRevealItem(sel.id), false),
                (if sel.pinned { "Unpin" } else { "Pin" }, HitAction::ShelfPinItem(sel.id), sel.pinned),
                ("Remove", HitAction::ShelfRemoveItem(sel.id), false),
            ];
            let gap = 6.0;
            let bw = ((w - gap * 4.0) / 5.0).max(52.0);
            for (ai, (lbl, act, active_flag)) in acts.into_iter().enumerate() {
                let bx = x0 + ai as f32 * (bw + gap);
                let hov = activity.hovered_action == Some(act);
                self.draw_glass_chip(ctx, bx, ay, bw, action_bar_h, lbl, hov, active_flag, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion {
                        x: bx,
                        y: ay,
                        w: bw,
                        h: action_bar_h,
                        action: act,
                    });
                }
            }
        }

        // Magnetic Drag-Over glowing dashed frame when dragging additional items over populated shelf
        if mag_t > 0.05 {
            let frame_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x0 - 2.0,
                    top: content_y - 2.0,
                    right: x0 + w + 2.0,
                    bottom: cap.y + cap.h - 12.0,
                },
                radiusX: 14.0,
                radiusY: 14.0,
            };
            self.brush.SetColor(&mul_alpha(tokens.accent, 0.78 * mag_t * alpha));
            ctx.DrawRoundedRectangle(&frame_rr, &self.brush, 1.8, &self.dash_stroke);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_shelf_thumb_tile(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        sz: f32,
        radius: f32,
        item: &crate::activity::types::ShelfItem,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + sz,
                bottom: y + sz,
            },
            radiusX: radius,
            radiusY: radius,
        };
        if let Some((ref bmp, (bw, bh))) = self.shelf_bitmaps.get(&item.thumb_hash) {
            if *bw > 0 && *bh > 0 {
                let scale = (sz / *bw as f32).min(sz / *bh as f32);
                let draw_w = *bw as f32 * scale;
                let draw_h = *bh as f32 * scale;
                let tx = x + (sz - draw_w) * 0.5;
                let ty = y + (sz - draw_h) * 0.5;
                let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                };
                if let Ok(bmp_brush) = ctx.CreateBitmapBrush(bmp, Some(&props), None) {
                    bmp_brush.SetOpacity(alpha);
                    let m = windows::Foundation::Numerics::Matrix3x2 {
                        M11: scale,
                        M12: 0.0,
                        M21: 0.0,
                        M22: scale,
                        M31: tx,
                        M32: ty,
                    };
                    bmp_brush.SetTransform(&m);
                    ctx.FillRoundedRectangle(&rr, &bmp_brush);
                    return;
                }
            }
        }
        self.brush.SetColor(&mul_alpha(tokens.accent_soft, alpha));
        ctx.FillRoundedRectangle(&rr, &self.brush);
        let tag: String = item.ext_label.chars().take(4).collect();
        self.draw_text(
            ctx,
            &self.fmt_center,
            &tag,
            rr.rect,
            mul_alpha(tokens.accent, alpha),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_glass_chip(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        hovered: bool,
        active: bool,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        self.draw_glass_icon_chip(ctx, x, y, w, h, hovered, active, tokens, alpha);
        self.draw_text(
            ctx,
            &self.fmt_center,
            label,
            D2D_RECT_F {
                left: x + 4.0,
                top: y,
                right: x + w - 4.0,
                bottom: y + h,
            },
            mul_alpha(
                if active { tokens.accent } else { tokens.text_primary },
                alpha,
            ),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_glass_icon_chip(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        hovered: bool,
        active: bool,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            radiusX: h * 0.45,
            radiusY: h * 0.45,
        };
        let bg = if active {
            mul_alpha(tokens.accent, 0.16 * alpha)
        } else if hovered {
            rgba(255, 255, 255, 0.10 * alpha)
        } else {
            rgba(255, 255, 255, 0.045 * alpha)
        };
        self.brush.SetColor(&bg);
        ctx.FillRoundedRectangle(&rr, &self.brush);
        self.brush.SetColor(&if active {
            mul_alpha(tokens.accent, 0.44 * alpha)
        } else {
            rgba(255, 255, 255, 0.11 * alpha)
        });
        ctx.DrawRoundedRectangle(&rr, &self.brush, 0.75, None);
    }

    unsafe fn draw_stacked_cards_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&mul_alpha(color, 0.55));
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - r * 0.65,
                    top: cy - r * 0.85,
                    right: cx + r * 0.85,
                    bottom: cy + r * 0.65,
                },
                radiusX: 2.0,
                radiusY: 2.0,
            },
            &self.brush,
            1.2,
            None,
        );
        self.brush.SetColor(&color);
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - r * 0.9,
                    top: cy - r * 0.5,
                    right: cx + r * 0.6,
                    bottom: cy + r * 0.95,
                },
                radiusX: 2.0,
                radiusY: 2.0,
            },
            &self.brush,
            1.5,
            None,
        );
    }

    unsafe fn draw_folder_plus_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&color);
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - s * 0.95,
                    top: cy - s * 0.55,
                    right: cx + s * 0.95,
                    bottom: cy + s * 0.72,
                },
                radiusX: 3.0,
                radiusY: 3.0,
            },
            &self.brush,
            1.6,
            None,
        );
        // Folder tab top-left
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - s * 0.75, y: cy - s * 0.55 },
            D2D_POINT_2F { x: cx - s * 0.55, y: cy - s * 0.82 },
            &self.brush,
            1.5,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - s * 0.55, y: cy - s * 0.82 },
            D2D_POINT_2F { x: cx - s * 0.05, y: cy - s * 0.82 },
            &self.brush,
            1.5,
            &self.round_stroke,
        );
        // Down arrow / stage mark inside
        ctx.DrawLine(
            D2D_POINT_2F { x: cx, y: cy - s * 0.25 },
            D2D_POINT_2F { x: cx, y: cy + s * 0.35 },
            &self.brush,
            1.6,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - s * 0.28, y: cy + s * 0.12 },
            D2D_POINT_2F { x: cx, y: cy + s * 0.38 },
            &self.brush,
            1.6,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx + s * 0.28, y: cy + s * 0.12 },
            D2D_POINT_2F { x: cx, y: cy + s * 0.38 },
            &self.brush,
            1.6,
            &self.round_stroke,
        );
    }

    unsafe fn draw_grid_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&color);
        for (dx, dy) in [(-0.55f32, -0.55f32), (0.55, -0.55), (-0.55, 0.55), (0.55, 0.55)] {
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + r * dx - 1.7,
                        top: cy + r * dy - 1.7,
                        right: cx + r * dx + 1.7,
                        bottom: cy + r * dy + 1.7,
                    },
                    radiusX: 0.8,
                    radiusY: 0.8,
                },
                &self.brush,
            );
        }
    }

    unsafe fn draw_list_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&color);
        for dy in [-0.6f32, 0.0, 0.6] {
            ctx.DrawLine(
                D2D_POINT_2F { x: cx - r * 0.85, y: cy + r * dy },
                D2D_POINT_2F { x: cx + r * 0.85, y: cy + r * dy },
                &self.brush,
                1.5,
                &self.round_stroke,
            );
        }
    }

    unsafe fn draw_pin_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&color);
        ctx.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy - r * 0.35 },
                radiusX: r * 0.58,
                radiusY: r * 0.58,
            },
            &self.brush,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx, y: cy + r * 0.1 },
            D2D_POINT_2F { x: cx, y: cy + r * 0.95 },
            &self.brush,
            1.4,
            &self.round_stroke,
        );
    }

    unsafe fn draw_close_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&color);
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - r, y: cy - r },
            D2D_POINT_2F { x: cx + r, y: cy + r },
            &self.brush,
            1.4,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx + r, y: cy - r },
            D2D_POINT_2F { x: cx - r, y: cy + r },
            &self.brush,
            1.4,
            &self.round_stroke,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_timer_shared_body(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        _tab_y: f32,
        _gear_x: f32,
        body_y: f32,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        et: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let et = et.clamp(0.0, 1.0);
        let settled_exp = et >= 0.995;
        let exp_a = if settled_exp {
            alpha
        } else {
            alpha * smoothstep01((et - 0.25) / 0.75)
        };
        let c_only_a = if settled_exp {
            0.0
        } else {
            alpha * (1.0 - smoothstep01(et / 0.42))
        };

        let [fr, fg, fb] = activity.timer.mode.accent_rgb();
        let focus_accent = rgba(fr, fg, fb, 1.0);
        let mut focus_tokens = tokens.clone();
        focus_tokens.accent = focus_accent;
        focus_tokens.accent_soft = rgba(fr, fg, fb, 0.24);
        focus_tokens.rim_bottom = rgba(fr, fg, fb, 0.26);

        // Inline DND toggle aligned with Focus mode selector row (below full-width nav bar)
        if exp_a > 0.02 {
            let track_x = cap.x + pad;
            let track_y = body_y + 2.0;
            let dnd_sz = 24.0;
            let track_w = (cap.w - pad * 2.0 - dnd_sz - 6.0).max(120.0);
            let dnd_x = track_x + track_w + 6.0;
            let dnd_hov = activity.hovered_action == Some(HitAction::TimerToggleDnd);
            let bg_a = if dnd_hov {
                0.16
            } else if activity.timer.dnd_enabled {
                0.12
            } else {
                0.06
            };
            self.brush.SetColor(&rgba(
                if activity.timer.dnd_enabled { fr } else { 255 },
                if activity.timer.dnd_enabled { fg } else { 255 },
                if activity.timer.dnd_enabled { fb } else { 255 },
                bg_a * exp_a,
            ));
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: dnd_x + dnd_sz * 0.5,
                        y: track_y + 13.0,
                    },
                    radiusX: 12.0,
                    radiusY: 12.0,
                },
                &self.brush,
            );
            self.draw_moon_icon(
                ctx,
                dnd_x + dnd_sz * 0.5,
                track_y + 13.0,
                5.2,
                activity.timer.dnd_enabled,
                if activity.timer.dnd_enabled {
                    mul_alpha(focus_accent, exp_a)
                } else {
                    mul_alpha(tokens.text_secondary, exp_a)
                },
            );
            if push_hits {
                hits.push(HitRegion {
                    x: dnd_x,
                    y: track_y + 1.0,
                    w: dnd_sz,
                    h: 24.0,
                    action: HitAction::TimerToggleDnd,
                });
            }

            // Row 1: Segmented Mode Selector with Liquid Sliding Portal Indicator
            let track_h = 26.0;
            self.brush.SetColor(&rgba(255, 255, 255, 0.05 * exp_a));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: track_x,
                        top: track_y,
                        right: track_x + track_w,
                        bottom: track_y + track_h,
                    },
                    radiusX: 13.0,
                    radiusY: 13.0,
                },
                &self.brush,
            );

            let modes = crate::activity::types::TimerMode::all();
            let seg_gap = 4.0;
            let seg_w = ((track_w - 4.0) - seg_gap * 2.0) / 3.0;
            let seg_h = 22.0;
            let seg_y = track_y + 2.0;

            for (idx, mode) in modes.iter().enumerate() {
                let sx = track_x + 2.0 + idx as f32 * (seg_w + seg_gap);
                let rect = IndicatorRect {
                    x: sx,
                    y: seg_y,
                    w: seg_w,
                    h: seg_h,
                    radius: 11.0,
                };
                if activity.timer.mode == *mode {
                    anim.focus_mode_portal.sync_or_select(
                        idx,
                        rect,
                        cfg.reduced_motion,
                        cfg.animation_speed,
                    );
                }
                if push_hits {
                    hits.push(HitRegion {
                        x: sx,
                        y: seg_y,
                        w: seg_w,
                        h: seg_h,
                        action: HitAction::TimerSelectMode(*mode),
                    });
                }
            }
            if let Some(frame) = anim.focus_mode_portal.evaluate() {
                draw_portal_glass_indicator(ctx, &self.brush, &frame, &focus_tokens, exp_a);
            }
            for (idx, mode) in modes.iter().enumerate() {
                let sx = track_x + 2.0 + idx as f32 * (seg_w + seg_gap);
                let selected = activity.timer.mode == *mode;
                self.draw_text(
                    ctx,
                    &self.fmt_center,
                    mode.label(),
                    D2D_RECT_F {
                        left: sx + 2.0,
                        top: seg_y,
                        right: sx + seg_w - 2.0,
                        bottom: seg_y + seg_h,
                    },
                    mul_alpha(
                        if selected { tokens.text_primary } else { tokens.text_secondary },
                        exp_a,
                    ),
                );
            }
        }

        // Shared Element #1: Circular Progress Ring (Compact 10.5r <-> Expanded 40r)
        let c_ring_cx = cap.x + 19.5;
        let c_ring_cy = cap.y + 19.0;
        let c_ring_r = 10.5;
        let e_ring_cx = cap.x + pad + 44.0;
        let e_ring_cy = body_y + 78.0;
        let e_ring_r = 40.0;

        let ring_cx = lerp(c_ring_cx, e_ring_cx, et);
        let ring_cy = lerp(c_ring_cy, e_ring_cy, et);
        let ring_r = lerp(c_ring_r, e_ring_r, et);
        let ring_sw = lerp(2.4, 4.2, et);
        let frac = anim.timer_progress.value.clamp(0.0, 1.0);

        if anim.timer_complete_pulse.value > 0.01 {
            let p = anim.timer_complete_pulse.value.clamp(0.0, 1.0);
            let pulse_r = ring_r + (1.0 - p) * 14.0;
            self.brush.SetColor(&mul_alpha(focus_accent, p * 0.55 * alpha));
            ctx.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: ring_cx, y: ring_cy },
                    radiusX: pulse_r,
                    radiusY: pulse_r,
                },
                &self.brush,
                2.2 * p + 0.8,
                None,
            );
        }

        self.draw_arc_ring(
            ctx,
            ring_cx,
            ring_cy,
            ring_r,
            ring_sw,
            frac,
            focus_accent,
            alpha,
            et > 0.35,
        );

        // Shared Element #2: Tabular Countdown Time
        let mins = activity.timer.seconds / 60;
        let secs = activity.timer.seconds % 60;
        let time_str = format!("{:02}:{:02}", mins, secs);

        if c_only_a > 0.02 {
            let ct_l = lerp(cap.x + 36.0, e_ring_cx - 34.0, et);
            let ct_r = lerp(cap.x + 84.0, e_ring_cx + 34.0, et);
            let ct_t = lerp(cap.y, e_ring_cy - 12.0, et);
            let ct_b = lerp(cap.y + 38.0, e_ring_cy + 12.0, et);
            self.draw_tabular_text(
                ctx,
                &self.fmt_title,
                &time_str,
                D2D_RECT_F { left: ct_l, top: ct_t, right: ct_r, bottom: ct_b },
                mul_alpha(tokens.text_primary, c_only_a),
            );
            let status_str = match activity.timer.state {
                crate::activity::types::TimerState::Running => activity.timer.mode.compact_label(),
                crate::activity::types::TimerState::Paused => "Paused",
                crate::activity::types::TimerState::Completed => "Done",
                crate::activity::types::TimerState::Idle
                | crate::activity::types::TimerState::Cancelled => "Ready",
            };
            self.draw_text(
                ctx,
                &self.fmt_sub,
                status_str,
                D2D_RECT_F {
                    left: cap.x + 84.0,
                    top: cap.y,
                    right: (cap.x + cap.w - 36.0).max(cap.x + 92.0),
                    bottom: cap.y + 38.0,
                },
                mul_alpha(
                    if activity.timer.is_running() { focus_accent } else { tokens.text_secondary },
                    c_only_a * 0.92,
                ),
            );
        }

        if exp_a > 0.02 {
            self.draw_tabular_text(
                ctx,
                &self.fmt_timer_lg,
                &time_str,
                D2D_RECT_F {
                    left: e_ring_cx - 38.0,
                    top: e_ring_cy - 19.0,
                    right: e_ring_cx + 38.0,
                    bottom: e_ring_cy + 8.0,
                },
                mul_alpha(tokens.text_primary, exp_a),
            );
            let ring_tag = match activity.timer.state {
                crate::activity::types::TimerState::Running => match activity.timer.mode {
                    crate::activity::types::TimerMode::Focus => "FOCUS",
                    crate::activity::types::TimerMode::ShortBreak => "BREAK",
                    crate::activity::types::TimerMode::LongBreak => "REST",
                },
                crate::activity::types::TimerState::Paused => "PAUSED",
                crate::activity::types::TimerState::Completed => "DONE",
                crate::activity::types::TimerState::Idle
                | crate::activity::types::TimerState::Cancelled => "READY",
            };
            self.draw_text(
                ctx,
                &self.fmt_center,
                ring_tag,
                D2D_RECT_F {
                    left: e_ring_cx - 34.0,
                    top: e_ring_cy + 8.0,
                    right: e_ring_cx + 34.0,
                    bottom: e_ring_cy + 24.0,
                },
                mul_alpha(
                    if activity.timer.is_running() { focus_accent } else { tokens.text_secondary },
                    exp_a * 0.85,
                ),
            );
        }

        // Right Column Info: Phase Title, 4 Pomodoro Indicators, Daily Focus Progress
        let col_l = cap.x + pad + 98.0;
        let col_r = cap.x + cap.w - pad;
        let col_mid = (col_l + col_r) * 0.5;

        if exp_a > 0.02 {
            let phase_title = match activity.timer.mode {
                crate::activity::types::TimerMode::Focus => "Deep Focus",
                crate::activity::types::TimerMode::ShortBreak => "Short Break",
                crate::activity::types::TimerMode::LongBreak => "Long Break",
            };
            self.draw_text(
                ctx,
                &self.fmt_title,
                phase_title,
                D2D_RECT_F {
                    left: col_l,
                    top: body_y + 37.0,
                    right: col_r - 68.0,
                    bottom: body_y + 57.0,
                },
                mul_alpha(tokens.text_primary, exp_a),
            );

            // Four Pomodoro session indicators (right-aligned)
            let dots = activity.timer.sessions_per_cycle.clamp(1, 6);
            let dot_r = 4.2;
            let dot_step = 13.0;
            let first_dot_cx = col_r - (dots as f32 - 0.5) * dot_step;
            let dot_cy = body_y + 47.0;
            for i in 0..dots {
                let dcx = first_dot_cx + i as f32 * dot_step;
                let completed = i < activity.timer.completed_in_cycle;
                let current = i == activity.timer.completed_in_cycle
                    && activity.timer.mode == crate::activity::types::TimerMode::Focus;
                if completed {
                    self.brush.SetColor(&mul_alpha(focus_accent, 0.28 * exp_a));
                    ctx.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: dcx, y: dot_cy },
                            radiusX: dot_r + 2.0,
                            radiusY: dot_r + 2.0,
                        },
                        &self.brush,
                    );
                    self.brush.SetColor(&mul_alpha(focus_accent, exp_a));
                    ctx.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: dcx, y: dot_cy },
                            radiusX: dot_r,
                            radiusY: dot_r,
                        },
                        &self.brush,
                    );
                } else if current && activity.timer.is_running() {
                    self.brush.SetColor(&mul_alpha(focus_accent, 0.90 * exp_a));
                    ctx.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: dcx, y: dot_cy },
                            radiusX: dot_r,
                            radiusY: dot_r,
                        },
                        &self.brush,
                        1.4,
                        None,
                    );
                    ctx.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: dcx, y: dot_cy },
                            radiusX: 1.7,
                            radiusY: 1.7,
                        },
                        &self.brush,
                    );
                } else {
                    self.brush.SetColor(&rgba(255, 255, 255, 0.16 * exp_a));
                    ctx.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: dcx, y: dot_cy },
                            radiusX: dot_r * 0.85,
                            radiusY: dot_r * 0.85,
                        },
                        &self.brush,
                    );
                }
            }

            // Daily Focus Progress Caption + Sleek Bar
            let focused_mins = activity.timer.today_focus_seconds / 60;
            let goal_mins = cfg.focus.daily_goal_minutes.max(1) as u64;
            let daily_str = format!(
                "Today · {} session{} · {}m / {}m",
                activity.timer.today_sessions,
                if activity.timer.today_sessions == 1 { "" } else { "s" },
                focused_mins,
                goal_mins,
            );
            self.draw_text(
                ctx,
                &self.fmt_small,
                &daily_str,
                D2D_RECT_F {
                    left: col_l,
                    top: body_y + 58.0,
                    right: col_r,
                    bottom: body_y + 75.0,
                },
                mul_alpha(tokens.text_secondary, exp_a),
            );

            let bar_y = body_y + 77.0;
            let bar_w = (col_r - col_l).max(60.0);
            let goal_frac = (activity.timer.today_focus_seconds as f32 / (goal_mins as f32 * 60.0)).clamp(0.0, 1.0);
            self.brush.SetColor(&rgba(255, 255, 255, 0.11 * exp_a));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: col_l,
                        top: bar_y,
                        right: col_r,
                        bottom: bar_y + 3.0,
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                },
                &self.brush,
            );
            if goal_frac > 0.005 {
                self.brush.SetColor(&mul_alpha(focus_accent, 0.90 * exp_a));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: col_l,
                            top: bar_y,
                            right: col_l + (bar_w * goal_frac).max(3.0),
                            bottom: bar_y + 3.0,
                        },
                        radiusX: 1.5,
                        radiusY: 1.5,
                    },
                    &self.brush,
                );
            }
        }

        // Row 3: Minimal Vector Controls + Shared-Element Play/Pause Glass Button
        let e_ctrl_cy = body_y + 100.0;
        let c_play_cx = cap.x + cap.w - 19.0;
        let c_play_cy = cap.y + 19.0;
        let play_cx = lerp(c_play_cx, col_mid, et);
        let play_cy = lerp(c_play_cy, e_ctrl_cy, et);
        let play_r = lerp(11.0, 18.0, et);
        let play_icon_s = lerp(3.8, 6.0, et);
        let play_scale = self.ctrl_scale(activity, anim, HitAction::TimerToggle);

        if exp_a > 0.02 {
            // Left: Reset icon button
            let reset_cx = col_mid - 46.0;
            let reset_r = 14.0;
            let reset_scale = self.ctrl_scale(activity, anim, HitAction::TimerReset);
            self.draw_transport_circle(
                ctx,
                reset_cx,
                e_ctrl_cy,
                reset_r * reset_scale,
                activity.hovered_action == Some(HitAction::TimerReset),
                false,
                &focus_tokens,
                exp_a,
            );
            self.draw_reset_icon(
                ctx,
                reset_cx,
                e_ctrl_cy,
                5.4 * reset_scale,
                mul_alpha(tokens.text_primary, exp_a),
            );
            if push_hits {
                hits.push(HitRegion {
                    x: reset_cx - reset_r,
                    y: e_ctrl_cy - reset_r,
                    w: reset_r * 2.0,
                    h: reset_r * 2.0,
                    action: HitAction::TimerReset,
                });
            }

            // Right: Skip Phase icon button
            let skip_cx = col_mid + 46.0;
            let skip_scale = self.ctrl_scale(activity, anim, HitAction::TimerSkip);
            self.draw_transport_circle(
                ctx,
                skip_cx,
                e_ctrl_cy,
                reset_r * skip_scale,
                activity.hovered_action == Some(HitAction::TimerSkip),
                false,
                &focus_tokens,
                exp_a,
            );
            self.draw_skip_icon(
                ctx,
                skip_cx,
                e_ctrl_cy,
                5.0 * skip_scale,
                mul_alpha(tokens.text_primary, exp_a),
            );
            if push_hits {
                hits.push(HitRegion {
                    x: skip_cx - reset_r,
                    y: e_ctrl_cy - reset_r,
                    w: reset_r * 2.0,
                    h: reset_r * 2.0,
                    action: HitAction::TimerSkip,
                });
            }

            // Far Right: Custom duration -1m / +1m micro vector step buttons (active when not running)
            let can_step = !activity.timer.is_running();
            let step_a = if can_step { exp_a } else { exp_a * 0.25 };
            let minus_cx = col_r - 36.0;
            let plus_cx = col_r - 12.0;
            let step_r = 10.5;
            for (scx, delta) in [(minus_cx, -1i32), (plus_cx, 1i32)] {
                let act = HitAction::TimerStepDuration(delta);
                let hov = can_step && activity.hovered_action == Some(act);
                let scl = if can_step { self.ctrl_scale(activity, anim, act) } else { 1.0 };
                self.brush.SetColor(&rgba(255, 255, 255, if hov { 0.16 } else { 0.06 } * step_a));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: scx, y: e_ctrl_cy },
                        radiusX: step_r * scl,
                        radiusY: step_r * scl,
                    },
                    &self.brush,
                );
                self.draw_step_sign_icon(
                    ctx,
                    scx,
                    e_ctrl_cy,
                    4.0 * scl,
                    delta > 0,
                    mul_alpha(tokens.text_primary, step_a),
                );
                if push_hits && can_step {
                    hits.push(HitRegion {
                        x: scx - step_r,
                        y: e_ctrl_cy - step_r,
                        w: step_r * 2.0,
                        h: step_r * 2.0,
                        action: act,
                    });
                }
            }
        }

        // Center: Shared Liquid Glass Play/Pause Control
        self.draw_transport_circle(
            ctx,
            play_cx,
            play_cy,
            play_r * play_scale,
            activity.hovered_action == Some(HitAction::TimerToggle),
            true,
            &focus_tokens,
            alpha,
        );
        self.draw_play_pause_morph(
            ctx,
            play_cx,
            play_cy,
            play_icon_s * play_scale,
            anim.timer_play_morph.value,
            mul_alpha(tokens.text_primary, alpha),
        );
        if push_hits {
            hits.push(HitRegion {
                x: play_cx - play_r,
                y: play_cy - play_r,
                w: play_r * 2.0,
                h: play_r * 2.0,
                action: HitAction::TimerToggle,
            });
        }

        // Contextual tooltips
        if push_hits {
            if let Some(hov) = activity.hovered_action {
                let tip = match hov {
                    HitAction::TimerToggle => Some(if activity.timer.is_running() { "Pause" } else { "Start" }),
                    HitAction::TimerReset => Some("Reset"),
                    HitAction::TimerSkip => Some("Skip Phase"),
                    HitAction::TimerToggleDnd => Some(if activity.timer.dnd_enabled { "DND On" } else { "Focus DND" }),
                    HitAction::TimerStepDuration(d) => Some(if d > 0 { "+1m" } else { "-1m" }),
                    HitAction::OpenSettings => Some("Preferences"),
                    _ => None,
                };
                if let (Some(label), Some(reg)) = (tip, hits.iter().find(|r| r.action == hov)) {
                    let tx = (reg.x + reg.w * 0.5).clamp(cap.x + 42.0, cap.x + cap.w - 42.0);
                    let ty = (reg.y - 12.0).max(cap.y + 12.0);
                    self.draw_floating_pill(ctx, tx, ty, label, &focus_tokens, exp_a * 0.96);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_media_shared_body(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        _tab_y: f32,
        _gear_x: f32,
        body_y: f32,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        et: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let et = et.clamp(0.0, 1.0);
        let settled_exp = et >= 0.995;
        let exp_a = if settled_exp {
            alpha
        } else {
            alpha * smoothstep01((et - 0.25) / 0.75)
        };
        let c_prog_a = if settled_exp {
            0.0
        } else {
            alpha * (1.0 - smoothstep01(et / 0.42))
        };

        // Recognizable vector source icon + optional multi-session switcher on artwork row beside waveform
        let mut media_badge_left = cap.x + cap.w - pad - 24.0;
        let e_art_y = body_y + 4.0;
        if activity.media.active && exp_a > 0.02 {
            let badge_y = e_art_y + 10.0;
            let mut right_edge = cap.x + cap.w - pad - 26.0;
            if activity.media.session_count > 1 {
                let sw_w = 30.0;
                let sw_x = right_edge - sw_w;
                let sw_hov = activity.hovered_action == Some(HitAction::MediaSwitchSession);
                self.brush
                    .SetColor(&rgba(255, 255, 255, if sw_hov { 0.14 } else { 0.06 } * exp_a));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: sw_x,
                            top: badge_y + 2.0,
                            right: sw_x + sw_w,
                            bottom: badge_y + 22.0,
                        },
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    &self.brush,
                );
                let lbl = format!(
                    "{}/{}",
                    activity.media.session_index + 1,
                    activity.media.session_count
                );
                self.draw_text(
                    ctx,
                    &self.fmt_center,
                    &lbl,
                    D2D_RECT_F {
                        left: sw_x,
                        top: badge_y + 2.0,
                        right: sw_x + sw_w,
                        bottom: badge_y + 22.0,
                    },
                    mul_alpha(
                        if sw_hov { tokens.text_primary } else { tokens.text_secondary },
                        exp_a,
                    ),
                );
                if push_hits {
                    hits.push(HitRegion {
                        x: sw_x,
                        y: badge_y + 2.0,
                        w: sw_w,
                        h: 20.0,
                        action: HitAction::MediaSwitchSession,
                    });
                }
                right_edge = sw_x - 4.0;
            }

            let src_sz = 24.0;
            let src_x = right_edge - src_sz;
            if src_x > cap.x + pad + 130.0 {
                media_badge_left = src_x;
                let src_hov = activity.hovered_action == Some(HitAction::MediaLaunchSource);
                self.brush
                    .SetColor(&rgba(255, 255, 255, if src_hov { 0.15 } else { 0.06 } * exp_a));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: src_x + src_sz * 0.5,
                            y: badge_y + 12.0,
                        },
                        radiusX: 12.0,
                        radiusY: 12.0,
                    },
                    &self.brush,
                );
                if let Some(ref bmp) = self.src_icon_bitmap {
                    let (bw, bh) = self.src_icon_size;
                    if bw > 0 && bh > 0 {
                        let icon_sz = 16.0;
                        let ix = src_x + (src_sz - icon_sz) * 0.5;
                        let iy = badge_y + (24.0 - icon_sz) * 0.5;
                        let scale = (icon_sz / bw as f32).min(icon_sz / bh as f32);
                        let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                            extendModeX: D2D1_EXTEND_MODE_CLAMP,
                            extendModeY: D2D1_EXTEND_MODE_CLAMP,
                            interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                        };
                        if let Ok(bmp_brush) = ctx.CreateBitmapBrush(bmp, Some(&props), None) {
                            bmp_brush.SetOpacity(exp_a);
                            let m = windows::Foundation::Numerics::Matrix3x2 {
                                M11: scale,
                                M12: 0.0,
                                M21: 0.0,
                                M22: scale,
                                M31: ix,
                                M32: iy,
                            };
                            bmp_brush.SetTransform(&m);
                            ctx.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: ix,
                                        top: iy,
                                        right: ix + icon_sz,
                                        bottom: iy + icon_sz,
                                    },
                                    radiusX: 4.5,
                                    radiusY: 4.5,
                                },
                                &bmp_brush,
                            );
                        } else {
                            self.draw_source_icon(
                                ctx,
                                src_x + src_sz * 0.5,
                                badge_y + 12.0,
                                6.8,
                                activity.media.source_kind,
                                tokens,
                                exp_a,
                            );
                        }
                    }
                } else {
                    self.draw_source_icon(
                        ctx,
                        src_x + src_sz * 0.5,
                        badge_y + 12.0,
                        6.8,
                        activity.media.source_kind,
                        tokens,
                        exp_a,
                    );
                }
                if push_hits {
                    hits.push(HitRegion {
                        x: src_x,
                        y: badge_y,
                        w: src_sz,
                        h: 24.0,
                        action: HitAction::MediaLaunchSource,
                    });
                }
            }
        }

        // Seamless shared-element Artwork morph (Compact 23x23 r=6 <-> Expanded 46x46 r=11)
        let target_art_sz = 46.0;
        let c_art_sz = (cap.h.min(38.0) - 15.0).clamp(18.0, 23.0);
        let c_art_x = cap.x + 8.0;
        let c_art_y = cap.y + 18.2 - c_art_sz * 0.5;
        let e_art_x = cap.x + pad + anim.art_slide.value;

        let art_sz = lerp(c_art_sz, target_art_sz, et);
        let art_r = lerp(6.0, 11.0, et);
        let art_x = lerp(c_art_x, e_art_x, et);
        let art_y = lerp(c_art_y, e_art_y, et);

        // Artwork tile with subtle drop depth & rounded corners
        self.brush.SetColor(&rgba(0, 0, 0, 0.28 * alpha));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: art_x,
                    top: art_y + 2.0,
                    right: art_x + art_sz,
                    bottom: art_y + art_sz + 3.0,
                },
                radiusX: art_r,
                radiusY: art_r,
            },
            &self.brush,
        );
        self.draw_artwork_tile(ctx, art_x, art_y, art_sz, art_r, tokens, alpha);

        // Artwork thin inner glass rim
        self.brush.SetColor(&rgba(255, 255, 255, 0.22 * alpha));
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: art_x + 0.5,
                    top: art_y + 0.5,
                    right: art_x + art_sz - 0.5,
                    bottom: art_y + art_sz - 0.5,
                },
                radiusX: (art_r - 0.5).max(1.0),
                radiusY: (art_r - 0.5).max(1.0),
            },
            &self.brush,
            1.0,
            None,
        );

        // Shared-element Waveform + Title coordinates
        let c_wave_x = cap.x + cap.w - 12.0;
        let c_wave_cy = cap.y + 18.2;
        let e_wave_x = cap.x + cap.w - pad - 4.0;
        let e_wave_cy = e_art_y + target_art_sz * 0.45;
        let wave_x = lerp(c_wave_x, e_wave_x, et);
        let wave_cy = lerp(c_wave_cy, e_wave_cy, et);
        let wave_amp = lerp(9.0, 11.0, et);

        let c_tl = c_art_x + c_art_sz + 8.0;
        let c_tr = (c_wave_x - 20.0).max(c_tl + 20.0);
        let e_tl = cap.x + pad + target_art_sz + 13.0;
        let e_tr = (media_badge_left - 8.0).max(e_tl + 60.0);

        let reveal_y = anim.title_reveal.value * et;
        let text_left = lerp(c_tl, e_tl, et);
        let text_right = lerp(c_tr, e_tr, et).max(text_left + 16.0);
        let text_avail_w = (text_right - text_left).max(16.0);
        let title_top = lerp(cap.y, e_art_y + 4.0, et) + reveal_y;
        let title_bot = lerp(cap.y + 35.0, e_art_y + 25.0, et) + reveal_y;
        let text_alpha = (alpha * (1.0 - (reveal_y.abs() / 12.0).clamp(0.0, 0.7))).clamp(0.0, 1.0);

        if activity.media.active {
            let title_w = self.measure_text_width(&self.fmt_title, &activity.media.title);
            let overflows = title_w > text_avail_w + 2.0;
            anim.needs_marquee_tick = overflows
                && settled_exp
                && activity.media.clock.is_playing()
                && !cfg.reduced_motion
                && !cfg.ultra_low_resource;

            let scroll_x = if anim.needs_marquee_tick {
                let travel = (title_w - text_avail_w + 18.0).max(0.0);
                let speed = 26.0f32;
                let dwell = 1.6f32;
                let cycle = dwell + (travel / speed) + dwell;
                let t = anim.marquee_time % cycle;
                if t < dwell {
                    0.0
                } else if t < dwell + travel / speed {
                    (t - dwell) * speed
                } else {
                    travel
                }
            } else {
                0.0
            };

            let clip_rc = D2D_RECT_F {
                left: text_left,
                top: title_top - 2.0,
                right: text_right,
                bottom: title_bot + 2.0,
            };
            if overflows {
                self.draw_faded_text(
                    ctx,
                    &self.fmt_title,
                    &activity.media.title,
                    D2D_RECT_F {
                        left: text_left - scroll_x,
                        top: title_top,
                        right: text_left - scroll_x + title_w + 24.0,
                        bottom: title_bot,
                    },
                    clip_rc,
                    mul_alpha(tokens.text_primary, text_alpha),
                    scroll_x > 1.0,
                    true,
                );
            } else {
                self.draw_text(
                    ctx,
                    &self.fmt_title,
                    &activity.media.title,
                    D2D_RECT_F {
                        left: text_left,
                        top: title_top,
                        right: text_right,
                        bottom: title_bot,
                    },
                    mul_alpha(tokens.text_primary, text_alpha),
                );
            }

            // Shared waveform glides continuously from Compact to Expanded
            self.draw_waveform_bars(
                ctx,
                wave_x,
                wave_cy,
                activity.media.active && activity.media.clock.is_playing(),
                anim.waveform_phase,
                wave_amp,
                2.0,
                tokens.accent,
                alpha,
            );

            // Compact subtle bottom progress indicator fading out cleanly as island opens
            if c_prog_a > 0.02 {
                self.draw_compact_progress(ctx, cap, activity, tokens, c_prog_a);
            }

            if exp_a > 0.02 {
                let sub_line = if !activity.media.artist.is_empty() {
                    activity.media.artist.clone()
                } else if !activity.media.source_label.is_empty() {
                    format!(
                        "{} · {}",
                        activity.media.source_label,
                        if activity.media.clock.is_playing() { "Playing" } else { "Paused" }
                    )
                } else if activity.media.clock.is_playing() {
                    "Playing".to_string()
                } else {
                    "Paused".to_string()
                };
                self.draw_text(
                    ctx,
                    &self.fmt_sub,
                    &sub_line,
                    D2D_RECT_F {
                        left: e_tl,
                        top: e_art_y + 24.0 + reveal_y * 0.65,
                        right: e_tr,
                        bottom: e_art_y + 43.0 + reveal_y * 0.65,
                    },
                    mul_alpha(tokens.text_secondary, exp_a),
                );
            }
        } else {
            anim.needs_marquee_tick = false;
            if exp_a > 0.02 {
                self.draw_text(
                    ctx,
                    &self.fmt_title,
                    "No Media Playing",
                    D2D_RECT_F {
                        left: e_tl,
                        top: e_art_y + 6.0,
                        right: cap.x + cap.w - pad,
                        bottom: e_art_y + 26.0,
                    },
                    mul_alpha(tokens.text_primary, exp_a),
                );
                self.draw_text(
                    ctx,
                    &self.fmt_sub,
                    "Open Spotify, YouTube, or any player",
                    D2D_RECT_F {
                        left: e_tl,
                        top: e_art_y + 26.0,
                        right: cap.x + cap.w - pad,
                        bottom: e_art_y + 45.0,
                    },
                    mul_alpha(tokens.text_secondary, exp_a),
                );
            }
        }

        if exp_a <= 0.02 {
            return;
        }

        // Row 3: Surface-tension Progress & Seeking Bar
        let m = MediaExpandedMetrics::default();
        let prog_y = e_art_y + target_art_sz + m.art_to_prog;
        let is_live = activity.media.active && activity.media.clock.is_playing() && activity.media.is_live;
        let duration_ms = activity.media.clock.duration_ms();
        let has_dur = activity.media.active && duration_ms > 0;
        let (elapsed, total) = if !activity.media.active {
            (MediaTime::Seconds(0), MediaTime::Seconds(0))
        } else if is_live {
            (MediaTime::Live, MediaTime::Stream)
        } else if has_dur {
            (MediaTime::Seconds(self.media_position_ms / 1000), MediaTime::Seconds(duration_ms / 1000))
        } else {
            let elapsed = if self.media_position_ms > 0 {
                MediaTime::Seconds(self.media_position_ms / 1000)
            } else {
                MediaTime::Unknown
            };
            (elapsed, MediaTime::Unknown)
        };
        let mut times = self.media_times.borrow_mut();
        times.0.set(elapsed);
        times.1.set(total);

        let time_w = 36.0;
        let bar_x = cap.x + pad + time_w + 6.0;
        let bar_w = (cap.x + cap.w - pad - time_w - 6.0 - bar_x).max(60.0);
        let bar_cy = prog_y + m.prog_row_h * 0.5;
        let prog_row_bot = prog_y + m.prog_row_h;
        let show_track = !activity.media.active || is_live || has_dur;
        let bar_h = if show_track {
            3.0 + anim.seek_hover.value * 2.2
        } else {
            2.0
        };

        self.draw_wide_text(
            ctx,
            &self.fmt_small,
            &times.0.wide,
            D2D_RECT_F {
                left: cap.x + pad,
                top: prog_y - 2.0,
                right: cap.x + pad + time_w,
                bottom: prog_y + 14.0,
            },
            if is_live {
                mul_alpha(tokens.emerald, exp_a)
            } else {
                mul_alpha(tokens.text_secondary, exp_a)
            },
        );
        self.draw_wide_text(
            ctx,
            &self.fmt_small,
            &times.1.wide,
            D2D_RECT_F {
                left: bar_x + bar_w + 8.0,
                top: prog_y - 2.0,
                right: cap.x + cap.w - pad,
                bottom: prog_y + 14.0,
            },
            mul_alpha(tokens.text_secondary, exp_a),
        );

        let track_alpha = if show_track { 0.12 } else { 0.07 };
        self.brush.SetColor(&mul_alpha(rgba(255, 255, 255, track_alpha), exp_a));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bar_x,
                    top: bar_cy - bar_h * 0.5,
                    right: bar_x + bar_w,
                    bottom: bar_cy + bar_h * 0.5,
                },
                radiusX: bar_h * 0.5,
                radiusY: bar_h * 0.5,
            },
            &self.brush,
        );

        let frac = if !activity.media.active {
            0.0
        } else if is_live {
            1.0
        } else if has_dur {
            activity.media.clock.progress(self.media_position_ms)
        } else {
            0.0
        };
        if frac > 0.005 {
            let fill_col = if is_live { tokens.emerald } else { tokens.accent };
            self.brush.SetColor(&mul_alpha(fill_col, exp_a));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bar_x,
                        top: bar_cy - bar_h * 0.5,
                        right: bar_x + (bar_w * frac).max(bar_h),
                        bottom: bar_cy + bar_h * 0.5,
                    },
                    radiusX: bar_h * 0.5,
                    radiusY: bar_h * 0.5,
                },
                &self.brush,
            );
            if !is_live && has_dur && activity.media.can_seek && anim.seek_hover.value > 0.04 {
                let thumb_x = bar_x + bar_w * frac;
                let tr = 3.2 + anim.seek_hover.value * 2.3;
                self.brush.SetColor(&rgba(255, 255, 255, 0.96 * exp_a));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: thumb_x, y: bar_cy },
                        radiusX: tr,
                        radiusY: tr,
                    },
                    &self.brush,
                );
                if anim.seek_popup.value > 0.05 {
                    let pop_a = exp_a * anim.seek_popup.value.clamp(0.0, 1.0);
                    self.draw_floating_pill(ctx, thumb_x, bar_cy - 18.0, &times.0.text, tokens, pop_a);
                }
            }
        }
        if push_hits && !is_live && has_dur && activity.media.can_seek {
            hits.push(HitRegion {
                x: bar_x,
                y: prog_y - 3.0,
                w: bar_w,
                h: m.prog_row_h + 6.0,
                action: HitAction::MediaSeekBar,
            });
        }

        // Row 4: Centered Symmetrical Playback Cluster + Liquid Expanding Volume Pill
        let play_sz = m.play_sz;
        let prev_sz = m.prev_sz;
        let ctrl_gap = m.ctrl_gap;
        let ctrl_cy = prog_row_bot + m.prog_to_ctrl + play_sz * 0.5;
        let mid_x = cap.x + cap.w * 0.5;
        let can_prev = activity.media.active && activity.media.can_prev;
        let can_next = activity.media.active && activity.media.can_next;
        let can_play = activity.media.active;

        let prev_cx = mid_x - play_sz * 0.5 - ctrl_gap - prev_sz * 0.5;
        let next_cx = mid_x + play_sz * 0.5 + ctrl_gap + prev_sz * 0.5;
        let side_hit = (prev_sz + 4.0).max(32.0);
        let play_hit = (play_sz + 2.0).max(38.0);

        // Symmetrical Left: Previous Track (gracefully disabled without layout shift)
        let prev_scale = if can_prev { self.ctrl_scale(activity, anim, HitAction::MediaPrev) } else { 1.0 };
        let prev_alpha = if can_prev { exp_a } else { exp_a * 0.28 };
        if can_prev {
            self.draw_transport_circle(
                ctx,
                prev_cx,
                ctrl_cy,
                prev_sz * 0.5 * prev_scale,
                activity.hovered_action == Some(HitAction::MediaPrev),
                false,
                tokens,
                exp_a,
            );
            if push_hits {
                hits.push(HitRegion {
                    x: prev_cx - side_hit * 0.5,
                    y: ctrl_cy - side_hit * 0.5,
                    w: side_hit,
                    h: side_hit,
                    action: HitAction::MediaPrev,
                });
            }
        }
        self.draw_prev_icon(
            ctx,
            prev_cx,
            ctrl_cy,
            5.2 * prev_scale,
            mul_alpha(tokens.text_primary, prev_alpha),
        );

        // Center: Prominent Liquid Glass Play/Pause Button with Fluid Morphing
        let play_scale = if can_play {
            self.ctrl_scale(activity, anim, HitAction::MediaPlayPause)
        } else {
            1.0
        };
        let play_a = if can_play { exp_a } else { exp_a * 0.32 };
        let fail_p = anim.media_fail_pulse.value.clamp(0.0, 1.0);
        let fail_dx = if fail_p > 0.02 {
            2.4 * (fail_p * 14.0).sin() * fail_p
        } else {
            0.0
        };
        let play_cx = mid_x + fail_dx;
        self.draw_transport_circle(
            ctx,
            play_cx,
            ctrl_cy,
            play_sz * 0.5 * play_scale,
            can_play && activity.hovered_action == Some(HitAction::MediaPlayPause),
            true,
            tokens,
            play_a,
        );
        if fail_p > 0.02 {
            self.brush.SetColor(&rgba(248, 113, 113, 0.58 * fail_p * play_a));
            ctx.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: play_cx, y: ctrl_cy },
                    radiusX: play_sz * 0.5 * play_scale + 1.2,
                    radiusY: play_sz * 0.5 * play_scale + 1.2,
                },
                &self.brush,
                1.4,
                None,
            );
        }
        self.draw_play_pause_morph(
            ctx,
            play_cx,
            ctrl_cy,
            6.0 * play_scale,
            if can_play { anim.play_morph.value } else { 0.0 },
            mul_alpha(tokens.text_primary, play_a),
        );
        if push_hits && can_play {
            hits.push(HitRegion {
                x: mid_x - play_hit * 0.5,
                y: ctrl_cy - play_hit * 0.5,
                w: play_hit,
                h: play_hit,
                action: HitAction::MediaPlayPause,
            });
        }

        // Symmetrical Right: Next Track (gracefully disabled without layout shift)
        let next_scale = if can_next { self.ctrl_scale(activity, anim, HitAction::MediaNext) } else { 1.0 };
        let next_alpha = if can_next { exp_a } else { exp_a * 0.28 };
        if can_next {
            self.draw_transport_circle(
                ctx,
                next_cx,
                ctrl_cy,
                prev_sz * 0.5 * next_scale,
                activity.hovered_action == Some(HitAction::MediaNext),
                false,
                tokens,
                exp_a,
            );
            if push_hits {
                hits.push(HitRegion {
                    x: next_cx - side_hit * 0.5,
                    y: ctrl_cy - side_hit * 0.5,
                    w: side_hit,
                    h: side_hit,
                    action: HitAction::MediaNext,
                });
            }
        }
        self.draw_next_icon(
            ctx,
            next_cx,
            ctrl_cy,
            5.2 * next_scale,
            mul_alpha(tokens.text_primary, next_alpha),
        );

        // Right Edge: Compact Volume Icon that Liquid-Expands into a Floating Liquid Glass Slider
        let vol_t = anim.vol_open.value.clamp(0.0, 1.0);
        let max_vol_w = ((cap.x + cap.w - pad) - (next_cx + prev_sz * 0.5 + 12.0)).clamp(74.0, 114.0);
        let pill_h = m.pill_h;
        let pill_w = pill_h + (max_vol_w - pill_h) * vol_t;
        let pill_right = cap.x + cap.w - pad;
        let pill_x = pill_right - pill_w;
        let pill_y = ctrl_cy - pill_h * 0.5;

        if vol_t > 0.02 || activity.hovered_action == Some(HitAction::ToggleMute) {
            let shell_alpha = exp_a * (0.28 + 0.72 * vol_t);
            let pill_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: pill_x,
                    top: pill_y,
                    right: pill_right,
                    bottom: pill_y + pill_h,
                },
                radiusX: pill_h * 0.5,
                radiusY: pill_h * 0.5,
            };
            if let Ok(vg) = make_vertical_gradient(
                ctx,
                pill_y,
                pill_y + pill_h,
                rgba(28, 32, 42, 0.88 * shell_alpha),
                rgba(14, 16, 22, 0.94 * shell_alpha),
            ) {
                ctx.FillRoundedRectangle(&pill_rr, &vg);
            } else {
                self.brush.SetColor(&rgba(18, 20, 26, 0.90 * shell_alpha));
                ctx.FillRoundedRectangle(&pill_rr, &self.brush);
            }
            if let Ok(vrim) = make_vertical_gradient(
                ctx,
                pill_y,
                pill_y + pill_h,
                rgba(255, 255, 255, 0.28 * shell_alpha),
                mul_alpha(tokens.accent, 0.20 * shell_alpha),
            ) {
                ctx.DrawRoundedRectangle(&pill_rr, &vrim, 0.9, None);
            }
        }

        let vol_val = if activity.volume_muted {
            0.0
        } else {
            anim.volume_smooth.value.clamp(0.0, 1.0)
        };
        let mute_cx = pill_x + pill_h * 0.5;
        let mute_scale = self.ctrl_scale(activity, anim, HitAction::ToggleMute);
        self.draw_speaker_icon(
            ctx,
            mute_cx,
            ctrl_cy,
            5.3 * mute_scale,
            vol_val,
            activity.volume_muted,
            if activity.volume_muted {
                mul_alpha(tokens.crimson, exp_a)
            } else {
                mul_alpha(tokens.text_primary, exp_a)
            },
        );
        if push_hits {
            let mute_hit = (pill_h + 4.0).max(30.0);
            hits.push(HitRegion {
                x: mute_cx - mute_hit * 0.5,
                y: ctrl_cy - mute_hit * 0.5,
                w: mute_hit,
                h: mute_hit,
                action: HitAction::ToggleMute,
            });
        }

        if vol_t > 0.14 {
            let s_alpha = exp_a * ((vol_t - 0.14) / 0.86).clamp(0.0, 1.0);
            let vol_track_x = pill_x + pill_h + 2.0;
            let vol_track_w = (pill_right - 10.0 - vol_track_x).max(8.0);
            let vh = 3.2 + anim.vol_hover.value * 1.8;

            self.brush.SetColor(&rgba(255, 255, 255, 0.16 * s_alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: vol_track_x,
                        top: ctrl_cy - vh * 0.5,
                        right: vol_track_x + vol_track_w,
                        bottom: ctrl_cy + vh * 0.5,
                    },
                    radiusX: vh * 0.5,
                    radiusY: vh * 0.5,
                },
                &self.brush,
            );
            if vol_val > 0.01 {
                self.brush.SetColor(&mul_alpha(tokens.accent, s_alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: vol_track_x,
                            top: ctrl_cy - vh * 0.5,
                            right: vol_track_x + (vol_track_w * vol_val).max(vh),
                            bottom: ctrl_cy + vh * 0.5,
                        },
                        radiusX: vh * 0.5,
                        radiusY: vh * 0.5,
                    },
                    &self.brush,
                );
            }
            let thumb_r = 3.6 + anim.vol_hover.value * 1.6;
            let thumb_x = vol_track_x + vol_track_w * vol_val;
            self.brush.SetColor(&rgba(255, 255, 255, 0.98 * s_alpha));
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: thumb_x, y: ctrl_cy },
                    radiusX: thumb_r,
                    radiusY: thumb_r,
                },
                &self.brush,
            );

            if anim.vol_popup.value > 0.05 {
                let pct_lbl = if activity.volume_muted {
                    "Muted".to_string()
                } else {
                    format!("{}%", (vol_val * 100.0).round() as u32)
                };
                // Place volume pill neatly below slider within bottom padding so it never overlaps the progress bar
                let pop_y = (pill_y + pill_h + 7.0).min(cap.y + cap.h - 10.0);
                self.draw_floating_pill(
                    ctx,
                    thumb_x.clamp(cap.x + 36.0, cap.x + cap.w - 30.0),
                    pop_y,
                    &pct_lbl,
                    tokens,
                    s_alpha * anim.vol_popup.value.clamp(0.0, 1.0),
                );
            }

            if push_hits {
                hits.push(HitRegion {
                    x: vol_track_x - 2.0,
                    y: pill_y - 2.0,
                    w: vol_track_w + 10.0,
                    h: pill_h + 4.0,
                    action: HitAction::MediaVolumeSlider,
                });
            }
        }

        // Contextual Tooltip for hovered control buttons (placed clear of progress bar and edges)
        if push_hits {
            if let Some(hov) = activity.hovered_action {
                let tip = match hov {
                    HitAction::MediaPrev => Some("Previous"),
                    HitAction::MediaPlayPause => Some(if activity.media.clock.is_playing() { "Pause" } else { "Play" }),
                    HitAction::MediaNext => Some("Next"),
                    HitAction::ToggleMute => Some(if activity.volume_muted { "Unmute" } else { "Mute" }),
                    HitAction::MediaLaunchSource => Some("Open Player"),
                    HitAction::MediaSwitchSession => Some("Switch Player"),
                    HitAction::OpenSettings => Some("Preferences"),
                    _ => None,
                };
                if let (Some(label), Some(reg)) = (tip, hits.iter().find(|r| r.action == hov)) {
                    let tx = (reg.x + reg.w * 0.5).clamp(cap.x + 42.0, cap.x + cap.w - 42.0);
                    let is_ctrl_row = matches!(
                        hov,
                        HitAction::MediaPrev
                            | HitAction::MediaPlayPause
                            | HitAction::MediaNext
                            | HitAction::ToggleMute
                    );
                    let ty = if is_ctrl_row {
                        // Control-row tooltips sit neatly beneath controls, clear of the progress bar
                        (ctrl_cy + play_sz * 0.5 + 8.0).min(cap.y + cap.h - 10.0)
                    } else {
                        // Header tooltips sit just beneath header buttons so they never clip at top edge
                        (reg.y + reg.h + 10.0).min(cap.y + cap.h - 10.0)
                    };
                    self.draw_floating_pill(ctx, tx, ty, label, tokens, exp_a * 0.96);
                }
            }
        }
    }

    fn ctrl_scale(&self, activity: &ActivityManager, anim: &AnimationEngine, act: HitAction) -> f32 {
        if activity.pressed_action == Some(act) {
            anim.press_scale.value
        } else if activity.hovered_action == Some(act) {
            1.07
        } else {
            1.0
        }
    }

    unsafe fn draw_artwork_tile(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        sz: f32,
        radius: f32,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + sz,
                bottom: y + sz,
            },
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(ref bmp) = self.art_bitmap {
            let (bw, bh) = self.art_size;
            if bw > 0 && bh > 0 {
                let scale = (sz / bw as f32).max(sz / bh as f32);
                let draw_w = bw as f32 * scale;
                let draw_h = bh as f32 * scale;
                let tx = x + (sz - draw_w) * 0.5;
                let ty = y + (sz - draw_h) * 0.5;
                let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                };
                if let Ok(bmp_brush) = ctx.CreateBitmapBrush(bmp, Some(&props), None) {
                    bmp_brush.SetOpacity(alpha);
                    let m = windows::Foundation::Numerics::Matrix3x2 {
                        M11: scale,
                        M12: 0.0,
                        M21: 0.0,
                        M22: scale,
                        M31: tx,
                        M32: ty,
                    };
                    bmp_brush.SetTransform(&m);
                    ctx.FillRoundedRectangle(&rr, &bmp_brush);
                    return;
                }
            }
        }
        self.brush.SetColor(&mul_alpha(tokens.accent_soft, alpha));
        ctx.FillRoundedRectangle(&rr, &self.brush);
        self.draw_music_icon(
            ctx,
            x + sz * 0.5,
            y + sz * 0.5,
            sz * 0.22,
            mul_alpha(tokens.accent, alpha),
        );
    }

    unsafe fn draw_transport_circle(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        r: f32,
        hovered: bool,
        prominent: bool,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let ell = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: r,
            radiusY: r,
        };
        if prominent {
            // Soft natural ambient drop shadow beneath glass Play/Pause button
            self.brush.SetColor(&rgba(0, 0, 0, 0.28 * alpha));
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy + 1.5 },
                    radiusX: r + 0.4,
                    radiusY: r + 0.4,
                },
                &self.brush,
            );
            // Clean translucent glass body (no artificial oval highlight)
            let top_a = if hovered { 0.25 } else { 0.17 };
            let bot_a = if hovered { 0.11 } else { 0.06 };
            if let Ok(g) = make_vertical_gradient(
                ctx,
                cy - r,
                cy + r,
                rgba(255, 255, 255, top_a * alpha),
                rgba(255, 255, 255, bot_a * alpha),
            ) {
                ctx.FillEllipse(&ell, &g);
            } else {
                self.brush.SetColor(&rgba(255, 255, 255, 0.15 * alpha));
                ctx.FillEllipse(&ell, &self.brush);
            }
            // Subtle inner glass edge reflection
            let inner_ell = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: (r - 1.0).max(1.0),
                radiusY: (r - 1.0).max(1.0),
            };
            if let Ok(inner_rim) = make_vertical_gradient(
                ctx,
                cy - r,
                cy + r,
                rgba(255, 255, 255, if hovered { 0.22 } else { 0.14 } * alpha),
                rgba(255, 255, 255, 0.01 * alpha),
            ) {
                ctx.DrawEllipse(&inner_ell, &inner_rim, 0.85, None);
            }
            // Crisp outer edge-reflection rim tinted subtly by artwork accent
            if let Ok(rim) = make_vertical_gradient(
                ctx,
                cy - r,
                cy + r,
                rgba(255, 255, 255, if hovered { 0.44 } else { 0.32 } * alpha),
                mul_alpha(tokens.accent, 0.24 * alpha),
            ) {
                ctx.DrawEllipse(&ell, &rim, 1.0, None);
            }
        } else if hovered {
            self.brush.SetColor(&mul_alpha(tokens.pill_ctrl_hover, alpha * 0.70));
            ctx.FillEllipse(&ell, &self.brush);
        }
    }

    unsafe fn draw_source_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        r: f32,
        kind: MediaSourceKind,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        match kind {
            MediaSourceKind::Spotify => {
                self.brush.SetColor(&rgba(29, 185, 84, 0.92 * alpha));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: r,
                        radiusY: r,
                    },
                    &self.brush,
                );
                self.brush.SetColor(&rgba(12, 16, 14, 0.95 * alpha));
                for (dy, span) in [(-0.28f32, 0.55f32), (0.04, 0.44), (0.34, 0.34)] {
                    ctx.DrawLine(
                        D2D_POINT_2F { x: cx - r * span, y: cy + r * dy },
                        D2D_POINT_2F { x: cx + r * span, y: cy + r * (dy + 0.08) },
                        &self.brush,
                        1.35,
                        &self.round_stroke,
                    );
                }
            }
            MediaSourceKind::Chrome | MediaSourceKind::Edge | MediaSourceKind::Firefox => {
                let col = match kind {
                    MediaSourceKind::Chrome => rgba(96, 165, 250, 0.95 * alpha),
                    MediaSourceKind::Edge => rgba(56, 189, 248, 0.95 * alpha),
                    _ => rgba(251, 146, 60, 0.95 * alpha),
                };
                self.brush.SetColor(&col);
                ctx.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: r * 0.88,
                        radiusY: r * 0.88,
                    },
                    &self.brush,
                    1.6,
                    None,
                );
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: r * 0.36,
                        radiusY: r * 0.36,
                    },
                    &self.brush,
                );
            }
            MediaSourceKind::AppleMusic => {
                self.brush.SetColor(&rgba(251, 113, 133, 0.95 * alpha));
                self.draw_music_icon(ctx, cx, cy, r * 0.78, rgba(251, 113, 133, 0.95 * alpha));
            }
            MediaSourceKind::Vlc => {
                self.brush.SetColor(&rgba(249, 115, 22, 0.95 * alpha));
                let p0 = D2D_POINT_2F { x: cx, y: cy - r * 0.82 };
                let p1 = D2D_POINT_2F { x: cx + r * 0.72, y: cy + r * 0.72 };
                let p2 = D2D_POINT_2F { x: cx - r * 0.72, y: cy + r * 0.72 };
                ctx.DrawLine(p0, p1, &self.brush, 1.7, &self.round_stroke);
                ctx.DrawLine(p1, p2, &self.brush, 1.7, &self.round_stroke);
                ctx.DrawLine(p2, p0, &self.brush, 1.7, &self.round_stroke);
            }
            _ => {
                self.draw_music_icon(ctx, cx, cy, r * 0.78, mul_alpha(tokens.accent, alpha));
            }
        }
    }

    unsafe fn draw_floating_pill(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        text: &str,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let w = (text.len() as f32 * 5.8 + 14.0).clamp(32.0, 96.0);
        let h = 17.0;
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: cx - w * 0.5,
                top: cy - h * 0.5,
                right: cx + w * 0.5,
                bottom: cy + h * 0.5,
            },
            radiusX: h * 0.5,
            radiusY: h * 0.5,
        };
        self.brush.SetColor(&rgba(14, 16, 22, 0.92 * alpha));
        ctx.FillRoundedRectangle(&rr, &self.brush);
        self.brush.SetColor(&rgba(255, 255, 255, 0.20 * alpha));
        ctx.DrawRoundedRectangle(&rr, &self.brush, 0.85, None);
        self.draw_text(
            ctx,
            &self.fmt_center,
            text,
            D2D_RECT_F {
                left: cx - w * 0.5 + 3.0,
                top: cy - h * 0.5,
                right: cx + w * 0.5 - 3.0,
                bottom: cy + h * 0.5,
            },
            mul_alpha(tokens.text_primary, alpha),
        );
    }

    pub(super) unsafe fn measure_text_width(&self, fmt: &IDWriteTextFormat, text: &str) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if let Ok(layout) = self.dwrite_factory.CreateTextLayout(&wide, fmt, 2000.0, 40.0) {
            let mut metrics = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                return metrics.width;
            }
        }
        text.len() as f32 * 7.2
    }

    unsafe fn draw_prev_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        s: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        // Vertical bar on left
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - s * 0.72, y: cy - s * 0.72 },
            D2D_POINT_2F { x: cx - s * 0.72, y: cy + s * 0.72 },
            &self.brush,
            1.8,
            &self.round_stroke,
        );
        // Left-pointing triangle outline/chevron
        let p0 = D2D_POINT_2F { x: cx - s * 0.32, y: cy };
        let p1 = D2D_POINT_2F { x: cx + s * 0.72, y: cy - s * 0.68 };
        let p2 = D2D_POINT_2F { x: cx + s * 0.72, y: cy + s * 0.68 };
        ctx.DrawLine(p0, p1, &self.brush, 1.9, &self.round_stroke);
        ctx.DrawLine(p1, p2, &self.brush, 1.9, &self.round_stroke);
        ctx.DrawLine(p2, p0, &self.brush, 1.9, &self.round_stroke);
    }

    unsafe fn draw_next_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        s: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        ctx.DrawLine(
            D2D_POINT_2F { x: cx + s * 0.72, y: cy - s * 0.72 },
            D2D_POINT_2F { x: cx + s * 0.72, y: cy + s * 0.72 },
            &self.brush,
            1.8,
            &self.round_stroke,
        );
        let p0 = D2D_POINT_2F { x: cx + s * 0.32, y: cy };
        let p1 = D2D_POINT_2F { x: cx - s * 0.72, y: cy - s * 0.68 };
        let p2 = D2D_POINT_2F { x: cx - s * 0.72, y: cy + s * 0.68 };
        ctx.DrawLine(p0, p1, &self.brush, 1.9, &self.round_stroke);
        ctx.DrawLine(p1, p2, &self.brush, 1.9, &self.round_stroke);
        ctx.DrawLine(p2, p0, &self.brush, 1.9, &self.round_stroke);
    }

    /// Smooth Play-to-Pause icon morphing driven by `t` (`0.0 = Play`, `1.0 = Pause`).
    unsafe fn draw_play_pause_morph(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        s: f32,
        t: f32,
        color: D2D1_COLOR_F,
    ) {
        let m = t.clamp(0.0, 1.0);
        self.brush.SetColor(&color);
        if m <= 0.04 {
            // Crisp Play glyph
            let shift = 1.0;
            let p0 = D2D_POINT_2F { x: cx - s * 0.55 + shift, y: cy - s * 0.82 };
            let p1 = D2D_POINT_2F { x: cx + s * 0.85 + shift, y: cy };
            let p2 = D2D_POINT_2F { x: cx - s * 0.55 + shift, y: cy + s * 0.82 };
            ctx.DrawLine(p0, p1, &self.brush, 2.3, &self.round_stroke);
            ctx.DrawLine(p1, p2, &self.brush, 2.3, &self.round_stroke);
            ctx.DrawLine(p2, p0, &self.brush, 2.3, &self.round_stroke);
        } else if m >= 0.96 {
            // Crisp Pause bars
            let off = s * 0.44;
            let hh = s * 0.78;
            ctx.DrawLine(
                D2D_POINT_2F { x: cx - off, y: cy - hh },
                D2D_POINT_2F { x: cx - off, y: cy + hh },
                &self.brush,
                2.5,
                &self.round_stroke,
            );
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + off, y: cy - hh },
                D2D_POINT_2F { x: cx + off, y: cy + hh },
                &self.brush,
                2.5,
                &self.round_stroke,
            );
        } else {
            // Smooth morphing bars interpolating triangle edges into parallel pause bars
            let lx = (cx - s * 0.55 + 1.0) * (1.0 - m) + (cx - s * 0.44) * m;
            let rx_top = (cx + s * 0.15) * (1.0 - m) + (cx + s * 0.44) * m;
            let rx_mid = (cx + s * 0.85) * (1.0 - m) + (cx + s * 0.44) * m;
            let hh = s * 0.80;
            ctx.DrawLine(
                D2D_POINT_2F { x: lx, y: cy - hh },
                D2D_POINT_2F { x: lx, y: cy + hh },
                &self.brush,
                2.4,
                &self.round_stroke,
            );
            ctx.DrawLine(
                D2D_POINT_2F { x: rx_top, y: cy - hh * m - (hh * 0.4 * (1.0 - m)) },
                D2D_POINT_2F { x: rx_mid, y: cy + hh * m },
                &self.brush,
                2.4,
                &self.round_stroke,
            );
        }
    }

    unsafe fn draw_speaker_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        s: f32,
        vol: f32,
        muted: bool,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        let x0 = cx - s * 0.75;
        let x1 = cx - s * 0.25;
        let x2 = cx + s * 0.22;
        ctx.DrawLine(
            D2D_POINT_2F { x: x0, y: cy - s * 0.35 },
            D2D_POINT_2F { x: x0, y: cy + s * 0.35 },
            &self.brush,
            1.7,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: x0, y: cy - s * 0.35 },
            D2D_POINT_2F { x: x1, y: cy - s * 0.35 },
            &self.brush,
            1.7,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: x1, y: cy - s * 0.35 },
            D2D_POINT_2F { x: x2, y: cy - s * 0.72 },
            &self.brush,
            1.7,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: x2, y: cy - s * 0.72 },
            D2D_POINT_2F { x: x2, y: cy + s * 0.72 },
            &self.brush,
            1.7,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: x2, y: cy + s * 0.72 },
            D2D_POINT_2F { x: x1, y: cy + s * 0.35 },
            &self.brush,
            1.7,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: x1, y: cy + s * 0.35 },
            D2D_POINT_2F { x: x0, y: cy + s * 0.35 },
            &self.brush,
            1.7,
            &self.round_stroke,
        );

        if muted || vol <= 0.01 {
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + s * 0.42, y: cy - s * 0.35 },
                D2D_POINT_2F { x: cx + s * 0.92, y: cy + s * 0.35 },
                &self.brush,
                1.7,
                &self.round_stroke,
            );
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + s * 0.92, y: cy - s * 0.35 },
                D2D_POINT_2F { x: cx + s * 0.42, y: cy + s * 0.35 },
                &self.brush,
                1.7,
                &self.round_stroke,
            );
        } else {
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + s * 0.52, y: cy - s * 0.36 },
                D2D_POINT_2F { x: cx + s * 0.52, y: cy + s * 0.36 },
                &self.brush,
                1.6,
                &self.round_stroke,
            );
            if vol > 0.45 {
                ctx.DrawLine(
                    D2D_POINT_2F { x: cx + s * 0.85, y: cy - s * 0.62 },
                    D2D_POINT_2F { x: cx + s * 0.85, y: cy + s * 0.62 },
                    &self.brush,
                    1.6,
                    &self.round_stroke,
                );
            }
        }
    }

    unsafe fn draw_gear_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        r: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        ctx.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: r * 0.58,
                radiusY: r * 0.58,
            },
            &self.brush,
            1.5,
            None,
        );
        for i in 0..8 {
            let a = (i as f32 / 8.0) * std::f32::consts::TAU;
            let p0 = D2D_POINT_2F {
                x: cx + a.cos() * r * 0.72,
                y: cy + a.sin() * r * 0.72,
            };
            let p1 = D2D_POINT_2F {
                x: cx + a.cos() * r * 1.05,
                y: cy + a.sin() * r * 1.05,
            };
            ctx.DrawLine(p0, p1, &self.brush, 1.5, &self.round_stroke);
        }
    }

    unsafe fn draw_music_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        r: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - r * 0.2, y: cy + r * 0.5 },
            D2D_POINT_2F { x: cx - r * 0.2, y: cy - r * 0.6 },
            &self.brush,
            1.8,
            &self.round_stroke,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - r * 0.2, y: cy - r * 0.6 },
            D2D_POINT_2F { x: cx + r * 0.55, y: cy - r * 0.35 },
            &self.brush,
            1.8,
            &self.round_stroke,
        );
        ctx.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx - r * 0.4, y: cy + r * 0.55 },
                radiusX: r * 0.28,
                radiusY: r * 0.22,
            },
            &self.brush,
        );
    }

    unsafe fn draw_progress_ring(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        radius: f32,
        frac: f32,
        color: D2D1_COLOR_F,
        alpha: f32,
    ) {
        self.draw_arc_ring(ctx, cx, cy, radius, 2.2, frac, color, alpha, false);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_arc_ring(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        frac: f32,
        color: D2D1_COLOR_F,
        alpha: f32,
        show_halo: bool,
    ) {
        let frac = frac.clamp(0.0, 1.0);
        // Recessed Liquid Glass ring track
        self.brush.SetColor(&rgba(255, 255, 255, 0.11 * alpha));
        ctx.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: radius,
                radiusY: radius,
            },
            &self.brush,
            stroke_w,
            None,
        );

        if frac <= 0.002 {
            return;
        }

        if show_halo {
            self.brush.SetColor(&mul_alpha(color, 0.16 * alpha));
            ctx.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
                stroke_w + 3.2,
                None,
            );
        }

        if frac >= 0.998 {
            self.brush.SetColor(&mul_alpha(color, alpha));
            ctx.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
                stroke_w,
                None,
            );
            return;
        }

        let sweep = frac * std::f32::consts::TAU;
        let start_ang = -PI * 0.5;
        let end_ang = start_ang + sweep;
        let start_pt = D2D_POINT_2F {
            x: cx + start_ang.cos() * radius,
            y: cy + start_ang.sin() * radius,
        };
        let end_pt = D2D_POINT_2F {
            x: cx + end_ang.cos() * radius,
            y: cy + end_ang.sin() * radius,
        };

        if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = path.Open() {
                sink.BeginFigure(start_pt, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: end_pt,
                    size: D2D_SIZE_F {
                        width: radius,
                        height: radius,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: if sweep > PI {
                        D2D1_ARC_SIZE_LARGE
                    } else {
                        D2D1_ARC_SIZE_SMALL
                    },
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if sink.Close().is_ok() {
                    if show_halo {
                        self.brush.SetColor(&mul_alpha(color, 0.28 * alpha));
                        ctx.DrawGeometry(&path, &self.brush, stroke_w + 2.8, &self.round_stroke);
                    }
                    self.brush.SetColor(&mul_alpha(color, alpha));
                    ctx.DrawGeometry(&path, &self.brush, stroke_w, &self.round_stroke);
                    if show_halo {
                        // Subtle glowing head dot at arc tip
                        self.brush.SetColor(&rgba(255, 255, 255, 0.85 * alpha));
                        ctx.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: end_pt,
                                radiusX: stroke_w * 0.36,
                                radiusY: stroke_w * 0.36,
                            },
                            &self.brush,
                        );
                    }
                }
            }
        }
    }

    unsafe fn draw_reset_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        r: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = path.Open() {
                let start_ang = -PI * 0.72;
                let end_ang = PI * 0.88;
                let p0 = D2D_POINT_2F {
                    x: cx + start_ang.cos() * r,
                    y: cy + start_ang.sin() * r,
                };
                let p1 = D2D_POINT_2F {
                    x: cx + end_ang.cos() * r,
                    y: cy + end_ang.sin() * r,
                };
                sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p1,
                    size: D2D_SIZE_F { width: r, height: r },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_LARGE,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if sink.Close().is_ok() {
                    ctx.DrawGeometry(&path, &self.brush, 1.7, &self.round_stroke);
                }
                // Arrowhead at p0 pointing counter-clockwise
                ctx.DrawLine(
                    p0,
                    D2D_POINT_2F { x: p0.x + r * 0.42, y: p0.y - r * 0.14 },
                    &self.brush,
                    1.7,
                    &self.round_stroke,
                );
                ctx.DrawLine(
                    p0,
                    D2D_POINT_2F { x: p0.x + r * 0.05, y: p0.y - r * 0.46 },
                    &self.brush,
                    1.7,
                    &self.round_stroke,
                );
            }
        }
    }

    unsafe fn draw_skip_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        s: f32,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        let p0 = D2D_POINT_2F { x: cx - s * 0.65, y: cy - s * 0.66 };
        let p1 = D2D_POINT_2F { x: cx + s * 0.25, y: cy };
        let p2 = D2D_POINT_2F { x: cx - s * 0.65, y: cy + s * 0.66 };
        ctx.DrawLine(p0, p1, &self.brush, 1.8, &self.round_stroke);
        ctx.DrawLine(p1, p2, &self.brush, 1.8, &self.round_stroke);
        ctx.DrawLine(p2, p0, &self.brush, 1.8, &self.round_stroke);
        ctx.DrawLine(
            D2D_POINT_2F { x: cx + s * 0.68, y: cy - s * 0.66 },
            D2D_POINT_2F { x: cx + s * 0.68, y: cy + s * 0.66 },
            &self.brush,
            1.8,
            &self.round_stroke,
        );
    }

    unsafe fn draw_moon_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        r: f32,
        filled: bool,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = path.Open() {
                let top = D2D_POINT_2F { x: cx + r * 0.10, y: cy - r * 0.92 };
                let bot = D2D_POINT_2F { x: cx + r * 0.62, y: cy + r * 0.68 };
                sink.BeginFigure(top, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: bot,
                    size: D2D_SIZE_F { width: r, height: r },
                    rotationAngle: 0.0,
                    sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_LARGE,
                });
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: top,
                    size: D2D_SIZE_F { width: r * 0.85, height: r * 0.85 },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if sink.Close().is_ok() {
                    ctx.DrawGeometry(&path, &self.brush, if filled { 1.8 } else { 1.5 }, &self.round_stroke);
                }
            }
        }
    }

    unsafe fn draw_step_sign_icon(
        &self,
        ctx: &ID2D1DeviceContext,
        cx: f32,
        cy: f32,
        s: f32,
        is_plus: bool,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - s, y: cy },
            D2D_POINT_2F { x: cx + s, y: cy },
            &self.brush,
            1.6,
            &self.round_stroke,
        );
        if is_plus {
            ctx.DrawLine(
                D2D_POINT_2F { x: cx, y: cy - s },
                D2D_POINT_2F { x: cx, y: cy + s },
                &self.brush,
                1.6,
                &self.round_stroke,
            );
        }
    }

    pub(super) unsafe fn draw_tabular_text(
        &self,
        ctx: &ID2D1DeviceContext,
        fmt: &IDWriteTextFormat,
        text: &str,
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let w = (rect.right - rect.left).max(1.0);
        let h = (rect.bottom - rect.top).max(1.0);
        if let Ok(layout) = self.dwrite_factory.CreateTextLayout(&wide, fmt, w, h) {
            if let Some(ref typo) = self.tabular_typo {
                let _ = layout.SetTypography(
                    typo,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: wide.len() as u32,
                    },
                );
            }
            ctx.DrawTextLayout(
                D2D_POINT_2F { x: rect.left, y: rect.top },
                &layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        } else {
            ctx.DrawText(
                &wide,
                fmt,
                &rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    unsafe fn draw_compact_progress(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let is_live = activity.media.clock.is_playing() && activity.media.is_live;
        let has_dur = activity.media.clock.duration_ms() > 0;
        if !is_live && !has_dur {
            return;
        }
        let frac = if is_live {
            1.0
        } else {
            activity.media.clock.progress(self.media_position_ms)
        };
        let inset = cap.radius.max(14.0);
        let bar_x = cap.x + inset;
        let bar_w = (cap.w - inset * 2.0).max(20.0);
        let bar_h = 2.0;
        let bar_y = cap.y + cap.h - 4.2;

        self.brush.SetColor(&rgba(255, 255, 255, 0.14 * alpha));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bar_x,
                    top: bar_y,
                    right: bar_x + bar_w,
                    bottom: bar_y + bar_h,
                },
                radiusX: 1.0,
                radiusY: 1.0,
            },
            &self.brush,
        );

        if frac > 0.005 {
            let fill_col = if is_live { tokens.emerald } else { tokens.accent };
            self.brush.SetColor(&mul_alpha(fill_col, alpha * 0.92));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bar_x,
                        top: bar_y,
                        right: bar_x + (bar_w * frac).max(bar_h),
                        bottom: bar_y + bar_h,
                    },
                    radiusX: 1.0,
                    radiusY: 1.0,
                },
                &self.brush,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_waveform_bars(
        &self,
        ctx: &ID2D1DeviceContext,
        wave_right: f32,
        cy: f32,
        is_playing: bool,
        wave_phase: f32,
        amp_h: f32,
        stroke_w: f32,
        accent: D2D1_COLOR_F,
        alpha: f32,
    ) {
        self.brush.SetColor(&mul_alpha(accent, alpha));
        for i in 0..4 {
            let bx = wave_right - (3 - i) as f32 * 4.5;
            let amp = if is_playing {
                0.32 + 0.68 * ((wave_phase + i as f32 * 1.15).sin().abs())
            } else {
                0.18
            };
            let bh = 3.5 + amp * amp_h;
            ctx.DrawLine(
                D2D_POINT_2F { x: bx, y: cy - bh * 0.5 },
                D2D_POINT_2F { x: bx, y: cy + bh * 0.5 },
                &self.brush,
                stroke_w,
                &self.round_stroke,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_faded_text(
        &self,
        ctx: &ID2D1DeviceContext,
        fmt: &IDWriteTextFormat,
        text: &str,
        draw_rect: D2D_RECT_F,
        clip_rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
        fade_left: bool,
        fade_right: bool,
    ) {
        if !fade_left && !fade_right {
            self.draw_text(ctx, fmt, text, clip_rect, color);
            return;
        }
        if let Ok(mask_brush) = make_horizontal_opacity_brush(
            ctx,
            clip_rect.left,
            clip_rect.right,
            fade_left,
            fade_right,
        ) {
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: clip_rect,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows::Foundation::Numerics::Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(Some(mask_brush.into())),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&layer_params, None);
            self.draw_text(ctx, fmt, text, draw_rect, color);
            ctx.PopLayer();
        } else {
            ctx.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.draw_text(ctx, fmt, text, draw_rect, color);
            ctx.PopAxisAlignedClip();
        }
    }

    pub(super) unsafe fn draw_text(
        &self,
        ctx: &ID2D1DeviceContext,
        fmt: &IDWriteTextFormat,
        text: &str,
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.draw_wide_text(ctx, fmt, &wide, rect, color);
    }

    unsafe fn draw_wide_text(
        &self,
        ctx: &ID2D1DeviceContext,
        fmt: &IDWriteTextFormat,
        wide: &[u16],
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&color);
        ctx.DrawText(
            wide,
            fmt,
            &rect,
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sysmon_dashboard(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        _tab_y: f32,
        _gear_x: f32,
        body_y: f32,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let content_x = cap.x + pad;
        let content_w = (cap.w - pad * 2.0).max(200.0);

        if !cfg.modules.sysmon {
            self.draw_sysmon_disabled(
                ctx, content_x, body_y, content_w, cfg, activity, anim, tokens, alpha, push_hits, hits,
            );
            return;
        }

        // Sub-header controls (below full-width nav bar): Eco | Bal | Live (Portal) + Compact Capsule toggle
        let sub_y = body_y + 2.0;
        let perf_right = cap.x + cap.w - pad;
        let compact_btn_w = 22.0;
        let compact_x = perf_right - compact_btn_w;
        {
            let comp_hov = activity.hovered_action == Some(HitAction::SysMonToggleCompact);
            let comp_on = cfg.sysmon.compact_enabled;
            self.brush.SetColor(&if comp_on {
                rgba(56, 189, 248, if comp_hov { 0.30 } else { 0.20 } * alpha)
            } else {
                rgba(255, 255, 255, if comp_hov { 0.14 } else { 0.06 } * alpha)
            });
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: compact_x,
                        top: sub_y,
                        right: compact_x + compact_btn_w,
                        bottom: sub_y + 22.0,
                    },
                    radiusX: 11.0,
                    radiusY: 11.0,
                },
                &self.brush,
            );
            // Mini capsule icon
            self.brush.SetColor(&mul_alpha(
                if comp_on { rgba(56, 189, 248, 1.0) } else { tokens.text_secondary },
                alpha,
            ));
            ctx.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: compact_x + 4.5,
                        top: sub_y + 7.0,
                        right: compact_x + compact_btn_w - 4.5,
                        bottom: sub_y + 15.0,
                    },
                    radiusX: 4.0,
                    radiusY: 4.0,
                },
                &self.brush,
                1.4,
                None,
            );
            if push_hits {
                hits.push(HitRegion {
                    x: compact_x,
                    y: sub_y,
                    w: compact_btn_w,
                    h: 22.0,
                    action: HitAction::SysMonToggleCompact,
                });
            }

            self.draw_text(
                ctx,
                &self.fmt_title,
                "System Monitor",
                D2D_RECT_F {
                    left: content_x,
                    top: sub_y,
                    right: content_x + 160.0,
                    bottom: sub_y + 22.0,
                },
                mul_alpha(tokens.text_primary, alpha),
            );

            // Segmented Performance Mode selector powered by PortalIndicator
            let modes = SysMonPerfMode::all();
            let seg_w = 36.0;
            let seg_gap = 2.0;
            let track_w = modes.len() as f32 * seg_w + (modes.len() - 1) as f32 * seg_gap + 4.0;
            let track_x = compact_x - 6.0 - track_w;
            if track_x >= content_x + 150.0 {
                self.brush.SetColor(&rgba(255, 255, 255, 0.055 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: track_x,
                            top: sub_y,
                            right: track_x + track_w,
                            bottom: sub_y + 22.0,
                        },
                        radiusX: 11.0,
                        radiusY: 11.0,
                    },
                    &self.brush,
                );
                for (idx, m) in modes.iter().enumerate() {
                    let sx = track_x + 2.0 + idx as f32 * (seg_w + seg_gap);
                    let r = IndicatorRect {
                        x: sx,
                        y: sub_y + 1.5,
                        w: seg_w,
                        h: 19.0,
                        radius: 9.5,
                    };
                    if cfg.sysmon.perf_mode == *m {
                        anim.sys_perf_portal
                            .sync_or_select(idx, r, cfg.reduced_motion, cfg.animation_speed);
                    }
                    if push_hits {
                        hits.push(HitRegion {
                            x: sx,
                            y: sub_y,
                            w: seg_w,
                            h: 22.0,
                            action: HitAction::SysMonSetPerfMode(*m),
                        });
                    }
                }
                if let Some(frame) = anim.sys_perf_portal.evaluate() {
                    draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, alpha);
                }
                for (idx, m) in modes.iter().enumerate() {
                    let sx = track_x + 2.0 + idx as f32 * (seg_w + seg_gap);
                    let sel = cfg.sysmon.perf_mode == *m;
                    self.draw_text(
                        ctx,
                        &self.fmt_center,
                        m.short_label(),
                        D2D_RECT_F {
                            left: sx,
                            top: sub_y,
                            right: sx + seg_w,
                            bottom: sub_y + 22.0,
                        },
                        mul_alpha(
                            if sel { tokens.text_primary } else { tokens.text_secondary },
                            alpha * 0.92,
                        ),
                    );
                }
            }
        }

        let grid_y = body_y + 28.0;
        let gap = 7.0;
        let row1_h = 76.0;
        let row2_y = grid_y + row1_h + gap;
        let row2_h = 68.0;
        let enabled_cards = cfg.sysmon.enabled_cards();

        // Compute adaptive Bento card geometry from enabled card sequence (preserving 3x2 proportions when full)
        let mut card_slots: Vec<(SysCardKind, D2D_RECT_F)> = Vec::with_capacity(enabled_cards.len());
        let rows_count = if enabled_cards.is_empty() {
            0
        } else if enabled_cards.len() <= 3 {
            1
        } else {
            2
        };
        if rows_count > 0 {
            let row1_n = if rows_count == 1 { enabled_cards.len() } else { 3.min(enabled_cards.len()) };
            let r1_cards = &enabled_cards[..row1_n];
            let r1_rects = compute_bento_row_rects(content_x, grid_y, content_w, row1_h, gap, row1_n);
            for (&k, rect) in r1_cards.iter().zip(r1_rects.into_iter()) {
                card_slots.push((k, rect));
            }
            if rows_count == 2 && enabled_cards.len() > 3 {
                let r2_cards = &enabled_cards[3..enabled_cards.len().min(6)];
                let r2_rects = compute_bento_row_rects(content_x, row2_y, content_w, row2_h, gap, r2_cards.len());
                for (&k, rect) in r2_cards.iter().zip(r2_rects.into_iter()) {
                    card_slots.push((k, rect));
                }
            }
        }

        let det_t = anim.sys_card_expand.value.clamp(0.0, 1.0);
        let overview_a = alpha * (1.0 - smoothstep01(det_t * 1.45));
        let det_active = activity.sysmon.anim_card.is_some() && det_t > 0.02;
        let spark_glow = cfg.sysmon.perf_mode != SysMonPerfMode::Eco;
        let foot_y = if rows_count == 1 {
            grid_y + row1_h + 9.0
        } else if rows_count == 2 {
            row2_y + row2_h + 8.0
        } else {
            grid_y + 72.0
        };

        if overview_a > 0.02 {
            let sm = &activity.sysmon;
            let cpu_warn = cfg.sysmon.warn_temp_c;
            let cpu_crit = cfg.sysmon.crit_temp_c;
            let gpu_warn = sm.gpu_temp_warn_c.map(|w| w.min(cpu_warn)).unwrap_or(cpu_warn);
            let gpu_crit = sm.gpu_temp_crit_c.map(|c| c.min(cpu_crit)).unwrap_or(cpu_crit);

            let cpu_col = temp_accent_with_caps(rgba(56, 189, 248, 1.0), sm.cpu_temp_c, cpu_warn, cpu_crit);
            let gpu_col = temp_accent_with_caps(rgba(167, 139, 250, 1.0), sm.gpu_temp_c, gpu_warn, gpu_crit);
            let ram_col = rgba(52, 211, 153, 1.0);
            let net_col = rgba(45, 212, 191, 1.0);
            let disk_col = rgba(245, 158, 11, 1.0);
            let bat_col = match sm.battery_pct {
                Some(p) if p <= 12 && !sm.charging => tokens.crimson,
                Some(p) if p <= 25 && !sm.charging => tokens.amber,
                _ => rgba(74, 222, 128, 1.0),
            };

            let allow_grid_hits = push_hits && !det_active;

            if card_slots.is_empty() {
                let empty_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: content_x, top: grid_y, right: content_x + content_w, bottom: grid_y + 64.0 },
                    radiusX: 14.0,
                    radiusY: 14.0,
                };
                self.brush.SetColor(&rgba(255, 255, 255, 0.06 * overview_a));
                ctx.FillRoundedRectangle(&empty_rr, &self.brush);
                self.draw_text(
                    ctx,
                    &self.fmt_center,
                    "All Metric Cards Hidden — Click to Restore",
                    empty_rr.rect,
                    mul_alpha(tokens.text_primary, overview_a),
                );
                if allow_grid_hits {
                    hits.push(HitRegion {
                        x: content_x,
                        y: grid_y,
                        w: content_w,
                        h: 64.0,
                        action: HitAction::SysMonRestoreCards,
                    });
                }
            }

            for &(kind, rect) in &card_slots {
                match kind {
                    SysCardKind::Cpu => {
                        let cpu_val = if sm.active { format!("{:.0}%", anim.sys_cpu_smooth.value) } else { "N/A".into() };
                        let cpu_badge = match sm.cpu_temp_c {
                            Some(t) => format!("{:.0}°C", t),
                            None => "N/A".into(),
                        };
                        let warn_dot = sm.cpu_temp_c.map(|t| t >= cpu_warn).unwrap_or(false);
                        let cpu_sub = match sm.cpu_freq_ghz {
                            Some(f) if sm.cpu_cores > 0 => format!("{:.2} GHz · {}T", f, sm.cpu_cores),
                            _ if !sm.cpu_name.is_empty() => sm.cpu_name.clone(),
                            _ => "Detecting…".into(),
                        };
                        self.draw_bento_card(
                            ctx, rect, SysCardKind::Cpu, "CPU", &cpu_badge, &cpu_val, &cpu_sub,
                            cpu_col, Some((&sm.cpu_hist, 100.0)), None, (anim.sys_cpu_smooth.value / 100.0).clamp(0.0, 1.0),
                            warn_dot, spark_glow, activity, anim, tokens, overview_a, allow_grid_hits, hits,
                        );
                    }
                    SysCardKind::Gpu => {
                        let gpu_badge = if !sm.gpu_present {
                            "N/A".into()
                        } else if sm.gpu_sleeping {
                            "Sleep".into()
                        } else if let Some(t) = sm.gpu_temp_c {
                            format!("{:.0}°C", t)
                        } else {
                            "Active".into()
                        };
                        let warn_dot = sm.gpu_temp_c.map(|t| t >= gpu_warn).unwrap_or(false);
                        let gpu_val = if !sm.gpu_present {
                            "N/A".into()
                        } else if sm.gpu_sleeping && sm.gpu_pct.is_none() {
                            "Idle".into()
                        } else if sm.gpu_pct.is_some() {
                            format!("{:.0}%", anim.sys_gpu_smooth.value)
                        } else {
                            "N/A".into()
                        };
                        let gpu_sub = match (sm.gpu_vram_used_gb, sm.gpu_vram_total_gb) {
                            (Some(u), Some(tot)) if tot >= 0.5 => format!("{:.1}/{:.1} GB · {}", u, tot, sm.gpu_name),
                            (_, Some(tot)) if tot >= 0.5 => format!("{:.1} GB · {}", tot, sm.gpu_name),
                            _ if !sm.gpu_name.is_empty() => sm.gpu_name.clone(),
                            _ => "No GPU".into(),
                        };
                        let gpu_frac = match (sm.gpu_vram_used_gb, sm.gpu_vram_total_gb) {
                            (Some(u), Some(tot)) if tot > 0.1 => (u / tot).clamp(0.0, 1.0),
                            _ => (anim.sys_gpu_smooth.value / 100.0).clamp(0.0, 1.0),
                        };
                        self.draw_bento_card(
                            ctx, rect, SysCardKind::Gpu, "GPU", &gpu_badge, &gpu_val, &gpu_sub,
                            gpu_col, Some((&sm.gpu_hist, 100.0)), None, gpu_frac,
                            warn_dot, spark_glow, activity, anim, tokens, overview_a, allow_grid_hits, hits,
                        );
                    }
                    SysCardKind::Ram => {
                        let ram_badge = if sm.ram_total_gb > 0.0 { format!("{:.0}%", anim.sys_ram_smooth.value) } else { "N/A".into() };
                        let ram_val = if sm.ram_total_gb > 0.0 { format!("{:.1} GB", sm.ram_used_gb) } else { "N/A".into() };
                        let ram_sub = if sm.ram_total_gb > 0.0 { format!("{:.1} GB free", sm.ram_avail_gb) } else { "Memory".into() };
                        self.draw_bento_card(
                            ctx, rect, SysCardKind::Ram, "RAM", &ram_badge, &ram_val, &ram_sub,
                            ram_col, Some((&sm.ram_hist, 100.0)), None, (anim.sys_ram_smooth.value / 100.0).clamp(0.0, 1.0),
                            false, spark_glow, activity, anim, tokens, overview_a, allow_grid_hits, hits,
                        );
                    }
                    SysCardKind::Network => {
                        let net_badge = if sm.net_label.is_empty() { "Link" } else { &sm.net_label };
                        let net_val = format!("↓ {}", fmt_rate_kbps(anim.sys_net_down_smooth.value));
                        let net_sub = format!("↑ {}", fmt_rate_kbps(anim.sys_net_up_smooth.value));
                        self.draw_bento_card(
                            ctx, rect, SysCardKind::Network, "NET", net_badge, &net_val, &net_sub,
                            net_col, Some((&sm.net_down_hist, sm.net_peak_kbps.max(64.0))), Some((&sm.net_up_hist, rgba(255, 255, 255, 0.35))),
                            (anim.sys_net_down_smooth.value / sm.net_peak_kbps.max(64.0)).clamp(0.0, 1.0),
                            false, spark_glow, activity, anim, tokens, overview_a, allow_grid_hits, hits,
                        );
                    }
                    SysCardKind::Storage => {
                        let disk_badge = match sm.disk_active_pct {
                            Some(a) => format!("{:.0}% io", a),
                            None if sm.disk_total_gb > 0.0 => format!("{:.0}% used", sm.disk_pct),
                            None => "N/A".into(),
                        };
                        let disk_val = if sm.disk_total_gb > 0.0 {
                            format!("{:.0}%", sm.disk_pct)
                        } else {
                            "N/A".into()
                        };
                        let disk_sub = if let Some(tp) = sm.disk_throughput_kbps {
                            format!("{:.0} GB free · {}", sm.disk_free_gb, fmt_rate_kbps(tp))
                        } else if sm.disk_total_gb > 0.0 {
                            format!("{:.0} / {:.0} GB free", sm.disk_free_gb, sm.disk_total_gb)
                        } else {
                            "Storage".into()
                        };
                        self.draw_bento_card(
                            ctx, rect, SysCardKind::Storage, "DISK", &disk_badge, &disk_val, &disk_sub,
                            disk_col, Some((&sm.disk_hist, 100.0)), None, (sm.disk_pct / 100.0).clamp(0.0, 1.0),
                            false, spark_glow, activity, anim, tokens, overview_a, allow_grid_hits, hits,
                        );
                    }
                    SysCardKind::Battery => {
                        let bat_title = if sm.battery_pct.is_some() { "BAT" } else { "PWR" };
                        let bat_badge = if sm.battery_saver {
                            "Sav"
                        } else {
                            match sm.battery_status {
                                BatteryStatus::Charging => "Chg",
                                BatteryStatus::FullOnAc => "Full",
                                BatteryStatus::PluggedIdle => "AC",
                                BatteryStatus::Discharging => "Bat",
                                BatteryStatus::NoBattery => "AC",
                            }
                        };
                        let bat_val = match sm.battery_pct {
                            Some(_) => format!("{:.0}%", anim.sys_bat_smooth.value),
                            None => "AC".into(),
                        };
                        let bat_sub = if let Some(secs) = sm.battery_life_secs {
                            format!("{} left", fmt_short_duration(secs as u64))
                        } else {
                            match sm.battery_status {
                                BatteryStatus::Charging => "Charging".into(),
                                BatteryStatus::FullOnAc => "Full · AC".into(),
                                BatteryStatus::PluggedIdle => "Plugged AC".into(),
                                _ if !sm.power_mode.is_empty() => sm.power_mode.clone(),
                                _ => "AC Power".into(),
                            }
                        };
                        self.draw_bento_card(
                            ctx, rect, SysCardKind::Battery, bat_title, bat_badge, &bat_val, &bat_sub,
                            bat_col, None, None,
                            sm.battery_pct.map(|p| (p as f32 / 100.0).clamp(0.0, 1.0)).unwrap_or(1.0),
                            false, spark_glow, activity, anim, tokens, overview_a, allow_grid_hits, hits,
                        );
                    }
                    SysCardKind::Processes => {}
                }
            }

            // Bottom telemetry footer strip + On-Demand Processes & Pause chips
            let fan_txt = match sm.fan_rpm {
                Some(rpm) => format!("Fan {} RPM", rpm),
                None => "Fan N/A".into(),
            };
            let pwr_txt = if sm.power_mode.is_empty() { "Balanced" } else { &sm.power_mode };
            let game_tag = if activity.in_fullscreen_game { " · Game Eco" } else { "" };
            let info_txt = format!("{}  ·  Up {}  ·  {}{}", pwr_txt, fmt_short_duration(sm.uptime_secs), fan_txt, game_tag);
            self.draw_tabular_text(
                ctx,
                &self.fmt_small,
                &info_txt,
                D2D_RECT_F {
                    left: content_x + 2.0,
                    top: foot_y,
                    right: content_x + content_w - 114.0,
                    bottom: foot_y + 22.0,
                },
                mul_alpha(tokens.text_secondary, overview_a),
            );

            let pause_sz = 22.0;
            let pause_x = content_x + content_w - pause_sz;
            let proc_w = 84.0;
            let proc_x = pause_x - 6.0 - proc_w;
            let proc_hov = activity.hovered_action == Some(HitAction::SysMonToggleCard(SysCardKind::Processes));
            self.brush.SetColor(&rgba(255, 255, 255, if proc_hov { 0.16 } else { 0.08 } * overview_a));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: proc_x, top: foot_y, right: proc_x + proc_w, bottom: foot_y + 22.0 },
                    radiusX: 11.0,
                    radiusY: 11.0,
                },
                &self.brush,
            );
            self.brush.SetColor(&rgba(255, 255, 255, 0.16 * overview_a));
            ctx.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: proc_x + 0.5, top: foot_y + 0.5, right: proc_x + proc_w - 0.5, bottom: foot_y + 21.5 },
                    radiusX: 10.5,
                    radiusY: 10.5,
                },
                &self.brush,
                0.8,
                None,
            );
            self.draw_text(
                ctx,
                &self.fmt_center,
                "Processes",
                D2D_RECT_F { left: proc_x, top: foot_y, right: proc_x + proc_w, bottom: foot_y + 22.0 },
                mul_alpha(tokens.text_primary, overview_a),
            );
            if allow_grid_hits {
                hits.push(HitRegion {
                    x: proc_x,
                    y: foot_y,
                    w: proc_w,
                    h: 22.0,
                    action: HitAction::SysMonToggleCard(SysCardKind::Processes),
                });
            }

            let pause_hov = activity.hovered_action == Some(HitAction::SysMonToggleEnabled);
            self.brush.SetColor(&if pause_hov {
                rgba(248, 113, 113, 0.25 * overview_a)
            } else {
                rgba(255, 255, 255, 0.07 * overview_a)
            });
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: pause_x + pause_sz * 0.5, y: foot_y + 11.0 },
                    radiusX: 11.0,
                    radiusY: 11.0,
                },
                &self.brush,
            );
            self.draw_power_glyph(
                ctx,
                pause_x + pause_sz * 0.5,
                foot_y + 11.0,
                4.8,
                mul_alpha(if pause_hov { tokens.crimson } else { tokens.text_secondary }, overview_a),
            );
            if allow_grid_hits {
                hits.push(HitRegion {
                    x: pause_x,
                    y: foot_y,
                    w: pause_sz,
                    h: 22.0,
                    action: HitAction::SysMonToggleEnabled,
                });
            }
        }

        // Shared-element Card Expansion overlay
        if let Some(card) = activity.sysmon.anim_card {
            if det_t > 0.02 {
                let src = card_slots
                    .iter()
                    .find(|(k, _)| *k == card)
                    .map(|(_, r)| *r)
                    .unwrap_or(D2D_RECT_F {
                        left: content_x + content_w - 112.0,
                        top: foot_y,
                        right: content_x + content_w - 28.0,
                        bottom: foot_y + 22.0,
                    });
                let dst = D2D_RECT_F {
                    left: content_x,
                    top: grid_y,
                    right: content_x + content_w,
                    bottom: grid_y + row1_h + gap + row2_h + 34.0,
                };
                let cur = D2D_RECT_F {
                    left: lerp(src.left, dst.left, det_t),
                    top: lerp(src.top, dst.top, det_t),
                    right: lerp(src.right, dst.right, det_t),
                    bottom: lerp(src.bottom, dst.bottom, det_t),
                };
                self.draw_sysmon_detail_card(
                    ctx, cur, card, activity, cfg, anim, tokens, alpha, det_t, push_hits, hits,
                );
            }
        }

        if push_hits {
            if let Some(hov) = activity.hovered_action {
                let tip: Option<String> = match hov {
                    HitAction::SysMonSetPerfMode(SysMonPerfMode::Eco) => Some("Eco · 2.5s sample".into()),
                    HitAction::SysMonSetPerfMode(SysMonPerfMode::Balanced) => Some("Balanced · 1.0s".into()),
                    HitAction::SysMonSetPerfMode(SysMonPerfMode::RealTime) => Some("Live · 0.5s sample".into()),
                    HitAction::SysMonToggleCompact => Some(if cfg.sysmon.compact_enabled { "Compact: On".into() } else { "Compact: Off".into() }),
                    HitAction::SysMonToggleEnabled => Some("Pause Monitor".into()),
                    HitAction::OpenSettings => Some("Preferences".into()),
                    HitAction::SysMonCloseDetail => Some("Back to Grid".into()),
                    HitAction::SysMonMoveCard(_, d) => Some(if d < 0 { "Move Left".into() } else { "Move Right".into() }),
                    HitAction::SysMonHideCard(_) => Some("Hide Card".into()),
                    HitAction::SysMonSelectGpu(None) => Some("Auto-select GPU".into()),
                    HitAction::SysMonSelectGpu(Some(_)) => Some("Pin this GPU".into()),
                    HitAction::SysMonToggleCard(k) => Some(match k {
                        SysCardKind::Cpu => "CPU · Click for details".into(),
                        SysCardKind::Gpu => if activity.sysmon.gpu_adapters.len() > 1 { "GPU · Switch / VRAM".into() } else { "GPU · Click for VRAM".into() },
                        SysCardKind::Ram => "RAM · Allocation & apps".into(),
                        SysCardKind::Network => "Network · Live I/O".into(),
                        SysCardKind::Storage => "Disk · Drives & I/O".into(),
                        SysCardKind::Battery => "Power & Sensors".into(),
                        SysCardKind::Processes => "Top Apps (On-Demand)".into(),
                    }),
                    _ => None,
                };
                if let (Some(lbl), Some(reg)) = (tip, hits.iter().find(|r| r.action == hov)) {
                    let tx = (reg.x + reg.w * 0.5).clamp(cap.x + 56.0, cap.x + cap.w - 56.0);
                    let ty = (reg.y - 11.0).max(cap.y + 12.0);
                    self.draw_floating_pill(ctx, tx, ty, &lbl, tokens, alpha * 0.96);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sysmon_disabled(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        body_y: f32,
        w: f32,
        cfg: &Config,
        activity: &ActivityManager,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let card_y = body_y + 4.0;
        let card_h = 102.0;
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: x, top: card_y, right: x + w, bottom: card_y + card_h },
            radiusX: 16.0,
            radiusY: 16.0,
        };
        if let Ok(bg) = make_vertical_gradient(
            ctx,
            card_y,
            card_y + card_h,
            rgba(56, 189, 248, 0.10 * alpha),
            rgba(255, 255, 255, 0.03 * alpha),
        ) {
            ctx.FillRoundedRectangle(&rr, &bg);
        } else {
            self.brush.SetColor(&mul_alpha(tokens.pill_ctrl_bg, alpha));
            ctx.FillRoundedRectangle(&rr, &self.brush);
        }
        self.brush.SetColor(&rgba(255, 255, 255, 0.16 * alpha));
        ctx.DrawRoundedRectangle(&rr, &self.brush, 0.9, None);

        // Vector emblem
        let em_cx = x + 32.0;
        let em_cy = card_y + 34.0;
        let accent = rgba(56, 189, 248, 1.0);
        self.brush.SetColor(&mul_alpha(accent, 0.18 * alpha));
        ctx.FillEllipse(
            &D2D1_ELLIPSE { point: D2D_POINT_2F { x: em_cx, y: em_cy }, radiusX: 17.0, radiusY: 17.0 },
            &self.brush,
        );
        self.draw_cpu_icon(ctx, em_cx, em_cy, 7.2, mul_alpha(accent, alpha));

        self.draw_text(
            ctx,
            &self.fmt_title,
            "System Monitoring Paused",
            D2D_RECT_F { left: x + 60.0, top: card_y + 14.0, right: x + w - 16.0, bottom: card_y + 36.0 },
            mul_alpha(tokens.text_primary, alpha),
        );
        self.draw_text(
            ctx,
            &self.fmt_small,
            "Zero CPU, zero GPU wake · N/A sensors never spoofed",
            D2D_RECT_F { left: x + 60.0, top: card_y + 34.0, right: x + w - 16.0, bottom: card_y + 54.0 },
            mul_alpha(tokens.text_secondary, alpha),
        );

        let btn_w = 132.0;
        let btn_h = 28.0;
        let btn_x = x + w - btn_w - 14.0;
        let btn_y = card_y + card_h - btn_h - 12.0;
        let hov = activity.hovered_action == Some(HitAction::SysMonToggleEnabled);
        let scl = self.ctrl_scale(activity, anim, HitAction::SysMonToggleEnabled);
        let bx = btn_x + btn_w * 0.5 * (1.0 - scl);
        let by = btn_y + btn_h * 0.5 * (1.0 - scl);
        let bw = btn_w * scl;
        let bh = btn_h * scl;
        let btn_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: bx, top: by, right: bx + bw, bottom: by + bh },
            radiusX: bh * 0.5,
            radiusY: bh * 0.5,
        };
        self.brush.SetColor(&rgba(56, 189, 248, if hov { 0.34 } else { 0.24 } * alpha));
        ctx.FillRoundedRectangle(&btn_rr, &self.brush);
        self.brush.SetColor(&rgba(125, 211, 252, 0.55 * alpha));
        ctx.DrawRoundedRectangle(&btn_rr, &self.brush, 0.9, None);
        self.draw_text(
            ctx,
            &self.fmt_center,
            "Enable Monitoring",
            btn_rr.rect,
            mul_alpha(tokens.text_primary, alpha),
        );
        if push_hits {
            hits.push(HitRegion {
                x: btn_x,
                y: btn_y,
                w: btn_w,
                h: btn_h,
                action: HitAction::SysMonToggleEnabled,
            });
        }

        let mode_lbl = format!("Mode: {} · Instant native PDH", cfg.sysmon.perf_mode.label());
        self.draw_text(
            ctx,
            &self.fmt_small,
            &mode_lbl,
            D2D_RECT_F { left: x + 16.0, top: btn_y, right: btn_x - 10.0, bottom: btn_y + btn_h },
            mul_alpha(tokens.text_secondary, alpha * 0.85),
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_bento_card(
        &self,
        ctx: &ID2D1DeviceContext,
        rect: D2D_RECT_F,
        kind: SysCardKind,
        title: &str,
        badge: &str,
        value: &str,
        sub: &str,
        accent: D2D1_COLOR_F,
        hist: Option<(&crate::activity::types::RingHistory<SYSMON_HIST_LEN>, f32)>,
        hist2: Option<(&crate::activity::types::RingHistory<SYSMON_HIST_LEN>, D2D1_COLOR_F)>,
        bar_frac: f32,
        warn_dot: bool,
        spark_glow: bool,
        activity: &ActivityManager,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let act = HitAction::SysMonToggleCard(kind);
        let hov = activity.hovered_action == Some(act);
        let scl = if activity.pressed_action == Some(act) {
            anim.press_scale.value
        } else if hov {
            1.02
        } else {
            1.0
        };
        let cx = (rect.left + rect.right) * 0.5;
        let cy = (rect.top + rect.bottom) * 0.5;
        let w = (rect.right - rect.left) * scl;
        let h = (rect.bottom - rect.top) * scl;
        let r_rect = D2D_RECT_F { left: cx - w * 0.5, top: cy - h * 0.5, right: cx + w * 0.5, bottom: cy + h * 0.5 };
        let rr = D2D1_ROUNDED_RECT { rect: r_rect, radiusX: 13.0, radiusY: 13.0 };

        // Spatial glass card surface with subtle category tint & inner reflection
        if let Ok(g) = make_vertical_gradient(
            ctx,
            r_rect.top,
            r_rect.bottom,
            mul_alpha(accent, if hov { 0.15 } else { 0.09 } * alpha),
            rgba(255, 255, 255, if hov { 0.07 } else { 0.035 } * alpha),
        ) {
            ctx.FillRoundedRectangle(&rr, &g);
        } else {
            self.brush.SetColor(&mul_alpha(tokens.pill_ctrl_bg, alpha));
            ctx.FillRoundedRectangle(&rr, &self.brush);
        }
        if let Ok(rim) = make_vertical_gradient(
            ctx,
            r_rect.top,
            r_rect.bottom,
            rgba(255, 255, 255, if hov { 0.30 } else { 0.17 } * alpha),
            mul_alpha(accent, 0.18 * alpha),
        ) {
            ctx.DrawRoundedRectangle(&rr, &rim, 0.9, None);
        }

        // Row A: Vector icon + category title + right status badge
        let icx = r_rect.left + 15.0;
        let icy = r_rect.top + 13.0;
        match kind {
            SysCardKind::Cpu => self.draw_cpu_icon(ctx, icx, icy, 4.5, mul_alpha(accent, alpha)),
            SysCardKind::Gpu => self.draw_gpu_icon(ctx, icx, icy, 4.6, mul_alpha(accent, alpha)),
            SysCardKind::Ram => self.draw_ram_icon(ctx, icx, icy, 4.6, mul_alpha(accent, alpha)),
            SysCardKind::Network => self.draw_net_icon(ctx, icx, icy, 4.6, mul_alpha(accent, alpha)),
            SysCardKind::Storage => self.draw_disk_icon(ctx, icx, icy, 4.6, mul_alpha(accent, alpha)),
            SysCardKind::Battery => self.draw_battery_icon(
                ctx, icx, icy, 4.8, bar_frac, activity.sysmon.charging, mul_alpha(accent, alpha),
            ),
            SysCardKind::Processes => {}
        }
        self.draw_text(
            ctx,
            &self.fmt_small,
            title,
            D2D_RECT_F { left: r_rect.left + 25.0, top: r_rect.top + 6.0, right: r_rect.left + 68.0, bottom: r_rect.top + 20.0 },
            mul_alpha(tokens.text_secondary, alpha),
        );
        let badge_r = if warn_dot { r_rect.right - 17.0 } else { r_rect.right - 10.0 };
        if warn_dot {
            self.brush.SetColor(&mul_alpha(accent, alpha));
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: r_rect.right - 12.0, y: icy },
                    radiusX: 2.3,
                    radiusY: 2.3,
                },
                &self.brush,
            );
        }
        self.draw_tabular_text(
            ctx,
            &self.fmt_right,
            badge,
            D2D_RECT_F { left: r_rect.left + 52.0, top: r_rect.top + 6.0, right: badge_r, bottom: r_rect.top + 20.0 },
            mul_alpha(accent, 0.95 * alpha),
        );

        // Row B: Hero Tabular Metric + Secondary Hardware Info
        let sp_w = if hist.is_some() && w >= 126.0 { 38.0 } else if hist.is_some() { 26.0 } else { 0.0 };
        self.draw_tabular_text(
            ctx,
            &self.fmt_metric_lg,
            value,
            D2D_RECT_F {
                left: r_rect.left + 10.0,
                top: r_rect.top + 22.0,
                right: r_rect.right - 12.0 - sp_w,
                bottom: r_rect.top + 44.0,
            },
            mul_alpha(tokens.text_primary, alpha),
        );
        self.draw_tabular_text(
            ctx,
            &self.fmt_small,
            sub,
            D2D_RECT_F {
                left: r_rect.left + 10.0,
                top: r_rect.bottom - 22.0,
                right: r_rect.right - 10.0,
                bottom: r_rect.bottom - 7.0,
            },
            mul_alpha(tokens.text_secondary, alpha * 0.90),
        );

        // Right-aligned lightweight sparkline graph
        if let Some((ring, max_v)) = hist {
            let sx = r_rect.right - 10.0 - sp_w;
            let sy = r_rect.top + 25.0;
            let sh = 17.0;
            self.draw_sparkline(ctx, sx, sy, sp_w, sh, ring, max_v, accent, hist2, spark_glow, alpha);
        }

        // Bottom liquid fill progress bar
        let bar_l = r_rect.left + 10.0;
        let bar_r = r_rect.right - 10.0;
        let bar_w = (bar_r - bar_l).max(12.0);
        let bar_y = r_rect.bottom - 5.5;
        self.brush.SetColor(&rgba(255, 255, 255, 0.10 * alpha));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: bar_l, top: bar_y, right: bar_r, bottom: bar_y + 2.4 },
                radiusX: 1.2,
                radiusY: 1.2,
            },
            &self.brush,
        );
        if bar_frac > 0.01 {
            self.brush.SetColor(&mul_alpha(accent, 0.90 * alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bar_l,
                        top: bar_y,
                        right: bar_l + (bar_w * bar_frac.clamp(0.0, 1.0)).max(3.0),
                        bottom: bar_y + 2.4,
                    },
                    radiusX: 1.2,
                    radiusY: 1.2,
                },
                &self.brush,
            );
        }

        if push_hits {
            hits.push(HitRegion {
                x: rect.left,
                y: rect.top,
                w: rect.right - rect.left,
                h: rect.bottom - rect.top,
                action: act,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sysmon_detail_card(
        &self,
        ctx: &ID2D1DeviceContext,
        rect: D2D_RECT_F,
        kind: SysCardKind,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        et: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let a = alpha * smoothstep01(et);
        let sm = &activity.sysmon;
        let warn = cfg.sysmon.warn_temp_c;
        let crit = cfg.sysmon.crit_temp_c;
        let gpu_warn = sm.gpu_temp_warn_c.map(|w| w.min(warn)).unwrap_or(warn);
        let gpu_crit = sm.gpu_temp_crit_c.map(|c| c.min(crit)).unwrap_or(crit);
        let accent = match kind {
            SysCardKind::Cpu => temp_accent_with_caps(rgba(56, 189, 248, 1.0), sm.cpu_temp_c, warn, crit),
            SysCardKind::Gpu => temp_accent_with_caps(rgba(167, 139, 250, 1.0), sm.gpu_temp_c, gpu_warn, gpu_crit),
            SysCardKind::Ram => rgba(52, 211, 153, 1.0),
            SysCardKind::Network => rgba(45, 212, 191, 1.0),
            SysCardKind::Storage => rgba(245, 158, 11, 1.0),
            SysCardKind::Battery => rgba(74, 222, 128, 1.0),
            SysCardKind::Processes => tokens.accent,
        };
        let rr = D2D1_ROUNDED_RECT { rect, radiusX: 15.0, radiusY: 15.0 };
        self.brush.SetColor(&rgba(14, 17, 24, 0.96 * a));
        ctx.FillRoundedRectangle(&rr, &self.brush);
        if let Ok(g) = make_vertical_gradient(
            ctx,
            rect.top,
            rect.bottom,
            mul_alpha(accent, 0.14 * a),
            rgba(255, 255, 255, 0.03 * a),
        ) {
            ctx.FillRoundedRectangle(&rr, &g);
        }
        self.brush.SetColor(&mul_alpha(accent, 0.42 * a));
        ctx.DrawRoundedRectangle(&rr, &self.brush, 1.0, None);

        if et < 0.35 {
            return;
        }
        let body_a = alpha * smoothstep01((et - 0.35) / 0.65);
        let spark_glow = cfg.sysmon.perf_mode != SysMonPerfMode::Eco;

        let title = match kind {
            SysCardKind::Cpu => "CPU & Thermal Telemetry",
            SysCardKind::Gpu => "GPUs & Hardware Selection",
            SysCardKind::Ram => "Memory Allocation",
            SysCardKind::Network => "Network Throughput",
            SysCardKind::Storage => "Storage Volumes & I/O",
            SysCardKind::Battery => "Power & Sensors",
            SysCardKind::Processes => "Top Resource Processes",
        };
        let right_controls_w = if kind == SysCardKind::Processes { 72.0 } else { 156.0 };
        self.draw_text(
            ctx,
            &self.fmt_title,
            title,
            D2D_RECT_F { left: rect.left + 12.0, top: rect.top + 8.0, right: rect.right - right_controls_w, bottom: rect.top + 28.0 },
            mul_alpha(tokens.text_primary, body_a),
        );

        let back_w = 54.0;
        let back_x = rect.right - back_w - 10.0;
        let back_y = rect.top + 8.0;
        let back_hov = activity.hovered_action == Some(HitAction::SysMonCloseDetail);
        self.brush.SetColor(&rgba(255, 255, 255, if back_hov { 0.18 } else { 0.09 } * body_a));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: back_x, top: back_y, right: back_x + back_w, bottom: back_y + 20.0 },
                radiusX: 10.0,
                radiusY: 10.0,
            },
            &self.brush,
        );
        self.draw_text(
            ctx,
            &self.fmt_center,
            "← Grid",
            D2D_RECT_F { left: back_x, top: back_y, right: back_x + back_w, bottom: back_y + 20.0 },
            mul_alpha(tokens.text_primary, body_a),
        );
        if push_hits {
            hits.push(HitRegion {
                x: back_x,
                y: back_y,
                w: back_w,
                h: 20.0,
                action: HitAction::SysMonCloseDetail,
            });
        }

        // Inline card reorder (◀ ▶) + Hide buttons for dashboard Bento cards
        if kind != SysCardKind::Processes {
            let hide_w = 36.0;
            let hide_x = back_x - 5.0 - hide_w;
            let hide_hov = activity.hovered_action == Some(HitAction::SysMonHideCard(kind));
            self.brush.SetColor(&rgba(248, 113, 113, if hide_hov { 0.25 } else { 0.08 } * body_a));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: hide_x, top: back_y, right: hide_x + hide_w, bottom: back_y + 20.0 },
                    radiusX: 10.0,
                    radiusY: 10.0,
                },
                &self.brush,
            );
            self.draw_text(
                ctx,
                &self.fmt_center,
                "Hide",
                D2D_RECT_F { left: hide_x, top: back_y, right: hide_x + hide_w, bottom: back_y + 20.0 },
                mul_alpha(if hide_hov { tokens.crimson } else { tokens.text_secondary }, body_a),
            );
            if push_hits {
                hits.push(HitRegion { x: hide_x, y: back_y, w: hide_w, h: 20.0, action: HitAction::SysMonHideCard(kind) });
            }

            let step_w = 20.0;
            let right_x = hide_x - 4.0 - step_w;
            let left_x = right_x - 3.0 - step_w;
            for (sx, dir, glyph) in [(left_x, -1, "◀"), (right_x, 1, "▶")] {
                let act = HitAction::SysMonMoveCard(kind, dir);
                let hov = activity.hovered_action == Some(act);
                self.brush.SetColor(&rgba(255, 255, 255, if hov { 0.16 } else { 0.07 } * body_a));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: sx, top: back_y, right: sx + step_w, bottom: back_y + 20.0 },
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    &self.brush,
                );
                self.draw_text(
                    ctx,
                    &self.fmt_center,
                    glyph,
                    D2D_RECT_F { left: sx, top: back_y, right: sx + step_w, bottom: back_y + 20.0 },
                    mul_alpha(tokens.text_secondary, body_a),
                );
                if push_hits {
                    hits.push(HitRegion { x: sx, y: back_y, w: step_w, h: 20.0, action: act });
                }
            }
        }

        let inner_l = rect.left + 12.0;
        let inner_r = rect.right - 12.0;
        let row_y = rect.top + 34.0;

        match kind {
            SysCardKind::Cpu => {
                let info = format!(
                    "{} · {} threads · {}",
                    sm.cpu_name,
                    sm.cpu_cores,
                    sm.cpu_freq_ghz.map(|f| format!("{:.2} GHz", f)).unwrap_or_else(|| "Freq N/A".into())
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_small,
                    &info,
                    D2D_RECT_F { left: inner_l, top: row_y, right: inner_r, bottom: row_y + 18.0 },
                    mul_alpha(tokens.text_secondary, body_a),
                );
                let big = format!(
                    "Load {:.1}%   ·   Temp {} (Warn {:.0}°C)",
                    anim.sys_cpu_smooth.value,
                    sm.cpu_temp_c.map(|t| format!("{:.1}°C", t)).unwrap_or_else(|| "N/A".into()),
                    warn
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_title,
                    &big,
                    D2D_RECT_F { left: inner_l, top: row_y + 18.0, right: inner_r, bottom: row_y + 38.0 },
                    mul_alpha(tokens.text_primary, body_a),
                );
                self.draw_sparkline(
                    ctx, inner_l, row_y + 42.0, inner_r - inner_l, 32.0, &sm.cpu_hist, 100.0, accent, None, spark_glow, body_a,
                );
                self.draw_process_rows(ctx, inner_l, row_y + 82.0, inner_r - inner_l, 3, &sm.top_processes, accent, tokens, body_a);
            }
            SysCardKind::Gpu => {
                let mode_tag = match cfg.sysmon.selected_gpu {
                    Some(_) => format!("Selected: {} · Click adapter below to switch", sm.gpu_name),
                    None => format!("Auto GPU: {} · Click adapter or Auto", sm.gpu_name),
                };
                self.draw_text(
                    ctx,
                    &self.fmt_small,
                    &mode_tag,
                    D2D_RECT_F { left: inner_l, top: row_y, right: inner_r - 50.0, bottom: row_y + 18.0 },
                    mul_alpha(tokens.text_secondary, body_a),
                );
                let auto_sel = cfg.sysmon.selected_gpu.is_none();
                let auto_hov = activity.hovered_action == Some(HitAction::SysMonSelectGpu(None));
                let auto_rect = D2D_RECT_F { left: inner_r - 44.0, top: row_y, right: inner_r, bottom: row_y + 18.0 };
                self.brush.SetColor(&if auto_sel {
                    mul_alpha(accent, 0.28 * body_a)
                } else {
                    rgba(255, 255, 255, if auto_hov { 0.16 } else { 0.08 } * body_a)
                });
                ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: auto_rect, radiusX: 9.0, radiusY: 9.0 }, &self.brush);
                self.draw_text(
                    ctx,
                    &self.fmt_center,
                    "Auto",
                    auto_rect,
                    mul_alpha(if auto_sel { tokens.text_primary } else { tokens.text_secondary }, body_a),
                );
                if push_hits {
                    hits.push(HitRegion {
                        x: auto_rect.left,
                        y: auto_rect.top,
                        w: 44.0,
                        h: 18.0,
                        action: HitAction::SysMonSelectGpu(None),
                    });
                }

                self.draw_sparkline(
                    ctx, inner_l, row_y + 22.0, inner_r - inner_l, 28.0, &sm.gpu_hist, 100.0, accent, None, spark_glow, body_a,
                );
                let mut y = row_y + 56.0;
                if sm.gpu_adapters.is_empty() {
                    self.draw_text(
                        ctx,
                        &self.fmt_small,
                        "No hardware GPU detected",
                        D2D_RECT_F { left: inner_l, top: y, right: inner_r, bottom: y + 20.0 },
                        mul_alpha(tokens.text_secondary, body_a),
                    );
                } else {
                    for (idx, g) in sm.gpu_adapters.iter().take(3).enumerate() {
                        let is_active = sm.active_gpu_idx == Some(idx);
                        let is_pinned = cfg.sysmon.selected_gpu == Some(idx);
                        let act = HitAction::SysMonSelectGpu(Some(idx));
                        let hov = activity.hovered_action == Some(act);
                        let row_rect = D2D_RECT_F { left: inner_l, top: y, right: inner_r, bottom: y + 22.0 };
                        let row_rr = D2D1_ROUNDED_RECT { rect: row_rect, radiusX: 8.0, radiusY: 8.0 };
                        self.brush.SetColor(&if is_active {
                            mul_alpha(accent, if hov { 0.24 } else { 0.16 } * body_a)
                        } else {
                            rgba(255, 255, 255, if hov { 0.12 } else { 0.05 } * body_a)
                        });
                        ctx.FillRoundedRectangle(&row_rr, &self.brush);
                        if is_pinned {
                            self.brush.SetColor(&mul_alpha(accent, 0.55 * body_a));
                            ctx.DrawRoundedRectangle(&row_rr, &self.brush, 0.9, None);
                        }

                        let st = if g.sleeping {
                            "Sleeping".to_string()
                        } else if let Some(u) = g.util_pct {
                            format!("{:.0}%", u)
                        } else {
                            "Active".to_string()
                        };
                        let temp = g.temp_c.map(|t| format!(" · {:.0}°C", t)).unwrap_or_default();
                        let vram = match g.vram_used_gb {
                            Some(u) if g.vram_total_gb >= 0.5 => format!("{:.1}/{:.1} GB", u, g.vram_total_gb),
                            _ if g.vram_total_gb >= 0.5 => format!("{:.1} GB VRAM", g.vram_total_gb),
                            _ => "Shared".into(),
                        };
                        let left_lbl = format!("{}{}", if is_active { "● " } else { "○ " }, g.name);
                        let right_lbl = format!("{}{} · {}", st, temp, vram);
                        self.draw_text(
                            ctx,
                            &self.fmt_small,
                            &left_lbl,
                            D2D_RECT_F { left: inner_l + 8.0, top: y, right: inner_r - 170.0, bottom: y + 22.0 },
                            mul_alpha(if g.sleeping && !is_active { tokens.text_secondary } else { tokens.text_primary }, body_a),
                        );
                        self.draw_tabular_text(
                            ctx,
                            &self.fmt_right,
                            &right_lbl,
                            D2D_RECT_F { left: inner_r - 172.0, top: y, right: inner_r - 8.0, bottom: y + 22.0 },
                            mul_alpha(if is_active { accent } else { tokens.text_secondary }, body_a),
                        );
                        if push_hits {
                            hits.push(HitRegion {
                                x: inner_l,
                                y,
                                w: inner_r - inner_l,
                                h: 22.0,
                                action: act,
                            });
                        }
                        y += 26.0;
                    }
                }
            }
            SysCardKind::Ram => {
                let info = format!(
                    "Used {:.2} GB / {:.1} GB Total  ·  {:.2} GB Available ({:.0}%)",
                    sm.ram_used_gb, sm.ram_total_gb, sm.ram_avail_gb, anim.sys_ram_smooth.value
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_small,
                    &info,
                    D2D_RECT_F { left: inner_l, top: row_y, right: inner_r, bottom: row_y + 20.0 },
                    mul_alpha(tokens.text_primary, body_a),
                );
                self.draw_sparkline(
                    ctx, inner_l, row_y + 24.0, inner_r - inner_l, 34.0, &sm.ram_hist, 100.0, accent, None, spark_glow, body_a,
                );
                self.draw_process_rows(ctx, inner_l, row_y + 68.0, inner_r - inner_l, 3, &sm.top_processes, accent, tokens, body_a);
            }
            SysCardKind::Network => {
                let info = format!(
                    "Interface: {}   ·   Peak: {}",
                    if sm.net_label.is_empty() { "Active Link" } else { &sm.net_label },
                    fmt_rate_kbps(sm.net_peak_kbps)
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_small,
                    &info,
                    D2D_RECT_F { left: inner_l, top: row_y, right: inner_r, bottom: row_y + 18.0 },
                    mul_alpha(tokens.text_secondary, body_a),
                );
                let rates = format!(
                    "↓ {} Down    ·    ↑ {} Up",
                    fmt_rate_kbps(anim.sys_net_down_smooth.value),
                    fmt_rate_kbps(anim.sys_net_up_smooth.value)
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_title,
                    &rates,
                    D2D_RECT_F { left: inner_l, top: row_y + 20.0, right: inner_r, bottom: row_y + 42.0 },
                    mul_alpha(tokens.text_primary, body_a),
                );
                self.draw_sparkline(
                    ctx, inner_l, row_y + 48.0, inner_r - inner_l, 54.0, &sm.net_down_hist, sm.net_peak_kbps.max(64.0),
                    accent, Some((&sm.net_up_hist, rgba(255, 255, 255, 0.45))), spark_glow, body_a,
                );
            }
            SysCardKind::Storage => {
                let io_line = format!(
                    "Disk Activity: {}   ·   Throughput: {}",
                    sm.disk_active_pct.map(|p| format!("{:.1}%", p)).unwrap_or_else(|| "N/A".into()),
                    sm.disk_throughput_kbps.map(fmt_rate_kbps).unwrap_or_else(|| "N/A".into())
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_small,
                    &io_line,
                    D2D_RECT_F { left: inner_l, top: row_y, right: inner_r, bottom: row_y + 18.0 },
                    mul_alpha(tokens.text_primary, body_a),
                );
                self.draw_sparkline(
                    ctx, inner_l, row_y + 22.0, inner_r - inner_l, 32.0, &sm.disk_hist, 100.0, accent, None, spark_glow, body_a,
                );
                let mut y = row_y + 62.0;
                for d in sm.drives.iter().take(3) {
                    let row = format!(
                        "{}  {:.0} / {:.0} GB used  ({:.0} GB free · {:.0}%)",
                        d.letter, d.used_gb, d.total_gb, d.free_gb, d.pct
                    );
                    self.draw_tabular_text(
                        ctx,
                        &self.fmt_small,
                        &row,
                        D2D_RECT_F { left: inner_l, top: y, right: inner_r, bottom: y + 18.0 },
                        mul_alpha(tokens.text_secondary, body_a),
                    );
                    y += 20.0;
                }
            }
            SysCardKind::Battery => {
                let bat_str = match (sm.battery_pct, sm.battery_status) {
                    (Some(p), BatteryStatus::Charging) => format!("Battery: {}% · Charging", p),
                    (Some(p), BatteryStatus::FullOnAc) => format!("Battery: {}% · Full on AC Power", p),
                    (Some(p), BatteryStatus::PluggedIdle) => format!("Battery: {}% · Plugged In (AC Idle)", p),
                    (Some(p), BatteryStatus::Discharging) => match sm.battery_life_secs {
                        Some(secs) => format!("Battery: {}% · {} remaining", p, fmt_short_duration(secs as u64)),
                        None => format!("Battery: {}% · Discharging (estimating…)", p),
                    },
                    _ => "Power Source: AC / Desktop (No Battery)".into(),
                };
                let rows = [
                    bat_str,
                    format!(
                        "Windows Power Mode: {}{}",
                        if sm.power_mode.is_empty() { "Balanced" } else { &sm.power_mode },
                        if sm.battery_saver { " (Energy Saver Active)" } else { "" }
                    ),
                    format!("System Uptime: {}", fmt_short_duration(sm.uptime_secs)),
                    format!(
                        "Cooling Fan Sensor: {}",
                        sm.fan_rpm.map(|r| format!("{} RPM", r)).unwrap_or_else(|| "Unavailable (no OS fan sensor)".into())
                    ),
                ];
                for (i, txt) in rows.iter().enumerate() {
                    self.draw_tabular_text(
                        ctx,
                        &self.fmt_small,
                        txt,
                        D2D_RECT_F {
                            left: inner_l,
                            top: row_y + i as f32 * 24.0,
                            right: inner_r,
                            bottom: row_y + 20.0 + i as f32 * 24.0,
                        },
                        mul_alpha(if i == 0 { tokens.text_primary } else { tokens.text_secondary }, body_a),
                    );
                }
            }
            SysCardKind::Processes => {
                self.draw_process_rows(
                    ctx, inner_l, row_y + 2.0, inner_r - inner_l, 6, &sm.top_processes, accent, tokens, body_a,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_process_rows(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        max_rows: usize,
        procs: &[crate::activity::types::ProcessSummary],
        accent: D2D1_COLOR_F,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        if procs.is_empty() {
            self.draw_text(
                ctx,
                &self.fmt_small,
                "Sampling active processes…",
                D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + 20.0 },
                mul_alpha(tokens.text_secondary, alpha),
            );
            return;
        }
        for (i, p) in procs.iter().take(max_rows).enumerate() {
            let ry = y + i as f32 * 21.0;
            self.brush.SetColor(&rgba(255, 255, 255, 0.05 * alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: x, top: ry, right: x + w, bottom: ry + 18.0 },
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &self.brush,
            );
            let frac = (p.cpu_pct / 50.0).clamp(0.02, 1.0);
            self.brush.SetColor(&mul_alpha(accent, 0.22 * alpha));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: x, top: ry, right: x + (w * frac).max(8.0), bottom: ry + 18.0 },
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &self.brush,
            );
            self.draw_text(
                ctx,
                &self.fmt_small,
                &p.name,
                D2D_RECT_F { left: x + 7.0, top: ry, right: x + w - 108.0, bottom: ry + 18.0 },
                mul_alpha(tokens.text_primary, alpha),
            );
            let stats = format!("{:.1}%  ·  {:.0} MB", p.cpu_pct, p.mem_mb);
            self.draw_tabular_text(
                ctx,
                &self.fmt_right,
                &stats,
                D2D_RECT_F { left: x + w - 114.0, top: ry, right: x + w - 7.0, bottom: ry + 18.0 },
                mul_alpha(tokens.text_secondary, alpha),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sparkline(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        ring: &crate::activity::types::RingHistory<SYSMON_HIST_LEN>,
        max_val: f32,
        color: D2D1_COLOR_F,
        secondary: Option<(&crate::activity::types::RingHistory<SYSMON_HIST_LEN>, D2D1_COLOR_F)>,
        glow: bool,
        alpha: f32,
    ) {
        let mut buf = [0.0f32; SYSMON_HIST_LEN];
        let n = ring.copy_ordered(&mut buf);
        let denom = max_val.max(1.0);
        if let Some((ring2, col2)) = secondary {
            let mut buf2 = [0.0f32; SYSMON_HIST_LEN];
            let n2 = ring2.copy_ordered(&mut buf2);
            self.draw_polyline_slice(ctx, x, y, w, h, &buf2[..n2], denom, col2, 1.15, false, alpha);
        }
        self.draw_polyline_slice(ctx, x, y, w, h, &buf[..n], denom, color, 1.55, glow, alpha);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_polyline_slice(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        pts: &[f32],
        max_val: f32,
        color: D2D1_COLOR_F,
        stroke_w: f32,
        glow: bool,
        alpha: f32,
    ) {
        if pts.len() < 2 {
            self.brush.SetColor(&mul_alpha(color, 0.35 * alpha));
            let mid_y = y + h * 0.72;
            ctx.DrawLine(
                D2D_POINT_2F { x, y: mid_y },
                D2D_POINT_2F { x: x + w, y: mid_y },
                &self.brush,
                1.0,
                &self.round_stroke,
            );
            return;
        }
        if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = path.Open() {
                let count = pts.len();
                for (i, &val) in pts.iter().enumerate() {
                    let tx = x + (i as f32 / (count - 1) as f32) * w;
                    let frac = (val / max_val.max(1.0)).clamp(0.0, 1.0);
                    let ty = y + h - frac * (h - 2.0) - 1.0;
                    let p = D2D_POINT_2F { x: tx, y: ty };
                    if i == 0 {
                        sink.BeginFigure(p, D2D1_FIGURE_BEGIN_HOLLOW);
                    } else {
                        sink.AddLine(p);
                    }
                }
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if sink.Close().is_ok() {
                    if glow {
                        self.brush.SetColor(&mul_alpha(color, 0.25 * alpha));
                        ctx.DrawGeometry(&path, &self.brush, stroke_w + 1.8, &self.round_stroke);
                    }
                    self.brush.SetColor(&mul_alpha(color, 0.92 * alpha));
                    ctx.DrawGeometry(&path, &self.brush, stroke_w, &self.round_stroke);
                }
            }
        }
    }

    unsafe fn draw_cpu_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - s * 0.62, top: cy - s * 0.62, right: cx + s * 0.62, bottom: cy + s * 0.62 },
                radiusX: 1.5,
                radiusY: 1.5,
            },
            &self.brush,
            1.35,
            None,
        );
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - s * 0.24, top: cy - s * 0.24, right: cx + s * 0.24, bottom: cy + s * 0.24 },
                radiusX: 0.7,
                radiusY: 0.7,
            },
            &self.brush,
        );
        for d in [-0.32f32, 0.32] {
            ctx.DrawLine(D2D_POINT_2F { x: cx + d * s, y: cy - s * 0.62 }, D2D_POINT_2F { x: cx + d * s, y: cy - s * 0.96 }, &self.brush, 1.2, &self.round_stroke);
            ctx.DrawLine(D2D_POINT_2F { x: cx + d * s, y: cy + s * 0.62 }, D2D_POINT_2F { x: cx + d * s, y: cy + s * 0.96 }, &self.brush, 1.2, &self.round_stroke);
            ctx.DrawLine(D2D_POINT_2F { x: cx - s * 0.62, y: cy + d * s }, D2D_POINT_2F { x: cx - s * 0.96, y: cy + d * s }, &self.brush, 1.2, &self.round_stroke);
            ctx.DrawLine(D2D_POINT_2F { x: cx + s * 0.62, y: cy + d * s }, D2D_POINT_2F { x: cx + s * 0.96, y: cy + d * s }, &self.brush, 1.2, &self.round_stroke);
        }
    }

    unsafe fn draw_gpu_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - s * 0.95, top: cy - s * 0.56, right: cx + s * 0.95, bottom: cy + s * 0.56 },
                radiusX: 1.8,
                radiusY: 1.8,
            },
            &self.brush,
            1.35,
            None,
        );
        ctx.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx - s * 0.35, y: cy }, radiusX: s * 0.28, radiusY: s * 0.28 }, &self.brush, 1.15, None);
        ctx.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + s * 0.35, y: cy }, radiusX: s * 0.28, radiusY: s * 0.28 }, &self.brush, 1.15, None);
    }

    unsafe fn draw_ram_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - s * 0.95, top: cy - s * 0.45, right: cx + s * 0.95, bottom: cy + s * 0.35 },
                radiusX: 1.4,
                radiusY: 1.4,
            },
            &self.brush,
            1.35,
            None,
        );
        for off in [-0.52f32, 0.0, 0.52] {
            ctx.DrawLine(D2D_POINT_2F { x: cx + off * s, y: cy + s * 0.36 }, D2D_POINT_2F { x: cx + off * s, y: cy + s * 0.72 }, &self.brush, 1.3, &self.round_stroke);
        }
    }

    unsafe fn draw_net_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        let lx = cx - s * 0.38;
        let rx = cx + s * 0.38;
        ctx.DrawLine(D2D_POINT_2F { x: lx, y: cy - s * 0.72 }, D2D_POINT_2F { x: lx, y: cy + s * 0.62 }, &self.brush, 1.35, &self.round_stroke);
        ctx.DrawLine(D2D_POINT_2F { x: lx, y: cy + s * 0.62 }, D2D_POINT_2F { x: lx - s * 0.28, y: cy + s * 0.28 }, &self.brush, 1.35, &self.round_stroke);
        ctx.DrawLine(D2D_POINT_2F { x: lx, y: cy + s * 0.62 }, D2D_POINT_2F { x: lx + s * 0.28, y: cy + s * 0.28 }, &self.brush, 1.35, &self.round_stroke);
        ctx.DrawLine(D2D_POINT_2F { x: rx, y: cy + s * 0.72 }, D2D_POINT_2F { x: rx, y: cy - s * 0.62 }, &self.brush, 1.35, &self.round_stroke);
        ctx.DrawLine(D2D_POINT_2F { x: rx, y: cy - s * 0.62 }, D2D_POINT_2F { x: rx - s * 0.28, y: cy - s * 0.28 }, &self.brush, 1.35, &self.round_stroke);
        ctx.DrawLine(D2D_POINT_2F { x: rx, y: cy - s * 0.62 }, D2D_POINT_2F { x: rx + s * 0.28, y: cy - s * 0.28 }, &self.brush, 1.35, &self.round_stroke);
    }

    unsafe fn draw_disk_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx - s * 0.78, top: cy - s * 0.62, right: cx + s * 0.78, bottom: cy + s * 0.62 },
                radiusX: 2.0,
                radiusY: 2.0,
            },
            &self.brush,
            1.35,
            None,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: cx - s * 0.72, y: cy + s * 0.16 },
            D2D_POINT_2F { x: cx + s * 0.72, y: cy + s * 0.16 },
            &self.brush,
            1.1,
            &self.round_stroke,
        );
        ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + s * 0.42, y: cy + s * 0.38 }, radiusX: 1.0, radiusY: 1.0 }, &self.brush);
    }

    unsafe fn draw_battery_icon(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, s: f32, frac: f32, chg: bool, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        let l = cx - s * 0.92;
        let r = cx + s * 0.68;
        let t = cy - s * 0.46;
        let b = cy + s * 0.46;
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: l, top: t, right: r, bottom: b }, radiusX: 1.6, radiusY: 1.6 },
            &self.brush,
            1.25,
            None,
        );
        ctx.DrawLine(
            D2D_POINT_2F { x: r + 1.5, y: cy - s * 0.22 },
            D2D_POINT_2F { x: r + 1.5, y: cy + s * 0.22 },
            &self.brush,
            1.5,
            &self.round_stroke,
        );
        let fill_w = ((r - l - 3.6) * frac.clamp(0.0, 1.0)).max(1.5);
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: l + 1.8, top: t + 1.8, right: l + 1.8 + fill_w, bottom: b - 1.8 },
                radiusX: 0.8,
                radiusY: 0.8,
            },
            &self.brush,
        );
        if chg {
            // Subtle crisp lightning bolt over battery indicator when actively charging
            self.brush.SetColor(&rgba(15, 20, 26, col.a * 0.95));
            ctx.DrawLine(
                D2D_POINT_2F { x: cx - 0.5, y: cy - s * 0.28 },
                D2D_POINT_2F { x: cx - 1.6, y: cy + 0.3 },
                &self.brush,
                1.2,
                &self.round_stroke,
            );
            ctx.DrawLine(
                D2D_POINT_2F { x: cx - 1.6, y: cy + 0.3 },
                D2D_POINT_2F { x: cx + 0.5, y: cy + 0.3 },
                &self.brush,
                1.2,
                &self.round_stroke,
            );
            ctx.DrawLine(
                D2D_POINT_2F { x: cx + 0.5, y: cy + 0.3 },
                D2D_POINT_2F { x: cx - 0.6, y: cy + s * 0.28 },
                &self.brush,
                1.2,
                &self.round_stroke,
            );
        }
    }

    unsafe fn draw_power_glyph(&self, ctx: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, col: D2D1_COLOR_F) {
        self.brush.SetColor(&col);
        if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = path.Open() {
                let a0 = -PI * 0.30;
                let a1 = PI * 1.30;
                sink.BeginFigure(
                    D2D_POINT_2F { x: cx + a0.cos() * r, y: cy + a0.sin() * r },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: D2D_POINT_2F { x: cx + a1.cos() * r, y: cy + a1.sin() * r },
                    size: D2D_SIZE_F { width: r, height: r },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_LARGE,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if sink.Close().is_ok() {
                    ctx.DrawGeometry(&path, &self.brush, 1.45, &self.round_stroke);
                }
            }
        }
        ctx.DrawLine(
            D2D_POINT_2F { x: cx, y: cy - r * 1.05 },
            D2D_POINT_2F { x: cx, y: cy - r * 0.1 },
            &self.brush,
            1.45,
            &self.round_stroke,
        );
    }
}

unsafe fn make_text_format(
    factory: &IDWriteFactory,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let fmt = factory.CreateTextFormat(
        w!("Segoe UI Variable Text"),
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("en-us"),
    )?;
    fmt.SetTextAlignment(align)?;
    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    if let Ok(trim_sign) = factory.CreateEllipsisTrimmingSign(&fmt) {
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        let _ = fmt.SetTrimming(&trimming, Some(&trim_sign));
    }
    Ok(fmt)
}

unsafe fn make_vertical_gradient(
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

unsafe fn make_horizontal_opacity_brush(
    ctx: &ID2D1DeviceContext,
    x0: f32,
    x1: f32,
    fade_left: bool,
    fade_right: bool,
) -> Result<ID2D1Brush> {
    let rt: ID2D1RenderTarget = ctx.cast()?;
    let w = (x1 - x0).max(1.0);
    let left_stop = (10.0 / w).clamp(0.02, 0.25);
    let right_stop = (1.0 - 16.0 / w).clamp(0.72, 0.98);
    let opaque = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
    let clear = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.0 };
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: if fade_left { clear } else { opaque },
        },
        D2D1_GRADIENT_STOP {
            position: left_stop,
            color: opaque,
        },
        D2D1_GRADIENT_STOP {
            position: right_stop,
            color: opaque,
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: if fade_right { clear } else { opaque },
        },
    ];
    let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let brush = rt.CreateLinearGradientBrush(
        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: D2D_POINT_2F { x: x0, y: 0.0 },
            endPoint: D2D_POINT_2F { x: x1, y: 0.0 },
        },
        None,
        &coll,
    )?;
    Ok(brush.into())
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smoothstep01(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub(super) fn mul_alpha(mut c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    c.a *= a.clamp(0.0, 1.0);
    c
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaTime {
    Seconds(u64),
    Unknown,
    Live,
    Stream,
}

#[derive(Default)]
struct MediaTimeText {
    value: Option<MediaTime>,
    text: String,
    wide: Vec<u16>,
}

impl MediaTimeText {
    fn set(&mut self, value: MediaTime) {
        if self.value == Some(value) {
            return;
        }
        self.value = Some(value);
        self.text.clear();
        match value {
            MediaTime::Seconds(seconds) => {
                use std::fmt::Write;
                let _ = write!(self.text, "{}:{:02}", seconds / 60, seconds % 60);
            }
            MediaTime::Unknown => self.text.push_str("--:--"),
            MediaTime::Live => self.text.push_str("LIVE"),
            MediaTime::Stream => self.text.push_str("Stream"),
        }
        self.wide.clear();
        self.wide.extend(self.text.encode_utf16());
    }
}

fn fmt_short_duration(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{}d {}h", d, h)
    } else if h > 0 {
        format!("{}h {:02}m", h, m)
    } else {
        format!("{}m", m.max(1))
    }
}

fn compute_bento_row_rects(x: f32, y: f32, w: f32, h: f32, gap: f32, count: usize) -> Vec<D2D_RECT_F> {
    match count {
        0 => Vec::new(),
        1 => vec![D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }],
        2 => {
            let cw = ((w - gap) * 0.5).round();
            vec![
                D2D_RECT_F { left: x, top: y, right: x + cw, bottom: y + h },
                D2D_RECT_F { left: x + cw + gap, top: y, right: x + w, bottom: y + h },
            ]
        }
        _ => {
            let w1 = ((w - gap * 2.0) * 0.355).round();
            let w2 = ((w - gap * 2.0) * 0.355).round();
            let w3 = (w - gap * 2.0 - w1 - w2).max(90.0);
            vec![
                D2D_RECT_F { left: x, top: y, right: x + w1, bottom: y + h },
                D2D_RECT_F { left: x + w1 + gap, top: y, right: x + w1 + gap + w2, bottom: y + h },
                D2D_RECT_F { left: x + w1 + w2 + gap * 2.0, top: y, right: x + w1 + w2 + gap * 2.0 + w3, bottom: y + h },
            ]
        }
    }
}

fn fmt_rate_kbps(kbps: f32) -> String {
    let k = kbps.max(0.0);
    if k >= 1024.0 * 100.0 {
        format!("{:.0} MB/s", k / 1024.0)
    } else if k >= 1024.0 {
        format!("{:.1} MB/s", k / 1024.0)
    } else if k >= 10.0 {
        format!("{:.0} KB/s", k)
    } else if k >= 0.5 {
        format!("{:.1} KB/s", k)
    } else {
        "0 KB/s".to_string()
    }
}

fn temp_accent_with_caps(base: D2D1_COLOR_F, temp_c: Option<f32>, warn_c: f32, crit_c: f32) -> D2D1_COLOR_F {
    let Some(t) = temp_c else { return base };
    let warn = warn_c.clamp(50.0, 105.0);
    let crit = crit_c.clamp(warn + 4.0, 120.0);
    if t >= crit {
        let k = ((t - crit) / 10.0).clamp(0.0, 1.0);
        let orange = rgba(251, 146, 60, 1.0);
        let red = rgba(248, 113, 113, 1.0);
        D2D1_COLOR_F {
            r: lerp(orange.r, red.r, k),
            g: lerp(orange.g, red.g, k),
            b: lerp(orange.b, red.b, k),
            a: base.a,
        }
    } else if t >= warn {
        let k = ((t - warn) / (crit - warn)).clamp(0.0, 1.0);
        let warm = rgba(251, 191, 36, 1.0);
        D2D1_COLOR_F {
            r: lerp(base.r, warm.r, 0.45 + k * 0.55),
            g: lerp(base.g, warm.g, 0.45 + k * 0.55),
            b: lerp(base.b, warm.b, 0.45 + k * 0.55),
            a: base.a,
        }
    } else {
        base
    }
}

fn format_compact_sysmon(
    sm: &crate::activity::types::SysMonView,
    metrics: &[CompactSysMetric],
    anim: &AnimationEngine,
) -> String {
    let list: &[CompactSysMetric] = if metrics.is_empty() {
        &[CompactSysMetric::Cpu, CompactSysMetric::Ram]
    } else {
        metrics
    };
    let mut parts = Vec::with_capacity(list.len().min(3));
    for &m in list.iter().take(3) {
        let s = match m {
            CompactSysMetric::Cpu => format!("CPU {:.0}%", anim.sys_cpu_smooth.value),
            CompactSysMetric::Ram => format!("RAM {:.1} GB", sm.ram_used_gb),
            CompactSysMetric::Gpu => match sm.gpu_pct {
                Some(_) if !sm.gpu_sleeping => format!("GPU {:.0}%", anim.sys_gpu_smooth.value),
                _ if sm.gpu_sleeping => "GPU Sleep".to_string(),
                _ => "GPU N/A".to_string(),
            },
            CompactSysMetric::Net => format!("↓ {}", fmt_rate_kbps(anim.sys_net_down_smooth.value)),
            CompactSysMetric::Disk => format!("DSK {:.0}%", sm.disk_pct),
            CompactSysMetric::Battery => match sm.battery_pct {
                Some(_) => format!("BAT {:.0}%", anim.sys_bat_smooth.value),
                None => "AC".to_string(),
            },
            CompactSysMetric::Temp => match sm.cpu_temp_c {
                Some(t) => format!("{:.0}°C", t),
                None => "Temp N/A".to_string(),
            },
        };
        parts.push(s);
    }
    parts.join(" · ")
}

unsafe fn decode_wic_bitmap_and_accent(
    ctx: &ID2D1DeviceContext,
    wic: &IWICImagingFactory,
    bytes: &[u8],
) -> Result<(ID2D1Bitmap, (u32, u32), Option<[u8; 3]>)> {
    let stream: IStream = SHCreateMemStream(Some(bytes)).ok_or_else(|| {
        windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
    })?;
    let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
    let frame = decoder.GetFrame(0)?;
    let converter = wic.CreateFormatConverter()?;
    converter.Initialize(
        &frame,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.0,
        WICBitmapPaletteTypeMedianCut,
    )?;

    let mut w = 0u32;
    let mut h = 0u32;
    let _ = converter.GetSize(&mut w, &mut h);
    let accent = if w > 0 && h > 0 && w <= 2048 && h <= 2048 {
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        if converter.CopyPixels(std::ptr::null(), w * 4, &mut pixels).is_ok() {
            extract_ambient_accent(&pixels)
        } else {
            None
        }
    } else {
        None
    };

    let bmp: ID2D1Bitmap = ctx.CreateBitmapFromWicBitmap(&converter, None)?.into();
    Ok((bmp, (w, h), accent))
}

/// Samples a bounded stride of PBGRA pixels to pick a refined, non-neon Apple-style ambient tint.
fn extract_ambient_accent(bgra: &[u8]) -> Option<[u8; 3]> {
    let total = bgra.len() / 4;
    if total == 0 {
        return None;
    }
    let step = (total / 72).max(1);
    let mut best_score = 0i32;
    let mut best = None;
    for i in (0..total).step_by(step) {
        let p = i * 4;
        let b = bgra[p] as i32;
        let g = bgra[p + 1] as i32;
        let r = bgra[p + 2] as i32;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let sat = max_c - min_c;
        let lum = (r + g + b) / 3;
        if lum < 32 || lum > 225 || sat < 24 {
            continue;
        }
        let score = sat * 2 + (140 - (lum - 135).abs());
        if score > best_score {
            best_score = score;
            // Lift dark accents slightly & soften harsh neon saturation
            let scale = if max_c < 145 { 155.0 / (max_c.max(1) as f32) } else { 1.0 };
            let rr = ((r as f32 * scale) as u8).clamp(60, 235);
            let gg = ((g as f32 * scale) as u8).clamp(60, 235);
            let bb = ((b as f32 * scale) as u8).clamp(60, 235);
            best = Some([rr, gg, bb]);
        }
    }
    best
}
