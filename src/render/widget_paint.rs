use crate::activity::manager::ActivityManager;
use crate::activity::types::{HitAction, HitRegion};
use crate::bridge::sessions::AgentStatus;
use crate::bridge::widgets::{
    eval_visibility, ButtonStyle, ContainerDirection, CustomWidget, IndicatorTone, TextStyle,
    ThemeToken, WidgetNode,
};
use crate::render::geometry::CapsuleRect;
use crate::render::icons::{draw_lucide_icon, lucide_from_approved, LucideIcon};
use crate::render::painter::{mul_alpha, Painter};
use crate::render::theme::{rgba, ThemeTokens};
use std::collections::BTreeMap;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{ID2D1DeviceContext, D2D1_ELLIPSE, D2D1_ROUNDED_RECT};

impl Painter {
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_compact_agents(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        activity: &ActivityManager,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        let cy = cap.y + cap.h * 0.5;
        if let Some(sess) = activity.bridge_view.primary_session() {
            let [ar, ag, ab] = sess.status.accent_rgb();
            let accent = rgba(ar, ag, ab, 1.0);
            draw_lucide_icon(
                ctx,
                &self.brush,
                &self.round_stroke,
                LucideIcon::Bot,
                cap.x + 18.0,
                cy,
                16.0,
                1.7,
                mul_alpha(accent, alpha),
            );
            let title = if sess.current_task.trim().is_empty() {
                format!("{} · {}", sess.agent_name, sess.status.label())
            } else {
                format!("{} · {}", sess.agent_name, sess.current_task)
            };
            let active_n = activity.bridge_view.active_count();
            let badge_w = if active_n > 1 { 26.0 } else { 0.0 };
            let right_edge = cap.x + cap.w - 14.0 - badge_w;
            self.draw_text(
                ctx,
                &self.fmt_title,
                &title,
                D2D_RECT_F {
                    left: cap.x + 32.0,
                    top: cap.y,
                    right: right_edge.max(cap.x + 80.0),
                    bottom: cap.y + cap.h - 2.0,
                },
                mul_alpha(tokens.text_primary, alpha),
            );

            if active_n > 1 {
                let bx = cap.x + cap.w - 34.0;
                let by = cy - 9.0;
                self.brush.SetColor(&mul_alpha(accent, 0.25 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: bx, top: by, right: bx + 24.0, bottom: by + 18.0 },
                        radiusX: 9.0,
                        radiusY: 9.0,
                    },
                    &self.brush,
                );
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_center,
                    &format!("+{}", active_n - 1),
                    D2D_RECT_F { left: bx, top: by, right: bx + 24.0, bottom: by + 18.0 },
                    mul_alpha(tokens.text_primary, alpha),
                );
            }

            // Render progress bar strictly when explicitly supplied by the agent.
            if let Some(pct) = sess.progress_pct {
                let frac = (pct / 100.0).clamp(0.0, 1.0);
                let px = cap.x + 14.0;
                let pw = (cap.w - 28.0).max(20.0);
                let py = cap.y + cap.h - 4.0;
                self.brush.SetColor(&rgba(255, 255, 255, 0.14 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: px, top: py, right: px + pw, bottom: py + 2.2 },
                        radiusX: 1.1,
                        radiusY: 1.1,
                    },
                    &self.brush,
                );
                self.brush.SetColor(&mul_alpha(accent, 0.92 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: px, top: py, right: px + pw * frac, bottom: py + 2.2 },
                        radiusX: 1.1,
                        radiusY: 1.1,
                    },
                    &self.brush,
                );
            }
        } else if let Some(w) = activity
            .bridge_view
            .widgets
            .iter()
            .find(|w| w.visible && w.placement == crate::bridge::widgets::WidgetPlacement::CompactBadge)
        {
            draw_lucide_icon(
                ctx,
                &self.brush,
                &self.round_stroke,
                LucideIcon::Sparkles,
                cap.x + 18.0,
                cy,
                15.0,
                1.7,
                mul_alpha(tokens.accent, alpha),
            );
            self.draw_text(
                ctx,
                &self.fmt_title,
                &w.title,
                D2D_RECT_F {
                    left: cap.x + 32.0,
                    top: cap.y,
                    right: cap.x + cap.w - 14.0,
                    bottom: cap.y + cap.h,
                },
                mul_alpha(tokens.text_primary, alpha),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_agents_and_widgets_tab(
        &self,
        ctx: &ID2D1DeviceContext,
        cap: &CapsuleRect,
        pad: f32,
        body_y: f32,
        activity: &ActivityManager,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
    ) {
        let x0 = cap.x + pad;
        let w = (cap.w - pad * 2.0).max(200.0);
        let y0 = body_y + 2.0;

        let sess_count = activity.bridge_view.sessions.len();
        let vis_widgets: Vec<&CustomWidget> = activity
            .bridge_view
            .widgets
            .iter()
            .filter(|cw| cw.visible)
            .collect();
        let show_widgets = activity.bridge_view.subview_widgets;

        // Subview switcher pills: AI Sessions | Custom Widgets
        let pill_h = 22.0;
        let s_lbl = format!("AI Agents ({})", sess_count);
        let w_lbl = format!("Widgets ({})", vis_widgets.len());
        self.draw_glass_chip(
            ctx,
            x0,
            y0,
            106.0,
            pill_h,
            &s_lbl,
            activity.hovered_action == Some(HitAction::AgentToggleSubView(false)),
            !show_widgets,
            tokens,
            alpha,
        );
        self.draw_glass_chip(
            ctx,
            x0 + 114.0,
            y0,
            106.0,
            pill_h,
            &w_lbl,
            activity.hovered_action == Some(HitAction::AgentToggleSubView(true)),
            show_widgets,
            tokens,
            alpha,
        );
        if push_hits {
            hits.push(HitRegion {
                x: x0,
                y: y0,
                w: 106.0,
                h: pill_h,
                action: HitAction::AgentToggleSubView(false),
            });
            hits.push(HitRegion {
                x: x0 + 114.0,
                y: y0,
                w: 106.0,
                h: pill_h,
                action: HitAction::AgentToggleSubView(true),
            });
        }

        let content_y = y0 + pill_h + 10.0;
        let content_h = (cap.y + cap.h - 12.0 - content_y).max(40.0);

        if !show_widgets {
            if activity.bridge_view.sessions.is_empty() {
                self.draw_empty_glass_card(
                    ctx,
                    x0,
                    content_y,
                    w,
                    content_h.min(140.0),
                    LucideIcon::Bot,
                    "No Active AI Agents",
                    "Connect Antigravity, Codex, OpenCode, or Claude Code via xflot-cli mcp",
                    tokens,
                    alpha,
                );
                return;
            }
            let mut cy = content_y;
            for sess in activity.bridge_view.sessions.iter().take(3) {
                let card_h = if sess.approval_request.is_some() { 72.0 } else { 58.0 };
                if cy + card_h > cap.y + cap.h - 8.0 {
                    break;
                }
                let [ar, ag, ab] = sess.status.accent_rgb();
                let accent = rgba(ar, ag, ab, 1.0);

                self.brush.SetColor(&rgba(255, 255, 255, 0.055 * alpha));
                ctx.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: x0, top: cy, right: x0 + w, bottom: cy + card_h },
                        radiusX: 12.0,
                        radiusY: 12.0,
                    },
                    &self.brush,
                );
                self.brush.SetColor(&mul_alpha(accent, 0.35 * alpha));
                ctx.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: x0, top: cy, right: x0 + w, bottom: cy + card_h },
                        radiusX: 12.0,
                        radiusY: 12.0,
                    },
                    &self.brush,
                    0.9,
                    None,
                );

                // Status dot + agent name + stage
                self.brush.SetColor(&mul_alpha(accent, alpha));
                ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: x0 + 14.0, y: cy + 16.0 },
                        radiusX: 4.0,
                        radiusY: 4.0,
                    },
                    &self.brush,
                );
                let header = if sess.project_name.is_empty() {
                    sess.agent_name.clone()
                } else {
                    format!("{} · {}", sess.agent_name, sess.project_name)
                };
                self.draw_text(
                    ctx,
                    &self.fmt_title,
                    &header,
                    D2D_RECT_F { left: x0 + 24.0, top: cy + 6.0, right: x0 + w - 132.0, bottom: cy + 24.0 },
                    mul_alpha(tokens.text_primary, alpha),
                );
                let right_meta = match (sess.progress_pct, sess.eta_secs) {
                    (Some(p), Some(e)) => format!("{} · {:.0}% · ~{}s", sess.status.label(), p, e),
                    (Some(p), None) => format!("{} · {:.0}%", sess.status.label(), p),
                    (None, _) => format!("{} · {}s", sess.status.label(), sess.elapsed_secs),
                };
                self.draw_tabular_text(
                    ctx,
                    &self.fmt_right,
                    &right_meta,
                    D2D_RECT_F { left: x0 + w - 140.0, top: cy + 6.0, right: x0 + w - 10.0, bottom: cy + 24.0 },
                    mul_alpha(accent, alpha),
                );

                let task_line = if let Some(ref req) = sess.approval_request {
                    format!("Approval: {}", req.title)
                } else if sess.current_task.is_empty() {
                    sess.current_stage.clone()
                } else {
                    format!("{} — {}", sess.current_stage, sess.current_task)
                };
                self.draw_text(
                    ctx,
                    &self.fmt_sub,
                    &task_line,
                    D2D_RECT_F { left: x0 + 24.0, top: cy + 24.0, right: x0 + w - 12.0, bottom: cy + 42.0 },
                    mul_alpha(tokens.text_secondary, alpha),
                );

                if let Some(pct) = sess.progress_pct {
                    let frac = (pct / 100.0).clamp(0.0, 1.0);
                    let bw = (w - 36.0).max(40.0);
                    self.brush.SetColor(&rgba(255, 255, 255, 0.12 * alpha));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: x0 + 24.0, top: cy + 44.0, right: x0 + 24.0 + bw, bottom: cy + 48.0 },
                            radiusX: 2.0,
                            radiusY: 2.0,
                        },
                        &self.brush,
                    );
                    self.brush.SetColor(&mul_alpha(accent, alpha));
                    ctx.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: x0 + 24.0, top: cy + 44.0, right: x0 + 24.0 + bw * frac, bottom: cy + 48.0 },
                            radiusX: 2.0,
                            radiusY: 2.0,
                        },
                        &self.brush,
                    );
                }

                if sess.status == AgentStatus::WaitingForApproval {
                    let by = cy + card_h - 24.0;
                    self.draw_glass_chip(ctx, x0 + w - 126.0, by, 56.0, 18.0, "Approve", false, true, tokens, alpha);
                    self.draw_glass_chip(ctx, x0 + w - 64.0, by, 54.0, 18.0, "Reject", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w - 126.0, y: by, w: 56.0, h: 18.0, action: HitAction::AgentApprove(sess.ui_id) });
                        hits.push(HitRegion { x: x0 + w - 64.0, y: by, w: 54.0, h: 18.0, action: HitAction::AgentReject(sess.ui_id) });
                    }
                } else if sess.status.is_terminal() {
                    let by = cy + card_h - 22.0;
                    self.draw_glass_chip(ctx, x0 + w - 64.0, by, 54.0, 17.0, "Clear", false, false, tokens, alpha);
                    if push_hits {
                        hits.push(HitRegion { x: x0 + w - 64.0, y: by, w: 54.0, h: 17.0, action: HitAction::AgentDismiss(sess.ui_id) });
                    }
                }

                cy += card_h + 7.0;
            }
        } else {
            if vis_widgets.is_empty() {
                self.draw_empty_glass_card(
                    ctx,
                    x0,
                    content_y,
                    w,
                    content_h.min(140.0),
                    LucideIcon::Sparkles,
                    "No Visible Custom Widgets",
                    "Create declarative Liquid Glass widgets with widgets.create",
                    tokens,
                    alpha,
                );
                return;
            }
            let mut wy = content_y;
            let mut action_counter = 0u32;
            for cw in vis_widgets.iter().take(2) {
                let avail_h = (cap.y + cap.h - 10.0 - wy).min(112.0);
                if avail_h < 48.0 {
                    break;
                }
                self.draw_custom_widget_card(
                    ctx,
                    cw,
                    x0,
                    wy,
                    w,
                    avail_h,
                    tokens,
                    alpha,
                    push_hits,
                    hits,
                    &mut action_counter,
                );
                wy += avail_h + 8.0;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_empty_glass_card(
        &self,
        ctx: &ID2D1DeviceContext,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        icon: LucideIcon,
        title: &str,
        subtitle: &str,
        tokens: &ThemeTokens,
        alpha: f32,
    ) {
        self.brush.SetColor(&rgba(255, 255, 255, 0.045 * alpha));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: 14.0,
                radiusY: 14.0,
            },
            &self.brush,
        );
        draw_lucide_icon(
            ctx,
            &self.brush,
            &self.round_stroke,
            icon,
            x + w * 0.5,
            y + h * 0.34,
            24.0,
            1.6,
            mul_alpha(tokens.accent, alpha),
        );
        self.draw_text(
            ctx,
            &self.fmt_center,
            title,
            D2D_RECT_F { left: x + 16.0, top: y + h * 0.50, right: x + w - 16.0, bottom: y + h * 0.68 },
            mul_alpha(tokens.text_primary, alpha),
        );
        self.draw_text(
            ctx,
            &self.fmt_center,
            subtitle,
            D2D_RECT_F { left: x + 16.0, top: y + h * 0.68, right: x + w - 16.0, bottom: y + h * 0.90 },
            mul_alpha(tokens.text_secondary, alpha),
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_custom_widget_card(
        &self,
        ctx: &ID2D1DeviceContext,
        widget: &CustomWidget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
        action_counter: &mut u32,
    ) {
        self.brush.SetColor(&rgba(255, 255, 255, 0.055 * alpha));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: 12.0,
                radiusY: 12.0,
            },
            &self.brush,
        );
        self.brush.SetColor(&rgba(255, 255, 255, 0.12 * alpha));
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: 12.0,
                radiusY: 12.0,
            },
            &self.brush,
            0.85,
            None,
        );
        self.draw_text(
            ctx,
            &self.fmt_title,
            &widget.title,
            D2D_RECT_F { left: x + 10.0, top: y + 5.0, right: x + w - 10.0, bottom: y + 22.0 },
            mul_alpha(tokens.text_primary, alpha),
        );
        self.draw_widget_node(
            ctx,
            &widget.root,
            &widget.state,
            widget.ui_id,
            x + 10.0,
            y + 24.0,
            (w - 20.0).max(40.0),
            (h - 30.0).max(20.0),
            tokens,
            alpha,
            push_hits,
            hits,
            action_counter,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_widget_node(
        &self,
        ctx: &ID2D1DeviceContext,
        node: &WidgetNode,
        state: &BTreeMap<String, String>,
        widget_ui_id: u64,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tokens: &ThemeTokens,
        alpha: f32,
        push_hits: bool,
        hits: &mut Vec<HitRegion>,
        action_counter: &mut u32,
    ) {
        let vis = match node {
            WidgetNode::Container { visible_if, .. }
            | WidgetNode::Text { visible_if, .. }
            | WidgetNode::Icon { visible_if, .. }
            | WidgetNode::Metric { visible_if, .. }
            | WidgetNode::Status { visible_if, .. }
            | WidgetNode::Progress { visible_if, .. }
            | WidgetNode::Timer { visible_if, .. }
            | WidgetNode::Sparkline { visible_if, .. }
            | WidgetNode::List { visible_if, .. }
            | WidgetNode::Table { visible_if, .. }
            | WidgetNode::Button { visible_if, .. }
            | WidgetNode::Toggle { visible_if, .. } => eval_visibility(visible_if.as_ref(), state),
        };
        if !vis {
            return;
        }

        match node {
            WidgetNode::Container { direction, gap, padding, background, border, children, .. } => {
                if let Some(bg) = background {
                    if *bg != ThemeToken::Transparent {
                        self.brush.SetColor(&mul_alpha(resolve_token(*bg, tokens), alpha * 0.25));
                        ctx.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                                radiusX: 8.0,
                                radiusY: 8.0,
                            },
                            &self.brush,
                        );
                    }
                }
                if let Some(bd) = border {
                    self.brush.SetColor(&mul_alpha(resolve_token(*bd, tokens), alpha * 0.45));
                    ctx.DrawRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &self.brush,
                        0.8,
                        None,
                    );
                }
                let pad = padding.clamp(0.0, 16.0);
                let ix = x + pad;
                let iy = y + pad;
                let iw = (w - pad * 2.0).max(16.0);
                let ih = (h - pad * 2.0).max(16.0);
                let n = children.len().max(1);
                let g = gap.clamp(2.0, 14.0);
                match direction {
                    ContainerDirection::Row => {
                        let cw = ((iw - g * (n - 1) as f32) / n as f32).max(16.0);
                        for (i, ch) in children.iter().enumerate() {
                            self.draw_widget_node(
                                ctx, ch, state, widget_ui_id, ix + i as f32 * (cw + g), iy, cw, ih,
                                tokens, alpha, push_hits, hits, action_counter,
                            );
                        }
                    }
                    ContainerDirection::Column => {
                        let ch_h = ((ih - g * (n - 1) as f32) / n as f32).max(14.0);
                        for (i, ch) in children.iter().enumerate() {
                            self.draw_widget_node(
                                ctx, ch, state, widget_ui_id, ix, iy + i as f32 * (ch_h + g), iw, ch_h,
                                tokens, alpha, push_hits, hits, action_counter,
                            );
                        }
                    }
                    ContainerDirection::Grid => {
                        let cols = if n <= 2 { n } else { 2 };
                        let rows = (n + cols - 1) / cols;
                        let cw = ((iw - g * (cols - 1) as f32) / cols as f32).max(16.0);
                        let ch_h = ((ih - g * (rows - 1) as f32) / rows.max(1) as f32).max(14.0);
                        for (i, ch) in children.iter().enumerate() {
                            let r = i / cols;
                            let c = i % cols;
                            self.draw_widget_node(
                                ctx,
                                ch,
                                state,
                                widget_ui_id,
                                ix + c as f32 * (cw + g),
                                iy + r as f32 * (ch_h + g),
                                cw,
                                ch_h,
                                tokens,
                                alpha,
                                push_hits,
                                hits,
                                action_counter,
                            );
                        }
                    }
                }
            }
            WidgetNode::Text { text, style, color, .. } => {
                let fmt = match style {
                    TextStyle::Title => &self.fmt_title,
                    TextStyle::Caption => &self.fmt_small,
                    _ => &self.fmt_sub,
                };
                let col = color.map(|t| resolve_token(t, tokens)).unwrap_or(tokens.text_primary);
                self.draw_text(ctx, fmt, text, D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }, mul_alpha(col, alpha));
            }
            WidgetNode::Icon { icon, size, color, .. } => {
                let col = color.map(|t| resolve_token(t, tokens)).unwrap_or(tokens.accent);
                draw_lucide_icon(ctx, &self.brush, &self.round_stroke, lucide_from_approved(*icon), x + w * 0.5, y + h * 0.5, *size, 1.7, mul_alpha(col, alpha));
            }
            WidgetNode::Metric { label, value, unit, precision, color, .. } => {
                let prec = precision.unwrap_or(1).min(4);
                let val_str = format!("{:.*} {}", prec, value, unit.as_deref().unwrap_or("")).trim().to_string();
                let col = color.map(|t| resolve_token(t, tokens)).unwrap_or(tokens.accent);
                self.draw_text(ctx, &self.fmt_small, label, D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h * 0.45 }, mul_alpha(tokens.text_secondary, alpha));
                self.draw_tabular_text(ctx, &self.fmt_title, &val_str, D2D_RECT_F { left: x, top: y + h * 0.4, right: x + w, bottom: y + h }, mul_alpha(col, alpha));
            }
            WidgetNode::Status { label, tone, .. } => {
                let col = tone_color(*tone, tokens);
                self.brush.SetColor(&mul_alpha(col, alpha));
                ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: x + 6.0, y: y + h * 0.5 }, radiusX: 4.0, radiusY: 4.0 }, &self.brush);
                self.draw_text(ctx, &self.fmt_sub, label, D2D_RECT_F { left: x + 15.0, top: y, right: x + w, bottom: y + h }, mul_alpha(tokens.text_primary, alpha));
            }
            WidgetNode::Progress { label, value, max, show_pct, color, .. } => {
                let frac = (value / max.max(1e-5)).clamp(0.0, 1.0);
                let col = color.map(|t| resolve_token(t, tokens)).unwrap_or(tokens.accent);
                let lbl = if *show_pct { format!("{} ({:.0}%)", label, frac * 100.0) } else { label.clone() };
                self.draw_text(ctx, &self.fmt_small, &lbl, D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h * 0.55 }, mul_alpha(tokens.text_secondary, alpha));
                let py = y + h * 0.65;
                self.brush.SetColor(&rgba(255, 255, 255, 0.14 * alpha));
                ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: py, right: x + w, bottom: py + 5.0 }, radiusX: 2.5, radiusY: 2.5 }, &self.brush);
                self.brush.SetColor(&mul_alpha(col, alpha));
                ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: py, right: x + w * frac, bottom: py + 5.0 }, radiusX: 2.5, radiusY: 2.5 }, &self.brush);
            }
            WidgetNode::Timer { label, remaining_secs, .. } => {
                let secs = remaining_secs.unwrap_or(0);
                let txt = format!("{}: {:02}:{:02}", label, secs / 60, secs % 60);
                self.draw_tabular_text(ctx, &self.fmt_sub, &txt, D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }, mul_alpha(tokens.amber, alpha));
            }
            WidgetNode::Sparkline { label, values, color, .. } => {
                let col = color.map(|t| resolve_token(t, tokens)).unwrap_or(tokens.accent);
                self.draw_text(ctx, &self.fmt_small, label, D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + 14.0 }, mul_alpha(tokens.text_secondary, alpha));
                if values.len() >= 2 {
                    let min_v = values.iter().copied().fold(f32::INFINITY, f32::min);
                    let max_v = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    let span = (max_v - min_v).max(1e-4);
                    let sy = y + 15.0;
                    let sh = (h - 17.0).max(8.0);
                    self.brush.SetColor(&mul_alpha(col, alpha));
                    for i in 0..values.len() - 1 {
                        let x1 = x + (i as f32 / (values.len() - 1) as f32) * w;
                        let x2 = x + ((i + 1) as f32 / (values.len() - 1) as f32) * w;
                        let y1 = sy + sh * (1.0 - (values[i] - min_v) / span);
                        let y2 = sy + sh * (1.0 - (values[i + 1] - min_v) / span);
                        ctx.DrawLine(D2D_POINT_2F { x: x1, y: y1 }, D2D_POINT_2F { x: x2, y: y2 }, &self.brush, 1.5, Some(&self.round_stroke));
                    }
                }
            }
            WidgetNode::List { items, max_items, .. } => {
                let count = items.len().min(*max_items).max(1);
                let rh = (h / count as f32).min(18.0);
                for (idx, it) in items.iter().take(*max_items).enumerate() {
                    let ry = y + idx as f32 * rh;
                    let txt = match &it.detail {
                        Some(d) => format!("• {} — {}", it.label, d),
                        None => format!("• {}", it.label),
                    };
                    self.draw_text(ctx, &self.fmt_small, &txt, D2D_RECT_F { left: x, top: ry, right: x + w, bottom: ry + rh }, mul_alpha(tokens.text_primary, alpha));
                }
            }
            WidgetNode::Table { headers, rows, .. } => {
                let cols = headers.len().max(1);
                let cw = w / cols as f32;
                let rh = 15.0;
                for (ci, h_txt) in headers.iter().enumerate() {
                    self.draw_text(ctx, &self.fmt_small, h_txt, D2D_RECT_F { left: x + ci as f32 * cw, top: y, right: x + (ci + 1) as f32 * cw, bottom: y + rh }, mul_alpha(tokens.text_secondary, alpha));
                }
                for (ri, row) in rows.iter().take(3).enumerate() {
                    let ry = y + (ri + 1) as f32 * rh;
                    for (ci, cell) in row.iter().take(cols).enumerate() {
                        self.draw_text(ctx, &self.fmt_small, cell, D2D_RECT_F { left: x + ci as f32 * cw, top: ry, right: x + (ci + 1) as f32 * cw, bottom: ry + rh }, mul_alpha(tokens.text_primary, alpha));
                    }
                }
            }
            WidgetNode::Button { label, style, .. } => {
                let act_idx = *action_counter;
                *action_counter += 1;
                let active = *style == ButtonStyle::Primary;
                self.draw_glass_chip(ctx, x, y, w.min(130.0), h.min(24.0), label, false, active, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion {
                        x,
                        y,
                        w: w.min(130.0),
                        h: h.min(24.0),
                        action: HitAction::WidgetAction(widget_ui_id, act_idx),
                    });
                }
            }
            WidgetNode::Toggle { label, state_key, checked, .. } => {
                let act_idx = *action_counter;
                *action_counter += 1;
                let is_on = state.get(state_key).map(|v| v == "true").unwrap_or(*checked);
                let txt = format!("{}: {}", label, if is_on { "ON" } else { "OFF" });
                self.draw_glass_chip(ctx, x, y, w.min(150.0), h.min(24.0), &txt, false, is_on, tokens, alpha);
                if push_hits {
                    hits.push(HitRegion {
                        x,
                        y,
                        w: w.min(150.0),
                        h: h.min(24.0),
                        action: HitAction::WidgetAction(widget_ui_id, act_idx),
                    });
                }
            }
        }
    }
}

fn resolve_token(t: ThemeToken, tokens: &ThemeTokens) -> D2D1_COLOR_F {
    match t {
        ThemeToken::Accent => tokens.accent,
        ThemeToken::TextPrimary => tokens.text_primary,
        ThemeToken::TextSecondary => tokens.text_secondary,
        ThemeToken::Emerald => tokens.emerald,
        ThemeToken::Amber => tokens.amber,
        ThemeToken::Crimson => tokens.crimson,
        ThemeToken::Cyan => rgba(56, 189, 248, 1.0),
        ThemeToken::Indigo => rgba(129, 140, 248, 1.0),
        ThemeToken::GlassSurface => tokens.surface_top,
        ThemeToken::GlassSubtle => tokens.pill_ctrl_bg,
        ThemeToken::Transparent => rgba(0, 0, 0, 0.0),
    }
}

fn tone_color(t: IndicatorTone, tokens: &ThemeTokens) -> D2D1_COLOR_F {
    match t {
        IndicatorTone::Ok => tokens.emerald,
        IndicatorTone::Warn => tokens.amber,
        IndicatorTone::Error => tokens.crimson,
        IndicatorTone::Info => rgba(56, 189, 248, 1.0),
        IndicatorTone::Active => tokens.accent,
    }
}
