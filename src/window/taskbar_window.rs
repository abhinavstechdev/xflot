//! Independent non-activating DirectComposition overlay HWND for the Liquid Glass Taskbar.
//! Anchors along the bottom edge of the active monitor with full multi-DPI awareness,
//! OLE drag-and-drop edge reveal, and precise click-through `SetWindowRgn` cutouts.

use crate::render::geometry::CapsuleRect;
use crate::window::monitor::MonitorInfo;
use std::collections::VecDeque;
use windows::core::{implement, w, Result, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINTL, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_OR,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, RegisterClassExW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA, HTCLIENT, HWND_NOTOPMOST,
    HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_CREATE, WM_DPICHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

pub const TASKBAR_CANVAS_H_DIP: f32 = 186.0;

#[derive(Debug, Clone)]
pub enum TaskbarMsg {
    MouseMove(f32, f32),
    MouseLeave,
    LeftDown(f32, f32),
    LeftClick(f32, f32),
    RightClick(f32, f32),
    MouseWheel(i16, f32, f32),
    DragHover(f32, f32),
    DragLeave,
    Timer(usize),
}

#[implement(IDropTarget)]
struct TaskbarDropTarget {
    hwnd_raw: isize,
}

impl IDropTarget_Impl for TaskbarDropTarget_Impl {
    fn DragEnter(
        &self,
        _pdataobj: std::option::Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = DROPEFFECT_COPY;
            }
            push_window_msg(self.hwnd_raw, TaskbarMsg::DragHover(pt.x as f32, pt.y as f32));
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = DROPEFFECT_COPY;
            }
            push_window_msg(self.hwnd_raw, TaskbarMsg::DragHover(pt.x as f32, pt.y as f32));
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        push_window_msg(self.hwnd_raw, TaskbarMsg::DragLeave);
        Ok(())
    }

    fn Drop(
        &self,
        _pdataobj: std::option::Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = DROPEFFECT_NONE;
            }
        }
        push_window_msg(self.hwnd_raw, TaskbarMsg::DragLeave);
        Ok(())
    }
}

struct TaskbarWinState {
    dpi: f32,
    width_dip: f32,
    tracking_mouse: bool,
    queue: VecDeque<TaskbarMsg>,
}

unsafe fn push_window_msg_raw(hwnd: HWND, msg: TaskbarMsg) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
    if !ptr.is_null() {
        (*ptr).queue.push_back(msg);
    }
}

fn push_window_msg(hwnd_raw: isize, msg: TaskbarMsg) {
    let hwnd = HWND(hwnd_raw as *mut _);
    if !hwnd.0.is_null() {
        unsafe { push_window_msg_raw(hwnd, msg); }
    }
}

pub struct TaskbarWindow {
    pub hwnd: HWND,
    pub width_dip: f32,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: f32,
    drop_registered: bool,
    last_region_sig: (i32, i32, i32, i32, i32, i32, i32, i32, bool),
}

impl TaskbarWindow {
    pub fn create(mon: &MonitorInfo) -> Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let class_name = w!("xflot_liquid_taskbar_wnd");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(taskbar_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let (x_px, y_px, width_dip, width_px, height_px, dpi) = compute_geometry(mon);
            let state = Box::new(TaskbarWinState {
                dpi,
                width_dip,
                tracking_mouse: false,
                queue: VecDeque::with_capacity(16),
            });
            let state_ptr = Box::into_raw(state);

            let title = HSTRING::from("xflot Liquid Taskbar");
            let ex = WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | WS_EX_NOREDIRECTIONBITMAP;
            let hwnd = CreateWindowExW(
                ex,
                class_name,
                &title,
                WS_POPUP,
                x_px,
                y_px,
                width_px as i32,
                height_px as i32,
                None,
                None,
                hinst,
                Some(state_ptr as *const _),
            )?;

            let dt: IDropTarget = TaskbarDropTarget {
                hwnd_raw: hwnd.0 as isize,
            }
            .into();
            let drop_registered = RegisterDragDrop(hwnd, &dt).is_ok();

            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x_px,
                y_px,
                width_px as i32,
                height_px as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );

            Ok(Self {
                hwnd,
                width_dip,
                width_px,
                height_px,
                dpi,
                drop_registered,
                last_region_sig: (0, 0, 0, 0, 0, 0, 0, 0, false),
            })
        }
    }

    pub fn reposition(&mut self, mon: &MonitorInfo) {
        self.reposition_with_topmost(mon, true);
    }

    pub fn reposition_with_topmost(&mut self, mon: &MonitorInfo, topmost: bool) {
        let (x_px, y_px, width_dip, width_px, height_px, dpi) = compute_geometry(mon);
        self.width_dip = width_dip;
        self.width_px = width_px;
        self.height_px = height_px;
        self.dpi = dpi;
        let z = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                (*ptr).dpi = dpi;
                (*ptr).width_dip = width_dip;
            }
            let _ = SetWindowPos(
                self.hwnd,
                z,
                x_px,
                y_px,
                width_px as i32,
                height_px as i32,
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

    pub fn drain_messages(&self) -> Vec<TaskbarMsg> {
        let mut out = Vec::new();
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                while let Some(m) = (*ptr).queue.pop_front() {
                    out.push(m);
                }
            }
        }
        out
    }

    /// Updates physical Win32 HRGN cutout so transparent sky above the dock clicks straight through,
    /// while preserving dock hits, optional flyout popup, and a thin bottom edge sensor when hidden.
    pub fn update_hit_region(
        &mut self,
        dock_rect: &CapsuleRect,
        flyout_rect: Option<&CapsuleRect>,
        visible: bool,
    ) {
        let s = self.dpi / 96.0;
        let dx0 = ((dock_rect.x - 4.0) * s).floor().max(0.0) as i32;
        let dy0 = ((dock_rect.y - 4.0) * s).floor().max(0.0) as i32;
        let dx1 = ((dock_rect.x + dock_rect.w + 4.0) * s).ceil() as i32;
        let dy1 = ((dock_rect.y + dock_rect.h + 4.0) * s).ceil().min(self.height_px as f32) as i32;
        let dr = ((dock_rect.radius * 2.0) * s).ceil().max(8.0) as i32;

        let (fx0, fy0, fx1, fy1) = if let Some(fr) = flyout_rect {
            (
                ((fr.x - 4.0) * s).floor().max(0.0) as i32,
                ((fr.y - 4.0) * s).floor().max(0.0) as i32,
                ((fr.x + fr.w + 4.0) * s).ceil() as i32,
                ((fr.y + fr.h + 4.0) * s).ceil() as i32,
            )
        } else {
            (0, 0, 0, 0)
        };

        let sig = (dx0, dy0, dx1, dy1, fx0, fy0, fx1, fy1, visible);
        if sig == self.last_region_sig {
            return;
        }
        self.last_region_sig = sig;

        unsafe {
            let final_rgn = if visible {
                let rgn = CreateRoundRectRgn(dx0, dy0, dx1.max(dx0 + 2), dy1.max(dy0 + 2), dr, dr);
                if flyout_rect.is_some() && fx1 > fx0 && fy1 > fy0 {
                    let f_rgn = CreateRoundRectRgn(fx0, fy0, fx1, fy1, 20, 20);
                    let _ = CombineRgn(rgn, rgn, f_rgn, RGN_OR);
                    let _ = DeleteObject(f_rgn);
                }
                rgn
            } else {
                // Hidden / Auto-Hidden: leave a centered bottom-edge sensor strip (~6 DIP high)
                let sensor_h = (7.0 * s).ceil().max(4.0) as i32;
                let top = (self.height_px as i32 - sensor_h).max(0);
                let sx0 = (self.width_px as i32 / 2 - (260.0 * s) as i32).max(0);
                let sx1 = (self.width_px as i32 / 2 + (260.0 * s) as i32).min(self.width_px as i32);
                CreateRectRgn(sx0, top, sx1, self.height_px as i32)
            };
            let _ = SetWindowRgn(self.hwnd, final_rgn, false);
        }
    }

    pub fn screen_dock_rect(&self, dock_rect: &CapsuleRect) -> RECT {
        let mut wr = RECT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut wr);
        }
        let s = self.dpi / 96.0;
        RECT {
            left: wr.left + (dock_rect.x * s) as i32,
            top: wr.top + (dock_rect.y * s) as i32,
            right: wr.left + ((dock_rect.x + dock_rect.w) * s) as i32,
            bottom: wr.bottom,
        }
    }
}

impl Drop for TaskbarWindow {
    fn drop(&mut self) {
        unsafe {
            if self.drop_registered {
                let _ = RevokeDragDrop(self.hwnd);
            }
            if !self.hwnd.0.is_null() {
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                }
            }
        }
    }
}

fn compute_geometry(mon: &MonitorInfo) -> (i32, i32, f32, u32, u32, f32) {
    let dpi = (mon.dpi as f32).max(96.0);
    let scale = dpi / 96.0;
    let mon_w_px = (mon.rect.right - mon.rect.left).max(640) as f32;
    let width_dip = (mon_w_px / scale).clamp(620.0, 1920.0);
    let width_px = (width_dip * scale).round().clamp(620.0, mon_w_px) as u32;
    let height_px = (TASKBAR_CANVAS_H_DIP * scale).round().max(120.0) as u32;
    let x_px = mon.rect.left + ((mon.rect.right - mon.rect.left) - width_px as i32) / 2;
    let y_px = mon.rect.bottom - height_px as i32;
    (x_px, y_px, width_dip, width_px, height_px, dpi)
}

unsafe extern "system" fn taskbar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                if !(*ptr).tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        (*ptr).tracking_mouse = true;
                    }
                }
                let s = (*ptr).dpi / 96.0;
                let x = ((lparam.0 as i32 & 0xFFFF) as i16) as f32 / s;
                let y = (((lparam.0 as i32 >> 16) & 0xFFFF) as i16) as f32 / s;
                (*ptr).queue.push_back(TaskbarMsg::MouseMove(x, y));
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                (*ptr).tracking_mouse = false;
                (*ptr).queue.push_back(TaskbarMsg::MouseLeave);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                let s = (*ptr).dpi / 96.0;
                let x = ((lparam.0 as i32 & 0xFFFF) as i16) as f32 / s;
                let y = (((lparam.0 as i32 >> 16) & 0xFFFF) as i16) as f32 / s;
                (*ptr).queue.push_back(TaskbarMsg::LeftDown(x, y));
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                let s = (*ptr).dpi / 96.0;
                let x = ((lparam.0 as i32 & 0xFFFF) as i16) as f32 / s;
                let y = (((lparam.0 as i32 >> 16) & 0xFFFF) as i16) as f32 / s;
                (*ptr).queue.push_back(TaskbarMsg::LeftClick(x, y));
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                let s = (*ptr).dpi / 96.0;
                let x = ((lparam.0 as i32 & 0xFFFF) as i16) as f32 / s;
                let y = (((lparam.0 as i32 >> 16) & 0xFFFF) as i16) as f32 / s;
                (*ptr).queue.push_back(TaskbarMsg::RightClick(x, y));
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                let delta = ((wparam.0 as u32 >> 16) & 0xFFFF) as i16;
                let s = (*ptr).dpi / 96.0;
                let x = ((lparam.0 as i32 & 0xFFFF) as i16) as f32 / s;
                let y = (((lparam.0 as i32 >> 16) & 0xFFFF) as i16) as f32 / s;
                (*ptr).queue.push_back(TaskbarMsg::MouseWheel(delta, x, y));
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                (*ptr).queue.push_back(TaskbarMsg::Timer(wparam.0));
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TaskbarWinState;
            if !ptr.is_null() {
                (*ptr).dpi = ((wparam.0 as u32) & 0xFFFF) as f32;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
