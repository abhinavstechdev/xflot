use crate::bridge::ipc::{NamedPipeClient, DEFAULT_PIPE_NAME};
use crate::bridge::protocol::{BridgeRequest, ClientIdentity};
use crate::installer::manifest::InstallScope;
use serde_json::json;
use std::path::{Path, PathBuf};
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, MAX_PATH, WPARAM,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ,
    KEY_SET_VALUE, REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    WaitForSingleObject, CREATE_NO_WINDOW, DETACHED_PROCESS, PROCESS_INFORMATION,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, WM_SETTINGCHANGE,
};

const HKCU_ENV: PCWSTR = w!("Environment");
const HKLM_ENV: PCWSTR = w!("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment");
const RUN_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const UNINSTALL_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\xflot");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathUpdateOutcome {
    pub changed: bool,
    pub registry_type_preserved: bool,
    pub total_entries: usize,
    pub broadcast_sent: bool,
}

#[inline]
pub fn normalize_dir_for_cmp(p: &str) -> String {
    let trimmed = p.trim().trim_matches('"').trim();
    let mut s = trimmed.replace('/', "\\");
    while s.ends_with('\\') && s.len() > 3 {
        s.pop();
    }
    s.to_ascii_lowercase()
}

/// Inserts `cli_dir` into a `;`-delimited Windows PATH string without duplicates or altering unrelated entries.
pub fn add_dir_to_path_list(existing: &str, cli_dir: &str) -> (String, bool) {
    let target_norm = normalize_dir_for_cmp(cli_dir);
    let mut parts: Vec<String> = existing
        .split(';')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();

    if parts.iter().any(|p| normalize_dir_for_cmp(p) == target_norm) {
        return (parts.join(";"), false);
    }
    parts.push(cli_dir.trim().trim_matches('"').to_string());
    (parts.join(";"), true)
}

/// Removes only entries matching `cli_dir` from a `;`-delimited Windows PATH string.
pub fn remove_dir_from_path_list(existing: &str, cli_dir: &str) -> (String, bool) {
    let target_norm = normalize_dir_for_cmp(cli_dir);
    let parts: Vec<&str> = existing
        .split(';')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let before = parts.len();
    let kept: Vec<&str> = parts
        .into_iter()
        .filter(|p| normalize_dir_for_cmp(p) != target_norm)
        .collect();
    let changed = kept.len() != before;
    (kept.join(";"), changed)
}

fn scope_env_key(scope: InstallScope) -> (HKEY, PCWSTR) {
    match scope {
        InstallScope::CurrentUser => (HKEY_CURRENT_USER, HKCU_ENV),
        InstallScope::AllUsers => (HKEY_LOCAL_MACHINE, HKLM_ENV),
    }
}

fn scope_root_key(scope: InstallScope) -> HKEY {
    match scope {
        InstallScope::CurrentUser => HKEY_CURRENT_USER,
        InstallScope::AllUsers => HKEY_LOCAL_MACHINE,
    }
}

fn read_registry_string_with_type(
    root: HKEY,
    subkey: PCWSTR,
    val_name: PCWSTR,
) -> Option<(String, REG_VALUE_TYPE)> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut val_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        if RegQueryValueExW(hkey, val_name, None, Some(&mut val_type), None, Some(&mut size)).is_err()
            || size == 0
        {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let ok = RegQueryValueExW(
            hkey,
            val_name,
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok {
            return None;
        }
        let words: Vec<u16> = buf[..(size as usize)]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = words.iter().position(|&w| w == 0).unwrap_or(words.len());
        Some((String::from_utf16_lossy(&words[..end]), val_type))
    }
}

fn write_registry_string(
    root: HKEY,
    subkey: PCWSTR,
    val_name: PCWSTR,
    value: &str,
    val_type: REG_VALUE_TYPE,
) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        let mut disp = Default::default();
        RegCreateKeyExW(
            root,
            subkey,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut hkey,
            Some(&mut disp),
        )
        .ok()
        .map_err(|e| format!("Registry write open failed: {}", e))?;

        let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
        let res = RegSetValueExW(hkey, val_name, 0, val_type, Some(bytes));
        let _ = RegCloseKey(hkey);
        res.ok()
            .map_err(|e| format!("RegSetValueExW failed: {}", e))
    }
}

fn write_registry_dword(
    root: HKEY,
    subkey: PCWSTR,
    val_name: PCWSTR,
    val: u32,
) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        let mut disp = Default::default();
        RegCreateKeyExW(
            root,
            subkey,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            Some(&mut disp),
        )
        .ok()
        .map_err(|e| format!("Registry DWORD open failed: {}", e))?;
        let bytes = val.to_le_bytes();
        let res = RegSetValueExW(hkey, val_name, 0, REG_DWORD, Some(&bytes));
        let _ = RegCloseKey(hkey);
        res.ok()
            .map_err(|e| format!("RegSetValueExW DWORD failed: {}", e))
    }
}

pub fn broadcast_environment_change() -> bool {
    unsafe {
        let wide = HSTRING::from("Environment");
        let mut res = 0usize;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1500,
            Some(&mut res),
        )
        .0 != 0
    }
}

pub fn is_cli_in_registry_path(scope: InstallScope, cli_dir: &Path) -> bool {
    let (root, sub) = scope_env_key(scope);
    let Some((cur, _)) = read_registry_string_with_type(root, sub, w!("Path")) else {
        return false;
    };
    let target = normalize_dir_for_cmp(&cli_dir.to_string_lossy());
    cur.split(';')
        .map(normalize_dir_for_cmp)
        .any(|p| !p.is_empty() && p == target)
}

pub fn is_cli_in_any_registry_path(cli_dir: &Path) -> (bool, Option<InstallScope>) {
    if is_cli_in_registry_path(InstallScope::CurrentUser, cli_dir) {
        return (true, Some(InstallScope::CurrentUser));
    }
    if is_cli_in_registry_path(InstallScope::AllUsers, cli_dir) {
        return (true, Some(InstallScope::AllUsers));
    }
    (false, None)
}

pub fn add_cli_to_registry_path(
    scope: InstallScope,
    cli_dir: &Path,
) -> Result<PathUpdateOutcome, String> {
    let (root, sub) = scope_env_key(scope);
    let existing = read_registry_string_with_type(root, sub, w!("Path"));
    let (cur_str, val_type, preserved) = match existing {
        Some((s, vt)) => (s, vt, true),
        None => (String::new(), REG_EXPAND_SZ, false),
    };
    let dir_str = cli_dir.to_string_lossy().to_string();
    let (next_str, changed) = add_dir_to_path_list(&cur_str, &dir_str);
    let total_entries = next_str.split(';').filter(|s| !s.trim().is_empty()).count();
    if changed {
        write_registry_string(root, sub, w!("Path"), &next_str, val_type)?;
        let broadcast_sent = broadcast_environment_change();
        Ok(PathUpdateOutcome {
            changed: true,
            registry_type_preserved: preserved,
            total_entries,
            broadcast_sent,
        })
    } else {
        Ok(PathUpdateOutcome {
            changed: false,
            registry_type_preserved: preserved,
            total_entries,
            broadcast_sent: false,
        })
    }
}

pub fn remove_cli_from_registry_path(
    scope: InstallScope,
    cli_dir: &Path,
) -> Result<PathUpdateOutcome, String> {
    let (root, sub) = scope_env_key(scope);
    let Some((cur_str, val_type)) = read_registry_string_with_type(root, sub, w!("Path")) else {
        return Ok(PathUpdateOutcome {
            changed: false,
            registry_type_preserved: false,
            total_entries: 0,
            broadcast_sent: false,
        });
    };
    let dir_str = cli_dir.to_string_lossy().to_string();
    let (next_str, changed) = remove_dir_from_path_list(&cur_str, &dir_str);
    let total_entries = next_str.split(';').filter(|s| !s.trim().is_empty()).count();
    if changed {
        write_registry_string(root, sub, w!("Path"), &next_str, val_type)?;
        let broadcast_sent = broadcast_environment_change();
        Ok(PathUpdateOutcome {
            changed: true,
            registry_type_preserved: true,
            total_entries,
            broadcast_sent,
        })
    } else {
        Ok(PathUpdateOutcome {
            changed: false,
            registry_type_preserved: true,
            total_entries,
            broadcast_sent: false,
        })
    }
}

/// Scans process PATH and registry PATH entries to detect `xflot.exe` / `xflot-cli.exe` executables.
pub fn detect_path_executables() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut dirs: Vec<String> = Vec::new();
    if let Ok(proc_path) = std::env::var("PATH") {
        dirs.extend(proc_path.split(';').map(|s| s.trim().to_string()));
    }
    for scope in [InstallScope::CurrentUser, InstallScope::AllUsers] {
        let (root, sub) = scope_env_key(scope);
        if let Some((reg_p, _)) = read_registry_string_with_type(root, sub, w!("Path")) {
            dirs.extend(reg_p.split(';').map(|s| s.trim().to_string()));
        }
    }

    for raw in dirs {
        let clean = raw.trim().trim_matches('"');
        if clean.is_empty() {
            continue;
        }
        let expanded = expand_env_vars_simple(clean);
        let dir = PathBuf::from(&expanded);
        for name in ["xflot.exe", "xflot.cmd", "xflot.bat"] {
            let cand = dir.join(name);
            if cand.is_file() {
                let norm = normalize_dir_for_cmp(&cand.to_string_lossy());
                if seen.insert(norm) {
                    found.push(cand);
                }
            }
        }
    }
    found
}

fn expand_env_vars_simple(s: &str) -> String {
    let mut out = s.to_string();
    for var in ["LOCALAPPDATA", "APPDATA", "USERPROFILE", "ProgramFiles", "SystemRoot"] {
        if let Ok(val) = std::env::var(var) {
            let needle = format!("%{}%", var);
            if let Some(idx) = out.to_ascii_lowercase().find(&needle.to_ascii_lowercase()) {
                let mut next = String::new();
                next.push_str(&out[..idx]);
                next.push_str(&val);
                next.push_str(&out[idx + needle.len()..]);
                out = next;
            }
        }
    }
    out
}

pub fn set_startup_registration(
    scope: InstallScope,
    exe_path: &Path,
    enabled: bool,
) -> Result<(), String> {
    let root = scope_root_key(scope);
    if enabled {
        let quoted = format!("\"{}\"", exe_path.display());
        write_registry_string(root, RUN_SUBKEY, w!("xflot"), &quoted, REG_SZ)
    } else {
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(root, RUN_SUBKEY, 0, KEY_SET_VALUE, &mut hkey).is_ok() {
                let _ = RegDeleteValueW(hkey, w!("xflot"));
                let _ = RegCloseKey(hkey);
            }
        }
        Ok(())
    }
}

pub fn is_startup_registered(scope_opt: Option<InstallScope>) -> Option<(InstallScope, String)> {
    let scopes = match scope_opt {
        Some(s) => vec![s],
        None => vec![InstallScope::CurrentUser, InstallScope::AllUsers],
    };
    for s in scopes {
        let root = scope_root_key(s);
        if let Some((val, _)) = read_registry_string_with_type(root, RUN_SUBKEY, w!("xflot")) {
            return Some((s, val));
        }
    }
    None
}

pub fn register_windows_uninstall(
    scope: InstallScope,
    install_dir: &Path,
    version: &str,
    build_num: u64,
    estimated_kb: u32,
) -> Result<(), String> {
    let root = scope_root_key(scope);
    let uninst_exe = install_dir.join("xflot-uninstall.exe");
    let icon_path = install_dir.join("icons").join("xflot.ico");
    let uninst_cmd = format!("\"{}\" --uninstall", uninst_exe.display());
    let quiet_cmd = format!("\"{}\" --uninstall --quiet", uninst_exe.display());
    let ver_str = format!("{} (Build {})", version, build_num);

    write_registry_string(root, UNINSTALL_SUBKEY, w!("DisplayName"), "xflot Dynamic Island", REG_SZ)?;
    write_registry_string(root, UNINSTALL_SUBKEY, w!("DisplayVersion"), &ver_str, REG_SZ)?;
    write_registry_string(root, UNINSTALL_SUBKEY, w!("Publisher"), "xflot", REG_SZ)?;
    write_registry_string(
        root,
        UNINSTALL_SUBKEY,
        w!("DisplayIcon"),
        &icon_path.to_string_lossy(),
        REG_SZ,
    )?;
    write_registry_string(
        root,
        UNINSTALL_SUBKEY,
        w!("InstallLocation"),
        &install_dir.to_string_lossy(),
        REG_SZ,
    )?;
    write_registry_string(root, UNINSTALL_SUBKEY, w!("UninstallString"), &uninst_cmd, REG_SZ)?;
    write_registry_string(
        root,
        UNINSTALL_SUBKEY,
        w!("QuietUninstallString"),
        &quiet_cmd,
        REG_SZ,
    )?;
    write_registry_string(
        root,
        UNINSTALL_SUBKEY,
        w!("URLInfoAbout"),
        "https://github.com/abhinavstechdev/xflot",
        REG_SZ,
    )?;
    write_registry_dword(root, UNINSTALL_SUBKEY, w!("EstimatedSize"), estimated_kb.max(1024))?;
    write_registry_dword(root, UNINSTALL_SUBKEY, w!("NoModify"), 0)?;
    write_registry_dword(root, UNINSTALL_SUBKEY, w!("NoRepair"), 0)?;
    Ok(())
}

pub fn remove_windows_uninstall(scope: InstallScope) {
    let root = scope_root_key(scope);
    unsafe {
        let _ = RegDeleteTreeW(root, UNINSTALL_SUBKEY);
    }
}

pub fn read_registered_install_location() -> Option<(InstallScope, PathBuf)> {
    for s in [InstallScope::CurrentUser, InstallScope::AllUsers] {
        let root = scope_root_key(s);
        if let Some((loc, _)) = read_registry_string_with_type(root, UNINSTALL_SUBKEY, w!("InstallLocation")) {
            let p = PathBuf::from(loc.trim().trim_matches('"'));
            if !p.as_os_str().is_empty() {
                return Some((s, p));
            }
        }
    }
    None
}

pub fn start_menu_shortcut_path(scope: InstallScope) -> PathBuf {
    match scope {
        InstallScope::CurrentUser => {
            let appdata = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            appdata.join(r"Microsoft\Windows\Start Menu\Programs\xflot.lnk")
        }
        InstallScope::AllUsers => {
            let pd = std::env::var_os("ProgramData")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
            pd.join(r"Microsoft\Windows\Start Menu\Programs\xflot.lnk")
        }
    }
}

pub fn desktop_shortcut_path() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    profile.join("Desktop").join("xflot.lnk")
}

pub fn create_windows_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    work_dir: &Path,
    icon_path: &Path,
    description: &str,
) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {}", e))?;
        let target_w = HSTRING::from(target_exe.to_string_lossy().as_ref());
        let dir_w = HSTRING::from(work_dir.to_string_lossy().as_ref());
        let ico_w = HSTRING::from(icon_path.to_string_lossy().as_ref());
        let desc_w = HSTRING::from(description);
        let _ = link.SetPath(&target_w);
        let _ = link.SetWorkingDirectory(&dir_w);
        let _ = link.SetIconLocation(&ico_w, 0);
        let _ = link.SetDescription(&desc_w);
        let pf: IPersistFile = link
            .cast()
            .map_err(|e| format!("IPersistFile cast failed: {}", e))?;
        let out_w = HSTRING::from(lnk_path.to_string_lossy().as_ref());
        let res = pf.Save(&out_w, true);
        CoUninitialize();
        res.map_err(|e| format!("Failed saving shortcut '{}': {}", lnk_path.display(), e))
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

pub fn request_elevated_relaunch(exe: &Path, args: &[&str]) -> Result<(), String> {
    let exe_w = HSTRING::from(exe.to_string_lossy().as_ref());
    let joined = args
        .iter()
        .map(|a| {
            if a.contains(' ') {
                format!("\"{}\"", a)
            } else {
                (*a).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let args_w = HSTRING::from(joined.as_str());
    unsafe {
        let hinst = ShellExecuteW(
            HWND::default(),
            w!("runas"),
            &exe_w,
            &args_w,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if hinst.0 as isize <= 32 {
            Err("Administrator elevation was cancelled or failed".into())
        } else {
            Ok(())
        }
    }
}

/// Enumerates running `xflot.exe` processes (`(pid, exe_path)`), excluding the current process ID.
pub fn find_running_xflot_processes() -> Vec<(u32, PathBuf)> {
    let self_pid = std::process::id();
    let mut pids = [0u32; 1024];
    let mut needed = 0u32;
    let mut out = Vec::new();
    unsafe {
        if !K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed).as_bool() {
            return out;
        }
        let count = (needed as usize / 4).min(pids.len());
        let mut buf = [0u16; MAX_PATH as usize * 2];
        for &pid in &pids[..count] {
            if pid == 0 || pid == self_pid {
                continue;
            }
            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(
                    h,
                    PROCESS_NAME_WIN32,
                    windows::core::PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok();
                let _ = CloseHandle(h);
                if ok && len > 0 {
                    let s = String::from_utf16_lossy(&buf[..len as usize]);
                    let p = PathBuf::from(&s);
                    let fname = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if fname == "xflot.exe" {
                        out.push((pid, p));
                    }
                }
            }
        }
    }
    out
}

/// Sends a graceful shutdown + flush request over AI Bridge Named Pipe and waits for `xflot.exe` to exit.
pub fn graceful_shutdown_running_xflot(timeout_ms: u64) -> Vec<PathBuf> {
    let running = find_running_xflot_processes();
    if running.is_empty() {
        return Vec::new();
    }
    let paths: Vec<PathBuf> = running.iter().map(|(_, p)| p.clone()).collect();

    if NamedPipeClient::is_listening(DEFAULT_PIPE_NAME) {
        let req = BridgeRequest {
            id: "installer-shutdown".into(),
            client: ClientIdentity {
                client_id: "xflot-installer".into(),
                client_name: Some("xflot Installer".into()),
                client_version: Some(env!("CARGO_PKG_VERSION").into()),
                transport: Some("pipe-internal".into()),
            },
            method: "system.shutdown".into(),
            params: json!({}),
        };
        let _ = NamedPipeClient::send(DEFAULT_PIPE_NAME, &req, 2000);
    }

    // Wait cleanly for each running xflot.exe process handle to signal exit
    for (pid, _) in &running {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, *pid) {
                let _ = WaitForSingleObject(h, timeout_ms.min(8000) as u32);
                let _ = CloseHandle(h);
            }
        }
    }
    paths
}

pub fn launch_detached(exe: &Path, args: &[&str], work_dir: &Path, hide_console: bool) -> Result<u32, String> {
    let mut cmd = format!("\"{}\"", exe.display());
    for a in args {
        cmd.push(' ');
        if a.contains(' ') {
            cmd.push('"');
            cmd.push_str(a);
            cmd.push('"');
        } else {
            cmd.push_str(a);
        }
    }
    let mut cmd_w: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let dir_w = HSTRING::from(work_dir.to_string_lossy().as_ref());
    let mut si = STARTUPINFOW::default();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi = PROCESS_INFORMATION::default();
    let flags = if hide_console { CREATE_NO_WINDOW } else { DETACHED_PROCESS };
    unsafe {
        CreateProcessW(
            PCWSTR::null(),
            windows::core::PWSTR(cmd_w.as_mut_ptr()),
            None,
            None,
            false,
            flags,
            None,
            &dir_w,
            &si,
            &mut pi,
        )
        .map_err(|e| format!("Failed launching '{}': {}", exe.display(), e))?;
        let pid = pi.dwProcessId;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Ok(pid)
    }
}

pub fn open_in_shell(path: &Path) {
    let p_w = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("open"),
            &p_w,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_add_and_remove_preserve_existing_entries_and_spaces() {
        let orig = r#"C:\Windows\System32;C:\Program Files\Git\cmd;%USERPROFILE%\.cargo\bin"#;
        let cli = r#"C:\Users\Alex Doe\AppData\Local\Programs\xflot\bin"#;

        let (added, ch1) = add_dir_to_path_list(orig, cli);
        assert!(ch1);
        assert!(added.starts_with(orig));
        assert!(added.ends_with(cli));

        // Duplicate detection handles slashes / casing / trailing slash
        let (dedup, ch2) = add_dir_to_path_list(&added, &format!(r"{}\", cli.to_ascii_lowercase()));
        assert!(!ch2);
        assert_eq!(dedup, added);

        // Removing removes ONLY the xflot CLI entry
        let (removed, ch3) = remove_dir_from_path_list(&added, cli);
        assert!(ch3);
        assert_eq!(removed, orig);
    }
}
