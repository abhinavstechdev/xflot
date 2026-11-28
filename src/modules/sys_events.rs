use crate::core::config::SmartActivitiesConfig;
use crate::core::events::{AppEvent, EventBus, SmartActivityEvent, SysNotifyKind};
use crate::modules::file_shelf::format_size;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use windows::core::{implement, w, PCWSTR, PWSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, TRUE, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eCapture, eMultimedia, eRender, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE,
};
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, GetAdaptersAddresses, GetNetworkConnectivityHint,
    NotifyNetworkConnectivityHintChange, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::Networking::WinSock::{
    AF_UNSPEC, NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityLevelHintConstrainedInternetAccess,
    NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintLocalAccess,
    NetworkConnectivityLevelHintNone,
};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_SIZE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::System::DataExchange::{
    CloseClipboard, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
};
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL, VK_NUMLOCK};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_IEEE80211: u32 = 71;

#[derive(Default)]
struct SharedAudioState {
    last_render_vol: f32,
    last_render_muted: bool,
    last_capture_muted: bool,
    render_enabled: bool,
    mute_enabled: bool,
    mic_mute_enabled: bool,
    audio_dev_enabled: bool,
    pending_rebind_render: bool,
    pending_rebind_capture: bool,
    pending_device_name: Option<String>,
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    bus: EventBus,
    shared: Arc<Mutex<SharedAudioState>>,
    is_capture: bool,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if pnotify.is_null() {
            return Ok(());
        }
        unsafe {
            let data = &*pnotify;
            let muted = data.bMuted.as_bool();
            let vol = data.fMasterVolume.clamp(0.0, 1.0);
            let Ok(mut st) = self.shared.lock() else {
                return Ok(());
            };
            if self.is_capture {
                let changed = muted != st.last_capture_muted;
                st.last_capture_muted = muted;
                if changed && st.mic_mute_enabled {
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::MicMute,
                        "mic_mute",
                        if muted { "Microphone Muted" } else { "Microphone Unmuted" },
                        if muted { "Capture input silenced" } else { "Capture input active" },
                    );
                    ev.state_flag = !muted;
                    self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                }
                return Ok(());
            }

            let prev_muted = st.last_render_muted;
            let prev_vol = st.last_render_vol;
            st.last_render_muted = muted;
            st.last_render_vol = vol;

            self.bus.push(AppEvent::VolumeUpdated { level: vol, muted });

            let pct = (vol * 100.0).round() as u32;
            if muted != prev_muted {
                if st.mute_enabled {
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::Mute,
                        "mute",
                        if muted { "Audio Muted".to_string() } else { format!("Audio Unmuted · {}%", pct) },
                        if muted { "System output muted" } else { "System output restored" },
                    );
                    ev.level = Some(if muted { 0.0 } else { vol });
                    ev.state_flag = !muted;
                    self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                }
            } else if st.render_enabled {
                let delta_dir = if vol > prev_vol + 0.002 {
                    1
                } else if vol < prev_vol - 0.002 {
                    -1
                } else {
                    0
                };
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::Volume,
                    "volume",
                    format!("Volume {}%", pct),
                    "System audio output",
                );
                ev.level = Some(if muted { 0.0 } else { vol });
                ev.delta_dir = delta_dir;
                ev.state_flag = !muted;
                self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct EndpointNotifClient {
    bus: EventBus,
    shared: Arc<Mutex<SharedAudioState>>,
}

impl IMMNotificationClient_Impl for EndpointNotifClient_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        if role != eMultimedia {
            return Ok(());
        }
        if let Ok(mut st) = self.shared.lock() {
            if flow == eRender {
                st.pending_rebind_render = true;
                if st.audio_dev_enabled && !pwstrdefaultdeviceid.0.is_null() {
                    let dev_name = unsafe { query_endpoint_friendly_name(*pwstrdefaultdeviceid) }
                        .unwrap_or_else(|| "Default Output".to_string());
                    st.pending_device_name = Some(dev_name.clone());
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::AudioDevice,
                        "audio_device",
                        "Audio Output Changed",
                        dev_name,
                    );
                    ev.state_flag = true;
                    self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                }
            } else if flow == eCapture {
                st.pending_rebind_capture = true;
            }
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

struct NetCallbackCtx {
    bus: EventBus,
    snapshot: Mutex<NetSnapshot>,
    enabled_net: AtomicBool,
    enabled_inet: AtomicBool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NetSnapshot {
    wifi_connected: bool,
    wifi_name: String,
    eth_connected: bool,
    internet_ok: bool,
}

pub struct SystemEventsMonitor {
    bus: EventBus,
    shared_audio: Arc<Mutex<SharedAudioState>>,
    enumerator: Option<IMMDeviceEnumerator>,
    _notif_client: Option<IMMNotificationClient>,
    render_ep: Option<IAudioEndpointVolume>,
    render_cb: Option<IAudioEndpointVolumeCallback>,
    capture_ep: Option<IAudioEndpointVolume>,
    capture_cb: Option<IAudioEndpointVolumeCallback>,
    last_caps: bool,
    last_num: bool,
    last_ac_online: Option<bool>,
    last_charging: Option<bool>,
    last_bat_pct: Option<u8>,
    low_warned: bool,
    crit_warned: bool,
    last_brightness: Option<u8>,
    bt_connected: HashMap<u64, String>,
    net_handle: Option<HANDLE>,
    net_ctx: Option<Box<NetCallbackCtx>>,
    last_self_clip_at: Option<Instant>,
    watcher_stop: Option<HANDLE>,
    watcher_thread: Option<std::thread::JoinHandle<()>>,
    watcher_privacy_on: bool,
    watcher_dl_on: bool,
    watcher_shot_on: bool,
}

impl SystemEventsMonitor {
    pub fn new(bus: EventBus, smart_cfg: &SmartActivitiesConfig) -> Self {
        let shared_audio = Arc::new(Mutex::new(SharedAudioState {
            render_enabled: smart_cfg.toggles.volume,
            mute_enabled: smart_cfg.toggles.mute,
            mic_mute_enabled: smart_cfg.toggles.mic_mute,
            audio_dev_enabled: smart_cfg.toggles.audio_device,
            ..Default::default()
        }));

        let enumerator: Option<IMMDeviceEnumerator> = unsafe {
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok()
        };
        let notif_client: Option<IMMNotificationClient> = enumerator.as_ref().and_then(|en| {
            let client: IMMNotificationClient = EndpointNotifClient {
                bus: bus.clone(),
                shared: shared_audio.clone(),
            }
            .into();
            if unsafe { en.RegisterEndpointNotificationCallback(&client) }.is_ok() {
                Some(client)
            } else {
                None
            }
        });

        let (render_ep, render_cb) =
            bind_audio_endpoint(enumerator.as_ref(), eRender, &bus, &shared_audio);
        let (capture_ep, capture_cb) =
            bind_audio_endpoint(enumerator.as_ref(), eCapture, &bus, &shared_audio);

        let last_caps = is_key_toggled(VK_CAPITAL.0 as i32);
        let last_num = is_key_toggled(VK_NUMLOCK.0 as i32);
        let (pct, _, chg, ac_online, _, _) = crate::modules::sysmon::read_power_status();
        let bt_connected = enumerate_connected_bluetooth();
        let net_snap = sample_network_snapshot();

        let net_ctx = Box::new(NetCallbackCtx {
            bus: bus.clone(),
            snapshot: Mutex::new(net_snap),
            enabled_net: AtomicBool::new(smart_cfg.toggles.network),
            enabled_inet: AtomicBool::new(smart_cfg.toggles.internet),
        });
        let mut net_handle_raw = HANDLE::default();
        let net_handle = unsafe {
            let ctx_ptr: *const NetCallbackCtx = &*net_ctx;
            let err = NotifyNetworkConnectivityHintChange(
                Some(network_hint_callback),
                Some(ctx_ptr as *const c_void),
                false,
                &mut net_handle_raw,
            );
            if err == WIN32_ERROR(0) && !net_handle_raw.is_invalid() {
                Some(net_handle_raw)
            } else {
                None
            }
        };

        let mut mon = Self {
            bus,
            shared_audio,
            enumerator,
            _notif_client: notif_client,
            render_ep,
            render_cb,
            capture_ep,
            capture_cb,
            last_caps,
            last_num,
            last_ac_online: Some(ac_online),
            last_charging: Some(chg),
            last_bat_pct: pct,
            low_warned: pct.map(|p| p as u32 <= smart_cfg.durations.low_battery_threshold_pct).unwrap_or(false),
            crit_warned: pct.map(|p| p as u32 <= smart_cfg.durations.critical_battery_threshold_pct).unwrap_or(false),
            last_brightness: None,
            bt_connected,
            net_handle,
            net_ctx: Some(net_ctx),
            last_self_clip_at: None,
            watcher_stop: None,
            watcher_thread: None,
            watcher_privacy_on: false,
            watcher_dl_on: false,
            watcher_shot_on: false,
        };
        mon.sync_background_watchers(smart_cfg);
        mon
    }

    pub fn update_config(&mut self, smart_cfg: &SmartActivitiesConfig) {
        if let Ok(mut st) = self.shared_audio.lock() {
            st.render_enabled = smart_cfg.toggles.volume;
            st.mute_enabled = smart_cfg.toggles.mute;
            st.mic_mute_enabled = smart_cfg.toggles.mic_mute;
            st.audio_dev_enabled = smart_cfg.toggles.audio_device;
        }
        if let Some(ref nc) = self.net_ctx {
            nc.enabled_net.store(smart_cfg.toggles.network, Ordering::Relaxed);
            nc.enabled_inet.store(smart_cfg.toggles.internet, Ordering::Relaxed);
        }
        self.sync_background_watchers(smart_cfg);
    }

    pub fn note_self_clipboard_write(&mut self) {
        self.last_self_clip_at = Some(Instant::now());
    }

    pub fn on_brightness_changed(&mut self, pct: u8, smart_cfg: &SmartActivitiesConfig) {
        if !smart_cfg.toggles.brightness {
            self.last_brightness = Some(pct);
            return;
        }
        let delta_dir = match self.last_brightness {
            Some(prev) if pct > prev => 1,
            Some(prev) if pct < prev => -1,
            Some(_) => return,
            None => 0,
        };
        self.last_brightness = Some(pct);
        let mut ev = SmartActivityEvent::simple(
            SysNotifyKind::Brightness,
            "brightness",
            format!("Brightness {}%", pct),
            "Display luminance",
        );
        ev.level = Some((pct as f32 / 100.0).clamp(0.0, 1.0));
        ev.delta_dir = delta_dir;
        self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
    }

    pub fn on_power_status_changed(&mut self, smart_cfg: &SmartActivitiesConfig) {
        let (pct_opt, _status, charging, ac_online, _life, saver) =
            crate::modules::sysmon::read_power_status();
        let pct_f = pct_opt.map(|p| (p as f32 / 100.0).clamp(0.0, 1.0));

        if let Some(prev_ac) = self.last_ac_online {
            if ac_online != prev_ac && smart_cfg.toggles.battery_charging {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::Charging,
                    "power_source",
                    if ac_online { "Charger Connected" } else { "On Battery Power" },
                    if let Some(p) = pct_opt {
                        if charging {
                            format!("{}% · Charging", p)
                        } else if saver {
                            format!("{}% · Energy Saver", p)
                        } else {
                            format!("{}% remaining", p)
                        }
                    } else {
                        "AC adapter changed".to_string()
                    },
                );
                ev.level = pct_f;
                ev.state_flag = ac_online;
                self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        } else if let Some(prev_chg) = self.last_charging {
            if charging != prev_chg && smart_cfg.toggles.battery_charging {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::Charging,
                    "power_source",
                    if charging { "Battery Charging" } else { "Discharging" },
                    format!("{}% battery", pct_opt.unwrap_or(0)),
                );
                ev.level = pct_f;
                ev.state_flag = charging;
                self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        }

        // Low & Critical battery warnings (crossed threshold on discharge, reset on AC/charge recovery)
        if let Some(pct) = pct_opt {
            let low_thr = smart_cfg.durations.low_battery_threshold_pct.clamp(5, 40) as u8;
            let crit_thr = smart_cfg
                .durations
                .critical_battery_threshold_pct
                .clamp(2, low_thr.saturating_sub(2).max(2) as u32) as u8;
            if ac_online || charging || pct > low_thr + 3 {
                self.low_warned = false;
                self.crit_warned = false;
            } else if smart_cfg.toggles.low_battery_warning {
                if pct <= crit_thr && !self.crit_warned {
                    self.crit_warned = true;
                    self.low_warned = true;
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::LowBattery,
                        "low_battery",
                        format!("Critical Battery · {}%", pct),
                        "Connect charger soon",
                    );
                    ev.level = pct_f;
                    self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                } else if pct <= low_thr && !self.low_warned {
                    self.low_warned = true;
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::LowBattery,
                        "low_battery",
                        format!("Low Battery · {}%", pct),
                        if saver { "Energy Saver enabled" } else { "Battery running low" },
                    );
                    ev.level = pct_f;
                    self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                }
            }
        }

        self.last_ac_online = Some(ac_online);
        self.last_charging = Some(charging);
        self.last_bat_pct = pct_opt;
    }

    pub fn on_device_changed(
        &mut self,
        arrived: bool,
        is_bt: bool,
        label: String,
        smart_cfg: &SmartActivitiesConfig,
    ) {
        if is_bt || smart_cfg.toggles.bluetooth {
            let new_map = enumerate_connected_bluetooth();
            let mut emitted_bt = false;
            for (addr, name) in &new_map {
                if !self.bt_connected.contains_key(addr) {
                    emitted_bt = true;
                    if smart_cfg.toggles.bluetooth {
                        let mut ev = SmartActivityEvent::simple(
                            SysNotifyKind::Bluetooth,
                            format!("bt:{:x}", addr),
                            "Bluetooth Connected",
                            name.clone(),
                        );
                        ev.state_flag = true;
                        self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                    }
                }
            }
            for (addr, name) in &self.bt_connected {
                if !new_map.contains_key(addr) {
                    emitted_bt = true;
                    if smart_cfg.toggles.bluetooth {
                        let mut ev = SmartActivityEvent::simple(
                            SysNotifyKind::Bluetooth,
                            format!("bt:{:x}", addr),
                            "Bluetooth Disconnected",
                            name.clone(),
                        );
                        ev.state_flag = false;
                        self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                    }
                }
            }
            self.bt_connected = new_map;
            if is_bt {
                if !emitted_bt && smart_cfg.toggles.bluetooth {
                    let mut ev = SmartActivityEvent::simple(
                        SysNotifyKind::Bluetooth,
                        "bt:generic",
                        if arrived { "Bluetooth Connected" } else { "Bluetooth Disconnected" },
                        if label.is_empty() { "Bluetooth accessory".to_string() } else { label },
                    );
                    ev.state_flag = arrived;
                    self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                }
                return;
            }
        }

        if smart_cfg.toggles.usb {
            let sub = if label.is_empty() {
                "External hardware interface".to_string()
            } else {
                label
            };
            let mut ev = SmartActivityEvent::simple(
                SysNotifyKind::UsbDevice,
                format!("usb:{}", sub),
                if arrived { "USB Device Connected" } else { "USB Device Removed" },
                sub,
            );
            ev.state_flag = arrived;
            self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
        }
    }

    pub fn on_clipboard_updated(&mut self, smart_cfg: &SmartActivitiesConfig) {
        if !smart_cfg.toggles.screenshot {
            return;
        }
        if let Some(t) = self.last_self_clip_at {
            if t.elapsed() < Duration::from_millis(650) {
                return;
            }
        }
        unsafe {
            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            let has_img = IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok()
                || (png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok());
            if !has_img {
                return;
            }
            // Brief verification via OpenClipboard so transient empty image offers are skipped cleanly
            if OpenClipboard(None).is_ok() {
                let _ = CloseClipboard();
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::Screenshot,
                    "screenshot",
                    "Screenshot Captured",
                    "Copied to clipboard",
                );
                ev.state_flag = true;
                self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        }
    }

    pub fn poll_lightweight_locks(&mut self, smart_cfg: &SmartActivitiesConfig) {
        // Rebind audio endpoint if default device changed
        let (rebind_r, rebind_c) = self
            .shared_audio
            .lock()
            .map(|mut s| {
                let r = s.pending_rebind_render;
                let c = s.pending_rebind_capture;
                s.pending_rebind_render = false;
                s.pending_rebind_capture = false;
                (r, c)
            })
            .unwrap_or((false, false));

        if rebind_r {
            let (ep, cb) = bind_audio_endpoint(
                self.enumerator.as_ref(),
                eRender,
                &self.bus,
                &self.shared_audio,
            );
            self.render_ep = ep;
            self.render_cb = cb;
        }
        if rebind_c {
            let (ep, cb) = bind_audio_endpoint(
                self.enumerator.as_ref(),
                eCapture,
                &self.bus,
                &self.shared_audio,
            );
            self.capture_ep = ep;
            self.capture_cb = cb;
        }

        let caps = is_key_toggled(VK_CAPITAL.0 as i32);
        if caps != self.last_caps {
            self.last_caps = caps;
            if smart_cfg.toggles.key_locks {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::CapsLock,
                    "caps_lock",
                    if caps { "Caps Lock On" } else { "Caps Lock Off" },
                    "Keyboard indicator",
                );
                ev.state_flag = caps;
                self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        }

        let num = is_key_toggled(VK_NUMLOCK.0 as i32);
        if num != self.last_num {
            self.last_num = num;
            if smart_cfg.toggles.key_locks {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::NumLock,
                    "num_lock",
                    if num { "Num Lock On" } else { "Num Lock Off" },
                    "Keyboard indicator",
                );
                ev.state_flag = num;
                self.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        }

        self.on_power_status_changed(smart_cfg);
    }

    fn sync_background_watchers(&mut self, smart_cfg: &SmartActivitiesConfig) {
        let want_priv = smart_cfg.toggles.camera_mic_privacy;
        let want_dl = smart_cfg.toggles.downloads || smart_cfg.toggles.file_transfers;
        let want_shot = smart_cfg.toggles.screenshot;
        let want_any = want_priv || want_dl || want_shot;

        if !want_any {
            self.stop_watcher_thread();
            self.watcher_privacy_on = false;
            self.watcher_dl_on = false;
            self.watcher_shot_on = false;
            return;
        }

        if self.watcher_thread.is_some()
            && self.watcher_privacy_on == want_priv
            && self.watcher_dl_on == want_dl
            && self.watcher_shot_on == want_shot
        {
            return;
        }

        self.stop_watcher_thread();
        self.watcher_privacy_on = want_priv;
        self.watcher_dl_on = want_dl;
        self.watcher_shot_on = want_shot;

        let stop_ev = unsafe { CreateEventW(None, true, false, None).ok() };
        let Some(stop_handle) = stop_ev else {
            return;
        };
        let stop_raw = stop_handle.0 as isize;
        self.watcher_stop = Some(stop_handle);
        let bus = self.bus.clone();
        self.watcher_thread = std::thread::Builder::new()
            .name("xflot-smart-watch".to_string())
            .spawn(move || {
                run_smart_kernel_watchers(
                    HANDLE(stop_raw as *mut c_void),
                    bus,
                    want_priv,
                    want_dl,
                    want_shot,
                );
            })
            .ok();
    }

    fn stop_watcher_thread(&mut self) {
        if let Some(h) = self.watcher_stop.take() {
            unsafe {
                let _ = SetEvent(h);
            }
            if let Some(th) = self.watcher_thread.take() {
                let _ = th.join();
            }
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

impl Drop for SystemEventsMonitor {
    fn drop(&mut self) {
        self.stop_watcher_thread();
        unsafe {
            if let Some(h) = self.net_handle.take() {
                let _ = CancelMibChangeNotify2(h);
            }
            if let (Some(ref ep), Some(ref cb)) = (&self.render_ep, &self.render_cb) {
                let _ = ep.UnregisterControlChangeNotify(cb);
            }
            if let (Some(ref ep), Some(ref cb)) = (&self.capture_ep, &self.capture_cb) {
                let _ = ep.UnregisterControlChangeNotify(cb);
            }
            if let (Some(ref en), Some(ref cl)) = (&self.enumerator, &self._notif_client) {
                let _ = en.UnregisterEndpointNotificationCallback(cl);
            }
        }
    }
}

fn bind_audio_endpoint(
    enumerator: Option<&IMMDeviceEnumerator>,
    flow: EDataFlow,
    bus: &EventBus,
    shared: &Arc<Mutex<SharedAudioState>>,
) -> (Option<IAudioEndpointVolume>, Option<IAudioEndpointVolumeCallback>) {
    let Some(en) = enumerator else {
        return (None, None);
    };
    unsafe {
        let Ok(dev) = en.GetDefaultAudioEndpoint(flow, eMultimedia) else {
            return (None, None);
        };
        let Ok(ep): windows::core::Result<IAudioEndpointVolume> =
            dev.Activate(CLSCTX_INPROC_SERVER, None)
        else {
            return (None, None);
        };
        if let Ok(mut st) = shared.lock() {
            let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            let vol = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5);
            if flow == eRender {
                st.last_render_muted = muted;
                st.last_render_vol = vol;
            } else {
                st.last_capture_muted = muted;
            }
        }
        let cb: IAudioEndpointVolumeCallback = VolumeCallback {
            bus: bus.clone(),
            shared: shared.clone(),
            is_capture: flow == eCapture,
        }
        .into();
        if ep.RegisterControlChangeNotify(&cb).is_ok() {
            (Some(ep), Some(cb))
        } else {
            (None, None)
        }
    }
}

unsafe fn query_endpoint_friendly_name(device_id: PCWSTR) -> Option<String> {
    let en: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok()?;
    let dev = en.GetDevice(device_id).ok()?;
    let store = dev.OpenPropertyStore(STGM_READ).ok()?;
    let mut pv = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
    let out = pv.to_string();
    let _ = PropVariantClear(&mut pv);
    if out.trim().is_empty() {
        None
    } else {
        Some(out.trim().to_string())
    }
}

unsafe extern "system" fn network_hint_callback(
    callercontext: *const c_void,
    hint: NL_NETWORK_CONNECTIVITY_HINT,
) {
    if callercontext.is_null() {
        return;
    }
    let ctx = &*(callercontext as *const NetCallbackCtx);
    let mut new_snap = sample_network_snapshot();
    new_snap.internet_ok = hint.ConnectivityLevel == NetworkConnectivityLevelHintInternetAccess
        || (hint.ConnectivityLevel != NetworkConnectivityLevelHintNone
            && hint.ConnectivityLevel != NetworkConnectivityLevelHintConstrainedInternetAccess
            && hint.ConnectivityLevel != NetworkConnectivityLevelHintLocalAccess
            && new_snap.internet_ok);

    let Ok(mut prev) = ctx.snapshot.lock() else {
        return;
    };
    let net_on = ctx.enabled_net.load(Ordering::Relaxed);
    let inet_on = ctx.enabled_inet.load(Ordering::Relaxed);

    if new_snap.wifi_connected != prev.wifi_connected && net_on {
        let mut ev = SmartActivityEvent::simple(
            SysNotifyKind::Wifi,
            "net:wifi",
            if new_snap.wifi_connected { "Wi-Fi Connected" } else { "Wi-Fi Disconnected" },
            if new_snap.wifi_name.is_empty() { "Wireless network".into() } else { new_snap.wifi_name.clone() },
        );
        ev.state_flag = new_snap.wifi_connected;
        ctx.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
    }
    if new_snap.eth_connected != prev.eth_connected && net_on {
        let mut ev = SmartActivityEvent::simple(
            SysNotifyKind::Ethernet,
            "net:eth",
            if new_snap.eth_connected { "Ethernet Connected" } else { "Ethernet Disconnected" },
            "Wired network adapter",
        );
        ev.state_flag = new_snap.eth_connected;
        ctx.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
    }
    if new_snap.internet_ok != prev.internet_ok && inet_on {
        let mut ev = SmartActivityEvent::simple(
            SysNotifyKind::Internet,
            "net:inet",
            if new_snap.internet_ok { "Internet Connected" } else { "No Internet Access" },
            if new_snap.internet_ok { "Online connectivity restored" } else { "Limited or offline" },
        );
        ev.state_flag = new_snap.internet_ok;
        ctx.bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
    }

    *prev = new_snap;
}

fn sample_network_snapshot() -> NetSnapshot {
    let mut wifi_connected = false;
    let mut wifi_name = String::new();
    let mut eth_connected = false;
    let mut internet_ok = false;
    unsafe {
        let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
        if GetNetworkConnectivityHint(&mut hint) == WIN32_ERROR(0) {
            internet_ok = hint.ConnectivityLevel == NetworkConnectivityLevelHintInternetAccess;
        }
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut len = 16384u32;
        let mut buf = vec![0u8; len as usize];
        let err = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut len,
        );
        if err == 0 {
            let mut ptr = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
            while !ptr.is_null() {
                let ad = &*ptr;
                if ad.OperStatus.0 == 1 {
                    if ad.IfType == IF_TYPE_IEEE80211 {
                        wifi_connected = true;
                        if !ad.FriendlyName.0.is_null() {
                            if let Ok(s) = ad.FriendlyName.to_string() {
                                wifi_name = s;
                            }
                        }
                    } else if ad.IfType == IF_TYPE_ETHERNET_CSMACD {
                        eth_connected = true;
                    }
                }
                ptr = ad.Next;
            }
        }
    }
    NetSnapshot {
        wifi_connected,
        wifi_name,
        eth_connected,
        internet_ok,
    }
}

fn enumerate_connected_bluetooth() -> HashMap<u64, String> {
    let mut out = HashMap::new();
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: TRUE,
            fReturnRemembered: FALSE_BOOL,
            fReturnUnknown: FALSE_BOOL,
            fReturnConnected: TRUE,
            fIssueInquiry: FALSE_BOOL,
            cTimeoutMultiplier: 0,
            hRadio: HANDLE::default(),
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(find) = BluetoothFindFirstDevice(&params, &mut info) {
            loop {
                if info.fConnected.as_bool() {
                    let end = info.szName.iter().position(|&c| c == 0).unwrap_or(info.szName.len());
                    let name = String::from_utf16_lossy(&info.szName[..end]);
                    let addr = info.Address.Anonymous.ullLong;
                    if !name.trim().is_empty() {
                        out.insert(addr, name.trim().to_string());
                    }
                }
                info.szName = [0; 248];
                if BluetoothFindNextDevice(find, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(find);
        }
    }
    out
}

const FALSE_BOOL: windows::Win32::Foundation::BOOL = windows::Win32::Foundation::BOOL(0);

fn run_smart_kernel_watchers(
    stop: HANDLE,
    bus: EventBus,
    want_priv: bool,
    want_dl: bool,
    want_shot: bool,
) {
    let mut handles: Vec<HANDLE> = vec![stop];
    let mut cam_key = HKEY::default();
    let mut mic_key = HKEY::default();
    let mut cam_ev = None;
    let mut mic_ev = None;

    if want_priv {
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\webcam"),
                0,
                KEY_READ | KEY_NOTIFY,
                &mut cam_key,
            )
            .is_ok()
            {
                if let Ok(e) = CreateEventW(None, false, false, None) {
                    let _ = RegNotifyChangeKeyValue(
                        cam_key,
                        true,
                        REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                        e,
                        true,
                    );
                    handles.push(e);
                    cam_ev = Some(e);
                }
            }
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone"),
                0,
                KEY_READ | KEY_NOTIFY,
                &mut mic_key,
            )
            .is_ok()
            {
                if let Ok(e) = CreateEventW(None, false, false, None) {
                    let _ = RegNotifyChangeKeyValue(
                        mic_key,
                        true,
                        REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                        e,
                        true,
                    );
                    handles.push(e);
                    mic_ev = Some(e);
                }
            }
        }
    }

    let dl_dir = user_downloads_dir();
    let shot_dir = user_screenshots_dir();
    let mut dl_notif: Option<HANDLE> = None;
    let mut shot_notif: Option<HANDLE> = None;
    let mut known_partials: HashMap<String, (u64, Instant)> = HashMap::new();
    let mut known_shots: HashSet<String> = if want_shot {
        snapshot_dir_names(&shot_dir)
    } else {
        HashSet::new()
    };

    if want_dl {
        if let Some(ref p) = dl_dir {
            dl_notif = register_dir_watch(p);
            if let Some(h) = dl_notif {
                handles.push(h);
            }
        }
    }
    if want_shot {
        if let Some(ref p) = shot_dir {
            shot_notif = register_dir_watch(p);
            if let Some(h) = shot_notif {
                handles.push(h);
            }
        }
    }

    let mut prev_cam_app: Option<String> = query_active_consent_app(cam_key);
    let mut prev_mic_app: Option<String> = query_active_consent_app(mic_key);

    loop {
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait == WAIT_OBJECT_0 {
            break;
        }
        let idx = wait.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        let signaled = handles.get(idx).copied();

        if cam_ev.is_some() && signaled == cam_ev {
            let cur = query_active_consent_app(cam_key);
            if cur != prev_cam_app {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::CameraActive,
                    "privacy:cam",
                    if cur.is_some() { "Camera In Use" } else { "Camera Off" },
                    cur.clone().unwrap_or_else(|| "Webcam stopped".to_string()),
                );
                ev.state_flag = cur.is_some();
                bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                prev_cam_app = cur;
            }
            if let Some(ce) = cam_ev {
                unsafe {
                    let _ = RegNotifyChangeKeyValue(
                        cam_key,
                        true,
                        REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                        ce,
                        true,
                    );
                }
            }
        } else if mic_ev.is_some() && signaled == mic_ev {
            let cur = query_active_consent_app(mic_key);
            if cur != prev_mic_app {
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::MicActive,
                    "privacy:mic",
                    if cur.is_some() { "Microphone Active" } else { "Microphone Off" },
                    cur.clone().unwrap_or_else(|| "Audio input idle".to_string()),
                );
                ev.state_flag = cur.is_some();
                bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                prev_mic_app = cur;
            }
            if let Some(me) = mic_ev {
                unsafe {
                    let _ = RegNotifyChangeKeyValue(
                        mic_key,
                        true,
                        REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                        me,
                        true,
                    );
                }
            }
        } else if dl_notif.is_some() && signaled == dl_notif {
            if let Some(ref dir) = dl_dir {
                scan_download_changes(dir, &mut known_partials, &bus);
            }
            if let Some(h) = dl_notif {
                unsafe {
                    let _ = FindNextChangeNotification(h);
                }
            }
        } else if shot_notif.is_some() && signaled == shot_notif {
            if let Some(ref dir) = shot_dir {
                let now_files = snapshot_dir_names_path(dir);
                for name in now_files.difference(&known_shots) {
                    if is_png_or_image(name) {
                        let mut ev = SmartActivityEvent::simple(
                            SysNotifyKind::Screenshot,
                            "screenshot",
                            "Screenshot Saved",
                            name.clone(),
                        );
                        ev.state_flag = true;
                        bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
                        break;
                    }
                }
                known_shots = now_files;
            }
            if let Some(h) = shot_notif {
                unsafe {
                    let _ = FindNextChangeNotification(h);
                }
            }
        }
    }

    unsafe {
        if let Some(e) = cam_ev {
            let _ = CloseHandle(e);
        }
        if let Some(e) = mic_ev {
            let _ = CloseHandle(e);
        }
        if !cam_key.is_invalid() {
            let _ = RegCloseKey(cam_key);
        }
        if !mic_key.is_invalid() {
            let _ = RegCloseKey(mic_key);
        }
        if let Some(h) = dl_notif {
            let _ = FindCloseChangeNotification(h);
        }
        if let Some(h) = shot_notif {
            let _ = FindCloseChangeNotification(h);
        }
    }
}

fn register_dir_watch(dir: &Path) -> Option<HANDLE> {
    if !dir.exists() {
        return None;
    }
    let wide: Vec<u16> = dir.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        FindFirstChangeNotificationW(
            PCWSTR(wide.as_ptr()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE,
        )
        .ok()
        .filter(|h| !h.is_invalid())
    }
}

fn scan_download_changes(
    dir: &Path,
    known_partials: &mut HashMap<String, (u64, Instant)>,
    bus: &EventBus,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut current_partials: HashSet<String> = HashSet::new();
    let now = Instant::now();

    for entry in rd.flatten().take(96) {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_partial_download_name(&name) {
            current_partials.insert(name.clone());
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let prev = known_partials.get(&name).copied();
            let should_emit = match prev {
                None => true,
                Some((old_sz, last_t)) => {
                    size != old_sz && now.duration_since(last_t) >= Duration::from_millis(280)
                }
            };
            if should_emit {
                let speed_str = if let Some((old_sz, last_t)) = prev {
                    let dt = now.duration_since(last_t).as_secs_f64().max(0.05);
                    let bps = size.saturating_sub(old_sz) as f64 / dt;
                    if bps > 1024.0 {
                        format!(" · {}/s", format_size(bps as u64, false))
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                known_partials.insert(name.clone(), (size, now));
                let clean = strip_partial_ext(&name);
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::DownloadProgress,
                    format!("dl:{}", clean.to_ascii_lowercase()),
                    format!("Downloading {}", clean),
                    format!("{}{}", format_size(size, false), speed_str),
                );
                ev.is_ongoing = true;
                ev.state_flag = true;
                bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
            }
        }
    }

    // Check completed partial files (partial removed and final name exists in Downloads)
    let disappeared: Vec<String> = known_partials
        .keys()
        .filter(|k| !current_partials.contains(*k))
        .cloned()
        .collect();
    for part_name in disappeared {
        known_partials.remove(&part_name);
        let final_name = strip_partial_ext(&part_name);
        let final_path = dir.join(&final_name);
        let key = format!("dl:{}", final_name.to_ascii_lowercase());
        if final_path.exists() {
            let sz = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
            let mut ev = SmartActivityEvent::simple(
                SysNotifyKind::DownloadProgress,
                key,
                "Download Complete",
                format!("{} · {}", final_name, format_size(sz, false)),
            );
            ev.level = Some(1.0);
            ev.is_ongoing = false;
            ev.state_flag = true;
            bus.push(AppEvent::SmartActivityTriggered(Box::new(ev)));
        } else {
            bus.push(AppEvent::SmartActivityCancelled { coalesce_key: key });
        }
    }
}

fn is_partial_download_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".crdownload")
        || low.ends_with(".part")
        || low.ends_with(".opdownload")
        || low.ends_with(".download")
}

fn strip_partial_ext(name: &str) -> String {
    for ext in [".crdownload", ".part", ".opdownload", ".download"] {
        if name.to_ascii_lowercase().ends_with(ext) && name.len() > ext.len() {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    name.to_string()
}

fn query_active_consent_app(root: HKEY) -> Option<String> {
    if root.is_invalid() {
        return None;
    }
    unsafe {
        let mut idx = 0u32;
        let mut name_buf = [0u16; 256];
        loop {
            let mut len = name_buf.len() as u32;
            if RegEnumKeyExW(root, idx, PWSTR(name_buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None).is_err() {
                break;
            }
            idx += 1;
            let sub_name = String::from_utf16_lossy(&name_buf[..len as usize]);
            if sub_name.eq_ignore_ascii_case("NonPackaged") {
                let mut np_key = HKEY::default();
                if RegOpenKeyExW(root, w!("NonPackaged"), 0, KEY_READ, &mut np_key).is_ok() {
                    let found = query_active_consent_app(np_key);
                    let _ = RegCloseKey(np_key);
                    if found.is_some() {
                        return found;
                    }
                }
                continue;
            }
            let sub_w: Vec<u16> = sub_name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sub_key = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut sub_key).is_err() {
                continue;
            }
            let mut start_t: u64 = 0;
            let mut stop_t: u64 = 1;
            let mut sz = std::mem::size_of::<u64>() as u32;
            let mut ty = REG_VALUE_TYPE::default();
            let has_start = RegQueryValueExW(
                sub_key,
                w!("LastUsedTimeStart"),
                None,
                Some(&mut ty),
                Some(&mut start_t as *mut u64 as *mut u8),
                Some(&mut sz),
            )
            .is_ok();
            sz = std::mem::size_of::<u64>() as u32;
            let has_stop = RegQueryValueExW(
                sub_key,
                w!("LastUsedTimeStop"),
                None,
                Some(&mut ty),
                Some(&mut stop_t as *mut u64 as *mut u8),
                Some(&mut sz),
            )
            .is_ok();
            let _ = RegCloseKey(sub_key);
            if has_start && has_stop && start_t > 0 && stop_t == 0 {
                return Some(clean_consent_app_name(&sub_name));
            }
        }
    }
    None
}

fn clean_consent_app_name(raw: &str) -> String {
    // NonPackaged keys look like `C:#Program Files#...#zoom.exe`
    if raw.contains('#') {
        if let Some(last) = raw.rsplit('#').next() {
            return last.trim_end_matches(".exe").to_string();
        }
    }
    if let Some((pkg, _)) = raw.split_once('_') {
        if let Some(short) = pkg.rsplit('.').next() {
            return short.to_string();
        }
    }
    raw.to_string()
}

fn user_downloads_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads"))
}

fn user_screenshots_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures").join("Screenshots"))
}

fn snapshot_dir_names(dir: &Option<PathBuf>) -> HashSet<String> {
    let Some(ref d) = dir else {
        return HashSet::new();
    };
    snapshot_dir_names_path(d)
}

fn snapshot_dir_names_path(d: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten().take(200) {
            out.insert(e.file_name().to_string_lossy().to_string());
        }
    }
    out
}

fn is_png_or_image(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".png") || low.ends_with(".jpg") || low.ends_with(".jpeg")
}

fn is_key_toggled(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) & 1) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_download_and_consent_names_parse_cleanly() {
        assert!(is_partial_download_name("ubuntu.iso.crdownload"));
        assert!(is_partial_download_name("archive.zip.part"));
        assert!(!is_partial_download_name("report.pdf"));
        assert_eq!(strip_partial_ext("ubuntu.iso.crdownload"), "ubuntu.iso");
        assert_eq!(
            clean_consent_app_name("C:#Program Files#Zoom#bin#Zoom.exe"),
            "Zoom"
        );
        assert_eq!(
            clean_consent_app_name("Microsoft.WindowsCamera_8wekyb3d8bbwe"),
            "WindowsCamera"
        );
    }
}
