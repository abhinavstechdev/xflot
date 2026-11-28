use crate::core::config::NotificationsConfig;
use crate::core::events::{AppEvent, EventBus, NotificationAccessState, SmartActivityEvent, SysNotifyKind};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::core::{w, HRESULT, Interface};
use windows::Foundation::{AsyncStatus, IAsyncOperation, Size, TypedEventHandler};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamWithContentType};
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{
    KnownNotificationBindings, NotificationKinds, UserNotification,
    UserNotificationChangedEventArgs, UserNotificationChangedKind,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::{
    SHCreateMemStream, SHQueryUserNotificationState, ShellExecuteW, QUNS_PRESENTATION_MODE,
    QUNS_QUIET_TIME,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const APPMODEL_ERROR_NO_PACKAGE_HR: u32 = 0x8007_3D54;

#[derive(Clone)]
enum NotifCmd {
    RequestAccess,
    SyncNow,
    Dismiss(u32),
    UpdateConfig(NotificationsConfig),
    Shutdown,
}

pub struct WindowsNotificationsEngine {
    tx: std::sync::mpsc::Sender<NotifCmd>,
    state: Arc<Mutex<NotificationAccessState>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl WindowsNotificationsEngine {
    pub fn start(bus: EventBus, cfg: NotificationsConfig) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<NotifCmd>();
        let state = Arc::new(Mutex::new(NotificationAccessState::NotRequested));
        let stop = Arc::new(AtomicBool::new(false));
        let state_bg = state.clone();
        let stop_bg = stop.clone();
        let tx_sync = Arc::new(Mutex::new(tx.clone()));

        let worker = std::thread::Builder::new()
            .name("xflot-win-notif".to_string())
            .spawn(move || {
                run_notif_worker(bus, cfg, rx, tx_sync, state_bg, stop_bg);
            })
            .ok();

        Self {
            tx,
            state,
            stop,
            worker,
        }
    }

    pub fn access_state(&self) -> NotificationAccessState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(NotificationAccessState::NotRequested)
    }

    pub fn request_access(&self) {
        let _ = self.tx.send(NotifCmd::RequestAccess);
    }

    pub fn sync_now(&self) {
        let _ = self.tx.send(NotifCmd::SyncNow);
    }

    pub fn dismiss_notification(&self, id: u32) {
        let _ = self.tx.send(NotifCmd::Dismiss(id));
    }

    pub fn update_config(&self, cfg: NotificationsConfig) {
        let _ = self.tx.send(NotifCmd::UpdateConfig(cfg));
    }
}

impl Drop for WindowsNotificationsEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.send(NotifCmd::Shutdown);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

/// Checks whether Windows Focus Assist / Presentation Mode / Do Not Disturb is active.
pub fn is_windows_dnd_active() -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_QUIET_TIME || state == QUNS_PRESENTATION_MODE {
                return true;
            }
        }
        // Check Windows global toast setting (`NOC_GLOBAL_SETTING_TOASTS_ENABLED == 0`)
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok()
        {
            let mut val: u32 = 1;
            let mut size = std::mem::size_of::<u32>() as u32;
            let mut ty = REG_VALUE_TYPE::default();
            let ok = RegQueryValueExW(
                hkey,
                w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"),
                None,
                Some(&mut ty),
                Some(&mut val as *mut u32 as *mut u8),
                Some(&mut size),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            if ok && val == 0 {
                return true;
            }
        }
    }
    false
}

/// Safely launches an app via shell AppsFolder or file path when the user clicks "Open".
pub fn launch_notification_target(aumid: Option<&str>, target: Option<&str>) {
    let raw = if let Some(t) = target.filter(|s| !s.trim().is_empty()) {
        t.to_string()
    } else if let Some(id) = aumid.filter(|s| !s.trim().is_empty()) {
        format!("shell:AppsFolder\\{}", id.trim())
    } else {
        return;
    };
    let wide: Vec<u16> = raw.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

fn classify_hr_access_error(hr: HRESULT) -> NotificationAccessState {
    let code = hr.0 as u32;
    if code == APPMODEL_ERROR_NO_PACKAGE_HR {
        NotificationAccessState::PackageIdentityRequired(
            "Unpackaged Win32 mode: Windows UserNotificationListener requires package identity (sparse MSIX).".to_string(),
        )
    } else if code == 0x8007_0005 {
        NotificationAccessState::DeniedByUser
    } else {
        NotificationAccessState::Unsupported(format!(
            "Windows Notification Listener unavailable (0x{:08X})",
            code
        ))
    }
}

fn run_notif_worker(
    bus: EventBus,
    mut cfg: NotificationsConfig,
    rx: std::sync::mpsc::Receiver<NotifCmd>,
    tx_sync: Arc<Mutex<std::sync::mpsc::Sender<NotifCmd>>>,
    shared_state: Arc<Mutex<NotificationAccessState>>,
    stop: Arc<AtomicBool>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let listener = match UserNotificationListener::Current() {
        Ok(l) => Some(l),
        Err(e) => {
            let st = classify_hr_access_error(e.code());
            publish_access_state(&bus, &shared_state, st);
            None
        }
    };

    let mut seen_ids: HashSet<u32> = HashSet::new();
    let mut changed_token = None;
    let mut subscribed = false;

    if let Some(ref l) = listener {
        match l.GetAccessStatus() {
            Ok(UserNotificationListenerAccessStatus::Allowed) => {
                publish_access_state(&bus, &shared_state, NotificationAccessState::Allowed);
                if cfg.enabled {
                    changed_token = subscribe_listener(l, tx_sync.clone());
                    subscribed = changed_token.is_some();
                    seed_existing_ids(l, &mut seen_ids);
                }
            }
            Ok(UserNotificationListenerAccessStatus::Denied) => {
                publish_access_state(&bus, &shared_state, NotificationAccessState::DeniedByUser);
            }
            Ok(_) => {
                if cfg.access_requested && cfg.enabled {
                    if let Ok(op) = l.RequestAccessAsync() {
                        if let Some(res) = await_async(&op, Duration::from_millis(1500)) {
                            match res {
                                UserNotificationListenerAccessStatus::Allowed => {
                                    publish_access_state(
                                        &bus,
                                        &shared_state,
                                        NotificationAccessState::Allowed,
                                    );
                                    changed_token = subscribe_listener(l, tx_sync.clone());
                                    subscribed = changed_token.is_some();
                                    seed_existing_ids(l, &mut seen_ids);
                                }
                                UserNotificationListenerAccessStatus::Denied => {
                                    publish_access_state(
                                        &bus,
                                        &shared_state,
                                        NotificationAccessState::DeniedByUser,
                                    );
                                }
                                _ => {
                                    publish_access_state(
                                        &bus,
                                        &shared_state,
                                        NotificationAccessState::NotRequested,
                                    );
                                }
                            }
                        }
                    }
                } else {
                    publish_access_state(&bus, &shared_state, NotificationAccessState::NotRequested);
                }
            }
            Err(e) => {
                publish_access_state(&bus, &shared_state, classify_hr_access_error(e.code()));
            }
        }
    }

    while !stop.load(Ordering::Relaxed) {
        let Ok(cmd) = rx.recv() else {
            break;
        };
        match cmd {
            NotifCmd::Shutdown => break,
            NotifCmd::RequestAccess => {
                let Some(ref l) = listener else {
                    let st = NotificationAccessState::PackageIdentityRequired(
                        "Package identity required for UserNotificationListener on Windows.".to_string(),
                    );
                    publish_access_state(&bus, &shared_state, st);
                    continue;
                };
                match l.RequestAccessAsync() {
                    Ok(op) => match await_async(&op, Duration::from_millis(4000)) {
                        Some(UserNotificationListenerAccessStatus::Allowed) => {
                            publish_access_state(
                                &bus,
                                &shared_state,
                                NotificationAccessState::Allowed,
                            );
                            if !subscribed && cfg.enabled {
                                changed_token = subscribe_listener(l, tx_sync.clone());
                                subscribed = changed_token.is_some();
                                seed_existing_ids(l, &mut seen_ids);
                            }
                        }
                        Some(UserNotificationListenerAccessStatus::Denied) => {
                            publish_access_state(
                                &bus,
                                &shared_state,
                                NotificationAccessState::DeniedByUser,
                            );
                        }
                        _ => {
                            if let Err(e) = l.GetAccessStatus() {
                                publish_access_state(
                                    &bus,
                                    &shared_state,
                                    classify_hr_access_error(e.code()),
                                );
                            }
                        }
                    },
                    Err(e) => {
                        publish_access_state(
                            &bus,
                            &shared_state,
                            classify_hr_access_error(e.code()),
                        );
                    }
                }
            }
            NotifCmd::SyncNow => {
                if cfg.enabled {
                    if let Some(ref l) = listener {
                        if matches!(
                            l.GetAccessStatus(),
                            Ok(UserNotificationListenerAccessStatus::Allowed)
                        ) {
                            pull_and_emit_new(l, &cfg, &bus, &mut seen_ids);
                        }
                    }
                }
            }
            NotifCmd::Dismiss(id) => {
                seen_ids.remove(&id);
                if let Some(ref l) = listener {
                    let _ = l.RemoveNotification(id);
                }
            }
            NotifCmd::UpdateConfig(new_cfg) => {
                cfg = new_cfg;
                if let Some(ref l) = listener {
                    if cfg.enabled
                        && !subscribed
                        && matches!(
                            l.GetAccessStatus(),
                            Ok(UserNotificationListenerAccessStatus::Allowed)
                        )
                    {
                        changed_token = subscribe_listener(l, tx_sync.clone());
                        subscribed = changed_token.is_some();
                        seed_existing_ids(l, &mut seen_ids);
                    } else if !cfg.enabled && subscribed {
                        if let Some(tok) = changed_token.take() {
                            let _ = l.RemoveNotificationChanged(tok);
                        }
                        subscribed = false;
                    }
                }
            }
        }
    }

    if let (Some(ref l), Some(tok)) = (&listener, changed_token) {
        let _ = l.RemoveNotificationChanged(tok);
    }
    unsafe {
        CoUninitialize();
    }
}

fn publish_access_state(
    bus: &EventBus,
    shared: &Arc<Mutex<NotificationAccessState>>,
    st: NotificationAccessState,
) {
    if let Ok(mut g) = shared.lock() {
        *g = st.clone();
    }
    bus.push(AppEvent::NotificationAccessUpdated(st));
}

fn subscribe_listener(
    listener: &UserNotificationListener,
    tx_sync: Arc<Mutex<std::sync::mpsc::Sender<NotifCmd>>>,
) -> Option<windows::Foundation::EventRegistrationToken> {
    let handler: TypedEventHandler<UserNotificationListener, UserNotificationChangedEventArgs> =
        TypedEventHandler::new(
            move |_sender: &Option<UserNotificationListener>,
                  args: &Option<UserNotificationChangedEventArgs>| {
                let wake = args
                    .as_ref()
                    .and_then(|a| a.ChangeKind().ok())
                    .map(|k| k == UserNotificationChangedKind::Added)
                    .unwrap_or(true);
                if wake {
                    if let Ok(tx) = tx_sync.lock() {
                        let _ = tx.send(NotifCmd::SyncNow);
                    }
                }
                Ok(())
            },
        );
    listener.NotificationChanged(&handler).ok()
}

fn seed_existing_ids(listener: &UserNotificationListener, seen_ids: &mut HashSet<u32>) {
    let Ok(op) = listener.GetNotificationsAsync(NotificationKinds::Toast) else {
        return;
    };
    let Some(list) = await_async(&op, Duration::from_millis(800)) else {
        return;
    };
    let count = list.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(n) = list.GetAt(i) {
            if let Ok(id) = n.Id() {
                seen_ids.insert(id);
            }
        }
    }
}

fn pull_and_emit_new(
    listener: &UserNotificationListener,
    cfg: &NotificationsConfig,
    bus: &EventBus,
    seen_ids: &mut HashSet<u32>,
) {
    let Ok(op) = listener.GetNotificationsAsync(NotificationKinds::Toast) else {
        return;
    };
    let Some(list) = await_async(&op, Duration::from_millis(900)) else {
        return;
    };
    let count = list.Size().unwrap_or(0);
    let mut active_ids = HashSet::with_capacity(count as usize);
    for i in 0..count {
        let Ok(un) = list.GetAt(i) else { continue; };
        let Ok(id) = un.Id() else { continue; };
        active_ids.insert(id);
        if seen_ids.contains(&id) {
            continue;
        }
        seen_ids.insert(id);
        if let Some(ev) = convert_user_notification(&un, cfg) {
            bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
        }
    }
    seen_ids.retain(|id| active_ids.contains(id));
}

fn convert_user_notification(un: &UserNotification, cfg: &NotificationsConfig) -> Option<SmartActivityEvent> {
    let id = un.Id().ok()?;
    let app_info = un.AppInfo().ok()?;
    let app_id = app_info
        .AppUserModelId()
        .map(|h| h.to_string())
        .unwrap_or_default();
    let app_name = app_info
        .DisplayInfo()
        .and_then(|d| d.DisplayName())
        .map(|h| h.to_string())
        .unwrap_or_else(|_| "Application".to_string());

    if !cfg.is_app_allowed(&app_id, &app_name) {
        return None;
    }

    let notif = un.Notification().ok()?;
    let visual = notif.Visual().ok()?;
    let binding_name = KnownNotificationBindings::ToastGeneric().ok()?;
    let binding = visual.GetBinding(&binding_name).ok()?;
    let texts = binding.GetTextElements().ok()?;
    let n_txt = texts.Size().unwrap_or(0);
    let mut lines: Vec<String> = Vec::new();
    for idx in 0..n_txt {
        if let Ok(el) = texts.GetAt(idx) {
            if let Ok(t) = el.Text() {
                let s = t.to_string().trim().to_string();
                if !s.is_empty() {
                    lines.push(s);
                }
            }
        }
    }

    let raw_title = lines.first().cloned().unwrap_or_else(|| app_name.clone());
    let raw_body = if lines.len() > 1 {
        lines[1..].join(" · ")
    } else {
        app_name.clone()
    };

    let (icon_bgra, icon_size, icon_hash) = unsafe { decode_app_logo_48(&app_info, &app_id) };

    let mut hasher = DefaultHasher::new();
    app_id.hash(&mut hasher);
    raw_title.hash(&mut hasher);
    raw_body.hash(&mut hasher);
    let dedup_sig = Some(hasher.finish());

    let group_key = if cfg.grouping_by_app {
        if !app_id.is_empty() {
            format!("toast:{}", app_id.to_ascii_lowercase())
        } else {
            format!("toast:{}", app_name.to_ascii_lowercase())
        }
    } else {
        format!("toast:{}:{}", app_id, id)
    };

    let arrival = format_local_clock_now();
    let mut ev = SmartActivityEvent::simple(
        SysNotifyKind::AppToast,
        group_key,
        raw_title,
        raw_body,
    );
    ev.app_id = Some(app_id);
    ev.app_name = Some(app_name);
    ev.arrival_time = Some(arrival);
    ev.source_notif_id = Some(id);
    ev.icon_bgra = icon_bgra;
    ev.icon_size = icon_size;
    ev.icon_hash = icon_hash;
    ev.is_sensitive = true;
    ev.dedup_sig = dedup_sig;
    Some(ev)
}

unsafe fn decode_app_logo_48(
    app_info: &windows::ApplicationModel::AppInfo,
    app_id: &str,
) -> (Option<Vec<u8>>, (u32, u32), u64) {
    let Ok(disp) = app_info.DisplayInfo() else {
        return (None, (0, 0), 0);
    };
    let Ok(logo_op) = disp.GetLogo(Size { Width: 48.0, Height: 48.0 }) else {
        return (None, (0, 0), 0);
    };
    let Ok(open_op) = logo_op.OpenReadAsync() else {
        return (None, (0, 0), 0);
    };
    let Some(stream): Option<IRandomAccessStreamWithContentType> =
        await_async(&open_op, Duration::from_millis(250)) else {
        return (None, (0, 0), 0);
    };
    let size = stream.Size().unwrap_or(0);
    if size == 0 || size > 1024 * 1024 {
        return (None, (0, 0), 0);
    }
    let Ok(input) = stream.GetInputStreamAt(0) else {
        return (None, (0, 0), 0);
    };
    let Ok(reader) = DataReader::CreateDataReader(&input) else {
        return (None, (0, 0), 0);
    };
    let Ok(load_op) = reader.LoadAsync(size as u32) else {
        return (None, (0, 0), 0);
    };
    let load_op_typed: Option<IAsyncOperation<u32>> = load_op.cast().ok();
    let Some(loaded) = load_op_typed.and_then(|o| await_async(&o, Duration::from_millis(250))) else {
        return (None, (0, 0), 0);
    };
    let mut raw = vec![0u8; loaded as usize];
    if reader.ReadBytes(&mut raw).is_err() {
        return (None, (0, 0), 0);
    }
    let Some(mem) = SHCreateMemStream(Some(&raw)) else {
        return (None, (0, 0), 0);
    };
    let Ok(wic): windows::core::Result<IWICImagingFactory> =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) else {
        return (None, (0, 0), 0);
    };
    let Ok(dec) = wic.CreateDecoderFromStream(&mem, std::ptr::null(), WICDecodeMetadataCacheOnDemand) else {
        return (None, (0, 0), 0);
    };
    let Ok(frame) = dec.GetFrame(0) else {
        return (None, (0, 0), 0);
    };
    let Ok(scaler) = wic.CreateBitmapScaler() else {
        return (None, (0, 0), 0);
    };
    if scaler
        .Initialize(&frame, 36, 36, WICBitmapInterpolationModeFant)
        .is_err()
    {
        return (None, (0, 0), 0);
    }
    let Ok(conv) = wic.CreateFormatConverter() else {
        return (None, (0, 0), 0);
    };
    if conv
        .Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )
        .is_err()
    {
        return (None, (0, 0), 0);
    }
    let mut pbgra = vec![0u8; 36 * 36 * 4];
    if conv
        .CopyPixels(std::ptr::null(), 36 * 4, &mut pbgra)
        .is_err()
    {
        return (None, (0, 0), 0);
    }
    let mut h = DefaultHasher::new();
    app_id.hash(&mut h);
    (Some(pbgra), (36, 36), h.finish().max(1))
}

fn await_async<T: windows::core::RuntimeType + Clone>(
    op: &IAsyncOperation<T>,
    timeout: Duration,
) -> Option<T> {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        match op.Status() {
            Ok(AsyncStatus::Completed) => return op.GetResults().ok(),
            Ok(AsyncStatus::Error) | Ok(AsyncStatus::Canceled) => return None,
            Ok(AsyncStatus::Started) => std::thread::sleep(Duration::from_millis(12)),
            _ => return None,
        }
    }
    None
}

pub fn format_local_clock_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Win32 GetLocalTime gives exact user timezone HH:MM cleanly
    unsafe {
        let st = windows::Win32::System::SystemInformation::GetLocalTime();
        let _ = secs;
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::NotificationsConfig;

    #[test]
    fn notification_filter_allowlist_and_blocklist_work() {
        let mut cfg = NotificationsConfig::default();
        assert!(cfg.is_app_allowed("WhatsAppDesktop", "WhatsApp"));

        cfg.blocklist = vec!["discord".into()];
        assert!(!cfg.is_app_allowed("com.squirrel.Discord.Discord", "Discord"));
        assert!(cfg.is_app_allowed("WhatsAppDesktop", "WhatsApp"));

        cfg.allowlist = vec!["whatsapp".into(), "outlook".into()];
        assert!(cfg.is_app_allowed("WhatsAppDesktop", "WhatsApp"));
        assert!(!cfg.is_app_allowed("Telegram.TelegramDesktop", "Telegram"));
    }

    #[test]
    fn hr_no_package_maps_to_honest_package_identity_required() {
        let st = classify_hr_access_error(HRESULT(APPMODEL_ERROR_NO_PACKAGE_HR as i32));
        assert!(matches!(st, NotificationAccessState::PackageIdentityRequired(_)));
        assert_eq!(st.short_label(), "Needs App Identity");
    }
}
