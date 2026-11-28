use crate::bridge::permissions::PermissionManager;
use crate::installer::manifest::InstallManifest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiClientKind {
    Antigravity,
    Codex,
    OpenCode,
    ClaudeCode,
    VsCode,
}

impl AiClientKind {
    pub fn all() -> &'static [Self] {
        &[
            Self::Antigravity,
            Self::Codex,
            Self::OpenCode,
            Self::ClaudeCode,
            Self::VsCode,
        ]
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::ClaudeCode => "claude-code",
            Self::VsCode => "vscode",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Antigravity => "Google Antigravity",
            Self::Codex => "OpenAI Codex",
            Self::OpenCode => "OpenCode",
            Self::ClaudeCode => "Claude Code",
            Self::VsCode => "VS Code MCP",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AiClientStatus {
    pub kind: AiClientKind,
    pub client_installed: bool,
    pub xflot_configured: bool,
    pub config_path: PathBuf,
    pub status_summary: String,
    pub command_configured: Option<String>,
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn appdata_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(home_dir)
}

fn localappdata_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(home_dir)
}

fn find_on_process_path(bins: &[&str]) -> bool {
    let Ok(path_env) = std::env::var("PATH") else {
        return false;
    };
    for raw in path_env.split(';') {
        let dir = Path::new(raw.trim().trim_matches('"'));
        for b in bins {
            if dir.join(b).is_file() {
                return true;
            }
        }
    }
    false
}

pub fn client_config_path(kind: AiClientKind) -> PathBuf {
    let home = home_dir();
    match kind {
        AiClientKind::Antigravity => home.join(".gemini").join("config").join("mcp_config.json"),
        AiClientKind::Codex => home.join(".codex").join("config.toml"),
        AiClientKind::OpenCode => home.join(".config").join("opencode").join("opencode.jsonc"),
        AiClientKind::ClaudeCode => {
            let dot_claude = home.join(".claude.json");
            if dot_claude.exists() {
                dot_claude
            } else {
                home.join(".mcp.json")
            }
        }
        AiClientKind::VsCode => appdata_dir().join("Code").join("User").join("mcp.json"),
    }
}

fn is_client_present_on_system(kind: AiClientKind) -> bool {
    let home = home_dir();
    let local = localappdata_dir();
    let appdata = appdata_dir();
    match kind {
        AiClientKind::Antigravity => {
            home.join(".gemini").exists()
                || local.join("Programs").join("Antigravity").exists()
                || find_on_process_path(&["antigravity.cmd", "antigravity.exe"])
        }
        AiClientKind::Codex => {
            home.join(".codex").exists()
                || appdata.join("npm").join("codex.cmd").exists()
                || find_on_process_path(&["codex.cmd", "codex.exe"])
        }
        AiClientKind::OpenCode => {
            home.join(".config").join("opencode").exists()
                || appdata.join("opencode").exists()
                || find_on_process_path(&["opencode.exe", "opencode.cmd"])
        }
        AiClientKind::ClaudeCode => {
            home.join(".claude").exists()
                || home.join(".claude.json").exists()
                || find_on_process_path(&["claude.cmd", "claude.exe"])
        }
        AiClientKind::VsCode => {
            appdata.join("Code").exists()
                || local.join("Programs").join("Microsoft VS Code").exists()
                || find_on_process_path(&["code.cmd", "code.exe"])
        }
    }
}

/// Resolves preferred command string: `"xflot"` if global CLI is on PATH and healthy,
/// otherwise the exact absolute path to the installed CLI executable.
pub fn preferred_mcp_command(global_cli_on_path: bool, installed_cli_exe: Option<&Path>) -> String {
    if global_cli_on_path {
        return "xflot".to_string();
    }
    if let Some(p) = installed_cli_exe {
        if p.exists() {
            return p.to_string_lossy().to_string();
        }
    }
    if let Some(loc) = crate::installer::windows_env::read_registered_install_location() {
        let p = loc.1.join("bin").join("xflot.exe");
        if p.exists() {
            return p.to_string_lossy().to_string();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let cli_a = dir.join("bin").join("xflot.exe");
            if cli_a.exists() {
                return cli_a.to_string_lossy().to_string();
            }
            let cli_b = dir.join("xflot-cli.exe");
            if cli_b.exists() {
                return cli_b.to_string_lossy().to_string();
            }
        }
    }
    let def_cli = crate::installer::manifest::InstallScope::CurrentUser
        .default_install_dir()
        .join("bin")
        .join("xflot.exe");
    def_cli.to_string_lossy().to_string()
}

pub fn generate_snippet_for_client(kind: AiClientKind, cmd: &str) -> String {
    match kind {
        AiClientKind::Antigravity => serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "xflot": {
                    "command": cmd,
                    "args": ["mcp", "serve", "--client", "antigravity"]
                }
            }
        }))
        .unwrap_or_default(),
        AiClientKind::Codex => {
            let esc = cmd.replace('\\', "\\\\");
            format!(
                "[mcp_servers.xflot]\ncommand = \"{}\"\nargs = [\"mcp\", \"serve\", \"--client\", \"codex\"]\n",
                esc
            )
        }
        AiClientKind::OpenCode => serde_json::to_string_pretty(&json!({
            "$schema": "https://opencode.ai/config.json",
            "mcp": {
                "servers": {
                    "xflot": {
                        "type": "local",
                        "command": [cmd, "mcp", "serve", "--client", "opencode"]
                    }
                }
            }
        }))
        .unwrap_or_default(),
        AiClientKind::ClaudeCode => serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "xflot": {
                    "type": "stdio",
                    "command": cmd,
                    "args": ["mcp", "serve", "--client", "claude-code"]
                }
            }
        }))
        .unwrap_or_default(),
        AiClientKind::VsCode => serde_json::to_string_pretty(&json!({
            "servers": {
                "xflot": {
                    "type": "stdio",
                    "command": cmd,
                    "args": ["mcp", "serve", "--client", "vscode"]
                }
            }
        }))
        .unwrap_or_default(),
    }
}

pub fn detect_all_ai_clients() -> Vec<AiClientStatus> {
    AiClientKind::all()
        .iter()
        .map(|&kind| detect_client(kind))
        .collect()
}

pub fn detect_client(kind: AiClientKind) -> AiClientStatus {
    let config_path = client_config_path(kind);
    let client_installed = is_client_present_on_system(kind) || config_path.exists();
    let (xflot_configured, command_configured) = inspect_xflot_in_config(kind, &config_path);

    let status_summary = if xflot_configured {
        "Connected / Configured".to_string()
    } else if client_installed {
        "Detected (Not configured)".to_string()
    } else {
        "Client not detected".to_string()
    };

    AiClientStatus {
        kind,
        client_installed,
        xflot_configured,
        config_path,
        status_summary,
        command_configured,
    }
}

fn inspect_xflot_in_config(kind: AiClientKind, path: &Path) -> (bool, Option<String>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return (false, None);
    };
    match kind {
        AiClientKind::Codex => {
            let Ok(doc) = toml::from_str::<toml::Value>(&raw) else {
                return (false, None);
            };
            let entry = doc
                .get("mcp_servers")
                .and_then(|t| t.get("xflot"));
            let cmd = entry
                .and_then(|e| e.get("command"))
                .and_then(|c| c.as_str())
                .map(|s| s.to_string());
            (entry.is_some(), cmd)
        }
        AiClientKind::Antigravity | AiClientKind::ClaudeCode => {
            let stripped = strip_json_comments_minimal(&raw);
            let Ok(doc) = serde_json::from_str::<Value>(&stripped) else {
                return (false, None);
            };
            let entry = doc.get("mcpServers").and_then(|m| m.get("xflot"));
            let cmd = entry
                .and_then(|e| e.get("command"))
                .and_then(|c| c.as_str())
                .map(|s| s.to_string());
            (entry.is_some(), cmd)
        }
        AiClientKind::OpenCode => {
            let stripped = strip_json_comments_minimal(&raw);
            let Ok(doc) = serde_json::from_str::<Value>(&stripped) else {
                return (false, None);
            };
            let entry = doc
                .get("mcp")
                .and_then(|m| m.get("servers"))
                .and_then(|s| s.get("xflot"));
            let cmd = entry
                .and_then(|e| e.get("command"))
                .and_then(|c| c.as_array())
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            (entry.is_some(), cmd)
        }
        AiClientKind::VsCode => {
            let stripped = strip_json_comments_minimal(&raw);
            let Ok(doc) = serde_json::from_str::<Value>(&stripped) else {
                return (false, None);
            };
            let entry = doc.get("servers").and_then(|m| m.get("xflot"));
            let cmd = entry
                .and_then(|e| e.get("command"))
                .and_then(|c| c.as_str())
                .map(|s| s.to_string());
            (entry.is_some(), cmd)
        }
    }
}

/// Safely merges `xflot` MCP configuration into the client's existing config file,
/// preserving all existing MCP servers and unrelated settings (requires explicit user confirmation before calling).
pub fn configure_client_integration(
    kind: AiClientKind,
    cmd: &str,
    user_authorized: bool,
) -> Result<PathBuf, String> {
    if !user_authorized {
        return Err("User authorization is required before modifying AI client configuration".into());
    }
    let path = client_config_path(kind);
    configure_client_at_path(kind, &path, cmd)?;

    // Also pre-grant workspace defaults for this client in xflot's PermissionManager
    let mut pm = PermissionManager::new();
    pm.grant_workspace_defaults(kind.id());
    Ok(path)
}

pub fn configure_client_at_path(kind: AiClientKind, path: &Path, cmd: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating '{}': {}", parent.display(), e))?;
    }
    if path.exists() {
        let bak = path.with_extension("bak");
        let _ = fs::copy(path, bak);
    }

    let existing_raw = fs::read_to_string(path).ok();

    let next_raw = match kind {
        AiClientKind::Codex => {
            let mut root = match existing_raw {
                Some(ref raw) => toml::from_str::<toml::map::Map<String, toml::Value>>(raw)
                    .map_err(|e| format!("Invalid TOML in '{}': {}", path.display(), e))?,
                None => toml::map::Map::new(),
            };
            let servers = root
                .entry("mcp_servers".to_string())
                .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
            let toml::Value::Table(tbl) = servers else {
                return Err("Existing 'mcp_servers' in Codex config is not a table".into());
            };
            let mut entry = toml::map::Map::new();
            entry.insert("command".into(), toml::Value::String(cmd.to_string()));
            entry.insert(
                "args".into(),
                toml::Value::Array(vec![
                    toml::Value::String("mcp".into()),
                    toml::Value::String("serve".into()),
                    toml::Value::String("--client".into()),
                    toml::Value::String("codex".into()),
                ]),
            );
            tbl.insert("xflot".into(), toml::Value::Table(entry));
            toml::to_string_pretty(&root).map_err(|e| e.to_string())?
        }
        AiClientKind::Antigravity | AiClientKind::ClaudeCode => {
            let mut doc = parse_existing_json_or_empty(existing_raw.as_deref(), path)?;
            let obj = doc.as_object_mut().ok_or("Config root must be JSON object")?;
            let servers = obj
                .entry("mcpServers".to_string())
                .or_insert_with(|| json!({}));
            let map = servers
                .as_object_mut()
                .ok_or("mcpServers must be a JSON object")?;
            let entry = if kind == AiClientKind::ClaudeCode {
                json!({
                    "type": "stdio",
                    "command": cmd,
                    "args": ["mcp", "serve", "--client", "claude-code"]
                })
            } else {
                json!({
                    "command": cmd,
                    "args": ["mcp", "serve", "--client", "antigravity"]
                })
            };
            map.insert("xflot".to_string(), entry);
            serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
        }
        AiClientKind::OpenCode => {
            let mut doc = parse_existing_json_or_empty(existing_raw.as_deref(), path)?;
            let obj = doc.as_object_mut().ok_or("Config root must be JSON object")?;
            if !obj.contains_key("$schema") {
                obj.insert("$schema".into(), json!("https://opencode.ai/config.json"));
            }
            let mcp = obj.entry("mcp".to_string()).or_insert_with(|| json!({}));
            let mcp_obj = mcp.as_object_mut().ok_or("'mcp' must be a JSON object")?;
            let servers = mcp_obj.entry("servers".to_string()).or_insert_with(|| json!({}));
            let s_obj = servers
                .as_object_mut()
                .ok_or("'mcp.servers' must be a JSON object")?;
            s_obj.insert(
                "xflot".to_string(),
                json!({
                    "type": "local",
                    "command": [cmd, "mcp", "serve", "--client", "opencode"]
                }),
            );
            serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
        }
        AiClientKind::VsCode => {
            let mut doc = parse_existing_json_or_empty(existing_raw.as_deref(), path)?;
            let obj = doc.as_object_mut().ok_or("Config root must be JSON object")?;
            let servers = obj.entry("servers".to_string()).or_insert_with(|| json!({}));
            let map = servers
                .as_object_mut()
                .ok_or("'servers' must be a JSON object")?;
            map.insert(
                "xflot".to_string(),
                json!({
                    "type": "stdio",
                    "command": cmd,
                    "args": ["mcp", "serve", "--client", "vscode"]
                }),
            );
            serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
        }
    };

    let tmp = path.with_extension("tmp");
    fs::write(&tmp, next_raw).map_err(|e| format!("Failed writing config: {}", e))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| format!("Failed replacing '{}': {}", path.display(), e))?;
    Ok(())
}

pub fn disconnect_client_at_path(kind: AiClientKind, path: &Path, user_authorized: bool) -> Result<bool, String> {
    if !user_authorized {
        return Err("User authorization required before modifying client configuration".into());
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return Ok(false);
    };
    let (next_raw, removed) = match kind {
        AiClientKind::Codex => {
            let mut root = toml::from_str::<toml::map::Map<String, toml::Value>>(&raw)
                .map_err(|e| e.to_string())?;
            let removed = root
                .get_mut("mcp_servers")
                .and_then(|v| v.as_table_mut())
                .and_then(|t| t.remove("xflot"))
                .is_some();
            (toml::to_string_pretty(&root).map_err(|e| e.to_string())?, removed)
        }
        AiClientKind::Antigravity | AiClientKind::ClaudeCode => {
            let mut doc = parse_existing_json_or_empty(Some(&raw), path)?;
            let removed = doc
                .get_mut("mcpServers")
                .and_then(|v| v.as_object_mut())
                .and_then(|m| m.remove("xflot"))
                .is_some();
            (serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?, removed)
        }
        AiClientKind::OpenCode => {
            let mut doc = parse_existing_json_or_empty(Some(&raw), path)?;
            let removed = doc
                .get_mut("mcp")
                .and_then(|v| v.get_mut("servers"))
                .and_then(|v| v.as_object_mut())
                .and_then(|m| m.remove("xflot"))
                .is_some();
            (serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?, removed)
        }
        AiClientKind::VsCode => {
            let mut doc = parse_existing_json_or_empty(Some(&raw), path)?;
            let removed = doc
                .get_mut("servers")
                .and_then(|v| v.as_object_mut())
                .and_then(|m| m.remove("xflot"))
                .is_some();
            (serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?, removed)
        }
    };
    if removed {
        let bak = path.with_extension("bak");
        let _ = fs::copy(path, bak);
        fs::write(path, next_raw).map_err(|e| e.to_string())?;
    }
    Ok(removed)
}

/// Tests whether an external MCP client configuration can invoke xflot's MCP server cleanly.
pub fn test_mcp_roundtrip_cli(cli_exe: &Path, client_id: &str) -> Result<String, String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(cli_exe)
        .args(["mcp", "serve", "--client", client_id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed spawning CLI '{}': {}", cli_exe.display(), e))?;
    if let Some(mut stdin) = child.stdin.take() {
        let msg = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":\"2025-03-26\",\"clientInfo\":{{\"name\":\"{}\"}}}}}}\n\
             {{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{{}}}}\n",
            client_id
        );
        let _ = stdin.write_all(msg.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        return Err(format!("Protocol separation check failed (stderr non-empty): {}", stderr.trim()));
    }
    if stdout.contains("xflot-ai-bridge") && stdout.contains("\"tools\"") {
        Ok("MCP initialize + tools/list succeeded cleanly (stdout pure JSON-RPC)".into())
    } else {
        Err(format!("Unexpected MCP response: {}", stdout.trim()))
    }
}

pub fn resolve_installed_cli_path() -> Option<PathBuf> {
    if let Some((_, dir)) = crate::installer::windows_env::read_registered_install_location() {
        let cli = dir.join("bin").join("xflot.exe");
        if cli.exists() {
            return Some(cli);
        }
    }
    for scope in [
        crate::installer::manifest::InstallScope::CurrentUser,
        crate::installer::manifest::InstallScope::AllUsers,
    ] {
        let dir = scope.default_install_dir();
        if InstallManifest::load_from_dir(&dir).is_some() {
            let cli = dir.join("bin").join("xflot.exe");
            if cli.exists() {
                return Some(cli);
            }
        }
    }
    None
}

fn parse_existing_json_or_empty(raw_opt: Option<&str>, path: &Path) -> Result<Value, String> {
    match raw_opt {
        None => Ok(json!({})),
        Some(raw) if raw.trim().is_empty() => Ok(json!({})),
        Some(raw) => {
            let stripped = strip_json_comments_minimal(raw);
            serde_json::from_str::<Value>(&stripped)
                .map_err(|e| format!("Refusing to overwrite malformed JSON in '{}': {}", path.display(), e))
        }
    }
}

fn strip_json_comments_minimal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_str = false;
    let mut esc = false;
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if in_str {
            out.push(ch);
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_preserves_existing_mcp_servers_and_settings() {
        let dir = std::env::temp_dir().join(format!("xflot_ai_cfg_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // JSON client preservation (Antigravity)
        let ag_path = dir.join("mcp_config.json");
        fs::write(
            &ag_path,
            r#"{ "theme": "dark", "mcpServers": { "other": { "command": "npx", "args": ["-y", "foo"] } } }"#,
        )
        .unwrap();
        configure_client_at_path(AiClientKind::Antigravity, &ag_path, "xflot").unwrap();
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&ag_path).unwrap()).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["other"]["command"], "npx");
        assert_eq!(parsed["mcpServers"]["xflot"]["command"], "xflot");

        // TOML client preservation (Codex)
        let cx_path = dir.join("config.toml");
        fs::write(
            &cx_path,
            "model = \"gpt-5\"\n[mcp_servers.filesystem]\ncommand = \"fs-mcp\"\n",
        )
        .unwrap();
        configure_client_at_path(AiClientKind::Codex, &cx_path, "xflot").unwrap();
        let cx_raw = fs::read_to_string(&cx_path).unwrap();
        assert!(cx_raw.contains("gpt-5"));
        assert!(cx_raw.contains("fs-mcp"));
        assert!(cx_raw.contains("mcp_servers.xflot"));

        let _ = fs::remove_dir_all(&dir);
    }
}
