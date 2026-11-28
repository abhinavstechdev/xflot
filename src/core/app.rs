use crate::activity::manager::ActivityManager;
use crate::activity::types::{
    ActivityKind, BatteryStatus, HitAction, HitRegion, ShelfSourceKind, SysCardKind, TimerState,
};
use crate::animation::engine::{AnimationEngine, IslandState};
use crate::bridge::dispatcher::BridgeHostContext;
use crate::bridge::events::BridgeEventKind;
use crate::bridge::ipc::NamedPipeServer;
use crate::bridge::widgets::{eval_visibility, ApprovedWidgetAction, WidgetNode};
use crate::bridge::AiBridgeState;
#[cfg_attr(test, allow(unused_imports))]
use crate::core::config::{
    ClickBehavior, Config, GeometryStyle, GlassQualityMode, HoverRevealTarget, Preset,
    ProductivityToolPersistence, ScreenshotVisibilityMode, ShelfViewMode, TaskbarOperatingMode,
    TaskbarVisibilityMode, ToolId, UpdateCheckFrequency,
};
use crate::core::events::{
    AppEvent, EventBus, MediaSourceKind, NotificationAccessState, SmartActivityEvent, SysNotifyKind,
};
use crate::core::profiler::Profiler;
#[cfg_attr(test, allow(unused_imports))]
use crate::core::version::BuildMetadata;
#[cfg_attr(test, allow(unused_imports))]
use crate::installer::updater::{
    check_for_updates, download_and_verify_update, launch_verified_update_installer,
    load_update_state, take_pending_update_completion, DownloadedUpdate, RemoteUpdateUiSnapshot,
    UpdateCheckSummary,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use crate::integration::gaming::{
    classify_foreground_env, is_foreground_capture_overlay, ForegroundEnv,
};
use crate::integration::taskbar_shell::{TaskbarShellManager, HOTKEY_RESTORE_TASKBAR_ID};
use crate::modules::file_shelf::{start_native_drag_out, FileShelfEngine};
use crate::modules::media::MediaController;
use crate::modules::notifications::{
    is_windows_dnd_active, launch_notification_target, WindowsNotificationsEngine,
};
use crate::modules::productivity::{FocusCompletion, FocusEngine};
use crate::modules::quick_controls::{
    get_volume_state, launch_media_source, launch_path, set_volume, step_volume, toggle_mute,
};
use crate::modules::sys_events::SystemEventsMonitor;
use crate::modules::sysmon::SysMonSampler;
use crate::modules::taskbar::{
    activate_or_toggle_window, close_window_gracefully, is_any_window_overlapping_rect,
    launch_app_target, trigger_show_desktop, trigger_start_menu, TaskbarFlyoutKind,
    TaskbarState,
};
use crate::render::device::RenderDevice;
use crate::render::geometry::CapsuleRect;
use crate::render::liquid_glass::{
    resolve_quality_tier, set_external_capture_paused, set_window_capture_visibility,
    DiagDisableFlags, GlassDiagnostics, LiquidGlassEngine, QualitySignals, ResolvedQualityTier,
};
use crate::render::painter::Painter;
use crate::render::taskbar_paint::{TaskbarHitAction, TaskbarHitRegion, TaskbarPainter};
use crate::ui::settings_window::SettingsWindow;
use crate::window::island_window::{IslandWindow, WindowHandler, WindowMsg, CANVAS_W_DIP};
use crate::window::monitor::{target_monitor, MonitorInfo};
use crate::window::taskbar_window::{TaskbarMsg, TaskbarWindow, TASKBAR_CANVAS_H_DIP};
use crate::window::tray::{
    TrayIcon, CMD_EXIT, CMD_PRESET_BASE, CMD_SETTINGS, CMD_SHOW_HIDE, CMD_ULTRA_LOW,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetCursorPos, GetMessageW, GetWindowRect, KillTimer, PeekMessageW,
    PostQuitMessage, SetTimer, TranslateMessage, MSG, PM_REMOVE, WM_LBUTTONUP, WM_QUIT,
    WM_RBUTTONUP,
};

const TIMER_FAST_ID: usize = 1; // 500ms: locks, fullscreen
const TIMER_1S_ID: usize = 2; // 1000ms: productivity timer & sysmon (when active)
const TIMER_HOVER_ID: usize = 3; // 90ms: active ONLY while hovered, revealed, or expanded
const TIMER_REVEAL_ID: usize = 4; // one-shot hover activation delay in Peek mode
const TIMER_NOTIF_EXPIRE_ID: usize = 5; // exact one-shot deadline timer for notification auto-dismiss

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandVisibilityState {
    Hidden,
    Compact,
    Expanding,
    Expanded,
    Collapsing,
}

impl IslandVisibilityState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::Compact => "Compact",
            Self::Expanding => "Expanding",
            Self::Expanded => "Expanded",
            Self::Collapsing => "Collapsing",
        }
    }
}

pub struct App {
    cfg: Config,
    bus: EventBus,
    monitor: MonitorInfo,
    glass_engine: Option<LiquidGlassEngine>,
    painter: Painter,
    device: RenderDevice,
    window: IslandWindow,
    anim: AnimationEngine,
    activity: ActivityManager,
    tray: TrayIcon,
    media: Option<MediaController>,
    shelf: FileShelfEngine,
    focus: FocusEngine,
    sys_events: Option<SystemEventsMonitor>,
    notif_engine: Option<WindowsNotificationsEngine>,
    sysmon: SysMonSampler,
    profiler: Profiler,
    settings_wnd: Option<SettingsWindow>,
    hovered: bool,
    mouse_left_at: Option<Instant>,
    hover_timer_active: bool,
    reveal_timer_active: bool,
    notif_expire_timer_active: bool,
    last_main_rect: CapsuleRect,
    last_drop_rect: Option<CapsuleRect>,
    hit_regions: Vec<HitRegion>,
    pressed_hit: Option<HitRegion>,
    dragging_slider: Option<HitAction>,
    shelf_drag_candidate: Option<(u64, f32, f32)>,
    hub_drag_candidate: Option<(ToolId, f32, f32)>,
    last_track_dir: f32,
    vol_popup_until: Option<Instant>,
    last_frame_time: Instant,
    dirty_render: bool,
    was_expanded: bool,
    hub_anim_cancellations: u64,
    ignore_next_cr: bool,
    capture_overlay_active: bool,
    capture_suppress_until: Option<Instant>,
    capture_watchdog_tripped: bool,
    diag_flags: DiagDisableFlags,
    tb_painter: Option<TaskbarPainter>,
    tb_glass_engine: Option<LiquidGlassEngine>,
    tb_device: Option<RenderDevice>,
    tb_window: Option<TaskbarWindow>,
    tb_state: TaskbarState,
    tb_shell: TaskbarShellManager,
    tb_hits: Vec<TaskbarHitRegion>,
    tb_reveal_t: f32,
    tb_target_reveal: f32,
    tb_hover_pos: Option<(f32, f32)>,
    tb_hovered: bool,
    tb_drag_hover: bool,
    tb_drag_item: Option<(usize, f32)>,
    tb_hover_preview_item: Option<(usize, Instant)>,
    tb_brightness_pct: u8,
    tb_dirty: bool,
    tb_last_dock_rect: CapsuleRect,
    ai_bridge: AiBridgeState,
    #[allow(dead_code)]
    pipe_srv: Option<NamedPipeServer>,
    update_checking: bool,
    update_downloading: bool,
    update_download_bytes: u64,
    update_download_total: Option<u64>,
    update_cancel_flag: Arc<AtomicBool>,
    update_last_check: Option<UpdateCheckSummary>,
    update_downloaded: Option<DownloadedUpdate>,
    update_error: Option<String>,
    #[cfg_attr(test, allow(dead_code))]
    update_startup_done: bool,
    #[cfg_attr(test, allow(dead_code))]
    app_launched_at: Instant,
}

impl App {
    pub fn new(profiler: Profiler) -> windows::core::Result<Box<Self>> {
        Self::new_with_diag(profiler, DiagDisableFlags::default())
    }

    pub fn new_with_diag(
        profiler: Profiler,
        diag: DiagDisableFlags,
    ) -> windows::core::Result<Box<Self>> {
        let mut cfg = Config::load();
        if diag.custom_taskbar {
            cfg.taskbar.mode = TaskbarOperatingMode::Disabled;
        }
        if diag.always_on_top {
            cfg.always_on_top = false;
        }
        if diag.edge_peek {
            cfg.auto_hide.enabled = false;
        }
        if diag.global_hotkeys {
            cfg.hub.search_hotkey_enabled = false;
        }
        if diag.liquid_glass_backdrop {
            cfg.glass_quality = GlassQualityMode::Eco;
        }
        let bus = EventBus::new();
        let monitor = target_monitor(cfg.monitor_index);
        let mut window = IslandWindow::create(&monitor, &cfg)?;
        let _ = set_window_capture_visibility(
            window.hwnd,
            !diag.capture_exclusion_flags
                && cfg.screenshot_visibility == ScreenshotVisibilityMode::HideIsland,
        );
        window.sync_global_hotkey(!diag.global_hotkeys && cfg.hub.search_hotkey_enabled);
        bus.attach_hwnd(window.hwnd);

        let origin_hint = Some((monitor.rect.left + 16, monitor.rect.top + 16));
        let device = RenderDevice::new_for_origin(
            window.hwnd,
            window.width_px,
            window.height_px,
            window.dpi,
            origin_hint,
        )?;
        let painter = Painter::new(&device, &cfg)?;
        let mut glass_engine = if diag.liquid_glass_backdrop {
            None
        } else {
            LiquidGlassEngine::new(&device.d3d_device, monitor.index).ok()
        };
        if let Some(ref mut g) = glass_engine {
            if diag.dxgi_duplication {
                g.sampler.synthetic_fallback = true;
            }
        }
        let mut anim = AnimationEngine::new(&cfg);
        let mut activity = ActivityManager::new();
        let mut focus = FocusEngine::load(&cfg);
        focus.sync_to_view(&mut activity.timer, &cfg);
        anim.timer_progress.snap(focus.progress_fraction());
        anim.timer_play_morph.snap(if activity.timer.is_running() { 1.0 } else { 0.0 });
        anim.volume_smooth.snap(if activity.volume_muted { 0.0 } else { activity.volume_level });
        let tray = TrayIcon::new(window.hwnd);

        let mut shelf = FileShelfEngine::new(bus.clone());
        if cfg.modules.file_tray {
            shelf.load_persisted(&cfg.file_shelf, &mut activity.file_tray);
        }
        anim.shelf_stack.snap(if activity.file_tray.is_empty() { 0.0 } else { 1.0 });

        let media = if cfg.modules.media {
            Some(MediaController::start(bus.clone(), cfg.media.clone()))
        } else {
            None
        };
        let sys_events = if cfg.modules.sys_events {
            Some(SystemEventsMonitor::new(bus.clone(), &cfg.smart))
        } else {
            None
        };
        let notif_engine = if cfg.smart.notifications.enabled && cfg.smart.toggles.app_notifications {
            Some(WindowsNotificationsEngine::start(
                bus.clone(),
                cfg.smart.notifications.clone(),
            ))
        } else {
            None
        };
        if let Some(ref ne) = notif_engine {
            activity.notif_access = ne.access_state();
        }

        let tb_state = TaskbarState::new(&cfg.taskbar);
        let ai_bridge = AiBridgeState::new(cfg.ai_bridge.max_audit_entries, cfg.ai_bridge.max_events);

        let persisted_upd = load_update_state();
        let mut app = Box::new(Self {
            cfg,
            bus,
            monitor,
            window,
            device,
            painter,
            glass_engine,
            anim,
            activity,
            tray,
            media,
            shelf,
            focus,
            sys_events,
            notif_engine,
            sysmon: SysMonSampler::new(),
            profiler,
            settings_wnd: None,
            hovered: false,
            mouse_left_at: None,
            hover_timer_active: false,
            reveal_timer_active: false,
            notif_expire_timer_active: false,
            last_main_rect: CapsuleRect {
                x: 204.0,
                y: 10.0,
                w: 112.0,
                h: 28.0,
                radius: 14.0,
            },
            last_drop_rect: None,
            hit_regions: Vec::with_capacity(16),
            pressed_hit: None,
            dragging_slider: None,
            shelf_drag_candidate: None,
            hub_drag_candidate: None,
            last_track_dir: 1.0,
            vol_popup_until: None,
            last_frame_time: Instant::now(),
            dirty_render: true,
            was_expanded: false,
            hub_anim_cancellations: 0,
            ignore_next_cr: false,
            capture_overlay_active: false,
            capture_suppress_until: None,
            capture_watchdog_tripped: false,
            diag_flags: diag,
            tb_window: None,
            tb_device: None,
            tb_glass_engine: None,
            tb_painter: None,
            tb_state,
            tb_shell: TaskbarShellManager::new(),
            tb_hits: Vec::with_capacity(24),
            tb_reveal_t: 1.0,
            tb_target_reveal: 1.0,
            tb_hover_pos: None,
            tb_hovered: false,
            tb_drag_hover: false,
            tb_drag_item: None,
            tb_hover_preview_item: None,
            tb_brightness_pct: 75,
            tb_dirty: false,
            tb_last_dock_rect: CapsuleRect {
                x: 200.0,
                y: 120.0,
                w: 480.0,
                h: 52.0,
                radius: 22.0,
            },
            ai_bridge,
            pipe_srv: None,
            update_checking: false,
            update_downloading: false,
            update_download_bytes: 0,
            update_download_total: None,
            update_cancel_flag: Arc::new(AtomicBool::new(false)),
            update_last_check: persisted_upd.last_check,
            update_downloaded: persisted_upd.downloaded,
            update_error: persisted_upd.last_error,
            update_startup_done: false,
            app_launched_at: Instant::now(),
        });

        #[cfg(not(test))]
        {
            app.sync_bridge_pipe_lifecycle();
            if let Some(done) = take_pending_update_completion(&BuildMetadata::current()) {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::AppToast,
                    "xflot-update-done",
                    "xflot Updated",
                    format!(
                        "Now running v{} (Build {}) · previous v{} (Build {})",
                        done.to_version, done.to_build, done.from_version, done.from_build
                    ),
                );
                ev.app_name = Some("xflot Updater".into());
                ev.accent_rgb = Some([52, 211, 153]);
                ev.duration_ms_override = Some(6000);
                app.push_smart_event(ev);
            }
        }
        app.sync_bridge_ui_view();

        let raw_ptr: *mut Self = &mut *app;
        app.window.set_handler(raw_ptr as *mut dyn WindowHandler);

        unsafe {
            let _ = SetTimer(app.window.hwnd, TIMER_FAST_ID, 500, None);
            let _ = SetTimer(app.window.hwnd, TIMER_1S_ID, 1000, None);
        }

        app.sync_taskbar_lifecycle();
        app.sync_screenshot_visibility_affinity();
        app.update_foreground_visibility();
        app.render_once();
        app.render_taskbar();
        app.profiler.mark_startup_complete();
        unsafe {
            let _ = windows::Win32::System::ProcessStatus::K32EmptyWorkingSet(
                windows::Win32::System::Threading::GetCurrentProcess(),
            );
        }
        Ok(app)
    }

    pub fn run(&mut self) {
        unsafe {
            let mut msg = MSG::default();
            loop {
                let tb_active = self.tb_dirty || (self.tb_reveal_t - self.tb_target_reveal).abs() > 0.01;
                if self.dirty_render || self.anim.is_animating() || self.anim.needs_waveform_tick || tb_active {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        if msg.message == WM_QUIT {
                            self.tb_shell.restore();
                            return;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    self.drain_taskbar_messages();
                    self.step_and_render();
                    let _ = DwmFlush();
                } else {
                    self.profiler.record_idle_skip();
                    let res = GetMessageW(&mut msg, None, 0, 0);
                    if res.0 <= 0 {
                        self.tb_shell.restore();
                        return;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    self.drain_taskbar_messages();
                    self.last_frame_time = Instant::now();
                }
            }
        }
    }

    fn step_and_render(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame_time).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame_time = now;

        if self.activity.notification.as_ref().map(|n| !n.paused_by_hover && !n.is_ongoing).unwrap_or(false) {
            if self.activity.expire_notifications(now) {
                self.start_notification_contraction();
                self.sync_layout_targets();
            }
        }

        let mut still_anim = self.anim.step(dt, &self.cfg);
        if self
            .activity
            .hub
            .tick_nav_state_machine(self.anim.tool_morph.value, self.anim.tool_morph.is_settled())
        {
            still_anim = true;
        }
        if self.activity.dismissing_notification.is_some() && self.anim.notif_dismiss_t.value <= 0.02 {
            self.activity.finalize_notification_contraction();
            self.anim.notif_dismiss_t.snap(0.0);
            self.sync_layout_targets();
            still_anim = true;
        }
        if self.dirty_render {
            still_anim = true;
            self.dirty_render = false;
        }
        if still_anim || self.anim.needs_waveform_tick {
            self.render_once();
        }

        // Hover preview delayed activation when hovering a running taskbar item
        if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.cfg.taskbar.hover_previews {
            if let Some((idx, since)) = self.tb_hover_preview_item {
                if now.duration_since(since).as_millis() >= 260 {
                    if self.tb_state.flyout == TaskbarFlyoutKind::None {
                        if self.tb_state.items.get(idx).map(|i| i.is_running()).unwrap_or(false) {
                            self.tb_state.flyout = TaskbarFlyoutKind::Preview(idx);
                            self.tb_dirty = true;
                        }
                    }
                    self.tb_hover_preview_item = None;
                }
            }
        }

        // Animate Taskbar visibility slide and render only when needed
        if self.tb_window.is_some() {
            let speed = 10.5 * self.cfg.taskbar_glass.animation_speed.clamp(0.5, 2.0);
            let diff = self.tb_target_reveal - self.tb_reveal_t;
            if diff.abs() > 0.005 {
                self.tb_reveal_t += diff * (dt * speed).min(1.0);
                self.tb_dirty = true;
            } else if (self.tb_reveal_t - self.tb_target_reveal).abs() > 0.0 {
                self.tb_reveal_t = self.tb_target_reveal;
                self.tb_dirty = true;
            }
            if self.tb_dirty {
                self.tb_dirty = false;
                self.render_taskbar();
            }
        }
    }

    fn start_notification_contraction(&mut self) {
        if self.activity.dismissing_notification.is_none() {
            return;
        }
        if self.cfg.reduced_motion || self.cfg.ultra_low_resource {
            self.activity.finalize_notification_contraction();
            self.anim.notif_dismiss_t.snap(0.0);
        } else {
            self.anim.notif_dismiss_t.snap(1.0);
            self.anim.notif_dismiss_t.set_target(0.0);
        }
    }

    fn sync_notif_expire_timer(&mut self) {
        let rem_ms = self
            .activity
            .notification
            .as_ref()
            .filter(|n| !n.paused_by_hover && !n.is_ongoing)
            .map(|n| n.remaining_ms(Instant::now()));
        if let Some(ms) = rem_ms {
            let wait = (ms.clamp(20, 60_000)) as u32;
            unsafe {
                let _ = SetTimer(self.window.hwnd, TIMER_NOTIF_EXPIRE_ID, wait, None);
            }
            self.notif_expire_timer_active = true;
        } else if self.notif_expire_timer_active {
            unsafe {
                let _ = KillTimer(self.window.hwnd, TIMER_NOTIF_EXPIRE_ID);
            }
            self.notif_expire_timer_active = false;
        }
    }

    fn current_glass_quality_tier(&self, is_visible: bool) -> ResolvedQualityTier {
        let on_battery = matches!(self.activity.sysmon.battery_status, BatteryStatus::Discharging);
        resolve_quality_tier(
            self.cfg.glass_quality,
            QualitySignals {
                on_battery,
                battery_pct: self.activity.sysmon.battery_pct,
                cpu_pct: self.activity.sysmon.cpu_pct,
                gpu_pct: self.activity.sysmon.gpu_pct.unwrap_or(0.0),
                fullscreen_game: self.activity.in_fullscreen_game,
                is_visible,
            },
        )
    }

    fn recover_graphics_device(&mut self) {
        if let Some(ref mut g) = self.glass_engine {
            g.release_backdrop_caches();
        }
        let origin_hint = Some((self.monitor.rect.left + 16, self.monitor.rect.top + 16));
        if let Ok(new_dev) = RenderDevice::new_for_origin(
            self.window.hwnd,
            self.window.width_px,
            self.window.height_px,
            self.window.dpi,
            origin_hint,
        ) {
            self.glass_engine = LiquidGlassEngine::new(&new_dev.d3d_device, self.monitor.index).ok();
            if let Ok(new_painter) = Painter::new(&new_dev, &self.cfg) {
                self.painter = new_painter;
            }
            self.device = new_dev;
            self.dirty_render = true;
        }
    }

    fn render_once(&mut self) {
        let t0 = Instant::now();
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.window.hwnd, &mut wr);
        }
        let tier = self.current_glass_quality_tier(self.anim.opacity.value > 0.05);
        let glass_arg = self.glass_engine.as_mut().map(|g| (g, (wr.left, wr.top), tier));
        if let Ok((main, drop_opt)) = self.painter.paint(
            &mut self.device,
            &self.cfg,
            &mut self.anim,
            &self.activity,
            CANVAS_W_DIP,
            &mut self.hit_regions,
            glass_arg,
        ) {
            if self.device.present(true).is_err() {
                self.recover_graphics_device();
            }
            self.last_main_rect = main;
            self.last_drop_rect = drop_opt;
            let peek_mode = self.cfg.auto_hide.enabled
                && (matches!(self.anim.state, IslandState::Peek) || self.anim.peek_t.value > 0.55);
            self.window.update_hit_region(&main, drop_opt.as_ref(), peek_mode);
            let edit_rects: Vec<(f32, f32, f32, f32)> = self
                .hit_regions
                .iter()
                .filter(|r| matches!(r.action, HitAction::HubToolAction(_, 96..=99, _)))
                .map(|r| (r.x, r.y, r.w, r.h))
                .collect();
            let ime_anchor = edit_rects
                .first()
                .map(|&(x, y, _, h)| (x + 10.0, y + h + 2.0));
            self.window.sync_editable_regions_dip(&edit_rects, ime_anchor);
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let budget_ms = 1000.0 / (self.monitor.refresh_hz.max(60) as f64);
        self.profiler.record_frame(elapsed_ms, budget_ms);
    }

    fn sync_layout_targets(&mut self) {
        let (target_state, _, _) = self.activity.resolve_layout(&self.cfg);
        let media_expanded =
            target_state == IslandState::Expanded && self.activity.active_tab == ActivityKind::Media;
        let media_visible =
            matches!(target_state, IslandState::Compact | IslandState::Split) || media_expanded;
        let animate_media = self.activity.media.active
            && self.activity.media.is_playing
            && !self.cfg.ultra_low_resource
            && !self.cfg.reduced_motion;

        self.anim.needs_waveform_tick = media_visible && animate_media;
        if !media_expanded || !animate_media {
            self.anim.needs_marquee_tick = false;
        }

        let (expanded_w, expanded_h) = crate::animation::engine::expanded_content_size(&self.activity, &self.cfg);
        if let Some(ref n) = self.activity.notification {
            let (nw, nh) = match n.kind {
                SysNotifyKind::AppToast => (self.cfg.compact_width.max(348.0), 68.0),
                SysNotifyKind::DownloadProgress | SysNotifyKind::FileTransfer => {
                    (self.cfg.compact_width.max(332.0), 56.0)
                }
                _ => (self.cfg.compact_width.max(316.0), 54.0),
            };
            self.anim.notif_target_w = nw;
            self.anim.notif_target_h = nh;
            if let Some(lvl) = n.level {
                self.anim.notif_level_smooth.set_target(lvl.clamp(0.0, 1.0));
            }
        }
        let notif_active_unpaused = target_state == IslandState::Notification
            && self
                .activity
                .notification
                .as_ref()
                .map(|n| !n.paused_by_hover && !n.is_ongoing)
                .unwrap_or(false);
        self.anim.notif_countdown_running =
            notif_active_unpaused && !self.cfg.reduced_motion && !self.cfg.ultra_low_resource;

        if target_state == IslandState::Hidden {
            self.anim.timer_complete_pulse.snap(0.0);
        }
        if matches!(target_state, IslandState::Hidden | IslandState::Dormant | IslandState::Peek) {
            if let Some(ref mut g) = self.glass_engine {
                g.sampler.release_duplication();
            }
        }
        if !self.activity.expanded {
            let collapsing_edge = self.was_expanded;
            self.window.release_capture();
            self.window.set_typing_focus(false);
            self.activity.hub.focused_index = None;
            self.activity.nav_focus_idx = None;
            self.pressed_hit = None;
            self.activity.pressed_action = None;
            self.dragging_slider = None;
            self.shelf_drag_candidate = None;
            self.hub_drag_candidate = None;

            if collapsing_edge {
                if matches!(
                    self.activity.hub.nav_state,
                    crate::modules::hub::HubNavState::OpeningTool(_)
                        | crate::modules::hub::HubNavState::ClosingTool
                        | crate::modules::hub::HubNavState::RestoringHub
                ) {
                    self.hub_anim_cancellations = self.hub_anim_cancellations.saturating_add(1);
                }
                let reset_to_hub = self
                    .activity
                    .hub
                    .handle_island_collapse(self.cfg.hub.tool_persistence);
                if reset_to_hub {
                    self.anim.tool_morph.snap(0.0);
                    self.anim.tool_morph.set_target(0.0);
                } else {
                    self.anim.tool_morph.snap(1.0);
                    self.anim.tool_morph.set_target(1.0);
                }
                if std::env::var_os("XFLOT_DIAG_HUB").is_some() {
                    eprintln!("[HUB-DIAG collapse] {}", self.hub_runtime_diagnostics());
                }
            } else {
                self.activity.hub.deactivate_transient_interactions();
                self.activity.hub.release_inactive_resources();
                if self.activity.hub.active_tool.is_some() {
                    self.anim.tool_morph.snap(1.0);
                    self.anim.tool_morph.set_target(1.0);
                } else {
                    self.anim.tool_morph.snap(0.0);
                    self.anim.tool_morph.set_target(0.0);
                }
            }
        } else if !self.was_expanded {
            // Re-expanding from collapsed/compact state: enforce lockstep between active_tool
            // and tool_morph so neither a 0%-morphed Hub grid nor a ghost tool can appear.
            match self.activity.hub.active_tool {
                Some(tool) => {
                    if self.cfg.hub.tool_persistence == ProductivityToolPersistence::ReturnToHub {
                        self.activity.hub.close_tool_immediate();
                        self.anim.tool_morph.snap(0.0);
                        self.anim.tool_morph.set_target(0.0);
                    } else if matches!(
                        self.activity.hub.nav_state,
                        crate::modules::hub::HubNavState::OpeningTool(_)
                    ) {
                        self.anim.tool_morph.set_target(1.0);
                    } else {
                        self.activity.hub.nav_state =
                            crate::modules::hub::HubNavState::ToolActive(tool);
                        self.anim.tool_morph.snap(1.0);
                        self.anim.tool_morph.set_target(1.0);
                    }
                    if self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.wants_keyboard_typing()
                    {
                        self.window.set_typing_focus(true);
                    }
                }
                None => {
                    self.activity.hub.close_tool_immediate();
                    self.anim.tool_morph.snap(0.0);
                    self.anim.tool_morph.set_target(0.0);
                }
            }
            if std::env::var_os("XFLOT_DIAG_HUB").is_some() {
                eprintln!("[HUB-DIAG expand] {}", self.hub_runtime_diagnostics());
            }
        }
        self.was_expanded = self.activity.expanded;
        self.anim
            .set_target_state(target_state, expanded_w, expanded_h, &self.cfg, self.hovered);
        let suppressed = self.is_screenshot_suppressed() || self.diag_flags.transparent_overlay;
        self.window.set_visible(
            !suppressed && (target_state != IslandState::Hidden || self.anim.opacity.value > 0.02),
        );
        self.sync_hover_timer();
        self.sync_notif_expire_timer();
        self.dirty_render = true;
    }

    pub fn island_visibility_state(&self) -> IslandVisibilityState {
        let et = self.anim.expand_t.value;
        if self.activity.gaming_hidden || self.activity.user_hidden || self.anim.opacity.value <= 0.02 {
            IslandVisibilityState::Hidden
        } else if self.activity.expanded {
            if et >= 0.96 && self.anim.expand_t.is_settled() {
                IslandVisibilityState::Expanded
            } else {
                IslandVisibilityState::Expanding
            }
        } else if et > 0.04 {
            IslandVisibilityState::Collapsing
        } else if self.anim.peek_t.value > 0.5 && !self.activity.hover_revealed {
            IslandVisibilityState::Hidden
        } else {
            IslandVisibilityState::Compact
        }
    }

    pub fn hub_runtime_diagnostics(&self) -> String {
        let hub_cards = self
            .hit_regions
            .iter()
            .filter(|r| matches!(r.action, HitAction::HubSelectTool(_)))
            .count();
        let tool_hits = self
            .hit_regions
            .iter()
            .filter(|r| matches!(r.action, HitAction::HubBackToGrid | HitAction::HubToolAction(..)))
            .count();
        let picking = self
            .activity
            .hub
            .color_picker
            .as_ref()
            .map(|c| c.picking)
            .unwrap_or(false);
        let cap_owner = unsafe {
            let cap = windows::Win32::UI::Input::KeyboardAndMouse::GetCapture();
            if cap == self.window.hwnd {
                "IslandWindow"
            } else if cap.0.is_null() {
                "None"
            } else {
                "External"
            }
        };
        format!(
            "vis={} nav={} active_tool={:?} tx={} lock={} tm={:.2} expanded={} modals=[cp_picking={},customize={},notif={}] capture_owner={} hit_surfaces=[hub_cards={},tool_hits={}] cancels={}",
            self.island_visibility_state().label(),
            self.activity.hub.nav_state.label(),
            self.activity.hub.active_tool,
            self.activity.hub.transition_id,
            self.activity.hub.interaction_locked,
            self.anim.tool_morph.value,
            self.activity.expanded,
            picking,
            self.activity.hub.customize_mode,
            self.activity.notification.is_some(),
            cap_owner,
            hub_cards,
            tool_hits,
            self.hub_anim_cancellations,
        )
    }

    fn sync_screenshot_visibility_affinity(&self) {
        let exclude = !self.diag_flags.capture_exclusion_flags
            && self.cfg.screenshot_visibility == ScreenshotVisibilityMode::HideIsland;
        let _ = set_window_capture_visibility(self.window.hwnd, exclude);
        if let Some(ref tb_w) = self.tb_window {
            let _ = set_window_capture_visibility(tb_w.hwnd, exclude);
        }
    }

    fn is_screenshot_suppressed(&self) -> bool {
        self.diag_flags.transparent_overlay
            || (self.capture_overlay_active
                && self.cfg.screenshot_visibility == ScreenshotVisibilityMode::SmartCapture)
    }

    fn effective_island_topmost(&self) -> bool {
        !self.diag_flags.always_on_top && self.cfg.always_on_top && !self.capture_overlay_active
    }

    fn effective_taskbar_topmost(&self) -> bool {
        !self.diag_flags.always_on_top && !self.capture_overlay_active
    }

    fn set_capture_overlay_state(&mut self, active: bool) {
        if self.capture_overlay_active == active {
            return;
        }
        self.capture_overlay_active = active;
        set_external_capture_paused(active);
        if active {
            if let Some(ref mut g) = self.glass_engine {
                g.release_backdrop_caches();
            }
            if let Some(ref mut tg) = self.tb_glass_engine {
                tg.release_backdrop_caches();
            }
            // Yield Z-order so Snipping Tool / clipping overlays always paint above without stealing focus
            self.window.set_topmost(false);
            if let Some(ref tw) = self.tb_window {
                tw.set_topmost(false);
            }
            if self.cfg.screenshot_visibility == ScreenshotVisibilityMode::SmartCapture {
                self.window.set_visible(false);
                if let Some(ref tw) = self.tb_window {
                    tw.set_visible(false);
                }
            }
        } else {
            self.window.set_topmost(self.effective_island_topmost());
            if let Some(ref tw) = self.tb_window {
                tw.set_topmost(self.effective_taskbar_topmost());
                if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled {
                    tw.set_visible(self.tb_target_reveal > 0.02 || self.tb_reveal_t > 0.02);
                }
            }
            self.sync_layout_targets();
        }
        self.update_taskbar_visibility();
        self.dirty_render = true;
        self.tb_dirty = true;
    }

    fn push_smart_event(&mut self, ev: SmartActivityEvent) {
        let win_dnd = is_windows_dnd_active();
        let focus_dnd = self.focus.dnd_active(&self.cfg);
        let outcome = self
            .activity
            .push_smart_activity(ev, &self.cfg, win_dnd, focus_dnd, Instant::now());
        if outcome.displayed {
            self.anim.notif_dismiss_t.snap(0.0);
            if let Some(ref n) = self.activity.notification {
                if let Some(lvl) = n.level {
                    if outcome.restart_morph || self.cfg.reduced_motion {
                        self.anim.notif_level_smooth.snap(lvl.clamp(0.0, 1.0));
                    } else {
                        self.anim.notif_level_smooth.set_target(lvl.clamp(0.0, 1.0));
                    }
                }
            }
            self.sync_layout_targets();
        }
    }

    fn sync_hover_timer(&mut self) {
        let need = self.hovered || self.activity.expanded || self.activity.hover_revealed;
        if need && !self.hover_timer_active {
            unsafe {
                let _ = SetTimer(self.window.hwnd, TIMER_HOVER_ID, 90, None);
            }
            self.hover_timer_active = true;
        } else if !need && self.hover_timer_active {
            unsafe {
                let _ = KillTimer(self.window.hwnd, TIMER_HOVER_ID);
            }
            self.hover_timer_active = false;
            self.mouse_left_at = None;
        }
    }

    fn cancel_reveal_timer(&mut self) {
        if self.reveal_timer_active {
            unsafe {
                let _ = KillTimer(self.window.hwnd, TIMER_REVEAL_ID);
            }
            self.reveal_timer_active = false;
        }
    }

    fn trigger_hover_reveal(&mut self) {
        self.cancel_reveal_timer();
        if !self.cfg.auto_hide.enabled {
            return;
        }
        self.activity.hover_revealed = true;
        if self.cfg.auto_hide.hover_target == HoverRevealTarget::Expanded {
            self.activity.expanded = true;
        }
        self.sync_layout_targets();
    }

    fn update_foreground_visibility(&mut self) {
        let overlay = is_foreground_capture_overlay();
        if overlay {
            if self.capture_overlay_active {
                if let Some(until) = self.capture_suppress_until {
                    if Instant::now() >= until {
                        self.capture_watchdog_tripped = true;
                        self.capture_suppress_until = None;
                        self.set_capture_overlay_state(false);
                    }
                }
            } else if !self.capture_watchdog_tripped {
                self.capture_suppress_until = Some(Instant::now() + Duration::from_secs(30));
                self.set_capture_overlay_state(true);
            }
        } else {
            self.capture_watchdog_tripped = false;
            self.capture_suppress_until = None;
            if self.capture_overlay_active {
                self.set_capture_overlay_state(false);
            }
        }

        let env = classify_foreground_env(self.monitor.hmonitor, self.cfg.auto_hide_fullscreen);
        self.activity.in_fullscreen_game = env == ForegroundEnv::ExclusiveFullscreenOrSecure;
        let (new_gaming, new_obscuring) = match env {
            ForegroundEnv::ExclusiveFullscreenOrSecure => {
                if self.cfg.gaming_mode_enabled || self.cfg.auto_hide_fullscreen {
                    (true, false)
                } else {
                    (false, true)
                }
            }
            ForegroundEnv::AppFocusedOrMaximized => (false, true),
            ForegroundEnv::DesktopOrSelf => (false, false),
        };

        let mut changed = false;
        if new_gaming != self.activity.gaming_hidden && (!new_gaming || (!self.hovered && !self.activity.expanded)) {
            self.activity.gaming_hidden = new_gaming;
            if new_gaming {
                self.activity.hover_revealed = false;
                self.cancel_reveal_timer();
            }
            changed = true;
        }
        if new_obscuring != self.activity.foreground_app_obscuring {
            self.activity.foreground_app_obscuring = new_obscuring;
            if !new_obscuring {
                self.activity.hover_revealed = false;
                self.cancel_reveal_timer();
            }
            changed = true;
        }
        if changed {
            self.sync_layout_targets();
        }
    }

    fn is_cursor_inside_island(&self) -> bool {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return false;
            }
            if !ScreenToClient(self.window.hwnd, &mut pt).as_bool() {
                return false;
            }
            let scale = self.window.dpi_scale();
            let px = pt.x as f32 / scale;
            let py = pt.y as f32 / scale;
            if matches!(self.anim.state, IslandState::Peek) {
                return px >= self.last_main_rect.x - 18.0
                    && px <= self.last_main_rect.x + self.last_main_rect.w + 18.0
                    && py >= 0.0
                    && py <= self.last_main_rect.y + self.last_main_rect.h + 10.0;
            }
            let pad = 14.0;
            if self.last_main_rect.contains_padded(px, py, pad) {
                return true;
            }
            if let Some(ref dr) = self.last_drop_rect {
                if dr.contains_padded(px, py, pad) {
                    return true;
                }
            }
            false
        }
    }

    fn process_bus_events(&mut self) {
        for ev in self.bus.drain() {
            match ev {
                AppEvent::MediaUpdated {
                    session_key,
                    title,
                    artist,
                    is_playing,
                    is_live,
                    has_duration,
                    position_ms,
                    duration_ms,
                    source_app,
                    source_label,
                    source_kind,
                    source_icon_bgra,
                    source_icon_size,
                    session_count,
                    session_index,
                    can_seek,
                    can_prev,
                    can_next,
                    artwork,
                } => {
                    if !self.cfg.modules.media {
                        continue;
                    }
                    let track_changed = self.activity.media.active
                        && (self.activity.media.title != title || self.activity.media.artist != artist);
                    let mut h = DefaultHasher::new();
                    title.hash(&mut h);
                    artist.hash(&mut h);
                    if let Some(ref b) = artwork {
                        b.len().hash(&mut h);
                        b.get(..64).hash(&mut h);
                    }
                    let mut icon_h = DefaultHasher::new();
                    source_app.hash(&mut icon_h);
                    source_icon_size.hash(&mut icon_h);
                    if let Some(ref ib) = source_icon_bgra {
                        ib.len().hash(&mut icon_h);
                        ib.get(..64).hash(&mut icon_h);
                    }
                    self.activity.media.active = true;
                    self.activity.media.session_key = session_key;
                    self.activity.media.title = title;
                    self.activity.media.artist = artist;
                    self.activity.media.is_playing = is_playing;
                    self.activity.media.is_live = is_live;
                    self.activity.media.has_duration = has_duration;
                    self.activity.media.position_ms = position_ms;
                    self.activity.media.duration_ms = duration_ms;
                    self.activity.media.source_app = source_app;
                    self.activity.media.source_label = source_label;
                    self.activity.media.source_kind = source_kind;
                    self.activity.media.source_icon_hash = icon_h.finish();
                    self.activity.media.source_icon_bgra = source_icon_bgra;
                    self.activity.media.source_icon_size = source_icon_size;
                    self.activity.media.session_count = session_count;
                    self.activity.media.session_index = session_index;
                    self.activity.media.can_seek = can_seek;
                    self.activity.media.can_prev = can_prev;
                    self.activity.media.can_next = can_next;
                    self.activity.media.artwork_hash = h.finish();
                    self.activity.media.artwork_bytes = artwork;

                    self.anim.play_morph.set_target(if is_playing { 1.0 } else { 0.0 });
                    let p_frac = if has_duration && duration_ms > 0 {
                        (position_ms as f32 / duration_ms as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    if track_changed && !self.cfg.reduced_motion && !self.cfg.ultra_low_resource {
                        self.anim.art_slide.value = self.last_track_dir * 20.0;
                        self.anim.art_slide.set_target(0.0);
                        self.anim.title_reveal.value = 10.0;
                        self.anim.title_reveal.set_target(0.0);
                        self.anim.marquee_time = 0.0;
                        self.anim.progress_smooth.snap(p_frac);
                    } else {
                        self.anim.progress_smooth.set_target(p_frac);
                    }
                    self.sync_layout_targets();
                }
                AppEvent::MediaCleared => {
                    self.activity.media.clear();
                    self.anim.play_morph.set_target(0.0);
                    self.anim.progress_smooth.set_target(0.0);
                    self.sync_layout_targets();
                }
                AppEvent::MediaCommandFailed => {
                    self.anim.play_morph.set_target(if self.activity.media.active && self.activity.media.is_playing {
                        1.0
                    } else {
                        0.0
                    });
                    if !self.cfg.reduced_motion && !self.cfg.ultra_low_resource {
                        self.anim.media_fail_pulse.value = 1.0;
                        self.anim.media_fail_pulse.set_target(0.0);
                    }
                    self.sync_layout_targets();
                }
                AppEvent::ShelfThumbReady { item_id, hash, bgra, size } => {
                    self.shelf.apply_thumb_ready(item_id, hash, bgra, size, &mut self.activity.file_tray);
                    self.dirty_render = true;
                }
                AppEvent::VolumeUpdated { level, muted } => {
                    self.activity.volume_level = level;
                    self.activity.volume_muted = muted;
                    self.anim.volume_smooth.set_target(if muted { 0.0 } else { level });
                    if self.activity.expanded {
                        self.anim.vol_popup.set_target(1.0);
                        self.vol_popup_until = Some(Instant::now() + Duration::from_millis(900));
                    }
                    self.dirty_render = true;
                }
                AppEvent::SmartActivityTriggered(ev) => {
                    self.push_smart_event(*ev);
                }
                AppEvent::SmartActivityCancelled { coalesce_key } => {
                    if self.activity.cancel_coalesced(&coalesce_key, Instant::now()) {
                        self.start_notification_contraction();
                        self.sync_layout_targets();
                    }
                }
                AppEvent::NotificationAccessUpdated(st) => {
                    self.activity.notif_access = st;
                    let am = self.active_media_info();
                    let gdiag = self.current_glass_diagnostics();
                    if let Some(ref mut wnd) = self.settings_wnd {
                        if !wnd.is_closed() {
                            let snap = self.profiler.sample_system();
                            wnd.update_perf(snap, &self.cfg, am, self.activity.notif_access.clone(), self.activity.notif_history.len(), gdiag);
                        }
                    }
                }
                AppEvent::SystemNotify {
                    kind,
                    title,
                    subtitle,
                    level,
                } => {
                    let mut ev = SmartActivityEvent::simple(kind, "", title, subtitle);
                    ev.level = level;
                    self.push_smart_event(ev);
                }
                AppEvent::SysMonUpdated(sample) => {
                    let was_active = self.activity.sysmon.active;
                    self.activity.sysmon.apply_sample(*sample);
                    self.sync_sysmon_smoothing(!was_active);
                    self.check_thermal_warning();
                    self.sync_layout_targets();
                }
                AppEvent::FullscreenChanged(fs) => {
                    if self.cfg.auto_hide_fullscreen && self.cfg.gaming_mode_enabled {
                        self.activity.gaming_hidden = fs;
                        self.sync_layout_targets();
                    }
                }
                AppEvent::ConfigUpdated | AppEvent::ApplyConfig(_) => {
                    let next_cfg = match ev {
                        AppEvent::ApplyConfig(c) => *c,
                        _ => Config::load(),
                    };
                    self.cfg = next_cfg;
                    self.window.sync_global_hotkey(self.cfg.hub.search_hotkey_enabled);
                    self.monitor = target_monitor(self.cfg.monitor_index);
                    self.window.reposition(&self.monitor, &self.cfg);
                    self.window.set_topmost(self.effective_island_topmost());
                    let _ = self.device.resize(
                        self.window.width_px,
                        self.window.height_px,
                        self.window.dpi,
                    );
                    if let Ok(p) = Painter::new(&self.device, &self.cfg) {
                        self.painter = p;
                    }
                    self.focus.apply_config_durations(&self.cfg, &mut self.activity.timer);
                    self.anim.timer_progress.set_target(self.focus.progress_fraction());
                    if self.cfg.modules.media {
                        if let Some(ref m) = self.media {
                            m.update_config(self.cfg.media.clone());
                        } else {
                            self.media = Some(MediaController::start(self.bus.clone(), self.cfg.media.clone()));
                        }
                    } else {
                        self.media = None;
                        self.activity.media.clear();
                    }
                    if !self.cfg.modules.sysmon {
                        self.sysmon.suspend();
                        self.activity.sysmon.clear_live();
                    } else {
                        self.sysmon.force_due();
                        self.tick_sysmon_adaptive();
                    }
                    self.activity.file_tray.view_mode = self.cfg.file_shelf.view_mode;
                    if !self.cfg.modules.file_tray {
                        self.shelf.clear_shelf(&self.cfg.file_shelf, &mut self.activity.file_tray);
                    }
                    if self.cfg.modules.sys_events {
                        if let Some(ref mut se) = self.sys_events {
                            se.update_config(&self.cfg.smart);
                        } else {
                            self.sys_events = Some(SystemEventsMonitor::new(self.bus.clone(), &self.cfg.smart));
                        }
                    } else {
                        self.sys_events = None;
                    }
                    if self.cfg.smart.notifications.enabled && self.cfg.smart.toggles.app_notifications {
                        if let Some(ref ne) = self.notif_engine {
                            ne.update_config(self.cfg.smart.notifications.clone());
                            if self.cfg.smart.notifications.access_requested
                                && matches!(self.activity.notif_access, NotificationAccessState::NotRequested)
                            {
                                ne.request_access();
                            }
                        } else {
                            let ne = WindowsNotificationsEngine::start(
                                self.bus.clone(),
                                self.cfg.smart.notifications.clone(),
                            );
                            self.activity.notif_access = ne.access_state();
                            self.notif_engine = Some(ne);
                        }
                    } else {
                        self.notif_engine = None;
                    }
                    if !self.cfg.smart.notifications.history_enabled {
                        self.activity.notif_history.clear();
                    }
                    self.update_foreground_visibility();
                    self.sync_taskbar_lifecycle();
                    self.sync_screenshot_visibility_affinity();
                    self.ai_bridge.audit.set_max_entries(self.cfg.ai_bridge.max_audit_entries);
                    self.ai_bridge.events.set_max_events(self.cfg.ai_bridge.max_events);
                    #[cfg(not(test))]
                    self.sync_bridge_pipe_lifecycle();
                    self.sync_bridge_ui_view();
                    self.sync_layout_targets();
                    self.dirty_render = true;
                    self.tb_dirty = true;
                    self.render_once();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled {
                        self.render_taskbar();
                    }
                    let am = self.active_media_info();
                    let gdiag = self.current_glass_diagnostics();
                    let bsnap = self.ai_bridge.ui_snapshot(&self.cfg.ai_bridge);
                    if let Some(ref mut wnd) = self.settings_wnd {
                        if !wnd.is_closed() {
                            let snap = self.profiler.sample_system();
                            wnd.update_perf(snap, &self.cfg, am, self.activity.notif_access.clone(), self.activity.notif_history.len(), gdiag);
                            wnd.update_bridge(bsnap);
                        }
                    }
                }
                AppEvent::TranslatorResult(res) => {
                    if let Some(ref mut tr) = self.activity.hub.translator {
                        tr.translated_text = res;
                        tr.translating = false;
                        tr.status_msg = None;
                        self.dirty_render = true;
                    }
                }
                AppEvent::BridgeDispatch(req_slot) => {
                    if let Some(req) = req_slot.lock().ok().and_then(|mut g| g.take()) {
                        let resp = crate::bridge::dispatcher::dispatch_request(self, &req.request);
                        let _ = req.reply.send(resp);
                        self.sync_bridge_ui_view();
                    }
                }
                AppEvent::BridgeUiCommand(act) => {
                    self.handle_bridge_ui_command(act);
                }
                AppEvent::OpenSettings => self.open_settings(),
                AppEvent::UpdateCheckCompleted { result, manual } => {
                    self.handle_remote_update_check_completed(result, manual);
                }
                AppEvent::UpdateDownloadProgress {
                    downloaded,
                    total,
                    version_label,
                } => {
                    self.handle_remote_update_download_progress(downloaded, total, version_label);
                }
                AppEvent::UpdateDownloadCompleted {
                    result,
                    install_after,
                } => {
                    self.handle_remote_update_download_completed(result, install_after);
                }
                AppEvent::TriggerRemoteUpdateCheck { manual } => {
                    self.spawn_remote_update_check(manual);
                }
                AppEvent::TriggerRemoteUpdateDownload { install_after } => {
                    self.spawn_remote_update_download(install_after);
                }
                AppEvent::TriggerRemoteUpdateCancel => {
                    self.cancel_remote_update_download();
                }
                AppEvent::TriggerRemoteUpdateInstall => {
                    self.apply_downloaded_update();
                }
                AppEvent::ToggleHidden => {
                    self.activity.user_hidden = !self.activity.user_hidden;
                    self.sync_layout_targets();
                }
                AppEvent::Quit => unsafe {
                    PostQuitMessage(0);
                },
                _ => {}
            }
        }
    }

    fn active_media_info(&self) -> Option<(String, String)> {
        if self.activity.media.active && !self.activity.media.source_app.trim().is_empty() {
            Some((
                self.activity.media.source_app.clone(),
                self.activity.media.source_label.clone(),
            ))
        } else {
            None
        }
    }

    pub fn current_glass_diagnostics(&self) -> GlassDiagnostics {
        let include_island = self.cfg.screenshot_visibility != ScreenshotVisibilityMode::HideIsland;
        if let Some(ref ge) = self.glass_engine {
            ge.diagnostics(
                &self.device.adapter_name,
                self.cfg.island_glass.preset,
                self.cfg.background_style,
                self.cfg.glass_quality,
                include_island,
            )
        } else {
            GlassDiagnostics {
                render_mode: "Static Translucency (Fallback)".into(),
                active_backend: "D3D11 + Direct2D (Fallback / Engine Disabled)".into(),
                active_shader: "None (D2D Fallback)".into(),
                active_material: self.cfg.island_glass.preset.label().into(),
                backdrop_valid: false,
                backdrop_source: "None".into(),
                capture_status: "Disabled".into(),
                refraction_status: "Bypassed".into(),
                capture_resolution: (0, 0),
                backdrop_crop_size: (0, 0),
                last_capture_ms_ago: None,
                capture_fps: 0.0,
                shader_status: "Disabled".into(),
                effective_params: "N/A".into(),
                adapter_name: self.device.adapter_name.clone(),
                composition_alpha_mode: "DXGI_ALPHA_MODE_PREMULTIPLIED (DComp)".into(),
                texture_memory_kb: 0,
                avg_frame_ms: 0.0,
                fallback_active: true,
                fallback_reason: "LiquidGlassEngine disabled by diagnostics or init error".into(),
            }
        }
    }

    pub fn open_settings_tab(&mut self, category: Option<&str>) {
        self.open_settings_window(category);
    }

    fn open_settings(&mut self) {
        let active_media = self.active_media_info();
        let gdiag = self.current_glass_diagnostics();
        let bsnap = self.ai_bridge.ui_snapshot(&self.cfg.ai_bridge);
        let usnap = self.remote_update_snapshot();
        if let Some(ref mut wnd) = self.settings_wnd {
            if !wnd.is_closed() {
                let snap = self.profiler.sample_system();
                wnd.update_perf(snap, &self.cfg, active_media, self.activity.notif_access.clone(), self.activity.notif_history.len(), gdiag);
                wnd.update_bridge(bsnap);
                wnd.update_remote_status(usnap);
                wnd.focus();
                return;
            }
            self.settings_wnd = None;
        }
        let snap = self.profiler.sample_system();
        if let Ok(mut wnd) = SettingsWindow::open(self.cfg.clone(), snap, self.bus.clone(), active_media, self.activity.notif_access.clone(), self.activity.notif_history.len(), gdiag) {
            wnd.update_bridge(bsnap);
            wnd.update_remote_status(usnap);
            self.settings_wnd = Some(wnd);
        }
    }

    fn apply_slider_at(&mut self, action: HitAction, px: f32) {
        let Some(reg) = self.hit_regions.iter().find(|r| r.action == action).cloned() else {
            return;
        };
        let t = ((px - reg.x) / reg.w.max(1.0)).clamp(0.0, 1.0);
        match action {
            HitAction::MediaSeekBar => {
                if self.activity.media.active && self.activity.media.duration_ms > 0 && self.activity.media.can_seek {
                    let target_ms = (self.activity.media.duration_ms as f32 * t).round() as u64;
                    self.activity.media.position_ms = target_ms;
                    self.anim.progress_smooth.set_target(t);
                    self.anim.seek_popup.set_target(1.0);
                    if let Some(ref m) = self.media {
                        m.seek_to_ms_for(&self.activity.media.session_key, target_ms);
                    }
                    self.dirty_render = true;
                }
            }
            HitAction::MediaVolumeSlider => {
                set_volume(t);
                self.activity.volume_level = t;
                self.activity.volume_muted = t <= 0.01;
                self.anim.volume_smooth.set_target(t);
                self.anim.vol_popup.set_target(1.0);
                self.vol_popup_until = Some(Instant::now() + Duration::from_millis(900));
                self.dirty_render = true;
            }
            _ => {}
        }
    }

    fn sync_sysmon_smoothing(&mut self, snap: bool) {
        let rm = self.cfg.reduced_motion || self.cfg.ultra_low_resource;
        let sm = &self.activity.sysmon;
        let gpu = sm.gpu_pct.unwrap_or(0.0);
        let disk = sm.disk_active_pct.unwrap_or(sm.disk_pct);
        let bat = sm.battery_pct.map(|b| b as f32).unwrap_or(100.0);
        let eco_snap = self.cfg.sysmon.perf_mode == crate::core::config::SysMonPerfMode::Eco
            || self.activity.in_fullscreen_game;
        if snap || rm || eco_snap {
            self.anim.sys_cpu_smooth.snap(sm.cpu_pct);
            self.anim.sys_gpu_smooth.snap(gpu);
            self.anim.sys_ram_smooth.snap(sm.ram_pct);
            self.anim.sys_disk_smooth.snap(disk);
            self.anim.sys_net_down_smooth.snap(sm.net_down_kbps);
            self.anim.sys_net_up_smooth.snap(sm.net_up_kbps);
            self.anim.sys_bat_smooth.snap(bat);
        } else {
            self.anim.sys_cpu_smooth.set_target(sm.cpu_pct);
            self.anim.sys_gpu_smooth.set_target(gpu);
            self.anim.sys_ram_smooth.set_target(sm.ram_pct);
            self.anim.sys_disk_smooth.set_target(disk);
            self.anim.sys_net_down_smooth.set_target(sm.net_down_kbps);
            self.anim.sys_net_up_smooth.set_target(sm.net_up_kbps);
            self.anim.sys_bat_smooth.set_target(bat);
        }
    }

    fn is_sysmon_dashboard_visible(&self) -> bool {
        !self.activity.user_hidden
            && !self.activity.gaming_hidden
            && self.activity.expanded
            && self.activity.active_tab == ActivityKind::SysMon
    }

    fn is_sysmon_compact_visible(&self) -> bool {
        if self.activity.user_hidden || self.activity.gaming_hidden || self.activity.expanded {
            return false;
        }
        let (st, p, d) = self.activity.resolve_layout(&self.cfg);
        matches!(st, IslandState::Compact | IslandState::Split)
            && (p == ActivityKind::SysMon || d == Some(ActivityKind::SysMon))
    }

    fn want_sysmon_processes(&self) -> bool {
        self.is_sysmon_dashboard_visible()
            && matches!(
                self.activity.sysmon.expanded_card,
                Some(SysCardKind::Processes | SysCardKind::Cpu | SysCardKind::Ram)
            )
    }

    fn check_thermal_warning(&mut self) {
        if !self.cfg.sysmon.thermal_alerts || self.activity.user_hidden || self.activity.gaming_hidden {
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.activity.last_thermal_alert {
            if now.duration_since(prev) < Duration::from_secs(60) {
                return;
            }
        }
        let sm = &self.activity.sysmon;
        let warn = self.cfg.sysmon.warn_temp_c.clamp(55.0, 105.0);
        let crit = self.cfg.sysmon.crit_temp_c.clamp(warn + 2.0, 115.0);
        let gpu_warn = sm.gpu_temp_warn_c.map(|w| w.min(warn)).unwrap_or(warn);
        let hot = match (sm.cpu_temp_c, sm.gpu_temp_c) {
            (Some(c), _) if c >= crit => Some(("Thermal Critical", format!("CPU reached {:.0}°C (threshold {:.0}°C)", c, crit), Some(c / 110.0))),
            (_, Some(g)) if g >= sm.gpu_temp_crit_c.unwrap_or(crit) => Some(("Thermal Critical", format!("{} reached {:.0}°C", sm.gpu_name, g), Some(g / 110.0))),
            (Some(c), _) if c >= warn => Some(("High Temperature", format!("CPU at {:.0}°C (warning {:.0}°C)", c, warn), Some(c / 110.0))),
            (_, Some(g)) if g >= gpu_warn => Some(("High Temperature", format!("{} at {:.0}°C", sm.gpu_name, g), Some(g / 110.0))),
            _ => None,
        };
        if let Some((title, subtitle, lvl)) = hot {
            self.activity.last_thermal_alert = Some(now);
            let mut ev = SmartActivityEvent::simple(
                SysNotifyKind::ThermalWarning,
                "thermal_warn",
                title,
                subtitle,
            );
            ev.level = lvl.map(|v| v.clamp(0.0, 1.0));
            self.push_smart_event(ev);
        }
    }

    fn tick_sysmon_adaptive(&mut self) {
        let hidden = self.activity.user_hidden || self.activity.gaming_hidden;
        let dash_vis = self.is_sysmon_dashboard_visible();
        let comp_vis = self.is_sysmon_compact_visible();
        if let Some(interval_ms) = SysMonSampler::desired_interval_ms(
            &self.cfg,
            dash_vis,
            comp_vis,
            hidden,
            self.activity.in_fullscreen_game,
        ) {
            if self.sysmon.should_sample_now(interval_ms) {
                let procs = self.want_sysmon_processes();
                let sample = self.sysmon.collect_sample(&self.cfg, dash_vis, procs);
                let was_active = self.activity.sysmon.active;
                self.activity.sysmon.apply_sample(sample);
                self.sync_sysmon_smoothing(!was_active);
                self.check_thermal_warning();
                self.dirty_render = true;
            }
        } else {
            self.sysmon.suspend();
        }
    }

    fn sync_timer_visuals(&mut self) {
        self.anim
            .timer_play_morph
            .set_target(if self.activity.timer.is_running() { 1.0 } else { 0.0 });
        self.anim
            .timer_progress
            .set_target(self.focus.progress_fraction());
    }

    fn handle_focus_completion(&mut self, comp: FocusCompletion) {
        let visible = !self.activity.user_hidden && !self.activity.gaming_hidden;
        if visible && !self.cfg.reduced_motion && !self.cfg.ultra_low_resource {
            self.anim.timer_complete_pulse.value = 1.0;
            self.anim.timer_complete_pulse.velocity = 1.8;
            self.anim.timer_complete_pulse.set_target(0.0);
        } else {
            self.anim.timer_complete_pulse.snap(0.0);
        }
        let mins = comp.finished_seconds / 60;
        let title = format!("{} Complete", comp.finished_mode.label());
        let subtitle = if comp.next_auto_started {
            format!("{}m finished · {} started", mins, comp.next_mode.label())
        } else {
            format!("{}m finished · Ready for {}", mins, comp.next_mode.label())
        };
        if visible {
            let ev = SmartActivityEvent::simple(
                SysNotifyKind::FocusComplete,
                "focus_complete",
                title,
                subtitle,
            );
            self.push_smart_event(ev);
        }
        self.sync_timer_visuals();
        self.sync_layout_targets();
    }

    fn handle_left_down(&mut self, px: f32, py: f32) {
        self.pressed_hit = None;
        if let Some(hit) = self.hit_regions.iter().find(|r| r.contains(px, py)).cloned() {
            if !self.activity.expanded
                && !matches!(
                    hit.action,
                    HitAction::TimerToggle
                        | HitAction::NotificationDismiss
                        | HitAction::NotificationOpen
                        | HitAction::NotificationTogglePrivacy
                        | HitAction::NotificationPrev
                        | HitAction::NotificationNext
                )
            {
                return;
            }
            self.pressed_hit = Some(hit.clone());
            self.activity.pressed_action = Some(hit.action);
            if !self.cfg.reduced_motion && !self.cfg.ultra_low_resource {
                self.anim.press_scale.value = 0.86;
                self.anim.press_scale.set_target(1.0);
            }
            if matches!(hit.action, HitAction::MediaSeekBar | HitAction::MediaVolumeSlider) {
                self.dragging_slider = Some(hit.action);
                self.apply_slider_at(hit.action, px);
            }
            if let HitAction::ShelfSelectItem(id) = hit.action {
                self.shelf_drag_candidate = Some((id, px, py));
            }
            if let HitAction::HubSelectTool(tool) = hit.action {
                if self.activity.hub.customize_mode {
                    self.hub_drag_candidate = Some((tool, px, py));
                }
            }
            self.dirty_render = true;
        }
    }

    fn execute_hub_tool_action(&mut self, tool: ToolId, cmd: u16, id: u64) {
        use crate::modules::hub::clipboard::write_text_to_clipboard;
        use crate::modules::hub::screenshot::{capture_mode, CaptureMode};
        use crate::modules::hub::search::SearchHitAction;
        use crate::modules::hub::ActiveTextTarget;

        match tool {
            ToolId::Clipboard => match cmd {
                1 => {
                    let txt = self
                        .activity
                        .hub
                        .clipboard_mut()
                        .entries
                        .iter()
                        .find(|e| e.id == id)
                        .map(|e| e.content.clone());
                    if let Some(t) = txt {
                        let _ = write_text_to_clipboard(&t);
                    }
                }
                2 => self.activity.hub.clipboard_mut().toggle_pin(id, self.cfg.hub.clipboard_persist),
                3 => self.activity.hub.clipboard_mut().clear_unpinned(self.cfg.hub.clipboard_persist),
                4 => self.activity.hub.clipboard_mut().remove_entry(id, self.cfg.hub.clipboard_persist),
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::ClipboardSearch);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Notes => match cmd {
                0 => {
                    self.activity.hub.notes_mut().create_note();
                    self.activity.hub.focus_text_target(ActiveTextTarget::NoteBody);
                    self.window.set_typing_focus(true);
                }
                1 => {
                    self.activity.hub.notes_mut().copy_active();
                }
                2 => {
                    self.activity.hub.notes_mut().export_active();
                }
                3 => {
                    if let Some(sel_id) = self.activity.hub.notes_mut().selected_id {
                        self.activity.hub.notes_mut().delete_note(sel_id);
                        self.activity.hub.focus_text_target(ActiveTextTarget::NoteBody);
                    }
                }
                10 => {
                    let nm = self.activity.hub.notes_mut();
                    nm.selected_id = Some(id);
                    nm.status_msg = None;
                    self.activity.hub.focus_text_target(ActiveTextTarget::NoteBody);
                    self.window.set_typing_focus(true);
                }
                11 => self.activity.hub.notes_mut().toggle_pin(id),
                12 => {
                    self.activity.hub.notes_mut().delete_note(id);
                    self.activity.hub.focus_text_target(ActiveTextTarget::NoteBody);
                }
                98 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::NoteSearch);
                    self.window.set_typing_focus(true);
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::NoteBody);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Launcher => match cmd {
                1 => {
                    let target = self
                        .activity
                        .hub
                        .launcher_mut()
                        .apps
                        .iter()
                        .find(|a| a.id == id)
                        .map(|a| a.target.clone());
                    if let Some(t) = target {
                        let _ = self.activity.hub.launcher_mut().launch(&t);
                    }
                }
                2 => self.activity.hub.launcher_mut().toggle_favorite(id),
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::LauncherSearch);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Search => match cmd {
                1 => {
                    let hit = self.activity.hub_search_preview(&self.cfg).get(id as usize).cloned();
                    if let Some(h) = hit {
                        match h.action {
                            SearchHitAction::OpenTool(t) => {
                                self.activity.hub.open_tool(t, None, &self.cfg.hub);
                                self.anim.tool_morph.set_target(1.0);
                                self.window.set_typing_focus(self.activity.hub.wants_keyboard_typing());
                            }
                            SearchHitAction::LaunchPath(p) => {
                                self.window.set_typing_focus(false);
                                launch_path(&p);
                            }
                            SearchHitAction::SelectNote(nid) => {
                                self.activity.hub.open_tool(ToolId::Notes, None, &self.cfg.hub);
                                self.activity.hub.notes_mut().selected_id = Some(nid);
                                self.activity.hub.focus_text_target(ActiveTextTarget::NoteBody);
                                self.anim.tool_morph.snap(1.0);
                                self.anim.tool_morph.set_target(1.0);
                                self.window.set_typing_focus(true);
                            }
                            SearchHitAction::ToggleTask(tid) => {
                                self.activity.hub.tasks_mut().toggle_complete(tid);
                            }
                            SearchHitAction::CopyText(txt) => {
                                let _ = write_text_to_clipboard(&txt);
                            }
                        }
                    }
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::SearchQuery);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Tasks => match cmd {
                1 => {
                    self.activity.hub.tasks_mut().commit_draft();
                    self.activity.hub.focus_text_target(ActiveTextTarget::TaskDraft);
                }
                2 => {
                    let tm = self.activity.hub.tasks_mut();
                    tm.draft_priority = tm.draft_priority.next();
                }
                3 => self.activity.hub.tasks_mut().toggle_complete(id),
                4 => self.activity.hub.tasks_mut().delete_task(id),
                5 => {
                    if self.activity.hub.tasks_mut().start_edit_task(id) {
                        self.activity.hub.focus_text_target(ActiveTextTarget::TaskEdit(id));
                        self.window.set_typing_focus(true);
                    }
                }
                6 => self.activity.hub.tasks_mut().cycle_task_priority(id),
                7 => self.activity.hub.tasks_mut().cycle_draft_due(),
                8 => {
                    let _ = self.activity.hub.tasks_mut().commit_edit_task();
                    self.activity.hub.focus_text_target(ActiveTextTarget::TaskDraft);
                }
                96 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::TaskEdit(id));
                    self.window.set_typing_focus(true);
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::TaskDraft);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Calendar => match cmd {
                1 => self.activity.hub.calendar_mut().step_month(-1),
                2 => self.activity.hub.calendar_mut().step_month(1),
                3 => self.activity.hub.calendar_mut().selected_day = id as u32,
                4 => {
                    let cal = self.activity.hub.calendar_mut();
                    let (y, m, d) = (cal.view_year, cal.view_month, cal.selected_day);
                    let tm = cal.draft_time.clone();
                    let title = std::mem::take(&mut cal.draft_title);
                    cal.add_event(y, m, d, &tm, &title);
                    self.activity.hub.focus_text_target(ActiveTextTarget::CalendarDraft);
                }
                98 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::CalendarTime);
                    self.window.set_typing_focus(true);
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::CalendarDraft);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Screenshot => match cmd {
                0..=2 => {
                    let mode = match cmd {
                        0 => CaptureMode::Fullscreen,
                        1 => CaptureMode::Window,
                        _ => CaptureMode::Region,
                    };
                    let copy_clip = self.activity.hub.screenshot_mut().copy_to_clipboard;
                    let stage = self.activity.hub.screenshot_mut().stage_to_shelf;
                    let hide = self.cfg.hub.screenshot_hide_island;
                    set_external_capture_paused(true);
                    if hide {
                        self.window.set_visible(false);
                        if let Some(ref tw) = self.tb_window {
                            tw.set_visible(false);
                        }
                        std::thread::sleep(Duration::from_millis(85));
                    }
                    let saved = capture_mode(mode, self.window.hwnd, copy_clip);
                    set_external_capture_paused(false);
                    if hide {
                        if !self.is_screenshot_suppressed() {
                            self.window.set_visible(true);
                            if let Some(ref tw) = self.tb_window {
                                tw.set_visible(self.tb_target_reveal > 0.02 || self.tb_reveal_t > 0.02);
                            }
                        }
                    }
                    let sc = self.activity.hub.screenshot_mut();
                    if let Some(ref path) = saved {
                        sc.last_saved_path = Some(path.clone());
                        sc.status_msg = Some(format!("Saved {}", path));
                        if stage && self.cfg.modules.file_tray {
                            let _ = self.shelf.stage_paths(
                                std::slice::from_ref(path),
                                ShelfSourceKind::OriginalRef,
                                &self.cfg.file_shelf,
                                &mut self.activity.file_tray,
                            );
                            self.anim.shelf_stack.set_target(1.0);
                        }
                        if self.cfg.smart.toggles.screenshot {
                            let mut ev = SmartActivityEvent::simple(
                                SysNotifyKind::Screenshot,
                                "screenshot_done",
                                "Screenshot Captured",
                                path.clone(),
                            );
                            ev.launch_target = Some(path.clone());
                            self.push_smart_event(ev);
                        }
                    } else {
                        sc.status_msg = Some("Capture failed".to_string());
                    }
                }
                10 => {
                    let sc = self.activity.hub.screenshot_mut();
                    sc.copy_to_clipboard = !sc.copy_to_clipboard;
                }
                11 => {
                    let sc = self.activity.hub.screenshot_mut();
                    sc.stage_to_shelf = !sc.stage_to_shelf;
                }
                12 => {
                    self.cfg.hub.screenshot_hide_island = !self.cfg.hub.screenshot_hide_island;
                    let _ = self.cfg.save();
                }
                _ => {}
            },
            ToolId::Calculator => match cmd {
                1 => {
                    let c = self.activity.hub.calculator_mut();
                    c.scientific = !c.scientific;
                }
                2 => {
                    let _ = self.activity.hub.calculator_mut().copy_result();
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::CalcExpr);
                    self.window.set_typing_focus(true);
                }
                100..=124 => {
                    let tok = match cmd {
                        100 => "sin(",
                        101 => "cos(",
                        102 => "sqrt(",
                        103 => "^",
                        104 => "C",
                        105 => "7",
                        106 => "8",
                        107 => "9",
                        108 => "/",
                        109 => "DEL",
                        110 => "4",
                        111 => "5",
                        112 => "6",
                        113 => "*",
                        114 => "(",
                        115 => "1",
                        116 => "2",
                        117 => "3",
                        118 => "-",
                        119 => ")",
                        120 => "0",
                        121 => ".",
                        122 => "pi",
                        123 => "+",
                        124 => "=",
                        _ => "",
                    };
                    if !tok.is_empty() {
                        self.activity.hub.calculator_mut().push_token(tok);
                        self.activity.hub.sync_editor_from_model();
                    }
                }
                _ => {}
            },
            ToolId::WorldClock => match cmd {
                1 => {
                    self.cfg.hub.clock_24h = !self.cfg.hub.clock_24h;
                    let _ = self.cfg.save();
                }
                2 => {
                    let zones = self.activity.hub.world_clock_mut().search_zones();
                    if let Some((key, _)) = zones.get(id as usize).cloned() {
                        let wc = self.activity.hub.world_clock_mut();
                        wc.toggle_zone(&key);
                        wc.search_query.clear();
                        self.activity.hub.sync_editor_from_model();
                    }
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::ClockSearch);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::Translator => match cmd {
                1 => {
                    let tr = self.activity.hub.translator_mut();
                    tr.target_lang = tr.target_lang.next();
                }
                2 => {
                    self.cfg.hub.translator_online_allowed = !self.cfg.hub.translator_online_allowed;
                    let _ = self.cfg.save();
                }
                3 => {
                    let online = self.cfg.hub.translator_online_allowed;
                    self.activity.hub.translator_mut().trigger_translate(online, &self.bus);
                }
                4 => {
                    let _ = self.activity.hub.translator_mut().copy_result();
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::TranslatorSource);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::ColorPicker => match cmd {
                1 => {
                    let cp = self.activity.hub.color_picker_mut();
                    if cp.picking {
                        cp.sample_cursor_pixel();
                        cp.commit_current_pick();
                    } else {
                        cp.picking = true;
                        cp.status_msg = Some("Move cursor to color & click or press Space".into());
                        cp.sample_cursor_pixel();
                        self.window.set_typing_focus(true);
                    }
                }
                2..=4 => {
                    let _ = self.activity.hub.color_picker_mut().copy_format(cmd - 2);
                }
                10 => {
                    let cp = self.activity.hub.color_picker_mut();
                    if let Some(c) = cp.history.get(id as usize).copied() {
                        cp.preview_color = c;
                        cp.sync_inputs_from_color();
                        let _ = cp.copy_format(0);
                    }
                    self.activity.hub.sync_editor_from_model();
                }
                97 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::ColorRgb);
                    self.window.set_typing_focus(true);
                }
                98 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::ColorHex);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
            ToolId::NotifCenter => match cmd {
                1 => {
                    self.cfg.smart.notifications.privacy_mode =
                        self.cfg.smart.notifications.privacy_mode.next();
                    let _ = self.cfg.save();
                }
                2 => {
                    self.activity.notif_history.clear();
                }
                3 => {
                    self.push_smart_event(SmartActivityEvent::simple(
                        SysNotifyKind::AppToast,
                        "custom_alert_test",
                        "Custom Alert",
                        "Notification center test alert",
                    ));
                }
                99 => {
                    self.activity.hub.focus_text_target(ActiveTextTarget::NotifSearch);
                    self.window.set_typing_focus(true);
                }
                _ => {}
            },
        }
        self.sync_layout_targets();
    }

    fn handle_left_click(&mut self, px: f32, py: f32) {
        self.activity.pressed_action = None;
        let down_hit = self.pressed_hit.take();
        self.shelf_drag_candidate = None;
        self.hub_drag_candidate = None;
        if let Some(drag_act) = self.dragging_slider.take() {
            self.apply_slider_at(drag_act, px);
            return;
        }
        if !self.activity.expanded {
            if let Some(hit) = self.hit_regions.iter().find(|r| r.contains(px, py)).cloned() {
                match hit.action {
                    HitAction::TimerToggle => {
                        self.focus.toggle(&self.cfg, &mut self.activity.timer);
                        self.sync_timer_visuals();
                        self.sync_layout_targets();
                        return;
                    }
                    HitAction::NotificationDismiss => {
                        if let Some(id) = self.activity.dismiss_active_notification(Instant::now()) {
                            if let Some(ref ne) = self.notif_engine {
                                ne.dismiss_notification(id);
                            }
                        }
                        self.start_notification_contraction();
                        self.sync_layout_targets();
                        return;
                    }
                    HitAction::NotificationOpen => {
                        let (id, aumid, target) = self
                            .activity
                            .notification
                            .as_ref()
                            .map(|n| (n.source_notif_id, n.app_id.clone(), n.launch_target.clone()))
                            .unwrap_or((None, None, None));
                        if target.as_deref() == Some("__xflot_update_install__") {
                            self.activity.dismiss_active_notification(Instant::now());
                            self.start_notification_contraction();
                            self.sync_layout_targets();
                            if self.update_downloaded.is_some() {
                                self.apply_downloaded_update();
                            } else {
                                self.spawn_remote_update_download(true);
                            }
                            return;
                        }
                        if target.as_deref() == Some("__xflot_update_apply__") {
                            self.activity.dismiss_active_notification(Instant::now());
                            self.start_notification_contraction();
                            self.sync_layout_targets();
                            self.apply_downloaded_update();
                            return;
                        }
                        if target.as_deref() == Some("__xflot_update_cancel__") {
                            self.cancel_remote_update_download();
                            return;
                        }
                        launch_notification_target(aumid.as_deref(), target.as_deref());
                        if let Some(nid) = id {
                            if let Some(ref ne) = self.notif_engine {
                                ne.dismiss_notification(nid);
                            }
                        }
                        self.activity.dismiss_active_notification(Instant::now());
                        self.start_notification_contraction();
                        self.sync_layout_targets();
                        return;
                    }
                    HitAction::NotificationTogglePrivacy => {
                        self.activity.toggle_active_privacy(&mut self.cfg);
                        let _ = self.cfg.save();
                        self.dirty_render = true;
                        return;
                    }
                    _ => {}
                }
            }
        }
        if self.activity.expanded {
            let resolved_hit = self
                .hit_regions
                .iter()
                .find(|r| r.contains(px, py))
                .cloned()
                .or_else(|| {
                    down_hit.filter(|dh| {
                        px >= dh.x - 6.0
                            && px <= dh.x + dh.w + 6.0
                            && py >= dh.y - 6.0
                            && py <= dh.y + dh.h + 6.0
                    })
                });
            if let Some(hit) = resolved_hit {
                match hit.action {
                    HitAction::TabSelect(k) => {
                        let idx = match k {
                            ActivityKind::Media => 0,
                            ActivityKind::Timer => 1,
                            ActivityKind::SysMon => 2,
                            ActivityKind::FileTray => 3,
                            ActivityKind::Productivity => 4,
                            ActivityKind::Notifications => 5,
                            ActivityKind::Agents => 6,
                            _ => 0,
                        };
                        let rect = crate::animation::portal::IndicatorRect {
                            x: hit.x,
                            y: hit.y,
                            w: hit.w,
                            h: hit.h,
                            radius: 14.0,
                        };
                        self.anim.tab_portal.select(
                            idx,
                            rect,
                            self.cfg.reduced_motion,
                            self.cfg.animation_speed,
                        );
                        self.activity.active_tab = k;
                        self.activity.nav_focus_idx = Some(idx);
                        if k == ActivityKind::Media && self.cfg.modules.media {
                            if let Some(ref m) = self.media {
                                m.reconcile();
                            }
                        } else if k == ActivityKind::FileTray && self.cfg.modules.file_tray {
                            self.shelf.validate_all_available(&self.cfg.file_shelf, &mut self.activity.file_tray);
                            self.shelf.request_visible_thumbs(&self.activity.file_tray);
                        } else if k == ActivityKind::SysMon && self.cfg.modules.sysmon {
                            self.sysmon.force_due();
                            self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                        } else if k == ActivityKind::Productivity {
                            self.window.set_typing_focus(self.activity.hub.wants_keyboard_typing());
                        } else if k == ActivityKind::Notifications {
                            self.window.set_typing_focus(false);
                        } else if k != ActivityKind::SysMon && !self.is_sysmon_compact_visible() {
                            self.sysmon.suspend();
                        }
                        if k != ActivityKind::Productivity {
                            self.window.release_capture();
                            self.activity.hub.deactivate_transient_interactions();
                            self.activity.hub.release_inactive_resources();
                            self.window.set_typing_focus(false);
                            if matches!(
                                self.activity.hub.nav_state,
                                crate::modules::hub::HubNavState::OpeningTool(_)
                                    | crate::modules::hub::HubNavState::ClosingTool
                                    | crate::modules::hub::HubNavState::RestoringHub
                            ) {
                                self.hub_anim_cancellations =
                                    self.hub_anim_cancellations.saturating_add(1);
                            }
                            if let Some(tool) = self.activity.hub.active_tool {
                                self.activity.hub.nav_state =
                                    crate::modules::hub::HubNavState::ToolActive(tool);
                                self.anim.tool_morph.snap(1.0);
                                self.anim.tool_morph.set_target(1.0);
                            } else {
                                self.activity.hub.close_tool_immediate();
                                self.anim.tool_morph.snap(0.0);
                                self.anim.tool_morph.set_target(0.0);
                            }
                        }
                        self.pressed_hit = None;
                        self.hub_drag_candidate = None;
                        self.sync_layout_targets();
                    }
                    HitAction::MediaPlayPause => {
                        if self.activity.media.active {
                            // Never optimistically flip `is_playing` or waveform before GSMTC confirms.
                            if let Some(ref m) = self.media {
                                m.play_pause_for(&self.activity.media.session_key);
                            }
                            self.dirty_render = true;
                        }
                    }
                    HitAction::MediaNext => {
                        if self.activity.media.active && self.activity.media.can_next {
                            self.last_track_dir = 1.0;
                            if let Some(ref m) = self.media {
                                m.next_for(&self.activity.media.session_key);
                            }
                        }
                    }
                    HitAction::MediaPrev => {
                        if self.activity.media.active && self.activity.media.can_prev {
                            self.last_track_dir = -1.0;
                            if let Some(ref m) = self.media {
                                m.prev_for(&self.activity.media.session_key);
                            }
                        }
                    }
                    HitAction::MediaSeekBar | HitAction::MediaVolumeSlider => {
                        self.apply_slider_at(hit.action, px);
                    }
                    HitAction::MediaSwitchSession => {
                        if self.activity.media.active {
                            if let Some(ref m) = self.media {
                                m.switch_session();
                            }
                        }
                    }
                    HitAction::MediaLaunchSource => {
                        if self.activity.media.active {
                            launch_media_source(&self.activity.media.source_app);
                        }
                    }
                    HitAction::TimerToggle => {
                        self.focus.toggle(&self.cfg, &mut self.activity.timer);
                        self.sync_timer_visuals();
                        self.sync_layout_targets();
                    }
                    HitAction::TimerReset => {
                        self.focus.reset(&self.cfg, &mut self.activity.timer);
                        self.anim.timer_complete_pulse.snap(0.0);
                        self.activity.notification = None;
                        self.sync_timer_visuals();
                        self.sync_layout_targets();
                    }
                    HitAction::TimerSkip => {
                        self.focus.skip_phase(&self.cfg, &mut self.activity.timer);
                        self.anim.timer_complete_pulse.snap(0.0);
                        self.sync_timer_visuals();
                        self.sync_layout_targets();
                    }
                    HitAction::TimerSelectMode(mode) => {
                        let rect = crate::animation::portal::IndicatorRect {
                            x: hit.x,
                            y: hit.y,
                            w: hit.w,
                            h: hit.h,
                            radius: 11.0,
                        };
                        self.anim.focus_mode_portal.select(
                            mode.index(),
                            rect,
                            self.cfg.reduced_motion,
                            self.cfg.animation_speed,
                        );
                        self.focus.select_mode(mode, &self.cfg, &mut self.activity.timer);
                        self.anim.timer_complete_pulse.snap(0.0);
                        self.sync_timer_visuals();
                        self.sync_layout_targets();
                    }
                    HitAction::TimerToggleDnd => {
                        self.focus.toggle_dnd(&self.cfg, &mut self.activity.timer);
                        self.dirty_render = true;
                    }
                    HitAction::TimerStepDuration(delta) => {
                        self.focus.adjust_minutes(delta, &self.cfg, &mut self.activity.timer);
                        self.sync_timer_visuals();
                        self.sync_layout_targets();
                    }
                    HitAction::SysMonToggleEnabled => {
                        self.cfg.modules.sysmon = !self.cfg.modules.sysmon;
                        let _ = self.cfg.save();
                        if self.cfg.modules.sysmon {
                            self.sysmon.force_due();
                            self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                    let reminders = self.activity.hub.poll_reminders(&self.cfg.hub);
                    for ev in reminders {
                        self.push_smart_event(ev);
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::WorldClock)
                    {
                        self.dirty_render = true;
                    }
                        } else {
                            self.sysmon.suspend();
                            self.activity.sysmon.clear_live();
                        }
                        let am = self.active_media_info();
                        let gdiag = self.current_glass_diagnostics();
                        if let Some(ref mut wnd) = self.settings_wnd {
                            if !wnd.is_closed() {
                                let snap = self.profiler.sample_system();
                                wnd.update_perf(snap, &self.cfg, am, self.activity.notif_access.clone(), self.activity.notif_history.len(), gdiag);
                            }
                        }
                        self.sync_layout_targets();
                    }
                    HitAction::SysMonSetPerfMode(mode) => {
                        let rect = crate::animation::portal::IndicatorRect {
                            x: hit.x,
                            y: hit.y,
                            w: hit.w,
                            h: hit.h,
                            radius: 10.0,
                        };
                        self.anim.sys_perf_portal.select(
                            mode.index(),
                            rect,
                            self.cfg.reduced_motion,
                            self.cfg.animation_speed,
                        );
                        self.cfg.sysmon.perf_mode = mode;
                        let _ = self.cfg.save();
                        if self.cfg.modules.sysmon {
                            self.sysmon.force_due();
                            self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                    let reminders = self.activity.hub.poll_reminders(&self.cfg.hub);
                    for ev in reminders {
                        self.push_smart_event(ev);
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::WorldClock)
                    {
                        self.dirty_render = true;
                    }
                        }
                        self.dirty_render = true;
                    }
                    HitAction::SysMonToggleCompact => {
                        self.cfg.sysmon.compact_enabled = !self.cfg.sysmon.compact_enabled;
                        let _ = self.cfg.save();
                        self.sync_layout_targets();
                    }
                    HitAction::SysMonToggleCard(card) => {
                        if self.activity.sysmon.expanded_card == Some(card) {
                            self.activity.sysmon.expanded_card = None;
                            self.anim.sys_card_expand.set_target(0.0);
                        } else {
                            self.activity.sysmon.expanded_card = Some(card);
                            self.activity.sysmon.anim_card = Some(card);
                            self.anim.sys_card_expand.set_target(1.0);
                            if self.cfg.modules.sysmon
                                && matches!(
                                    card,
                                    SysCardKind::Processes | SysCardKind::Cpu | SysCardKind::Ram
                                )
                            {
                                self.sysmon.force_due();
                                self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                    let reminders = self.activity.hub.poll_reminders(&self.cfg.hub);
                    for ev in reminders {
                        self.push_smart_event(ev);
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::WorldClock)
                    {
                        self.dirty_render = true;
                    }
                            }
                        }
                        self.sync_layout_targets();
                    }
                    HitAction::SysMonCloseDetail => {
                        self.activity.sysmon.expanded_card = None;
                        self.anim.sys_card_expand.set_target(0.0);
                        self.sync_layout_targets();
                    }
                    HitAction::SysMonSelectGpu(opt) => {
                        self.cfg.sysmon.selected_gpu = opt;
                        let _ = self.cfg.save();
                        if self.cfg.modules.sysmon {
                            self.sysmon.force_due();
                            self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                    let reminders = self.activity.hub.poll_reminders(&self.cfg.hub);
                    for ev in reminders {
                        self.push_smart_event(ev);
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::WorldClock)
                    {
                        self.dirty_render = true;
                    }
                        }
                        self.dirty_render = true;
                    }
                    HitAction::SysMonMoveCard(card, dir) => {
                        self.cfg.sysmon.move_card(card, dir);
                        let _ = self.cfg.save();
                        self.dirty_render = true;
                    }
                    HitAction::SysMonHideCard(card) => {
                        self.cfg.sysmon.hide_card(card);
                        self.activity.sysmon.expanded_card = None;
                        self.anim.sys_card_expand.set_target(0.0);
                        let _ = self.cfg.save();
                        self.sync_layout_targets();
                    }
                    HitAction::SysMonRestoreCards => {
                        self.cfg.sysmon.restore_default_cards();
                        let _ = self.cfg.save();
                        self.sync_layout_targets();
                    }
                    HitAction::VolumeStep(d) => {
                        step_volume(d);
                        let (lvl, muted) = get_volume_state();
                        self.activity.volume_level = lvl;
                        self.activity.volume_muted = muted;
                        self.anim.volume_smooth.set_target(if muted { 0.0 } else { lvl });
                        self.dirty_render = true;
                    }
                    HitAction::ToggleMute => {
                        toggle_mute();
                        let (lvl, muted) = get_volume_state();
                        self.activity.volume_level = lvl;
                        self.activity.volume_muted = muted;
                        self.anim.volume_smooth.set_target(if muted { 0.0 } else { lvl });
                        self.dirty_render = true;
                    }
                    HitAction::OpenSettings => self.open_settings(),
                    HitAction::ClearFiles => {
                        self.shelf.clear_shelf(&self.cfg.file_shelf, &mut self.activity.file_tray);
                        self.anim.shelf_stack.set_target(if self.activity.file_tray.is_empty() { 0.0 } else { 1.0 });
                        self.sync_layout_targets();
                    }
                    HitAction::LaunchFile(idx) => {
                        if let Some(it) = self.activity.file_tray.items.get(idx).cloned() {
                            if let Some(p) = self.shelf.validate_item_available(it.id, &mut self.activity.file_tray) {
                                launch_path(&p);
                            }
                        }
                    }
                    HitAction::ShelfToggleView => {
                        self.activity.file_tray.view_mode = match self.activity.file_tray.view_mode {
                            crate::core::config::ShelfViewMode::Grid => crate::core::config::ShelfViewMode::List,
                            crate::core::config::ShelfViewMode::List => crate::core::config::ShelfViewMode::Grid,
                        };
                        self.cfg.file_shelf.view_mode = self.activity.file_tray.view_mode;
                        let _ = self.cfg.save();
                        self.activity.file_tray.scroll_offset = self.activity.file_tray.clamped_offset();
                        self.shelf.request_visible_thumbs(&self.activity.file_tray);
                        self.sync_layout_targets();
                    }
                    HitAction::ShelfPasteClipboard => {
                        let sum = self.shelf.stage_from_clipboard(
                            self.window.hwnd,
                            &self.cfg.file_shelf,
                            &mut self.activity.file_tray,
                        );
                        if sum.added > 0 || sum.bumped > 0 {
                            if !self.cfg.reduced_motion && !self.cfg.ultra_low_resource {
                                self.anim.shelf_absorb.value = 1.0;
                                self.anim.shelf_absorb.set_target(0.0);
                            }
                            self.anim.shelf_stack.set_target(1.0);
                        }
                        self.sync_layout_targets();
                    }
                    HitAction::ShelfScroll(dir) => {
                        let cap = self.activity.file_tray.visible_capacity();
                        let max_off = self.activity.file_tray.len().saturating_sub(cap);
                        let cur = self.activity.file_tray.clamped_offset() as i32;
                        let next = (cur + dir).clamp(0, max_off as i32) as usize;
                        self.activity.file_tray.scroll_offset = next;
                        self.shelf.request_visible_thumbs(&self.activity.file_tray);
                        self.dirty_render = true;
                    }
                    HitAction::ShelfSelectItem(id) => {
                        if self.activity.file_tray.selected_id == Some(id) {
                            if let Some(p) = self.shelf.validate_item_available(id, &mut self.activity.file_tray) {
                                launch_path(&p);
                            }
                            self.dirty_render = true;
                        } else {
                            self.activity.file_tray.selected_id = Some(id);
                            self.sync_layout_targets();
                        }
                    }
                    HitAction::ShelfOpenItem(id) => {
                        if let Some(p) = self.shelf.validate_item_available(id, &mut self.activity.file_tray) {
                            launch_path(&p);
                        }
                        self.dirty_render = true;
                    }
                    HitAction::ShelfCopyPath(id) => {
                        if let Some(p) = self.shelf.validate_item_available(id, &mut self.activity.file_tray) {
                            if let Some(ref mut se) = self.sys_events {
                                se.note_self_clipboard_write();
                            }
                            self.shelf.copy_path_to_clipboard(self.window.hwnd, &p, &mut self.activity.file_tray);
                        }
                        self.dirty_render = true;
                    }
                    HitAction::ShelfRevealItem(id) => {
                        if let Some(p) = self.shelf.validate_item_available(id, &mut self.activity.file_tray) {
                            self.shelf.reveal_in_explorer(&p);
                        }
                        self.dirty_render = true;
                    }
                    HitAction::ShelfPinItem(id) => {
                        self.shelf.toggle_pin(id, &self.cfg.file_shelf, &mut self.activity.file_tray);
                        self.shelf.request_visible_thumbs(&self.activity.file_tray);
                        self.sync_layout_targets();
                    }
                    HitAction::ShelfRemoveItem(id) => {
                        self.shelf.remove_item(id, &self.cfg.file_shelf, &mut self.activity.file_tray);
                        self.anim.shelf_stack.set_target(if self.activity.file_tray.is_empty() { 0.0 } else { 1.0 });
                        self.sync_layout_targets();
                    }
                    HitAction::HubSelectTool(tool) => {
                        if self.diag_flags.screenshot_module && tool == ToolId::Screenshot {
                            self.dirty_render = true;
                            return;
                        }
                        let origin = (hit.x, hit.y, hit.w, hit.h);
                        self.pressed_hit = None;
                        self.hub_drag_candidate = None;
                        self.activity.pressed_action = None;
                        self.activity.hovered_action = None;
                        self.activity.hub.open_tool(tool, Some(origin), &self.cfg.hub);
                        self.anim.tool_morph.snap(0.0);
                        self.anim.tool_morph.set_target(1.0);
                        self.window.set_typing_focus(self.activity.hub.wants_keyboard_typing());
                        self.sync_layout_targets();
                    }
                    HitAction::HubBackToGrid => {
                        self.pressed_hit = None;
                        self.hub_drag_candidate = None;
                        self.activity.pressed_action = None;
                        self.activity.hovered_action = None;
                        self.activity.hub.close_tool();
                        self.anim.tool_morph.set_target(0.0);
                        self.window.set_typing_focus_with_restore(false, true);
                        self.sync_layout_targets();
                    }
                    HitAction::HubToggleLayout => {
                        self.cfg.hub.layout_mode = match self.cfg.hub.layout_mode {
                            crate::core::config::HubLayoutMode::Grid => crate::core::config::HubLayoutMode::List,
                            crate::core::config::HubLayoutMode::List => crate::core::config::HubLayoutMode::Grid,
                        };
                        let _ = self.cfg.save();
                        self.sync_layout_targets();
                    }
                    HitAction::HubCustomizeToggle => {
                        self.activity.hub.customize_mode = !self.activity.hub.customize_mode;
                        self.dirty_render = true;
                    }
                    HitAction::HubPinTool(tool) => {
                        self.cfg.hub.toggle_pin(tool);
                        let _ = self.cfg.save();
                        self.dirty_render = true;
                    }
                    HitAction::HubToggleToolEnabled(tool) => {
                        self.cfg.hub.toggle_tool(tool);
                        let _ = self.cfg.save();
                        self.sync_layout_targets();
                    }
                    HitAction::HubRestoreDefault => {
                        self.cfg.hub.restore_default();
                        let _ = self.cfg.save();
                        self.sync_layout_targets();
                    }
                    HitAction::HubToolAction(tool, cmd, id) => {
                        self.execute_hub_tool_action(tool, cmd, id);
                    }
                    HitAction::AgentToggleSubView(show_widgets) => {
                        self.ai_bridge.sessions.subview_widgets = show_widgets;
                        self.sync_bridge_ui_view();
                        self.dirty_render = true;
                    }
                    HitAction::AgentApprove(ui_id) => {
                        if let Some(sess) = self.ai_bridge.sessions.resolve_approval(ui_id, true) {
                            let payload = serde_json::json!({
                                "session_id": sess.session_id,
                                "client_id": sess.client_id,
                                "decision": "approved",
                            });
                            self.ai_bridge.events.emit(BridgeEventKind::AgentActivityChanged, "approval_decision", payload);
                            self.sync_bridge_ui_view();
                            self.sync_layout_targets();
                        }
                    }
                    HitAction::AgentReject(ui_id) => {
                        if let Some(sess) = self.ai_bridge.sessions.resolve_approval(ui_id, false) {
                            let payload = serde_json::json!({
                                "session_id": sess.session_id,
                                "client_id": sess.client_id,
                                "decision": "rejected",
                            });
                            self.ai_bridge.events.emit(BridgeEventKind::AgentActivityChanged, "approval_decision", payload);
                            self.sync_bridge_ui_view();
                            self.sync_layout_targets();
                        }
                    }
                    HitAction::AgentDismiss(ui_id) => {
                        if self.ai_bridge.sessions.dismiss_by_ui_id(ui_id) {
                            self.sync_bridge_ui_view();
                            self.sync_layout_targets();
                        }
                    }
                    HitAction::WidgetAction(ui_id, act_idx) => {
                        self.execute_widget_action(ui_id, act_idx);
                    }
                    HitAction::NotificationDismiss
                    | HitAction::NotificationOpen
                    | HitAction::NotificationTogglePrivacy
                    | HitAction::NotificationPrev
                    | HitAction::NotificationNext
                    | HitAction::CopyClipboard(_) => {}
                }
                return;
            }
            // Do not accidentally collapse when clicking inside Hub body gutters between cards
            if self.activity.active_tab == ActivityKind::Productivity
                && self.last_main_rect.contains_padded(px, py, 0.0)
                && py >= self.last_main_rect.y + 44.0
            {
                return;
            }
            // Clicking outside controls inside expanded or header collapses it
            self.activity.expanded = false;
            self.window.set_typing_focus_with_restore(false, true);
            self.sync_layout_targets();
            return;
        }

        match self.cfg.click_behavior {
            ClickBehavior::ToggleExpand => {
                self.activity.expanded = !self.activity.expanded;
                if self.activity.expanded
                    && self.activity.active_tab == ActivityKind::Media
                    && self.cfg.modules.media
                {
                    if let Some(ref m) = self.media {
                        m.reconcile();
                    }
                }
                self.sync_layout_targets();
            }
            ClickBehavior::TogglePlayPause => {
                if self.activity.media.active {
                    if let Some(ref m) = self.media {
                        m.play_pause_for(&self.activity.media.session_key);
                    }
                } else {
                    self.activity.expanded = true;
                    if self.activity.active_tab == ActivityKind::Media && self.cfg.modules.media {
                        if let Some(ref m) = self.media {
                            m.reconcile();
                        }
                    }
                    self.sync_layout_targets();
                }
            }
            ClickBehavior::OpenSettings => self.open_settings(),
        }
    }

    fn handle_key_input(&mut self, vk: u32, shift: bool, ctrl: bool, _alt: bool) {
        use crate::modules::hub::ActiveTextTarget;
        self.ignore_next_cr = false;

        // Space / Enter locks live ColorPicker pick when screen sampling is active
        if (vk == 0x20 || vk == 0x0D)
            && self.activity.expanded
            && self.activity.active_tab == ActivityKind::Productivity
            && self.activity.hub.active_tool == Some(ToolId::ColorPicker)
        {
            if let Some(ref mut cp) = self.activity.hub.color_picker {
                if cp.picking {
                    cp.sample_cursor_pixel();
                    cp.commit_current_pick();
                    self.dirty_render = true;
                    if vk == 0x0D {
                        self.ignore_next_cr = true;
                    }
                    return;
                }
            }
        }

        // Escape (0x1B) cancels task edit first, otherwise closes active Hub tool, else collapses island
        if vk == 0x1B && self.activity.expanded {
            if self.activity.active_tab == ActivityKind::Productivity {
                if matches!(self.activity.hub.text_focus, Some(ActiveTextTarget::TaskEdit(_))) {
                    self.activity.hub.tasks_mut().cancel_edit_task();
                    self.activity.hub.focus_text_target(ActiveTextTarget::TaskDraft);
                    self.dirty_render = true;
                    return;
                }
                if self.activity.hub.active_tool.is_some() {
                    self.pressed_hit = None;
                    self.hub_drag_candidate = None;
                    self.activity.pressed_action = None;
                    self.activity.hovered_action = None;
                    self.activity.hub.close_tool();
                    self.anim.tool_morph.set_target(0.0);
                    self.window.set_typing_focus_with_restore(false, true);
                    self.sync_layout_targets();
                    return;
                }
            }
            self.pressed_hit = None;
            self.hub_drag_candidate = None;
            self.activity.expanded = false;
            self.window.set_typing_focus_with_restore(false, true);
            self.sync_layout_targets();
            return;
        }

        // Route editing & navigation keys (Backspace, Delete, Arrows, Home/End, Ctrl+A/C/V/X/Z/Y)
        // when typing inside any Productivity Hub input target.
        let can_route_edit = self.activity.expanded
            && self.activity.active_tab == ActivityKind::Productivity
            && self.activity.hub.active_tool.is_some()
            && self.activity.hub.text_focus.is_some();

        if can_route_edit {
            if vk == 0x0D {
                match self.activity.hub.text_focus {
                    Some(ActiveTextTarget::SearchQuery) => {
                        self.ignore_next_cr = true;
                        self.execute_hub_tool_action(ToolId::Search, 1, 0);
                        return;
                    }
                    Some(
                        ActiveTextTarget::TaskDraft
                        | ActiveTextTarget::TaskEdit(_)
                        | ActiveTextTarget::TaskDue
                        | ActiveTextTarget::CalendarDraft
                        | ActiveTextTarget::CalendarTime
                        | ActiveTextTarget::TranslatorSource
                        | ActiveTextTarget::CalcExpr
                        | ActiveTextTarget::ColorHex
                        | ActiveTextTarget::ColorRgb,
                    ) => {
                        self.ignore_next_cr = true;
                        let _ = self
                            .activity
                            .hub
                            .handle_char_input('\r', &self.cfg.hub, &self.bus);
                        self.dirty_render = true;
                        return;
                    }
                    Some(ActiveTextTarget::NoteBody) => {
                        return;
                    }
                    _ => {}
                }
            }
            if matches!(
                vk,
                0x08 | 0x2E | 0x23 | 0x24 | 0x25 | 0x26 | 0x27 | 0x28
            ) || (ctrl && matches!(vk, 0x41 | 0x43 | 0x56 | 0x58 | 0x59 | 0x5A))
            {
                if self
                    .activity
                    .hub
                    .handle_key_command(vk, shift, ctrl, &self.cfg.hub)
                {
                    if self.activity.hub.active_tool == Some(ToolId::Search) {
                        self.activity.hub.refresh_search(&self.cfg.hub);
                    }
                    self.dirty_render = true;
                }
                return;
            }
        }

        // Enter (0x0D) / Space (0x20) in Productivity Hub grid activates focused card
        if (vk == 0x0D || vk == 0x20)
            && self.activity.expanded
            && self.activity.active_tab == ActivityKind::Productivity
            && self.activity.hub.active_tool.is_none()
        {
            let tools = if self.activity.hub.customize_mode {
                self.cfg.hub.normalized_order()
            } else {
                self.cfg.hub.enabled_tools()
            };
            if let Some(tool) = self.activity.hub.focused_tool(&tools) {
                self.activity.hub.open_tool(tool, None, &self.cfg.hub);
                self.anim.tool_morph.snap(0.0);
                self.anim.tool_morph.set_target(1.0);
                self.window
                    .set_typing_focus(self.activity.hub.wants_keyboard_typing());
                self.sync_layout_targets();
                return;
            }
        }
        // Enter / Space on Preferences nav item opens Settings
        if (vk == 0x0D || vk == 0x20)
            && self.activity.expanded
            && !self.activity.hub.wants_keyboard_typing()
            && self.activity.nav_focus_idx == Some(7)
        {
            self.open_settings();
            return;
        }
        if self.activity.expanded
            && !self.activity.hub.wants_keyboard_typing()
            && matches!(vk, 0x09 | 0x25 | 0x26 | 0x27 | 0x28)
        {
            let in_hub_grid = self.activity.active_tab == ActivityKind::Productivity
                && self.activity.hub.active_tool.is_none();
            let tools = if self.activity.hub.customize_mode {
                self.cfg.hub.normalized_order()
            } else {
                self.cfg.hub.enabled_tools()
            };
            if in_hub_grid && vk == 0x28 && self.activity.hub.focused_index.is_none() {
                if !tools.is_empty() {
                    self.activity.hub.focused_index = Some(0);
                    self.dirty_render = true;
                }
                return;
            }
            if in_hub_grid && self.activity.hub.focused_index.is_some() {
                match vk {
                    0x26 => {
                        let cur = self.activity.hub.focused_index.unwrap_or(0);
                        if cur < 4
                            && self.cfg.hub.layout_mode == crate::core::config::HubLayoutMode::Grid
                        {
                            self.activity.hub.focused_index = None;
                        } else {
                            self.activity
                                .hub
                                .step_focus(0, -1, self.cfg.hub.layout_mode, tools.len());
                        }
                    }
                    0x28 => self
                        .activity
                        .hub
                        .step_focus(0, 1, self.cfg.hub.layout_mode, tools.len()),
                    0x25 => self
                        .activity
                        .hub
                        .step_focus(-1, 0, self.cfg.hub.layout_mode, tools.len()),
                    0x27 | 0x09 => self
                        .activity
                        .hub
                        .step_focus(1, 0, self.cfg.hub.layout_mode, tools.len()),
                    _ => {}
                }
                self.dirty_render = true;
                return;
            }
            let cur_slot = self.activity.nav_focus_idx.unwrap_or(match self.activity.active_tab {
                ActivityKind::Media => 0,
                ActivityKind::Timer => 1,
                ActivityKind::SysMon => 2,
                ActivityKind::FileTray => 3,
                ActivityKind::Productivity => 4,
                ActivityKind::Notifications => 5,
                ActivityKind::Agents => 6,
                _ => 0,
            });
            let next_slot = if vk == 0x25 {
                (cur_slot + 7) % 8
            } else {
                (cur_slot + 1) % 8
            };
            self.activity.nav_focus_idx = Some(next_slot);
            const TABS: [ActivityKind; 7] = [
                ActivityKind::Media,
                ActivityKind::Timer,
                ActivityKind::SysMon,
                ActivityKind::FileTray,
                ActivityKind::Productivity,
                ActivityKind::Notifications,
                ActivityKind::Agents,
            ];
            if next_slot < TABS.len() {
                self.activity.active_tab = TABS[next_slot];
                if self.activity.active_tab != ActivityKind::Productivity {
                    self.window.set_typing_focus_with_restore(false, true);
                }
                self.sync_layout_targets();
            } else {
                self.dirty_render = true;
            }
        }
    }

    /// Runs a real, instrumented benchmark across all Dynamic Island states.
    pub fn run_benchmark(&mut self) {
        let snap_idle = self.profiler.sample_system();

        // Simulate Compact Media
        self.activity.media.active = true;
        self.activity.media.title = "Midnight City (Remastered)".to_string();
        self.activity.media.artist = "M83 · Spotify".to_string();
        self.activity.media.source_label = "Spotify".to_string();
        self.activity.media.source_kind = MediaSourceKind::Spotify;
        self.activity.media.is_playing = true;
        self.activity.media.is_live = false;
        self.activity.media.has_duration = true;
        self.activity.media.can_seek = true;
        self.activity.media.can_prev = true;
        self.activity.media.can_next = true;
        self.activity.media.duration_ms = 244_000;
        self.activity.media.position_ms = 92_000;
        self.sync_layout_targets();
        for _ in 0..90 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        let snap_compact = self.profiler.sample_system();

        // Simulate Split Island (Media + Timer)
        self.activity.timer.state = TimerState::Running;
        self.sync_layout_targets();
        for _ in 0..90 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }

        // Simulate Expanded
        self.activity.expanded = true;
        self.sync_layout_targets();
        for _ in 0..90 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        let snap_active = self.profiler.sample_system();

        // Simulate SysMon Bento Dashboard (live D3DKMT + lightweight PDH + 6-card Bento)
        let prev_sysmon = self.cfg.modules.sysmon;
        self.cfg.modules.sysmon = true;
        self.activity.active_tab = ActivityKind::SysMon;
        self.sync_layout_targets();
        // Warmup sample #1 (primes PDH/D3DKMT baseline)
        let s0 = self.sysmon.collect_sample(&self.cfg, true, false);
        self.activity.sysmon.apply_sample(s0);
        std::thread::sleep(Duration::from_millis(25));
        let t_sys_sample = Instant::now();
        for _ in 0..4 {
            let s = self.sysmon.collect_sample(&self.cfg, true, false);
            self.activity.sysmon.apply_sample(s);
        }
        let sample_ms = t_sys_sample.elapsed().as_secs_f64() * 1000.0 / 4.0;
        self.sync_sysmon_smoothing(false);
        for _ in 0..90 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        let snap_sysmon = self.profiler.sample_system();
        self.sysmon.suspend();
        self.activity.sysmon.clear_live();
        self.cfg.modules.sysmon = prev_sysmon;

        // Simulate Productivity Hub + Calculator tool + release check
        self.apply_demo_state("productivity_hub");
        for _ in 0..45 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        self.apply_demo_state("hub_calculator");
        for _ in 0..45 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        self.activity.hub.close_tool();
        self.activity.hub.release_inactive_resources();
        self.activity.active_tab = ActivityKind::Media;

        // Simulate Hidden (Gaming Mode) -> restore
        self.activity.expanded = false;
        self.activity.gaming_hidden = true;
        self.sync_layout_targets();
        for _ in 0..60 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        self.activity.gaming_hidden = false;
        self.sync_layout_targets();
        for _ in 0..60 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }

        // Stability / Leak check (200 more render cycles)
        for _ in 0..200 {
            self.anim.step(1.0 / 120.0, &self.cfg);
            self.render_once();
        }
        let snap_end = self.profiler.sample_system();

        // Benchmark Liquid Glass Taskbar Disabled vs Companion Enabled across Eco / Balanced / Ultra
        let prev_tb_mode = self.cfg.taskbar.mode;
        let prev_q = self.cfg.glass_quality;
        self.cfg.taskbar.mode = TaskbarOperatingMode::Disabled;
        self.sync_taskbar_lifecycle();
        let snap_tb_disabled = self.profiler.sample_system();

        self.cfg.taskbar.mode = TaskbarOperatingMode::Companion;
        self.sync_taskbar_lifecycle();
        self.tb_state.apply_demo_items();
        if let Some(ref mut g) = self.tb_glass_engine {
            g.sampler.synthetic_fallback = true;
        }
        let mut tier_ms = [0.0f64; 3];
        for (ti, qm) in [GlassQualityMode::Eco, GlassQualityMode::Balanced, GlassQualityMode::Ultra].iter().enumerate() {
            self.cfg.glass_quality = *qm;
            let t0 = Instant::now();
            for _ in 0..40 {
                self.render_taskbar();
            }
            tier_ms[ti] = t0.elapsed().as_secs_f64() * 1000.0 / 40.0;
        }
        let snap_tb_enabled = self.profiler.sample_system();
        if let Some(ref mut g) = self.tb_glass_engine {
            g.sampler.synthetic_fallback = false;
        }
        self.cfg.glass_quality = prev_q;
        self.cfg.taskbar.mode = prev_tb_mode;
        self.sync_taskbar_lifecycle();

        let report = format!(
            "=== xflot Native Benchmark Suite ===\n\
             Adapter Mode: {}\n\
             Startup: {:.2} ms | Idle Working Set: {:.2} MB | Idle Private Bytes: {:.2} MB\n\
             Compact Working Set: {:.2} MB | Active/Expanded Working Set: {:.2} MB | Post-Stress Working Set: {:.2} MB\n\
             SysMon Bento Working Set: {:.2} MB | Avg SysMon PDH Sample: {:.2} ms | Process CPU: {:.2}%\n\
             Avg Frame Time (incl. VSync): {:.3} ms | Max Frame Time: {:.3} ms | Frames: {} | Drops: {}\n\
             Taskbar Disabled Working Set: {:.2} MB | Taskbar Companion Working Set: {:.2} MB (+{:.2} MB)\n\
             Liquid Glass Taskbar Frame (Eco / Balanced / Ultra): {:.3} ms / {:.3} ms / {:.3} ms\n\
             Memory Delta (Stress - Compact): {:.3} MB\n",
            if self.device.is_warp { "WARP (Headless/Software)" } else { "Hardware GPU (D3D11/D2D/DComp)" },
            snap_idle.startup_ms,
            snap_idle.working_set_mb,
            snap_idle.private_bytes_mb,
            snap_compact.working_set_mb,
            snap_active.working_set_mb,
            snap_end.working_set_mb,
            snap_sysmon.working_set_mb,
            sample_ms,
            snap_sysmon.cpu_pct,
            snap_end.avg_frame_ms,
            snap_end.max_frame_ms,
            snap_end.frames_rendered,
            snap_end.frame_drops,
            snap_tb_disabled.working_set_mb,
            snap_tb_enabled.working_set_mb,
            (snap_tb_enabled.working_set_mb - snap_tb_disabled.working_set_mb).max(0.0),
            tier_ms[0],
            tier_ms[1],
            tier_ms[2],
            snap_end.private_bytes_mb - snap_compact.private_bytes_mb,
        );
        print!("{}", report);
        let _ = std::fs::write("benchmark_report.txt", &report);
    }

    pub fn apply_demo_state(&mut self, state: &str) {
        self.activity.notification = None;
        self.activity.foreground_app_obscuring = false;
        self.activity.hover_revealed = false;
        match state {
            "peek" => {
                self.activity.media.active = true;
                self.activity.media.title = "Resonance".to_string();
                self.activity.media.is_playing = true;
                self.activity.expanded = false;
                self.activity.foreground_app_obscuring = true;
                self.anim.expand_t.snap(0.0);
                self.anim.peek_t.snap(1.0);
            }
            "dormant" => {
                self.activity.media.active = false;
                self.activity.timer.state = TimerState::Idle;
                self.activity.expanded = false;
                self.anim.expand_t.snap(0.0);
                self.anim.peek_t.snap(0.0);
            }
            "compact" => {
                self.activity.media.active = true;
                self.activity.media.title = "Resonance".to_string();
                self.activity.media.artist = "HOME · Spotify".to_string();
                self.activity.media.source_label = "Spotify".to_string();
                self.activity.media.source_kind = MediaSourceKind::Spotify;
                self.activity.media.is_playing = true;
                self.activity.media.is_live = false;
                self.activity.media.has_duration = true;
                self.activity.media.duration_ms = 212_000;
                self.activity.media.position_ms = 88_000;
                self.activity.timer.state = TimerState::Idle;
                self.activity.expanded = false;
                self.anim.expand_t.snap(0.0);
                self.anim.progress_smooth.snap(88_000.0 / 212_000.0);
            }
            "split" => {
                self.activity.media.active = true;
                self.activity.media.title = "Resonance".to_string();
                self.activity.media.artist = "HOME · Spotify".to_string();
                self.activity.media.source_label = "Spotify".to_string();
                self.activity.media.source_kind = MediaSourceKind::Spotify;
                self.activity.media.is_playing = true;
                self.activity.media.is_live = false;
                self.activity.media.has_duration = true;
                self.activity.media.duration_ms = 212_000;
                self.activity.media.position_ms = 88_000;
                self.activity.timer.mode = crate::activity::types::TimerMode::Focus;
                self.activity.timer.state = TimerState::Running;
                self.activity.timer.total_seconds = 25 * 60;
                self.activity.timer.seconds = 18 * 60 + 42;
                self.activity.expanded = false;
                self.anim.expand_t.snap(0.0);
                self.anim.timer_play_morph.snap(1.0);
                self.anim.timer_progress.snap((18.0 * 60.0 + 42.0) / (25.0 * 60.0));
                self.anim.progress_smooth.snap(88_000.0 / 212_000.0);
            }
            "notification" => {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::Volume,
                    "volume",
                    "Volume 68%",
                    "Speakers (Realtek Audio)",
                );
                ev.level = Some(0.68);
                ev.delta_dir = 1;
                ev.duration_ms_override = Some(30_000);
                self.push_smart_event(ev);
                self.activity.timer.state = TimerState::Idle;
                self.activity.expanded = false;
                self.anim.expand_t.snap(0.0);
                self.anim.notif_level_smooth.snap(0.68);
            }
            "smart_toast" => {
                self.activity.timer.state = TimerState::Idle;
                self.activity.notification = None;
                self.activity.notif_queue.clear();
                self.activity.expanded = false;
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::AppToast,
                    "toast:whatsapp",
                    "Alex Rivera",
                    "Sent the updated release build link",
                );
                ev.app_id = Some("WhatsAppDesktop".into());
                ev.app_name = Some("WhatsApp".into());
                ev.arrival_time = Some("14:32".into());
                ev.duration_ms_override = Some(30_000);
                let mut demo_cfg = self.cfg.clone();
                demo_cfg.smart.toggles.app_notifications = true;
                demo_cfg.smart.notifications.enabled = true;
                let now = Instant::now();
                self.activity.push_smart_activity(ev.clone(), &demo_cfg, false, false, now);
                ev.title = "Alex Rivera".into();
                ev.subtitle = "Can you verify the Smart Live Activity?".into();
                self.activity.push_smart_activity(ev, &demo_cfg, false, false, now);
                self.anim.expand_t.snap(0.0);
            }
            "smart_download" => {
                self.activity.timer.state = TimerState::Idle;
                self.activity.notification = None;
                self.activity.notif_queue.clear();
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::DownloadProgress,
                    "dl:fedora.iso",
                    "Downloading Fedora-Workstation.iso",
                    "1.4 GB · 18.2 MB/s",
                );
                ev.level = Some(0.64);
                ev.is_ongoing = true;
                self.activity.push_smart_activity(ev, &self.cfg, false, false, Instant::now());
                self.activity.expanded = false;
                self.anim.expand_t.snap(0.0);
                self.anim.notif_level_smooth.snap(0.64);
            }
            "expanded" => {
                self.activity.media.active = true;
                self.activity.media.title = "Resonance".to_string();
                self.activity.media.artist = "HOME · Odyssey".to_string();
                self.activity.media.source_label = "Spotify".to_string();
                self.activity.media.source_kind = MediaSourceKind::Spotify;
                self.activity.media.session_count = 2;
                self.activity.media.session_index = 0;
                self.activity.media.can_seek = true;
                self.activity.media.can_prev = true;
                self.activity.media.can_next = true;
                self.activity.media.is_playing = true;
                self.activity.media.is_live = false;
                self.activity.media.has_duration = true;
                self.activity.media.duration_ms = 212_000;
                self.activity.media.position_ms = 114_000;
                self.anim.play_morph.snap(1.0);
                self.anim.expand_t.snap(1.0);
                self.anim.progress_smooth.snap(114_000.0 / 212_000.0);
                self.activity.timer.state = TimerState::Idle;
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Media;
            }
            "focus_compact" => {
                self.activity.media.active = false;
                self.activity.timer.state = TimerState::Running;
                self.activity.timer.mode = crate::activity::types::TimerMode::Focus;
                self.activity.timer.total_seconds = 25 * 60;
                self.activity.timer.seconds = 18 * 60 + 42;
                self.activity.timer.completed_in_cycle = 2;
                self.activity.timer.today_sessions = 2;
                self.activity.timer.today_focus_seconds = 50 * 60;
                self.activity.expanded = false;
                self.anim.expand_t.snap(0.0);
                self.anim.timer_play_morph.snap(1.0);
                self.anim.timer_progress.snap((18.0 * 60.0 + 42.0) / (25.0 * 60.0));
            }
            "focus_expanded" => {
                self.activity.media.active = false;
                self.activity.timer.state = TimerState::Running;
                self.activity.timer.mode = crate::activity::types::TimerMode::Focus;
                self.activity.timer.total_seconds = 25 * 60;
                self.activity.timer.seconds = 18 * 60 + 42;
                self.activity.timer.completed_in_cycle = 2;
                self.activity.timer.sessions_per_cycle = 4;
                self.activity.timer.today_sessions = 2;
                self.activity.timer.today_focus_seconds = 50 * 60;
                self.activity.timer.dnd_enabled = true;
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Timer;
                self.anim.tab_portal.sync_or_select(
                    1,
                    crate::animation::portal::IndicatorRect {
                        x: 72.0,
                        y: 10.0,
                        w: 52.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
                self.anim.expand_t.snap(1.0);
                self.anim.timer_play_morph.snap(1.0);
                self.anim.timer_progress.snap((18.0 * 60.0 + 42.0) / (25.0 * 60.0));
            }
            "sysmon_disabled" => {
                self.cfg.modules.sysmon = false;
                self.activity.sysmon.clear_live();
                self.activity.media.active = false;
                self.activity.timer.state = TimerState::Idle;
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::SysMon;
                self.anim.expand_t.snap(1.0);
                self.anim.tab_portal.sync_or_select(
                    2,
                    crate::animation::portal::IndicatorRect {
                        x: 130.0,
                        y: 10.0,
                        w: 52.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "sysmon_compact" => {
                self.cfg.modules.sysmon = true;
                self.cfg.sysmon.compact_enabled = true;
                self.activity.media.active = false;
                self.activity.timer.state = TimerState::Idle;
                self.activity.expanded = false;
                self.sysmon.force_due();
                let s = self.sysmon.collect_sample(&self.cfg, true, false);
                self.activity.sysmon.apply_sample(s);
                self.sync_sysmon_smoothing(true);
                self.anim.expand_t.snap(0.0);
            }
            "sysmon_expanded" => {
                self.cfg.modules.sysmon = true;
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::SysMon;
                self.activity.sysmon.expanded_card = None;
                self.activity.sysmon.anim_card = None;
                self.anim.sys_card_expand.snap(0.0);
                // Seed sparklines with real short delta so live CPU% and rates are visible
                let s0 = self.sysmon.collect_sample(&self.cfg, true, false);
                self.activity.sysmon.apply_sample(s0);
                std::thread::sleep(Duration::from_millis(120));
                for _ in 0..5 {
                    std::thread::sleep(Duration::from_millis(35));
                    let s = self.sysmon.collect_sample(&self.cfg, true, false);
                    self.activity.sysmon.apply_sample(s);
                }
                self.sync_sysmon_smoothing(true);
                self.anim.expand_t.snap(1.0);
                self.anim.tab_portal.sync_or_select(
                    2,
                    crate::animation::portal::IndicatorRect {
                        x: 130.0,
                        y: 10.0,
                        w: 52.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "sysmon_detail_gpu" => {
                self.cfg.modules.sysmon = true;
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::SysMon;
                self.activity.sysmon.expanded_card = Some(SysCardKind::Gpu);
                self.activity.sysmon.anim_card = Some(SysCardKind::Gpu);
                self.anim.sys_card_expand.snap(1.0);
                let s0 = self.sysmon.collect_sample(&self.cfg, true, false);
                self.activity.sysmon.apply_sample(s0);
                std::thread::sleep(Duration::from_millis(80));
                for _ in 0..4 {
                    std::thread::sleep(Duration::from_millis(25));
                    let s = self.sysmon.collect_sample(&self.cfg, true, false);
                    self.activity.sysmon.apply_sample(s);
                }
                self.sync_sysmon_smoothing(true);
                self.anim.expand_t.snap(1.0);
                self.anim.tab_portal.sync_or_select(
                    2,
                    crate::animation::portal::IndicatorRect {
                        x: 130.0,
                        y: 10.0,
                        w: 52.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "file_shelf" => {
                self.cfg.modules.file_tray = true;
                self.cfg.file_shelf.view_mode = ShelfViewMode::Grid;
                self.activity.file_tray.view_mode = ShelfViewMode::Grid;
                self.activity.file_tray.items.clear();
                self.activity.file_tray.drag_hovering = false;
                let sample_paths = [
                    "Cargo.toml",
                    "docs\\BENCHMARKS.md",
                    "docs\\screenshots\\state_compact.png",
                    "src\\main.rs",
                ];
                let existing: Vec<String> = sample_paths
                    .iter()
                    .filter(|p| std::path::Path::new(p).exists())
                    .map(|p| {
                        std::fs::canonicalize(p)
                            .unwrap_or_else(|_| std::path::PathBuf::from(p))
                            .to_string_lossy()
                            .trim_start_matches("\\\\?\\")
                            .to_string()
                    })
                    .collect();
                let _ = self.shelf.stage_paths(
                    &existing,
                    ShelfSourceKind::OriginalRef,
                    &self.cfg.file_shelf,
                    &mut self.activity.file_tray,
                );
                if let Some(first) = self.activity.file_tray.items.first_mut() {
                    first.pinned = true;
                    self.activity.file_tray.selected_id = Some(first.id);
                }
                self.shelf.request_visible_thumbs(&self.activity.file_tray);
                // Pump a brief beat so WIC/Shell icons arrive for screenshot export
                for _ in 0..8 {
                    std::thread::sleep(Duration::from_millis(25));
                    self.process_bus_events();
                }
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::FileTray;
                self.anim.expand_t.snap(1.0);
                self.anim.shelf_stack.snap(1.0);
                self.anim.tab_portal.sync_or_select(
                    3,
                    crate::animation::portal::IndicatorRect {
                        x: 186.0,
                        y: 10.0,
                        w: 48.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "productivity_hub" => {
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Productivity;
                self.activity.hub.close_tool();
                self.activity.hub.customize_mode = false;
                self.anim.expand_t.snap(1.0);
                self.anim.tool_morph.snap(0.0);
                self.anim.tab_portal.sync_or_select(
                    4,
                    crate::animation::portal::IndicatorRect {
                        x: 204.0,
                        y: 10.0,
                        w: 40.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "hub_calculator" => {
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Productivity;
                self.activity.hub.open_tool(ToolId::Calculator, Some((180.0, 140.0, 140.0, 48.0)), &self.cfg.hub);
                let calc = self.activity.hub.calculator_mut();
                calc.scientific = true;
                calc.expr = "sqrt(144) + 2^5".to_string();
                calc.commit_eval();
                self.anim.expand_t.snap(1.0);
                self.anim.tool_morph.snap(1.0);
                self.anim.tab_portal.sync_or_select(
                    4,
                    crate::animation::portal::IndicatorRect {
                        x: 204.0,
                        y: 10.0,
                        w: 40.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "notifications_center" => {
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Notifications;
                if self.activity.notif_history.is_empty() {
                    let mut ev1 = SmartActivityEvent::simple(
                        SysNotifyKind::AppToast,
                        "demo_slack",
                        "Design Review Ready",
                        "Updated Lucide navigation & Hub cards",
                    );
                    ev1.app_name = Some("Slack".into());
                    let now = Instant::now();
                    self.activity.push_smart_activity(ev1, &self.cfg, false, false, now);
                    self.activity.dismiss_active_notification(now);
                    self.activity.finalize_notification_contraction();
                }
                self.anim.expand_t.snap(1.0);
                self.anim.tab_portal.sync_or_select(
                    5,
                    crate::animation::portal::IndicatorRect {
                        x: 248.0,
                        y: 10.0,
                        w: 40.0,
                        h: 24.0,
                        radius: 12.0,
                    },
                    true,
                    1.0,
                );
            }
            "productivity_hub_hover" => {
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Productivity;
                self.activity.hub.close_tool();
                self.activity.hub.customize_mode = false;
                self.activity.hovered_action = Some(HitAction::HubSelectTool(ToolId::Translator));
                self.anim.expand_t.snap(1.0);
                self.anim.tool_morph.snap(0.0);
            }
            "settings" => {
                self.open_settings();
            }
            "optical_glass" => {
                if let Some(ref mut g) = self.glass_engine {
                    g.sampler.synthetic_fallback = true;
                }
                self.cfg.glass_quality = GlassQualityMode::Ultra;
                self.cfg.island_glass.apply_preset(crate::core::config::GlassMaterialPreset::CrystalGlass);
                self.cfg.island_glass.geometry_style = GeometryStyle::Floating;
                self.cfg.offset_y = 14.0;
                self.activity.media.active = true;
                self.activity.media.title = "Crystal Optical Glass".to_string();
                self.activity.media.artist = "HLSL Refraction Shader".to_string();
                self.activity.media.is_playing = true;
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Media;
                self.anim.expand_t.snap(1.0);
            }
            "taskbar_dock" => {
                if let Some(ref mut g) = self.glass_engine {
                    g.sampler.synthetic_fallback = true;
                }
                self.cfg.glass_quality = GlassQualityMode::Ultra;
                self.cfg.taskbar.mode = TaskbarOperatingMode::Companion;
                self.cfg.taskbar_glass.apply_preset(crate::core::config::GlassMaterialPreset::CrystalGlass);
                self.cfg.taskbar_glass.geometry_style = GeometryStyle::Floating;
                self.activity.media.active = true;
                self.activity.media.title = "Nightcall".to_string();
                self.activity.timer.seconds = 1420;
                self.sync_taskbar_lifecycle();
                if let Some(ref mut tg) = self.tb_glass_engine {
                    tg.sampler.synthetic_fallback = true;
                }
                self.tb_state.apply_demo_items();
                self.tb_state.flyout = TaskbarFlyoutKind::None;
                self.tb_reveal_t = 1.0;
                self.tb_target_reveal = 1.0;
                self.render_taskbar();
            }
            "taskbar_notch" => {
                if let Some(ref mut g) = self.glass_engine {
                    g.sampler.synthetic_fallback = true;
                }
                self.cfg.glass_quality = GlassQualityMode::Ultra;
                self.cfg.taskbar.mode = TaskbarOperatingMode::Companion;
                self.cfg.taskbar_glass.apply_preset(crate::core::config::GlassMaterialPreset::ClearLiquidGlass);
                self.cfg.taskbar_glass.geometry_style = GeometryStyle::EdgeConnected;
                self.activity.media.active = true;
                self.activity.media.title = "Optical Dock".to_string();
                self.sync_taskbar_lifecycle();
                if let Some(ref mut tg) = self.tb_glass_engine {
                    tg.sampler.synthetic_fallback = true;
                }
                self.tb_state.apply_demo_items();
                self.tb_state.flyout = TaskbarFlyoutKind::QuickSettings;
                self.tb_reveal_t = 1.0;
                self.tb_target_reveal = 1.0;
                self.render_taskbar();
            }
            "appearance_studio" => {
                self.open_settings();
            }
            _ => {}
        }
        self.sync_layout_targets();
        for _ in 0..80 {
            self.anim.step(1.0 / 60.0, &self.cfg);
            self.render_once();
        }
    }

    pub fn export_all_screenshots(&mut self) {
        let _ = std::fs::create_dir_all("docs/screenshots");
        if let Some(ref mut g) = self.glass_engine {
            g.sampler.synthetic_fallback = true;
        }
        let mut log = String::new();
        for state in [
            "peek",
            "dormant",
            "compact",
            "split",
            "notification",
            "expanded",
            "focus_compact",
            "focus_expanded",
            "sysmon_disabled",
            "sysmon_compact",
            "sysmon_expanded",
            "sysmon_detail_gpu",
            "file_shelf",
            "smart_toast",
            "smart_download",
            "productivity_hub",
            "productivity_hub_hover",
            "hub_calculator",
            "notifications_center",
            "optical_glass",
        ] {
            self.apply_demo_state(state);
            let path = format!("docs/screenshots/state_{}.png", state);
            if let Err(e) = self.device.export_png(&path) {
                log.push_str(&format!("{} err: {:?}\n", path, e));
            }
        }

        // Production Island parity over Checkerboard:
        // (1) IncludeIsland WDA_NONE (refraction 1.0 vs 0.0 vs raw debug)
        // (2) HideIsland direct unoccluded path (100% preview-to-production parity)
        self.apply_demo_state("optical_glass");
        if let Some(ref mut g) = self.glass_engine {
            g.sampler.synthetic_fallback = true;
            g.sampler.set_test_pattern(crate::render::liquid_glass::BackdropTestPattern::Checkerboard);
        }
        self.cfg.screenshot_visibility = ScreenshotVisibilityMode::IncludeIsland;
        self.cfg.island_glass.apply_preset(crate::core::config::GlassMaterialPreset::ClearLiquidGlass);
        self.cfg.island_glass.refraction_intensity = 1.0;
        self.dirty_render = true;
        self.render_once();
        let _ = self.device.export_png("docs/screenshots/parity_island_include_wda_checkerboard.png");

        self.cfg.screenshot_visibility = ScreenshotVisibilityMode::HideIsland;
        self.dirty_render = true;
        self.render_once();
        let _ = self.device.export_png("docs/screenshots/parity_island_direct_checkerboard.png");

        self.cfg.island_glass.refraction_intensity = 0.0;
        self.dirty_render = true;
        self.render_once();
        let _ = self.device.export_png("docs/screenshots/parity_island_refr_0.png");

        self.cfg.debug_show_raw_backdrop = true;
        self.dirty_render = true;
        self.render_once();
        let _ = self.device.export_png("docs/screenshots/parity_island_raw_backdrop.png");
        self.cfg.debug_show_raw_backdrop = false;
        self.cfg.screenshot_visibility = ScreenshotVisibilityMode::IncludeIsland;
        self.cfg.island_glass.apply_preset(crate::core::config::GlassMaterialPreset::ClearLiquidGlass);
        if let Some(ref mut g) = self.glass_engine {
            g.sampler.set_test_pattern(crate::render::liquid_glass::BackdropTestPattern::ColorfulWallpaper);
        }

        // Export Liquid Glass Taskbar screenshots (Floating Dock & Edge Notch)
        self.apply_demo_state("taskbar_dock");
        self.render_taskbar();
        if let Some(ref mut d) = self.tb_device {
            if let Err(e) = d.export_png("docs/screenshots/state_taskbar_dock.png") {
                log.push_str(&format!("taskbar_dock err: {:?}\n", e));
            }
        } else {
            log.push_str("tb_device is None on taskbar_dock\n");
        }
        self.apply_demo_state("taskbar_notch");
        self.render_taskbar();
        if let Some(ref mut d) = self.tb_device {
            if let Err(e) = d.export_png("docs/screenshots/state_taskbar_notch.png") {
                log.push_str(&format!("taskbar_notch err: {:?}\n", e));
            }
        }
        if !log.is_empty() {
            let _ = std::fs::write("docs/screenshots/export_errors.log", &log);
        } else {
            let _ = std::fs::remove_file("docs/screenshots/export_errors.log");
        }

        // Export Appearance Studio, Taskbar, Capture, Developer Diagnostics & Optical Acceptance screenshots
        self.open_settings();
        if let Some(ref sw) = self.settings_wnd {
            sw.select_studio_and_export("docs/screenshots/state_appearance_studio.png");
            sw.export_optical_acceptance_variant(
                crate::core::config::GlassMaterialPreset::ClearLiquidGlass,
                crate::render::liquid_glass::BackdropTestPattern::Checkerboard,
                1.0,
                "docs/screenshots/optical_accept_checkerboard.png",
            );
            sw.export_optical_acceptance_variant(
                crate::core::config::GlassMaterialPreset::ClearLiquidGlass,
                crate::render::liquid_glass::BackdropTestPattern::SplitBlackWhite,
                1.0,
                "docs/screenshots/optical_accept_bw.png",
            );
            sw.export_optical_acceptance_variant(
                crate::core::config::GlassMaterialPreset::ClearLiquidGlass,
                crate::render::liquid_glass::BackdropTestPattern::ColorfulWallpaper,
                0.50,
                "docs/screenshots/optical_accept_50pct.png",
            );
            sw.export_optical_acceptance_variant(
                crate::core::config::GlassMaterialPreset::CrystalGlass,
                crate::render::liquid_glass::BackdropTestPattern::Checkerboard,
                1.0,
                "docs/screenshots/optical_accept_crystal.png",
            );
            sw.export_optical_acceptance_variant(
                crate::core::config::GlassMaterialPreset::FrostedGlass,
                crate::render::liquid_glass::BackdropTestPattern::StudioCalibration,
                1.0,
                "docs/screenshots/optical_accept_frosted.png",
            );
            sw.select_taskbar_and_export("docs/screenshots/state_settings_taskbar.png");
            sw.select_capture_and_export("docs/screenshots/state_settings_capture.png");
            sw.select_diagnostics_and_export("docs/screenshots/state_settings_diagnostics.png");
        }
        self.settings_wnd = None;
        if let Some(ref mut g) = self.glass_engine {
            g.sampler.synthetic_fallback = false;
        }
    }

    pub fn sync_taskbar_lifecycle(&mut self) {
        if self.diag_flags.custom_taskbar || self.cfg.taskbar.mode == TaskbarOperatingMode::Disabled {
            self.tb_shell.restore();
            self.tb_shell.sync_emergency_hotkey(self.window.hwnd, false);
            self.tb_state.flyout = TaskbarFlyoutKind::None;
            self.tb_state.release_previews();
            self.tb_painter = None;
            self.tb_glass_engine = None;
            self.tb_device = None;
            self.tb_window = None;
            return;
        }

        self.tb_shell.sync_emergency_hotkey(self.window.hwnd, !self.diag_flags.global_hotkeys);
        if self.tb_window.is_none() {
            if let Ok(win) = TaskbarWindow::create(&self.monitor) {
                let origin_hint = Some((self.monitor.rect.left + 16, self.monitor.rect.top + 16));
                if let Ok(dev) = RenderDevice::new_for_origin(win.hwnd, win.width_px, win.height_px, win.dpi, origin_hint) {
                    if let Ok(painter) = TaskbarPainter::new(&dev) {
                        let mut tg = if self.diag_flags.liquid_glass_backdrop {
                            None
                        } else {
                            LiquidGlassEngine::new(&dev.d3d_device, self.monitor.index).ok()
                        };
                        if let Some(ref mut g) = tg {
                            if self.diag_flags.dxgi_duplication {
                                g.sampler.synthetic_fallback = true;
                            }
                        }
                        self.tb_glass_engine = tg;
                        self.tb_window = Some(win);
                        self.tb_device = Some(dev);
                        self.tb_painter = Some(painter);
                    }
                }
            }
        }
        self.sync_screenshot_visibility_affinity();
        if let Some(ref tb_w) = self.tb_window {
            tb_w.set_topmost(self.effective_taskbar_topmost());
        }
        self.tb_state.refresh(&self.cfg.taskbar);
        let dock_hwnd = self.tb_window.as_ref().map(|w| w.hwnd);
        let reserve_rect = if let Some(ref w) = self.tb_window {
            let s = (w.dpi / 96.0).max(1.0);
            let h_px = (self.cfg.taskbar.height_px * s).round() as i32;
            Some(RECT {
                left: self.monitor.rect.left,
                top: self.monitor.rect.bottom - h_px - 8,
                right: self.monitor.rect.right,
                bottom: self.monitor.rect.bottom,
            })
        } else {
            None
        };
        let eff = self.tb_shell.apply_mode(self.cfg.taskbar.mode, dock_hwnd, reserve_rect);
        if eff != self.cfg.taskbar.mode {
            self.cfg.taskbar.mode = eff;
            let _ = self.cfg.save();
            if let Some(ref notice) = self.tb_shell.last_fallback_notice {
                self.push_smart_event(SmartActivityEvent::simple(
                    SysNotifyKind::AppToast,
                    "taskbar_mode",
                    "Liquid Glass Taskbar",
                    notice,
                ));
            }
        }
        self.update_taskbar_visibility();
        self.tb_dirty = true;
    }

    pub fn update_taskbar_visibility(&mut self) {
        if self.cfg.taskbar.mode == TaskbarOperatingMode::Disabled {
            self.tb_target_reveal = 0.0;
            return;
        }
        if self.is_screenshot_suppressed() {
            if (self.tb_target_reveal - 0.0).abs() > 0.01 {
                self.tb_target_reveal = 0.0;
                self.tb_dirty = true;
            }
            if let Some(ref w) = self.tb_window {
                w.set_visible(false);
            }
            return;
        }
        let flyout_open = self.tb_state.flyout != TaskbarFlyoutKind::None;
        let in_fs = self.activity.in_fullscreen_game && self.cfg.taskbar.auto_hide_fullscreen;
        let desired = match self.cfg.taskbar.visibility {
            TaskbarVisibilityMode::AlwaysVisible => true,
            TaskbarVisibilityMode::FullscreenHide => !in_fs,
            TaskbarVisibilityMode::AutoHide => {
                !in_fs && (self.tb_hovered || self.tb_drag_hover || flyout_open)
            }
            TaskbarVisibilityMode::IntelligentHide => {
                if in_fs {
                    false
                } else if self.tb_hovered || self.tb_drag_hover || flyout_open {
                    true
                } else if let Some(ref w) = self.tb_window {
                    let screen_r = w.screen_dock_rect(&self.tb_last_dock_rect);
                    !is_any_window_overlapping_rect(screen_r)
                } else {
                    true
                }
            }
        };
        if let Some(ref w) = self.tb_window {
            w.set_visible(desired || self.tb_reveal_t > 0.02);
        }
        let next = if desired { 1.0 } else { 0.0 };
        if (self.tb_target_reveal - next).abs() > 0.01 {
            self.tb_target_reveal = next;
            self.tb_dirty = true;
        }
    }

    fn drain_taskbar_messages(&mut self) {
        let msgs = match self.tb_window {
            Some(ref w) => w.drain_messages(),
            None => return,
        };
        if msgs.is_empty() {
            return;
        }
        for msg in msgs {
            match msg {
                TaskbarMsg::MouseMove(px, py) => {
                    self.tb_hovered = true;
                    self.tb_hover_pos = Some((px, py));
                    let mut new_hov: Option<usize> = None;
                    for hit in &self.tb_hits {
                        if hit.contains(px, py) {
                            if let TaskbarHitAction::AppItem(idx) = hit.action {
                                new_hov = Some(idx);
                            }
                            break;
                        }
                    }
                    if let Some((drag_idx, start_x)) = self.tb_drag_item {
                        if (px - start_x).abs() > 26.0 {
                            if let Some(target_idx) = new_hov {
                                if target_idx != drag_idx {
                                    self.tb_state.reorder_items(drag_idx, target_idx);
                                    self.tb_drag_item = Some((target_idx, px));
                                    self.tb_dirty = true;
                                }
                            }
                        }
                    } else if new_hov != self.tb_state.hovered_item_idx {
                        self.tb_state.hovered_item_idx = new_hov;
                        self.tb_hover_preview_item = new_hov.map(|idx| (idx, Instant::now()));
                        if matches!(self.tb_state.flyout, TaskbarFlyoutKind::Preview(_)) {
                            if let Some(idx) = new_hov {
                                if self.tb_state.items.get(idx).map(|i| i.is_running()).unwrap_or(false) {
                                    self.tb_state.flyout = TaskbarFlyoutKind::Preview(idx);
                                } else {
                                    self.tb_state.flyout = TaskbarFlyoutKind::None;
                                }
                            } else {
                                self.tb_state.flyout = TaskbarFlyoutKind::None;
                            }
                        }
                    }
                    self.update_taskbar_visibility();
                    self.tb_dirty = true;
                }
                TaskbarMsg::MouseLeave => {
                    self.tb_hovered = false;
                    self.tb_hover_pos = None;
                    self.tb_state.hovered_item_idx = None;
                    self.tb_hover_preview_item = None;
                    self.tb_drag_item = None;
                    if matches!(self.tb_state.flyout, TaskbarFlyoutKind::Preview(_)) {
                        self.tb_state.flyout = TaskbarFlyoutKind::None;
                        self.tb_state.release_previews();
                    }
                    self.update_taskbar_visibility();
                    self.tb_dirty = true;
                }
                TaskbarMsg::LeftDown(px, py) => {
                    for hit in &self.tb_hits {
                        if hit.contains(px, py) {
                            if let TaskbarHitAction::AppItem(idx) = hit.action {
                                self.tb_drag_item = Some((idx, px));
                            }
                            break;
                        }
                    }
                }
                TaskbarMsg::LeftClick(px, py) => {
                    let was_dragging = self.tb_drag_item.take().map_or(false, |(_, sx)| (px - sx).abs() > 14.0);
                    if !was_dragging {
                        let action_opt = self.tb_hits.iter().find(|h| h.contains(px, py)).copied();
                        if let Some(hit) = action_opt {
                            self.handle_taskbar_action(hit.action, hit, px);
                        } else if self.tb_state.flyout != TaskbarFlyoutKind::None {
                            self.tb_state.flyout = TaskbarFlyoutKind::None;
                            self.tb_state.release_previews();
                            self.tb_dirty = true;
                        }
                    }
                }
                TaskbarMsg::RightClick(px, py) => {
                    if let Some(hit) = self.tb_hits.iter().find(|h| h.contains(px, py)).copied() {
                        if let TaskbarHitAction::AppItem(idx) = hit.action {
                            self.tb_state.flyout = TaskbarFlyoutKind::ContextMenu(idx);
                            self.tb_hover_preview_item = None;
                            self.tb_dirty = true;
                        }
                    }
                }
                TaskbarMsg::MouseWheel(delta, _px, _py) => {
                    let step = if delta > 0 { 4 } else { -4 };
                    step_volume(step);
                    let (lvl, muted) = get_volume_state();
                    self.activity.volume_level = lvl;
                    self.activity.volume_muted = muted;
                    self.tb_dirty = true;
                }
                TaskbarMsg::DragHover(px, py) => {
                    self.tb_drag_hover = true;
                    self.tb_hover_pos = Some((px, py));
                    self.update_taskbar_visibility();
                    self.tb_dirty = true;
                }
                TaskbarMsg::DragLeave => {
                    self.tb_drag_hover = false;
                    self.update_taskbar_visibility();
                    self.tb_dirty = true;
                }
                TaskbarMsg::Timer(_) => {}
            }
        }
    }

    fn handle_taskbar_action(&mut self, action: TaskbarHitAction, region: TaskbarHitRegion, px: f32) {
        match action {
            TaskbarHitAction::StartButton => {
                self.tb_state.flyout = TaskbarFlyoutKind::None;
                trigger_start_menu();
            }
            TaskbarHitAction::AppItem(idx) => {
                self.tb_state.flyout = TaskbarFlyoutKind::None;
                if let Some(item) = self.tb_state.items.get(idx).cloned() {
                    if let Some(hwnd) = item.active_hwnd.or_else(|| item.hwnds.first().copied()) {
                        activate_or_toggle_window(hwnd);
                    } else if !item.launch_target.is_empty() {
                        launch_app_target(&item.launch_target);
                    }
                }
            }
            TaskbarHitAction::PreviewActivate(hwnd) => {
                self.tb_state.flyout = TaskbarFlyoutKind::None;
                self.tb_state.release_previews();
                activate_or_toggle_window(hwnd);
            }
            TaskbarHitAction::PreviewClose(hwnd) => {
                close_window_gracefully(hwnd);
                self.tb_state.flyout = TaskbarFlyoutKind::None;
                self.tb_state.release_previews();
            }
            TaskbarHitAction::ContextFocusOrLaunch(idx) => {
                if let Some(item) = self.tb_state.items.get(idx).cloned() {
                    if let Some(hwnd) = item.active_hwnd.or_else(|| item.hwnds.first().copied()) {
                        activate_or_toggle_window(hwnd);
                    } else {
                        launch_app_target(&item.launch_target);
                    }
                }
                self.tb_state.flyout = TaskbarFlyoutKind::None;
            }
            TaskbarHitAction::ContextPinToggle(idx) => {
                self.tb_state.toggle_pin(idx);
                self.tb_state.refresh(&self.cfg.taskbar);
                self.tb_state.flyout = TaskbarFlyoutKind::None;
            }
            TaskbarHitAction::ContextClose(idx) => {
                if let Some(item) = self.tb_state.items.get(idx) {
                    for &hwnd in &item.hwnds {
                        close_window_gracefully(hwnd);
                    }
                }
                self.tb_state.flyout = TaskbarFlyoutKind::None;
            }
            TaskbarHitAction::ContextExclude(idx) => {
                if let Some(item) = self.tb_state.items.get(idx) {
                    if !self.cfg.taskbar.excluded_apps.contains(&item.key) {
                        self.cfg.taskbar.excluded_apps.push(item.key.clone());
                        let _ = self.cfg.save();
                    }
                }
                self.tb_state.refresh(&self.cfg.taskbar);
                self.tb_state.flyout = TaskbarFlyoutKind::None;
            }
            TaskbarHitAction::MediaPrev => {
                if let Some(ref m) = self.media {
                    m.prev_for(&self.activity.media.session_key);
                }
            }
            TaskbarHitAction::MediaPlayPause => {
                if let Some(ref m) = self.media {
                    m.play_pause_for(&self.activity.media.session_key);
                }
            }
            TaskbarHitAction::MediaNext => {
                if let Some(ref m) = self.media {
                    m.next_for(&self.activity.media.session_key);
                }
            }
            TaskbarHitAction::FocusToggle => {
                self.focus.toggle(&self.cfg, &mut self.activity.timer);
                self.sync_timer_visuals();
                self.dirty_render = true;
            }
            TaskbarHitAction::NotificationsOpen => {
                self.activity.active_tab = ActivityKind::Notifications;
                self.activity.expanded = true;
                self.sync_layout_targets();
            }
            TaskbarHitAction::QuickSettingsToggle => {
                if self.tb_state.flyout == TaskbarFlyoutKind::QuickSettings {
                    self.tb_state.flyout = TaskbarFlyoutKind::None;
                } else {
                    self.tb_state.flyout = TaskbarFlyoutKind::QuickSettings;
                }
            }
            TaskbarHitAction::QuickMuteToggle => {
                toggle_mute();
                let (lvl, muted) = get_volume_state();
                self.activity.volume_level = lvl;
                self.activity.volume_muted = muted;
            }
            TaskbarHitAction::QuickVolumeSlider => {
                let frac = ((px - region.x) / region.w.max(1.0)).clamp(0.0, 1.0);
                set_volume(frac);
                let (lvl, muted) = get_volume_state();
                self.activity.volume_level = lvl;
                self.activity.volume_muted = muted;
            }
            TaskbarHitAction::QuickBrightnessSlider => {
                let frac = ((px - region.x) / region.w.max(1.0)).clamp(0.0, 1.0);
                self.tb_brightness_pct = (frac * 100.0).round() as u8;
            }
            TaskbarHitAction::QuickQualityCycle => {
                let next = match self.cfg.glass_quality {
                    GlassQualityMode::Eco => GlassQualityMode::Balanced,
                    GlassQualityMode::Balanced => GlassQualityMode::Ultra,
                    GlassQualityMode::Ultra => GlassQualityMode::Auto,
                    GlassQualityMode::Auto => GlassQualityMode::Eco,
                };
                self.cfg.glass_quality = next;
                let _ = self.cfg.save();
                self.dirty_render = true;
            }
            TaskbarHitAction::ShowDesktop => {
                self.tb_state.flyout = TaskbarFlyoutKind::None;
                trigger_show_desktop();
            }
        }
        self.tb_dirty = true;
    }

    pub fn render_taskbar(&mut self) {
        if self.cfg.taskbar.mode == TaskbarOperatingMode::Disabled {
            return;
        }
        let tier = self.current_glass_quality_tier(self.tb_reveal_t > 0.15);
        let (Some(ref mut tb_win), Some(ref mut tb_dev), Some(ref mut tb_paint)) =
            (self.tb_window.as_mut(), self.tb_device.as_mut(), self.tb_painter.as_mut())
        else {
            return;
        };

        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(tb_win.hwnd, &mut wr);
        }
        let glass_arg = self.tb_glass_engine.as_mut().map(|g| (g, (wr.left, wr.top), tier));
        if let Ok((dock_r, fly_r)) = tb_paint.paint(
            tb_dev,
            &self.cfg,
            &mut self.tb_state,
            &self.activity,
            tb_win.width_dip,
            TASKBAR_CANVAS_H_DIP,
            self.tb_reveal_t,
            self.tb_hover_pos,
            self.tb_brightness_pct,
            &mut self.tb_hits,
            glass_arg,
        ) {
            let _ = tb_dev.present(true);
            self.tb_last_dock_rect = dock_r;
            tb_win.update_hit_region(&dock_r, fly_r.as_ref(), self.tb_reveal_t > 0.25);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.tb_shell.restore();
        self.tb_shell.sync_emergency_hotkey(self.window.hwnd, false);
        self.tb_painter = None;
        if let Some(ref mut tg) = self.tb_glass_engine {
            tg.release_backdrop_caches();
        }
        self.tb_glass_engine = None;
        self.tb_device = None;
        self.tb_window = None;
        self.settings_wnd = None;
        self.media = None;
        self.sys_events = None;
        self.notif_engine = None;
        if let Some(ref mut g) = self.glass_engine {
            g.release_backdrop_caches();
        }
        self.glass_engine = None;
    }
}

impl WindowHandler for App {
    fn on_window_msg(&mut self, msg: WindowMsg) {
        match msg {
            WindowMsg::EventBusReady => self.process_bus_events(),
            WindowMsg::ForegroundChanged => self.update_foreground_visibility(),
            WindowMsg::TaskbarCreated => self.tray.add(),
            WindowMsg::Tray(m) => {
                if m == WM_LBUTTONUP {
                    self.activity.expanded = !self.activity.expanded;
                    self.sync_layout_targets();
                } else if m == WM_RBUTTONUP {
                    if let Some(cmd) = self.tray.show_menu(&self.cfg, self.activity.user_hidden) {
                        match cmd {
                            CMD_SHOW_HIDE => {
                                self.activity.user_hidden = !self.activity.user_hidden;
                                self.sync_layout_targets();
                            }
                            CMD_SETTINGS => self.open_settings(),
                            CMD_ULTRA_LOW => {
                                self.cfg.ultra_low_resource = !self.cfg.ultra_low_resource;
                                let _ = self.cfg.save();
                                self.sync_layout_targets();
                            }
                            CMD_EXIT => {
                                self.tb_shell.restore();
                                self.focus.save();
                                unsafe { PostQuitMessage(0) }
                            }
                            c if c >= CMD_PRESET_BASE => {
                                let idx = c - CMD_PRESET_BASE;
                                if let Some(p) = Preset::all().get(idx) {
                                    self.cfg.apply_preset(*p);
                                    let _ = self.cfg.save();
                                    if let Ok(pt) = Painter::new(&self.device, &self.cfg) {
                                        self.painter = pt;
                                    }
                                    self.sync_layout_targets();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            WindowMsg::MouseMove(px, py) => {
                self.mouse_left_at = None;
                let was_hovered = self.hovered;
                if !self.hovered {
                    self.hovered = true;
                }
                if matches!(self.anim.state, IslandState::Peek) && !self.activity.hover_revealed {
                    if self.cfg.auto_hide.hover_delay_ms == 0 {
                        self.trigger_hover_reveal();
                    } else if !self.reveal_timer_active {
                        unsafe {
                            let _ = SetTimer(
                                self.window.hwnd,
                                TIMER_REVEAL_ID,
                                self.cfg.auto_hide.hover_delay_ms.clamp(15, 2000) as u32,
                                None,
                            );
                        }
                        self.reveal_timer_active = true;
                    }
                    self.sync_hover_timer();
                    return;
                }
                if !was_hovered {
                    self.sync_layout_targets();
                }
                if self.last_main_rect.w > 1.0 {
                    let norm_x = ((px - self.last_main_rect.x) / self.last_main_rect.w).clamp(0.0, 1.0);
                    self.anim.hover_sheen_x.set_target(norm_x);
                }
                if !self.activity.expanded {
                    let new_hov = self
                        .hit_regions
                        .iter()
                        .find(|r| {
                            r.contains(px, py)
                                && matches!(
                                    r.action,
                                    HitAction::TimerToggle
                                        | HitAction::NotificationDismiss
                                        | HitAction::NotificationOpen
                                        | HitAction::NotificationTogglePrivacy
                                )
                        })
                        .map(|r| r.action);
                    if new_hov != self.activity.hovered_action {
                        self.activity.hovered_action = new_hov;
                        self.dirty_render = true;
                    }
                    if self.activity.set_notification_hover(true, Instant::now()) {
                        self.sync_layout_targets();
                    }
                } else {
                    if let Some(drag_act) = self.dragging_slider {
                        self.apply_slider_at(drag_act, px);
                    }
                    if let Some((drag_id, sx, sy)) = self.shelf_drag_candidate {
                        if (px - sx).hypot(py - sy) >= 5.0 {
                            self.shelf_drag_candidate = None;
                            if let Some(path) = self.shelf.validate_item_available(drag_id, &mut self.activity.file_tray) {
                                self.activity.file_tray.drag_out_active_id = Some(drag_id);
                                self.anim.shelf_extract.set_target(1.0);
                                self.render_once();
                                let ok_out = start_native_drag_out(vec![path]);
                                self.activity.file_tray.drag_out_active_id = None;
                                self.anim.shelf_extract.set_target(0.0);
                                if ok_out {
                                    self.activity.file_tray.status_banner = Some("Dropped to destination".into());
                                    self.activity.file_tray.status_until = Some(Instant::now() + Duration::from_millis(1400));
                                }
                                self.sync_layout_targets();
                                return;
                            }
                        }
                    }
                    if let Some((src, sx, sy)) = self.hub_drag_candidate {
                        if self.activity.hub.customize_mode && (px - sx).hypot(py - sy) >= 6.0 {
                            if let Some(HitAction::HubSelectTool(dst)) = self
                                .hit_regions
                                .iter()
                                .find(|r| r.contains(px, py))
                                .map(|r| r.action)
                            {
                                if dst != src {
                                    self.cfg.hub.swap_tools(src, dst);
                                    let _ = self.cfg.save();
                                    self.hub_drag_candidate = Some((src, px, py));
                                    self.dirty_render = true;
                                }
                            }
                        }
                    }
                    if self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::ColorPicker)
                    {
                        if let Some(ref mut cp) = self.activity.hub.color_picker {
                            if cp.picking {
                                cp.sample_cursor_pixel();
                                self.dirty_render = true;
                            }
                        }
                    }
                    let new_hov = self
                        .hit_regions
                        .iter()
                        .find(|r| r.contains(px, py))
                        .map(|r| r.action);
                    if new_hov != self.activity.hovered_action {
                        self.activity.hovered_action = new_hov;
                        self.activity.hover_action_since = new_hov.map(|a| (a, Instant::now()));
                        let seek_on = new_hov == Some(HitAction::MediaSeekBar) || self.dragging_slider == Some(HitAction::MediaSeekBar);
                        let vol_on = new_hov == Some(HitAction::MediaVolumeSlider)
                            || new_hov == Some(HitAction::ToggleMute)
                            || self.dragging_slider == Some(HitAction::MediaVolumeSlider);
                        self.anim.seek_hover.set_target(if seek_on { 1.0 } else { 0.0 });
                        self.anim.seek_popup.set_target(if seek_on { 1.0 } else { 0.0 });
                        self.anim.vol_hover.set_target(if new_hov == Some(HitAction::MediaVolumeSlider) || self.dragging_slider == Some(HitAction::MediaVolumeSlider) { 1.0 } else { 0.0 });
                        if vol_on {
                            self.anim.vol_open.set_target(1.0);
                            if new_hov == Some(HitAction::MediaVolumeSlider) || self.dragging_slider == Some(HitAction::MediaVolumeSlider) {
                                self.anim.vol_popup.set_target(1.0);
                            }
                            self.vol_popup_until = None;
                        } else if self.vol_popup_until.is_none() {
                            self.anim.vol_open.set_target(0.0);
                            self.anim.vol_popup.set_target(0.0);
                        }
                        self.dirty_render = true;
                    }
                }
            }
            WindowMsg::MouseLeave => {
                self.cancel_reveal_timer();
                let hover_resumed = self.activity.set_notification_hover(false, Instant::now());
                self.activity.hovered_action = None;
                self.activity.hover_action_since = None;
                self.activity.pressed_action = None;
                self.pressed_hit = None;
                self.dragging_slider = None;
                self.shelf_drag_candidate = None;
                self.hub_drag_candidate = None;
                self.activity.hub.dragging_tool = None;
                self.anim.seek_hover.set_target(0.0);
                self.anim.seek_popup.set_target(0.0);
                self.anim.vol_hover.set_target(0.0);
                self.anim.vol_open.set_target(0.0);
                self.anim.vol_popup.set_target(0.0);
                self.anim.hover_sheen_x.set_target(0.5);
                if self.hovered || hover_resumed {
                    self.hovered = false;
                    self.sync_layout_targets();
                }
                if ((self.activity.expanded && self.cfg.auto_collapse_on_leave)
                    || self.activity.hover_revealed)
                    && self.mouse_left_at.is_none()
                {
                    self.mouse_left_at = Some(Instant::now());
                    self.sync_hover_timer();
                }
            }
            WindowMsg::CaptureCanceled => {
                self.window.release_capture();
                self.activity.pressed_action = None;
                self.pressed_hit = None;
                self.dragging_slider = None;
                self.shelf_drag_candidate = None;
                self.hub_drag_candidate = None;
                if matches!(
                    self.activity.hub.nav_state,
                    crate::modules::hub::HubNavState::OpeningTool(_)
                        | crate::modules::hub::HubNavState::ClosingTool
                        | crate::modules::hub::HubNavState::RestoringHub
                ) {
                    self.hub_anim_cancellations = self.hub_anim_cancellations.saturating_add(1);
                }
                self.activity.hub.deactivate_transient_interactions();
                self.dirty_render = true;
            }
            WindowMsg::LeftDown(px, py) => self.handle_left_down(px, py),
            WindowMsg::LeftClick(px, py) => self.handle_left_click(px, py),
            WindowMsg::MouseWheel(delta, _px, _py) => {
                if self.activity.expanded
                    && self.activity.active_tab == ActivityKind::Timer
                    && !self.activity.timer.is_running()
                {
                    let step_m = if delta > 0 { 1 } else { -1 };
                    self.focus.adjust_minutes(step_m, &self.cfg, &mut self.activity.timer);
                    self.sync_timer_visuals();
                    self.sync_layout_targets();
                } else if self.activity.expanded
                    && self.activity.active_tab == ActivityKind::FileTray
                    && !self.activity.file_tray.is_empty()
                {
                    let cap = self.activity.file_tray.visible_capacity();
                    let max_off = self.activity.file_tray.len().saturating_sub(cap);
                    let cur = self.activity.file_tray.clamped_offset() as i32;
                    let step = if delta > 0 { -1 } else { 1 };
                    let next = (cur + step).clamp(0, max_off as i32) as usize;
                    if next != cur as usize {
                        self.activity.file_tray.scroll_offset = next;
                        self.shelf.request_visible_thumbs(&self.activity.file_tray);
                        self.dirty_render = true;
                    }
                } else {
                    let step = if delta > 0 { 4 } else { -4 };
                    step_volume(step);
                    let (lvl, muted) = get_volume_state();
                    self.activity.volume_level = lvl;
                    self.activity.volume_muted = muted;
                    self.anim.volume_smooth.set_target(if muted { 0.0 } else { lvl });
                    self.anim.vol_open.set_target(1.0);
                    self.anim.vol_popup.set_target(1.0);
                    self.vol_popup_until = Some(Instant::now() + Duration::from_millis(1100));
                    self.dirty_render = true;
                }
            }
            WindowMsg::RightClick(_, _) => {
                self.activity.expanded = !self.activity.expanded;
                if self.activity.expanded
                    && self.activity.active_tab == ActivityKind::Media
                    && self.cfg.modules.media
                {
                    if let Some(ref m) = self.media {
                        m.reconcile();
                    }
                }
                self.sync_layout_targets();
            }
            WindowMsg::DragHoverEnter(_, _) | WindowMsg::DragHoverOver(_, _) => {
                if self.cfg.modules.file_tray && self.cfg.file_shelf.auto_expand_on_drag {
                    let changed = !self.activity.file_tray.drag_hovering
                        || !self.activity.expanded
                        || self.activity.active_tab != ActivityKind::FileTray;
                    self.activity.file_tray.drag_hovering = true;
                    self.activity.hover_revealed = true;
                    self.activity.active_tab = ActivityKind::FileTray;
                    self.activity.expanded = true;
                    self.anim.shelf_magnet.set_target(1.0);
                    self.cancel_reveal_timer();
                    self.mouse_left_at = None;
                    if changed {
                        self.anim.tab_portal.sync_or_select(
                            3,
                            crate::animation::portal::IndicatorRect {
                                x: 188.0,
                                y: 10.0,
                                w: 52.0,
                                h: 24.0,
                                radius: 12.0,
                            },
                            self.cfg.reduced_motion || self.cfg.ultra_low_resource,
                            self.cfg.animation_speed,
                        );
                        self.sync_layout_targets();
                    }
                }
            }
            WindowMsg::DragHoverLeave => {
                if self.activity.file_tray.drag_hovering {
                    self.activity.file_tray.drag_hovering = false;
                    self.anim.shelf_magnet.set_target(0.0);
                    if (self.activity.expanded && self.cfg.auto_collapse_on_leave)
                        || self.activity.hover_revealed
                    {
                        self.mouse_left_at = Some(Instant::now());
                    }
                    self.sync_layout_targets();
                }
            }
            WindowMsg::FilesDropped(files) => {
                if self.activity.expanded
                    && self.activity.active_tab == ActivityKind::Productivity
                    && self.activity.hub.active_tool == Some(ToolId::Launcher)
                    && !files.is_empty()
                {
                    let added = self.activity.hub.launcher_mut().add_dropped_shortcuts(&files);
                    if added > 0 {
                        self.activity.hub.launcher_mut().ensure_visible_icons(12);
                        self.dirty_render = true;
                    }
                    return;
                }
                self.activity.file_tray.drag_hovering = false;
                self.anim.shelf_magnet.set_target(0.0);
                if self.cfg.modules.file_tray && !files.is_empty() {
                    let sum = self.shelf.stage_paths(
                        &files,
                        ShelfSourceKind::OriginalRef,
                        &self.cfg.file_shelf,
                        &mut self.activity.file_tray,
                    );
                    if sum.added > 0 || sum.bumped > 0 {
                        if !self.cfg.reduced_motion && !self.cfg.ultra_low_resource {
                            self.anim.shelf_absorb.value = 1.0;
                            self.anim.shelf_absorb.set_target(0.0);
                        }
                        self.anim.shelf_stack.set_target(1.0);
                    }
                    self.activity.active_tab = ActivityKind::FileTray;
                    self.activity.expanded = true;
                    self.anim.tab_portal.sync_or_select(
                        3,
                        crate::animation::portal::IndicatorRect {
                            x: 188.0,
                            y: 10.0,
                            w: 52.0,
                            h: 24.0,
                            radius: 12.0,
                        },
                        self.cfg.reduced_motion || self.cfg.ultra_low_resource,
                        self.cfg.animation_speed,
                    );
                    self.sync_layout_targets();
                }
            }
            WindowMsg::PowerSuspend => {
                self.focus.on_power_suspend(&self.cfg, &mut self.activity.timer);
                self.sync_timer_visuals();
            }
            WindowMsg::PowerStatusChanged => {
                if self.cfg.modules.sys_events {
                    if let Some(ref mut se) = self.sys_events {
                        se.on_power_status_changed(&self.cfg.smart);
                    }
                }
            }
            WindowMsg::BrightnessChanged(pct) => {
                self.tb_brightness_pct = pct.min(100);
                self.tb_dirty = true;
                if self.cfg.modules.sys_events {
                    if let Some(ref mut se) = self.sys_events {
                        se.on_brightness_changed(pct, &self.cfg.smart);
                    }
                }
            }
            WindowMsg::DeviceChanged { arrived, is_bt, label } => {
                if self.cfg.modules.sys_events {
                    if let Some(ref mut se) = self.sys_events {
                        se.on_device_changed(arrived, is_bt, label, &self.cfg.smart);
                    }
                }
            }
            WindowMsg::ClipboardUpdated => {
                self.activity.hub.handle_clipboard_update(&self.cfg.hub);
                if self.activity.expanded
                    && self.activity.active_tab == ActivityKind::Productivity
                    && self.activity.hub.active_tool == Some(ToolId::Clipboard)
                {
                    self.dirty_render = true;
                }
                if self.cfg.modules.sys_events {
                    if let Some(ref mut se) = self.sys_events {
                        se.on_clipboard_updated(&self.cfg.smart);
                    }
                }
                self.update_foreground_visibility();
            }
            WindowMsg::HotKey(hk_id) => {
                if hk_id == HOTKEY_RESTORE_TASKBAR_ID {
                    self.tb_shell.restore();
                    self.cfg.taskbar.mode = TaskbarOperatingMode::Companion;
                    let _ = self.cfg.save();
                    self.push_smart_event(SmartActivityEvent::simple(
                        SysNotifyKind::AppToast,
                        "taskbar_restore",
                        "Windows Taskbar Restored",
                        "Emergency shortcut restored standard Shell taskbar cleanly",
                    ));
                    self.tb_dirty = true;
                    return;
                }
                self.activity.expanded = true;
                self.activity.active_tab = ActivityKind::Productivity;
                self.activity.hub.open_tool(ToolId::Search, None, &self.cfg.hub);
                self.anim.tool_morph.snap(1.0);
                self.window.set_typing_focus(true);
                self.sync_layout_targets();
            }
            WindowMsg::KeyDown(vk) => self.handle_key_input(vk, false, false, false),
            WindowMsg::KeyDownMod { vk, shift, ctrl, alt } => self.handle_key_input(vk, shift, ctrl, alt),
            WindowMsg::FocusGained => {
                self.window.set_keyboard_focus_state(true);
                self.dirty_render = true;
            }
            WindowMsg::FocusLost => {
                if self.window.is_in_focus_transition() {
                    return;
                }
                self.window.set_keyboard_focus_state(false);
                self.window.set_ime_composing_state(false);
                self.activity.hub.clear_ime();
                self.activity.hub.clear_text_focus();
                self.window.set_typing_focus_with_restore(false, false);
                self.dirty_render = true;
            }
            WindowMsg::ImeStart => {
                self.window.set_ime_composing_state(true);
                self.dirty_render = true;
            }
            WindowMsg::ImeComposition { comp, cursor, result } => {
                self.window.set_ime_composing_state(!comp.is_empty());
                if let Some(res) = result {
                    if self.activity.expanded && self.activity.active_tab == ActivityKind::Productivity {
                        let _ = self.activity.hub.commit_ime_result(&res, &self.cfg.hub);
                    }
                } else if self.activity.expanded && self.activity.active_tab == ActivityKind::Productivity {
                    let _ = self.activity.hub.set_ime_composition(comp, cursor);
                }
                self.dirty_render = true;
            }
            WindowMsg::ImeEnd => {
                self.window.set_ime_composing_state(false);
                self.activity.hub.clear_ime();
                self.dirty_render = true;
            }
            WindowMsg::CharInput(ch) => {
                if (ch == '\r' || ch == '\n') && self.ignore_next_cr {
                    self.ignore_next_cr = false;
                    return;
                }
                self.ignore_next_cr = false;
                if self.activity.expanded && self.activity.active_tab == ActivityKind::Productivity {
                    if self.activity.hub.handle_char_input(ch, &self.cfg.hub, &self.bus) {
                        self.dirty_render = true;
                    }
                }
            }
            WindowMsg::DisplayOrDpiChanged => {
                self.monitor = target_monitor(self.cfg.monitor_index);
                self.window.reposition(&self.monitor, &self.cfg);
                self.window.set_topmost(self.effective_island_topmost());
                let _ = self.device.resize(
                    self.window.width_px,
                    self.window.height_px,
                    self.window.dpi,
                );
                let tb_topmost = self.effective_taskbar_topmost();
                if let Some(ref mut tb_w) = self.tb_window {
                    tb_w.reposition_with_topmost(&self.monitor, tb_topmost);
                    if let Some(ref mut tb_d) = self.tb_device {
                        let _ = tb_d.resize(tb_w.width_px, tb_w.height_px, tb_w.dpi);
                    }
                }
                if let Some(ref mut tg) = self.tb_glass_engine {
                    tg.set_monitor_index(self.monitor.index);
                    tg.release_backdrop_caches();
                }
                if let Some(ref mut g) = self.glass_engine {
                    g.set_monitor_index(self.monitor.index);
                    g.release_backdrop_caches();
                }
                self.tb_dirty = true;
                self.dirty_render = true;
            }
            WindowMsg::PowerResume => {
                self.monitor = target_monitor(self.cfg.monitor_index);
                self.window.reposition(&self.monitor, &self.cfg);
                self.window.set_topmost(self.effective_island_topmost());
                let _ = self.device.resize(
                    self.window.width_px,
                    self.window.height_px,
                    self.window.dpi,
                );
                let tb_topmost = self.effective_taskbar_topmost();
                if let Some(ref mut tb_w) = self.tb_window {
                    tb_w.reposition_with_topmost(&self.monitor, tb_topmost);
                    if let Some(ref mut tb_d) = self.tb_device {
                        let _ = tb_d.resize(tb_w.width_px, tb_w.height_px, tb_w.dpi);
                    }
                }
                if let Some(ref mut tg) = self.tb_glass_engine {
                    tg.set_monitor_index(self.monitor.index);
                    tg.release_backdrop_caches();
                }
                if let Some(ref mut g) = self.glass_engine {
                    g.set_monitor_index(self.monitor.index);
                    g.release_backdrop_caches();
                }
                if let Some(ref m) = self.media {
                    m.reconcile();
                }
                let outcome = self.focus.on_power_resume(&self.cfg, &mut self.activity.timer);
                if let Some(comp) = outcome.completion {
                    self.handle_focus_completion(comp);
                } else {
                    self.sync_timer_visuals();
                    self.dirty_render = true;
                }
            }
            WindowMsg::Timer(id) => {
                if id == TIMER_FAST_ID {
                    if let Some(until) = self.vol_popup_until {
                        if Instant::now() >= until
                            && self.activity.hovered_action != Some(HitAction::MediaVolumeSlider)
                            && self.activity.hovered_action != Some(HitAction::ToggleMute)
                            && self.dragging_slider != Some(HitAction::MediaVolumeSlider)
                        {
                            self.vol_popup_until = None;
                            self.anim.vol_open.set_target(0.0);
                            self.anim.vol_popup.set_target(0.0);
                            self.dirty_render = true;
                        }
                    }
                    let notif_expired = self.activity.expire_notifications(Instant::now());
                    if notif_expired {
                        self.start_notification_contraction();
                    }
                    if let Some(until) = self.activity.file_tray.status_until {
                        if Instant::now() >= until {
                            self.activity.file_tray.status_banner = None;
                            self.activity.file_tray.status_until = None;
                            self.dirty_render = true;
                        }
                    }
                    let comp_finalized = self.focus.poll_completion_window(&self.cfg, &mut self.activity.timer);
                    if comp_finalized {
                        self.sync_timer_visuals();
                    }
                    if notif_expired || comp_finalized {
                        self.sync_layout_targets();
                    }
                    if self.activity.sysmon.expanded_card.is_none()
                        && self.anim.sys_card_expand.value <= 0.02
                        && self.activity.sysmon.anim_card.is_some()
                    {
                        self.activity.sysmon.anim_card = None;
                    }
                    if self.cfg.sysmon.perf_mode == crate::core::config::SysMonPerfMode::RealTime
                        && self.is_sysmon_dashboard_visible()
                    {
                        self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                    let reminders = self.activity.hub.poll_reminders(&self.cfg.hub);
                    for ev in reminders {
                        self.push_smart_event(ev);
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::WorldClock)
                    {
                        self.dirty_render = true;
                    }
                    }
                    self.update_foreground_visibility();
                    if let Some(ref mut g) = self.glass_engine {
                        g.sampler.release_if_idle(750);
                    }
                    if let Some(ref mut tg) = self.tb_glass_engine {
                        tg.sampler.release_if_idle(750);
                    }
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled {
                        self.tb_state.refresh(&self.cfg.taskbar);
                        self.update_taskbar_visibility();
                        self.tb_dirty = true;
                    }
                    if self.cfg.modules.sys_events {
                        if let Some(ref mut se) = self.sys_events {
                            se.poll_lightweight_locks(&self.cfg.smart);
                        }
                    }
                } else if id == TIMER_1S_ID {
                    let (cur_state, primary_kind, _) = self.activity.resolve_layout(&self.cfg);
                    let media_prog_visible = (matches!(cur_state, IslandState::Compact | IslandState::Split)
                        && primary_kind == ActivityKind::Media)
                        || (cur_state == IslandState::Expanded
                            && self.activity.active_tab == ActivityKind::Media);
                    if media_prog_visible
                        && self.activity.media.active
                        && self.activity.media.is_playing
                        && !self.activity.gaming_hidden
                        && !self.activity.user_hidden
                        && self.dragging_slider != Some(HitAction::MediaSeekBar)
                    {
                        self.activity.media.position_ms = self.activity.media.position_ms.saturating_add(1000);
                        if self.activity.media.duration_ms > 0 {
                            self.activity.media.position_ms = self
                                .activity
                                .media
                                .position_ms
                                .min(self.activity.media.duration_ms);
                            let frac = (self.activity.media.position_ms as f32
                                / self.activity.media.duration_ms as f32)
                                .clamp(0.0, 1.0);
                            self.anim.progress_smooth.set_target(frac);
                        }
                        self.dirty_render = true;
                    }
                    if self.activity.timer.is_running() {
                        let outcome = self.focus.tick(&self.cfg, &mut self.activity.timer);
                        if let Some(comp) = outcome.completion {
                            self.handle_focus_completion(comp);
                        } else if outcome.second_changed
                            && !self.activity.gaming_hidden
                            && !self.activity.user_hidden
                        {
                            self.sync_timer_visuals();
                            self.dirty_render = true;
                        }
                    }
                    self.tick_sysmon_adaptive();
                    if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled && self.tb_reveal_t > 0.2 {
                        self.tb_dirty = true;
                    }
                    let reminders = self.activity.hub.poll_reminders(&self.cfg.hub);
                    for ev in reminders {
                        self.push_smart_event(ev);
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::WorldClock)
                    {
                        self.dirty_render = true;
                    }
                    let sess_changed = self.ai_bridge.sessions.tick_maintenance(
                        self.cfg.ai_bridge.stale_timeout_secs,
                        self.cfg.ai_bridge.completed_dismiss_secs,
                    );
                    let w_changed = self.ai_bridge.widgets.expire_ttl();
                    if sess_changed || w_changed {
                        self.sync_bridge_ui_view();
                        self.sync_layout_targets();
                        self.dirty_render = true;
                    } else if self.activity.expanded && self.activity.active_tab == ActivityKind::Agents {
                        // Keep live elapsed counters fresh only while Agents tab is open
                        self.sync_bridge_ui_view();
                        self.dirty_render = true;
                    }
                    let am = self.active_media_info();
                    let gdiag = self.current_glass_diagnostics();
                    let bsnap = self.ai_bridge.ui_snapshot(&self.cfg.ai_bridge);
                    self.tick_remote_update_scheduler();
                    let usnap = self.remote_update_snapshot();
                    if let Some(ref mut sw) = self.settings_wnd {
                        if sw.is_closed() {
                            // Release all settings GPU/D2D resources when closed
                            self.settings_wnd = None;
                        } else {
                            let snap = self.profiler.sample_system();
                            sw.update_perf(snap, &self.cfg, am, self.activity.notif_access.clone(), self.activity.notif_history.len(), gdiag);
                            sw.update_bridge(bsnap);
                            sw.update_remote_status(usnap);
                        }
                    }
                } else if id == TIMER_NOTIF_EXPIRE_ID {
                    unsafe {
                        let _ = KillTimer(self.window.hwnd, TIMER_NOTIF_EXPIRE_ID);
                    }
                    self.notif_expire_timer_active = false;
                    if self.activity.expire_notifications(Instant::now()) {
                        self.start_notification_contraction();
                        self.sync_layout_targets();
                    } else {
                        self.sync_notif_expire_timer();
                    }
                } else if id == TIMER_REVEAL_ID {
                    self.cancel_reveal_timer();
                    if self.is_cursor_inside_island() {
                        self.trigger_hover_reveal();
                    }
                } else if id == TIMER_HOVER_ID {
                    if self.activity.hovered_action.is_some() {
                        self.dirty_render = true;
                    }
                    if self.activity.expanded
                        && self.activity.active_tab == ActivityKind::Productivity
                        && self.activity.hub.active_tool == Some(ToolId::ColorPicker)
                    {
                        if let Some(ref mut cp) = self.activity.hub.color_picker {
                            if cp.picking {
                                cp.sample_cursor_pixel();
                                self.dirty_render = true;
                            }
                        }
                    }
                    let inside = self.is_cursor_inside_island();
                    let editing_hold = self.activity.expanded
                        && (self.window.has_typing_focus()
                            || self.activity.hub.text_focus.is_some()
                            || self.window.is_ime_composing()
                            || self.activity.hub.is_ime_composing()
                            || self.activity.hub.has_text_selection()
                            || self.activity.hub.customize_mode);
                    if editing_hold {
                        // Refresh blinking caret cadence cleanly without extra background timers
                        self.dirty_render = true;
                    }
                    let interacting = self.dragging_slider.is_some()
                        || self.activity.pressed_action.is_some()
                        || self.vol_popup_until.is_some()
                        || editing_hold
                        || self.settings_wnd.as_ref().map(|s| !s.is_closed()).unwrap_or(false);
                    if inside || interacting {
                        self.mouse_left_at = None;
                        if inside && !self.hovered {
                            self.hovered = true;
                            self.sync_layout_targets();
                        }
                    } else {
                        if self.hovered {
                            self.hovered = false;
                            self.sync_layout_targets();
                        }
                        let should_retract = (self.activity.expanded && self.cfg.auto_collapse_on_leave)
                            || self.activity.hover_revealed;
                        if should_retract {
                            let delay_ms = self.cfg.auto_hide.hide_delay_ms.max(120);
                            let now = Instant::now();
                            match self.mouse_left_at {
                                None => self.mouse_left_at = Some(now),
                                Some(t) if now.duration_since(t) >= Duration::from_millis(delay_ms) => {
                                    self.mouse_left_at = None;
                                    self.activity.expanded = false;
                                    self.activity.hover_revealed = false;
                                    self.sync_layout_targets();
                                }
                                _ => {}
                            }
                        } else {
                            self.sync_hover_timer();
                        }
                    }
                }
            }
        }
    }
}

/// Controlled component-isolation diagnostic runner (`--diag-screenshots`).
/// Verifies Windows capture compatibility, display-affinity flags, Z-order/topmost behavior,
/// and non-interfering hotkeys when individual subsystems are toggled independently.
pub fn run_screenshot_diagnostic_suite() -> String {
    use windows::Win32::Graphics::Gdi::GetWindowRgnBox;
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, VK_SNAPSHOT};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowDisplayAffinity, GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TOPMOST,
    };

    let cases: [(&str, DiagDisableFlags); 10] = [
        ("baseline_all_enabled", DiagDisableFlags::default()),
        ("disable_liquid_glass_backdrop", DiagDisableFlags { liquid_glass_backdrop: true, ..Default::default() }),
        ("disable_dxgi_duplication", DiagDisableFlags { dxgi_duplication: true, ..Default::default() }),
        ("disable_custom_taskbar", DiagDisableFlags { custom_taskbar: true, ..Default::default() }),
        ("disable_global_hotkeys", DiagDisableFlags { global_hotkeys: true, ..Default::default() }),
        ("disable_always_on_top", DiagDisableFlags { always_on_top: true, ..Default::default() }),
        ("disable_screenshot_module", DiagDisableFlags { screenshot_module: true, ..Default::default() }),
        ("disable_edge_peek", DiagDisableFlags { edge_peek: true, ..Default::default() }),
        ("disable_capture_exclusion_flags", DiagDisableFlags { capture_exclusion_flags: true, ..Default::default() }),
        ("disable_transparent_overlay", DiagDisableFlags { transparent_overlay: true, ..Default::default() }),
    ];

    let mut out = String::from("=== xflot Screenshot Component-Isolation Diagnostic ===\n");
    for (name, flags) in cases {
        match App::new_with_diag(Profiler::new(), flags) {
            Ok(mut app) => {
                app.dirty_render = true;
                app.step_and_render();
                unsafe {
                    let mut aff_i = 999u32;
                    let aff_ok = GetWindowDisplayAffinity(app.window.hwnd, &mut aff_i).is_ok();
                    let tb_aff = app.tb_window.as_ref().map(|tw| {
                        let mut a = 999u32;
                        let _ = GetWindowDisplayAffinity(tw.hwnd, &mut a);
                        a
                    });
                    let ex_i = GetWindowLongPtrW(app.window.hwnd, GWL_EXSTYLE) as u32;
                    let topmost_i = (ex_i & WS_EX_TOPMOST.0) != 0;
                    let mut rgn = RECT::default();
                    let rgn_t = GetWindowRgnBox(app.window.hwnd, &mut rgn);
                    // Verify PrintScreen (VK_SNAPSHOT) is NEVER hijacked by xflot
                    let prt_free = RegisterHotKey(app.window.hwnd, 0x7711, HOT_KEY_MODIFIERS(0), VK_SNAPSHOT.0 as u32).is_ok();
                    if prt_free {
                        let _ = UnregisterHotKey(app.window.hwnd, 0x7711);
                    }
                    out.push_str(&format!(
                        "{}: island_aff_ok={} island_aff={} tb_aff={:?} topmost={} rgn_type={:?} vk_snapshot_free={}\n",
                        name, aff_ok, aff_i, tb_aff, topmost_i, rgn_t, prt_free
                    ));
                    if name == "baseline_all_enabled" {
                        app.activity.media.active = true;
                        app.dirty_render = true;
                        app.step_and_render();
                        let gd = app.current_glass_diagnostics();
                        out.push_str(&format!(
                            "live_glass_telemetry: backend={:?} adapter={:?} capture={:?} refraction={:?} res={}x{} fallback={} reason={:?}\n",
                            gd.active_backend,
                            gd.adapter_name,
                            gd.capture_status,
                            gd.refraction_status,
                            gd.capture_resolution.0,
                            gd.capture_resolution.1,
                            gd.fallback_active,
                            gd.fallback_reason,
                        ));
                    }
                }
            }
            Err(e) => {
                out.push_str(&format!("{}: INIT_ERR {:?}\n", name, e));
            }
        }
    }
    out
}

impl App {
    #[allow(dead_code)]
    fn sync_bridge_pipe_lifecycle(&mut self) {
        if self.cfg.ai_bridge.enabled {
            if self.pipe_srv.is_none() {
                self.pipe_srv = Some(NamedPipeServer::start(
                    self.cfg.ai_bridge.pipe_name.clone(),
                    self.bus.clone(),
                ));
                self.ai_bridge.pipe_active = true;
            }
        } else if self.pipe_srv.is_some() {
            self.pipe_srv = None;
            self.ai_bridge.pipe_active = false;
        }
    }

    fn sync_bridge_ui_view(&mut self) {
        self.activity.bridge_view.sessions = self.ai_bridge.sessions.sessions.clone();
        self.activity.bridge_view.widgets = self.ai_bridge.widgets.widgets.clone();
        self.activity.bridge_view.subview_widgets = self.ai_bridge.sessions.subview_widgets;
        if let Some(ref mut sw) = self.settings_wnd {
            if !sw.is_closed() {
                sw.update_bridge(self.ai_bridge.ui_snapshot(&self.cfg.ai_bridge));
            }
        }
    }

    fn handle_bridge_ui_command(&mut self, act: crate::core::events::BridgeUiAction) {
        use crate::core::events::BridgeUiAction;
        match act {
            BridgeUiAction::ToggleEnabled => {
                self.cfg.ai_bridge.enabled = !self.cfg.ai_bridge.enabled;
                #[cfg(not(test))]
                self.sync_bridge_pipe_lifecycle();
                let _ = self.cfg.save();
            }
            BridgeUiAction::ToggleHttpEnabled => {
                self.cfg.ai_bridge.http_enabled = !self.cfg.ai_bridge.http_enabled;
                let _ = self.cfg.save();
            }
            BridgeUiAction::GrantWorkspace(cid) => {
                self.ai_bridge.permissions.grant_workspace_defaults(&cid);
            }
            BridgeUiAction::TogglePermission(cid, perm) => {
                let has = self
                    .ai_bridge
                    .permissions
                    .list_clients()
                    .into_iter()
                    .find(|c| c.client_id == cid)
                    .map(|c| c.permissions.contains(&perm))
                    .unwrap_or(false);
                if has {
                    self.ai_bridge.permissions.revoke_permission(&cid, perm);
                } else {
                    self.ai_bridge.permissions.grant_permission(&cid, perm);
                }
            }
            BridgeUiAction::ToggleDestructive(cid) => {
                let allow = self
                    .ai_bridge
                    .permissions
                    .list_clients()
                    .into_iter()
                    .find(|c| c.client_id == cid)
                    .map(|c| c.allow_destructive)
                    .unwrap_or(false);
                self.ai_bridge.permissions.set_allow_destructive(&cid, !allow);
            }
            BridgeUiAction::RevokeClient(cid) => {
                self.ai_bridge.permissions.revoke_client(&cid);
                let _ = self.ai_bridge.sessions.disconnect_client(&cid);
            }
            BridgeUiAction::ResetClient(cid) => {
                self.ai_bridge.permissions.reset_client(&cid);
            }
            BridgeUiAction::ResetAllPermissions => {
                self.ai_bridge.permissions.reset_all();
            }
            BridgeUiAction::DisconnectSession(ui_id) => {
                let _ = self.ai_bridge.sessions.dismiss_by_ui_id(ui_id);
            }
            BridgeUiAction::ToggleWidgetVisible(id) => {
                let cur = self
                    .ai_bridge
                    .widgets
                    .widgets
                    .iter()
                    .find(|w| w.id == id)
                    .map(|w| w.visible)
                    .unwrap_or(false);
                let _ = self.ai_bridge.widgets.set_visible(&id, !cur);
            }
            BridgeUiAction::DeleteWidget(id) => {
                let _ = self.ai_bridge.widgets.delete_widget(&id);
            }
            BridgeUiAction::ClearAuditLog => {
                self.ai_bridge.audit.clear();
            }
        }
        self.sync_bridge_ui_view();
        self.sync_layout_targets();
        self.dirty_render = true;
    }

    fn execute_widget_action(&mut self, ui_id: u64, target_idx: u32) {
        let Some(widget) = self
            .ai_bridge
            .widgets
            .widgets
            .iter()
            .find(|w| w.ui_id == ui_id)
            .cloned()
        else {
            return;
        };
        let mut counter = 0u32;
        let found = find_widget_node_action(&widget.root, &widget.state, target_idx, &mut counter);
        let Some((state_key_opt, action_opt)) = found else {
            return;
        };
        if let Some(sk) = state_key_opt {
            self.ai_bridge.widgets.toggle_state_key(ui_id, &sk);
            self.ai_bridge.events.emit(
                BridgeEventKind::WidgetChanged,
                "widget_state_toggled",
                serde_json::json!({ "widget_id": widget.id, "state_key": sk }),
            );
        }
        if let Some(act) = action_opt {
            match act {
                ApprovedWidgetAction::OpenTab { tab } => {
                    let kind = match tab.trim().to_ascii_lowercase().as_str() {
                        "media" => ActivityKind::Media,
                        "timer" | "focus" => ActivityKind::Timer,
                        "sysmon" | "system" => ActivityKind::SysMon,
                        "tray" | "file_tray" | "shelf" => ActivityKind::FileTray,
                        "hub" | "productivity" => ActivityKind::Productivity,
                        "alerts" | "notifications" => ActivityKind::Notifications,
                        _ => ActivityKind::Agents,
                    };
                    self.activity.expanded = true;
                    self.activity.active_tab = kind;
                    self.sync_layout_targets();
                }
                ApprovedWidgetAction::OpenHubTool { tool } => {
                    if let Some(tid) = crate::bridge::dispatcher::parse_tool_id(&tool) {
                        self.activity.expanded = true;
                        self.activity.active_tab = ActivityKind::Productivity;
                        self.activity.hub.open_tool(tid, None, &self.cfg.hub);
                        self.sync_layout_targets();
                    }
                }
                ApprovedWidgetAction::FocusToggle => {
                    self.focus.toggle(&self.cfg, &mut self.activity.timer);
                    self.notify_focus_changed();
                }
                ApprovedWidgetAction::FocusPause => {
                    self.focus.pause(&self.cfg, &mut self.activity.timer);
                    self.notify_focus_changed();
                }
                ApprovedWidgetAction::FocusResume => {
                    self.focus.resume(&self.cfg, &mut self.activity.timer);
                    self.notify_focus_changed();
                }
                ApprovedWidgetAction::FocusReset => {
                    self.focus.reset(&self.cfg, &mut self.activity.timer);
                    self.notify_focus_changed();
                }
                ApprovedWidgetAction::MediaPlayPause => {
                    if let Some(ref m) = self.media {
                        m.play_pause_for(&self.activity.media.session_key);
                    }
                }
                ApprovedWidgetAction::MediaNext => {
                    if let Some(ref m) = self.media {
                        m.next_for(&self.activity.media.session_key);
                    }
                }
                ApprovedWidgetAction::MediaPrev => {
                    if let Some(ref m) = self.media {
                        m.prev_for(&self.activity.media.session_key);
                    }
                }
                ApprovedWidgetAction::DismissNotification => {
                    let _ = self.dismiss_active_notification();
                }
                ApprovedWidgetAction::ToggleWidgetState { key } => {
                    self.ai_bridge.widgets.toggle_state_key(ui_id, &key);
                }
                ApprovedWidgetAction::EmitBridgeEvent { action_id } => {
                    self.ai_bridge.events.emit(
                        BridgeEventKind::WidgetActionTriggered,
                        "widget_button_action",
                        serde_json::json!({ "widget_id": widget.id, "action_id": action_id }),
                    );
                }
            }
        }
        self.sync_bridge_ui_view();
        self.dirty_render = true;
    }
}

fn find_widget_node_action(
    node: &WidgetNode,
    state: &std::collections::BTreeMap<String, String>,
    target_idx: u32,
    counter: &mut u32,
) -> Option<(Option<String>, Option<ApprovedWidgetAction>)> {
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
        return None;
    }
    match node {
        WidgetNode::Container { children, .. } => {
            for ch in children {
                if let Some(hit) = find_widget_node_action(ch, state, target_idx, counter) {
                    return Some(hit);
                }
            }
            None
        }
        WidgetNode::Button { action, .. } => {
            let idx = *counter;
            *counter += 1;
            if idx == target_idx {
                Some((None, Some(action.clone())))
            } else {
                None
            }
        }
        WidgetNode::Toggle { state_key, action, .. } => {
            let idx = *counter;
            *counter += 1;
            if idx == target_idx {
                Some((Some(state_key.clone()), action.clone()))
            } else {
                None
            }
        }
        _ => None,
    }
}

impl BridgeHostContext for App {
    fn cfg(&self) -> &Config {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Config {
        &mut self.cfg
    }
    fn activity(&self) -> &ActivityManager {
        &self.activity
    }
    fn activity_mut(&mut self) -> &mut ActivityManager {
        &mut self.activity
    }
    fn focus(&self) -> &FocusEngine {
        &self.focus
    }
    fn focus_mut(&mut self) -> &mut FocusEngine {
        &mut self.focus
    }
    fn bridge(&self) -> &AiBridgeState {
        &self.ai_bridge
    }
    fn bridge_mut(&mut self) -> &mut AiBridgeState {
        &mut self.ai_bridge
    }

    fn notify_config_changed(&mut self, persist: bool) {
        if persist {
            let _ = self.cfg.save();
        }
        self.window.sync_global_hotkey(self.cfg.hub.search_hotkey_enabled);
        self.monitor = target_monitor(self.cfg.monitor_index);
        self.window.reposition(&self.monitor, &self.cfg);
        self.window.set_topmost(self.effective_island_topmost());
        let _ = self.device.resize(
            self.window.width_px,
            self.window.height_px,
            self.window.dpi,
        );
        if let Ok(p) = Painter::new(&self.device, &self.cfg) {
            self.painter = p;
        }
        self.focus.apply_config_durations(&self.cfg, &mut self.activity.timer);
        self.anim.timer_progress.set_target(self.focus.progress_fraction());
        #[cfg(not(test))]
        self.sync_bridge_pipe_lifecycle();
        self.sync_taskbar_lifecycle();
        self.sync_screenshot_visibility_affinity();
        self.update_foreground_visibility();
        self.sync_bridge_ui_view();
        self.sync_layout_targets();
        self.dirty_render = true;
        self.tb_dirty = true;
    }

    fn notify_appearance_changed(&mut self, persist: bool) {
        self.notify_config_changed(persist);
    }

    fn notify_focus_changed(&mut self) {
        self.sync_timer_visuals();
        self.sync_layout_targets();
        self.dirty_render = true;
        if self.cfg.taskbar.mode != TaskbarOperatingMode::Disabled {
            self.tb_dirty = true;
        }
    }

    fn notify_ui_dirty(&mut self) {
        self.sync_bridge_ui_view();
        self.sync_layout_targets();
        self.dirty_render = true;
    }

    fn push_notification_event(&mut self, ev: SmartActivityEvent) {
        self.push_smart_event(ev);
    }

    fn cancel_notification_key(&mut self, coalesce_key: &str) -> bool {
        let ok = self.activity.cancel_coalesced(coalesce_key, Instant::now());
        if ok {
            self.sync_layout_targets();
            self.dirty_render = true;
        }
        ok
    }

    fn dismiss_active_notification(&mut self) -> bool {
        let had = self.activity.notification.is_some();
        if let Some(id) = self.activity.dismiss_active_notification(Instant::now()) {
            if let Some(ref ne) = self.notif_engine {
                ne.dismiss_notification(id);
            }
        }
        if had {
            self.start_notification_contraction();
            self.sync_layout_targets();
            self.dirty_render = true;
        }
        had
    }

    fn sample_system(&mut self, want_processes: bool) -> crate::activity::types::SysMonSample {
        let sample = self.sysmon.collect_sample(&self.cfg, true, want_processes);
        self.activity.sysmon.apply_sample(sample.clone());
        sample
    }

    fn current_brightness_pct(&self) -> u8 {
        self.tb_brightness_pct
    }

    fn set_current_brightness_pct(&mut self, pct: u8) {
        self.tb_brightness_pct = pct.min(100);
        self.tb_dirty = true;
    }

    fn media_get_sessions(&self) -> Vec<crate::modules::media::MediaSessionInfo> {
        self.media
            .as_ref()
            .map(|m| m.get_sessions(Duration::from_millis(900)))
            .unwrap_or_default()
    }

    fn media_select_session(&self, key: &str) -> Result<crate::modules::media::MediaSessionInfo, String> {
        let Some(ref m) = self.media else {
            return Err("Media controller is disabled or inactive".into());
        };
        m.select_session_by_key(key.to_string(), Duration::from_millis(900))
    }

    fn media_play(&self, key: Option<&str>) -> crate::modules::media::MediaCommandOutcome {
        if let Some(ref m) = self.media {
            m.play_confirmed(key.map(|s| s.to_string()), Duration::from_millis(1200))
        } else {
            crate::modules::media::MediaCommandOutcome {
                ok: false,
                supported: false,
                session_key: None,
                confirmed_status: "Disabled".into(),
                is_playing: false,
                position_ms: None,
                error: Some("Media module is disabled".into()),
            }
        }
    }

    fn media_pause(&self, key: Option<&str>) -> crate::modules::media::MediaCommandOutcome {
        if let Some(ref m) = self.media {
            m.pause_confirmed(key.map(|s| s.to_string()), Duration::from_millis(1200))
        } else {
            self.media_play(key)
        }
    }

    fn media_next(&self, key: Option<&str>) -> crate::modules::media::MediaCommandOutcome {
        if let Some(ref m) = self.media {
            m.next_confirmed(key.map(|s| s.to_string()), Duration::from_millis(1200))
        } else {
            self.media_play(key)
        }
    }

    fn media_previous(&self, key: Option<&str>) -> crate::modules::media::MediaCommandOutcome {
        if let Some(ref m) = self.media {
            m.prev_confirmed(key.map(|s| s.to_string()), Duration::from_millis(1200))
        } else {
            self.media_play(key)
        }
    }

    fn media_seek(&self, key: Option<&str>, pos_ms: u64) -> crate::modules::media::MediaCommandOutcome {
        if let Some(ref m) = self.media {
            m.seek_confirmed(key.map(|s| s.to_string()), pos_ms, Duration::from_millis(1200))
        } else {
            self.media_play(key)
        }
    }

    fn stage_shelf_paths(&mut self, paths: &[String]) -> usize {
        let sum = self.shelf.stage_paths(
            paths,
            ShelfSourceKind::OriginalRef,
            &self.cfg.file_shelf,
            &mut self.activity.file_tray,
        );
        self.sync_layout_targets();
        self.dirty_render = true;
        sum.added + sum.bumped
    }

    fn remove_shelf_item(&mut self, id: u64) -> bool {
        let ok = self
            .shelf
            .remove_item(id, &self.cfg.file_shelf, &mut self.activity.file_tray);
        if ok {
            self.sync_layout_targets();
            self.dirty_render = true;
        }
        ok
    }

    fn pin_shelf_item(&mut self, id: u64) -> bool {
        let before = self
            .activity
            .file_tray
            .items
            .iter()
            .any(|i| i.id == id);
        if before {
            self.shelf
                .toggle_pin(id, &self.cfg.file_shelf, &mut self.activity.file_tray);
            self.dirty_render = true;
        }
        before
    }

    fn clear_shelf(&mut self) {
        self.shelf
            .clear_shelf(&self.cfg.file_shelf, &mut self.activity.file_tray);
        self.sync_layout_targets();
        self.dirty_render = true;
    }

    fn taskbar_state(&mut self) -> &mut TaskbarState {
        &mut self.tb_state
    }

    fn sync_taskbar(&mut self) {
        self.tb_state.refresh(&self.cfg.taskbar);
        self.tb_dirty = true;
    }

    fn translate_text(&mut self, text: &str, lang_code: Option<&str>) -> Result<serde_json::Value, String> {
        use crate::modules::hub::translator::LangCode;
        let online = self.cfg.hub.translator_online_allowed;
        let tr = self.activity.hub.translator_mut();
        tr.source_text = text.to_string();
        if let Some(lc) = lang_code {
            if let Some(found) = LangCode::all()
                .into_iter()
                .find(|l| l.code().eq_ignore_ascii_case(lc))
            {
                tr.target_lang = found;
            }
        }
        tr.trigger_translate(online, &self.bus);
        Ok(serde_json::json!({
            "source": tr.source_text,
            "target_lang": tr.target_lang.code(),
            "translated": tr.translated_text,
            "status": tr.status_msg,
            "pending_online": tr.translating,
        }))
    }

    fn open_settings_window(&mut self, category: Option<&str>) {
        self.open_settings();
        if let Some(cat) = category {
            if let Some(ref mut wnd) = self.settings_wnd {
                wnd.select_category_by_name(cat);
            }
        }
    }

    fn request_graceful_shutdown(&mut self) {
        let _ = self.cfg.save();
        self.ai_bridge.permissions.save();
        self.ai_bridge.widgets.save();
        self.ai_bridge.save_custom_presets();
        self.bus.push(AppEvent::Quit);
    }
}

impl App {
    fn remote_update_snapshot(&self) -> RemoteUpdateUiSnapshot {
        RemoteUpdateUiSnapshot {
            checking: self.update_checking,
            downloading: self.update_downloading,
            download_bytes: self.update_download_bytes,
            download_total: self.update_download_total,
            last_check: self.update_last_check.clone(),
            downloaded: self.update_downloaded.clone(),
            last_error: self.update_error.clone(),
        }
    }

    fn sync_settings_remote_status(&mut self) {
        let usnap = self.remote_update_snapshot();
        if let Some(ref mut sw) = self.settings_wnd {
            if !sw.is_closed() {
                sw.update_remote_status(usnap);
            }
        }
    }

    fn tick_remote_update_scheduler(&mut self) {
        #[cfg(not(test))]
        {
            if !self.cfg.update.auto_check
                || self.cfg.update.check_frequency == UpdateCheckFrequency::ManualOnly
                || self.activity.gaming_hidden
                || self.update_checking
                || self.update_downloading
            {
                return;
            }
            if !self.update_startup_done {
                if self.app_launched_at.elapsed().as_secs() >= 4 {
                    self.update_startup_done = true;
                    self.spawn_remote_update_check(false);
                }
                return;
            }
            if let Some(interval) = self.cfg.update.check_frequency.interval_secs() {
                let now_epoch = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if now_epoch.saturating_sub(self.cfg.update.last_check_epoch) >= interval {
                    self.spawn_remote_update_check(false);
                }
            }
        }
    }

    fn spawn_remote_update_check(&mut self, manual: bool) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_error = None;
        let bus = self.bus.clone();
        let channel = self.cfg.update.channel;
        let etag = if manual { None } else { self.cfg.update.cached_etag.clone() };
        let skipped = self.cfg.update.skipped_version.clone();
        self.sync_settings_remote_status();

        std::thread::spawn(move || {
            let res = check_for_updates(channel, etag.as_deref(), skipped.as_deref())
                .map_err(|e| e.to_string());
            bus.push(AppEvent::UpdateCheckCompleted {
                result: res,
                manual,
            });
        });
    }

    fn handle_remote_update_check_completed(
        &mut self,
        result: Result<UpdateCheckSummary, String>,
        manual: bool,
    ) {
        self.update_checking = false;
        let now_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.cfg.update.last_check_epoch = now_epoch;

        match result {
            Ok(sum) => {
                if let Some(ref et) = sum.etag {
                    self.cfg.update.cached_etag = Some(et.clone());
                }
                self.update_error = None;
                self.update_last_check = Some(sum.clone());
                let _ = self.cfg.save();

                if sum.update_available && (!sum.skipped || manual) {
                    if self.cfg.update.notify_available {
                        let mut ev = SmartActivityEvent::simple(
                            SysNotifyKind::AppToast,
                            "xflot-update-avail",
                            "xflot Update Available",
                            format!(
                                "{} -> {} ({})",
                                sum.installed_build.display_version_build(),
                                sum.remote.display_label(),
                                sum.channel.label()
                            ),
                        );
                        ev.app_name = Some("xflot Updater".into());
                        ev.accent_rgb = Some([79, 140, 255]);
                        ev.launch_target = Some("__xflot_update_install__".into());
                        ev.duration_ms_override = Some(9000);
                        self.push_smart_event(ev);
                    }
                    if self.cfg.update.auto_download && !sum.skipped {
                        let install_after = self.cfg.update.auto_install;
                        self.spawn_remote_update_download(install_after);
                    }
                }
            }
            Err(err) => {
                self.update_error = Some(err);
                let _ = self.cfg.save();
            }
        }
        self.sync_settings_remote_status();
    }

    fn spawn_remote_update_download(&mut self, install_after: bool) {
        if self.update_downloading {
            return;
        }
        let Some(ref sum) = self.update_last_check else {
            self.spawn_remote_update_check(true);
            return;
        };
        let remote = sum.remote.clone();
        self.update_downloading = true;
        self.update_download_bytes = 0;
        self.update_download_total = Some(remote.installer_size_bytes);
        self.update_error = None;
        self.update_cancel_flag.store(false, Ordering::SeqCst);

        let bus = self.bus.clone();
        let cancel = self.update_cancel_flag.clone();
        let v_lbl = remote.display_label();
        self.sync_settings_remote_status();

        std::thread::spawn(move || {
            let mut last_pct = 0u64;
            let res = download_and_verify_update(&remote, Some(&cancel), false, |dl, tot| {
                let pct = tot
                    .filter(|&t| t > 0)
                    .map(|t| (dl * 100) / t)
                    .unwrap_or(0);
                if dl == 0 || pct >= last_pct + 2 || Some(dl) == tot {
                    last_pct = pct;
                    bus.push(AppEvent::UpdateDownloadProgress {
                        downloaded: dl,
                        total: tot,
                        version_label: v_lbl.clone(),
                    });
                }
            })
            .map_err(|e| e.to_string());
            bus.push(AppEvent::UpdateDownloadCompleted {
                result: res,
                install_after,
            });
        });
    }

    fn handle_remote_update_download_progress(
        &mut self,
        downloaded: u64,
        total: Option<u64>,
        version_label: String,
    ) {
        self.update_download_bytes = downloaded;
        self.update_download_total = total;
        let frac = total
            .filter(|&t| t > 0)
            .map(|t| (downloaded as f32 / t as f32).clamp(0.0, 1.0))
            .unwrap_or(0.15);
        let pct = (frac * 100.0).round() as u32;
        let sub = match total {
            Some(t) if t > 0 => format!(
                "{}% · {:.1} / {:.1} MB",
                pct,
                downloaded as f32 / (1024.0 * 1024.0),
                t as f32 / (1024.0 * 1024.0)
            ),
            _ => format!("{:.1} MB downloaded", downloaded as f32 / (1024.0 * 1024.0)),
        };
        let mut ev = SmartActivityEvent::simple(
            SysNotifyKind::DownloadProgress,
            "xflot-update-progress",
            format!("Downloading {}", version_label),
            sub,
        );
        ev.level = Some(frac);
        ev.is_ongoing = true;
        ev.launch_target = Some("__xflot_update_cancel__".into());
        self.push_smart_event(ev);
        self.sync_settings_remote_status();
    }

    fn handle_remote_update_download_completed(
        &mut self,
        result: Result<DownloadedUpdate, String>,
        install_after: bool,
    ) {
        self.update_downloading = false;
        if self
            .activity
            .notification
            .as_ref()
            .map(|n| n.coalesce_key == "xflot-update-progress")
            .unwrap_or(false)
        {
            self.activity.dismiss_active_notification(Instant::now());
            self.start_notification_contraction();
            self.sync_layout_targets();
        }
        match result {
            Ok(dl) => {
                self.update_error = None;
                self.update_downloaded = Some(dl.clone());
                self.sync_settings_remote_status();
                if install_after {
                    self.apply_downloaded_update();
                } else {
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::AppToast,
                        "xflot-update-ready",
                        "Update Verified & Ready",
                        format!("{} ({})", dl.release.display_label(), dl.authenticity.label()),
                    );
                    ev.app_name = Some("xflot Updater".into());
                    ev.accent_rgb = Some([52, 211, 153]);
                    ev.launch_target = Some("__xflot_update_apply__".into());
                    ev.duration_ms_override = Some(9000);
                    self.push_smart_event(ev);
                }
            }
            Err(err) => {
                self.update_error = Some(err);
                self.sync_settings_remote_status();
            }
        }
    }

    fn cancel_remote_update_download(&mut self) {
        self.update_cancel_flag.store(true, Ordering::SeqCst);
        self.update_downloading = false;
        if self
            .activity
            .notification
            .as_ref()
            .map(|n| n.coalesce_key == "xflot-update-progress")
            .unwrap_or(false)
        {
            self.activity.dismiss_active_notification(Instant::now());
            self.start_notification_contraction();
            self.sync_layout_targets();
        }
        self.update_error = Some("Download cancelled".into());
        self.sync_settings_remote_status();
    }

    fn apply_downloaded_update(&mut self) {
        let Some(ref dl) = self.update_downloaded else {
            self.spawn_remote_update_download(true);
            return;
        };
        match launch_verified_update_installer(dl, false, true, true) {
            Ok(_) => {
                let _ = self.cfg.save();
                self.tb_shell.restore();
                self.bus.push(AppEvent::Quit);
            }
            Err(err) => {
                self.update_error = Some(err.to_string());
                self.sync_settings_remote_status();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_width_nav_and_all_productivity_cards_clickable_e2e() {
        let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
        let Ok(mut app) = App::new(Profiler::new()) else {
            return;
        };
        app.cfg.hub.disabled_tools.clear();
        app.activity.expanded = true;
        app.activity.active_tab = ActivityKind::Productivity;
        app.activity.hub.close_tool();
        app.anim.expand_t.snap(1.0);
        app.anim.tool_morph.snap(0.0);
        app.sync_layout_targets();
        for _ in 0..80 {
            app.anim.step(1.0 / 60.0, &app.cfg);
        }
        app.render_once();

        // 1. Verify full-width 8-icon navigation bar evenly distributes Media..Preferences
        let nav_slots: Vec<HitRegion> = app
            .hit_regions
            .iter()
            .filter(|r| matches!(r.action, HitAction::TabSelect(_) | HitAction::OpenSettings))
            .cloned()
            .collect();
        assert_eq!(nav_slots.len(), 8, "expected all 8 nav icons in top bar");
        let min_w = nav_slots.iter().map(|r| r.w).fold(f32::MAX, f32::min);
        let max_w = nav_slots.iter().map(|r| r.w).fold(0.0f32, f32::max);
        assert!(
            (max_w - min_w) < 0.6 && min_w >= 40.0,
            "nav slots must have equal widths >=40 DIP (min={}, max={})",
            min_w,
            max_w
        );
        // Verify bar spans from left pad to right pad of main_rect
        let bar_span = (nav_slots.last().unwrap().x + nav_slots.last().unwrap().w) - nav_slots[0].x;
        assert!(
            bar_span > app.last_main_rect.w - 40.0,
            "nav bar should span full width ({} vs main_rect.w {})",
            bar_span,
            app.last_main_rect.w
        );

        // 2. Verify all 12 enabled Productivity Hub cards have full hit areas and open cleanly when clicked!
        let enabled = app.cfg.hub.enabled_tools();
        assert_eq!(enabled.len(), 12);
        for tool in enabled {
            app.activity.hub.close_tool();
            app.anim.tool_morph.snap(0.0);
            app.sync_layout_targets();
            app.anim.step(1.0 / 60.0, &app.cfg);
            app.render_once();

            let card = app
                .hit_regions
                .iter()
                .find(|r| r.action == HitAction::HubSelectTool(tool))
                .cloned()
                .unwrap_or_else(|| panic!("missing HitRegion for Hub card {:?}", tool));
            assert!(card.w >= 90.0 && card.h >= 44.0, "unexpected small card {:?}: {:?}", tool, (card.w, card.h));

            // Click center of the card
            let cx = card.x + card.w * 0.5;
            let cy = card.y + card.h * 0.5;
            app.handle_left_down(cx, cy);
            app.handle_left_click(cx, cy);
            assert_eq!(
                app.activity.hub.active_tool,
                Some(tool),
                "clicking card {:?} at ({}, {}) failed to open module",
                tool,
                cx,
                cy
            );
            assert!(app.activity.expanded, "island collapsed when clicking card {:?}", tool);

            // Escape closes back to Hub grid without collapsing island
            app.on_window_msg(WindowMsg::KeyDown(0x1B));
            assert_eq!(app.activity.hub.active_tool, None);
            assert!(app.activity.expanded);
        }

        // 3. Verify clicking top bar switches cleanly between all 7 content tabs
        for kind in [
            ActivityKind::Media,
            ActivityKind::Timer,
            ActivityKind::SysMon,
            ActivityKind::FileTray,
            ActivityKind::Notifications,
            ActivityKind::Productivity,
            ActivityKind::Agents,
        ] {
            app.render_once();
            let reg = app
                .hit_regions
                .iter()
                .find(|r| r.action == HitAction::TabSelect(kind))
                .cloned()
                .unwrap_or_else(|| panic!("missing TabSelect region for {:?}", kind));
            app.handle_left_down(reg.x + reg.w * 0.5, reg.y + reg.h * 0.5);
            app.handle_left_click(reg.x + reg.w * 0.5, reg.y + reg.h * 0.5);
            assert_eq!(app.activity.active_tab, kind);
        }
    }

    #[test]
    fn productivity_hub_all_tools_20_cycles_rapid_navigation_and_wm_input_e2e() {
        use crate::modules::hub::HubNavState;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            SendMessageW, WM_CANCELMODE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        };
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let Ok(mut app) = App::new(Profiler::new()) else {
            return;
        };
        app.cfg.hub.disabled_tools.clear();
        app.cfg.hub.layout_mode = crate::core::config::HubLayoutMode::Grid;
        app.activity.expanded = true;
        app.activity.active_tab = ActivityKind::Productivity;
        app.sync_layout_targets();
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(8));
            app.step_and_render();
        }
        let tools = app.cfg.hub.enabled_tools();
        assert_eq!(tools.len(), 12);
        let scale = app.window.dpi_scale();

        // Test ALL 12 tools x 20 cycles: open -> interact -> immediate Back (even mid-open!) -> open next -> WM_CANCELMODE
        for cycle in 0..24 {
            let t = tools[cycle % tools.len()];
            app.dirty_render = true;
            app.step_and_render();
            let card = app
                .hit_regions
                .iter()
                .find(|r| r.action == HitAction::HubSelectTool(t))
                .cloned()
                .unwrap_or_else(|| panic!("cycle {cycle}: missing HubSelectTool({t:?})"));
            let lp = LPARAM(
                (((card.x + card.w * 0.5) * scale).round() as isize & 0xFFFF)
                    | ((((card.y + card.h * 0.5) * scale).round() as isize & 0xFFFF) << 16),
            );
            unsafe {
                let _ = SendMessageW(app.window.hwnd, WM_MOUSEMOVE, WPARAM(0), lp);
                let _ = SendMessageW(app.window.hwnd, WM_LBUTTONDOWN, WPARAM(1), lp);
                let _ = SendMessageW(app.window.hwnd, WM_LBUTTONUP, WPARAM(0), lp);
            }
            assert_eq!(app.activity.hub.active_tool, Some(t));
            assert_eq!(app.activity.hub.nav_state, HubNavState::OpeningTool(t));

            // Test immediate 1-frame Back click (previously blocked by tm > 0.45!) as well as settled close
            app.step_and_render();
            if cycle % 3 == 0 {
                let back = app
                    .hit_regions
                    .iter()
                    .find(|r| r.action == HitAction::HubBackToGrid)
                    .cloned()
                    .expect("Back button must be immediately interactive on frame 1");
                let blp = LPARAM(
                    (((back.x + 12.0) * scale).round() as isize & 0xFFFF)
                        | ((((back.y + 12.0) * scale).round() as isize & 0xFFFF) << 16),
                );
                unsafe {
                    let _ = SendMessageW(app.window.hwnd, WM_MOUSEMOVE, WPARAM(0), blp);
                    let _ = SendMessageW(app.window.hwnd, WM_LBUTTONDOWN, WPARAM(1), blp);
                    let _ = SendMessageW(app.window.hwnd, WM_LBUTTONUP, WPARAM(0), blp);
                }
            } else {
                // Interact with the tool before closing
                if t == ToolId::ColorPicker {
                    app.execute_hub_tool_action(ToolId::ColorPicker, 1, 0);
                    assert!(app.activity.hub.color_picker.as_ref().unwrap().picking);
                } else if t == ToolId::Calculator {
                    app.execute_hub_tool_action(ToolId::Calculator, 115, 0);
                } else {
                    app.on_window_msg(WindowMsg::CharInput('a'));
                }
                for _ in 0..8 {
                    std::thread::sleep(Duration::from_millis(8));
                    app.step_and_render();
                }
                if cycle % 2 == 1 {
                    app.on_window_msg(WindowMsg::KeyDown(0x1B)); // Esc close
                } else {
                    let back = app
                        .hit_regions
                        .iter()
                        .find(|r| r.action == HitAction::HubBackToGrid)
                        .cloned()
                        .expect("Back button missing after interaction");
                    app.on_window_msg(WindowMsg::LeftDown(back.x + 10.0, back.y + 10.0));
                    app.on_window_msg(WindowMsg::LeftClick(back.x + 10.0, back.y + 10.0));
                }
            }

            assert_eq!(app.activity.hub.active_tool, None);
            assert!(
                matches!(app.activity.hub.nav_state, HubNavState::RestoringHub | HubNavState::HubReady),
                "unexpected nav_state after close: {:?}",
                app.activity.hub.nav_state
            );
            // Simulate capture loss mid-transition and verify state never locks
            unsafe {
                let _ = SendMessageW(app.window.hwnd, WM_CANCELMODE, WPARAM(0), LPARAM(0));
            }
            app.step_and_render();
            assert!(
                app.hit_regions
                    .iter()
                    .filter(|r| matches!(r.action, HitAction::HubSelectTool(_)))
                    .count()
                    >= 12,
                "all 12 Hub cards must remain clickable immediately after close on cycle {cycle}"
            );
        }

        // Wait watchdog/settle and confirm HubReady + List layout also cycles cleanly
        std::thread::sleep(Duration::from_millis(480));
        app.step_and_render();
        assert_eq!(app.activity.hub.nav_state, HubNavState::HubReady);

        app.cfg.hub.layout_mode = crate::core::config::HubLayoutMode::List;
        app.dirty_render = true;
        app.step_and_render();
        let list_card = app
            .hit_regions
            .iter()
            .find(|r| matches!(r.action, HitAction::HubSelectTool(_)))
            .cloned()
            .expect("List layout card missing");
        app.on_window_msg(WindowMsg::LeftDown(list_card.x + 10.0, list_card.y + 10.0));
        app.on_window_msg(WindowMsg::LeftClick(list_card.x + 10.0, list_card.y + 10.0));
        assert!(app.activity.hub.active_tool.is_some());
        app.on_window_msg(WindowMsg::KeyDown(0x1B));
        assert_eq!(app.activity.hub.active_tool, None);
    }

    #[test]
    fn screenshot_component_isolation_matrix_and_capture_modes_e2e() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let report = run_screenshot_diagnostic_suite();
        assert!(report.contains("baseline_all_enabled: island_aff_ok=true"));
        assert!(report.contains("vk_snapshot_free=true"));
        assert!(!report.contains("INIT_ERR"));

        let Ok(mut app) = App::new(Profiler::new()) else {
            return;
        };
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::GetWindowDisplayAffinity;
            // Verify IncludeIsland vs HideIsland vs SmartCapture affinities on real HWND
            for (mode, expected_aff) in [
                (ScreenshotVisibilityMode::IncludeIsland, 0u32),
                (ScreenshotVisibilityMode::HideIsland, 0x11u32),
                (ScreenshotVisibilityMode::SmartCapture, 0u32),
            ] {
                app.cfg.screenshot_visibility = mode;
                app.sync_screenshot_visibility_affinity();
                let mut aff = 999u32;
                assert!(GetWindowDisplayAffinity(app.window.hwnd, &mut aff).is_ok());
                assert_eq!(aff, expected_aff, "wrong display affinity for {:?}", mode);
            }

            // Verify capture overlay pause/topmost yield & restore cleanly
            app.cfg.always_on_top = true;
            app.cfg.screenshot_visibility = ScreenshotVisibilityMode::SmartCapture;
            app.sync_screenshot_visibility_affinity();
            app.set_capture_overlay_state(true);
            assert!(crate::render::liquid_glass::is_external_capture_paused());
            assert!(!app.effective_island_topmost());
            assert!(!app.effective_taskbar_topmost());
            app.set_capture_overlay_state(false);
            assert!(!crate::render::liquid_glass::is_external_capture_paused());
            assert!(app.effective_island_topmost());
            assert!(app.effective_taskbar_topmost());
        }
    }

    fn assert_hub_input_invariant(app: &App, ctx: &str) {
        let hub_cards = app
            .hit_regions
            .iter()
            .filter(|r| matches!(r.action, HitAction::HubSelectTool(_)))
            .count();
        let tool_hits = app
            .hit_regions
            .iter()
            .filter(|r| matches!(r.action, HitAction::HubBackToGrid | HitAction::HubToolAction(..)))
            .count();
        assert!(
            !(hub_cards > 0 && tool_hits > 0),
            "{ctx}: Hub cards ({hub_cards}) and active tool hits ({tool_hits}) must NEVER coexist: {}",
            app.hub_runtime_diagnostics()
        );
        if app.activity.hub.active_tool.is_none() {
            assert_eq!(
                tool_hits, 0,
                "{ctx}: hidden/closed tool must emit 0 hit regions: {}",
                app.hub_runtime_diagnostics()
            );
        }
        if !app.activity.expanded {
            assert!(
                !app.activity
                    .hub
                    .color_picker
                    .as_ref()
                    .map(|c| c.picking)
                    .unwrap_or(false),
                "{ctx}: collapsed ColorPicker must never keep screen sampling active"
            );
        }
    }

    #[test]
    fn productivity_hub_collapse_reopen_repro_50_cycles_and_interruptions_e2e() {
        use crate::modules::hub::HubNavState;
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let Ok(mut app) = App::new(Profiler::new()) else {
            return;
        };
        app.cfg.hub.disabled_tools.clear();
        app.cfg.hub.layout_mode = crate::core::config::HubLayoutMode::Grid;
        app.cfg.auto_collapse_on_leave = true;
        app.cfg.auto_hide.hide_delay_ms = 120;
        app.activity.expanded = true;
        app.activity.active_tab = ActivityKind::Productivity;
        app.sync_layout_targets();
        for _ in 0..40 {
            app.anim.step(1.0 / 60.0, &app.cfg);
        }
        app.render_once();
        assert_hub_input_invariant(&app, "init");

        // 1. Exact reproduction scenario under Smart (ColorPicker idle vs active picking), ResumeLast, ReturnToHub
        for policy in [
            ProductivityToolPersistence::Smart,
            ProductivityToolPersistence::ResumeLast,
            ProductivityToolPersistence::ReturnToHub,
        ] {
            app.cfg.hub.tool_persistence = policy;
            app.activity.hub.close_tool_immediate();
            app.activity.expanded = true;
            app.activity.active_tab = ActivityKind::Productivity;
            app.sync_layout_targets();
            app.render_once();

            // Click ColorPicker card
            let card = app
                .hit_regions
                .iter()
                .find(|r| r.action == HitAction::HubSelectTool(ToolId::ColorPicker))
                .cloned()
                .expect("ColorPicker card missing");
            app.handle_left_down(card.x + card.w * 0.5, card.y + card.h * 0.5);
            app.handle_left_click(card.x + card.w * 0.5, card.y + card.h * 0.5);
            assert_eq!(app.activity.hub.active_tool, Some(ToolId::ColorPicker));

            // Activate screen color sampling too in Smart/ResumeLast
            app.execute_hub_tool_action(ToolId::ColorPicker, 1, 0);
            assert!(app.activity.hub.color_picker.as_ref().unwrap().picking);
            for _ in 0..35 {
                app.anim.step(1.0 / 60.0, &app.cfg);
            }
            app.render_once();
            assert_hub_input_invariant(&app, "colorpicker_open");

            // Simulate mouse leave + automatic collapse timer firing
            app.on_window_msg(WindowMsg::MouseLeave);
            app.mouse_left_at = Some(Instant::now() - Duration::from_millis(500));
            app.activity.expanded = false;
            app.sync_layout_targets();
            for _ in 0..45 {
                app.anim.step(1.0 / 60.0, &app.cfg);
            }
            app.render_once();
            assert_hub_input_invariant(&app, "after_auto_collapse");

            // Hover / reopen island
            app.activity.expanded = true;
            app.sync_layout_targets();
            for _ in 0..40 {
                app.anim.step(1.0 / 60.0, &app.cfg);
            }
            app.render_once();
            assert_hub_input_invariant(&app, "after_reopen");

            match policy {
                ProductivityToolPersistence::Smart | ProductivityToolPersistence::ReturnToHub => {
                    assert_eq!(app.activity.hub.active_tool, None, "policy={policy:?} must return to Hub cleanly");
                    assert_eq!(app.activity.hub.nav_state, HubNavState::HubReady);
                    let hub_cards = app
                        .hit_regions
                        .iter()
                        .filter(|r| matches!(r.action, HitAction::HubSelectTool(_)))
                        .count();
                    assert_eq!(hub_cards, 12, "all 12 Hub cards must be clickable immediately after reopen");
                    // Verify clicking Calculator works directly without clicking any invisible close button!
                    let calc = app
                        .hit_regions
                        .iter()
                        .find(|r| r.action == HitAction::HubSelectTool(ToolId::Calculator))
                        .cloned()
                        .unwrap();
                    app.handle_left_down(calc.x + 12.0, calc.y + 12.0);
                    app.handle_left_click(calc.x + 12.0, calc.y + 12.0);
                    assert_eq!(app.activity.hub.active_tool, Some(ToolId::Calculator));
                }
                ProductivityToolPersistence::ResumeLast => {
                    assert_eq!(app.activity.hub.active_tool, Some(ToolId::ColorPicker));
                    assert_eq!(app.activity.hub.nav_state, HubNavState::ToolActive(ToolId::ColorPicker));
                    assert!(
                        (app.anim.tool_morph.value - 1.0).abs() < 0.05,
                        "ResumeLast must keep tool_morph synced at 1.0 (no ghost hub grid!)"
                    );
                    let back = app
                        .hit_regions
                        .iter()
                        .find(|r| r.action == HitAction::HubBackToGrid)
                        .cloned()
                        .expect("visible Back button must work in ResumeLast");
                    app.handle_left_down(back.x + 8.0, back.y + 8.0);
                    app.handle_left_click(back.x + 8.0, back.y + 8.0);
                    app.render_once();
                    assert_eq!(app.activity.hub.active_tool, None);
                }
            }
        }

        // 2. Smart Calculator session persistence across auto-collapse + reopen
        app.cfg.hub.tool_persistence = ProductivityToolPersistence::Smart;
        app.activity.hub.close_tool_immediate();
        app.activity.expanded = true;
        app.sync_layout_targets();
        app.activity.hub.open_tool(ToolId::Calculator, None, &app.cfg.hub);
        app.anim.tool_morph.snap(1.0);
        app.execute_hub_tool_action(ToolId::Calculator, 115, 0); // "1"
        app.execute_hub_tool_action(ToolId::Calculator, 123, 0); // "+"
        app.execute_hub_tool_action(ToolId::Calculator, 116, 0); // "2"
        app.execute_hub_tool_action(ToolId::Calculator, 124, 0); // "="
        let calc_res_before = app.activity.hub.calculator.as_ref().unwrap().result.clone();
        assert_eq!(calc_res_before, "3");
        // Auto-collapse and reopen
        app.activity.expanded = false;
        app.sync_layout_targets();
        app.activity.expanded = true;
        app.sync_layout_targets();
        app.render_once();
        assert_eq!(app.activity.hub.active_tool, Some(ToolId::Calculator));
        assert_eq!(app.activity.hub.calculator.as_ref().unwrap().result, "3");
        assert_hub_input_invariant(&app, "smart_calc_resume");

        // 3. 55 repeated open -> collapse -> reopen -> close cycles for BOTH ColorPicker and Calculator
        for cycle in 0..55 {
            for tool in [ToolId::ColorPicker, ToolId::Calculator] {
                app.cfg.hub.tool_persistence = if cycle % 2 == 0 {
                    ProductivityToolPersistence::Smart
                } else {
                    ProductivityToolPersistence::ResumeLast
                };
                app.activity.hub.close_tool_immediate();
                app.anim.tool_morph.snap(0.0);
                app.activity.expanded = true;
                app.activity.active_tab = ActivityKind::Productivity;
                app.sync_layout_targets();
                for _ in 0..5 {
                    app.anim.step(1.0 / 60.0, &app.cfg);
                }
                app.render_once();
                let card = app
                    .hit_regions
                    .iter()
                    .find(|r| r.action == HitAction::HubSelectTool(tool))
                    .cloned()
                    .unwrap_or_else(|| panic!("cycle {cycle} missing card {tool:?}"));
                app.handle_left_down(card.x + card.w * 0.5, card.y + card.h * 0.5);
                app.handle_left_click(card.x + card.w * 0.5, card.y + card.h * 0.5);
                assert_eq!(app.activity.hub.active_tool, Some(tool));

                // Mid-opening collapse interruption on odd cycles, settled collapse on even cycles
                if cycle % 2 == 0 {
                    for _ in 0..25 {
                        app.anim.step(1.0 / 60.0, &app.cfg);
                    }
                }
                if tool == ToolId::ColorPicker {
                    app.execute_hub_tool_action(ToolId::ColorPicker, 1, 0);
                }
                app.on_window_msg(WindowMsg::MouseLeave);
                app.activity.expanded = false;
                app.sync_layout_targets();
                app.anim.step(1.0 / 60.0, &app.cfg);
                app.render_once();
                assert_hub_input_invariant(&app, "55_cycle_collapsed");

                // Rapid reopen before collapse settles
                app.activity.expanded = true;
                app.sync_layout_targets();
                app.anim.step(1.0 / 60.0, &app.cfg);
                app.render_once();
                assert_hub_input_invariant(&app, "55_cycle_reopened");

                if app.activity.hub.active_tool.is_some() {
                    app.on_window_msg(WindowMsg::KeyDown(0x1B));
                    app.render_once();
                }
                assert_eq!(app.activity.hub.active_tool, None);
                assert_hub_input_invariant(&app, "55_cycle_after_esc");
            }
        }

        // 4. All 12 modules across collapse/reopen, notifications, Edge Peek, fullscreen, tab switching & Multi-DPI
        let all_tools = app.cfg.hub.enabled_tools();
        assert_eq!(all_tools.len(), 12);
        app.cfg.hub.tool_persistence = ProductivityToolPersistence::Smart;
        for (idx, tool) in all_tools.iter().copied().enumerate() {
            app.activity.hub.close_tool_immediate();
            app.activity.expanded = true;
            app.activity.active_tab = ActivityKind::Productivity;
            app.sync_layout_targets();
            app.render_once();

            let card = app
                .hit_regions
                .iter()
                .find(|r| r.action == HitAction::HubSelectTool(tool))
                .cloned()
                .unwrap();
            app.handle_left_down(card.x + 15.0, card.y + 15.0);
            app.handle_left_click(card.x + 15.0, card.y + 15.0);

            // Interrupt with notification or tab switch or Edge Peek
            if idx % 3 == 0 {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::Volume,
                    "vol",
                    "Volume 60%",
                    "System Output",
                );
                ev.level = Some(0.6);
                app.push_smart_event(ev);
            } else if idx % 3 == 1 {
                app.activity.foreground_app_obscuring = true;
                app.trigger_hover_reveal();
            } else {
                app.activity.active_tab = ActivityKind::Media;
                app.sync_layout_targets();
                app.activity.active_tab = ActivityKind::Productivity;
                app.sync_layout_targets();
            }

            // Fullscreen hide & restore
            app.activity.gaming_hidden = true;
            app.activity.expanded = false;
            app.sync_layout_targets();
            app.activity.gaming_hidden = false;
            app.activity.expanded = true;
            app.sync_layout_targets();
            app.render_once();
            assert_hub_input_invariant(&app, "all_12_restore");

            app.activity.hub.close_tool_immediate();
            app.sync_layout_targets();
        }

        // 5. Verify DPI scaling (96, 144, 192 DPI) keeps Hub card hits aligned & responsive
        app.activity.hub.close_tool_immediate();
        app.activity.expanded = true;
        app.activity.active_tab = ActivityKind::Productivity;
        app.sync_layout_targets();
        for dpi in [96.0f32, 144.0f32, 192.0f32] {
            let scale = dpi / 96.0;
            let _ = app.device.resize(
                (CANVAS_W_DIP * scale).round() as u32,
                (380.0 * scale).round() as u32,
                dpi,
            );
            app.render_once();
            let card = app
                .hit_regions
                .iter()
                .find(|r| r.action == HitAction::HubSelectTool(ToolId::Translator))
                .cloned()
                .expect("Translator card missing at DPI scale");
            app.handle_left_down(card.x + card.w * 0.5, card.y + card.h * 0.5);
            app.handle_left_click(card.x + card.w * 0.5, card.y + card.h * 0.5);
            assert_eq!(app.activity.hub.active_tool, Some(ToolId::Translator));
            app.activity.hub.close_tool_immediate();
        }

        println!("[HUB-DIAG-SUMMARY] {}", app.hub_runtime_diagnostics());
    }

    #[test]
    fn productivity_hub_keyboard_editing_focus_ime_and_passive_modes_e2e() {
        use crate::modules::hub::ActiveTextTarget;
        use crate::window::island_window::InteractionMode;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SendMessageW, GWL_EXSTYLE, MA_ACTIVATE, MA_NOACTIVATE, WM_CHAR,
            WM_KILLFOCUS, WM_MOUSEACTIVATE, WM_SETFOCUS, WS_EX_NOACTIVATE,
        };
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let Ok(mut app) = App::new(Profiler::new()) else {
            return;
        };
        app.cfg.hub.disabled_tools.clear();
        app.cfg.auto_collapse_on_leave = true;
        app.cfg.auto_hide.hide_delay_ms = 120;

        // 1. Passive Mode guarantee (Media / System): WS_EX_NOACTIVATE set & WM_MOUSEACTIVATE == MA_NOACTIVATE
        app.activity.expanded = true;
        app.activity.active_tab = ActivityKind::Media;
        app.sync_layout_targets();
        app.render_once();
        assert_eq!(app.window.interaction_mode(), InteractionMode::Passive);
        unsafe {
            let ex = GetWindowLongPtrW(app.window.hwnd, GWL_EXSTYLE) as u32;
            assert_ne!(ex & WS_EX_NOACTIVATE.0, 0, "Passive Media tab must keep WS_EX_NOACTIVATE");
            let ma = SendMessageW(app.window.hwnd, WM_MOUSEACTIVATE, WPARAM(0), LPARAM(0)).0;
            assert_eq!(ma, MA_NOACTIVATE as isize, "Passive tab must return MA_NOACTIVATE");
        }

        // 2. Notes: create -> multiline + Unicode -> auto-hide suspended while typing -> save -> close -> reopen -> edit -> delete
        app.activity.active_tab = ActivityKind::Productivity;
        app.sync_layout_targets();
        for cycle in 0..3 {
            app.activity.hub.open_tool(ToolId::Notes, None, &app.cfg.hub);
            app.anim.tool_morph.snap(1.0);
            app.window.set_typing_focus(app.activity.hub.wants_keyboard_typing());
            app.render_once();
            assert_eq!(app.window.interaction_mode(), InteractionMode::Interactive);
            unsafe {
                let ex = GetWindowLongPtrW(app.window.hwnd, GWL_EXSTYLE) as u32;
                assert_eq!(ex & WS_EX_NOACTIVATE.0, 0, "Interactive Notes must clear WS_EX_NOACTIVATE");
                let ma = SendMessageW(app.window.hwnd, WM_MOUSEACTIVATE, WPARAM(0), LPARAM(0)).0;
                assert_eq!(ma, MA_ACTIVATE as isize, "Interactive Notes must return MA_ACTIVATE");
                let _ = SendMessageW(app.window.hwnd, WM_SETFOCUS, WPARAM(0), LPARAM(0));
            }
            assert!(app.window.has_keyboard_focus());
            app.execute_hub_tool_action(ToolId::Notes, 0, 0); // + New
            for ch in format!("Note {cycle}\rLine 2 日本").chars() {
                unsafe {
                    let _ = SendMessageW(app.window.hwnd, WM_CHAR, WPARAM(ch as usize), LPARAM(0));
                }
            }
            let body = app.activity.hub.notes.as_ref().unwrap().active_note().unwrap().body.clone();
            assert!(body.contains(&format!("Note {cycle}\nLine 2 日本")));

            // Suspend auto-collapse while editing even if mouse leaves past delay
            app.hovered = false;
            app.mouse_left_at = Some(Instant::now() - Duration::from_secs(2));
            app.on_window_msg(WindowMsg::Timer(TIMER_HOVER_ID));
            assert!(app.activity.expanded, "Auto-collapse must suspend while typing in Notes");

            // Selection, Shift+Left, Backspace, Delete, Undo/Redo, IME
            app.handle_key_input(0x24, false, false, false); // Home
            app.handle_key_input(0x27, true, false, false);  // Shift+Right
            app.handle_key_input(0x08, false, false, false); // Backspace deletes 'L'
            assert!(app.activity.hub.notes.as_ref().unwrap().active_note().unwrap().body.contains("ine 2"));
            app.handle_key_input(0x5A, false, true, false);  // Ctrl+Z Undo restores 'L'
            assert!(app.activity.hub.notes.as_ref().unwrap().active_note().unwrap().body.contains("Line 2"));

            // Escape closes Notes -> restores Passive Mode
            app.on_window_msg(WindowMsg::KeyDown(0x1B));
            assert_eq!(app.activity.hub.active_tool, None);
            assert_eq!(app.window.interaction_mode(), InteractionMode::Passive);

            // Reopen Notes -> note draft preserved, filter & Delete removes it cleanly
            app.activity.hub.open_tool(ToolId::Notes, None, &app.cfg.hub);
            app.execute_hub_tool_action(ToolId::Notes, 98, 0); // NoteSearch
            app.handle_key_input(0x41, false, true, false); // Ctrl+A
            app.handle_key_input(0x08, false, false, false); // Clear previous filter
            unsafe {
                let _ = SendMessageW(app.window.hwnd, WM_CHAR, WPARAM('N' as usize), LPARAM(0));
            }
            assert!(!app.activity.hub.notes.as_ref().unwrap().filtered().is_empty());
            app.execute_hub_tool_action(ToolId::Notes, 3, 0); // Delete selected note
            app.execute_hub_tool_action(ToolId::Notes, 98, 0);
            app.handle_key_input(0x41, false, true, false);
            app.handle_key_input(0x08, false, false, false);
            app.on_window_msg(WindowMsg::KeyDown(0x1B));
        }

        // 3. Tasks: add via Enter -> priority -> due -> inline edit -> complete -> delete -> verify live Hub count
        app.activity.hub.open_tool(ToolId::Tasks, None, &app.cfg.hub);
        app.anim.tool_morph.snap(1.0);
        app.window.set_typing_focus(true);
        let init_tasks = app.activity.hub.tasks_mut().items.len();
        for ch in "Fix IME focus".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        app.handle_key_input(0x0D, false, false, false); // Enter submits task
        app.execute_hub_tool_action(ToolId::Tasks, 7, 0); // cycle due
        let new_id = app.activity.hub.tasks.as_ref().unwrap().items[0].id;
        assert_eq!(app.activity.hub.tasks.as_ref().unwrap().items.len(), init_tasks + 1);
        app.execute_hub_tool_action(ToolId::Tasks, 5, new_id); // Start inline edit
        assert_eq!(app.activity.hub.text_focus, Some(ActiveTextTarget::TaskEdit(new_id)));
        app.handle_key_input(0x41, false, true, false); // Ctrl+A
        for ch in "Edited task".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        app.handle_key_input(0x0D, false, false, false); // Enter commits edit
        assert_eq!(app.activity.hub.tasks.as_ref().unwrap().items[0].title, "Edited task");
        app.execute_hub_tool_action(ToolId::Tasks, 3, new_id); // Complete
        assert!(app.activity.hub.tasks.as_ref().unwrap().items[0].completed);
        app.execute_hub_tool_action(ToolId::Tasks, 4, new_id); // Delete
        assert_eq!(app.activity.hub.tasks.as_ref().unwrap().items.len(), init_tasks);
        app.on_window_msg(WindowMsg::KeyDown(0x1B));

        // 4. Calculator: keyboard input -> close -> reopen -> edit
        app.activity.hub.open_tool(ToolId::Calculator, None, &app.cfg.hub);
        app.anim.tool_morph.snap(1.0);
        for ch in "(12+34)*2".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        app.handle_key_input(0x0D, false, false, false);
        assert_eq!(app.activity.hub.calculator.as_ref().unwrap().result, "92");
        app.on_window_msg(WindowMsg::KeyDown(0x1B));
        app.activity.hub.open_tool(ToolId::Calculator, None, &app.cfg.hub);
        app.handle_key_input(0x41, false, true, false); // Ctrl+A
        app.handle_key_input(0x08, false, false, false); // Backspace clears
        for ch in "5*5".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        app.handle_key_input(0x0D, false, false, false);
        assert_eq!(app.activity.hub.calculator.as_ref().unwrap().result, "25");
        app.on_window_msg(WindowMsg::KeyDown(0x1B));

        // 5. Universal Search: type query -> Enter opens Notes cleanly
        app.activity.hub.open_tool(ToolId::Search, None, &app.cfg.hub);
        for ch in "Notes".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        app.handle_key_input(0x0D, false, false, false);
        assert_eq!(app.activity.hub.active_tool, Some(ToolId::Notes));
        app.on_window_msg(WindowMsg::KeyDown(0x1B));

        // 6. All remaining editable modules: Translator, Launcher, Calendar, WorldClock, ColorPicker HEX & RGB, Clipboard, NotifCenter
        for (tool, cmd, sample, expected_check) in [
            (ToolId::Translator, 99u16, "hello", true),
            (ToolId::Launcher, 99u16, "cmd", true),
            (ToolId::Calendar, 99u16, "Standup", true),
            (ToolId::WorldClock, 99u16, "Tokyo", true),
            (ToolId::Clipboard, 99u16, "http", true),
            (ToolId::NotifCenter, 99u16, "alert", true),
        ] {
            app.activity.hub.open_tool(tool, None, &app.cfg.hub);
            app.execute_hub_tool_action(tool, cmd, 0);
            for ch in sample.chars() {
                app.on_window_msg(WindowMsg::CharInput(ch));
            }
            if expected_check {
                let txt = app.activity.hub.active_text_string(app.activity.hub.text_focus.unwrap());
                assert!(txt.contains(sample), "{tool:?} failed keyboard input");
            }
            app.on_window_msg(WindowMsg::KeyDown(0x1B));
        }

        // ColorPicker HEX and RGB live inputs + IME composition check
        app.activity.hub.open_tool(ToolId::ColorPicker, None, &app.cfg.hub);
        app.execute_hub_tool_action(ToolId::ColorPicker, 98, 0); // ColorHex
        app.handle_key_input(0x41, false, true, false); // Ctrl+A
        for ch in "#FF5500".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        let pc = app.activity.hub.color_picker.as_ref().unwrap().preview_color;
        assert_eq!((pc.r, pc.g, pc.b), (255, 85, 0));
        app.execute_hub_tool_action(ToolId::ColorPicker, 97, 0); // ColorRgb
        app.handle_key_input(0x41, false, true, false);
        for ch in "10, 200, 100".chars() {
            app.on_window_msg(WindowMsg::CharInput(ch));
        }
        let pc2 = app.activity.hub.color_picker.as_ref().unwrap().preview_color;
        assert_eq!((pc2.r, pc2.g, pc2.b), (10, 200, 100));
        app.on_window_msg(WindowMsg::ImeStart);
        assert!(app.window.is_ime_composing());
        app.on_window_msg(WindowMsg::ImeEnd);
        assert!(!app.window.is_ime_composing());

        // WM_KILLFOCUS restores Passive Mode cleanly
        unsafe {
            let _ = SendMessageW(app.window.hwnd, WM_KILLFOCUS, WPARAM(0), LPARAM(0));
        }
        assert!(!app.window.has_keyboard_focus());
        assert_eq!(app.window.interaction_mode(), InteractionMode::Passive);
    }

    #[test]
    fn ai_bridge_end_to_end_named_pipe_mcp_and_ui() {
        use crate::bridge::ipc::NamedPipeServer;
        use crate::bridge::mcp::{McpServer, PipeMcpBackend};
        use crate::bridge::permissions::BridgePermission;
        use crate::bridge::events::BridgeEventHub;
        let _ = BridgeEventHub::default();

        let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
        let Ok(mut app) = App::new(Profiler::new()) else {
            return;
        };

        // Start a real isolated Named Pipe server wired to this App's EventBus
        let pipe_name = format!(r"\\.\pipe\xflot_app_e2e_{}", std::process::id());
        let _pipe = NamedPipeServer::start(pipe_name.clone(), app.bus.clone());
        app.ai_bridge.pipe_active = true;
        std::thread::sleep(std::time::Duration::from_millis(60));

        // Pre-grant permissions for test client "antigravity"
        app.ai_bridge.permissions.grant_workspace_defaults("antigravity");
        app.ai_bridge.permissions.grant_permission("antigravity", BridgePermission::ModifySystemSettings);

        // Run MCP client calls on a background thread while the App UI thread pumps bus events
        let pipe_c = pipe_name.clone();
        let worker = std::thread::spawn(move || {
            let mut mcp = McpServer::new(Some("antigravity".into()));
            let mut backend = PipeMcpBackend { pipe_name: pipe_c };

            let init = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"Google Antigravity","version":"2.0"}}}"#,
                &mut backend,
            ).unwrap();
            assert_eq!(init["result"]["serverInfo"]["name"], "xflot-ai-bridge");

            let tools = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
                &mut backend,
            ).unwrap();
            let tool_list = tools["result"]["tools"].as_array().unwrap();
            assert!(tool_list.len() >= 55, "expected rich MCP tool catalog, got {}", tool_list.len());

            // 1. Register agent & request approval
            let reg = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"agents.register","arguments":{"session_id":"ag-e2e","agent_name":"Antigravity","project_name":"xflot","current_task":"Refactor bridge","current_stage":"Coding"}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(reg["result"]["isError"], true, "{:?}", reg);

            let appr = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"agents.update_activity","arguments":{"session_id":"ag-e2e","status":"waiting_for_approval","approval_request":{"request_id":"req-1","title":"Deploy Build","detail":"Confirm release binary check"}}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(appr["result"]["isError"], true, "{:?}", appr);

            // 2. Create note, task, custom widget, routine, notification, appearance update
            let n = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"notes.create","arguments":{"title":"Agent Plan","content":"- Wire pipe\n- Verify MCP","tags":["bridge"],"folder":"Work"}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(n["result"]["isError"], true, "{:?}", n);

            let t = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"tasks.create","arguments":{"title":"Run E2E suite","priority":"high","project":"AI Bridge","subtasks":["pipe","mcp"]}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(t["result"]["isError"], true, "{:?}", t);

            let w = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"widgets.create","arguments":{"id":"e2e-card","title":"CI Status","placement":"agents_tab","state":{"armed":"false"},"root":{"kind":"container","direction":"column","children":[{"kind":"text","text":"All pipelines green"},{"kind":"toggle","label":"Auto Watch","state_key":"armed","action":{"type":"emit_bridge_event","action_id":"watch_toggled"}}]}}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(w["result"]["isError"], true, "{:?}", w);

            let notif = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"notifications.send","arguments":{"title":"AI Ready","subtitle":"Connected over named pipe","priority":"normal"}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(notif["result"]["isError"], true, "{:?}", notif);

            let app_upd = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"appearance.update","arguments":{"expanded_width":520.0,"tint_color":[70,130,220]}}}"#,
                &mut backend,
            ).unwrap();
            assert_ne!(app_upd["result"]["isError"], true, "{:?}", app_upd);

            let note_id = n["result"]["structuredContent"]["note"]["id"].as_u64().unwrap();
            let task_id = t["result"]["structuredContent"]["task"]["id"].as_u64().unwrap();

            let res = mcp.handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":10,"method":"resources/read","params":{"uri":"xflot://state"}}"#,
                &mut backend,
            ).unwrap();
            let text = res["result"]["contents"][0]["text"].as_str().unwrap();
            let v: serde_json::Value = serde_json::from_str(text).unwrap();
            assert!(v["counters"]["notes"].as_u64().unwrap() >= 1);
            assert!(v["counters"]["tasks_total"].as_u64().unwrap() >= 1);
            assert!(v["counters"]["custom_widgets"].as_u64().unwrap() >= 1);
            (note_id, task_id)
        });

        let start = std::time::Instant::now();
        while !worker.is_finished() && start.elapsed() < std::time::Duration::from_secs(10) {
            app.process_bus_events();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.process_bus_events();
        let (note_id, task_id) = worker.join().unwrap();

        // Verify live UI state & clickable approval + widget toggle
        assert!((app.cfg.expanded_width - 520.0).abs() < 0.5);
        assert_eq!(app.cfg.island_glass.tint_color, [70, 130, 220]);
        assert!(app.activity.bridge_view.sessions.iter().any(|s| s.session_id == "ag-e2e"));
        assert!(app.activity.bridge_view.widgets.iter().any(|w| w.id == "e2e-card"));

        // Open expanded Agents tab -> click Approve button
        app.activity.expanded = true;
        app.activity.active_tab = ActivityKind::Agents;
        app.ai_bridge.sessions.subview_widgets = false;
        app.sync_bridge_ui_view();
        app.anim.expand_t.snap(1.0);
        app.sync_layout_targets();
        for _ in 0..40 {
            app.anim.step(1.0 / 60.0, &app.cfg);
        }
        app.render_once();
        let approve_reg = app
            .hit_regions
            .iter()
            .find(|r| matches!(r.action, HitAction::AgentApprove(_)))
            .cloned()
            .expect("missing AgentApprove hit region");
        app.handle_left_down(approve_reg.x + approve_reg.w * 0.5, approve_reg.y + approve_reg.h * 0.5);
        app.handle_left_click(approve_reg.x + approve_reg.w * 0.5, approve_reg.y + approve_reg.h * 0.5);
        let sess = app.ai_bridge.sessions.sessions.iter().find(|s| s.session_id == "ag-e2e").unwrap();
        assert_eq!(
            sess.approval_request.as_ref().unwrap().decision.as_deref(),
            Some("approved")
        );

        // Switch to Custom Widgets subview -> click declarative toggle widget button
        app.ai_bridge.sessions.subview_widgets = true;
        app.sync_bridge_ui_view();
        app.render_once();
        let target_ui_id = app.ai_bridge.widgets.widgets.iter().find(|w| w.id == "e2e-card").unwrap().ui_id;
        let w_reg = app
            .hit_regions
            .iter()
            .find(|r| matches!(r.action, HitAction::WidgetAction(uid, 0) if uid == target_ui_id))
            .cloned()
            .expect("missing WidgetAction hit region");
        app.handle_left_down(w_reg.x + w_reg.w * 0.5, w_reg.y + w_reg.h * 0.5);
        app.handle_left_click(w_reg.x + w_reg.w * 0.5, w_reg.y + w_reg.h * 0.5);
        let widget = app.ai_bridge.widgets.widgets.iter().find(|w| w.id == "e2e-card").unwrap();
        assert_eq!(widget.state.get("armed").map(|s| s.as_str()), Some("true"));

        // Clean up synthetic test artifacts so real user stores remain spotless
        let _ = app.activity.hub.notes_mut().delete_note_by_id(note_id);
        let _ = app.activity.hub.tasks_mut().delete_task_checked(task_id);
        let _ = app.ai_bridge.widgets.delete_widget("e2e-card");
    }
}
