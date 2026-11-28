#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use xflot::core::app::App;
use xflot::core::profiler::Profiler;
use windows::core::w;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

fn install_panic_logger() {
    std::panic::set_hook(Box::new(|info| {
        if xflot::integration::taskbar_shell::is_shell_taskbar_hidden_by_xflot() {
            xflot::integration::taskbar_shell::emergency_restore_shell_taskbar();
        }
        let dir = std::env::var_os("APPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("xflot");
        let _ = std::fs::create_dir_all(&dir);
        let msg = format!("{}\n", info);
        let _ = std::fs::write(dir.join("crash.log"), msg);
    }));
}

fn main() {
    install_panic_logger();
    let _ = xflot::integration::taskbar_shell::recover_crashed_session_taskbar();
    let profiler = Profiler::new();
    let args: Vec<String> = std::env::args().collect();
    let is_benchmark = args.iter().any(|a| a == "--benchmark");
    let is_export_png = args.iter().any(|a| a == "--export-screenshots");
    let is_diag_media = args.iter().any(|a| a == "--diag-media");
    let is_diag_screenshots = args.iter().any(|a| a == "--diag-screenshots");
    let open_settings_tab = args
        .iter()
        .position(|a| a == "--open-settings")
        .map(|i| args.get(i + 1).cloned());
    let demo_state = args
        .windows(2)
        .find(|w| w[0] == "--demo-state")
        .map(|w| w[1].clone());

    if is_diag_media {
        unsafe {
            let _ = OleInitialize(None);
            let report = xflot::modules::media::diagnose_live_gsmtc_sessions(&xflot::core::config::Config::load().media);
            println!("{}", report);
            let dir = std::env::var_os("APPDATA")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("."))
                .join("xflot");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("media-diag.log"), &report);
            OleUninitialize();
        }
        return;
    }

    if is_diag_screenshots {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = OleInitialize(None);
        }
        let report = xflot::core::app::run_screenshot_diagnostic_suite();
        println!("{}", report);
        let _ = std::fs::write("diag_screenshot_report.txt", &report);
        unsafe {
            OleUninitialize();
        }
        return;
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);

        if !is_benchmark && !is_export_png && !is_diag_media && demo_state.is_none() {
            let _mutex = CreateMutexW(None, true, w!("Local\\xflot_single_instance"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                OleUninitialize();
                return;
            }
        }
    }

    match App::new(profiler) {
        Ok(mut app) => {
            if is_benchmark {
                app.run_benchmark();
            } else if is_export_png {
                app.export_all_screenshots();
            } else if let Some(state) = demo_state {
                app.apply_demo_state(&state);
                app.run();
            } else {
                if let Some(tab_opt) = open_settings_tab {
                    app.open_settings_tab(tab_opt.as_deref());
                }
                app.run();
            }
        }
        Err(e) => {
            eprintln!("Failed to initialize xflot: {:?}", e);
        }
    }

    unsafe {
        OleUninitialize();
    }
}
