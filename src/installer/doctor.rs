use crate::bridge::ipc::{NamedPipeClient, DEFAULT_PIPE_NAME};
use crate::core::version::{compare_builds, BuildMetadata, VersionComparison};
use crate::installer::ai_clients::detect_all_ai_clients;
use crate::installer::manifest::{InstallManifest, InstallScope, IntegrityReport};
use crate::installer::migrations::user_data_dir;
use crate::installer::windows_env::{
    detect_path_executables, find_running_xflot_processes, is_cli_in_any_registry_path,
    is_startup_registered, read_registered_install_location,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use windows::core::HSTRING;
use windows::Win32::System::LibraryLoader::LoadLibraryW;
use windows::Win32::Foundation::FreeLibrary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckSeverity {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckSeverity,
    pub summary: String,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub healthy: bool,
    pub running_version: String,
    pub running_build: u64,
    pub install_dir: Option<String>,
    pub installed_version: Option<String>,
    pub installed_build: Option<u64>,
    pub checks: Vec<DoctorCheck>,
}

pub fn run_doctor() -> DoctorReport {
    let cur = BuildMetadata::current();
    let mut checks = Vec::new();

    // 1. Resolve installed location & manifest
    let (scope_opt, install_dir_opt, manifest_opt) = locate_install_and_manifest();
    let install_dir = install_dir_opt.clone();

    checks.push(if let Some(ref d) = install_dir {
        DoctorCheck {
            name: "Installation Directory".into(),
            status: CheckSeverity::Pass,
            summary: format!("{} ({})", d.display(), scope_opt.map(|s| s.label()).unwrap_or("Detected")),
            suggestion: None,
        }
    } else {
        DoctorCheck {
            name: "Installation Directory".into(),
            status: CheckSeverity::Warn,
            summary: "xflot is not globally installed yet".into(),
            suggestion: Some("Run `xflot install` or open Settings -> Installation -> Install Globally".into()),
        }
    });

    // 2. Installed version & build vs running CLI version
    let (inst_ver, inst_build) = match &manifest_opt {
        Some(m) => {
            let cmp = compare_builds(&m.build, &cur);
            let msg = match cmp {
                VersionComparison::SameBuild => format!(
                    "Installed v{} Build {} matches current CLI",
                    m.build.semver, m.build.build_number
                ),
                _ => format!(
                    "Installed v{} Build {} (CLI v{} Build {} — {})",
                    m.build.semver, m.build.build_number, cur.semver, cur.build_number, cmp.label()
                ),
            };
            checks.push(DoctorCheck {
                name: "Installed Version & Build".into(),
                status: if cmp == VersionComparison::SameBuild {
                    CheckSeverity::Pass
                } else {
                    CheckSeverity::Warn
                },
                summary: msg,
                suggestion: if cmp != VersionComparison::SameBuild {
                    Some("Run `xflot update` to synchronize installed binaries and CLI".into())
                } else {
                    None
                },
            });
            (Some(m.build.semver.clone()), Some(m.build.build_number))
        }
        None => {
            checks.push(DoctorCheck {
                name: "Installed Version & Build".into(),
                status: CheckSeverity::Warn,
                summary: "No install-manifest.json found".into(),
                suggestion: Some("Install or repair xflot to create an authoritative install manifest".into()),
            });
            (None, None)
        }
    };

    // 3. Executable Location & Working Directory Independence
    let cur_exe = std::env::current_exe().ok();
    checks.push(DoctorCheck {
        name: "CLI Executable Location".into(),
        status: CheckSeverity::Pass,
        summary: cur_exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Unknown".into()),
        suggestion: None,
    });

    // 4. PATH Registration
    let cli_dir_opt = install_dir.as_ref().map(|d| d.join("bin"));
    let (in_reg_path, path_scope) = cli_dir_opt
        .as_ref()
        .map(|d| is_cli_in_any_registry_path(d))
        .unwrap_or((false, None));
    checks.push(if in_reg_path {
        DoctorCheck {
            name: "Windows PATH Registration".into(),
            status: CheckSeverity::Pass,
            summary: format!(
                "CLI folder registered in {} PATH ({})",
                path_scope.map(|s| s.label()).unwrap_or("Registry"),
                cli_dir_opt.as_ref().map(|d| d.display().to_string()).unwrap_or_default()
            ),
            suggestion: Some("Restart already-open terminal windows if newly added".into()),
        }
    } else {
        DoctorCheck {
            name: "Windows PATH Registration".into(),
            status: CheckSeverity::Warn,
            summary: "CLI directory is not registered on Windows PATH".into(),
            suggestion: Some("Click 'Add CLI to PATH' in Settings -> Installation or run `xflot install`".into()),
        }
    });

    // 5. Duplicate / Conflicting Installations on PATH
    let path_exes = detect_path_executables();
    let expected_cli = cli_dir_opt.as_ref().map(|d| {
        crate::installer::windows_env::normalize_dir_for_cmp(&d.join("xflot.exe").to_string_lossy())
    });
    let conflicts: Vec<String> = path_exes
        .iter()
        .filter(|p| {
            let norm = crate::installer::windows_env::normalize_dir_for_cmp(&p.to_string_lossy());
            expected_cli.as_ref().map(|e| e != &norm).unwrap_or(false)
        })
        .map(|p| p.display().to_string())
        .collect();
    checks.push(if conflicts.is_empty() {
        DoctorCheck {
            name: "Duplicate / Conflicting Executables".into(),
            status: CheckSeverity::Pass,
            summary: format!("{} primary PATH command(s), 0 conflicts", path_exes.len()),
            suggestion: None,
        }
    } else {
        DoctorCheck {
            name: "Duplicate / Conflicting Executables".into(),
            status: CheckSeverity::Warn,
            summary: format!("Conflicting xflot binaries on PATH: {}", conflicts.join(", ")),
            suggestion: Some("Remove stale xflot directories from PATH to avoid shadowing global CLI".into()),
        }
    });

    // 6. Native Windows Runtime Dependencies
    let missing_dlls = check_native_dlls(&["d3d11.dll", "d2d1.dll", "dxgi.dll", "dcomp.dll", "d3dcompiler_47.dll"]);
    checks.push(if missing_dlls.is_empty() {
        DoctorCheck {
            name: "Native Graphics Dependencies".into(),
            status: CheckSeverity::Pass,
            summary: "d3d11, d2d1, dxgi, dcomp, d3dcompiler_47 loaded cleanly".into(),
            suggestion: None,
        }
    } else {
        DoctorCheck {
            name: "Native Graphics Dependencies".into(),
            status: CheckSeverity::Fail,
            summary: format!("Missing system DLLs: {}", missing_dlls.join(", ")),
            suggestion: Some("Install DirectX End-User / Windows Graphics Feature on Demand".into()),
        }
    });

    // 7. Installation Integrity (SHA-256)
    let integrity: Option<IntegrityReport> = install_dir
        .as_ref()
        .and_then(|d| manifest_opt.as_ref().map(|m| m.verify_directory(d)));
    checks.push(match integrity {
        Some(rep) if rep.valid => DoctorCheck {
            name: "Installation Integrity".into(),
            status: CheckSeverity::Pass,
            summary: rep.detail,
            suggestion: None,
        },
        Some(rep) => DoctorCheck {
            name: "Installation Integrity".into(),
            status: CheckSeverity::Fail,
            summary: rep.detail,
            suggestion: Some("Run `xflot repair` or click Repair Installation to restore clean binaries & shaders".into()),
        },
        None => DoctorCheck {
            name: "Installation Integrity".into(),
            status: CheckSeverity::Warn,
            summary: "Cannot verify manifest hashes until installed globally".into(),
            suggestion: Some("Run `xflot install`".into()),
        },
    });

    // 8. IPC Connectivity & Running Processes
    let running = find_running_xflot_processes();
    let pipe_ok = NamedPipeClient::is_listening(DEFAULT_PIPE_NAME);
    checks.push(if pipe_ok {
        DoctorCheck {
            name: "IPC & Running Application".into(),
            status: CheckSeverity::Pass,
            summary: format!("Named Pipe listening ({} running xflot.exe process)", running.len()),
            suggestion: None,
        }
    } else {
        DoctorCheck {
            name: "IPC & Running Application".into(),
            status: CheckSeverity::Warn,
            summary: format!("AI Bridge Named Pipe not reachable (running processes: {})", running.len()),
            suggestion: Some("Run `xflot start` to launch the Dynamic Island background host".into()),
        }
    });

    // 9. AppData Read/Write Access
    let data_dir = user_data_dir();
    let probe = data_dir.join(".doctor_write_test.tmp");
    let data_ok = std::fs::create_dir_all(&data_dir).is_ok()
        && std::fs::write(&probe, b"ok").is_ok()
        && std::fs::remove_file(&probe).is_ok();
    checks.push(if data_ok {
        DoctorCheck {
            name: "Application Data Access".into(),
            status: CheckSeverity::Pass,
            summary: format!("Read/write verified: {}", data_dir.display()),
            suggestion: None,
        }
    } else {
        DoctorCheck {
            name: "Application Data Access".into(),
            status: CheckSeverity::Fail,
            summary: format!("Cannot write to {}", data_dir.display()),
            suggestion: Some("Check user permissions on %APPDATA%\\xflot".into()),
        }
    });

    // 10. MCP Server & Startup Registration
    let clients = detect_all_ai_clients();
    let configured_cnt = clients.iter().filter(|c| c.xflot_configured).count();
    let detected_cnt = clients.iter().filter(|c| c.client_installed).count();
    let mcp_bin_exists = install_dir
        .as_ref()
        .map(|d| d.join("bin").join("xflot.exe").exists())
        .or_else(|| cur_exe.as_ref().map(|p| p.exists()))
        .unwrap_or(false);
    checks.push(if mcp_bin_exists {
        DoctorCheck {
            name: "MCP Bridge & AI Clients".into(),
            status: CheckSeverity::Pass,
            summary: format!(
                "MCP binary ready · {}/{} detected AI clients configured",
                configured_cnt, detected_cnt
            ),
            suggestion: if detected_cnt > configured_cnt {
                Some("Configure remaining clients via Settings -> Installation -> AI Integration".into())
            } else {
                None
            },
        }
    } else {
        DoctorCheck {
            name: "MCP Bridge & AI Clients".into(),
            status: CheckSeverity::Fail,
            summary: "CLI / MCP executable missing".into(),
            suggestion: Some("Run `xflot repair`".into()),
        }
    });

    let startup = is_startup_registered(None);
    checks.push(if let Some((sc, val)) = startup {
        DoctorCheck {
            name: "Windows Startup Registration".into(),
            status: CheckSeverity::Pass,
            summary: format!("Enabled ({}) -> {}", sc.label(), val),
            suggestion: None,
        }
    } else {
        DoctorCheck {
            name: "Windows Startup Registration".into(),
            status: CheckSeverity::Warn,
            summary: "Start with Windows is disabled".into(),
            suggestion: Some("Enable 'Start with Windows' on the Installation or Behavior settings page".into()),
        }
    });

    let healthy = !checks.iter().any(|c| c.status == CheckSeverity::Fail);
    DoctorReport {
        healthy,
        running_version: cur.semver,
        running_build: cur.build_number,
        install_dir: install_dir.map(|p| p.display().to_string()),
        installed_version: inst_ver,
        installed_build: inst_build,
        checks,
    }
}

pub fn locate_install_and_manifest() -> (Option<InstallScope>, Option<PathBuf>, Option<InstallManifest>) {
    if let Some((scope, reg_dir)) = read_registered_install_location() {
        let m = InstallManifest::load_from_dir(&reg_dir);
        return (Some(scope), Some(reg_dir), m);
    }
    for scope in [InstallScope::CurrentUser, InstallScope::AllUsers] {
        let dir = scope.default_install_dir();
        if let Some(m) = InstallManifest::load_from_dir(&dir) {
            return (Some(scope), Some(dir), Some(m));
        }
        if dir.join("xflot.exe").exists() {
            return (Some(scope), Some(dir), None);
        }
    }
    (None, None, None)
}

fn check_native_dlls(names: &[&str]) -> Vec<String> {
    let mut missing = Vec::new();
    for name in names {
        let wide = HSTRING::from(*name);
        unsafe {
            match LoadLibraryW(&wide) {
                Ok(h) => {
                    let _ = FreeLibrary(h);
                }
                Err(_) => missing.push((*name).to_string()),
            }
        }
    }
    missing
}
