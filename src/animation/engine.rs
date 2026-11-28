use crate::animation::portal::PortalIndicator;
use crate::animation::spring::Spring;
use crate::core::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandState {
    Peek,
    Dormant,
    Compact,
    Expanded,
    Notification,
    Split,
    Hidden,
}

pub struct AnimationEngine {
    pub state: IslandState,
    pub width: Spring,
    pub height: Spring,
    pub radius: Spring,
    pub offset_y: Spring,
    pub opacity: Spring,
    pub droplet_width: Spring,
    pub droplet_height: Spring,
    pub droplet_gap: Spring,
    pub droplet_opacity: Spring,
    pub hover_scale: Spring,
    pub content_fade: Spring,
    /// Liquid top-edge meniscus tether strength during morph transitions (0..1)
    pub meniscus: Spring,
    /// Volume-preserving elastic squash/stretch factor (1.0 = neutral)
    pub squeeze: Spring,
    pub tab_portal: PortalIndicator,
    pub focus_mode_portal: PortalIndicator,
    pub sys_perf_portal: PortalIndicator,
    /// Media micro-interactions
    pub play_morph: Spring,
    pub media_fail_pulse: Spring,
    /// File Shelf micro-interactions
    pub shelf_magnet: Spring,
    pub shelf_absorb: Spring,
    pub shelf_stack: Spring,
    pub shelf_extract: Spring,
    /// Smart Live Activity & Notification springs
    pub notif_level_smooth: Spring,
    pub notif_icon_morph: Spring,
    pub notif_stack: Spring,
    pub notif_dismiss_t: Spring,
    pub notif_countdown_running: bool,
    pub notif_target_w: f32,
    pub notif_target_h: f32,
    /// Shared-element Productivity Hub grid -> tool morph
    pub tool_morph: Spring,
    /// Focus timer micro-interactions
    pub timer_play_morph: Spring,
    pub timer_progress: Spring,
    pub timer_complete_pulse: Spring,
    /// System monitor smooth interpolation & shared-element card expansion
    pub sys_card_expand: Spring,
    pub sys_cpu_smooth: Spring,
    pub sys_gpu_smooth: Spring,
    pub sys_ram_smooth: Spring,
    pub sys_disk_smooth: Spring,
    pub sys_net_down_smooth: Spring,
    pub sys_net_up_smooth: Spring,
    pub sys_bat_smooth: Spring,
    pub art_slide: Spring,
    pub title_reveal: Spring,
    pub press_scale: Spring,
    pub progress_smooth: Spring,
    pub volume_smooth: Spring,
    pub seek_hover: Spring,
    pub vol_hover: Spring,
    pub vol_open: Spring,
    pub seek_popup: Spring,
    pub vol_popup: Spring,
    pub expand_t: Spring,
    pub peek_t: Spring,
    pub hover_sheen_x: Spring,
    pub ambient_r: Spring,
    pub ambient_g: Spring,
    pub ambient_b: Spring,
    pub marquee_time: f32,
    pub needs_marquee_tick: bool,
    pub waveform_phase: f32,
    pub needs_waveform_tick: bool,
}

impl AnimationEngine {
    pub fn new(cfg: &Config) -> Self {
        let r = (cfg.dormant_height * 0.5) * cfg.corner_curvature.clamp(0.2, 1.0);
        Self {
            state: IslandState::Dormant,
            width: Spring::new(cfg.dormant_width, 280.0, 0.74),
            height: Spring::new(cfg.dormant_height, 300.0, 0.76),
            radius: Spring::new(r, 310.0, 0.80),
            offset_y: Spring::new(cfg.offset_y, 260.0, 0.78),
            opacity: Spring::new(1.0, 280.0, 0.92).with_epsilon(0.005),
            droplet_width: Spring::new(0.0, 240.0, 0.68),
            droplet_height: Spring::new(cfg.compact_height, 260.0, 0.72),
            droplet_gap: Spring::new(-12.0, 220.0, 0.66),
            droplet_opacity: Spring::new(0.0, 240.0, 0.88).with_epsilon(0.005),
            hover_scale: Spring::new(1.0, 420.0, 0.80).with_epsilon(0.001),
            content_fade: Spring::new(1.0, 360.0, 0.94).with_epsilon(0.005),
            meniscus: Spring::new(0.0, 220.0, 0.78).with_epsilon(0.01),
            squeeze: Spring::new(1.0, 320.0, 0.64).with_epsilon(0.002),
            tab_portal: PortalIndicator::new(0),
            focus_mode_portal: PortalIndicator::new(0),
            sys_perf_portal: PortalIndicator::new(1),
            play_morph: Spring::new(0.0, 340.0, 0.78).with_epsilon(0.005),
            media_fail_pulse: Spring::new(0.0, 260.0, 0.56).with_epsilon(0.008),
            shelf_magnet: Spring::new(0.0, 280.0, 0.72).with_epsilon(0.004),
            shelf_absorb: Spring::new(0.0, 240.0, 0.62).with_epsilon(0.005),
            shelf_stack: Spring::new(0.0, 260.0, 0.74).with_epsilon(0.004),
            shelf_extract: Spring::new(0.0, 320.0, 0.78).with_epsilon(0.004),
            notif_level_smooth: Spring::new(0.0, 340.0, 0.84).with_epsilon(0.002),
            notif_icon_morph: Spring::new(0.0, 320.0, 0.78).with_epsilon(0.004),
            notif_stack: Spring::new(0.0, 280.0, 0.76).with_epsilon(0.004),
            notif_dismiss_t: Spring::new(0.0, 320.0, 0.88).with_epsilon(0.005),
            notif_countdown_running: false,
            notif_target_w: cfg.compact_width.max(316.0),
            notif_target_h: 54.0,
            tool_morph: Spring::new(0.0, 290.0, 0.78).with_epsilon(0.004),
            timer_play_morph: Spring::new(0.0, 340.0, 0.78).with_epsilon(0.005),
            timer_progress: Spring::new(1.0, 260.0, 0.90).with_epsilon(0.001),
            timer_complete_pulse: Spring::new(0.0, 140.0, 0.68).with_epsilon(0.005),
            sys_card_expand: Spring::new(0.0, 310.0, 0.80).with_epsilon(0.004),
            sys_cpu_smooth: Spring::new(0.0, 160.0, 0.90).with_epsilon(0.08),
            sys_gpu_smooth: Spring::new(0.0, 160.0, 0.90).with_epsilon(0.08),
            sys_ram_smooth: Spring::new(0.0, 160.0, 0.90).with_epsilon(0.05),
            sys_disk_smooth: Spring::new(0.0, 160.0, 0.90).with_epsilon(0.08),
            sys_net_down_smooth: Spring::new(0.0, 170.0, 0.90).with_epsilon(0.4),
            sys_net_up_smooth: Spring::new(0.0, 170.0, 0.90).with_epsilon(0.4),
            sys_bat_smooth: Spring::new(0.0, 140.0, 0.92).with_epsilon(0.08),
            art_slide: Spring::new(0.0, 300.0, 0.80).with_epsilon(0.1),
            title_reveal: Spring::new(0.0, 310.0, 0.82).with_epsilon(0.08),
            press_scale: Spring::new(1.0, 460.0, 0.70).with_epsilon(0.003),
            progress_smooth: Spring::new(0.0, 280.0, 0.90).with_epsilon(0.001),
            volume_smooth: Spring::new(0.5, 340.0, 0.86).with_epsilon(0.002),
            seek_hover: Spring::new(0.0, 360.0, 0.85).with_epsilon(0.01),
            vol_hover: Spring::new(0.0, 360.0, 0.85).with_epsilon(0.01),
            vol_open: Spring::new(0.0, 290.0, 0.76).with_epsilon(0.005),
            seek_popup: Spring::new(0.0, 340.0, 0.86).with_epsilon(0.01),
            vol_popup: Spring::new(0.0, 340.0, 0.86).with_epsilon(0.01),
            expand_t: Spring::new(0.0, 290.0, 0.78).with_epsilon(0.004),
            peek_t: Spring::new(0.0, 290.0, 0.80).with_epsilon(0.004),
            hover_sheen_x: Spring::new(0.5, 220.0, 0.88).with_epsilon(0.005),
            ambient_r: Spring::new(cfg.accent_color[0] as f32, 120.0, 0.92).with_epsilon(0.4),
            ambient_g: Spring::new(cfg.accent_color[1] as f32, 120.0, 0.92).with_epsilon(0.4),
            ambient_b: Spring::new(cfg.accent_color[2] as f32, 120.0, 0.92).with_epsilon(0.4),
            marquee_time: 0.0,
            needs_marquee_tick: false,
            waveform_phase: 0.0,
            needs_waveform_tick: false,
        }
    }

    pub fn set_target_state(&mut self, state: IslandState, expanded_w: f32, expanded_h: f32, cfg: &Config, hovered: bool) {
        let prev_state = self.state;
        let state_changed = prev_state != state;
        self.state = state;

        let intensity = cfg.animation_intensity.clamp(0.2, 1.5);
        let damp_ratio = (0.86 - (intensity - 0.5) * 0.16).clamp(0.65, 0.94);
        let stiff_w = 270.0 * cfg.animation_speed.clamp(0.5, 2.0);
        self.width.stiffness = stiff_w;
        self.width.damping = 2.0 * damp_ratio * stiff_w.sqrt();
        self.height.stiffness = stiff_w * 1.06;
        self.height.damping = 2.0 * damp_ratio * self.height.stiffness.sqrt();

        let pw = cfg.auto_hide.peek_width.clamp(40.0, 180.0);
        let ph = cfg.auto_hide.peek_height.clamp(4.0, 14.0);
        let (tw, th, split_on) = match state {
            IslandState::Hidden => (cfg.dormant_width * 0.65, 6.0, false),
            IslandState::Peek => (
                if cfg.auto_hide.peek_visible { pw } else { pw * 0.55 },
                if cfg.auto_hide.peek_visible { ph } else { 2.0 },
                false,
            ),
            IslandState::Dormant => (cfg.dormant_width, cfg.dormant_height, false),
            IslandState::Compact => (cfg.compact_width, cfg.compact_height, false),
            IslandState::Split => (cfg.compact_width, cfg.compact_height, true),
            IslandState::Notification => (self.notif_target_w.max(310.0), self.notif_target_h.max(50.0), false),
            IslandState::Expanded => (expanded_w, expanded_h, false),
        };

        self.width.set_target(tw);
        self.height.set_target(th);

        let max_r = (th * 0.5).max(1.0);
        let tr = match state {
            IslandState::Expanded => (28.0 * cfg.corner_curvature).clamp(10.0, 34.0),
            IslandState::Notification => (max_r * cfg.corner_curvature).clamp(10.0_f32.min(max_r), max_r.min(27.0)),
            IslandState::Peek => ph.min(10.0),
            _ => (max_r * cfg.corner_curvature).clamp(2.0_f32.min(max_r), max_r),
        };
        self.radius.set_target(tr);
        self.offset_y.set_target(match state {
            IslandState::Hidden => -26.0,
            IslandState::Peek => 0.0,
            _ => cfg.offset_y,
        });
        let target_op = if state == IslandState::Hidden
            || (state == IslandState::Peek && !cfg.auto_hide.peek_visible)
        {
            0.0
        } else {
            1.0
        };
        self.opacity.set_target(target_op);
        self.expand_t
            .set_target(if state == IslandState::Expanded { 1.0 } else { 0.0 });
        self.peek_t
            .set_target(if state == IslandState::Peek { 1.0 } else { 0.0 });

        if split_on {
            self.droplet_width.set_target(52.0);
            self.droplet_height.set_target(cfg.compact_height);
            self.droplet_gap.set_target(12.0);
            self.droplet_opacity.set_target(1.0);
        } else {
            // Merge back into main island like a water droplet pulled by surface tension
            self.droplet_width.set_target(0.0);
            self.droplet_height.set_target(th.min(cfg.compact_height));
            self.droplet_gap.set_target(-10.0);
            self.droplet_opacity.set_target(0.0);
        }

        // Keep Expanded panel rock-steady for exact card/nav clicks; apply container hover lift only on compact/peek/notification capsules.
        self.hover_scale.set_target(if hovered
            && !matches!(state, IslandState::Hidden | IslandState::Peek | IslandState::Expanded)
        {
            match cfg.hover_behavior {
                crate::core::config::HoverBehavior::SubtleLift => 1.035,
                crate::core::config::HoverBehavior::ExpandPreview => 1.055,
                crate::core::config::HoverBehavior::None => 1.0,
            }
        } else {
            1.0
        });

        if state_changed {
            self.content_fade.value = 0.18;
            self.content_fade.set_target(1.0);

            if !cfg.reduced_motion && !cfg.ultra_low_resource {
                // Trigger organic water-drop meniscus + elastic squeeze on state change
                let expanding = tw > self.width.value || th > self.height.value;
                self.meniscus.value = if state == IslandState::Hidden { 0.0 } else { 0.92 * intensity.min(1.1) };
                self.meniscus.velocity = if expanding { 1.4 } else { -1.2 };
                self.meniscus.set_target(0.0);

                self.squeeze.velocity = if expanding { 0.45 * intensity } else { -0.55 * intensity };
                self.squeeze.set_target(1.0);

                // When collapsing from Expanded, give a subtle trailing liquid droplet recoil
                if prev_state == IslandState::Expanded && !split_on {
                    self.droplet_width.value = 26.0;
                    self.droplet_gap.value = 14.0;
                    self.droplet_opacity.value = 0.9;
                    self.droplet_width.velocity = -40.0;
                    self.droplet_gap.velocity = -90.0;
                }
            }
        }
    }

    pub fn step(&mut self, dt: f32, cfg: &Config) -> bool {
        let speed = cfg.animation_speed.clamp(0.5, 2.0);
        let rm = cfg.reduced_motion;

        let mut active = false;
        active |= self.width.step(dt, speed, rm);
        active |= self.height.step(dt, speed, rm);
        active |= self.radius.step(dt, speed, rm);
        active |= self.offset_y.step(dt, speed, rm);
        active |= self.opacity.step(dt, speed, rm);
        active |= self.droplet_width.step(dt, speed, rm);
        active |= self.droplet_height.step(dt, speed, rm);
        active |= self.droplet_gap.step(dt, speed, rm);
        active |= self.droplet_opacity.step(dt, speed, rm);
        active |= self.hover_scale.step(dt, speed, rm);
        active |= self.content_fade.step(dt, speed, rm);
        active |= self.meniscus.step(dt, speed, rm);
        active |= self.squeeze.step(dt, speed, rm);
        active |= self.play_morph.step(dt, speed, rm);
        active |= self.media_fail_pulse.step(dt, speed, rm);
        active |= self.shelf_magnet.step(dt, speed, rm);
        active |= self.shelf_absorb.step(dt, speed, rm);
        active |= self.shelf_stack.step(dt, speed, rm);
        active |= self.shelf_extract.step(dt, speed, rm);
        active |= self.notif_level_smooth.step(dt, speed, rm);
        active |= self.notif_icon_morph.step(dt, speed, rm);
        active |= self.notif_stack.step(dt, speed, rm);
        active |= self.notif_dismiss_t.step(dt, speed, rm);
        active |= self.tool_morph.step(dt, speed, rm);
        active |= self.timer_play_morph.step(dt, speed, rm);
        active |= self.timer_progress.step(dt, speed, rm);
        active |= self.timer_complete_pulse.step(dt, speed, rm);
        active |= self.sys_card_expand.step(dt, speed, rm);
        if !matches!(self.state, IslandState::Hidden | IslandState::Dormant | IslandState::Peek) {
            active |= self.sys_cpu_smooth.step(dt, speed, rm);
            active |= self.sys_gpu_smooth.step(dt, speed, rm);
            active |= self.sys_ram_smooth.step(dt, speed, rm);
            active |= self.sys_disk_smooth.step(dt, speed, rm);
            active |= self.sys_net_down_smooth.step(dt, speed, rm);
            active |= self.sys_net_up_smooth.step(dt, speed, rm);
            active |= self.sys_bat_smooth.step(dt, speed, rm);
        }
        active |= self.art_slide.step(dt, speed, rm);
        active |= self.title_reveal.step(dt, speed, rm);
        active |= self.press_scale.step(dt, speed, rm);
        active |= self.progress_smooth.step(dt, speed, rm);
        active |= self.volume_smooth.step(dt, speed, rm);
        active |= self.seek_hover.step(dt, speed, rm);
        active |= self.vol_hover.step(dt, speed, rm);
        active |= self.vol_open.step(dt, speed, rm);
        active |= self.seek_popup.step(dt, speed, rm);
        active |= self.vol_popup.step(dt, speed, rm);
        active |= self.expand_t.step(dt, speed, rm);
        active |= self.peek_t.step(dt, speed, rm);
        active |= self.hover_sheen_x.step(dt, speed, rm);
        active |= self.ambient_r.step(dt, speed, rm);
        active |= self.ambient_g.step(dt, speed, rm);
        active |= self.ambient_b.step(dt, speed, rm);

        if self.needs_waveform_tick
            && !cfg.ultra_low_resource
            && !cfg.reduced_motion
            && !matches!(
                self.state,
                IslandState::Hidden | IslandState::Dormant | IslandState::Peek
            )
        {
            self.waveform_phase = (self.waveform_phase + dt * 5.2) % (std::f32::consts::TAU);
            active = true;
        }
        if self.needs_marquee_tick && !cfg.ultra_low_resource && !cfg.reduced_motion && self.state == IslandState::Expanded {
            self.marquee_time += dt;
            active = true;
        }

        if self.notif_countdown_running && !cfg.ultra_low_resource && !cfg.reduced_motion {
            active = true;
        }
        active |= self.tab_portal.is_active();
        active |= self.focus_mode_portal.is_active();
        active |= self.sys_perf_portal.is_active();
        active
    }

    pub fn is_animating(&self) -> bool {
        let sys_moving = !matches!(self.state, IslandState::Hidden | IslandState::Dormant | IslandState::Peek)
            && (!self.sys_cpu_smooth.is_settled()
                || !self.sys_gpu_smooth.is_settled()
                || !self.sys_ram_smooth.is_settled()
                || !self.sys_disk_smooth.is_settled()
                || !self.sys_net_down_smooth.is_settled()
                || !self.sys_net_up_smooth.is_settled()
                || !self.sys_bat_smooth.is_settled());
        !self.width.is_settled()
            || !self.height.is_settled()
            || !self.radius.is_settled()
            || !self.offset_y.is_settled()
            || !self.opacity.is_settled()
            || !self.droplet_width.is_settled()
            || !self.droplet_height.is_settled()
            || !self.droplet_gap.is_settled()
            || !self.droplet_opacity.is_settled()
            || !self.hover_scale.is_settled()
            || !self.content_fade.is_settled()
            || !self.meniscus.is_settled()
            || !self.squeeze.is_settled()
            || !self.play_morph.is_settled()
            || !self.media_fail_pulse.is_settled()
            || !self.shelf_magnet.is_settled()
            || !self.shelf_absorb.is_settled()
            || !self.shelf_stack.is_settled()
            || !self.shelf_extract.is_settled()
            || !self.notif_level_smooth.is_settled()
            || !self.notif_icon_morph.is_settled()
            || !self.notif_stack.is_settled()
            || !self.notif_dismiss_t.is_settled()
            || self.notif_countdown_running
            || !self.tool_morph.is_settled()
            || !self.timer_play_morph.is_settled()
            || !self.timer_progress.is_settled()
            || !self.timer_complete_pulse.is_settled()
            || !self.sys_card_expand.is_settled()
            || sys_moving
            || !self.art_slide.is_settled()
            || !self.title_reveal.is_settled()
            || !self.press_scale.is_settled()
            || !self.progress_smooth.is_settled()
            || !self.volume_smooth.is_settled()
            || !self.seek_hover.is_settled()
            || !self.vol_hover.is_settled()
            || !self.vol_open.is_settled()
            || !self.seek_popup.is_settled()
            || !self.vol_popup.is_settled()
            || !self.expand_t.is_settled()
            || !self.peek_t.is_settled()
            || !self.hover_sheen_x.is_settled()
            || !self.ambient_r.is_settled()
            || !self.ambient_g.is_settled()
            || !self.ambient_b.is_settled()
            || (self.needs_marquee_tick && self.state == IslandState::Expanded)
            || self.tab_portal.is_active()
            || self.focus_mode_portal.is_active()
            || self.sys_perf_portal.is_active()
    }
}

/// Content-based layout metrics for Expanded Media mode (shared between sizing and painting).
#[derive(Debug, Clone, Copy)]
pub struct MediaExpandedMetrics {
    pub top_pad: f32,
    pub tab_to_body: f32,
    pub art_offset_y: f32,
    pub art_sz: f32,
    pub art_to_prog: f32,
    pub prog_row_h: f32,
    pub prog_to_ctrl: f32,
    pub play_sz: f32,
    pub prev_sz: f32,
    pub ctrl_gap: f32,
    pub pill_h: f32,
    pub bottom_pad: f32,
}

impl Default for MediaExpandedMetrics {
    fn default() -> Self {
        Self {
            top_pad: 10.0,
            tab_to_body: 29.0,
            art_offset_y: 1.0,
            art_sz: 46.0,
            art_to_prog: 10.0,
            prog_row_h: 14.0,
            prog_to_ctrl: 15.0,
            play_sz: 36.0,
            prev_sz: 28.0,
            ctrl_gap: 14.0,
            pill_h: 26.0,
            bottom_pad: 18.0,
        }
    }
}

impl MediaExpandedMetrics {
    pub const fn total_height(&self) -> f32 {
        self.top_pad
            + self.tab_to_body
            + self.art_offset_y
            + self.art_sz
            + self.art_to_prog
            + self.prog_row_h
            + self.prog_to_ctrl
            + self.play_sz
            + self.bottom_pad
    }
}

/// Computes automatic content-fitted size `(width, height)` for Expanded mode per active tab.
pub fn expanded_content_size(
    activity: &crate::activity::manager::ActivityManager,
    cfg: &Config,
) -> (f32, f32) {
    use crate::activity::types::ActivityKind;
    use crate::core::config::NavDisplayMode;
    let nav_min_w = if cfg.hub.nav_display_mode == NavDisplayMode::IconsAndText {
        608.0
    } else {
        424.0
    };
    let (w, h) = match activity.active_tab {
        ActivityKind::Media => (cfg.expanded_width.max(412.0), MediaExpandedMetrics::default().total_height()),
        ActivityKind::Timer => (cfg.expanded_width.max(412.0), 174.0),
        ActivityKind::SysMon => {
            if cfg.modules.sysmon {
                let w = cfg.expanded_width.max(452.0);
                let detail_open = activity.sysmon.expanded_card.is_some()
                    || activity.sysmon.anim_card.is_some();
                let n = cfg.sysmon.enabled_cards().len();
                let h = if detail_open || n > 3 {
                    274.0
                } else if n > 0 {
                    202.0
                } else {
                    184.0
                };
                (w, h)
            } else {
                (cfg.expanded_width.max(412.0), 166.0)
            }
        }
        ActivityKind::FileTray => {
            use crate::core::config::ShelfViewMode;
            let base_w = cfg.expanded_width.max(428.0);
            let mag_w = if activity.file_tray.drag_hovering { 12.0 } else { 0.0 };
            let mag_h = if activity.file_tray.drag_hovering { 8.0 } else { 0.0 };
            let w = (base_w + mag_w).min(520.0);
            let h = if activity.file_tray.is_empty() {
                170.0 + mag_h
            } else {
                let off = activity.file_tray.clamped_offset();
                let vis = activity.file_tray.items.len().saturating_sub(off);
                let has_actions = activity
                    .file_tray
                    .selected_id
                    .map(|sid| activity.file_tray.items.iter().any(|it| it.id == sid))
                    .unwrap_or(false);
                let action_h = if has_actions { 32.0 } else { 0.0 };
                let body_h = match activity.file_tray.view_mode {
                    ShelfViewMode::Grid => {
                        let rows = ((vis.min(6) + 2) / 3).clamp(1, 2) as f32;
                        78.0 + rows * 56.0 + (rows - 1.0) * 8.0
                    }
                    ShelfViewMode::List => {
                        let rows = vis.clamp(1, 4) as f32;
                        78.0 + rows * 33.0 + (rows - 1.0) * 5.0
                    }
                };
                (body_h + action_h + 14.0 + mag_h).min(290.0)
            };
            (w, h)
        }
        ActivityKind::Productivity => {
            use crate::core::config::HubLayoutMode;
            if let Some(tool) = activity.hub.active_tool {
                match tool {
                    crate::core::config::ToolId::Calculator
                    | crate::core::config::ToolId::ColorPicker => (cfg.expanded_width.max(468.0), 296.0),
                    _ => (cfg.expanded_width.max(496.0), 304.0),
                }
            } else if cfg.hub.layout_mode == HubLayoutMode::List {
                (cfg.expanded_width.max(468.0), 292.0)
            } else {
                (cfg.expanded_width.max(496.0), 278.0)
            }
        }
        ActivityKind::Notifications => (cfg.expanded_width.max(472.0), 276.0),
        ActivityKind::Agents => (cfg.expanded_width.max(496.0), 296.0),
        _ => (cfg.expanded_width.max(424.0), 140.0),
    };
    (w.max(nav_min_w), h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_expanded_metrics_maintain_balanced_spacing_and_alignment() {
        let m = MediaExpandedMetrics::default();
        assert!((14.0..=16.0).contains(&m.prog_to_ctrl));
        assert!((16.0..=20.0).contains(&m.bottom_pad));
        let prog_bot = m.top_pad + m.tab_to_body + m.art_offset_y + m.art_sz + m.art_to_prog + m.prog_row_h;
        let ctrl_cy = prog_bot + m.prog_to_ctrl + m.play_sz * 0.5;
        let play_top = ctrl_cy - m.play_sz * 0.5;
        let play_bot = ctrl_cy + m.play_sz * 0.5;
        assert!((play_top - prog_bot - 15.0).abs() < 0.01);
        assert!((m.total_height() - play_bot - m.bottom_pad).abs() < 0.01);
    }
}
