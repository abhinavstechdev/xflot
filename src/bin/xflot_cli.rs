use serde_json::{json, Value};
use std::path::PathBuf;
use xflot::bridge::dispatcher::all_tool_descriptors;
use xflot::bridge::generate_client_config_snippet;
use xflot::bridge::ipc::{bridge_token_path, NamedPipeClient, DEFAULT_PIPE_NAME};
use xflot::bridge::mcp::{run_local_http_server, run_stdio_server};
use xflot::bridge::permissions::{BridgePermission, PermissionManager};
use xflot::bridge::protocol::{BridgeRequest, ClientIdentity};
use xflot::core::config::{Config, ReleaseChannel};
use xflot::core::version::BuildMetadata;
use xflot::installer::ai_clients::{
    configure_client_integration, detect_all_ai_clients, disconnect_client_at_path,
    generate_snippet_for_client, preferred_mcp_command, resolve_installed_cli_path,
    test_mcp_roundtrip_cli, AiClientKind, client_config_path,
};
use xflot::installer::doctor::{locate_install_and_manifest, run_doctor, CheckSeverity};
use xflot::installer::manifest::{CandidatePackage, InstallScope};
use xflot::installer::ops::{
    detect_installation_state, install_or_update, repair_installation, rollback_to_previous,
    uninstall_installation, InstallOptions,
};
use xflot::installer::updater::{
    active_installed_or_running_build, check_for_updates, download_and_verify_update,
    launch_verified_update_installer, load_update_state,
};
use xflot::installer::windows_env::{
    find_running_xflot_processes, is_elevated, launch_detached, normalize_dir_for_cmp,
    request_elevated_relaunch,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let mut json_mode = false;
    let mut client_id = "xflot-cli".to_string();
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json_mode = true;
                i += 1;
            }
            "--client" => {
                if let Some(v) = args.get(i + 1) {
                    client_id = v.clone();
                    i += 2;
                } else {
                    exit_err(json_mode, 2, "INVALID_INPUT", "--client requires a value");
                }
            }
            "--pipe" => {
                if let Some(v) = args.get(i + 1) {
                    pipe_name = v.clone();
                    i += 2;
                } else {
                    exit_err(json_mode, 2, "INVALID_INPUT", "--pipe requires a value");
                }
            }
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }

    if positional.is_empty() {
        handle_bare_invocation(json_mode, &pipe_name, &client_id);
        return;
    }

    let cmd = positional[0].as_str();
    let rest = &positional[1..];

    if cmd == "-h" || cmd == "--help" || cmd == "help" {
        print_usage();
        return;
    }
    if rest.iter().any(|a| a == "-h" || a == "--help") && cmd != "call" {
        print_command_help(cmd);
        return;
    }

    if cmd == "-V" || cmd == "--version" || cmd == "version" {
        handle_version(json_mode);
        return;
    }

    // --- Process Lifecycle Commands ---
    match cmd {
        "start" => {
            handle_start(json_mode, &pipe_name, flag_val(rest, "--tab"));
            return;
        }
        "stop" => {
            handle_stop(json_mode, &pipe_name);
            return;
        }
        "restart" => {
            handle_stop(json_mode, &pipe_name);
            std::thread::sleep(std::time::Duration::from_millis(250));
            handle_start(json_mode, &pipe_name, None);
            return;
        }
        "settings" => {
            let tab = flag_val(rest, "--tab");
            handle_settings(json_mode, &pipe_name, &client_id, tab);
            return;
        }
        "doctor" => {
            handle_doctor(json_mode);
            return;
        }
        "install" => {
            handle_install_cmd(rest, json_mode, false);
            return;
        }
        "update" => {
            handle_update_cmd(rest, json_mode);
            return;
        }
        "repair" => {
            handle_repair_cmd(rest, json_mode);
            return;
        }
        "rollback" => {
            handle_rollback_cmd(json_mode);
            return;
        }
        "uninstall" => {
            handle_uninstall_cmd(rest, json_mode);
            return;
        }
        "tools" => {
            // `xflot tools` or `xflot tools list` works even offline cleanly!
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            if sub == "list" {
                let tools = all_tool_descriptors();
                if json_mode {
                    print_val(true, &json!({ "count": tools.len(), "tools": tools }));
                } else {
                    println!("xflot AI Bridge Tools ({}):", tools.len());
                    for t in &tools {
                        println!("  {:<28} [{} · perm: {}] {}", t.name, t.category, t.required_permission, t.description);
                    }
                }
                return;
            }
            exit_err(json_mode, 2, "INVALID_INPUT", &format!("Unknown tools subcommand '{}'", sub));
        }
        "mcp" => {
            handle_mcp_cmd(rest, json_mode, &pipe_name, &client_id);
            return;
        }
        _ => {}
    }

    // Offline-capable bridge management helpers
    if cmd == "bridge" && !rest.is_empty() {
        match rest[0].as_str() {
            "config" => {
                let target = rest.get(1).map(|s| s.as_str()).unwrap_or("generic");
                let exe = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_string());
                println!("{}", generate_client_config_snippet(target, exe.as_deref()));
                return;
            }
            "grant" => {
                let target_client = flag_val(rest, "--client").unwrap_or_else(|| "xflot-cli".to_string());
                let mut pm = PermissionManager::new();
                if has_flag(rest, "--workspace") {
                    pm.grant_workspace_defaults(&target_client);
                }
                if has_flag(rest, "--destructive") {
                    pm.set_allow_destructive(&target_client, true);
                }
                if let Some(perm_str) = flag_val(rest, "--permission") {
                    let Some(perm) = BridgePermission::from_str_name(&perm_str) else {
                        exit_err(json_mode, 2, "INVALID_INPUT", &format!("Unknown permission '{}'", perm_str));
                    };
                    pm.grant_permission(&target_client, perm);
                }
                print_val(json_mode, &json!({ "granted": true, "client": target_client }));
                return;
            }
            "revoke" => {
                let target_client = flag_val(rest, "--client").unwrap_or_else(|| "xflot-cli".to_string());
                let mut pm = PermissionManager::new();
                if let Some(perm_str) = flag_val(rest, "--permission") {
                    let Some(perm) = BridgePermission::from_str_name(&perm_str) else {
                        exit_err(json_mode, 2, "INVALID_INPUT", &format!("Unknown permission '{}'", perm_str));
                    };
                    pm.revoke_permission(&target_client, perm);
                } else {
                    pm.revoke_client(&target_client);
                }
                print_val(json_mode, &json!({ "revoked": true, "client": target_client }));
                return;
            }
            "clients" => {
                let pm = PermissionManager::new();
                print_val(json_mode, &json!({ "clients": pm.list_clients() }));
                return;
            }
            "token-path" => {
                println!("{}", bridge_token_path().display());
                return;
            }
            _ => {}
        }
    }

    let (method, params) = match parse_cli_command(cmd, rest) {
        Ok(pair) => pair,
        Err(msg) => exit_err(json_mode, 2, "INVALID_INPUT", &msg),
    };

    let req = BridgeRequest {
        id: "cli-1".to_string(),
        client: ClientIdentity {
            client_id: client_id.clone(),
            client_name: Some(client_id),
            client_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            transport: Some("cli-pipe".to_string()),
        },
        method,
        params,
    };

    match NamedPipeClient::send(&pipe_name, &req, 5000) {
        Ok(resp) => {
            if resp.ok {
                let val = resp.result.unwrap_or_else(|| json!({}));
                print_val(json_mode, &val);
            } else {
                let err = resp.error.unwrap();
                if json_mode {
                    println!("{}", serde_json::to_string_pretty(&err).unwrap_or_default());
                } else {
                    eprintln!("Error [{}]: {}", err.code, err.message);
                }
                std::process::exit(err.exit_code.max(1));
            }
        }
        Err(msg) => {
            exit_err(json_mode, 1, "CONNECTION_FAILED", &msg);
        }
    }
}

fn handle_bare_invocation(json_mode: bool, pipe_name: &str, client_id: &str) {
    let cur = BuildMetadata::current();
    let st = detect_installation_state(Some(&cur), None);
    let pipe_ok = NamedPipeClient::is_listening(pipe_name);
    if json_mode {
        let live = if pipe_ok {
            NamedPipeClient::send(
                pipe_name,
                &BridgeRequest {
                    id: "cli-bare".into(),
                    client: ClientIdentity {
                        client_id: client_id.to_string(),
                        client_name: Some("xflot CLI".into()),
                        client_version: Some(cur.semver.clone()),
                        transport: Some("cli-pipe".into()),
                    },
                    method: "state.get".into(),
                    params: json!({}),
                },
                1500,
            )
            .ok()
            .and_then(|r| r.result)
        } else {
            None
        };
        print_val(
            true,
            &json!({
                "version": cur.semver,
                "build": cur.build_number,
                "installed": st.installed,
                "install_dir": st.install_dir,
                "running": pipe_ok,
                "state": live,
            }),
        );
        return;
    }

    println!("xflot v{} (Build {}, {} · {})", cur.semver, cur.build_number, cur.release_channel, cur.git_commit);
    if st.installed {
        println!("Installed: {} ({})", st.install_dir.display(), st.scope.label());
    } else {
        println!("Status   : Not installed globally (run `xflot install` to set up global CLI & PATH)");
    }
    println!(
        "Runtime  : {}",
        if pipe_ok { "Running (AI Bridge listening)" } else { "Not running (run `xflot start`)" }
    );
    println!();
    print_usage();
}

fn handle_version(json_mode: bool) {
    let cur = BuildMetadata::current();
    let st = detect_installation_state(Some(&cur), None);
    if json_mode {
        print_val(
            true,
            &json!({
                "cli_version": cur.semver,
                "cli_build": cur.build_number,
                "build_timestamp": cur.build_timestamp,
                "git_commit": cur.git_commit,
                "release_channel": cur.release_channel,
                "installed": st.installed,
                "install_dir": st.install_dir,
                "installed_version": st.installed_build.as_ref().map(|b| b.semver.clone()),
                "installed_build": st.installed_build.as_ref().map(|b| b.build_number),
            }),
        );
    } else {
        println!(
            "xflot v{} (Build {}, {}, commit {}, built {})",
            cur.semver, cur.build_number, cur.release_channel, cur.git_commit, cur.build_timestamp
        );
        if let Some(inst) = st.installed_build {
            println!("Installed: v{} (Build {}) at {}", inst.semver, inst.build_number, st.install_dir.display());
        }
    }
}

fn resolve_gui_executable() -> Option<PathBuf> {
    let cur_exe = std::env::current_exe().ok();
    let cur_norm = cur_exe
        .as_ref()
        .map(|p| normalize_dir_for_cmp(&p.to_string_lossy()));

    let mut cands = Vec::new();
    if let (_, Some(dir), _) = locate_install_and_manifest() {
        cands.push(dir.join("xflot.exe"));
    }
    if let Some(ref exe) = cur_exe {
        if let Some(dir) = exe.parent() {
            if let Some(parent) = dir.parent() {
                cands.push(parent.join("xflot.exe"));
            }
            cands.push(dir.join("xflot.exe"));
        }
    }
    for c in cands {
        if !c.is_file() {
            continue;
        }
        let norm = normalize_dir_for_cmp(&c.to_string_lossy());
        if cur_norm.as_ref() != Some(&norm) {
            return Some(c);
        }
    }
    None
}

fn handle_start(json_mode: bool, pipe_name: &str, settings_tab: Option<String>) {
    let running = find_running_xflot_processes();
    if !running.is_empty() && NamedPipeClient::is_listening(pipe_name) {
        print_val(
            json_mode,
            &json!({ "started": false, "already_running": true, "pid": running[0].0 }),
        );
        return;
    }
    let Some(gui_exe) = resolve_gui_executable() else {
        exit_err(
            json_mode,
            4,
            "NOT_FOUND",
            "Could not locate main xflot.exe binary; run `xflot install` first.",
        );
    };
    let work_dir = gui_exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    let mut launch_args: Vec<String> = Vec::new();
    if let Some(ref tab) = settings_tab {
        launch_args.push("--open-settings".into());
        launch_args.push(tab.clone());
    }
    let arg_refs: Vec<&str> = launch_args.iter().map(|s| s.as_str()).collect();
    match launch_detached(&gui_exe, &arg_refs, work_dir, false) {
        Ok(pid) => {
            print_val(
                json_mode,
                &json!({ "started": true, "pid": pid, "exe": gui_exe }),
            );
        }
        Err(e) => exit_err(json_mode, 1, "LAUNCH_FAILED", &e),
    }
}

fn handle_stop(json_mode: bool, pipe_name: &str) {
    let running = find_running_xflot_processes();
    if running.is_empty() {
        print_val(json_mode, &json!({ "stopped": false, "was_running": false }));
        return;
    }
    if NamedPipeClient::is_listening(pipe_name) {
        let _ = NamedPipeClient::send(
            pipe_name,
            &BridgeRequest {
                id: "cli-stop".into(),
                client: ClientIdentity {
                    client_id: "xflot-cli".into(),
                    client_name: Some("xflot CLI".into()),
                    client_version: Some(env!("CARGO_PKG_VERSION").into()),
                    transport: Some("cli-pipe".into()),
                },
                method: "system.shutdown".into(),
                params: json!({}),
            },
            3000,
        );
    }
    for _ in 0..30 {
        if find_running_xflot_processes().is_empty() {
            print_val(json_mode, &json!({ "stopped": true, "was_running": true }));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    exit_err(json_mode, 1, "TIMEOUT", "Timed out waiting for xflot.exe to shut down cleanly");
}

fn handle_settings(json_mode: bool, pipe_name: &str, client_id: &str, tab: Option<String>) {
    if NamedPipeClient::is_listening(pipe_name) {
        let req = BridgeRequest {
            id: "cli-settings".into(),
            client: ClientIdentity {
                client_id: client_id.to_string(),
                client_name: Some(client_id.to_string()),
                client_version: Some(env!("CARGO_PKG_VERSION").into()),
                transport: Some("cli-pipe".into()),
            },
            method: "system.open_settings".into(),
            params: json!({ "category": tab }),
        };
        if let Ok(resp) = NamedPipeClient::send(pipe_name, &req, 3000) {
            if resp.ok {
                print_val(json_mode, &resp.result.unwrap_or_else(|| json!({"opened": true})));
                return;
            }
        }
    }
    handle_start(json_mode, pipe_name, Some(tab.unwrap_or_else(|| "appearance".into())));
}

fn handle_doctor(json_mode: bool) {
    let rep = run_doctor();
    if json_mode {
        print_val(true, &serde_json::to_value(&rep).unwrap_or_else(|_| json!({})));
    } else {
        println!(
            "xflot Doctor — CLI v{} (Build {}) · Overall: {}",
            rep.running_version,
            rep.running_build,
            if rep.healthy { "HEALTHY" } else { "ISSUES DETECTED" }
        );
        if let (Some(iv), Some(ib), Some(dir)) = (&rep.installed_version, rep.installed_build, &rep.install_dir) {
            println!("Installed: v{} (Build {}) at {}", iv, ib, dir);
        }
        println!();
        for c in &rep.checks {
            let tag = match c.status {
                CheckSeverity::Pass => "[PASS]",
                CheckSeverity::Warn => "[WARN]",
                CheckSeverity::Fail => "[FAIL]",
            };
            println!("{} {:<36} {}", tag, c.name, c.summary);
            if let Some(ref sug) = c.suggestion {
                println!("       -> Fix: {}", sug);
            }
        }
    }
    if !rep.healthy {
        std::process::exit(1);
    }
}

fn handle_update_cmd(rest: &[String], json_mode: bool) {
    if has_flag(rest, "--rollback") {
        handle_rollback_cmd(json_mode);
        return;
    }

    if flag_val(rest, "--from").is_some() {
        handle_install_cmd(rest, json_mode, true);
        return;
    }

    let mut cfg = Config::load();
    let mut channel_changed = false;
    if let Some(ch_raw) = flag_val(rest, "--channel") {
        let new_ch = match ch_raw.trim().to_ascii_lowercase().as_str() {
            "stable" | "prod" | "release" => ReleaseChannel::Stable,
            "dev" | "development" | "nightly" | "prerelease" => ReleaseChannel::Dev,
            other => exit_err(
                json_mode,
                2,
                "INVALID_CHANNEL",
                &format!("Unknown channel '{}'. Expected 'stable' or 'dev'.", other),
            ),
        };
        if cfg.update.channel != new_ch {
            cfg.update.channel = new_ch;
            cfg.update.cached_etag = None;
            channel_changed = true;
            let _ = cfg.save();
        }
    }

    let want_status = has_flag(rest, "--status");
    let want_check = has_flag(rest, "--check");
    let want_download = has_flag(rest, "--download");
    let want_install = has_flag(rest, "--install");
    let allow_downgrade = has_flag(rest, "--allow-downgrade");

    if channel_changed && !want_status && !want_check && !want_download && !want_install {
        print_val(
            json_mode,
            &json!({
                "ok": true,
                "channel": cfg.update.channel.as_str(),
                "label": cfg.update.channel.label(),
            }),
        );
        return;
    }

    if want_status {
        let inst = active_installed_or_running_build();
        let st = load_update_state();
        if json_mode {
            print_val(
                true,
                &json!({
                    "ok": true,
                    "installed": {
                        "version": inst.semver,
                        "build": inst.build_number,
                        "channel": inst.release_channel,
                    },
                    "preferences": cfg.update,
                    "state": st,
                }),
            );
        } else {
            println!(
                "Installed: v{} (Build {}) · Configured Channel: {} · Freq: {} · AutoCheck: {}",
                inst.semver,
                inst.build_number,
                cfg.update.channel.label(),
                cfg.update.check_frequency.label(),
                cfg.update.auto_check
            );
            if let Some(chk) = st.last_check {
                println!(
                    "Last Check ({}): remote {} ({}) — update_available={}",
                    chk.channel.label(),
                    chk.remote.display_label(),
                    chk.comparison,
                    chk.update_available
                );
            }
            if let Some(dl) = st.downloaded {
                println!(
                    "Downloaded Verified Installer: {} ({})",
                    dl.local_installer_path.display(),
                    dl.authenticity.label()
                );
            }
        }
        return;
    }

    if !want_check && !want_download && !want_install {
        // Default `xflot update` with no flags checks remote GitHub releases for the configured channel
        // (matching `xflot update --check`) rather than failing on missing local build artifacts.
    }

    let summary = match check_for_updates(
        cfg.update.channel,
        if want_check { None } else { cfg.update.cached_etag.as_deref() },
        cfg.update.skipped_version.as_deref(),
    ) {
        Ok(s) => {
            cfg.update.last_check_epoch = s.checked_epoch;
            if let Some(ref et) = s.etag {
                cfg.update.cached_etag = Some(et.clone());
            }
            let _ = cfg.save();
            s
        }
        Err(e) => {
            let code = match &e {
                xflot::installer::updater::UpdateError::RateLimited { .. } => "RATE_LIMITED",
                xflot::installer::updater::UpdateError::OfflineOrNetwork(_) => "NETWORK_ERROR",
                xflot::installer::updater::UpdateError::NoReleaseFound(_) => "NOT_FOUND",
                xflot::installer::updater::UpdateError::VerificationFailed(_) => "VERIFICATION_FAILED",
                _ => "UPDATE_CHECK_FAILED",
            };
            exit_err(json_mode, 1, code, &e.to_string());
        }
    };

    if !want_download && !want_install {
        if json_mode {
            print_val(true, &json!({ "ok": true, "summary": summary }));
        } else {
            println!(
                "Channel: {} · Installed: {} · Latest: {} [{}] · {}",
                summary.channel.label(),
                summary.installed_build.display_version_build(),
                summary.remote.display_label(),
                summary.remote.tag_name,
                summary.comparison
            );
            if let Some(ref h) = summary.remote.expected_sha256 {
                println!("Expected SHA-256: {}", h);
            }
            if !summary.remote.release_notes.trim().is_empty() {
                println!("\nRelease Notes:\n{}", summary.remote.release_notes.trim());
            }
        }
        return;
    }

    if !summary.update_available && !allow_downgrade && !want_download {
        print_val(
            json_mode,
            &json!({
                "ok": true,
                "up_to_date": true,
                "installed": summary.installed_build,
                "remote": summary.remote,
            }),
        );
        return;
    }

    let dl = {
        let st = load_update_state();
        if let Some(existing) = st.downloaded {
            if existing.release.tag_name == summary.remote.tag_name
                && existing.release.build.build_number == summary.remote.build.build_number
                && existing.local_installer_path.is_file()
            {
                existing
            } else {
                match download_and_verify_update(&summary.remote, None, allow_downgrade, |done, tot| {
                    if !json_mode {
                        let pct = tot.filter(|&t| t > 0).map(|t| (done * 100) / t).unwrap_or(0);
                        eprint!("\rDownloading {}: {}% ({} bytes)   ", summary.remote.display_label(), pct, done);
                    }
                }) {
                    Ok(d) => {
                        if !json_mode {
                            eprintln!();
                        }
                        d
                    }
                    Err(e) => exit_err(json_mode, 1, "DOWNLOAD_FAILED", &e.to_string()),
                }
            }
        } else {
            match download_and_verify_update(&summary.remote, None, allow_downgrade, |done, tot| {
                if !json_mode {
                    let pct = tot.filter(|&t| t > 0).map(|t| (done * 100) / t).unwrap_or(0);
                    eprint!("\rDownloading {}: {}% ({} bytes)   ", summary.remote.display_label(), pct, done);
                }
            }) {
                Ok(d) => {
                    if !json_mode {
                        eprintln!();
                    }
                    d
                }
                Err(e) => exit_err(json_mode, 1, "DOWNLOAD_FAILED", &e.to_string()),
            }
        }
    };

    if want_download && !want_install {
        print_val(json_mode, &json!({ "ok": true, "downloaded": dl }));
        return;
    }

    match launch_verified_update_installer(&dl, allow_downgrade, false, true) {
        Ok(pid) => print_val(
            json_mode,
            &json!({
                "ok": true,
                "launched_installer_pid": pid,
                "installer_path": dl.local_installer_path,
                "sha256": dl.verified_sha256,
                "authenticity": dl.authenticity,
                "target_version": dl.release.build.semver,
                "target_build": dl.release.build.build_number,
            }),
        ),
        Err(e) => exit_err(json_mode, 1, "INSTALL_FAILED", &e.to_string()),
    }
}

fn handle_install_cmd(rest: &[String], json_mode: bool, is_update: bool) {
    let all_users = has_flag(rest, "--all-users");
    let scope = if all_users {
        InstallScope::AllUsers
    } else if !is_update {
        InstallScope::CurrentUser
    } else {
        locate_install_and_manifest()
            .0
            .unwrap_or(InstallScope::CurrentUser)
    };

    if scope == InstallScope::AllUsers && !is_elevated() {
        if let Ok(exe) = std::env::current_exe() {
            let raw_args: Vec<String> = std::env::args().skip(1).collect();
            let refs: Vec<&str> = raw_args.iter().map(|s| s.as_str()).collect();
            match request_elevated_relaunch(&exe, &refs) {
                Ok(_) => {
                    print_val(json_mode, &json!({ "elevated_relaunch": true }));
                    return;
                }
                Err(e) => exit_err(json_mode, 3, "ELEVATION_FAILED", &e),
            }
        }
    }

    let from_opt = flag_val(rest, "--from").map(|s| {
        if s.eq_ignore_ascii_case("local-package") {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_else(|| PathBuf::from("."))
        } else {
            PathBuf::from(s)
        }
    });

    let pkg = match CandidatePackage::discover_local(from_opt.as_deref()) {
        Ok(p) => p,
        Err(e) => exit_err(json_mode, 4, "PACKAGE_NOT_FOUND", &e),
    };

    let existing_m = locate_install_and_manifest().2;
    let opts = InstallOptions {
        scope,
        custom_dir: flag_val(rest, "--dir").map(PathBuf::from),
        add_to_path: !has_flag(rest, "--no-path"),
        start_with_windows: if has_flag(rest, "--startup") {
            true
        } else {
            existing_m.as_ref().map(|m| m.start_with_windows).unwrap_or(false)
        },
        start_menu_shortcut: !has_flag(rest, "--no-start-menu"),
        desktop_shortcut: has_flag(rest, "--desktop")
            || existing_m.as_ref().map(|m| m.desktop_shortcut).unwrap_or(false),
        register_uninstall: !has_flag(rest, "--no-uninstall-entry"),
        launch_after: has_flag(rest, "--launch"),
        allow_downgrade: has_flag(rest, "--allow-downgrade"),
        ..Default::default()
    };

    let res = install_or_update(&pkg, &opts, &mut |ev| {
        if !json_mode {
            eprintln!("[{:>3}%] {}: {}", (ev.fraction * 100.0).round() as u32, ev.stage, ev.detail);
        }
    });
    match res {
        Ok(out) => {
            if json_mode {
                print_val(
                    true,
                    &json!({
                        "ok": true,
                        "action": out.action,
                        "scope": out.scope.label(),
                        "install_dir": out.install_dir,
                        "cli_dir": out.cli_dir,
                        "version": out.build.semver,
                        "build": out.build.build_number,
                        "previous_build": out.previous_build.map(|b| b.build_number),
                        "files_installed": out.files_installed,
                        "path_updated": out.path_updated,
                        "relaunched_pid": out.relaunched_pid,
                    }),
                );
            } else {
                println!(
                    "xflot {} succeeded: {} at {}",
                    out.action,
                    out.build.display_version_build(),
                    out.install_dir.display()
                );
                if out.path_updated {
                    println!("Added {} to Windows PATH. Open a new terminal window to use `xflot` globally.", out.cli_dir.display());
                }
            }
        }
        Err(e) => exit_err(json_mode, 1, "INSTALL_FAILED", &e),
    }
}

fn handle_repair_cmd(rest: &[String], json_mode: bool) {
    let from_opt = flag_val(rest, "--from").map(PathBuf::from);
    let (sc_opt, dir_opt, m_opt) = locate_install_and_manifest();

    // When repairing an installed instance without --from, delegate to the embedded
    // installer payload stored inside xflot-uninstall.exe so corrupted files on disk
    // are restored from pristine signed/checksummed embedded artifacts.
    if from_opt.is_none() {
        if let Some(ref inst_dir) = dir_opt {
            let embedded_setup = inst_dir.join("xflot-uninstall.exe");
            if embedded_setup.is_file() {
                let worker = std::env::temp_dir().join(format!(
                    "xflot_repair_worker_{}.exe",
                    std::process::id()
                ));
                if std::fs::copy(&embedded_setup, &worker).is_ok() {
                    let mut args = vec!["--repair", "--quiet"];
                    if has_flag(rest, "--launch") {
                        args.push("--launch");
                    }
                    let status = std::process::Command::new(&worker).args(&args).status();
                    let _ = std::fs::remove_file(&worker);
                    match status {
                        Ok(st) if st.success() => {
                            let refreshed = detect_installation_state(None, None);
                            let ver = refreshed
                                .installed_build
                                .as_ref()
                                .map(|b| b.semver.clone())
                                .unwrap_or_else(|| BuildMetadata::current().semver);
                            let bnum = refreshed
                                .installed_build
                                .as_ref()
                                .map(|b| b.build_number)
                                .unwrap_or_else(|| BuildMetadata::current().build_number);
                            print_val(
                                json_mode,
                                &json!({ "repaired": true, "install_dir": refreshed.install_dir, "version": ver, "build": bnum }),
                            );
                            return;
                        }
                        Ok(st) => exit_err(
                            json_mode,
                            1,
                            "REPAIR_FAILED",
                            &format!("Embedded repair worker exited with status {}", st),
                        ),
                        Err(e) => exit_err(
                            json_mode,
                            1,
                            "REPAIR_FAILED",
                            &format!("Failed launching embedded repair worker: {}", e),
                        ),
                    }
                }
            }
        }
    }

    let pkg = match CandidatePackage::discover_local(from_opt.as_deref()) {
        Ok(p) => p,
        Err(e) => exit_err(json_mode, 4, "PACKAGE_NOT_FOUND", &e),
    };
    let scope = if has_flag(rest, "--all-users") {
        InstallScope::AllUsers
    } else {
        sc_opt.unwrap_or(InstallScope::CurrentUser)
    };
    let opts = InstallOptions {
        scope,
        custom_dir: dir_opt,
        start_with_windows: m_opt.as_ref().map(|m| m.start_with_windows).unwrap_or(false),
        desktop_shortcut: m_opt.as_ref().map(|m| m.desktop_shortcut).unwrap_or(false),
        ..Default::default()
    };
    match repair_installation(&pkg, &opts, &mut |_| {}) {
        Ok(out) => print_val(
            json_mode,
            &json!({ "repaired": true, "install_dir": out.install_dir, "version": out.build.semver, "build": out.build.build_number }),
        ),
        Err(e) => exit_err(json_mode, 1, "REPAIR_FAILED", &e),
    }
}

fn handle_rollback_cmd(json_mode: bool) {
    let (_, dir_opt, _) = locate_install_and_manifest();
    let Some(dir) = dir_opt else {
        exit_err(json_mode, 4, "NOT_FOUND", "No xflot installation found to roll back");
    };
    match rollback_to_previous(&dir, false, false, &mut |_| {}) {
        Ok(b) => print_val(
            json_mode,
            &json!({ "rolled_back": true, "version": b.semver, "build": b.build_number }),
        ),
        Err(e) => exit_err(json_mode, 1, "ROLLBACK_FAILED", &e),
    }
}

fn handle_uninstall_cmd(rest: &[String], json_mode: bool) {
    let (sc_opt, dir_opt, _) = locate_install_and_manifest();
    let Some(dir) = dir_opt else {
        exit_err(json_mode, 4, "NOT_FOUND", "No xflot installation detected");
    };
    let scope = sc_opt.unwrap_or(InstallScope::CurrentUser);
    if scope == InstallScope::AllUsers && !is_elevated() {
        if let Ok(exe) = std::env::current_exe() {
            let raw_args: Vec<String> = std::env::args().skip(1).collect();
            let refs: Vec<&str> = raw_args.iter().map(|s| s.as_str()).collect();
            match request_elevated_relaunch(&exe, &refs) {
                Ok(_) => {
                    print_val(json_mode, &json!({ "elevated_relaunch": true }));
                    return;
                }
                Err(e) => exit_err(json_mode, 3, "ELEVATION_FAILED", &e),
            }
        }
    }
    let remove_data = has_flag(rest, "--remove-data");
    match uninstall_installation(scope, &dir, remove_data, false, false, &mut |_| {}) {
        Ok(_) => print_val(
            json_mode,
            &json!({ "uninstalled": true, "install_dir": dir, "user_data_preserved": !remove_data }),
        ),
        Err(e) => exit_err(json_mode, 1, "UNINSTALL_FAILED", &e),
    }
}

fn parse_ai_client_kind(s: &str) -> Option<AiClientKind> {
    match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
        "antigravity" | "google-antigravity" => Some(AiClientKind::Antigravity),
        "codex" | "openai-codex" => Some(AiClientKind::Codex),
        "opencode" => Some(AiClientKind::OpenCode),
        "claude" | "claude-code" => Some(AiClientKind::ClaudeCode),
        "vscode" | "vs-code" => Some(AiClientKind::VsCode),
        _ => None,
    }
}

fn handle_mcp_cmd(rest: &[String], json_mode: bool, pipe_name: &str, client_id: &str) {
    let sub = rest.first().map(|s| s.as_str()).unwrap_or("serve");
    let sub_args = if rest.is_empty() || rest[0].starts_with("--") {
        rest
    } else {
        &rest[1..]
    };

    if sub == "serve" || sub.starts_with("--") {
        let http_bind = flag_val(sub_args, "--http");
        let cid_opt = Some(client_id.to_string());
        let res = if let Some(addr) = http_bind {
            run_local_http_server(&addr, pipe_name.to_string(), cid_opt)
        } else {
            run_stdio_server(pipe_name.to_string(), cid_opt)
        };
        if let Err(e) = res {
            eprintln!("[xflot-mcp] {}", e);
            std::process::exit(1);
        }
        return;
    }

    if sub == "clients" {
        let clients = detect_all_ai_clients();
        let vals: Vec<Value> = clients
            .iter()
            .map(|c| {
                json!({
                    "id": c.kind.id(),
                    "name": c.kind.label(),
                    "installed": c.client_installed,
                    "configured": c.xflot_configured,
                    "config_path": c.config_path,
                    "status": c.status_summary,
                })
            })
            .collect();
        print_val(json_mode, &json!({ "clients": vals }));
        return;
    }

    if sub == "config" {
        let st = detect_installation_state(None, None);
        let cmd_str = preferred_mcp_command(st.path_configured, resolve_installed_cli_path().as_deref());
        let target = sub_args
            .first()
            .filter(|s| !s.starts_with("--"))
            .map(|s| s.as_str())
            .unwrap_or("antigravity");
        let Some(kind) = parse_ai_client_kind(target) else {
            exit_err(
                json_mode,
                2,
                "INVALID_INPUT",
                "Specify one of: antigravity, codex, opencode, claude-code, vscode",
            );
        };

        if has_flag(sub_args, "--configure") {
            let authorized = has_flag(sub_args, "--yes") || confirm_prompt(&format!(
                "Modify {} MCP config at '{}'?",
                kind.label(),
                client_config_path(kind).display()
            ));
            match configure_client_integration(kind, &cmd_str, authorized) {
                Ok(p) => print_val(json_mode, &json!({ "configured": true, "client": kind.id(), "config_path": p })),
                Err(e) => exit_err(json_mode, 3, "AUTH_OR_WRITE_FAILED", &e),
            }
            return;
        }
        if has_flag(sub_args, "--disconnect") {
            let p = client_config_path(kind);
            match disconnect_client_at_path(kind, &p, true) {
                Ok(rem) => print_val(json_mode, &json!({ "disconnected": rem, "client": kind.id(), "config_path": p })),
                Err(e) => exit_err(json_mode, 1, "DISCONNECT_FAILED", &e),
            }
            return;
        }
        if has_flag(sub_args, "--test") {
            let cli_exe = resolve_installed_cli_path()
                .unwrap_or_else(|| std::env::current_exe().unwrap_or_else(|_| PathBuf::from("xflot.exe")));
            match test_mcp_roundtrip_cli(&cli_exe, kind.id()) {
                Ok(msg) => print_val(json_mode, &json!({ "ok": true, "client": kind.id(), "detail": msg })),
                Err(e) => exit_err(json_mode, 1, "MCP_TEST_FAILED", &e),
            }
            return;
        }

        let snippet = generate_snippet_for_client(kind, &cmd_str);
        if json_mode {
            print_val(
                true,
                &json!({
                    "client": kind.id(),
                    "config_path": client_config_path(kind),
                    "command": cmd_str,
                    "snippet": snippet,
                }),
            );
        } else {
            println!("# {} ({})", kind.label(), client_config_path(kind).display());
            println!("{}", snippet);
        }
        return;
    }

    exit_err(json_mode, 2, "INVALID_INPUT", &format!("Unknown mcp subcommand '{}'", sub));
}

fn confirm_prompt(question: &str) -> bool {
    eprint!("{} [y/N]: ", question);
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_ok() {
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    } else {
        false
    }
}

fn parse_cli_command(cmd: &str, rest: &[String]) -> Result<(String, Value), String> {
    match cmd {
        "status" => Ok(("state.get".into(), json!({}))),
        "call" => {
            let tool = rest.first().ok_or("Missing tool name after 'call'")?.clone();
            let args_str = flag_val(rest, "--args").unwrap_or_else(|| "{}".to_string());
            let val: Value = serde_json::from_str(&args_str)
                .map_err(|e| format!("Invalid JSON in --args: {}", e))?;
            Ok((tool, val))
        }
        "notify" => {
            let title = flag_val(rest, "--title")
                .or_else(|| rest.first().filter(|s| !s.starts_with("--")).cloned())
                .ok_or("notify requires --title <text>")?;
            let mut obj = serde_json::Map::new();
            obj.insert("title".into(), json!(title));
            if let Some(sub) = flag_val(rest, "--subtitle") { obj.insert("subtitle".into(), json!(sub)); }
            if let Some(pri) = flag_val(rest, "--priority") { obj.insert("priority".into(), json!(pri)); }
            if let Some(key) = flag_val(rest, "--coalesce-key") { obj.insert("coalesce_key".into(), json!(key)); }
            if let Some(ms) = flag_val(rest, "--duration-ms").and_then(|s| s.parse::<u64>().ok()) {
                obj.insert("duration_ms".into(), json!(ms));
            }
            Ok(("notifications.send".into(), Value::Object(obj)))
        }
        "notes" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => {
                    let mut obj = serde_json::Map::new();
                    if let Some(f) = flag_val(r, "--folder") { obj.insert("folder".into(), json!(f)); }
                    if let Some(t) = flag_val(r, "--tag") { obj.insert("tag".into(), json!(t)); }
                    Ok(("notes.list".into(), Value::Object(obj)))
                }
                "get" => Ok(("notes.get".into(), json!({"id": req_u64_flag(r, "--id")?}))),
                "create" => {
                    let content = flag_val(r, "--content").ok_or("notes create requires --content")?;
                    let mut obj = serde_json::Map::new();
                    obj.insert("content".into(), json!(content));
                    if let Some(t) = flag_val(r, "--title") { obj.insert("title".into(), json!(t)); }
                    if let Some(f) = flag_val(r, "--folder") { obj.insert("folder".into(), json!(f)); }
                    if let Some(tags) = flag_val(r, "--tags") {
                        let arr: Vec<String> = tags.split(',').map(|s| s.trim().to_string()).collect();
                        obj.insert("tags".into(), json!(arr));
                    }
                    Ok(("notes.create".into(), Value::Object(obj)))
                }
                "update" => {
                    let mut obj = serde_json::Map::new();
                    obj.insert("id".into(), json!(req_u64_flag(r, "--id")?));
                    if let Some(t) = flag_val(r, "--title") { obj.insert("title".into(), json!(t)); }
                    if let Some(c) = flag_val(r, "--content") { obj.insert("content".into(), json!(c)); }
                    Ok(("notes.update".into(), Value::Object(obj)))
                }
                "append" => Ok((
                    "notes.append".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "text": flag_val(r, "--text").ok_or("notes append requires --text")?
                    }),
                )),
                "delete" => Ok(("notes.delete".into(), json!({"id": req_u64_flag(r, "--id")?}))),
                "search" => Ok(("notes.search".into(), json!({"query": flag_val(r, "--query").unwrap_or_default()}))),
                "export" => Ok((
                    "notes.export".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "format": flag_val(r, "--format").unwrap_or_else(|| "markdown".into())
                    }),
                )),
                _ => Err(format!("Unknown notes subcommand '{}'", sub)),
            }
        }
        "tasks" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => Ok(("tasks.list".into(), json!({}))),
                "add" | "create" => {
                    let title = flag_val(r, "--title").ok_or("tasks add requires --title")?;
                    let mut obj = serde_json::Map::new();
                    obj.insert("title".into(), json!(title));
                    if let Some(p) = flag_val(r, "--priority") { obj.insert("priority".into(), json!(p)); }
                    if let Some(p) = flag_val(r, "--project") { obj.insert("project".into(), json!(p)); }
                    if let Some(d) = flag_val(r, "--due-date") { obj.insert("due_date".into(), json!(d)); }
                    if let Some(t) = flag_val(r, "--due-time") { obj.insert("due_hhmm".into(), json!(t)); }
                    Ok(("tasks.create".into(), Value::Object(obj)))
                }
                "complete" => Ok(("tasks.complete".into(), json!({"id": req_u64_flag(r, "--id")?, "completed": true}))),
                "delete" => Ok(("tasks.delete".into(), json!({"id": req_u64_flag(r, "--id")?}))),
                "priority" => Ok((
                    "tasks.set_priority".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "priority": flag_val(r, "--priority").ok_or("requires --priority")?
                    }),
                )),
                "due" => Ok((
                    "tasks.set_due_date".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "due_date": flag_val(r, "--due-date"),
                        "due_hhmm": flag_val(r, "--due-time")
                    }),
                )),
                "create-project" => Ok(("tasks.create_project".into(), json!({"name": flag_val(r, "--name").ok_or("requires --name")?}))),
                _ => Err(format!("Unknown tasks subcommand '{}'", sub)),
            }
        }
        "focus" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("state");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "state" | "status" => Ok(("focus.get_state".into(), json!({}))),
                "start" => {
                    let mut obj = serde_json::Map::new();
                    if let Some(m) = flag_val(r, "--minutes").and_then(|s| s.parse::<u64>().ok()) {
                        obj.insert("minutes".into(), json!(m));
                    }
                    if let Some(m) = flag_val(r, "--mode") { obj.insert("mode".into(), json!(m)); }
                    if let Some(p) = flag_val(r, "--preset") { obj.insert("preset_id".into(), json!(p)); }
                    if let Some(rt) = flag_val(r, "--routine") { obj.insert("routine_id".into(), json!(rt)); }
                    if let Some(tid) = flag_val(r, "--task-id").and_then(|s| s.parse::<u64>().ok()) {
                        obj.insert("task_id".into(), json!(tid));
                    }
                    if let Some(nid) = flag_val(r, "--note-id").and_then(|s| s.parse::<u64>().ok()) {
                        obj.insert("note_id".into(), json!(nid));
                    }
                    Ok(("focus.start".into(), Value::Object(obj)))
                }
                "pause" => Ok(("focus.pause".into(), json!({}))),
                "resume" => Ok(("focus.resume".into(), json!({}))),
                "reset" => Ok(("focus.reset".into(), json!({}))),
                "stop" => Ok(("focus.stop".into(), json!({}))),
                "stats" => Ok(("focus.get_statistics".into(), json!({}))),
                _ => Err(format!("Unknown focus subcommand '{}'", sub)),
            }
        }
        "appearance" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("get");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "get" => Ok(("appearance.get".into(), json!({}))),
                "apply" => {
                    let preset = flag_val(r, "--preset").ok_or("appearance apply requires --preset")?;
                    let target = flag_val(r, "--target").unwrap_or_else(|| "both".into());
                    Ok(("appearance.apply_preset".into(), json!({"preset": preset, "target": target})))
                }
                "restore" => Ok(("appearance.restore".into(), json!({"mode": flag_val(r, "--mode").unwrap_or_else(|| "undo".into())}))),
                _ => Err(format!("Unknown appearance subcommand '{}'", sub)),
            }
        }
        "agents" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => Ok(("agents.list".into(), json!({}))),
                "register" => Ok((
                    "agents.register".into(),
                    json!({
                        "session_id": flag_val(r, "--session-id"),
                        "agent_name": flag_val(r, "--name").unwrap_or_else(|| "CLI Agent".into()),
                        "project_name": flag_val(r, "--project").unwrap_or_default(),
                        "current_task": flag_val(r, "--task").unwrap_or_default()
                    }),
                )),
                "update" => {
                    let mut obj = serde_json::Map::new();
                    obj.insert("session_id".into(), json!(flag_val(r, "--session-id").ok_or("requires --session-id")?));
                    if let Some(st) = flag_val(r, "--status") { obj.insert("status".into(), json!(st)); }
                    if let Some(t) = flag_val(r, "--task") { obj.insert("current_task".into(), json!(t)); }
                    if let Some(s) = flag_val(r, "--stage") { obj.insert("current_stage".into(), json!(s)); }
                    if let Some(p) = flag_val(r, "--progress").and_then(|v| v.parse::<f64>().ok()) {
                        obj.insert("progress_pct".into(), json!(p));
                    }
                    Ok(("agents.update_activity".into(), Value::Object(obj)))
                }
                "complete" => Ok((
                    "agents.complete_activity".into(),
                    json!({
                        "session_id": flag_val(r, "--session-id").ok_or("requires --session-id")?,
                        "summary": flag_val(r, "--summary")
                    }),
                )),
                "fail" => Ok((
                    "agents.fail_activity".into(),
                    json!({
                        "session_id": flag_val(r, "--session-id").ok_or("requires --session-id")?,
                        "error": flag_val(r, "--error").unwrap_or_else(|| "Failed".into())
                    }),
                )),
                "unregister" => Ok((
                    "agents.unregister".into(),
                    json!({"session_id": flag_val(r, "--session-id").ok_or("requires --session-id")?}),
                )),
                _ => Err(format!("Unknown agents subcommand '{}'", sub)),
            }
        }
        "media" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("state");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "sessions" => Ok(("media.get_sessions".into(), json!({}))),
                "state" => Ok(("media.get_state".into(), json!({}))),
                "play" => Ok(("media.play".into(), json!({}))),
                "pause" => Ok(("media.pause".into(), json!({}))),
                "next" => Ok(("media.next".into(), json!({}))),
                "prev" | "previous" => Ok(("media.previous".into(), json!({}))),
                "volume" => Ok(("media.set_volume".into(), json!({"percent": req_u64_flag(r, "--percent")?}))),
                "mute" => Ok(("media.mute".into(), json!({}))),
                _ => Err(format!("Unknown media subcommand '{}'", sub)),
            }
        }
        "system" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("overview");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "overview" => Ok(("system.get_overview".into(), json!({}))),
                "cpu" => Ok(("system.get_cpu".into(), json!({}))),
                "gpu" => Ok(("system.get_gpu".into(), json!({}))),
                "ram" => Ok(("system.get_ram".into(), json!({}))),
                "disk" => Ok(("system.get_disk".into(), json!({}))),
                "network" => Ok(("system.get_network".into(), json!({}))),
                "battery" => Ok(("system.get_battery".into(), json!({}))),
                "processes" => Ok(("system.get_processes".into(), json!({}))),
                "uptime" => Ok(("system.get_uptime".into(), json!({}))),
                "hardware" => Ok(("system.get_hardware".into(), json!({}))),
                "set-volume" => Ok(("system.set_volume".into(), json!({"percent": req_u64_flag(r, "--percent")?}))),
                "set-brightness" => Ok(("system.set_brightness".into(), json!({"percent": req_u64_flag(r, "--percent")?}))),
                _ => Err(format!("Unknown system subcommand '{}'", sub)),
            }
        }
        "widgets" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => Ok(("widgets.list".into(), json!({}))),
                "show" => Ok(("widgets.show".into(), json!({"id": flag_val(r, "--id").ok_or("requires --id")?, "focus_island": true}))),
                "hide" => Ok(("widgets.hide".into(), json!({"id": flag_val(r, "--id").ok_or("requires --id")?}))),
                "delete" => Ok(("widgets.delete".into(), json!({"id": flag_val(r, "--id").ok_or("requires --id")?}))),
                _ => Err(format!("Unknown widgets subcommand '{}'", sub)),
            }
        }
        "hub" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("state");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "state" => Ok(("hub.get_state".into(), json!({}))),
                "open" => Ok(("hub.open_tool".into(), json!({"tool": flag_val(r, "--tool").ok_or("requires --tool")?}))),
                "close" => Ok(("hub.close_tool".into(), json!({}))),
                "search" => Ok(("hub.search".into(), json!({"query": flag_val(r, "--query").unwrap_or_default()}))),
                _ => Err(format!("Unknown hub subcommand '{}'", sub)),
            }
        }
        "bridge" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("status");
            match sub {
                "status" => Ok(("bridge.status".into(), json!({}))),
                "audit" => Ok(("bridge.audit".into(), json!({}))),
                "disconnect" => Ok(("bridge.disconnect".into(), json!({}))),
                _ => Err(format!("Unknown bridge subcommand '{}'", sub)),
            }
        }
        other => Err(format!("Unknown command '{}'. Run `xflot --help`.", other)),
    }
}

fn flag_val(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", flag)) {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn req_u64_flag(args: &[String], flag: &str) -> Result<u64, String> {
    flag_val(args, flag)
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| format!("Missing or invalid integer for {}", flag))
}

fn print_val(_json_mode: bool, val: &Value) {
    println!("{}", serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".into()));
}

fn exit_err(json_mode: bool, code: i32, err_code: &str, msg: &str) -> ! {
    if json_mode {
        println!(
            "{}",
            json!({ "ok": false, "error": { "code": err_code, "message": msg, "exit_code": code } })
        );
    } else {
        eprintln!("Error [{}]: {}", err_code, msg);
    }
    std::process::exit(code);
}

fn print_command_help(cmd: &str) {
    match cmd {
        "install" | "repair" => {
            println!("xflot {cmd} [--all-users] [--dir <path>] [--from local-package|<dir>] [--no-path] [--startup] [--desktop] [--launch] [--allow-downgrade]");
        }
        "update" => {
            println!("xflot update [--check | --download | --install | --status | --rollback | --channel <stable|dev> | --from <dir>] [--allow-downgrade] [--json]");
        }
        "uninstall" => println!("xflot uninstall [--remove-data]"),
        "mcp" => {
            println!("xflot mcp serve [--client <id>] [--http 127.0.0.1:49152]");
            println!("xflot mcp clients");
            println!("xflot mcp config <antigravity|codex|opencode|claude-code|vscode> [--configure [--yes] | --disconnect | --test]");
        }
        "doctor" => println!("xflot [--json] doctor — Verify installation paths, PATH, hashes, dependencies, IPC, MCP, and startup"),
        _ => print_usage(),
    }
}

fn print_usage() {
    println!(
        "xflot — Global Windows CLI, MCP Bridge & Installer\n\
         \n\
         USAGE:\n\
           xflot [--json] [--client <id>] <command> [args]\n\
         \n\
         LIFECYCLE & INSTALLATION:\n\
           status | start | stop | restart | settings [--tab <name>]\n\
           --version | doctor\n\
           install | update [--check|--download|--install|--status|--rollback|--channel stable|dev|--from <dir>] | repair | rollback | uninstall\n\
         \n\
         MCP & AI AGENTS:\n\
           tools list\n\
           mcp serve [--client <id>] [--http 127.0.0.1:49152]\n\
           mcp clients | mcp config <antigravity|codex|opencode|claude-code|vscode> [--configure|--disconnect|--test]\n\
         \n\
         PRODUCTIVITY & CONTROLS:\n\
           notes list|get|create|update|append|delete|search|export\n\
           tasks list|add|complete|delete|priority|due|create-project\n\
           focus state|start|pause|resume|reset|stop|stats\n\
           media sessions|state|play|pause|next|prev|volume|mute\n\
           system overview|cpu|gpu|ram|disk|network|battery|processes|uptime|hardware|set-volume|set-brightness\n\
           notify --title <t> [--subtitle <s>] | appearance get|apply|restore\n\
           widgets list|show|hide|delete | hub state|open|close|search | agents list|register|update|complete\n\
           bridge status|audit|clients|grant|revoke|config|token-path | call <tool> [--args '<json>']"
    );
}
