use crate::activity::types::{
    ActivityKind, ClipboardView, FileTrayView, HitAction, MediaView, NotificationHistoryEntry,
    NotificationView, SysMonView, TimerView,
};
use crate::animation::engine::IslandState;
use crate::bridge::sessions::AgentSession;
use crate::bridge::widgets::CustomWidget;
use crate::core::config::{Config, FullscreenActivityPolicy, NotificationPrivacyMode};
use crate::core::events::{NotificationAccessState, SmartActivityEvent, SysNotifyKind};
use crate::modules::hub::ProductivityHub;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct BridgeUiView {
    pub sessions: Vec<AgentSession>,
    pub widgets: Vec<CustomWidget>,
    pub subview_widgets: bool,
}

impl BridgeUiView {
    pub fn has_compact_activity(&self) -> bool {
        self.sessions.iter().any(|s| s.status.is_live_in_island())
            || self
                .widgets
                .iter()
                .any(|w| w.visible && w.placement == crate::bridge::widgets::WidgetPlacement::CompactBadge)
    }

    pub fn primary_session(&self) -> Option<&AgentSession> {
        self.sessions
            .iter()
            .find(|s| s.status == crate::bridge::sessions::AgentStatus::WaitingForApproval)
            .or_else(|| self.sessions.iter().find(|s| s.status.is_live_in_island()))
            .or_else(|| self.sessions.first())
    }

    pub fn active_count(&self) -> usize {
        self.sessions.iter().filter(|s| s.status.is_live_in_island()).count()
    }
}

const MAX_NOTIF_QUEUE: usize = 12;
const DEDUP_WINDOW: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, Default)]
pub struct SmartPushOutcome {
    pub displayed: bool,
    pub coalesced: bool,
    pub queued: bool,
    pub restart_morph: bool,
    pub reveal_from_peek: bool,
    pub play_sound: bool,
}

pub struct ActivityManager {
    pub media: MediaView,
    pub timer: TimerView,
    pub sysmon: SysMonView,
    pub notification: Option<NotificationView>,
    pub dismissing_notification: Option<NotificationView>,
    pub notif_queue: VecDeque<NotificationView>,
    pub notif_history: VecDeque<NotificationHistoryEntry>,
    pub notif_access: NotificationAccessState,
    recent_dedup: HashMap<u64, Instant>,
    pub temp_fullscreen_reveal: bool,
    pub temp_peek_reveal: bool,
    pub file_tray: FileTrayView,
    pub hub: ProductivityHub,
    pub clipboard: ClipboardView,
    pub bridge_view: BridgeUiView,
    pub volume_level: f32,
    pub volume_muted: bool,
    pub hovered_action: Option<HitAction>,
    pub hover_action_since: Option<(HitAction, Instant)>,
    pub pressed_action: Option<HitAction>,
    pub nav_focus_idx: Option<usize>,
    pub expanded: bool,
    pub hover_revealed: bool,
    pub foreground_app_obscuring: bool,
    pub active_tab: ActivityKind,
    pub user_hidden: bool,
    pub gaming_hidden: bool,
    pub in_fullscreen_game: bool,
    pub last_thermal_alert: Option<Instant>,
}

impl ActivityManager {
    pub fn new() -> Self {
        let (vol, muted) = crate::modules::quick_controls::get_volume_state();
        Self {
            media: MediaView::default(),
            timer: TimerView::default(),
            sysmon: SysMonView::default(),
            notification: None,
            dismissing_notification: None,
            notif_queue: VecDeque::with_capacity(MAX_NOTIF_QUEUE),
            notif_history: VecDeque::with_capacity(24),
            notif_access: NotificationAccessState::NotRequested,
            recent_dedup: HashMap::new(),
            temp_fullscreen_reveal: false,
            temp_peek_reveal: false,
            file_tray: FileTrayView::default(),
            hub: ProductivityHub::default(),
            clipboard: ClipboardView::default(),
            bridge_view: BridgeUiView::default(),
            volume_level: vol,
            volume_muted: muted,
            hovered_action: None,
            hover_action_since: None,
            pressed_action: None,
            nav_focus_idx: None,
            expanded: false,
            hover_revealed: false,
            foreground_app_obscuring: false,
            active_tab: ActivityKind::Media,
            user_hidden: false,
            gaming_hidden: false,
            in_fullscreen_game: false,
            last_thermal_alert: None,
        }
    }

    pub fn push_smart_activity(
        &mut self,
        ev: SmartActivityEvent,
        cfg: &Config,
        windows_dnd: bool,
        focus_dnd: bool,
        now: Instant,
    ) -> SmartPushOutcome {
        let mut out = SmartPushOutcome::default();
        if !ev.kind.is_enabled_in(&cfg.smart) {
            return out;
        }

        // Respect DND and Focus suppression for incoming notifications & low-priority chatter
        let is_control = matches!(
            ev.kind,
            SysNotifyKind::Volume
                | SysNotifyKind::Brightness
                | SysNotifyKind::Mute
                | SysNotifyKind::MicMute
                | SysNotifyKind::CapsLock
                | SysNotifyKind::NumLock
        );
        if !ev.kind.is_critical() && !is_control {
            if cfg.smart.notifications.respect_windows_dnd && windows_dnd && ev.kind == SysNotifyKind::AppToast {
                return out;
            }
            if cfg.smart.notifications.suppress_during_focus
                && (focus_dnd || self.timer.is_running())
                && matches!(
                    ev.kind,
                    SysNotifyKind::AppToast
                        | SysNotifyKind::Bluetooth
                        | SysNotifyKind::UsbDevice
                        | SysNotifyKind::Wifi
                        | SysNotifyKind::Ethernet
                )
            {
                return out;
            }
        }

        // Fullscreen & Gaming arbitration
        if self.in_fullscreen_game || self.gaming_hidden {
            match cfg.smart.fullscreen_policy {
                FullscreenActivityPolicy::SuppressAll => return out,
                FullscreenActivityPolicy::CriticalOnly => {
                    if !ev.kind.is_critical() {
                        return out;
                    }
                }
                FullscreenActivityPolicy::RevealTemporarily => {
                    if self.in_fullscreen_game
                        && cfg.gaming_suppress_low_priority
                        && !ev.kind.is_critical()
                        && !is_control
                    {
                        return out;
                    }
                }
            }
        }

        // Deduplicate rapid identical bursts
        self.recent_dedup
            .retain(|_, ts| now.saturating_duration_since(*ts) < DEDUP_WINDOW);
        if let Some(sig) = ev.dedup_sig {
            if let Some(prev) = self.recent_dedup.get(&sig) {
                if now.saturating_duration_since(*prev) < DEDUP_WINDOW {
                    return out;
                }
            }
            self.recent_dedup.insert(sig, now);
        }

        let view = self.build_view_from_event(ev, cfg, now);

        // Coalesce into active notification if key matches (e.g., Volume, Brightness, DownloadProgress, App group)
        if let Some(ref mut cur) = self.notification {
            if cur.coalesce_key == view.coalesce_key && !view.coalesce_key.is_empty() {
                if cur.kind == SysNotifyKind::AppToast && view.kind == SysNotifyKind::AppToast {
                    cur.grouped_count = cur.grouped_count.saturating_add(1);
                    if !view.title.is_empty() {
                        cur.grouped_lines.push(format!("{}: {}", view.title, view.subtitle));
                        if cur.grouped_lines.len() > 4 {
                            cur.grouped_lines.remove(0);
                        }
                    }
                }
                cur.title = view.title;
                cur.subtitle = view.subtitle;
                cur.level = view.level;
                cur.delta_dir = view.delta_dir;
                cur.state_flag = view.state_flag;
                cur.is_ongoing = view.is_ongoing;
                cur.privacy_masked = view.privacy_masked;
                if view.icon_bgra.is_some() {
                    cur.icon_bgra = view.icon_bgra;
                    cur.icon_size = view.icon_size;
                    cur.icon_hash = view.icon_hash;
                }
                if view.source_notif_id.is_some() {
                    cur.source_notif_id = view.source_notif_id;
                }
                cur.started_at = now;
                cur.duration_ms = view.duration_ms;
                cur.expires_at = view.expires_at;
                if cur.paused_by_hover {
                    cur.remaining_on_pause_ms = Some(view.duration_ms);
                }
                out.displayed = true;
                out.coalesced = true;
                return out;
            }
        }

        // Coalesce into queued item if same key is already waiting
        if let Some(existing) = self
            .notif_queue
            .iter_mut()
            .find(|q| q.coalesce_key == view.coalesce_key && !view.coalesce_key.is_empty())
        {
            let prev_count = existing.grouped_count;
            let is_toast = existing.kind == SysNotifyKind::AppToast;
            *existing = view;
            if is_toast {
                existing.grouped_count = prev_count.saturating_add(1);
            }
            out.queued = true;
            return out;
        }

        let new_rank = cfg.smart.priority_rank(view.priority_bucket);
        if let Some(cur) = self.notification.take() {
            let cur_rank = cfg.smart.priority_rank(cur.priority_bucket);
            if new_rank < cur_rank {
                // Preempt lower-priority active item; keep non-transient items queued
                if !is_transient_control(cur.kind) {
                    self.enqueue_sorted(cur, cfg);
                }
                self.activate_notification(view, cfg, &mut out);
                return out;
            } else {
                // Keep higher/equal priority active item; queue non-transient incoming item
                self.notification = Some(cur);
                if !is_transient_control(view.kind) {
                    self.enqueue_sorted(view, cfg);
                    out.queued = true;
                }
                return out;
            }
        }

        self.activate_notification(view, cfg, &mut out);
        out
    }

    fn build_view_from_event(
        &self,
        mut ev: SmartActivityEvent,
        cfg: &Config,
        now: Instant,
    ) -> NotificationView {
        let mut privacy_masked = false;
        if ev.kind == SysNotifyKind::AppToast {
            match cfg.smart.notifications.privacy_mode {
                NotificationPrivacyMode::ShowPreview => {}
                NotificationPrivacyMode::HideBody => {
                    privacy_masked = true;
                    ev.subtitle = "Notification content hidden".to_string();
                }
                NotificationPrivacyMode::HideAll => {
                    privacy_masked = true;
                    ev.title = ev.app_name.clone().unwrap_or_else(|| "Notification".to_string());
                    ev.subtitle = "Details hidden in private mode".to_string();
                }
            }
        }

        let base_dur = ev
            .duration_ms_override
            .unwrap_or_else(|| ev.kind.default_duration_ms(&cfg.smart))
            .max(700);
        NotificationView {
            kind: ev.kind,
            coalesce_key: ev.coalesce_key,
            priority_bucket: ev.priority_bucket,
            title: ev.title,
            subtitle: ev.subtitle,
            app_name: ev.app_name,
            app_id: ev.app_id,
            arrival_time: ev.arrival_time,
            grouped_count: 1,
            grouped_lines: Vec::new(),
            level: ev.level,
            accent_rgb: ev.accent_rgb,
            icon_bgra: ev.icon_bgra,
            icon_size: ev.icon_size,
            icon_hash: ev.icon_hash,
            delta_dir: ev.delta_dir,
            state_flag: ev.state_flag,
            is_ongoing: ev.is_ongoing,
            privacy_masked,
            paused_by_hover: false,
            remaining_on_pause_ms: None,
            source_notif_id: ev.source_notif_id,
            launch_target: ev.launch_target,
            duration_ms: base_dur,
            started_at: now,
            expires_at: if ev.is_ongoing {
                now + Duration::from_secs(600)
            } else {
                now + Duration::from_millis(base_dur)
            },
        }
    }

    fn activate_notification(
        &mut self,
        view: NotificationView,
        cfg: &Config,
        out: &mut SmartPushOutcome,
    ) {
        self.record_history(&view, cfg);
        if self.gaming_hidden || self.in_fullscreen_game {
            self.temp_fullscreen_reveal = true;
        }
        if cfg.auto_hide.enabled && self.foreground_app_obscuring && !self.hover_revealed && !self.expanded {
            self.temp_peek_reveal = true;
            out.reveal_from_peek = true;
        }
        out.displayed = true;
        out.restart_morph = true;
        out.play_sound = cfg.smart.notifications.sound_enabled && view.kind == SysNotifyKind::AppToast;
        self.dismissing_notification = None;
        self.notification = Some(view);
    }

    fn enqueue_sorted(&mut self, item: NotificationView, cfg: &Config) {
        if self.notif_queue.len() >= MAX_NOTIF_QUEUE {
            self.notif_queue.pop_back();
        }
        let rank = cfg.smart.priority_rank(item.priority_bucket);
        let pos = self
            .notif_queue
            .iter()
            .position(|existing| cfg.smart.priority_rank(existing.priority_bucket) > rank)
            .unwrap_or(self.notif_queue.len());
        self.notif_queue.insert(pos, item);
    }

    fn record_history(&mut self, view: &NotificationView, cfg: &Config) {
        if !cfg.smart.notifications.history_enabled {
            return;
        }
        if !matches!(
            view.kind,
            SysNotifyKind::AppToast
                | SysNotifyKind::LowBattery
                | SysNotifyKind::ThermalWarning
                | SysNotifyKind::FocusComplete
                | SysNotifyKind::DownloadProgress
                | SysNotifyKind::Screenshot
        ) {
            return;
        }
        let cap = cfg.smart.notifications.history_max.clamp(4, 48);
        while self.notif_history.len() >= cap {
            self.notif_history.pop_back();
        }
        self.notif_history.push_front(NotificationHistoryEntry {
            kind: view.kind,
            app_name: view.app_name.clone().unwrap_or_else(|| "System".to_string()),
            title: view.title.clone(),
            subtitle: view.subtitle.clone(),
            arrival_time: view.arrival_time.clone().unwrap_or_default(),
            grouped_count: view.grouped_count,
            launch_target: view.launch_target.clone().or_else(|| view.app_id.clone()),
        });
    }

    pub fn cancel_coalesced(&mut self, coalesce_key: &str, now: Instant) -> bool {
        let mut changed = false;
        self.notif_queue.retain(|q| {
            let keep = q.coalesce_key != coalesce_key;
            if !keep {
                changed = true;
            }
            keep
        });
        if self
            .notification
            .as_ref()
            .map(|n| n.coalesce_key == coalesce_key)
            .unwrap_or(false)
        {
            self.dismiss_active_notification(now);
            changed = true;
        }
        changed
    }

    pub fn set_notification_hover(&mut self, hovering: bool, now: Instant) -> bool {
        let Some(ref mut n) = self.notification else {
            return false;
        };
        if hovering && !n.paused_by_hover && !n.is_ongoing {
            let rem = n.expires_at.saturating_duration_since(now).as_millis() as u64;
            n.paused_by_hover = true;
            n.remaining_on_pause_ms = Some(rem.max(500));
            return true;
        } else if !hovering && n.paused_by_hover {
            let rem = n.remaining_on_pause_ms.take().unwrap_or(1200);
            n.paused_by_hover = false;
            n.expires_at = now + Duration::from_millis(rem.max(500));
            return true;
        }
        false
    }

    pub fn dismiss_active_notification(&mut self, now: Instant) -> Option<u32> {
        let taken = self.notification.take();
        let removed_id = taken.as_ref().and_then(|n| n.source_notif_id);
        if self.notif_queue.is_empty() {
            self.dismissing_notification = taken;
        } else {
            self.dismissing_notification = None;
        }
        self.promote_next_or_clear(now);
        removed_id
    }

    pub fn expire_notifications(&mut self, now: Instant) -> bool {
        if let Some(ref notif) = self.notification {
            if !notif.paused_by_hover && !notif.is_ongoing && now >= notif.expires_at {
                let taken = self.notification.take();
                if self.notif_queue.is_empty() {
                    self.dismissing_notification = taken;
                } else {
                    self.dismissing_notification = None;
                }
                self.promote_next_or_clear(now);
                return true;
            }
        }
        false
    }

    pub fn finalize_notification_contraction(&mut self) {
        self.dismissing_notification = None;
        if self.notification.is_none() {
            self.temp_fullscreen_reveal = false;
            self.temp_peek_reveal = false;
        }
    }

    fn promote_next_or_clear(&mut self, now: Instant) {
        if let Some(mut next) = self.notif_queue.pop_front() {
            next.started_at = now;
            next.expires_at = if next.is_ongoing {
                now + Duration::from_secs(600)
            } else {
                now + Duration::from_millis(next.duration_ms.max(700))
            };
            next.paused_by_hover = false;
            next.remaining_on_pause_ms = None;
            self.notification = Some(next);
        } else {
            self.temp_peek_reveal = false;
            if self.dismissing_notification.is_none() {
                self.temp_fullscreen_reveal = false;
            }
        }
    }

    pub fn toggle_active_privacy(&mut self, cfg: &mut Config) -> bool {
        let next_mode = cfg.smart.notifications.privacy_mode.next();
        cfg.smart.notifications.privacy_mode = next_mode;
        if let Some(ref mut n) = self.notification {
            if n.kind == SysNotifyKind::AppToast {
                n.privacy_masked = next_mode != NotificationPrivacyMode::ShowPreview;
                if n.privacy_masked {
                    n.subtitle = match next_mode {
                        NotificationPrivacyMode::HideBody => "Notification content hidden".to_string(),
                        NotificationPrivacyMode::HideAll => "Details hidden in private mode".to_string(),
                        NotificationPrivacyMode::ShowPreview => n.subtitle.clone(),
                    };
                }
                return true;
            }
        }
        false
    }

    pub fn delayed_tooltip(&self, now: Instant) -> Option<&'static str> {
        let (act, since) = self.hover_action_since?;
        if now.saturating_duration_since(since) < Duration::from_millis(420) {
            return None;
        }
        match act {
            HitAction::TabSelect(ActivityKind::Media) => Some("Media"),
            HitAction::TabSelect(ActivityKind::Timer) => Some("Focus Timer"),
            HitAction::TabSelect(ActivityKind::SysMon) => Some("System Monitor"),
            HitAction::TabSelect(ActivityKind::FileTray) => Some("File Shelf"),
            HitAction::TabSelect(ActivityKind::Productivity) => Some("Productivity Hub (Alt+Space)"),
            HitAction::TabSelect(ActivityKind::Notifications) => Some("Notification Center"),
            HitAction::TabSelect(ActivityKind::Agents) => Some("AI Agents & Widgets"),
            HitAction::OpenSettings => Some("Preferences"),
            HitAction::HubBackToGrid => Some("Back to Hub"),
            HitAction::HubToggleLayout => Some("Switch Grid / List"),
            HitAction::HubCustomizeToggle => Some("Customize Tools"),
            HitAction::HubPinTool(_) => Some("Pin / Unpin"),
            _ => None,
        }
    }

    pub fn has_primary_live(&self, cfg: &Config) -> bool {
        (cfg.modules.media && self.media.active)
            || (cfg.modules.productivity && self.timer.is_compact_active())
            || (cfg.modules.file_tray && !self.file_tray.is_empty())
            || (cfg.modules.sysmon && cfg.sysmon.compact_enabled && self.sysmon.active)
            || (cfg.ai_bridge.enabled && self.bridge_view.has_compact_activity())
    }

    /// Determines primary and optional split-droplet activity.
    pub fn resolve_layout(&self, cfg: &Config) -> (IslandState, ActivityKind, Option<ActivityKind>) {
        if self.user_hidden {
            return (IslandState::Hidden, ActivityKind::Media, None);
        }

        if self.gaming_hidden
            && !(self.temp_fullscreen_reveal
                && (self.notification.is_some() || self.dismissing_notification.is_some()))
        {
            return (IslandState::Hidden, ActivityKind::Media, None);
        }

        if self.notification.is_some() && !self.expanded {
            return (IslandState::Notification, ActivityKind::Notification, None);
        }

        if self.expanded || (cfg.modules.file_tray && self.file_tray.drag_hovering) {
            return (IslandState::Expanded, self.active_tab, None);
        }

        let agents_on = cfg.ai_bridge.enabled && self.bridge_view.has_compact_activity();

        if cfg.auto_hide.enabled && self.foreground_app_obscuring && !self.hover_revealed && !self.temp_peek_reveal {
            let primary = if cfg.modules.productivity && self.timer.is_compact_active() {
                ActivityKind::Timer
            } else if cfg.modules.media && self.media.active {
                ActivityKind::Media
            } else if agents_on {
                ActivityKind::Agents
            } else if cfg.modules.file_tray && !self.file_tray.is_empty() {
                ActivityKind::FileTray
            } else if cfg.modules.sysmon && cfg.sysmon.compact_enabled && self.sysmon.active {
                ActivityKind::SysMon
            } else {
                ActivityKind::Media
            };
            return (IslandState::Peek, primary, None);
        }

        let media_on = cfg.modules.media && self.media.active;
        let timer_on = cfg.modules.productivity && self.timer.is_compact_active();
        let files_on = cfg.modules.file_tray && !self.file_tray.is_empty();
        let sysmon_on = cfg.modules.sysmon && cfg.sysmon.compact_enabled && self.sysmon.active;

        // If user explicitly configured compact SysMon to override priority:
        if sysmon_on && cfg.sysmon.compact_override_priority {
            if timer_on {
                return (IslandState::Split, ActivityKind::SysMon, Some(ActivityKind::Timer));
            }
            if media_on {
                return (IslandState::Split, ActivityKind::SysMon, Some(ActivityKind::Media));
            }
            if agents_on {
                return (IslandState::Split, ActivityKind::SysMon, Some(ActivityKind::Agents));
            }
            return (IslandState::Compact, ActivityKind::SysMon, None);
        }

        // Default priority (never overrides active Media or Focus sessions):
        // 1. Running or manually paused Focus session (+ Media, Agents, or SysMon droplet)
        // 2. Media (+ Agents or SysMon droplet)
        // 3. Active AI Agents (+ SysMon droplet)
        // 4. File tray / Compact SysMon / Dormant
        if timer_on && media_on {
            return (IslandState::Split, ActivityKind::Timer, Some(ActivityKind::Media));
        }
        if timer_on && agents_on {
            return (IslandState::Split, ActivityKind::Timer, Some(ActivityKind::Agents));
        }
        if timer_on && sysmon_on {
            return (IslandState::Split, ActivityKind::Timer, Some(ActivityKind::SysMon));
        }
        if timer_on {
            return (IslandState::Compact, ActivityKind::Timer, None);
        }
        if media_on && agents_on {
            return (IslandState::Split, ActivityKind::Media, Some(ActivityKind::Agents));
        }
        if media_on && sysmon_on {
            return (IslandState::Split, ActivityKind::Media, Some(ActivityKind::SysMon));
        }
        if media_on {
            return (IslandState::Compact, ActivityKind::Media, None);
        }
        if agents_on && sysmon_on {
            return (IslandState::Split, ActivityKind::Agents, Some(ActivityKind::SysMon));
        }
        if agents_on {
            return (IslandState::Compact, ActivityKind::Agents, None);
        }
        if files_on {
            return (IslandState::Compact, ActivityKind::FileTray, None);
        }
        if sysmon_on {
            return (IslandState::Compact, ActivityKind::SysMon, None);
        }

        (IslandState::Dormant, ActivityKind::Media, None)
    }

    pub fn context_accent(&self, cfg: &Config) -> Option<[u8; 3]> {
        if let Some(ref n) = self.notification {
            if !self.expanded {
                if let Some(acc) = n.accent_rgb {
                    return Some(acc);
                }
                return Some(match n.kind {
                    SysNotifyKind::Mute | SysNotifyKind::MicMute | SysNotifyKind::LowBattery | SysNotifyKind::ThermalWarning | SysNotifyKind::CameraActive => [244, 63, 94],
                    SysNotifyKind::Brightness => [251, 191, 36],
                    SysNotifyKind::Charging | SysNotifyKind::FocusComplete | SysNotifyKind::MicActive => [52, 211, 153],
                    SysNotifyKind::Bluetooth | SysNotifyKind::AudioDevice | SysNotifyKind::Wifi | SysNotifyKind::Ethernet | SysNotifyKind::Internet | SysNotifyKind::Network => [56, 189, 248],
                    SysNotifyKind::DownloadProgress | SysNotifyKind::FileTransfer => [99, 102, 241],
                    SysNotifyKind::UsbDevice | SysNotifyKind::Screenshot => [168, 85, 247],
                    _ => cfg.accent_color,
                });
            }
        }
        if self.expanded && self.active_tab == ActivityKind::Timer {
            return Some(self.timer.mode.accent_rgb());
        }
        if self.expanded && self.active_tab == ActivityKind::SysMon {
            return Some([56, 189, 248]);
        }
        if self.expanded && self.active_tab == ActivityKind::FileTray {
            return Some(if self.file_tray.drag_hovering {
                [56, 189, 248]
            } else {
                [129, 140, 248]
            });
        }
        if self.expanded && self.active_tab == ActivityKind::Notifications {
            return Some([251, 146, 60]);
        }
        if self.expanded && self.active_tab == ActivityKind::Agents {
            return Some(
                self.bridge_view
                    .primary_session()
                    .map(|s| s.status.accent_rgb())
                    .unwrap_or([168, 85, 247]),
            );
        }
        if self.expanded && self.active_tab == ActivityKind::Productivity {
            return Some(
                self.hub
                    .active_tool
                    .map(|t| t.accent_rgb())
                    .unwrap_or([96, 165, 250]),
            );
        }
        let (_, primary, _) = self.resolve_layout(cfg);
        if !self.expanded && primary == ActivityKind::Agents {
            return Some(
                self.bridge_view
                    .primary_session()
                    .map(|s| s.status.accent_rgb())
                    .unwrap_or([168, 85, 247]),
            );
        }
        if !self.expanded && primary == ActivityKind::Timer {
            return Some(self.timer.mode.accent_rgb());
        }
        if !self.expanded && primary == ActivityKind::SysMon {
            return Some([56, 189, 248]);
        }
        if !self.expanded && primary == ActivityKind::FileTray {
            return Some([129, 140, 248]);
        }
        if cfg.modules.media && self.media.active {
            return self.media.accent;
        }
        None
    }

    pub fn hub_search_preview(&self, cfg: &Config) -> Vec<crate::modules::hub::search::SearchHit> {
        if let Some(ref s) = self.hub.search {
            if !s.last_hits.is_empty() {
                return s.last_hits.clone();
            }
        }
        cfg.hub
            .enabled_tools()
            .into_iter()
            .filter(|t| *t != crate::core::config::ToolId::Search)
            .take(6)
            .map(|t| crate::modules::hub::search::SearchHit {
                title: t.label().to_string(),
                subtitle: "Open Productivity Module".to_string(),
                badge: "TOOL",
                action: crate::modules::hub::search::SearchHitAction::OpenTool(t),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::types::TimerState;

    #[test]
    fn visibility_states_peek_compact_expanded() {
        let mut cfg = Config::default();
        cfg.auto_hide.enabled = true;
        let mut mgr = ActivityManager::new();
        mgr.media.active = true;

        // App focused -> Peek
        mgr.foreground_app_obscuring = true;
        mgr.hover_revealed = false;
        mgr.expanded = false;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Peek);

        // Hovered -> Compact
        mgr.hover_revealed = true;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Compact);

        // Clicked -> Expanded
        mgr.expanded = true;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Expanded);

        // Exclusive fullscreen/game -> Hidden
        mgr.expanded = false;
        mgr.hover_revealed = false;
        mgr.gaming_hidden = true;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Hidden);
    }

    #[test]
    fn centralized_timer_visibility_and_priority() {
        let mut cfg = Config::default();
        cfg.auto_hide.enabled = true;
        let mut mgr = ActivityManager::new();

        // Idle Focus session + no media -> Dormant (or Peek when app obscured)
        mgr.timer.state = TimerState::Idle;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Dormant);
        mgr.foreground_app_obscuring = true;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Peek);

        // Idle Focus session + Media active -> shows Media, NEVER Focus
        mgr.foreground_app_obscuring = false;
        mgr.media.active = true;
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Compact, ActivityKind::Media, None));

        // Running Focus session + Media -> prioritizes Focus
        mgr.timer.state = TimerState::Running;
        assert_eq!(
            mgr.resolve_layout(&cfg),
            (IslandState::Split, ActivityKind::Timer, Some(ActivityKind::Media))
        );

        // Manually paused Focus session (no media) -> shows Compact Focus
        mgr.media.active = false;
        mgr.timer.state = TimerState::Paused;
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Compact, ActivityKind::Timer, None));

        // Completed / Cancelled / Reset (Idle) Focus -> immediately removed from Compact
        mgr.timer.state = TimerState::Completed;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Dormant);
        mgr.timer.state = TimerState::Cancelled;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Dormant);
        mgr.timer.state = TimerState::Idle;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Dormant);
    }

    #[test]
    fn sysmon_compact_respects_media_and_focus_priority() {
        let mut cfg = Config::default();
        cfg.modules.sysmon = true;
        cfg.sysmon.compact_enabled = true;
        cfg.sysmon.compact_override_priority = false;
        let mut mgr = ActivityManager::new();
        mgr.sysmon.active = true;

        // Only SysMon active -> Compact SysMon
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Compact, ActivityKind::SysMon, None));

        // Media active -> Media stays primary, SysMon moves to droplet (never overrides)
        mgr.media.active = true;
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Split, ActivityKind::Media, Some(ActivityKind::SysMon)));

        // Compact disabled -> does not show compact SysMon
        cfg.sysmon.compact_enabled = false;
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Compact, ActivityKind::Media, None));

        // Override explicitly enabled -> SysMon leads Split
        cfg.sysmon.compact_enabled = true;
        cfg.sysmon.compact_override_priority = true;
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Split, ActivityKind::SysMon, Some(ActivityKind::Media)));
    }

    #[test]
    fn file_shelf_drag_reveal_and_compact_stack() {
        let mut cfg = Config::default();
        cfg.auto_hide.enabled = true;
        cfg.modules.file_tray = true;
        cfg.file_shelf.auto_expand_on_drag = true;

        let mut mgr = ActivityManager::new();
        mgr.foreground_app_obscuring = true;
        mgr.hover_revealed = false;
        mgr.expanded = false;

        // With another app focused and no drag hover, stays in Peek
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Peek);

        // Dragging a file over the peek/top region magnetically expands to File Shelf
        mgr.file_tray.drag_hovering = true;
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Expanded);

        // Dropping staged items (not obscured) shows Compact stacked-file capsule
        mgr.file_tray.drag_hovering = false;
        mgr.foreground_app_obscuring = false;
        mgr.file_tray.items.push(crate::activity::types::ShelfItem {
            id: 1,
            path: "C:\\temp\\demo.txt".into(),
            name: "demo.txt".into(),
            ext_label: "TXT".into(),
            size_bytes: 128,
            size_label: "128 B".into(),
            is_dir: false,
            pinned: false,
            available: true,
            source_kind: crate::activity::types::ShelfSourceKind::OriginalRef,
            thumb_hash: 42,
            thumb_bgra: None,
            thumb_size: (0, 0),
            added_order: 1,
        });
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Compact, ActivityKind::FileTray, None));
    }

    #[test]
    fn smart_activity_coalescing_priority_and_hover_pause() {
        let cfg = Config::default();
        let mut mgr = ActivityManager::new();
        let t0 = Instant::now();

        // Rapid volume steps coalesce in-place without queueing
        for pct in [40, 44, 48, 52] {
            let mut ev = SmartActivityEvent::simple(
                SysNotifyKind::Volume,
                "volume",
                format!("Volume {}%", pct),
                "Speakers",
            );
            ev.level = Some(pct as f32 / 100.0);
            let out = mgr.push_smart_activity(ev, &cfg, false, false, t0);
            assert!(out.displayed);
        }
        assert!(mgr.notif_queue.is_empty());
        assert_eq!(mgr.notification.as_ref().unwrap().title, "Volume 52%");

        // Incoming toast shows while hovered -> freezes expiry
        let mut toast = SmartActivityEvent::simple(
            SysNotifyKind::AppToast,
            "toast:discord",
            "Sam",
            "Ready to ship?",
        );
        toast.app_id = Some("Discord".into());
        toast.app_name = Some("Discord".into());
        toast.dedup_sig = Some(101);
        mgr.push_smart_activity(toast.clone(), &cfg, false, false, t0);
        mgr.set_notification_hover(true, t0 + Duration::from_secs(2));
        assert!(!mgr.expire_notifications(t0 + Duration::from_secs(20)), "Hovered toast must pause auto-dismiss");

        // Duplicate notification signature within dedup window is dropped
        let dup = mgr.push_smart_activity(toast, &cfg, false, false, t0 + Duration::from_secs(3));
        assert!(!dup.displayed && !dup.queued);

        // Critical LowBattery preempts active toast and restores toast from queue when expired
        let crit = SmartActivityEvent::simple(
            SysNotifyKind::LowBattery,
            "low_battery",
            "Critical Battery · 8%",
            "Plug in charger",
        );
        mgr.push_smart_activity(crit, &cfg, false, false, t0 + Duration::from_secs(4));
        assert_eq!(mgr.notification.as_ref().unwrap().kind, SysNotifyKind::LowBattery);
        assert_eq!(mgr.notif_queue.len(), 1);
        assert!(mgr.expire_notifications(t0 + Duration::from_secs(12)));
        assert_eq!(mgr.notification.as_ref().unwrap().kind, SysNotifyKind::AppToast);
    }

    #[test]
    fn smart_activity_isolation_fullscreen_dnd_and_privacy() {
        let mut cfg = Config::default();
        cfg.auto_hide.enabled = true;
        cfg.smart.notifications.privacy_mode = NotificationPrivacyMode::HideBody;
        let mut mgr = ActivityManager::new();
        mgr.media.active = true;
        mgr.media.clock = crate::modules::media::PlaybackAnchor::fixed(0, 0, true);
        mgr.timer.state = TimerState::Running;
        let t0 = Instant::now();

        // Privacy HideBody masks toast body, Windows DND blocks AppToast
        let mut toast = SmartActivityEvent::simple(
            SysNotifyKind::AppToast,
            "toast:whatsapp",
            "Alice",
            "Secret OTP 123456",
        );
        toast.app_name = Some("WhatsApp".into());
        let dnd_blocked = mgr.push_smart_activity(toast.clone(), &cfg, true, false, t0);
        assert!(!dnd_blocked.displayed);

        // Temporary Focus/media state must remain untouched during and after temporary Volume reveal
        mgr.in_fullscreen_game = true;
        mgr.gaming_hidden = true;
        cfg.smart.fullscreen_policy = FullscreenActivityPolicy::CriticalOnly;
        let blocked_vol = mgr.push_smart_activity(
            SmartActivityEvent::simple(SysNotifyKind::Volume, "volume", "Volume 70%", "Speakers"),
            &cfg,
            false,
            false,
            t0,
        );
        assert!(!blocked_vol.displayed);

        // Critical warning temporarily reveals above fullscreen when CriticalOnly is set, then contracts & hides
        let allowed_crit = mgr.push_smart_activity(
            SmartActivityEvent::simple(SysNotifyKind::LowBattery, "low_battery", "Low Battery 10%", "Plug in"),
            &cfg,
            false,
            false,
            t0,
        );
        assert!(allowed_crit.displayed);
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Notification);
        assert!(mgr.expire_notifications(t0 + Duration::from_secs(6)));
        assert!(mgr.dismissing_notification.is_some());
        mgr.finalize_notification_contraction();
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Hidden);

        // Restoring normal desktop re-evaluates to running Timer + Media split untouched!
        mgr.in_fullscreen_game = false;
        mgr.gaming_hidden = false;
        assert_eq!(mgr.resolve_layout(&cfg), (IslandState::Split, ActivityKind::Timer, Some(ActivityKind::Media)));
        assert!(mgr.media.active && mgr.media.clock.is_playing());
        assert_eq!(mgr.timer.state, TimerState::Running);

        // Test privacy HideBody masking
        cfg.smart.notifications.suppress_during_focus = false;
        mgr.push_smart_activity(toast, &cfg, false, false, t0);
        assert_eq!(mgr.notification.as_ref().unwrap().subtitle, "Notification content hidden");
    }

    #[test]
    fn notification_countdown_pause_resume_contraction_and_interrupt() {
        let mut cfg = Config::default();
        cfg.auto_hide.enabled = true;
        let mut mgr = ActivityManager::new();
        mgr.foreground_app_obscuring = true;
        let t0 = Instant::now();

        let mut ev = SmartActivityEvent::simple(SysNotifyKind::Volume, "vol", "Volume 60%", "Speakers");
        ev.duration_ms_override = Some(2000);
        assert!(mgr.push_smart_activity(ev, &cfg, false, false, t0).displayed);
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Notification);

        // Linear remaining fraction at 500ms and 1000ms
        let f_half = mgr.notification.as_ref().unwrap().remaining_fraction(t0 + Duration::from_millis(1000));
        assert!((f_half - 0.5).abs() < 0.02, "expected ~0.5 linear fraction, got {}", f_half);

        // Hover pause freezes remaining duration, resume continues monotonically from actual remaining ms
        assert!(mgr.set_notification_hover(true, t0 + Duration::from_millis(1000)));
        let paused_frac = mgr.notification.as_ref().unwrap().remaining_fraction(t0 + Duration::from_secs(10));
        assert!((paused_frac - 0.5).abs() < 0.02);
        assert!(!mgr.expire_notifications(t0 + Duration::from_secs(10)));

        assert!(mgr.set_notification_hover(false, t0 + Duration::from_secs(10)));
        assert!(!mgr.expire_notifications(t0 + Duration::from_millis(10_500)));
        assert!(mgr.expire_notifications(t0 + Duration::from_millis(11_100)));
        assert!(mgr.dismissing_notification.is_some());
        // Restores Edge Peek once Liquid Contraction completes
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Peek);
        mgr.finalize_notification_contraction();
        assert_eq!(mgr.resolve_layout(&cfg).0, IslandState::Peek);

        // Interrupting contraction with a new notification clears dismissing snapshot cleanly
        let ev2 = SmartActivityEvent::simple(SysNotifyKind::Brightness, "bri", "Brightness 80%", "Display");
        mgr.push_smart_activity(ev2.clone(), &cfg, false, false, t0 + Duration::from_secs(12));
        assert!(mgr.expire_notifications(t0 + Duration::from_secs(20)));
        assert!(mgr.dismissing_notification.is_some());
        mgr.push_smart_activity(ev2, &cfg, false, false, t0 + Duration::from_secs(20));
        assert!(mgr.dismissing_notification.is_none());
        assert!(mgr.notification.is_some());
    }

    #[test]
    fn hub_keyboard_focus_steps_and_activates_all_tools() {
        use crate::core::config::{HubLayoutMode, ToolId};
        let cfg = Config::default();
        let mut mgr = ActivityManager::new();
        let tools = cfg.hub.enabled_tools();
        assert_eq!(tools.len(), 12);

        mgr.hub.focused_index = Some(0);
        mgr.hub.step_focus(1, 0, HubLayoutMode::Grid, tools.len());
        assert_eq!(mgr.hub.focused_index, Some(1));
        mgr.hub.step_focus(0, 2, HubLayoutMode::Grid, tools.len());
        assert_eq!(mgr.hub.focused_index, Some(9)); // Translator in 4x3 grid
        assert_eq!(mgr.hub.focused_tool(&tools), Some(ToolId::Translator));
    }
}

fn is_transient_control(kind: SysNotifyKind) -> bool {
    matches!(
        kind,
        SysNotifyKind::Volume
            | SysNotifyKind::Brightness
            | SysNotifyKind::Mute
            | SysNotifyKind::MicMute
            | SysNotifyKind::CapsLock
            | SysNotifyKind::NumLock
    )
}
