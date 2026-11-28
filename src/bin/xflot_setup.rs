#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use xflot::core::config::Config;
use xflot::installer::manifest::{CandidatePackage, InstallScope};
use xflot::installer::ops::{
    detect_installation_state, install_or_update, repair_installation, uninstall_installation,
    DetectedInstallState, InstallOptions, ProgressEvent, RecommendedAction,
};
use xflot::installer::windows_env::{is_elevated, open_in_shell, request_elevated_relaunch};
use xflot::render::device::RenderDevice;
use xflot::render::icons::{draw_lucide_icon, LucideIcon};
use xflot::render::theme::{rgba, ThemeTokens};
use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_CAP_STYLE_ROUND,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA,
    HWND_TOP, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_SHOWNORMAL, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_LBUTTONUP, WM_PAINT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CAPTION,
    WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const WND_W: f32 = 640.0;
const WND_H: f32 = 540.0;
const TIMER_TICK_ID: usize = 71;

#[derive(Clone, Debug)]
enum SetupBtnAction {
    SelectScope(InstallScope),
    TogglePath,
    ToggleStartup,
    ToggleStartMenu,
    ToggleDesktop,
    ToggleLaunch,
    ToggleConfirmDowngrade,
    TogglePreserveData,
    ToggleShowChanges,
    RunPrimaryAction,
    RunUninstallFromMaintenance,
    OpenInstallDir,
    CancelOrClose,
}

struct SetupBtn {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: SetupBtnAction,
}

enum WorkerMsg {
    Progress(ProgressEvent),
    Finished(std::result::Result<String, String>),
}

struct SetupState {
    #[allow(dead_code)]
    hwnd: HWND,
    dev: RenderDevice,
    brush: ID2D1SolidColorBrush,
    round_stroke: ID2D1StrokeStyle,
    fmt_h1: IDWriteTextFormat,
    fmt_label: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    detected: DetectedInstallState,
    pkg: Option<CandidatePackage>,
    pkg_error: Option<String>,
    uninstall_mode: bool,
    show_changes: bool,
    opts: InstallOptions,
    preserve_user_data: bool,
    downgrade_confirmed: bool,
    busy: bool,
    completed_ok: bool,
    progress_target: f32,
    progress_visual: f32,
    progress_stage: String,
    progress_detail: String,
    error_msg: Option<String>,
    worker_rx: Option<mpsc::Receiver<WorkerMsg>>,
    btns: Vec<SetupBtn>,
    auto_start_worker: bool,
}

fn flag_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = has_flag(&args, "--quiet") || has_flag(&args, "--silent");
    let uninstall_mode = has_flag(&args, "--uninstall");
    let apply_update_dir = flag_val(&args, "--apply-update").map(PathBuf::from);
    let from_dir = apply_update_dir
        .clone()
        .or_else(|| flag_val(&args, "--from").map(PathBuf::from));
    let all_users = has_flag(&args, "--all-users")
        || flag_val(&args, "--scope").as_deref() == Some("all-users");
    let remove_data = has_flag(&args, "--remove-data");
    let allow_downgrade = has_flag(&args, "--allow-downgrade");
    let custom_dir = flag_val(&args, "--dir").map(PathBuf::from);

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
    }

    if quiet {
        run_quiet_setup(
            uninstall_mode,
            all_users,
            custom_dir,
            from_dir,
            remove_data,
            allow_downgrade,
            &args,
        );
        unsafe {
            OleUninitialize();
        }
        return;
    }

    if let Err(e) = run_gui_setup(
        uninstall_mode,
        apply_update_dir.is_some(),
        all_users,
        custom_dir,
        from_dir,
        allow_downgrade,
    ) {
        eprintln!("xflot Setup error: {:?}", e);
    }

    unsafe {
        OleUninitialize();
    }
}

fn run_quiet_setup(
    uninstall_mode: bool,
    all_users: bool,
    custom_dir: Option<PathBuf>,
    from_dir: Option<PathBuf>,
    remove_data: bool,
    allow_downgrade: bool,
    args: &[String],
) {
    let detected = detect_installation_state(None, from_dir.as_deref());
    let scope = if all_users {
        InstallScope::AllUsers
    } else if detected.installed {
        detected.scope
    } else {
        InstallScope::CurrentUser
    };
    let dir = custom_dir.clone().unwrap_or_else(|| {
        if detected.installed && custom_dir.is_none() {
            detected.install_dir.clone()
        } else {
            scope.default_install_dir()
        }
    });

    if scope == InstallScope::AllUsers && !is_elevated() {
        if let Ok(exe) = std::env::current_exe() {
            let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            let _ = request_elevated_relaunch(&exe, &refs);
        }
        return;
    }

    if uninstall_mode {
        if let Err(e) = uninstall_installation(scope, &dir, remove_data, false, false, &mut |_| {}) {
            eprintln!("Uninstall failed: {}", e);
            std::process::exit(1);
        }
        return;
    }

    let existing_m = xflot::installer::manifest::InstallManifest::load_from_dir(&dir);
    let pkg = match CandidatePackage::discover_local(from_dir.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Package error: {}", e);
            std::process::exit(4);
        }
    };
    let opts = InstallOptions {
        scope,
        custom_dir: Some(dir),
        add_to_path: !has_flag(args, "--no-path"),
        start_with_windows: has_flag(args, "--startup")
            || existing_m.as_ref().map(|m| m.start_with_windows).unwrap_or(false),
        start_menu_shortcut: !has_flag(args, "--no-start-menu"),
        desktop_shortcut: has_flag(args, "--desktop")
            || existing_m.as_ref().map(|m| m.desktop_shortcut).unwrap_or(false),
        register_uninstall: true,
        launch_after: has_flag(args, "--launch"),
        allow_downgrade,
        ..Default::default()
    };
    if let Err(e) = install_or_update(&pkg, &opts, &mut |_| {}) {
        eprintln!("Setup failed: {}", e);
        std::process::exit(1);
    }
}

fn run_gui_setup(
    uninstall_mode: bool,
    auto_start_update: bool,
    all_users: bool,
    custom_dir: Option<PathBuf>,
    from_dir: Option<PathBuf>,
    allow_downgrade: bool,
) -> Result<()> {
    let pkg_res = CandidatePackage::discover_local(from_dir.as_deref());
    let (pkg, pkg_error) = match pkg_res {
        Ok(p) => (Some(p), None),
        Err(e) => (None, Some(e)),
    };
    let detected = detect_installation_state(
        pkg.as_ref().map(|p| &p.build),
        from_dir.as_deref(),
    );

    let scope = if all_users {
        InstallScope::AllUsers
    } else if detected.installed {
        detected.scope
    } else {
        InstallScope::CurrentUser
    };
    let mut opts = InstallOptions {
        scope,
        custom_dir: custom_dir.or_else(|| if detected.installed { Some(detected.install_dir.clone()) } else { None }),
        add_to_path: true,
        start_with_windows: detected.startup_registered,
        start_menu_shortcut: true,
        desktop_shortcut: false,
        register_uninstall: true,
        launch_after: true,
        allow_downgrade,
        ..Default::default()
    };
    if auto_start_update {
        opts.launch_after = true;
    }

    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class_name = w!("xflot_setup_window");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(setup_wnd_proc),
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
            w!("xflot Setup"),
            style,
            220,
            120,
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
        let dev = RenderDevice::new_for_hwnd(
            hwnd,
            (client.right - client.left).max(1) as u32,
            (client.bottom - client.top).max(1) as u32,
            dpi as f32,
        )?;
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
        let round_stroke: ID2D1StrokeStyle = dev.d2d_factory.CreateStrokeStyle(&stroke_props, None)?.into();
        let fmt_h1 = make_fmt(&dev, DWRITE_FONT_WEIGHT_BOLD, 18.0, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_label = make_fmt(&dev, DWRITE_FONT_WEIGHT_MEDIUM, 12.5, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_btn = make_fmt(&dev, DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0, DWRITE_TEXT_ALIGNMENT_CENTER)?;

        let state = Rc::new(RefCell::new(SetupState {
            hwnd,
            dev,
            brush,
            round_stroke,
            fmt_h1,
            fmt_label,
            fmt_btn,
            detected,
            pkg,
            pkg_error,
            uninstall_mode,
            show_changes: false,
            opts,
            preserve_user_data: true,
            downgrade_confirmed: allow_downgrade,
            busy: false,
            completed_ok: false,
            progress_target: 0.0,
            progress_visual: 0.0,
            progress_stage: "Ready".into(),
            progress_detail: if uninstall_mode {
                "Choose whether to preserve your notes, tasks, widgets, and preferences.".into()
            } else {
                "Ready to proceed cleanly.".into()
            },
            error_msg: None,
            worker_rx: None,
            btns: Vec::new(),
            auto_start_worker: auto_start_update,
        }));

        let raw_rc = Rc::into_raw(state.clone());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_rc as isize);

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetTimer(hwnd, TIMER_TICK_ID, 16, None);

        if let Ok(mut s) = state.try_borrow_mut() {
            if s.auto_start_worker {
                s.auto_start_worker = false;
                s.start_primary_worker();
            }
            s.render();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(hwnd, TIMER_TICK_ID);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Rc::from_raw(raw_rc));
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

impl SetupState {
    fn start_primary_worker(&mut self) {
        if self.busy {
            return;
        }
        if !self.uninstall_mode && self.opts.scope == InstallScope::AllUsers && !is_elevated() {
            if let Ok(exe) = std::env::current_exe() {
                if request_elevated_relaunch(&exe, &["--all-users"]).is_ok() {
                    unsafe { PostQuitMessage(0); }
                    return;
                } else {
                    self.error_msg = Some("Administrator elevation was declined.".into());
                    unsafe { self.render(); }
                    return;
                }
            }
        }
        if self.uninstall_mode && self.detected.scope == InstallScope::AllUsers && !is_elevated() {
            if let Ok(exe) = std::env::current_exe() {
                if request_elevated_relaunch(&exe, &["--uninstall", "--all-users"]).is_ok() {
                    unsafe { PostQuitMessage(0); }
                    return;
                }
            }
        }

        self.error_msg = None;
        self.completed_ok = false;
        self.busy = true;
        self.progress_target = 0.02;
        self.progress_visual = 0.02;

        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);

        if self.uninstall_mode {
            let scope = self.detected.scope;
            let dir = self.detected.install_dir.clone();
            let rm_data = !self.preserve_user_data;
            std::thread::spawn(move || {
                let res = uninstall_installation(scope, &dir, rm_data, false, false, &mut |ev| {
                    let _ = tx.send(WorkerMsg::Progress(ev));
                });
                match res {
                    Ok(_) => {
                        let _ = tx.send(WorkerMsg::Finished(Ok("xflot uninstalled cleanly.".into())));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerMsg::Finished(Err(e)));
                    }
                }
            });
            return;
        }

        let Some(pkg) = self.pkg.clone() else {
            self.busy = false;
            self.error_msg = self.pkg_error.clone().or_else(|| Some("Missing installation package".into()));
            return;
        };
        let mut opts = self.opts.clone();
        opts.allow_downgrade = self.downgrade_confirmed || opts.allow_downgrade;

        let rec = self.detected.recommended_action;
        std::thread::spawn(move || {
            let res = if rec == RecommendedAction::Repair || rec == RecommendedAction::SameBuild {
                repair_installation(&pkg, &opts, &mut |ev| {
                    let _ = tx.send(WorkerMsg::Progress(ev));
                })
            } else {
                install_or_update(&pkg, &opts, &mut |ev| {
                    let _ = tx.send(WorkerMsg::Progress(ev));
                })
            };
            match res {
                Ok(out) => {
                    let _ = tx.send(WorkerMsg::Finished(Ok(format!(
                        "{} complete: {} installed to {}",
                        out.action,
                        out.build.display_version_build(),
                        out.install_dir.display()
                    ))));
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::Finished(Err(e)));
                }
            }
        });
    }

    fn poll_worker(&mut self) -> bool {
        let mut changed = false;
        if let Some(ref rx) = self.worker_rx {
            while let Ok(msg) = rx.try_recv() {
                changed = true;
                match msg {
                    WorkerMsg::Progress(ev) => {
                        self.progress_stage = ev.stage;
                        self.progress_detail = ev.detail;
                        self.progress_target = ev.fraction;
                    }
                    WorkerMsg::Finished(res) => {
                        self.busy = false;
                        match res {
                            Ok(summary) => {
                                self.completed_ok = true;
                                self.progress_target = 1.0;
                                self.progress_stage = "Completed".into();
                                self.progress_detail = summary;
                                self.detected = detect_installation_state(
                                    self.pkg.as_ref().map(|p| &p.build),
                                    None,
                                );
                            }
                            Err(e) => {
                                self.error_msg = Some(e);
                                self.progress_stage = "Failed".into();
                            }
                        }
                    }
                }
            }
        }
        if !self.busy {
            if self.worker_rx.is_some() && self.completed_ok {
                self.worker_rx = None;
            }
        }
        if (self.progress_target - self.progress_visual).abs() > 0.002 {
            self.progress_visual += (self.progress_target - self.progress_visual) * 0.22;
            changed = true;
        }
        changed
    }

    unsafe fn render(&mut self) {
        self.btns.clear();
        let cfg = Config::default();
        let tokens = ThemeTokens::from_config(&cfg, None);
        let ctx = self.dev.d2d_context.clone();
        ctx.BeginDraw();
        ctx.Clear(Some(&D2D1_COLOR_F { r: 0.055, g: 0.062, b: 0.080, a: 1.0 }));

        // Top Liquid Glass Header Card
        self.draw_card(20.0, 16.0, 600.0, 68.0, &tokens);
        draw_lucide_icon(&ctx, &self.brush, &self.round_stroke, LucideIcon::Sparkles, 52.0, 50.0, 22.0, 1.8, tokens.accent);
        let hdr = if self.uninstall_mode {
            "xflot Uninstall & Data Manager"
        } else {
            "xflot Installer & Updater"
        };
        self.draw_txt(&self.fmt_h1, hdr, 76.0, 24.0, 440.0, 50.0, tokens.text_primary);
        let badge_txt = if self.uninstall_mode {
            "Uninstall"
        } else {
            self.detected.recommended_action.primary_button_label()
        };
        let badge_col = match self.detected.recommended_action {
            RecommendedAction::Update => tokens.emerald,
            RecommendedAction::Repair | RecommendedAction::Downgrade => tokens.amber,
            _ => tokens.accent,
        };
        self.draw_pill(478.0, 34.0, 126.0, 28.0, badge_txt, rgba(255, 255, 255, 0.08), badge_col);

        // Version & Build Comparison Card
        self.draw_card(20.0, 96.0, 600.0, 118.0, &tokens);
        let inst_str = match &self.detected.installed_build {
            Some(b) => format!(
                "Installed : v{} (Build {}) · {}",
                b.semver, b.build_number, self.detected.install_dir.display()
            ),
            None => "Installed : Not currently installed".into(),
        };
        let cand_str = format!(
            "Package   : v{} (Build {}, {} · {})",
            self.detected.candidate_build.semver,
            self.detected.candidate_build.build_number,
            self.detected.candidate_build.release_channel,
            self.detected.candidate_build.git_commit
        );
        let status_line = if let Some(ref err) = self.pkg_error {
            format!("Package Warning: {}", err)
        } else if self.uninstall_mode {
            "Ready to remove binaries while preserving your notes, tasks & settings by default.".into()
        } else {
            format!(
                "State: {} · Integrity: {}",
                self.detected.recommended_action.description(),
                self.detected
                    .integrity
                    .as_ref()
                    .map(|r| r.detail.as_str())
                    .unwrap_or("Pending first install")
            )
        };
        self.draw_txt(&self.fmt_label, &inst_str, 34.0, 106.0, 606.0, 130.0, tokens.text_primary);
        self.draw_txt(&self.fmt_label, &cand_str, 34.0, 134.0, 606.0, 158.0, tokens.text_secondary);
        self.draw_txt(&self.fmt_label, &status_line, 34.0, 164.0, 606.0, 206.0, tokens.accent);

        if self.show_changes {
            self.draw_card(20.0, 224.0, 600.0, 166.0, &tokens);
            let changes = "Release Notes (xflot AI Bridge & Global CLI):\n\
                • Global `xflot` console CLI added to Windows PATH (no duplicate app launches)\n\
                • Safe in-place updates & automatic rollback preserving notes, tasks, focus, widgets & settings\n\
                • Local stdio + authenticated loopback HTTP MCP server for Antigravity, Codex, OpenCode, Claude, VS Code\n\
                • Built-in Settings -> Installation manager, `xflot doctor`, Windows Start Menu & Uninstall integration";
            self.draw_txt(&self.fmt_label, changes, 34.0, 236.0, 604.0, 382.0, tokens.text_primary);
        } else if self.uninstall_mode {
            self.draw_card(20.0, 224.0, 600.0, 166.0, &tokens);
            self.draw_txt(&self.fmt_label, "User Data Protection (%APPDATA%\\xflot):", 34.0, 236.0, 500.0, 258.0, tokens.text_primary);
            self.draw_btn(
                if self.preserve_user_data { "Preserve Notes, Tasks, Presets & Settings (Recommended)" } else { "Delete All User Data During Uninstall" },
                34.0, 266.0, 440.0, 32.0, self.preserve_user_data, &tokens, SetupBtnAction::TogglePreserveData,
            );
            self.draw_txt(
                &self.fmt_label,
                "Only xflot's dedicated CLI PATH folder will be removed; all other Windows PATH entries remain intact.",
                34.0, 312.0, 600.0, 360.0, tokens.text_secondary,
            );
        } else {
            self.draw_card(20.0, 224.0, 600.0, 166.0, &tokens);
            self.draw_txt(&self.fmt_label, "Installation Scope & Integration:", 34.0, 234.0, 400.0, 254.0, tokens.text_primary);
            self.draw_btn(
                "Current User (%LOCALAPPDATA%\\Programs\\xflot)",
                34.0, 258.0, 318.0, 28.0,
                self.opts.scope == InstallScope::CurrentUser,
                &tokens,
                SetupBtnAction::SelectScope(InstallScope::CurrentUser),
            );
            self.draw_btn(
                "All Users (%ProgramFiles%\\xflot)",
                362.0, 258.0, 244.0, 28.0,
                self.opts.scope == InstallScope::AllUsers,
                &tokens,
                SetupBtnAction::SelectScope(InstallScope::AllUsers),
            );

            self.draw_btn(
                if self.opts.add_to_path { "[x] Add CLI to PATH" } else { "[ ] Add CLI to PATH" },
                34.0, 296.0, 180.0, 28.0, self.opts.add_to_path, &tokens, SetupBtnAction::TogglePath,
            );
            self.draw_btn(
                if self.opts.start_with_windows { "[x] Start with Windows" } else { "[ ] Start with Windows" },
                222.0, 296.0, 190.0, 28.0, self.opts.start_with_windows, &tokens, SetupBtnAction::ToggleStartup,
            );
            self.draw_btn(
                if self.opts.launch_after { "[x] Launch After" } else { "[ ] Launch After" },
                420.0, 296.0, 186.0, 28.0, self.opts.launch_after, &tokens, SetupBtnAction::ToggleLaunch,
            );
            self.draw_btn(
                if self.opts.start_menu_shortcut { "[x] Start Menu Shortcut" } else { "[ ] Start Menu Shortcut" },
                34.0, 332.0, 180.0, 28.0, self.opts.start_menu_shortcut, &tokens, SetupBtnAction::ToggleStartMenu,
            );
            self.draw_btn(
                if self.opts.desktop_shortcut { "[x] Desktop Shortcut" } else { "[ ] Desktop Shortcut" },
                222.0, 332.0, 190.0, 28.0, self.opts.desktop_shortcut, &tokens, SetupBtnAction::ToggleDesktop,
            );
            if self.detected.recommended_action == RecommendedAction::Downgrade {
                self.draw_btn(
                    if self.downgrade_confirmed { "[x] Confirm Downgrade" } else { "[ ] Confirm Downgrade" },
                    420.0, 332.0, 186.0, 28.0, self.downgrade_confirmed, &tokens, SetupBtnAction::ToggleConfirmDowngrade,
                );
            } else {
                self.draw_btn(
                    "Open Install Folder",
                    420.0, 332.0, 186.0, 28.0, false, &tokens, SetupBtnAction::OpenInstallDir,
                );
            }
        }

        // Real Progress Track Card
        self.draw_card(20.0, 400.0, 600.0, 74.0, &tokens);
        let msg_txt = if let Some(ref e) = self.error_msg {
            e.clone()
        } else {
            format!(
                "{} ({}%) — {}",
                self.progress_stage,
                (self.progress_visual * 100.0).round() as u32,
                self.progress_detail
            )
        };
        let msg_col = if self.error_msg.is_some() {
            tokens.crimson
        } else if self.completed_ok {
            tokens.emerald
        } else {
            tokens.text_primary
        };
        self.draw_txt(&self.fmt_label, &msg_txt, 34.0, 408.0, 604.0, 444.0, msg_col);

        // Progress Track Bar
        self.brush.SetColor(&rgba(255, 255, 255, 0.08));
        ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 34.0, top: 452.0, right: 604.0, bottom: 462.0 },
                radiusX: 5.0,
                radiusY: 5.0,
            },
            &self.brush,
        );
        let fill_w = (570.0 * self.progress_visual.clamp(0.0, 1.0)).max(if self.progress_visual > 0.005 { 10.0 } else { 0.0 });
        if fill_w > 0.0 {
            self.brush.SetColor(&if self.error_msg.is_some() {
                tokens.crimson
            } else if self.completed_ok {
                tokens.emerald
            } else {
                tokens.accent
            });
            ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: 34.0, top: 452.0, right: 34.0 + fill_w, bottom: 462.0 },
                    radiusX: 5.0,
                    radiusY: 5.0,
                },
                &self.brush,
            );
        }

        // Bottom Dynamic Action Bar
        if self.completed_ok {
            self.draw_btn("Open Install Folder", 336.0, 488.0, 160.0, 34.0, false, &tokens, SetupBtnAction::OpenInstallDir);
            self.draw_btn("Done", 506.0, 488.0, 114.0, 34.0, true, &tokens, SetupBtnAction::CancelOrClose);
        } else if !self.uninstall_mode && self.detected.recommended_action == RecommendedAction::Update {
            self.draw_btn(
                if self.show_changes { "Back" } else { "View Changes" },
                20.0, 488.0, 124.0, 34.0, false, &tokens, SetupBtnAction::ToggleShowChanges,
            );
            self.draw_btn("Cancel", 378.0, 488.0, 110.0, 34.0, false, &tokens, SetupBtnAction::CancelOrClose);
            self.draw_btn(
                if self.busy { "Updating..." } else { "Update" },
                498.0, 488.0, 122.0, 34.0, true, &tokens, SetupBtnAction::RunPrimaryAction,
            );
        } else if !self.uninstall_mode && (self.detected.recommended_action == RecommendedAction::SameBuild || self.detected.recommended_action == RecommendedAction::Repair) {
            self.draw_btn("Uninstall", 20.0, 488.0, 114.0, 34.0, false, &tokens, SetupBtnAction::RunUninstallFromMaintenance);
            self.draw_btn("Cancel", 378.0, 488.0, 110.0, 34.0, false, &tokens, SetupBtnAction::CancelOrClose);
            self.draw_btn(
                if self.busy { "Repairing..." } else { "Repair" },
                498.0, 488.0, 122.0, 34.0, true, &tokens, SetupBtnAction::RunPrimaryAction,
            );
        } else if self.uninstall_mode {
            self.draw_btn("Cancel", 378.0, 488.0, 110.0, 34.0, false, &tokens, SetupBtnAction::CancelOrClose);
            self.draw_btn(
                if self.busy { "Uninstalling..." } else { "Uninstall" },
                498.0, 488.0, 122.0, 34.0, true, &tokens, SetupBtnAction::RunPrimaryAction,
            );
        } else {
            let lbl = match self.detected.recommended_action {
                RecommendedAction::Downgrade => if self.busy { "Downgrading..." } else { "Downgrade" },
                _ => if self.busy { "Installing..." } else { "Install" },
            };
            self.draw_btn("Cancel", 378.0, 488.0, 110.0, 34.0, false, &tokens, SetupBtnAction::CancelOrClose);
            self.draw_btn(lbl, 498.0, 488.0, 122.0, 34.0, true, &tokens, SetupBtnAction::RunPrimaryAction);
        }

        let _ = ctx.EndDraw(None, None);
        let _ = self.dev.present(false);
    }

    unsafe fn draw_card(&self, x: f32, y: f32, w: f32, h: f32, tokens: &ThemeTokens) {
        self.brush.SetColor(&rgba(255, 255, 255, 0.045));
        self.dev.d2d_context.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: 12.0,
                radiusY: 12.0,
            },
            &self.brush,
        );
        self.brush.SetColor(&tokens.rim_top);
        self.dev.d2d_context.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: 12.0,
                radiusY: 12.0,
            },
            &self.brush,
            0.75,
            None,
        );
    }

    unsafe fn draw_pill(&self, x: f32, y: f32, w: f32, h: f32, label: &str, bg: D2D1_COLOR_F, fg: D2D1_COLOR_F) {
        self.brush.SetColor(&bg);
        self.dev.d2d_context.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: h * 0.5,
                radiusY: h * 0.5,
            },
            &self.brush,
        );
        self.draw_txt(&self.fmt_btn, label, x + 4.0, y, x + w - 4.0, y + h, fg);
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
        action: SetupBtnAction,
    ) {
        let bg = if active { tokens.accent_soft } else { tokens.pill_ctrl_bg };
        let fg = if active { tokens.text_primary } else { tokens.text_secondary };
        self.draw_pill(x, y, w, h, label, bg, fg);
        self.btns.push(SetupBtn { x, y, w, h, action });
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
            &D2D_RECT_F { left: l, top: t, right: r, bottom: b },
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    fn handle_click(&mut self, px: f32, py: f32) {
        let Some(btn) = self.btns.iter().find(|b| px >= b.x && px <= b.x + b.w && py >= b.y && py <= b.y + b.h) else {
            return;
        };
        if self.busy && !matches!(btn.action, SetupBtnAction::CancelOrClose) {
            return;
        }
        match btn.action.clone() {
            SetupBtnAction::SelectScope(sc) => {
                self.opts.scope = sc;
                self.opts.custom_dir = Some(sc.default_install_dir());
            }
            SetupBtnAction::TogglePath => self.opts.add_to_path = !self.opts.add_to_path,
            SetupBtnAction::ToggleStartup => self.opts.start_with_windows = !self.opts.start_with_windows,
            SetupBtnAction::ToggleStartMenu => self.opts.start_menu_shortcut = !self.opts.start_menu_shortcut,
            SetupBtnAction::ToggleDesktop => self.opts.desktop_shortcut = !self.opts.desktop_shortcut,
            SetupBtnAction::ToggleLaunch => self.opts.launch_after = !self.opts.launch_after,
            SetupBtnAction::ToggleConfirmDowngrade => self.downgrade_confirmed = !self.downgrade_confirmed,
            SetupBtnAction::TogglePreserveData => self.preserve_user_data = !self.preserve_user_data,
            SetupBtnAction::ToggleShowChanges => self.show_changes = !self.show_changes,
            SetupBtnAction::RunUninstallFromMaintenance => {
                self.uninstall_mode = true;
            }
            SetupBtnAction::OpenInstallDir => {
                let dir = self.opts.custom_dir.clone().unwrap_or_else(|| self.detected.install_dir.clone());
                open_in_shell(&dir);
                return;
            }
            SetupBtnAction::CancelOrClose => {
                unsafe { PostQuitMessage(0); }
                return;
            }
            SetupBtnAction::RunPrimaryAction => {
                if !self.uninstall_mode
                    && self.detected.recommended_action == RecommendedAction::Downgrade
                    && !self.downgrade_confirmed
                {
                    self.error_msg = Some("Tick 'Confirm Downgrade' first to proceed with an older build.".into());
                    unsafe { self.render(); }
                    return;
                }
                self.start_primary_worker();
            }
        }
        unsafe {
            self.render();
        }
    }
}

unsafe fn make_fmt(
    dev: &RenderDevice,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let fmt = dev.dwrite_factory.CreateTextFormat(
        w!("Segoe UI"),
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("en-us"),
    )?;
    fmt.SetTextAlignment(align)?;
    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
    Ok(fmt)
}

unsafe extern "system" fn setup_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SetupState>;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if !ptr.is_null() {
                if let Ok(mut s) = (*ptr).try_borrow_mut() {
                    s.render();
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_TICK_ID => {
            if !ptr.is_null() {
                if let Ok(mut s) = (*ptr).try_borrow_mut() {
                    if s.poll_worker() {
                        s.render();
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !ptr.is_null() {
                if let Ok(mut s) = (*ptr).try_borrow_mut() {
                    let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                    let px = ((lparam.0 & 0xFFFF) as i16) as f32 / scale;
                    let py = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / scale;
                    s.handle_click(px, py);
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            if !ptr.is_null() {
                if let Ok(mut s) = (*ptr).try_borrow_mut() {
                    let w = (lparam.0 & 0xFFFF) as u32;
                    let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                    if w > 0 && h > 0 {
                        let _ = s.dev.resize(w, h, dpi);
                        s.render();
                    }
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if !ptr.is_null() {
                if let Ok(mut s) = (*ptr).try_borrow_mut() {
                    let dpi = (wparam.0 & 0xFFFF) as u32;
                    let rect = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOP,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = s.dev.resize(
                        (rect.right - rect.left).max(1) as u32,
                        (rect.bottom - rect.top).max(1) as u32,
                        dpi as f32,
                    );
                    s.render();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
