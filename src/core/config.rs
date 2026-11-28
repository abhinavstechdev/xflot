use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    PureBlack,
    LiquidGlass,
    SpatialGlass,
    Minimal,
    Gaming,
    UltraLightweight,
}

impl Preset {
    pub fn all() -> &'static [Preset] {
        &[
            Preset::PureBlack,
            Preset::LiquidGlass,
            Preset::SpatialGlass,
            Preset::Minimal,
            Preset::Gaming,
            Preset::UltraLightweight,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Preset::PureBlack => "Pure Black",
            Preset::LiquidGlass => "Liquid Glass",
            Preset::SpatialGlass => "Spatial Glass",
            Preset::Minimal => "Minimal",
            Preset::Gaming => "Gaming",
            Preset::UltraLightweight => "Ultra Lightweight",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackgroundStyle {
    PureBlack,
    LiquidGlass,
    SpatialGlass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HoverBehavior {
    SubtleLift,
    ExpandPreview,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClickBehavior {
    ToggleExpand,
    TogglePlayPause,
    OpenSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HoverRevealTarget {
    Compact,
    Expanded,
}

impl Default for HoverRevealTarget {
    fn default() -> Self {
        Self::Compact
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoHideConfig {
    pub enabled: bool,
    pub peek_visible: bool,
    pub peek_width: f32,
    pub peek_height: f32,
    pub hover_delay_ms: u64,
    pub hide_delay_ms: u64,
    pub hover_target: HoverRevealTarget,
}

impl Default for AutoHideConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            peek_visible: true,
            peek_width: 80.0,
            peek_height: 7.0,
            hover_delay_ms: 80,
            hide_delay_ms: 900,
            hover_target: HoverRevealTarget::Compact,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FocusSleepPolicy {
    ContinueDuringSleep,
    PauseOnSleep,
}

impl Default for FocusSleepPolicy {
    fn default() -> Self {
        Self::ContinueDuringSleep
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysMonPerfMode {
    Eco,
    Balanced,
    RealTime,
}

impl Default for SysMonPerfMode {
    fn default() -> Self {
        Self::Balanced
    }
}

impl SysMonPerfMode {
    pub fn all() -> [SysMonPerfMode; 3] {
        [Self::Eco, Self::Balanced, Self::RealTime]
    }

    pub fn index(&self) -> usize {
        match self {
            Self::Eco => 0,
            Self::Balanced => 1,
            Self::RealTime => 2,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Eco => "Eco",
            Self::Balanced => "Balanced",
            Self::RealTime => "Real-time",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Eco => "Eco",
            Self::Balanced => "Bal",
            Self::RealTime => "Live",
        }
    }

    pub fn dashboard_interval_ms(&self) -> u64 {
        match self {
            Self::Eco => 2500,
            Self::Balanced => 1000,
            Self::RealTime => 500,
        }
    }

    pub fn compact_interval_ms(&self) -> u64 {
        match self {
            Self::Eco => 4000,
            Self::Balanced => 2000,
            Self::RealTime => 1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CompactSysMetric {
    Cpu,
    Ram,
    Gpu,
    Net,
    Disk,
    Battery,
    Temp,
}

impl CompactSysMetric {
    pub fn all() -> [CompactSysMetric; 7] {
        [
            Self::Cpu,
            Self::Ram,
            Self::Gpu,
            Self::Net,
            Self::Disk,
            Self::Battery,
            Self::Temp,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Ram => "RAM",
            Self::Gpu => "GPU",
            Self::Net => "NET",
            Self::Disk => "DISK",
            Self::Battery => "BAT",
            Self::Temp => "TEMP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SysCardKind {
    Cpu,
    Gpu,
    Ram,
    Network,
    Storage,
    Battery,
    Processes,
}

impl SysCardKind {
    pub fn default_order() -> Vec<SysCardKind> {
        vec![
            Self::Cpu,
            Self::Gpu,
            Self::Ram,
            Self::Network,
            Self::Storage,
            Self::Battery,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Ram => "RAM",
            Self::Network => "Network",
            Self::Storage => "Storage",
            Self::Battery => "Battery",
            Self::Processes => "Processes",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Ram => "RAM",
            Self::Network => "NET",
            Self::Storage => "DISK",
            Self::Battery => "BAT",
            Self::Processes => "TOP",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SysMonConfig {
    pub perf_mode: SysMonPerfMode,
    pub compact_enabled: bool,
    pub compact_override_priority: bool,
    pub compact_metrics: Vec<CompactSysMetric>,
    pub card_order: Vec<SysCardKind>,
    pub disabled_cards: Vec<SysCardKind>,
    pub selected_gpu: Option<usize>,
    pub warn_temp_c: f32,
    pub crit_temp_c: f32,
    pub thermal_alerts: bool,
}

impl Default for SysMonConfig {
    fn default() -> Self {
        Self {
            perf_mode: SysMonPerfMode::Balanced,
            compact_enabled: true,
            compact_override_priority: false,
            compact_metrics: vec![
                CompactSysMetric::Cpu,
                CompactSysMetric::Ram,
                CompactSysMetric::Net,
            ],
            card_order: SysCardKind::default_order(),
            disabled_cards: Vec::new(),
            selected_gpu: None,
            warn_temp_c: 78.0,
            crit_temp_c: 90.0,
            thermal_alerts: true,
        }
    }
}

impl SysMonConfig {
    pub fn normalized_order(&self) -> Vec<SysCardKind> {
        let defaults = SysCardKind::default_order();
        let mut out = Vec::with_capacity(defaults.len());
        for &c in &self.card_order {
            if c != SysCardKind::Processes && !out.contains(&c) {
                out.push(c);
            }
        }
        for c in defaults {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    pub fn enabled_cards(&self) -> Vec<SysCardKind> {
        self.normalized_order()
            .into_iter()
            .filter(|c| !self.disabled_cards.contains(c))
            .collect()
    }

    pub fn is_card_enabled(&self, card: SysCardKind) -> bool {
        !self.disabled_cards.contains(&card)
    }

    pub fn toggle_card(&mut self, card: SysCardKind) {
        if let Some(pos) = self.disabled_cards.iter().position(|c| *c == card) {
            self.disabled_cards.remove(pos);
        } else {
            self.disabled_cards.push(card);
        }
    }

    pub fn hide_card(&mut self, card: SysCardKind) {
        if !self.disabled_cards.contains(&card) {
            self.disabled_cards.push(card);
        }
    }

    pub fn move_card(&mut self, card: SysCardKind, delta: i32) {
        let mut order = self.normalized_order();
        let Some(pos) = order.iter().position(|c| *c == card) else {
            return;
        };
        let target = if delta < 0 {
            pos.saturating_sub(1)
        } else {
            (pos + 1).min(order.len().saturating_sub(1))
        };
        if target != pos {
            order.swap(pos, target);
            self.card_order = order;
        }
    }

    pub fn restore_default_cards(&mut self) {
        self.card_order = SysCardKind::default_order();
        self.disabled_cards.clear();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FocusConfig {
    pub focus_minutes: u32,
    pub short_break_minutes: u32,
    pub long_break_minutes: u32,
    pub sessions_per_cycle: u32,
    pub daily_goal_minutes: u32,
    pub auto_start_breaks: bool,
    pub enable_dnd_during_focus: bool,
    pub sleep_policy: FocusSleepPolicy,
}

impl Default for FocusConfig {
    fn default() -> Self {
        Self {
            focus_minutes: 25,
            short_break_minutes: 5,
            long_break_minutes: 15,
            sessions_per_cycle: 4,
            daily_goal_minutes: 100,
            auto_start_breaks: true,
            enable_dnd_during_focus: false,
            sleep_policy: FocusSleepPolicy::ContinueDuringSleep,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EnabledModules {
    pub media: bool,
    pub sysmon: bool,
    pub sys_events: bool,
    pub productivity: bool,
    pub quick_controls: bool,
    pub file_tray: bool,
    pub clipboard_history: bool,
}

impl Default for EnabledModules {
    fn default() -> Self {
        Self {
            media: true,
            sysmon: false,
            sys_events: true,
            productivity: true,
            quick_controls: true,
            file_tray: true,
            clipboard_history: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfig {
    /// Seconds after which a paused or stopped session automatically expires (0 disables timeout).
    pub inactive_expiry_secs: u64,
    /// Case-insensitive tokens matching excluded AUMIDs or display app names.
    pub excluded_apps: Vec<String>,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            inactive_expiry_secs: 900,
            excluded_apps: Vec::new(),
        }
    }
}

impl MediaConfig {
    pub fn is_excluded(&self, aumid: &str, display_name: &str) -> bool {
        if self.excluded_apps.is_empty() {
            return false;
        }
        let aumid_low = aumid.trim().to_ascii_lowercase();
        let name_low = display_name.trim().to_ascii_lowercase();
        self.excluded_apps.iter().any(|pat| {
            let p = pat.trim().to_ascii_lowercase();
            !p.is_empty() && (aumid_low.contains(&p) || name_low.contains(&p))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShelfViewMode {
    Grid,
    List,
}

impl Default for ShelfViewMode {
    fn default() -> Self {
        Self::Grid
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FileShelfConfig {
    pub view_mode: ShelfViewMode,
    pub persist_items: bool,
    pub auto_expand_on_drag: bool,
    pub max_items: usize,
}

impl Default for FileShelfConfig {
    fn default() -> Self {
        Self {
            view_mode: ShelfViewMode::Grid,
            persist_items: true,
            auto_expand_on_drag: true,
            max_items: 48,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationPrivacyMode {
    ShowPreview,
    HideBody,
    HideAll,
}

impl Default for NotificationPrivacyMode {
    fn default() -> Self {
        Self::ShowPreview
    }
}

impl NotificationPrivacyMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ShowPreview => "Preview",
            Self::HideBody => "Hide Body",
            Self::HideAll => "Strict Private",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::ShowPreview => Self::HideBody,
            Self::HideBody => Self::HideAll,
            Self::HideAll => Self::ShowPreview,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FullscreenActivityPolicy {
    RevealTemporarily,
    CriticalOnly,
    SuppressAll,
}

impl Default for FullscreenActivityPolicy {
    fn default() -> Self {
        Self::RevealTemporarily
    }
}

impl FullscreenActivityPolicy {
    pub fn label(&self) -> &'static str {
        match self {
            Self::RevealTemporarily => "Reveal Temp",
            Self::CriticalOnly => "Critical Only",
            Self::SuppressAll => "Suppress",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::RevealTemporarily => Self::CriticalOnly,
            Self::CriticalOnly => Self::SuppressAll,
            Self::SuppressAll => Self::RevealTemporarily,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActivityPriorityBucket {
    CriticalWarning,
    DirectControl,
    IncomingNotification,
    ConnectionPower,
    BackgroundProgress,
}

impl ActivityPriorityBucket {
    pub fn default_order() -> Vec<Self> {
        vec![
            Self::CriticalWarning,
            Self::DirectControl,
            Self::IncomingNotification,
            Self::ConnectionPower,
            Self::BackgroundProgress,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityPriorityPreset {
    Balanced,
    ControlsFirst,
    NotificationsFirst,
}

impl Default for ActivityPriorityPreset {
    fn default() -> Self {
        Self::Balanced
    }
}

impl ActivityPriorityPreset {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Balanced => "Balanced",
            Self::ControlsFirst => "Controls First",
            Self::NotificationsFirst => "Alerts First",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::Balanced => Self::ControlsFirst,
            Self::ControlsFirst => Self::NotificationsFirst,
            Self::NotificationsFirst => Self::Balanced,
        }
    }

    pub fn order(&self) -> Vec<ActivityPriorityBucket> {
        match self {
            Self::Balanced => ActivityPriorityBucket::default_order(),
            Self::ControlsFirst => vec![
                ActivityPriorityBucket::DirectControl,
                ActivityPriorityBucket::CriticalWarning,
                ActivityPriorityBucket::ConnectionPower,
                ActivityPriorityBucket::IncomingNotification,
                ActivityPriorityBucket::BackgroundProgress,
            ],
            Self::NotificationsFirst => vec![
                ActivityPriorityBucket::CriticalWarning,
                ActivityPriorityBucket::IncomingNotification,
                ActivityPriorityBucket::DirectControl,
                ActivityPriorityBucket::ConnectionPower,
                ActivityPriorityBucket::BackgroundProgress,
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityTogglesConfig {
    pub volume: bool,
    pub brightness: bool,
    pub mute: bool,
    pub battery_charging: bool,
    pub low_battery_warning: bool,
    pub bluetooth: bool,
    pub audio_device: bool,
    pub network: bool,
    pub internet: bool,
    pub usb: bool,
    pub key_locks: bool,
    pub mic_mute: bool,
    pub camera_mic_privacy: bool,
    pub downloads: bool,
    pub file_transfers: bool,
    pub screenshot: bool,
    pub app_notifications: bool,
}

impl Default for ActivityTogglesConfig {
    fn default() -> Self {
        Self {
            volume: true,
            brightness: true,
            mute: true,
            battery_charging: true,
            low_battery_warning: true,
            bluetooth: true,
            audio_device: true,
            network: true,
            internet: true,
            usb: true,
            key_locks: true,
            mic_mute: true,
            camera_mic_privacy: true,
            downloads: true,
            file_transfers: true,
            screenshot: true,
            app_notifications: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityDurationsConfig {
    pub volume_brightness_ms: u64,
    pub mute_locks_ms: u64,
    pub charging_usb_ms: u64,
    pub bluetooth_network_ms: u64,
    pub warnings_notifications_ms: u64,
    pub low_battery_threshold_pct: u32,
    pub critical_battery_threshold_pct: u32,
}

impl Default for ActivityDurationsConfig {
    fn default() -> Self {
        Self {
            volume_brightness_ms: 1800,
            mute_locks_ms: 1500,
            charging_usb_ms: 2500,
            bluetooth_network_ms: 3000,
            warnings_notifications_ms: 5000,
            low_battery_threshold_pct: 20,
            critical_battery_threshold_pct: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    pub enabled: bool,
    pub access_requested: bool,
    pub grouping_by_app: bool,
    pub privacy_mode: NotificationPrivacyMode,
    pub allowlist: Vec<String>,
    pub blocklist: Vec<String>,
    pub history_enabled: bool,
    pub history_max: usize,
    pub respect_windows_dnd: bool,
    pub suppress_during_focus: bool,
    pub sound_enabled: bool,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            access_requested: false,
            grouping_by_app: true,
            privacy_mode: NotificationPrivacyMode::ShowPreview,
            allowlist: Vec::new(),
            blocklist: Vec::new(),
            history_enabled: true,
            history_max: 24,
            respect_windows_dnd: true,
            suppress_during_focus: true,
            sound_enabled: false,
        }
    }
}

impl NotificationsConfig {
    pub fn is_app_allowed(&self, app_id: &str, app_name: &str) -> bool {
        let id_low = app_id.trim().to_ascii_lowercase();
        let name_low = app_name.trim().to_ascii_lowercase();
        if self.blocklist.iter().any(|p| {
            let pat = p.trim().to_ascii_lowercase();
            !pat.is_empty() && (id_low.contains(&pat) || name_low.contains(&pat))
        }) {
            return false;
        }
        if self.allowlist.is_empty() {
            return true;
        }
        self.allowlist.iter().any(|p| {
            let pat = p.trim().to_ascii_lowercase();
            !pat.is_empty() && (id_low.contains(&pat) || name_low.contains(&pat))
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartActivitiesConfig {
    pub toggles: ActivityTogglesConfig,
    pub durations: ActivityDurationsConfig,
    pub notifications: NotificationsConfig,
    pub priority_preset: ActivityPriorityPreset,
    pub priority_order: Vec<ActivityPriorityBucket>,
    pub fullscreen_policy: FullscreenActivityPolicy,
    pub restore_peek_after_activity: bool,
}

impl Default for SmartActivitiesConfig {
    fn default() -> Self {
        Self {
            toggles: ActivityTogglesConfig::default(),
            durations: ActivityDurationsConfig::default(),
            notifications: NotificationsConfig::default(),
            priority_preset: ActivityPriorityPreset::Balanced,
            priority_order: ActivityPriorityBucket::default_order(),
            fullscreen_policy: FullscreenActivityPolicy::RevealTemporarily,
            restore_peek_after_activity: true,
        }
    }
}

impl SmartActivitiesConfig {
    pub fn priority_rank(&self, bucket: ActivityPriorityBucket) -> usize {
        self.priority_order
            .iter()
            .position(|&b| b == bucket)
            .unwrap_or(self.priority_order.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NavDisplayMode {
    IconsOnly,
    IconsAndText,
}

impl Default for NavDisplayMode {
    fn default() -> Self {
        Self::IconsOnly
    }
}

impl NavDisplayMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::IconsOnly => "Icons Only",
            Self::IconsAndText => "Icons + Labels",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolId {
    Clipboard,
    Notes,
    Launcher,
    Search,
    Tasks,
    Calendar,
    Screenshot,
    Calculator,
    WorldClock,
    Translator,
    ColorPicker,
    NotifCenter,
}

impl ToolId {
    pub fn default_order() -> Vec<ToolId> {
        vec![
            Self::Search,
            Self::Clipboard,
            Self::Notes,
            Self::Tasks,
            Self::Launcher,
            Self::Screenshot,
            Self::Calculator,
            Self::Calendar,
            Self::WorldClock,
            Self::Translator,
            Self::ColorPicker,
            Self::NotifCenter,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Clipboard => "Clipboard",
            Self::Notes => "Notes",
            Self::Launcher => "Launcher",
            Self::Search => "Search",
            Self::Tasks => "Tasks",
            Self::Calendar => "Calendar",
            Self::Screenshot => "Screenshot",
            Self::Calculator => "Calculator",
            Self::WorldClock => "World Clock",
            Self::Translator => "Translator",
            Self::ColorPicker => "Colors",
            Self::NotifCenter => "Alerts",
        }
    }

    pub fn accent_rgb(&self) -> [u8; 3] {
        match self {
            Self::Clipboard => [56, 189, 248],
            Self::Notes => [251, 191, 36],
            Self::Launcher => [129, 140, 248],
            Self::Search => [96, 165, 250],
            Self::Tasks => [52, 211, 153],
            Self::Calendar => [248, 113, 113],
            Self::Screenshot => [168, 85, 247],
            Self::Calculator => [45, 212, 191],
            Self::WorldClock => [59, 130, 246],
            Self::Translator => [236, 72, 153],
            Self::ColorPicker => [244, 114, 182],
            Self::NotifCenter => [251, 146, 60],
        }
    }

    pub fn code(&self) -> u16 {
        match self {
            Self::Clipboard => 0,
            Self::Notes => 1,
            Self::Launcher => 2,
            Self::Search => 3,
            Self::Tasks => 4,
            Self::Calendar => 5,
            Self::Screenshot => 6,
            Self::Calculator => 7,
            Self::WorldClock => 8,
            Self::Translator => 9,
            Self::ColorPicker => 10,
            Self::NotifCenter => 11,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HubLayoutMode {
    Grid,
    List,
}

impl Default for HubLayoutMode {
    fn default() -> Self {
        Self::Grid
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProductivityToolPersistence {
    Smart,
    ResumeLast,
    ReturnToHub,
}

impl Default for ProductivityToolPersistence {
    fn default() -> Self {
        Self::Smart
    }
}

impl ProductivityToolPersistence {
    pub fn label(self) -> &'static str {
        match self {
            Self::Smart => "Smart",
            Self::ResumeLast => "Resume Last Tool",
            Self::ReturnToHub => "Return to Hub",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HubConfig {
    pub nav_display_mode: NavDisplayMode,
    pub layout_mode: HubLayoutMode,
    pub tool_persistence: ProductivityToolPersistence,
    pub tool_order: Vec<ToolId>,
    pub disabled_tools: Vec<ToolId>,
    pub pinned_tools: Vec<ToolId>,
    pub clipboard_enabled: bool,
    pub clipboard_limit: usize,
    pub clipboard_expiry_hours: u32,
    pub clipboard_persist: bool,
    pub clipboard_sensitive_apps: Vec<String>,
    pub search_hotkey_enabled: bool,
    pub screenshot_hide_island: bool,
    pub translator_online_allowed: bool,
    pub clock_24h: bool,
    pub tasks_daily_goal: u32,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            nav_display_mode: NavDisplayMode::IconsOnly,
            layout_mode: HubLayoutMode::Grid,
            tool_persistence: ProductivityToolPersistence::Smart,
            tool_order: ToolId::default_order(),
            disabled_tools: Vec::new(),
            pinned_tools: vec![ToolId::Search, ToolId::Clipboard, ToolId::Notes, ToolId::Tasks],
            clipboard_enabled: true,
            clipboard_limit: 32,
            clipboard_expiry_hours: 48,
            clipboard_persist: false,
            clipboard_sensitive_apps: vec![
                "keepass".into(),
                "1password".into(),
                "bitwarden".into(),
                "lastpass".into(),
            ],
            search_hotkey_enabled: true,
            screenshot_hide_island: true,
            translator_online_allowed: false,
            clock_24h: true,
            tasks_daily_goal: 5,
        }
    }
}

impl HubConfig {
    pub fn normalized_order(&self) -> Vec<ToolId> {
        let mut out = Vec::with_capacity(12);
        // Pinned tools first (preserving order), then unpinned
        for &p in &self.pinned_tools {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        for &t in &self.tool_order {
            if !out.contains(&t) {
                out.push(t);
            }
        }
        for t in ToolId::default_order() {
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    pub fn enabled_tools(&self) -> Vec<ToolId> {
        self.normalized_order()
            .into_iter()
            .filter(|t| !self.disabled_tools.contains(t))
            .collect()
    }

    pub fn is_enabled(&self, id: ToolId) -> bool {
        !self.disabled_tools.contains(&id)
    }

    pub fn is_pinned(&self, id: ToolId) -> bool {
        self.pinned_tools.contains(&id)
    }

    pub fn toggle_tool(&mut self, id: ToolId) {
        if let Some(pos) = self.disabled_tools.iter().position(|&t| t == id) {
            self.disabled_tools.remove(pos);
        } else {
            self.disabled_tools.push(id);
        }
        if id == ToolId::Clipboard {
            self.clipboard_enabled = self.is_enabled(ToolId::Clipboard);
        }
    }

    pub fn toggle_pin(&mut self, id: ToolId) {
        if let Some(pos) = self.pinned_tools.iter().position(|&t| t == id) {
            self.pinned_tools.remove(pos);
        } else {
            self.pinned_tools.push(id);
        }
    }

    pub fn swap_tools(&mut self, a: ToolId, b: ToolId) {
        if a == b {
            return;
        }
        let mut ord = self.normalized_order();
        if let (Some(ia), Some(ib)) = (
            ord.iter().position(|&t| t == a),
            ord.iter().position(|&t| t == b),
        ) {
            ord.swap(ia, ib);
            self.tool_order = ord;
        }
    }

    pub fn restore_default(&mut self) {
        let nav = self.nav_display_mode;
        *self = Self::default();
        self.nav_display_mode = nav;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub preset: Preset,
    pub dormant_width: f32,
    pub dormant_height: f32,
    pub compact_width: f32,
    pub compact_height: f32,
    pub expanded_width: f32,
    pub expanded_height: f32,
    pub corner_curvature: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub opacity: f32,
    pub background_style: BackgroundStyle,
    pub accent_color: [u8; 3],
    pub font_size: f32,
    pub animation_intensity: f32,
    pub animation_speed: f32,
    pub reduced_motion: bool,
    pub ultra_low_resource: bool,
    pub monitor_index: Option<usize>,
    pub always_on_top: bool,
    pub launch_at_startup: bool,
    pub auto_hide_fullscreen: bool,
    pub gaming_mode_enabled: bool,
    pub gaming_suppress_low_priority: bool,
    pub notification_duration_ms: u64,
    pub auto_collapse_on_leave: bool,
    pub auto_collapse_delay_ms: u64,
    pub hover_behavior: HoverBehavior,
    pub click_behavior: ClickBehavior,
    pub modules: EnabledModules,
    pub media: MediaConfig,
    pub file_shelf: FileShelfConfig,
    pub focus: FocusConfig,
    pub sysmon: SysMonConfig,
    pub auto_hide: AutoHideConfig,
    pub smart: SmartActivitiesConfig,
    pub hub: HubConfig,
    #[serde(default)]
    pub glass_quality: GlassQualityMode,
    #[serde(default)]
    pub island_glass: GlassAppearanceProfile,
    #[serde(default)]
    pub taskbar_glass: GlassAppearanceProfile,
    #[serde(default)]
    pub taskbar: TaskbarConfig,
    #[serde(default)]
    pub screenshot_visibility: ScreenshotVisibilityMode,
    #[serde(default)]
    pub ai_bridge: AiBridgeConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(skip)]
    pub debug_show_raw_backdrop: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    #[default]
    Stable,
    Dev,
}

impl ReleaseChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Dev => "dev",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Dev => "Development",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Stable => Self::Dev,
            Self::Dev => Self::Stable,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum UpdateCheckFrequency {
    StartupOnly,
    EveryHour,
    #[default]
    Every6Hours,
    Every24Hours,
    Every3Days,
    ManualOnly,
}

impl UpdateCheckFrequency {
    pub fn all() -> &'static [Self] {
        &[
            Self::StartupOnly,
            Self::EveryHour,
            Self::Every6Hours,
            Self::Every24Hours,
            Self::Every3Days,
            Self::ManualOnly,
        ]
    }

    pub fn next(self) -> Self {
        let all = Self::all();
        let idx = all.iter().position(|&x| x == self).unwrap_or(2);
        all[(idx + 1) % all.len()]
    }

    pub fn interval_secs(self) -> Option<u64> {
        match self {
            Self::StartupOnly | Self::ManualOnly => None,
            Self::EveryHour => Some(3600),
            Self::Every6Hours => Some(6 * 3600),
            Self::Every24Hours => Some(24 * 3600),
            Self::Every3Days => Some(3 * 24 * 3600),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StartupOnly => "Startup",
            Self::EveryHour => "1h",
            Self::Every6Hours => "6h",
            Self::Every24Hours => "24h",
            Self::Every3Days => "3d",
            Self::ManualOnly => "Manual",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UpdateConfig {
    pub auto_check: bool,
    pub auto_download: bool,
    pub auto_install: bool,
    pub notify_available: bool,
    pub check_frequency: UpdateCheckFrequency,
    pub channel: ReleaseChannel,
    pub skipped_version: Option<String>,
    pub last_check_epoch: u64,
    pub cached_etag: Option<String>,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            auto_install: false,
            notify_available: true,
            check_frequency: UpdateCheckFrequency::Every6Hours,
            channel: ReleaseChannel::Stable,
            skipped_version: None,
            last_check_epoch: 0,
            cached_etag: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AiBridgeConfig {
    pub enabled: bool,
    pub pipe_name: String,
    pub http_enabled: bool,
    pub http_port: u16,
    pub stale_timeout_secs: u64,
    pub completed_dismiss_secs: u64,
    pub max_audit_entries: usize,
    pub max_events: usize,
    pub rate_limit_per_10s: u32,
}

impl Default for AiBridgeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            pipe_name: r"\\.\pipe\xflot_ai_bridge".to_string(),
            http_enabled: false,
            http_port: 49152,
            stale_timeout_secs: 45,
            completed_dismiss_secs: 8,
            max_audit_entries: 200,
            max_events: 256,
            rate_limit_per_10s: 20,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            preset: Preset::LiquidGlass,
            dormant_width: 112.0,
            dormant_height: 28.0,
            compact_width: 248.0,
            compact_height: 38.0,
            expanded_width: 400.0,
            expanded_height: 152.0,
            corner_curvature: 1.0,
            offset_x: 0.0,
            offset_y: 10.0,
            opacity: 1.0,
            background_style: BackgroundStyle::LiquidGlass,
            accent_color: [79, 140, 255],
            font_size: 13.0,
            animation_intensity: 1.0,
            animation_speed: 1.0,
            reduced_motion: false,
            ultra_low_resource: false,
            monitor_index: None,
            always_on_top: true,
            launch_at_startup: false,
            auto_hide_fullscreen: true,
            gaming_mode_enabled: true,
            gaming_suppress_low_priority: true,
            notification_duration_ms: 2200,
            auto_collapse_on_leave: true,
            auto_collapse_delay_ms: 360,
            hover_behavior: HoverBehavior::SubtleLift,
            click_behavior: ClickBehavior::ToggleExpand,
            modules: EnabledModules::default(),
            media: MediaConfig::default(),
            file_shelf: FileShelfConfig::default(),
            focus: FocusConfig::default(),
            sysmon: SysMonConfig::default(),
            auto_hide: AutoHideConfig::default(),
            smart: SmartActivitiesConfig::default(),
            hub: HubConfig::default(),
            glass_quality: GlassQualityMode::default(),
            island_glass: GlassAppearanceProfile::default_island(),
            taskbar_glass: GlassAppearanceProfile::default_taskbar(),
            taskbar: TaskbarConfig::default(),
            screenshot_visibility: ScreenshotVisibilityMode::default(),
            ai_bridge: AiBridgeConfig::default(),
            update: UpdateConfig::default(),
            debug_show_raw_backdrop: false,
        }
    }
}

/// Controls how Dynamic Island and Taskbar appear in Windows screenshots and recordings.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ScreenshotVisibilityMode {
    IncludeIsland,
    HideIsland,
    SmartCapture,
}

impl Default for ScreenshotVisibilityMode {
    fn default() -> Self {
        Self::IncludeIsland
    }
}

impl ScreenshotVisibilityMode {
    pub fn all() -> &'static [Self] {
        &[Self::IncludeIsland, Self::HideIsland, Self::SmartCapture]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::IncludeIsland => "Include Island",
            Self::HideIsland => "Hide Island",
            Self::SmartCapture => "Smart Capture",
        }
    }
}

/// Real-time optical Liquid Glass rendering quality tier.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GlassQualityMode {
    Eco,
    Balanced,
    Ultra,
    Auto,
}

impl Default for GlassQualityMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl GlassQualityMode {
    pub fn all() -> &'static [Self] {
        &[Self::Eco, Self::Balanced, Self::Ultra, Self::Auto]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Eco => "Eco",
            Self::Balanced => "Balanced",
            Self::Ultra => "Ultra",
            Self::Auto => "Auto",
        }
    }
}

/// Built-in optical Liquid Glass material presets.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GlassMaterialPreset {
    #[serde(alias = "ClearGlass")]
    ClearLiquidGlass,
    #[serde(alias = "AdaptiveGlass")]
    AdaptiveLiquidGlass,
    #[serde(alias = "DarkGlass")]
    DarkLiquidGlass,
    FrostedGlass,
    CrystalGlass,
    #[serde(alias = "ClassicAcrylic")]
    NativeAcrylic,
    PureBlack,
}

impl Default for GlassMaterialPreset {
    fn default() -> Self {
        Self::ClearLiquidGlass
    }
}

impl GlassMaterialPreset {
    pub fn all() -> &'static [Self] {
        &[
            Self::ClearLiquidGlass,
            Self::AdaptiveLiquidGlass,
            Self::DarkLiquidGlass,
            Self::FrostedGlass,
            Self::CrystalGlass,
            Self::NativeAcrylic,
            Self::PureBlack,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClearLiquidGlass => "Clear Liquid",
            Self::AdaptiveLiquidGlass => "Adaptive",
            Self::DarkLiquidGlass => "Dark Liquid",
            Self::FrostedGlass => "Frosted",
            Self::CrystalGlass => "Crystal",
            Self::NativeAcrylic => "Acrylic",
            Self::PureBlack => "Pure Black",
        }
    }
}

fn default_specular_intensity() -> f32 {
    0.42
}

fn default_foreground_opacity() -> f32 {
    1.0
}

/// Container silhouette geometry style for Island or Taskbar.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GeometryStyle {
    EdgeConnected,
    Floating,
}

impl Default for GeometryStyle {
    fn default() -> Self {
        Self::EdgeConnected
    }
}

impl GeometryStyle {
    pub fn all() -> &'static [Self] {
        &[Self::EdgeConnected, Self::Floating]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::EdgeConnected => "Edge Notch",
            Self::Floating => "Floating Dock",
        }
    }
}

/// Independent optical Liquid Glass profile for Dynamic Island or Taskbar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GlassAppearanceProfile {
    pub preset: GlassMaterialPreset,
    pub blur_radius: f32,
    pub refraction_intensity: f32,
    pub transparency: f32,
    pub tint_strength: f32,
    pub tint_color: [u8; 3],
    pub edge_thickness: f32,
    pub reflection_intensity: f32,
    #[serde(default = "default_specular_intensity")]
    pub specular_intensity: f32,
    pub chromatic_dispersion: f32,
    pub shadow_intensity: f32,
    pub corner_curvature: f32,
    pub animation_speed: f32,
    #[serde(default = "default_foreground_opacity")]
    pub foreground_opacity: f32,
    pub geometry_style: GeometryStyle,
    pub adaptive_contrast: bool,
}

impl Default for GlassAppearanceProfile {
    fn default() -> Self {
        Self::default_island()
    }
}

impl GlassAppearanceProfile {
    /// Default Dynamic Island profile (Clear Liquid Glass reference material).
    pub fn default_island() -> Self {
        let mut p = Self {
            preset: GlassMaterialPreset::ClearLiquidGlass,
            blur_radius: 5.0,
            refraction_intensity: 0.56,
            transparency: 0.86,
            tint_strength: 0.07,
            tint_color: [238, 246, 255],
            edge_thickness: 1.0,
            reflection_intensity: 0.54,
            specular_intensity: 0.42,
            chromatic_dispersion: 0.14,
            shadow_intensity: 0.22,
            corner_curvature: 22.0,
            animation_speed: 1.0,
            foreground_opacity: 1.0,
            geometry_style: GeometryStyle::EdgeConnected,
            adaptive_contrast: true,
        };
        p.apply_preset(GlassMaterialPreset::ClearLiquidGlass);
        p
    }

    /// Default Liquid Glass Taskbar profile (Clear Floating Optical Dock glass).
    pub fn default_taskbar() -> Self {
        let mut p = Self {
            preset: GlassMaterialPreset::ClearLiquidGlass,
            blur_radius: 5.0,
            refraction_intensity: 0.56,
            transparency: 0.86,
            tint_strength: 0.07,
            tint_color: [238, 246, 255],
            edge_thickness: 1.0,
            reflection_intensity: 0.54,
            specular_intensity: 0.42,
            chromatic_dispersion: 0.14,
            shadow_intensity: 0.22,
            corner_curvature: 22.0,
            animation_speed: 1.0,
            foreground_opacity: 1.0,
            geometry_style: GeometryStyle::Floating,
            adaptive_contrast: true,
        };
        p.apply_preset(GlassMaterialPreset::ClearLiquidGlass);
        p
    }

    /// Apply a material preset while preserving `geometry_style` and `animation_speed`.
    pub fn apply_preset(&mut self, preset: GlassMaterialPreset) {
        self.preset = preset;
        match preset {
            GlassMaterialPreset::ClearLiquidGlass => {
                self.blur_radius = 5.0;
                self.refraction_intensity = 0.56;
                self.transparency = 0.86;
                self.tint_strength = 0.07;
                self.tint_color = [238, 246, 255];
                self.edge_thickness = 1.0;
                self.reflection_intensity = 0.54;
                self.specular_intensity = 0.42;
                self.chromatic_dispersion = 0.14;
                self.shadow_intensity = 0.22;
                self.corner_curvature = 22.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = true;
            }
            GlassMaterialPreset::AdaptiveLiquidGlass => {
                self.blur_radius = 10.0;
                self.refraction_intensity = 0.50;
                self.transparency = 0.74;
                self.tint_strength = 0.16;
                self.tint_color = [24, 30, 44];
                self.edge_thickness = 1.1;
                self.reflection_intensity = 0.58;
                self.specular_intensity = 0.46;
                self.chromatic_dispersion = 0.12;
                self.shadow_intensity = 0.28;
                self.corner_curvature = 24.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = true;
            }
            GlassMaterialPreset::DarkLiquidGlass => {
                self.blur_radius = 14.0;
                self.refraction_intensity = 0.42;
                self.transparency = 0.48;
                self.tint_strength = 0.46;
                self.tint_color = [10, 13, 20];
                self.edge_thickness = 1.0;
                self.reflection_intensity = 0.46;
                self.specular_intensity = 0.34;
                self.chromatic_dispersion = 0.08;
                self.shadow_intensity = 0.40;
                self.corner_curvature = 24.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = true;
            }
            GlassMaterialPreset::FrostedGlass => {
                self.blur_radius = 28.0;
                self.refraction_intensity = 0.18;
                self.transparency = 0.58;
                self.tint_strength = 0.26;
                self.tint_color = [216, 226, 242];
                self.edge_thickness = 1.0;
                self.reflection_intensity = 0.36;
                self.specular_intensity = 0.20;
                self.chromatic_dispersion = 0.03;
                self.shadow_intensity = 0.30;
                self.corner_curvature = 24.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = true;
            }
            GlassMaterialPreset::CrystalGlass => {
                self.blur_radius = 3.0;
                self.refraction_intensity = 0.74;
                self.transparency = 0.88;
                self.tint_strength = 0.06;
                self.tint_color = [228, 242, 255];
                self.edge_thickness = 1.25;
                self.reflection_intensity = 0.68;
                self.specular_intensity = 0.56;
                self.chromatic_dispersion = 0.26;
                self.shadow_intensity = 0.24;
                self.corner_curvature = 22.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = true;
            }
            GlassMaterialPreset::NativeAcrylic => {
                self.blur_radius = 22.0;
                self.refraction_intensity = 0.04;
                self.transparency = 0.48;
                self.tint_strength = 0.50;
                self.tint_color = [28, 32, 42];
                self.edge_thickness = 0.9;
                self.reflection_intensity = 0.24;
                self.specular_intensity = 0.12;
                self.chromatic_dispersion = 0.0;
                self.shadow_intensity = 0.34;
                self.corner_curvature = 20.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = false;
            }
            GlassMaterialPreset::PureBlack => {
                self.blur_radius = 0.0;
                self.refraction_intensity = 0.0;
                self.transparency = 0.05;
                self.tint_strength = 1.0;
                self.tint_color = [5, 6, 8];
                self.edge_thickness = 0.8;
                self.reflection_intensity = 0.10;
                self.specular_intensity = 0.04;
                self.chromatic_dispersion = 0.0;
                self.shadow_intensity = 0.42;
                self.corner_curvature = 24.0;
                self.foreground_opacity = 1.0;
                self.adaptive_contrast = false;
            }
        }
        self.clamp();
    }

    pub fn clamp(&mut self) {
        self.blur_radius = self.blur_radius.clamp(0.0, 40.0);
        self.refraction_intensity = self.refraction_intensity.clamp(0.0, 1.0);
        self.transparency = self.transparency.clamp(0.05, 0.95);
        self.tint_strength = self.tint_strength.clamp(0.0, 1.0);
        self.edge_thickness = self.edge_thickness.clamp(0.5, 3.5);
        self.reflection_intensity = self.reflection_intensity.clamp(0.0, 1.0);
        self.specular_intensity = self.specular_intensity.clamp(0.0, 1.0);
        self.chromatic_dispersion = self.chromatic_dispersion.clamp(0.0, 1.0);
        self.shadow_intensity = self.shadow_intensity.clamp(0.0, 1.0);
        self.corner_curvature = self.corner_curvature.clamp(8.0, 38.0);
        self.animation_speed = self.animation_speed.clamp(0.4, 2.2);
        self.foreground_opacity = self.foreground_opacity.clamp(0.25, 1.0);
    }
}

/// How the optional Liquid Glass Taskbar integrates with the Windows Shell taskbar.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TaskbarOperatingMode {
    Disabled,
    Companion,
    Replacement,
}

impl Default for TaskbarOperatingMode {
    fn default() -> Self {
        Self::Companion
    }
}

impl TaskbarOperatingMode {
    pub fn all() -> &'static [Self] {
        &[Self::Disabled, Self::Companion, Self::Replacement]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Companion => "Companion",
            Self::Replacement => "Replacement",
        }
    }
}

/// Visibility policy for the Liquid Glass Taskbar.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TaskbarVisibilityMode {
    AlwaysVisible,
    AutoHide,
    IntelligentHide,
    FullscreenHide,
}

impl Default for TaskbarVisibilityMode {
    fn default() -> Self {
        Self::IntelligentHide
    }
}

impl TaskbarVisibilityMode {
    pub fn all() -> &'static [Self] {
        &[
            Self::AlwaysVisible,
            Self::AutoHide,
            Self::IntelligentHide,
            Self::FullscreenHide,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AlwaysVisible => "Always Visible",
            Self::AutoHide => "Auto-Hide",
            Self::IntelligentHide => "Intelligent",
            Self::FullscreenHide => "Fullscreen Hide",
        }
    }
}

/// Alignment of application icons inside the Liquid Glass Taskbar.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TaskbarAlignment {
    Center,
    Left,
}

impl Default for TaskbarAlignment {
    fn default() -> Self {
        Self::Center
    }
}

impl TaskbarAlignment {
    pub fn all() -> &'static [Self] {
        &[Self::Center, Self::Left]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Center => "Centered",
            Self::Left => "Left",
        }
    }
}

/// Individual widget toggles displayed inside the Liquid Glass Taskbar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TaskbarWidgetToggles {
    pub start_button: bool,
    pub media: bool,
    pub focus: bool,
    pub battery: bool,
    pub volume: bool,
    pub brightness: bool,
    pub network: bool,
    pub bluetooth: bool,
    pub notifications: bool,
    pub clock: bool,
    pub show_desktop: bool,
    pub quick_settings: bool,
}

impl Default for TaskbarWidgetToggles {
    fn default() -> Self {
        Self {
            start_button: true,
            media: true,
            focus: true,
            battery: true,
            volume: true,
            brightness: true,
            network: true,
            bluetooth: true,
            notifications: true,
            clock: true,
            show_desktop: true,
            quick_settings: true,
        }
    }
}

/// Full configuration for the optional native Liquid Glass Taskbar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TaskbarConfig {
    pub mode: TaskbarOperatingMode,
    pub visibility: TaskbarVisibilityMode,
    pub alignment: TaskbarAlignment,
    pub height_px: f32,
    pub icon_size_px: f32,
    pub icon_spacing_px: f32,
    pub max_width_pct: f32,
    pub peek_height_px: f32,
    pub reveal_delay_ms: u32,
    pub hide_delay_ms: u32,
    pub dock_magnification: bool,
    pub hover_previews: bool,
    pub show_running_indicators: bool,
    pub show_window_count: bool,
    pub auto_hide_fullscreen: bool,
    pub widgets: TaskbarWidgetToggles,
    pub pinned_apps: Vec<String>,
    pub excluded_apps: Vec<String>,
}

impl Default for TaskbarConfig {
    fn default() -> Self {
        Self {
            mode: TaskbarOperatingMode::Companion,
            visibility: TaskbarVisibilityMode::IntelligentHide,
            alignment: TaskbarAlignment::Center,
            height_px: 52.0,
            icon_size_px: 28.0,
            icon_spacing_px: 8.0,
            max_width_pct: 86.0,
            peek_height_px: 6.0,
            reveal_delay_ms: 90,
            hide_delay_ms: 420,
            dock_magnification: true,
            hover_previews: true,
            show_running_indicators: true,
            show_window_count: true,
            auto_hide_fullscreen: true,
            widgets: TaskbarWidgetToggles::default(),
            pinned_apps: Vec::new(),
            excluded_apps: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_presets_apply_and_preserve_geometry() {
        let mut island = GlassAppearanceProfile::default_island();
        island.geometry_style = GeometryStyle::Floating;
        island.animation_speed = 1.4;
        island.apply_preset(GlassMaterialPreset::CrystalGlass);
        assert_eq!(island.preset, GlassMaterialPreset::CrystalGlass);
        assert_eq!(island.geometry_style, GeometryStyle::Floating);
        assert!((island.animation_speed - 1.4).abs() < 1e-4);
        assert!(island.chromatic_dispersion > 0.2);

        island.apply_preset(GlassMaterialPreset::NativeAcrylic);
        assert!((island.chromatic_dispersion - 0.0).abs() < 1e-4);
        assert!(!island.adaptive_contrast);
    }

    #[test]
    fn separate_island_and_taskbar_profiles_survive_toml_roundtrip() {
        let mut cfg = Config::default();
        cfg.glass_quality = GlassQualityMode::Ultra;
        cfg.island_glass.apply_preset(GlassMaterialPreset::DarkLiquidGlass);
        cfg.taskbar_glass.apply_preset(GlassMaterialPreset::ClearLiquidGlass);
        cfg.taskbar_glass.geometry_style = GeometryStyle::EdgeConnected;
        cfg.taskbar.mode = TaskbarOperatingMode::Companion;
        cfg.taskbar.visibility = TaskbarVisibilityMode::IntelligentHide;

        let encoded = toml::to_string(&cfg).expect("serialize config");
        let decoded: Config = toml::from_str(&encoded).expect("deserialize config");
        assert_eq!(decoded.glass_quality, GlassQualityMode::Ultra);
        assert_eq!(decoded.island_glass.preset, GlassMaterialPreset::DarkLiquidGlass);
        assert_eq!(decoded.taskbar_glass.preset, GlassMaterialPreset::ClearLiquidGlass);
        assert_eq!(decoded.taskbar_glass.geometry_style, GeometryStyle::EdgeConnected);
        assert_eq!(decoded.taskbar.mode, TaskbarOperatingMode::Companion);
        assert_eq!(GlassMaterialPreset::all().len(), 7);
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        // Portable mode: if xflot.toml exists next to executable, use it.
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let portable = dir.join("xflot.toml");
                if portable.exists() {
                    return portable;
                }
            }
        }
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        appdata.join("xflot").join("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cfg) = toml::from_str::<Config>(&raw) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, serialized)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn apply_preset(&mut self, preset: Preset) {
        self.preset = preset;
        match preset {
            Preset::PureBlack => {
                self.background_style = BackgroundStyle::PureBlack;
                self.opacity = 0.98;
                self.animation_intensity = 1.0;
                self.reduced_motion = false;
                self.ultra_low_resource = false;
                self.accent_color = [255, 255, 255];
                self.island_glass.apply_preset(GlassMaterialPreset::PureBlack);
            }
            Preset::LiquidGlass => {
                self.background_style = BackgroundStyle::LiquidGlass;
                self.opacity = 1.0;
                self.animation_intensity = 1.05;
                self.reduced_motion = false;
                self.ultra_low_resource = false;
                self.accent_color = [79, 140, 255];
                self.island_glass.apply_preset(GlassMaterialPreset::ClearLiquidGlass);
                self.taskbar_glass.apply_preset(GlassMaterialPreset::ClearLiquidGlass);
            }
            Preset::SpatialGlass => {
                self.background_style = BackgroundStyle::SpatialGlass;
                self.opacity = 1.0;
                self.animation_intensity = 1.15;
                self.reduced_motion = false;
                self.ultra_low_resource = false;
                self.accent_color = [110, 175, 255];
                self.island_glass.apply_preset(GlassMaterialPreset::CrystalGlass);
                self.taskbar_glass.apply_preset(GlassMaterialPreset::CrystalGlass);
            }
            Preset::Minimal => {
                self.background_style = BackgroundStyle::PureBlack;
                self.opacity = 0.94;
                self.dormant_width = 88.0;
                self.dormant_height = 22.0;
                self.animation_intensity = 0.75;
                self.reduced_motion = false;
                self.ultra_low_resource = false;
            }
            Preset::Gaming => {
                self.background_style = BackgroundStyle::PureBlack;
                self.auto_hide_fullscreen = true;
                self.gaming_mode_enabled = true;
                self.gaming_suppress_low_priority = true;
                self.animation_intensity = 0.6;
                self.modules.sysmon = false;
            }
            Preset::UltraLightweight => {
                self.background_style = BackgroundStyle::PureBlack;
                self.opacity = 0.98;
                self.reduced_motion = true;
                self.ultra_low_resource = true;
                self.animation_intensity = 0.3;
                self.modules.sysmon = false;
                self.sysmon.perf_mode = SysMonPerfMode::Eco;
                self.sysmon.compact_enabled = false;
                self.modules.clipboard_history = false;
                self.modules.file_tray = false;
            }
        }
    }
}

#[cfg(test)]
mod screenshot_tests {
    use super::*;

    #[test]
    fn screenshot_visibility_defaults_to_include_island_and_roundtrips() {
        let cfg = Config::default();
        assert_eq!(cfg.screenshot_visibility, ScreenshotVisibilityMode::IncludeIsland);

        for mode in ScreenshotVisibilityMode::all() {
            let mut c = Config::default();
            c.screenshot_visibility = *mode;
            let raw = toml::to_string(&c).unwrap();
            let parsed: Config = toml::from_str(&raw).unwrap();
            assert_eq!(parsed.screenshot_visibility, *mode);
        }
    }
}
