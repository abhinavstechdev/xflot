use crate::activity::types::SysMonSample;
use crate::bridge::permissions::BridgePermission;
use crate::bridge::protocol::{BridgeRequest, BridgeResponse};
use crate::core::config::{ActivityPriorityBucket, SmartActivitiesConfig};
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_XFLOT_EVENT: u32 = WM_APP + 100;
pub const WM_XFLOT_TRAY: u32 = WM_APP + 101;

#[derive(Debug)]
pub struct BridgeDispatchRequest {
    pub request: BridgeRequest,
    pub reply: mpsc::SyncSender<BridgeResponse>,
}

#[derive(Debug, Clone)]
pub enum BridgeUiAction {
    ToggleEnabled,
    ToggleHttpEnabled,
    GrantWorkspace(String),
    TogglePermission(String, BridgePermission),
    ToggleDestructive(String),
    RevokeClient(String),
    ResetClient(String),
    ResetAllPermissions,
    DisconnectSession(u64),
    ToggleWidgetVisible(String),
    DeleteWidget(String),
    ClearAuditLog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaSourceKind {
    Spotify,
    Chrome,
    Edge,
    Firefox,
    AppleMusic,
    Vlc,
    MediaPlayer,
    #[default]
    Generic,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    /// Media session updated
    MediaUpdated {
        controller_id: u64,
        session_key: String,
        title: String,
        artist: String,
        clock: crate::modules::media::PlaybackAnchor,
        is_live: bool,
        source_app: String,
        source_label: String,
        source_kind: MediaSourceKind,
        source_icon_bgra: Option<Vec<u8>>,
        source_icon_size: (u32, u32),
        session_count: usize,
        session_index: usize,
        can_seek: bool,
        can_prev: bool,
        can_next: bool,
        artwork: Option<Vec<u8>>,
    },
    MediaCleared { controller_id: u64 },
    /// Native playback command was rejected, unsupported, or failed confirmation
    MediaCommandFailed { controller_id: u64 },
    /// Decoded PBGRA thumbnail/icon ready for a staged File Shelf item
    ShelfThumbReady {
        item_id: u64,
        hash: u64,
        bgra: Option<Vec<u8>>,
        size: (u32, u32),
    },
    VolumeUpdated {
        level: f32,
        muted: bool,
    },
    /// Smart Live Activity / Notification Engine event
    SmartActivityTriggered(Box<SmartActivityEvent>),
    /// Cancel/clear an ongoing coalesced progress activity (e.g., cancelled download)
    SmartActivityCancelled {
        coalesce_key: String,
    },
    /// Native Windows notification listener access status updated
    NotificationAccessUpdated(NotificationAccessState),
    /// Asynchronous Quick Translator result
    TranslatorResult(String),
    /// Legacy transient system notification
    SystemNotify {
        kind: SysNotifyKind,
        title: String,
        subtitle: String,
        level: Option<f32>,
    },
    /// System monitor snapshot
    SysMonUpdated(Box<SysMonSample>),
    /// Fullscreen / gaming state changed
    FullscreenChanged(bool),
    /// Clipboard text copied
    ClipboardText(String),
    /// Productivity timer tick / state
    TimerTick,
    /// Config changed from Settings UI
    ConfigUpdated,
    /// Immediate in-memory Config sync from Settings UI (avoids disk read/write latency)
    ApplyConfig(Box<crate::core::config::Config>),
    /// Incoming AI Bridge request from Named Pipe / IPC worker
    BridgeDispatch(Arc<Mutex<Option<BridgeDispatchRequest>>>),
    /// UI control action initiated from Preferences -> AI Bridge
    BridgeUiCommand(BridgeUiAction),
    /// Open Settings window
    OpenSettings,
    /// Remote update lifecycle events (background WinHTTP -> UI thread)
    UpdateCheckCompleted {
        result: Result<crate::installer::updater::UpdateCheckSummary, String>,
        manual: bool,
    },
    UpdateDownloadProgress {
        downloaded: u64,
        total: Option<u64>,
        version_label: String,
    },
    UpdateDownloadCompleted {
        result: Result<crate::installer::updater::DownloadedUpdate, String>,
        install_after: bool,
    },
    TriggerRemoteUpdateCheck {
        manual: bool,
    },
    TriggerRemoteUpdateDownload {
        install_after: bool,
    },
    TriggerRemoteUpdateCancel,
    TriggerRemoteUpdateInstall,
    /// Toggle visibility
    ToggleHidden,
    /// Quit app
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationAccessState {
    NotRequested,
    Allowed,
    DeniedByUser,
    PackageIdentityRequired(String),
    Unsupported(String),
}

impl Default for NotificationAccessState {
    fn default() -> Self {
        Self::NotRequested
    }
}

impl NotificationAccessState {
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::NotRequested => "Not Requested",
            Self::Allowed => "Connected (Allowed)",
            Self::DeniedByUser => "Denied by User",
            Self::PackageIdentityRequired(_) => "Needs App Identity",
            Self::Unsupported(_) => "Unavailable",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SmartActivityEvent {
    pub kind: SysNotifyKind,
    pub coalesce_key: String,
    pub priority_bucket: ActivityPriorityBucket,
    pub title: String,
    pub subtitle: String,
    pub level: Option<f32>,
    pub accent_rgb: Option<[u8; 3]>,
    pub icon_bgra: Option<Vec<u8>>,
    pub icon_size: (u32, u32),
    pub icon_hash: u64,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    pub arrival_time: Option<String>,
    pub source_notif_id: Option<u32>,
    pub launch_target: Option<String>,
    pub duration_ms_override: Option<u64>,
    pub is_ongoing: bool,
    pub is_sensitive: bool,
    pub delta_dir: i8,
    pub state_flag: bool,
    pub dedup_sig: Option<u64>,
}

impl SmartActivityEvent {
    pub fn simple(
        kind: SysNotifyKind,
        coalesce_key: impl Into<String>,
        title: impl Into<String>,
        subtitle: impl Into<String>,
    ) -> Self {
        Self {
            priority_bucket: kind.default_priority(),
            kind,
            coalesce_key: coalesce_key.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            level: None,
            accent_rgb: None,
            icon_bgra: None,
            icon_size: (0, 0),
            icon_hash: 0,
            app_id: None,
            app_name: None,
            arrival_time: None,
            source_notif_id: None,
            launch_target: None,
            duration_ms_override: None,
            is_ongoing: false,
            is_sensitive: false,
            delta_dir: 0,
            state_flag: true,
            dedup_sig: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysNotifyKind {
    Volume,
    Brightness,
    Mute,
    MicMute,
    CapsLock,
    NumLock,
    Battery,
    LowBattery,
    Charging,
    UsbDevice,
    Bluetooth,
    AudioDevice,
    Wifi,
    Ethernet,
    Internet,
    CameraActive,
    MicActive,
    DownloadProgress,
    FileTransfer,
    Network,
    Screenshot,
    AppToast,
    ThermalWarning,
    FocusComplete,
}

impl SysNotifyKind {
    pub fn default_priority(&self) -> ActivityPriorityBucket {
        match self {
            Self::LowBattery | Self::ThermalWarning => ActivityPriorityBucket::CriticalWarning,
            Self::Volume | Self::Brightness | Self::Mute | Self::MicMute | Self::CapsLock | Self::NumLock => {
                ActivityPriorityBucket::DirectControl
            }
            Self::AppToast | Self::FocusComplete | Self::Screenshot => {
                ActivityPriorityBucket::IncomingNotification
            }
            Self::Battery
            | Self::Charging
            | Self::UsbDevice
            | Self::Bluetooth
            | Self::AudioDevice
            | Self::Wifi
            | Self::Ethernet
            | Self::Internet
            | Self::Network
            | Self::CameraActive
            | Self::MicActive => ActivityPriorityBucket::ConnectionPower,
            Self::DownloadProgress | Self::FileTransfer => ActivityPriorityBucket::BackgroundProgress,
        }
    }

    pub fn is_critical(&self) -> bool {
        matches!(self, Self::LowBattery | Self::ThermalWarning)
    }

    pub fn is_enabled_in(&self, cfg: &SmartActivitiesConfig) -> bool {
        let t = &cfg.toggles;
        match self {
            Self::Volume => t.volume,
            Self::Brightness => t.brightness,
            Self::Mute => t.mute,
            Self::MicMute => t.mic_mute,
            Self::CapsLock | Self::NumLock => t.key_locks,
            Self::Battery | Self::Charging => t.battery_charging,
            Self::LowBattery => t.low_battery_warning,
            Self::UsbDevice => t.usb,
            Self::Bluetooth => t.bluetooth,
            Self::AudioDevice => t.audio_device,
            Self::Wifi | Self::Ethernet | Self::Network => t.network,
            Self::Internet => t.internet,
            Self::CameraActive | Self::MicActive => t.camera_mic_privacy,
            Self::DownloadProgress => t.downloads,
            Self::FileTransfer => t.file_transfers,
            Self::Screenshot => t.screenshot,
            Self::AppToast => t.app_notifications && cfg.notifications.enabled,
            Self::ThermalWarning | Self::FocusComplete => true,
        }
    }

    pub fn default_duration_ms(&self, cfg: &SmartActivitiesConfig) -> u64 {
        let d = &cfg.durations;
        match self {
            Self::Volume | Self::Brightness => d.volume_brightness_ms.clamp(800, 8000),
            Self::Mute | Self::MicMute | Self::CapsLock | Self::NumLock => {
                d.mute_locks_ms.clamp(700, 6000)
            }
            Self::Charging | Self::Battery | Self::UsbDevice | Self::Screenshot | Self::FileTransfer => {
                d.charging_usb_ms.clamp(1000, 10000)
            }
            Self::Bluetooth
            | Self::AudioDevice
            | Self::Wifi
            | Self::Ethernet
            | Self::Internet
            | Self::Network
            | Self::CameraActive
            | Self::MicActive
            | Self::DownloadProgress => d.bluetooth_network_ms.clamp(1000, 12000),
            Self::LowBattery | Self::ThermalWarning | Self::AppToast | Self::FocusComplete => {
                d.warnings_notifications_ms.clamp(1500, 15000)
            }
        }
    }
}

#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Mutex<EventBusInner>>,
}

struct EventBusInner {
    queue: VecDeque<AppEvent>,
    hwnd: isize,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(EventBusInner {
                queue: VecDeque::with_capacity(32),
                hwnd: 0,
            })),
        }
    }

    pub fn attach_hwnd(&self, hwnd: HWND) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.hwnd = hwnd.0 as isize;
        }
    }

    pub fn push(&self, ev: AppEvent) {
        let hwnd_val = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            guard.queue.push_back(ev);
            guard.hwnd
        };
        if hwnd_val != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_val as *mut _),
                    WM_XFLOT_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn drain(&self) -> Vec<AppEvent> {
        let Ok(mut guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard.queue.drain(..).collect()
    }
}
