use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_WIDGETS: usize = 24;
const MAX_TREE_DEPTH: usize = 8;
const MAX_NODES_PER_WIDGET: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetPlacement {
    AgentsTab,
    CompactBadge,
    ExpandedCard,
}

impl Default for WidgetPlacement {
    fn default() -> Self {
        Self::AgentsTab
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeToken {
    Accent,
    TextPrimary,
    TextSecondary,
    Emerald,
    Amber,
    Crimson,
    Cyan,
    Indigo,
    GlassSurface,
    GlassSubtle,
    Transparent,
}

impl Default for ThemeToken {
    fn default() -> Self {
        Self::TextPrimary
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovedIcon {
    Activity,
    Bell,
    Bot,
    Calculator,
    Calendar,
    CheckSquare,
    Clipboard,
    Clock,
    Cpu,
    FileText,
    Globe,
    Layers,
    LayoutGrid,
    Music,
    Pin,
    Play,
    Rocket,
    Search,
    Settings,
    Sparkles,
    Star,
    Terminal,
    Timer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovedWidgetAction {
    OpenTab { tab: String },
    OpenHubTool { tool: String },
    FocusToggle,
    FocusPause,
    FocusResume,
    FocusReset,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    DismissNotification,
    ToggleWidgetState { key: String },
    EmitBridgeEvent { action_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum VisibilityCondition {
    Always,
    StateEquals { key: String, value: String },
    StateTruthy { key: String },
    StateNotEmpty { key: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerDirection {
    Row,
    Column,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Title,
    Body,
    Caption,
    Mono,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self::Body
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorTone {
    Ok,
    Warn,
    Error,
    Info,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Danger,
}

impl Default for ButtonStyle {
    fn default() -> Self {
        Self::Secondary
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetListItem {
    pub label: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub status: Option<IndicatorTone>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WidgetNode {
    Container {
        #[serde(default = "default_dir")]
        direction: ContainerDirection,
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        padding: f32,
        #[serde(default)]
        background: Option<ThemeToken>,
        #[serde(default)]
        border: Option<ThemeToken>,
        children: Vec<WidgetNode>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Text {
        text: String,
        #[serde(default)]
        style: TextStyle,
        #[serde(default)]
        color: Option<ThemeToken>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Icon {
        icon: ApprovedIcon,
        #[serde(default = "default_icon_sz")]
        size: f32,
        #[serde(default)]
        color: Option<ThemeToken>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Metric {
        label: String,
        value: f64,
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        precision: Option<usize>,
        #[serde(default)]
        color: Option<ThemeToken>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Status {
        label: String,
        tone: IndicatorTone,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Progress {
        label: String,
        value: f32,
        #[serde(default = "default_max_100")]
        max: f32,
        #[serde(default = "default_true")]
        show_pct: bool,
        #[serde(default)]
        color: Option<ThemeToken>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Timer {
        label: String,
        #[serde(default)]
        remaining_secs: Option<u64>,
        #[serde(default)]
        target_epoch_secs: Option<u64>,
        #[serde(default)]
        running: bool,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Sparkline {
        label: String,
        values: Vec<f32>,
        #[serde(default)]
        color: Option<ThemeToken>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    List {
        items: Vec<WidgetListItem>,
        #[serde(default = "default_max_items")]
        max_items: usize,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Button {
        label: String,
        #[serde(default)]
        icon: Option<ApprovedIcon>,
        action: ApprovedWidgetAction,
        #[serde(default)]
        style: ButtonStyle,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
    Toggle {
        label: String,
        state_key: String,
        #[serde(default)]
        checked: bool,
        #[serde(default)]
        action: Option<ApprovedWidgetAction>,
        #[serde(default)]
        visible_if: Option<VisibilityCondition>,
    },
}

fn default_dir() -> ContainerDirection {
    ContainerDirection::Column
}
fn default_gap() -> f32 {
    6.0
}
fn default_icon_sz() -> f32 {
    16.0
}
fn default_max_100() -> f32 {
    100.0
}
fn default_true() -> bool {
    true
}
fn default_max_items() -> usize {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomWidget {
    #[serde(default)]
    pub ui_id: u64,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub placement: WidgetPlacement,
    #[serde(default = "default_true")]
    pub persistent: bool,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub priority: u32,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub state: BTreeMap<String, String>,
    pub root: WidgetNode,
    #[serde(default)]
    pub created_epoch: u64,
    #[serde(default)]
    pub updated_epoch: u64,
    #[serde(default)]
    pub expires_epoch: Option<u64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedWidgets {
    widgets: Vec<CustomWidget>,
}

pub struct CustomWidgetEngine {
    pub widgets: Vec<CustomWidget>,
    next_ui_id: u64,
    custom_path: Option<PathBuf>,
}

impl Default for CustomWidgetEngine {
    fn default() -> Self {
        Self::load()
    }
}

impl CustomWidgetEngine {
    pub fn load() -> Self {
        Self::load_from_path(default_widgets_path())
    }

    pub fn new_ephemeral() -> Self {
        Self {
            widgets: Vec::new(),
            next_ui_id: 1,
            custom_path: None,
        }
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut widgets = Vec::new();
        let mut next_ui_id = 1u64;
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(p) = toml::from_str::<PersistedWidgets>(&raw) {
                for mut w in p.widgets {
                    if w.persistent {
                        w.ui_id = next_ui_id;
                        next_ui_id += 1;
                        widgets.push(w);
                    }
                }
            }
        }
        Self {
            widgets,
            next_ui_id,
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
        let persistent: Vec<CustomWidget> = self
            .widgets
            .iter()
            .filter(|w| w.persistent)
            .cloned()
            .collect();
        let payload = PersistedWidgets { widgets: persistent };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    pub fn create_widget(
        &mut self,
        mut widget: CustomWidget,
        client_id: &str,
    ) -> Result<CustomWidget, String> {
        widget.id = sanitize_widget_id(&widget.id)?;
        widget.title = widget.title.trim().chars().take(64).collect();
        if widget.title.is_empty() {
            return Err("Widget title cannot be empty".to_string());
        }
        if self.widgets.iter().any(|w| w.id == widget.id) {
            return Err(format!("Widget '{}' already exists", widget.id));
        }
        if self.widgets.len() >= MAX_WIDGETS {
            return Err(format!("Maximum custom widget limit ({}) reached", MAX_WIDGETS));
        }
        validate_widget_node(&widget.root, 0, &mut 0)?;

        let now = now_epoch();
        widget.ui_id = self.next_ui_id;
        self.next_ui_id += 1;
        widget.created_by = client_id.to_string();
        widget.created_epoch = now;
        widget.updated_epoch = now;
        widget.expires_epoch = if !widget.persistent {
            widget.ttl_secs.map(|s| now + s.clamp(5, 86_400))
        } else {
            None
        };
        self.widgets.push(widget.clone());
        self.sort_widgets();
        self.save();
        Ok(widget)
    }

    pub fn update_widget(
        &mut self,
        id: &str,
        title: Option<String>,
        subtitle: Option<Option<String>>,
        visible: Option<bool>,
        priority: Option<u32>,
        state_patch: Option<BTreeMap<String, String>>,
        root: Option<WidgetNode>,
    ) -> Result<CustomWidget, String> {
        let Some(idx) = self.widgets.iter().position(|w| w.id == id) else {
            return Err(format!("Widget '{}' not found", id));
        };
        if let Some(ref r) = root {
            validate_widget_node(r, 0, &mut 0)?;
        }
        let now = now_epoch();
        {
            let w = &mut self.widgets[idx];
            if let Some(t) = title {
                let clean: String = t.trim().chars().take(64).collect();
                if clean.is_empty() {
                    return Err("Widget title cannot be empty".to_string());
                }
                w.title = clean;
            }
            if let Some(sub) = subtitle {
                w.subtitle = sub.map(|s| s.trim().chars().take(120).collect());
            }
            if let Some(v) = visible {
                w.visible = v;
            }
            if let Some(p) = priority {
                w.priority = p;
            }
            if let Some(patch) = state_patch {
                for (k, v) in patch {
                    if !k.trim().is_empty() && w.state.len() < 32 {
                        w.state.insert(k.chars().take(32).collect(), v.chars().take(128).collect());
                    }
                }
            }
            if let Some(r) = root {
                w.root = r;
            }
            w.updated_epoch = now;
        }
        self.sort_widgets();
        self.save();
        self.widgets
            .iter()
            .find(|w| w.id == id)
            .cloned()
            .ok_or_else(|| "Widget missing".to_string())
    }

    pub fn delete_widget(&mut self, id: &str) -> bool {
        let before = self.widgets.len();
        self.widgets.retain(|w| w.id != id);
        if self.widgets.len() != before {
            self.save();
            true
        } else {
            false
        }
    }

    pub fn set_visible(&mut self, id: &str, visible: bool) -> Result<CustomWidget, String> {
        self.update_widget(id, None, None, Some(visible), None, None, None)
    }

    pub fn toggle_state_key(&mut self, ui_id: u64, key: &str) -> Option<CustomWidget> {
        let w = self.widgets.iter_mut().find(|w| w.ui_id == ui_id)?;
        let cur = w.state.get(key).map(|s| s == "true").unwrap_or(false);
        w.state.insert(key.to_string(), (!cur).to_string());
        w.updated_epoch = now_epoch();
        let cloned = w.clone();
        self.save();
        Some(cloned)
    }

    pub fn expire_ttl(&mut self) -> bool {
        let now = now_epoch();
        let before = self.widgets.len();
        self.widgets
            .retain(|w| w.expires_epoch.map(|exp| now < exp).unwrap_or(true));
        self.widgets.len() != before
    }

    pub fn visible_widgets(&self) -> Vec<&CustomWidget> {
        self.widgets.iter().filter(|w| w.visible).collect()
    }

    pub fn visible_compact_widget(&self) -> Option<&CustomWidget> {
        self.widgets
            .iter()
            .find(|w| w.visible && w.placement == WidgetPlacement::CompactBadge)
    }

    fn sort_widgets(&mut self) {
        self.widgets.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.updated_epoch.cmp(&a.updated_epoch))
        });
    }
}

pub fn eval_visibility(cond: Option<&VisibilityCondition>, state: &BTreeMap<String, String>) -> bool {
    let Some(c) = cond else {
        return true;
    };
    match c {
        VisibilityCondition::Always => true,
        VisibilityCondition::StateEquals { key, value } => state.get(key) == Some(value),
        VisibilityCondition::StateTruthy { key } => state
            .get(key)
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"))
            .unwrap_or(false),
        VisibilityCondition::StateNotEmpty { key } => state
            .get(key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false),
    }
}

fn sanitize_widget_id(raw: &str) -> Result<String, String> {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(48)
        .collect();
    if clean.is_empty() {
        Err("Widget id must be non-empty alphanumeric/hyphen/underscore/dot".to_string())
    } else {
        Ok(clean)
    }
}

fn contains_disallowed_markup_or_script(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    low.contains("<script") || low.contains("javascript:") || low.contains("<iframe")
}

fn validate_widget_node(node: &WidgetNode, depth: usize, count: &mut usize) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!("Widget tree exceeds max depth {}", MAX_TREE_DEPTH));
    }
    *count += 1;
    if *count > MAX_NODES_PER_WIDGET {
        return Err(format!("Widget exceeds max node count {}", MAX_NODES_PER_WIDGET));
    }
    match node {
        WidgetNode::Container { children, .. } => {
            if children.len() > 24 {
                return Err("Container cannot have more than 24 direct children".to_string());
            }
            for ch in children {
                validate_widget_node(ch, depth + 1, count)?;
            }
        }
        WidgetNode::Text { text, .. } => {
            if text.chars().count() > 280 || contains_disallowed_markup_or_script(text) {
                return Err("Text node exceeds 280 chars or contains disallowed markup".to_string());
            }
        }
        WidgetNode::Metric { label, value, .. } => {
            if label.chars().count() > 48 || !value.is_finite() {
                return Err("Invalid Metric label or non-finite value".to_string());
            }
        }
        WidgetNode::Progress { value, max, .. } => {
            if !value.is_finite() || !max.is_finite() || *max <= 0.0 {
                return Err("Progress max must be positive finite number".to_string());
            }
        }
        WidgetNode::Sparkline { values, .. } => {
            if values.len() > 48 || values.iter().any(|v| !v.is_finite()) {
                return Err("Sparkline values must be finite and <= 48 points".to_string());
            }
        }
        WidgetNode::List { items, .. } => {
            if items.len() > 20 {
                return Err("List exceeds max 20 items".to_string());
            }
        }
        WidgetNode::Table { headers, rows, .. } => {
            if headers.len() > 6 || rows.len() > 16 {
                return Err("Table exceeds max 6 columns or 16 rows".to_string());
            }
        }
        WidgetNode::Button { label, action, .. } => {
            if label.trim().is_empty() || label.chars().count() > 36 {
                return Err("Button label must be 1..=36 chars".to_string());
            }
            validate_widget_action(action)?;
        }
        WidgetNode::Toggle { label, state_key, action, .. } => {
            if label.trim().is_empty() || state_key.trim().is_empty() {
                return Err("Toggle requires non-empty label and state_key".to_string());
            }
            if let Some(act) = action {
                validate_widget_action(act)?;
            }
        }
        WidgetNode::Icon { size, .. } => {
            if !size.is_finite() || *size < 8.0 || *size > 48.0 {
                return Err("Icon size must be between 8 and 48".to_string());
            }
        }
        WidgetNode::Status { label, .. } | WidgetNode::Timer { label, .. } => {
            if label.chars().count() > 48 {
                return Err("Label exceeds 48 chars".to_string());
            }
        }
    }
    Ok(())
}

fn validate_widget_action(act: &ApprovedWidgetAction) -> Result<(), String> {
    match act {
        ApprovedWidgetAction::OpenTab { tab } => {
            if !matches!(
                tab.to_ascii_lowercase().as_str(),
                "media" | "timer" | "focus" | "sysmon" | "system" | "file_tray" | "tray" | "productivity" | "hub" | "notifications" | "alerts" | "agents"
            ) {
                return Err(format!("Unsupported widget tab target '{}'", tab));
            }
        }
        ApprovedWidgetAction::OpenHubTool { tool } => {
            if !matches!(
                tool.to_ascii_lowercase().as_str(),
                "clipboard" | "notes" | "launcher" | "search" | "tasks" | "calendar" | "screenshot" | "calculator" | "world_clock" | "translator" | "color_picker" | "notif_center"
            ) {
                return Err(format!("Unsupported widget hub tool '{}'", tool));
            }
        }
        ApprovedWidgetAction::ToggleWidgetState { key } => {
            if key.trim().is_empty() || key.chars().count() > 32 {
                return Err("Invalid widget state key".to_string());
            }
        }
        ApprovedWidgetAction::EmitBridgeEvent { action_id } => {
            if action_id.trim().is_empty() || action_id.chars().count() > 48 {
                return Err("Invalid widget action_id".to_string());
            }
        }
        _ => {}
    }
    Ok(())
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_widgets_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("widgets.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_widget_validation_rejects_script_and_oversized_trees() {
        let mut eng = CustomWidgetEngine::new_ephemeral();
        let bad = CustomWidget {
            ui_id: 0,
            id: "bad-1".into(),
            title: "Bad".into(),
            subtitle: None,
            placement: WidgetPlacement::AgentsTab,
            persistent: false,
            ttl_secs: Some(60),
            visible: true,
            priority: 1,
            created_by: String::new(),
            state: BTreeMap::new(),
            root: WidgetNode::Text {
                text: "<script>alert(1)</script>".into(),
                style: TextStyle::Body,
                color: None,
                visible_if: None,
            },
            created_epoch: 0,
            updated_epoch: 0,
            expires_epoch: None,
        };
        assert!(eng.create_widget(bad, "test").is_err());

        let good = CustomWidget {
            ui_id: 0,
            id: "ci-build".into(),
            title: "CI Build".into(),
            subtitle: Some("main branch".into()),
            placement: WidgetPlacement::AgentsTab,
            persistent: true,
            ttl_secs: None,
            visible: true,
            priority: 10,
            created_by: String::new(),
            state: BTreeMap::new(),
            root: WidgetNode::Container {
                direction: ContainerDirection::Column,
                gap: 6.0,
                padding: 8.0,
                background: Some(ThemeToken::GlassSubtle),
                border: Some(ThemeToken::Accent),
                visible_if: None,
                children: vec![
                    WidgetNode::Status {
                        label: "Passing".into(),
                        tone: IndicatorTone::Ok,
                        visible_if: None,
                    },
                    WidgetNode::Progress {
                        label: "Tests".into(),
                        value: 18.0,
                        max: 18.0,
                        show_pct: true,
                        color: Some(ThemeToken::Emerald),
                        visible_if: None,
                    },
                ],
            },
            created_epoch: 0,
            updated_epoch: 0,
            expires_epoch: None,
        };
        let created = eng.create_widget(good, "codex").unwrap();
        assert_eq!(created.id, "ci-build");
        assert_eq!(eng.visible_widgets().len(), 1);
    }
}
