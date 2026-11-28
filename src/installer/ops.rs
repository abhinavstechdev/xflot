use crate::core::version::{compare_builds, BuildMetadata, VersionComparison};
use crate::installer::ai_clients::{detect_all_ai_clients, AiClientStatus};
use crate::installer::doctor::locate_install_and_manifest;
use crate::installer::manifest::{
    CandidatePackage, InstallManifest, InstallScope, IntegrityReport, ManifestFileEntry,
};
use crate::installer::migrations::{
    backup_user_data_to, restore_user_data_from, run_user_data_migrations, user_data_dir,
};
use crate::installer::windows_env::{
    add_cli_to_registry_path, create_windows_shortcut, desktop_shortcut_path,
    find_running_xflot_processes, graceful_shutdown_running_xflot, is_cli_in_any_registry_path,
    is_elevated, is_startup_registered, launch_detached, normalize_dir_for_cmp,
    register_windows_uninstall, remove_cli_from_registry_path, remove_windows_uninstall,
    set_startup_registration, start_menu_shortcut_path,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecommendedAction {
    Install,
    Update,
    Repair,
    SameBuild,
    Downgrade,
}

impl RecommendedAction {
    pub fn primary_button_label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Update => "Update",
            Self::Repair => "Repair",
            Self::SameBuild => "Repair",
            Self::Downgrade => "Downgrade",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Install => "Not currently installed globally",
            Self::Update => "Newer version or build available",
            Self::Repair => "Existing installation corrupted or incomplete",
            Self::SameBuild => "Installed build matches current package",
            Self::Downgrade => "Target build is older than installed build",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DetectedInstallState {
    pub installed: bool,
    pub scope: InstallScope,
    pub install_dir: PathBuf,
    pub cli_dir: PathBuf,
    pub installed_build: Option<BuildMetadata>,
    pub candidate_build: BuildMetadata,
    pub comparison: Option<VersionComparison>,
    pub recommended_action: RecommendedAction,
    pub integrity: Option<IntegrityReport>,
    pub path_configured: bool,
    pub path_scope: Option<InstallScope>,
    pub startup_registered: bool,
    pub running_pids: Vec<(u32, PathBuf)>,
    pub ai_clients: Vec<AiClientStatus>,
    pub last_updated_epoch: Option<u64>,
    pub has_backup: bool,
    pub previous_build: Option<BuildMetadata>,
    pub available_local_build: Option<(PathBuf, BuildMetadata)>,
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub scope: InstallScope,
    pub custom_dir: Option<PathBuf>,
    pub add_to_path: bool,
    pub start_with_windows: bool,
    pub start_menu_shortcut: bool,
    pub desktop_shortcut: bool,
    pub register_uninstall: bool,
    pub launch_after: bool,
    pub allow_downgrade: bool,
    pub skip_process_control: bool,
    pub skip_os_registration: bool,
    /// Used in tests to inject an atomic staging/swap fault and verify rollback.
    pub test_fail_after_stage_rel: Option<String>,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            scope: InstallScope::CurrentUser,
            custom_dir: None,
            add_to_path: true,
            start_with_windows: false,
            start_menu_shortcut: true,
            desktop_shortcut: false,
            register_uninstall: true,
            launch_after: false,
            allow_downgrade: false,
            skip_process_control: false,
            skip_os_registration: false,
            test_fail_after_stage_rel: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProgressEvent {
    pub stage: String,
    pub fraction: f32,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub action: String,
    pub scope: InstallScope,
    pub install_dir: PathBuf,
    pub cli_dir: PathBuf,
    pub build: BuildMetadata,
    pub previous_build: Option<BuildMetadata>,
    pub files_installed: usize,
    pub migrated_schema_version: u32,
    pub path_updated: bool,
    pub relaunched_pid: Option<u32>,
    pub rolled_back: bool,
}

pub fn detect_installation_state(
    candidate_override: Option<&BuildMetadata>,
    explicit_local_dir: Option<&Path>,
) -> DetectedInstallState {
    let available_local_pkg = CandidatePackage::discover_local(explicit_local_dir).ok();
    let candidate_build = candidate_override
        .cloned()
        .or_else(|| available_local_pkg.as_ref().map(|p| p.build.clone()))
        .unwrap_or_else(BuildMetadata::current);

    let (scope_opt, dir_opt, manifest_opt) = locate_install_and_manifest();
    let scope = scope_opt.unwrap_or(InstallScope::CurrentUser);
    let install_dir = dir_opt.unwrap_or_else(|| scope.default_install_dir());
    let cli_dir = install_dir.join("bin");

    let installed = manifest_opt.is_some() || install_dir.join("xflot.exe").exists();
    let integrity = manifest_opt
        .as_ref()
        .map(|m| m.verify_directory(&install_dir));
    let installed_build = manifest_opt.as_ref().map(|m| m.build.clone());

    let comparison = installed_build
        .as_ref()
        .map(|inst| compare_builds(inst, &candidate_build));

    let corrupted = matches!(integrity.as_ref(), Some(r) if !r.valid)
        || (installed && manifest_opt.is_none());

    let recommended_action = if !installed {
        RecommendedAction::Install
    } else if corrupted {
        // Note: if a newer build is available on a corrupted install, Update repairs & upgrades; otherwise Repair
        match comparison {
            Some(VersionComparison::NewerAvailable) => RecommendedAction::Update,
            _ => RecommendedAction::Repair,
        }
    } else {
        match comparison {
            Some(VersionComparison::NewerAvailable) => RecommendedAction::Update,
            Some(VersionComparison::OlderCandidate) => RecommendedAction::Downgrade,
            Some(VersionComparison::SameBuild) | None => RecommendedAction::SameBuild,
        }
    };

    let (path_configured, path_scope) = is_cli_in_any_registry_path(&cli_dir);
    let startup_registered = is_startup_registered(None).is_some();
    let running_pids = find_running_xflot_processes();
    let ai_clients = detect_all_ai_clients();

    let available_local_build = available_local_pkg.map(|p| {
        let pth = explicit_local_dir
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| install_dir.clone());
        (pth, p.build)
    });

    DetectedInstallState {
        installed,
        scope,
        install_dir,
        cli_dir,
        installed_build,
        candidate_build,
        comparison,
        recommended_action,
        integrity,
        path_configured,
        path_scope,
        startup_registered,
        running_pids,
        ai_clients,
        last_updated_epoch: manifest_opt.as_ref().map(|m| m.last_updated_epoch),
        has_backup: manifest_opt
            .as_ref()
            .map(|m| m.has_backup && m.previous_build.is_some())
            .unwrap_or(false),
        previous_build: manifest_opt.and_then(|m| m.previous_build),
        available_local_build,
    }
}

pub fn install_or_update(
    pkg: &CandidatePackage,
    opts: &InstallOptions,
    progress: &mut dyn FnMut(ProgressEvent),
) -> Result<InstallOutcome, String> {
    emit(progress, "Validating Package", 0.05, "Verifying package files and SHA-256 checksums");
    pkg.validate()?;

    let install_dir = opts
        .custom_dir
        .clone()
        .unwrap_or_else(|| opts.scope.default_install_dir());
    let cli_dir = install_dir.join("bin");

    if opts.scope == InstallScope::AllUsers && !opts.skip_os_registration && !is_elevated() {
        return Err("Administrator privileges are required for All Users installation to Program Files.".into());
    }

    let existing_manifest = InstallManifest::load_from_dir(&install_dir);
    let mut action_name = if existing_manifest.is_some() || install_dir.join("xflot.exe").exists() {
        "update".to_string()
    } else {
        "install".to_string()
    };

    if let Some(ref em) = existing_manifest {
        match compare_builds(&em.build, &pkg.build) {
            VersionComparison::OlderCandidate => {
                if !opts.allow_downgrade {
                    return Err(format!(
                        "Installed build ({}) is newer than target build ({}). Confirm downgrade explicitly to proceed.",
                        em.build.display_version_build(),
                        pkg.build.display_version_build()
                    ));
                }
                action_name = "downgrade".into();
            }
            VersionComparison::SameBuild => {
                action_name = "repair".into();
            }
            VersionComparison::NewerAvailable => {
                action_name = "update".into();
            }
        }
    }

    emit(progress, "Checking Running Processes", 0.14, "Shutting down running xflot instances safely");
    let mut was_running_in_target = false;
    if !opts.skip_process_control {
        let stopped_paths = graceful_shutdown_running_xflot(5500);
        let norm_target_exe = normalize_dir_for_cmp(&install_dir.join("xflot.exe").to_string_lossy());
        was_running_in_target = stopped_paths
            .iter()
            .any(|p| normalize_dir_for_cmp(&p.to_string_lossy()) == norm_target_exe);
        // Ensure processes actually exited so executables can be replaced
        let remaining = find_running_xflot_processes();
        let target_still_running = remaining
            .iter()
            .any(|(_, p)| normalize_dir_for_cmp(&p.to_string_lossy()) == norm_target_exe);
        if target_still_running {
            return Err("Running xflot.exe process did not exit cleanly; please close it before updating.".into());
        }
    }

    fs::create_dir_all(&install_dir)
        .map_err(|e| format!("Failed creating install directory '{}': {}", install_dir.display(), e))?;
    cleanup_stale_trash(&install_dir);

    let backup_dir = install_dir.join(".backup_prev");
    let txn_backup_dir = install_dir.join(".backup_txn");
    let backup_data_dir = install_dir.join(".backup_data");
    let staging_dir = install_dir.join(".staging_new");

    // 2. Snapshot current binaries into transactional backup (.backup_txn) + user data before touching target
    emit(progress, "Creating Backup", 0.25, "Backing up previous binaries and user data");
    let _ = fs::remove_dir_all(&staging_dir);
    let _ = fs::remove_dir_all(&txn_backup_dir);
    let mut backed_up_txn = false;
    let data_dir = user_data_dir();
    if let Some(ref em) = existing_manifest {
        backup_existing_files(&install_dir, em, &txn_backup_dir)?;
        backed_up_txn = true;
    }
    let data_bak_count = if !opts.skip_os_registration {
        backup_user_data_to(&data_dir, &backup_data_dir).unwrap_or(0)
    } else {
        0
    };

    // 3. Stage files into .staging_new cleanly (verify bytes written)
    emit(progress, "Staging Files", 0.45, "Staging production binaries, shaders, icons, and resources");
    let stage_res = stage_package_files(pkg, &staging_dir);
    if let Err(e) = stage_res {
        let _ = fs::remove_dir_all(&staging_dir);
        let _ = fs::remove_dir_all(&txn_backup_dir);
        return Err(e);
    }

    let is_version_change = action_name == "update" || action_name == "downgrade";

    // 4. Transactional Swap into Install Directory (with automatic rollback on ANY failure!)
    emit(progress, "Installing Binaries", 0.65, "Replacing binaries and resources");
    let swap_res = (|| -> Result<Vec<ManifestFileEntry>, String> {
        let mut manifest_entries = Vec::with_capacity(pkg.files.len());
        let total = pkg.files.len().max(1);
        for (idx, pf) in pkg.files.iter().enumerate() {
            let staged_src = staging_dir.join(&pf.relative_path);
            let dest = install_dir.join(&pf.relative_path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating '{}': {}", parent.display(), e))?;
            }
            replace_file_win_safe(&staged_src, &dest)?;

            if let Some(ref fault_rel) = opts.test_fail_after_stage_rel {
                if pf.relative_path.eq_ignore_ascii_case(fault_rel) {
                    return Err(format!("Injected update failure after '{}'", fault_rel));
                }
            }

            manifest_entries.push(ManifestFileEntry {
                relative_path: pf.relative_path.clone(),
                size_bytes: pf.bytes.len() as u64,
                sha256: pf.sha256.clone(),
                component: pf.component.clone(),
            });

            let frac = 0.65 + 0.17 * ((idx + 1) as f32 / total as f32);
            emit(progress, "Installing Binaries", frac, &pf.relative_path);
        }

        let (prev_build_meta, has_prev_bak) = if is_version_change {
            (existing_manifest.as_ref().map(|m| m.build.clone()), backed_up_txn)
        } else {
            (
                existing_manifest.as_ref().and_then(|m| m.previous_build.clone()),
                backup_dir.is_dir(),
            )
        };

        // Write authoritative manifest
        let now = epoch_now();
        let manifest = InstallManifest {
            manifest_version: 1,
            app_name: "xflot".into(),
            build: pkg.build.clone(),
            scope: opts.scope,
            install_dir: install_dir.to_string_lossy().to_string(),
            cli_dir: cli_dir.to_string_lossy().to_string(),
            installed_epoch: existing_manifest
                .as_ref()
                .map(|m| m.installed_epoch)
                .filter(|&t| t > 0)
                .unwrap_or(now),
            last_updated_epoch: now,
            previous_build: prev_build_meta,
            has_backup: has_prev_bak,
            start_with_windows: opts.start_with_windows,
            start_menu_shortcut: opts.start_menu_shortcut,
            desktop_shortcut: opts.desktop_shortcut,
            register_uninstall: opts.register_uninstall,
            files: manifest_entries.clone(),
        };
        manifest.save_atomic(&install_dir)?;

        // Verify installed integrity against written manifest
        emit(progress, "Verifying Integrity", 0.85, "Checking SHA-256 of installed files");
        let rep = manifest.verify_directory(&install_dir);
        if !rep.valid {
            return Err(format!("Post-install integrity check failed: {}", rep.detail));
        }

        Ok(manifest_entries)
    })();

    let _ = fs::remove_dir_all(&staging_dir);

    let files_installed = match swap_res {
        Ok(entries) => {
            if backed_up_txn && is_version_change {
                let _ = fs::remove_dir_all(&backup_dir);
                let _ = fs::rename(&txn_backup_dir, &backup_dir);
            } else {
                let _ = fs::remove_dir_all(&txn_backup_dir);
            }
            entries.len()
        }
        Err(err_msg) => {
            // Automatic rollback from transactional backup (preserves earlier .backup_prev intact)!
            emit(progress, "Rolling Back", 0.90, "Error encountered — restoring previous working version");
            if backed_up_txn {
                let _ = restore_backup_files(&txn_backup_dir, &install_dir);
                if let Some(ref em) = existing_manifest {
                    let _ = em.save_atomic(&install_dir);
                }
                let _ = fs::remove_dir_all(&txn_backup_dir);
            }
            if data_bak_count > 0 && !opts.skip_os_registration {
                let _ = restore_user_data_from(&backup_data_dir, &data_dir);
            }
            if was_running_in_target && !opts.skip_process_control && install_dir.join("xflot.exe").exists() {
                let _ = launch_detached(&install_dir.join("xflot.exe"), &[], &install_dir, false);
            }
            return Err(format!("{} (automatically rolled back to previous state)", err_msg));
        }
    };

    // 5. Run forward data migrations (preserving all user notes/tasks/presets/config)
    emit(progress, "Migrating User Data", 0.90, "Running non-destructive schema check");
    let schema_ver = if !opts.skip_os_registration {
        run_user_data_migrations(&data_dir, &pkg.build)?.schema_version
    } else {
        pkg.build.data_schema_version
    };

    // 6. OS Integration: PATH, Startup, Shortcuts, Uninstall Entry
    let mut path_updated = false;
    if !opts.skip_os_registration {
        emit(progress, "Registering Windows Integration", 0.95, "Updating PATH, shortcuts, and Windows uninstall entry");
        if opts.add_to_path {
            if let Ok(out) = add_cli_to_registry_path(opts.scope, &cli_dir) {
                path_updated = out.changed;
            }
        }
        let main_exe = install_dir.join("xflot.exe");
        let icon_path = install_dir.join("icons").join("xflot.ico");
        let _ = set_startup_registration(opts.scope, &main_exe, opts.start_with_windows);
        if opts.start_menu_shortcut {
            let _ = create_windows_shortcut(
                &start_menu_shortcut_path(opts.scope),
                &main_exe,
                &install_dir,
                &icon_path,
                "xflot Dynamic Island",
            );
        }
        if opts.desktop_shortcut {
            let _ = create_windows_shortcut(
                &desktop_shortcut_path(),
                &main_exe,
                &install_dir,
                &icon_path,
                "xflot Dynamic Island",
            );
        }
        if opts.register_uninstall && install_dir.join("xflot-uninstall.exe").exists() {
            let est_kb = ((pkg.total_bytes() / 1024) as u32).max(1024);
            let _ = register_windows_uninstall(
                opts.scope,
                &install_dir,
                &pkg.build.semver,
                pkg.build.build_number,
                est_kb,
            );
        }
    }

    // 7. Relaunch installed app if requested or previously running
    let mut relaunched_pid = None;
    if (was_running_in_target || opts.launch_after) && !opts.skip_process_control {
        emit(progress, "Launching xflot", 0.98, "Starting installed xflot Dynamic Island");
        let main_exe = install_dir.join("xflot.exe");
        if let Ok(pid) = launch_detached(&main_exe, &[], &install_dir, false) {
            relaunched_pid = Some(pid);
        }
    }

    emit(progress, "Complete", 1.0, &format!("Installed {}", pkg.build.display_version_build()));

    Ok(InstallOutcome {
        action: action_name,
        scope: opts.scope,
        install_dir,
        cli_dir,
        build: pkg.build.clone(),
        previous_build: existing_manifest.map(|m| m.build),
        files_installed,
        migrated_schema_version: schema_ver,
        path_updated,
        relaunched_pid,
        rolled_back: false,
    })
}

pub fn repair_installation(
    pkg: &CandidatePackage,
    opts: &InstallOptions,
    progress: &mut dyn FnMut(ProgressEvent),
) -> Result<InstallOutcome, String> {
    let mut repair_opts = opts.clone();
    repair_opts.allow_downgrade = false;
    install_or_update(pkg, &repair_opts, progress)
}

pub fn rollback_to_previous(
    install_dir: &Path,
    skip_process_control: bool,
    skip_os_registration: bool,
    progress: &mut dyn FnMut(ProgressEvent),
) -> Result<BuildMetadata, String> {
    let backup_dir = install_dir.join(".backup_prev");
    if !backup_dir.is_dir() {
        return Err("No previous version backup found in installation directory".into());
    }
    let prev_manifest = InstallManifest::load_from_dir(&backup_dir)
        .ok_or_else(|| "Backup manifest is missing or unreadable".to_string())?;

    emit(progress, "Stopping Running xflot", 0.2, "Gracefully stopping running xflot process");
    let was_running = if !skip_process_control {
        !graceful_shutdown_running_xflot(5000).is_empty()
    } else {
        false
    };

    emit(progress, "Restoring Binaries", 0.55, "Restoring previous working binaries");
    cleanup_stale_trash(install_dir);
    restore_backup_files(&backup_dir, install_dir)?;
    let mut restored_manifest = prev_manifest.clone();
    restored_manifest.last_updated_epoch = epoch_now();
    restored_manifest.save_atomic(install_dir)?;

    let backup_data_dir = install_dir.join(".backup_data");
    if !skip_os_registration && backup_data_dir.is_dir() {
        emit(progress, "Restoring User Data Snapshot", 0.78, "Restoring pre-update data snapshot");
        let _ = restore_user_data_from(&backup_data_dir, &user_data_dir());
    }

    if !skip_os_registration {
        let est_kb = 4096;
        let _ = register_windows_uninstall(
            restored_manifest.scope,
            install_dir,
            &restored_manifest.build.semver,
            restored_manifest.build.build_number,
            est_kb,
        );
    }

    if was_running && !skip_process_control && install_dir.join("xflot.exe").exists() {
        emit(progress, "Restarting xflot", 0.92, "Launching restored version");
        let _ = launch_detached(&install_dir.join("xflot.exe"), &[], install_dir, false);
    }

    emit(progress, "Rollback Complete", 1.0, &restored_manifest.build.display_version_build());
    Ok(restored_manifest.build)
}

pub fn uninstall_installation(
    scope: InstallScope,
    install_dir: &Path,
    remove_user_data: bool,
    skip_process_control: bool,
    skip_os_registration: bool,
    progress: &mut dyn FnMut(ProgressEvent),
) -> Result<(), String> {
    if scope == InstallScope::AllUsers && !skip_os_registration && !is_elevated() {
        return Err("Administrator privileges are required to uninstall an All Users installation.".into());
    }

    emit(progress, "Stopping xflot", 0.15, "Stopping running xflot processes cleanly");
    if !skip_process_control {
        let _ = graceful_shutdown_running_xflot(5000);
    }

    let cli_dir = install_dir.join("bin");
    if !skip_os_registration {
        emit(progress, "Removing PATH & Shortcuts", 0.40, "Removing only xflot's PATH entry and Windows shortcuts");
        let _ = remove_cli_from_registry_path(InstallScope::CurrentUser, &cli_dir);
        let _ = remove_cli_from_registry_path(InstallScope::AllUsers, &cli_dir);
        let _ = set_startup_registration(scope, &install_dir.join("xflot.exe"), false);
        let _ = fs::remove_file(start_menu_shortcut_path(scope));
        let _ = fs::remove_file(desktop_shortcut_path());
        remove_windows_uninstall(scope);
    }

    emit(progress, "Removing Installed Files", 0.70, "Cleaning binaries, shaders, icons, and manifest");
    cleanup_stale_trash(install_dir);
    let cur_exe = std::env::current_exe().ok();
    let cur_norm = cur_exe
        .as_ref()
        .map(|p| normalize_dir_for_cmp(&p.to_string_lossy()));

    for sub in ["bin", "shaders", "icons", "resources", ".backup_prev", ".backup_txn", ".backup_data", ".staging_new"] {
        let p = install_dir.join(sub);
        if p.exists() {
            let _ = fs::remove_dir_all(&p);
        }
    }
    for fname in ["xflot.exe", "install-manifest.json", "xflot.toml", "xflot-uninstall.exe"] {
        let p = install_dir.join(fname);
        if !p.exists() {
            continue;
        }
        let is_self = cur_norm
            .as_ref()
            .map(|c| c == &normalize_dir_for_cmp(&p.to_string_lossy()))
            .unwrap_or(false);
        if !is_self {
            let _ = fs::remove_file(&p);
        }
    }
    let _ = fs::remove_dir(install_dir);

    if remove_user_data && !skip_os_registration {
        emit(progress, "Removing User Data", 0.90, "Deleting %APPDATA%\\xflot per user choice");
        let _ = fs::remove_dir_all(user_data_dir());
    }

    // If xflot-uninstall.exe ran from inside install_dir, schedule clean self-deletion after exit
    if let Some(ref c) = cur_exe {
        if c.starts_with(install_dir) {
            schedule_self_cleanup(install_dir);
        }
    }

    emit(progress, "Uninstalled", 1.0, "xflot removed cleanly");
    Ok(())
}

fn schedule_self_cleanup(dir: &Path) {
    let arg = format!(
        "/C ping 127.0.0.1 -n 3 > nul & rd /s /q \"{}\"",
        dir.display()
    );
    let _ = launch_detached(Path::new("cmd.exe"), &[&arg], Path::new(r"C:\"), true);
}

fn backup_existing_files(install_dir: &Path, em: &InstallManifest, backup_dir: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(backup_dir);
    fs::create_dir_all(backup_dir)
        .map_err(|e| format!("Failed creating backup directory: {}", e))?;
    for entry in &em.files {
        let src = install_dir.join(&entry.relative_path);
        if src.is_file() {
            let dst = backup_dir.join(&entry.relative_path);
            if let Some(p) = dst.parent() {
                fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            fs::copy(&src, &dst)
                .map_err(|e| format!("Failed backing up '{}': {}", entry.relative_path, e))?;
        }
    }
    em.save_atomic(backup_dir)?;
    Ok(())
}

fn restore_backup_files(backup_dir: &Path, install_dir: &Path) -> Result<(), String> {
    let m = InstallManifest::load_from_dir(backup_dir)
        .ok_or_else(|| "Missing backup manifest for rollback".to_string())?;
    for entry in &m.files {
        let src = backup_dir.join(&entry.relative_path);
        if src.is_file() {
            let dst = install_dir.join(&entry.relative_path);
            replace_file_win_safe(&src, &dst)
                .map_err(|e| format!("Rollback copy failed for '{}': {}", entry.relative_path, e))?;
        }
    }
    Ok(())
}

/// Copies `src` over `dst`, safely handling running Windows executables by
/// renaming locked target executables on the same volume before copying.
fn replace_file_win_safe(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating '{}': {}", parent.display(), e))?;
    }
    match fs::copy(src, dst) {
        Ok(_) => Ok(()),
        Err(first_err) if dst.exists() => {
            let fname = dst
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("binary.old");
            let trash = dst.with_file_name(format!(".trash_{}_{}", std::process::id(), fname));
            let _ = fs::remove_file(&trash);
            if fs::rename(dst, &trash).is_ok() {
                match fs::copy(src, dst) {
                    Ok(_) => {
                        let _ = fs::remove_file(&trash);
                        Ok(())
                    }
                    Err(e2) => {
                        let _ = fs::rename(&trash, dst);
                        Err(format!("Failed writing '{}': {}", dst.display(), e2))
                    }
                }
            } else {
                Err(format!("Failed writing '{}': {}", dst.display(), first_err))
            }
        }
        Err(e) => Err(format!("Failed writing '{}': {}", dst.display(), e)),
    }
}

fn cleanup_stale_trash(install_dir: &Path) {
    for dir in [install_dir.to_path_buf(), install_dir.join("bin")] {
        if let Ok(rd) = fs::read_dir(&dir) {
            for entry in rd.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if name.starts_with(".trash_") {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
    }
}

fn stage_package_files(pkg: &CandidatePackage, staging_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(staging_dir)
        .map_err(|e| format!("Failed creating staging dir '{}': {}", staging_dir.display(), e))?;
    for pf in &pkg.files {
        let dst = staging_dir.join(&pf.relative_path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&dst, &pf.bytes)
            .map_err(|e| format!("Failed staging '{}': {}", pf.relative_path, e))?;
    }
    Ok(())
}

fn emit(progress: &mut dyn FnMut(ProgressEvent), stage: &str, fraction: f32, detail: &str) {
    progress(ProgressEvent {
        stage: stage.to_string(),
        fraction: fraction.clamp(0.0, 1.0),
        detail: detail.to_string(),
    });
}

fn epoch_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installer::manifest::make_payload_file;

    fn fake_package(ver: &str, build_num: u64, marker: &[u8]) -> CandidatePackage {
        let (major, minor, patch) = crate::core::version::parse_semver(ver);
        let build = BuildMetadata {
            major,
            minor,
            patch,
            semver: ver.to_string(),
            build_number: build_num,
            build_timestamp: "2026-11-28T12:00:00Z".into(),
            git_commit: "deadbee".into(),
            release_channel: "stable".into(),
            data_schema_version: 2,
        };
        let mut main_bytes = vec![0u8; 8192];
        main_bytes[..marker.len()].copy_from_slice(marker);
        let mut cli_bytes = vec![1u8; 8192];
        cli_bytes[..marker.len()].copy_from_slice(marker);

        CandidatePackage {
            build,
            files: vec![
                make_payload_file("xflot.exe", main_bytes),
                make_payload_file("bin/xflot.exe", cli_bytes.clone()),
                make_payload_file("bin/xflot-cli.exe", cli_bytes),
                make_payload_file("shaders/liquid_glass.hlsl", b"float4 main() : SV_Target { return 0; }".to_vec()),
                make_payload_file("shaders/blur.hlsl", b"float4 main() : SV_Target { return 0; }".to_vec()),
                make_payload_file("shaders/fullscreen.hlsl", b"float4 main() : SV_Target { return 0; }".to_vec()),
                make_payload_file("icons/xflot.ico", vec![0, 0, 1, 0]),
                make_payload_file("resources/AI_BRIDGE.md", b"# Docs".to_vec()),
            ],
            source_label: "Test Package".into(),
        }
    }

    #[test]
    fn full_install_update_same_semver_build_bump_downgrade_rollback_repair_uninstall_cycle() {
        let dir = std::env::temp_dir().join(format!("xflot_ops_cycle_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let mut opts = InstallOptions::default();
        opts.custom_dir = Some(dir.clone());
        opts.skip_process_control = true;
        opts.skip_os_registration = true;

        // 1. Fresh install v0.2.0 Build 104
        let pkg104 = fake_package("0.2.0", 104, b"BUILD_104");
        let out1 = install_or_update(&pkg104, &opts, &mut |_| {}).unwrap();
        assert_eq!(out1.action, "install");
        let m1 = InstallManifest::load_from_dir(&dir).unwrap();
        assert_eq!(m1.build.build_number, 104);
        assert!(m1.verify_directory(&dir).valid);

        // 2. Newer build within same semver (v0.2.0 Build 105) -> Update
        let pkg105 = fake_package("0.2.0", 105, b"BUILD_105");
        let out2 = install_or_update(&pkg105, &opts, &mut |_| {}).unwrap();
        assert_eq!(out2.action, "update");
        let m2 = InstallManifest::load_from_dir(&dir).unwrap();
        assert_eq!(m2.build.build_number, 105);
        assert_eq!(m2.previous_build.as_ref().unwrap().build_number, 104);
        assert!(fs::read(dir.join("xflot.exe")).unwrap().starts_with(b"BUILD_105"));

        // 3. Downgrade blocked unless allow_downgrade = true
        assert!(install_or_update(&pkg104, &opts, &mut |_| {}).is_err());

        // 4. Failed update to Build 106 -> automatic rollback restores Build 105 cleanly!
        let pkg106 = fake_package("0.2.0", 106, b"BUILD_106");
        let mut fail_opts = opts.clone();
        fail_opts.test_fail_after_stage_rel = Some("bin/xflot.exe".into());
        let err = install_or_update(&pkg106, &fail_opts, &mut |_| {}).unwrap_err();
        assert!(err.contains("rolled back"), "{}", err);
        let m_after_fail = InstallManifest::load_from_dir(&dir).unwrap();
        assert_eq!(m_after_fail.build.build_number, 105);
        assert!(fs::read(dir.join("xflot.exe")).unwrap().starts_with(b"BUILD_105"));

        // 5. Corrupt shader file -> integrity detects failure -> Repair fixes it
        fs::write(dir.join("shaders/liquid_glass.hlsl"), b"CORRUPTED").unwrap();
        assert!(!m_after_fail.verify_directory(&dir).valid);
        let rep_out = repair_installation(&pkg105, &opts, &mut |_| {}).unwrap();
        assert_eq!(rep_out.action, "repair");
        assert!(InstallManifest::load_from_dir(&dir).unwrap().verify_directory(&dir).valid);

        // 6. Explicit rollback to Build 104
        let prev = rollback_to_previous(&dir, true, true, &mut |_| {}).unwrap();
        assert_eq!(prev.build_number, 104);
        assert!(fs::read(dir.join("xflot.exe")).unwrap().starts_with(b"BUILD_104"));

        // 7. Uninstall removes installed files cleanly
        uninstall_installation(InstallScope::CurrentUser, &dir, false, true, true, &mut |_| {}).unwrap();
        assert!(!dir.join("xflot.exe").exists());
        assert!(!dir.join("bin/xflot.exe").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
