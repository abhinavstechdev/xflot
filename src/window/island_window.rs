use crate::core::config::Config;
use crate::core::events::{WM_XFLOT_EVENT, WM_XFLOT_TRAY};
use crate::modules::file_shelf::{
    data_object_has_files, extract_hdrop_from_data_object, pointl_to_client_dip,
};
use crate::render::geometry::CapsuleRect;
use crate::window::monitor::MonitorInfo;
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::core::{implement, w};
use windows::Win32::Devices::Bluetooth::{
    GUID_BLUETOOTHLE_DEVICE_INTERFACE, GUID_BTHPORT_DEVICE_INTERFACE,
};
use windows::Win32::Devices::Usb::GUID_DEVINTERFACE_USB_DEVICE;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, POINTL, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, ScreenToClient, SetWindowRgn,
    HRGN, RGN_OR,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_NONE,
};
use windows::Win32::System::Power::{
    RegisterPowerSettingNotification, UnregisterPowerSettingNotification, HPOWERNOTIFY,
    POWERBROADCAST_SETTING,
};
use windows::Win32::System::SystemServices::{
    GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING,
    GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS, MODIFIERKEYS_FLAGS,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmNotifyIME, ImmReleaseContext,
    ImmSetCompositionWindow, COMPOSITIONFORM, CFS_POINT, CPS_CANCEL, GCS_COMPSTR, GCS_CURSORPOS,
    GCS_RESULTSTR, NI_COMPOSITIONSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, RegisterHotKey, ReleaseCapture, SetFocus, TrackMouseEvent,
    UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_MENU, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, IsWindow, IsWindowVisible, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterDeviceNotificationW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, UnregisterDeviceNotification, DBT_DEVICEARRIVAL,
    DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_DEVICEINTERFACE, DBT_DEVTYP_VOLUME,
    DEVICE_NOTIFY_WINDOW_HANDLE, DEV_BROADCAST_DEVICEINTERFACE_W, DEV_BROADCAST_HDR,
    DEV_BROADCAST_VOLUME, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, GWLP_USERDATA, GWL_EXSTYLE, HDEVNOTIFY,
    HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MA_ACTIVATE, MA_NOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_APP, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_CLIPBOARDUPDATE,
    WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_DROPFILES, WM_HOTKEY, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETFOCUS,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_NCHITTEST: u32 = 0x0084;
const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
const WM_IME_COMPOSITION: u32 = 0x010F;
const WM_XFLOT_FOREGROUND: u32 = WM_APP + 102;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
const HOTKEY_SEARCH_ID: i32 = 1;

pub const CANVAS_W_DIP: f32 = 584.0;
pub const CANVAS_H_DIP: f32 = 360.0;

static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static ISLAND_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Default)]
struct WindowInputState {
    interactive: bool,
    prev_fg: isize,
    edit_rects_px: Vec<[i32; 4]>,
    ime_anchor_px: (i32, i32),
}

static WINDOW_INPUT_STATES: OnceLock<Mutex<HashMap<isize, WindowInputState>>> = OnceLock::new();

fn window_input_states() -> &'static Mutex<HashMap<isize, WindowInputState>> {
    WINDOW_INPUT_STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_window_input_state<R>(hwnd: HWND, f: impl FnOnce(&mut WindowInputState) -> R) -> Option<R> {
    let mut map = window_input_states().lock().ok()?;
    let entry = map.entry(hwnd.0 as isize).or_insert_with(|| WindowInputState {
        interactive: false,
        prev_fg: 0,
        edit_rects_px: Vec::new(),
        ime_anchor_px: (260, 72),
    });
    Some(f(entry))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionMode {
    Passive,
    Interactive,
}

#[derive(Debug, Clone)]
pub enum WindowMsg {
    EventBusReady,
    ForegroundChanged,
    Tray(u32),
    TaskbarCreated,
    MouseMove(f32, f32),
    MouseLeave,
    LeftDown(f32, f32),
    LeftClick(f32, f32),
    RightClick(f32, f32),
    CaptureCanceled,
    MouseWheel(i16, f32, f32),
    DragHoverEnter(f32, f32),
    DragHoverOver(f32, f32),
    DragHoverLeave,
    FilesDropped(Vec<String>),
    DisplayOrDpiChanged,
    PowerSuspend,
    PowerResume,
    PowerStatusChanged,
    BrightnessChanged(u8),
    DeviceChanged { arrived: bool, is_bt: bool, label: String },
    ClipboardUpdated,
    KeyDown(u32),
    KeyDownMod { vk: u32, shift: bool, ctrl: bool, alt: bool },
    CharInput(char),
    FocusGained,
    FocusLost,
    ImeStart,
    ImeComposition { comp: String, cursor: usize, result: Option<String> },
    ImeEnd,
    HotKey(i32),
    Timer(usize),
}

pub trait WindowHandler {
    fn on_window_msg(&mut self, msg: WindowMsg);
}

#[implement(IDropTarget)]
struct IslandDropTarget {
    hwnd: HWND,
}

impl IDropTarget_Impl for IslandDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            let has_files = pdataobj.map(|o| data_object_has_files(o)).unwrap_or(false);
            if !pdweffect.is_null() {
                *pdweffect = if has_files { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
            }
            if has_files {
                let (dx, dy) = pointl_to_client_dip(self.hwnd, pt);
                dispatch(self.hwnd, WindowMsg::DragHoverEnter(dx, dy));
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = DROPEFFECT_COPY;
            }
            let (dx, dy) = pointl_to_client_dip(self.hwnd, pt);
            dispatch(self.hwnd, WindowMsg::DragHoverOver(dx, dy));
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        unsafe {
            dispatch(self.hwnd, WindowMsg::DragHoverLeave);
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            let files = pdataobj
                .map(|o| extract_hdrop_from_data_object(o))
                .unwrap_or_default();
            if !pdweffect.is_null() {
                *pdweffect = if files.is_empty() { DROPEFFECT_NONE } else { DROPEFFECT_COPY };
            }
            if !files.is_empty() {
                dispatch(self.hwnd, WindowMsg::FilesDropped(files));
            } else {
                dispatch(self.hwnd, WindowMsg::DragHoverLeave);
            }
        }
        Ok(())
    }
}

pub struct IslandWindow {
    pub hwnd: HWND,
    pub dpi: f32,
    pub width_px: u32,
    pub height_px: u32,
    last_rgn_key: (i32, i32, i32, i32, i32, i32),
    hooks: Vec<HWINEVENTHOOK>,
    power_notifs: Vec<HPOWERNOTIFY>,
    dev_notifs: Vec<HDEVNOTIFY>,
    clipboard_listening: bool,
    ole_drop_registered: bool,
    typing_focus: bool,
    has_keyboard_focus: bool,
    ime_composing: bool,
    in_focus_transition: bool,
    hotkey_registered: bool,
}

impl IslandWindow {
    pub fn create(monitor: &MonitorInfo, cfg: &Config) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let taskbar_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
            WM_TASKBAR_CREATED.store(taskbar_msg, Ordering::Relaxed);

            let class_name = w!("xflot_island_wnd");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let scale = monitor.scale;
            let width_px = (CANVAS_W_DIP * scale).round() as u32;
            let height_px = (CANVAS_H_DIP * scale).round() as u32;
            let x = monitor.rect.left
                + ((monitor.rect.right - monitor.rect.left - width_px as i32) / 2)
                + (cfg.offset_x * scale).round() as i32;
            let y = monitor.rect.top;

            let mut ex_style = WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_NOREDIRECTIONBITMAP;
            if cfg.always_on_top {
                ex_style |= WS_EX_TOPMOST;
            }

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                w!("xflot"),
                WS_POPUP,
                x,
                y,
                width_px as i32,
                height_px as i32,
                None,
                None,
                hinst,
                None,
            )?;

            ISLAND_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
            let target: IDropTarget = IslandDropTarget { hwnd }.into();
            let ole_drop_registered = RegisterDragDrop(hwnd, &target).is_ok();
            if !ole_drop_registered {
                DragAcceptFiles(hwnd, true);
            }
            let clipboard_listening = AddClipboardFormatListener(hwnd).is_ok();

            let mut power_notifs = Vec::with_capacity(3);
            for guid in [
                &GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS,
                &GUID_ACDC_POWER_SOURCE,
                &GUID_BATTERY_PERCENTAGE_REMAINING,
            ] {
                if let Ok(h) = RegisterPowerSettingNotification(
                    HANDLE(hwnd.0),
                    guid,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                ) {
                    if !h.is_invalid() {
                        power_notifs.push(h);
                    }
                }
            }

            let mut dev_notifs = Vec::with_capacity(3);
            for classguid in [
                GUID_DEVINTERFACE_USB_DEVICE,
                GUID_BTHPORT_DEVICE_INTERFACE,
                GUID_BLUETOOTHLE_DEVICE_INTERFACE,
            ] {
                let mut filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                    dbcc_size: std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                    dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                    dbcc_reserved: 0,
                    dbcc_classguid: classguid,
                    dbcc_name: [0],
                };
                if let Ok(h) = RegisterDeviceNotificationW(
                    HANDLE(hwnd.0),
                    &mut filter as *mut _ as *const _,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                ) {
                    if !h.is_invalid() {
                        dev_notifs.push(h);
                    }
                }
            }

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            // Event-driven foreground, minimize/restore, and resize/maximize hooks (zero background threads)
            let mut hooks = Vec::with_capacity(3);
            let h1 = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_cb),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if !h1.is_invalid() {
                hooks.push(h1);
            }
            let h2 = SetWinEventHook(
                EVENT_SYSTEM_MINIMIZESTART,
                EVENT_SYSTEM_MINIMIZEEND,
                None,
                Some(win_event_cb),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if !h2.is_invalid() {
                hooks.push(h2);
            }
            let h3 = SetWinEventHook(
                EVENT_SYSTEM_MOVESIZEEND,
                EVENT_SYSTEM_MOVESIZEEND,
                None,
                Some(win_event_cb),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if !h3.is_invalid() {
                hooks.push(h3);
            }

            let hotkey_registered = if cfg.hub.search_hotkey_enabled {
                RegisterHotKey(
                    hwnd,
                    HOTKEY_SEARCH_ID,
                    HOT_KEY_MODIFIERS(MOD_ALT.0 | MOD_NOREPEAT.0),
                    VK_SPACE.0 as u32,
                )
                .is_ok()
            } else {
                false
            };

            Ok(Self {
                hwnd,
                dpi: monitor.dpi as f32,
                width_px,
                height_px,
                last_rgn_key: (0, 0, 0, 0, 0, 0),
                hooks,
                power_notifs,
                dev_notifs,
                clipboard_listening,
                ole_drop_registered,
                typing_focus: false,
                has_keyboard_focus: false,
                ime_composing: false,
                in_focus_transition: false,
                hotkey_registered,
            })
        }
    }

    pub fn set_handler(&self, handler: *mut dyn WindowHandler) {
        unsafe {
            let boxed: Box<*mut dyn WindowHandler> = Box::new(handler);
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, Box::into_raw(boxed) as isize);
        }
    }

    pub fn dpi_scale(&self) -> f32 {
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) };
        if dpi >= 96 {
            dpi as f32 / 96.0
        } else {
            (self.dpi / 96.0).max(1.0)
        }
    }

    pub fn reposition(&mut self, monitor: &MonitorInfo, cfg: &Config) {
        let scale = monitor.scale;
        self.dpi = monitor.dpi as f32;
        self.width_px = (CANVAS_W_DIP * scale).round() as u32;
        self.height_px = (CANVAS_H_DIP * scale).round() as u32;
        let x = monitor.rect.left
            + ((monitor.rect.right - monitor.rect.left - self.width_px as i32) / 2)
            + (cfg.offset_x * scale).round() as i32;
        let y = monitor.rect.top;
        let z_order = if cfg.always_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                z_order,
                x,
                y,
                self.width_px as i32,
                self.height_px as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn set_topmost(&self, topmost: bool) {
        let z = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                z,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }

    pub fn set_visible(&self, visible: bool) {
        unsafe {
            let _ = ShowWindow(
                self.hwnd,
                if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
            );
        }
    }

    pub fn release_capture(&self) {
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
    }

    pub fn interaction_mode(&self) -> InteractionMode {
        if self.typing_focus {
            InteractionMode::Interactive
        } else {
            InteractionMode::Passive
        }
    }

    pub fn has_typing_focus(&self) -> bool {
        self.typing_focus
    }

    pub fn has_keyboard_focus(&self) -> bool {
        self.has_keyboard_focus
    }

    pub fn is_ime_composing(&self) -> bool {
        self.ime_composing
    }

    pub fn set_keyboard_focus_state(&mut self, focused: bool) {
        self.has_keyboard_focus = focused;
    }

    pub fn set_ime_composing_state(&mut self, composing: bool) {
        self.ime_composing = composing;
    }

    pub fn sync_editable_regions_dip(&self, rects_dip: &[(f32, f32, f32, f32)], ime_anchor_dip: Option<(f32, f32)>) {
        let scale = self.dpi_scale();
        with_window_input_state(self.hwnd, |st| {
            st.edit_rects_px.clear();
            for &(x, y, w, h) in rects_dip {
                st.edit_rects_px.push([
                    (x * scale).floor() as i32,
                    (y * scale).floor() as i32,
                    ((x + w) * scale).ceil() as i32,
                    ((y + h) * scale).ceil() as i32,
                ]);
            }
            if let Some((ax, ay)) = ime_anchor_dip {
                st.ime_anchor_px = ((ax * scale).round() as i32, (ay * scale).round() as i32);
            }
        });
    }

    pub fn is_in_focus_transition(&self) -> bool {
        self.in_focus_transition
    }

    pub fn set_typing_focus(&mut self, enable: bool) {
        self.set_typing_focus_with_restore(enable, true);
    }

    pub fn set_typing_focus_with_restore(&mut self, enable: bool, restore_previous_app: bool) {
        if self.typing_focus == enable {
            return;
        }
        self.in_focus_transition = true;
        self.typing_focus = enable;
        with_window_input_state(self.hwnd, |st| {
            st.interactive = enable;
        });
        unsafe {
            if enable {
                let fg = GetForegroundWindow();
                if !fg.0.is_null() && fg != self.hwnd && IsWindow(fg).as_bool() {
                    with_window_input_state(self.hwnd, |st| {
                        st.prev_fg = fg.0 as isize;
                    });
                }
            } else {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
                self.ime_composing = false;
                let himc = ImmGetContext(self.hwnd);
                if !himc.is_invalid() {
                    let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                    let _ = ImmReleaseContext(self.hwnd, himc);
                }
            }
            let cur_ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let next_ex = if enable {
                cur_ex & !(WS_EX_NOACTIVATE.0)
            } else {
                cur_ex | WS_EX_NOACTIVATE.0
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next_ex as isize);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            if enable {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(self.hwnd);
            } else {
                self.has_keyboard_focus = false;
                if restore_previous_app {
                    let prev_raw = with_window_input_state(self.hwnd, |st| {
                        let p = st.prev_fg;
                        st.prev_fg = 0;
                        p
                    })
                    .unwrap_or(0);
                    if prev_raw != 0 {
                        let prev = HWND(prev_raw as *mut _);
                        if prev != self.hwnd
                            && IsWindow(prev).as_bool()
                            && IsWindowVisible(prev).as_bool()
                            && GetForegroundWindow() == self.hwnd
                        {
                            let _ = SetForegroundWindow(prev);
                        }
                    }
                }
            }
        }
        self.in_focus_transition = false;
    }

    pub fn sync_global_hotkey(&mut self, enable: bool) {
        if enable == self.hotkey_registered {
            return;
        }
        unsafe {
            if enable {
                self.hotkey_registered = RegisterHotKey(
                    self.hwnd,
                    HOTKEY_SEARCH_ID,
                    HOT_KEY_MODIFIERS(MOD_ALT.0 | MOD_NOREPEAT.0),
                    VK_SPACE.0 as u32,
                )
                .is_ok();
            } else {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_SEARCH_ID);
                self.hotkey_registered = false;
            }
        }
    }

    /// Updates the OS-level window hit-test/clip region so transparent areas pass clicks through.
    /// In Peek mode, expands the invisible top-edge hover activation strip around the bulge.
    pub fn update_hit_region(
        &mut self,
        main: &CapsuleRect,
        droplet: Option<&CapsuleRect>,
        peek_mode: bool,
    ) {
        let scale = self.dpi_scale();
        let (x1, y1, x2, y2, r) = if peek_mode {
            let hx = 18.0;
            let hy = 10.0;
            (
                ((main.x - hx) * scale).floor().max(0.0) as i32,
                0,
                ((main.x + main.w + hx) * scale).ceil() as i32,
                ((main.y + main.h + hy) * scale).ceil().max((14.0 * scale).round()) as i32,
                (14.0 * scale).round() as i32,
            )
        } else {
            let pad = 4;
            (
                (main.x * scale).floor() as i32 - pad,
                (main.y * scale).floor() as i32 - pad,
                ((main.x + main.w) * scale).ceil() as i32 + pad,
                ((main.y + main.h) * scale).ceil() as i32 + pad,
                ((main.radius * scale).round() as i32 * 2).max(4),
            )
        };
        let drop_w = droplet.map(|d| (d.w * scale).round() as i32).unwrap_or(0);
        let drop_x = droplet.map(|d| (d.x * scale).round() as i32).unwrap_or(0);

        let key = (x1, y1, x2, y2, (r ^ (drop_x << 12)), drop_w ^ ((peek_mode as i32) << 16));
        if key == self.last_rgn_key {
            return;
        }
        self.last_rgn_key = key;

        unsafe {
            let rgn: HRGN = CreateRoundRectRgn(x1, y1, x2, y2, r, r);
            if !peek_mode {
                if let Some(d) = droplet {
                    if d.w > 4.0 {
                        let pad = 4;
                        let dx1 = (d.x * scale).floor() as i32 - pad;
                        let dy1 = (d.y * scale).floor() as i32 - pad;
                        let dx2 = ((d.x + d.w) * scale).ceil() as i32 + pad;
                        let dy2 = ((d.y + d.h) * scale).ceil() as i32 + pad;
                        let dr = ((d.radius * scale).round() as i32 * 2).max(4);
                        let rgn2 = CreateRoundRectRgn(dx1, dy1, dx2, dy2, dr, dr);
                        let combined = CreateRectRgn(0, 0, 0, 0);
                        CombineRgn(combined, rgn, rgn2, RGN_OR);
                        let _ = DeleteObject(rgn);
                        let _ = DeleteObject(rgn2);
                        SetWindowRgn(self.hwnd, combined, true);
                        return;
                    }
                }
            }
            SetWindowRgn(self.hwnd, rgn, true);
        }
    }
}

impl Drop for IslandWindow {
    fn drop(&mut self) {
        if let Ok(mut map) = window_input_states().lock() {
            map.remove(&(self.hwnd.0 as isize));
        }
        unsafe {
            ISLAND_HWND.store(0, Ordering::Relaxed);
            if self.ole_drop_registered {
                let _ = RevokeDragDrop(self.hwnd);
            }
            if self.clipboard_listening {
                let _ = RemoveClipboardFormatListener(self.hwnd);
            }
            if self.hotkey_registered {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_SEARCH_ID);
            }
            for h in self.power_notifs.drain(..) {
                let _ = UnregisterPowerSettingNotification(h);
            }
            for h in self.dev_notifs.drain(..) {
                let _ = UnregisterDeviceNotification(h);
            }
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut *mut dyn WindowHandler;
            if !ptr.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn win_event_cb(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if id_object != 0 {
        return;
    }
    let raw = ISLAND_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        let _ = PostMessageW(
            HWND(raw as *mut _),
            WM_XFLOT_FOREGROUND,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

unsafe fn dispatch(hwnd: HWND, msg: WindowMsg) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut *mut dyn WindowHandler;
    if !ptr.is_null() {
        let handler = &mut **ptr;
        handler.on_window_msg(msg);
    }
}

fn lparam_to_dip(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let px = (lparam.0 & 0xFFFF) as i16 as f32;
    let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) }.max(96) as f32;
    let scale = dpi / 96.0;
    (px / scale, py / scale)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
    if taskbar_msg != 0 && msg == taskbar_msg {
        dispatch(hwnd, WindowMsg::TaskbarCreated);
        return LRESULT(0);
    }

    match msg {
        WM_CREATE => LRESULT(0),
        WM_NCHITTEST => LRESULT(1), // HTCLIENT inside SetWindowRgn bounds
        WM_MOUSEACTIVATE => {
            let mut activate = with_window_input_state(hwnd, |st| st.interactive).unwrap_or(false);
            if !activate {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                    activate = with_window_input_state(hwnd, |st| {
                        st.edit_rects_px
                            .iter()
                            .any(|[x1, y1, x2, y2]| pt.x >= *x1 && pt.x <= *x2 && pt.y >= *y1 && pt.y <= *y2)
                    })
                    .unwrap_or(false);
                }
            }
            if activate {
                let fg = GetForegroundWindow();
                if !fg.0.is_null() && fg != hwnd && IsWindow(fg).as_bool() {
                    with_window_input_state(hwnd, |st| {
                        st.prev_fg = fg.0 as isize;
                    });
                }
                let cur_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if (cur_ex & WS_EX_NOACTIVATE.0) != 0 {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (cur_ex & !WS_EX_NOACTIVATE.0) as isize);
                }
                with_window_input_state(hwnd, |st| {
                    st.interactive = true;
                });
                LRESULT(MA_ACTIVATE as isize)
            } else {
                LRESULT(MA_NOACTIVATE as isize)
            }
        }
        WM_SETFOCUS => {
            dispatch(hwnd, WindowMsg::FocusGained);
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            dispatch(hwnd, WindowMsg::FocusLost);
            LRESULT(0)
        }
        WM_XFLOT_EVENT => {
            dispatch(hwnd, WindowMsg::EventBusReady);
            LRESULT(0)
        }
        WM_XFLOT_FOREGROUND => {
            dispatch(hwnd, WindowMsg::ForegroundChanged);
            LRESULT(0)
        }
        WM_XFLOT_TRAY => {
            dispatch(hwnd, WindowMsg::Tray(lparam.0 as u32));
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            let (x, y) = lparam_to_dip(hwnd, lparam);
            dispatch(hwnd, WindowMsg::MouseMove(x, y));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            dispatch(hwnd, WindowMsg::MouseLeave);
            LRESULT(0)
        }
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            dispatch(hwnd, WindowMsg::CaptureCanceled);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_to_dip(hwnd, lparam);
            dispatch(hwnd, WindowMsg::LeftDown(x, y));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_to_dip(hwnd, lparam);
            dispatch(hwnd, WindowMsg::LeftClick(x, y));
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let (x, y) = lparam_to_dip(hwnd, lparam);
            dispatch(hwnd, WindowMsg::MouseWheel(delta, x, y));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_to_dip(hwnd, lparam);
            dispatch(hwnd, WindowMsg::RightClick(x, y));
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            let mut files = Vec::with_capacity(count as usize);
            let mut buf = [0u16; 520];
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, Some(&mut buf));
                if len > 0 {
                    files.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
            }
            DragFinish(hdrop);
            dispatch(hwnd, WindowMsg::FilesDropped(files));
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            dispatch(hwnd, WindowMsg::DisplayOrDpiChanged);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            dispatch(hwnd, WindowMsg::DisplayOrDpiChanged);
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            dispatch(hwnd, WindowMsg::ClipboardUpdated);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
            dispatch(
                hwnd,
                WindowMsg::KeyDownMod {
                    vk: wparam.0 as u32,
                    shift,
                    ctrl,
                    alt,
                },
            );
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                dispatch(hwnd, WindowMsg::CharInput(ch));
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            let himc = ImmGetContext(hwnd);
            if !himc.is_invalid() {
                let (ax, ay) = with_window_input_state(hwnd, |st| st.ime_anchor_px).unwrap_or((260, 72));
                let cf = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: POINT { x: ax, y: ay },
                    ..Default::default()
                };
                let _ = ImmSetCompositionWindow(himc, &cf);
                let _ = ImmReleaseContext(hwnd, himc);
            }
            dispatch(hwnd, WindowMsg::ImeStart);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_IME_COMPOSITION => {
            let himc = ImmGetContext(hwnd);
            let mut handled_result = false;
            if !himc.is_invalid() {
                let lp = lparam.0 as u32;
                let mut result: Option<String> = None;
                let mut comp = String::new();
                let mut cursor_chars = 0usize;
                if (lp & GCS_RESULTSTR.0) != 0 {
                    let bytes = ImmGetCompositionStringW(himc, GCS_RESULTSTR, None, 0);
                    if bytes > 0 {
                        let mut buf = vec![0u16; (bytes as usize) / 2];
                        let got = ImmGetCompositionStringW(
                            himc,
                            GCS_RESULTSTR,
                            Some(buf.as_mut_ptr() as *mut _),
                            bytes as u32,
                        );
                        if got > 0 {
                            result = Some(String::from_utf16_lossy(&buf[..(got as usize) / 2]));
                            handled_result = true;
                        }
                    }
                }
                if (lp & GCS_COMPSTR.0) != 0 {
                    let bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
                    if bytes > 0 {
                        let mut buf = vec![0u16; (bytes as usize) / 2];
                        let got = ImmGetCompositionStringW(
                            himc,
                            GCS_COMPSTR,
                            Some(buf.as_mut_ptr() as *mut _),
                            bytes as u32,
                        );
                        if got > 0 {
                            comp = String::from_utf16_lossy(&buf[..(got as usize) / 2]);
                        }
                    }
                    let cp = ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0);
                    if cp >= 0 {
                        cursor_chars = cp as usize;
                    }
                }
                let _ = ImmReleaseContext(hwnd, himc);
                dispatch(
                    hwnd,
                    WindowMsg::ImeComposition {
                        comp,
                        cursor: cursor_chars,
                        result,
                    },
                );
            }
            if handled_result {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_IME_ENDCOMPOSITION => {
            dispatch(hwnd, WindowMsg::ImeEnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_HOTKEY => {
            dispatch(hwnd, WindowMsg::HotKey(wparam.0 as i32));
            LRESULT(0)
        }
        WM_DEVICECHANGE => {
            let code = wparam.0 as u32;
            if code == DBT_DEVICEARRIVAL || code == DBT_DEVICEREMOVECOMPLETE {
                let arrived = code == DBT_DEVICEARRIVAL;
                let mut is_bt = false;
                let mut label = String::new();
                if lparam.0 != 0 {
                    let hdr = &*(lparam.0 as *const DEV_BROADCAST_HDR);
                    if hdr.dbch_devicetype == DBT_DEVTYP_VOLUME {
                        let vol = &*(lparam.0 as *const DEV_BROADCAST_VOLUME);
                        let mask = vol.dbcv_unitmask;
                        for bit in 0..26u32 {
                            if (mask & (1 << bit)) != 0 {
                                let letter = (b'A' + bit as u8) as char;
                                label = format!("Drive {}:", letter);
                                break;
                            }
                        }
                    } else if hdr.dbch_devicetype == DBT_DEVTYP_DEVICEINTERFACE {
                        let di = &*(lparam.0 as *const DEV_BROADCAST_DEVICEINTERFACE_W);
                        is_bt = di.dbcc_classguid == GUID_BTHPORT_DEVICE_INTERFACE
                            || di.dbcc_classguid == GUID_BLUETOOTHLE_DEVICE_INTERFACE;
                        let name_ptr = di.dbcc_name.as_ptr();
                        let mut len = 0usize;
                        while len < 260 && *name_ptr.add(len) != 0 {
                            len += 1;
                        }
                        if len > 0 {
                            let raw_path = String::from_utf16_lossy(std::slice::from_raw_parts(
                                name_ptr,
                                len,
                            ));
                            label = summarize_device_interface_path(&raw_path);
                        }
                    }
                }
                dispatch(hwnd, WindowMsg::DeviceChanged { arrived, is_bt, label });
            }
            LRESULT(1)
        }
        WM_POWERBROADCAST => {
            const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
            const PBT_POWERSETTINGCHANGE: usize = 0x8013;
            if wparam.0 == 4 {
                dispatch(hwnd, WindowMsg::PowerSuspend);
            } else if wparam.0 == 7 || wparam.0 == 18 {
                dispatch(hwnd, WindowMsg::PowerResume);
            } else if wparam.0 == PBT_APMPOWERSTATUSCHANGE {
                dispatch(hwnd, WindowMsg::PowerStatusChanged);
            } else if wparam.0 == PBT_POWERSETTINGCHANGE && lparam.0 != 0 {
                let pbs = &*(lparam.0 as *const POWERBROADCAST_SETTING);
                if pbs.PowerSetting == GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS && pbs.DataLength >= 4 {
                    let pct = (*(pbs.Data.as_ptr() as *const u32)).min(100) as u8;
                    dispatch(hwnd, WindowMsg::BrightnessChanged(pct));
                } else if pbs.PowerSetting == GUID_ACDC_POWER_SOURCE
                    || pbs.PowerSetting == GUID_BATTERY_PERCENTAGE_REMAINING
                {
                    dispatch(hwnd, WindowMsg::PowerStatusChanged);
                }
            }
            LRESULT(1)
        }
        WM_TIMER => {
            dispatch(hwnd, WindowMsg::Timer(wparam.0));
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn summarize_device_interface_path(path: &str) -> String {
    // Extract concise USB VID/PID or device segment from \\?\USB#VID_...#...#{guid}
    let upper = path.to_ascii_uppercase();
    if let Some(vid_pos) = upper.find("VID_") {
        let slice = &upper[vid_pos..];
        let vid_pid = slice.split('#').next().unwrap_or("");
        if !vid_pid.is_empty() {
            return format!("USB ({})", vid_pid.replace('&', " "));
        }
    }
    if upper.contains("BTHENUM") || upper.contains("BTHLE") {
        return "Bluetooth Device".to_string();
    }
    "External Device".to_string()
}
