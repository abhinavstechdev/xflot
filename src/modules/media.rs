use crate::core::config::MediaConfig;
use crate::core::events::{AppEvent, EventBus, MediaSourceKind};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{Interface, HSTRING, PWSTR};
use windows::Foundation::{
    AsyncOperationCompletedHandler, AsyncStatus, EventRegistrationToken, IAsyncOperation,
    TypedEventHandler,
};
use windows::Media::Control::{
    CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus, MediaPropertiesChangedEventArgs,
    PlaybackInfoChangedEventArgs, SessionsChangedEventArgs, TimelinePropertiesChangedEventArgs,
};
use windows::Media::MediaPlaybackType;
use windows::Storage::Streams::{DataReader, IRandomAccessStreamWithContentType};
use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY,
    SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};

mod clock;
pub use clock::{PlaybackAnchor, PlaybackStateKind};
use clock::{PlaybackClock, TimelineSnapshot};

#[derive(Debug, Clone, serde::Serialize)]
pub struct MediaSessionInfo {
    pub key: String,
    pub app_id: String,
    pub display_name: String,
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub playback_status: String,
    pub is_playing: bool,
    pub is_live: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MediaCommandOutcome {
    pub ok: bool,
    pub supported: bool,
    pub session_key: Option<String>,
    pub confirmed_status: String,
    pub is_playing: bool,
    pub position_ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
enum MediaCmd {
    PlayPause(Option<String>),
    Next(Option<String>),
    Prev(Option<String>),
    SeekMs(Option<String>, u64),
    SwitchSession,
    Reconcile,
    UpdateConfig(MediaConfig),
    GetSessions(mpsc::Sender<Vec<MediaSessionInfo>>),
    SelectSessionKey(String, mpsc::Sender<Result<MediaSessionInfo, String>>),
    ConfirmedAction {
        session_key: Option<String>,
        action: ConfirmedMediaAction,
        reply: mpsc::Sender<MediaCommandOutcome>,
    },
    Shutdown,
}

#[derive(Debug, Clone, Copy)]
enum ConfirmedMediaAction {
    Play,
    Pause,
    Next,
    Prev,
    SeekMs(u64),
}

#[derive(Default)]
struct QueueInner {
    cmds: VecDeque<MediaCmd>,
    reconcile_pending: bool,
    session_signals: HashMap<String, [u64; 2]>,
    closed: bool,
}

#[derive(Clone, Copy)]
enum SessionSignal {
    Playback,
    Timeline,
}

impl QueueInner {
    fn session_seq(&self, key: &str, signal: SessionSignal) -> u64 {
        self.session_signals.get(key).map_or(0, |seqs| seqs[signal as usize])
    }
}

#[derive(Clone, Default)]
struct SignalQueue {
    inner: Arc<(Mutex<QueueInner>, Condvar)>,
}

impl SignalQueue {
    fn push(&self, cmd: MediaCmd) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            match cmd {
                MediaCmd::Reconcile => {
                    g.reconcile_pending = true;
                }
                MediaCmd::Shutdown => {
                    g.closed = true;
                }
                MediaCmd::SeekMs(key, position) => {
                    if let Some(MediaCmd::SeekMs(previous_key, previous_position)) = g.cmds.back_mut() {
                        if *previous_key == key {
                            *previous_position = position;
                            cvar.notify_one();
                            return;
                        }
                    }
                    g.cmds.push_back(MediaCmd::SeekMs(key, position));
                }
                other => {
                    g.cmds.push_back(other);
                }
            }
            cvar.notify_one();
        }
    }

    fn notify_session_changed(&self, live: &AtomicBool, change: Option<(&str, SessionSignal)>) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            if !live.load(Ordering::Acquire) {
                return;
            }
            if let Some((key, signal)) = change {
                let seq = &mut g.session_signals.entry(key.to_owned()).or_default()[signal as usize];
                *seq = seq.wrapping_add(1);
            }
            g.reconcile_pending = true;
            cvar.notify_one();
        }
    }

    fn forget_session(&self, live: &AtomicBool, key: &str) {
        let (lock, _) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            live.store(false, Ordering::Release);
            g.session_signals.remove(key);
        }
    }

    fn session_seq(&self, key: &str, signal: SessionSignal) -> u64 {
        let (lock, _) = &*self.inner;
        lock.lock().map_or(0, |g| g.session_seq(key, signal))
    }

    fn has_pending_cmds(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock()
            .map(|g| g.closed || !g.cmds.is_empty())
            .unwrap_or(true)
    }

    /// Returns (matching event received, interrupted by another command or shutdown).
    fn wait_for_session_signal(&self, key: &str, signal: SessionSignal, prev_seq: u64, timeout: Duration) -> (bool, bool) {
        let (lock, cvar) = &*self.inner;
        let deadline = Instant::now() + timeout;
        let Ok(mut g) = lock.lock() else {
            return (false, true);
        };
        loop {
            let changed = g.session_seq(key, signal) != prev_seq;
            if g.closed || !g.cmds.is_empty() {
                return (changed, true);
            }
            if changed {
                return (true, false);
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return (false, false);
            }
            match cvar.wait_timeout(g, rem) {
                Ok((guard, _)) => {
                    g = guard;
                }
                Err(_) => return (false, false),
            }
        }
    }

    fn wait_and_drain(&self, timeout: Duration) -> (Vec<MediaCmd>, bool, bool) {
        let (lock, cvar) = &*self.inner;
        let Ok(mut g) = lock.lock() else {
            return (Vec::new(), false, true);
        };
        if !g.closed && g.cmds.is_empty() && !g.reconcile_pending {
            if let Ok((guard, _)) = cvar.wait_timeout(g, timeout) {
                g = guard;
            } else {
                return (Vec::new(), false, false);
            }
        }
        let cmds: Vec<MediaCmd> = g.cmds.drain(..).collect();
        let rec = g.reconcile_pending;
        g.reconcile_pending = false;
        let closed = g.closed;
        (cmds, rec, closed)
    }
}

pub struct MediaController {
    id: u64,
    queue: SignalQueue,
    shutdown: Arc<AtomicBool>,
}

impl Drop for MediaController {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.queue.push(MediaCmd::Shutdown);
    }
}

impl MediaController {
    pub fn start(bus: EventBus, cfg: MediaConfig) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let queue = SignalQueue::default();
        let queue_worker = queue.clone();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_worker = shutdown.clone();

        std::thread::Builder::new()
            .name("xflot-gsmtc".into())
            .spawn(move || unsafe {
                // WinRT GSMTC async operations & TypedEventHandlers belong in MTA so `.get()`
                // and cross-thread COM events never deadlock on an unpumped STA window.
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                run_gsmtc_loop(id, bus, cfg, queue_worker, shutdown_worker);
                CoUninitialize();
            })
            .ok();

        Self { id, queue, shutdown }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn play_pause_for(&self, session_key: &str) {
        let key = if session_key.is_empty() { None } else { Some(session_key.to_string()) };
        self.queue.push(MediaCmd::PlayPause(key));
    }

    pub fn next_for(&self, session_key: &str) {
        let key = if session_key.is_empty() { None } else { Some(session_key.to_string()) };
        self.queue.push(MediaCmd::Next(key));
    }

    pub fn prev_for(&self, session_key: &str) {
        let key = if session_key.is_empty() { None } else { Some(session_key.to_string()) };
        self.queue.push(MediaCmd::Prev(key));
    }

    pub fn seek_to_ms_for(&self, session_key: &str, pos_ms: u64) {
        let key = if session_key.is_empty() { None } else { Some(session_key.to_string()) };
        self.queue.push(MediaCmd::SeekMs(key, pos_ms));
    }

    pub fn switch_session(&self) {
        self.queue.push(MediaCmd::SwitchSession);
    }

    pub fn reconcile(&self) {
        self.queue.push(MediaCmd::Reconcile);
    }

    pub fn update_config(&self, cfg: MediaConfig) {
        self.queue.push(MediaCmd::UpdateConfig(cfg));
    }

    pub fn get_sessions(&self, timeout: Duration) -> Vec<MediaSessionInfo> {
        let (tx, rx) = mpsc::channel();
        self.queue.push(MediaCmd::GetSessions(tx));
        rx.recv_timeout(timeout).unwrap_or_default()
    }

    pub fn select_session_by_key(&self, key: String, timeout: Duration) -> Result<MediaSessionInfo, String> {
        let (tx, rx) = mpsc::channel();
        self.queue.push(MediaCmd::SelectSessionKey(key, tx));
        rx.recv_timeout(timeout)
            .unwrap_or_else(|_| Err("Media session controller timed out".to_string()))
    }

    pub fn play_confirmed(&self, session_key: Option<String>, timeout: Duration) -> MediaCommandOutcome {
        self.run_confirmed(session_key, ConfirmedMediaAction::Play, timeout)
    }

    pub fn pause_confirmed(&self, session_key: Option<String>, timeout: Duration) -> MediaCommandOutcome {
        self.run_confirmed(session_key, ConfirmedMediaAction::Pause, timeout)
    }

    pub fn next_confirmed(&self, session_key: Option<String>, timeout: Duration) -> MediaCommandOutcome {
        self.run_confirmed(session_key, ConfirmedMediaAction::Next, timeout)
    }

    pub fn prev_confirmed(&self, session_key: Option<String>, timeout: Duration) -> MediaCommandOutcome {
        self.run_confirmed(session_key, ConfirmedMediaAction::Prev, timeout)
    }

    pub fn seek_confirmed(&self, session_key: Option<String>, pos_ms: u64, timeout: Duration) -> MediaCommandOutcome {
        self.run_confirmed(session_key, ConfirmedMediaAction::SeekMs(pos_ms), timeout)
    }

    fn run_confirmed(
        &self,
        session_key: Option<String>,
        action: ConfirmedMediaAction,
        timeout: Duration,
    ) -> MediaCommandOutcome {
        let (tx, rx) = mpsc::channel();
        self.queue.push(MediaCmd::ConfirmedAction {
            session_key,
            action,
            reply: tx,
        });
        rx.recv_timeout(timeout).unwrap_or_else(|_| MediaCommandOutcome {
            ok: false,
            supported: false,
            session_key: None,
            confirmed_status: "Timeout".to_string(),
            is_playing: false,
            position_ms: None,
            error: Some("Media controller timed out awaiting Windows GSMTC confirmation".to_string()),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayPauseOp {
    UsePlay,
    UsePause,
    UseToggle,
    Unsupported,
}

/// Selects the explicit WinRT transport operation based on authoritative playback status
/// and supported `GlobalSystemMediaTransportControlsSessionPlaybackControls`.
pub fn choose_play_pause_op(
    status: PlaybackStateKind,
    can_play: bool,
    can_pause: bool,
    can_toggle: bool,
) -> (PlayPauseOp, bool /* target_playing */) {
    if status == PlaybackStateKind::Playing {
        let op = if can_pause {
            PlayPauseOp::UsePause
        } else if can_toggle {
            PlayPauseOp::UseToggle
        } else {
            PlayPauseOp::Unsupported
        };
        (op, false)
    } else {
        let op = if can_play {
            PlayPauseOp::UsePlay
        } else if can_toggle {
            PlayPauseOp::UseToggle
        } else {
            PlayPauseOp::Unsupported
        };
        (op, true)
    }
}

/// Evaluates whether a Play/Pause command actually succeeded according to GSMTC confirmation.
pub fn confirm_playback_outcome(
    native_ok: bool,
    target_playing: bool,
    confirmed_status: Option<PlaybackStateKind>,
) -> bool {
    if !native_ok {
        return false;
    }
    match confirmed_status {
        Some(PlaybackStateKind::Playing) => target_playing,
        Some(PlaybackStateKind::Paused | PlaybackStateKind::Stopped) => !target_playing,
        Some(PlaybackStateKind::Changing) => true,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPlaybackKind {
    Unknown,
    Music,
    Video,
    Image,
}

#[derive(Debug, Clone)]
pub struct SessionSnapshot {
    pub key: String,
    pub aumid: String,
    pub display_name: String,
    pub source_kind: MediaSourceKind,
    pub playback_status: PlaybackStateKind,
    pub playback_type: MediaPlaybackKind,
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub genres: Vec<String>,
    pub duration_ms: u64,
    pub has_timeline: bool,
    pub has_finite_duration: bool,
    pub can_seek: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub process_alive: Option<bool>,
    timeline: Option<TimelineSnapshot>,
    playback_rate: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SessionEvaluation {
    pub valid: bool,
    pub score: i32,
    pub reason: String,
}

/// Evaluates whether a session reliably confirms an active live stream.
///
/// Rules:
/// - Never returns true when playback is not actively playing.
/// - Never infers LIVE solely from zero/missing duration, missing timeline, or `!can_seek`.
pub fn classify_live_stream(snap: &SessionSnapshot) -> bool {
    if snap.playback_status != PlaybackStateKind::Playing {
        return false;
    }
    if has_explicit_live_genre(&snap.genres) {
        return true;
    }
    has_explicit_live_marker(&snap.title)
        || has_explicit_live_marker(&snap.artist)
        || has_explicit_live_marker(&snap.album_title)
}

fn has_explicit_live_genre(genres: &[String]) -> bool {
    genres.iter().any(|g| {
        let low = g.trim().to_ascii_lowercase();
        matches!(
            low.as_str(),
            "live stream" | "livestream" | "internet radio" | "live radio" | "live tv" | "broadcast"
        ) || low.contains("livestream")
            || low.contains("live stream")
            || low.contains("live radio")
    })
}

fn has_explicit_live_marker(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    low == "live"
        || low.contains("[live]")
        || low.contains("(live)")
        || low.contains("(live stream)")
        || low.contains("[live stream]")
        || low.contains("livestream")
        || low.contains("live stream")
        || low.contains("live radio")
        || low.contains("live broadcast")
        || low.contains("radio stream")
        || trimmed.contains("🔴 LIVE")
        || trimmed.contains("• LIVE")
        || trimmed.ends_with(" LIVE")
}

/// Multi-signal confidence evaluation & selection score for GSMTC sessions.
///
/// Design:
/// - Never rejects an actively `Playing` session solely due to unresolved process identity
///   or temporarily missing optional metadata (artwork, artist, duration, or title during switches).
/// - Rejects `Closed` sessions, explicitly user-excluded apps, expired inactive sessions,
///   idle `Opened`/`Stopped` phantom handles without media or controls, and confirmed-stale
///   sessions where the source process has exited AND playback is not actively running.
pub fn evaluate_session(
    snap: &SessionSnapshot,
    cfg: &MediaConfig,
    inactive_since: Option<Instant>,
    is_os_current: bool,
    now: Instant,
) -> SessionEvaluation {
    if snap.playback_status == PlaybackStateKind::Closed {
        return SessionEvaluation {
            valid: false,
            score: 0,
            reason: "REJECT: PlaybackStatus::Closed".into(),
        };
    }

    if cfg.is_excluded(&snap.aumid, &snap.display_name) {
        return SessionEvaluation {
            valid: false,
            score: 0,
            reason: "REJECT: Excluded by MediaConfig".into(),
        };
    }

    let is_playing = snap.playback_status == PlaybackStateKind::Playing;
    let is_transitioning = snap.playback_status == PlaybackStateKind::Changing;

    if !is_playing && cfg.inactive_expiry_secs > 0 {
        if let Some(since) = inactive_since {
            if now.saturating_duration_since(since) >= Duration::from_secs(cfg.inactive_expiry_secs) {
                return SessionEvaluation {
                    valid: false,
                    score: 0,
                    reason: format!(
                        "REJECT: Inactive session expired after {}s",
                        cfg.inactive_expiry_secs
                    ),
                };
            }
        }
    }

    // Confirmed closed source app: process definitively not running + not actively playing
    if snap.process_alive == Some(false) && !is_playing {
        return SessionEvaluation {
            valid: false,
            score: 0,
            reason: format!(
                "REJECT: Stale — process_alive=Some(false) and status={:?}",
                snap.playback_status
            ),
        };
    }

    let has_text = !snap.title.trim().is_empty() || !snap.artist.trim().is_empty();
    let has_controls = snap.can_play || snap.can_pause || snap.can_seek || snap.can_next || snap.can_prev;

    // Phantom idle sessions (`Opened` or `Stopped` with zero metadata, zero duration, and no controls)
    if !is_playing && !is_transitioning && !has_text {
        if matches!(snap.playback_status, PlaybackStateKind::Opened | PlaybackStateKind::Stopped)
            || (!snap.has_finite_duration && !has_controls)
        {
            return SessionEvaluation {
                valid: false,
                score: 0,
                reason: format!(
                    "REJECT: Empty {:?} handle with no media metadata",
                    snap.playback_status
                ),
            };
        }
    }

    // Score valid session by playback state + positive confidence signals
    let base_score = match snap.playback_status {
        PlaybackStateKind::Playing => 1000,
        PlaybackStateKind::Changing => 700,
        PlaybackStateKind::Paused => 400,
        PlaybackStateKind::Stopped => 150,
        PlaybackStateKind::Opened => 120,
        PlaybackStateKind::Closed => 0,
    };
    let mut score = base_score;
    if snap.process_alive == Some(true) {
        score += 120;
    }
    if !snap.title.trim().is_empty() {
        score += 80;
    }
    if !snap.artist.trim().is_empty() {
        score += 40;
    }
    if snap.has_finite_duration {
        score += 30;
    }
    if has_controls {
        score += 20;
    }
    if is_os_current {
        score += 50;
    }

    let reason = if is_playing && !has_text {
        "ACCEPT: Active playback during temporary metadata unavailability".into()
    } else if snap.process_alive.is_none() {
        "ACCEPT: Valid GSMTC session (process resolution inconclusive, accepted by playback/metadata signals)".into()
    } else {
        "ACCEPT".into()
    };

    SessionEvaluation {
        valid: true,
        score,
        reason,
    }
}

pub fn is_session_valid(
    snap: &SessionSnapshot,
    cfg: &MediaConfig,
    inactive_since: Option<Instant>,
    now: Instant,
) -> bool {
    evaluate_session(snap, cfg, inactive_since, false, now).valid
}

/// Stateful registry tracking session inactivity timestamps, cached track titles during brief
/// transitions, multi-signal scoring, and active selection.
#[derive(Debug, Default)]
pub struct SessionRegistry {
    inactive_since: HashMap<String, Instant>,
    last_known_meta: HashMap<String, (String, String)>,
    last_selected_key: Option<String>,
    selected_by_user: bool,
    generation: u64,
}

#[derive(Debug, Clone)]
pub struct RankedSessions<'a> {
    pub valid: Vec<&'a SessionSnapshot>,
    pub scores: Vec<i32>,
    pub selected_index: usize,
    pub generation: u64,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn bump_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub fn selected_key(&self) -> Option<&str> {
        self.last_selected_key.as_deref()
    }

    pub fn select_key(&mut self, key: Option<String>) {
        self.selected_by_user = key.is_some();
        self.last_selected_key = key;
    }

    pub fn cached_meta(&self, key: &str) -> Option<&(String, String)> {
        self.last_known_meta.get(key)
    }

    pub fn reconcile<'a>(
        &mut self,
        candidates: &'a [SessionSnapshot],
        os_current_key: Option<&str>,
        cfg: &MediaConfig,
        now: Instant,
    ) -> RankedSessions<'a> {
        let present: HashSet<&str> = candidates.iter().map(|s| s.key.as_str()).collect();
        self.inactive_since.retain(|k, _| present.contains(k.as_str()));
        self.last_known_meta.retain(|k, _| present.contains(k.as_str()));

        for snap in candidates {
            if snap.playback_status == PlaybackStateKind::Playing {
                self.inactive_since.remove(&snap.key);
            } else {
                self.inactive_since.entry(snap.key.clone()).or_insert(now);
            }
            if !snap.title.trim().is_empty() {
                self.last_known_meta
                    .insert(snap.key.clone(), (snap.title.clone(), snap.artist.clone()));
            }
        }

        let mut scored: Vec<(&SessionSnapshot, i32)> = candidates
            .iter()
            .filter_map(|snap| {
                let since = self.inactive_since.get(&snap.key).copied();
                let is_cur = os_current_key == Some(snap.key.as_str());
                let eval = evaluate_session(snap, cfg, since, is_cur, now);
                if eval.valid {
                    Some((snap, eval.score))
                } else {
                    None
                }
            })
            .collect();

        // Highest confidence/priority score first
        scored.sort_by(|a, b| b.1.cmp(&a.1));

        let valid: Vec<&SessionSnapshot> = scored.iter().map(|(s, _)| *s).collect();
        let scores: Vec<i32> = scored.iter().map(|(_, sc)| *sc).collect();

        if valid.is_empty() {
            self.select_key(None);
            return RankedSessions {
                valid,
                scores,
                selected_index: 0,
                generation: self.generation,
            };
        }

        let any_playing = valid.iter().any(|s| s.playback_status == PlaybackStateKind::Playing);
        let last_index = self.last_selected_key.as_ref()
            .and_then(|key| valid.iter().position(|snap| &snap.key == key));
        self.selected_by_user &= last_index.is_some();
        let selected_index = if let Some(idx) = last_index {
            if any_playing && !self.selected_by_user && valid[idx].playback_status != PlaybackStateKind::Playing {
                0
            } else {
                idx
            }
        } else if let Some(cur) = os_current_key {
            if let Some(idx) = valid.iter().position(|s| s.key == cur) {
                if any_playing && valid[idx].playback_status != PlaybackStateKind::Playing {
                    0
                } else {
                    idx
                }
            } else {
                0
            }
        } else {
            0
        };

        self.last_selected_key = Some(valid[selected_index].key.clone());
        RankedSessions {
            valid,
            scores,
            selected_index,
            generation: self.generation,
        }
    }

    pub fn cycle_next<'a>(
        &mut self,
        candidates: &'a [SessionSnapshot],
        os_current_key: Option<&str>,
        cfg: &MediaConfig,
        now: Instant,
    ) -> RankedSessions<'a> {
        let ranked = self.reconcile(candidates, os_current_key, cfg, now);
        if ranked.valid.len() <= 1 {
            return ranked;
        }
        let next_idx = (ranked.selected_index + 1) % ranked.valid.len();
        self.select_key(Some(ranked.valid[next_idx].key.clone()));
        RankedSessions {
            valid: ranked.valid,
            scores: ranked.scores,
            selected_index: next_idx,
            generation: self.generation,
        }
    }
}

/// Cleans raw Windows AUMID strings into readable app names when Shell display lookup is unavailable.
/// Never exposes publisher family suffixes or raw `.exe` extensions.
pub fn clean_aumid_display_name(aumid: &str) -> String {
    let trimmed = aumid.trim();
    if trimmed.is_empty() {
        return "Media Player".to_string();
    }

    let low = trimmed.to_ascii_lowercase();
    if low.contains("spotify") {
        return "Spotify".to_string();
    }
    if low.contains("chrome") {
        return if low.contains("_crx_") {
            "Chrome Web App".to_string()
        } else {
            "Chrome".to_string()
        };
    }
    if low.contains("msedge") || low.contains("microsoftedge") {
        return if low.contains("_crx_") {
            "Edge Web App".to_string()
        } else {
            "Edge".to_string()
        };
    }
    if low.contains("firefox") || low.contains("mozilla") || low == "308046b0af4a39cb" {
        return "Firefox".to_string();
    }
    if low.contains("applemusic") || low.contains("apple music") || low.contains("itunes") {
        return "Apple Music".to_string();
    }
    if low.contains("vlc") {
        return "VLC".to_string();
    }
    if low.contains("whatsapp") {
        return "WhatsApp".to_string();
    }
    if low.contains("telegram") {
        return "Telegram".to_string();
    }
    if low.contains("discord") {
        return "Discord".to_string();
    }
    if low.contains("zunemusic") || low.contains("windows.media") {
        return "Media Player".to_string();
    }

    // Strip Store `!EntryPoint` and `_PublisherFamily`
    let base = trimmed.split('!').next().unwrap_or(trimmed);
    let base = if let Some(idx) = base.rfind('_') {
        let suffix = &base[idx + 1..];
        if suffix.len() >= 10 && suffix.chars().all(|c| c.is_ascii_alphanumeric()) {
            &base[..idx]
        } else {
            base
        }
    } else {
        base
    };

    // Strip file path and `.exe` ONLY when it is an actual executable filename
    let file_name = base.rsplit(['\\', '/']).next().unwrap_or(base);
    let base = if file_name.to_ascii_lowercase().ends_with(".exe") {
        &file_name[..file_name.len() - 4]
    } else {
        file_name
    };

    let token = base
        .rsplit('.')
        .find(|seg| {
            !seg.is_empty()
                && !seg.chars().all(|c| c.is_ascii_hexdigit())
                && !matches!(
                    seg.to_ascii_lowercase().as_str(),
                    "app" | "desktop" | "win" | "com" | "org" | "net"
                )
        })
        .or_else(|| base.rsplit('.').next())
        .unwrap_or("Media");

    let spaced = split_camel_case(token).replace(['_', '-'], " ");
    let cleaned = spaced.trim();
    if cleaned.is_empty() {
        "Media Player".to_string()
    } else {
        capitalize_words(cleaned)
    }
}

fn split_camel_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 6);
    let mut prev_lower = false;
    for ch in s.chars() {
        if ch.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase();
    }
    out
}

fn capitalize_words(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn classify_source_kind(aumid: &str, display_name: &str) -> MediaSourceKind {
    let low = format!("{} {}", aumid, display_name).to_ascii_lowercase();
    if low.contains("spotify") {
        MediaSourceKind::Spotify
    } else if low.contains("chrome") {
        MediaSourceKind::Chrome
    } else if low.contains("edge") || low.contains("msedge") {
        MediaSourceKind::Edge
    } else if low.contains("firefox") || low.contains("mozilla") || low.contains("308046b0af4a39cb") {
        MediaSourceKind::Firefox
    } else if low.contains("applemusic") || low.contains("apple music") || low.contains("itunes") {
        MediaSourceKind::AppleMusic
    } else if low.contains("vlc") {
        MediaSourceKind::Vlc
    } else {
        MediaSourceKind::Generic
    }
}

/// Checks if a string looks like a Microsoft Store / MSIX AUMID (`PkgName_13charPublisherId!Entry`).
fn parse_store_package_aumid(low_aumid: &str) -> Option<(&str, &str)> {
    let family = low_aumid.split('!').next()?;
    if !low_aumid.contains('!') {
        return None;
    }
    let (pkg, pub_id) = family.rsplit_once('_')?;
    if !pkg.is_empty() && pub_id.len() == 13 && pub_id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some((family, pkg))
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct CachedAppIdentity {
    display_name: String,
    source_kind: MediaSourceKind,
    icon_bgra: Option<Vec<u8>>,
    icon_size: (u32, u32),
}

struct RunningProcesses {
    aumids: HashSet<String>,
    exe_stems: HashMap<String, String>,
    checked_at: Instant,
}

impl RunningProcesses {
    fn capture() -> Self {
        let mut aumids = HashSet::new();
        let mut exe_stems = HashMap::new();
        let mut pids = vec![0u32; 2048];
        let mut needed = 0u32;
        unsafe {
            if K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed).as_bool() {
                let count = ((needed as usize) / 4).min(pids.len());
                for &pid in &pids[..count] {
                    if pid <= 4 {
                        continue;
                    }
                    if let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                        let mut len = 0u32;
                        let r = GetApplicationUserModelId(proc_h, &mut len, PWSTR::null());
                        if r == ERROR_INSUFFICIENT_BUFFER && len > 0 && len < 512 {
                            let mut buf = vec![0u16; len as usize];
                            if GetApplicationUserModelId(
                                proc_h,
                                &mut len,
                                PWSTR(buf.as_mut_ptr()),
                            ) == ERROR_SUCCESS
                            {
                                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                                let s = String::from_utf16_lossy(&buf[..end]).to_ascii_lowercase();
                                if !s.is_empty() {
                                    aumids.insert(s);
                                }
                            }
                        }

                        let mut path_buf = [0u16; 512];
                        let mut plen = path_buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            proc_h,
                            PROCESS_NAME_WIN32,
                            PWSTR(path_buf.as_mut_ptr()),
                            &mut plen,
                        )
                        .is_ok()
                        {
                            let path_str = String::from_utf16_lossy(&path_buf[..plen as usize]);
                            if let Some(stem) = Path::new(&path_str)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .map(|s| s.to_ascii_lowercase())
                            {
                                exe_stems.entry(stem).or_insert(path_str);
                            }
                        }
                        let _ = CloseHandle(proc_h);
                    }
                }
            }
        }
        Self {
            aumids,
            exe_stems,
            checked_at: Instant::now(),
        }
    }

    fn is_aumid_alive(&self, aumid: &str) -> (Option<bool>, Option<&str>) {
        let trim = aumid.trim();
        if trim.is_empty() || (self.aumids.is_empty() && self.exe_stems.is_empty()) {
            return (None, None);
        }
        let low = trim.to_ascii_lowercase();

        // 1. Exact AppUserModelId match via GetApplicationUserModelId
        if self.aumids.contains(&low) {
            return (Some(true), None);
        }

        // 2. Microsoft Store / MSIX package check (`PkgName_13charPublisher!App`)
        if let Some((family, pkg_name)) = parse_store_package_aumid(&low) {
            if self.aumids.iter().any(|p| p.starts_with(family)) {
                return (Some(true), None);
            }
            if let Some((_, full)) = self
                .exe_stems
                .iter()
                .find(|(_, path)| path.to_ascii_lowercase().contains(pkg_name))
            {
                return (Some(true), Some(full.as_str()));
            }
            return (Some(false), None);
        }

        // 3. Chromium / Browser / Electron / Desktop AUMID matching without fragile exact equality:
        //    Handles `Chrome`, `Chrome._crx_...`, `Chrome.UserData.Profile1`, `MSEdge`, `MSEdge._crx_...`,
        //    `Brave`, `308046B0AF4A39CB` (Firefox), `Spotify.exe`, `vlc.exe`, etc.
        let browser_hint = if low == "chrome" || low.starts_with("chrome.") || low.starts_with("google.chrome") {
            Some("chrome")
        } else if low == "msedge" || low.starts_with("msedge.") || low.contains("microsoft.edge") {
            Some("msedge")
        } else if low == "firefox" || low.starts_with("firefox") || low == "308046b0af4a39cb" || low.contains("mozilla") {
            Some("firefox")
        } else if low.starts_with("brave") {
            Some("brave")
        } else if low.starts_with("opera") {
            Some("opera")
        } else if low.starts_with("vivaldi") {
            Some("vivaldi")
        } else {
            None
        };

        if let Some(b_stem) = browser_hint {
            if let Some((_, p)) = self
                .exe_stems
                .iter()
                .find(|(k, _)| k.contains(b_stem))
            {
                return (Some(true), Some(p.as_str()));
            }
            return (Some(false), None);
        }

        // 4. Explicit executable path/name (`foo.exe` or `C:\...\foo.exe`)
        if low.ends_with(".exe") {
            if let Some(stem) = Path::new(&low).file_stem().and_then(|s| s.to_str()) {
                if let Some(p) = self.exe_stems.get(stem) {
                    return (Some(true), Some(p.as_str()));
                }
                return (Some(false), None);
            }
        }

        // 5. Try fuzzy stem match against running processes; if unmatched, return inconclusive `None`
        //    so legitimate third-party players with non-standard AUMIDs are NEVER falsely rejected!
        for seg in low.split(['.', '!', '_', ' ']) {
            if seg.len() >= 3 {
                if let Some(p) = self.exe_stems.get(seg) {
                    return (Some(true), Some(p.as_str()));
                }
            }
        }

        (None, None)
    }
}

struct SubscribedSession {
    session: GlobalSystemMediaTransportControlsSession,
    key: String,
    live: Arc<AtomicBool>,
    queue: SignalQueue,
    media_token: EventRegistrationToken,
    playback_token: EventRegistrationToken,
    timeline_token: EventRegistrationToken,
}

impl Drop for SubscribedSession {
    fn drop(&mut self) {
        self.queue.forget_session(&self.live, &self.key);
        let _ = self.session.RemoveMediaPropertiesChanged(self.media_token);
        let _ = self.session.RemovePlaybackInfoChanged(self.playback_token);
        let _ = self.session.RemoveTimelinePropertiesChanged(self.timeline_token);
    }
}

struct TrackedSession {
    session: GlobalSystemMediaTransportControlsSession,
    aumid: String,
    subscription: Option<SubscribedSession>,
    clock: PlaybackClock,
    snapshot: Option<SessionSnapshot>,
    playback_seq: u64,
}

impl TrackedSession {
    fn observe(&mut self, snap: SessionSnapshot, now: Instant) {
        let track_changed = self.snapshot.as_ref().is_some_and(|old| {
            !old.title.is_empty() && !snap.title.is_empty()
                && (old.title != snap.title
                    || (!old.artist.is_empty() && !snap.artist.is_empty() && old.artist != snap.artist)
                    || (!old.album_title.is_empty() && !snap.album_title.is_empty() && old.album_title != snap.album_title))
        });
        self.clock.update(snap.timeline, snap.playback_status, snap.playback_rate, track_changed, now);
        self.snapshot = Some(snap);
    }
}

#[derive(Default)]
struct TrackedSessions {
    sessions: HashMap<String, TrackedSession>,
    next_id: u64,
}

impl TrackedSessions {
    unsafe fn bind(
        &mut self,
        sessions: Vec<(String, GlobalSystemMediaTransportControlsSession)>,
        queue: &SignalQueue,
    ) -> Vec<(String, GlobalSystemMediaTransportControlsSession)> {
        let mut keys: Vec<_> = sessions
            .iter()
            .map(|(_, session)| {
                self.sessions.iter().find_map(|(key, tracked)| {
                    (tracked.session == *session).then(|| key.clone())
                })
            })
            .collect();
        let exact: HashSet<_> = keys.iter().flatten().cloned().collect();
        let mut remaining: HashMap<&str, usize> = HashMap::new();
        for ((aumid, _), key) in sessions.iter().zip(&keys) {
            if key.is_none() {
                *remaining.entry(aumid).or_default() += 1;
            }
        }

        // GSMTC can re-create all COM proxies when its session list changes. Keep a logical
        // session across a one-to-one rebinding; identical app IDs alone cannot distinguish tabs.
        for ((aumid, _), key) in sessions.iter().zip(&mut keys) {
            if key.is_some() || remaining.get(aumid.as_str()) != Some(&1) {
                continue;
            }
            let mut matches = self.sessions.iter().filter(|(key, tracked)| {
                tracked.aumid == *aumid && !exact.contains(*key)
            });
            if let Some((previous, _)) = matches.next() {
                if matches.next().is_none() {
                    *key = Some(previous.clone());
                }
            }
        }

        let mut seen = HashSet::new();
        let mut bound = Vec::with_capacity(sessions.len());
        for ((aumid, session), key) in sessions.into_iter().zip(keys) {
            let key = key.unwrap_or_else(|| {
                let key = format!("{aumid}#{}", self.next_id);
                self.next_id += 1;
                key
            });
            let tracked = self.sessions.entry(key.clone()).or_insert_with(|| TrackedSession {
                session: session.clone(),
                aumid,
                subscription: None,
                clock: PlaybackClock::default(),
                snapshot: None,
                playback_seq: 0,
            });
            if tracked.session != session {
                // Cancel the retired proxy's callbacks before subscribing to its replacement.
                drop(tracked.subscription.take());
                tracked.session = session.clone();
            }
            if tracked.subscription.is_none() {
                tracked.subscription = subscribe_session(session.clone(), &key, queue);
            }
            seen.insert(key.clone());
            bound.push((key, session));
        }
        self.sessions.retain(|key, _| seen.contains(key));
        bound
    }

    fn expect_seek(&mut self, key: &str, position_ms: u64) {
        if let Some(session) = self.sessions.get_mut(key) {
            session.clock.expect_seek(position_ms, Instant::now());
        }
    }
}

#[derive(PartialEq, Eq)]
struct MediaPublication {
    key: String,
    title: String,
    artist: String,
    clock_generation: u64,
    session_count: usize,
    session_index: usize,
    is_live: bool,
    can_seek: bool,
    can_prev: bool,
    can_next: bool,
}

struct IdentityCache {
    map: HashMap<String, CachedAppIdentity>,
}

impl IdentityCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    fn resolve(&mut self, aumid: &str, exe_path_hint: Option<&str>) -> CachedAppIdentity {
        let cache_key = aumid.trim().to_ascii_lowercase();
        if let Some(entry) = self.map.get(&cache_key) {
            if entry.icon_bgra.is_some() || exe_path_hint.is_none() {
                return entry.clone();
            }
        }

        // Shell IShellItem / IShellItemImageFactory prefers STA; run lookup on a tiny bounded
        // one-shot STA helper only on cache miss (zero steady-state overhead).
        let aumid_own = aumid.trim().to_string();
        let exe_own = exe_path_hint.map(|s| s.to_string());
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("xflot-shell-id".into())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let shell_res = if !aumid_own.is_empty() {
                    resolve_shell_app_identity(&format!("shell:AppsFolder\\{}", aumid_own))
                } else {
                    None
                };
                let (shell_name, mut icon_opt) = shell_res.unwrap_or((None, None));
                if icon_opt.is_none() {
                    if let Some(ref path) = exe_own {
                        if let Some((_, exe_icon)) = resolve_shell_app_identity(path) {
                            icon_opt = exe_icon;
                        }
                    }
                }
                let _ = tx.send((shell_name, icon_opt));
                CoUninitialize();
            })
            .is_ok()
        {
            let (shell_name, icon_opt) = rx
                .recv_timeout(Duration::from_millis(250))
                .unwrap_or((None, None));
            let display_name = shell_name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| clean_aumid_display_name(aumid));
            let source_kind = classify_source_kind(aumid, &display_name);
            let (icon_bgra, icon_size) = match icon_opt {
                Some((bytes, sz)) => (Some(bytes), sz),
                None => (None, (0, 0)),
            };
            let entry = CachedAppIdentity {
                display_name,
                source_kind,
                icon_bgra,
                icon_size,
            };
            if !cache_key.is_empty() {
                self.map.insert(cache_key, entry.clone());
            }
            return entry;
        }

        let display_name = clean_aumid_display_name(aumid);
        let source_kind = classify_source_kind(aumid, &display_name);
        CachedAppIdentity {
            display_name,
            source_kind,
            icon_bgra: None,
            icon_size: (0, 0),
        }
    }
}

unsafe fn resolve_shell_app_identity(
    parsing_name: &str,
) -> Option<(Option<String>, Option<(Vec<u8>, (u32, u32))>)> {
    let hstr = HSTRING::from(parsing_name);
    let item: IShellItem = SHCreateItemFromParsingName(&hstr, None).ok()?;

    let display_name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(|pw| {
        if pw.is_null() {
            None
        } else {
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const _));
            s
        }
    });

    let icon = item
        .cast::<IShellItemImageFactory>()
        .ok()
        .and_then(|factory| {
            factory
                .GetImage(SIZE { cx: 32, cy: 32 }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
                .ok()
                .and_then(|hbmp| hbitmap_to_pbgra(hbmp))
        });

    Some((display_name, icon))
}

unsafe fn hbitmap_to_pbgra(hbmp: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<(Vec<u8>, (u32, u32))> {
    let mut bm = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(hbmp.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut _),
    ) == 0
    {
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        return None;
    }

    let w = bm.bmWidth.max(0) as u32;
    let h = bm.bmHeight.max(0) as u32;
    if w == 0 || h == 0 || w > 256 || h > 256 {
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let hdc = CreateCompatibleDC(None);
    let rows = GetDIBits(
        hdc,
        hbmp,
        0,
        h,
        Some(pixels.as_mut_ptr().cast()),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);
    let _ = DeleteObject(HGDIOBJ(hbmp.0));
    if rows == 0 {
        return None;
    }

    let any_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
    if !any_alpha {
        let any_rgb = pixels.chunks_exact(4).any(|p| p[0] > 2 || p[1] > 2 || p[2] > 2);
        if !any_rgb {
            return None;
        }
        for p in pixels.chunks_exact_mut(4) {
            if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                p[3] = 255;
            }
        }
    } else {
        let is_straight = pixels
            .chunks_exact(4)
            .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
        if is_straight {
            for p in pixels.chunks_exact_mut(4) {
                let a = p[3] as u16;
                p[0] = ((p[0] as u16 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u16 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u16 * a + 127) / 255) as u8;
            }
        }
    }

    Some((pixels, (w, h)))
}

/// Waits for a WinRT `IAsyncOperation<T>` using its completion callback with a hard timeout
/// so slow or stalled provider streams never freeze the GSMTC media loop.
fn await_async_bounded<T>(op: &IAsyncOperation<T>, timeout: Duration) -> Option<T>
where
    T: windows::core::RuntimeType + 'static,
{
    if let Ok(st) = op.Status() {
        if st == AsyncStatus::Completed {
            return op.GetResults().ok();
        }
        if st != AsyncStatus::Started {
            return None;
        }
    }
    let (tx, rx) = mpsc::channel();
    if op
        .SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
            let _ = tx.send(());
            Ok(())
        }))
        .is_err()
    {
        return op.get().ok();
    }
    if op.Status().ok() == Some(AsyncStatus::Completed) {
        return op.GetResults().ok();
    }
    let _ = rx.recv_timeout(timeout);
    if op.Status().ok() == Some(AsyncStatus::Completed) {
        op.GetResults().ok()
    } else {
        let _ = op.Cancel();
        None
    }
}

struct SessionManagerConn {
    mgr: GlobalSystemMediaTransportControlsSessionManager,
    sc_tok: windows::core::Result<EventRegistrationToken>,
    cs_tok: windows::core::Result<EventRegistrationToken>,
}

impl SessionManagerConn {
    unsafe fn connect(queue: &SignalQueue, generation: &Arc<AtomicU64>) -> Option<Self> {
        let op = GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?;
        let mgr = await_async_bounded(&op, Duration::from_millis(1200))?;

        let q_sc = queue.clone();
        let g_sc = generation.clone();
        let sc_tok = mgr.SessionsChanged(&TypedEventHandler::<
            GlobalSystemMediaTransportControlsSessionManager,
            SessionsChangedEventArgs,
        >::new(move |_, _| {
            g_sc.fetch_add(1, Ordering::AcqRel);
            q_sc.push(MediaCmd::Reconcile);
            Ok(())
        }));

        let q_cs = queue.clone();
        let g_cs = generation.clone();
        let cs_tok = mgr.CurrentSessionChanged(&TypedEventHandler::<
            GlobalSystemMediaTransportControlsSessionManager,
            CurrentSessionChangedEventArgs,
        >::new(move |_, _| {
            g_cs.fetch_add(1, Ordering::AcqRel);
            q_cs.push(MediaCmd::Reconcile);
            Ok(())
        }));

        Some(Self { mgr, sc_tok, cs_tok })
    }
}

impl Drop for SessionManagerConn {
    fn drop(&mut self) {
        if let Ok(tok) = self.sc_tok {
            let _ = self.mgr.RemoveSessionsChanged(tok);
        }
        if let Ok(tok) = self.cs_tok {
            let _ = self.mgr.RemoveCurrentSessionChanged(tok);
        }
    }
}

unsafe fn run_gsmtc_loop(
    controller_id: u64,
    bus: EventBus,
    mut cfg: MediaConfig,
    queue: SignalQueue,
    shutdown: Arc<AtomicBool>,
) {
    let generation = Arc::new(AtomicU64::new(1));
    let mut registry = SessionRegistry::new();
    let mut id_cache = IdentityCache::new();
    let mut thumb_cache: HashMap<(String, String, String), Option<Vec<u8>>> = HashMap::new();
    let mut tracked = TrackedSessions::default();
    let mut proc_cache: Option<RunningProcesses> = None;

    let mut conn: Option<SessionManagerConn> = None;
    for retry_ms in [0u64, 200, 600] {
        if shutdown.load(Ordering::Acquire) {
            return;
        }
        if retry_ms > 0 {
            std::thread::sleep(Duration::from_millis(retry_ms));
        }
        conn = SessionManagerConn::connect(&queue, &generation);
        if conn.is_some() {
            break;
        }
    }

    let mut active_sessions: Vec<(String, GlobalSystemMediaTransportControlsSession)> = Vec::new();
    let mut selected_idx: usize = 0;
    let mut need_reconcile = true;
    let mut last_publication = None;

    while !shutdown.load(Ordering::Acquire) {
        if need_reconcile {
            need_reconcile = false;
            // Reconnect manager cleanly with bounded retries if disconnected
            if conn.is_none() {
                for retry_ms in [100u64, 400] {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(retry_ms));
                    conn = SessionManagerConn::connect(&queue, &generation);
                    if conn.is_some() {
                        break;
                    }
                }
            }

            if let Some(ref c) = conn {
                let pass_gen = generation.load(Ordering::Acquire);
                let ok = reconcile_and_publish(
                    controller_id,
                    &c.mgr,
                    &cfg,
                    &mut registry,
                    &mut id_cache,
                    &mut thumb_cache,
                    &mut tracked,
                    &mut proc_cache,
                    &mut active_sessions,
                    &mut selected_idx,
                    &mut last_publication,
                    &bus,
                    &queue,
                    &generation,
                    pass_gen,
                );
                if !ok {
                    // Manager disconnected: tear down cleanly so next pass reconnects
                    tracked.sessions.clear();
                    conn = None;
                    last_publication = None;
                    need_reconcile = true;
                    continue;
                }
            }
        }

        // Wait cleanly without busy-looping; wake periodically if paused/expiry tracking active or recovery needed
        let wait_dur = if conn.is_none() {
            Duration::from_millis(1500)
        } else {
            Duration::from_millis(5000)
        };

        let (cmds, rec_sig, closed) = queue.wait_and_drain(wait_dur);
        if closed || shutdown.load(Ordering::Acquire) {
            break;
        }
        if rec_sig {
            need_reconcile = true;
        }

        for cmd in cmds {
            match cmd {
                MediaCmd::Shutdown => {
                    shutdown.store(true, Ordering::Release);
                    break;
                }
                MediaCmd::UpdateConfig(new_cfg) => {
                    cfg = new_cfg;
                    need_reconcile = true;
                }
                MediaCmd::Reconcile => {
                    need_reconcile = true;
                }
                MediaCmd::SwitchSession => {
                    if !active_sessions.is_empty() {
                        selected_idx = (selected_idx + 1) % active_sessions.len();
                        registry.select_key(Some(active_sessions[selected_idx].0.clone()));
                        need_reconcile = true;
                    }
                }
                MediaCmd::PlayPause(_)
                | MediaCmd::Next(_)
                | MediaCmd::Prev(_)
                | MediaCmd::SeekMs(_, _) => {
                    let (expected_key, kind) = match cmd {
                        MediaCmd::PlayPause(k) => (k, TargetedCmdKind::PlayPause),
                        MediaCmd::Next(k) => (k, TargetedCmdKind::Next),
                        MediaCmd::Prev(k) => (k, TargetedCmdKind::Prev),
                        MediaCmd::SeekMs(k, ms) => (k, TargetedCmdKind::SeekMs(ms)),
                        _ => unreachable!(),
                    };
                    let ok = execute_targeted_command(
                        &active_sessions,
                        selected_idx,
                        expected_key.as_deref(),
                        kind,
                        &queue,
                    );
                    if !ok {
                        bus.push(AppEvent::MediaCommandFailed { controller_id });
                    } else if let TargetedCmdKind::SeekMs(ms) = kind {
                        if let Some(key) = expected_key.as_ref().or_else(|| active_sessions.get(selected_idx).map(|(key, _)| key)) {
                            tracked.expect_seek(key, ms);
                        }
                    }
                    need_reconcile = true;
                }
                MediaCmd::GetSessions(reply) => {
                    let list = build_session_info_list(
                        &active_sessions,
                        selected_idx,
                        &tracked,
                    );
                    let _ = reply.send(list);
                }
                MediaCmd::SelectSessionKey(key, reply) => {
                    if let Some(pos) = active_sessions.iter().position(|(k, _)| k == &key) {
                        selected_idx = pos;
                        registry.select_key(Some(key.clone()));
                        let list = build_session_info_list(
                            &active_sessions,
                            selected_idx,
                            &tracked,
                        );
                        if let Some(info) = list.into_iter().find(|i| i.key == key) {
                            let _ = reply.send(Ok(info));
                        } else {
                            let _ = reply.send(Err("Session no longer active".to_string()));
                        }
                        need_reconcile = true;
                    } else {
                        let _ = reply.send(Err(format!("Media session '{}' not found", key)));
                    }
                }
                MediaCmd::ConfirmedAction {
                    session_key,
                    action,
                    reply,
                } => {
                    let outcome = execute_confirmed_bridge_command(
                        &active_sessions,
                        selected_idx,
                        session_key.as_deref(),
                        action,
                        &queue,
                        &mut tracked,
                    );
                    let _ = reply.send(outcome);
                    need_reconcile = true;
                }
            }
        }

        // Periodic lightweight reconciliation when sessions exist (catches missed end/close/expiry)
        if !need_reconcile
            && (!active_sessions.is_empty() || conn.as_ref().is_none_or(|c| c.sc_tok.is_err()))
        {
            need_reconcile = true;
        }
    }

    tracked.sessions.clear();
    drop(conn);
}

#[allow(clippy::too_many_arguments)]
unsafe fn reconcile_and_publish(
    controller_id: u64,
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
    cfg: &MediaConfig,
    registry: &mut SessionRegistry,
    id_cache: &mut IdentityCache,
    thumb_cache: &mut HashMap<(String, String, String), Option<Vec<u8>>>,
    tracked: &mut TrackedSessions,
    proc_cache: &mut Option<RunningProcesses>,
    active_sessions: &mut Vec<(String, GlobalSystemMediaTransportControlsSession)>,
    selected_idx: &mut usize,
    last_publication: &mut Option<MediaPublication>,
    bus: &EventBus,
    queue: &SignalQueue,
    generation: &Arc<AtomicU64>,
    pass_gen: u64,
) -> bool {
    let Ok(list) = mgr.GetSessions() else {
        tracked.sessions.clear();
        active_sessions.clear();
        *selected_idx = 0;
        *last_publication = None;
        registry.select_key(None);
        bus.push(AppEvent::MediaCleared { controller_id });
        return false;
    };

    let os_current = mgr.GetCurrentSession().ok();

    let count = list.Size().unwrap_or(0);
    let now = Instant::now();
    let should_refresh_procs = proc_cache
        .as_ref()
        .map(|p| now.duration_since(p.checked_at) >= Duration::from_millis(600))
        .unwrap_or(true);
    if should_refresh_procs && count > 0 {
        *proc_cache = Some(RunningProcesses::capture());
    }

    let mut raw_sessions = Vec::new();
    for i in 0..count {
        if let Ok(sess) = list.GetAt(i) {
            if let Ok(aumid) = sess.SourceAppUserModelId() {
                raw_sessions.push((aumid.to_string(), sess));
            }
        }
    }
    if generation.load(Ordering::Acquire) != pass_gen {
        queue.push(MediaCmd::Reconcile);
        return true;
    }
    let raw_sessions = tracked.bind(raw_sessions, queue);

    let mut snapshots = Vec::new();
    let mut session_map: HashMap<String, GlobalSystemMediaTransportControlsSession> = HashMap::new();
    let mut os_current_key: Option<String> = None;

    for (key, sess) in raw_sessions {
        if generation.load(Ordering::Acquire) != pass_gen {
            queue.push(MediaCmd::Reconcile);
            return true;
        }
        let playback_seq = queue.session_seq(&key, SessionSignal::Playback);
        let Some(mut snap) = read_session_snapshot(
            &sess,
            &key,
            proc_cache.as_ref(),
            id_cache,
        ) else {
            continue;
        };

        if generation.load(Ordering::Acquire) != pass_gen || queue.session_seq(&key, SessionSignal::Playback) != playback_seq {
            queue.push(MediaCmd::Reconcile);
            return true;
        }

        if snap.playback_status == PlaybackStateKind::Closed {
            continue;
        }

        // Preserve previous known track metadata during brief mid-track transitions
        if snap.title.trim().is_empty()
            && matches!(snap.playback_status, PlaybackStateKind::Playing | PlaybackStateKind::Changing)
        {
            if let Some((prev_title, prev_artist)) = registry.cached_meta(&key) {
                snap.title = prev_title.clone();
                if snap.artist.trim().is_empty() {
                    snap.artist = prev_artist.clone();
                }
            }
        }

        if os_current.as_ref() == Some(&sess) {
            os_current_key = Some(key.clone());
        }
        if let Some(session) = tracked.sessions.get_mut(&key) {
            session.observe(snap.clone(), Instant::now());
            session.playback_seq = playback_seq;
        }
        session_map.insert(key.clone(), sess);
        snapshots.push(snap);
    }

    if os_current_key.is_none() {
        // The current-session getter may return another proxy for the same logical session.
        if let Some(aumid) = os_current.and_then(|session| session.SourceAppUserModelId().ok()) {
            let aumid = aumid.to_string();
            let mut matching = snapshots.iter().filter(|snap| snap.aumid == aumid);
            if let Some(current) = matching.next() {
                if matching.next().is_none() {
                    os_current_key = Some(current.key.clone());
                }
            }
        }
    }
    let ranked = registry.reconcile(&snapshots, os_current_key.as_deref(), cfg, Instant::now());
    if ranked.valid.is_empty() {
        let had_any = !active_sessions.is_empty() || last_publication.is_some();
        active_sessions.clear();
        *selected_idx = 0;
        *last_publication = None;
        if had_any {
            bus.push(AppEvent::MediaCleared { controller_id });
        }
        return true;
    }

    let mut new_active = Vec::with_capacity(ranked.valid.len());
    for snap in &ranked.valid {
        if let Some(s) = session_map.get(&snap.key) {
            new_active.push((snap.key.clone(), s.clone()));
        }
    }
    *active_sessions = new_active;
    *selected_idx = ranked.selected_index.min(active_sessions.len().saturating_sub(1));

    let Some(sel_snap) = ranked.valid.get(*selected_idx) else {
        bus.push(AppEvent::MediaCleared { controller_id });
        return true;
    };
    let Some((_, sel_sess)) = active_sessions.get(*selected_idx) else {
        bus.push(AppEvent::MediaCleared { controller_id });
        return true;
    };
    let selected = &tracked.sessions[&sel_snap.key];
    let clock = selected.clock.anchor();
    let id = id_cache.resolve(&sel_snap.aumid, None);
    let is_live = classify_live_stream(sel_snap);
    let display_title = if sel_snap.title.trim().is_empty() {
        id.display_name.clone()
    } else {
        sel_snap.title.clone()
    };
    let display_artist = if sel_snap.artist.trim().is_empty() {
        id.display_name.clone()
    } else {
        sel_snap.artist.clone()
    };
    let can_seek = sel_snap.can_seek && clock.duration_ms() > 0 && !is_live;
    let publication = MediaPublication {
        key: sel_snap.key.clone(),
        title: display_title,
        artist: display_artist,
        clock_generation: selected.clock.generation(),
        session_count: active_sessions.len(),
        session_index: *selected_idx,
        is_live,
        can_seek,
        can_prev: sel_snap.can_prev,
        can_next: sel_snap.can_next,
    };
    if last_publication.as_ref() == Some(&publication) {
        return true;
    }

    // Cached + strictly bounded thumbnail read so slow streams NEVER block media detection
    let thumb_key = (
        sel_snap.key.clone(),
        sel_snap.title.clone(),
        sel_snap.artist.clone(),
    );
    let artwork = if let Some(cached) = thumb_cache.get(&thumb_key) {
        cached.clone()
    } else {
        let fetched = sel_sess
            .TryGetMediaPropertiesAsync()
            .ok()
            .and_then(|op| await_async_bounded(&op, Duration::from_millis(350)))
            .and_then(|props| props.Thumbnail().ok())
            .and_then(|thumb| read_thumbnail_bytes_bounded(thumb));
        if thumb_cache.len() >= 16 {
            thumb_cache.clear();
        }
        thumb_cache.insert(thumb_key, fetched.clone());
        fetched
    };

    if generation.load(Ordering::Acquire) != pass_gen
        || queue.session_seq(&sel_snap.key, SessionSignal::Playback) != selected.playback_seq
    {
        queue.push(MediaCmd::Reconcile);
        return true;
    }

    if let Ok(info) = sel_sess.GetPlaybackInfo() {
        if info.PlaybackStatus().ok() == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed) {
            queue.push(MediaCmd::Reconcile);
            bus.push(AppEvent::MediaCleared { controller_id });
            return true;
        }
    }

    bus.push(AppEvent::MediaUpdated {
        controller_id,
        session_key: publication.key.clone(),
        title: publication.title.clone(),
        artist: publication.artist.clone(),
        clock,
        is_live,
        source_app: sel_snap.aumid.clone(),
        source_label: id.display_name,
        source_kind: id.source_kind,
        source_icon_bgra: id.icon_bgra,
        source_icon_size: id.icon_size,
        session_count: active_sessions.len(),
        session_index: *selected_idx,
        can_seek,
        can_prev: sel_snap.can_prev,
        can_next: sel_snap.can_next,
        artwork,
    });
    *last_publication = Some(publication);
    true
}

#[derive(Debug, Clone, Copy)]
enum TargetedCmdKind {
    PlayPause,
    Next,
    Prev,
    SeekMs(u64),
}

unsafe fn read_status_kind(sess: &GlobalSystemMediaTransportControlsSession) -> Option<PlaybackStateKind> {
    let info = sess.GetPlaybackInfo().ok()?;
    match info.PlaybackStatus().ok()? {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed => Some(PlaybackStateKind::Closed),
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Opened => Some(PlaybackStateKind::Opened),
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Changing => Some(PlaybackStateKind::Changing),
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped => Some(PlaybackStateKind::Stopped),
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => Some(PlaybackStateKind::Playing),
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => Some(PlaybackStateKind::Paused),
        _ => None,
    }
}

/// Executes a native WinRT GSMTC command on the exact session matching `expected_key` (or `selected_idx`),
/// verifying control support, awaiting completion, and confirming actual playback transition.
unsafe fn execute_targeted_command(
    active_sessions: &[(String, GlobalSystemMediaTransportControlsSession)],
    selected_idx: usize,
    expected_key: Option<&str>,
    kind: TargetedCmdKind,
    queue: &SignalQueue,
) -> bool {
    let (key, sess) = if let Some(ek) = expected_key {
        let Some(picked) = active_sessions.iter().find(|(k, _)| k == ek) else {
            return false;
        };
        picked
    } else {
        let Some(picked) = active_sessions.get(selected_idx) else {
            return false;
        };
        picked
    };

    let Ok(info) = sess.GetPlaybackInfo() else {
        return false;
    };
    let Some(status_before) = read_status_kind(sess) else {
        return false;
    };
    if status_before == PlaybackStateKind::Closed {
        return false;
    }
    let Ok(ctrls) = info.Controls() else {
        return false;
    };

    match kind {
        TargetedCmdKind::Next => {
            if !ctrls.IsNextEnabled().unwrap_or(false) {
                return false;
            }
            return sess
                .TrySkipNextAsync()
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
        }
        TargetedCmdKind::Prev => {
            if !ctrls.IsPreviousEnabled().unwrap_or(false) {
                return false;
            }
            return sess
                .TrySkipPreviousAsync()
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
        }
        TargetedCmdKind::SeekMs(ms) => {
            if !ctrls.IsPlaybackPositionEnabled().unwrap_or(false) {
                return false;
            }
            let ticks = seek_ticks(sess, ms);
            return sess
                .TryChangePlaybackPositionAsync(ticks)
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
        }
        TargetedCmdKind::PlayPause => {}
    }

    let can_play = ctrls.IsPlayEnabled().unwrap_or(false);
    let can_pause = ctrls.IsPauseEnabled().unwrap_or(false);
    let can_toggle = ctrls.IsPlayPauseToggleEnabled().unwrap_or(false);
    let (op_kind, target_playing) = choose_play_pause_op(status_before, can_play, can_pause, can_toggle);

    let seq_before = queue.session_seq(key, SessionSignal::Playback);
    let native_ok = match op_kind {
        PlayPauseOp::UsePlay => sess
            .TryPlayAsync()
            .ok()
            .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
            .unwrap_or(false),
        PlayPauseOp::UsePause => sess
            .TryPauseAsync()
            .ok()
            .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
            .unwrap_or(false),
        PlayPauseOp::UseToggle => sess
            .TryTogglePlayPauseAsync()
            .ok()
            .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
            .unwrap_or(false),
        PlayPauseOp::Unsupported => return false,
    };

    if !native_ok {
        return false;
    }

    // Confirm playback actually changed via PlaybackInfoChanged + re-read GetPlaybackInfo().
    // Also pause briefly to detect instant `Playing -> Paused` bounces unless interrupted by a newer command.
    let (ev_seen, interrupted) = queue.wait_for_session_signal(key, SessionSignal::Playback, seq_before, Duration::from_millis(450));
    if !interrupted && ev_seen && !queue.has_pending_cmds() {
        let seq_mid = queue.session_seq(key, SessionSignal::Playback);
        let _ = queue.wait_for_session_signal(key, SessionSignal::Playback, seq_mid, Duration::from_millis(160));
    }

    let confirmed_status = read_status_kind(sess);
    confirm_playback_outcome(true, target_playing, confirmed_status)
}

fn status_kind_label(s: PlaybackStateKind) -> &'static str {
    match s {
        PlaybackStateKind::Closed => "Closed",
        PlaybackStateKind::Opened => "Opened",
        PlaybackStateKind::Changing => "Changing",
        PlaybackStateKind::Stopped => "Stopped",
        PlaybackStateKind::Playing => "Playing",
        PlaybackStateKind::Paused => "Paused",
    }
}

fn build_session_info_list(
    active_sessions: &[(String, GlobalSystemMediaTransportControlsSession)],
    selected_idx: usize,
    tracked: &TrackedSessions,
) -> Vec<MediaSessionInfo> {
    let mut out = Vec::with_capacity(active_sessions.len());
    let now = Instant::now();
    for (idx, (key, _)) in active_sessions.iter().enumerate() {
        if let Some(session) = tracked.sessions.get(key) {
            let Some(snap) = &session.snapshot else { continue };
            let clock = session.clock.anchor();
            out.push(MediaSessionInfo {
                key: snap.key.clone(),
                app_id: snap.aumid.clone(),
                display_name: snap.display_name.clone(),
                title: snap.title.clone(),
                artist: snap.artist.clone(),
                album_title: snap.album_title.clone(),
                playback_status: status_kind_label(snap.playback_status).to_string(),
                is_playing: clock.is_playing(),
                is_live: classify_live_stream(snap),
                position_ms: clock.position_ms(now),
                duration_ms: clock.duration_ms(),
                can_play: snap.can_play,
                can_pause: snap.can_pause,
                can_seek: snap.can_seek && clock.duration_ms() > 0,
                can_prev: snap.can_prev,
                can_next: snap.can_next,
                selected: idx == selected_idx,
            });
        }
    }
    out
}

unsafe fn execute_confirmed_bridge_command(
    active_sessions: &[(String, GlobalSystemMediaTransportControlsSession)],
    selected_idx: usize,
    expected_key: Option<&str>,
    action: ConfirmedMediaAction,
    queue: &SignalQueue,
    tracked: &mut TrackedSessions,
) -> MediaCommandOutcome {
    let picked = if let Some(ek) = expected_key {
        active_sessions.iter().find(|(k, _)| k == ek)
    } else {
        active_sessions.get(selected_idx)
    };
    let Some((key, sess)) = picked else {
        return MediaCommandOutcome {
            ok: false,
            supported: false,
            session_key: expected_key.map(|s| s.to_string()),
            confirmed_status: "None".to_string(),
            is_playing: false,
            position_ms: None,
            error: Some("No active media session available".to_string()),
        };
    };
    let Ok(info) = sess.GetPlaybackInfo() else {
        return MediaCommandOutcome {
            ok: false,
            supported: false,
            session_key: Some(key.clone()),
            confirmed_status: "Unknown".to_string(),
            is_playing: false,
            position_ms: None,
            error: Some("Failed to read session playback info".to_string()),
        };
    };
    let Some(status_before) = read_status_kind(sess) else {
        return MediaCommandOutcome {
            ok: false,
            supported: false,
            session_key: Some(key.clone()),
            confirmed_status: "Closed".to_string(),
            is_playing: false,
            position_ms: None,
            error: Some("Media session is closed".to_string()),
        };
    };
    let Ok(ctrls) = info.Controls() else {
        return MediaCommandOutcome {
            ok: false,
            supported: false,
            session_key: Some(key.clone()),
            confirmed_status: status_kind_label(status_before).to_string(),
            is_playing: status_before == PlaybackStateKind::Playing,
            position_ms: None,
            error: Some("Session did not expose playback capabilities".to_string()),
        };
    };

    let can_play = ctrls.IsPlayEnabled().unwrap_or(false);
    let can_pause = ctrls.IsPauseEnabled().unwrap_or(false);
    let can_toggle = ctrls.IsPlayPauseToggleEnabled().unwrap_or(false);
    let can_next = ctrls.IsNextEnabled().unwrap_or(false);
    let can_prev = ctrls.IsPreviousEnabled().unwrap_or(false);
    let can_seek = ctrls.IsPlaybackPositionEnabled().unwrap_or(false);

    let seq_before = queue.session_seq(key, SessionSignal::Playback);
    match action {
        ConfirmedMediaAction::Play => {
            if status_before == PlaybackStateKind::Playing {
                return MediaCommandOutcome {
                    ok: true,
                    supported: true,
                    session_key: Some(key.clone()),
                    confirmed_status: "Playing".to_string(),
                    is_playing: true,
                    position_ms: None,
                    error: None,
                };
            }
            let op_res = if can_play {
                sess.TryPlayAsync()
            } else if can_toggle {
                sess.TryTogglePlayPauseAsync()
            } else {
                return MediaCommandOutcome {
                    ok: false,
                    supported: false,
                    session_key: Some(key.clone()),
                    confirmed_status: status_kind_label(status_before).to_string(),
                    is_playing: false,
                    position_ms: None,
                    error: Some("Session does not support Play".to_string()),
                };
            };
            let native_ok = op_res
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
            let _ = queue.wait_for_session_signal(key, SessionSignal::Playback, seq_before, Duration::from_millis(450));
            let st = read_status_kind(sess).unwrap_or(status_before);
            let ok = confirm_playback_outcome(native_ok, true, Some(st));
            MediaCommandOutcome {
                ok,
                supported: true,
                session_key: Some(key.clone()),
                confirmed_status: status_kind_label(st).to_string(),
                is_playing: st == PlaybackStateKind::Playing,
                position_ms: None,
                error: if ok { None } else { Some(format!("Session remained {:?}", st)) },
            }
        }
        ConfirmedMediaAction::Pause => {
            if matches!(status_before, PlaybackStateKind::Paused | PlaybackStateKind::Stopped) {
                return MediaCommandOutcome {
                    ok: true,
                    supported: true,
                    session_key: Some(key.clone()),
                    confirmed_status: status_kind_label(status_before).to_string(),
                    is_playing: false,
                    position_ms: None,
                    error: None,
                };
            }
            let op_res = if can_pause {
                sess.TryPauseAsync()
            } else if can_toggle {
                sess.TryTogglePlayPauseAsync()
            } else {
                return MediaCommandOutcome {
                    ok: false,
                    supported: false,
                    session_key: Some(key.clone()),
                    confirmed_status: status_kind_label(status_before).to_string(),
                    is_playing: status_before == PlaybackStateKind::Playing,
                    position_ms: None,
                    error: Some("Session does not support Pause".to_string()),
                };
            };
            let native_ok = op_res
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
            let _ = queue.wait_for_session_signal(key, SessionSignal::Playback, seq_before, Duration::from_millis(450));
            let st = read_status_kind(sess).unwrap_or(status_before);
            let ok = confirm_playback_outcome(native_ok, false, Some(st));
            MediaCommandOutcome {
                ok,
                supported: true,
                session_key: Some(key.clone()),
                confirmed_status: status_kind_label(st).to_string(),
                is_playing: st == PlaybackStateKind::Playing,
                position_ms: None,
                error: if ok { None } else { Some(format!("Session remained {:?}", st)) },
            }
        }
        ConfirmedMediaAction::Next => {
            if !can_next {
                return MediaCommandOutcome {
                    ok: false,
                    supported: false,
                    session_key: Some(key.clone()),
                    confirmed_status: status_kind_label(status_before).to_string(),
                    is_playing: status_before == PlaybackStateKind::Playing,
                    position_ms: None,
                    error: Some("Session does not support Next".to_string()),
                };
            }
            let ok = sess
                .TrySkipNextAsync()
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
            let st = read_status_kind(sess).unwrap_or(status_before);
            MediaCommandOutcome {
                ok,
                supported: true,
                session_key: Some(key.clone()),
                confirmed_status: status_kind_label(st).to_string(),
                is_playing: st == PlaybackStateKind::Playing,
                position_ms: None,
                error: if ok { None } else { Some("Skip next failed".to_string()) },
            }
        }
        ConfirmedMediaAction::Prev => {
            if !can_prev {
                return MediaCommandOutcome {
                    ok: false,
                    supported: false,
                    session_key: Some(key.clone()),
                    confirmed_status: status_kind_label(status_before).to_string(),
                    is_playing: status_before == PlaybackStateKind::Playing,
                    position_ms: None,
                    error: Some("Session does not support Previous".to_string()),
                };
            }
            let ok = sess
                .TrySkipPreviousAsync()
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
            let st = read_status_kind(sess).unwrap_or(status_before);
            MediaCommandOutcome {
                ok,
                supported: true,
                session_key: Some(key.clone()),
                confirmed_status: status_kind_label(st).to_string(),
                is_playing: st == PlaybackStateKind::Playing,
                position_ms: None,
                error: if ok { None } else { Some("Skip previous failed".to_string()) },
            }
        }
        ConfirmedMediaAction::SeekMs(ms) => {
            if !can_seek {
                return MediaCommandOutcome {
                    ok: false,
                    supported: false,
                    session_key: Some(key.clone()),
                    confirmed_status: status_kind_label(status_before).to_string(),
                    is_playing: status_before == PlaybackStateKind::Playing,
                    position_ms: None,
                    error: Some("Session does not support Seek".to_string()),
                };
            }
            let seq = queue.session_seq(key, SessionSignal::Timeline);
            let ticks = seek_ticks(sess, ms);
            let ok = sess
                .TryChangePlaybackPositionAsync(ticks)
                .ok()
                .and_then(|op| await_async_bounded(&op, Duration::from_millis(900)))
                .unwrap_or(false);
            if ok {
                let _ = queue.wait_for_session_signal(key, SessionSignal::Timeline, seq, Duration::from_millis(200));
            }
            let st = read_status_kind(sess).unwrap_or(status_before);
            let mut position_ms = None;
            if let Some(session) = tracked.sessions.get_mut(key).filter(|_| ok) {
                let timeline = read_timeline(sess);
                let now = Instant::now();
                session.clock.expect_seek(ms, now);
                let rate = info.PlaybackRate().ok().and_then(|reference| reference.Value().ok());
                session.clock.update(timeline, st, rate, false, now);
                if !session.clock.seek_is_pending() {
                    position_ms = Some(session.clock.anchor().position_ms(now));
                }
            }
            MediaCommandOutcome {
                ok,
                supported: true,
                session_key: Some(key.clone()),
                confirmed_status: status_kind_label(st).to_string(),
                is_playing: st == PlaybackStateKind::Playing,
                position_ms,
                error: if ok { None } else { Some("Seek rejected by media session".to_string()) },
            }
        }
    }
}

unsafe fn subscribe_session(
    sess: GlobalSystemMediaTransportControlsSession,
    key: &str,
    queue: &SignalQueue,
) -> Option<SubscribedSession> {
    let live = Arc::new(AtomicBool::new(true));
    let q1 = queue.clone();
    let live1 = live.clone();
    let media_token = sess
        .MediaPropertiesChanged(&TypedEventHandler::<
            GlobalSystemMediaTransportControlsSession,
            MediaPropertiesChangedEventArgs,
        >::new(move |_, _| {
            q1.notify_session_changed(&live1, None);
            Ok(())
        }))
        .ok()?;

    let q2 = queue.clone();
    let live2 = live.clone();
    let playback_key = key.to_owned();
    let playback_token = match sess.PlaybackInfoChanged(&TypedEventHandler::<
        GlobalSystemMediaTransportControlsSession,
        PlaybackInfoChangedEventArgs,
    >::new(move |_, _| {
        q2.notify_session_changed(&live2, Some((&playback_key, SessionSignal::Playback)));
        Ok(())
    })) {
        Ok(t) => t,
        Err(_) => {
            queue.forget_session(&live, key);
            let _ = sess.RemoveMediaPropertiesChanged(media_token);
            return None;
        }
    };

    let q3 = queue.clone();
    let live3 = live.clone();
    let timeline_key = key.to_owned();
    let timeline_token = match sess.TimelinePropertiesChanged(&TypedEventHandler::<
        GlobalSystemMediaTransportControlsSession,
        TimelinePropertiesChangedEventArgs,
    >::new(move |_, _| {
        q3.notify_session_changed(&live3, Some((&timeline_key, SessionSignal::Timeline)));
        Ok(())
    })) {
        Ok(t) => t,
        Err(_) => {
            queue.forget_session(&live, key);
            let _ = sess.RemoveMediaPropertiesChanged(media_token);
            let _ = sess.RemovePlaybackInfoChanged(playback_token);
            return None;
        }
    };

    Some(SubscribedSession {
        session: sess,
        key: key.to_owned(),
        live,
        queue: queue.clone(),
        media_token,
        playback_token,
        timeline_token,
    })
}

fn read_timeline(session: &GlobalSystemMediaTransportControlsSession) -> Option<TimelineSnapshot> {
    const TICKS_PER_MS: i64 = 10_000;
    const UNIX_EPOCH_FILETIME: i64 = 116_444_736_000_000_000;
    let timeline = session.GetTimelineProperties().ok()?;
    let observed_at = Instant::now();
    let utc_now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
    let start = timeline.StartTime().ok()?.Duration;
    let end = timeline.EndTime().ok()?.Duration;
    let position = timeline.Position().ok()?.Duration;
    let source_time = timeline.LastUpdatedTime().ok().and_then(|updated| {
        let utc_ticks = i64::try_from(utc_now?.as_nanos() / 100).ok()? + UNIX_EPOCH_FILETIME;
        let ticks = updated.UniversalTime;
        // Missing dates, malformed dates and large UTC clock shifts cannot define an anchor.
        let age_ticks = utc_ticks.checked_sub(ticks)?;
        if !(-TICKS_PER_MS * 1000..=TICKS_PER_MS * 86_400_000).contains(&age_ticks) {
            return None;
        }
        Some((ticks, Duration::from_nanos(age_ticks.max(0) as u64 * 100)))
    });
    Some(TimelineSnapshot {
        position_ms: (position.saturating_sub(start).max(0) / TICKS_PER_MS) as u64,
        duration_ms: (end.saturating_sub(start).max(0) / TICKS_PER_MS) as u64,
        observed_at,
        source_time,
    })
}

fn seek_ticks(session: &GlobalSystemMediaTransportControlsSession, position_ms: u64) -> i64 {
    let start = session.GetTimelineProperties().ok()
        .and_then(|timeline| timeline.StartTime().ok())
        .map_or(0, |start| start.Duration);
    let position = i64::try_from(position_ms).unwrap_or(i64::MAX);
    start.saturating_add(position.saturating_mul(10_000))
}

unsafe fn read_session_snapshot(
    sess: &GlobalSystemMediaTransportControlsSession,
    key: &str,
    procs: Option<&RunningProcesses>,
    id_cache: &mut IdentityCache,
) -> Option<SessionSnapshot> {
    let aumid = sess.SourceAppUserModelId().ok()?.to_string();
    let (title, artist, album_title, genres) = if let Ok(op) = sess.TryGetMediaPropertiesAsync() {
        if let Some(props) = await_async_bounded(&op, Duration::from_millis(300)) {
            let t = props.Title().map(|s| s.to_string()).unwrap_or_default();
            let a = props.Artist().map(|s| s.to_string()).unwrap_or_default();
            let al = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
            let mut g_list = Vec::new();
            if let Ok(gs) = props.Genres() {
                if let Ok(sz) = gs.Size() {
                    for gi in 0..sz.min(8) {
                        if let Ok(gv) = gs.GetAt(gi) {
                            g_list.push(gv.to_string());
                        }
                    }
                }
            }
            (t, a, al, g_list)
        } else {
            (String::new(), String::new(), String::new(), Vec::new())
        }
    } else {
        (String::new(), String::new(), String::new(), Vec::new())
    };

    let info = sess.GetPlaybackInfo().ok()?;
    let playback_status = match info.PlaybackStatus().ok()? {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed => PlaybackStateKind::Closed,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Opened => PlaybackStateKind::Opened,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Changing => PlaybackStateKind::Changing,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped => PlaybackStateKind::Stopped,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => PlaybackStateKind::Playing,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => PlaybackStateKind::Paused,
        _ => PlaybackStateKind::Closed,
    };

    if playback_status == PlaybackStateKind::Closed {
        return None;
    }

    let (process_alive, exe_path_hint) = if let Some(p) = procs {
        p.is_aumid_alive(&aumid)
    } else {
        (None, None)
    };

    let id = id_cache.resolve(&aumid, exe_path_hint);

    let playback_type = info
        .PlaybackType()
        .ok()
        .and_then(|r| r.Value().ok())
        .map(|t| match t {
            MediaPlaybackType::Music => MediaPlaybackKind::Music,
            MediaPlaybackType::Video => MediaPlaybackKind::Video,
            MediaPlaybackType::Image => MediaPlaybackKind::Image,
            _ => MediaPlaybackKind::Unknown,
        })
        .unwrap_or(MediaPlaybackKind::Unknown);

    let (can_seek_ctrl, can_prev, can_next, can_play, can_pause) = info
        .Controls()
        .ok()
        .map(|c| {
            (
                c.IsPlaybackPositionEnabled().unwrap_or(false),
                c.IsPreviousEnabled().unwrap_or(false),
                c.IsNextEnabled().unwrap_or(false),
                c.IsPlayEnabled().unwrap_or(false),
                c.IsPauseEnabled().unwrap_or(false),
            )
        })
        .unwrap_or((false, false, false, false, false));

    let timeline = read_timeline(sess);
    let duration_ms = timeline.map_or(0, |sample| sample.duration_ms);
    let playback_rate = info.PlaybackRate().ok().and_then(|reference| reference.Value().ok());

    Some(SessionSnapshot {
        key: key.to_string(),
        aumid,
        display_name: id.display_name,
        source_kind: id.source_kind,
        playback_status,
        playback_type,
        title,
        artist,
        album_title,
        genres,
        duration_ms,
        has_timeline: timeline.is_some(),
        has_finite_duration: duration_ms > 0,
        can_seek: can_seek_ctrl,
        can_prev,
        can_next,
        can_play,
        can_pause,
        process_alive,
        timeline,
        playback_rate,
    })
}

unsafe fn read_thumbnail_bytes_bounded(
    thumb: windows::Storage::Streams::IRandomAccessStreamReference,
) -> Option<Vec<u8>> {
    let op = thumb.OpenReadAsync().ok()?;
    let stream: IRandomAccessStreamWithContentType =
        await_async_bounded(&op, Duration::from_millis(350))?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let load_op: IAsyncOperation<u32> = reader.LoadAsync(size as u32).ok()?.cast().ok()?;
    let loaded = await_async_bounded(&load_op, Duration::from_millis(350))?;
    if loaded == 0 {
        return None;
    }
    let mut buf = vec![0u8; loaded as usize];
    if reader.ReadBytes(&mut buf).is_ok() {
        Some(buf)
    } else {
        None
    }
}

/// On-demand diagnostic dump (`xflot --diag-media`). Not called during normal UI runtime.
pub fn diagnose_live_gsmtc_sessions(cfg: &MediaConfig) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    unsafe {
        let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
            return "ERROR: RequestAsync failed\n".into();
        };
        let Some(mgr) = await_async_bounded(&op, Duration::from_millis(1200)) else {
            return "ERROR: RequestAsync timeout\n".into();
        };
        let Ok(list) = mgr.GetSessions() else {
            return "ERROR: mgr.GetSessions() failed\n".into();
        };
        let cur_aumid = mgr
            .GetCurrentSession()
            .ok()
            .and_then(|s| s.SourceAppUserModelId().ok())
            .map(|h| h.to_string())
            .unwrap_or_else(|| "<none>".into());
        let procs = RunningProcesses::capture();
        let mut id_cache = IdentityCache::new();
        let count = list.Size().unwrap_or(0);
        let _ = writeln!(
            out,
            "=== GSMTC Diagnostic Dump (sessions={}, current_aumid={}) ===",
            count, cur_aumid
        );
        let now = Instant::now();
        for i in 0..count {
            let Ok(sess) = list.GetAt(i) else { continue; };
            let key = format!("diag#{}", i);
            let aumid = sess
                .SourceAppUserModelId()
                .map(|s| s.to_string())
                .unwrap_or_else(|_| "<err>".into());
            let (alive, exe_hint) = procs.is_aumid_alive(&aumid);
            match read_session_snapshot(&sess, &key, Some(&procs), &mut id_cache) {
                None => {
                    let raw_status = sess
                        .GetPlaybackInfo()
                        .ok()
                        .and_then(|p| p.PlaybackStatus().ok())
                        .map(|s| format!("{:?}", s))
                        .unwrap_or_else(|| "<err>".into());
                    let _ = writeln!(
                        out,
                        "[{}] SourceAppUserModelId={:?} PlaybackStatus={} -> REJECTED (Closed) process_alive={:?}",
                        i, aumid, raw_status, alive
                    );
                }
                Some(snap) => {
                    let is_cur = !cur_aumid.is_empty() && cur_aumid == snap.aumid;
                    let eval = evaluate_session(&snap, cfg, None, is_cur, now);
                    let _ = writeln!(
                        out,
                        "[{}] SourceAppUserModelId={:?} DisplayName={:?} PlaybackStatus={:?} PlaybackType={:?}\n    Title={:?} Artist={:?} Album={:?}\n    Timeline(has={}, pos={}ms, dur={}ms, finite={}, source_time={:?}, rate={:?}) Controls(seek={}, prev={}, next={}, play={}, pause={})\n    ProcessResolution(alive={:?}, exe_hint={:?}) Score={} Valid={} DecisionReason={}",
                        i,
                        snap.aumid,
                        snap.display_name,
                        snap.playback_status,
                        snap.playback_type,
                        snap.title,
                        snap.artist,
                        snap.album_title,
                        snap.has_timeline,
                        snap.timeline.map_or(0, |timeline| timeline.position_ms),
                        snap.duration_ms,
                        snap.has_finite_duration,
                        snap.timeline.and_then(|timeline| timeline.source_time),
                        snap.playback_rate,
                        snap.can_seek && snap.has_finite_duration,
                        snap.can_prev,
                        snap.can_next,
                        snap.can_play,
                        snap.can_pause,
                        alive,
                        exe_hint,
                        eval.score,
                        eval.valid,
                        eval.reason,
                    );
                }
            }
        }
    }

    let bus = EventBus::new();
    let ctrl = MediaController::start(bus.clone(), cfg.clone());
    std::thread::sleep(Duration::from_millis(800));
    let events = bus.drain();
    let _ = writeln!(
        out,
        "=== Live MediaController EventBus Emissions (count={}) ===",
        events.len()
    );
    for (idx, ev) in events.iter().enumerate() {
        match ev {
            AppEvent::MediaUpdated {
                title,
                artist,
                clock,
                is_live,
                source_app,
                source_label,
                session_count,
                session_index,
                artwork,
                ..
            } => {
                let _ = writeln!(
                    out,
                    "  ev[{}]: MediaUpdated title={:?} artist={:?} playing={} live={} has_dur={} pos={}/{} app={:?} label={:?} sess={}/{} art_bytes={}",
                    idx,
                    title,
                    artist,
                    clock.is_playing(),
                    is_live,
                    clock.duration_ms() > 0,
                    clock.position_ms(Instant::now()),
                    clock.duration_ms(),
                    source_app,
                    source_label,
                    session_index + 1,
                    session_count,
                    artwork.as_ref().map(|a| a.len()).unwrap_or(0)
                );
            }
            AppEvent::MediaCleared { .. } => {
                let _ = writeln!(out, "  ev[{}]: MediaCleared", idx);
            }
            _ => {}
        }
    }
    drop(ctrl);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_callbacks_only_confirm_their_own_live_session() {
        let queue = SignalQueue::default();
        let old = AtomicBool::new(true);
        let current = AtomicBool::new(true);
        queue.notify_session_changed(&old, Some(("old", SessionSignal::Playback)));
        assert_eq!(queue.session_seq("old", SessionSignal::Playback), 1);
        assert_eq!(queue.session_seq("current", SessionSignal::Playback), 0);
        assert!(queue.wait_and_drain(Duration::ZERO).1);
        queue.forget_session(&old, "old");
        queue.notify_session_changed(&old, Some(("old", SessionSignal::Playback)));
        assert!(!queue.wait_and_drain(Duration::ZERO).1);
        queue.notify_session_changed(&current, Some(("current", SessionSignal::Playback)));
        assert_eq!(queue.session_seq("old", SessionSignal::Playback), 0);
        assert_eq!(queue.session_seq("current", SessionSignal::Playback), 1);
    }

    #[test]
    fn pending_scrub_positions_coalesce_without_crossing_other_commands() {
        let queue = SignalQueue::default();
        queue.push(MediaCmd::SeekMs(None, 1_000));
        queue.push(MediaCmd::SeekMs(None, 2_000));
        queue.push(MediaCmd::PlayPause(None));
        queue.push(MediaCmd::SeekMs(None, 3_000));
        let (commands, _, _) = queue.wait_and_drain(Duration::ZERO);
        assert!(matches!(
            commands.as_slice(),
            [MediaCmd::SeekMs(None, 2_000), MediaCmd::PlayPause(None), MediaCmd::SeekMs(None, 3_000)]
        ));
    }

    fn base_snap(key: &str, aumid: &str, status: PlaybackStateKind) -> SessionSnapshot {
        SessionSnapshot {
            key: key.to_string(),
            aumid: aumid.to_string(),
            display_name: clean_aumid_display_name(aumid),
            source_kind: classify_source_kind(aumid, ""),
            playback_status: status,
            playback_type: MediaPlaybackKind::Music,
            title: "Midnight City".to_string(),
            artist: "M83".to_string(),
            album_title: "Hurry Up, We're Dreaming".to_string(),
            genres: vec![],
            duration_ms: 244_000,
            has_timeline: true,
            has_finite_duration: true,
            can_seek: true,
            can_prev: true,
            can_next: true,
            can_play: true,
            can_pause: true,
            process_alive: Some(true),
            timeline: None,
            playback_rate: None,
        }
    }

    #[test]
    fn youtube_chrome_edge_pwa_accepted_even_when_process_or_metadata_incomplete() {
        let cfg = MediaConfig::default();
        let now = Instant::now();

        // Chrome YouTube tab with unknown process resolution & missing artist/duration
        let mut chrome = base_snap("ch#0", "Chrome", PlaybackStateKind::Playing);
        chrome.title = "YouTube Video".into();
        chrome.artist.clear();
        chrome.duration_ms = 0;
        chrome.has_finite_duration = false;
        chrome.can_seek = false;
        chrome.process_alive = None;
        let eval_chrome = evaluate_session(&chrome, &cfg, None, true, now);
        assert!(eval_chrome.valid, "{}", eval_chrome.reason);
        assert!(!classify_live_stream(&chrome));

        // YouTube PWA in Chrome (`Chrome._crx_...`) even without artist/artwork
        let mut pwa = base_snap(
            "pwa#0",
            "Chrome._crx_agimnaknmldooml.UserData.Profile1",
            PlaybackStateKind::Paused,
        );
        pwa.artist.clear();
        pwa.process_alive = Some(true);
        assert!(evaluate_session(&pwa, &cfg, None, false, now).valid);

        // Temporary metadata gap while switching tracks while actively playing
        let mut switching = base_snap("ed#0", "MSEdge", PlaybackStateKind::Playing);
        switching.title.clear();
        switching.artist.clear();
        switching.process_alive = None;
        assert!(evaluate_session(&switching, &cfg, None, false, now).valid);
    }

    #[test]
    fn browser_and_store_aumid_process_liveness_matching() {
        let mut procs = RunningProcesses {
            aumids: HashSet::new(),
            exe_stems: HashMap::new(),
            checked_at: Instant::now(),
        };
        procs.exe_stems.insert(
            "chrome".into(),
            "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe".into(),
        );
        procs.exe_stems.insert(
            "msedge".into(),
            "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe".into(),
        );
        procs.exe_stems.insert(
            "firefox".into(),
            "C:\\Program Files\\Mozilla Firefox\\firefox.exe".into(),
        );

        assert_eq!(procs.is_aumid_alive("Chrome").0, Some(true));
        assert_eq!(
            procs.is_aumid_alive("Chrome._crx_agimnaknmldooml.UserData.Profile1").0,
            Some(true)
        );
        assert_eq!(procs.is_aumid_alive("MSEdge._crx_xyz.UserData").0, Some(true));
        assert_eq!(procs.is_aumid_alive("308046B0AF4A39CB").0, Some(true));

        // Unknown desktop app must NOT falsely return Some(false)
        assert_eq!(procs.is_aumid_alive("CustomAudioApp123").0, None);

        // Closed Store package (`WhatsAppDesktop` not in `aumids` or `exe_stems`) returns Some(false)
        assert_eq!(
            procs.is_aumid_alive("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App").0,
            Some(false)
        );
    }

    #[test]
    fn closed_and_terminated_sessions_are_evicted() {
        let cfg = MediaConfig::default();
        let now = Instant::now();
        let closed = base_snap("a#0", "Spotify.exe", PlaybackStateKind::Closed);
        assert!(!is_session_valid(&closed, &cfg, None, now));

        let mut exited = base_snap(
            "wa#0",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            PlaybackStateKind::Paused,
        );
        exited.process_alive = Some(false);
        assert!(!is_session_valid(&exited, &cfg, None, now));
    }

    #[test]
    fn paused_zero_duration_is_never_classified_as_live() {
        let mut s = base_snap(
            "wa#0",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            PlaybackStateKind::Paused,
        );
        s.duration_ms = 0;
        s.has_timeline = false;
        s.has_finite_duration = false;
        s.can_seek = false;
        assert!(!classify_live_stream(&s));

        s.playback_status = PlaybackStateKind::Playing;
        assert!(!classify_live_stream(&s));

        s.title = "Lofi Hip Hop Radio [LIVE]".to_string();
        assert!(classify_live_stream(&s));

        s.playback_status = PlaybackStateKind::Paused;
        assert!(!classify_live_stream(&s));
    }

    #[test]
    fn background_paused_music_preserved_until_expiry() {
        let mut cfg = MediaConfig::default();
        cfg.inactive_expiry_secs = 600;
        let t0 = Instant::now();
        let mut reg = SessionRegistry::new();

        let mut spotify = base_snap("sp#0", "Spotify.exe", PlaybackStateKind::Paused);
        spotify.process_alive = Some(true);

        let r1 = reg.reconcile(std::slice::from_ref(&spotify), Some("sp#0"), &cfg, t0);
        assert_eq!(r1.valid.len(), 1);

        let r2 = reg.reconcile(
            std::slice::from_ref(&spotify),
            Some("sp#0"),
            &cfg,
            t0 + Duration::from_secs(599),
        );
        assert_eq!(r2.valid.len(), 1);

        let r3 = reg.reconcile(
            std::slice::from_ref(&spotify),
            Some("sp#0"),
            &cfg,
            t0 + Duration::from_secs(600),
        );
        assert!(r3.valid.is_empty());
    }

    #[test]
    fn playing_prioritized_over_paused_and_auto_switches_on_close() {
        let cfg = MediaConfig::default();
        let now = Instant::now();
        let mut reg = SessionRegistry::new();

        let paused = base_snap(
            "wa#0",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            PlaybackStateKind::Paused,
        );
        let playing = base_snap("ch#0", "Chrome._crx_agimnaknmldooml.UserData.Profile1", PlaybackStateKind::Playing);

        let list = vec![paused.clone(), playing.clone()];
        let r = reg.reconcile(&list, Some("wa#0"), &cfg, now);
        assert_eq!(r.valid.len(), 2);
        assert_eq!(r.valid[r.selected_index].key, "ch#0");
        assert!(r.scores[0] > r.scores[1]);

        let rem = [paused];
        let r2 = reg.reconcile(&rem, None, &cfg, now);
        assert_eq!(r2.valid.len(), 1);
        assert_eq!(r2.valid[r2.selected_index].key, "wa#0");
    }

    #[test]
    fn manual_selection_of_paused_session_persists_while_another_session_plays() {
        let cfg = MediaConfig::default();
        let now = Instant::now();
        let paused = base_snap("spotify#0", "Spotify.exe", PlaybackStateKind::Paused);
        let playing = base_snap("chrome#0", "Chrome", PlaybackStateKind::Playing);
        let sessions = [paused, playing.clone()];
        let mut registry = SessionRegistry::new();
        registry.select_key(Some("spotify#0".into()));

        let ranked = registry.reconcile(&sessions, Some("chrome#0"), &cfg, now);
        assert_eq!(ranked.valid[ranked.selected_index].key, "spotify#0");

        let remaining = [playing];
        let ranked = registry.reconcile(&remaining, Some("chrome#0"), &cfg, now);
        assert_eq!(ranked.valid[ranked.selected_index].key, "chrome#0");
        assert!(!registry.selected_by_user);
    }

    #[test]
    fn whatsapp_active_playback_and_unknown_duration_media() {
        let cfg = MediaConfig::default();
        let now = Instant::now();
        let mut reg = SessionRegistry::new();

        // Active WhatsApp voice/video note while app is running
        let mut wa_playing = base_snap(
            "wa#0",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            PlaybackStateKind::Playing,
        );
        wa_playing.duration_ms = 0;
        wa_playing.has_finite_duration = false;
        wa_playing.can_seek = false;
        wa_playing.can_prev = false;
        wa_playing.can_next = false;

        let r = reg.reconcile(std::slice::from_ref(&wa_playing), None, &cfg, now);
        assert_eq!(r.valid.len(), 1);
        assert!(!classify_live_stream(r.valid[0]));

        // When WhatsApp closes (process gone + paused/stopped), session is evicted immediately
        wa_playing.playback_status = PlaybackStateKind::Paused;
        wa_playing.process_alive = Some(false);
        let r_closed = reg.reconcile(std::slice::from_ref(&wa_playing), None, &cfg, now);
        assert!(r_closed.valid.is_empty());
    }

    #[test]
    fn configurable_app_exclusion_works_without_hardcoding() {
        let mut cfg = MediaConfig::default();
        let now = Instant::now();
        let wa = base_snap(
            "wa#0",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            PlaybackStateKind::Playing,
        );
        assert!(is_session_valid(&wa, &cfg, None, now));

        cfg.excluded_apps.push("WhatsApp".to_string());
        assert!(!is_session_valid(&wa, &cfg, None, now));
    }

    #[test]
    fn aumid_display_name_never_exposes_raw_ids() {
        assert_eq!(
            clean_aumid_display_name("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"),
            "WhatsApp"
        );
        assert_eq!(
            clean_aumid_display_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "Spotify"
        );
        assert_eq!(
            clean_aumid_display_name("Chrome._crx_agimnaknmldooml.UserData.Profile1"),
            "Chrome Web App"
        );
        let custom = clean_aumid_display_name("9876ABCD.MyAudioDeck_x1y2z3w4v5u6t!App");
        assert!(!custom.contains('_'));
        assert!(!custom.contains('!'));
        assert!(!custom.contains("9876ABCD"));
    }

    #[test]
    fn opened_without_media_or_empty_metadata_ignored() {
        let cfg = MediaConfig::default();
        let now = Instant::now();
        let mut opened = base_snap("op#0", "msedge.exe", PlaybackStateKind::Opened);
        opened.title.clear();
        opened.artist.clear();
        opened.has_finite_duration = false;
        opened.duration_ms = 0;
        opened.can_play = false;
        opened.can_pause = false;
        opened.can_seek = false;
        opened.can_next = false;
        opened.can_prev = false;
        assert!(!is_session_valid(&opened, &cfg, None, now));
    }

    #[test]
    fn session_switching_and_full_view_reset_work_cleanly() {
        let cfg = MediaConfig::default();
        let now = Instant::now();
        let mut reg = SessionRegistry::new();

        let s1 = base_snap("sp#0", "Spotify.exe", PlaybackStateKind::Playing);
        let s2 = base_snap("ed#0", "msedge.exe", PlaybackStateKind::Playing);
        let snaps = vec![s1, s2];

        let r1 = reg.reconcile(&snaps, Some("sp#0"), &cfg, now);
        assert_eq!(r1.valid[r1.selected_index].key, "sp#0");

        let r2 = reg.cycle_next(&snaps, Some("sp#0"), &cfg, now);
        assert_eq!(r2.valid[r2.selected_index].key, "ed#0");

        let g0 = reg.generation();
        assert_ne!(reg.bump_generation(), g0);

        let mut view = crate::activity::types::MediaView {
            active: true,
            title: "Stale Track".into(),
            artist: "Stale Artist".into(),
            clock: PlaybackAnchor::fixed(12_000, 0, true),
            is_live: true,
            source_app: "stale.exe".into(),
            source_label: "Stale".into(),
            source_icon_hash: 99,
            source_icon_bgra: Some(vec![1, 2, 3, 4]),
            source_icon_size: (1, 1),
            session_count: 2,
            session_index: 1,
            artwork_hash: 42,
            artwork_bytes: Some(vec![5, 6]),
            accent: Some([10, 20, 30]),
            ..Default::default()
        };
        view.clear();
        assert!(!view.active);
        assert!(view.title.is_empty());
        assert!(view.source_app.is_empty());
        assert!(view.source_icon_bgra.is_none());
        assert!(view.artwork_bytes.is_none());
        assert_eq!(view.session_count, 0);
        assert!(!view.is_live);
    }

    #[test]
    fn explicit_play_pause_command_selection_and_confirmation() {
        assert_eq!(
            choose_play_pause_op(PlaybackStateKind::Paused, true, false, true),
            (PlayPauseOp::UsePlay, true)
        );
        assert_eq!(
            choose_play_pause_op(PlaybackStateKind::Playing, false, true, true),
            (PlayPauseOp::UsePause, false)
        );
        assert_eq!(
            choose_play_pause_op(PlaybackStateKind::Paused, false, false, true),
            (PlayPauseOp::UseToggle, true)
        );
        assert_eq!(
            choose_play_pause_op(PlaybackStateKind::Paused, false, false, false),
            (PlayPauseOp::Unsupported, true)
        );

        // Native command returned true, yet GSMTC bounced back to Paused -> must NOT falsely report playing
        assert!(!confirm_playback_outcome(
            true,
            true,
            Some(PlaybackStateKind::Paused)
        ));
        // Native command returned true AND GSMTC confirmed Playing -> accepted
        assert!(confirm_playback_outcome(
            true,
            true,
            Some(PlaybackStateKind::Playing)
        ));
        // Native pause succeeded -> confirmed Paused
        assert!(confirm_playback_outcome(
            true,
            false,
            Some(PlaybackStateKind::Paused)
        ));
        // Native command returned false even if status matches -> rejected
        assert!(!confirm_playback_outcome(
            false,
            true,
            Some(PlaybackStateKind::Playing)
        ));
    }
}
