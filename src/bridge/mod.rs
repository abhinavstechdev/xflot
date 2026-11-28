pub mod audit;
pub mod dispatcher;
pub mod events;
pub mod ipc;
pub mod mcp;
pub mod permissions;
pub mod protocol;
pub mod sessions;
pub mod widgets;

use audit::{AuditLog, AuditLogEntry};
use events::BridgeEventHub;
use permissions::{ClientPolicy, PermissionManager};
use serde_json::{json, Value};
use sessions::{AgentSession, AgentSessionManager};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use widgets::{CustomWidget, CustomWidgetEngine};

pub struct AiBridgeState {
    pub permissions: PermissionManager,
    pub audit: AuditLog,
    pub events: BridgeEventHub,
    pub sessions: AgentSessionManager,
    pub widgets: CustomWidgetEngine,
    pub pipe_active: bool,
    pub appearance_undo: Vec<crate::core::config::Config>,
    pub appearance_preview_baseline: Option<crate::core::config::Config>,
    pub appearance_presets: Vec<CustomAppearancePreset>,
    rate_buckets: HashMap<String, VecDeque<Instant>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CustomAppearancePreset {
    pub name: String,
    pub patch: Value,
}

#[derive(Debug, Clone, Default)]
pub struct AiBridgeUiSnapshot {
    pub enabled: bool,
    pub http_enabled: bool,
    pub http_port: u16,
    pub pipe_name: String,
    pub pipe_listening: bool,
    pub cli_path: Option<String>,
    pub clients: Vec<ClientPolicy>,
    pub sessions: Vec<AgentSession>,
    pub widgets: Vec<CustomWidget>,
    pub recent_audit: Vec<AuditLogEntry>,
    pub total_events: u64,
    pub tool_count: usize,
}

impl Default for AiBridgeState {
    fn default() -> Self {
        Self::new(200, 256)
    }
}

impl AiBridgeState {
    pub fn new(max_audit: usize, max_events: usize) -> Self {
        Self {
            permissions: PermissionManager::new(),
            audit: AuditLog::new(max_audit),
            events: BridgeEventHub::new(max_events),
            sessions: AgentSessionManager::default(),
            widgets: CustomWidgetEngine::load(),
            pipe_active: false,
            appearance_undo: Vec::with_capacity(16),
            appearance_preview_baseline: None,
            appearance_presets: load_custom_appearance_presets(),
            rate_buckets: HashMap::new(),
        }
    }

    pub fn new_ephemeral() -> Self {
        Self {
            permissions: PermissionManager::new_ephemeral(),
            audit: AuditLog::new(200),
            events: BridgeEventHub::new(256),
            sessions: AgentSessionManager::default(),
            widgets: CustomWidgetEngine::new_ephemeral(),
            pipe_active: false,
            appearance_undo: Vec::with_capacity(16),
            appearance_preview_baseline: None,
            appearance_presets: Vec::new(),
            rate_buckets: HashMap::new(),
        }
    }

    pub fn check_notification_rate_limit(&mut self, client_id: &str, max_per_10s: u32) -> bool {
        let cap = max_per_10s.max(1) as usize;
        let now = Instant::now();
        let window = Duration::from_secs(10);
        let q = self.rate_buckets.entry(client_id.to_string()).or_default();
        while let Some(front) = q.front() {
            if now.saturating_duration_since(*front) >= window {
                q.pop_front();
            } else {
                break;
            }
        }
        if q.len() >= cap {
            return false;
        }
        q.push_back(now);
        true
    }

    pub fn push_appearance_undo(&mut self, cfg: &crate::core::config::Config) {
        if self.appearance_undo.len() >= 16 {
            self.appearance_undo.remove(0);
        }
        self.appearance_undo.push(cfg.clone());
    }

    pub fn save_custom_presets(&self) {
        let path = custom_presets_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(txt) = serde_json::to_string_pretty(&self.appearance_presets) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    pub fn ui_snapshot(&self, cfg: &crate::core::config::AiBridgeConfig) -> AiBridgeUiSnapshot {
        AiBridgeUiSnapshot {
            enabled: cfg.enabled,
            http_enabled: cfg.http_enabled,
            http_port: cfg.http_port,
            pipe_name: cfg.pipe_name.clone(),
            pipe_listening: self.pipe_active,
            cli_path: resolve_cli_exe_path(),
            clients: self.permissions.list_clients(),
            sessions: self.sessions.sessions.clone(),
            widgets: self.widgets.widgets.clone(),
            recent_audit: self.audit.recent(12),
            total_events: self.events.latest_seq(),
            tool_count: dispatcher::all_tool_descriptors().len(),
        }
    }
}

pub fn resolve_cli_exe_path() -> Option<String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("xflot-cli.exe");
            if sibling.exists() {
                return Some(sibling.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Generates verified client-specific MCP configuration snippets for supported clients.
pub fn generate_client_config_snippet(client: &str, cli_path_override: Option<&str>) -> String {
    let cmd = cli_path_override
        .map(|s| s.to_string())
        .or_else(resolve_cli_exe_path)
        .unwrap_or_else(|| "xflot-cli.exe".to_string());

    match client.trim().to_ascii_lowercase().as_str() {
        "antigravity" | "google_antigravity" => {
            // ~/.gemini/config/mcp_config.json or <workspace>/.agents/mcp_config.json
            let val = json!({
                "mcpServers": {
                    "xflot": {
                        "command": cmd,
                        "args": ["mcp", "--client", "antigravity"]
                    }
                }
            });
            serde_json::to_string_pretty(&val).unwrap_or_default()
        }
        "codex" | "openai_codex" => {
            // ~/.codex/config.toml
            let escaped = cmd.replace('\\', "\\\\");
            format!(
                "[mcp_servers.xflot]\ncommand = \"{}\"\nargs = [\"mcp\", \"--client\", \"codex\"]\n",
                escaped
            )
        }
        "opencode" => {
            // ~/.config/opencode/opencode.jsonc or ./opencode.json
            let val = json!({
                "$schema": "https://opencode.ai/config.json",
                "mcp": {
                    "servers": {
                        "xflot": {
                            "type": "local",
                            "command": [cmd, "mcp", "--client", "opencode"]
                        }
                    }
                }
            });
            serde_json::to_string_pretty(&val).unwrap_or_default()
        }
        "claude" | "claude_code" => {
            // .mcp.json or `claude mcp add --transport stdio xflot -- <cmd> mcp --client claude-code`
            let val = json!({
                "mcpServers": {
                    "xflot": {
                        "type": "stdio",
                        "command": cmd,
                        "args": ["mcp", "--client", "claude-code"]
                    }
                }
            });
            serde_json::to_string_pretty(&val).unwrap_or_default()
        }
        "vscode" | "vs_code" => {
            // .vscode/mcp.json
            let val = json!({
                "servers": {
                    "xflot": {
                        "type": "stdio",
                        "command": cmd,
                        "args": ["mcp", "--client", "vscode"]
                    }
                }
            });
            serde_json::to_string_pretty(&val).unwrap_or_default()
        }
        _ => {
            let val = json!({
                "mcpServers": {
                    "xflot": {
                        "command": cmd,
                        "args": ["mcp"]
                    }
                }
            });
            serde_json::to_string_pretty(&val).unwrap_or_default()
        }
    }
}

fn custom_presets_path() -> std::path::PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    appdata.join("xflot").join("appearance_presets.json")
}

fn load_custom_appearance_presets() -> Vec<CustomAppearancePreset> {
    let path = custom_presets_path();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}
