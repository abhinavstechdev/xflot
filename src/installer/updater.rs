use crate::core::config::ReleaseChannel;
use crate::core::version::{
    compare_builds, extract_build_number_hint, parse_semver, BuildMetadata, VersionComparison,
    DATA_SCHEMA_VERSION,
};
use crate::installer::doctor::locate_install_and_manifest;
use crate::installer::hash::sha256_bytes;
use crate::installer::migrations::user_data_dir;
use crate::installer::windows_env::launch_detached;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_CUSTOM, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::CreateMutexW;

pub const GITHUB_OWNER: &str = "abhinavstechdev";
pub const GITHUB_REPO: &str = "xflot";
pub const RELEASES_API_URL: &str = "https://api.github.com/repos/abhinavstechdev/xflot/releases?per_page=15";

static IN_PROCESS_OP_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthenticityStatus {
    AuthenticodeSigned,
    GitHubTlsManifestVerified,
}

impl AuthenticityStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::AuthenticodeSigned => "Authenticode Signed + SHA-256 Verified",
            Self::GitHubTlsManifestVerified => "GitHub HTTPS + Manifest SHA-256 + PE Verified",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateError {
    OfflineOrNetwork(String),
    RateLimited {
        reset_epoch: Option<u64>,
        message: String,
    },
    NoReleaseFound(String),
    Cancelled,
    ConcurrentOperation,
    VerificationFailed(String),
    DowngradeBlocked(String),
    InstallFailed(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OfflineOrNetwork(s) => write!(f, "Network error: {}", s),
            Self::RateLimited { message, .. } => write!(f, "GitHub API rate limit: {}", message),
            Self::NoReleaseFound(s) => write!(f, "No matching release found: {}", s),
            Self::Cancelled => write!(f, "Update operation cancelled"),
            Self::ConcurrentOperation => write!(f, "Another update operation is already in progress"),
            Self::VerificationFailed(s) => write!(f, "Security verification failed: {}", s),
            Self::DowngradeBlocked(s) => write!(f, "Downgrade blocked: {}", s),
            Self::InstallFailed(s) => write!(f, "Installation error: {}", s),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAssetManifestEntry {
    pub name: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAssetMap {
    pub setup_exe: Option<ReleaseAssetManifestEntry>,
    pub portable_zip: Option<ReleaseAssetManifestEntry>,
    pub gui_exe: Option<ReleaseAssetManifestEntry>,
    pub cli_exe: Option<ReleaseAssetManifestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteReleaseManifest {
    pub schema_version: u32,
    pub app_name: String,
    pub repo: String,
    pub channel: String,
    pub tag: String,
    pub version: String,
    pub build_number: u64,
    pub build_timestamp: String,
    pub git_commit: String,
    pub data_schema_version: u32,
    #[serde(default)]
    pub release_notes: String,
    pub assets: ReleaseAssetMap,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteReleaseInfo {
    pub tag_name: String,
    pub release_name: String,
    pub channel: ReleaseChannel,
    pub prerelease: bool,
    pub published_at: String,
    pub html_url: String,
    pub release_notes: String,
    pub build: BuildMetadata,
    pub installer_asset_name: String,
    pub installer_download_url: String,
    pub installer_size_bytes: u64,
    pub expected_sha256: Option<String>,
    pub manifest_verified: bool,
}

impl RemoteReleaseInfo {
    pub fn version_key(&self) -> String {
        format!("{}+{}", self.build.semver, self.build.build_number)
    }

    pub fn display_label(&self) -> String {
        format!("v{} (Build {})", self.build.semver, self.build.build_number)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckSummary {
    pub checked_epoch: u64,
    pub channel: ReleaseChannel,
    pub installed_build: BuildMetadata,
    pub remote: RemoteReleaseInfo,
    pub comparison: String,
    pub update_available: bool,
    pub skipped: bool,
    pub not_modified: bool,
    pub etag: Option<String>,
    pub rate_limit_remaining: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadedUpdate {
    pub release: RemoteReleaseInfo,
    pub local_installer_path: PathBuf,
    pub verified_sha256: String,
    pub size_bytes: u64,
    pub authenticity: AuthenticityStatus,
    pub downloaded_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedUpdateState {
    pub last_check: Option<UpdateCheckSummary>,
    pub downloaded: Option<DownloadedUpdate>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RemoteUpdateUiSnapshot {
    pub checking: bool,
    pub downloading: bool,
    pub download_bytes: u64,
    pub download_total: Option<u64>,
    pub last_check: Option<UpdateCheckSummary>,
    pub downloaded: Option<DownloadedUpdate>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingUpdateMarker {
    pub from_version: String,
    pub from_build: u64,
    pub to_version: String,
    pub to_build: u64,
    pub channel: String,
    pub started_epoch: u64,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

pub struct UpdateOpGuard {
    mutex_handle: Option<HANDLE>,
}

impl UpdateOpGuard {
    pub fn try_acquire() -> Result<Self, UpdateError> {
        if IN_PROCESS_OP_ACTIVE.swap(true, Ordering::SeqCst) {
            return Err(UpdateError::ConcurrentOperation);
        }
        unsafe {
            match CreateMutexW(None, false, w!("Local\\xflot_update_operation_lock")) {
                Ok(h) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(h);
                        IN_PROCESS_OP_ACTIVE.store(false, Ordering::SeqCst);
                        return Err(UpdateError::ConcurrentOperation);
                    }
                    Ok(Self {
                        mutex_handle: Some(h),
                    })
                }
                Err(_) => Ok(Self { mutex_handle: None }),
            }
        }
    }
}

impl Drop for UpdateOpGuard {
    fn drop(&mut self) {
        if let Some(h) = self.mutex_handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        IN_PROCESS_OP_ACTIVE.store(false, Ordering::SeqCst);
    }
}

pub fn updates_cache_dir() -> PathBuf {
    user_data_dir().join("updates")
}

pub fn update_state_path() -> PathBuf {
    user_data_dir().join("update_state.json")
}

pub fn pending_update_marker_path() -> PathBuf {
    user_data_dir().join("pending_update_complete.json")
}

pub fn load_update_state() -> PersistedUpdateState {
    let p = update_state_path();
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_update_state(state: &PersistedUpdateState) -> Result<(), String> {
    let p = update_state_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("json.tmp");
    let raw = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

pub fn write_pending_update_marker(from: &BuildMetadata, to: &BuildMetadata, channel: ReleaseChannel) {
    let marker = PendingUpdateMarker {
        from_version: from.semver.clone(),
        from_build: from.build_number,
        to_version: to.semver.clone(),
        to_build: to.build_number,
        channel: channel.as_str().to_string(),
        started_epoch: epoch_now(),
    };
    let p = pending_update_marker_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(&marker) {
        let _ = fs::write(p, raw);
    }
}

/// Checks if a prior update requested restart notification and cleans up verified cache files.
pub fn take_pending_update_completion(running: &BuildMetadata) -> Option<PendingUpdateMarker> {
    let p = pending_update_marker_path();
    let raw = fs::read_to_string(&p).ok()?;
    let marker: PendingUpdateMarker = serde_json::from_str(&raw).ok()?;
    let _ = fs::remove_file(&p);

    // Report completion only if build actually changed or reached target build
    if running.build_number != marker.from_build || running.semver != marker.from_version {
        let mut st = load_update_state();
        st.downloaded = None;
        let _ = save_update_state(&st);
        Some(marker)
    } else {
        None
    }
}

pub fn active_installed_or_running_build() -> BuildMetadata {
    let (_, _, manifest) = locate_install_and_manifest();
    manifest
        .map(|m| m.build)
        .unwrap_or_else(BuildMetadata::current)
}

/// Validates that download/API URLs strictly use HTTPS against trusted GitHub hosts.
pub fn is_allowed_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "api.github.com"
        || host == "github.com"
        || host == "objects.githubusercontent.com"
        || host == "release-assets.githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

/// Optional runtime-only token for private repository access (never embedded in binaries).
fn runtime_auth_token() -> Option<String> {
    std::env::var("XFLOT_GITHUB_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[allow(dead_code)]
struct HttpResponseMeta {
    status: u16,
    etag: Option<String>,
    rate_remaining: Option<u32>,
    rate_reset: Option<u64>,
    body: Vec<u8>,
}

fn split_https_url(url: &str) -> Result<(String, String), UpdateError> {
    if !is_allowed_https_url(url) {
        return Err(UpdateError::VerificationFailed(format!(
            "Blocked non-HTTPS or untrusted host URL: {}",
            url
        )));
    }
    let rest = &url["https://".len()..];
    match rest.find('/') {
        Some(idx) => Ok((rest[..idx].to_string(), rest[idx..].to_string())),
        None => Ok((rest.to_string(), "/".to_string())),
    }
}

fn query_header_string(req: *mut c_void, query_flag: u32, custom_name: Option<&str>) -> Option<String> {
    unsafe {
        let mut len: u32 = 0;
        let name_h = custom_name.map(HSTRING::from);
        let name_ptr = name_h
            .as_ref()
            .map(|h| PCWSTR(h.as_ptr()))
            .unwrap_or(PCWSTR::null());
        let _ = WinHttpQueryHeaders(req, query_flag, name_ptr, None, &mut len, std::ptr::null_mut());
        if len == 0 {
            return None;
        }
        let mut buf: Vec<u16> = vec![0; (len as usize) / 2 + 2];
        let mut out_len = (buf.len() * 2) as u32;
        if WinHttpQueryHeaders(
            req,
            query_flag,
            name_ptr,
            Some(buf.as_mut_ptr().cast()),
            &mut out_len,
            std::ptr::null_mut(),
        )
        .is_ok()
        {
            let chars = (out_len as usize) / 2;
            let s = String::from_utf16_lossy(&buf[..chars.min(buf.len())]);
            let trimmed = s.trim_matches('\0').trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        None
    }
}

fn winhttp_request_with_redirects(
    initial_url: &str,
    etag_if_none_match: Option<&str>,
    dest_file: Option<&mut File>,
    expected_total: Option<u64>,
    cancel_flag: Option<&AtomicBool>,
    progress_cb: Option<&mut dyn FnMut(u64, Option<u64>)>,
) -> Result<HttpResponseMeta, UpdateError> {
    let mut url = initial_url.to_string();
    let mut dest_file = dest_file;
    let mut progress_cb = progress_cb;

    for _hop in 0..6 {
        if cancel_flag.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err(UpdateError::Cancelled);
        }
        let (host, path) = split_https_url(&url)?;

        unsafe {
            let session = WinHttpOpen(
                w!("xflot-updater/1.0"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if session.is_null() {
                return Err(UpdateError::OfflineOrNetwork(
                    "Failed to initialize Windows WinHTTP session".into(),
                ));
            }
            let _ = WinHttpSetTimeouts(session, 5000, 7000, 10000, 20000);

            let host_w = HSTRING::from(host.as_str());
            let conn = WinHttpConnect(session, &host_w, 443, 0);
            if conn.is_null() {
                let _ = WinHttpCloseHandle(session);
                return Err(UpdateError::OfflineOrNetwork(format!(
                    "Unable to reach '{}' (offline or DNS failure)",
                    host
                )));
            }

            let path_w = HSTRING::from(path.as_str());
            let req = WinHttpOpenRequest(
                conn,
                w!("GET"),
                &path_w,
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null_mut(),
                WINHTTP_FLAG_SECURE,
            );
            if req.is_null() {
                let _ = WinHttpCloseHandle(conn);
                let _ = WinHttpCloseHandle(session);
                return Err(UpdateError::OfflineOrNetwork("Failed opening HTTPS request".into()));
            }

            // Disable automatic redirects so we explicitly validate every redirect host/HTTPS
            let mut disable_redir: u32 = WINHTTP_DISABLE_REDIRECTS;
            let _ = WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(std::slice::from_raw_parts(
                    (&disable_redir as *const u32).cast::<u8>(),
                    std::mem::size_of::<u32>(),
                )),
            );
            let _ = &mut disable_redir;

            let mut hdrs = String::from("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\nUser-Agent: xflot-updater\r\n");
            if let Some(etag) = etag_if_none_match {
                if host == "api.github.com" {
                    hdrs.push_str(&format!("If-None-Match: {}\r\n", etag));
                }
            }
            if let Some(tok) = runtime_auth_token() {
                if host == "api.github.com" || host == "github.com" {
                    hdrs.push_str(&format!("Authorization: Bearer {}\r\n", tok));
                }
            }
            let hdrs_w = HSTRING::from(hdrs.as_str());

            let send_ok = WinHttpSendRequest(
                req,
                Some(hdrs_w.as_wide()),
                None,
                0,
                0,
                0,
            )
            .is_ok()
                && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok();

            if !send_ok {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(conn);
                let _ = WinHttpCloseHandle(session);
                return Err(UpdateError::OfflineOrNetwork(format!(
                    "HTTPS request failed for '{}'",
                    host
                )));
            }

            let mut status_u32: u32 = 0;
            let mut sz = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status_u32 as *mut u32).cast()),
                &mut sz,
                std::ptr::null_mut(),
            );
            let status = status_u32 as u16;
            let etag = query_header_string(req, WINHTTP_QUERY_CUSTOM, Some("ETag"));
            let rate_remaining = query_header_string(req, WINHTTP_QUERY_CUSTOM, Some("X-RateLimit-Remaining"))
                .and_then(|s| s.parse::<u32>().ok());
            let rate_reset = query_header_string(req, WINHTTP_QUERY_CUSTOM, Some("X-RateLimit-Reset"))
                .and_then(|s| s.parse::<u64>().ok());

            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let next_loc = query_header_string(req, WINHTTP_QUERY_LOCATION, None);
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(conn);
                let _ = WinHttpCloseHandle(session);
                let Some(next) = next_loc else {
                    return Err(UpdateError::OfflineOrNetwork("HTTP redirect without Location header".into()));
                };
                url = next;
                continue;
            }

            if status == 304 {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(conn);
                let _ = WinHttpCloseHandle(session);
                return Ok(HttpResponseMeta {
                    status,
                    etag,
                    rate_remaining,
                    rate_reset,
                    body: Vec::new(),
                });
            }

            if status == 403 || status == 429 {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(conn);
                let _ = WinHttpCloseHandle(session);
                if rate_remaining == Some(0) || status == 429 {
                    let msg = if let Some(reset) = rate_reset {
                        let wait = reset.saturating_sub(epoch_now());
                        format!("Rate limit exceeded (resets in {}m {}s)", wait / 60, wait % 60)
                    } else {
                        "GitHub API rate limit exceeded; please retry shortly".into()
                    };
                    return Err(UpdateError::RateLimited {
                        reset_epoch: rate_reset,
                        message: msg,
                    });
                }
                return Err(UpdateError::OfflineOrNetwork(format!("HTTP {} access denied", status)));
            }

            if status >= 400 {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(conn);
                let _ = WinHttpCloseHandle(session);
                return Err(UpdateError::OfflineOrNetwork(format!("GitHub returned HTTP {}", status)));
            }

            let content_len = query_header_string(req, WINHTTP_QUERY_CONTENT_LENGTH, None)
                .and_then(|s| s.parse::<u64>().ok())
                .or(expected_total);

            let mut body = Vec::new();
            let mut total_read: u64 = 0;
            let mut chunk = vec![0u8; 32 * 1024];

            loop {
                if cancel_flag.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                    let _ = WinHttpCloseHandle(req);
                    let _ = WinHttpCloseHandle(conn);
                    let _ = WinHttpCloseHandle(session);
                    return Err(UpdateError::Cancelled);
                }
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(req, &mut avail).is_err() {
                    let _ = WinHttpCloseHandle(req);
                    let _ = WinHttpCloseHandle(conn);
                    let _ = WinHttpCloseHandle(session);
                    return Err(UpdateError::OfflineOrNetwork("Connection interrupted while reading data".into()));
                }
                if avail == 0 {
                    break;
                }
                let want = (avail as usize).min(chunk.len()) as u32;
                let mut read: u32 = 0;
                if WinHttpReadData(req, chunk.as_mut_ptr().cast(), want, &mut read).is_err() {
                    let _ = WinHttpCloseHandle(req);
                    let _ = WinHttpCloseHandle(conn);
                    let _ = WinHttpCloseHandle(session);
                    return Err(UpdateError::OfflineOrNetwork("Read failed during transfer".into()));
                }
                if read == 0 {
                    break;
                }
                let slice = &chunk[..read as usize];
                if let Some(ref mut f) = dest_file {
                    f.write_all(slice)
                        .map_err(|e| UpdateError::InstallFailed(format!("Disk write error: {}", e)))?;
                } else {
                    body.extend_from_slice(slice);
                }
                total_read = total_read.saturating_add(read as u64);
                if let Some(ref mut cb) = progress_cb {
                    cb(total_read, content_len);
                }
            }

            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return Ok(HttpResponseMeta {
                status,
                etag,
                rate_remaining,
                rate_reset,
                body,
            });
        }
    }

    Err(UpdateError::OfflineOrNetwork("Too many HTTPS redirects".into()))
}

fn parse_sha256_sums_entry(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next().map(|n| n.trim_start_matches('*'))?;
        if name.eq_ignore_ascii_case(filename) && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Parses GitHub `/releases` JSON and optional `xflot-release.json` bytes into a channel-aware `RemoteReleaseInfo`.
pub fn parse_github_releases_for_channel(
    releases_json: &[u8],
    channel: ReleaseChannel,
    manifest_fetcher: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Result<RemoteReleaseInfo, UpdateError> {
    let all: Vec<GhRelease> = serde_json::from_slice(releases_json)
        .map_err(|e| UpdateError::VerificationFailed(format!("Invalid GitHub releases JSON: {}", e)))?;

    let candidates: Vec<&GhRelease> = match channel {
        ReleaseChannel::Stable => all
            .iter()
            .filter(|r| !r.draft && !r.prerelease && !r.tag_name.starts_with("dev-"))
            .collect(),
        ReleaseChannel::Dev => all.iter().filter(|r| !r.draft).collect(),
    };

    if candidates.is_empty() {
        return Err(UpdateError::NoReleaseFound(format!(
            "No published releases found for {} channel",
            channel.label()
        )));
    }

    // For Dev channel, inspect up to first 4 non-draft releases to pick the strictly highest (semver, build_number)
    let mut parsed_list = Vec::new();
    let inspect_limit = if channel == ReleaseChannel::Dev { 4 } else { 1 };
    for gh in candidates.into_iter().take(inspect_limit) {
        if let Ok(info) = build_remote_info(gh, channel, manifest_fetcher) {
            parsed_list.push(info);
        }
    }

    if parsed_list.is_empty() {
        return Err(UpdateError::NoReleaseFound(
            "Release exists but is missing xflot-setup-x64.exe asset".into(),
        ));
    }

    parsed_list.sort_by(|a, b| {
        let ka = (a.build.major, a.build.minor, a.build.patch, a.build.build_number);
        let kb = (b.build.major, b.build.minor, b.build.patch, b.build.build_number);
        kb.cmp(&ka)
    });
    Ok(parsed_list.remove(0))
}

fn build_remote_info(
    gh: &GhRelease,
    channel: ReleaseChannel,
    manifest_fetcher: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Result<RemoteReleaseInfo, UpdateError> {
    let setup_asset = gh
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("xflot-setup-x64.exe"))
        .ok_or_else(|| UpdateError::NoReleaseFound("Release missing xflot-setup-x64.exe".into()))?;

    let mut manifest_verified = false;
    let mut manifest_notes: Option<String> = None;
    let mut expected_sha256: Option<String> = setup_asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|s| s.to_ascii_lowercase());
    let mut expected_size = setup_asset.size;

    let mut build_opt: Option<BuildMetadata> = None;

    if let Some(m_asset) = gh.assets.iter().find(|a| a.name.eq_ignore_ascii_case("xflot-release.json")) {
        if let Some(raw_bytes) = manifest_fetcher(&m_asset.browser_download_url) {
            if let Ok(rm) = serde_json::from_slice::<RemoteReleaseManifest>(&raw_bytes) {
                if rm.app_name == "xflot" {
                    let (maj, min, pat) = parse_semver(&rm.version);
                    build_opt = Some(BuildMetadata {
                        major: maj,
                        minor: min,
                        patch: pat,
                        semver: rm.version.clone(),
                        build_number: rm.build_number,
                        build_timestamp: rm.build_timestamp.clone(),
                        git_commit: rm.git_commit.clone(),
                        release_channel: rm.channel.clone(),
                        data_schema_version: rm.data_schema_version.max(DATA_SCHEMA_VERSION),
                    });
                    if !rm.release_notes.trim().is_empty() {
                        manifest_notes = Some(rm.release_notes);
                    }
                    if let Some(ref sa) = rm.assets.setup_exe {
                        // Cross-check manifest sha256 against GitHub API digest if both exist!
                        if let Some(ref gh_dig) = expected_sha256 {
                            if !gh_dig.eq_ignore_ascii_case(&sa.sha256) {
                                return Err(UpdateError::VerificationFailed(
                                    "Release manifest SHA-256 disagrees with GitHub asset digest".into(),
                                ));
                            }
                        }
                        expected_sha256 = Some(sa.sha256.to_ascii_lowercase());
                        expected_size = sa.size_bytes;
                        manifest_verified = true;
                    }
                }
            }
        }
    }

    if expected_sha256.is_none() {
        if let Some(sums_asset) = gh.assets.iter().find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt")) {
            if let Some(raw) = manifest_fetcher(&sums_asset.browser_download_url) {
                let txt = String::from_utf8_lossy(&raw);
                if let Some(h) = parse_sha256_sums_entry(&txt, &setup_asset.name) {
                    expected_sha256 = Some(h);
                    manifest_verified = true;
                }
            }
        }
    } else if setup_asset.digest.is_some() {
        manifest_verified = true;
    }

    let body = gh.body.clone().unwrap_or_default();
    let rel_name = gh.name.clone().unwrap_or_else(|| gh.tag_name.clone());
    let build = build_opt.unwrap_or_else(|| {
        let ver_str = gh.tag_name.trim_start_matches('v').to_string();
        let mut parsed_ver = parse_semver(&ver_str);
        if parsed_ver == (0, 0, 0) {
            parsed_ver = parse_semver(&BuildMetadata::current().semver);
        }
        let (maj, min, pat) = parsed_ver;
        let bnum = extract_build_number_hint(&gh.tag_name, &rel_name, &body).unwrap_or(0);
        BuildMetadata {
            major: maj,
            minor: min,
            patch: pat,
            semver: format!("{}.{}.{}", maj, min, pat),
            build_number: bnum,
            build_timestamp: gh.published_at.clone().unwrap_or_default(),
            git_commit: String::new(),
            release_channel: channel.as_str().to_string(),
            data_schema_version: DATA_SCHEMA_VERSION,
        }
    });

    Ok(RemoteReleaseInfo {
        tag_name: gh.tag_name.clone(),
        release_name: rel_name,
        channel: if gh.prerelease || gh.tag_name.starts_with("dev-") {
            ReleaseChannel::Dev
        } else {
            ReleaseChannel::Stable
        },
        prerelease: gh.prerelease,
        published_at: gh.published_at.clone().unwrap_or_default(),
        html_url: gh
            .html_url
            .clone()
            .unwrap_or_else(|| format!("https://github.com/{}/{}/releases", GITHUB_OWNER, GITHUB_REPO)),
        release_notes: manifest_notes.unwrap_or(body),
        build,
        installer_asset_name: setup_asset.name.clone(),
        installer_download_url: setup_asset.browser_download_url.clone(),
        installer_size_bytes: expected_size,
        expected_sha256,
        manifest_verified,
    })
}

/// Checks GitHub Releases over HTTPS for the requested release channel cleanly using WinHTTP + ETag caching.
pub fn check_for_updates(
    channel: ReleaseChannel,
    cached_etag: Option<&str>,
    skipped_version: Option<&str>,
) -> Result<UpdateCheckSummary, UpdateError> {
    let installed = active_installed_or_running_build();
    let prev_state = load_update_state();
    let same_channel_etag = prev_state
        .last_check
        .as_ref()
        .filter(|p| p.channel == channel)
        .and(cached_etag);

    let mut resp = winhttp_request_with_redirects(
        RELEASES_API_URL,
        same_channel_etag,
        None,
        None,
        None,
        None,
    )?;

    if resp.status == 304 {
        let mut st = prev_state;
        if let Some(mut prev) = st.last_check.take() {
            if prev.channel == channel {
                prev.checked_epoch = epoch_now();
                prev.not_modified = true;
                prev.installed_build = installed.clone();
                let cmp = compare_builds(&installed, &prev.remote.build);
                prev.comparison = cmp.label().to_string();
                prev.update_available = cmp == VersionComparison::NewerAvailable;
                prev.skipped = skipped_version == Some(prev.remote.version_key().as_str());
                st.last_check = Some(prev.clone());
                st.last_error = None;
                let _ = save_update_state(&st);
                return Ok(prev);
            }
        }
        // Fallback if cache missing on 304: re-request unconditionally
        resp = winhttp_request_with_redirects(RELEASES_API_URL, None, None, None, None, None)?;
    }

    let remote = parse_github_releases_for_channel(&resp.body, channel, &mut |url| {
        winhttp_request_with_redirects(url, None, None, None, None, None)
            .ok()
            .map(|r| r.body)
    })?;

    let cmp = compare_builds(&installed, &remote.build);
    let update_available = cmp == VersionComparison::NewerAvailable;
    let skipped = skipped_version == Some(remote.version_key().as_str());
    let summary = UpdateCheckSummary {
        checked_epoch: epoch_now(),
        channel,
        installed_build: installed,
        comparison: cmp.label().to_string(),
        update_available,
        skipped,
        not_modified: false,
        etag: resp.etag,
        rate_limit_remaining: resp.rate_remaining,
        remote,
    };

    let mut st = load_update_state();
    st.last_check = Some(summary.clone());
    st.last_error = None;
    let _ = save_update_state(&st);

    Ok(summary)
}

/// Downloads the verified installer for `remote`, validating HTTPS origin, byte length, SHA-256,
/// PE `ProductName == "xflot"`, and Windows Authenticode trust before returning.
pub fn download_and_verify_update(
    remote: &RemoteReleaseInfo,
    cancel_flag: Option<&AtomicBool>,
    allow_downgrade: bool,
    mut progress_cb: impl FnMut(u64, Option<u64>),
) -> Result<DownloadedUpdate, UpdateError> {
    let _guard = UpdateOpGuard::try_acquire()?;
    let installed = active_installed_or_running_build();
    if compare_builds(&installed, &remote.build) == VersionComparison::OlderCandidate && !allow_downgrade {
        return Err(UpdateError::DowngradeBlocked(format!(
            "Remote {} is older than installed {}",
            remote.display_label(),
            installed.display_version_build()
        )));
    }

    let expected_hash = remote.expected_sha256.as_ref().ok_or_else(|| {
        UpdateError::VerificationFailed(
            "Release does not provide a SHA-256 digest or manifest checksum; refusing unverified download".into(),
        )
    })?;

    if !is_allowed_https_url(&remote.installer_download_url) {
        return Err(UpdateError::VerificationFailed(format!(
            "Untrusted download URL: {}",
            remote.installer_download_url
        )));
    }

    let dir = updates_cache_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| UpdateError::InstallFailed(format!("Cannot create update cache: {}", e)))?;
    let clean_tag: String = remote
        .tag_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let final_path = dir.join(format!("xflot-setup-x64-{}-b{}.exe", clean_tag, remote.build.build_number));
    let part_path = final_path.with_extension("exe.part");
    let _ = fs::remove_file(&part_path);

    let mut f = File::create(&part_path)
        .map_err(|e| UpdateError::InstallFailed(format!("Cannot create temp file: {}", e)))?;

    let transfer_res = winhttp_request_with_redirects(
        &remote.installer_download_url,
        None,
        Some(&mut f),
        Some(remote.installer_size_bytes),
        cancel_flag,
        Some(&mut progress_cb),
    );
    drop(f);

    if let Err(e) = transfer_res {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }

    let (verified_sha256, actual_size, authenticity) = verify_downloaded_installer(
        &part_path,
        remote.installer_size_bytes,
        expected_hash,
    )?;

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path)
        .map_err(|e| UpdateError::InstallFailed(format!("Failed finalizing download: {}", e)))?;

    let out = DownloadedUpdate {
        release: remote.clone(),
        local_installer_path: final_path,
        verified_sha256,
        size_bytes: actual_size,
        authenticity,
        downloaded_epoch: epoch_now(),
    };

    let mut st = load_update_state();
    st.downloaded = Some(out.clone());
    st.last_error = None;
    let _ = save_update_state(&st);

    Ok(out)
}

/// Verifies file size, SHA-256 digest, valid PE executable headers, embedded PE `ProductName == "xflot"`,
/// and Windows Authenticode status (rejecting invalid/tampered signatures).
pub fn verify_downloaded_installer(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(String, u64, AuthenticityStatus), UpdateError> {
    let bytes = fs::read(path)
        .map_err(|e| UpdateError::VerificationFailed(format!("Cannot read downloaded file: {}", e)))?;
    let actual_size = bytes.len() as u64;
    if actual_size < 64 * 1024 {
        return Err(UpdateError::VerificationFailed(format!(
            "Downloaded installer is unexpectedly small ({} bytes)",
            actual_size
        )));
    }
    if expected_size > 0 && actual_size != expected_size {
        return Err(UpdateError::VerificationFailed(format!(
            "Size mismatch: expected {} bytes, got {} bytes",
            expected_size, actual_size
        )));
    }

    let actual_hash = sha256_bytes(&bytes);
    if !actual_hash.eq_ignore_ascii_case(expected_sha256) {
        return Err(UpdateError::VerificationFailed(format!(
            "SHA-256 mismatch: expected {}, got {}",
            expected_sha256, actual_hash
        )));
    }

    verify_pe_header(&bytes)?;
    verify_pe_product_name(path)?;
    let authenticity = check_authenticode_status(path)?;

    Ok((actual_hash, actual_size, authenticity))
}

fn verify_pe_header(bytes: &[u8]) -> Result<(), UpdateError> {
    if bytes.len() < 128 || &bytes[0..2] != b"MZ" {
        return Err(UpdateError::VerificationFailed("File is not a valid Windows PE binary".into()));
    }
    let e_lfanew = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]) as usize;
    if e_lfanew + 4 > bytes.len() || &bytes[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return Err(UpdateError::VerificationFailed("Invalid PE NT signature".into()));
    }
    Ok(())
}

fn verify_pe_product_name(path: &Path) -> Result<(), UpdateError> {
    unsafe {
        let dll = LoadLibraryW(w!("version.dll"));
        let Ok(dll) = dll else {
            return Ok(());
        };
        type GetSzFn = unsafe extern "system" fn(PCWSTR, *mut u32) -> u32;
        type GetInfoFn = unsafe extern "system" fn(PCWSTR, u32, u32, *mut c_void) -> i32;
        type VerQueryFn = unsafe extern "system" fn(*const c_void, PCWSTR, *mut *mut c_void, *mut u32) -> i32;

        let p_sz = GetProcAddress(dll, windows::core::s!("GetFileVersionInfoSizeW"));
        let p_get = GetProcAddress(dll, windows::core::s!("GetFileVersionInfoW"));
        let p_qry = GetProcAddress(dll, windows::core::s!("VerQueryValueW"));
        let (Some(f_sz), Some(f_get), Some(f_qry)) = (p_sz, p_get, p_qry) else {
            return Ok(());
        };

        let get_sz: GetSzFn = std::mem::transmute(f_sz);
        let get_info: GetInfoFn = std::mem::transmute(f_get);
        let ver_query: VerQueryFn = std::mem::transmute(f_qry);

        let path_w = HSTRING::from(path.to_string_lossy().as_ref());
        let mut handle = 0u32;
        let sz = get_sz(PCWSTR(path_w.as_ptr()), &mut handle);
        if sz == 0 {
            return Err(UpdateError::VerificationFailed(
                "Missing Win32 VERSIONINFO metadata on downloaded installer".into(),
            ));
        }
        let mut buf = vec![0u8; sz as usize];
        if get_info(PCWSTR(path_w.as_ptr()), 0, sz, buf.as_mut_ptr().cast()) == 0 {
            return Err(UpdateError::VerificationFailed("Failed reading PE VERSIONINFO".into()));
        }
        let mut val_ptr: *mut c_void = std::ptr::null_mut();
        let mut val_len: u32 = 0;
        let sub = w!("\\StringFileInfo\\040904B0\\ProductName");
        if ver_query(buf.as_ptr().cast(), sub, &mut val_ptr, &mut val_len) != 0
            && !val_ptr.is_null()
            && val_len > 0
        {
            let slice = std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize);
            let prod = String::from_utf16_lossy(slice).trim_matches('\0').to_string();
            if prod != "xflot" {
                return Err(UpdateError::VerificationFailed(format!(
                    "Unexpected PE ProductName '{}' (expected 'xflot')",
                    prod
                )));
            }
        }
        Ok(())
    }
}

fn check_authenticode_status(path: &Path) -> Result<AuthenticityStatus, UpdateError> {
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }
    #[repr(C)]
    struct WintrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: PCWSTR,
        h_file: *mut c_void,
        pg_known_subject: *mut c_void,
    }
    #[repr(C)]
    struct WintrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WintrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: PCWSTR,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    unsafe {
        let Ok(dll) = LoadLibraryW(w!("wintrust.dll")) else {
            return Ok(AuthenticityStatus::GitHubTlsManifestVerified);
        };
        let Some(func) = GetProcAddress(dll, windows::core::s!("WinVerifyTrust")) else {
            return Ok(AuthenticityStatus::GitHubTlsManifestVerified);
        };
        type WvtFn = unsafe extern "system" fn(*mut c_void, *const Guid, *mut WintrustData) -> i32;
        let wvt: WvtFn = std::mem::transmute(func);

        let path_w = HSTRING::from(path.to_string_lossy().as_ref());
        let mut file_info = WintrustFileInfo {
            cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32,
            pcwsz_file_path: PCWSTR(path_w.as_ptr()),
            h_file: std::ptr::null_mut(),
            pg_known_subject: std::ptr::null_mut(),
        };
        let mut data = WintrustData {
            cb_struct: std::mem::size_of::<WintrustData>() as u32,
            p_policy_callback_data: std::ptr::null_mut(),
            p_sip_client_data: std::ptr::null_mut(),
            dw_ui_choice: 2, // WTD_UI_NONE
            fdw_revocation_checks: 0,
            dw_union_choice: 1, // WTD_CHOICE_FILE
            p_file: &mut file_info,
            dw_state_action: 0,
            h_wvt_state_data: std::ptr::null_mut(),
            pwsz_url_reference: PCWSTR::null(),
            dw_prov_flags: 0x1000, // WTD_CACHE_ONLY_URL_RETRIEVAL (never hangs offline)
            dw_ui_context: 0,
            p_signature_settings: std::ptr::null_mut(),
        };
        // WINTRUST_ACTION_GENERIC_VERIFY_V2
        let action_guid = Guid {
            data1: 0x00AAC56B,
            data2: 0xCD44,
            data3: 0x11d0,
            data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
        };
        let status = wvt(std::ptr::null_mut(), &action_guid, &mut data);
        const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;
        match status {
            0 => Ok(AuthenticityStatus::AuthenticodeSigned),
            TRUST_E_NOSIGNATURE => Ok(AuthenticityStatus::GitHubTlsManifestVerified),
            err => Err(UpdateError::VerificationFailed(format!(
                "Invalid or untrusted Authenticode signature (0x{:08X})",
                err as u32
            ))),
        }
    }
}

/// Executes a verified downloaded `xflot-setup-x64.exe` externally (re-verifying SHA-256 right before launch!),
/// writes the completion marker, and returns immediately so the running app can exit cleanly if needed.
pub fn launch_verified_update_installer(
    downloaded: &DownloadedUpdate,
    allow_downgrade: bool,
    launch_after: bool,
    quiet: bool,
) -> Result<u32, UpdateError> {
    let _guard = UpdateOpGuard::try_acquire()?;

    let installed = active_installed_or_running_build();
    if compare_builds(&installed, &downloaded.release.build) == VersionComparison::OlderCandidate
        && !allow_downgrade
    {
        return Err(UpdateError::DowngradeBlocked(
            "Verified package is older than currently installed build".into(),
        ));
    }

    // Re-verify right before execution so TOCTOU disk tampering cannot execute unverified code!
    let _ = verify_downloaded_installer(
        &downloaded.local_installer_path,
        downloaded.size_bytes,
        &downloaded.verified_sha256,
    )?;

    write_pending_update_marker(
        &installed,
        &downloaded.release.build,
        downloaded.release.channel,
    );

    let mut args = Vec::new();
    if quiet {
        args.push("--quiet");
    }
    if launch_after {
        args.push("--launch");
    }
    if allow_downgrade {
        args.push("--allow-downgrade");
    }
    let work_dir = downloaded
        .local_installer_path
        .parent()
        .unwrap_or_else(|| Path::new(r"C:\"));

    launch_detached(&downloaded.local_installer_path, &args, work_dir, false)
        .map_err(UpdateError::InstallFailed)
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

    #[test]
    fn stable_and_dev_channel_release_parsing_and_digest_verification() {
        let releases_json = br#"[
          {
            "tag_name": "dev-build-112",
            "name": "xflot Dev Build 112",
            "body": "Automated main CI build 112",
            "draft": false,
            "prerelease": true,
            "published_at": "2026-11-28T12:00:00Z",
            "html_url": "https://github.com/abhinavstechdev/xflot/releases/tag/dev-build-112",
            "assets": [
              {
                "name": "xflot-setup-x64.exe",
                "browser_download_url": "https://github.com/abhinavstechdev/xflot/releases/download/dev-build-112/xflot-setup-x64.exe",
                "size": 70000,
                "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
              }
            ]
          },
          {
            "tag_name": "v0.2.1",
            "name": "xflot v0.2.1",
            "body": "Stable release Build 106",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-11-28T11:27:00Z",
            "html_url": "https://github.com/abhinavstechdev/xflot/releases/tag/v0.2.1",
            "assets": [
              {
                "name": "xflot-setup-x64.exe",
                "browser_download_url": "https://github.com/abhinavstechdev/xflot/releases/download/v0.2.1/xflot-setup-x64.exe",
                "size": 6066688,
                "digest": "sha256:e38832f83641fc582d933d712f5c2bb425aa5fe7b5943eb3ee84da92d26bcc62"
              }
            ]
          }
        ]"#;

        let stable = parse_github_releases_for_channel(releases_json, ReleaseChannel::Stable, &mut |_| None)
            .expect("stable parse");
        assert_eq!(stable.tag_name, "v0.2.1");
        assert_eq!(stable.build.semver, "0.2.1");
        assert_eq!(stable.build.build_number, 106);

        let dev = parse_github_releases_for_channel(releases_json, ReleaseChannel::Dev, &mut |_| None)
            .expect("dev parse");
        assert_eq!(dev.tag_name, "dev-build-112");
        assert_eq!(dev.build.build_number, 112);
        assert!(dev.prerelease);
    }

    #[test]
    fn https_allowlist_and_tampered_binary_rejection() {
        assert!(is_allowed_https_url("https://api.github.com/repos/abhinavstechdev/xflot/releases"));
        assert!(is_allowed_https_url("https://objects.githubusercontent.com/github-production-release-asset/foo"));
        assert!(!is_allowed_https_url("http://github.com/abhinavstechdev/xflot/releases/download/x"));
        assert!(!is_allowed_https_url("https://evil.example.com/xflot-setup-x64.exe"));

        // Tampered PE / bad SHA-256 must fail security verification cleanly
        let tmp = std::env::temp_dir().join("xflot_updater_verify_test.exe");
        let fake_bytes = vec![0x41u8; 70_000];
        fs::write(&tmp, &fake_bytes).unwrap();
        let h = sha256_bytes(&fake_bytes);
        // Even with matching SHA-256, non-PE bytes must be rejected
        assert!(verify_downloaded_installer(&tmp, fake_bytes.len() as u64, &h).is_err());
        // With wrong SHA-256 must also fail
        assert!(verify_downloaded_installer(&tmp, fake_bytes.len() as u64, "deadbeef").is_err());
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn sha256_sums_parser_extracts_exact_asset_digest() {
        let txt = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  xflot-cli.exe\n\
                   bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *xflot-setup-x64.exe\n";
        assert_eq!(
            parse_sha256_sums_entry(txt, "xflot-setup-x64.exe").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
    }

    #[test]
    fn dev_latest_manifest_updates_same_semver_without_version_bump() {
        let releases_json = br#"[
          {
            "tag_name": "dev-latest",
            "name": "xflot Dev Build 125 (v0.2.1)",
            "body": "CI dev build",
            "draft": false,
            "prerelease": true,
            "published_at": "2026-11-28T14:00:00Z",
            "html_url": "https://github.com/abhinavstechdev/xflot/releases/tag/dev-latest",
            "assets": [
              {
                "name": "xflot-release.json",
                "browser_download_url": "https://github.com/abhinavstechdev/xflot/releases/download/dev-latest/xflot-release.json",
                "size": 512
              },
              {
                "name": "xflot-setup-x64.exe",
                "browser_download_url": "https://github.com/abhinavstechdev/xflot/releases/download/dev-latest/xflot-setup-x64.exe",
                "size": 6066688,
                "digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
              }
            ]
          },
          {
            "tag_name": "v0.2.1",
            "name": "xflot v0.2.1",
            "body": "Build 106",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-11-28T11:27:00Z",
            "assets": [
              {
                "name": "xflot-setup-x64.exe",
                "browser_download_url": "https://github.com/abhinavstechdev/xflot/releases/download/v0.2.1/xflot-setup-x64.exe",
                "size": 6066688,
                "digest": "sha256:e38832f83641fc582d933d712f5c2bb425aa5fe7b5943eb3ee84da92d26bcc62"
              }
            ]
          }
        ]"#;

        let manifest_json = br#"{
          "schema_version": 1,
          "app_name": "xflot",
          "repo": "abhinavstechdev/xflot",
          "channel": "dev",
          "tag": "dev-latest",
          "version": "0.2.1",
          "build_number": 125,
          "build_timestamp": "2026-11-28T14:00:00Z",
          "git_commit": "abc9999",
          "data_schema_version": 2,
          "release_notes": "Automated CI build 125",
          "assets": {
            "setup_exe": {
              "name": "xflot-setup-x64.exe",
              "size_bytes": 6066688,
              "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
            },
            "portable_zip": null,
            "gui_exe": null,
            "cli_exe": null
          }
        }"#;

        // Stable channel ignores prerelease dev-latest completely
        let stable = parse_github_releases_for_channel(releases_json, ReleaseChannel::Stable, &mut |_| None).unwrap();
        assert_eq!(stable.tag_name, "v0.2.1");
        assert_eq!(stable.build.build_number, 106);

        // Dev channel reads xflot-release.json on dev-latest & sees Build 125 even though semver stayed 0.2.1
        let dev = parse_github_releases_for_channel(releases_json, ReleaseChannel::Dev, &mut |_| Some(manifest_json.to_vec())).unwrap();
        assert_eq!(dev.tag_name, "dev-latest");
        assert_eq!(dev.build.semver, "0.2.1");
        assert_eq!(dev.build.build_number, 125);
        assert!(dev.manifest_verified);
        assert_eq!(compare_builds(&stable.build, &dev.build), VersionComparison::NewerAvailable);
    }

    #[test]
    fn concurrent_update_guard_and_downgrade_prevention() {
        let g1 = UpdateOpGuard::try_acquire().expect("first lock must succeed");
        assert!(matches!(UpdateOpGuard::try_acquire(), Err(UpdateError::ConcurrentOperation)));
        drop(g1);
        assert!(UpdateOpGuard::try_acquire().is_ok());

        // Download against older remote build must be rejected cleanly
        let running = active_installed_or_running_build();
        let older_remote = RemoteReleaseInfo {
            tag_name: "v0.0.1".into(),
            release_name: "Old".into(),
            channel: ReleaseChannel::Stable,
            prerelease: false,
            published_at: "".into(),
            html_url: "".into(),
            release_notes: "".into(),
            build: BuildMetadata {
                major: 0,
                minor: 0,
                patch: 1,
                semver: "0.0.1".into(),
                build_number: 1,
                build_timestamp: "".into(),
                git_commit: "".into(),
                release_channel: "stable".into(),
                data_schema_version: DATA_SCHEMA_VERSION,
            },
            installer_asset_name: "xflot-setup-x64.exe".into(),
            installer_download_url: "https://github.com/abhinavstechdev/xflot/releases/download/v0.0.1/xflot-setup-x64.exe".into(),
            installer_size_bytes: 70000,
            expected_sha256: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            manifest_verified: true,
        };
        assert!(compare_builds(&running, &older_remote.build) == VersionComparison::OlderCandidate);
        let res = download_and_verify_update(&older_remote, None, false, |_, _| {});
        assert!(matches!(res, Err(UpdateError::DowngradeBlocked(_))));
    }
}
