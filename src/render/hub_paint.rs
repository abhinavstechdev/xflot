use crate::activity::manager::ActivityManager;
use crate::activity::types::{HitAction, HitRegion};
use crate::animation::engine::AnimationEngine;
use crate::core::config::{Config, HubLayoutMode, ToolId};
use crate::modules::hub::calendar::{days_in_month, month_name, weekday_of};
use crate::modules::hub::clipboard::parse_color_hex;
use crate::modules::hub::notif_center::access_banner_summary;
use crate::render::geometry::CapsuleRect;
use crate::render::icons::{draw_lucide_icon, LucideIcon};
use crate::render::painter::{mul_alpha, Painter};
use crate::render::theme::{rgba, ThemeTokens};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1Geometry, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_ROUNDED_RECT,
};

pub fn icon_for_tool(id: ToolId) -> LucideIcon {
    match id {
        ToolId::Clipboard => LucideIcon::Clipboard,
        ToolId::Notes => LucideIcon::FileText,
        ToolId::Launcher => LucideIcon::Rocket,
        ToolId::Search => LucideIcon::Search,
        ToolId::Tasks => LucideIcon::CheckSquare,
        ToolId::Calendar => LucideIcon::Calendar,
        ToolId::Screenshot => LucideIcon::Crop,
        ToolId::Calculator => LucideIcon::Calculator,
        ToolId::WorldClock => LucideIcon::Globe,
        ToolId::Translator => LucideIcon::Languages,
        ToolId::ColorPicker => LucideIcon::Pipette,
        ToolId::NotifCenter => LucideIcon::BellRing,
    }
}

impl Painter {
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_productivity_hub(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        body_y: f32,
        activity: &ActivityManager,
        cfg: &Config,
        anim: &mut AnimationEngine,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        use crate::modules::hub::HubNavState;

        let x0 = cap.x + pad;
        let w0 = (cap.w - pad * 2.0).max(160.0);
        let h0 = (cap.y + cap.h - 12.0 - body_y).max(100.0);
        let tm = anim.tool_morph.value.clamp(0.0, 1.0);

        let active_tool = activity.hub.active_tool;
        let in_tool_nav = active_tool.is_some()
            && matches!(activity.hub.nav_state, HubNavState::OpeningTool(_) | HubNavState::ToolActive(_));
        let tool_owns_input = push_hits && activity.expanded && in_tool_nav;
        let hub_owns_input = push_hits && activity.expanded && active_tool.is_none() && !in_tool_nav;

        // Effective visual morph progress: once settled as ToolActive, never allow a stale spring
        // value to fall back to the Hub grid behind the active tool.
        let eff_tm = if matches!(activity.hub.nav_state, HubNavState::ToolActive(_)) && active_tool.is_some() {
            1.0
        } else if active_tool.is_none() {
            tm.min(0.95)
        } else {
            tm
        };

        // 1. Render Bento Grid / List ONLY when no tool is ToolActive (and never emit card hits
        //    while a tool owns interactive input).
        let show_grid = active_tool.is_none()
            || (matches!(activity.hub.nav_state, HubNavState::OpeningTool(_)) && eff_tm < 0.88);
        if show_grid {
            let grid_a = if active_tool.is_some() {
                alpha * (1.0 - eff_tm * 1.45).clamp(0.0, 1.0)
            } else {
                alpha * (1.0 - eff_tm * 0.85).clamp(0.0, 1.0)
            };
            if grid_a > 0.02 || hub_owns_input {
                self.draw_hub_grid(
                    ctx,
                    x0,
                    body_y,
                    w0,
                    h0,
                    activity,
                    cfg,
                    tokens,
                    grid_a.max(if hub_owns_input { 0.05 } else { 0.0 }),
                    hub_owns_input,
                    hits,
                );
            }
        }

        // 2. Shared-element expanding Glass Container + Active Tool View.
        //    Never render faint ghost tool layers when active_tool is None or tool_a <= 0.02.
        if let Some(tool) = active_tool {
            let mut tx = x0;
            let mut ty = body_y;
            let mut tw = w0;
            let mut th = h0;
            if eff_tm < 0.99 && !cfg.reduced_motion {
                if let Some((ox, oy, ow, oh)) = activity.hub.tool_origin_rect {
                    tx = ox + (x0 - ox) * eff_tm;
                    ty = oy + (body_y - oy) * eff_tm;
                    tw = ow + (w0 - ow) * eff_tm;
                    th = oh + (h0 - oh) * eff_tm;
                }
            }
            if eff_tm < 0.98 && eff_tm > 0.01 {
                let [ar, ag, ab] = tool.accent_rgb();
                self.brush.SetColor(&rgba(ar, ag, ab, (1.0 - eff_tm) * 0.16 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: tx, top: ty, right: tx + tw, bottom: ty + th },
                        radiusX: 12.0,
                        radiusY: 12.0,
                    },
                    &self.brush,
                );
            }
            let tool_a = if cfg.reduced_motion || matches!(activity.hub.nav_state, HubNavState::ToolActive(_)) {
                alpha
            } else {
                alpha * ((eff_tm * 1.35 - 0.15).clamp(0.0, 1.0))
            };
            if tool_a > 0.02 {
                self.draw_active_tool_view(
                    ctx,
                    tool,
                    x0,
                    body_y,
                    w0,
                    h0,
                    activity,
                    cfg,
                    tokens,
                    tool_a,
                    tool_owns_input,
                    hits,
                );
            } else if tool_owns_input {
                // On frame 1 of OpeningTool before morph fade-in exceeds 2%, expose only the header
                // Back hit target without rendering faint ghost tool content behind the grid.
                hits.push(HitRegion {
                    x: x0,
                    y: body_y,
                    w: 28.0,
                    h: 26.0,
                    action: HitAction::HubBackToGrid,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_hub_grid(
        &self,
        ctx: &ID2D1DeviceContext,
        x0: f32,
        y0: f32,
        w0: f32,
        h0: f32,
        activity: &ActivityManager,
        cfg: &Config,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let hdr_h = 26.0;
        let title_str = if activity.hub.customize_mode {
            "Customize Hub · Drag tiles or Pin/Hide"
        } else {
            "Productivity Hub"
        };
        self.draw_text(
            ctx,
            &self.fmt_title,
            title_str,
            D2D_RECT_F { left: x0, top: y0, right: x0 + w0 - 150.0, bottom: y0 + hdr_h },
            mul_alpha(tokens.text_primary, alpha),
        );

        let mut rx = x0 + w0;
        if activity.hub.customize_mode {
            let rw = 64.0;
            rx -= rw;
            let hov = activity.hovered_action == Some(HitAction::HubRestoreDefault);
            self.draw_glass_chip(ctx, rx, y0, rw, hdr_h, "Restore", hov, false, tokens, alpha);
            if push_hits {
                hits.push(HitRegion { x: rx, y: y0, w: rw, h: hdr_h, action: HitAction::HubRestoreDefault });
            }
            rx -= 6.0;
        }

        let cust_w = 28.0;
        rx -= cust_w;
        let cust_hov = activity.hovered_action == Some(HitAction::HubCustomizeToggle);
        self.draw_glass_icon_chip(ctx, rx, y0, cust_w, hdr_h, cust_hov, activity.hub.customize_mode, tokens, alpha);
        draw_lucide_icon(
            ctx, &self.brush, &self.round_stroke, LucideIcon::Settings,
            rx + cust_w * 0.5, y0 + hdr_h * 0.5, 14.5, 1.5,
            mul_alpha(if activity.hub.customize_mode { tokens.accent } else { tokens.text_primary }, alpha),
        );
        if push_hits {
            hits.push(HitRegion { x: rx, y: y0, w: cust_w, h: hdr_h, action: HitAction::HubCustomizeToggle });
        }
        rx -= 6.0;

        let lay_w = 28.0;
        rx -= lay_w;
        let lay_hov = activity.hovered_action == Some(HitAction::HubToggleLayout);
        self.draw_glass_icon_chip(ctx, rx, y0, lay_w, hdr_h, lay_hov, false, tokens, alpha);
        let lay_icon = if cfg.hub.layout_mode == HubLayoutMode::Grid {
            LucideIcon::List
        } else {
            LucideIcon::LayoutGrid
        };
        draw_lucide_icon(
            ctx, &self.brush, &self.round_stroke, lay_icon,
            rx + lay_w * 0.5, y0 + hdr_h * 0.5, 14.5, 1.5, mul_alpha(tokens.text_primary, alpha),
        );
        if push_hits {
            hits.push(HitRegion { x: rx, y: y0, w: lay_w, h: hdr_h, action: HitAction::HubToggleLayout });
        }

        let grid_y = y0 + hdr_h + 8.0;
        let grid_h = (h0 - hdr_h - 8.0).max(80.0);
        let tools = if activity.hub.customize_mode {
            cfg.hub.normalized_order()
        } else {
            cfg.hub.enabled_tools()
        };

        if cfg.hub.layout_mode == HubLayoutMode::List && !activity.hub.customize_mode {
            let max_rows = 5usize;
            let row_gap = 6.0;
            let row_h = ((grid_h - (max_rows as f32 - 1.0) * row_gap) / max_rows as f32).clamp(28.0, 38.0);
            for (i, &tool) in tools.iter().take(max_rows).enumerate() {
                let ry = grid_y + i as f32 * (row_h + row_gap);
                let act = HitAction::HubSelectTool(tool);
                let hov = activity.hovered_action == Some(act);
                let kbd_focus = activity.hub.focused_index == Some(i);
                let [r, g, b] = tool.accent_rgb();
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: x0, top: ry, right: x0 + w0, bottom: ry + row_h },
                    radiusX: 10.0,
                    radiusY: 10.0,
                };
                self.push_rounded_card_clip(ctx, &rr);
                self.brush.SetColor(&if hov {
                    rgba(r, g, b, 0.16 * alpha)
                } else {
                    rgba(255, 255, 255, 0.055 * alpha)
                });
                ctx.FillRoundedRectangle(&rr, &self.brush);
                if hov || kbd_focus {
                    self.brush.SetColor(&rgba(r, g, b, if kbd_focus { 0.72 * alpha } else { 0.45 * alpha }));
                    ctx.DrawRoundedRectangle(&rr, &self.brush, if kbd_focus { 1.3 } else { 0.9 }, None);
                }
                draw_lucide_icon(
                    ctx, &self.brush, &self.round_stroke, icon_for_tool(tool),
                    x0 + 18.0, ry + row_h * 0.5, 16.0, 1.6, rgba(r, g, b, alpha),
                );
                self.draw_text(
                    ctx, &self.fmt_title, tool.label(),
                    D2D_RECT_F { left: x0 + 36.0, top: ry, right: x0 + 200.0, bottom: ry + row_h },
                    mul_alpha(tokens.text_primary, alpha),
                );
                let sub = tool_live_subtitle(tool, activity, cfg);
                self.draw_text(
                    ctx, &self.fmt_small, &sub,
                    D2D_RECT_F { left: x0 + 204.0, top: ry, right: x0 + w0 - 12.0, bottom: ry + row_h },
                    mul_alpha(tokens.text_secondary, alpha),
                );
                ctx.PopLayer();
                if push_hits {
                    hits.push(HitRegion { x: x0, y: ry, w: w0, h: row_h, action: act });
                }
            }
            return;
        }

        // 4 x 3 Bento Grid
        let cols = 4usize;
        let rows = 3usize;
        let gap_x = 8.0;
        let gap_y = 8.0;
        let card_w = (w0 - gap_x * (cols as f32 - 1.0)) / cols as f32;
        let card_h = ((grid_h - gap_y * (rows as f32 - 1.0)) / rows as f32).clamp(44.0, 66.0);

        for (i, &tool) in tools.iter().take(12).enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cx = x0 + col as f32 * (card_w + gap_x);
            let cy = grid_y + row as f32 * (card_h + gap_y);
            let enabled = cfg.hub.is_enabled(tool);
            let pinned = cfg.hub.is_pinned(tool);
            let act = HitAction::HubSelectTool(tool);
            let hov = activity.hovered_action == Some(act);
            let kbd_focus = activity.hub.focused_index == Some(i);
            let pressed = activity.pressed_action == Some(act);
            let is_dragged = activity.hub.dragging_tool == Some(tool);
            let [ar, ag, ab] = tool.accent_rgb();
            let card_a = if enabled { alpha } else { alpha * 0.42 };

            let rc = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: cx, top: cy, right: cx + card_w, bottom: cy + card_h },
                radiusX: 12.0,
                radiusY: 12.0,
            };
            self.push_rounded_card_clip(ctx, &rc);
            self.brush.SetColor(&if is_dragged {
                rgba(ar, ag, ab, 0.28 * card_a)
            } else if pressed {
                rgba(ar, ag, ab, 0.22 * card_a)
            } else if hov || kbd_focus {
                rgba(ar, ag, ab, 0.16 * card_a)
            } else {
                rgba(255, 255, 255, 0.055 * card_a)
            });
            ctx.FillRoundedRectangle(&rc, &self.brush);

            let inset_rc = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx + 0.5,
                    top: cy + 0.5,
                    right: cx + card_w - 0.5,
                    bottom: cy + card_h - 0.5,
                },
                radiusX: 11.5,
                radiusY: 11.5,
            };
            self.brush.SetColor(&if is_dragged || kbd_focus {
                rgba(ar, ag, ab, 0.78 * card_a)
            } else if hov {
                rgba(ar, ag, ab, 0.55 * card_a)
            } else if pinned {
                rgba(ar, ag, ab, 0.24 * card_a)
            } else {
                rgba(255, 255, 255, 0.11 * card_a)
            });
            ctx.DrawRoundedRectangle(&inset_rc, &self.brush, if kbd_focus { 1.35 } else { 0.9 }, None);

            draw_lucide_icon(
                ctx, &self.brush, &self.round_stroke, icon_for_tool(tool),
                cx + 18.0, cy + 18.0, if pressed { 15.8 } else if hov { 17.6 } else { 17.0 }, 1.65, rgba(ar, ag, ab, card_a),
            );

            if activity.hub.customize_mode {
                let pin_act = HitAction::HubPinTool(tool);
                let eye_act = HitAction::HubToggleToolEnabled(tool);
                let px = cx + card_w - 38.0;
                let ex = cx + card_w - 20.0;
                draw_lucide_icon(
                    ctx, &self.brush, &self.round_stroke, LucideIcon::Pin,
                    px + 8.0, cy + 14.0, 11.0, 1.4,
                    if pinned { rgba(ar, ag, ab, alpha) } else { mul_alpha(tokens.text_secondary, alpha * 0.65) },
                );
                draw_lucide_icon(
                    ctx, &self.brush, &self.round_stroke, LucideIcon::Eye,
                    ex + 8.0, cy + 14.0, 11.0, 1.4,
                    if enabled { mul_alpha(tokens.text_primary, alpha) } else { mul_alpha(tokens.text_secondary, alpha * 0.45) },
                );
                if push_hits {
                    hits.push(HitRegion { x: px, y: cy, w: 17.0, h: 24.0, action: pin_act });
                    hits.push(HitRegion { x: ex, y: cy, w: 17.0, h: 24.0, action: eye_act });
                }
            } else if pinned {
                self.brush.SetColor(&rgba(ar, ag, ab, card_a * 0.8));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + card_w - 10.0, y: cy + 10.0 }, radiusX: 2.2, radiusY: 2.2 },
                    &self.brush,
                );
            }

            self.draw_text(
                ctx, &self.fmt_small, tool.label(),
                D2D_RECT_F { left: cx + 10.0, top: cy + 31.0, right: cx + card_w - 8.0, bottom: cy + 46.0 },
                mul_alpha(tokens.text_primary, card_a),
            );
            let sub = tool_live_subtitle(tool, activity, cfg);
            self.draw_text(
                ctx, &self.fmt_small, &sub,
                D2D_RECT_F { left: cx + 10.0, top: cy + 44.0, right: cx + card_w - 8.0, bottom: cy + card_h - 3.0 },
                mul_alpha(tokens.text_secondary, card_a * 0.8),
            );
            ctx.PopLayer();

            if push_hits {
                hits.push(HitRegion { x: cx, y: cy, w: card_w, h: card_h, action: act });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_active_tool_view(
        &self,
        ctx: &ID2D1DeviceContext,
        tool: ToolId,
        x0: f32,
        y0: f32,
        w0: f32,
        h0: f32,
        activity: &ActivityManager,
        cfg: &Config,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let [ar, ag, ab] = tool.accent_rgb();
        let accent = rgba(ar, ag, ab, alpha);
        let hdr_h = 26.0;

        // Back button + icon + title
        let back_hov = activity.hovered_action == Some(HitAction::HubBackToGrid);
        self.draw_glass_icon_chip(ctx, x0, y0, 28.0, hdr_h, back_hov, false, tokens, alpha);
        draw_lucide_icon(
            ctx, &self.brush, &self.round_stroke, LucideIcon::ArrowLeft,
            x0 + 14.0, y0 + hdr_h * 0.5, 14.5, 1.6, mul_alpha(tokens.text_primary, alpha),
        );
        if push_hits {
            hits.push(HitRegion { x: x0, y: y0, w: 28.0, h: hdr_h, action: HitAction::HubBackToGrid });
        }
        draw_lucide_icon(
            ctx, &self.brush, &self.round_stroke, icon_for_tool(tool),
            x0 + 42.0, y0 + hdr_h * 0.5, 15.0, 1.6, accent,
        );
        self.draw_text(
            ctx, &self.fmt_title, tool.label(),
            D2D_RECT_F { left: x0 + 54.0, top: y0, right: x0 + 185.0, bottom: y0 + hdr_h },
            mul_alpha(tokens.text_primary, alpha),
        );

        let body_y = y0 + hdr_h + 8.0;
        let body_h = (h0 - hdr_h - 8.0).max(60.0);

        match tool {
            ToolId::Clipboard => {
                use crate::modules::hub::ActiveTextTarget;
                let q = activity.hub.clipboard.as_ref().map(|c| c.search_query.as_str()).unwrap_or("");
                let foc = activity.hub.text_focus == Some(ActiveTextTarget::ClipboardSearch);
                self.draw_hub_input_box(ctx, x0 + 165.0, y0, w0 - 224.0, hdr_h, q, "Filter clipboard...", foc, activity, accent, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + 165.0, y: y0, w: w0 - 224.0, h: hdr_h, action: HitAction::HubToolAction(tool, 99, 0) });
                }
                let clr_hov = activity.hovered_action == Some(HitAction::HubToolAction(tool, 3, 0));
                self.draw_glass_chip(ctx, x0 + w0 - 52.0, y0, 52.0, hdr_h, "Clear", clr_hov, false, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + w0 - 52.0, y: y0, w: 52.0, h: hdr_h, action: HitAction::HubToolAction(tool, 3, 0) });
                }
                if let Some(ref cm) = activity.hub.clipboard {
                    let list = cm.filtered();
                    if list.is_empty() {
                        self.draw_text(
                            ctx, &self.fmt_center, "Clipboard history empty — copy text, links, paths or colors",
                            D2D_RECT_F { left: x0, top: body_y, right: x0 + w0, bottom: body_y + body_h },
                            mul_alpha(tokens.text_secondary, alpha),
                        );
                    } else {
                        for (idx, ent) in list.iter().take(5).enumerate() {
                            let ry = body_y + idx as f32 * 36.0;
                            self.draw_glass_icon_chip(ctx, x0, ry, w0 - 82.0, 31.0, activity.hovered_action == Some(HitAction::HubToolAction(tool, 1, ent.id)), ent.pinned, tokens, alpha);
                            if let Some((cr, cg, cb)) = parse_color_hex(&ent.content) {
                                self.brush.SetColor(&rgba(cr, cg, cb, alpha));
                                ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: x0 + 14.0, y: ry + 15.5 }, radiusX: 5.5, radiusY: 5.5 }, &self.brush);
                            } else {
                                self.draw_text(ctx, &self.fmt_small, ent.kind.badge(), D2D_RECT_F { left: x0 + 6.0, top: ry, right: x0 + 40.0, bottom: ry + 31.0 }, accent);
                            }
                            self.draw_text(ctx, &self.fmt_small, &ent.preview, D2D_RECT_F { left: x0 + 42.0, top: ry, right: x0 + w0 - 90.0, bottom: ry + 31.0 }, mul_alpha(tokens.text_primary, alpha));
                            if push_hits {
                                hits.push(HitRegion { x: x0, y: ry, w: w0 - 82.0, h: 31.0, action: HitAction::HubToolAction(tool, 1, ent.id) });
                            }
                            self.draw_glass_icon_chip(ctx, x0 + w0 - 76.0, ry, 34.0, 31.0, false, ent.pinned, tokens, alpha);
                            draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Pin, x0 + w0 - 59.0, ry + 15.5, 13.0, 1.4, if ent.pinned { accent } else { mul_alpha(tokens.text_secondary, alpha) });
                            self.draw_glass_icon_chip(ctx, x0 + w0 - 38.0, ry, 34.0, 31.0, false, false, tokens, alpha);
                            draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Trash2, x0 + w0 - 21.0, ry + 15.5, 13.0, 1.4, mul_alpha(tokens.text_secondary, alpha));
                            if push_hits {
                                hits.push(HitRegion { x: x0 + w0 - 76.0, y: ry, w: 34.0, h: 31.0, action: HitAction::HubToolAction(tool, 2, ent.id) });
                                hits.push(HitRegion { x: x0 + w0 - 38.0, y: ry, w: 34.0, h: 31.0, action: HitAction::HubToolAction(tool, 4, ent.id) });
                            }
                        }
                    }
                }
            }
            ToolId::Notes => {
                use crate::modules::hub::ActiveTextTarget;
                // Header actions: +New, Copy, Export, Del
                let btns = [(0u16, "+ New", 50.0), (1, "Copy", 44.0), (2, "Export", 50.0), (3, "Del", 38.0)];
                let mut bx = x0 + w0;
                for (code, lbl, bw) in btns.into_iter().rev() {
                    bx -= bw;
                    let act = HitAction::HubToolAction(tool, code, 0);
                    self.draw_glass_chip(ctx, bx, y0, bw, hdr_h, lbl, activity.hovered_action == Some(act), false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: bx, y: y0, w: bw, h: hdr_h, action: act });
                    }
                    bx -= 5.0;
                }
                if let Some(ref nm) = activity.hub.notes {
                    let side_w = 136.0;
                    let nq = nm.search_query.as_str();
                    let nq_foc = activity.hub.text_focus == Some(ActiveTextTarget::NoteSearch);
                    self.draw_hub_input_box(ctx, x0, body_y, side_w, 24.0, nq, "Search notes...", nq_foc, activity, accent, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0, y: body_y, w: side_w, h: 24.0, action: HitAction::HubToolAction(tool, 98, 0) });
                    }
                    let list_y = body_y + 28.0;
                    for (idx, n) in nm.filtered().into_iter().take(4).enumerate() {
                        let ry = list_y + idx as f32 * 34.0;
                        let sel = nm.selected_id == Some(n.id);
                        let act = HitAction::HubToolAction(tool, 10, n.id);
                        self.draw_glass_icon_chip(ctx, x0, ry, side_w, 30.0, activity.hovered_action == Some(act), sel, tokens, alpha);
                        self.draw_text(ctx, &self.fmt_small, &n.title, D2D_RECT_F { left: x0 + 8.0, top: ry, right: x0 + side_w - 40.0, bottom: ry + 30.0 }, mul_alpha(tokens.text_primary, alpha));
                        if push_hits {
                            hits.push(HitRegion { x: x0, y: ry, w: side_w - 40.0, h: 30.0, action: act });
                        }
                        let pin_act = HitAction::HubToolAction(tool, 11, n.id);
                        draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Pin, x0 + side_w - 29.0, ry + 15.0, 11.0, 1.4, if n.pinned { accent } else { mul_alpha(tokens.text_secondary, alpha * 0.6) });
                        let del_act = HitAction::HubToolAction(tool, 12, n.id);
                        draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Trash2, x0 + side_w - 11.0, ry + 15.0, 11.0, 1.4, mul_alpha(tokens.text_secondary, alpha * 0.7));
                        if push_hits {
                            hits.push(HitRegion { x: x0 + side_w - 39.0, y: ry, w: 19.0, h: 30.0, action: pin_act });
                            hits.push(HitRegion { x: x0 + side_w - 20.0, y: ry, w: 20.0, h: 30.0, action: del_act });
                        }
                    }
                    // Multiline Liquid Glass Editor pane with selection, IME underline & blinking caret
                    let ex = x0 + side_w + 10.0;
                    let ew = w0 - side_w - 10.0;
                    let body_foc = activity.hub.text_focus == Some(ActiveTextTarget::NoteBody);
                    let rc = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: ex, top: body_y, right: ex + ew, bottom: body_y + body_h },
                        radiusX: 11.0,
                        radiusY: 11.0,
                    };
                    self.push_rounded_card_clip(ctx, &rc);
                    self.brush.SetColor(&rgba(255, 255, 255, 0.05 * alpha));
                    ctx.FillRoundedRectangle(&rc, &self.brush);
                    self.brush.SetColor(&if body_foc { mul_alpha(accent, 0.78) } else { rgba(255, 255, 255, 0.14 * alpha) });
                    ctx.DrawRoundedRectangle(&rc, &self.brush, if body_foc { 1.15 } else { 0.9 }, None);
                    if push_hits {
                        hits.push(HitRegion { x: ex, y: body_y, w: ew, h: body_h, action: HitAction::HubToolAction(tool, 99, 0) });
                    }
                    if let Some(n) = nm.active_note() {
                        let (disp, caret_b, sel_rng, ime_rng) = if body_foc {
                            activity.hub.active_editor.display_snapshot()
                        } else {
                            (n.body.clone(), n.body.len(), None, None)
                        };
                        if disp.is_empty() {
                            self.draw_text(
                                ctx, &self.fmt_sub, "Start typing Markdown note...",
                                D2D_RECT_F { left: ex + 10.0, top: body_y + 8.0, right: ex + ew - 10.0, bottom: body_y + 30.0 },
                                mul_alpha(tokens.text_secondary, alpha * 0.7),
                            );
                            if body_foc && (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_millis() / 530) % 2 == 0).unwrap_or(true)) {
                                self.brush.SetColor(&rgba(255, 255, 255, 0.94 * alpha));
                                ctx.DrawLine(D2D_POINT_2F { x: ex + 10.0, y: body_y + 10.0 }, D2D_POINT_2F { x: ex + 10.0, y: body_y + 27.0 }, &self.brush, 1.5, None);
                            }
                        } else {
                            let mut byte_off = 0usize;
                            let mut li = 0usize;
                            for raw_line in disp.split('\n') {
                                let line_len = raw_line.len();
                                let line_end = byte_off + line_len;
                                if li < 7 {
                                    let ly = body_y + 8.0 + li as f32 * 22.0;
                                    let is_h = raw_line.starts_with('#');
                                    let fmt = if is_h { &self.fmt_title } else { &self.fmt_sub };
                                    if let Some((sa, sb)) = sel_rng {
                                        let ov_a = sa.max(byte_off);
                                        let ov_b = sb.min(line_end);
                                        if ov_a < ov_b {
                                            let x1 = ex + 10.0 + self.measure_text_width(fmt, &raw_line[..ov_a - byte_off]);
                                            let x2 = ex + 10.0 + self.measure_text_width(fmt, &raw_line[..ov_b - byte_off]).max(x1 - (ex + 10.0) + 4.0);
                                            self.brush.SetColor(&mul_alpha(accent, 0.30 * alpha));
                                            ctx.FillRoundedRectangle(
                                                &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x1, top: ly + 1.0, right: x2.min(ex + ew - 8.0), bottom: ly + 20.0 }, radiusX: 3.0, radiusY: 3.0 },
                                                &self.brush,
                                            );
                                        }
                                    }
                                    self.draw_text(
                                        ctx, fmt, raw_line,
                                        D2D_RECT_F { left: ex + 10.0, top: ly, right: ex + ew - 10.0, bottom: ly + 22.0 },
                                        if is_h { accent } else { mul_alpha(tokens.text_primary, alpha) },
                                    );
                                    if let Some((ia, ib)) = ime_rng {
                                        let ov_a = ia.max(byte_off);
                                        let ov_b = ib.min(line_end);
                                        if ov_a < ov_b {
                                            let x1 = ex + 10.0 + self.measure_text_width(fmt, &raw_line[..ov_a - byte_off]);
                                            let x2 = ex + 10.0 + self.measure_text_width(fmt, &raw_line[..ov_b - byte_off]);
                                            self.brush.SetColor(&accent);
                                            ctx.DrawLine(D2D_POINT_2F { x: x1, y: ly + 20.0 }, D2D_POINT_2F { x: x2.min(ex + ew - 8.0), y: ly + 20.0 }, &self.brush, 1.4, None);
                                        }
                                    }
                                    if body_foc && caret_b >= byte_off && caret_b <= line_end {
                                        let cx = (ex + 10.0 + self.measure_text_width(fmt, &raw_line[..caret_b - byte_off])).min(ex + ew - 9.0);
                                        if std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_millis() / 530) % 2 == 0).unwrap_or(true) {
                                            self.brush.SetColor(&rgba(255, 255, 255, 0.94 * alpha));
                                            ctx.DrawLine(D2D_POINT_2F { x: cx, y: ly + 2.0 }, D2D_POINT_2F { x: cx, y: ly + 19.0 }, &self.brush, 1.5, None);
                                        }
                                    }
                                }
                                li += 1;
                                byte_off = line_end + 1;
                            }
                        }
                        if let Some(ref st) = nm.status_msg {
                            self.draw_text(ctx, &self.fmt_small, st, D2D_RECT_F { left: ex + 10.0, top: body_y + body_h - 20.0, right: ex + ew - 10.0, bottom: body_y + body_h - 3.0 }, accent);
                        }
                    }
                    ctx.PopLayer();
                }
            }
            ToolId::Launcher => {
                use crate::modules::hub::ActiveTextTarget;
                let q = activity.hub.launcher.as_ref().map(|l| l.search_query.as_str()).unwrap_or("");
                let foc = activity.hub.text_focus == Some(ActiveTextTarget::LauncherSearch);
                self.draw_hub_input_box(ctx, x0 + 165.0, y0, w0 - 165.0, hdr_h, q, "Search apps & shortcuts...", foc, activity, accent, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + 165.0, y: y0, w: w0 - 165.0, h: hdr_h, action: HitAction::HubToolAction(tool, 99, 0) });
                }
                if let Some(ref l) = activity.hub.launcher {
                    let apps = l.filtered();
                    let cols = 3usize;
                    let cw = (w0 - 16.0) / 3.0;
                    let ch = 46.0;
                    for (i, app) in apps.iter().take(9).enumerate() {
                        let col = i % cols;
                        let row = i / cols;
                        let ax = x0 + col as f32 * (cw + 8.0);
                        let ay = body_y + row as f32 * (ch + 8.0);
                        let act = HitAction::HubToolAction(tool, 1, app.id);
                        self.draw_glass_icon_chip(ctx, ax, ay, cw, ch, activity.hovered_action == Some(act), app.favorite, tokens, alpha);
                        if let Some(bmp) = self.launcher_bitmaps.get(&app.icon_hash) {
                            let dst = D2D_RECT_F { left: ax + 8.0, top: ay + 11.0, right: ax + 32.0, bottom: ay + 35.0 };
                            ctx.DrawBitmap(bmp, Some(&dst), alpha, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                        } else {
                            draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Rocket, ax + 20.0, ay + 23.0, 16.0, 1.5, accent);
                        }
                        self.draw_text(ctx, &self.fmt_small, &app.name, D2D_RECT_F { left: ax + 36.0, top: ay + 6.0, right: ax + cw - 24.0, bottom: ay + ch - 6.0 }, mul_alpha(tokens.text_primary, alpha));
                        if push_hits {
                            hits.push(HitRegion { x: ax, y: ay, w: cw - 22.0, h: ch, action: act });
                        }
                        let fav_act = HitAction::HubToolAction(tool, 2, app.id);
                        draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Star, ax + cw - 13.0, ay + 23.0, 12.0, 1.4, if app.favorite { rgba(251, 191, 36, alpha) } else { mul_alpha(tokens.text_secondary, alpha * 0.6) });
                        if push_hits {
                            hits.push(HitRegion { x: ax + cw - 22.0, y: ay, w: 22.0, h: ch, action: fav_act });
                        }
                    }
                    self.draw_text(ctx, &self.fmt_small, "Drag & drop files or shortcuts anywhere to pin", D2D_RECT_F { left: x0, top: body_y + body_h - 18.0, right: x0 + w0, bottom: body_y + body_h }, mul_alpha(tokens.text_secondary, alpha * 0.75));
                }
            }
            ToolId::Search => {
                use crate::modules::hub::ActiveTextTarget;
                let q = activity.hub.search.as_ref().map(|s| s.query.as_str()).unwrap_or("");
                let foc = activity.hub.text_focus == Some(ActiveTextTarget::SearchQuery);
                self.draw_hub_input_box(ctx, x0 + 165.0, y0, w0 - 165.0, hdr_h, q, "Type to search apps, files, notes, tasks...", foc, activity, accent, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + 165.0, y: y0, w: w0 - 165.0, h: hdr_h, action: HitAction::HubToolAction(tool, 99, 0) });
                }
                let hits_list = activity.hub_search_preview(cfg);
                for (i, h) in hits_list.iter().take(5).enumerate() {
                    let ry = body_y + i as f32 * 36.0;
                    let act = HitAction::HubToolAction(tool, 1, i as u64);
                    self.draw_glass_icon_chip(ctx, x0, ry, w0, 31.0, activity.hovered_action == Some(act), i == 0, tokens, alpha);
                    self.draw_text(ctx, &self.fmt_small, h.badge, D2D_RECT_F { left: x0 + 8.0, top: ry, right: x0 + 52.0, bottom: ry + 31.0 }, accent);
                    self.draw_text(ctx, &self.fmt_small, &h.title, D2D_RECT_F { left: x0 + 54.0, top: ry, right: x0 + w0 * 0.62, bottom: ry + 31.0 }, mul_alpha(tokens.text_primary, alpha));
                    self.draw_text(ctx, &self.fmt_small, &h.subtitle, D2D_RECT_F { left: x0 + w0 * 0.64, top: ry, right: x0 + w0 - 10.0, bottom: ry + 31.0 }, mul_alpha(tokens.text_secondary, alpha * 0.85));
                    if push_hits {
                        hits.push(HitRegion { x: x0, y: ry, w: w0, h: 31.0, action: act });
                    }
                }
            }
            ToolId::Tasks => {
                use crate::modules::hub::ActiveTextTarget;
                let pri_lbl = activity.hub.tasks.as_ref().map(|t| t.draft_priority.label()).unwrap_or("MED");
                let due_lbl = activity.hub.tasks.as_ref().and_then(|t| t.draft_due_hhmm.as_deref()).unwrap_or("Due");
                let draft = activity.hub.tasks.as_ref().map(|t| t.draft_title.as_str()).unwrap_or("");
                let draft_foc = activity.hub.text_focus == Some(ActiveTextTarget::TaskDraft);
                self.draw_hub_input_box(ctx, x0 + 130.0, y0, w0 - 284.0, hdr_h, draft, "New task + Enter...", draft_foc, activity, accent, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + 130.0, y: y0, w: w0 - 284.0, h: hdr_h, action: HitAction::HubToolAction(tool, 99, 0) });
                }
                self.draw_glass_chip(ctx, x0 + w0 - 148.0, y0, 44.0, hdr_h, due_lbl, false, due_lbl != "Due", tokens, alpha);
                self.draw_glass_chip(ctx, x0 + w0 - 100.0, y0, 46.0, hdr_h, pri_lbl, false, false, tokens, alpha);
                self.draw_glass_chip(ctx, x0 + w0 - 50.0, y0, 50.0, hdr_h, "+ Add", false, true, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + w0 - 148.0, y: y0, w: 44.0, h: hdr_h, action: HitAction::HubToolAction(tool, 7, 0) });
                    hits.push(HitRegion { x: x0 + w0 - 100.0, y: y0, w: 46.0, h: hdr_h, action: HitAction::HubToolAction(tool, 2, 0) });
                    hits.push(HitRegion { x: x0 + w0 - 50.0, y: y0, w: 50.0, h: hdr_h, action: HitAction::HubToolAction(tool, 1, 0) });
                }
                if let Some(ref tm) = activity.hub.tasks {
                    let (done, total) = tm.stats();
                    let goal = cfg.hub.tasks_daily_goal.max(1) as usize;
                    let goal_lbl = format!("Daily Goal: {} / {} ({} active)", done, goal, total.saturating_sub(done));
                    self.draw_text(ctx, &self.fmt_small, &goal_lbl, D2D_RECT_F { left: x0, top: body_y, right: x0 + w0, bottom: body_y + 18.0 }, accent);
                    for (idx, it) in tm.items.iter().take(4).enumerate() {
                        let ry = body_y + 24.0 + idx as f32 * 36.0;
                        let editing_this = tm.editing_task_id == Some(it.id)
                            && activity.hub.text_focus == Some(ActiveTextTarget::TaskEdit(it.id));
                        if editing_this {
                            self.draw_hub_input_box(ctx, x0, ry, w0 - 74.0, 31.0, &tm.editing_task_text, "Edit task + Enter...", true, activity, accent, tokens, alpha);
                            if push_hits {
                                hits.push(HitRegion { x: x0, y: ry, w: w0 - 74.0, h: 31.0, action: HitAction::HubToolAction(tool, 96, it.id) });
                            }
                            self.draw_glass_chip(ctx, x0 + w0 - 70.0, ry, 70.0, 31.0, "Save", false, true, tokens, alpha);
                            if push_hits {
                                hits.push(HitRegion { x: x0 + w0 - 70.0, y: ry, w: 70.0, h: 31.0, action: HitAction::HubToolAction(tool, 8, it.id) });
                            }
                            continue;
                        }
                        let act = HitAction::HubToolAction(tool, 3, it.id);
                        self.draw_glass_icon_chip(ctx, x0, ry, w0 - 118.0, 31.0, activity.hovered_action == Some(act), it.completed, tokens, alpha);
                        if it.completed {
                            draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::CheckSquare, x0 + 17.0, ry + 15.5, 13.0, 1.5, accent);
                        } else {
                            self.brush.SetColor(&mul_alpha(tokens.text_secondary, alpha * 0.7));
                            ctx.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: x0 + 17.0, y: ry + 15.5 }, radiusX: 5.5, radiusY: 5.5 }, &self.brush, 1.3, None);
                        }
                        let title_show = if let Some(ref d) = it.due_hhmm {
                            format!("{} · {}", it.title, d)
                        } else {
                            it.title.clone()
                        };
                        self.draw_text(ctx, &self.fmt_small, &title_show, D2D_RECT_F { left: x0 + 30.0, top: ry, right: x0 + w0 - 124.0, bottom: ry + 31.0 }, mul_alpha(tokens.text_primary, if it.completed { alpha * 0.55 } else { alpha }));
                        self.draw_glass_chip(ctx, x0 + w0 - 114.0, ry, 42.0, 31.0, it.priority.label(), false, false, tokens, alpha);
                        self.draw_glass_chip(ctx, x0 + w0 - 68.0, ry, 34.0, 31.0, "Ed", false, false, tokens, alpha);
                        self.draw_glass_icon_chip(ctx, x0 + w0 - 30.0, ry, 30.0, 31.0, false, false, tokens, alpha);
                        draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Trash2, x0 + w0 - 15.0, ry + 15.5, 13.0, 1.4, mul_alpha(tokens.text_secondary, alpha));
                        if push_hits {
                            hits.push(HitRegion { x: x0, y: ry, w: w0 - 118.0, h: 31.0, action: act });
                            hits.push(HitRegion { x: x0 + w0 - 114.0, y: ry, w: 42.0, h: 31.0, action: HitAction::HubToolAction(tool, 6, it.id) });
                            hits.push(HitRegion { x: x0 + w0 - 68.0, y: ry, w: 34.0, h: 31.0, action: HitAction::HubToolAction(tool, 5, it.id) });
                            hits.push(HitRegion { x: x0 + w0 - 30.0, y: ry, w: 30.0, h: 31.0, action: HitAction::HubToolAction(tool, 4, it.id) });
                        }
                    }
                }
            }
            ToolId::Calendar => {
                if let Some(ref cal) = activity.hub.calendar {
                    let hdr = format!("{} {}", month_name(cal.view_month), cal.view_year);
                    self.draw_text(ctx, &self.fmt_title, &hdr, D2D_RECT_F { left: x0 + 140.0, top: y0, right: x0 + w0 - 70.0, bottom: y0 + hdr_h }, mul_alpha(tokens.text_primary, alpha));
                    self.draw_glass_chip(ctx, x0 + w0 - 66.0, y0, 30.0, hdr_h, "<", false, false, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w0 - 32.0, y0, 32.0, hdr_h, ">", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w0 - 66.0, y: y0, w: 30.0, h: hdr_h, action: HitAction::HubToolAction(tool, 1, 0) });
                        hits.push(HitRegion { x: x0 + w0 - 32.0, y: y0, w: 32.0, h: hdr_h, action: HitAction::HubToolAction(tool, 2, 0) });
                    }
                    let cal_w = 224.0;
                    let cell_w = cal_w / 7.0;
                    let cell_h = 24.0;
                    for (di, dname) in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"].iter().enumerate() {
                        self.draw_text(ctx, &self.fmt_small, dname, D2D_RECT_F { left: x0 + di as f32 * cell_w, top: body_y, right: x0 + (di + 1) as f32 * cell_w, bottom: body_y + 16.0 }, mul_alpha(tokens.text_secondary, alpha * 0.75));
                    }
                    let first_wd = weekday_of(cal.view_year, cal.view_month, 1);
                    let total_d = days_in_month(cal.view_year, cal.view_month);
                    for d in 1..=total_d {
                        let slot = first_wd + d - 1;
                        let col = slot % 7;
                        let row = slot / 7;
                        if row >= 6 { break; }
                        let cx = x0 + col as f32 * cell_w;
                        let cy = body_y + 18.0 + row as f32 * cell_h;
                        let is_sel = cal.selected_day == d;
                        let is_today = cal.today == (cal.view_year, cal.view_month, d);
                        if is_sel || is_today {
                            self.brush.SetColor(&if is_sel { mul_alpha(accent, 0.35 * alpha) } else { rgba(255, 255, 255, 0.14 * alpha) });
                            ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: cx + 2.0, top: cy + 1.0, right: cx + cell_w - 2.0, bottom: cy + cell_h - 1.0 }, radiusX: 6.0, radiusY: 6.0 }, &self.brush);
                        }
                        self.draw_text(ctx, &self.fmt_center, &d.to_string(), D2D_RECT_F { left: cx, top: cy, right: cx + cell_w, bottom: cy + cell_h }, mul_alpha(tokens.text_primary, alpha));
                        if cal.has_event_on(cal.view_year, cal.view_month, d) {
                            self.brush.SetColor(&accent);
                            ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + cell_w * 0.5, y: cy + cell_h - 3.5 }, radiusX: 1.8, radiusY: 1.8 }, &self.brush);
                        }
                        if push_hits {
                            hits.push(HitRegion { x: cx, y: cy, w: cell_w, h: cell_h, action: HitAction::HubToolAction(tool, 3, d as u64) });
                        }
                    }
                    // Right event panel
                    use crate::modules::hub::ActiveTextTarget;
                    let rx = x0 + cal_w + 14.0;
                    let rw = w0 - cal_w - 14.0;
                    let d_foc = activity.hub.text_focus == Some(ActiveTextTarget::CalendarDraft);
                    let t_foc = activity.hub.text_focus == Some(ActiveTextTarget::CalendarTime);
                    self.draw_hub_input_box(ctx, rx, body_y, rw - 106.0, 26.0, &cal.draft_title, "Event + Enter...", d_foc, activity, accent, tokens, alpha);
                    self.draw_hub_input_box(ctx, rx + rw - 102.0, body_y, 52.0, 26.0, &cal.draft_time, "10:00", t_foc, activity, accent, tokens, alpha);
                    self.draw_glass_chip(ctx, rx + rw - 46.0, body_y, 46.0, 26.0, "+ Add", false, true, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: rx, y: body_y, w: rw - 106.0, h: 26.0, action: HitAction::HubToolAction(tool, 99, 0) });
                        hits.push(HitRegion { x: rx + rw - 102.0, y: body_y, w: 52.0, h: 26.0, action: HitAction::HubToolAction(tool, 98, 0) });
                        hits.push(HitRegion { x: rx + rw - 46.0, y: body_y, w: 46.0, h: 26.0, action: HitAction::HubToolAction(tool, 4, 0) });
                    }
                    let day_evs = cal.events_for_selected();
                    if day_evs.is_empty() {
                        self.draw_text(ctx, &self.fmt_small, "No events on selected day", D2D_RECT_F { left: rx, top: body_y + 38.0, right: rx + rw, bottom: body_y + 64.0 }, mul_alpha(tokens.text_secondary, alpha));
                    } else {
                        for (ei, ev) in day_evs.iter().take(4).enumerate() {
                            let ey = body_y + 34.0 + ei as f32 * 30.0;
                            self.draw_glass_icon_chip(ctx, rx, ey, rw, 26.0, false, false, tokens, alpha);
                            self.draw_text(ctx, &self.fmt_small, &format!("{} · {}", ev.time_hhmm, ev.title), D2D_RECT_F { left: rx + 8.0, top: ey, right: rx + rw - 8.0, bottom: ey + 26.0 }, mul_alpha(tokens.text_primary, alpha));
                        }
                    }
                }
            }
            ToolId::Screenshot => {
                if let Some(ref sc) = activity.hub.screenshot {
                    let modes = [(0u16, "Fullscreen Capture"), (1, "Active Window"), (2, "Focus Region (65%)")];
                    let bw = (w0 - 16.0) / 3.0;
                    for (i, (code, lbl)) in modes.into_iter().enumerate() {
                        let cx = x0 + i as f32 * (bw + 8.0);
                        let act = HitAction::HubToolAction(tool, code, 0);
                        self.draw_glass_icon_chip(ctx, cx, body_y + 4.0, bw, 74.0, activity.hovered_action == Some(act), false, tokens, alpha);
                        draw_lucide_icon(ctx, &self.brush, &self.round_stroke, LucideIcon::Crop, cx + bw * 0.5, body_y + 28.0, 22.0, 1.7, accent);
                        self.draw_text(ctx, &self.fmt_center, lbl, D2D_RECT_F { left: cx + 6.0, top: body_y + 46.0, right: cx + bw - 6.0, bottom: body_y + 72.0 }, mul_alpha(tokens.text_primary, alpha));
                        if push_hits {
                            hits.push(HitRegion { x: cx, y: body_y + 4.0, w: bw, h: 74.0, action: act });
                        }
                    }
                    let y2 = body_y + 92.0;
                    self.draw_glass_chip(ctx, x0, y2, 136.0, 28.0, "Copy Clipboard", false, sc.copy_to_clipboard, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + 144.0, y2, 136.0, 28.0, "Stage to Shelf", false, sc.stage_to_shelf, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + 288.0, y2, w0 - 288.0, 28.0, if cfg.hub.screenshot_hide_island { "Hide Island: On" } else { "Hide Island: Off" }, false, cfg.hub.screenshot_hide_island, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0, y: y2, w: 136.0, h: 28.0, action: HitAction::HubToolAction(tool, 10, 0) });
                        hits.push(HitRegion { x: x0 + 144.0, y: y2, w: 136.0, h: 28.0, action: HitAction::HubToolAction(tool, 11, 0) });
                        hits.push(HitRegion { x: x0 + 288.0, y: y2, w: w0 - 288.0, h: 28.0, action: HitAction::HubToolAction(tool, 12, 0) });
                    }
                    if let Some(ref st) = sc.status_msg {
                        self.draw_text(ctx, &self.fmt_small, st, D2D_RECT_F { left: x0, top: y2 + 38.0, right: x0 + w0, bottom: y2 + 64.0 }, accent);
                    }
                }
            }
            ToolId::Calculator => {
                if let Some(ref calc) = activity.hub.calculator {
                    self.draw_glass_chip(ctx, x0 + w0 - 112.0, y0, 50.0, hdr_h, "Sci", false, calc.scientific, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w0 - 56.0, y0, 56.0, hdr_h, "Copy", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w0 - 112.0, y: y0, w: 50.0, h: hdr_h, action: HitAction::HubToolAction(tool, 1, 0) });
                        hits.push(HitRegion { x: x0 + w0 - 56.0, y: y0, w: 56.0, h: hdr_h, action: HitAction::HubToolAction(tool, 2, 0) });
                    }
                    // Display box with focus border & caret
                    use crate::modules::hub::ActiveTextTarget;
                    let calc_foc = activity.hub.text_focus == Some(ActiveTextTarget::CalcExpr);
                    self.draw_glass_icon_chip(ctx, x0, body_y, w0, 46.0, false, true, tokens, alpha);
                    if calc_foc {
                        self.brush.SetColor(&mul_alpha(accent, 0.72));
                        ctx.DrawRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x0 + 0.5, top: body_y + 0.5, right: x0 + w0 - 0.5, bottom: body_y + 45.5 }, radiusX: 9.0, radiusY: 9.0 },
                            &self.brush, 1.0, None,
                        );
                    }
                    let expr_txt = if calc.expr.is_empty() { "Enter math expression (e.g. 2+3*4)" } else { &calc.expr };
                    self.draw_text(ctx, &self.fmt_small, expr_txt, D2D_RECT_F { left: x0 + 12.0, top: body_y + 3.0, right: x0 + w0 - 12.0, bottom: body_y + 20.0 }, mul_alpha(tokens.text_secondary, alpha));
                    if calc_foc && std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_millis() / 530) % 2 == 0).unwrap_or(true) {
                        let c_off = activity.hub.active_editor.cursor.min(calc.expr.len());
                        let cw = if calc.expr.is_empty() { 0.0 } else { self.measure_text_width(&self.fmt_small, &calc.expr[..c_off]) };
                        let cx = (x0 + 12.0 + cw).min(x0 + w0 - 12.0);
                        self.brush.SetColor(&rgba(255, 255, 255, 0.92 * alpha));
                        ctx.DrawLine(D2D_POINT_2F { x: cx, y: body_y + 4.0 }, D2D_POINT_2F { x: cx, y: body_y + 18.0 }, &self.brush, 1.4, None);
                    }
                    let big = if let Some(ref err) = calc.error { err.as_str() } else if calc.result.is_empty() { "0" } else { &calc.result };
                    self.draw_tabular_text(ctx, &self.fmt_metric_lg, big, D2D_RECT_F { left: x0 + 12.0, top: body_y + 20.0, right: x0 + w0 - 12.0, bottom: body_y + 44.0 }, mul_alpha(tokens.text_primary, alpha));
                    if push_hits {
                        hits.push(HitRegion { x: x0, y: body_y, w: w0, h: 46.0, action: HitAction::HubToolAction(tool, 99, 0) });
                    }

                    let keys: &[(&str, u64)] = if calc.scientific {
                        &[
                            ("sin(", 100), ("cos(", 101), ("sqrt(", 102), ("^", 103), ("C", 104),
                            ("7", 105), ("8", 106), ("9", 107), ("/", 108), ("DEL", 109),
                            ("4", 110), ("5", 111), ("6", 112), ("*", 113), ("(", 114),
                            ("1", 115), ("2", 116), ("3", 117), ("-", 118), (")", 119),
                            ("0", 120), (".", 121), ("pi", 122), ("+", 123), ("=", 124),
                        ]
                    } else {
                        &[
                            ("7", 105), ("8", 106), ("9", 107), ("/", 108), ("C", 104),
                            ("4", 110), ("5", 111), ("6", 112), ("*", 113), ("DEL", 109),
                            ("1", 115), ("2", 116), ("3", 117), ("-", 118), ("(", 114),
                            ("0", 120), (".", 121), ("=", 124), ("+", 123), (")", 119),
                        ]
                    };
                    let rows = if calc.scientific { 5 } else { 4 };
                    let cols = 5usize;
                    let pad_top = body_y + 54.0;
                    let kw = (w0 - 24.0) / cols as f32;
                    let kh = ((body_h - 54.0 - (rows as f32 - 1.0) * 5.0) / rows as f32).clamp(24.0, 32.0);
                    for (idx, (lbl, code)) in keys.iter().enumerate() {
                        let col = idx % cols;
                        let row = idx / cols;
                        let kx = x0 + col as f32 * (kw + 6.0);
                        let ky = pad_top + row as f32 * (kh + 5.0);
                        let act = HitAction::HubToolAction(tool, *code as u16, 0);
                        self.draw_glass_chip(ctx, kx, ky, kw, kh, lbl, activity.hovered_action == Some(act), *lbl == "=", tokens, alpha);
                        if push_hits {
                            hits.push(HitRegion { x: kx, y: ky, w: kw, h: kh, action: act });
                        }
                    }
                }
            }
            ToolId::WorldClock => {
                use crate::modules::hub::ActiveTextTarget;
                let q = activity.hub.world_clock.as_ref().map(|w| w.search_query.as_str()).unwrap_or("");
                let foc = activity.hub.text_focus == Some(ActiveTextTarget::ClockSearch);
                self.draw_hub_input_box(ctx, x0 + 165.0, y0, w0 - 236.0, hdr_h, q, "Search city/timezone...", foc, activity, accent, tokens, alpha);
                self.draw_glass_chip(ctx, x0 + w0 - 64.0, y0, 64.0, hdr_h, if cfg.hub.clock_24h { "24-Hour" } else { "12-Hour" }, false, cfg.hub.clock_24h, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion { x: x0 + 165.0, y: y0, w: w0 - 236.0, h: hdr_h, action: HitAction::HubToolAction(tool, 99, 0) });
                    hits.push(HitRegion { x: x0 + w0 - 64.0, y: y0, w: 64.0, h: hdr_h, action: HitAction::HubToolAction(tool, 1, 0) });
                }
                if let Some(ref wc) = activity.hub.world_clock {
                    if wc.search_query.trim().is_empty() {
                        let snaps = wc.snapshots_readonly(cfg.hub.clock_24h);
                        for (i, s) in snaps.iter().take(5).enumerate() {
                            let ry = body_y + i as f32 * 36.0;
                            self.draw_glass_icon_chip(ctx, x0, ry, w0, 31.0, false, s.is_local, tokens, alpha);
                            self.draw_text(ctx, &self.fmt_small, if s.is_day { "DAY" } else { "NIGHT" }, D2D_RECT_F { left: x0 + 10.0, top: ry, right: x0 + 54.0, bottom: ry + 31.0 }, if s.is_day { rgba(251, 191, 36, alpha) } else { rgba(129, 140, 248, alpha) });
                            self.draw_text(ctx, &self.fmt_title, &s.label, D2D_RECT_F { left: x0 + 58.0, top: ry, right: x0 + w0 - 150.0, bottom: ry + 31.0 }, mul_alpha(tokens.text_primary, alpha));
                            self.draw_tabular_text(ctx, &self.fmt_right, &format!("{} · {}", s.date_str, s.time_str), D2D_RECT_F { left: x0 + w0 - 150.0, top: ry, right: x0 + w0 - 12.0, bottom: ry + 31.0 }, accent);
                        }
                    } else {
                        let matches = wc.search_zones_readonly();
                        for (i, (_key, label)) in matches.into_iter().take(5).enumerate() {
                            let ry = body_y + i as f32 * 36.0;
                            let act = HitAction::HubToolAction(tool, 2, i as u64);
                            self.draw_glass_icon_chip(ctx, x0, ry, w0, 31.0, activity.hovered_action == Some(act), false, tokens, alpha);
                            self.draw_text(ctx, &self.fmt_small, &format!("Toggle {}", label), D2D_RECT_F { left: x0 + 12.0, top: ry, right: x0 + w0 - 12.0, bottom: ry + 31.0 }, mul_alpha(tokens.text_primary, alpha));
                            if push_hits {
                                hits.push(HitRegion { x: x0, y: ry, w: w0, h: 31.0, action: act });
                            }
                        }
                    }
                }
            }
            ToolId::Translator => {
                use crate::modules::hub::ActiveTextTarget;
                if let Some(ref tr) = activity.hub.translator {
                    self.draw_glass_chip(ctx, x0 + w0 - 186.0, y0, 80.0, hdr_h, tr.target_lang.label(), false, false, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w0 - 100.0, y0, 50.0, hdr_h, "Online", false, cfg.hub.translator_online_allowed, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w0 - 44.0, y0, 44.0, hdr_h, "Go", false, true, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w0 - 186.0, y: y0, w: 80.0, h: hdr_h, action: HitAction::HubToolAction(tool, 1, 0) });
                        hits.push(HitRegion { x: x0 + w0 - 100.0, y: y0, w: 50.0, h: hdr_h, action: HitAction::HubToolAction(tool, 2, 0) });
                        hits.push(HitRegion { x: x0 + w0 - 44.0, y: y0, w: 44.0, h: hdr_h, action: HitAction::HubToolAction(tool, 3, 0) });
                    }
                    let foc = activity.hub.text_focus == Some(ActiveTextTarget::TranslatorSource);
                    self.draw_hub_input_box(ctx, x0, body_y, w0, 54.0, &tr.source_text, "Type text or click Go (never sends clipboard automatically)", foc, activity, accent, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0, y: body_y, w: w0, h: 54.0, action: HitAction::HubToolAction(tool, 99, 0) });
                    }
                    let out_y = body_y + 62.0;
                    self.draw_glass_icon_chip(ctx, x0, out_y, w0, 68.0, false, false, tokens, alpha);
                    self.draw_text(ctx, &self.fmt_sub, if tr.translated_text.is_empty() { tr.status_msg.as_deref().unwrap_or("Translation appears here") } else { &tr.translated_text }, D2D_RECT_F { left: x0 + 10.0, top: out_y + 8.0, right: x0 + w0 - 66.0, bottom: out_y + 60.0 }, mul_alpha(tokens.text_primary, alpha));
                    self.draw_glass_chip(ctx, x0 + w0 - 58.0, out_y + 8.0, 50.0, 24.0, "Copy", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w0 - 58.0, y: out_y + 8.0, w: 50.0, h: 24.0, action: HitAction::HubToolAction(tool, 4, 0) });
                    }
                }
            }
            ToolId::ColorPicker => {
                use crate::modules::hub::ActiveTextTarget;
                if let Some(ref cp) = activity.hub.color_picker {
                    self.draw_glass_chip(ctx, x0 + w0 - 110.0, y0, 110.0, hdr_h, if cp.picking { "Click/Capture" } else { "Pick Screen" }, false, cp.picking, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w0 - 110.0, y: y0, w: 110.0, h: hdr_h, action: HitAction::HubToolAction(tool, 1, 0) });
                    }
                    let pc = cp.preview_color;
                    self.brush.SetColor(&rgba(pc.r, pc.g, pc.b, alpha));
                    ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x0, top: body_y, right: x0 + 84.0, bottom: body_y + 84.0 }, radiusX: 14.0, radiusY: 14.0 }, &self.brush);

                    // Editable HEX input + Copy
                    let hex_foc = activity.hub.text_focus == Some(ActiveTextTarget::ColorHex);
                    self.draw_hub_input_box(ctx, x0 + 96.0, body_y, w0 - 150.0, 25.0, &cp.hex_input, "#RRGGBB", hex_foc, activity, accent, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w0 - 50.0, body_y, 50.0, 25.0, "Copy", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + 96.0, y: body_y, w: w0 - 150.0, h: 25.0, action: HitAction::HubToolAction(tool, 98, 0) });
                        hits.push(HitRegion { x: x0 + w0 - 50.0, y: body_y, w: 50.0, h: 25.0, action: HitAction::HubToolAction(tool, 2, 0) });
                    }

                    // Editable RGB input + Copy
                    let rgb_y = body_y + 29.0;
                    let rgb_foc = activity.hub.text_focus == Some(ActiveTextTarget::ColorRgb);
                    self.draw_hub_input_box(ctx, x0 + 96.0, rgb_y, w0 - 150.0, 25.0, &cp.rgb_input, "rgb(r, g, b)", rgb_foc, activity, accent, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w0 - 50.0, rgb_y, 50.0, 25.0, "Copy", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + 96.0, y: rgb_y, w: w0 - 150.0, h: 25.0, action: HitAction::HubToolAction(tool, 97, 0) });
                        hits.push(HitRegion { x: x0 + w0 - 50.0, y: rgb_y, w: 50.0, h: 25.0, action: HitAction::HubToolAction(tool, 3, 0) });
                    }

                    // Copyable HSL readout
                    let hsl_y = body_y + 58.0;
                    let hsl_act = HitAction::HubToolAction(tool, 4, 0);
                    self.draw_glass_icon_chip(ctx, x0 + 96.0, hsl_y, w0 - 96.0, 25.0, activity.hovered_action == Some(hsl_act), false, tokens, alpha);
                    self.draw_tabular_text(ctx, &self.fmt_small, &pc.hsl_str(), D2D_RECT_F { left: x0 + 106.0, top: hsl_y, right: x0 + w0 - 52.0, bottom: hsl_y + 25.0 }, mul_alpha(tokens.text_primary, alpha));
                    self.draw_text(ctx, &self.fmt_small, "Copy", D2D_RECT_F { left: x0 + w0 - 48.0, top: hsl_y, right: x0 + w0 - 8.0, bottom: hsl_y + 25.0 }, accent);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + 96.0, y: hsl_y, w: w0 - 96.0, h: 25.0, action: hsl_act });
                    }
                    let py = body_y + 98.0;
                    for (si, sw) in cp.history.iter().take(10).enumerate() {
                        let sx = x0 + si as f32 * 36.0;
                        self.brush.SetColor(&rgba(sw.r, sw.g, sw.b, alpha));
                        ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: sx, top: py, right: sx + 30.0, bottom: py + 30.0 }, radiusX: 8.0, radiusY: 8.0 }, &self.brush);
                        if push_hits {
                            hits.push(HitRegion { x: sx, y: py, w: 30.0, h: 30.0, action: HitAction::HubToolAction(tool, 10, si as u64) });
                        }
                    }
                    if let Some(ref st) = cp.status_msg {
                        self.draw_text(ctx, &self.fmt_small, st, D2D_RECT_F { left: x0, top: py + 38.0, right: x0 + w0, bottom: py + 58.0 }, accent);
                    }
                }
            }
            ToolId::NotifCenter => {
                self.draw_notif_center_inner(ctx, x0, body_y, w0, body_h, activity, cfg, tokens, alpha, push_hits, hits);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_notifications_tab(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        body_y: f32,
        activity: &ActivityManager,
        cfg: &Config,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let x0 = cap.x + pad;
        let w0 = (cap.w - pad * 2.0).max(160.0);
        let h0 = (cap.y + cap.h - 12.0 - body_y).max(90.0);
        self.draw_notif_center_inner(ctx, x0, body_y, w0, h0, activity, cfg, tokens, alpha, push_hits, hits);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_notif_center_inner(
        &self,
        ctx: &ID2D1DeviceContext,
        x0: f32,
        y0: f32,
        w0: f32,
        _h0: f32,
        activity: &ActivityManager,
        cfg: &Config,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        use crate::modules::hub::ActiveTextTarget;
        let accent = rgba(251, 146, 60, alpha);
        let banner = access_banner_summary(&activity.notif_access);
        let q = activity.hub.notif_center.search_query.as_str();
        let foc = activity.hub.text_focus == Some(ActiveTextTarget::NotifSearch);
        self.draw_hub_input_box(ctx, x0, y0, (w0 - 210.0).max(110.0), 22.0, q, banner, foc, activity, accent, tokens, alpha);
        let test_act = HitAction::HubToolAction(ToolId::NotifCenter, 3, 0);
        let priv_act = HitAction::HubToolAction(ToolId::NotifCenter, 1, 0);
        let clr_act = HitAction::HubToolAction(ToolId::NotifCenter, 2, 0);
        self.draw_glass_chip(ctx, x0 + w0 - 202.0, y0, 62.0, 22.0, "+ Alert", false, false, tokens, alpha);
        self.draw_glass_chip(ctx, x0 + w0 - 134.0, y0, 74.0, 22.0, cfg.smart.notifications.privacy_mode.label(), false, cfg.smart.notifications.privacy_mode != crate::core::config::NotificationPrivacyMode::ShowPreview, tokens, alpha);
        self.draw_glass_chip(ctx, x0 + w0 - 54.0, y0, 54.0, 22.0, "Clear", false, false, tokens, alpha);
        if push_hits {
            hits.push(HitRegion { x: x0, y: y0, w: (w0 - 210.0).max(110.0), h: 22.0, action: HitAction::HubToolAction(ToolId::NotifCenter, 99, 0) });
            hits.push(HitRegion { x: x0 + w0 - 202.0, y: y0, w: 62.0, h: 22.0, action: test_act });
            hits.push(HitRegion { x: x0 + w0 - 134.0, y: y0, w: 74.0, h: 22.0, action: priv_act });
            hits.push(HitRegion { x: x0 + w0 - 54.0, y: y0, w: 54.0, h: 22.0, action: clr_act });
        }

        let filtered = activity.hub.notif_center.filtered(&activity.notif_history, &cfg.smart.notifications);
        if filtered.is_empty() {
            self.draw_text(
                ctx, &self.fmt_center,
                "No notifications in history — live alerts and Windows toasts appear here",
                D2D_RECT_F { left: x0, top: y0 + 40.0, right: x0 + w0, bottom: y0 + 120.0 },
                mul_alpha(tokens.text_secondary, alpha),
            );
        } else {
            for (i, item) in filtered.iter().take(4).enumerate() {
                let ry = y0 + 30.0 + i as f32 * 38.0;
                self.draw_glass_icon_chip(ctx, x0, ry, w0, 33.0, false, false, tokens, alpha);
                self.draw_text(ctx, &self.fmt_small, &item.app_name, D2D_RECT_F { left: x0 + 10.0, top: ry + 2.0, right: x0 + 94.0, bottom: ry + 18.0 }, accent);
                self.draw_text(ctx, &self.fmt_small, &item.arrival_time, D2D_RECT_F { left: x0 + w0 - 54.0, top: ry + 2.0, right: x0 + w0 - 10.0, bottom: ry + 18.0 }, mul_alpha(tokens.text_secondary, alpha));
                self.draw_text(ctx, &self.fmt_small, &format!("{} · {}", item.title, item.subtitle), D2D_RECT_F { left: x0 + 10.0, top: ry + 15.0, right: x0 + w0 - 10.0, bottom: ry + 31.0 }, mul_alpha(tokens.text_primary, alpha));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_hub_input_box(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        value: &str,
        placeholder: &str,
        focused: bool,
        activity: &ActivityManager,
        accent: D2D1_COLOR_F,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let rc = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
            radiusX: 9.0,
            radiusY: 9.0,
        };
        self.push_rounded_card_clip(ctx, &rc);
        self.brush.SetColor(&rgba(255, 255, 255, 0.06 * alpha));
        ctx.FillRoundedRectangle(&rc, &self.brush);
        let inset = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: x + 0.5, top: y + 0.5, right: x + w - 0.5, bottom: y + h - 0.5 },
            radiusX: 8.5,
            radiusY: 8.5,
        };
        self.brush.SetColor(&if focused { mul_alpha(accent, 0.78) } else { rgba(255, 255, 255, 0.14 * alpha) });
        ctx.DrawRoundedRectangle(&inset, &self.brush, if focused { 1.1 } else { 0.9 }, None);

        let (disp, caret_b, sel_rng, ime_rng) = if focused {
            activity.hub.active_editor.display_snapshot()
        } else {
            (value.to_string(), value.len(), None, None)
        };

        let inner_w = (w - 18.0).max(20.0);
        let caret_raw_x = if caret_b <= disp.len() {
            self.measure_text_width(&self.fmt_small, &disp[..caret_b])
        } else {
            self.measure_text_width(&self.fmt_small, &disp)
        };
        let scroll_x = if caret_raw_x > inner_w { caret_raw_x - inner_w } else { 0.0 };
        let base_x = x + 9.0 - scroll_x;

        if let Some((sa, sb)) = sel_rng {
            if sa < sb && sb <= disp.len() {
                let sx1 = (base_x + self.measure_text_width(&self.fmt_small, &disp[..sa])).max(x + 6.0);
                let sx2 = (base_x + self.measure_text_width(&self.fmt_small, &disp[..sb])).min(x + w - 6.0);
                if sx2 > sx1 {
                    self.brush.SetColor(&mul_alpha(accent, 0.30 * alpha));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: sx1, top: y + 3.0, right: sx2, bottom: y + h - 3.0 }, radiusX: 3.0, radiusY: 3.0 },
                        &self.brush,
                    );
                }
            }
        }

        let txt = if disp.is_empty() { placeholder } else { &disp };
        self.draw_text(
            ctx, &self.fmt_small, txt,
            D2D_RECT_F { left: base_x, top: y, right: (base_x + 2000.0).max(x + w - 9.0), bottom: y + h },
            if disp.is_empty() { mul_alpha(tokens.text_secondary, alpha * 0.7) } else { mul_alpha(tokens.text_primary, alpha) },
        );

        if let Some((ia, ib)) = ime_rng {
            if ia < ib && ib <= disp.len() {
                let ix1 = base_x + self.measure_text_width(&self.fmt_small, &disp[..ia]);
                let ix2 = base_x + self.measure_text_width(&self.fmt_small, &disp[..ib]);
                self.brush.SetColor(&accent);
                ctx.DrawLine(D2D_POINT_2F { x: ix1, y: y + h - 3.5 }, D2D_POINT_2F { x: ix2, y: y + h - 3.5 }, &self.brush, 1.4, None);
            }
        }

        if focused {
            let cx = (base_x + caret_raw_x).clamp(x + 8.0, x + w - 8.0);
            let blink_on = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| (d.as_millis() / 530) % 2 == 0)
                .unwrap_or(true);
            if blink_on {
                self.brush.SetColor(&rgba(255, 255, 255, 0.94 * alpha));
                ctx.DrawLine(D2D_POINT_2F { x: cx, y: y + 5.0 }, D2D_POINT_2F { x: cx, y: y + h - 5.0 }, &self.brush, 1.5, None);
            }
        }
        ctx.PopLayer();
    }

    unsafe fn push_rounded_card_clip(&self, ctx: &ID2D1DeviceContext, rr: &D2D1_ROUNDED_RECT) {
        if let Ok(geom) = self.d2d_factory.CreateRoundedRectangleGeometry(rr) {
            let geom_base: ID2D1Geometry = geom.into();
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rr.rect,
                geometricMask: std::mem::ManuallyDrop::new(Some(geom_base)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows::Foundation::Numerics::Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&params, None);
        } else {
            ctx.PushLayer(&D2D1_LAYER_PARAMETERS1 {
                contentBounds: rr.rect,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows::Foundation::Numerics::Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            }, None);
        }
    }
}

fn tool_live_subtitle(id: ToolId, activity: &ActivityManager, cfg: &Config) -> String {
    match id {
        ToolId::Clipboard => format!("{} saved", activity.hub.clipboard.as_ref().map(|c| c.entries.len()).unwrap_or(0)),
        ToolId::Notes => format!("{} notes", activity.hub.notes.as_ref().map(|n| n.notes.len()).unwrap_or(0)),
        ToolId::Launcher => "Apps & links".into(),
        ToolId::Search => "Alt+Space".into(),
        ToolId::Tasks => {
            if let Some(ref t) = activity.hub.tasks {
                let (d, tot) = t.stats();
                format!("{}/{} done", d, tot)
            } else {
                format!("Goal {}", cfg.hub.tasks_daily_goal)
            }
        }
        ToolId::Calendar => "Month & events".into(),
        ToolId::Screenshot => "Screen & crop".into(),
        ToolId::Calculator => activity.hub.calculator.as_ref().filter(|c| !c.result.is_empty()).map(|c| c.result.clone()).unwrap_or_else(|| "Math & Sci".into()),
        ToolId::WorldClock => "Time zones".into(),
        ToolId::Translator => if cfg.hub.translator_online_allowed { "Online ready".into() } else { "Offline".into() },
        ToolId::ColorPicker => activity.hub.color_picker.as_ref().map(|c| c.preview_color.hex()).unwrap_or_else(|| "HEX/RGB/HSL".into()),
        ToolId::NotifCenter => format!("{} alerts", activity.notif_history.len()),
    }
}
