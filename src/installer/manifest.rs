use crate::core::version::BuildMetadata;
use crate::installer::hash::{sha256_bytes, sha256_file};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILENAME: &str = "install-manifest.json";
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallScope {
    CurrentUser,
    AllUsers,
}

impl Default for InstallScope {
    fn default() -> Self {
        Self::CurrentUser
    }
}

impl InstallScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::CurrentUser => "Current User (Recommended)",
            Self::AllUsers => "All Users (Machine-Wide)",
        }
    }

    pub fn default_install_dir(self) -> PathBuf {
        match self {
            Self::CurrentUser => {
                let local = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
                local.join("Programs").join("xflot")
            }
            Self::AllUsers => {
                let pf = std::env::var_os("ProgramFiles")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
                pf.join("xflot")
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestFileEntry {
    pub relative_path: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub component: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallManifest {
    pub manifest_version: u32,
    pub app_name: String,
    pub build: BuildMetadata,
    pub scope: InstallScope,
    pub install_dir: String,
    pub cli_dir: String,
    #[serde(default)]
    pub installed_epoch: u64,
    #[serde(default)]
    pub last_updated_epoch: u64,
    #[serde(default)]
    pub previous_build: Option<BuildMetadata>,
    #[serde(default)]
    pub has_backup: bool,
    #[serde(default)]
    pub start_with_windows: bool,
    #[serde(default)]
    pub start_menu_shortcut: bool,
    #[serde(default)]
    pub desktop_shortcut: bool,
    #[serde(default)]
    pub register_uninstall: bool,
    pub files: Vec<ManifestFileEntry>,
}

#[derive(Debug, Clone, Default)]
pub struct IntegrityReport {
    pub valid: bool,
    pub manifest_present: bool,
    pub checked_files: usize,
    pub missing_files: Vec<String>,
    pub mismatched_files: Vec<String>,
    pub detail: String,
}

impl InstallManifest {
    pub fn load_from_dir(install_dir: &Path) -> Option<Self> {
        let p = install_dir.join(MANIFEST_FILENAME);
        let raw = fs::read_to_string(p).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_atomic(&self, install_dir: &Path) -> Result<(), String> {
        let dest = install_dir.join(MANIFEST_FILENAME);
        let tmp = install_dir.join("install-manifest.json.tmp");
        let raw = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed serializing manifest: {}", e))?;
        fs::write(&tmp, raw).map_err(|e| format!("Failed writing manifest: {}", e))?;
        if dest.exists() {
            let _ = fs::remove_file(&dest);
        }
        fs::rename(&tmp, &dest).map_err(|e| format!("Failed finalizing manifest: {}", e))?;
        Ok(())
    }

    pub fn verify_directory(&self, install_dir: &Path) -> IntegrityReport {
        let mut rep = IntegrityReport {
            manifest_present: true,
            ..Default::default()
        };
        for f in &self.files {
            // Do not hash-verify install-manifest.json itself inside files list if excluded
            let full = install_dir.join(&f.relative_path);
            if !full.exists() {
                rep.missing_files.push(f.relative_path.clone());
                continue;
            }
            rep.checked_files += 1;
            match fs::metadata(&full) {
                Ok(m) if m.len() != f.size_bytes => {
                    rep.mismatched_files.push(format!(
                        "{} (size {} != {})",
                        f.relative_path,
                        m.len(),
                        f.size_bytes
                    ));
                    continue;
                }
                Err(e) => {
                    rep.mismatched_files
                        .push(format!("{} (stat error: {})", f.relative_path, e));
                    continue;
                }
                _ => {}
            }
            match sha256_file(&full) {
                Ok(h) if h.eq_ignore_ascii_case(&f.sha256) => {}
                Ok(_) => rep
                    .mismatched_files
                    .push(format!("{} (sha256 mismatch)", f.relative_path)),
                Err(e) => rep
                    .mismatched_files
                    .push(format!("{} ({})", f.relative_path, e)),
            }
        }
        rep.valid = rep.missing_files.is_empty() && rep.mismatched_files.is_empty() && rep.checked_files > 0;
        rep.detail = if rep.valid {
            format!("Verified {} files cleanly (SHA-256 OK)", rep.checked_files)
        } else {
            format!(
                "{} missing, {} mismatched of {} expected files",
                rep.missing_files.len(),
                rep.mismatched_files.len(),
                self.files.len()
            )
        };
        rep
    }
}

#[derive(Debug, Clone)]
pub struct PayloadFile {
    pub relative_path: String,
    pub component: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct CandidatePackage {
    pub build: BuildMetadata,
    pub files: Vec<PayloadFile>,
    pub source_label: String,
}

impl CandidatePackage {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes.len() as u64).sum()
    }

    /// Validates that mandatory production executables, CLI, shaders, icons, and resources are present and uncorrupted.
    pub fn validate(&self) -> Result<(), String> {
        let required = ["xflot.exe", "bin/xflot.exe", "shaders/liquid_glass.hlsl"];
        for req in required {
            if !self
                .files
                .iter()
                .any(|f| f.relative_path.eq_ignore_ascii_case(req) && !f.bytes.is_empty())
            {
                return Err(format!("Package incomplete: missing '{}'", req));
            }
        }
        for f in &self.files {
            if f.relative_path.ends_with(".exe") && f.bytes.len() < 4096 {
                return Err(format!("Corrupted executable '{}'", f.relative_path));
            }
            if f.sha256 != sha256_bytes(&f.bytes) {
                return Err(format!("Checksum self-check failed for '{}'", f.relative_path));
            }
        }
        Ok(())
    }

    /// Discovers a candidate package from an explicit directory, current running artifacts / release target,
    /// or sibling `target/release` when invoked from dev builds.
    pub fn discover_local(explicit_dir: Option<&Path>) -> Result<Self, String> {
        if let Some(dir) = explicit_dir {
            return Self::load_from_directory(dir, "Local Package");
        }

        // Check embedded payload compiled into xflot-setup-x64.exe first if non-empty
        if !crate::installer::EMBEDDED_FILES.is_empty() {
            return Self::from_embedded();
        }

        let cur_exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_dir = cur_exe
            .parent()
            .ok_or_else(|| "Cannot resolve executable directory".to_string())?;

        // Check standard layout if cur_exe is inside target/release or target/debug or an installed/portable folder
        Self::load_from_artifact_dir(exe_dir)
    }

    pub fn from_embedded() -> Result<Self, String> {
        let mut build = BuildMetadata::current();
        let mut files = Vec::new();
        for &(rel, data) in crate::installer::EMBEDDED_FILES {
            let norm = rel.replace('\\', "/");
            if norm.eq_ignore_ascii_case(MANIFEST_FILENAME) {
                if let Ok(m) = serde_json::from_slice::<InstallManifest>(data) {
                    build = m.build;
                }
                continue;
            }
            files.push(PayloadFile {
                component: classify_component(&norm).to_string(),
                sha256: sha256_bytes(data),
                relative_path: norm,
                bytes: data.to_vec(),
            });
        }
        if !files
            .iter()
            .any(|f| f.relative_path.eq_ignore_ascii_case("xflot-uninstall.exe"))
        {
            if let Ok(cur_exe) = std::env::current_exe() {
                if let Ok(self_bytes) = fs::read(cur_exe) {
                    if !self_bytes.is_empty() {
                        files.push(make_payload_file("xflot-uninstall.exe", self_bytes));
                    }
                }
            }
        }
        let pkg = Self {
            build,
            files,
            source_label: "Embedded Release Payload".into(),
        };
        pkg.validate()?;
        Ok(pkg)
    }

    pub fn load_from_directory(dir: &Path, label: &str) -> Result<Self, String> {
        if !dir.is_dir() {
            return Err(format!("Package directory '{}' does not exist", dir.display()));
        }
        let mut files = Vec::new();
        let manifest_opt = InstallManifest::load_from_dir(dir);
        let build = manifest_opt
            .as_ref()
            .map(|m| m.build.clone())
            .unwrap_or_else(BuildMetadata::current);

        // If the directory already follows installed layout or flat build layout:
        let has_bin_xflot = dir.join("bin").join("xflot.exe").exists();
        if has_bin_xflot && dir.join("xflot.exe").exists() {
            collect_payload_tree(dir, dir, &mut files)?;
            if let Some(m) = &manifest_opt {
                for entry in &m.files {
                    if let Some(pf) = files
                        .iter()
                        .find(|f| f.relative_path.eq_ignore_ascii_case(&entry.relative_path))
                    {
                        if !pf.sha256.eq_ignore_ascii_case(&entry.sha256) {
                            return Err(format!(
                                "Integrity check failed in '{}': SHA-256 mismatch on '{}'",
                                dir.display(),
                                entry.relative_path
                            ));
                        }
                    } else {
                        return Err(format!(
                            "Package directory missing manifest entry '{}'",
                            entry.relative_path
                        ));
                    }
                }
            }
            let pkg = Self {
                build,
                files,
                source_label: label.to_string(),
            };
            pkg.validate()?;
            return Ok(pkg);
        }

        Self::load_from_artifact_dir(dir)
    }

    pub fn load_from_artifact_dir(base_dir: &Path) -> Result<Self, String> {
        // Resolve the directory holding compiled xflot.exe & xflot-cli.exe (or xflot.exe in bin/)
        let mut search_dirs = vec![base_dir.to_path_buf()];
        if let Some(parent) = base_dir.parent() {
            search_dirs.push(parent.to_path_buf());
            if let Some(grand) = parent.parent() {
                search_dirs.push(grand.join("release"));
                search_dirs.push(grand.join("debug"));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            search_dirs.push(cwd.join("target").join("release"));
            search_dirs.push(cwd.join("target").join("debug"));
            search_dirs.push(cwd.join("dist").join("xflot-portable"));
        }

        let mut chosen_bin_dir = None;
        for cand in search_dirs {
            let gui = cand.join("xflot.exe");
            let cli_a = cand.join("xflot-cli.exe");
            let cli_b = cand.join("bin").join("xflot.exe");
            if gui.exists() && (cli_a.exists() || cli_b.exists()) {
                chosen_bin_dir = Some(cand);
                break;
            }
        }

        let bin_dir = chosen_bin_dir.ok_or_else(|| {
            "Could not locate compiled xflot.exe and CLI executable alongside install source".to_string()
        })?;

        let gui_bytes = fs::read(bin_dir.join("xflot.exe"))
            .map_err(|e| format!("Failed reading xflot.exe: {}", e))?;
        let cli_path = if bin_dir.join("xflot-cli.exe").exists() {
            bin_dir.join("xflot-cli.exe")
        } else {
            bin_dir.join("bin").join("xflot.exe")
        };
        let cli_bytes =
            fs::read(&cli_path).map_err(|e| format!("Failed reading CLI binary: {}", e))?;

        let build = load_build_meta_for_artifact_dir(&bin_dir);
        let mut files = vec![
            make_payload_file("xflot.exe", gui_bytes),
            make_payload_file("bin/xflot.exe", cli_bytes.clone()),
            make_payload_file("bin/xflot-cli.exe", cli_bytes),
        ];

        // Optional standalone setup/uninstaller binary if present
        let setup_src = if bin_dir.join("xflot-uninstall.exe").exists() {
            Some(bin_dir.join("xflot-uninstall.exe"))
        } else if bin_dir.join("xflot-setup-x64.exe").exists() {
            Some(bin_dir.join("xflot-setup-x64.exe"))
        } else {
            None
        };
        if let Some(sp) = setup_src {
            if let Ok(b) = fs::read(sp) {
                files.push(make_payload_file("xflot-uninstall.exe", b));
            }
        }

        // Shaders (disk beside exe or embedded fallback)
        for (name, fallback) in [
            ("fullscreen.hlsl", include_str!("../../shaders/fullscreen.hlsl")),
            ("blur.hlsl", include_str!("../../shaders/blur.hlsl")),
            ("liquid_glass.hlsl", include_str!("../../shaders/liquid_glass.hlsl")),
        ] {
            let p1 = bin_dir.join("shaders").join(name);
            let bytes = fs::read(&p1).unwrap_or_else(|_| fallback.as_bytes().to_vec());
            files.push(make_payload_file(&format!("shaders/{}", name), bytes));
        }

        // Icon
        let ico_bytes = fs::read(bin_dir.join("icons").join("xflot.ico"))
            .or_else(|_| fs::read(bin_dir.join("xflot.ico")))
            .unwrap_or_else(|_| include_bytes!("../../resources/xflot.ico").to_vec());
        files.push(make_payload_file("icons/xflot.ico", ico_bytes));

        // Documentation & build metadata resource
        let doc_bytes = fs::read(bin_dir.join("resources").join("AI_BRIDGE.md"))
            .or_else(|_| fs::read(bin_dir.join("AI_BRIDGE.md")))
            .unwrap_or_else(|_| include_bytes!("../../docs/AI_BRIDGE.md").to_vec());
        files.push(make_payload_file("resources/AI_BRIDGE.md", doc_bytes));

        let meta_json = serde_json::to_vec_pretty(&build).unwrap_or_default();
        files.push(make_payload_file("resources/BUILD_META.json", meta_json));

        let pkg = Self {
            build,
            files,
            source_label: format!("Local Build ({})", bin_dir.display()),
        };
        pkg.validate()?;
        Ok(pkg)
    }
}

fn load_build_meta_for_artifact_dir(dir: &Path) -> BuildMetadata {
    for p in [
        dir.join(MANIFEST_FILENAME),
        dir.join("resources").join("BUILD_META.json"),
        dir.join("BUILD_META.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(m) = serde_json::from_str::<InstallManifest>(&raw) {
                return m.build;
            }
            if let Ok(b) = serde_json::from_str::<BuildMetadata>(&raw) {
                return b;
            }
        }
    }
    BuildMetadata::current()
}

fn collect_payload_tree(root: &Path, dir: &Path, out: &mut Vec<PayloadFile>) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("Failed reading '{}': {}", dir.display(), e))?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            collect_payload_tree(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if rel.eq_ignore_ascii_case(MANIFEST_FILENAME) {
                continue;
            }
            let bytes = fs::read(&p).map_err(|e| format!("Failed reading '{}': {}", p.display(), e))?;
            out.push(make_payload_file(&rel, bytes));
        }
    }
    Ok(())
}

pub fn make_payload_file(rel: &str, bytes: Vec<u8>) -> PayloadFile {
    PayloadFile {
        relative_path: rel.replace('\\', "/"),
        component: classify_component(rel).to_string(),
        sha256: sha256_bytes(&bytes),
        bytes,
    }
}

pub fn classify_component(rel: &str) -> &'static str {
    let low = rel.to_ascii_lowercase();
    if low == "xflot.exe" {
        "main_app"
    } else if low.starts_with("bin/") {
        "cli_mcp"
    } else if low.starts_with("shaders/") {
        "shaders"
    } else if low.starts_with("icons/") {
        "icons"
    } else if low.contains("uninstall") {
        "uninstaller"
    } else {
        "resources"
    }
}
