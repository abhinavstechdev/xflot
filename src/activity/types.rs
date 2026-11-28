pub use crate::core::config::{SysCardKind, ToolId};
use crate::core::config::{ShelfViewMode, SysMonPerfMode};
use crate::core::events::{MediaSourceKind, SysNotifyKind};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityKind {
    Media,
    Timer,
    SysMon,
    FileTray,
    Productivity,
    Notifications,
    Agents,
    Notification,
    QuickControls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitAction {
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    MediaSeekBar,
    MediaVolumeSlider,
    MediaSwitchSession,
    MediaLaunchSource,
    TimerToggle,
    TimerReset,
    TimerSkip,
    TimerSelectMode(TimerMode),
    TimerToggleDnd,
    TimerStepDuration(i32),
    SysMonToggleEnabled,
    SysMonSetPerfMode(SysMonPerfMode),
    SysMonToggleCompact,
    SysMonToggleCard(SysCardKind),
    SysMonCloseDetail,
    SysMonSelectGpu(Option<usize>),
    SysMonMoveCard(SysCardKind, i32),
    SysMonHideCard(SysCardKind),
    SysMonRestoreCards,
    VolumeStep(i32),
    ToggleMute,
    OpenSettings,
    TabSelect(ActivityKind),
    ClearFiles,
    LaunchFile(usize),
    ShelfToggleView,
    ShelfPasteClipboard,
    ShelfScroll(i32),
    ShelfSelectItem(u64),
    ShelfOpenItem(u64),
    ShelfCopyPath(u64),
    ShelfRevealItem(u64),
    ShelfPinItem(u64),
    ShelfRemoveItem(u64),
    NotificationDismiss,
    NotificationOpen,
    NotificationTogglePrivacy,
    NotificationPrev,
    NotificationNext,
    HubSelectTool(ToolId),
    HubBackToGrid,
    HubToggleLayout,
    HubCustomizeToggle,
    HubPinTool(ToolId),
    HubToggleToolEnabled(ToolId),
    HubRestoreDefault,
    HubToolAction(ToolId, u16, u64),
    CopyClipboard(usize),
    AgentToggleSubView(bool),
    AgentApprove(u64),
    AgentReject(u64),
    AgentDismiss(u64),
    WidgetAction(u64, u32),
}

#[derive(Debug, Clone)]
pub struct HitRegion {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: HitAction,
}

impl HitRegion {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Debug, Clone, Default)]
pub struct MediaView {
    pub active: bool,
    pub session_key: String,
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
    pub is_live: bool,
    pub has_duration: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub source_app: String,
    pub source_label: String,
    pub source_kind: MediaSourceKind,
    pub source_icon_hash: u64,
    pub source_icon_bgra: Option<Vec<u8>>,
    pub source_icon_size: (u32, u32),
    pub session_count: usize,
    pub session_index: usize,
    pub can_seek: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub artwork_hash: u64,
    pub artwork_bytes: Option<Vec<u8>>,
    pub accent: Option<[u8; 3]>,
}

impl MediaView {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimerMode {
    #[serde(alias = "Pomodoro")]
    Focus,
    #[serde(alias = "Countdown")]
    ShortBreak,
    #[serde(alias = "Stopwatch")]
    LongBreak,
}

impl TimerMode {
    pub fn all() -> [TimerMode; 3] {
        [TimerMode::Focus, TimerMode::ShortBreak, TimerMode::LongBreak]
    }

    pub fn index(&self) -> usize {
        match self {
            TimerMode::Focus => 0,
            TimerMode::ShortBreak => 1,
            TimerMode::LongBreak => 2,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            TimerMode::Focus => "Focus",
            TimerMode::ShortBreak => "Short Break",
            TimerMode::LongBreak => "Long Break",
        }
    }

    pub fn compact_label(&self) -> &'static str {
        match self {
            TimerMode::Focus => "Focus",
            TimerMode::ShortBreak => "Short",
            TimerMode::LongBreak => "Long",
        }
    }

    pub fn accent_rgb(&self) -> [u8; 3] {
        match self {
            // Calming Focus Indigo-Periwinkle, Short Break Sage Mint, Long Break Warm Sand
            TimerMode::Focus => [129, 140, 248],
            TimerMode::ShortBreak => [52, 211, 153],
            TimerMode::LongBreak => [245, 185, 92],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimerState {
    Idle,
    Running,
    Paused,
    Completed,
    Cancelled,
}

impl Default for TimerState {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Debug, Clone)]
pub struct TimerView {
    pub state: TimerState,
    pub mode: TimerMode,
    pub seconds: u64,
    pub total_seconds: u64,
    pub completed_in_cycle: u32,
    pub sessions_per_cycle: u32,
    pub today_sessions: u32,
    pub today_focus_seconds: u64,
    pub dnd_enabled: bool,
    pub active_routine_name: Option<String>,
    pub active_stage_label: Option<String>,
    pub routine_stage: Option<(usize, usize)>,
    pub linked_task_id: Option<u64>,
    pub linked_note_id: Option<u64>,
}

impl TimerView {
    #[inline]
    pub fn is_running(&self) -> bool {
        self.state == TimerState::Running
    }

    /// Centralized visibility decision for compact Dynamic Island / Peek badge.
    /// Only Running or explicitly Paused unfinished sessions appear in the compact island.
    #[inline]
    pub fn is_compact_active(&self) -> bool {
        matches!(self.state, TimerState::Running | TimerState::Paused)
    }
}

impl Default for TimerView {
    fn default() -> Self {
        Self {
            state: TimerState::Idle,
            mode: TimerMode::Focus,
            seconds: 25 * 60,
            total_seconds: 25 * 60,
            completed_in_cycle: 0,
            sessions_per_cycle: 4,
            today_sessions: 0,
            today_focus_seconds: 0,
            dnd_enabled: false,
            active_routine_name: None,
            active_stage_label: None,
            routine_stage: None,
            linked_task_id: None,
            linked_note_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NotificationView {
    pub kind: SysNotifyKind,
    pub coalesce_key: String,
    pub priority_bucket: crate::core::config::ActivityPriorityBucket,
    pub title: String,
    pub subtitle: String,
    pub app_name: Option<String>,
    pub app_id: Option<String>,
    pub arrival_time: Option<String>,
    pub grouped_count: u32,
    pub grouped_lines: Vec<String>,
    pub level: Option<f32>,
    pub accent_rgb: Option<[u8; 3]>,
    pub icon_bgra: Option<Vec<u8>>,
    pub icon_size: (u32, u32),
    pub icon_hash: u64,
    pub delta_dir: i8,
    pub state_flag: bool,
    pub is_ongoing: bool,
    pub privacy_masked: bool,
    pub paused_by_hover: bool,
    pub remaining_on_pause_ms: Option<u64>,
    pub source_notif_id: Option<u32>,
    pub launch_target: Option<String>,
    pub duration_ms: u64,
    pub started_at: Instant,
    pub expires_at: Instant,
}

impl NotificationView {
    pub fn remaining_fraction(&self, now: Instant) -> f32 {
        if self.duration_ms == 0 || self.is_ongoing {
            return 1.0;
        }
        let total_s = (self.duration_ms as f32) / 1000.0;
        if let Some(rem) = self.remaining_on_pause_ms {
            return ((rem as f32 / 1000.0) / total_s).clamp(0.0, 1.0);
        }
        let rem_s = self.expires_at.saturating_duration_since(now).as_secs_f32();
        (rem_s / total_s).clamp(0.0, 1.0)
    }

    pub fn remaining_ms(&self, now: Instant) -> u64 {
        if self.duration_ms == 0 || self.is_ongoing {
            return u64::MAX;
        }
        if let Some(rem) = self.remaining_on_pause_ms {
            return rem;
        }
        self.expires_at.saturating_duration_since(now).as_millis() as u64
    }
}

#[derive(Debug, Clone)]
pub struct NotificationHistoryEntry {
    pub kind: SysNotifyKind,
    pub app_name: String,
    pub title: String,
    pub subtitle: String,
    pub arrival_time: String,
    pub grouped_count: u32,
    pub launch_target: Option<String>,
}

pub const SYSMON_HIST_LEN: usize = 36;

/// Fixed-size zero-allocation ring buffer for real-time hardware sparklines.
#[derive(Debug, Clone)]
pub struct RingHistory<const N: usize> {
    buf: [f32; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Default for RingHistory<N> {
    fn default() -> Self {
        Self {
            buf: [0.0; N],
            head: 0,
            len: 0,
        }
    }
}

impl<const N: usize> RingHistory<N> {
    pub fn push(&mut self, value: f32) {
        if N == 0 {
            return;
        }
        let v = if value.is_finite() { value } else { 0.0 };
        self.buf[self.head] = v;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    pub fn clear(&mut self) {
        self.buf = [0.0; N];
        self.head = 0;
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Writes oldest-to-newest samples into `out` and returns sample count.
    pub fn copy_ordered(&self, out: &mut [f32; N]) -> usize {
        if self.len == 0 || N == 0 {
            return 0;
        }
        let start = (self.head + N - self.len) % N;
        for i in 0..self.len {
            out[i] = self.buf[(start + i) % N];
        }
        self.len
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BatteryStatus {
    Charging,
    FullOnAc,
    PluggedIdle,
    Discharging,
    #[default]
    NoBattery,
}

#[derive(Debug, Clone, Default)]
pub struct GpuAdapterSummary {
    pub name: String,
    pub util_pct: Option<f32>,
    pub vram_used_gb: Option<f32>,
    pub vram_total_gb: f32,
    pub temp_c: Option<f32>,
    pub temp_warn_c: Option<f32>,
    pub temp_crit_c: Option<f32>,
    pub sleeping: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DriveSummary {
    pub letter: String,
    pub used_gb: f32,
    pub total_gb: f32,
    pub free_gb: f32,
    pub pct: f32,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSummary {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f32,
    pub mem_mb: f32,
}

#[derive(Debug, Clone, Default)]
pub struct SysMonSample {
    pub cpu_name: String,
    pub cpu_cores: u32,
    pub cpu_pct: f32,
    pub cpu_freq_ghz: Option<f32>,
    pub cpu_temp_c: Option<f32>,
    pub ram_used_gb: f32,
    pub ram_avail_gb: f32,
    pub ram_total_gb: f32,
    pub ram_pct: f32,
    pub gpu_name: String,
    pub gpu_present: bool,
    pub gpu_sleeping: bool,
    pub gpu_pct: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub gpu_vram_used_gb: Option<f32>,
    pub gpu_vram_total_gb: Option<f32>,
    pub gpu_temp_warn_c: Option<f32>,
    pub gpu_temp_crit_c: Option<f32>,
    pub active_gpu_idx: Option<usize>,
    pub gpu_adapters: Vec<GpuAdapterSummary>,
    pub net_down_kbps: f32,
    pub net_up_kbps: f32,
    pub net_label: String,
    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub disk_free_gb: f32,
    pub disk_pct: f32,
    pub disk_active_pct: Option<f32>,
    pub disk_throughput_kbps: Option<f32>,
    pub drives: Vec<DriveSummary>,
    pub battery_pct: Option<u8>,
    pub battery_status: BatteryStatus,
    pub charging: bool,
    pub ac_online: bool,
    pub battery_life_secs: Option<u32>,
    pub battery_saver: bool,
    pub power_mode: String,
    pub uptime_secs: u64,
    pub fan_rpm: Option<u32>,
    pub top_processes: Option<Vec<ProcessSummary>>,
}

#[derive(Debug, Clone, Default)]
pub struct SysMonView {
    pub active: bool,
    pub cpu_name: String,
    pub cpu_cores: u32,
    pub cpu_pct: f32,
    pub cpu_freq_ghz: Option<f32>,
    pub cpu_temp_c: Option<f32>,
    pub ram_used_gb: f32,
    pub ram_avail_gb: f32,
    pub ram_total_gb: f32,
    pub ram_pct: f32,
    pub gpu_name: String,
    pub gpu_present: bool,
    pub gpu_sleeping: bool,
    pub gpu_pct: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub gpu_vram_used_gb: Option<f32>,
    pub gpu_vram_total_gb: Option<f32>,
    pub gpu_temp_warn_c: Option<f32>,
    pub gpu_temp_crit_c: Option<f32>,
    pub active_gpu_idx: Option<usize>,
    pub gpu_adapters: Vec<GpuAdapterSummary>,
    pub net_down_kbps: f32,
    pub net_up_kbps: f32,
    pub net_peak_kbps: f32,
    pub net_label: String,
    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub disk_free_gb: f32,
    pub disk_pct: f32,
    pub disk_active_pct: Option<f32>,
    pub disk_throughput_kbps: Option<f32>,
    pub drives: Vec<DriveSummary>,
    pub battery_pct: Option<u8>,
    pub battery_status: BatteryStatus,
    pub charging: bool,
    pub ac_online: bool,
    pub battery_life_secs: Option<u32>,
    pub battery_saver: bool,
    pub power_mode: String,
    pub uptime_secs: u64,
    pub fan_rpm: Option<u32>,
    pub top_processes: Vec<ProcessSummary>,
    pub expanded_card: Option<SysCardKind>,
    pub anim_card: Option<SysCardKind>,
    pub cpu_hist: RingHistory<SYSMON_HIST_LEN>,
    pub gpu_hist: RingHistory<SYSMON_HIST_LEN>,
    pub ram_hist: RingHistory<SYSMON_HIST_LEN>,
    pub net_down_hist: RingHistory<SYSMON_HIST_LEN>,
    pub net_up_hist: RingHistory<SYSMON_HIST_LEN>,
    pub disk_hist: RingHistory<SYSMON_HIST_LEN>,
}

impl SysMonView {
    pub fn apply_sample(&mut self, s: SysMonSample) {
        self.active = true;
        if !s.cpu_name.is_empty() {
            self.cpu_name = s.cpu_name;
        }
        if s.cpu_cores > 0 {
            self.cpu_cores = s.cpu_cores;
        }
        self.cpu_pct = s.cpu_pct;
        self.cpu_freq_ghz = s.cpu_freq_ghz;
        self.cpu_temp_c = s.cpu_temp_c;
        self.ram_used_gb = s.ram_used_gb;
        self.ram_avail_gb = s.ram_avail_gb;
        self.ram_total_gb = s.ram_total_gb;
        self.ram_pct = s.ram_pct;
        self.gpu_name = s.gpu_name;
        self.gpu_present = s.gpu_present;
        self.gpu_sleeping = s.gpu_sleeping;
        self.gpu_pct = s.gpu_pct;
        self.gpu_temp_c = s.gpu_temp_c;
        self.gpu_vram_used_gb = s.gpu_vram_used_gb;
        self.gpu_vram_total_gb = s.gpu_vram_total_gb;
        self.gpu_temp_warn_c = s.gpu_temp_warn_c;
        self.gpu_temp_crit_c = s.gpu_temp_crit_c;
        self.active_gpu_idx = s.active_gpu_idx;
        if !s.gpu_adapters.is_empty() {
            self.gpu_adapters = s.gpu_adapters;
        }
        self.net_down_kbps = s.net_down_kbps;
        self.net_up_kbps = s.net_up_kbps;
        self.net_peak_kbps = (self.net_peak_kbps * 0.96).max(s.net_down_kbps).max(s.net_up_kbps).max(64.0);
        if !s.net_label.is_empty() {
            self.net_label = s.net_label;
        }
        self.disk_used_gb = s.disk_used_gb;
        self.disk_total_gb = s.disk_total_gb;
        self.disk_free_gb = s.disk_free_gb;
        self.disk_pct = s.disk_pct;
        self.disk_active_pct = s.disk_active_pct;
        self.disk_throughput_kbps = s.disk_throughput_kbps;
        if !s.drives.is_empty() {
            self.drives = s.drives;
        }
        self.battery_pct = s.battery_pct;
        self.battery_status = s.battery_status;
        self.charging = s.charging;
        self.ac_online = s.ac_online;
        self.battery_life_secs = s.battery_life_secs;
        self.battery_saver = s.battery_saver;
        if !s.power_mode.is_empty() {
            self.power_mode = s.power_mode;
        }
        self.uptime_secs = s.uptime_secs;
        self.fan_rpm = s.fan_rpm;
        if let Some(procs) = s.top_processes {
            self.top_processes = procs;
        }

        self.cpu_hist.push(s.cpu_pct);
        self.gpu_hist.push(s.gpu_pct.unwrap_or(0.0));
        self.ram_hist.push(s.ram_pct);
        self.net_down_hist.push(s.net_down_kbps);
        self.net_up_hist.push(s.net_up_kbps);
        self.disk_hist
            .push(s.disk_active_pct.unwrap_or(s.disk_pct));
    }

    pub fn clear_live(&mut self) {
        self.active = false;
        self.expanded_card = None;
        self.anim_card = None;
        self.top_processes.clear();
        self.cpu_hist.clear();
        self.gpu_hist.clear();
        self.ram_hist.clear();
        self.net_down_hist.clear();
        self.net_up_hist.clear();
        self.disk_hist.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShelfSourceKind {
    OriginalRef,
    ClipboardTemp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfItem {
    pub id: u64,
    pub path: String,
    pub name: String,
    pub ext_label: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub size_label: String,
    pub pinned: bool,
    pub available: bool,
    pub source_kind: ShelfSourceKind,
    pub added_order: u64,
    #[serde(skip)]
    pub thumb_hash: u64,
    #[serde(skip)]
    pub thumb_bgra: Option<Vec<u8>>,
    #[serde(skip)]
    pub thumb_size: (u32, u32),
}

#[derive(Debug, Clone, Default)]
pub struct FileTrayView {
    pub items: Vec<ShelfItem>,
    pub view_mode: ShelfViewMode,
    pub scroll_offset: usize,
    pub selected_id: Option<u64>,
    pub drag_hovering: bool,
    pub drag_out_active_id: Option<u64>,
    pub status_banner: Option<String>,
    pub status_until: Option<Instant>,
}

impl FileTrayView {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn grid_capacity() -> usize {
        6
    }

    pub fn list_capacity() -> usize {
        4
    }

    pub fn visible_capacity(&self) -> usize {
        match self.view_mode {
            ShelfViewMode::Grid => Self::grid_capacity(),
            ShelfViewMode::List => Self::list_capacity(),
        }
    }

    pub fn clamped_offset(&self) -> usize {
        let cap = self.visible_capacity();
        if self.items.len() <= cap {
            0
        } else {
            self.scroll_offset.min(self.items.len() - cap)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClipboardView {
    pub entries: Vec<String>,
}
