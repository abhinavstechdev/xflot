use crate::activity::types::{TimerMode, TimerState, TimerView};
use crate::core::config::{Config, FocusConfig, FocusSleepPolicy};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::w;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

const MAX_HISTORY_RECORDS: usize = 24;
const COMPLETION_DISPLAY_SECS: u64 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusSessionRecord {
    pub date: String,
    pub mode: TimerMode,
    pub duration_seconds: u64,
    pub completed_epoch_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct PersistedFocusState {
    state: TimerState,
    mode: TimerMode,
    remaining_seconds: u64,
    total_seconds: u64,
    end_epoch_secs: Option<u64>,
    completed_in_cycle: u32,
    stats_date: String,
    today_sessions: u32,
    today_focus_seconds: u64,
    history: Vec<FocusSessionRecord>,
}

impl Default for PersistedFocusState {
    fn default() -> Self {
        Self {
            state: TimerState::Idle,
            mode: TimerMode::Focus,
            remaining_seconds: 25 * 60,
            total_seconds: 25 * 60,
            end_epoch_secs: None,
            completed_in_cycle: 0,
            stats_date: local_date_key(),
            today_sessions: 0,
            today_focus_seconds: 0,
            history: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FocusCompletion {
    pub finished_mode: TimerMode,
    pub finished_seconds: u64,
    pub next_mode: TimerMode,
    pub next_auto_started: bool,
}

#[derive(Debug, Default)]
pub struct FocusTickOutcome {
    pub second_changed: bool,
    pub completion: Option<FocusCompletion>,
}

/// Optional Windows Do Not Disturb / toast suppression guard.
/// Safely restores the prior user registry value whenever paused, reset, switched to break, or dropped.
#[derive(Default)]
struct FocusDndGuard {
    engaged: bool,
    prev_value: Option<u32>,
}

impl FocusDndGuard {
    fn sync(&mut self, should_engage: bool) {
        if should_engage == self.engaged {
            return;
        }
        if should_engage {
            self.prev_value = read_toast_enabled_reg();
            if write_toast_enabled_reg(Some(0)) {
                self.engaged = true;
            }
        } else {
            self.restore();
        }
    }

    fn restore(&mut self) {
        if !self.engaged {
            return;
        }
        let _ = write_toast_enabled_reg(self.prev_value);
        self.engaged = false;
        self.prev_value = None;
    }
}

impl Drop for FocusDndGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

pub struct FocusEngine {
    state: PersistedFocusState,
    started_at: Option<Instant>,
    base_remaining_ms: u64,
    last_tick_wall_secs: u64,
    paused_for_sleep: bool,
    pending_next_mode: Option<TimerMode>,
    completion_expires_at: Option<Instant>,
    dnd_override: Option<bool>,
    dnd_guard: FocusDndGuard,
    custom_path: Option<PathBuf>,
}

impl FocusEngine {
    pub fn load(cfg: &Config) -> Self {
        Self::load_from_path(cfg, Self::default_state_path())
    }

    pub fn load_from_path(cfg: &Config, path: PathBuf) -> Self {
        let mut state = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| toml::from_str::<PersistedFocusState>(&raw).ok())
            .unwrap_or_default();

        let today = local_date_key();
        if state.stats_date != today {
            state.stats_date = today;
            state.today_sessions = 0;
            state.today_focus_seconds = 0;
        }

        let default_secs = duration_for_mode(state.mode, &cfg.focus);
        if state.total_seconds == 0 {
            state.total_seconds = default_secs;
            state.remaining_seconds = default_secs;
        }

        let now_mono = Instant::now();
        let now_wall = now_epoch_secs();
        let mut started_at = None;
        let mut base_remaining_ms = state.remaining_seconds * 1000;

        // Validate restored lifecycle state strictly so stale/reset/completed timers never restore as PAUSED.
        match state.state {
            TimerState::Running => match (cfg.focus.sleep_policy, state.end_epoch_secs) {
                (FocusSleepPolicy::ContinueDuringSleep, Some(end_epoch)) => {
                    if now_wall >= end_epoch {
                        // Session finished while app was closed: record once & settle into IDLE next mode
                        let finished_mode = state.mode;
                        let finished_secs = state.total_seconds;
                        let next_mode = Self::record_completion_stats(
                            &mut state,
                            finished_mode,
                            finished_secs,
                            cfg,
                        );
                        let next_secs = duration_for_mode(next_mode, &cfg.focus);
                        state.mode = next_mode;
                        state.total_seconds = next_secs;
                        state.remaining_seconds = next_secs;
                        state.state = TimerState::Idle;
                        state.end_epoch_secs = None;
                        base_remaining_ms = next_secs * 1000;
                    } else {
                        let rem = (end_epoch - now_wall).min(state.total_seconds);
                        state.remaining_seconds = rem;
                        base_remaining_ms = rem * 1000;
                        started_at = Some(now_mono);
                    }
                }
                _ => {
                    let rem = state.remaining_seconds.min(state.total_seconds);
                    if rem > 0 && rem < state.total_seconds {
                        state.state = TimerState::Paused;
                        state.remaining_seconds = rem;
                        base_remaining_ms = rem * 1000;
                    } else {
                        state.state = TimerState::Idle;
                        state.total_seconds = default_secs;
                        state.remaining_seconds = default_secs;
                        base_remaining_ms = default_secs * 1000;
                    }
                    state.end_epoch_secs = None;
                }
            },
            TimerState::Paused => {
                // Only valid if genuinely unfinished; otherwise sanitize back to IDLE.
                if state.remaining_seconds == 0 || state.remaining_seconds >= state.total_seconds {
                    state.state = TimerState::Idle;
                    state.total_seconds = default_secs;
                    state.remaining_seconds = default_secs;
                    base_remaining_ms = default_secs * 1000;
                }
                state.end_epoch_secs = None;
            }
            TimerState::Idle | TimerState::Completed | TimerState::Cancelled => {
                state.state = TimerState::Idle;
                state.total_seconds = default_secs;
                state.remaining_seconds = default_secs;
                state.end_epoch_secs = None;
                base_remaining_ms = default_secs * 1000;
            }
        }

        let engine = Self {
            state,
            started_at,
            base_remaining_ms,
            last_tick_wall_secs: now_wall,
            paused_for_sleep: false,
            pending_next_mode: None,
            completion_expires_at: None,
            dnd_override: None,
            dnd_guard: FocusDndGuard::default(),
            custom_path: Some(path),
        };
        engine.save();
        engine
    }

    pub fn default_state_path() -> PathBuf {
        let cfg_path = Config::config_path();
        if let Some(dir) = cfg_path.parent() {
            return dir.join("focus_state.toml");
        }
        PathBuf::from("focus_state.toml")
    }

    pub fn save(&self) {
        let path = self
            .custom_path
            .clone()
            .unwrap_or_else(Self::default_state_path);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = toml::to_string_pretty(&self.state) {
            let tmp = path.with_extension("toml.tmp");
            if fs::write(&tmp, serialized).is_ok() {
                let _ = fs::rename(tmp, path);
            }
        }
    }

    pub fn dnd_active(&self, cfg: &Config) -> bool {
        let enabled = self.dnd_override.unwrap_or(cfg.focus.enable_dnd_during_focus);
        enabled && self.state.state == TimerState::Running && self.state.mode == TimerMode::Focus
    }

    pub fn dnd_configured(&self, cfg: &Config) -> bool {
        self.dnd_override.unwrap_or(cfg.focus.enable_dnd_during_focus)
    }

    pub fn sync_to_view(&mut self, view: &mut TimerView, cfg: &Config) {
        self.ensure_today();
        view.state = self.state.state;
        view.mode = self.state.mode;
        view.seconds = self.state.remaining_seconds;
        view.total_seconds = self.state.total_seconds;
        view.completed_in_cycle = self.state.completed_in_cycle;
        view.sessions_per_cycle = cfg.focus.sessions_per_cycle.max(1);
        view.today_sessions = self.state.today_sessions;
        view.today_focus_seconds = self.state.today_focus_seconds;
        view.dnd_enabled = self.dnd_configured(cfg);
        self.dnd_guard.sync(self.dnd_active(cfg));
    }

    /// Starts, pauses, or resumes the countdown cleanly using the explicit state machine.
    pub fn toggle(&mut self, cfg: &Config, view: &mut TimerView) {
        self.ensure_today();
        self.paused_for_sleep = false;
        let now_mono = Instant::now();
        let now_wall = now_epoch_secs();

        match self.state.state {
            TimerState::Running => {
                // Explicit user pause of an active countdown
                let rem_ms = self.current_remaining_ms(now_mono);
                self.state.state = TimerState::Paused;
                self.started_at = None;
                self.base_remaining_ms = rem_ms;
                self.state.remaining_seconds = ((rem_ms + 999) / 1000).min(self.state.total_seconds);
                self.state.end_epoch_secs = None;
            }
            TimerState::Paused => {
                // Resume paused session
                self.base_remaining_ms = self
                    .base_remaining_ms
                    .max(1)
                    .min(self.state.total_seconds * 1000);
                self.last_tick_wall_secs = now_wall;
                self.started_at = Some(now_mono);
                self.state.state = TimerState::Running;
                self.state.end_epoch_secs =
                    Some(now_wall + ((self.base_remaining_ms + 999) / 1000));
            }
            TimerState::Idle | TimerState::Completed | TimerState::Cancelled => {
                // Clear any pending completion window and start a fresh active session
                if let Some(next_mode) = self.pending_next_mode.take() {
                    self.state.mode = next_mode;
                    let secs = duration_for_mode(next_mode, &cfg.focus);
                    self.state.total_seconds = secs;
                    self.state.remaining_seconds = secs;
                } else if self.state.remaining_seconds == 0 {
                    let secs = duration_for_mode(self.state.mode, &cfg.focus);
                    self.state.total_seconds = secs;
                    self.state.remaining_seconds = secs;
                }
                self.completion_expires_at = None;
                self.base_remaining_ms = self.state.remaining_seconds * 1000;
                self.last_tick_wall_secs = now_wall;
                self.started_at = Some(now_mono);
                self.state.state = TimerState::Running;
                self.state.end_epoch_secs =
                    Some(now_wall + ((self.base_remaining_ms + 999) / 1000));
            }
        }

        self.sync_to_view(view, cfg);
        self.save();
    }

    /// Cancels active timer / pending completion callbacks, restores default duration, and moves to IDLE.
    pub fn reset(&mut self, cfg: &Config, view: &mut TimerView) {
        self.paused_for_sleep = false;
        self.started_at = None;
        self.state.end_epoch_secs = None;
        self.completion_expires_at = None;
        self.pending_next_mode = None;

        // Explicitly pass through CANCELLED if an active session was running/paused before settling to IDLE.
        if matches!(self.state.state, TimerState::Running | TimerState::Paused) {
            self.state.state = TimerState::Cancelled;
        }

        let secs = duration_for_mode(self.state.mode, &cfg.focus);
        self.state.total_seconds = secs;
        self.state.remaining_seconds = secs;
        self.base_remaining_ms = secs * 1000;
        self.state.state = TimerState::Idle;

        self.sync_to_view(view, cfg);
        self.save();
    }

    /// Switches to a user-chosen mode in IDLE state (never stays shown as Paused in Compact island).
    pub fn select_mode(&mut self, mode: TimerMode, cfg: &Config, view: &mut TimerView) {
        self.state.mode = mode;
        self.reset(cfg, view);
    }

    /// Advances to the next phase in IDLE state (never shown as Paused or active until started).
    pub fn skip_phase(&mut self, cfg: &Config, view: &mut TimerView) {
        let spc = cfg.focus.sessions_per_cycle.max(1);
        let next_mode = match self.state.mode {
            TimerMode::Focus => {
                if self.state.completed_in_cycle + 1 >= spc {
                    TimerMode::LongBreak
                } else {
                    TimerMode::ShortBreak
                }
            }
            TimerMode::ShortBreak => TimerMode::Focus,
            TimerMode::LongBreak => {
                self.state.completed_in_cycle = 0;
                TimerMode::Focus
            }
        };
        self.state.mode = next_mode;
        self.reset(cfg, view);
    }

    pub fn toggle_dnd(&mut self, cfg: &Config, view: &mut TimerView) {
        let next = !self.dnd_configured(cfg);
        self.dnd_override = Some(next);
        self.sync_to_view(view, cfg);
    }

    /// Adjusts custom duration cleanly when not running without promoting IDLE into PAUSED.
    pub fn adjust_minutes(&mut self, delta_mins: i32, cfg: &Config, view: &mut TimerView) {
        if self.state.state == TimerState::Running {
            return;
        }
        if matches!(self.state.state, TimerState::Completed | TimerState::Cancelled) {
            self.completion_expires_at = None;
            self.pending_next_mode = None;
            self.state.state = TimerState::Idle;
        }
        let delta_secs = (delta_mins as i64) * 60;
        let new_secs = (self.state.remaining_seconds as i64 + delta_secs).clamp(60, 120 * 60) as u64;
        self.state.total_seconds = new_secs;
        self.state.remaining_seconds = new_secs;
        self.base_remaining_ms = new_secs * 1000;
        self.sync_to_view(view, cfg);
        self.save();
    }

    pub fn apply_config_durations(&mut self, cfg: &Config, view: &mut TimerView) {
        if self.state.state == TimerState::Idle {
            let secs = duration_for_mode(self.state.mode, &cfg.focus);
            self.state.total_seconds = secs;
            self.state.remaining_seconds = secs;
            self.base_remaining_ms = secs * 1000;
        }
        self.sync_to_view(view, cfg);
    }

    /// Finalizes COMPLETED -> IDLE transition once the 3-second completion celebration window finishes.
    pub fn poll_completion_window(&mut self, cfg: &Config, view: &mut TimerView) -> bool {
        if self.state.state != TimerState::Completed {
            return false;
        }
        if let Some(exp) = self.completion_expires_at {
            if Instant::now() < exp {
                return false;
            }
        }
        self.finalize_completion(cfg, view);
        true
    }

    fn finalize_completion(&mut self, cfg: &Config, view: &mut TimerView) {
        self.completion_expires_at = None;
        if let Some(next_mode) = self.pending_next_mode.take() {
            self.state.mode = next_mode;
        }
        let secs = duration_for_mode(self.state.mode, &cfg.focus);
        self.state.total_seconds = secs;
        self.state.remaining_seconds = secs;
        self.base_remaining_ms = secs * 1000;
        self.state.state = TimerState::Idle;
        self.state.end_epoch_secs = None;
        self.sync_to_view(view, cfg);
        self.save();
    }

    pub fn on_power_suspend(&mut self, cfg: &Config, view: &mut TimerView) {
        if self.state.state != TimerState::Running {
            return;
        }
        let rem_ms = self.current_remaining_ms(Instant::now());
        if cfg.focus.sleep_policy == FocusSleepPolicy::PauseOnSleep {
            self.state.state = TimerState::Paused;
            self.started_at = None;
            self.base_remaining_ms = rem_ms;
            self.state.remaining_seconds = ((rem_ms + 999) / 1000).min(self.state.total_seconds);
            self.state.end_epoch_secs = None;
            self.paused_for_sleep = true;
            self.sync_to_view(view, cfg);
            self.save();
        } else {
            self.base_remaining_ms = rem_ms;
            self.last_tick_wall_secs = now_epoch_secs();
            self.state.end_epoch_secs = Some(self.last_tick_wall_secs + ((rem_ms + 999) / 1000));
            self.save();
        }
    }

    pub fn on_power_resume(&mut self, cfg: &Config, view: &mut TimerView) -> FocusTickOutcome {
        if cfg.focus.sleep_policy == FocusSleepPolicy::PauseOnSleep {
            if self.state.state == TimerState::Running && !self.paused_for_sleep {
                let rem_ms = self.current_remaining_ms(Instant::now());
                self.state.state = TimerState::Paused;
                self.started_at = None;
                self.base_remaining_ms = rem_ms;
                self.state.remaining_seconds = ((rem_ms + 999) / 1000).min(self.state.total_seconds);
                self.state.end_epoch_secs = None;
                self.paused_for_sleep = true;
                self.sync_to_view(view, cfg);
                self.save();
            }
            return FocusTickOutcome::default();
        }

        if self.state.state == TimerState::Running {
            if let Some(end_epoch) = self.state.end_epoch_secs {
                let now_wall = now_epoch_secs();
                let rem_secs = end_epoch.saturating_sub(now_wall);
                self.base_remaining_ms = rem_secs * 1000;
                self.started_at = Some(Instant::now());
                self.last_tick_wall_secs = now_wall;
                return self.tick_at(Instant::now(), now_wall, cfg, view);
            }
        }
        FocusTickOutcome::default()
    }

    pub fn tick(&mut self, cfg: &Config, view: &mut TimerView) -> FocusTickOutcome {
        self.tick_at(Instant::now(), now_epoch_secs(), cfg, view)
    }

    fn tick_at(
        &mut self,
        now_mono: Instant,
        now_wall: u64,
        cfg: &Config,
        view: &mut TimerView,
    ) -> FocusTickOutcome {
        let mut out = FocusTickOutcome::default();
        if self.state.state != TimerState::Running {
            return out;
        }

        // Detect unexpected wall-clock jump (Modern Standby without explicit suspend broadcast)
        let wall_jump = now_wall.saturating_sub(self.last_tick_wall_secs);
        self.last_tick_wall_secs = now_wall;
        if wall_jump > 8 && cfg.focus.sleep_policy == FocusSleepPolicy::PauseOnSleep {
            self.state.state = TimerState::Paused;
            self.started_at = None;
            self.base_remaining_ms = self.state.remaining_seconds * 1000;
            self.state.end_epoch_secs = None;
            self.sync_to_view(view, cfg);
            self.save();
            out.second_changed = true;
            return out;
        }

        let rem_ms = self.current_remaining_ms(now_mono);
        if rem_ms == 0 {
            let finished_mode = self.state.mode;
            let finished_secs = self.state.total_seconds;
            let auto_start = finished_mode == TimerMode::Focus && cfg.focus.auto_start_breaks;
            let next_mode = Self::record_completion_stats(
                &mut self.state,
                finished_mode,
                finished_secs,
                cfg,
            );

            if auto_start {
                // Transition directly into an actively running break
                let break_secs = duration_for_mode(next_mode, &cfg.focus);
                self.state.mode = next_mode;
                self.state.total_seconds = break_secs;
                self.state.remaining_seconds = break_secs;
                self.state.state = TimerState::Running;
                self.started_at = Some(now_mono);
                self.base_remaining_ms = break_secs * 1000;
                self.state.end_epoch_secs = Some(now_wall + break_secs);
                self.pending_next_mode = None;
                self.completion_expires_at = None;
            } else {
                // Mark COMPLETED for ~3s celebration/notification, then settle into IDLE for next_mode
                self.state.state = TimerState::Completed;
                self.state.remaining_seconds = 0;
                self.started_at = None;
                self.base_remaining_ms = 0;
                self.state.end_epoch_secs = None;
                self.pending_next_mode = Some(next_mode);
                self.completion_expires_at =
                    Some(now_mono + Duration::from_secs(COMPLETION_DISPLAY_SECS));
            }

            self.sync_to_view(view, cfg);
            self.save();
            out.second_changed = true;
            out.completion = Some(FocusCompletion {
                finished_mode,
                finished_seconds: finished_secs,
                next_mode,
                next_auto_started: auto_start,
            });
            return out;
        }

        let new_secs = ((rem_ms + 999) / 1000).min(self.state.total_seconds);
        if new_secs != self.state.remaining_seconds {
            self.state.remaining_seconds = new_secs;
            self.sync_to_view(view, cfg);
            out.second_changed = true;
        }
        out
    }

    pub fn progress_fraction(&self) -> f32 {
        if self.state.total_seconds == 0 {
            return 0.0;
        }
        match self.state.state {
            TimerState::Completed => 0.0,
            TimerState::Idle | TimerState::Cancelled => 1.0,
            TimerState::Paused => {
                (self.state.remaining_seconds as f32 / self.state.total_seconds as f32).clamp(0.0, 1.0)
            }
            TimerState::Running => {
                let rem_ms = self.current_remaining_ms(Instant::now()) as f32;
                (rem_ms / (self.state.total_seconds as f32 * 1000.0)).clamp(0.0, 1.0)
            }
        }
    }

    fn current_remaining_ms(&self, now: Instant) -> u64 {
        if self.state.state != TimerState::Running {
            return self.base_remaining_ms;
        }
        match self.started_at {
            Some(st) => self
                .base_remaining_ms
                .saturating_sub(now.saturating_duration_since(st).as_millis() as u64),
            None => self.state.remaining_seconds * 1000,
        }
    }

    fn ensure_today(&mut self) {
        let today = local_date_key();
        if self.state.stats_date != today {
            self.state.stats_date = today;
            self.state.today_sessions = 0;
            self.state.today_focus_seconds = 0;
        }
    }

    fn record_completion_stats(
        state: &mut PersistedFocusState,
        finished_mode: TimerMode,
        finished_secs: u64,
        cfg: &Config,
    ) -> TimerMode {
        let today = local_date_key();
        if state.stats_date != today {
            state.stats_date = today.clone();
            state.today_sessions = 0;
            state.today_focus_seconds = 0;
        }

        if finished_mode == TimerMode::Focus {
            state.today_sessions = state.today_sessions.saturating_add(1);
            state.today_focus_seconds = state.today_focus_seconds.saturating_add(finished_secs);
            state.completed_in_cycle = state.completed_in_cycle.saturating_add(1);
        }

        state.history.push(FocusSessionRecord {
            date: today,
            mode: finished_mode,
            duration_seconds: finished_secs,
            completed_epoch_secs: now_epoch_secs(),
        });
        if state.history.len() > MAX_HISTORY_RECORDS {
            let trim = state.history.len() - MAX_HISTORY_RECORDS;
            state.history.drain(0..trim);
        }

        let spc = cfg.focus.sessions_per_cycle.max(1);
        match finished_mode {
            TimerMode::Focus => {
                if state.completed_in_cycle >= spc {
                    TimerMode::LongBreak
                } else {
                    TimerMode::ShortBreak
                }
            }
            TimerMode::ShortBreak => TimerMode::Focus,
            TimerMode::LongBreak => {
                state.completed_in_cycle = 0;
                TimerMode::Focus
            }
        }
    }
}

pub fn duration_for_mode(mode: TimerMode, focus: &FocusConfig) -> u64 {
    let mins = match mode {
        TimerMode::Focus => focus.focus_minutes.clamp(1, 120),
        TimerMode::ShortBreak => focus.short_break_minutes.clamp(1, 60),
        TimerMode::LongBreak => focus.long_break_minutes.clamp(1, 60),
    };
    mins as u64 * 60
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn local_date_key() -> String {
    unsafe {
        let st = GetLocalTime();
        format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
    }
}

fn read_toast_enabled_reg() -> Option<u32> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut val: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut ty = REG_VALUE_TYPE::default();
        let res = RegQueryValueExW(
            hkey,
            w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() {
            Some(val)
        } else {
            None
        }
    }
}

fn write_toast_enabled_reg(value: Option<u32>) -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings"),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let ok = match value {
            Some(v) => {
                let bytes = v.to_le_bytes();
                RegSetValueExW(
                    hkey,
                    w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"),
                    0,
                    REG_DWORD,
                    Some(&bytes),
                )
                .is_ok()
            }
            None => RegDeleteValueW(hkey, w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED")).is_ok(),
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_state_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "xflot_focus_lifecycle_{}_{}.toml",
            name,
            std::process::id()
        ))
    }

    #[test]
    fn reset_while_running_and_paused_clears_compact_to_idle() {
        let mut cfg = Config::default();
        cfg.focus.enable_dnd_during_focus = false;
        let path = temp_state_path("reset");
        let _ = fs::remove_file(&path);

        let mut view = TimerView::default();
        let mut eng = FocusEngine::load_from_path(&cfg, path.clone());
        eng.sync_to_view(&mut view, &cfg);
        assert_eq!(view.state, TimerState::Idle);
        assert!(!view.is_compact_active());

        // Start running -> compact active
        eng.toggle(&cfg, &mut view);
        assert_eq!(view.state, TimerState::Running);
        assert!(view.is_compact_active());

        // Reset while RUNNING -> IDLE, restores default 25m, removed from compact
        eng.reset(&cfg, &mut view);
        assert_eq!(view.state, TimerState::Idle);
        assert!(!view.is_compact_active());
        assert_eq!(view.seconds, 25 * 60);

        // Start, pause explicitly -> PAUSED in compact
        eng.toggle(&cfg, &mut view);
        eng.toggle(&cfg, &mut view);
        assert_eq!(view.state, TimerState::Paused);
        assert!(view.is_compact_active());

        // Reset while PAUSED -> IDLE, removed from compact
        eng.reset(&cfg, &mut view);
        assert_eq!(view.state, TimerState::Idle);
        assert!(!view.is_compact_active());
        assert_eq!(view.seconds, 25 * 60);

        // Switching mode / adjusting duration / skipping never turns unstarted timer into Paused
        eng.select_mode(TimerMode::ShortBreak, &cfg, &mut view);
        assert_eq!(view.state, TimerState::Idle);
        assert!(!view.is_compact_active());
        eng.adjust_minutes(2, &cfg, &mut view);
        assert_eq!(view.state, TimerState::Idle);
        assert!(!view.is_compact_active());
        eng.skip_phase(&cfg, &mut view);
        assert_eq!(view.state, TimerState::Idle);
        assert!(!view.is_compact_active());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn completion_auto_break_and_manual_break_lifecycle() {
        let mut cfg = Config::default();
        cfg.focus.enable_dnd_during_focus = false;
        cfg.focus.sessions_per_cycle = 4;

        // 1. Automatic break enabled -> directly runs ShortBreak, then LongBreak on 4th
        cfg.focus.auto_start_breaks = true;
        let path_auto = temp_state_path("auto_brk");
        let _ = fs::remove_file(&path_auto);
        let mut view = TimerView::default();
        let mut eng = FocusEngine::load_from_path(&cfg, path_auto.clone());
        eng.sync_to_view(&mut view, &cfg);

        for i in 1..=3 {
            eng.toggle(&cfg, &mut view);
            eng.base_remaining_ms = 0;
            let outcome = eng.tick_at(Instant::now(), eng.last_tick_wall_secs + 1, &cfg, &mut view);
            let comp = outcome.completion.expect("focus complete");
            assert_eq!(comp.finished_mode, TimerMode::Focus);
            assert_eq!(comp.next_mode, TimerMode::ShortBreak);
            assert!(comp.next_auto_started);
            assert_eq!(view.state, TimerState::Running);
            assert!(view.is_compact_active());
            assert_eq!(view.completed_in_cycle, i);

            // Second tick after completion must NOT double-record completion!
            let no_dup = eng.tick_at(Instant::now(), eng.last_tick_wall_secs + 1, &cfg, &mut view);
            assert!(no_dup.completion.is_none());

            // Complete short break -> Completed state, NOT in compact island
            eng.base_remaining_ms = 0;
            let brk = eng.tick_at(Instant::now(), eng.last_tick_wall_secs + 1, &cfg, &mut view);
            assert_eq!(brk.completion.unwrap().next_mode, TimerMode::Focus);
            assert_eq!(view.state, TimerState::Completed);
            assert!(!view.is_compact_active());

            // Finalize 3s completion window -> IDLE Focus
            eng.completion_expires_at = Some(Instant::now() - Duration::from_secs(1));
            assert!(eng.poll_completion_window(&cfg, &mut view));
            assert_eq!(view.state, TimerState::Idle);
            assert!(!view.is_compact_active());
        }

        // 4th session -> running LongBreak, 4 completed sessions recorded once
        eng.toggle(&cfg, &mut view);
        eng.base_remaining_ms = 0;
        let fourth = eng.tick_at(Instant::now(), eng.last_tick_wall_secs + 1, &cfg, &mut view);
        assert_eq!(fourth.completion.unwrap().next_mode, TimerMode::LongBreak);
        assert_eq!(view.state, TimerState::Running);
        assert_eq!(view.today_sessions, 4);
        assert_eq!(view.today_focus_seconds, 4 * 25 * 60);
        let _ = fs::remove_file(&path_auto);

        // 2. Automatic break disabled -> COMPLETED then IDLE ShortBreak without compact Paused capsule
        cfg.focus.auto_start_breaks = false;
        let path_man = temp_state_path("man_brk");
        let _ = fs::remove_file(&path_man);
        let mut view2 = TimerView::default();
        let mut eng2 = FocusEngine::load_from_path(&cfg, path_man.clone());
        eng2.toggle(&cfg, &mut view2);
        eng2.base_remaining_ms = 0;
        let done = eng2.tick_at(Instant::now(), eng2.last_tick_wall_secs + 1, &cfg, &mut view2);
        assert!(!done.completion.unwrap().next_auto_started);
        assert_eq!(view2.state, TimerState::Completed);
        assert!(!view2.is_compact_active());

        eng2.completion_expires_at = Some(Instant::now() - Duration::from_secs(1));
        assert!(eng2.poll_completion_window(&cfg, &mut view2));
        assert_eq!(view2.mode, TimerMode::ShortBreak);
        assert_eq!(view2.state, TimerState::Idle);
        assert_eq!(view2.seconds, 5 * 60);
        assert!(!view2.is_compact_active());
        let _ = fs::remove_file(&path_man);
    }

    #[test]
    fn rapid_interactions_restart_and_sleep_validation() {
        let mut cfg = Config::default();
        cfg.focus.enable_dnd_during_focus = false;
        cfg.focus.sleep_policy = FocusSleepPolicy::PauseOnSleep;

        let path = temp_state_path("restart_sleep");
        let _ = fs::remove_file(&path);
        let mut view = TimerView::default();
        {
            let mut eng = FocusEngine::load_from_path(&cfg, path.clone());
            // Rapid start / pause / start / reset / switch
            eng.toggle(&cfg, &mut view);
            eng.toggle(&cfg, &mut view);
            eng.toggle(&cfg, &mut view);
            eng.reset(&cfg, &mut view);
            eng.select_mode(TimerMode::ShortBreak, &cfg, &mut view);
            eng.select_mode(TimerMode::Focus, &cfg, &mut view);
            assert_eq!(view.state, TimerState::Idle);
            assert!(!view.is_compact_active());

            // Simulate running unfinished session and suspending -> PAUSED at 1200s
            eng.toggle(&cfg, &mut view);
            eng.base_remaining_ms = 1200 * 1000;
            eng.on_power_suspend(&cfg, &mut view);
            assert_eq!(view.state, TimerState::Paused);
            assert_eq!(view.seconds, 1200);
        }

        // Restart preserves genuinely paused unfinished session
        let mut eng2 = FocusEngine::load_from_path(&cfg, path.clone());
        let mut view2 = TimerView::default();
        eng2.sync_to_view(&mut view2, &cfg);
        assert_eq!(view2.state, TimerState::Paused);
        assert_eq!(view2.seconds, 1200);

        // Reset + restart guarantees IDLE (never restores as Paused)
        eng2.reset(&cfg, &mut view2);
        let mut eng3 = FocusEngine::load_from_path(&cfg, path.clone());
        let mut view3 = TimerView::default();
        eng3.sync_to_view(&mut view3, &cfg);
        assert_eq!(view3.state, TimerState::Idle);
        assert!(!view3.is_compact_active());

        // Corrupt/legacy state with remaining == 0 marked Paused sanitizes cleanly to IDLE
        eng3.state.state = TimerState::Paused;
        eng3.state.remaining_seconds = 0;
        eng3.save();
        let mut eng4 = FocusEngine::load_from_path(&cfg, path.clone());
        let mut view4 = TimerView::default();
        eng4.sync_to_view(&mut view4, &cfg);
        assert_eq!(view4.state, TimerState::Idle);
        assert!(!view4.is_compact_active());

        let _ = fs::remove_file(&path);
    }
}
