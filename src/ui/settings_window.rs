use crate::animation::portal::{draw_portal_glass_indicator, IndicatorRect, PortalIndicator};
use crate::bridge::permissions::BridgePermission;
use crate::bridge::AiBridgeUiSnapshot;
use crate::core::config::{
    BackgroundStyle, ClickBehavior, CompactSysMetric, Config, HoverBehavior, Preset, SysCardKind,
    SysMonPerfMode,
};
use crate::core::events::{AppEvent, EventBus, NotificationAccessState};
use crate::core::profiler::PerfSnapshot;
use crate::integration::startup::set_launch_at_startup;
use crate::render::device::RenderDevice;
use crate::render::geometry::CapsuleRect;
use crate::render::liquid_glass::{
    BackdropTestPattern, GlassDiagnostics, GlassDrawRequest, GlassEdgeMode, LiquidGlassEngine,
    ResolvedQualityTier,
};
use crate::render::theme::{rgba, ThemeTokens};
use crate::window::monitor::enumerate_monitors;
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, KillTimer,
    LoadCursorW, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWLP_USERDATA, HWND_TOP, IDC_ARROW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    SW_HIDE, SW_SHOWNORMAL, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_LBUTTONUP, WM_PAINT, WM_SIZE,
    WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const WND_W: f32 = 736.0;
const WND_H: f32 = 584.0;
const TIMER_PORTAL_ID: usize = 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsCategory {
    Appearance = 0,
    GlassStudio = 1,
    Taskbar = 2,
    Behavior = 3,
    AutoHide = 4,
    ModulesPerf = 5,
    SystemMon = 6,
    SmartActivities = 7,
    ScreenshotCompat = 8,
    Diagnostics = 9,
    AiBridge = 10,
    Installation = 11,
}

#[derive(Clone)]
enum SettingAction {
    Category(SettingsCategory),
    Preset(Preset),
    BgStyle(BackgroundStyle),
    HoverBeh(HoverBehavior),
    ClickBeh(ClickBehavior),
    HoverReveal(crate::core::config::HoverRevealTarget),
    SetHubToolPersistence(crate::core::config::ProductivityToolPersistence),
    SetScreenshotVisibility(crate::core::config::ScreenshotVisibilityMode),
    ToggleScreenshotLiveToast,
    ToggleReducedMotion,
    ToggleUltraLow,
    ToggleAutoHide,
    ToggleAutoCollapse,
    ToggleStartup,
    ToggleAutoHideApp,
    ToggleAlwaysOnTop,
    TogglePeekVisible,
    ToggleGamingMode,
    StepPeekWidth(f32),
    StepPeekHeight(f32),
    StepHoverDelayMs(i64),
    StepHideDelayMs(i64),
    ToggleModMedia,
    ToggleModSysMon,
    ToggleModSysEvents,
    ToggleModProductivity,
    ToggleModFileTray,
    SetSysMonPerfMode(SysMonPerfMode),
    ToggleSysMonCompact,
    ToggleSysMonOverride,
    ToggleSysMonCompactMetric(CompactSysMetric),
    StepWarnTemp(f32),
    StepCritTemp(f32),
    ToggleThermalAlerts,
    ToggleSysCard(SysCardKind),
    MoveSysCard(SysCardKind, i32),
    RestoreSysCards,
    StepFocusMins(i32),
    StepShortBreakMins(i32),
    StepLongBreakMins(i32),
    ToggleFocusAutoBreak,
    ToggleFocusDnd,
    ToggleFocusSleepPolicy,
    StepMediaExpiry(i32),
    ToggleExcludeActiveMedia,
    RemoveMediaExclude(usize),
    ClearMediaExcludes,
    RequestNotifAccess,
    ToggleNotifEnabled,
    CycleNotifPrivacy,
    ToggleNotifGrouping,
    ToggleNotifDnd,
    ToggleNotifFocusSuppress,
    ToggleNotifHistory,
    ToggleNotifSound,
    CycleFullscreenPolicy,
    CyclePriorityPreset,
    ToggleRestorePeek,
    ToggleSmartKind(&'static str),
    StepSmartDur(usize, i64),
    StepOpacity(f32),
    StepOffsetY(f32),
    StepSpeed(f32),
    CycleMonitor,
    ToggleNavLabels,
    ToggleHubHotkey,
    ResetHubTools,
    StudioSelectTarget(bool),
    StudioSyncBoth,
    StudioSetPattern(BackdropTestPattern),
    ToggleDebugRawBackdrop,
    SetGlassQuality(crate::core::config::GlassQualityMode),
    ApplyGlassPreset(crate::core::config::GlassMaterialPreset),
    SetGlassGeometry(crate::core::config::GeometryStyle),
    ToggleGlassAdaptiveContrast,
    StepGlassProp(u8, f32),
    SetGlassTint([u8; 3]),
    SetTaskbarMode(crate::core::config::TaskbarOperatingMode),
    RestoreOriginalTaskbar,
    SetTaskbarVisibility(crate::core::config::TaskbarVisibilityMode),
    SetTaskbarAlign(crate::core::config::TaskbarAlignment),
    StepTaskbarMetric(u8, f32),
    ToggleTaskbarOpt(u8),
    ToggleTaskbarWidget(u8),
    BridgeToggleEnabled,
    BridgeToggleHttp,
    BridgeCopyClientConfig(&'static str),
    BridgeSelectClient(usize),
    BridgeGrantWorkspace(String),
    BridgeTogglePerm(String, BridgePermission),
    BridgeRevokeClient(String),
    BridgeDisconnectSession(u64),
    BridgeToggleWidget(String),
    BridgeDeleteWidget(String),
    BridgeResetPerms,
    BridgeClearAudit,
    InstSelectScope(crate::installer::manifest::InstallScope),
    InstToggleLaunchAfter,
    InstToggleDesktopShortcut,
    InstInstallOrUpdate,
    InstRepair,
    InstUninstall,
    InstCheckUpdates,
    InstRemoteDownloadOrInstall,
    InstRemoteCancel,
    InstSkipRemoteVersion,
    InstToggleReleaseNotes,
    InstToggleUpdateChannel,
    InstCycleUpdateFreq,
    InstToggleAutoCheck,
    InstToggleAutoDownload,
    InstToggleAutoInstall,
    InstToggleNotifyAvailable,
    InstInstallLocalBuild,
    InstRollback,
    InstAddPath,
    InstRemovePath,
    InstOpenDir,
    InstCopyPath,
    InstRunDoctor,
    InstToggleStartup,
    InstSelectAiClient(usize),
    InstToggleAuthorizeConfigEdit,
    InstConfigureAiClient,
    InstCopyMcpConfig,
    InstTestAiClient,
    InstDisconnectAiClient,
    InstRepairAiClient,
    InstOpenAiConfigFile,
    ResetDefaults,
    Close,
}

struct SettingBtn {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: SettingAction,
}

struct SettingsState {
    hwnd: HWND,
    dev: RenderDevice,
    brush: ID2D1SolidColorBrush,
    fmt_h1: IDWriteTextFormat,
    fmt_label: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    cfg: Config,
    perf: PerfSnapshot,
    active_media: Option<(String, String)>,
    notif_access: NotificationAccessState,
    notif_history_len: usize,
    bus: EventBus,
    category: SettingsCategory,
    cat_portal: PortalIndicator,
    preset_portal: PortalIndicator,
    bg_portal: PortalIndicator,
    hover_portal: PortalIndicator,
    click_portal: PortalIndicator,
    reveal_portal: PortalIndicator,
    sysmon_perf_portal: PortalIndicator,
    anim_timer_on: bool,
    btns: Vec<SettingBtn>,
    studio_target_taskbar: bool,
    studio_glass: Option<LiquidGlassEngine>,
    studio_pattern: BackdropTestPattern,
    diag: GlassDiagnostics,
    bridge_snap: AiBridgeUiSnapshot,
    selected_bridge_client_idx: usize,
    bridge_status_banner: Option<String>,
    install_state: crate::installer::ops::DetectedInstallState,
    install_scope: crate::installer::manifest::InstallScope,
    install_launch_after: bool,
    install_desktop_shortcut: bool,
    install_status_banner: Option<String>,
    selected_ai_client_idx: usize,
    ai_config_authorized: bool,
    remote_update: crate::installer::updater::RemoteUpdateUiSnapshot,
    show_release_notes: bool,
    last_edit_at: Option<std::time::Instant>,
    closed: bool,
}

pub struct SettingsWindow {
    state: std::mem::ManuallyDrop<Rc<RefCell<SettingsState>>>,
    hwnd: HWND,
}

impl SettingsWindow {
    pub fn open(
        cfg: Config,
        perf: PerfSnapshot,
        bus: EventBus,
        active_media: Option<(String, String)>,
        notif_access: NotificationAccessState,
        notif_history_len: usize,
        diag: GlassDiagnostics,
    ) -> Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let class_name = w!("xflot_settings_wnd");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let ex_style = WS_EX_APPWINDOW;
            let sys_dpi = GetDpiForSystem().max(96);
            let sys_scale = sys_dpi as f32 / 96.0;
            let mut wr = RECT {
                left: 0,
                top: 0,
                right: (WND_W * sys_scale).round() as i32,
                bottom: (WND_H * sys_scale).round() as i32,
            };
            let _ = AdjustWindowRectExForDpi(&mut wr, style, false, ex_style, sys_dpi);

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                w!("xflot Settings"),
                style,
                140,
                100,
                wr.right - wr.left,
                wr.bottom - wr.top,
                None,
                None,
                hinst,
                None,
            )?;

            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );

            let dpi = GetDpiForWindow(hwnd).max(96);
            let scale = dpi as f32 / 96.0;
            let mut exact_rc = RECT {
                left: 0,
                top: 0,
                right: (WND_W * scale).round() as i32,
                bottom: (WND_H * scale).round() as i32,
            };
            let _ = AdjustWindowRectExForDpi(&mut exact_rc, style, false, ex_style, dpi);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                exact_rc.right - exact_rc.left,
                exact_rc.bottom - exact_rc.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );

            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let cw = (client.right - client.left).max(1) as u32;
            let ch = (client.bottom - client.top).max(1) as u32;

            let dev = RenderDevice::new_for_hwnd(hwnd, cw, ch, dpi as f32)?;
            let rt: ID2D1RenderTarget = dev.d2d_context.cast()?;
            let brush = rt.CreateSolidColorBrush(&rgba(255, 255, 255, 1.0), None)?;

            let fmt_h1 = make_fmt(&dev, DWRITE_FONT_WEIGHT_BOLD, 18.0, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_label = make_fmt(&dev, DWRITE_FONT_WEIGHT_MEDIUM, 13.0, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_btn = make_fmt(&dev, DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0, DWRITE_TEXT_ALIGNMENT_CENTER)?;

            let preset_idx = Preset::all().iter().position(|p| *p == cfg.preset).unwrap_or(1);
            let bg_idx = bg_index(cfg.background_style);
            let hover_idx = hover_index(cfg.hover_behavior);
            let click_idx = click_index(cfg.click_behavior);

            let studio_glass = LiquidGlassEngine::new(&dev.d3d_device, cfg.monitor_index.unwrap_or(0)).ok();

            let state = Rc::new(RefCell::new(SettingsState {
                hwnd,
                dev,
                brush,
                fmt_h1,
                fmt_label,
                fmt_btn,
                perf,
                active_media,
                notif_access,
                notif_history_len,
                bus,
                category: SettingsCategory::Appearance,
                cat_portal: PortalIndicator::new(0),
                preset_portal: PortalIndicator::new(preset_idx),
                bg_portal: PortalIndicator::new(bg_idx),
                hover_portal: PortalIndicator::new(hover_idx),
                click_portal: PortalIndicator::new(click_idx),
                reveal_portal: PortalIndicator::new(reveal_index(cfg.auto_hide.hover_target)),
                sysmon_perf_portal: PortalIndicator::new(cfg.sysmon.perf_mode.index()),
                cfg,
                anim_timer_on: false,
                btns: Vec::new(),
                studio_target_taskbar: false,
                studio_glass,
                studio_pattern: BackdropTestPattern::StudioCalibration,
                diag,
                bridge_snap: AiBridgeUiSnapshot::default(),
                selected_bridge_client_idx: 0,
                bridge_status_banner: None,
                install_state: {
                    let st = crate::installer::detect_installation_state(None, None);
                    st
                },
                install_scope: crate::installer::manifest::InstallScope::CurrentUser,
                install_launch_after: false,
                install_desktop_shortcut: false,
                install_status_banner: None,
                selected_ai_client_idx: 0,
                ai_config_authorized: false,
                remote_update: crate::installer::updater::RemoteUpdateUiSnapshot {
                    last_check: crate::installer::updater::load_update_state().last_check,
                    downloaded: crate::installer::updater::load_update_state().downloaded,
                    ..Default::default()
                },
                show_release_notes: false,
                last_edit_at: None,
                closed: false,
            }));
            if let Ok(mut s) = state.try_borrow_mut() {
                s.install_scope = s.install_state.scope;
            }

            let raw_rc = Rc::into_raw(state.clone());
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_rc as isize);

            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
            if let Ok(mut s) = state.try_borrow_mut() {
                s.render();
            }

            Ok(Self {
                state: std::mem::ManuallyDrop::new(state),
                hwnd,
            })
        }
    }

    pub fn update_perf(
        &mut self,
        perf: PerfSnapshot,
        cfg: &Config,
        active_media: Option<(String, String)>,
        notif_access: NotificationAccessState,
        notif_history_len: usize,
        diag: GlassDiagnostics,
    ) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            if s.closed {
                return;
            }
            s.perf = perf;
            let recent_edit = s
                .last_edit_at
                .map(|t| t.elapsed().as_millis() < 650)
                .unwrap_or(false);
            if !recent_edit {
                s.cfg = cfg.clone();
            }
            s.active_media = active_media;
            s.notif_access = notif_access;
            s.notif_history_len = notif_history_len;
            s.diag = diag;
            if !s.any_portal_active() {
                s.render();
            }
        }
    }

    pub fn update_bridge(&mut self, bridge: AiBridgeUiSnapshot) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            if s.closed {
                return;
            }
            s.bridge_snap = bridge;
            if !s.any_portal_active() && s.category == SettingsCategory::AiBridge {
                s.render();
            }
        }
    }

    pub fn update_remote_status(&mut self, remote: crate::installer::updater::RemoteUpdateUiSnapshot) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            if s.closed {
                return;
            }
            s.remote_update = remote;
            if !s.any_portal_active() && s.category == SettingsCategory::Installation {
                s.render();
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.state.try_borrow().map(|s| s.closed).unwrap_or(false)
    }

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn select_category_by_name(&mut self, name: &str) {
        let cat = match name.trim().to_ascii_lowercase().as_str() {
            "installation" | "install" => SettingsCategory::Installation,
            "ai_bridge" | "bridge" | "ai" => SettingsCategory::AiBridge,
            "studio" | "glass" => SettingsCategory::GlassStudio,
            "taskbar" => SettingsCategory::Taskbar,
            "behavior" => SettingsCategory::Behavior,
            "auto_hide" | "autohide" => SettingsCategory::AutoHide,
            "modules" => SettingsCategory::ModulesPerf,
            "system" => SettingsCategory::SystemMon,
            "activity" => SettingsCategory::SmartActivities,
            "capture" => SettingsCategory::ScreenshotCompat,
            "diag" | "diagnostics" => SettingsCategory::Diagnostics,
            _ => SettingsCategory::Appearance,
        };
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.category = cat;
            if cat == SettingsCategory::Installation {
                s.install_state = crate::installer::detect_installation_state(None, None);
            }
            let bx = 18.0 + (cat as usize) as f32 * (55.0 + 3.0);
            s.cat_portal.select(
                cat as usize,
                IndicatorRect { x: bx, y: 54.0, w: 55.0, h: 30.0, radius: 15.0 },
                true,
                1.0,
            );
            s.render();
        }
        self.focus();
    }

    pub fn select_studio_and_export(&self, path: &str) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.category = SettingsCategory::GlassStudio;
            s.cat_portal.select(
                1,
                IndicatorRect { x: 95.0, y: 54.0, w: 73.0, h: 30.0, radius: 15.0 },
                true,
                1.0,
            );
            s.render();
            s.render();
            let _ = s.dev.export_png(path);
        }
    }

    pub fn select_taskbar_and_export(&self, path: &str) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.category = SettingsCategory::Taskbar;
            s.cat_portal.select(
                2,
                IndicatorRect { x: 172.0, y: 54.0, w: 73.0, h: 30.0, radius: 15.0 },
                true,
                1.0,
            );
            s.render();
            s.render();
            let _ = s.dev.export_png(path);
        }
    }

    pub fn select_capture_and_export(&self, path: &str) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.category = SettingsCategory::ScreenshotCompat;
            s.cat_portal.select(
                8,
                IndicatorRect { x: 569.0, y: 54.0, w: 66.0, h: 30.0, radius: 15.0 },
                true,
                1.0,
            );
            s.render();
            s.render();
            let _ = s.dev.export_png(path);
        }
    }

    pub fn select_diagnostics_and_export(&self, path: &str) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.category = SettingsCategory::Diagnostics;
            s.cat_portal.select(
                9,
                IndicatorRect { x: 639.0, y: 54.0, w: 66.0, h: 30.0, radius: 15.0 },
                true,
                1.0,
            );
            s.render();
            s.render();
            let _ = s.dev.export_png(path);
        }
    }

    pub fn export_optical_acceptance_variant(
        &self,
        preset: crate::core::config::GlassMaterialPreset,
        pattern: BackdropTestPattern,
        opacity: f32,
        path: &str,
    ) {
        if let Ok(mut s) = self.state.try_borrow_mut() {
            let old_op = s.cfg.opacity;
            let old_prof = s.cfg.island_glass.clone();
            let old_bg = s.cfg.background_style;
            s.category = SettingsCategory::GlassStudio;
            s.studio_target_taskbar = false;
            s.studio_pattern = pattern;
            s.cfg.opacity = opacity.clamp(0.15, 1.0);
            s.cfg.background_style = if preset == crate::core::config::GlassMaterialPreset::PureBlack {
                BackgroundStyle::PureBlack
            } else {
                BackgroundStyle::LiquidGlass
            };
            s.cfg.island_glass.apply_preset(preset);
            s.render();
            s.render();
            let _ = s.dev.export_png(path);
            s.cfg.opacity = old_op;
            s.cfg.island_glass = old_prof;
            s.cfg.background_style = old_bg;
        }
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_PORTAL_ID);
            let raw = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if !raw.is_null() {
                drop(Rc::from_raw(raw));
            }
            // Release RenderDevice / SwapChain BEFORE DestroyWindow destroys the HWND
            std::mem::ManuallyDrop::drop(&mut self.state);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl SettingsState {
    fn any_portal_active(&self) -> bool {
        self.cat_portal.is_active()
            || self.preset_portal.is_active()
            || self.bg_portal.is_active()
            || self.hover_portal.is_active()
            || self.click_portal.is_active()
            || self.reveal_portal.is_active()
            || self.sysmon_perf_portal.is_active()
    }

    fn sync_anim_timer(&mut self) {
        let active = self.any_portal_active();
        unsafe {
            if active && !self.anim_timer_on {
                let _ = SetTimer(self.hwnd, TIMER_PORTAL_ID, 8, None);
                self.anim_timer_on = true;
            } else if !active && self.anim_timer_on {
                let _ = KillTimer(self.hwnd, TIMER_PORTAL_ID);
                self.anim_timer_on = false;
            }
        }
    }

    fn render(&mut self) {
        self.btns.clear();
        let tokens = ThemeTokens::from_config(&self.cfg, None);
        let ctx = self.dev.d2d_context.clone();

        // Render live optical HLSL glass shader preview onto offscreen GPU surface before BeginDraw
        let studio_preview_bmp = if self.category == SettingsCategory::GlassStudio {
            let prof = if self.studio_target_taskbar {
                self.cfg.taskbar_glass.clone()
            } else {
                self.cfg.island_glass.clone()
            };
            let is_pure_black = prof.preset == crate::core::config::GlassMaterialPreset::PureBlack
                || self.cfg.background_style == BackgroundStyle::PureBlack;
            if !is_pure_black {
                if let Some(ref mut sg) = self.studio_glass {
                    sg.sampler.synthetic_fallback = true;
                    sg.sampler.split_center_u = 146.0 / WND_W;
                    let scale = (self.dev.dpi / 96.0).max(1.0);
                    let w_px = (244.0 * scale).round().max(64.0) as u32;
                    let h_px = (164.0 * scale).round().max(64.0) as u32;
                    let _ = sg.sampler.ensure_pattern_backdrop(
                        &self.dev.d3d_device,
                        self.studio_pattern,
                        self.dev.width_px.max(w_px),
                        self.dev.height_px.max(h_px),
                    );
                    let preview_rect = CapsuleRect {
                        x: 40.0,
                        y: 318.0,
                        w: 212.0,
                        h: 92.0,
                        radius: prof.corner_curvature.clamp(8.0, 38.0),
                    };
                    let amb = if matches!(
                        prof.preset,
                        crate::core::config::GlassMaterialPreset::ClearLiquidGlass
                            | crate::core::config::GlassMaterialPreset::CrystalGlass
                    ) {
                        0.03
                    } else {
                        0.08
                    };
                    let req = GlassDrawRequest {
                        main_rect: preview_rect,
                        drop_rect: None,
                        edge_mode: GlassEdgeMode::Floating,
                        meniscus: 0.0,
                        alpha_mul: self.cfg.opacity.clamp(0.15, 1.0),
                        accent_rgb: self.cfg.accent_color,
                        hover_sheen_x: 0.5,
                        screen_origin_px: (0, 0),
                        canvas_px: (self.dev.width_px, self.dev.height_px),
                        scale,
                        profile: prof,
                        tier: ResolvedQualityTier::Ultra,
                        ambient_tint_alpha: amb,
                        self_occlude: false,
                        debug_raw_backdrop: self.cfg.debug_show_raw_backdrop,
                    };
                    sg.render_to_d2d_bitmap(&self.dev, 0, &req).ok()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        unsafe {
            ctx.BeginDraw();
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.055,
                g: 0.060,
                b: 0.075,
                a: 1.0,
            }));

            // Header
            self.draw_txt(&self.fmt_h1, "xflot — Dynamic Island & Liquid Glass Studio", 24.0, 14.0, 490.0, 44.0, tokens.text_primary);
            self.draw_btn("Reset Defaults", 514.0, 16.0, 114.0, 28.0, false, &tokens, SettingAction::ResetDefaults);
            self.draw_btn("Done", 636.0, 16.0, 72.0, 28.0, true, &tokens, SettingAction::Close);

            // Category Selector Bar with Portal Transformation (12 tabs)
            let cats = [
                (SettingsCategory::Appearance, "Island"),
                (SettingsCategory::GlassStudio, "Studio"),
                (SettingsCategory::Taskbar, "Taskbar"),
                (SettingsCategory::Behavior, "Behavior"),
                (SettingsCategory::AutoHide, "Auto-Hide"),
                (SettingsCategory::ModulesPerf, "Modules"),
                (SettingsCategory::SystemMon, "System"),
                (SettingsCategory::SmartActivities, "Activity"),
                (SettingsCategory::ScreenshotCompat, "Capture"),
                (SettingsCategory::Diagnostics, "Diag"),
                (SettingsCategory::AiBridge, "AI Bridge"),
                (SettingsCategory::Installation, "Install"),
            ];
            let cat_track_x = 18.0;
            let cat_track_y = 54.0;
            let cat_w = 55.0;
            let cat_h = 30.0;
            let cat_gap = 3.0;
            self.draw_recessed_track(cat_track_x - 3.0, cat_track_y - 3.0, 698.0, cat_h + 6.0, 18.0);
            for (i, (c, _)) in cats.iter().enumerate() {
                let bx = cat_track_x + i as f32 * (cat_w + cat_gap);
                let rect = IndicatorRect {
                    x: bx,
                    y: cat_track_y,
                    w: cat_w,
                    h: cat_h,
                    radius: 15.0,
                };
                if self.category == *c {
                    self.cat_portal.sync_rect(i, rect);
                }
                self.btns.push(SettingBtn {
                    x: bx,
                    y: cat_track_y,
                    w: cat_w,
                    h: cat_h,
                    action: SettingAction::Category(*c),
                });
            }
            if let Some(frame) = self.cat_portal.evaluate() {
                draw_portal_glass_indicator(&ctx, &self.brush, &frame, &tokens, 1.0);
            }
            for (i, (c, label)) in cats.iter().enumerate() {
                let bx = cat_track_x + i as f32 * (cat_w + cat_gap);
                self.draw_txt(
                    &self.fmt_btn,
                    label,
                    bx + 2.0,
                    cat_track_y,
                    bx + cat_w - 2.0,
                    cat_track_y + cat_h,
                    if self.category == *c { tokens.text_primary } else { tokens.text_secondary },
                );
            }

            // Category Body
            match self.category {
                SettingsCategory::Appearance => self.render_appearance(&ctx, &tokens),
                SettingsCategory::GlassStudio => self.render_glass_studio(&ctx, studio_preview_bmp.as_ref(), &tokens),
                SettingsCategory::Taskbar => self.render_taskbar(&tokens),
                SettingsCategory::Behavior => self.render_behavior(&ctx, &tokens),
                SettingsCategory::AutoHide => self.render_auto_hide(&ctx, &tokens),
                SettingsCategory::ModulesPerf => self.render_modules_perf(&ctx, &tokens),
                SettingsCategory::SystemMon => self.render_system_mon(&ctx, &tokens),
                SettingsCategory::SmartActivities => self.render_smart_activities(&tokens),
                SettingsCategory::ScreenshotCompat => self.render_screenshot_compat(&ctx, &tokens),
                SettingsCategory::Diagnostics => self.render_diagnostics(&ctx, &tokens),
                SettingsCategory::AiBridge => self.render_ai_bridge(&tokens),
                SettingsCategory::Installation => self.render_installation(&tokens),
            }

            // Persistent Footer Telemetry Bar
            self.brush.SetColor(&rgba(255, 255, 255, 0.04));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 24.0,
                        top: 492.0,
                        right: 708.0,
                        bottom: 556.0,
                    },
                    radiusX: 12.0,
                    radiusY: 12.0,
                },
                &self.brush,
            );
            let line1 = format!(
                "Working Set: {:.2} MB   |   CPU: {:.2}%   |   Startup: {:.1} ms   |   Avg Frame: {:.2} ms",
                self.perf.working_set_mb, self.perf.cpu_pct, self.perf.startup_ms, self.perf.avg_frame_ms
            );
            let line2 = format!(
                "Frames: {}   |   Idle Skips (0% GPU): {}   |   Drops: {}   |   Quality: {}",
                self.perf.frames_rendered, self.perf.idle_skips, self.perf.frame_drops, self.cfg.glass_quality.label()
            );
            self.draw_txt(&self.fmt_label, &line1, 38.0, 500.0, 696.0, 524.0, tokens.text_primary);
            self.draw_txt(&self.fmt_label, &line2, 38.0, 524.0, 696.0, 548.0, tokens.text_secondary);

            let _ = ctx.EndDraw(None, None);
        }
        let _ = self.dev.present(true);
        self.sync_anim_timer();
    }

    unsafe fn render_appearance(&mut self, ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, tokens: &ThemeTokens) {
        self.draw_txt(&self.fmt_label, "Visual Presets", 24.0, 102.0, 220.0, 122.0, tokens.text_secondary);
        self.draw_recessed_track(21.0, 126.0, 638.0, 36.0, 18.0);
        let bw = 100.0;
        let gap = 6.0;
        for (i, p) in Preset::all().iter().enumerate() {
            let px = 24.0 + i as f32 * (bw + gap);
            let rect = IndicatorRect {
                x: px,
                y: 130.0,
                w: bw,
                h: 28.0,
                radius: 14.0,
            };
            if self.cfg.preset == *p {
                self.preset_portal.sync_rect(i, rect);
            }
            self.btns.push(SettingBtn {
                x: px,
                y: 130.0,
                w: bw,
                h: 28.0,
                action: SettingAction::Preset(*p),
            });
        }
        if let Some(frame) = self.preset_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, 1.0);
        }
        for (i, p) in Preset::all().iter().enumerate() {
            let px = 24.0 + i as f32 * (bw + gap);
            self.draw_txt(
                &self.fmt_btn,
                p.label(),
                px + 4.0,
                130.0,
                px + bw - 4.0,
                158.0,
                if self.cfg.preset == *p { tokens.text_primary } else { tokens.text_secondary },
            );
        }

        // Background Glass Material Segmented Control
        self.draw_txt(&self.fmt_label, "Surface Material", 24.0, 180.0, 220.0, 200.0, tokens.text_secondary);
        let bgs = [
            (BackgroundStyle::PureBlack, "Pure Black"),
            (BackgroundStyle::LiquidGlass, "Liquid Glass"),
            (BackgroundStyle::SpatialGlass, "Spatial Glass"),
        ];
        self.draw_recessed_track(21.0, 204.0, 638.0, 36.0, 18.0);
        let sw = 206.0;
        for (i, (bg, _)) in bgs.iter().enumerate() {
            let sx = 24.0 + i as f32 * (sw + 7.0);
            let rect = IndicatorRect {
                x: sx,
                y: 208.0,
                w: sw,
                h: 28.0,
                radius: 14.0,
            };
            if self.cfg.background_style == *bg {
                self.bg_portal.sync_rect(i, rect);
            }
            self.btns.push(SettingBtn {
                x: sx,
                y: 208.0,
                w: sw,
                h: 28.0,
                action: SettingAction::BgStyle(*bg),
            });
        }
        if let Some(frame) = self.bg_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, 1.0);
        }
        for (i, (bg, lbl)) in bgs.iter().enumerate() {
            let sx = 24.0 + i as f32 * (sw + 7.0);
            self.draw_txt(
                &self.fmt_btn,
                lbl,
                sx + 4.0,
                208.0,
                sx + sw - 4.0,
                236.0,
                if self.cfg.background_style == *bg { tokens.text_primary } else { tokens.text_secondary },
            );
        }

        // Geometry & Fine Tuning
        self.draw_txt(&self.fmt_label, "Geometry & Placement", 24.0, 260.0, 260.0, 280.0, tokens.text_secondary);
        let op_lbl = format!("Shell Opacity: {:.0}%", self.cfg.opacity * 100.0);
        self.draw_txt(&self.fmt_label, &op_lbl, 24.0, 292.0, 145.0, 318.0, tokens.text_primary);
        self.draw_btn("-", 148.0, 292.0, 32.0, 26.0, false, tokens, SettingAction::StepOpacity(-0.05));
        self.draw_btn("+", 184.0, 292.0, 32.0, 26.0, false, tokens, SettingAction::StepOpacity(0.05));

        let off_lbl = format!("Top Offset: {:.0}px", self.cfg.offset_y);
        self.draw_txt(&self.fmt_label, &off_lbl, 248.0, 292.0, 382.0, 318.0, tokens.text_primary);
        self.draw_btn("-", 386.0, 292.0, 32.0, 26.0, false, tokens, SettingAction::StepOffsetY(-2.0));
        self.draw_btn("+", 422.0, 292.0, 32.0, 26.0, false, tokens, SettingAction::StepOffsetY(2.0));

        let spd_lbl = format!("Speed: {:.2}x", self.cfg.animation_speed);
        self.draw_txt(&self.fmt_label, &spd_lbl, 24.0, 336.0, 145.0, 362.0, tokens.text_primary);
        self.draw_btn("-", 148.0, 336.0, 32.0, 26.0, false, tokens, SettingAction::StepSpeed(-0.1));
        self.draw_btn("+", 184.0, 336.0, 32.0, 26.0, false, tokens, SettingAction::StepSpeed(0.1));

        let mon_lbl = match self.cfg.monitor_index {
            Some(i) => format!("Display: Monitor #{}", i + 1),
            None => "Display: Primary".to_string(),
        };
        self.draw_btn(&mon_lbl, 248.0, 336.0, 206.0, 28.0, false, tokens, SettingAction::CycleMonitor);
    }

    unsafe fn render_behavior(&mut self, ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, tokens: &ThemeTokens) {
        // Hover Behavior Segmented Control
        self.draw_txt(&self.fmt_label, "Hover Behavior", 24.0, 102.0, 220.0, 122.0, tokens.text_secondary);
        let hovers = [
            (HoverBehavior::SubtleLift, "Subtle Lift"),
            (HoverBehavior::ExpandPreview, "Expand Peek"),
            (HoverBehavior::None, "Off"),
        ];
        self.draw_recessed_track(21.0, 126.0, 638.0, 36.0, 18.0);
        let sw = 206.0;
        for (i, (hb, _)) in hovers.iter().enumerate() {
            let hx = 24.0 + i as f32 * (sw + 7.0);
            let rect = IndicatorRect {
                x: hx,
                y: 130.0,
                w: sw,
                h: 28.0,
                radius: 14.0,
            };
            if self.cfg.hover_behavior == *hb {
                self.hover_portal.sync_rect(i, rect);
            }
            self.btns.push(SettingBtn {
                x: hx,
                y: 130.0,
                w: sw,
                h: 28.0,
                action: SettingAction::HoverBeh(*hb),
            });
        }
        if let Some(frame) = self.hover_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, 1.0);
        }
        for (i, (hb, lbl)) in hovers.iter().enumerate() {
            let hx = 24.0 + i as f32 * (sw + 7.0);
            self.draw_txt(
                &self.fmt_btn,
                lbl,
                hx + 4.0,
                130.0,
                hx + sw - 4.0,
                158.0,
                if self.cfg.hover_behavior == *hb { tokens.text_primary } else { tokens.text_secondary },
            );
        }

        // Click Behavior Segmented Control
        self.draw_txt(&self.fmt_label, "Click Behavior", 24.0, 180.0, 220.0, 200.0, tokens.text_secondary);
        let clicks = [
            (ClickBehavior::ToggleExpand, "Toggle Expand"),
            (ClickBehavior::TogglePlayPause, "Play / Pause"),
            (ClickBehavior::OpenSettings, "Open Settings"),
        ];
        self.draw_recessed_track(21.0, 204.0, 638.0, 36.0, 18.0);
        for (i, (cb, _)) in clicks.iter().enumerate() {
            let cx = 24.0 + i as f32 * (sw + 7.0);
            let rect = IndicatorRect {
                x: cx,
                y: 208.0,
                w: sw,
                h: 28.0,
                radius: 14.0,
            };
            if self.cfg.click_behavior == *cb {
                self.click_portal.sync_rect(i, rect);
            }
            self.btns.push(SettingBtn {
                x: cx,
                y: 208.0,
                w: sw,
                h: 28.0,
                action: SettingAction::ClickBeh(*cb),
            });
        }
        if let Some(frame) = self.click_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, 1.0);
        }
        for (i, (cb, lbl)) in clicks.iter().enumerate() {
            let cx = 24.0 + i as f32 * (sw + 7.0);
            self.draw_txt(
                &self.fmt_btn,
                lbl,
                cx + 4.0,
                208.0,
                cx + sw - 4.0,
                236.0,
                if self.cfg.click_behavior == *cb { tokens.text_primary } else { tokens.text_secondary },
            );
        }

        // Behavior Toggles
        self.draw_txt(&self.fmt_label, "System & Performance Toggles", 24.0, 260.0, 280.0, 280.0, tokens.text_secondary);
        let toggles = [
            ("Reduced Motion", self.cfg.reduced_motion, SettingAction::ToggleReducedMotion),
            ("Ultra-Low Mode", self.cfg.ultra_low_resource, SettingAction::ToggleUltraLow),
            ("Auto-Hide Fullscreen", self.cfg.auto_hide_fullscreen, SettingAction::ToggleAutoHide),
            ("Auto-Close Leave", self.cfg.auto_collapse_on_leave, SettingAction::ToggleAutoCollapse),
            ("Gaming Mode", self.cfg.gaming_mode_enabled, SettingAction::ToggleGamingMode),
            ("Launch at Startup", self.cfg.launch_at_startup, SettingAction::ToggleStartup),
        ];
        for (i, (lbl, on, act)) in toggles.into_iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let x = 24.0 + col as f32 * 213.0;
            let y = 290.0 + row as f32 * 42.0;
            self.draw_btn(lbl, x, y, 202.0, 30.0, on, tokens, act);
        }

        // Navigation & Productivity Hub Options
        self.draw_txt(&self.fmt_label, "Navigation & Productivity Hub", 24.0, 382.0, 360.0, 402.0, tokens.text_secondary);
        let nav_lbl = if self.cfg.hub.nav_display_mode == crate::core::config::NavDisplayMode::IconsAndText {
            "Nav Mode: Icons + Text"
        } else {
            "Nav Mode: Icons Only"
        };
        self.draw_btn(
            nav_lbl,
            24.0,
            408.0,
            202.0,
            30.0,
            self.cfg.hub.nav_display_mode == crate::core::config::NavDisplayMode::IconsAndText,
            tokens,
            SettingAction::ToggleNavLabels,
        );
        self.draw_btn(
            "Alt+Space Hub Hotkey",
            237.0,
            408.0,
            202.0,
            30.0,
            self.cfg.hub.search_hotkey_enabled,
            tokens,
            SettingAction::ToggleHubHotkey,
        );
        self.draw_btn(
            "Reset Hub Layout",
            450.0,
            408.0,
            202.0,
            30.0,
            false,
            tokens,
            SettingAction::ResetHubTools,
        );
    }

    unsafe fn render_auto_hide(&mut self, ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, tokens: &ThemeTokens) {
        self.draw_txt(&self.fmt_label, "Edge Auto-Hide & Window Visibility", 24.0, 102.0, 340.0, 122.0, tokens.text_secondary);
        let toggles = [
            ("Auto-Hide on Apps", self.cfg.auto_hide.enabled, SettingAction::ToggleAutoHideApp),
            ("Always on Top", self.cfg.always_on_top, SettingAction::ToggleAlwaysOnTop),
            ("Peek Handle Visible", self.cfg.auto_hide.peek_visible, SettingAction::TogglePeekVisible),
            ("Fullscreen Exclusion", self.cfg.auto_hide_fullscreen, SettingAction::ToggleAutoHide),
            ("Gaming Mode", self.cfg.gaming_mode_enabled, SettingAction::ToggleGamingMode),
            ("Reduced Motion", self.cfg.reduced_motion, SettingAction::ToggleReducedMotion),
        ];
        for (i, (lbl, on, act)) in toggles.into_iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let x = 24.0 + col as f32 * 213.0;
            let y = 130.0 + row as f32 * 40.0;
            self.draw_btn(lbl, x, y, 202.0, 30.0, on, tokens, act);
        }

        // Hover Reveal Target Segmented Control with Portal Indicator
        self.draw_txt(&self.fmt_label, "Edge Hover Reveal Mode", 24.0, 224.0, 280.0, 244.0, tokens.text_secondary);
        let reveals = [
            (crate::core::config::HoverRevealTarget::Compact, "Hover -> Compact Island"),
            (crate::core::config::HoverRevealTarget::Expanded, "Hover -> Expanded Panel"),
        ];
        self.draw_recessed_track(21.0, 248.0, 638.0, 36.0, 18.0);
        let rw = 312.0;
        for (i, (rv, _)) in reveals.iter().enumerate() {
            let rx = 24.0 + i as f32 * (rw + 8.0);
            let rect = IndicatorRect {
                x: rx,
                y: 252.0,
                w: rw,
                h: 28.0,
                radius: 14.0,
            };
            if self.cfg.auto_hide.hover_target == *rv {
                self.reveal_portal.sync_rect(i, rect);
            }
            self.btns.push(SettingBtn {
                x: rx,
                y: 252.0,
                w: rw,
                h: 28.0,
                action: SettingAction::HoverReveal(*rv),
            });
        }
        if let Some(frame) = self.reveal_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, 1.0);
        }
        for (i, (rv, lbl)) in reveals.iter().enumerate() {
            let rx = 24.0 + i as f32 * (rw + 8.0);
            self.draw_txt(
                &self.fmt_btn,
                lbl,
                rx + 4.0,
                252.0,
                rx + rw - 4.0,
                280.0,
                if self.cfg.auto_hide.hover_target == *rv { tokens.text_primary } else { tokens.text_secondary },
            );
        }

        // Peek Bulge Dimensions & Hover/Hide Delays
        self.draw_txt(&self.fmt_label, "Peek Handle & Edge Timing", 24.0, 304.0, 280.0, 324.0, tokens.text_secondary);
        let pw_lbl = format!("Peek Width: {:.0}px", self.cfg.auto_hide.peek_width);
        self.draw_txt(&self.fmt_label, &pw_lbl, 24.0, 336.0, 160.0, 362.0, tokens.text_primary);
        self.draw_btn("-", 164.0, 336.0, 32.0, 26.0, false, tokens, SettingAction::StepPeekWidth(-8.0));
        self.draw_btn("+", 200.0, 336.0, 32.0, 26.0, false, tokens, SettingAction::StepPeekWidth(8.0));

        let ph_lbl = format!("Peek Height: {:.0}px", self.cfg.auto_hide.peek_height);
        self.draw_txt(&self.fmt_label, &ph_lbl, 268.0, 336.0, 404.0, 362.0, tokens.text_primary);
        self.draw_btn("-", 408.0, 336.0, 32.0, 26.0, false, tokens, SettingAction::StepPeekHeight(-1.0));
        self.draw_btn("+", 444.0, 336.0, 32.0, 26.0, false, tokens, SettingAction::StepPeekHeight(1.0));

        let hd_lbl = format!("Hover Delay: {}ms", self.cfg.auto_hide.hover_delay_ms);
        self.draw_txt(&self.fmt_label, &hd_lbl, 24.0, 380.0, 160.0, 406.0, tokens.text_primary);
        self.draw_btn("-", 164.0, 380.0, 32.0, 26.0, false, tokens, SettingAction::StepHoverDelayMs(-20));
        self.draw_btn("+", 200.0, 380.0, 32.0, 26.0, false, tokens, SettingAction::StepHoverDelayMs(20));

        let ad_lbl = format!("Auto-Hide: {}ms", self.cfg.auto_hide.hide_delay_ms);
        self.draw_txt(&self.fmt_label, &ad_lbl, 268.0, 380.0, 404.0, 406.0, tokens.text_primary);
        self.draw_btn("-", 408.0, 380.0, 32.0, 26.0, false, tokens, SettingAction::StepHideDelayMs(-100));
        self.draw_btn("+", 444.0, 380.0, 32.0, 26.0, false, tokens, SettingAction::StepHideDelayMs(100));

        // Productivity Tool Persistence on Collapse
        self.draw_txt(
            &self.fmt_label,
            "Productivity Tool Persistence",
            24.0,
            422.0,
            340.0,
            442.0,
            tokens.text_secondary,
        );
        let persist_modes = [
            (crate::core::config::ProductivityToolPersistence::Smart, "Smart"),
            (crate::core::config::ProductivityToolPersistence::ResumeLast, "Resume Last Tool"),
            (crate::core::config::ProductivityToolPersistence::ReturnToHub, "Return to Hub"),
        ];
        let pw = 204.0;
        for (i, (pm, lbl)) in persist_modes.iter().enumerate() {
            let px = 24.0 + i as f32 * (pw + 12.0);
            self.draw_btn(
                lbl,
                px,
                448.0,
                pw,
                30.0,
                self.cfg.hub.tool_persistence == *pm,
                tokens,
                SettingAction::SetHubToolPersistence(*pm),
            );
        }
    }

    unsafe fn render_modules_perf(&mut self, _ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, tokens: &ThemeTokens) {
        self.draw_txt(&self.fmt_label, "Active Live Activity Modules", 24.0, 96.0, 280.0, 114.0, tokens.text_secondary);
        let mods = [
            ("Media (GSMTC)", self.cfg.modules.media, SettingAction::ToggleModMedia),
            ("System Monitor", self.cfg.modules.sysmon, SettingAction::ToggleModSysMon),
            ("System Events", self.cfg.modules.sys_events, SettingAction::ToggleModSysEvents),
            ("Focus / Timer", self.cfg.modules.productivity, SettingAction::ToggleModProductivity),
            ("File Shelf", self.cfg.modules.file_tray, SettingAction::ToggleModFileTray),
        ];
        for (i, (lbl, on, act)) in mods.into_iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let x = 24.0 + col as f32 * 213.0;
            let y = 120.0 + row as f32 * 36.0;
            self.draw_btn(lbl, x, y, 202.0, 28.0, on, tokens, act);
        }

        self.draw_txt(&self.fmt_label, "Focus & Pomodoro Timer", 24.0, 198.0, 280.0, 216.0, tokens.text_secondary);
        let foc_lbl = format!("Focus: {}m", self.cfg.focus.focus_minutes);
        self.draw_txt(&self.fmt_label, &foc_lbl, 24.0, 222.0, 130.0, 246.0, tokens.text_primary);
        self.draw_btn("-", 132.0, 222.0, 30.0, 24.0, false, tokens, SettingAction::StepFocusMins(-5));
        self.draw_btn("+", 166.0, 222.0, 30.0, 24.0, false, tokens, SettingAction::StepFocusMins(5));

        let sb_lbl = format!("Short: {}m", self.cfg.focus.short_break_minutes);
        self.draw_txt(&self.fmt_label, &sb_lbl, 236.0, 222.0, 342.0, 246.0, tokens.text_primary);
        self.draw_btn("-", 344.0, 222.0, 30.0, 24.0, false, tokens, SettingAction::StepShortBreakMins(-1));
        self.draw_btn("+", 378.0, 222.0, 30.0, 24.0, false, tokens, SettingAction::StepShortBreakMins(1));

        let lb_lbl = format!("Long: {}m", self.cfg.focus.long_break_minutes);
        self.draw_txt(&self.fmt_label, &lb_lbl, 448.0, 222.0, 554.0, 246.0, tokens.text_primary);
        self.draw_btn("-", 556.0, 222.0, 30.0, 24.0, false, tokens, SettingAction::StepLongBreakMins(-5));
        self.draw_btn("+", 590.0, 222.0, 30.0, 24.0, false, tokens, SettingAction::StepLongBreakMins(5));

        let sleep_lbl = match self.cfg.focus.sleep_policy {
            crate::core::config::FocusSleepPolicy::ContinueDuringSleep => "Sleep: Count Elapsed",
            crate::core::config::FocusSleepPolicy::PauseOnSleep => "Sleep: Pause Timer",
        };
        self.draw_btn("Auto-Start Breaks", 24.0, 254.0, 202.0, 28.0, self.cfg.focus.auto_start_breaks, tokens, SettingAction::ToggleFocusAutoBreak);
        self.draw_btn("Focus DND (Quiet)", 237.0, 254.0, 202.0, 28.0, self.cfg.focus.enable_dnd_during_focus, tokens, SettingAction::ToggleFocusDnd);
        self.draw_btn(sleep_lbl, 450.0, 254.0, 202.0, 28.0, false, tokens, SettingAction::ToggleFocusSleepPolicy);

        self.draw_txt(&self.fmt_label, "Media Session Lifecycle & Exclusions", 24.0, 298.0, 340.0, 316.0, tokens.text_secondary);
        let exp_s = self.cfg.media.inactive_expiry_secs;
        let exp_lbl = if exp_s == 0 {
            "Expiry: Off".to_string()
        } else if exp_s < 60 {
            format!("Expiry: {}s", exp_s)
        } else {
            format!("Expiry: {}m", exp_s / 60)
        };
        self.draw_txt(&self.fmt_label, &exp_lbl, 24.0, 322.0, 134.0, 348.0, tokens.text_primary);
        self.draw_btn("-", 136.0, 322.0, 30.0, 26.0, false, tokens, SettingAction::StepMediaExpiry(-1));
        self.draw_btn("+", 170.0, 322.0, 30.0, 26.0, false, tokens, SettingAction::StepMediaExpiry(1));

        if let Some((ref aumid, ref label)) = self.active_media {
            let excluded = self.cfg.media.is_excluded(aumid, label);
            let short_name: String = label.chars().take(14).collect();
            let btn_lbl = if excluded {
                format!("Unblock: {}", short_name)
            } else {
                format!("Exclude: {}", short_name)
            };
            self.draw_btn(&btn_lbl, 218.0, 322.0, 210.0, 26.0, excluded, tokens, SettingAction::ToggleExcludeActiveMedia);
        } else {
            self.draw_txt(&self.fmt_label, "No active media session", 220.0, 322.0, 430.0, 348.0, tokens.text_secondary);
        }

        let clear_lbl = format!("Clear Excluded ({})", self.cfg.media.excluded_apps.len());
        self.draw_btn(
            &clear_lbl,
            444.0,
            322.0,
            208.0,
            26.0,
            false,
            tokens,
            SettingAction::ClearMediaExcludes,
        );

        let mut ex_x = 24.0;
        let mut ex_y = 356.0;
        let ex_count = self.cfg.media.excluded_apps.len().min(6);
        for i in 0..ex_count {
            let item = &self.cfg.media.excluded_apps[i];
            let w = 152.0;
            let short_ex: String = item.chars().take(16).collect();
            let pill = format!("× {}", short_ex);
            self.draw_btn(&pill, ex_x, ex_y, w, 24.0, true, tokens, SettingAction::RemoveMediaExclude(i));
            ex_x += w + 8.0;
            if ex_x + w > 660.0 {
                ex_x = 24.0;
                ex_y += 28.0;
            }
        }

        self.draw_txt(&self.fmt_label, "Privacy & Local Execution", 24.0, 424.0, 300.0, 444.0, tokens.text_secondary);
        self.draw_txt(
            &self.fmt_label,
            "100% local-first execution. Zero telemetry, zero background subprocesses, zero network calls.",
            24.0,
            448.0,
            650.0,
            474.0,
            tokens.text_primary,
        );
    }

    unsafe fn render_system_mon(&mut self, ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, tokens: &ThemeTokens) {
        self.draw_txt(&self.fmt_label, "System Monitor Mode & Telemetry", 24.0, 96.0, 380.0, 114.0, tokens.text_secondary);
        self.draw_btn(
            if self.cfg.modules.sysmon { "Monitoring: Enabled" } else { "Monitoring: Paused" },
            456.0,
            92.0,
            196.0,
            24.0,
            self.cfg.modules.sysmon,
            tokens,
            SettingAction::ToggleModSysMon,
        );
        self.draw_recessed_track(21.0, 120.0, 638.0, 34.0, 17.0);
        let sw = 206.0;
        let perf_modes = [
            (SysMonPerfMode::Eco, "Eco (2.5s · Static)"),
            (SysMonPerfMode::Balanced, "Balanced (1.0s)"),
            (SysMonPerfMode::RealTime, "Real-time (0.5s)"),
        ];
        for (i, (pm, _)) in perf_modes.iter().enumerate() {
            let sx = 24.0 + i as f32 * (sw + 7.0);
            let rect = IndicatorRect { x: sx, y: 124.0, w: sw, h: 26.0, radius: 13.0 };
            if self.cfg.sysmon.perf_mode == *pm {
                self.sysmon_perf_portal.sync_rect(i, rect);
            }
            self.btns.push(SettingBtn {
                x: sx,
                y: 124.0,
                w: sw,
                h: 26.0,
                action: SettingAction::SetSysMonPerfMode(*pm),
            });
        }
        if let Some(frame) = self.sysmon_perf_portal.evaluate() {
            draw_portal_glass_indicator(ctx, &self.brush, &frame, tokens, 1.0);
        }
        for (i, (pm, lbl)) in perf_modes.iter().enumerate() {
            let sx = 24.0 + i as f32 * (sw + 7.0);
            self.draw_txt(
                &self.fmt_btn,
                lbl,
                sx + 4.0,
                124.0,
                sx + sw - 4.0,
                150.0,
                if self.cfg.sysmon.perf_mode == *pm { tokens.text_primary } else { tokens.text_secondary },
            );
        }

        // Compact Capsule & Metric Customization
        self.draw_btn(
            "Compact System Capsule",
            24.0,
            166.0,
            308.0,
            26.0,
            self.cfg.sysmon.compact_enabled,
            tokens,
            SettingAction::ToggleSysMonCompact,
        );
        self.draw_btn(
            "Override Active Media/Focus",
            344.0,
            166.0,
            308.0,
            26.0,
            self.cfg.sysmon.compact_override_priority,
            tokens,
            SettingAction::ToggleSysMonOverride,
        );
        self.draw_txt(&self.fmt_label, "Compact Metrics (up to 3):", 24.0, 200.0, 260.0, 218.0, tokens.text_secondary);
        let all_m = CompactSysMetric::all();
        let mw = 84.0;
        let mgap = 7.0;
        for (i, m) in all_m.iter().enumerate() {
            let mx = 24.0 + i as f32 * (mw + mgap);
            let active = self.cfg.sysmon.compact_metrics.contains(m);
            self.draw_btn(
                m.label(),
                mx,
                222.0,
                mw,
                24.0,
                active,
                tokens,
                SettingAction::ToggleSysMonCompactMetric(*m),
            );
        }

        // Configurable Thermal Warnings
        self.draw_txt(&self.fmt_label, "Thermal Warnings", 24.0, 256.0, 220.0, 274.0, tokens.text_secondary);
        let warn_lbl = format!("Warn: {:.0}°C", self.cfg.sysmon.warn_temp_c);
        self.draw_txt(&self.fmt_label, &warn_lbl, 24.0, 280.0, 114.0, 304.0, tokens.text_primary);
        self.draw_btn("-", 116.0, 280.0, 28.0, 24.0, false, tokens, SettingAction::StepWarnTemp(-2.0));
        self.draw_btn("+", 148.0, 280.0, 28.0, 24.0, false, tokens, SettingAction::StepWarnTemp(2.0));

        let crit_lbl = format!("Crit: {:.0}°C", self.cfg.sysmon.crit_temp_c);
        self.draw_txt(&self.fmt_label, &crit_lbl, 206.0, 280.0, 294.0, 304.0, tokens.text_primary);
        self.draw_btn("-", 296.0, 280.0, 28.0, 24.0, false, tokens, SettingAction::StepCritTemp(-2.0));
        self.draw_btn("+", 328.0, 280.0, 28.0, 24.0, false, tokens, SettingAction::StepCritTemp(2.0));

        self.draw_btn(
            "Thermal Alert Notifications",
            396.0,
            280.0,
            256.0,
            24.0,
            self.cfg.sysmon.thermal_alerts,
            tokens,
            SettingAction::ToggleThermalAlerts,
        );

        // Bento Cards: Enable/Disable & Reorder
        self.draw_txt(&self.fmt_label, "Bento Cards (Toggle & Order)", 24.0, 318.0, 320.0, 336.0, tokens.text_secondary);
        self.draw_btn("Restore Order", 522.0, 314.0, 130.0, 24.0, false, tokens, SettingAction::RestoreSysCards);

        let order = self.cfg.sysmon.normalized_order();
        for (i, &card) in order.iter().take(6).enumerate() {
            let col = i % 3;
            let row = i / 3;
            let bx = 24.0 + col as f32 * 213.0;
            let by = 346.0 + row as f32 * 40.0;
            let on = self.cfg.sysmon.is_card_enabled(card);
            let lbl = format!("{}. {}", i + 1, card.label());
            self.draw_btn(&lbl, bx, by, 136.0, 28.0, on, tokens, SettingAction::ToggleSysCard(card));
            self.draw_btn("◀", bx + 140.0, by, 28.0, 28.0, false, tokens, SettingAction::MoveSysCard(card, -1));
            self.draw_btn("▶", bx + 172.0, by, 28.0, 28.0, false, tokens, SettingAction::MoveSysCard(card, 1));
        }
    }

    unsafe fn render_smart_activities(&mut self, tokens: &ThemeTokens) {
        self.draw_txt(&self.fmt_label, "Windows Notifications & Access", 24.0, 96.0, 320.0, 114.0, tokens.text_secondary);
        let acc_lbl = format!("Listener: {}", self.notif_access.short_label());
        self.draw_txt(&self.fmt_label, &acc_lbl, 24.0, 120.0, 285.0, 144.0, tokens.text_primary);
        self.draw_btn(
            "Request Access",
            288.0,
            118.0,
            118.0,
            26.0,
            matches!(self.notif_access, NotificationAccessState::Allowed),
            tokens,
            SettingAction::RequestNotifAccess,
        );
        self.draw_btn(
            "Toasts On",
            414.0,
            118.0,
            96.0,
            26.0,
            self.cfg.smart.notifications.enabled,
            tokens,
            SettingAction::ToggleNotifEnabled,
        );
        let priv_lbl = format!("Privacy: {}", self.cfg.smart.notifications.privacy_mode.label());
        self.draw_btn(&priv_lbl, 518.0, 118.0, 134.0, 26.0, false, tokens, SettingAction::CycleNotifPrivacy);

        self.draw_btn("Group by App", 24.0, 152.0, 120.0, 26.0, self.cfg.smart.notifications.grouping_by_app, tokens, SettingAction::ToggleNotifGrouping);
        self.draw_btn("Respect Win DND", 150.0, 152.0, 132.0, 26.0, self.cfg.smart.notifications.respect_windows_dnd, tokens, SettingAction::ToggleNotifDnd);
        self.draw_btn("Quiet in Focus", 288.0, 152.0, 124.0, 26.0, self.cfg.smart.notifications.suppress_during_focus, tokens, SettingAction::ToggleNotifFocusSuppress);
        let hist_lbl = format!("History ({})", self.notif_history_len);
        self.draw_btn(&hist_lbl, 418.0, 152.0, 118.0, 26.0, self.cfg.smart.notifications.history_enabled, tokens, SettingAction::ToggleNotifHistory);
        self.draw_btn("Sound", 542.0, 152.0, 110.0, 26.0, self.cfg.smart.notifications.sound_enabled, tokens, SettingAction::ToggleNotifSound);

        self.draw_txt(&self.fmt_label, "Smart Live Activity Triggers", 24.0, 188.0, 320.0, 206.0, tokens.text_secondary);
        let t = &self.cfg.smart.toggles;
        let items: [(&str, bool, &'static str); 12] = [
            ("Volume", t.volume, "volume"),
            ("Brightness", t.brightness, "brightness"),
            ("Mute / Mic Mute", t.mute && t.mic_mute, "mute"),
            ("Power / Charging", t.battery_charging, "charging"),
            ("Low Battery", t.low_battery_warning, "lowbat"),
            ("Bluetooth", t.bluetooth, "bt"),
            ("Audio Device", t.audio_device, "audiodev"),
            ("Wi-Fi / Ethernet", t.network && t.internet, "net"),
            ("USB Devices", t.usb, "usb"),
            ("Caps / NumLock", t.key_locks, "locks"),
            ("Cam / Mic Privacy", t.camera_mic_privacy, "privacy"),
            ("Downloads / Shots", t.downloads && t.screenshot, "dlshot"),
        ];
        for (i, (lbl, on, key)) in items.into_iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let bx = 24.0 + col as f32 * 213.0;
            let by = 212.0 + row as f32 * 34.0;
            self.draw_btn(lbl, bx, by, 204.0, 26.0, on, tokens, SettingAction::ToggleSmartKind(key));
        }

        self.draw_txt(&self.fmt_label, "Arbitration, Timing & Fullscreen Policy", 24.0, 354.0, 360.0, 372.0, tokens.text_secondary);
        let q_lbl = format!("Controls: {:.1}s", self.cfg.smart.durations.volume_brightness_ms as f32 / 1000.0);
        self.draw_txt(&self.fmt_label, &q_lbl, 24.0, 378.0, 134.0, 404.0, tokens.text_primary);
        self.draw_btn("-", 136.0, 378.0, 28.0, 26.0, false, tokens, SettingAction::StepSmartDur(0, -200));
        self.draw_btn("+", 168.0, 378.0, 28.0, 26.0, false, tokens, SettingAction::StepSmartDur(0, 200));

        let a_lbl = format!("Alerts: {:.1}s", self.cfg.smart.durations.warnings_notifications_ms as f32 / 1000.0);
        self.draw_txt(&self.fmt_label, &a_lbl, 232.0, 378.0, 336.0, 404.0, tokens.text_primary);
        self.draw_btn("-", 338.0, 378.0, 28.0, 26.0, false, tokens, SettingAction::StepSmartDur(1, -500));
        self.draw_btn("+", 370.0, 378.0, 28.0, 26.0, false, tokens, SettingAction::StepSmartDur(1, 500));

        let fs_lbl = format!("Fullscreen: {}", self.cfg.smart.fullscreen_policy.label());
        self.draw_btn(&fs_lbl, 434.0, 378.0, 218.0, 26.0, false, tokens, SettingAction::CycleFullscreenPolicy);

        let pri_lbl = format!("Priority: {}", self.cfg.smart.priority_preset.label());
        self.draw_btn(&pri_lbl, 24.0, 414.0, 210.0, 28.0, false, tokens, SettingAction::CyclePriorityPreset);
        self.draw_btn("Restore Peek After", 248.0, 414.0, 180.0, 28.0, self.cfg.smart.restore_peek_after_activity, tokens, SettingAction::ToggleRestorePeek);
        self.draw_btn("Reduced Motion", 442.0, 414.0, 210.0, 28.0, self.cfg.reduced_motion, tokens, SettingAction::ToggleReducedMotion);
    }

    unsafe fn render_screenshot_compat(
        &mut self,
        ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
        tokens: &ThemeTokens,
    ) {
        use crate::core::config::ScreenshotVisibilityMode;
        let _ = ctx;

        self.draw_txt(
            &self.fmt_label,
            "Screenshot Compatibility (Windows Snipping Tool, Win+Shift+S, PrtScn, OBS & Game Bar)",
            24.0,
            96.0,
            690.0,
            116.0,
            tokens.text_secondary,
        );

        let modes = ScreenshotVisibilityMode::all();
        let descs: [(&str, &str); 3] = [
            (
                "Keep Island & Taskbar visible inside Windows captures (Default).",
                "Uses self-occlude perimeter Liquid Glass sampling with zero feedback loops.",
            ),
            (
                "Exclude Island & Taskbar via WDA_EXCLUDEFROMCAPTURE (0x11).",
                "Captures windows cleanly underneath without Island or Taskbar.",
            ),
            (
                "Include normally; auto-hide & yield Z-order on capture overlays.",
                "Pauses DXGI duplication during Win+Shift+S & Snipping Tool selection.",
            ),
        ];
        for (i, mode) in modes.iter().enumerate() {
            let y = 126.0 + i as f32 * 64.0;
            let active = self.cfg.screenshot_visibility == *mode;
            self.draw_btn(
                mode.label(),
                24.0,
                y,
                168.0,
                36.0,
                active,
                tokens,
                SettingAction::SetScreenshotVisibility(*mode),
            );
            let (line1, line2) = descs[i];
            self.draw_txt(
                &self.fmt_label,
                line1,
                206.0,
                y,
                696.0,
                y + 18.0,
                if active { tokens.text_primary } else { tokens.text_secondary },
            );
            self.draw_txt(
                &self.fmt_label,
                line2,
                206.0,
                y + 18.0,
                696.0,
                y + 36.0,
                tokens.text_secondary,
            );
        }

        // Capture Notification & Diagnostics Status
        self.draw_txt(
            &self.fmt_label,
            "Screenshot Overlay & Optical Capture Status",
            24.0,
            326.0,
            420.0,
            346.0,
            tokens.text_secondary,
        );
        self.draw_btn(
            "Screenshot Captured Toast",
            24.0,
            354.0,
            236.0,
            30.0,
            self.cfg.smart.toggles.screenshot,
            tokens,
            SettingAction::ToggleScreenshotLiveToast,
        );

        let affinity_lbl = match self.cfg.screenshot_visibility {
            ScreenshotVisibilityMode::HideIsland => "Affinity: WDA_EXCLUDEFROMCAPTURE (0x11)",
            ScreenshotVisibilityMode::IncludeIsland => "Affinity: WDA_NONE (Included in captures)",
            ScreenshotVisibilityMode::SmartCapture => "Affinity: WDA_NONE + Smart Overlay Auto-Hide",
        };
        let glass_lbl = if self.cfg.screenshot_visibility == ScreenshotVisibilityMode::HideIsland {
            "Optical Sampling: Direct Desktop Duplication (Excluded Window)"
        } else {
            "Optical Sampling: Self-Occlude Perimeter Projection (Feedback-Free)"
        };
        let paused_lbl = if crate::render::liquid_glass::is_external_capture_paused() {
            "External Capture Arbitration: Paused for Active Overlay"
        } else {
            "External Capture Arbitration: Active & Focus-Safe (Never Intercepts Hotkeys)"
        };
        self.draw_txt(&self.fmt_label, affinity_lbl, 276.0, 354.0, 692.0, 376.0, tokens.text_primary);
        self.draw_txt(&self.fmt_label, glass_lbl, 24.0, 396.0, 692.0, 418.0, tokens.text_secondary);
        self.draw_txt(&self.fmt_label, paused_lbl, 24.0, 420.0, 692.0, 442.0, tokens.text_secondary);
    }

    unsafe fn render_glass_studio(
        &mut self,
        ctx: &ID2D1DeviceContext,
        preview_bmp: Option<&windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
        tokens: &ThemeTokens,
    ) {
        use crate::core::config::{GeometryStyle, GlassMaterialPreset, GlassQualityMode};

        // 1. Target Profile & Adaptive Quality Row
        self.draw_txt(&self.fmt_label, "Studio Target", 24.0, 94.0, 220.0, 112.0, tokens.text_secondary);
        self.draw_btn("Dynamic Island Glass", 24.0, 114.0, 148.0, 26.0, !self.studio_target_taskbar, tokens, SettingAction::StudioSelectTarget(false));
        self.draw_btn("Taskbar Glass", 178.0, 114.0, 124.0, 26.0, self.studio_target_taskbar, tokens, SettingAction::StudioSelectTarget(true));
        self.draw_btn("Sync Both", 308.0, 114.0, 88.0, 26.0, false, tokens, SettingAction::StudioSyncBoth);

        self.draw_txt(&self.fmt_label, "Adaptive Quality", 418.0, 94.0, 680.0, 112.0, tokens.text_secondary);
        for (i, qm) in GlassQualityMode::all().iter().enumerate() {
            let x = 418.0 + i as f32 * 73.0;
            self.draw_btn(qm.label(), x, 114.0, 68.0, 26.0, self.cfg.glass_quality == *qm, tokens, SettingAction::SetGlassQuality(*qm));
        }

        let prof = if self.studio_target_taskbar {
            self.cfg.taskbar_glass.clone()
        } else {
            self.cfg.island_glass.clone()
        };

        // 2. 7 Optical Material Presets
        self.draw_txt(&self.fmt_label, "Liquid Glass Material Presets (7 Distinct Optical Profiles)", 24.0, 146.0, 460.0, 164.0, tokens.text_secondary);
        for (i, preset) in GlassMaterialPreset::all().iter().enumerate() {
            let x = 24.0 + i as f32 * 98.0;
            self.draw_btn(preset.label(), x, 166.0, 94.0, 26.0, prof.preset == *preset, tokens, SettingAction::ApplyGlassPreset(*preset));
        }

        // 3. Container Geometry & Tint Palette Row
        self.draw_txt(&self.fmt_label, "Geometry, Adaptive Contrast & Tint", 24.0, 198.0, 340.0, 216.0, tokens.text_secondary);
        for (i, gs) in GeometryStyle::all().iter().enumerate() {
            let x = 24.0 + i as f32 * 108.0;
            self.draw_btn(gs.label(), x, 218.0, 102.0, 24.0, prof.geometry_style == *gs, tokens, SettingAction::SetGlassGeometry(*gs));
        }
        self.draw_btn("Adaptive Contrast", 242.0, 218.0, 134.0, 24.0, prof.adaptive_contrast, tokens, SettingAction::ToggleGlassAdaptiveContrast);

        let tints: [(&str, [u8; 3]); 4] = [
            ("Clear Ice", [238, 246, 255]),
            ("Obsidian", [16, 20, 30]),
            ("Frost", [224, 236, 252]),
            ("Slate", [42, 48, 62]),
        ];
        for (i, (lbl, rgb)) in tints.iter().enumerate() {
            let x = 386.0 + i as f32 * 81.0;
            self.draw_btn(lbl, x, 218.0, 76.0, 24.0, prof.tint_color == *rgb, tokens, SettingAction::SetGlassTint(*rgb));
        }

        // 4A. Left Column: Live Real-Time Optical Shader Preview (over crisp optical patterns)
        self.draw_txt(&self.fmt_label, "Real-Time Optical Shader Preview", 24.0, 250.0, 268.0, 268.0, tokens.text_secondary);
        let patterns: [(&str, BackdropTestPattern); 4] = [
            ("Grid", BackdropTestPattern::StudioCalibration),
            ("Checker", BackdropTestPattern::Checkerboard),
            ("Wall", BackdropTestPattern::ColorfulWallpaper),
            ("B & W", BackdropTestPattern::SplitBlackWhite),
        ];
        for (i, (lbl, pat)) in patterns.iter().enumerate() {
            let bx = 24.0 + i as f32 * 62.0;
            self.draw_btn(lbl, bx, 268.0, 58.0, 20.0, self.studio_pattern == *pat, tokens, SettingAction::StudioSetPattern(*pat));
        }

        let pv_rect = D2D_RECT_F { left: 24.0, top: 294.0, right: 268.0, bottom: 454.0 };
        ctx.PushAxisAlignedClip(&pv_rect, windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        self.brush.SetColor(&rgba(18, 22, 34, 1.0));
        ctx.FillRectangle(&pv_rect, &self.brush);

        // Paint live D2D test pattern underneath so 50% transparency & Pure Black clearly reveal pattern
        match self.studio_pattern {
            BackdropTestPattern::Checkerboard => {
                let sz = 16.0f32;
                let cols = ((244.0 / sz).ceil()) as i32;
                let rows = ((160.0 / sz).ceil()) as i32;
                for r in 0..rows {
                    for c in 0..cols {
                        let col = if (r + c) % 2 == 0 { rgba(240, 244, 252, 0.96) } else { rgba(22, 26, 36, 0.96) };
                        self.brush.SetColor(&col);
                        ctx.FillRectangle(&D2D_RECT_F {
                            left: 24.0 + c as f32 * sz,
                            top: 294.0 + r as f32 * sz,
                            right: 24.0 + (c + 1) as f32 * sz,
                            bottom: 294.0 + (r + 1) as f32 * sz,
                        }, &self.brush);
                    }
                }
            }
            BackdropTestPattern::SplitBlackWhite => {
                self.brush.SetColor(&rgba(12, 14, 18, 1.0));
                ctx.FillRectangle(&D2D_RECT_F { left: 24.0, top: 294.0, right: 146.0, bottom: 454.0 }, &self.brush);
                self.brush.SetColor(&rgba(246, 248, 252, 1.0));
                ctx.FillRectangle(&D2D_RECT_F { left: 146.0, top: 294.0, right: 268.0, bottom: 454.0 }, &self.brush);
                self.brush.SetColor(&rgba(64, 140, 255, 0.72));
                for y_i in 0..7 {
                    let y = 304.0 + y_i as f32 * 22.0;
                    ctx.DrawLine(
                        windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F { x: 24.0, y },
                        windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F { x: 268.0, y },
                        &self.brush, 1.5, None,
                    );
                }
            }
            BackdropTestPattern::ColorfulWallpaper | BackdropTestPattern::StudioCalibration => {
                for y_i in 0..8 {
                    let fy = y_i as f32 / 8.0;
                    self.brush.SetColor(&rgba(
                        (48.0 + 165.0 * fy) as u8,
                        (95.0 + 110.0 * (1.0 - fy)) as u8,
                        (210.0 - 95.0 * fy) as u8,
                        0.96,
                    ));
                    ctx.FillRectangle(&D2D_RECT_F {
                        left: 24.0,
                        top: 294.0 + y_i as f32 * 20.0,
                        right: 268.0,
                        bottom: 294.0 + (y_i + 1) as f32 * 20.0,
                    }, &self.brush);
                }
                self.brush.SetColor(&rgba(255, 232, 120, 0.82));
                for y_i in 1..8 {
                    let y = 294.0 + y_i as f32 * 20.0;
                    ctx.DrawLine(
                        windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F { x: 24.0, y },
                        windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F { x: 268.0, y },
                        &self.brush, 1.5, None,
                    );
                }
            }
        }
        self.draw_txt(&self.fmt_label, "12:45 Desktop Text  ━━━━  Sharp Lines", 30.0, 302.0, 264.0, 326.0, rgba(255, 255, 255, 0.92));
        self.draw_txt(&self.fmt_label, "High-Contrast Line  ━━━━  Refraction Test", 30.0, 424.0, 264.0, 448.0, rgba(255, 255, 255, 0.92));

        // Draw actual HLSL Optical Glass bitmap over pattern
        if let Some(bmp) = preview_bmp {
            let full = D2D_RECT_F { left: 0.0, top: 0.0, right: WND_W, bottom: WND_H };
            ctx.DrawBitmap(bmp, Some(&full), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        } else {
            self.brush.SetColor(&rgba(6, 7, 10, 0.94 * self.cfg.opacity.clamp(0.15, 1.0)));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: 40.0, top: 318.0, right: 252.0, bottom: 410.0 },
                    radiusX: prof.corner_curvature.clamp(8.0, 38.0),
                    radiusY: prof.corner_curvature.clamp(8.0, 38.0),
                },
                &self.brush,
            );
        }

        // Draw sharp 100% undistorted foreground UI sample over the glass preview (affected ONLY by foreground_opacity)
        let fg_a = prof.foreground_opacity.clamp(0.25, 1.0);
        self.draw_txt(&self.fmt_btn, "Optical Liquid Glass", 52.0, 336.0, 240.0, 358.0, rgba(250, 252, 255, fg_a));
        self.draw_txt(&self.fmt_label, "Clear center • Curved rim", 56.0, 362.0, 236.0, 384.0, rgba(215, 226, 246, 0.92 * fg_a));
        ctx.PopAxisAlignedClip();

        self.brush.SetColor(&rgba(255, 255, 255, 0.22));
        ctx.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pv_rect, radiusX: 10.0, radiusY: 10.0 }, &self.brush, 1.0, None);
        let sum_lbl = format!("R:{:.0}%  T:{:.0}%  Tint:{:.0}%  F:{:.0}%  S:{:.0}%",
            prof.refraction_intensity * 100.0,
            prof.transparency * 100.0,
            prof.tint_strength * 100.0,
            prof.reflection_intensity * 100.0,
            prof.specular_intensity * 100.0,
        );
        self.draw_txt(&self.fmt_label, &sum_lbl, 24.0, 460.0, 272.0, 480.0, tokens.text_secondary);

        // 4B. Right Column: 12 Independent Optical Calibration Controls (6 rows x 2 cols)
        self.draw_txt(&self.fmt_label, "Independent Optical Parameters", 282.0, 250.0, 620.0, 268.0, tokens.text_secondary);
        let props: [(u8, String, f32); 12] = [
            (0, format!("Blur: {:.0} px", prof.blur_radius), 2.0),
            (1, format!("Refract: {:.0}%", prof.refraction_intensity * 100.0), 0.05),
            (2, format!("Transp: {:.0}%", prof.transparency * 100.0), 0.05),
            (3, format!("Tint: {:.0}%", prof.tint_strength * 100.0), 0.05),
            (4, format!("Fresnel: {:.0}%", prof.reflection_intensity * 100.0), 0.05),
            (10, format!("Specular: {:.0}%", prof.specular_intensity * 100.0), 0.05),
            (5, format!("Dispers: {:.0}%", prof.chromatic_dispersion * 100.0), 0.04),
            (6, format!("Edge Px: {:.2}", prof.edge_thickness), 0.15),
            (7, format!("Shadow: {:.0}%", prof.shadow_intensity * 100.0), 0.05),
            (8, format!("Curve: {:.0} px", prof.corner_curvature), 2.0),
            (11, format!("FG Opac: {:.0}%", prof.foreground_opacity * 100.0), 0.05),
            (9, format!("Speed: {:.1}x", prof.animation_speed), 0.1),
        ];
        for (idx, (id, lbl, step)) in props.into_iter().enumerate() {
            let col = idx % 2;
            let row = idx / 2;
            let bx = 282.0 + col as f32 * 214.0;
            let by = 274.0 + row as f32 * 34.0;
            self.draw_txt(&self.fmt_label, &lbl, bx, by, bx + 126.0, by + 26.0, tokens.text_primary);
            self.draw_btn("-", bx + 130.0, by, 34.0, 26.0, false, tokens, SettingAction::StepGlassProp(id, -step));
            self.draw_btn("+", bx + 168.0, by, 34.0, 26.0, false, tokens, SettingAction::StepGlassProp(id, step));
        }
    }

    unsafe fn render_diagnostics(&mut self, ctx: &ID2D1DeviceContext, tokens: &ThemeTokens) {
        self.draw_txt(
            &self.fmt_label,
            "Live Rendering & Optical Pipeline Diagnostics",
            24.0,
            96.0,
            440.0,
            116.0,
            tokens.text_secondary,
        );
        self.draw_btn(
            if self.cfg.debug_show_raw_backdrop {
                "Debug: Raw Backdrop ON"
            } else {
                "Debug: Show Raw Backdrop"
            },
            468.0,
            94.0,
            240.0,
            24.0,
            self.cfg.debug_show_raw_backdrop,
            tokens,
            SettingAction::ToggleDebugRawBackdrop,
        );

        let last_cap_str = match self.diag.last_capture_ms_ago {
            Some(ms) if ms < 1000 => format!("{} ms ago  ({:.1} Hz)", ms, self.diag.capture_fps),
            Some(ms) => format!("{:.1} s ago  ({:.1} Hz)", ms as f32 / 1000.0, self.diag.capture_fps),
            None => "Never captured  (0.0 Hz)".into(),
        };
        let backdrop_str = if self.diag.backdrop_valid {
            format!(
                "VALID — {} ({}x{} crop / {}x{} mon)",
                self.diag.backdrop_source,
                self.diag.backdrop_crop_size.0,
                self.diag.backdrop_crop_size.1,
                self.diag.capture_resolution.0,
                self.diag.capture_resolution.1,
            )
        } else {
            format!("INVALID — {}", self.diag.capture_status)
        };

        let rows: [(&str, String); 11] = [
            ("Active Rendering Mode", self.diag.render_mode.clone()),
            ("Renderer & Shader", format!("{} | {}", self.diag.active_backend, self.diag.active_shader)),
            ("Backdrop Validity & Size", backdrop_str),
            ("Last Capture & FPS", last_cap_str),
            ("Shader Execution Status", self.diag.shader_status.clone()),
            ("Effective Material Params", self.diag.effective_params.clone()),
            ("Active Material Preset", self.diag.active_material.clone()),
            ("GPU Adapter & Alpha Mode", format!("{} | {}", if self.diag.adapter_name.is_empty() { "Detecting..." } else { &self.diag.adapter_name }, self.diag.composition_alpha_mode)),
            ("GPU Texture Memory", format!("{} KB ({:.2} MB)", self.diag.texture_memory_kb, self.diag.texture_memory_kb as f32 / 1024.0)),
            ("Fallback Status", if self.diag.fallback_active { "FALLBACK ACTIVE (Static / Bypass)".into() } else { "None (Full Optical Pipeline Active)".into() }),
            ("Fallback Reason / Errors", self.diag.fallback_reason.clone()),
        ];

        for (i, (k, v)) in rows.iter().enumerate() {
            let y = 124.0 + i as f32 * 32.0;
            self.brush.SetColor(&rgba(255, 255, 255, if i % 2 == 0 { 0.045 } else { 0.025 }));
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: 24.0, top: y, right: 708.0, bottom: y + 27.0 },
                    radiusX: 7.0,
                    radiusY: 7.0,
                },
                &self.brush,
            );
            self.draw_txt(&self.fmt_label, k, 34.0, y, 224.0, y + 27.0, tokens.text_secondary);
            let val_col = if (i == 0 || i == 9) && self.diag.fallback_active {
                tokens.amber
            } else if (i == 0 || i == 9) && !self.diag.fallback_active {
                tokens.emerald
            } else if i == 2 && !self.diag.backdrop_valid {
                tokens.amber
            } else {
                tokens.text_primary
            };
            self.draw_txt(&self.fmt_label, v, 230.0, y, 700.0, y + 27.0, val_col);
        }
    }

    unsafe fn render_taskbar(&mut self, tokens: &ThemeTokens) {
        use crate::core::config::{GeometryStyle, TaskbarAlignment, TaskbarOperatingMode, TaskbarVisibilityMode};

        // 1. Operating Mode + Safe Restoration
        self.draw_txt(&self.fmt_label, "Taskbar Operating Mode & OS Recovery", 24.0, 96.0, 360.0, 114.0, tokens.text_secondary);
        for (i, mode) in TaskbarOperatingMode::all().iter().enumerate() {
            let x = 24.0 + i as f32 * 116.0;
            self.draw_btn(mode.label(), x, 118.0, 110.0, 28.0, self.cfg.taskbar.mode == *mode, tokens, SettingAction::SetTaskbarMode(*mode));
        }
        self.draw_btn("Restore Windows Taskbar (Ctrl+Alt+Shift+R)", 382.0, 118.0, 324.0, 28.0, false, tokens, SettingAction::RestoreOriginalTaskbar);

        // 2. Visibility Policy
        self.draw_txt(&self.fmt_label, "Intelligent Visibility Policy", 24.0, 156.0, 280.0, 174.0, tokens.text_secondary);
        for (i, vis) in TaskbarVisibilityMode::all().iter().enumerate() {
            let x = 24.0 + i as f32 * 172.0;
            self.draw_btn(vis.label(), x, 178.0, 164.0, 28.0, self.cfg.taskbar.visibility == *vis, tokens, SettingAction::SetTaskbarVisibility(*vis));
        }

        // 3. Layout Alignment & Glass Geometry
        self.draw_txt(&self.fmt_label, "Dock Alignment, Style & Sizing", 24.0, 214.0, 320.0, 232.0, tokens.text_secondary);
        for (i, al) in TaskbarAlignment::all().iter().enumerate() {
            let x = 24.0 + i as f32 * 114.0;
            self.draw_btn(al.label(), x, 236.0, 108.0, 26.0, self.cfg.taskbar.alignment == *al, tokens, SettingAction::SetTaskbarAlign(*al));
        }
        for (i, gs) in GeometryStyle::all().iter().enumerate() {
            let x = 258.0 + i as f32 * 114.0;
            self.draw_btn(gs.label(), x, 236.0, 108.0, 26.0, self.cfg.taskbar_glass.geometry_style == *gs, tokens, SettingAction::SetGlassGeometry(*gs));
        }

        let metrics: [(u8, String, f32); 3] = [
            (0, format!("Height: {:.0}px", self.cfg.taskbar.height_px), 2.0),
            (1, format!("Icon: {:.0}px", self.cfg.taskbar.icon_size_px), 2.0),
            (2, format!("Spacing: {:.0}px", self.cfg.taskbar.icon_spacing_px), 1.0),
        ];
        for (i, (id, lbl, st)) in metrics.into_iter().enumerate() {
            let bx = 24.0 + i as f32 * 232.0;
            self.draw_txt(&self.fmt_label, &lbl, bx, 274.0, bx + 110.0, 300.0, tokens.text_primary);
            self.draw_btn("-", bx + 114.0, 274.0, 32.0, 26.0, false, tokens, SettingAction::StepTaskbarMetric(id, -st));
            self.draw_btn("+", bx + 150.0, 274.0, 32.0, 26.0, false, tokens, SettingAction::StepTaskbarMetric(id, st));
        }

        // 4. Interactive Features & Widgets
        self.draw_txt(&self.fmt_label, "Taskbar Features & Integrated Widgets", 24.0, 310.0, 340.0, 328.0, tokens.text_secondary);
        let opts: [(&str, bool, SettingAction); 12] = [
            ("Dock Magnification", self.cfg.taskbar.dock_magnification, SettingAction::ToggleTaskbarOpt(0)),
            ("Hover Previews", self.cfg.taskbar.hover_previews, SettingAction::ToggleTaskbarOpt(1)),
            ("Running Indicators", self.cfg.taskbar.show_running_indicators, SettingAction::ToggleTaskbarOpt(2)),
            ("Multi-Window Dots", self.cfg.taskbar.show_window_count, SettingAction::ToggleTaskbarOpt(3)),
            ("Start Menu Button", self.cfg.taskbar.widgets.start_button, SettingAction::ToggleTaskbarWidget(0)),
            ("Live Media Widget", self.cfg.taskbar.widgets.media, SettingAction::ToggleTaskbarWidget(1)),
            ("Focus Timer Widget", self.cfg.taskbar.widgets.focus, SettingAction::ToggleTaskbarWidget(2)),
            ("Battery / Vol / Net", self.cfg.taskbar.widgets.battery, SettingAction::ToggleTaskbarWidget(3)),
            ("Notification Bell", self.cfg.taskbar.widgets.notifications, SettingAction::ToggleTaskbarWidget(4)),
            ("Clock & Date", self.cfg.taskbar.widgets.clock, SettingAction::ToggleTaskbarWidget(5)),
            ("Show Desktop Edge", self.cfg.taskbar.widgets.show_desktop, SettingAction::ToggleTaskbarWidget(6)),
            ("Fullscreen Hide", self.cfg.taskbar.auto_hide_fullscreen, SettingAction::ToggleTaskbarOpt(4)),
        ];
        for (i, (lbl, on, act)) in opts.into_iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let bx = 24.0 + col as f32 * 228.0;
            let by = 334.0 + row as f32 * 36.0;
            self.draw_btn(lbl, bx, by, 218.0, 28.0, on, tokens, act);
        }
    }

    unsafe fn render_ai_bridge(&mut self, tokens: &ThemeTokens) {
        let b = self.bridge_snap.clone();

        // 1. Bridge Status, Transports & CLI
        let pipe_lbl = if b.pipe_listening { "Pipe: Listening" } else { "Pipe: Stopped" };
        let cli_lbl = if b.cli_path.is_some() { "CLI: Ready" } else { "CLI: Not in dir" };
        let status_line = format!(
            "xflot AI Bridge · {} · {} · Tools: {} · Sessions: {} · Widgets: {}",
            pipe_lbl,
            cli_lbl,
            b.tool_count,
            b.sessions.len(),
            b.widgets.len()
        );
        self.draw_txt(&self.fmt_label, &status_line, 24.0, 96.0, 706.0, 114.0, tokens.text_primary);

        self.draw_btn(
            if self.cfg.ai_bridge.enabled { "Bridge: Enabled" } else { "Bridge: Disabled" },
            24.0, 118.0, 134.0, 26.0, self.cfg.ai_bridge.enabled, tokens, SettingAction::BridgeToggleEnabled,
        );
        self.draw_btn(
            if self.cfg.ai_bridge.http_enabled {
                "Local HTTP: On"
            } else {
                "Local HTTP: Off"
            },
            166.0, 118.0, 134.0, 26.0, self.cfg.ai_bridge.http_enabled, tokens, SettingAction::BridgeToggleHttp,
        );
        self.draw_btn("Reset Perms", 450.0, 118.0, 120.0, 26.0, false, tokens, SettingAction::BridgeResetPerms);
        self.draw_btn("Clear Audit", 578.0, 118.0, 120.0, 26.0, false, tokens, SettingAction::BridgeClearAudit);

        // 2. Client MCP Config Copy Buttons
        let cfg_hdr = if let Some(ref banner) = self.bridge_status_banner {
            format!("Copy MCP Client Config — {}", banner)
        } else {
            "Copy Verified MCP Client Config (stdio via xflot-cli.exe)".to_string()
        };
        self.draw_txt(&self.fmt_label, &cfg_hdr, 24.0, 150.0, 706.0, 168.0, tokens.text_secondary);
        let clients_copy: [(&str, &str); 5] = [
            ("Antigravity", "antigravity"),
            ("OpenAI Codex", "codex"),
            ("OpenCode", "opencode"),
            ("Claude Code", "claude"),
            ("VS Code", "vscode"),
        ];
        for (i, (lbl, key)) in clients_copy.iter().enumerate() {
            let cx = 24.0 + i as f32 * 136.0;
            self.draw_btn(lbl, cx, 172.0, 128.0, 25.0, false, tokens, SettingAction::BridgeCopyClientConfig(key));
        }

        // 3. Per-Agent Clients & Permissions
        self.draw_txt(&self.fmt_label, "Connected Agents & Per-Client Permissions", 24.0, 204.0, 420.0, 222.0, tokens.text_secondary);
        if b.clients.is_empty() {
            self.draw_txt(&self.fmt_label, "No clients registered yet.", 24.0, 226.0, 400.0, 246.0, tokens.text_secondary);
        } else {
            let sel_idx = self.selected_bridge_client_idx.min(b.clients.len().saturating_sub(1));
            for (i, cl) in b.clients.iter().take(4).enumerate() {
                let cx = 24.0 + i as f32 * 168.0;
                let tag = if cl.revoked {
                    format!("{} (Revoked)", cl.client_id)
                } else {
                    format!("{} ({})", cl.client_id, cl.tool_calls)
                };
                self.draw_btn(&tag, cx, 226.0, 160.0, 24.0, i == sel_idx, tokens, SettingAction::BridgeSelectClient(i));
            }
            if let Some(cl) = b.clients.get(sel_idx) {
                let cid = cl.client_id.clone();
                self.draw_btn("+Grant Workspace", 24.0, 256.0, 148.0, 23.0, false, tokens, SettingAction::BridgeGrantWorkspace(cid.clone()));
                self.draw_btn("Revoke Client", 180.0, 256.0, 120.0, 23.0, cl.revoked, tokens, SettingAction::BridgeRevokeClient(cid.clone()));

                let perms: [(BridgePermission, &str); 10] = [
                    (BridgePermission::ReadState, "Read State"),
                    (BridgePermission::ManageNotes, "Notes"),
                    (BridgePermission::ManageTasks, "Tasks"),
                    (BridgePermission::ControlTimers, "Focus"),
                    (BridgePermission::ControlMedia, "Media"),
                    (BridgePermission::CustomizeAppearance, "Glass"),
                    (BridgePermission::ManageWidgets, "Widgets"),
                    (BridgePermission::SendNotifications, "Notify"),
                    (BridgePermission::ReadClipboard, "Clip*"),
                    (BridgePermission::ModifySystemSettings, "Sys*"),
                ];
                for (pi, (perm, plbl)) in perms.iter().enumerate() {
                    let row = pi / 5;
                    let col = pi % 5;
                    let px = 24.0 + col as f32 * 136.0;
                    let py = 285.0 + row as f32 * 27.0;
                    let has = cl.permissions.contains(perm);
                    self.draw_btn(plbl, px, py, 128.0, 22.0, has, tokens, SettingAction::BridgeTogglePerm(cid.clone(), *perm));
                }
            }
        }

        // 4. Active Sessions, Custom Widgets & Audit History
        self.draw_txt(&self.fmt_label, "Active Sessions & Custom Widgets", 24.0, 344.0, 350.0, 362.0, tokens.text_secondary);
        if let Some(sess) = b.sessions.first() {
            let s_txt = format!("{} [{}] — {}", sess.agent_name, sess.status.label(), sess.current_task);
            self.draw_txt(&self.fmt_label, &s_txt, 24.0, 364.0, 560.0, 384.0, tokens.text_primary);
            self.draw_btn("Disconnect", 574.0, 362.0, 124.0, 23.0, false, tokens, SettingAction::BridgeDisconnectSession(sess.ui_id));
        } else {
            self.draw_txt(&self.fmt_label, "No active agent sessions", 24.0, 364.0, 360.0, 384.0, tokens.text_secondary);
        }

        if let Some(w) = b.widgets.first() {
            let w_txt = format!("Widget '{}' ({}) — {}", w.title, w.id, if w.visible { "Visible" } else { "Hidden" });
            self.draw_txt(&self.fmt_label, &w_txt, 24.0, 390.0, 490.0, 410.0, tokens.text_primary);
            self.draw_btn(if w.visible { "Hide" } else { "Show" }, 500.0, 388.0, 90.0, 23.0, w.visible, tokens, SettingAction::BridgeToggleWidget(w.id.clone()));
            self.draw_btn("Delete", 598.0, 388.0, 100.0, 23.0, false, tokens, SettingAction::BridgeDeleteWidget(w.id.clone()));
        } else {
            self.draw_txt(&self.fmt_label, "No custom widgets created", 24.0, 390.0, 360.0, 410.0, tokens.text_secondary);
        }

        self.draw_txt(&self.fmt_label, "Recent Tool Calls & Audit Log", 24.0, 418.0, 350.0, 436.0, tokens.text_secondary);
        if b.recent_audit.is_empty() {
            self.draw_txt(&self.fmt_label, "No tool calls recorded yet.", 24.0, 438.0, 500.0, 460.0, tokens.text_secondary);
        } else {
            for (i, entry) in b.recent_audit.iter().take(2).enumerate() {
                let line = format!("#{} [{}] {} -> {:?} ({} us)", entry.seq, entry.client_id, entry.tool, entry.outcome, entry.duration_us);
                let ry = 438.0 + i as f32 * 22.0;
                self.draw_txt(&self.fmt_label, &line, 24.0, ry, 700.0, ry + 20.0, tokens.text_primary);
            }
        }
    }

    unsafe fn render_installation(&mut self, tokens: &ThemeTokens) {
        use crate::core::version::BuildMetadata;
        use crate::installer::ai_clients::{client_config_path, generate_snippet_for_client, preferred_mcp_command, resolve_installed_cli_path};
        use crate::installer::manifest::InstallScope;
        use crate::installer::ops::RecommendedAction;

        let st = self.install_state.clone();
        let cur = BuildMetadata::current();

        let status_lbl = if st.installed {
            format!("Installed ({})", st.scope.label())
        } else {
            "Not Installed Globally".into()
        };
        let integrity_lbl = st
            .integrity
            .as_ref()
            .map(|r| if r.valid { "OK" } else { "Corrupted" })
            .unwrap_or("Pending");
        let path_lbl = if st.path_configured { "On PATH" } else { "Not on PATH" };
        let mcp_lbl = if st.installed && st.cli_dir.join("xflot.exe").exists() {
            "MCP Ready"
        } else if resolve_installed_cli_path().is_some() {
            "MCP Ready"
        } else {
            "MCP Pending"
        };
        let line1 = format!(
            "Status: {} · Integrity: {} · Startup: {} · CLI: {} · {}",
            status_lbl,
            integrity_lbl,
            if st.startup_registered { "Enabled" } else { "Off" },
            path_lbl,
            mcp_lbl
        );
        self.draw_txt(&self.fmt_label, &line1, 24.0, 92.0, 708.0, 108.0, tokens.text_primary);

        let inst_ver = st
            .installed_build
            .as_ref()
            .map(|b| format!("v{} (Build {})", b.semver, b.build_number))
            .unwrap_or_else(|| "None".into());
        let remote_lbl = if self.remote_update.downloading {
            let pct = self
                .remote_update
                .download_total
                .filter(|&t| t > 0)
                .map(|t| (self.remote_update.download_bytes * 100) / t)
                .unwrap_or(0);
            format!("Downloading {}%...", pct)
        } else if self.remote_update.checking {
            "Checking GitHub...".into()
        } else if let Some(ref sum) = self.remote_update.last_check {
            if sum.update_available {
                format!("Update {} [{}]", sum.remote.display_label(), sum.channel.label())
            } else {
                format!("Up to date ({})", sum.remote.display_label())
            }
        } else {
            "Not checked yet".into()
        };
        let line2 = format!(
            "Installed: {} · Running: v{} (Build {}) · GitHub: {}",
            inst_ver,
            cur.semver,
            cur.build_number,
            remote_lbl
        );
        self.draw_txt(&self.fmt_label, &line2, 24.0, 110.0, 708.0, 126.0, tokens.text_secondary);

        let line3 = format!("Location: {} · Channel: {}", st.install_dir.display(), self.cfg.update.channel.label());
        self.draw_txt(&self.fmt_label, &line3, 24.0, 128.0, 708.0, 144.0, tokens.text_secondary);

        // Row 1: Scope & install options
        self.draw_btn(
            "Current User (Recommended)",
            24.0, 148.0, 196.0, 23.0,
            self.install_scope == InstallScope::CurrentUser,
            tokens,
            SettingAction::InstSelectScope(InstallScope::CurrentUser),
        );
        self.draw_btn(
            "All Users (Program Files)",
            226.0, 148.0, 184.0, 23.0,
            self.install_scope == InstallScope::AllUsers,
            tokens,
            SettingAction::InstSelectScope(InstallScope::AllUsers),
        );
        self.draw_btn(
            if self.install_launch_after { "Launch After: On" } else { "Launch After: Off" },
            416.0, 148.0, 138.0, 23.0,
            self.install_launch_after,
            tokens,
            SettingAction::InstToggleLaunchAfter,
        );
        self.draw_btn(
            if self.install_desktop_shortcut { "Desktop Icon: On" } else { "Desktop Icon: Off" },
            560.0, 148.0, 142.0, 23.0,
            self.install_desktop_shortcut,
            tokens,
            SettingAction::InstToggleDesktopShortcut,
        );

        // Row 2: Primary dynamic remote & local lifecycle action bar
        let remote_avail = self
            .remote_update
            .last_check
            .as_ref()
            .map(|s| s.update_available)
            .unwrap_or(false);
        let ready_dl = self.remote_update.downloaded.is_some();
        if self.remote_update.downloading {
            self.draw_btn("Cancel Download", 24.0, 176.0, 134.0, 25.0, true, tokens, SettingAction::InstRemoteCancel);
        } else if remote_avail || ready_dl {
            let lbl = if ready_dl { "Install Downloaded" } else { "Download & Update" };
            self.draw_btn(lbl, 24.0, 176.0, 134.0, 25.0, true, tokens, SettingAction::InstRemoteDownloadOrInstall);
        } else {
            let primary_lbl = match st.recommended_action {
                RecommendedAction::Install => "Install Globally",
                RecommendedAction::Update => "Update Build",
                RecommendedAction::Repair => "Repair Install",
                RecommendedAction::SameBuild => "Reinstall Build",
                RecommendedAction::Downgrade => "Downgrade",
            };
            self.draw_btn(primary_lbl, 24.0, 176.0, 134.0, 25.0, true, tokens, SettingAction::InstInstallOrUpdate);
        }
        self.draw_btn(
            if self.remote_update.checking { "Checking..." } else { "Check Updates" },
            164.0, 176.0, 108.0, 25.0, false, tokens, SettingAction::InstCheckUpdates,
        );
        self.draw_btn(
            if self.show_release_notes { "Hide Notes" } else { "Release Notes" },
            278.0, 176.0, 102.0, 25.0, self.show_release_notes || remote_avail, tokens, SettingAction::InstToggleReleaseNotes,
        );
        self.draw_btn("Skip Ver", 386.0, 176.0, 74.0, 25.0, false, tokens, SettingAction::InstSkipRemoteVersion);
        self.draw_btn("Repair", 466.0, 176.0, 70.0, 25.0, false, tokens, SettingAction::InstRepair);
        self.draw_btn("Rollback", 542.0, 176.0, 78.0, 25.0, st.has_backup, tokens, SettingAction::InstRollback);
        self.draw_btn("Uninstall", 626.0, 176.0, 76.0, 25.0, false, tokens, SettingAction::InstUninstall);

        // Row 3: PATH, Folder, Diagnostics, Startup bar
        self.draw_btn("Add PATH", 24.0, 206.0, 96.0, 22.0, st.path_configured, tokens, SettingAction::InstAddPath);
        self.draw_btn("Rm PATH", 126.0, 206.0, 86.0, 22.0, false, tokens, SettingAction::InstRemovePath);
        self.draw_btn("Open Folder", 218.0, 206.0, 100.0, 22.0, false, tokens, SettingAction::InstOpenDir);
        self.draw_btn("Copy Path", 324.0, 206.0, 90.0, 22.0, false, tokens, SettingAction::InstCopyPath);
        self.draw_btn("Run Doctor", 420.0, 206.0, 96.0, 22.0, false, tokens, SettingAction::InstRunDoctor);
        self.draw_btn("Local Build", 522.0, 206.0, 88.0, 22.0, false, tokens, SettingAction::InstInstallLocalBuild);
        self.draw_btn(
            if st.startup_registered { "Startup: On" } else { "Startup: Off" },
            616.0, 206.0, 86.0, 22.0,
            st.startup_registered,
            tokens,
            SettingAction::InstToggleStartup,
        );

        // Row 4: Update Preferences
        self.draw_btn(
            &format!("Channel: {}", self.cfg.update.channel.label()),
            24.0, 233.0, 126.0, 22.0,
            self.cfg.update.channel == crate::core::config::ReleaseChannel::Dev,
            tokens,
            SettingAction::InstToggleUpdateChannel,
        );
        self.draw_btn(
            &format!("Freq: {}", self.cfg.update.check_frequency.label()),
            156.0, 233.0, 94.0, 22.0,
            false,
            tokens,
            SettingAction::InstCycleUpdateFreq,
        );
        self.draw_btn(
            if self.cfg.update.auto_check { "AutoCheck: On" } else { "AutoCheck: Off" },
            256.0, 233.0, 112.0, 22.0,
            self.cfg.update.auto_check,
            tokens,
            SettingAction::InstToggleAutoCheck,
        );
        self.draw_btn(
            if self.cfg.update.auto_download { "AutoDL: On" } else { "AutoDL: Off" },
            374.0, 233.0, 102.0, 22.0,
            self.cfg.update.auto_download,
            tokens,
            SettingAction::InstToggleAutoDownload,
        );
        self.draw_btn(
            if self.cfg.update.auto_install { "AutoInst: On" } else { "AutoInst: Off" },
            482.0, 233.0, 108.0, 22.0,
            self.cfg.update.auto_install,
            tokens,
            SettingAction::InstToggleAutoInstall,
        );
        self.draw_btn(
            if self.cfg.update.notify_available { "Notify: On" } else { "Notify: Off" },
            596.0, 233.0, 106.0, 22.0,
            self.cfg.update.notify_available,
            tokens,
            SettingAction::InstToggleNotifyAvailable,
        );

        let default_banner = if let Some(ref err) = self.remote_update.last_error {
            format!("Update check: {}", err)
        } else if let Some(ref dl) = self.remote_update.downloaded {
            format!("Verified package ready: {} ({})", dl.release.display_label(), dl.authenticity.label())
        } else if let Some(ref sum) = self.remote_update.last_check {
            if sum.update_available {
                format!(
                    "New {} update {}: verified SHA-256 {}",
                    sum.channel.label(),
                    sum.remote.display_label(),
                    sum.remote.expected_sha256.as_deref().map(|h| &h[..12.min(h.len())]).unwrap_or("digest")
                )
            } else {
                format!(
                    "Up to date on {} channel ({}) · User data preserved in %APPDATA%\\xflot.",
                    sum.channel.label(),
                    sum.remote.display_label()
                )
            }
        } else {
            "Notes, tasks, focus history, widgets, presets, settings, and AI permissions stay in %APPDATA%\\xflot.".into()
        };
        let banner = self.install_status_banner.clone().unwrap_or(default_banner);
        self.draw_txt(&self.fmt_label, &banner, 24.0, 259.0, 708.0, 277.0, tokens.accent);
        self.draw_txt(
            &self.fmt_label,
            "Update System Test — Successful",
            24.0, 484.0, 708.0, 502.0,
            tokens.accent,
        );

        if self.show_release_notes {
            self.draw_recessed_track(24.0, 284.0, 682.0, 198.0, 10.0);
            let (title, body) = if let Some(ref sum) = self.remote_update.last_check {
                (
                    format!(
                        "Release Notes — {} ({}) · {}",
                        sum.remote.release_name,
                        sum.remote.tag_name,
                        sum.remote.published_at
                    ),
                    if sum.remote.release_notes.trim().is_empty() {
                        format!("Build {} · {}", sum.remote.build.build_number, sum.remote.html_url)
                    } else {
                        sum.remote.release_notes.clone()
                    },
                )
            } else {
                (
                    format!("Current Release — v{} (Build {})", cur.semver, cur.build_number),
                    "Click 'Check Updates' to fetch the latest GitHub Release notes for your selected channel.".into(),
                )
            };
            self.draw_txt(&self.fmt_label, &title, 36.0, 294.0, 696.0, 314.0, tokens.text_primary);
            self.draw_txt(&self.fmt_label, &body.replace('\n', "   "), 36.0, 320.0, 696.0, 444.0, tokens.text_secondary);
            self.draw_btn("Back to AI Clients", 36.0, 450.0, 138.0, 24.0, false, tokens, SettingAction::InstToggleReleaseNotes);
            if remote_avail {
                self.draw_btn("Download & Update", 182.0, 450.0, 146.0, 24.0, true, tokens, SettingAction::InstRemoteDownloadOrInstall);
            }
            return;
        }

        // AI Client Integration Detector & Manager
        self.draw_txt(
            &self.fmt_label,
            "AI Client Integration (Detected Clients · Existing MCP Servers Preserved)",
            24.0, 282.0, 708.0, 298.0, tokens.text_primary,
        );

        let clients = st.ai_clients;
        let sel = self.selected_ai_client_idx.min(clients.len().saturating_sub(1));
        for (i, cl) in clients.iter().take(5).enumerate() {
            let cx = 24.0 + i as f32 * 136.0;
            let short = match cl.kind {
                crate::installer::ai_clients::AiClientKind::Antigravity => "Antigravity",
                crate::installer::ai_clients::AiClientKind::Codex => "Codex",
                crate::installer::ai_clients::AiClientKind::OpenCode => "OpenCode",
                crate::installer::ai_clients::AiClientKind::ClaudeCode => "Claude Code",
                crate::installer::ai_clients::AiClientKind::VsCode => "VS Code",
            };
            let badge = if cl.xflot_configured {
                format!("{} (MCP)", short)
            } else if cl.client_installed {
                format!("{} *", short)
            } else {
                short.to_string()
            };
            self.draw_btn(&badge, cx, 302.0, 130.0, 24.0, i == sel, tokens, SettingAction::InstSelectAiClient(i));
        }

        if let Some(cl) = clients.get(sel) {
            let cfg_p = client_config_path(cl.kind);
            let cmd_str = preferred_mcp_command(st.path_configured, resolve_installed_cli_path().as_deref());
            let info1 = format!(
                "{} — {} | Config: {}",
                cl.kind.label(),
                cl.status_summary,
                cfg_p.display()
            );
            let info2 = format!(
                "Configured Cmd: {} | MCP Launch: {} mcp serve --client {}",
                cl.command_configured.as_deref().unwrap_or("Not yet linked"),
                cmd_str,
                cl.kind.id()
            );
            self.draw_txt(&self.fmt_label, &info1, 24.0, 332.0, 708.0, 348.0, tokens.text_primary);
            self.draw_txt(&self.fmt_label, &info2, 24.0, 350.0, 708.0, 366.0, tokens.text_secondary);

            self.draw_btn(
                if self.ai_config_authorized { "[x] Authorized Edit" } else { "[ ] Authorize Edit" },
                24.0, 372.0, 134.0, 24.0,
                self.ai_config_authorized,
                tokens,
                SettingAction::InstToggleAuthorizeConfigEdit,
            );
            self.draw_btn("Configure", 164.0, 372.0, 90.0, 24.0, cl.xflot_configured, tokens, SettingAction::InstConfigureAiClient);
            self.draw_btn("Copy Config", 260.0, 372.0, 96.0, 24.0, false, tokens, SettingAction::InstCopyMcpConfig);
            self.draw_btn("Test MCP", 362.0, 372.0, 86.0, 24.0, false, tokens, SettingAction::InstTestAiClient);
            self.draw_btn("Repair", 454.0, 372.0, 72.0, 24.0, false, tokens, SettingAction::InstRepairAiClient);
            self.draw_btn("Disconnect", 532.0, 372.0, 86.0, 24.0, false, tokens, SettingAction::InstDisconnectAiClient);
            self.draw_btn("Open File", 624.0, 372.0, 78.0, 24.0, false, tokens, SettingAction::InstOpenAiConfigFile);

            let preview = generate_snippet_for_client(cl.kind, &cmd_str).replace('\n', "  ");
            self.draw_txt(&self.fmt_label, &preview, 24.0, 404.0, 706.0, 480.0, tokens.text_secondary);
        }
    }

    unsafe fn draw_recessed_track(&self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        self.brush.SetColor(&rgba(255, 255, 255, 0.045));
        self.dev.d2d_context.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: r,
                radiusY: r,
            },
            &self.brush,
        );
    }

    unsafe fn draw_txt(
        &self,
        fmt: &IDWriteTextFormat,
        text: &str,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        col: D2D1_COLOR_F,
    ) {
        self.brush.SetColor(&col);
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.dev.d2d_context.DrawText(
            &wide,
            fmt,
            &D2D_RECT_F {
                left: l,
                top: t,
                right: r,
                bottom: b,
            },
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    unsafe fn draw_btn(
        &mut self,
        label: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        active: bool,
        tokens: &ThemeTokens,
        action: SettingAction,
    ) {
        self.brush.SetColor(&if active {
            tokens.accent_soft
        } else {
            tokens.pill_ctrl_bg
        });
        self.dev.d2d_context.FillRoundedRectangle(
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
        self.draw_txt(
            &self.fmt_btn,
            label,
            x + 4.0,
            y,
            x + w - 4.0,
            y + h,
            if active {
                tokens.text_primary
            } else {
                tokens.text_secondary
            },
        );
        self.btns.push(SettingBtn { x, y, w, h, action });
    }

    fn handle_click(&mut self, px: f32, py: f32) {
        let found = self
            .btns
            .iter()
            .find(|b| px >= b.x && px <= b.x + b.w && py >= b.y && py <= b.y + b.h)
            .map(|b| (b.x, b.y, b.w, b.h, b.action.clone()));

        let Some((bx, by, bw, bh, act)) = found else { return };
        let rm = self.cfg.reduced_motion;
        let spd = self.cfg.animation_speed;

        match act {
            SettingAction::Category(c) => {
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 15.0 };
                self.cat_portal.select(c as usize, rect, rm, spd);
                self.category = c;
                self.render();
                return;
            }
            SettingAction::Preset(p) => {
                self.cfg.apply_preset(p);
                let rm_now = self.cfg.reduced_motion;
                let spd_now = self.cfg.animation_speed;
                let idx = Preset::all().iter().position(|x| *x == p).unwrap_or(0);
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 14.0 };
                self.preset_portal.select(idx, rect, rm_now, spd_now);
                let bg_idx = bg_index(self.cfg.background_style);
                let sw = 206.0;
                self.bg_portal.select(
                    bg_idx,
                    IndicatorRect {
                        x: 24.0 + bg_idx as f32 * (sw + 7.0),
                        y: 208.0,
                        w: sw,
                        h: 28.0,
                        radius: 14.0,
                    },
                    rm_now,
                    spd_now,
                );
            }
            SettingAction::BgStyle(bg) => {
                let idx = bg_index(bg);
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 14.0 };
                self.bg_portal.select(idx, rect, rm, spd);
                self.cfg.background_style = bg;
            }
            SettingAction::HoverBeh(hb) => {
                let idx = hover_index(hb);
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 14.0 };
                self.hover_portal.select(idx, rect, rm, spd);
                self.cfg.hover_behavior = hb;
            }
            SettingAction::ClickBeh(cb) => {
                let idx = click_index(cb);
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 14.0 };
                self.click_portal.select(idx, rect, rm, spd);
                self.cfg.click_behavior = cb;
            }
            SettingAction::HoverReveal(rv) => {
                let idx = reveal_index(rv);
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 14.0 };
                self.reveal_portal.select(idx, rect, rm, spd);
                self.cfg.auto_hide.hover_target = rv;
            }
            SettingAction::SetHubToolPersistence(mode) => {
                self.cfg.hub.tool_persistence = mode;
            }
            SettingAction::SetScreenshotVisibility(mode) => {
                self.cfg.screenshot_visibility = mode;
            }
            SettingAction::ToggleScreenshotLiveToast => {
                self.cfg.smart.toggles.screenshot = !self.cfg.smart.toggles.screenshot;
            }
            SettingAction::ToggleReducedMotion => self.cfg.reduced_motion = !self.cfg.reduced_motion,
            SettingAction::ToggleUltraLow => self.cfg.ultra_low_resource = !self.cfg.ultra_low_resource,
            SettingAction::ToggleAutoHide => self.cfg.auto_hide_fullscreen = !self.cfg.auto_hide_fullscreen,
            SettingAction::ToggleAutoCollapse => self.cfg.auto_collapse_on_leave = !self.cfg.auto_collapse_on_leave,
            SettingAction::ToggleAutoHideApp => self.cfg.auto_hide.enabled = !self.cfg.auto_hide.enabled,
            SettingAction::ToggleAlwaysOnTop => self.cfg.always_on_top = !self.cfg.always_on_top,
            SettingAction::TogglePeekVisible => self.cfg.auto_hide.peek_visible = !self.cfg.auto_hide.peek_visible,
            SettingAction::ToggleGamingMode => self.cfg.gaming_mode_enabled = !self.cfg.gaming_mode_enabled,
            SettingAction::StepPeekWidth(d) => {
                self.cfg.auto_hide.peek_width = (self.cfg.auto_hide.peek_width + d).clamp(40.0, 160.0);
            }
            SettingAction::StepPeekHeight(d) => {
                self.cfg.auto_hide.peek_height = (self.cfg.auto_hide.peek_height + d).clamp(4.0, 12.0);
            }
            SettingAction::StepHoverDelayMs(d) => {
                self.cfg.auto_hide.hover_delay_ms = (self.cfg.auto_hide.hover_delay_ms as i64 + d).clamp(0, 600) as u64;
            }
            SettingAction::StepHideDelayMs(d) => {
                self.cfg.auto_hide.hide_delay_ms = (self.cfg.auto_hide.hide_delay_ms as i64 + d).clamp(200, 5000) as u64;
                self.cfg.auto_collapse_delay_ms = self.cfg.auto_hide.hide_delay_ms;
            }
            SettingAction::ToggleStartup => {
                self.cfg.launch_at_startup = !self.cfg.launch_at_startup;
                set_launch_at_startup(self.cfg.launch_at_startup);
            }
            SettingAction::ToggleModMedia => self.cfg.modules.media = !self.cfg.modules.media,
            SettingAction::ToggleModSysMon => self.cfg.modules.sysmon = !self.cfg.modules.sysmon,
            SettingAction::ToggleModSysEvents => self.cfg.modules.sys_events = !self.cfg.modules.sys_events,
            SettingAction::ToggleModProductivity => self.cfg.modules.productivity = !self.cfg.modules.productivity,
            SettingAction::ToggleModFileTray => self.cfg.modules.file_tray = !self.cfg.modules.file_tray,
            SettingAction::SetSysMonPerfMode(pm) => {
                let rect = IndicatorRect { x: bx, y: by, w: bw, h: bh, radius: 13.0 };
                self.sysmon_perf_portal.select(pm.index(), rect, rm, spd);
                self.cfg.sysmon.perf_mode = pm;
            }
            SettingAction::ToggleSysMonCompact => {
                self.cfg.sysmon.compact_enabled = !self.cfg.sysmon.compact_enabled;
            }
            SettingAction::ToggleSysMonOverride => {
                self.cfg.sysmon.compact_override_priority = !self.cfg.sysmon.compact_override_priority;
            }
            SettingAction::ToggleSysMonCompactMetric(m) => {
                if let Some(pos) = self.cfg.sysmon.compact_metrics.iter().position(|x| *x == m) {
                    if self.cfg.sysmon.compact_metrics.len() > 1 {
                        self.cfg.sysmon.compact_metrics.remove(pos);
                    }
                } else {
                    if self.cfg.sysmon.compact_metrics.len() >= 3 {
                        self.cfg.sysmon.compact_metrics.remove(0);
                    }
                    self.cfg.sysmon.compact_metrics.push(m);
                }
            }
            SettingAction::StepWarnTemp(d) => {
                self.cfg.sysmon.warn_temp_c = (self.cfg.sysmon.warn_temp_c + d).clamp(55.0, self.cfg.sysmon.crit_temp_c - 4.0);
            }
            SettingAction::StepCritTemp(d) => {
                self.cfg.sysmon.crit_temp_c = (self.cfg.sysmon.crit_temp_c + d).clamp(self.cfg.sysmon.warn_temp_c + 4.0, 110.0);
            }
            SettingAction::ToggleThermalAlerts => {
                self.cfg.sysmon.thermal_alerts = !self.cfg.sysmon.thermal_alerts;
            }
            SettingAction::ToggleSysCard(c) => {
                self.cfg.sysmon.toggle_card(c);
            }
            SettingAction::MoveSysCard(c, d) => {
                self.cfg.sysmon.move_card(c, d);
            }
            SettingAction::RestoreSysCards => {
                self.cfg.sysmon.restore_default_cards();
            }
            SettingAction::StepFocusMins(d) => {
                self.cfg.focus.focus_minutes = (self.cfg.focus.focus_minutes as i32 + d).clamp(1, 120) as u32;
            }
            SettingAction::StepShortBreakMins(d) => {
                self.cfg.focus.short_break_minutes = (self.cfg.focus.short_break_minutes as i32 + d).clamp(1, 60) as u32;
            }
            SettingAction::StepLongBreakMins(d) => {
                self.cfg.focus.long_break_minutes = (self.cfg.focus.long_break_minutes as i32 + d).clamp(1, 60) as u32;
            }
            SettingAction::ToggleFocusAutoBreak => {
                self.cfg.focus.auto_start_breaks = !self.cfg.focus.auto_start_breaks;
            }
            SettingAction::ToggleFocusDnd => {
                self.cfg.focus.enable_dnd_during_focus = !self.cfg.focus.enable_dnd_during_focus;
            }
            SettingAction::ToggleFocusSleepPolicy => {
                self.cfg.focus.sleep_policy = match self.cfg.focus.sleep_policy {
                    crate::core::config::FocusSleepPolicy::ContinueDuringSleep => {
                        crate::core::config::FocusSleepPolicy::PauseOnSleep
                    }
                    crate::core::config::FocusSleepPolicy::PauseOnSleep => {
                        crate::core::config::FocusSleepPolicy::ContinueDuringSleep
                    }
                };
            }
            SettingAction::StepMediaExpiry(dir) => {
                const STEPS: [u64; 6] = [0, 60, 300, 900, 1800, 3600];
                let cur = self.cfg.media.inactive_expiry_secs;
                let idx = STEPS
                    .iter()
                    .position(|&s| s >= cur)
                    .unwrap_or(STEPS.len() - 1);
                let next_idx = if dir > 0 {
                    (idx + 1).min(STEPS.len() - 1)
                } else {
                    idx.saturating_sub(1)
                };
                self.cfg.media.inactive_expiry_secs = STEPS[next_idx];
            }
            SettingAction::ToggleExcludeActiveMedia => {
                if let Some((ref aumid, ref label)) = self.active_media {
                    if self.cfg.media.is_excluded(aumid, label) {
                        let a_low = aumid.trim().to_ascii_lowercase();
                        let l_low = label.trim().to_ascii_lowercase();
                        self.cfg.media.excluded_apps.retain(|pat| {
                            let p = pat.trim().to_ascii_lowercase();
                            p.is_empty() || (!a_low.contains(&p) && !l_low.contains(&p))
                        });
                    } else {
                        let token = if !label.trim().is_empty() {
                            label.trim().to_string()
                        } else {
                            aumid.trim().to_string()
                        };
                        if !token.is_empty() {
                            self.cfg.media.excluded_apps.push(token);
                        }
                    }
                }
            }
            SettingAction::RemoveMediaExclude(i) => {
                if i < self.cfg.media.excluded_apps.len() {
                    self.cfg.media.excluded_apps.remove(i);
                }
            }
            SettingAction::ClearMediaExcludes => {
                self.cfg.media.excluded_apps.clear();
            }
            SettingAction::RequestNotifAccess => {
                self.cfg.smart.notifications.access_requested = true;
            }
            SettingAction::ToggleNotifEnabled => {
                self.cfg.smart.notifications.enabled = !self.cfg.smart.notifications.enabled;
            }
            SettingAction::CycleNotifPrivacy => {
                self.cfg.smart.notifications.privacy_mode =
                    self.cfg.smart.notifications.privacy_mode.next();
            }
            SettingAction::ToggleNotifGrouping => {
                self.cfg.smart.notifications.grouping_by_app =
                    !self.cfg.smart.notifications.grouping_by_app;
            }
            SettingAction::ToggleNotifDnd => {
                self.cfg.smart.notifications.respect_windows_dnd =
                    !self.cfg.smart.notifications.respect_windows_dnd;
            }
            SettingAction::ToggleNotifFocusSuppress => {
                self.cfg.smart.notifications.suppress_during_focus =
                    !self.cfg.smart.notifications.suppress_during_focus;
            }
            SettingAction::ToggleNotifHistory => {
                self.cfg.smart.notifications.history_enabled =
                    !self.cfg.smart.notifications.history_enabled;
            }
            SettingAction::ToggleNotifSound => {
                self.cfg.smart.notifications.sound_enabled =
                    !self.cfg.smart.notifications.sound_enabled;
            }
            SettingAction::CycleFullscreenPolicy => {
                self.cfg.smart.fullscreen_policy = self.cfg.smart.fullscreen_policy.next();
            }
            SettingAction::CyclePriorityPreset => {
                let next = self.cfg.smart.priority_preset.next();
                self.cfg.smart.priority_preset = next;
                self.cfg.smart.priority_order = next.order();
            }
            SettingAction::ToggleRestorePeek => {
                self.cfg.smart.restore_peek_after_activity =
                    !self.cfg.smart.restore_peek_after_activity;
            }
            SettingAction::ToggleSmartKind(key) => {
                let t = &mut self.cfg.smart.toggles;
                match key {
                    "volume" => t.volume = !t.volume,
                    "brightness" => t.brightness = !t.brightness,
                    "mute" => {
                        let next = !(t.mute && t.mic_mute);
                        t.mute = next;
                        t.mic_mute = next;
                    }
                    "charging" => t.battery_charging = !t.battery_charging,
                    "lowbat" => t.low_battery_warning = !t.low_battery_warning,
                    "bt" => t.bluetooth = !t.bluetooth,
                    "audiodev" => t.audio_device = !t.audio_device,
                    "net" => {
                        let next = !(t.network && t.internet);
                        t.network = next;
                        t.internet = next;
                    }
                    "usb" => t.usb = !t.usb,
                    "locks" => t.key_locks = !t.key_locks,
                    "privacy" => t.camera_mic_privacy = !t.camera_mic_privacy,
                    "dlshot" => {
                        let next = !(t.downloads && t.screenshot);
                        t.downloads = next;
                        t.file_transfers = next;
                        t.screenshot = next;
                    }
                    _ => {}
                }
            }
            SettingAction::StepSmartDur(slot, delta_ms) => {
                let d = &mut self.cfg.smart.durations;
                if slot == 0 {
                    d.volume_brightness_ms =
                        (d.volume_brightness_ms as i64 + delta_ms).clamp(800, 6000) as u64;
                } else {
                    d.warnings_notifications_ms =
                        (d.warnings_notifications_ms as i64 + delta_ms).clamp(1500, 12000) as u64;
                }
            }
            SettingAction::StepOpacity(d) => self.cfg.opacity = (self.cfg.opacity + d).clamp(0.15, 1.0),
            SettingAction::StepOffsetY(d) => self.cfg.offset_y = (self.cfg.offset_y + d).clamp(0.0, 60.0),
            SettingAction::StepSpeed(d) => self.cfg.animation_speed = (self.cfg.animation_speed + d).clamp(0.5, 2.0),
            SettingAction::CycleMonitor => {
                let mons = enumerate_monitors();
                if mons.is_empty() {
                    self.cfg.monitor_index = None;
                } else {
                    self.cfg.monitor_index = match self.cfg.monitor_index {
                        None => Some(0),
                        Some(i) if i + 1 < mons.len() => Some(i + 1),
                        _ => None,
                    };
                }
            }
            SettingAction::ToggleNavLabels => {
                self.cfg.hub.nav_display_mode = match self.cfg.hub.nav_display_mode {
                    crate::core::config::NavDisplayMode::IconsOnly => {
                        crate::core::config::NavDisplayMode::IconsAndText
                    }
                    crate::core::config::NavDisplayMode::IconsAndText => {
                        crate::core::config::NavDisplayMode::IconsOnly
                    }
                };
            }
            SettingAction::ToggleHubHotkey => {
                self.cfg.hub.search_hotkey_enabled = !self.cfg.hub.search_hotkey_enabled;
            }
            SettingAction::ResetHubTools => {
                self.cfg.hub.restore_default();
            }
            SettingAction::StudioSelectTarget(is_tb) => {
                self.studio_target_taskbar = is_tb;
                self.render();
                return;
            }
            SettingAction::StudioSetPattern(pat) => {
                self.studio_pattern = pat;
                self.render();
                return;
            }
            SettingAction::ToggleDebugRawBackdrop => {
                self.cfg.debug_show_raw_backdrop = !self.cfg.debug_show_raw_backdrop;
            }
            SettingAction::StudioSyncBoth => {
                if self.studio_target_taskbar {
                    let g = self.cfg.island_glass.geometry_style;
                    self.cfg.island_glass = self.cfg.taskbar_glass.clone();
                    self.cfg.island_glass.geometry_style = g;
                } else {
                    let g = self.cfg.taskbar_glass.geometry_style;
                    self.cfg.taskbar_glass = self.cfg.island_glass.clone();
                    self.cfg.taskbar_glass.geometry_style = g;
                }
            }
            SettingAction::SetGlassQuality(qm) => self.cfg.glass_quality = qm,
            SettingAction::ApplyGlassPreset(p) => {
                if self.studio_target_taskbar {
                    self.cfg.taskbar_glass.apply_preset(p);
                } else {
                    self.cfg.island_glass.apply_preset(p);
                }
            }
            SettingAction::SetGlassGeometry(gs) => {
                if self.category == SettingsCategory::Taskbar || self.studio_target_taskbar {
                    self.cfg.taskbar_glass.geometry_style = gs;
                } else {
                    self.cfg.island_glass.geometry_style = gs;
                }
            }
            SettingAction::ToggleGlassAdaptiveContrast => {
                let p = if self.studio_target_taskbar {
                    &mut self.cfg.taskbar_glass
                } else {
                    &mut self.cfg.island_glass
                };
                p.adaptive_contrast = !p.adaptive_contrast;
            }
            SettingAction::SetGlassTint(rgb) => {
                let p = if self.studio_target_taskbar {
                    &mut self.cfg.taskbar_glass
                } else {
                    &mut self.cfg.island_glass
                };
                p.tint_color = rgb;
            }
            SettingAction::StepGlassProp(id, d) => {
                let p = if self.studio_target_taskbar {
                    &mut self.cfg.taskbar_glass
                } else {
                    &mut self.cfg.island_glass
                };
                match id {
                    0 => p.blur_radius += d,
                    1 => p.refraction_intensity += d,
                    2 => p.transparency += d,
                    3 => p.tint_strength += d,
                    4 => p.reflection_intensity += d,
                    5 => p.chromatic_dispersion += d,
                    6 => p.edge_thickness += d,
                    7 => p.shadow_intensity += d,
                    8 => p.corner_curvature += d,
                    10 => p.specular_intensity += d,
                    11 => p.foreground_opacity += d,
                    _ => p.animation_speed += d,
                }
                p.clamp();
            }
            SettingAction::SetTaskbarMode(mode) => self.cfg.taskbar.mode = mode,
            SettingAction::RestoreOriginalTaskbar => {
                crate::integration::taskbar_shell::emergency_restore_shell_taskbar();
                self.cfg.taskbar.mode = crate::core::config::TaskbarOperatingMode::Companion;
            }
            SettingAction::SetTaskbarVisibility(v) => self.cfg.taskbar.visibility = v,
            SettingAction::SetTaskbarAlign(a) => self.cfg.taskbar.alignment = a,
            SettingAction::StepTaskbarMetric(id, d) => match id {
                0 => self.cfg.taskbar.height_px = (self.cfg.taskbar.height_px + d).clamp(40.0, 68.0),
                1 => self.cfg.taskbar.icon_size_px = (self.cfg.taskbar.icon_size_px + d).clamp(22.0, 38.0),
                _ => self.cfg.taskbar.icon_spacing_px = (self.cfg.taskbar.icon_spacing_px + d).clamp(4.0, 18.0),
            },
            SettingAction::ToggleTaskbarOpt(id) => match id {
                0 => self.cfg.taskbar.dock_magnification = !self.cfg.taskbar.dock_magnification,
                1 => self.cfg.taskbar.hover_previews = !self.cfg.taskbar.hover_previews,
                2 => self.cfg.taskbar.show_running_indicators = !self.cfg.taskbar.show_running_indicators,
                3 => self.cfg.taskbar.show_window_count = !self.cfg.taskbar.show_window_count,
                _ => self.cfg.taskbar.auto_hide_fullscreen = !self.cfg.taskbar.auto_hide_fullscreen,
            },
            SettingAction::ToggleTaskbarWidget(id) => {
                let w = &mut self.cfg.taskbar.widgets;
                match id {
                    0 => w.start_button = !w.start_button,
                    1 => w.media = !w.media,
                    2 => w.focus = !w.focus,
                    3 => {
                        let next = !w.battery;
                        w.battery = next;
                        w.volume = next;
                        w.network = next;
                        w.bluetooth = next;
                        w.brightness = next;
                    }
                    4 => w.notifications = !w.notifications,
                    5 => w.clock = !w.clock,
                    _ => w.show_desktop = !w.show_desktop,
                }
            }
            SettingAction::BridgeToggleEnabled => {
                self.cfg.ai_bridge.enabled = !self.cfg.ai_bridge.enabled;
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::ToggleEnabled,
                ));
            }
            SettingAction::BridgeToggleHttp => {
                self.cfg.ai_bridge.http_enabled = !self.cfg.ai_bridge.http_enabled;
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::ToggleHttpEnabled,
                ));
            }
            SettingAction::BridgeCopyClientConfig(client) => {
                let cli_exe = self
                    .bridge_snap
                    .cli_path
                    .as_deref()
                    .unwrap_or("xflot-cli.exe");
                let snippet = crate::bridge::generate_client_config_snippet(client, Some(cli_exe));
                let _ = crate::modules::hub::clipboard::write_text_to_clipboard(&snippet);
                self.bridge_status_banner = Some(format!("Copied {} MCP config to clipboard", client));
                self.render();
                return;
            }
            SettingAction::BridgeSelectClient(idx) => {
                self.selected_bridge_client_idx = idx;
                self.render();
                return;
            }
            SettingAction::BridgeGrantWorkspace(cid) => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::GrantWorkspace(cid),
                ));
                self.render();
                return;
            }
            SettingAction::BridgeTogglePerm(cid, perm) => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::TogglePermission(cid, perm),
                ));
                self.render();
                return;
            }
            SettingAction::BridgeRevokeClient(cid) => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::RevokeClient(cid),
                ));
                self.render();
                return;
            }
            SettingAction::BridgeDisconnectSession(ui_id) => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::DisconnectSession(ui_id),
                ));
                self.render();
                return;
            }
            SettingAction::BridgeToggleWidget(id) => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::ToggleWidgetVisible(id),
                ));
                self.render();
                return;
            }
            SettingAction::BridgeDeleteWidget(id) => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::DeleteWidget(id),
                ));
                self.render();
                return;
            }
            SettingAction::BridgeResetPerms => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::ResetAllPermissions,
                ));
                self.bridge_status_banner = Some("Reset all AI Bridge client permissions".to_string());
                self.render();
                return;
            }
            SettingAction::BridgeClearAudit => {
                self.bus.push(crate::core::events::AppEvent::BridgeUiCommand(
                    crate::core::events::BridgeUiAction::ClearAuditLog,
                ));
                self.bridge_status_banner = Some("Cleared AI Bridge audit log".to_string());
                self.render();
                return;
            }
            SettingAction::InstSelectScope(sc) => {
                self.install_scope = sc;
                self.render();
                return;
            }
            SettingAction::InstToggleLaunchAfter => {
                self.install_launch_after = !self.install_launch_after;
                self.render();
                return;
            }
            SettingAction::InstToggleDesktopShortcut => {
                self.install_desktop_shortcut = !self.install_desktop_shortcut;
                self.render();
                return;
            }
            SettingAction::InstCheckUpdates => {
                self.install_state = crate::installer::detect_installation_state(None, None);
                self.install_status_banner = Some(format!(
                    "Checking GitHub Releases ({})...",
                    self.cfg.update.channel.label()
                ));
                self.bus.push(AppEvent::TriggerRemoteUpdateCheck { manual: true });
                self.render();
                return;
            }
            SettingAction::InstRemoteDownloadOrInstall => {
                if self.remote_update.downloaded.is_some() {
                    self.install_status_banner = Some("Launching verified external updater...".into());
                    self.bus.push(AppEvent::TriggerRemoteUpdateInstall);
                } else {
                    self.install_status_banner = Some("Downloading & verifying installer package...".into());
                    self.bus.push(AppEvent::TriggerRemoteUpdateDownload { install_after: true });
                }
                self.render();
                return;
            }
            SettingAction::InstRemoteCancel => {
                self.bus.push(AppEvent::TriggerRemoteUpdateCancel);
                self.install_status_banner = Some("Download cancelled.".into());
                self.render();
                return;
            }
            SettingAction::InstSkipRemoteVersion => {
                if let Some(ref sum) = self.remote_update.last_check {
                    let vk = sum.remote.version_key();
                    self.cfg.update.skipped_version = Some(vk.clone());
                    let _ = self.cfg.save();
                    self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                    self.install_status_banner = Some(format!("Skipped version {} (manual Check Updates still lists it).", vk));
                } else {
                    self.install_status_banner = Some("No remote version checked yet to skip.".into());
                }
                self.render();
                return;
            }
            SettingAction::InstToggleReleaseNotes => {
                self.show_release_notes = !self.show_release_notes;
                self.render();
                return;
            }
            SettingAction::InstToggleUpdateChannel => {
                self.cfg.update.channel = self.cfg.update.channel.toggle();
                self.cfg.update.cached_etag = None;
                let _ = self.cfg.save();
                self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                self.install_status_banner = Some(format!(
                    "Switched update channel to {} — checking releases...",
                    self.cfg.update.channel.label()
                ));
                self.bus.push(AppEvent::TriggerRemoteUpdateCheck { manual: true });
                self.render();
                return;
            }
            SettingAction::InstCycleUpdateFreq => {
                self.cfg.update.check_frequency = self.cfg.update.check_frequency.next();
                let _ = self.cfg.save();
                self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                self.install_status_banner = Some(format!(
                    "Update check frequency: {}",
                    self.cfg.update.check_frequency.label()
                ));
                self.render();
                return;
            }
            SettingAction::InstToggleAutoCheck => {
                self.cfg.update.auto_check = !self.cfg.update.auto_check;
                let _ = self.cfg.save();
                self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                self.render();
                return;
            }
            SettingAction::InstToggleAutoDownload => {
                self.cfg.update.auto_download = !self.cfg.update.auto_download;
                let _ = self.cfg.save();
                self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                self.render();
                return;
            }
            SettingAction::InstToggleAutoInstall => {
                self.cfg.update.auto_install = !self.cfg.update.auto_install;
                let _ = self.cfg.save();
                self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                self.render();
                return;
            }
            SettingAction::InstToggleNotifyAvailable => {
                self.cfg.update.notify_available = !self.cfg.update.notify_available;
                let _ = self.cfg.save();
                self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
                self.render();
                return;
            }
            SettingAction::InstInstallOrUpdate | SettingAction::InstInstallLocalBuild => {
                self.trigger_settings_install_or_update(false);
                self.render();
                return;
            }
            SettingAction::InstRepair => {
                self.trigger_settings_install_or_update(true);
                self.render();
                return;
            }
            SettingAction::InstRollback => {
                let dir = self.install_state.install_dir.clone();
                let running_here = std::env::current_exe()
                    .ok()
                    .map(|p| {
                        crate::installer::windows_env::normalize_dir_for_cmp(&p.to_string_lossy())
                            == crate::installer::windows_env::normalize_dir_for_cmp(&dir.join("xflot.exe").to_string_lossy())
                    })
                    .unwrap_or(false);
                if running_here {
                    let cli = dir.join("bin").join("xflot.exe");
                    let _ = crate::installer::windows_env::launch_detached(&cli, &["rollback"], &dir, true);
                    self.install_status_banner = Some("Launching external rollback worker — xflot will restart cleanly.".into());
                    self.bus.push(AppEvent::Quit);
                } else {
                    match crate::installer::rollback_to_previous(&dir, true, false, &mut |_| {}) {
                        Ok(b) => {
                            self.install_state = crate::installer::detect_installation_state(None, None);
                            self.install_status_banner = Some(format!("Rolled back cleanly to {}", b.display_version_build()));
                        }
                        Err(e) => {
                            self.install_status_banner = Some(format!("Rollback: {}", e));
                        }
                    }
                }
                self.render();
                return;
            }
            SettingAction::InstUninstall => {
                let dir = self.install_state.install_dir.clone();
                let sc = self.install_state.scope;
                let setup_cand = dir.join("xflot-uninstall.exe");
                if setup_cand.is_file() {
                    let _ = crate::installer::windows_env::launch_detached(&setup_cand, &["--uninstall"], &dir, false);
                    self.install_status_banner = Some("Launched xflot Uninstaller (user data preserved by default).".into());
                } else {
                    match crate::installer::uninstall_installation(sc, &dir, false, true, false, &mut |_| {}) {
                        Ok(_) => {
                            self.install_state = crate::installer::detect_installation_state(None, None);
                            self.install_status_banner = Some("Uninstalled binaries & CLI PATH; user data preserved in %APPDATA%\\xflot.".into());
                        }
                        Err(e) => self.install_status_banner = Some(format!("Uninstall failed: {}", e)),
                    }
                }
                self.render();
                return;
            }
            SettingAction::InstAddPath => {
                let cli_dir = self.install_state.cli_dir.clone();
                match crate::installer::windows_env::add_cli_to_registry_path(self.install_scope, &cli_dir) {
                    Ok(res) => {
                        self.install_state = crate::installer::detect_installation_state(None, None);
                        self.install_status_banner = Some(if res.changed {
                            format!("Added {} to PATH (WM_SETTINGCHANGE sent — restart open terminals).", cli_dir.display())
                        } else {
                            "CLI directory is already on PATH.".into()
                        });
                    }
                    Err(e) => self.install_status_banner = Some(format!("PATH error: {}", e)),
                }
                self.render();
                return;
            }
            SettingAction::InstRemovePath => {
                let cli_dir = self.install_state.cli_dir.clone();
                let r1 = crate::installer::windows_env::remove_cli_from_registry_path(crate::installer::manifest::InstallScope::CurrentUser, &cli_dir);
                let _ = crate::installer::windows_env::remove_cli_from_registry_path(crate::installer::manifest::InstallScope::AllUsers, &cli_dir);
                self.install_state = crate::installer::detect_installation_state(None, None);
                self.install_status_banner = match r1 {
                    Ok(_) => Some("Removed xflot CLI entry from PATH (other entries preserved).".into()),
                    Err(e) => Some(format!("Remove PATH error: {}", e)),
                };
                self.render();
                return;
            }
            SettingAction::InstOpenDir => {
                crate::installer::windows_env::open_in_shell(&self.install_state.install_dir);
                return;
            }
            SettingAction::InstCopyPath => {
                let p = self.install_state.install_dir.to_string_lossy().to_string();
                let _ = crate::modules::hub::clipboard::write_text_to_clipboard(&p);
                self.install_status_banner = Some(format!("Copied: {}", p));
                self.render();
                return;
            }
            SettingAction::InstRunDoctor => {
                let rep = crate::installer::doctor::run_doctor();
                let pass = rep.checks.iter().filter(|c| c.status == crate::installer::doctor::CheckSeverity::Pass).count();
                let warn = rep.checks.iter().filter(|c| c.status == crate::installer::doctor::CheckSeverity::Warn).count();
                let fail = rep.checks.iter().filter(|c| c.status == crate::installer::doctor::CheckSeverity::Fail).count();
                self.install_state = crate::installer::detect_installation_state(None, None);
                self.install_status_banner = Some(format!(
                    "Doctor: {} pass, {} warn, {} fail — {}",
                    pass, warn, fail,
                    if rep.healthy { "Healthy" } else { "Run Repair or `xflot doctor` for details" }
                ));
                self.render();
                return;
            }
            SettingAction::InstToggleStartup => {
                let target_exe = if self.install_state.installed {
                    self.install_state.install_dir.join("xflot.exe")
                } else {
                    std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("xflot.exe"))
                };
                let next = !self.install_state.startup_registered;
                let _ = crate::installer::windows_env::set_startup_registration(self.install_scope, &target_exe, next);
                self.cfg.launch_at_startup = next;
                self.install_state = crate::installer::detect_installation_state(None, None);
                self.install_status_banner = Some(format!("Windows startup set to {}", if next { "Enabled" } else { "Disabled" }));
                self.render();
                return;
            }
            SettingAction::InstSelectAiClient(idx) => {
                self.selected_ai_client_idx = idx;
                self.render();
                return;
            }
            SettingAction::InstToggleAuthorizeConfigEdit => {
                self.ai_config_authorized = !self.ai_config_authorized;
                self.render();
                return;
            }
            SettingAction::InstConfigureAiClient | SettingAction::InstRepairAiClient => {
                if !self.ai_config_authorized {
                    self.install_status_banner = Some("Authorization required: tick '[x] Authorize Edit' first to modify client config.".into());
                    self.render();
                    return;
                }
                if let Some(cl) = self.install_state.ai_clients.get(self.selected_ai_client_idx).cloned() {
                    let cmd = crate::installer::ai_clients::preferred_mcp_command(
                        self.install_state.path_configured,
                        crate::installer::ai_clients::resolve_installed_cli_path().as_deref(),
                    );
                    match crate::installer::ai_clients::configure_client_integration(cl.kind, &cmd, true) {
                        Ok(p) => {
                            self.ai_config_authorized = false;
                            self.install_state = crate::installer::detect_installation_state(None, None);
                            self.install_status_banner = Some(format!("Configured {} safely (backup saved): {}", cl.kind.label(), p.display()));
                        }
                        Err(e) => self.install_status_banner = Some(format!("Config error: {}", e)),
                    }
                }
                self.render();
                return;
            }
            SettingAction::InstCopyMcpConfig => {
                if let Some(cl) = self.install_state.ai_clients.get(self.selected_ai_client_idx) {
                    let cmd = crate::installer::ai_clients::preferred_mcp_command(
                        self.install_state.path_configured,
                        crate::installer::ai_clients::resolve_installed_cli_path().as_deref(),
                    );
                    let snip = crate::installer::ai_clients::generate_snippet_for_client(cl.kind, &cmd);
                    let _ = crate::modules::hub::clipboard::write_text_to_clipboard(&snip);
                    self.install_status_banner = Some(format!("Copied {} MCP config snippet to clipboard", cl.kind.label()));
                }
                self.render();
                return;
            }
            SettingAction::InstTestAiClient => {
                if let Some(cl) = self.install_state.ai_clients.get(self.selected_ai_client_idx) {
                    let cli = crate::installer::ai_clients::resolve_installed_cli_path()
                        .unwrap_or_else(|| {
                            std::env::current_exe()
                                .ok()
                                .and_then(|e| e.parent().map(|d| d.join("xflot-cli.exe")))
                                .unwrap_or_else(|| std::path::PathBuf::from("xflot-cli.exe"))
                        });
                    match crate::installer::ai_clients::test_mcp_roundtrip_cli(&cli, cl.kind.id()) {
                        Ok(msg) => self.install_status_banner = Some(format!("{}: {}", cl.kind.label(), msg)),
                        Err(e) => self.install_status_banner = Some(format!("MCP test failed: {}", e)),
                    }
                }
                self.render();
                return;
            }
            SettingAction::InstDisconnectAiClient => {
                if !self.ai_config_authorized {
                    self.install_status_banner = Some("Authorization required: tick '[x] Authorize Edit' first to modify client config.".into());
                    self.render();
                    return;
                }
                if let Some(cl) = self.install_state.ai_clients.get(self.selected_ai_client_idx).cloned() {
                    let p = crate::installer::ai_clients::client_config_path(cl.kind);
                    match crate::installer::ai_clients::disconnect_client_at_path(cl.kind, &p, true) {
                        Ok(removed) => {
                            self.ai_config_authorized = false;
                            self.install_state = crate::installer::detect_installation_state(None, None);
                            self.install_status_banner = Some(if removed {
                                format!("Disconnected xflot from {} (other servers preserved)", cl.kind.label())
                            } else {
                                format!("{} had no xflot entry to remove", cl.kind.label())
                            });
                        }
                        Err(e) => self.install_status_banner = Some(format!("Disconnect error: {}", e)),
                    }
                }
                self.render();
                return;
            }
            SettingAction::InstOpenAiConfigFile => {
                if let Some(cl) = self.install_state.ai_clients.get(self.selected_ai_client_idx) {
                    let p = crate::installer::ai_clients::client_config_path(cl.kind);
                    crate::installer::windows_env::open_in_shell(&p);
                }
                return;
            }
            SettingAction::ResetDefaults => {
                self.cfg = Config::default();
                set_launch_at_startup(self.cfg.launch_at_startup);
                let rm_def = self.cfg.reduced_motion;
                let spd_def = self.cfg.animation_speed;

                let p_idx = Preset::all().iter().position(|x| *x == self.cfg.preset).unwrap_or(1);
                self.preset_portal.select(
                    p_idx,
                    IndicatorRect {
                        x: 24.0 + p_idx as f32 * 106.0,
                        y: 130.0,
                        w: 100.0,
                        h: 28.0,
                        radius: 14.0,
                    },
                    rm_def,
                    spd_def,
                );
                let bg_idx = bg_index(self.cfg.background_style);
                self.bg_portal.select(
                    bg_idx,
                    IndicatorRect {
                        x: 24.0 + bg_idx as f32 * 213.0,
                        y: 208.0,
                        w: 206.0,
                        h: 28.0,
                        radius: 14.0,
                    },
                    rm_def,
                    spd_def,
                );
                let h_idx = hover_index(self.cfg.hover_behavior);
                self.hover_portal.select(
                    h_idx,
                    IndicatorRect {
                        x: 24.0 + h_idx as f32 * 213.0,
                        y: 130.0,
                        w: 206.0,
                        h: 28.0,
                        radius: 14.0,
                    },
                    rm_def,
                    spd_def,
                );
                let c_idx = click_index(self.cfg.click_behavior);
                self.click_portal.select(
                    c_idx,
                    IndicatorRect {
                        x: 24.0 + c_idx as f32 * 213.0,
                        y: 208.0,
                        w: 206.0,
                        h: 28.0,
                        radius: 14.0,
                    },
                    rm_def,
                    spd_def,
                );
                let pm_idx = self.cfg.sysmon.perf_mode.index();
                self.sysmon_perf_portal.select(
                    pm_idx,
                    IndicatorRect {
                        x: 24.0 + pm_idx as f32 * 213.0,
                        y: 324.0,
                        w: 206.0,
                        h: 26.0,
                        radius: 13.0,
                    },
                    rm_def,
                    spd_def,
                );
            }
            SettingAction::Close => {
                self.closed = true;
                return;
            }
        }
        self.last_edit_at = Some(std::time::Instant::now());
        let _ = self.cfg.save();
        self.bus.push(AppEvent::ApplyConfig(Box::new(self.cfg.clone())));
        self.render();
    }

    fn trigger_settings_install_or_update(&mut self, is_repair: bool) {
        use crate::installer::manifest::{CandidatePackage, InstallScope};
        use crate::installer::ops::{install_or_update, repair_installation, InstallOptions, RecommendedAction};
        use crate::installer::windows_env::{is_elevated, launch_detached, normalize_dir_for_cmp, request_elevated_relaunch};

        let target_dir = self.install_scope.default_install_dir();
        if self.install_scope == InstallScope::AllUsers && !is_elevated() {
            if let Ok(cur_exe) = std::env::current_exe() {
                if let Some(dir) = cur_exe.parent() {
                    let setup = dir.join("xflot-setup-x64.exe");
                    let target_exe = if setup.is_file() { setup } else { dir.join("bin").join("xflot.exe") };
                    let arg = if is_repair { "--repair" } else { "--all-users" };
                    if target_exe.is_file() && request_elevated_relaunch(&target_exe, &[arg]).is_ok() {
                        self.install_status_banner = Some("Requested Administrator privileges for All Users scope.".into());
                        return;
                    }
                }
            }
            self.install_status_banner = Some("All Users install requires Administrator privileges (try Current User — no UAC needed).".into());
            return;
        }

        // Check if current process is running directly from the target install_dir (locked executable)
        let running_from_target = std::env::current_exe()
            .ok()
            .map(|p| {
                normalize_dir_for_cmp(&p.to_string_lossy())
                    == normalize_dir_for_cmp(&target_dir.join("xflot.exe").to_string_lossy())
            })
            .unwrap_or(false);

        if running_from_target {
            // Spawn external updater worker so xflot.exe can close cleanly and be replaced safely
            let setup_cand = target_dir.join("xflot-uninstall.exe");
            if setup_cand.is_file() {
                let worker_copy = std::env::temp_dir().join("xflot_updater_worker.exe");
                if std::fs::copy(&setup_cand, &worker_copy).is_ok() {
                    let _ = launch_detached(&worker_copy, &[], &std::env::temp_dir(), false);
                    self.install_status_banner = Some("Launched external updater window cleanly.".into());
                    self.bus.push(AppEvent::Quit);
                    return;
                }
            }
        }

        let pkg = match CandidatePackage::discover_local(None) {
            Ok(p) => p,
            Err(e) => {
                self.install_status_banner = Some(format!("Package error: {}", e));
                return;
            }
        };

        let opts = InstallOptions {
            scope: self.install_scope,
            custom_dir: Some(target_dir),
            add_to_path: true,
            start_with_windows: self.install_state.startup_registered || self.cfg.launch_at_startup,
            start_menu_shortcut: true,
            desktop_shortcut: self.install_desktop_shortcut,
            register_uninstall: true,
            launch_after: self.install_launch_after,
            allow_downgrade: self.install_state.recommended_action == RecommendedAction::Downgrade,
            skip_process_control: false,
            skip_os_registration: false,
            test_fail_after_stage_rel: None,
        };

        let res = if is_repair {
            repair_installation(&pkg, &opts, &mut |_| {})
        } else {
            install_or_update(&pkg, &opts, &mut |_| {})
        };
        match res {
            Ok(out) => {
                self.install_state = crate::installer::detect_installation_state(None, None);
                self.install_status_banner = Some(format!(
                    "{} complete: {} at {} (schema v{}{})",
                    out.action,
                    out.build.display_version_build(),
                    out.install_dir.display(),
                    out.migrated_schema_version,
                    if out.path_updated { ", PATH updated — restart terminals" } else { "" }
                ));
            }
            Err(e) => {
                self.install_status_banner = Some(format!("Operation error: {}", e));
            }
        }
    }
}

fn bg_index(bg: BackgroundStyle) -> usize {
    match bg {
        BackgroundStyle::PureBlack => 0,
        BackgroundStyle::LiquidGlass => 1,
        BackgroundStyle::SpatialGlass => 2,
    }
}

fn hover_index(hb: HoverBehavior) -> usize {
    match hb {
        HoverBehavior::SubtleLift => 0,
        HoverBehavior::ExpandPreview => 1,
        HoverBehavior::None => 2,
    }
}

fn click_index(cb: ClickBehavior) -> usize {
    match cb {
        ClickBehavior::ToggleExpand => 0,
        ClickBehavior::TogglePlayPause => 1,
        ClickBehavior::OpenSettings => 2,
    }
}

fn reveal_index(rv: crate::core::config::HoverRevealTarget) -> usize {
    match rv {
        crate::core::config::HoverRevealTarget::Compact => 0,
        crate::core::config::HoverRevealTarget::Expanded => 1,
    }
}

unsafe fn make_fmt(
    dev: &RenderDevice,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let fmt = dev.dwrite_factory.CreateTextFormat(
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
    Ok(fmt)
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
    if !ptr.is_null() {
        let cell = Rc::from_raw(ptr);
        let cell_clone = cell.clone();
        std::mem::forget(cell);

        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if let Ok(mut state) = cell_clone.try_borrow_mut() {
                    state.render();
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_TIMER => {
                if wparam.0 == TIMER_PORTAL_ID {
                    if let Ok(mut state) = cell_clone.try_borrow_mut() {
                        state.render();
                    }
                    return LRESULT(0);
                }
            }
            WM_SIZE | WM_DPICHANGED => {
                if msg == WM_DPICHANGED {
                    let rc = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOP,
                        rc.left,
                        rc.top,
                        rc.right - rc.left,
                        rc.bottom - rc.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let cw = (client.right - client.left).max(1) as u32;
                let ch = (client.bottom - client.top).max(1) as u32;
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                if let Ok(mut state) = cell_clone.try_borrow_mut() {
                    let _ = state.dev.resize(cw, ch, dpi);
                    state.render();
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let scale = dpi / 96.0;
                let px = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
                let py = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
                let mut should_hide = false;
                if let Ok(mut state) = cell_clone.try_borrow_mut() {
                    state.handle_click(px, py);
                    should_hide = state.closed;
                }
                if should_hide {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                if let Ok(mut state) = cell_clone.try_borrow_mut() {
                    state.closed = true;
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            WM_DESTROY => {
                if let Ok(mut state) = cell_clone.try_borrow_mut() {
                    state.closed = true;
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
