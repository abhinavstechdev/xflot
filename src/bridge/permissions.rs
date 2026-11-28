use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgePermission {
    ReadState,
    ManageNotes,
    ManageTasks,
    ControlTimers,
    ControlMedia,
    CustomizeAppearance,
    ManageWidgets,
    ReadClipboard,
    AccessStagedFiles,
    LaunchApps,
    ModifySystemSettings,
    SendNotifications,
    AgentActivities,
}

impl BridgePermission {
    pub fn all() -> &'static [Self] {
        &[
            Self::ReadState,
            Self::ManageNotes,
            Self::ManageTasks,
            Self::ControlTimers,
            Self::ControlMedia,
            Self::CustomizeAppearance,
            Self::ManageWidgets,
            Self::ReadClipboard,
            Self::AccessStagedFiles,
            Self::LaunchApps,
            Self::ModifySystemSettings,
            Self::SendNotifications,
            Self::AgentActivities,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadState => "read_state",
            Self::ManageNotes => "manage_notes",
            Self::ManageTasks => "manage_tasks",
            Self::ControlTimers => "control_timers",
            Self::ControlMedia => "control_media",
            Self::CustomizeAppearance => "customize_appearance",
            Self::ManageWidgets => "manage_widgets",
            Self::ReadClipboard => "read_clipboard",
            Self::AccessStagedFiles => "access_staged_files",
            Self::LaunchApps => "launch_apps",
            Self::ModifySystemSettings => "modify_system_settings",
            Self::SendNotifications => "send_notifications",
            Self::AgentActivities => "agent_activities",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::ReadState => "Read App State",
            Self::ManageNotes => "Manage Notes",
            Self::ManageTasks => "Manage Tasks",
            Self::ControlTimers => "Control Timers",
            Self::ControlMedia => "Control Media",
            Self::CustomizeAppearance => "Customize Appearance",
            Self::ManageWidgets => "Manage Widgets",
            Self::ReadClipboard => "Read Clipboard",
            Self::AccessStagedFiles => "Access Staged Files",
            Self::LaunchApps => "Launch Apps",
            Self::ModifySystemSettings => "System Settings",
            Self::SendNotifications => "Send Notifications",
            Self::AgentActivities => "Agent Live Activities",
        }
    }

    pub fn is_sensitive(&self) -> bool {
        matches!(
            self,
            Self::ReadClipboard
                | Self::AccessStagedFiles
                | Self::LaunchApps
                | Self::ModifySystemSettings
        )
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        let low = s.trim().to_ascii_lowercase();
        Self::all().iter().find(|p| p.as_str() == low).copied()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientPolicy {
    pub client_id: String,
    pub display_name: String,
    pub permissions: BTreeSet<BridgePermission>,
    pub allow_destructive: bool,
    pub revoked: bool,
    pub last_seen_epoch: u64,
    pub tool_calls: u64,
}

impl ClientPolicy {
    pub fn least_privilege(client_id: &str, display_name: Option<&str>) -> Self {
        let mut permissions = BTreeSet::new();
        permissions.insert(BridgePermission::ReadState);
        permissions.insert(BridgePermission::AgentActivities);
        Self {
            client_id: client_id.to_string(),
            display_name: display_name.unwrap_or(client_id).to_string(),
            permissions,
            allow_destructive: false,
            revoked: false,
            last_seen_epoch: now_epoch(),
            tool_calls: 0,
        }
    }

    pub fn local_cli_default() -> Self {
        let mut permissions = BTreeSet::new();
        permissions.insert(BridgePermission::ReadState);
        permissions.insert(BridgePermission::ManageNotes);
        permissions.insert(BridgePermission::ManageTasks);
        permissions.insert(BridgePermission::ControlTimers);
        permissions.insert(BridgePermission::ControlMedia);
        permissions.insert(BridgePermission::CustomizeAppearance);
        permissions.insert(BridgePermission::ManageWidgets);
        permissions.insert(BridgePermission::SendNotifications);
        permissions.insert(BridgePermission::AgentActivities);
        // Sensitive capabilities (ReadClipboard, AccessStagedFiles, LaunchApps, ModifySystemSettings)
        // and destructive operations still require explicit grant.
        Self {
            client_id: "xflot-cli".to_string(),
            display_name: "xflot CLI".to_string(),
            permissions,
            allow_destructive: false,
            revoked: false,
            last_seen_epoch: now_epoch(),
            tool_calls: 0,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedPermissions {
    clients: Vec<ClientPolicy>,
}

pub struct PermissionManager {
    clients: BTreeMap<String, ClientPolicy>,
    custom_path: Option<PathBuf>,
}

impl Default for PermissionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PermissionManager {
    pub fn new() -> Self {
        Self::load_from_path(default_permissions_path())
    }

    pub fn new_ephemeral() -> Self {
        let mut clients = BTreeMap::new();
        clients.insert("xflot-cli".to_string(), ClientPolicy::local_cli_default());
        Self {
            clients,
            custom_path: None,
        }
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut clients = BTreeMap::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(p) = toml::from_str::<PersistedPermissions>(&raw) {
                for c in p.clients {
                    clients.insert(c.client_id.clone(), c);
                }
            }
        }
        clients
            .entry("xflot-cli".to_string())
            .or_insert_with(ClientPolicy::local_cli_default);
        Self {
            clients,
            custom_path: Some(path),
        }
    }

    pub fn save(&self) {
        let Some(ref path) = self.custom_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedPermissions {
            clients: self.clients.values().cloned().collect(),
        };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    pub fn ensure_client(&mut self, client_id: &str, display_name: Option<&str>) -> &ClientPolicy {
        let key = sanitize_client_id(client_id);
        if !self.clients.contains_key(&key) {
            let policy = if key == "xflot-cli" {
                ClientPolicy::local_cli_default()
            } else {
                ClientPolicy::least_privilege(&key, display_name)
            };
            self.clients.insert(key.clone(), policy);
            self.save();
        }
        if let Some(c) = self.clients.get_mut(&key) {
            c.last_seen_epoch = now_epoch();
            if let Some(dn) = display_name {
                if !dn.trim().is_empty() {
                    c.display_name = dn.trim().to_string();
                }
            }
        }
        self.clients.get(&key).unwrap()
    }

    pub fn authorize(
        &mut self,
        client_id: &str,
        display_name: Option<&str>,
        perm: BridgePermission,
        destructive: bool,
    ) -> Result<(), String> {
        let key = sanitize_client_id(client_id);
        self.ensure_client(&key, display_name);
        let policy = self.clients.get_mut(&key).unwrap();
        policy.last_seen_epoch = now_epoch();
        if policy.revoked {
            return Err(format!(
                "Client '{}' access has been revoked. Re-enable in Settings -> AI Bridge.",
                key
            ));
        }
        if !policy.permissions.contains(&perm) {
            return Err(format!(
                "Client '{}' lacks permission '{}'. Grant via Settings -> AI Bridge or `xflot-cli bridge grant --client {} --permission {}`.",
                key,
                perm.as_str(),
                key,
                perm.as_str()
            ));
        }
        if destructive && !policy.allow_destructive {
            return Err(format!(
                "Client '{}' is not authorized for destructive actions (requires allow_destructive). Enable via Settings -> AI Bridge or `xflot-cli bridge grant --client {} --destructive`.",
                key, key
            ));
        }
        policy.tool_calls = policy.tool_calls.saturating_add(1);
        Ok(())
    }

    pub fn grant_permission(&mut self, client_id: &str, perm: BridgePermission) {
        let key = sanitize_client_id(client_id);
        self.ensure_client(&key, None);
        if let Some(c) = self.clients.get_mut(&key) {
            c.revoked = false;
            c.permissions.insert(perm);
        }
        self.save();
    }

    pub fn revoke_permission(&mut self, client_id: &str, perm: BridgePermission) {
        let key = sanitize_client_id(client_id);
        if let Some(c) = self.clients.get_mut(&key) {
            c.permissions.remove(&perm);
            self.save();
        }
    }

    pub fn grant_workspace_defaults(&mut self, client_id: &str) {
        let key = sanitize_client_id(client_id);
        self.ensure_client(&key, None);
        if let Some(c) = self.clients.get_mut(&key) {
            c.revoked = false;
            for p in [
                BridgePermission::ReadState,
                BridgePermission::ManageNotes,
                BridgePermission::ManageTasks,
                BridgePermission::ControlTimers,
                BridgePermission::ControlMedia,
                BridgePermission::CustomizeAppearance,
                BridgePermission::ManageWidgets,
                BridgePermission::SendNotifications,
                BridgePermission::AgentActivities,
            ] {
                c.permissions.insert(p);
            }
        }
        self.save();
    }

    pub fn set_allow_destructive(&mut self, client_id: &str, allow: bool) {
        let key = sanitize_client_id(client_id);
        self.ensure_client(&key, None);
        if let Some(c) = self.clients.get_mut(&key) {
            c.allow_destructive = allow;
        }
        self.save();
    }

    pub fn revoke_client(&mut self, client_id: &str) {
        let key = sanitize_client_id(client_id);
        if let Some(c) = self.clients.get_mut(&key) {
            c.revoked = true;
            c.permissions.clear();
            c.allow_destructive = false;
        }
        self.save();
    }

    pub fn reset_client(&mut self, client_id: &str) {
        let key = sanitize_client_id(client_id);
        let policy = if key == "xflot-cli" {
            ClientPolicy::local_cli_default()
        } else {
            ClientPolicy::least_privilege(&key, None)
        };
        self.clients.insert(key, policy);
        self.save();
    }

    pub fn reset_all(&mut self) {
        self.clients.clear();
        self.clients
            .insert("xflot-cli".to_string(), ClientPolicy::local_cli_default());
        self.save();
    }

    pub fn list_clients(&self) -> Vec<ClientPolicy> {
        self.clients.values().cloned().collect()
    }
}

pub fn sanitize_client_id(raw: &str) -> String {
    let s: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(48)
        .collect();
    if s.is_empty() {
        "unknown".to_string()
    } else {
        s.to_ascii_lowercase()
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_permissions_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("ai_bridge_permissions.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn least_privilege_enforced_and_revocation_blocks_access() {
        let mut pm = PermissionManager::new_ephemeral();
        assert!(pm.authorize("codex", Some("Codex"), BridgePermission::ReadState, false).is_ok());
        assert!(pm.authorize("codex", Some("Codex"), BridgePermission::ManageNotes, false).is_err());
        assert!(pm.authorize("codex", Some("Codex"), BridgePermission::ModifySystemSettings, false).is_err());

        pm.grant_permission("codex", BridgePermission::ManageNotes);
        assert!(pm.authorize("codex", None, BridgePermission::ManageNotes, false).is_ok());
        assert!(pm.authorize("codex", None, BridgePermission::ManageNotes, true).is_err());

        pm.set_allow_destructive("codex", true);
        assert!(pm.authorize("codex", None, BridgePermission::ManageNotes, true).is_ok());

        pm.revoke_client("codex");
        assert!(pm.authorize("codex", None, BridgePermission::ReadState, false).is_err());
    }
}
